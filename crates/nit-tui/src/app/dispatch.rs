use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::time::Instant;

use nit_core::state::{AutoGrant, TurnSession, WorkspaceAccess};
use nit_core::{AgentAlertSeverity, AgentBusEvent, AgentDiagnosticEvent, AgentStatus, AppState};

use crate::claude_runner::{ClaudeCommand, ClaudeRunner};
use crate::codex_runner::{CodexCommand, CodexRunner};
use crate::swarm::{is_agent_busy, is_agent_in_flight, SwarmDispatch, CODEX_INPUT_BYTES};
use crate::vitals::VitalsState;

/// Resolve the working directory for a runner dispatch keyed on
/// `agent_id`. In multipane mode, returns the matching pane's `cwd`
/// (canonical lane id, lazily-selected lane id, or any suffixed clone
/// descendant via `parse_pane_agent_id`); otherwise falls back to
/// `state.workspace_root`. Use `turn_workspace` for a turn that can
/// already belong to a running team or an earlier pane chat.
pub(crate) fn resolve_dispatch_cwd(state: &AppState, agent_id: &str) -> PathBuf {
    state
        .multipane
        .as_ref()
        .and_then(|mp| {
            mp.panes
                .iter()
                .find(|p| {
                    p.agent_id == agent_id || p.selected_agent_id.as_deref() == Some(agent_id)
                })
                .or_else(|| {
                    crate::multipane::agent_id::parse_pane_agent_id(agent_id)
                        .and_then(|(_, idx)| mp.panes.get(idx))
                })
        })
        .map(|p| p.cwd.clone())
        .unwrap_or_else(|| state.workspace_root.clone())
}

pub(super) fn turn_workspace(state: &AppState, agent: &str, mid: Option<&str>) -> PathBuf {
    // Earlier chats and running teams keep their original directory.
    mid.and_then(|id| {
        let (_, owner) = crate::multipane::agent_id::parse_pane_agent_id(agent)?;
        state
            .multipane
            .as_ref()?
            .panes
            .get(owner)?
            .previous_chats
            .get(id)
    })
    .or_else(|| mid.and_then(|id| state.agents.followup_workspaces.get(id)))
    .cloned()
    .unwrap_or_else(|| resolve_dispatch_cwd(state, agent))
}

fn remove_from_mission_map<V>(
    maps: &mut HashMap<String, HashMap<String, V>>,
    mission_id: &str,
    agent_id: &str,
) {
    if let Some(inner) = maps.get_mut(mission_id) {
        inner.remove(agent_id);
        if inner.is_empty() {
            maps.remove(mission_id);
        }
    }
}

pub(super) fn codex_thread_context_not_found(message: &str) -> bool {
    let lowered = message.to_ascii_lowercase();
    let mentions_thread = lowered.contains("thread_id")
        || lowered.contains("threadid")
        || lowered.contains("thread id");
    if !mentions_thread {
        return false;
    }
    if lowered.contains("session not found") {
        return true;
    }
    lowered.contains("not found") || lowered.contains("unknown session")
}

pub(super) fn clear_codex_thread_context_for_agent(
    state: &mut AppState,
    agent_id: &str,
    mission_id: Option<&str>,
) {
    if let Some(mission_id) = mission_id {
        remove_from_mission_map(
            &mut state.agents.codex_mission_thread_ids,
            mission_id,
            agent_id,
        );
        remove_from_mission_map(
            &mut state.agents.codex_mission_used_tokens,
            mission_id,
            agent_id,
        );
        remove_from_mission_map(
            &mut state.agents.codex_mission_context_remaining_pct,
            mission_id,
            agent_id,
        );
    } else {
        state.agents.codex_thread_ids.remove(agent_id);
        state.agents.codex_used_tokens.remove(agent_id);
        state.agents.codex_context_remaining_pct.remove(agent_id);
    }

    state.agents.diag_events.push(AgentDiagnosticEvent {
        severity: AgentAlertSeverity::Warn,
        source: "codex".into(),
        message: format!("[{agent_id}] cleared invalid thread context (session not found)"),
        at: super::timestamp_label(state),
    });
}

/// The session policy belongs to a turn, not to the lane that happens
/// to run it. Carry it unchanged through both providers' queues.
pub(super) struct TurnPrompt {
    text: String,
    session: TurnSession,
}

impl TurnPrompt {
    pub(super) fn fresh_read_only(text: String) -> Self {
        Self {
            text,
            session: TurnSession::FreshReadOnly,
        }
    }

    pub(super) fn fresh(text: String) -> Self {
        Self {
            text,
            session: TurnSession::Fresh,
        }
    }
}

impl From<String> for TurnPrompt {
    fn from(text: String) -> Self {
        Self {
            text,
            session: TurnSession::Resume,
        }
    }
}

impl From<&str> for TurnPrompt {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}

/// A submitted turn can lose Auto while waiting, but it must never pick up
/// a newer grant. Direct dispatch and dequeue share the same workspace check.
pub(super) enum TurnOrigin {
    Direct,
    Queued(Option<AutoGrant>),
}

impl TurnOrigin {
    fn auto(self, state: &AppState, cwd: &Path, read_only: bool) -> Option<AutoGrant> {
        if read_only {
            return None;
        }
        let current = state.workspace_access.grant_for(cwd)?;
        match self {
            Self::Direct => Some(current.clone()),
            Self::Queued(grant) => grant.filter(|submitted| submitted == current),
        }
    }
}

fn queued_access(
    state: &AppState,
    model: &str,
    mission: Option<&str>,
    session: TurnSession,
    operator: bool,
) -> (Option<PathBuf>, Option<AutoGrant>) {
    // Keep the common case (a background reader) free of path allocations.
    let eligible = matches!(state.workspace_access, WorkspaceAccess::Unattended(..))
        && session_for_lane(model, session) != TurnSession::FreshReadOnly;
    if !operator && !eligible {
        return (None, None);
    }
    let cwd = turn_workspace(state, model, mission);
    let auto = state
        .workspace_access
        .grant_for(&cwd)
        .filter(|_| eligible)
        .cloned();
    (operator.then_some(cwd), auto)
}

