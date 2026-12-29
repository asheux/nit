use nit_core::{AgentMessage, AgentStatus, AppState, MissionPhase};
use std::collections::{HashMap, HashSet};

use super::{
    chat_clone_base_id, effective_max_swarm_size, is_chat_clone_agent_id, is_swarm_clone_agent_id,
    swarm_clone_base_id, tasks_terminal_count, ParsedSwarmPlan, SwarmMissionKind, SwarmRun,
    SwarmSize, SwarmStage, SwarmTemplate, DEFAULT_SWARM_SIZE,
};

pub(crate) fn next_mission_id(
    state: &AppState,
    workspace: &std::path::Path,
) -> std::io::Result<String> {
    use std::fs;
    let directory = nit_core::followups::ensure_directory(workspace, &[".nit", "swarm"])?;
    let mut last = state.agents.missions.len();
    let number = |id: &str| id.strip_prefix("mis-")?.parse::<usize>().ok();
    for mission in &state.agents.missions {
        last = last.max(number(&mission.id).unwrap_or(0));
    }
    for entry in fs::read_dir(&directory)? {
        last = last.max(number(&entry?.file_name().to_string_lossy()).unwrap_or(0));
    }
    loop {
        last = last
            .checked_add(1)
            .ok_or_else(|| std::io::Error::other("no mission IDs available"))?;
        let id = format!("mis-{last:03}");
        match fs::create_dir(directory.join(&id)) {
            Ok(()) => return Ok(id),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
}

pub(super) fn swarm_mission_title(
    root_prompt: &str,
    mission_id: &str,
    template: SwarmTemplate,
    mission_kind: SwarmMissionKind,
) -> String {
    let first = root_prompt.lines().next().unwrap_or("Swarm mission").trim();
    let label = template.label();
    let kind_suffix = match mission_kind {
        SwarmMissionKind::General => String::new(),
        other => format!(" ({})", other.label()),
    };
    if first.is_empty() {
        return format!("{mission_id} swarm[{label}]{kind_suffix}");
    }
    let title: String = first.chars().take(48).collect();
    format!("Swarm[{label}]{kind_suffix}: {title}")
}

pub(super) fn timestamp_label(state: &AppState) -> String {
    format!("t+{}", state.metrics.frame_count)
}

fn find_mission_mut<'a>(
    state: &'a mut AppState,
    mission_id: &str,
) -> Option<&'a mut nit_core::MissionRecord> {
    state
        .agents
        .missions
        .iter_mut()
        .find(|m| m.id == mission_id)
}

pub(super) fn update_mission_phase(state: &mut AppState, mission_id: &str, phase: MissionPhase) {
    let at = timestamp_label(state);
    let Some(mission) = find_mission_mut(state, mission_id) else {
        return;
    };
    mission.phase = phase;
    mission.updated_at = at;
}

pub(super) fn abort_swarm_plan_preflight(
    state: &mut AppState,
    run: &mut SwarmRun,
    parsed: ParsedSwarmPlan,
) {
    if parsed.integrator_agent_id.is_some() {
        run.integrator_agent_id = parsed.integrator_agent_id;
    }
    run.tasks = parsed.tasks;
    run.synthesis_prompt = parsed.synthesis_prompt;
    run.stage = SwarmStage::Planning;

    let at = timestamp_label(state);
    let mission_id = run.mission_id.clone();
    let Some(mission) = find_mission_mut(state, &mission_id) else {
        return;
    };
    mission.status = "FAILED".into();
    mission.phase = MissionPhase::Plan;
    mission.updated_at = at;
}

pub(super) fn update_mission_final(state: &mut AppState, mission_id: &str, status: &str) {
    let at = timestamp_label(state);
    let Some(mission) = find_mission_mut(state, mission_id) else {
        return;
    };
    mission.status = status.into();
    mission.phase = MissionPhase::Report;
    mission.updated_at = at;
}

pub(super) fn update_mission_status(
    state: &mut AppState,
    run: &SwarmRun,
    done_override: Option<usize>,
) {
    let at = timestamp_label(state);
    let done = done_override.unwrap_or_else(|| tasks_terminal_count(&run.tasks));
    let total = run.tasks.len().max(1);
    let status_text = match run.stage {
        SwarmStage::Planning => "PLAN".into(),
        SwarmStage::Executing => format!("EXEC {done}/{total}"),
        SwarmStage::Proving => "PROOF".into(),
        SwarmStage::Verifying => "VERIFY".into(),
        SwarmStage::Synthesizing => "SYNTH".into(),
    };
    let mission_id = run.mission_id.clone();
    let Some(mission) = find_mission_mut(state, &mission_id) else {
        return;
    };
    mission.status = status_text;
    mission.updated_at = at;
}

