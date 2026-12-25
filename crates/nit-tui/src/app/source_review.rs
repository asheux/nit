//! Source reports and post-turn event handling. Only claim and arbiter
//! interventions can dispatch a corrective prompt here.

use crate::claude_runner::ClaudeRunner;
use crate::codex_runner::CodexRunner;
use crate::vitals::VitalsState;
use nit_core::{AppState, ARBITER_RETRY_LIMIT};

use super::*;

/// A worker can return after an operator has cancelled and reused a lane.
/// Scope each cancellation to work submitted before it, even for direct
/// chats where two consecutive turns both have no mission ID.
#[derive(Default)]
pub(crate) struct RetryCancellations {
    epoch: std::cell::Cell<u64>,
    cancelled: std::cell::RefCell<std::collections::HashMap<String, u64>>,
}

impl RetryCancellations {
    pub(crate) fn epoch(&self) -> u64 {
        self.epoch.get()
    }

    fn advance(&self) -> u64 {
        let epoch = self.epoch.get().saturating_add(1);
        self.epoch.set(epoch);
        epoch
    }

    pub(crate) fn cancel(&self, agent_id: &str) {
        let epoch = self.advance();
        self.cancelled.borrow_mut().insert(agent_id.into(), epoch);
    }

    pub(crate) fn cancelled_since(&self, agent_id: &str, epoch: u64) -> bool {
        self.cancelled
            .borrow()
            .get(agent_id)
            .is_some_and(|&last| last > epoch)
    }
}

/// Only the swarm scheduler can authorize a new writer for a mission.
/// An asynchronous result may arrive after a lane has changed assignments,
/// so check both the original mission and the current destination.
pub(super) fn swarm_owns_retry(state: &AppState, agent_id: &str, origin: Option<&str>) -> bool {
    let current = state
        .agents
        .agents_get(agent_id)
        .and_then(|lane| lane.current_mission.as_deref());
    state
        .agents
        .missions
        .iter()
        .any(|m| m.swarm && (origin == Some(m.id.as_str()) || current == Some(m.id.as_str())))
}

/// Drain pending claim-violation retries queued by `agent_bus` on FileWrite
/// conflict. Claim corrections and arbiter interventions share a per-agent budget.
pub(super) fn drain_pending_claim_retries(
    state: &mut AppState,
    vitals: &mut VitalsState,
    codex: &CodexRunner,
    claude: &ClaudeRunner,
) {
    while let Some(req) = state.pending_claim_retries.pop() {
        // The substrate already recorded the conflict. Keep it advisory
        // on swarm lanes instead of queuing an untracked writing turn.
        if swarm_owns_retry(state, &req.agent_id, None) {
            state
                .agents
                .diag_events
                .push(nit_core::AgentDiagnosticEvent {
                    severity: nit_core::AgentAlertSeverity::Warn,
                    source: "substrate".into(),
                    message: format!(
                        "[{}] wrote {} under {}'s {} claim. {}",
                        compact_agent_id_for_log(&req.agent_id),
                        req.path.display(),
                        compact_agent_id_for_log(&req.conflicting_holder),
                        req.conflicting_kind,
                        req.conflicting_rationale,
                    ),
                    at: timestamp_label(state),
                });
            state.agents.note_event();
            continue;
        }
        // Per-agent budget: only the violating agent's counter is checked
        // and incremented. Another agent's exhausted budget must not block
        // this agent's retry (the bug that made parallel swarms appear to
        // retry sequentially).
        let count = state
            .genome_retry_counts
            .get(&req.agent_id)
            .copied()
            .unwrap_or(0);
        if count >= ARBITER_RETRY_LIMIT {
            continue;
        }
        let new_count = count.saturating_add(1);
        state
            .genome_retry_counts
            .insert(req.agent_id.clone(), new_count);
        state
            .agents
            .diag_events
            .push(nit_core::AgentDiagnosticEvent {
                severity: nit_core::AgentAlertSeverity::Warn,
                source: "substrate".into(),
                message: format!(
                    "[{}] claim-retry {new_count}/{ARBITER_RETRY_LIMIT} (wrote {}, blocked by {})",
                    compact_agent_id_for_log(&req.agent_id),
                    req.path.display(),
                    compact_agent_id_for_log(&req.conflicting_holder),
                ),
                at: timestamp_label(state),
            });
        let prompt = format!(
            "CLAIM VIOLATION: you wrote to {} but {} holds an {} claim. Rationale: {}. Back off and coordinate — choose a different file or wait for the claim to expire.",
            req.path.display(),
            req.conflicting_holder,
            req.conflicting_kind,
            req.conflicting_rationale,
        );
        dispatch_agent_prompt(
            state,
            vitals,
            Some(codex),
            Some(claude),
            req.agent_id,
            None,
            prompt,
        );
    }
}