fn session_for_lane(model: &str, requested: TurnSession) -> TurnSession {
    // These two single-agent helpers are always advisory, including when
    // dispatched through the ordinary chat queue.
    if crate::shadow::parse_shadow_lane_id(model).is_some()
        || crate::intake::parse_intake_lane_id(model).is_some()
    {
        TurnSession::FreshReadOnly
    } else {
        requested
    }
}

// Keep the lane reserved until the normal event drain records the failure.
// Releasing it now would let a queued conversation consume its prompt link.
fn rejected_swarm_turn(
    state: &AppState,
    agent_id: &str,
    mission_id: Option<&str>,
    message: &str,
) -> Option<AgentBusEvent> {
    let mid = mission_id?;
    state
        .agents
        .missions
        .iter()
        .any(|m| m.swarm && m.id == mid)
        .then(|| AgentBusEvent::TurnFailed {
            agent_id: agent_id.into(),
            mission_id: Some(mid.into()),
            thread_id: None,
            token_count: None,
            message: message.into(),
        })
}

pub(crate) fn dispatch_swarm_prompt(
    state: &mut AppState,
    vitals: &mut VitalsState,
    codex: Option<&CodexRunner>,
    claude: Option<&ClaudeRunner>,
    dispatch: SwarmDispatch,
) {
    apply_swarm_task_role(state, &dispatch);
    // A lane can go from planner to writer to reviewer. A resumed MCP
    // thread inherits its previous sandbox and cannot change it on reply.
    let session = if dispatch.read_only {
        TurnSession::FreshReadOnly
    } else {
        TurnSession::Fresh
    };
    dispatch_turn(
        state,
        vitals,
        codex,
        claude,
        dispatch.agent_id,
        Some(dispatch.mission_id),
        TurnPrompt {
            text: dispatch.prompt,
            session,
        },
    );
}

pub(super) fn dispatch_codex_prompt(
    state: &mut AppState,
    vitals: &mut VitalsState,
    codex: Option<&CodexRunner>,
    agent_id: String,
    mission_id: Option<String>,
    prompt: TurnPrompt,
) {
    if is_agent_busy(state, &agent_id) {
        enqueue_codex_turn(state, vitals, Some(agent_id), mission_id, prompt, None);
    } else {
        maybe_dispatch_codex_turn(
            state,
            vitals,
            codex,
            Some(agent_id),
            mission_id,
            prompt,
            TurnOrigin::Direct,
        );
    }
}

// A shadow writer reaches the queue only after its review, by which
// time follow-ups to the same conversation can already be waiting.
// Preserve operator order without moving an older turn behind the writer.
fn queue_in_prompt_order<T>(
    queue: &mut VecDeque<T>,
    turn: T,
    key: impl Fn(&T) -> (&str, Option<usize>),
) {
    let (agent, prompt) = key(&turn);
    let later = prompt.and_then(|index| {
        queue.iter().position(|other| {
            let (model, other_index) = key(other);
            model == agent && other_index.is_some_and(|i| i > index)
        })
    });
    queue.insert(later.unwrap_or(queue.len()), turn);
}

pub(super) fn enqueue_codex_turn(
    state: &mut AppState,
    vitals: &mut VitalsState,
    model: Option<String>,
    mission_id: Option<String>,
    prompt: TurnPrompt,
    prompt_msg_idx: Option<usize>,
) {
    let TurnPrompt {
        text: prompt,
        session,
    } = prompt;
    // Same defensive guard as `dispatch_agent_prompt` — direct enqueue
    // callers (event_drain, swarm, intake resume) bypass the chokepoint
    // helper, so block here too rather than seating a no-op turn in the
    // queue and noisying the UI with a phantom "queued" state.
    if prompt.trim().is_empty() {
        return;
    }
    let Some(model) = model else {
        return;
    };
    // This queue is only used for Codex lanes; if the selected agent isn't Codex, ignore.
    let is_codex = state
        .agents
        .agents_get(&model)
        .is_some_and(|lane| lane.is_codex());
    if !is_codex {
        return;
    }

    // Increment queue_len only after all validation checks pass, right before
    // the turn is pushed so the two stay in sync.
    // A turn accepted by the runner can still be waiting for a slot.
    // A later queue entry must not replace its cancellation context.
    let dispatched = state.agents.active_turns.contains_key(&model);
    if let Some(agent) = state.agents.agents_get_mut(&model) {
        let is_running = dispatched || matches!(agent.status, AgentStatus::Running);
        agent.queue_len = agent.queue_len.saturating_add(1);
        agent.heartbeat_age_secs = 0;
        agent.last_message = "queued".into();
        if !is_running {
            agent.current_mission = mission_id.clone();
        }
        if !matches!(agent.status, AgentStatus::Running | AgentStatus::Error) {
            agent.status = AgentStatus::Waiting;
        }
    }

    let (operator_workspace, auto) = queued_access(
        state,
        &model,
        mission_id.as_deref(),
        session,
        prompt_msg_idx.is_some(),
    );
    queue_in_prompt_order(
        &mut state.agents.queued_codex_turns,
        nit_core::QueuedCodexTurn {
            auto,
            operator_workspace,
            session,
            agent_id: model,
            mission_id,
            prompt,
            prompt_msg_idx,
        },
        |turn| (&turn.agent_id, turn.prompt_msg_idx),
    );

    let now = Instant::now();
    state.agents.note_event();
    vitals.record_agent_event(now);
}

