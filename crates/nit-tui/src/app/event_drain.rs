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
use nit_core::{AgentBusEvent, AgentChannel, AppState};

use super::dispatch::{
    apply_claude_event, augment_dispatch_prompt_with_landscape, claude_session_context_not_found,
    clear_claude_session_context_for_agent, clear_codex_thread_context_for_agent,
    codex_thread_context_not_found, dispatch_agent_prompt, dispatch_swarm_prompt,
    enqueue_claude_turn, enqueue_codex_turn, maybe_dispatch_next_queued_claude_turn,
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
use crate::intake::{self, IntakeResume};
use crate::shadow::ShadowRuntime;
use crate::swarm::{create_chat_clone, is_agent_busy, is_agent_family_busy, SwarmRuntime};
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
    swarm.chat_steers.event(state, &event);
    record_agent_bus_vitals(vitals, &event);
    let terminal_agent = match &event {
        AgentBusEvent::TurnCompleted { agent_id, .. }
        | AgentBusEvent::TurnFailed { agent_id, .. } => Some(agent_id.as_str()),
        _ => None,
    };
    let finished = terminal_agent.is_some();
    // Applying a terminal removes the active turn. Ignore duplicate or
    // unstarted terminals so they cannot replay a previous batch.
    let verify_agent = terminal_agent.filter(|agent| {
        state.verification.enabled && state.agents.active_turns.contains_key(*agent)
    });
    let pinned_popup_ref = snapshot_pinned_popup_ref(state, swarm);
    let pending = pending_clear(&event);

    apply_fn(state, &event);

    // The runners report an operator stop via TurnFailed. Partial writes
    // must not turn that stop into an automatic repair, even if an older
    // background check completes after this lane has been reused.
    let cancelled = match &event {
        AgentBusEvent::TurnFailed {
            agent_id, message, ..
        } if message == nit_core::OPERATOR_CANCEL_TURN_MESSAGE => {
            if let Some(genome) = genome_worker {
                genome.cancellations.cancel(agent_id);
                state.genome_eval_batches.remove(agent_id);
                state.genome_turn_active.remove(agent_id);
            }
            if let Some(gate) = compile_gate {
                gate.cancellations.cancel(agent_id);
            }
            true
        }
        _ => false,
    };

    // Take a copy before a follow-up or clone cleanup can reuse the lane.
    if let Some(agent) = verify_agent.filter(|_| !cancelled) {
        capture_verification_turn(state, agent);
    }
    if let Some(agent) = terminal_agent {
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

    drain_intake_outcome(state, vitals, codex, claude, &event);
    drain_shadow_outcome(state, vitals, codex, claude, shadow, &event);

    if finished {
        maybe_dispatch_next_queued_codex_turn(state, vitals, Some(codex));
        maybe_dispatch_next_queued_claude_turn(state, vitals, Some(claude));
        cleanup_chat_clone_for_finished_event(state, &event);
    }
    if finished && !cancelled {
        if let Some(genome) = genome_worker {
            maybe_dispatch_genome_evals(state, genome, &event);
        }
        if let Some(gate) = compile_gate {
            maybe_dispatch_compile_check_on_event(state, swarm, gate, &event);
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
) -> Option<agent_ops_view::ArtifactsPopupRef> {
    if !state.agents.artifacts_popup_open {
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

/// On `TurnCompleted` / `TurnFailed` for an in-flight intake lane, parse
/// the JSON decision (or fall back to passthrough) and replay the
/// deferred operator dispatch with either the augmented or raw prompt.
/// Bails when `pending_intake` is already cleared (operator-driven abort
/// path) so we never re-fire a dispatch the operator just cancelled.
fn drain_intake_outcome(
    state: &mut AppState,
    vitals: &mut VitalsState,
    codex: &CodexRunner,
    claude: &ClaudeRunner,
    event: &AgentBusEvent,
) {
    let Some(resume) = intake::handle_event_outcome(state, event) else {
        return;
    };
    resume_intake_dispatch(state, vitals, codex, claude, resume);
}

fn resume_intake_dispatch(
    state: &mut AppState,
    vitals: &mut VitalsState,
    codex: &CodexRunner,
    claude: &ClaudeRunner,
    resume: IntakeResume,
) {
    if matches!(resume.channel, AgentChannel::Broadcast) {
        // Defensive: intake gate is `AgentChannel::Agent` only, but the
        // pending struct is permissive. A broadcast channel here means
        // someone changed the gate without updating this resume — fall
        // back to a single dispatch against `target_agent_id` rather
        // than fanning out unexpectedly.
    }
    let base_id = crate::swarm::resolve_base_agent_id(&resume.target_agent_id).to_string();
    let lane_kind = state
        .agents
        .agents
        .iter()
        .find(|lane| lane.id == base_id)
        .map(|lane| lane.kind);
    let is_claude = matches!(lane_kind, Some(nit_core::AgentLaneKind::Claude));
    let is_codex = matches!(lane_kind, Some(nit_core::AgentLaneKind::Codex));
    if !is_claude && !is_codex {
        return;
    }

    if resume.force_new && is_agent_family_busy(state, &base_id) {
        if let Some(clone_id) = create_chat_clone(state, &base_id) {
            apply_resume_prompt_idx(state, &clone_id, resume.prompt_msg_idx, is_claude);
            dispatch_agent_prompt(
                state,
                vitals,
                Some(codex),
                Some(claude),
                clone_id,
                resume.mission_id,
                resume.prompt,
            );
            maybe_dispatch_next_queued_codex_turn(state, vitals, Some(codex));
            maybe_dispatch_next_queued_claude_turn(state, vitals, Some(claude));
            return;
        }
    }

    if is_agent_busy(state, &base_id) {
        if is_claude {
            enqueue_claude_turn(
                state,
                vitals,
                Some(base_id),
                resume.mission_id,
                resume.prompt.into(),
                Some(resume.prompt_msg_idx),
            );
        } else {
            enqueue_codex_turn(
                state,
                vitals,
                Some(base_id),
                resume.mission_id,
                resume.prompt.into(),
                Some(resume.prompt_msg_idx),
            );
        }
        return;
    }

    apply_resume_prompt_idx(state, &base_id, resume.prompt_msg_idx, is_claude);
    dispatch_agent_prompt(
        state,
        vitals,
        Some(codex),
        Some(claude),
        base_id,
        resume.mission_id,
        resume.prompt,
    );
    maybe_dispatch_next_queued_codex_turn(state, vitals, Some(codex));
    maybe_dispatch_next_queued_claude_turn(state, vitals, Some(claude));
}

fn apply_resume_prompt_idx(state: &mut AppState, agent_id: &str, idx: usize, is_claude: bool) {
    state.genome_retry_counts.remove(agent_id);
    if is_claude {
        state
            .agents
            .claude_turn_prompt_idx
            .insert(agent_id.to_string(), idx);
    } else {
        state
            .agents
            .codex_turn_prompt_idx
            .insert(agent_id.to_string(), idx);
    }
}

fn cleanup_chat_clone_for_finished_event(state: &mut AppState, event: &AgentBusEvent) {
    if let AgentBusEvent::TurnCompleted { agent_id, .. }
    | AgentBusEvent::TurnFailed { agent_id, .. } = event
    {
        crate::swarm::cleanup_idle_chat_clone(state, agent_id);
    }
}

// Failed-but-wrote runs still queue genome work: integrators routinely
// hit max-turns or exit non-zero after the real edits already landed,
// and the next review needs to see those changes.
fn maybe_dispatch_genome_evals(state: &mut AppState, genome: &GenomeWorker, event: &AgentBusEvent) {
    match event {
        AgentBusEvent::TurnCompleted {
            agent_id,
            mission_id,
            ..
        } => {
            dispatch_turn_genome_evals(state, genome, agent_id, mission_id);
        }
        AgentBusEvent::TurnFailed {
            agent_id,
            mission_id,
            ..
        } if state
            .genome_turn_modified
            .get(agent_id)
            .is_some_and(|s| !s.is_empty()) =>
        {
            dispatch_turn_genome_evals(state, genome, agent_id, mission_id);
        }
        _ => {}
    }
}

// Compile-gate trigger: same shape as `maybe_dispatch_genome_evals`.
// Fires on integrate-role TurnCompleted / TurnFailed when the agent
// has at least one tracked file in `genome_turn_modified`. Failure
// turns are gated too because a writer that hit max_turns mid-edit
// still left a half-applied diff that needs to compile.
fn maybe_dispatch_compile_check_on_event(
    state: &AppState,
    swarm: &SwarmRuntime,
    gate: &CompileGateWorker,
    event: &AgentBusEvent,
) {
    let (agent_id, mission_id) = match event {
        AgentBusEvent::TurnCompleted {
            agent_id,
            mission_id,
            ..
        } => (agent_id, mission_id),
        AgentBusEvent::TurnFailed {
            agent_id,
            mission_id,
            ..
        } if state
            .genome_turn_modified
            .get(agent_id)
            .is_some_and(|s| !s.is_empty()) =>
        {
            (agent_id, mission_id)
        }
        _ => return,
    };
    // cargo check can run a repository build script outside the provider sandbox.
    if mission_id
        .as_deref()
        .is_some_and(|mid| swarm.is_inferred_mission(mid))
    {
        return;
    }
    super::compile_gate::maybe_dispatch_compile_check(state, gate, agent_id, mission_id);
}

#[cfg(test)]
mod tests;