/// Drain `pending_interventions` by actuating each queued arbiter
/// intervention. Modeled on `drain_pending_claim_retries`:
/// - Shares `ARBITER_RETRY_LIMIT` / `state.genome_retry_counts` as the budget.
/// - `EmitSignalOnly` interventions are consumed without dispatch — the
///   signal was emitted by `apply_interventions` already.
/// - `RedispatchWithEscalatedPrompt` dispatches to the chosen recipient:
///   AgentPair -> `chosen_recipient` payload field (fallback: larger id);
///   Agent     -> that agent_id;
///   Mission / Global -> consumed without dispatch (no single recipient).
pub(super) fn drain_pending_interventions(
    state: &mut AppState,
    vitals: &mut VitalsState,
    codex: &CodexRunner,
    claude: &ClaudeRunner,
) {
    while let Some(iv) = state.pending_interventions.pop() {
        let prompt = match iv.kind {
            nit_core::InterventionKind::EmitSignalOnly => continue,
            nit_core::InterventionKind::RedispatchWithEscalatedPrompt { prompt } => prompt,
        };
        let recipient = match &iv.target {
            nit_core::InterventionTarget::Agent { agent_id } => Some(agent_id.clone()),
            nit_core::InterventionTarget::AgentPair { a, b } => iv
                .payload
                .get("chosen_recipient")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .or_else(|| Some(if a > b { a.clone() } else { b.clone() })),
            nit_core::InterventionTarget::Mission { .. } | nit_core::InterventionTarget::Global => {
                None
            }
        };
        let Some(agent_id) = recipient else {
            continue;
        };
        // The intervention signal remains visible to the team.
        if swarm_owns_retry(state, &agent_id, None) {
            state
                .agents
                .diag_events
                .push(nit_core::AgentDiagnosticEvent {
                    severity: nit_core::AgentAlertSeverity::Warn,
                    source: "arbiter".into(),
                    message: format!("[{}] {}", compact_agent_id_for_log(&agent_id), iv.rationale,),
                    at: timestamp_label(state),
                });
            state.agents.note_event();
            continue;
        }
        // Per-agent budget (parallel-safe): skip only this recipient's
        // overflowing intervention, not every pending intervention.
        let count = state
            .genome_retry_counts
            .get(&agent_id)
            .copied()
            .unwrap_or(0);
        if count >= ARBITER_RETRY_LIMIT {
            continue;
        }
        let new_count = count.saturating_add(1);
        state
            .genome_retry_counts
            .insert(agent_id.clone(), new_count);
        state
            .agents
            .diag_events
            .push(nit_core::AgentDiagnosticEvent {
                severity: nit_core::AgentAlertSeverity::Warn,
                source: "arbiter".into(),
                message: format!(
                    "[{}] intervention retry {new_count}/{ARBITER_RETRY_LIMIT} — {}",
                    compact_agent_id_for_log(&agent_id),
                    iv.rationale,
                ),
                at: timestamp_label(state),
            });
        dispatch_agent_prompt(
            state,
            vitals,
            Some(codex),
            Some(claude),
            agent_id,
            None,
            prompt,
        );
    }
}

pub(super) fn maybe_compute_genome_report(
    state: &mut AppState,
    genome: &crate::genome_worker::GenomeWorker,
) {
    let file_path = match state.editor_buffer().path().cloned() {
        Some(p) => p,
        None => return,
    };
    // Genome metrics are only meaningful for code. Skip markdown, config,
    // and plaintext so the editor buffer eval doesn't repopulate the cache
    // with files the workspace scan deliberately excluded.
    if !crate::workspace_scan::is_code_file(&file_path) {
        return;
    }
    if state.genome_reports.contains_key(&file_path) {
        return;
    }
    if state.genome_computing {
        return; // Already dispatched, waiting for result.
    }
    let text = state.editor_buffer().content_as_string();
    state.genome_computing = genome.evaluate_editor(file_path, text);
}

// Append the genome landscape to shadow-agent dispatches (single-agent mode)
// that play the propose / judge / review role. Scope falls back to the
// currently-focused editor buffer path, since shadow has no declared
// `scope_files` like swarm missions do.
pub(super) fn augment_shadow_prompt_with_landscape(
    state: &AppState,
    dispatch: &mut crate::shadow::ShadowDispatch,
) {
    let Some((_, _, role)) = crate::shadow::parse_shadow_lane_id(&dispatch.agent_id) else {
        return;
    };
    // Map shadow roles to the landscape-framing roles used for swarm.
    let landscape_role = match role {
        "propose-a" | "propose-b" => "propose",
        "judge" => "judge",
        "review" => "integrate",
        _ => return,
    };
    let Some(path) = state.editor_buffer().path() else {
        return;
    };
    let rel = path
        .strip_prefix(&state.workspace_root)
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned();
    let scope: Vec<String> = vec![rel];
    let Some(section) =
        crate::app::dispatch::build_propose_genome_landscape(state, &scope, Some(landscape_role))
    else {
        return;
    };
    dispatch.prompt.push_str(&section);
}