pub(super) fn maybe_dispatch_next_queued_codex_turn(
    state: &mut AppState,
    vitals: &mut VitalsState,
    codex: Option<&CodexRunner>,
) {
    let Some(codex) = codex else {
        // Runner gone -- drain orphaned queued turns so queue_len doesn't stick.
        drain_orphaned_codex_queue(state);
        return;
    };
    if state.agents.queued_codex_turns.is_empty() {
        return;
    }

    // Dispatch at most one queued turn per agent id (multiple agents can advance in parallel).
    let mut remaining = state.agents.queued_codex_turns.len();
    while remaining > 0 {
        remaining = remaining.saturating_sub(1);
        let Some(queued) = state.agents.queued_codex_turns.pop_front() else {
            break;
        };
        let model = queued.agent_id.clone();
        let mission_id = queued.mission_id.clone();

        // Defer when this agent already has an in-flight turn.
        if is_agent_in_flight(state, &model) {
            state.agents.queued_codex_turns.push_back(queued);
            continue;
        }

        // Queue length was incremented when we queued; only dispatch if this is still a Codex lane.
        if queued
            .operator_workspace
            .as_ref()
            .is_some_and(|cwd| *cwd != turn_workspace(state, &model, mission_id.as_deref()))
        {
            release_queued_slot(state, &model);
            state.status = Some(format!(
                "Workspace changed for {model}. Follow-up saved in its original workspace."
            ));
            continue;
        }

        let is_codex = state
            .agents
            .agents_get(&model)
            .is_some_and(|lane| lane.is_codex());
        if !is_codex {
            release_queued_slot(state, &model);
            continue;
        }

        // Restore the prompt -> response link from the queued turn so the
        // breather appears after the correct prompt in the chat view.
        if let Some(idx) = queued.prompt_msg_idx {
            state.genome_retry_counts.remove(&model);
            state
                .agents
                .codex_turn_prompt_idx
                .insert(model.clone(), idx);
        }

        maybe_dispatch_codex_turn(
            state,
            vitals,
            Some(codex),
            Some(model),
            mission_id,
            TurnPrompt {
                text: queued.prompt,
                session: queued.session,
            },
            TurnOrigin::Queued(queued.auto),
        );
    }
}

pub(super) fn maybe_dispatch_codex_turn(
    state: &mut AppState,
    vitals: &mut VitalsState,
    codex: Option<&CodexRunner>,
    model: Option<String>,
    mission_id: Option<String>,
    prompt: TurnPrompt,
    origin: TurnOrigin,
) {
    let TurnPrompt {
        text: prompt,
        session,
    } = prompt;
    // Defense in depth: never spawn a Codex turn for an empty prompt.
    // Direct callers (artifacts popup, chat dispatch leaf) gate before
    // here, but the cost of a duplicated check is one trim + one bool.
    if prompt.trim().is_empty() {
        return;
    }
    let Some(codex) = codex else {
        return;
    };
    let Some(model) = model else {
        return;
    };
    let is_codex = state
        .agents
        .agents_get(&model)
        .is_some_and(|lane| lane.is_codex());
    if !is_codex {
        return;
    }

    // Immediate UI feedback: mark the model as queued and show the loader/breather row.
    let Some(agent) = state.agents.agents_get_mut(&model) else {
        return;
    };
    // The Codex runner may still be at its global parallel cap, so treat the turn as queued
    // until we receive `TurnStarted` from the backend. This keeps the roster HB column from
    // flagging queued turns as stalled (no heartbeats yet).
    //
    // Do NOT flip Running → Waiting: when a prior turn is still in flight for
    // this agent, overwriting status to Waiting causes the ROSTER to show
    // "WAITING" while the AGENT panel still shows live ELAP/HB/OUT counters
    // (because active_turns[agent] is unchanged). Preserve Running and Error.
    if !matches!(agent.status, AgentStatus::Running | AgentStatus::Error) {
        agent.status = AgentStatus::Waiting;
    }
    if matches!(origin, TurnOrigin::Direct) {
        agent.queue_len = agent.queue_len.saturating_add(1).max(1);
    } else {
        agent.queue_len = agent.queue_len.max(1);
    }
    agent.heartbeat_age_secs = 0;
    agent.last_message = "queued".into();
    // Always reflect the active mission context (including clearing it for non-mission chat).
    agent.current_mission = mission_id.clone();

    let now = Instant::now();
    state.agents.active_turns.insert(
        model.clone(),
        nit_core::state::AgentTurnState {
            progress: None,
            started_at: now,
            last_heartbeat_at: now,
            last_output_at: now,
            stage: Some("queued".into()),
        },
    );

    state.agents.mcp.last_error = None;
    state.agents.note_event();
    vitals.record_agent_event(now);

    // Both immediate and dequeued swarm turns need a terminal event, even
    // when the original request alone cannot fit. Codex counts characters.
    if prompt.len() > CODEX_INPUT_BYTES && prompt.chars().nth(CODEX_INPUT_BYTES).is_some() {
        if let Some(event) = rejected_swarm_turn(
            state,
            &model,
            mission_id.as_deref(),
            crate::swarm::INPUT_TOO_LARGE,
        ) {
            state.agents.rejected_codex_turns.push(event);
            return;
        }
    }

    // Optional observations must never crowd out the original request.
    let prompt = match build_genome_context(state, &model) {
        Some(ctx) if prompt.len().saturating_add(ctx.len()) <= CODEX_INPUT_BYTES => {
            format!("{ctx}{prompt}")
        }
        _ => prompt,
    };

    let session = session_for_lane(&model, session);
    let resume_thread_id = if session != TurnSession::Resume {
        None
    } else if let Some(mission_id) = mission_id.as_deref() {
        state
            .agents
            .codex_mission_thread_ids
            .get(mission_id)
            .and_then(|threads| threads.get(&model))
            .cloned()
    } else {
        state.agents.codex_thread_ids.get(&model).cloned()
    };
    let read_only = session == TurnSession::FreshReadOnly;

    // Best-effort context remaining percentage for the breather row.
    if let Some(max_tokens) = state
        .agents
        .codex_effective_context_window_tokens
        .get(&model)
        .copied()
    {
        let prompt_tokens_est = estimate_codex_context_tokens(&prompt);
        let baseline_used = if let Some(mission_id) = mission_id.as_deref() {
            state
                .agents
                .codex_mission_used_tokens
                .get(mission_id)
                .and_then(|m| m.get(&model))
                .copied()
        } else {
            state.agents.codex_used_tokens.get(&model).copied()
        };
        // A fresh context contains neither earlier tasks on this lane nor
        // the rest of the team's transcript.
        let used_tokens = if resume_thread_id.is_none() {
            prompt_tokens_est.min(max_tokens)
        } else if let Some(baseline) = baseline_used {
            baseline.saturating_add(prompt_tokens_est).min(max_tokens)
        } else if let Some(mission_id) = mission_id.as_deref() {
            estimate_codex_context_tokens_for_mission(state, mission_id).min(max_tokens)
        } else {
            prompt_tokens_est.min(max_tokens)
        };
        if let Some(mission_id) = mission_id.as_deref() {
            state
                .agents
                .codex_mission_used_tokens
                .entry(mission_id.to_string())
                .or_default()
                .insert(model.clone(), used_tokens);
        } else {
            state
                .agents
                .codex_used_tokens
                .insert(model.clone(), used_tokens);
        }
        let remaining = max_tokens.saturating_sub(used_tokens);
        // Round to nearest percent so small prompts on large context windows still show 100%.
        let denom = max_tokens.max(1) as u64;
        let pct =
            (((remaining as u64).saturating_mul(100)).saturating_add(denom / 2) / denom) as u8;
        if let Some(mission_id) = mission_id.as_deref() {
            state
                .agents
                .codex_mission_context_remaining_pct
                .entry(mission_id.to_string())
                .or_default()
                .insert(model.clone(), pct);
        } else {
            state
                .agents
                .codex_context_remaining_pct
                .insert(model.clone(), pct);
        }
    } else if let Some(mission_id) = mission_id.as_deref() {
        if let Some(map) = state
            .agents
            .codex_mission_context_remaining_pct
            .get_mut(mission_id)
        {
            map.remove(&model);
            if map.is_empty() {
                state
                    .agents
                    .codex_mission_context_remaining_pct
                    .remove(mission_id);
            }
        }
    } else {
        state.agents.codex_context_remaining_pct.remove(&model);
    }

    let reasoning_effort = state
        .agents
        .codex_selected_reasoning_effort
        .get(&model)
        .cloned()
        .or_else(|| {
            state
                .agents
                .codex_default_reasoning_effort
                .get(&model)
                .cloned()
        })
        .unwrap_or_else(|| "medium".into());

    let cwd = turn_workspace(state, &model, mission_id.as_deref());
    let ok = codex.send(CodexCommand::RunTurn {
        model: model.clone(),
        auto: origin.auto(state, &cwd, read_only),
        workspace_edits: !read_only && state.workspace_access.allows_edits(&cwd),
        cwd,
        mission_id: mission_id.clone(),
        resume_thread_id,
        persist_session: !read_only,
        reasoning_effort: Some(reasoning_effort),
        prompt,
        read_only,
    });
    if !ok {
        if let Some(event) = rejected_swarm_turn(
            state,
            &model,
            mission_id.as_deref(),
            crate::swarm::RUNNER_DISCONNECTED,
        ) {
            state.agents.rejected_codex_turns.push(event);
            return;
        }
        // A direct prompt can be retried immediately from the composer.
        state.agents.active_turns.remove(&model);
        release_queued_slot(state, &model);
        state
            .agents
            .diag_events
            .push(nit_core::state::AgentDiagnosticEvent {
                severity: nit_core::state::AgentAlertSeverity::Warn,
                source: "codex".into(),
                message: format!("[{model}] Codex runner channel disconnected; turn dropped"),
                at: format!("t+{}", state.metrics.frame_count),
            });
    }
}