pub fn select_swarm_agents(
    state: &AppState,
    planner: &str,
    size: SwarmSize,
    _template: Option<&str>,
) -> Vec<String> {
    select_runnable_swarm_agents(state, planner, size, |_| true)
}

pub(crate) fn select_runnable_swarm_agents(
    state: &AppState,
    planner: &str,
    size: SwarmSize,
    runnable: impl Fn(&str) -> bool,
) -> Vec<String> {
    let mut agents = vec![planner.to_string()];

    let target = match size {
        SwarmSize::Default => DEFAULT_SWARM_SIZE,
        SwarmSize::All => usize::MAX,
        SwarmSize::Count(n) => n,
    }
    .clamp(1, effective_max_swarm_size());
    let take = target.saturating_sub(1);
    if take == 0 || state.agents.swarm_priority_agent_ids.is_empty() {
        return agents;
    }

    // The roster marks belong to the operator. Only rank the eligible
    // lanes, and preserve their order when their workloads are equal.
    let workload = agent_workloads(state);
    let mut seen = HashSet::new();
    let mut candidates: Vec<_> = state
        .agents
        .agents
        .iter()
        .filter(|lane| !lane.shadow && (lane.is_codex() || lane.is_claude()))
        .filter(|lane| lane.id.as_str() != planner)
        .filter(|lane| !is_any_clone_lane(lane.id.as_str()))
        .filter(|lane| !crate::multipane::agent_id::is_multipane_pane_id(&lane.id))
        .filter(|lane| is_priority_agent(state, lane.id.as_str()))
        .filter(|lane| runnable(&lane.id) && seen.insert(lane.id.as_str()))
        .map(|lane| (workload(&lane.id), &lane.id))
        .collect();
    candidates.sort_by_key(|&(workload, _)| workload);
    agents.extend(candidates.into_iter().take(take).map(|(_, id)| id.clone()));
    agents
}

fn is_any_clone_lane(id: &str) -> bool {
    is_swarm_clone_agent_id(id) || is_chat_clone_agent_id(id)
}

// What the operator would have gotten if the FD ceiling and roster pool were
// both unbounded — the literal numeric request behind the `SwarmSize` enum.
// Used by `chat_input` to detect when an explicit `@swarm N` got silently
// clamped, so the operator gets a "requested X, started Y" message instead
// of a confusing reduced swarm.
pub fn swarm_intended_size(state: &AppState, size: SwarmSize) -> usize {
    match size {
        SwarmSize::Default => DEFAULT_SWARM_SIZE,
        SwarmSize::All => state
            .agents
            .agents
            .iter()
            .filter(|lane| !lane.shadow && (lane.is_codex() || lane.is_claude()))
            .filter(|lane| !is_any_clone_lane(lane.id.as_str()))
            .filter(|lane| !crate::multipane::agent_id::is_multipane_pane_id(&lane.id))
            .filter(|lane| {
                state.agents.swarm_priority_agent_ids.is_empty()
                    || state.agents.selected_agent.as_deref() == Some(lane.id.as_str())
                    || is_priority_agent(state, &lane.id)
            })
            .map(|lane| lane.id.as_str())
            .collect::<HashSet<_>>()
            .len()
            .max(1),
        SwarmSize::Count(n) => n.max(1),
    }
}

// While propose-a / propose-b / judge / review run for `agent_id`, the main
// lane itself is idle, but the operator's previous prompt is still in
// flight — a new prompt must queue rather than race ahead of review and
// dispatch on top of half-finished context.
fn in_flight_ids(state: &AppState) -> impl Iterator<Item = &str> {
    let running = state
        .agents
        .agents
        .iter()
        .filter(|lane| lane.status == AgentStatus::Running)
        .map(|lane| lane.id.as_str());
    state
        .agents
        .active_turns
        .keys()
        .map(String::as_str)
        .chain(running)
        .flat_map(|id| {
            std::iter::once(id).chain(id.split_once("#shadow-").map(|(parent, _)| parent))
        })
}

fn queued_ids(state: &AppState) -> impl Iterator<Item = &str> {
    state
        .agents
        .queued_codex_turns
        .iter()
        .map(|turn| turn.agent_id.as_str())
        .chain(
            state
                .agents
                .queued_claude_turns
                .iter()
                .map(|turn| turn.agent_id.as_str()),
        )
}

