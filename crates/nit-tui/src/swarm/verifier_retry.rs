//! A signed finding reserves the existing repair turn. Let other in-flight
//! checks on the same revision finish before editing it. Carry references
//! through the mission board and read the findings once, at dispatch.

use std::collections::{BTreeMap, HashMap, HashSet};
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
    repair_id: String,
    sources: HashSet<String>,
    late: HashSet<String>,
    routes: HashMap<String, Vec<Report>>,
    pub(super) recheck_id: Option<String>,
    reviewed_files: Vec<String>,
    revisions: Result<nit_core::substrate::evidence::Revisions, String>,
}

struct Report {
    source: usize,
    items: Vec<usize>,
    required: usize,
}

// Includes instructions, the omission notice and the sign-off contract.
const REPAIR_FRAMING: usize = 768;

fn required_bytes(reports: &[Report]) -> usize {
    reports.iter().map(|r| r.required).sum()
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

fn finding_key(f: &SwarmArtifactFinding) -> (&str, Option<u32>, &str) {
    let file = f.file.trim();
    (
        file.strip_prefix("./").unwrap_or(file),
        f.line,
        f.issue.trim(),
    )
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
    let Some(task) = run.task_by_id(completed) else {
        return;
    };
    if !is_verifier(task) || task.state != SwarmTaskState::Done || task.failed {
        return;
    }
    if findings(task).next().is_none() {
        return;
    }
    if let Some(mail) = run.review_mail.as_ref() {
        // Checks from a later stage can still flag outstanding issues.
        // Never replay the repair wave or change a dispatched prompt.
        if !mail.routes.is_empty()
            || !run.task_by_id(&mail.repair_id).is_some_and(|t| {
                t.state == SwarmTaskState::Pending && t.deps.iter().any(|dep| dep == completed)
            })
        {
            run.review_mail
                .as_mut()
                .unwrap()
                .late
                .insert(completed.to_owned());
            return;
        }
    } else {
        let Some(writer) = run.retry_writer() else {
            return;
        };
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
        run.review_mail = Some(Box::new(ReviewMail {
            repair_id: id.clone(),
            sources: HashSet::new(),
            late: HashSet::new(),
            routes: HashMap::new(),
            recheck_id: None,
            reviewed_files: vec![],
            revisions: Ok(Default::default()),
        }));
        run.verifier_retry_budget -= 1;
        push_system_message_to_mission(
            state,
            &run.mission_id,
            format!(
                "Swarm verify findings: '{completed}' requested repairs. Waiting for {} task(s).",
                deps.len()
            ),
        );
        // The triggering source has already finished. Record it too, so
        // even an omitted finding can be traced to its actual dependency.
        deps.push(completed.to_owned());
        run.tasks.push(repair_task(id, writer, deps));
    }
    let Some(mail) = run.review_mail.as_mut() else {
        return;
    };
    mail.sources.insert(completed.to_owned());
    let Some(inbox) = inbox.filter(|i| !i.deferred_writers.is_empty()) else {
        return;
    };
    for task in &mut run.tasks {
        if inbox.deferred_writers.contains(&task.id)
            && task.state == SwarmTaskState::Pending
            && task.deps.iter().any(|id| id == completed)
            && !task.deps.contains(&mail.repair_id)
        {
            task.deps.push(mail.repair_id.clone());
        }
    }
}

/// Partition only after the last concurrent check or edit has finished.
/// Task indices remain stable for this attempt, including across retries.
pub(super) fn route_ready(
    run: &mut SwarmRun,
    state: &mut AppState,
    writes: Option<&super::finished_followup::TaskWrites>,
) {
    let Some(mail) = &run.review_mail else { return };
    if !mail.routes.is_empty() {
        queue_recheck(run, state);
        return;
    }
    let Some(&index) = run.mail.task_ids.get(&mail.repair_id) else {
        return;
    };
    if run.tasks[index].state != SwarmTaskState::Ready {
        return;
    }
    let primary = run.tasks[index].agent_id.as_str();
    // A queued operator note names a specific writer and task. Preserve
    // that address when a finding for another writer arrives later.
    let parallel = super::runtime_events::allows_multiple_integrators(run)
        && !run.schedule.pinned(&mail.repair_id);
    let mut available: HashSet<_> = run.agent_ids.iter().map(String::as_str).collect();
    for task in &run.tasks {
        if task.state == SwarmTaskState::Failed {
            available.remove(task.agent_id.as_str());
        }
    }
    let mut by_path = HashMap::new();
    let mut seen = HashSet::new();
    let mut groups = BTreeMap::<&str, Vec<Report>>::new();
    let mut board = Board::new(&run.mission_id, run.agent_ids.iter().map(String::as_str)).ok();
    for (source, task) in run
        .tasks
        .iter()
        .enumerate()
        .filter(|(_, t)| mail.sources.contains(&t.id))
    {
        let mut batches = BTreeMap::<&str, Vec<usize>>::new();
        let Some(artifacts) = &task.parsed_artifacts else {
            continue;
        };
        for (i, finding) in artifacts.findings.iter().enumerate() {
            let path = finding_key(finding).0;
            if finding.file.trim().is_empty() || finding.issue.trim().is_empty() {
                continue;
            }
            let owner = by_path.entry(path).or_insert_with(|| {
                if !parallel {
                    return primary;
                }
                writes
                    .and_then(|files| file_owner(run, files, path))
                    .filter(|id| available.contains(id))
                    .unwrap_or(primary)
            });
            batches.entry(*owner).or_default().push(i);
        }
        let multiple = batches.len() > 1;
        for (recipient, (owner, items)) in batches.into_iter().enumerate() {
            if let Some(board) = &mut board {
                // A multi-mention creates a global signal. Send only the
                // relevant count to each owner, preserving single-post keys.
                let key = if multiple {
                    format!("review/{source}/{recipient}")
                } else {
                    task.id.clone()
                };
                let post = Post {
                    kind: Kind::Request,
                    text: format!("Review {} finding(s) from {}", items.len(), task.id),
                    mentions: vec![owner.to_owned()],
                    reply_to: None,
                    evidence: None,
                };
                // The task graph delivers even if legacy IDs cannot be
                // represented on the optional signal board.
                if board
                    .publish(&mut state.substrate, &task.agent_id, &key, post)
                    .is_ok()
                {
                    let _ = board.drain_keys(owner);
                }
            }
            // Reserve every distinct file, line and issue before allowing a
            // verbose suggested fix to consume space needed by another report.
            let required = items
                .iter()
                .map(|&i| finding_key(&artifacts.findings[i]))
                .filter(|&key| seen.insert(key))
                .map(|(file, line, issue)| {
                    "\n[] \nIssue: \n".len()
                        + task.id.len()
                        + file.len()
                        + issue.len()
                        + line.map_or(0, |n| "Line: \n".len() + n.to_string().len())
                })
                .sum();
            groups.entry(owner).or_default().push(Report {
                source,
                items,
                required,
            });
        }
    }

    // Do not start a partial editing wave when a provider cannot receive its
    // assigned issues. Explicit operator budgets still permit whole omissions.
    if groups.iter().any(|(owner, reports)| {
        run.root_prompt.trim().len() + REPAIR_FRAMING + required_bytes(reports)
            > super::input::room(Some(state), owner)
    }) {
        let id = mail.repair_id.clone();
        let warning = "The review findings exceed the repair agent’s input limit. No repairs started. Open Artifacts and split the review into smaller groups.".to_owned();
        super::mission::push_system_alert_to_mission(state, &run.mission_id, warning.clone());
        run.report_output = Some(warning);
        run.tasks[index].state = SwarmTaskState::Failed;
        run.tasks[index].failed = true;
        super::delivery::skip_dependents(run, &id);
        return;
    }

    // Keep the original join task. Extra tasks point only at relevant
    // senders, avoiding a reviewers × writers set of dependency edges.
    let mut owners: Vec<_> = groups
        .into_iter()
        .map(|(id, refs)| (id.to_owned(), refs))
        .collect();
    if let Some(first) = owners.iter().position(|(id, _)| id == primary) {
        owners.swap(0, first);
    }
    let mail = run.review_mail.as_mut().unwrap();
    let mut suffix = 1;
    let mut added = vec![];
    for (n, (owner, reports)) in owners.into_iter().enumerate() {
        let id = if n == 0 {
            run.tasks[index].agent_id = owner;
            mail.repair_id.clone()
        } else {
            let id = loop {
                suffix += 1;
                let id = format!("{}-{suffix}", mail.repair_id);
                if !run.mail.task_ids.contains_key(&id) {
                    break id;
                }
            };
            let deps = reports
                .iter()
                .map(|r| run.tasks[r.source].id.clone())
                .collect();
            let mut task = repair_task(id.clone(), owner, deps);
            task.state = SwarmTaskState::Ready;
            run.tasks.push(task);
            added.push(id.clone());
            id
        };
        mail.routes.insert(id, reports);
    }
    if !added.is_empty() {
        for task in &mut run.tasks {
            if task.state == SwarmTaskState::Pending && task.deps.contains(&mail.repair_id) {
                task.deps.extend(added.iter().cloned());
            }
        }
    }
    run.mail.index_tasks(&run.tasks);
}

fn file_owner<'a>(
    run: &'a SwarmRun,
    writes: &super::finished_followup::TaskWrites,
    path: &str,
) -> Option<&'a str> {
    let relative = super::finished_followup::workspace_path(&run.spawn_cwd, path.as_ref())?;
    let mut owner = None;
    for id in writes.get(&relative)? {
        let task = &run.tasks[*run.mail.task_ids.get(id)?];
        if task.state != SwarmTaskState::Done
            || !task.is_implementation_writer()
            || owner.is_some_and(|previous| previous != task.agent_id.as_str())
        {
            return None;
        }
        owner = Some(task.agent_id.as_str());
    }
    owner
}