pub(super) fn estimate_codex_context_tokens(text: &str) -> u32 {
    // Fast heuristic: ~4 bytes per token for typical English/code mixtures.
    // This keeps the UI responsive and avoids bringing in a tokenizer dependency.
    if text.is_empty() {
        return 0;
    }
    let bytes = text.len() as u32;
    bytes.div_ceil(4)
}

pub(super) fn estimate_codex_context_tokens_for_mission(
    state: &mut AppState,
    mission_id: &str,
) -> u32 {
    if let Some(tokens) = state
        .agents
        .codex_estimated_tokens_used_by_mission
        .get(mission_id)
        .copied()
    {
        return tokens;
    }
    let tokens = state
        .agents
        .messages
        .iter()
        .filter(|msg| msg.mission_id.as_deref() == Some(mission_id))
        .fold(0u32, |acc, msg| {
            acc.saturating_add(estimate_codex_context_tokens(&msg.text))
        });
    state
        .agents
        .codex_estimated_tokens_used_by_mission
        .insert(mission_id.to_string(), tokens);
    tokens
}

// Claude dispatch — mirrors the Codex pipeline above.

pub(super) fn dispatch_claude_prompt(
    state: &mut AppState,
    vitals: &mut VitalsState,
    claude: Option<&ClaudeRunner>,
    agent_id: String,
    mission_id: Option<String>,
    prompt: TurnPrompt,
) {
    if is_agent_busy(state, &agent_id) {
        enqueue_claude_turn(state, vitals, Some(agent_id), mission_id, prompt, None);
    } else {
        maybe_dispatch_claude_turn(
            state,
            vitals,
            claude,
            Some(agent_id),
            mission_id,
            prompt,
            TurnOrigin::Direct,
        );
    }
}

