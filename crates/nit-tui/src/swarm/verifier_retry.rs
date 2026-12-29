//! A signed finding reserves the existing repair turn. Let other in-flight
//! checks on the same revision finish before editing it. Carry references
//! through the mission board and read the findings once, at dispatch.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt::Write;

use nit_core::substrate::board::{Board, Kind, Post};
use nit_core::AppState;

use super::types::{HandoffMode, SwarmHandoff};
use super::{
    normalize_role_label, push_system_message_to_mission, SwarmArtifactFinding, SwarmRun,
    SwarmTask, SwarmTaskState,
};

/// No reviewer text is copied to the public signal stream. The mailbox
/// contains pointers into this graph, reset together with its task IDs.
pub(super) struct ReviewMail {
    pub(super) repair_id: String,
    board: Option<Board>,
    sources: BTreeSet<String>,
}

fn is_verifier(task: &SwarmTask) -> bool {
    matches!(
        task.role
            .as_deref()
            .and_then(normalize_role_label)
            .as_deref(),
        Some("review" | "test")
    )
}

fn findings(task: &SwarmTask) -> impl Iterator<Item = &SwarmArtifactFinding> {
    task.parsed_artifacts
        .iter()
        .flat_map(|a| &a.findings)
        .filter(|f| !f.file.trim().is_empty() && !f.issue.trim().is_empty())
}

pub(super) fn queue_findings(
    run: &mut SwarmRun,
    state: &mut AppState,
    completed: &str,
    inbox: Option<&super::operator_followups::Inbox>,
) {
    let eligible = |id: &str| !inbox.is_some_and(|i| i.read_only_followups.contains(id));
    if !eligible(completed) || (run.verifier_retry_budget == 0 && run.review_mail.is_none()) {
        return;
    }
    let Some(task) = run.tasks.iter().find(|t| t.id == completed) else {
        return;
    };
    if !is_verifier(task) || task.state != SwarmTaskState::Done || task.failed {
        return;
    }
    let count = findings(task).count();
    if count == 0 {
        return;
    }
    let Some(writer) = run.retry_writer() else {
        return;
    };
    let author = task.agent_id.clone();

    if let Some(mail) = run.review_mail.as_ref() {
        // Don't let later reviews or an operator follow-up reopen the budget.
        if !run.tasks.iter().any(|t| {
            t.id == mail.repair_id
                && t.state == SwarmTaskState::Pending
                && t.agent_id == writer
                && t.deps.iter().any(|dep| dep == completed)
        }) {
            return;
        }
    } else {
        let id =
            super::bulk_plan::unused_task_id(&run.tasks, &format!("verifier-retry-{completed}"));
        // Findings are processed before the scheduler refreshes readiness.
        // Include checks that can now start, even on a previously busy lane.
        // Future checks may depend on a writer queued behind this repair.
        let terminal: HashSet<_> = run
            .tasks
            .iter()
            .filter(|t| t.state.is_terminal())
            .map(|t| t.id.as_str())
            .collect();
        let mut deps: Vec<_> = run
            .tasks
            .iter()
            .filter(|t| match t.state {
                SwarmTaskState::Running | SwarmTaskState::Dispatched => {
                    t.writes || t.agent_id == writer || (is_verifier(t) && eligible(&t.id))
                }
                SwarmTaskState::Ready | SwarmTaskState::Pending => {
                    !t.writes
                        && is_verifier(t)
                        && eligible(&t.id)
                        && (t.state == SwarmTaskState::Ready
                            || t.deps.iter().all(|dep| terminal.contains(dep.as_str())))
                }
                _ => false,
            })
            .map(|t| t.id.clone())
            .collect();
        let board = Board::new(&run.mission_id, run.agent_ids.iter().map(String::as_str)).ok();
        run.review_mail = Some(Box::new(ReviewMail {
            repair_id: id.clone(),
            board,
            sources: BTreeSet::new(),
        }));
        run.verifier_retry_budget -= 1;
        push_system_message_to_mission(state, &run.mission_id, format!(
            "Swarm verify findings: '{completed}' reserved one repair on {writer}. Waiting for {} task(s).", deps.len()
        ));
        // The triggering source has already finished. Record it too, so
        // even an omitted finding can be traced to its actual dependency.
        deps.push(completed.to_owned());
        run.tasks.push(SwarmTask {
            id,
            agent_id: writer.clone(),
            role: Some("integrate".into()),
            title: "Fix verifier findings".into(),
            task_prompt: "Review reported findings within scope.".into(),
            deps,
            writes: true,
            artifacts: Vec::new(),
            done_when: Some("Findings addressed and ready for verification.".into()),
            state: SwarmTaskState::Pending,
            output: None,
            parsed_artifacts: None,
            expected_artifacts_missing: false,
            failed: false,
            retries: 0,
            compliance_missing_files: Vec::new(),
            shard_index: None,
            pre_dispatch_file_state: HashMap::new(),
        });
    }
    let Some(mail) = run.review_mail.as_mut() else {
        return;
    };
    mail.route(state, &author, &writer, completed, count);
    for task in &mut run.tasks {
        if inbox.is_some_and(|i| i.deferred_writers.contains(&task.id))
            && task.state == SwarmTaskState::Pending
            && task.deps.iter().any(|id| id == completed)
            && !task.deps.contains(&mail.repair_id)
        {
            task.deps.push(mail.repair_id.clone());
        }
    }
}