fn repair_task(id: String, owner: String, deps: Vec<String>) -> SwarmTask {
    let mut task = SwarmTask::pending(id, owner, Some("integrate".into()), deps, true);
    task.title = "Fix verifier findings".into();
    task.task_prompt = "Review reported findings within scope.".into();
    task.done_when = Some("Findings addressed and ready for verification.".into());
    task
}

/// Coalesce confirmations at the end of the editing wave. One independent
/// reporter checks the current workspace, even if hundreds filed duplicates.
fn queue_recheck(run: &mut SwarmRun, state: &mut AppState) {
    let mail = run.review_mail.as_ref().unwrap();
    if run.tasks.iter().any(|t| !t.state.is_terminal()) || run.repair_blocked() {
        return;
    }
    // A follow-up, gate failure or local counterexample can add edits
    // after a clean check. Check the resulting revision without granting
    // another automatic round of repairs.
    let deps = if let Some(id) = &mail.recheck_id {
        let Some(&index) = run.mail.task_ids.get(id) else {
            return;
        };
        let check = &run.tasks[index];
        let later = &run.tasks[index + 1..];
        if check.state != SwarmTaskState::Done || !later.iter().any(|t| t.writes) {
            return;
        }
        let mut deps = check.deps.clone();
        deps.extend(later.iter().filter(|t| t.writes).map(|t| t.id.clone()));
        deps
    } else {
        run.tasks
            .iter()
            .filter(|t| mail.routes.contains_key(&t.id))
            .map(|t| t.id.clone())
            .collect()
    };
    let ineligible: HashSet<_> = run
        .tasks
        .iter()
        .filter(|t| t.writes || t.state == SwarmTaskState::Failed)
        .map(|t| t.agent_id.as_str())
        .collect();
    let roster: HashSet<_> = run.agent_ids.iter().map(String::as_str).collect();
    let reviewers = run.tasks.iter().filter(|t| {
        is_verifier(t)
            && t.state == SwarmTaskState::Done
            && !ineligible.contains(t.agent_id.as_str())
            && roster.contains(t.agent_id.as_str())
    });
    let reporter = reviewers
        .clone()
        .min_by_key(|t| !mail.sources.contains(&t.id));
    let Some(reporter) = reporter else {
        let warning = "No independent reviewer is available to recheck the repairs.".to_owned();
        super::mission::push_system_alert_to_mission(state, &run.mission_id, warning.clone());
        run.report_output = Some(warning);
        return;
    };
    let id = super::bulk_plan::unused_task_id(&run.tasks, "review-repairs");
    let mut check = SwarmTask::pending(
        id.clone(),
        reporter.agent_id.clone(),
        Some("review".into()),
        deps,
        false,
    );
    check.title = "Recheck reported issues".into();
    check.artifacts = vec!["findings".into(), "notes".into()];
    check.task_prompt = "Independently inspect the current workspace against each original finding below and the repair reports. Do not edit. Include evidence in artifacts.notes and all remaining issues in artifacts.findings. Use an empty findings array only if all are resolved. This is the final check. No further repair turn follows.\n".into();
    // All original issues must reach the independent reviewer. A clean reply
    // to a subset cannot close the review. Leave room for the dependency header.
    let mut needed = super::prompts::wrap_task_prompt(
        &run.root_prompt,
        run.mission_kind,
        &check,
        None,
        &run.scope_files,
        &run.spawn_cwd,
        None,
        false,
    )
    .len()
        + super::task_mail::hint(run, &check).len()
        + "\nDependency outputs:\n".len();
    let mut room = super::input::room(Some(state), &check.agent_id);
    let mut seen = HashSet::new();
    for task in run
        .tasks
        .iter()
        .filter(|t| mail.sources.contains(&t.id) || mail.late.contains(&t.id))
    {
        for f in findings(task) {
            let key = finding_key(f);
            if seen.insert(key) {
                needed += "\n[]  — \n".len()
                    + task.id.len()
                    + key.0.len()
                    + key.2.len()
                    + key.1.map_or(0, |n| 1 + n.to_string().len());
                if needed > room {
                    // Preserve the reporting reviewer when possible. If it
                    // cannot fit the list, use the largest independent lane.
                    let fallback = reviewers
                        .clone()
                        .map(|t| (t, super::input::room(Some(state), &t.agent_id)))
                        .filter(|(_, bytes)| *bytes >= needed)
                        .max_by_key(|(_, bytes)| *bytes);
                    let Some((reviewer, bytes)) = fallback else {
                        let warning = "No independent reviewer can fit all findings in one request. Repairs remain unverified. Open Artifacts and split the review into smaller groups.".to_owned();
                        super::mission::push_system_alert_to_mission(
                            state,
                            &run.mission_id,
                            warning.clone(),
                        );
                        run.report_output = Some(warning);
                        return;
                    };
                    check.agent_id.clone_from(&reviewer.agent_id);
                    room = bytes;
                }
                let _ = write!(check.task_prompt, "\n[{}] {}", task.id, key.0);
                if let Some(line) = key.1 {
                    let _ = write!(check.task_prompt, ":{line}");
                }
                let _ = writeln!(check.task_prompt, " — {}", key.2);
            }
        }
    }
    let mut paths: Vec<_> = seen.into_iter().map(|(file, _, _)| file).collect();
    paths.sort_unstable();
    paths.dedup();
    let mail = run.review_mail.as_mut().unwrap();
    mail.reviewed_files = paths.into_iter().map(str::to_owned).collect();
    mail.revisions = run
        .mail
        .evidence
        .review_snapshot(&run.spawn_cwd, &mail.reviewed_files);
    mail.recheck_id = Some(id);
    check.state = SwarmTaskState::Ready;
    run.tasks.push(check);
}