pub(super) fn enqueue_claude_turn(
    state: &mut AppState,
    vitals: &mut VitalsState,
    model: Option<String>,
    mission_id: Option<String>,
    prompt: TurnPrompt,
    prompt_msg_idx: Option<usize>,
) {
    let TurnPrompt {
        text: prompt,
        session,
    } = prompt;
    // Symmetric guard with `enqueue_codex_turn` — see comment there.
    if prompt.trim().is_empty() {
        return;
    }
    let Some(model) = model else {
        return;
    };
    let is_claude = state
        .agents
        .agents_get(&model)
        .is_some_and(|lane| lane.is_claude());
    if !is_claude {
        return;
    }

    // Increment queue_len only after all validation checks pass, right before
    // the turn is pushed so the two stay in sync.
    // A turn accepted by the runner can still be waiting for a slot.
    // A later queue entry must not replace its cancellation context.
    let dispatched = state.agents.active_turns.contains_key(&model);
    if let Some(agent) = state.agents.agents_get_mut(&model) {
        let is_running = dispatched || matches!(agent.status, AgentStatus::Running);
        agent.queue_len = agent.queue_len.saturating_add(1);
        agent.heartbeat_age_secs = 0;
        agent.last_message = "queued".into();
        if !is_running {
            agent.current_mission = mission_id.clone();
        }
        if !matches!(agent.status, AgentStatus::Running | AgentStatus::Error) {
            agent.status = AgentStatus::Waiting;
        }
    }

    let (operator_workspace, auto) = queued_access(
        state,
        &model,
        mission_id.as_deref(),
        session,
        prompt_msg_idx.is_some(),
    );
    queue_in_prompt_order(
        &mut state.agents.queued_claude_turns,
        nit_core::QueuedClaudeTurn {
            auto,
            operator_workspace,
            session,
            agent_id: model,
            mission_id,
            prompt,
            prompt_msg_idx,
        },
        |turn| (&turn.agent_id, turn.prompt_msg_idx),
    );

    let now = Instant::now();
    state.agents.note_event();
    vitals.record_agent_event(now);
}

pub(super) fn maybe_dispatch_next_queued_claude_turn(
    state: &mut AppState,
    vitals: &mut VitalsState,
    claude: Option<&ClaudeRunner>,
) {
    let Some(claude) = claude else {
        // Runner gone -- drain orphaned queued turns so queue_len doesn't stick.
        drain_orphaned_claude_queue(state);
        return;
    };
    if state.agents.queued_claude_turns.is_empty() {
        return;
    }

    let mut remaining = state.agents.queued_claude_turns.len();
    while remaining > 0 {
        remaining = remaining.saturating_sub(1);
        let Some(queued) = state.agents.queued_claude_turns.pop_front() else {
            break;
        };
        let model = queued.agent_id.clone();
        let mission_id = queued.mission_id.clone();

        if is_agent_in_flight(state, &model) {
            state.agents.queued_claude_turns.push_back(queued);
            continue;
        }

        if queued
            .operator_workspace
            .as_ref()
            .is_some_and(|cwd| *cwd != turn_workspace(state, &model, mission_id.as_deref()))
        {
            release_queued_slot(state, &model);
            state.status = Some(format!(
                "Workspace changed for {model}. Follow-up saved in its original workspace."
            ));
            continue;
        }

        let is_claude = state
            .agents
            .agents_get(&model)
            .is_some_and(|lane| lane.is_claude());
        if !is_claude {
            release_queued_slot(state, &model);
            continue;
        }

        if let Some(idx) = queued.prompt_msg_idx {
            state.genome_retry_counts.remove(&model);
            state
                .agents
                .claude_turn_prompt_idx
                .insert(model.clone(), idx);
        }

        maybe_dispatch_claude_turn(
            state,
            vitals,
            Some(claude),
            Some(model),
            mission_id,
            TurnPrompt {
                text: queued.prompt,
                session: queued.session,
            },
            TurnOrigin::Queued(queued.auto),
        );
    }
}

// Decrement an agent's queue_len after a queued turn has been dropped or
// dequeued, flipping Waiting → Idle when the queue empties. Separated so the
// drain paths stay identical across Codex and Claude.
fn release_queued_slot(state: &mut AppState, agent_id: &str) {
    let Some(agent) = state.agents.agents_get_mut(agent_id) else {
        return;
    };
    agent.queue_len = agent.queue_len.saturating_sub(1);
    if agent.queue_len == 0 && matches!(agent.status, AgentStatus::Waiting) {
        agent.status = AgentStatus::Idle;
    }
}

// Drain all queued turns when the runner is unavailable so queue_len doesn't
// leave lanes stuck in "Waiting" forever.
fn drain_orphaned_codex_queue(state: &mut AppState) {
    while let Some(queued) = state.agents.queued_codex_turns.pop_front() {
        release_queued_slot(state, &queued.agent_id);
    }
}

fn drain_orphaned_claude_queue(state: &mut AppState) {
    while let Some(queued) = state.agents.queued_claude_turns.pop_front() {
        release_queued_slot(state, &queued.agent_id);
    }
}