pub(super) fn dispatch_shadow_outcome(
    state: &mut AppState,
    vitals: &mut VitalsState,
    codex: &CodexRunner,
    claude: &ClaudeRunner,
    mut dispatch: crate::shadow::ShadowDispatch,
) {
    // Shadow (single-agent) mode mirrors the swarm propose/judge/review
    // landscape injection. Scope is the currently-focused editor buffer —
    // shadow has no declared scope_files like swarm missions do. Silent
    // no-op when the editor buffer has no path or no genome report exists.
    augment_shadow_prompt_with_landscape(state, &mut dispatch);

    let is_claude = state
        .agents
        .agents
        .iter()
        .find(|lane| lane.id == dispatch.agent_id)
        .is_some_and(|lane| lane.is_claude());

    // Bypass dispatch_agent_prompt when the target is busy: its enqueue path
    // drops prompt_msg_idx, which would misattribute the next completing turn
    // to the shadow prompt. Route through enqueue_*_turn directly so the idx
    // rides on the queue entry and is applied when the turn actually starts.
    if crate::swarm::is_agent_busy(state, &dispatch.agent_id) {
        if is_claude {
            enqueue_claude_turn(
                state,
                vitals,
                Some(dispatch.agent_id),
                dispatch.mission_id,
                dispatch.prompt.into(),
                dispatch.prompt_msg_idx,
            );
        } else {
            enqueue_codex_turn(
                state,
                vitals,
                Some(dispatch.agent_id),
                dispatch.mission_id,
                dispatch.prompt.into(),
                dispatch.prompt_msg_idx,
            );
        }
        return;
    }

    if let Some(idx) = dispatch.prompt_msg_idx {
        state.genome_retry_counts.remove(&dispatch.agent_id);
        if is_claude {
            state
                .agents
                .claude_turn_prompt_idx
                .insert(dispatch.agent_id.clone(), idx);
        } else {
            state
                .agents
                .codex_turn_prompt_idx
                .insert(dispatch.agent_id.clone(), idx);
        }
    }
    dispatch_agent_prompt(
        state,
        vitals,
        Some(codex),
        Some(claude),
        dispatch.agent_id,
        dispatch.mission_id,
        dispatch.prompt,
    );
}

/// Dispatch authoritative genome evaluations to background threads after a turn completes.
/// Each modified file is sent to the genome worker; results stream back to `drain_genome_results`.
pub(super) fn dispatch_turn_genome_evals(
    state: &mut AppState,
    genome: &crate::genome_worker::GenomeWorker,
    agent_id: &str,
    mission_id: &Option<String>,
) {
    if !state.settings.genome.genome_context_enabled {
        return;
    }

    // File watcher events do not identify a writer. Limit the batch to
    // source files explicitly attributed to this agent by the runner.
    let Some(modified) = state.genome_turn_modified.get(agent_id) else {
        return;
    };
    // Mission IDs may repeat across turns, including direct chat with no ID.
    state.genome_eval_batches.remove(agent_id);
    let submission_epoch = genome.cancellations.advance();
    let pending = modified
        .iter()
        .filter(|path| crate::workspace_scan::is_code_file(path))
        .filter(|path| {
            genome.evaluate_turn_from_disk((*path).clone(), agent_id.to_owned(), mission_id.clone())
        })
        .count();
    if pending > 0 {
        let batch = state
            .genome_eval_batches
            .entry(agent_id.to_owned())
            .or_default();
        batch.submission_epoch = submission_epoch;
        batch.pending = pending;
        batch.mission_id = mission_id.clone();
    }
}

// Open editor buffers may be outside the workspace or in excluded directories.
// Keep this observation separate from FileWrite, claims and verification.
pub(super) fn note_source_activity(state: &mut AppState, path: &Path) {
    if state.agents.active_turns.is_empty() {
        return;
    }
    let Ok(relative) = path.strip_prefix(&state.workspace_root) else {
        return;
    };
    if crate::file_watcher::is_trackable_source(relative)
        && relative.parent().is_some_and(|parent| {
            parent.iter().all(|part| {
                !crate::file_watcher::is_excluded_directory(
                    &part.to_string_lossy(),
                    &state.gitignored_dirs,
                )
            })
        })
    {
        state.last_source_change_seen = Some(Instant::now());
    }
}

