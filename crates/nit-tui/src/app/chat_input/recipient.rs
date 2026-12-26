use super::{AppState, ClaudeRunner, CodexRunner};
use crate::multipane::agent_id;

pub(crate) fn chat_lane_runnable(state: &AppState, lane: &nit_core::AgentLane) -> bool {
    !lane.shadow
        && ((lane.is_codex() && state.agents.codex_cli_available)
            || (lane.is_claude() && state.agents.claude_cli_available))
}

/// Eligibility for an explicit direct address, shared by the picker and send.
/// A base model can start a new conversation after a mission. A temporary
/// chat clone can only continue work in its own conversation.
pub(crate) fn direct_recipient_available(
    state: &AppState,
    lane: &nit_core::AgentLane,
    pane: Option<&nit_core::PaneSession>,
    mission: Option<&str>,
) -> bool {
    direct_recipient_eligible(state, lane, pane, mission, |context| {
        let id = lane.id.as_str();
        let owns = |worker: &str| {
            worker == id
                || crate::shadow::parse_shadow_lane_id(worker)
                    .is_some_and(|(parent, _, _)| parent == id)
        };
        state.agents.agents.iter().any(|worker| {
            owns(&worker.id)
                && worker.current_mission.as_deref() == context
                && (worker.status == nit_core::AgentStatus::Running
                    || state.agents.active_turns.contains_key(&worker.id))
        }) || state
            .agents
            .queued_codex_turns
            .iter()
            .any(|q| owns(&q.agent_id) && q.mission_id.as_deref() == context)
            || state
                .agents
                .queued_claude_turns
                .iter()
                .any(|q| owns(&q.agent_id) && q.mission_id.as_deref() == context)
    })
}

/// The picker indexes lane activity once. The sender checks it on demand.
pub(crate) fn direct_recipient_eligible(
    state: &AppState,
    lane: &nit_core::AgentLane,
    pane: Option<&nit_core::PaneSession>,
    mission: Option<&str>,
    active: impl FnOnce(Option<&str>) -> bool,
) -> bool {
    let id = lane.id.as_str();
    if !chat_lane_runnable(state, lane)
        || id.is_empty()
        || id.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return false;
    }
    // Both providers strip everything after the first '#'. Only accept
    // decorations that Nit actually creates, even for restored lanes.
    let base = match id.split_once("#chat-clone-") {
        Some((base, n)) if n.len() == 2 && n != "00" && n.bytes().all(|b| b.is_ascii_digit()) => {
            base
        }
        Some(_) => return false,
        None => id,
    };
    if base.is_empty() {
        return false;
    }
    let context = if let Some(pane) = pane {
        if pane.agent_id != base && pane.selected_agent_id.as_deref() != Some(base) {
            return false;
        }
        if let Some((slug, _)) = base.split_once('#') {
            if slug.is_empty() || base != agent_id::pane_agent_id(slug, pane.pane_id) {
                return false;
            }
        } else if base != id {
            return false;
        }
        let chat = (!pane.chat_mission_id.is_empty()).then_some(pane.chat_mission_id.as_str());
        let context = mission.or(chat);
        if context.is_some_and(|mid| mid != agent_id::pane_chat_mission_id(pane.pane_id))
            || chat.is_some_and(|own| Some(own) != context)
        {
            return false;
        }
        context
    } else {
        if mission.is_some() || base.contains('#') {
            return false;
        }
        None
    };
    base == id || (lane.current_mission.as_deref() == context && active(context))
}

pub(crate) fn chat_recipient(state: &AppState) -> Option<&str> {
    if state.agents.chat_needs_recipient {
        return None;
    }
    let id = state.agents.selected_agent.as_deref()?;
    state
        .agents
        .agents_get(id)
        .filter(|lane| chat_lane_runnable(state, lane))
        .map(|lane| lane.id.as_str())
}

pub(super) fn runner_available(
    state: &AppState,
    id: &str,
    codex: Option<&CodexRunner>,
    claude: Option<&ClaudeRunner>,
) -> bool {
    state.agents.agents_get(id).is_some_and(|lane| {
        chat_lane_runnable(state, lane)
            && ((lane.is_codex() && codex.is_some()) || (lane.is_claude() && claude.is_some()))
    })
}

/// Only confirm ordinary sends that reached an active runner or its busy queue.
pub(super) fn accepted(state: &AppState, index: usize) -> bool {
    let agents = &state.agents;
    agents
        .queued_codex_turns
        .iter()
        .any(|q| q.prompt_msg_idx == Some(index))
        || agents
            .queued_claude_turns
            .iter()
            .any(|q| q.prompt_msg_idx == Some(index))
        || agents.active_turns.keys().any(|id| {
            agents.codex_turn_prompt_idx.get(id) == Some(&index)
                || agents.claude_turn_prompt_idx.get(id) == Some(&index)
        })
}