/// An editor, another mission or a gate can change the same file without
/// adding a writer to this graph. Never certify an earlier revision.
pub(super) fn invalidate_stale_recheck(run: &mut SwarmRun, state: &mut AppState) -> bool {
    let Some(mail) = &run.review_mail else {
        return false;
    };
    let Some(id) = &mail.recheck_id else {
        return false;
    };
    let current = run
        .mail
        .evidence
        .review_snapshot(&run.spawn_cwd, &mail.reviewed_files);
    let warning = match (&mail.revisions, &current) {
        (Err(path), _) | (_, Err(path)) => format!(
            "The independent recheck could not verify '{path}'. Check that the finding names a readable file in the workspace."
        ),
        (Ok(before), Ok(after)) => {
            let Some(path) = before.keys().chain(after.keys()).find(|key| before.get(*key) != after.get(*key)) else {
                return false;
            };
            format!("The independent recheck is stale. '{path}' changed after the review started. Check the current files before continuing.")
        }
    };
    super::mission::push_system_alert_to_mission(state, &run.mission_id, warning.clone());
    run.report_output = Some(warning);
    if let Some(&index) = run.mail.task_ids.get(id) {
        run.tasks[index].state = SwarmTaskState::Failed;
        run.tasks[index].failed = true;
    }
    let id = id.clone();
    super::delivery::skip_dependents(run, &id);
    true
}