pub(super) fn maybe_dispatch_claude_turn(
    state: &mut AppState,
    vitals: &mut VitalsState,
    claude: Option<&ClaudeRunner>,
    model: Option<String>,
    mission_id: Option<String>,
    prompt: TurnPrompt,
    origin: TurnOrigin,
) {
    let TurnPrompt {
        text: prompt,
        session,
    } = prompt;
    // Symmetric guard with `maybe_dispatch_codex_turn` — see comment there.
    if prompt.trim().is_empty() {
        return;
    }
    let Some(claude) = claude else {
        return;
    };
    let Some(model) = model else {
        return;
    };
    let is_claude = state
        .agents
        .agents_get(&model)
        .is_some_and(|lane| lane.is_claude());
    if !is_claude {
        return;
    }

    // Ensure genome context is always included, even when called directly
    // (e.g. from @new clones, artifacts popup, or queued turn dequeue).
    let prompt = match build_genome_context(state, &model) {
        Some(ctx) => format!("{ctx}{prompt}"),
        None => prompt,
    };

    let session = session_for_lane(&model, session);
    let resume_session_id = if session != TurnSession::Resume {
        None
    } else if let Some(mission_id) = mission_id.as_deref() {
        state
            .agents
            .claude_mission_session_ids
            .get(mission_id)
            .and_then(|sessions| sessions.get(&model))
            .cloned()
    } else {
        state.agents.claude_session_ids.get(&model).cloned()
    };
    let read_only = session == TurnSession::FreshReadOnly;

    // Best-effort context remaining percentage for the breather row.
    if let Some(max_tokens) = state
        .agents
        .claude_effective_context_window_tokens
        .get(&model)
        .copied()
    {
        let prompt_tokens_est = estimate_codex_context_tokens(&prompt);
        let baseline_used = if let Some(mission_id) = mission_id.as_deref() {
            state
                .agents
                .claude_mission_used_tokens
                .get(mission_id)
                .and_then(|m| m.get(&model))
                .copied()
        } else {
            state.agents.claude_used_tokens.get(&model).copied()
        };
        // A fresh context contains neither earlier tasks on this lane nor
        // the rest of the team's transcript.
        let used_tokens = if resume_session_id.is_none() {
            prompt_tokens_est.min(max_tokens)
        } else if let Some(baseline) = baseline_used {
            baseline.saturating_add(prompt_tokens_est).min(max_tokens)
        } else if let Some(mission_id) = mission_id.as_deref() {
            estimate_claude_context_tokens_for_mission(state, mission_id).min(max_tokens)
        } else {
            prompt_tokens_est.min(max_tokens)
        };
        if let Some(mission_id) = mission_id.as_deref() {
            state
                .agents
                .claude_mission_used_tokens
                .entry(mission_id.to_string())
                .or_default()
                .insert(model.clone(), used_tokens);
        } else {
            state
                .agents
                .claude_used_tokens
                .insert(model.clone(), used_tokens);
        }
        let remaining = max_tokens.saturating_sub(used_tokens);
        let denom = max_tokens.max(1) as u64;
        let pct =
            (((remaining as u64).saturating_mul(100)).saturating_add(denom / 2) / denom) as u8;
        if let Some(mission_id) = mission_id.as_deref() {
            state
                .agents
                .claude_mission_context_remaining_pct
                .entry(mission_id.to_string())
                .or_default()
                .insert(model.clone(), pct);
        } else {
            state
                .agents
                .claude_context_remaining_pct
                .insert(model.clone(), pct);
        }
    } else if let Some(mission_id) = mission_id.as_deref() {
        if let Some(map) = state
            .agents
            .claude_mission_context_remaining_pct
            .get_mut(mission_id)
        {
            map.remove(&model);
            if map.is_empty() {
                state
                    .agents
                    .claude_mission_context_remaining_pct
                    .remove(mission_id);
            }
        }
    } else {
        state.agents.claude_context_remaining_pct.remove(&model);
    }

    let Some(agent) = state.agents.agents_get_mut(&model) else {
        return;
    };
    // Preserve Running/Error — see the matching guard in maybe_dispatch_codex_turn
    // for why flipping Running → Waiting desyncs the ROSTER vs AGENT panel.
    if !matches!(agent.status, AgentStatus::Running | AgentStatus::Error) {
        agent.status = AgentStatus::Waiting;
    }
    if matches!(origin, TurnOrigin::Direct) {
        agent.queue_len = agent.queue_len.saturating_add(1).max(1);
    } else {
        agent.queue_len = agent.queue_len.max(1);
    }
    agent.heartbeat_age_secs = 0;
    agent.last_message = "queued".into();
    agent.current_mission = mission_id.clone();

    let now = Instant::now();
    state.agents.active_turns.insert(
        model.clone(),
        nit_core::state::AgentTurnState {
            progress: None,
            started_at: now,
            last_heartbeat_at: now,
            last_output_at: now,
            stage: Some("queued".into()),
        },
    );

    state.agents.mcp.last_error = None;
    state.agents.note_event();
    vitals.record_agent_event(now);

    let effort = state
        .agents
        .claude_selected_effort
        .get(&model)
        .or_else(|| state.agents.claude_default_effort.get(&model))
        .cloned();

    // Role-aware turn budget:
    // - Integrators run real verify loops (clippy → test → fmt → fix → re-check)
    //   on top of the write work and need the largest envelope.
    // - Other swarm clones can perform deep recon
    //   across the scope — reads, greps, and evidence collection add up. The
    //   plain-chat default of 50 runs out mid-recon on non-trivial scopes
    //   (observed: proposer hitting error_max_turns after 51 turns while
    //   analysing a 13k-line module).
    // - Non-clone agents (regular chat lanes) keep the plain-chat default.
    //
    // Role is set by `apply_swarm_task_role` before dispatch; treat any
    // swarm-clone agent with a non-empty role as at least support-tier so
    // novel planner-generated roles (recon, design, plan, genome-reviewer,
    // etc.) also get the larger envelope without having to enumerate them.
    let max_turns = state.agents.agents_get(&model).and_then(|a| {
        let role = a.role.to_ascii_lowercase();
        match role.as_str() {
            "integrate" | "integrator" | "integration" | "code" | "coding" | "implement"
            | "refactor" | "refactoring" | "fix" | "fixer" | "bugfix" => {
                Some(crate::claude_runner::INTEGRATOR_MAX_TURNS)
            }
            _ => {
                // Fallback: any other non-empty role on a swarm clone is
                // a support/research role that deserves the bigger budget.
                let is_clone = crate::swarm::is_any_clone_agent_id(&a.id);
                let has_role = !a.role.trim().is_empty();
                if is_clone && has_role {
                    Some(crate::claude_runner::SWARM_SUPPORT_MAX_TURNS)
                } else {
                    None
                }
            }
        }
    });
    let cwd = turn_workspace(state, &model, mission_id.as_deref());
    // The dispatch call site stays unchanged regardless of whether
    // `NIT_CLAUDE_POOL` is enabled — see `claude_pool.rs`. The pool sits
    // entirely behind `ClaudeRunner`'s worker thread; specialised turns
    // (custom `effort`, `max_turns`, resumed sessions) automatically take
    // the cold-spawn fallback inside the runner.
    let ok = claude.send(ClaudeCommand::RunTurn {
        model: model.clone(),
        auto: origin.auto(state, &cwd, read_only),
        workspace_edits: !read_only && state.workspace_access.allows_edits(&cwd),
        cwd,
        mission_id: mission_id.clone(),
        resume_session_id,
        persist_session: !read_only,
        effort,
        prompt,
        read_only,
        max_turns,
    });
    if !ok {
        if let Some(event) = rejected_swarm_turn(
            state,
            &model,
            mission_id.as_deref(),
            crate::swarm::RUNNER_DISCONNECTED,
        ) {
            state.agents.rejected_claude_turns.push(event);
            return;
        }
        // A direct prompt can be retried immediately from the composer.
        state.agents.active_turns.remove(&model);
        release_queued_slot(state, &model);
        state
            .agents
            .diag_events
            .push(nit_core::state::AgentDiagnosticEvent {
                severity: nit_core::state::AgentAlertSeverity::Warn,
                source: "claude".into(),
                message: format!("[{model}] Claude runner channel disconnected; turn dropped"),
                at: format!("t+{}", state.metrics.frame_count),
            });
    }
}

