//! Each live DAG owns its operator receipts. Archived receipts are inspectable,
//! but a reused task or mission name can never implicitly replay them.
use super::{
    graph_exec::{collect_integrate_scope, collect_shard_files, dispatch_task_prompt_with_room},
    push_system_alert_to_mission, timestamp_label, SwarmDispatch, SwarmRuntime, SwarmStage,
    SwarmTaskState,
};
use nit_core::{
    followups::{Receipt, Source, Status},
    substrate::{ClaimKind, ClaimTarget},
    AgentChannel, AgentMessage, AppState,
};
use std::{
    collections::{BTreeSet, HashMap},
    io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

pub(super) fn unique_id() -> String {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!(
        "{nanos:x}-{:x}-{:x}",
        std::process::id(),
        SEQUENCE.fetch_add(1, Ordering::Relaxed)
    )
}

pub(super) struct Inbox {
    id: String,
    pub(super) root: PathBuf,
    pub(super) entries: Vec<Receipt>,
    pub(super) notices: HashMap<String, Notice>,
    confirmed_input: BTreeSet<String>,
    pub(super) deferred_writers: Vec<String>,
    pub(super) read_only_followups: BTreeSet<String>,
}

// Indices belong to this live transcript only. The on-disk receipt keeps
// the complete history and survives the mission and any chat reset.
pub(super) struct Notice {
    prompt: usize,
    message: usize,
    reason: Option<String>,
}

pub(super) fn notice_text(receipt: &Receipt, reason: Option<&str>) -> String {
    let action = match receipt.status {
        Status::Pending => "Queued for",
        Status::Steering => "Steering",
        Status::Submitted => "Submitted to",
        Status::Accepted => "Accepted by",
        Status::Received => "Received by",
        Status::Delivered => "Delivered to",
        Status::Failed => "Failed on",
        Status::Unknown => "Unconfirmed on",
    };
    let mut text = format!("{action} {}", receipt.task_id);
    if matches!(receipt.status, Status::Failed | Status::Unknown) {
        text.push_str(" · /followups");
    } else if let Some(why) = reason {
        text.push_str(" · ");
        text.push_str(why);
    }
    text
}

fn prompt_matches(state: &AppState, receipt: &Receipt, idx: usize) -> bool {
    state.agents.messages.get(idx).is_some_and(|prompt| {
        prompt.agent_id.is_none()
            && prompt.mission_id.as_deref() == Some(&receipt.mission_id)
            && prompt.text == receipt.text
    })
}

pub(super) fn save(root: &Path, receipt: &Receipt) -> io::Result<()> {
    let dir = nit_core::followups::ensure_directory(
        root,
        &[".nit", "swarm", &receipt.mission_id, "followups"],
    )?;
    nit_utils::write_atomic(&dir.join(format!("{}.json", receipt.id)), |writer| {
        serde_json::to_writer_pretty(writer, receipt).map_err(io::Error::other)
    })
}

pub(super) fn transition(
    dir: &Path,
    notices: &HashMap<String, Notice>,
    receipt: &mut Receipt,
    status: Status,
    detail: &str,
    state: &mut AppState,
) {
    receipt.status = status;
    receipt.detail = Some(match receipt.detail.take() {
        Some(previous) => format!("{previous}. {detail}"),
        None => detail.into(),
    });
    let error = save(dir, receipt).err();
    let link = notices.get(&receipt.id);
    let mut text = notice_text(receipt, link.and_then(|n| n.reason.as_deref()));
    if let Some(error) = &error {
        text.push_str(&format!(" · Receipt not saved ({})", error.kind()));
    }
    if let Some(link) = link.filter(|n| prompt_matches(state, receipt, n.prompt)) {
        if let Some(message) = state.agents.messages.get_mut(link.message).filter(|m| {
            m.kind.as_deref() == Some("followup-history")
                && m.agent_id.as_deref() == Some("swarm")
                && m.mission_id.as_deref() == Some(&receipt.mission_id)
                && m.prompt_msg_idx == Some(link.prompt)
        }) {
            message.text = text;
            state.agents.console_rows_cache.key = None;
            crate::app::mark_mission_provenance_dirty(state, &receipt.mission_id);
            return;
        }
    }
    if error.is_some() || matches!(status, Status::Failed | Status::Unknown) {
        push_system_alert_to_mission(state, &receipt.mission_id, text);
    }
}

/// Emit only when the real provider dequeues a prompt that contains receipt
/// markers. Multiple turns for a lane may be waiting ahead of the continuation.
pub(crate) fn report_provider_followup_input(
    tx: &crossbeam_channel::Sender<nit_core::AgentBusEvent>,
    agent: &str,
    mid: Option<&str>,
    prompt: &str,
) {
    let Some(mid) = mid else { return };
    if !prompt.contains("[nit-followup ") {
        return;
    }
    let receipt_ids: Vec<_> = prompt
        .lines()
        .filter_map(|line| {
            let id = line.strip_prefix("[nit-followup ")?.strip_suffix(']')?;
            (id.len() < 80
                && !id.is_empty()
                && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'))
            .then(|| id.to_owned())
        })
        .collect();
    if !receipt_ids.is_empty() {
        let _ = tx.send(nit_core::AgentBusEvent::OperatorFollowupInput {
            agent_id: agent.into(),
            mission_id: mid.into(),
            receipt_ids,
        });
    }
}

impl SwarmRuntime {
    #[cfg(test)]
    pub(crate) fn set_test_workspace(&mut self, mid: &str, workspace: &Path) {
        self.runs.get_mut(mid).unwrap().spawn_cwd = workspace.to_owned();
    }

    pub(crate) fn only_operator_followup_task(&self, mid: &str) -> Option<&str> {
        let run = self.runs.get(mid)?;
        if run.stage != SwarmStage::Executing {
            return None;
        }
        let mut tasks = run.tasks.iter().filter(|t| !t.state.is_terminal());
        let first = tasks.next()?;
        tasks.next().is_none().then_some(first.id.as_str())
    }

    pub(crate) fn operator_followup_task_for_agent(
        &self,
        mid: &str,
        agent: &str,
    ) -> Result<&str, String> {
        let run = self
            .runs
            .get(mid)
            .ok_or("No active swarm for that mission.")?;
        let mut tasks = run
            .tasks
            .iter()
            .filter(|t| !t.state.is_terminal() && t.agent_id == agent);
        match (tasks.next(), tasks.next()) {
            (Some(task), None) => Ok(task.id.as_str()),
            _ => Err(format!(
                "No unique live task for {agent}. Choose a task: {}.",
                self.operator_followup_tasks(mid).join(", ")
            )),
        }
    }

    pub(crate) fn is_live_followup_task(&self, mid: &str, id: &str) -> bool {
        self.runs.get(mid).is_some_and(|run| {
            run.stage == SwarmStage::Executing
                && run
                    .tasks
                    .iter()
                    .any(|task| task.id == id && !task.state.is_terminal())
        })
    }

    pub(crate) fn operator_followup_tasks(&self, mid: &str) -> Vec<String> {
        self.followup_candidates(mid)
            .map(|(task, _, _)| task.id.clone())
            .collect()
    }

    /// Share the picker's eligibility rules without building a dashboard on
    /// each keystroke. Finished writers accept a task follow-up only.
    pub(crate) fn followup_candidates(
        &self,
        mid: &str,
    ) -> impl Iterator<Item = (&super::SwarmTask, &'static str, bool)> {
        self.runs
            .get(mid)
            .filter(|run| run.stage == SwarmStage::Executing)
            .into_iter()
            .flat_map(|run| {
                run.tasks.iter().filter_map(move |task| {
                    let live = !task.state.is_terminal();
                    (live || super::finished_followup::available(run, task))
                        .then(|| (task, super::task_state_dashboard_label(task.state), live))
                })
            })
    }

    pub(crate) fn operator_followup_task_for_path(
        &self,
        state: &AppState,
        mid: &str,
        path: &Path,
    ) -> Result<String, String> {
        let run = self
            .runs
            .get(mid)
            .ok_or("No active swarm for that mission.")?;
        let absolute = state.workspace_root.join(path);
        let resolved = super::finished_followup::workspace_path(&run.spawn_cwd, &absolute)
            .ok_or("Choose a task explicitly for a path outside this mission workspace.")?;
        let relative = resolved.as_path();
        let claimants: BTreeSet<_> = state
            .substrate
            .claims_iter()
            .filter(|c| c.kind == ClaimKind::ExclusiveWrite)
            .filter(|c| match &c.target {
                ClaimTarget::File { path } | ClaimTarget::Region { path, .. } => {
                    path == relative
                        || path == &absolute
                        || super::finished_followup::workspace_path(&run.spawn_cwd, path).as_deref()
                            == Some(relative)
                }
                ClaimTarget::Global => false,
            })
            .map(|c| c.claimed_by.as_str())
            .collect();
        let recorded = self
            .task_writes
            .get(mid)
            .and_then(|paths| paths.get(relative));
        let mut owners = vec![];
        for task in run.tasks.iter().filter(|t| {
            t.writes && (!t.state.is_terminal() || super::finished_followup::available(run, t))
        }) {
            if task.state.is_terminal() {
                if recorded.is_some_and(|ids| ids.contains(&task.id)) {
                    owners.push(task);
                }
                continue;
            }
            let is_running = task.state == SwarmTaskState::Running;
            let written = is_running
                && state
                    .genome_turn_modified
                    .get(&task.agent_id)
                    .is_some_and(|paths| paths.contains(relative) || paths.contains(&absolute));
            // The planner's task.artifacts field specifies output *keys* (e.g.
            // "files"), not filenames. Use only the actual assigned file scope.
            let declared = if task.shard_index.is_some() {
                collect_shard_files(run, task)
            } else if task.role.as_deref() == Some("integrate") {
                collect_integrate_scope(run, task)
            } else {
                None
            }
            .is_some_and(|paths| paths.iter().any(|p| Path::new(p) == relative));

            if written
                || declared
                || claimants.contains(task.agent_id.as_str())
                || recorded.is_some_and(|ids| ids.contains(&task.id))
            {
                owners.push(task);
            }
        }
        match owners.as_slice() {
            [task] if claimants.iter().all(|owner| *owner == task.agent_id) => Ok(task.id.clone()),
            _ => Err(format!(
                "No unique live owner for {}. Choose a task explicitly: {}.",
                path.display(),
                self.operator_followup_tasks(mid).join(", ")
            )),
        }
    }

    pub(crate) fn remap_followup_notices(&mut self, remap: impl Fn(usize) -> Option<usize>) {
        for inbox in self.followups.values_mut() {
            inbox.notices.retain(|_, link| {
                let (Some(prompt), Some(message)) = (remap(link.prompt), remap(link.message))
                else {
                    return false;
                };
                link.prompt = prompt;
                link.message = message;
                true
            });
        }
    }

    /// Called synchronously after the operator prompt is added to chat.
    pub(crate) fn link_followup_notice(
        &mut self,
        state: &mut AppState,
        mid: &str,
        prompt: usize,
        reason: Option<&str>,
    ) {
        let Some(inbox) = self.followups.get_mut(mid) else {
            return;
        };
        let Some(receipt) = inbox.entries.last() else {
            return;
        };
        if inbox.notices.contains_key(&receipt.id) || !prompt_matches(state, receipt, prompt) {
            return;
        }
        let reason = reason.map(str::trim).filter(|s| !s.is_empty());
        let message = state.agents.messages.len();
        state.agents.messages.push(AgentMessage {
            at: timestamp_label(state),
            channel: AgentChannel::Agent,
            agent_id: Some("swarm".into()),
            mission_id: Some(mid.into()),
            text: notice_text(receipt, reason),
            prompt_msg_idx: Some(prompt),
            turn: None,
            kind: Some("followup-history".into()),
        });
        inbox.notices.insert(
            receipt.id.clone(),
            Notice {
                prompt,
                message,
                reason: reason.map(str::to_owned),
            },
        );
        crate::app::mark_mission_provenance_dirty(state, mid);
    }

    pub(crate) fn queue_operator_followup(
        &mut self,
        state: &AppState,
        mid: &str,
        target: Option<&str>,
        text: &str,
        source: Option<&Source>,
    ) -> Result<String, String> {
        let run = self.runs.get(mid).ok_or(
            "That mission is no longer running. Choose a live task or start a new mission.",
        )?;
        match run.stage {
            SwarmStage::Planning => return Err("The mission is planning. Keep the draft and choose a task when its DAG appears.".into()),
            SwarmStage::Proving | SwarmStage::Verifying | SwarmStage::Synthesizing => return Err("The mission is verifying or reporting. Its tasks are closed. Keep the draft for a new mission.".into()),
            SwarmStage::Executing => {}
        }
        if text.trim().is_empty() {
            return Err("Enter a follow-up before sending.".into());
        }
        let path_owner;
        let target = match (target, source) {
            (None, Some(evidence)) => {
                if evidence.revision.is_some() {
                    return Err("Choose a task explicitly for historical evidence.".into());
                }
                path_owner =
                    self.operator_followup_task_for_path(state, mid, Path::new(&evidence.path))?;
                Some(path_owner.as_str())
            }
            _ => target,
        };
        let id = target
            .or_else(|| self.only_operator_followup_task(mid))
            .ok_or_else(|| {
                format!(
                    "Choose a live task: {}.",
                    self.operator_followup_tasks(mid).join(", ")
                )
            })?;
        let task = run.tasks.iter().find(|t| t.id == id).ok_or_else(|| {
            format!(
                "Task {id} is not in this mission. Choose one of: {}.",
                self.operator_followup_tasks(mid).join(", ")
            )
        })?;
        let successor = if task.state.is_terminal() {
            Some(super::finished_followup::successor_tasks(run, task, text)?)
        } else {
            None
        };
        let recipient = successor.as_ref().map_or(task, |tasks| &tasks[0]);
        let inbox = self.followups.entry(mid.into()).or_insert_with(|| Inbox {
            id: unique_id(),
            root: run.spawn_cwd.clone(),
            entries: vec![],
            notices: HashMap::new(),
            confirmed_input: BTreeSet::new(),
            deferred_writers: Vec::new(),
            read_only_followups: BTreeSet::new(),
        });
        let receipt = Receipt {
            id: unique_id(),
            run_id: inbox.id.clone(),
            mission_id: mid.into(),
            task_id: recipient.id.clone(),
            agent_id: task.agent_id.clone(),
            text: text.into(),
            source: source.cloned(),
            status: Status::Pending,
            detail: successor.as_ref().map(|tasks| {
                format!(
                    "Continuation of {}; review assigned to {}",
                    task.id, tasks[1].agent_id
                )
            }),
        };
        save(&inbox.root, &receipt).map_err(|e| format!("Could not save follow-up: {e}"))?;
        let mut confirmation = notice_text(&receipt, None);
        if let Some([_, review]) = &successor {
            confirmation.push_str(&format!(
                " · {} reviews",
                super::compact_agent_display_id(&review.agent_id)
            ));
        }
        // A saved receipt names a worker. Never move its pending task,
        // or the separate reviewer promised in the confirmation.
        let run = self.runs.get_mut(mid).expect("validated active mission");
        // Reserve text, attached evidence, and the larger of the two
        // follow-up envelopes before fitting upstream reports on any retry.
        let source_bytes = receipt.source.as_ref().map_or(0, |s| {
            s.path.len()
                + s.revision.as_ref().map_or(0, |r| r.len())
                + s.hunk.as_ref().map_or(0, |h| h.len())
        });
        run.schedule.reserve_guidance(
            &receipt.task_id,
            receipt.text.len() + source_bytes + receipt.id.len() + receipt.task_id.len() + 128,
        );
        inbox.entries.push(receipt);
        if let Some(tasks) = successor {
            run.schedule.pin(&tasks[1].id);
            inbox.deferred_writers.push(tasks[0].id.clone());
            // Neither the answer nor its independent check authorizes a repair.
            if !tasks[0].writes {
                inbox
                    .read_only_followups
                    .extend(tasks.iter().map(|task| task.id.clone()));
            }
            run.tasks.extend(tasks);
        }
        Ok(confirmation)
    }

    pub(super) fn attach_followups(&mut self, state: &mut AppState, dispatch: &mut SwarmDispatch) {
        let mid = &dispatch.mission_id;
        let Some(run) = self.runs.get(mid) else {
            return;
        };
        if run.stage != SwarmStage::Executing {
            return;
        }
        let Some(task) = run
            .tasks
            .iter()
            .find(|t| t.agent_id == dispatch.agent_id && t.state == SwarmTaskState::Dispatched)
        else {
            return;
        };
        // The runner must see this exact final line in its original prompt.
        // Add it after any note payload so nested prior prompts cannot win.
        let nonce = unique_id();
        self.live_followups
            .bind(mid, &task.id, &task.agent_id, nonce.clone());
        let Some(inbox) = self.followups.get_mut(mid) else {
            dispatch
                .prompt
                .push_str(&format!("\n[nit-task-turn {nonce}]"));
            return;
        };
        for receipt in inbox
            .entries
            .iter_mut()
            .filter(|r| r.task_id == task.id && r.agent_id == task.agent_id)
        {
            match receipt.status {
                Status::Pending => {
                    state
                        .agents
                        .followup_workspaces
                        .entry(mid.clone())
                        .or_insert_with(|| run.spawn_cwd.clone());
                    dispatch.prompt.push_str(&format!(
                        "\n\n[nit-followup {}]\nOperator follow-up for task {}:\n",
                        receipt.id, task.id
                    ));
                }
                // Any continuation can start a fresh session, including a
                // second note after sign-off. Preserve guidance in order.
                Status::Delivered => dispatch.prompt.push_str(
                    "\n\nEarlier operator guidance for this task. Preserve it without repeating completed actions.\n",
                ),
                _ => continue,
            }
            dispatch.prompt.push_str(&receipt.text);
            if let Some(source) = &receipt.source {
                dispatch
                    .prompt
                    .push_str(&format!("\nSource: {}", source.path));
                if let Some(rev) = &source.revision {
                    dispatch.prompt.push_str(&format!(" at {rev}"));
                }
                if let Some(hunk) = &source.hunk {
                    dispatch.prompt.push_str(&format!("\n{hunk}"));
                }
            }
            if receipt.status == Status::Delivered {
                continue;
            }
            transition(
                &inbox.root,
                &inbox.notices,
                receipt,
                Status::Submitted,
                "Included in the outbound task turn; awaiting provider completion",
                state,
            );
        }
        dispatch
            .prompt
            .push_str(&format!("\n[nit-task-turn {nonce}]"));
    }

    pub(super) fn provider_input(&mut self, mid: &str, agent: &str, ids: &[String]) {
        if let Some(inbox) = self.followups.get_mut(mid) {
            inbox.confirmed_input.extend(
                inbox
                    .entries
                    .iter()
                    .filter(|r| {
                        r.status == Status::Submitted && r.agent_id == agent && ids.contains(&r.id)
                    })
                    .map(|r| r.id.clone()),
            );
        }
    }

    pub(super) fn awaiting_provider_input(&self, mid: &str, agent: &str) -> bool {
        self.followups.get(mid).is_some_and(|inbox| {
            inbox.entries.iter().any(|r| {
                r.agent_id == agent
                    && r.status == Status::Submitted
                    && !inbox.confirmed_input.contains(&r.id)
            })
        })
    }

    pub(super) fn finish_followup_turn(
        &mut self,
        state: &mut AppState,
        mid: &str,
        agent: &str,
        success: bool,
        message: &str,
    ) -> Option<SwarmDispatch> {
        let inbox = self.followups.get_mut(mid)?;
        let run = self.runs.get_mut(mid)?;
        if run.stage != SwarmStage::Executing {
            return None;
        }
        let index = run.tasks.iter().position(|t| {
            t.agent_id == agent
                && matches!(
                    t.state,
                    SwarmTaskState::Dispatched | SwarmTaskState::Running
                )
        })?;
        let task = &run.tasks[index];
        let mut pending = false;
        for r in inbox
            .entries
            .iter_mut()
            .filter(|r| r.task_id == task.id && r.agent_id == agent)
        {
            if matches!(r.status, Status::Submitted | Status::Accepted) {
                if success {
                    run.mail.updated_by_operator.insert(task.id.clone());
                    transition(
                        &inbox.root,
                        &inbox.notices,
                        r,
                        Status::Delivered,
                        "Provider completed the turn containing this follow-up",
                        state,
                    )
                } else {
                    transition(
                        &inbox.root,
                        &inbox.notices,
                        r,
                        Status::Failed,
                        "Provider turn failed; inspect the run before resending",
                        state,
                    )
                }
            }
            pending |= r.status == Status::Pending;
        }
        // Let the normal sign-off path retain drafts and enforce the retry
        // limit. attach_followups includes pending notes on any continuation.
        if !pending || !success || super::detect_incomplete_signoff(message).is_some() {
            return None;
        }
        // A signed writer must deliver its files before taking the note.
        if task.writes {
            let artifacts = super::parse_task_artifacts(&task.id, message);
            if super::delivery::failure(&run.spawn_cwd, task, message, artifacts.as_ref()).is_some()
            {
                return None;
            }
        }
        super::evidence::refresh(run);
        let previous = format!("\n\nContinue this same task with the operator follow-up. Preserve prior work and return the required final handoff. Previous turn output:\n{}", super::truncate_chars(message, 8000));
        let room = super::input::room(Some(state), agent).saturating_sub(previous.len());
        let mut prompt = dispatch_task_prompt_with_room(run, index, room);
        let task = &run.tasks[index];
        prompt.push_str(&previous);
        let dispatch = SwarmDispatch {
            read_only: !task.writes,
            mission_id: mid.into(),
            agent_id: agent.into(),
            task_role: task.role.clone(),
            prompt,
        };
        run.tasks[index].state = SwarmTaskState::Dispatched;
        Some(dispatch)
    }

    pub(super) fn close_undelivered(&mut self, state: &mut AppState, mid: &str) {
        // The inbox closes before verification and synthesis. Keep the
        // workspace until the mission itself ends, even without an inbox.
        if !self.runs.contains_key(mid) {
            state.agents.followup_workspaces.remove(mid);
        }
        let active = self
            .runs
            .get(mid)
            .filter(|run| run.stage == SwarmStage::Executing);
        if active.is_none() {
            self.live_followups.close(mid);
            self.task_writes.remove(mid);
        }
        let Some(inbox) = self.followups.get_mut(mid) else {
            return;
        };
        for r in inbox.entries.iter_mut().filter(|r| {
            matches!(
                r.status,
                Status::Pending | Status::Submitted | Status::Steering | Status::Accepted
            )
        }) {
            if !active.is_some_and(|run| {
                run.tasks.iter().any(|t| {
                    t.id == r.task_id && t.agent_id == r.agent_id && !t.state.is_terminal()
                })
            }) {
                let status = if r.status == Status::Steering {
                    Status::Unknown
                } else {
                    Status::Failed
                };
                transition(
                    &inbox.root,
                    &inbox.notices,
                    r,
                    status,
                    "Target task ended before delivery was confirmed; recover the receipt to resend",
                    state,
                );
            }
        }
        if active.is_none() {
            self.followups.remove(mid);
        }
    }
}

#[cfg(test)]
#[path = "../tests/operator_followups.rs"]
mod tests;