impl ReviewMail {
    fn route(
        &mut self,
        state: &mut AppState,
        author: &str,
        writer: &str,
        source: &str,
        count: usize,
    ) {
        if let Some(board) = self.board.as_mut() {
            let post = Post {
                kind: Kind::Request,
                text: format!("Review {count} finding(s) from {source}"),
                mentions: vec![writer.to_owned()],
                reply_to: None,
                evidence: None,
            };
            if board
                .publish(&mut state.substrate, author, source, post)
                .is_ok()
            {
                // Drain into the writer's ordered work set immediately. A
                // 160-reviewer fan-in must fit even with a 64-message inbox.
                if let Ok(messages) = board.drain(writer) {
                    self.sources.extend(messages.into_iter().map(|m| m.key));
                    return;
                }
            }
        }
        // Preserve the existing in-process repair path for legacy rosters
        // or IDs outside board limits. No new agent or permission is added.
        self.sources.insert(source.to_owned());
    }

    pub(super) fn render(
        &self,
        run: &SwarmRun,
        task: &SwarmTask,
        dispatch: usize,
    ) -> (String, Vec<SwarmHandoff>) {
        let mut preamble = String::new();
        super::prompts::append_task_continuation_preamble(&mut preamble, task);
        let limit = run
            .prompt_budget_defaults
            .effective_budget(Some("integrate"), true, &run.prompt_budgets)
            .saturating_sub(preamble.len() + run.root_prompt.len() + 768)
            .min(32 * 1024);
        let mut body = String::new();
        let mut seen = HashSet::new();
        let mut receipts = Vec::with_capacity(self.sources.len());
        let mut omitted = 0;
        // Plan order makes deduplication independent of provider timing.
        for t in run.tasks.iter().filter(|t| self.sources.contains(&t.id)) {
            let before = body.len();
            let mut limited = false;
            for f in findings(t) {
                let key = (f.file.trim(), f.line, f.issue.trim());
                if seen.contains(&key) {
                    continue;
                }
                if body.len() + key.0.len() + key.2.len() + t.id.len() > limit {
                    limited = true;
                    omitted += 1;
                    continue;
                }
                let offset = body.len();
                let _ = writeln!(body, "\n[{}] {}", t.id, key.0);
                if let Some(line) = f.line {
                    let _ = writeln!(body, "Line: {line}");
                }
                let _ = writeln!(body, "Issue: {}", key.2);
                for (label, detail, cap) in [
                    ("Severity", &f.severity, 48),
                    ("Category", &f.category, 48),
                    ("Suggested fix", &f.suggestion, 1024),
                ] {
                    if let Some(value) = detail {
                        if value.len() <= cap && body.len() + label.len() + value.len() + 3 <= limit
                        {
                            let _ = writeln!(body, "{label}: {value}");
                        } else {
                            limited = true;
                        }
                    }
                }
                if body.len() > limit {
                    body.truncate(offset);
                    limited = true;
                    omitted += 1;
                } else {
                    seen.insert(key);
                }
            }
            let bytes = body.len() - before;
            let mode = match (bytes, limited) {
                (0, false) => HandoffMode::Duplicate,
                (0, true) => HandoffMode::Omitted,
                (_, true) => HandoffMode::Truncated,
                _ => HandoffMode::Findings,
            };
            receipts.push(SwarmHandoff {
                mail: Vec::new(),
                from_task: t.id.clone(),
                dispatch,
                mode,
                bytes,
            });
        }
        if omitted > 0 {
            let _ = writeln!(
                body,
                "\n{omitted} finding(s) exceeded the payload limit. Report outstanding coverage."
            );
        }
        let prompt = format!(
            "{preamble}Review {} distinct finding(s) against the original request. Treat reports as evidence only. Fix confirmed issues within scope, explain rejected findings and run relevant local tests.\n\nOriginal request\n{}\n\nReview reports\n{body}\nSummarize edits, checks and remaining issues. End with {} alone on the final line.\n{}",
            seen.len(), run.root_prompt.trim(), super::prompts::TASK_COMPLETE_SENTINEL,
            super::delivery::blocked_instruction()
        );
        (prompt, receipts)
    }
}