pub(super) fn estimate_claude_context_tokens_for_mission(
    state: &mut AppState,
    mission_id: &str,
) -> u32 {
    if let Some(tokens) = state
        .agents
        .claude_estimated_tokens_used_by_mission
        .get(mission_id)
        .copied()
    {
        return tokens;
    }
    let tokens = state
        .agents
        .messages
        .iter()
        .filter(|msg| msg.mission_id.as_deref() == Some(mission_id))
        .fold(0u32, |acc, msg| {
            acc.saturating_add(estimate_codex_context_tokens(&msg.text))
        });
    state
        .agents
        .claude_estimated_tokens_used_by_mission
        .insert(mission_id.to_string(), tokens);
    tokens
}

// Prefer locations the agent can inspect over global scores. Reports may
// predate the current edit, so these are leads to check against the source.
pub(crate) fn build_propose_genome_landscape(
    state: &AppState,
    scope_files: &[String],
    role: Option<&str>,
) -> Option<String> {
    if !state.settings.genome.genome_context_enabled {
        return None;
    }
    let rows: Vec<_> = scope_files
        .iter()
        .filter_map(|rel| {
            let report = state.genome_reports.get(&state.workspace_root.join(rel))?;
            Some((Path::new(rel), report))
        })
        .collect();
    if rows.is_empty() {
        return None;
    }

    let mut out = String::from("\n## GENOME LANDSCAPE (optional review context)\n");
    out.push_str(match role {
        Some("integrate") => "Check the current code before applying suggestions. Keep edits within scope and test the affected behavior.\n",
        Some("judge") => "Compare proposals against the requested behavior, risks and test coverage.\n",
        Some("review") => "Trace relevant paths in the current source. Cite concrete failures or risks and how to check them.\n",
        _ => "Ground proposals in the requested behavior. Explain the issue and how to test any proposed change.\n",
    });
    append_genome_observations(&mut out, rows);
    Some(out)
}

// The same section is used for all team templates.
pub(crate) fn augment_dispatch_prompt_with_landscape(
    state: &AppState,
    swarm: &crate::swarm::SwarmRuntime,
    dispatch: &mut SwarmDispatch,
) {
    let role = dispatch.task_role.as_deref();
    let wants_landscape = matches!(
        role,
        Some("propose") | Some("integrate") | Some("judge") | Some("review")
    );
    if !wants_landscape {
        return;
    }
    let Some(scope_files) = swarm.scope_files_for_mission(&dispatch.mission_id) else {
        return;
    };
    let Some(section) = build_propose_genome_landscape(state, scope_files, role) else {
        return;
    };
    if dispatch.prompt.len().saturating_add(section.len()) > CODEX_INPUT_BYTES
        && state
            .agents
            .agents_get(&dispatch.agent_id)
            .is_some_and(|lane| lane.is_codex())
    {
        return;
    }
    dispatch.prompt.push_str(&section);
}

// Mirror the swarm task role onto the clone's lane for the UI. Original roster
// agents keep their display name — only clones get their role overwritten.
fn apply_swarm_task_role(state: &mut AppState, dispatch: &SwarmDispatch) {
    let Some(role) = dispatch.task_role.as_deref() else {
        return;
    };
    // Never overwrite the role of an original roster agent.
    if !crate::swarm::is_any_clone_agent_id(&dispatch.agent_id) {
        return;
    }
    let Some(agent) = state.agents.agents_get_mut(&dispatch.agent_id) else {
        return;
    };
    // Capitalise the role for display (e.g. "review" → "Review").
    let display = titlecase_role(role);
    agent.role = display;
}

fn titlecase_role(role: &str) -> String {
    let mut chars = role.chars();
    match chars.next() {
        Some(first) => {
            let mut out = first.to_uppercase().to_string();
            out.extend(chars);
            out
        }
        None => String::new(),
    }
}

