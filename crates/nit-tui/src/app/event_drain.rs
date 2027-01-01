//! Per-event side-effect pipeline shared by the single-pane runner and
//! the multipane runtime. Centralising the pipeline here is the only
//! practical way to keep the two surfaces converged after a multipane
//! regression that left swarms stuck post-planner because every step
//! after `event.apply(state)` was being skipped.
//!
//! Callers hand events in one at a time after `super::event_coalesce`
//! has dropped dominated heartbeats from the per-tick batch. The
//! pipeline ordering is load-bearing — see inline comments. The
//! `genome_worker` argument is `None` for multipane.
use nit_core::verification::{MAX_TURN_PATHS, MAX_VERIFICATION_TURNS};
use nit_core::{AgentBusEvent, AppState};

use super::dispatch::{
    apply_claude_event, augment_dispatch_prompt_with_landscape, claude_session_context_not_found,
    clear_claude_session_context_for_agent, clear_codex_thread_context_for_agent,
    codex_thread_context_not_found, dispatch_swarm_prompt, maybe_dispatch_next_queued_claude_turn,
    maybe_dispatch_next_queued_codex_turn,
};
use super::popup_keys::maybe_follow_swarm_artifact_in_popup;
use super::source_review::{
    dispatch_shadow_outcome, dispatch_turn_genome_evals, drain_pending_claim_retries,
    drain_pending_interventions,
};
use super::vitals_log::record_agent_bus_vitals;
use crate::claude_runner::ClaudeRunner;
use crate::codex_runner::CodexRunner;
use crate::compile_gate_worker::CompileGateWorker;
use crate::genome_worker::GenomeWorker;
use crate::shadow::ShadowRuntime;
use crate::swarm::SwarmRuntime;
use crate::vitals::VitalsState;
use crate::widgets::agent_ops_view;