pub(crate) fn is_agent_in_flight(state: &AppState, agent_id: &str) -> bool {
    state.agents.active_turns.contains_key(agent_id)
        || in_flight_ids(state).any(|id| id == agent_id)
}

pub fn is_agent_busy(state: &AppState, agent_id: &str) -> bool {
    is_agent_in_flight(state, agent_id) || queued_ids(state).any(|id| id == agent_id)
}

/// Index busy lanes once per selection, even when
/// hundreds of workers are eligible. Lane counters include queued turns.
pub(super) fn agent_workloads(state: &AppState) -> impl Fn(&str) -> (bool, usize) + '_ {
    let mut loads: HashMap<&str, usize> = HashMap::new();
    for id in in_flight_ids(state) {
        loads.entry(id).or_default();
    }
    for id in queued_ids(state) {
        *loads.entry(id).or_default() += 1;
    }
    for lane in &state.agents.agents {
        if lane.queue_len > 0 {
            let count = loads.entry(&lane.id).or_default();
            *count = (*count).max(lane.queue_len);
        }
    }
    move |id| loads.get(id).map_or((false, 0), |&count| (true, count))
}

// Understands chat clones (`#chat-clone-`), swarm clones (`#swarm-`), shadow
// clones (`#shadow-`), and intake lanes. Without shadow-awareness here,
// [`is_agent_family_busy`] wouldn't notice that a base agent's shadow
// pipeline is in flight, and `@new` / queueing decisions would race.
pub fn resolve_base_agent_id(agent_id: &str) -> &str {
    chat_clone_base_id(agent_id)
        .or_else(|| swarm_clone_base_id(agent_id))
        .or_else(|| crate::shadow::parse_shadow_lane_id(agent_id).map(|(base, _, _)| base))
        .or_else(|| crate::intake::parse_intake_lane_id(agent_id).map(|(base, _)| base))
        .unwrap_or(agent_id)
}

pub fn is_agent_family_busy(state: &AppState, agent_id: &str) -> bool {
    let base = resolve_base_agent_id(agent_id);
    in_flight_ids(state)
        .chain(queued_ids(state))
        .any(|id| resolve_base_agent_id(id) == base)
}

pub(super) fn is_priority_agent(state: &AppState, agent_id: &str) -> bool {
    if state.agents.swarm_priority_agent_ids.contains(agent_id) {
        return true;
    }
    if let Some(base_id) = swarm_clone_base_id(agent_id) {
        return state.agents.swarm_priority_agent_ids.contains(base_id);
    }
    false
}

pub fn push_system_message_to_mission(state: &mut AppState, mission_id: &str, text: String) {
    state.agents.messages.push(AgentMessage {
        at: timestamp_label(state),
        channel: nit_core::AgentChannel::Broadcast,
        agent_id: Some("swarm".into()),
        mission_id: Some(mission_id.to_string()),
        text,
        prompt_msg_idx: None,
        turn: None,
        kind: None,
    });
}

// The chat console hides ordinary `agent_id == "swarm"` broadcasts as
// redundant with per-agent callouts; messages tagged `SYSTEM_ALERT_KIND`
// bypass that filter so operator-facing warnings (FD-bound clamp, pool-bound
// clamp, large-swarm advisory) always render.
pub const SYSTEM_ALERT_KIND: &str = "system-alert";

// Reserved for alerts the operator MUST see (clamp warnings, ulimit advice).
pub fn push_system_alert_to_mission(state: &mut AppState, mission_id: &str, text: String) {
    push_system_alert(state, Some(mission_id), text);
}

pub(crate) fn push_system_alert(state: &mut AppState, mission_id: Option<&str>, text: String) {
    state.agents.messages.push(AgentMessage {
        at: timestamp_label(state),
        channel: nit_core::AgentChannel::Broadcast,
        agent_id: Some("swarm".into()),
        mission_id: mission_id.map(str::to_owned),
        text,
        prompt_msg_idx: None,
        turn: None,
        kind: Some(SYSTEM_ALERT_KIND.into()),
    });
}

pub(super) fn tag_last_agent_message_kind(
    state: &mut AppState,
    agent_id: &str,
    mission_id: &str,
    kind: &str,
) {
    if let Some(msg) = state.agents.messages.iter_mut().rev().find(|msg| {
        msg.agent_id.as_deref() == Some(agent_id) && msg.mission_id.as_deref() == Some(mission_id)
    }) {
        msg.kind = Some(kind.to_string());
    }
}