/// Drain file-watcher events: reload buffers whose files changed on disk
/// and feed every change into the workspace-scan runtime for genome cache
/// invalidation. The scan driver handles scope checks (workspace root,
/// gitignore, IGNORED_DIRS) and enqueueing re-evals via `GenomeWorker`.
pub(super) fn drain_file_watcher(
    state: &mut AppState,
    syntax: &mut SyntaxRuntime,
    watcher: &FileWatcher,
    workspace_scan: &mut crate::workspace_scan::WorkspaceScanRuntime,
    mut source_watch: Option<&mut super::startup_source::SourceWatch>,
) {
    while let Ok(changed_path) = watcher.events.try_recv() {
        note_source_activity(state, &changed_path);
        if let Some(watch) = source_watch.as_deref_mut() {
            watch.changed(state, &changed_path);
        }
        // Reindex lazily. A burst of saves must not start background searches.
        state.fuzzy_search.invalidate_paths();
        // Reload any open editor buffer that matches.
        for buf_idx in 0..state.buffers.len() {
            let matches = state.buffers[buf_idx]
                .path()
                .map(|p| *p == changed_path)
                .unwrap_or(false);
            if matches {
                match state.buffers[buf_idx].reload_if_clean() {
                    nit_core::buffer::ReloadOutcome::Reloaded => {
                        syntax.note_buffer_change(buf_idx, &mut state.buffers[buf_idx]);
                    }
                    nit_core::buffer::ReloadOutcome::Conflict => {
                        state.status = Some(format!(
                            "{} changed on disk. Check the file before saving this buffer.",
                            changed_path.display()
                        ));
                    }
                    nit_core::buffer::ReloadOutcome::Unchanged => {}
                }
            }
        }

        // Route every change through the workspace-scan runtime — unconditional.
        // Agent-turn guards were removed so external editor writes also keep
        // the cached genome landscape fresh.
        workspace_scan.note_change(state, changed_path);
    }
}

fn source_review(report: &nit_core::GenomeReport) -> String {
    if let Some(reason) = report
        .recommendations
        .iter()
        .find(|r| r.metric == "analysis_unavailable")
    {
        return reason.message.clone();
    }
    let count = report.function_scores.len();
    let noun = if count == 1 { "function" } else { "functions" };
    format!("source review · {count} {noun} detected")
}

/// Source reports never dispatch commands. Even an unreadable file must
/// release its pending slot so the rest of the batch can finish.
pub(super) fn drain_genome_results(
    state: &mut AppState,
    genome: &crate::genome_worker::GenomeWorker,
    workspace_scan: &mut crate::workspace_scan::WorkspaceScanRuntime,
) {
    while let Ok(result) = genome.rx.try_recv() {
        let path = result.path;
        if result.workspace_scan {
            workspace_scan.note_completed(&path);
        }
        if result.editor_open {
            state.genome_computing = false;
            if state.editor_buffer().path() == Some(&path)
                && state.gate_monitor_sub_view == nit_core::GateMonitorSubView::Stats
            {
                state.gate_monitor_scroll = 0;
            }
            if let Some(report) = result.report {
                state.genome_reports.entry(path).or_insert(report);
            }
            continue;
        }
        if let Some(id) = result.agent_id.as_ref() {
            if genome
                .cancellations
                .cancelled_since(id, result.submission_epoch)
                || state.genome_eval_batches.get(id).is_none_or(|batch| {
                    batch.mission_id != result.mission_id
                        || batch.submission_epoch != result.submission_epoch
                })
            {
                // Do not let an old batch seed the cache for a new turn.
                continue;
            }
        }
        if let Some(report) = result.report {
            if result.save_eval {
                state.status = Some(format!("Saved — {}", source_review(&report)));
            }
            let ws = state.workspace_root.clone();
            let snapshot = report.clone();
            std::thread::Builder::new()
                .name("genome-persist".into())
                .spawn(move || nit_core::agent_bus::persist_genome_report(&ws, &snapshot))
                .ok();
            state.genome_reports.insert(path, report);
        } else {
            state.genome_reports.remove(&path);
        }
        if let Some(id) = result.agent_id {
            finish_file(state, &id);
        }
    }
}

fn finish_file(state: &mut AppState, agent_id: &str) {
    let Some(batch) = state.genome_eval_batches.get_mut(agent_id) else {
        return;
    };
    batch.pending = batch.pending.saturating_sub(1);
    if batch.pending != 0 {
        return;
    }
    state.genome_eval_batches.remove(agent_id);
    let mut summaries: Vec<_> = state
        .genome_turn_modified
        .get(agent_id)
        .into_iter()
        .flatten()
        .filter_map(|path| {
            let report = state.genome_reports.get(path)?;
            Some(format!("{} — {}", path.display(), source_review(report)))
        })
        .collect();
    summaries.sort();
    state.last_genome_diff = (!summaries.is_empty()).then(|| summaries.join("\n"));
}