fn append_genome_observations(out: &mut String, mut rows: Vec<(&Path, &nit_core::GenomeReport)>) {
    const MAX_RANGES: usize = 3;
    const MAX_FILES: usize = 12;
    // GenomeReport stores functions in descending nesting-weighted order.
    // Keep a fixed number of ranges across the entire prompt section.
    rows.sort_unstable_by_key(|(path, report)| {
        let top = report.function_scores.first().map_or(0, |s| s.cognitive);
        (std::cmp::Reverse(top), *path)
    });
    rows.dedup_by_key(|(path, _)| *path);
    let mut ranges: Vec<_> = rows
        .iter()
        .flat_map(|(path, report)| {
            report
                .function_scores
                .iter()
                .take(MAX_RANGES)
                .filter(|s| s.cognitive > 0)
                .map(|score| (*path, score))
        })
        .collect();
    ranges.sort_unstable_by_key(|(path, score)| {
        (std::cmp::Reverse(score.cognitive), *path, score.start_line)
    });

    out.push_str("Cached observations only. Check relevant paths against the current source. Use the changed lines and tests to check behavior before proposing edits.\n");
    for (path, score) in ranges.iter().take(MAX_RANGES) {
        out.push_str(&format!(
            "- {path:?} lines {}-{}: {} control-flow nodes, nesting-weighted count {}\n",
            score.start_line, score.end_line, score.cyclomatic, score.cognitive,
        ));
    }
    for (path, report) in rows.iter().take(MAX_FILES) {
        out.push_str(&format!("- {path:?}: "));
        if report.recommendations.is_empty() {
            let count = report.function_scores.len();
            out.push_str(&format!(
                "{count} function{}",
                if count == 1 { "" } else { "s" }
            ));
        } else {
            out.push_str("source analysis unavailable");
        }
        out.push('\n');
    }
    if rows.len() > MAX_FILES {
        out.push_str(&format!("{} more files omitted.\n", rows.len() - MAX_FILES));
    }
}

// Only include this agent's modified files and the current editor buffer.
// Global shadow results and the last diff can belong to a different turn.
fn build_genome_context(state: &AppState, agent_id: &str) -> Option<String> {
    if !state.settings.genome.genome_context_enabled {
        return None;
    }
    let rows: Vec<_> = state
        .genome_turn_modified
        .get(agent_id)
        .into_iter()
        .flatten()
        .chain(state.editor_buffer().path())
        .filter_map(|path| {
            let report = state.genome_reports.get(path)?;
            let rel = path.strip_prefix(&state.workspace_root).unwrap_or(path);
            Some((rel, report))
        })
        .collect();
    if rows.is_empty() {
        return None;
    }
    let mut ctx = String::from("\n[genome context]\n");
    append_genome_observations(&mut ctx, rows);
    ctx.push_str(nit_core::GENOME_AGENT_INSTRUCTIONS);
    ctx.push_str("\n[/genome context]\n\n");
    Some(ctx)
}

pub(crate) fn dispatch_agent_prompt(
    state: &mut AppState,
    vitals: &mut VitalsState,
    codex: Option<&CodexRunner>,
    claude: Option<&ClaudeRunner>,
    agent_id: String,
    mission_id: Option<String>,
    prompt: String,
) {
    dispatch_turn(
        state,
        vitals,
        codex,
        claude,
        agent_id,
        mission_id,
        prompt.into(),
    );
}

fn dispatch_turn(
    state: &mut AppState,
    vitals: &mut VitalsState,
    codex: Option<&CodexRunner>,
    claude: Option<&ClaudeRunner>,
    agent_id: String,
    mission_id: Option<String>,
    prompt: TurnPrompt,
) {
    // Defensive: every dispatch path (chat, swarm, shadow, intake resume,
    // genome retry, agent follow-ups) funnels through here, so a single
    // empty-prompt guard at the chokepoint catches every future caller
    // that forgets the upstream `is_empty()` check. Drop with an Info
    // diag rather than panicking — a stray empty prompt should never
    // hard-fail the loop, and the diag preserves enough breadcrumb to
    // hunt down the source.
    if prompt.text.trim().is_empty() {
        state.agents.diag_events.push(AgentDiagnosticEvent {
            severity: AgentAlertSeverity::Info,
            source: "dispatch".into(),
            message: format!("dropped empty prompt for agent={agent_id} mission={mission_id:?}"),
            at: super::timestamp_label(state),
        });
        return;
    }
    // NOTE: genome context is prepended inside maybe_dispatch_codex_turn /
    // maybe_dispatch_claude_turn (and their queue-dequeue paths) so that every
    // code path that actually sends a prompt gets it exactly once.  Do NOT add
    // it here — that would duplicate the context.

    // The scheduler also accepts older rosters that only carry a lane name.
    let Some(lane) = state.agents.agents_get(&agent_id) else {
        return;
    };
    if lane.is_claude() {
        dispatch_claude_prompt(state, vitals, claude, agent_id, mission_id, prompt);
    } else if lane.is_codex() {
        dispatch_codex_prompt(state, vitals, codex, agent_id, mission_id, prompt);
    }
}

// Apply a Claude bus event, delegating state mutation to the generic
// `event.apply()` and then capturing the Claude session id (the moral
// equivalent of Codex thread id) from `TurnCompleted`.
pub(super) fn apply_claude_event(state: &mut AppState, event: &AgentBusEvent) {
    // First, apply the generic state mutation (status, messages, tokens, etc.).
    event.apply(state);

    // Then, store Claude session IDs from TurnCompleted events.
    if let AgentBusEvent::TurnCompleted {
        agent_id,
        mission_id,
        thread_id: Some(session_id),
        ..
    } = event
    {
        let is_claude = state
            .agents
            .agents_get(agent_id)
            .is_some_and(|lane| lane.is_claude());
        if is_claude {
            if let Some(mission_id) = mission_id.as_deref() {
                state
                    .agents
                    .claude_mission_session_ids
                    .entry(mission_id.to_string())
                    .or_default()
                    .insert(agent_id.clone(), session_id.clone());
            } else {
                state
                    .agents
                    .claude_session_ids
                    .insert(agent_id.clone(), session_id.clone());
            }
        }
    }
}

pub(super) fn claude_session_context_not_found(message: &str) -> bool {
    let lower = message.to_lowercase();
    lower.contains("session not found")
        || lower.contains("session_id")
        || lower.contains("invalid session")
}

pub(super) fn clear_claude_session_context_for_agent(
    state: &mut AppState,
    agent_id: &str,
    mission_id: Option<&str>,
) {
    if let Some(mission_id) = mission_id {
        if let Some(map) = state.agents.claude_mission_session_ids.get_mut(mission_id) {
            map.remove(agent_id);
        }
    } else {
        state.agents.claude_session_ids.remove(agent_id);
    }
}