/// Whether the caller should mark the next render dirty after this
/// drain. Today every drain returns `redraw: true`; the field exists so
/// future variants (e.g. a no-op event class) can opt out without
/// changing the signature.
#[derive(Clone, Copy, Debug, Default)]
pub struct EventDrainOutcome {
    pub redraw: bool,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn drain_codex_event(
    state: &mut AppState,
    vitals: &mut VitalsState,
    codex: &CodexRunner,
    claude: &ClaudeRunner,
    swarm: &mut SwarmRuntime,
    shadow: &mut ShadowRuntime,
    genome_worker: Option<&GenomeWorker>,
    compile_gate: Option<&CompileGateWorker>,
    event: AgentBusEvent,
) -> EventDrainOutcome {
    if swarm.defer_terminal_for_live_followup(&event) {
        return EventDrainOutcome::default();
    }
    drain_event_inner(
        state,
        vitals,
        codex,
        claude,
        swarm,
        shadow,
        genome_worker,
        compile_gate,
        event,
        pending_codex_thread_clear,
        |state, event| event.apply(state),
        clear_codex_thread_context_for_agent,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn drain_claude_event(
    state: &mut AppState,
    vitals: &mut VitalsState,
    codex: &CodexRunner,
    claude: &ClaudeRunner,
    swarm: &mut SwarmRuntime,
    shadow: &mut ShadowRuntime,
    genome_worker: Option<&GenomeWorker>,
    compile_gate: Option<&CompileGateWorker>,
    event: AgentBusEvent,
) -> EventDrainOutcome {
    drain_event_inner(
        state,
        vitals,
        codex,
        claude,
        swarm,
        shadow,
        genome_worker,
        compile_gate,
        event,
        pending_claude_session_clear,
        apply_claude_event,
        clear_claude_session_context_for_agent,
    )
}

#[allow(clippy::too_many_arguments)]
fn drain_event_inner(
    state: &mut AppState,
    vitals: &mut VitalsState,
    codex: &CodexRunner,
    claude: &ClaudeRunner,
    swarm: &mut SwarmRuntime,
    shadow: &mut ShadowRuntime,
    genome_worker: Option<&GenomeWorker>,
    compile_gate: Option<&CompileGateWorker>,
    event: AgentBusEvent,
    pending_clear: impl FnOnce(&AgentBusEvent) -> Option<(String, Option<String>)>,
    apply_fn: impl FnOnce(&mut AppState, &AgentBusEvent),
    do_clear: impl FnOnce(&mut AppState, &str, Option<&str>),
) -> EventDrainOutcome {
    // The bus protects its own state. Skip UI and runner side effects as
    // well, including verification of a different conversation's edits.
    if event.is_stale_terminal(state) {
        return EventDrainOutcome::default();
    }
    swarm.chat_steers.event(state, &event);
    record_agent_bus_vitals(vitals, &event);
    let terminal = match &event {
        AgentBusEvent::TurnCompleted {
            agent_id,
            mission_id,
            ..
        }
        | AgentBusEvent::TurnFailed {
            agent_id,
            mission_id,
            ..
        } => Some((agent_id.as_str(), mission_id)),
        _ => None,
    };
    // Applying the terminal consumes active_turns. Capture ownership first,
    // before a queued follow-up can reserve the same lane.
    let started = terminal.filter(|(agent, _)| started_turn(state, agent, &event));
    let pinned_popup_ref = snapshot_pinned_popup_ref(state, swarm, &event);
    let pending = pending_clear(&event);

    apply_fn(state, &event);

    // The runners report an operator stop via TurnFailed. Partial writes
    // must not turn that stop into an automatic repair, even if an older
    // background check completes after this lane has been reused.
    let cancelled = match &event {
        AgentBusEvent::TurnFailed {
            agent_id, message, ..
        } if nit_core::agent_bus::is_soft_cancel(message) => {
            if let Some(genome) = genome_worker {
                genome.cancellations.cancel(agent_id);
                state.genome_eval_batches.remove(agent_id);
                state.genome_turn_active.remove(agent_id);
            }
            if let Some(gate) = compile_gate {
                gate.cancel(agent_id);
            }
            true
        }
        _ => false,
    };

    // Take a copy before a follow-up or clone cleanup can reuse the lane.
    let completed = started.filter(|_| !cancelled);
    if let Some((agent, _)) = completed.filter(|_| state.verification.enabled) {
        capture_verification_turn(state, agent);
    }
    if let Some((agent, _)) = terminal {
        state.verification.turn_hints.remove(agent);
        state.verification.turn_observations.remove(agent);
    }

    if let Some((agent_id, mission_id)) = pending {
        do_clear(state, agent_id.as_str(), mission_id.as_deref());
    }

    drain_pending_claim_retries(state, vitals, codex, claude);
    drain_pending_interventions(state, vitals, codex, claude);

    let swarm_outcome = swarm.handle_event_outcome(state, &event);
    maybe_follow_swarm_artifact_in_popup(state, swarm, swarm_outcome.artifact_focus.as_ref());
    for mut dispatch in swarm_outcome.dispatches {
        augment_dispatch_prompt_with_landscape(state, swarm, &mut dispatch);
        dispatch_swarm_prompt(state, vitals, Some(codex), Some(claude), dispatch);
    }
    drain_shadow_outcome(state, vitals, codex, claude, shadow, &event);

    if terminal.is_some() {
        maybe_dispatch_next_queued_codex_turn(state, vitals, Some(codex));
        maybe_dispatch_next_queued_claude_turn(state, vitals, Some(claude));
        cleanup_chat_clone_for_finished_event(state, &event);
    }
    // A failed writer can leave real edits behind. Keep checking them.
    if let Some((agent, mission)) = completed.filter(|(agent, _)| {
        state
            .genome_turn_modified
            .get(*agent)
            .is_some_and(|files| !files.is_empty())
    }) {
        if let Some(genome) = genome_worker {
            dispatch_turn_genome_evals(state, genome, agent, mission);
        }
        // Cargo can execute build scripts outside the provider sandbox.
        // Inferred teams must never trigger it.
        if let Some(gate) = compile_gate.filter(|_| {
            !mission
                .as_deref()
                .is_some_and(|mid| swarm.is_inferred_mission(mid))
        }) {
            super::compile_gate::maybe_dispatch_compile_check(state, gate, agent, mission);
        }
    }

    re_resolve_pinned_popup_ref(state, swarm, pinned_popup_ref.as_ref());
    EventDrainOutcome { redraw: true }
}

fn capture_verification_turn(state: &mut AppState, agent: &str) {
    // The bus also recognizes transport cancellations on TurnFailed.
    if state.agents.messages.last().is_some_and(|message| {
        message.agent_id.as_deref() == Some(agent)
            && message
                .turn
                .as_ref()
                .is_some_and(|t| t.outcome == nit_core::state::TurnOutcome::Aborted)
    }) {
        return;
    }
    let writes = state.genome_turn_modified.get(agent).into_iter().flatten();
    let hints = state.verification.turn_hints.get(agent);
    let root = &state.workspace_root;
    let mut paths = std::collections::BTreeSet::new();
    let mut truncated = hints.is_some_and(|turn| turn.truncated);
    for path in writes.chain(hints.into_iter().flat_map(|turn| &turn.paths)) {
        let absolute = root.join(path);
        let Ok(relative) = absolute.strip_prefix(root) else {
            continue;
        };
        // Lexical checks only. The source worker validates physical paths
        // and reads the saved bytes away from the UI thread.
        if !crate::file_watcher::is_verification_file(relative)
            || relative.parent().is_none_or(|parent| {
                parent.iter().any(|part| {
                    crate::file_watcher::is_excluded_directory(
                        &part.to_string_lossy(),
                        &state.gitignored_dirs,
                    )
                })
            })
        {
            continue;
        }
        paths.insert(absolute);
        if paths.len() > MAX_TURN_PATHS {
            paths.pop_last();
            truncated = true;
            break;
        }
    }
    // Queue proofs independently. Dropping a scan under load must never
    // lose a proof request, and draining the scan later must not repeat it.
    let panel = &mut state.verification;
    if let Some(observation) = panel.turn_observations.remove(agent) {
        // Provider queues drain independently. The last message read can
        // describe an older edit. Let the watcher match the actual bytes.
        let pending = &mut panel.pending_observations;
        if !pending.contains(&observation) {
            if pending.len() == MAX_VERIFICATION_TURNS {
                pending.remove(0);
            }
            pending.push(observation);
        }
    } else {
        panel.agent_proof_requested |= paths.iter().any(|p| panel.watched_paths.contains(p));
    }
    if paths.is_empty() {
        return;
    }
    let agent = crate::swarm::compact_agent_display_id(agent)
        .chars()
        .take(40)
        .map(|c| if c.is_ascii_graphic() { c } else { '_' })
        .collect();
    let pending = &mut state.verification.pending_turns;
    if pending.len() >= MAX_VERIFICATION_TURNS {
        pending.pop_front();
        truncated = true;
    }
    pending.push_back(nit_core::verification::VerificationTurn {
        agent,
        paths: paths.into_iter().collect(),
        truncated,
    });
}

fn snapshot_pinned_popup_ref(
    state: &AppState,
    swarm: &SwarmRuntime,
    event: &AgentBusEvent,
) -> Option<agent_ops_view::ArtifactsPopupRef> {
    if !state.agents.artifacts_popup_open {
        return None;
    }
    // Pinning and resolving can each rebuild the entire mission's artifact
    // list. Live status updates never reorder it. Queued retries and
    // interventions can still dispatch a turn during the same event.
    if matches!(
        event,
        AgentBusEvent::TurnHeartbeat { .. }
            | AgentBusEvent::TurnProgress { .. }
            | AgentBusEvent::TurnStage { .. }
    ) && state.pending_claim_retries.is_empty()
        && state.pending_interventions.is_empty()
    {
        return None;
    }
    agent_ops_view::artifacts_popup_ref(state, swarm, state.agents.ops_viewport_width)
}

fn re_resolve_pinned_popup_ref(
    state: &mut AppState,
    swarm: &SwarmRuntime,
    pinned: Option<&agent_ops_view::ArtifactsPopupRef>,
) {
    let Some(pinned) = pinned else {
        return;
    };
    if let Some(idx) = agent_ops_view::artifacts_card_index_for_popup_ref(
        state,
        Some(swarm),
        state.agents.ops_viewport_width,
        pinned,
    ) {
        state.agents.artifacts_selected = idx;
    }
}

fn pending_codex_thread_clear(event: &AgentBusEvent) -> Option<(String, Option<String>)> {
    match event {
        AgentBusEvent::TurnFailed {
            agent_id,
            mission_id,
            message,
            ..
        } if codex_thread_context_not_found(message) => {
            Some((agent_id.clone(), mission_id.clone()))
        }
        _ => None,
    }
}

fn pending_claude_session_clear(event: &AgentBusEvent) -> Option<(String, Option<String>)> {
    match event {
        AgentBusEvent::TurnFailed {
            agent_id,
            mission_id,
            message,
            ..
        } if claude_session_context_not_found(message) => {
            Some((agent_id.clone(), mission_id.clone()))
        }
        _ => None,
    }
}

fn drain_shadow_outcome(
    state: &mut AppState,
    vitals: &mut VitalsState,
    codex: &CodexRunner,
    claude: &ClaudeRunner,
    shadow: &mut ShadowRuntime,
    event: &AgentBusEvent,
) {
    let shadow_outcome = shadow.handle_event_outcome(state, event);
    for dispatch in shadow_outcome.dispatches {
        dispatch_shadow_outcome(state, vitals, codex, claude, dispatch);
    }
}

fn cleanup_chat_clone_for_finished_event(state: &mut AppState, event: &AgentBusEvent) {
    if let AgentBusEvent::TurnCompleted { agent_id, .. }
    | AgentBusEvent::TurnFailed { agent_id, .. } = event
    {
        crate::swarm::cleanup_idle_chat_clone(state, agent_id);
    }
}

// A lane reserved for a queued or rejected turn can still hold the
// previous writer's edits until TurnStarted clears them.
fn started_turn(state: &AppState, agent: &str, event: &AgentBusEvent) -> bool {
    !matches!(event, AgentBusEvent::TurnFailed { message, .. }
        if message == crate::swarm::RUNNER_DISCONNECTED || message == crate::swarm::INPUT_TOO_LARGE)
        && state
            .agents
            .active_turns
            .get(agent)
            .is_some_and(|turn| turn.stage.as_deref() != Some("queued"))
}

#[cfg(test)]
mod tests;