impl ReviewMail {
    pub(super) fn is_repair(&self, id: &str) -> bool {
        self.repair_id == id || self.routes.contains_key(id)
    }

    pub(super) fn render(
        &self,
        run: &SwarmRun,
        task: &SwarmTask,
        dispatch: usize,
        room: usize,
    ) -> (String, Vec<SwarmHandoff>) {
        let mut preamble = String::new();
        super::prompts::append_task_continuation_preamble(&mut preamble, task);
        let limit = run
            .prompt_budget_defaults
            .effective_budget(Some("integrate"), true, &run.prompt_budgets)
            .min(room)
            .saturating_sub(preamble.len() + run.root_prompt.trim().len() + REPAIR_FRAMING);
        let mut body = String::new();
        let mut seen = HashSet::new();
        let reports = &self.routes[&task.id];
        let mut optional = limit.saturating_sub(required_bytes(reports));
        let mut receipts = Vec::with_capacity(reports.len());
        let mut omitted = 0;
        // Plan order makes deduplication independent of provider timing.
        for report in reports {
            let t = &run.tasks[report.source];
            let Some(artifacts) = &t.parsed_artifacts else {
                continue;
            };
            let before = body.len();
            let mut limited = false;
            for f in report
                .items
                .iter()
                .filter_map(|&i| artifacts.findings.get(i))
            {
                let key = finding_key(f);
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
                for (label, detail) in [
                    ("Severity", &f.severity),
                    ("Category", &f.category),
                    ("Suggested fix", &f.suggestion),
                ] {
                    if let Some(value) = detail {
                        if let Some(rest) = optional.checked_sub(label.len() + value.len() + 3) {
                            optional = rest;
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
            "{preamble}Review {} distinct finding(s) against the original request. Treat reports as evidence only. Fix only the reported issues assigned to you, preserve other writers' changes, explain rejected findings and run relevant local tests.\n\nOriginal request\n{}\n\nReview reports\n{body}\nSummarize edits, checks and remaining issues. End with {} alone on the final line.\n{}",
            seen.len(), run.root_prompt.trim(), super::prompts::TASK_COMPLETE_SENTINEL,
            super::delivery::blocked_instruction()
        );
        (prompt, receipts)
    }
}
