use std::collections::{HashMap, HashSet, VecDeque};

use nit_core::{AgentStatus, AppState};

use super::{SwarmRun, SwarmSize, SwarmTemplate, DEFAULT_SWARM_SIZE};

/// Infix in a swarm clone's agent_id: `<base>#swarm-<mission_id>-clone-NN`.
/// Single source of truth — every site that splits or matches the swarm
/// clone naming convention should reference this constant.
pub const SWARM_CLONE_INFIX: &str = "#swarm-";

pub(super) fn swarm_clone_base_id(agent_id: &str) -> Option<&str> {
    agent_id
        .split_once(SWARM_CLONE_INFIX)
        .map(|(base_id, _)| base_id)
}

pub(super) fn is_swarm_clone_agent_id(agent_id: &str) -> bool {
    swarm_clone_base_id(agent_id).is_some()
}

pub fn chat_clone_base_id(agent_id: &str) -> Option<&str> {
    agent_id.split_once("#chat-clone-").map(|(base, _)| base)
}

pub fn is_chat_clone_agent_id(agent_id: &str) -> bool {
    chat_clone_base_id(agent_id).is_some()
}

pub fn is_any_clone_agent_id(agent_id: &str) -> bool {
    is_swarm_clone_agent_id(agent_id) || is_chat_clone_agent_id(agent_id)
}

/// Display only. Addresses, receipts and selection use the original ID.
pub fn compact_agent_display_id(agent_id: &str) -> String {
    if let Some(name) = super::clone_callsign(agent_id) {
        return name;
    }
    // Legacy or composite IDs may have extra text after the slot number.
    if let Some((base, rest)) = agent_id.split_once(SWARM_CLONE_INFIX) {
        // rest is e.g. "mis-002-clone-01"; extract "clone-NN" suffix.
        if let Some(clone_pos) = rest.find("clone-") {
            return format!("{base}#{}", &rest[clone_pos..]);
        }
    }
    agent_id.to_string()
}

pub(super) fn is_swarm_clone_for_mission(agent_id: &str, mission_id: &str) -> bool {
    let Some((_base_id, rest)) = agent_id.split_once(SWARM_CLONE_INFIX) else {
        return false;
    };
    rest.strip_prefix(mission_id)
        .is_some_and(|suffix| suffix.starts_with('-'))
}

/// Propagate Codex runtime metadata (context window, reasoning efforts) from
/// the base agent lane to a swarm/chat clone lane so the clone inherits the
/// same token accounting and selected-effort UX without an extra probe.
pub(crate) fn copy_codex_runtime_metadata(state: &mut AppState, base_id: &str, clone_id: &str) {
    if let Some(tokens) = state
        .agents
        .codex_effective_context_window_tokens
        .get(base_id)
        .copied()
    {
        state
            .agents
            .codex_effective_context_window_tokens
            .insert(clone_id.to_string(), tokens);
    }
    if let Some(effort) = state
        .agents
        .codex_default_reasoning_effort
        .get(base_id)
        .cloned()
    {
        state
            .agents
            .codex_default_reasoning_effort
            .insert(clone_id.to_string(), effort);
    }
    if let Some(efforts) = state
        .agents
        .codex_supported_reasoning_efforts
        .get(base_id)
        .cloned()
    {
        state
            .agents
            .codex_supported_reasoning_efforts
            .insert(clone_id.to_string(), efforts);
    }
    if let Some(effort) = state
        .agents
        .codex_selected_reasoning_effort
        .get(base_id)
        .cloned()
    {
        state
            .agents
            .codex_selected_reasoning_effort
            .insert(clone_id.to_string(), effort);
    }
}

/// Propagate Claude runtime metadata (context window, effort selection) from
/// the base agent lane to a swarm/chat clone lane so the clone inherits the
/// same token accounting and selected-effort UX without an extra probe.
pub(crate) fn copy_claude_runtime_metadata(state: &mut AppState, base_id: &str, clone_id: &str) {
    if let Some(tokens) = state
        .agents
        .claude_effective_context_window_tokens
        .get(base_id)
        .copied()
    {
        state
            .agents
            .claude_effective_context_window_tokens
            .insert(clone_id.to_string(), tokens);
    }
    if let Some(effort) = state.agents.claude_default_effort.get(base_id).cloned() {
        state
            .agents
            .claude_default_effort
            .insert(clone_id.to_string(), effort);
    }
    if let Some(efforts) = state.agents.claude_supported_efforts.get(base_id).cloned() {
        state
            .agents
            .claude_supported_efforts
            .insert(clone_id.to_string(), efforts);
    }
    if let Some(effort) = state.agents.claude_selected_effort.get(base_id).cloned() {
        state
            .agents
            .claude_selected_effort
            .insert(clone_id.to_string(), effort);
    }
}

pub(crate) fn insert_swarm_clone_lane(
    state: &mut AppState,
    base_id: &str,
    clone_lane: nit_core::AgentLane,
) {
    if state.agents.agents_get(clone_lane.id.as_str()).is_some() {
        return;
    }
    let insert_pos = clone_insert_pos(state, base_id);
    state.agents.agents.insert(insert_pos, clone_lane);
    state.agents.rebuild_agents_index();
}

fn clone_insert_pos(state: &AppState, base_id: &str) -> usize {
    let Some(base_pos) = state
        .agents
        .agents
        .iter()
        .position(|lane| lane.id == base_id)
    else {
        return state.agents.agents.len();
    };

    let mut insert_pos = base_pos.saturating_add(1);
    while insert_pos < state.agents.agents.len() {
        let lane = &state.agents.agents[insert_pos];
        if swarm_clone_base_id(lane.id.as_str()) == Some(base_id)
            || chat_clone_base_id(lane.id.as_str()) == Some(base_id)
        {
            insert_pos = insert_pos.saturating_add(1);
        } else {
            break;
        }
    }
    insert_pos
}

/// Bulk version of `drain_queued_turns_for_agent` for the abort path —
/// drains queued turns for every agent in the slice in one pass so a
/// large-mission abort doesn't do N separate Vec scans. Mirrors the
/// queue_len bookkeeping in the single-agent function.
pub(crate) fn drain_queued_turns_for_agents(
    state: &mut AppState,
    agent_ids: &[String],
    mission: Option<&str>,
) {
    if agent_ids.is_empty() {
        return;
    }
    let target: HashSet<&str> = agent_ids.iter().map(|s| s.as_str()).collect();

    let mut removed_per_agent: HashMap<String, usize> = HashMap::new();
    state.agents.queued_codex_turns.retain(|t| {
        if mission.is_none_or(|mid| t.mission_id.as_deref() == Some(mid))
            && target.contains(t.agent_id.as_str())
        {
            *removed_per_agent.entry(t.agent_id.clone()).or_insert(0) += 1;
            false
        } else {
            true
        }
    });
    state.agents.queued_claude_turns.retain(|t| {
        if mission.is_none_or(|mid| t.mission_id.as_deref() == Some(mid))
            && target.contains(t.agent_id.as_str())
        {
            *removed_per_agent.entry(t.agent_id.clone()).or_insert(0) += 1;
            false
        } else {
            true
        }
    });
    for (agent_id, count) in removed_per_agent {
        if let Some(agent) = state.agents.agents_get_mut(&agent_id) {
            agent.queue_len = agent.queue_len.saturating_sub(count);
        }
    }
}

/// Drain all queued Codex and Claude turns for a specific agent, decrementing
/// `queue_len` for each removed turn. Used when a task agent fails during
/// swarm execution so that orphaned queued turns don't leak.
pub(crate) fn drain_queued_turns_for_agent(state: &mut AppState, agent_id: &str) {
    drain_matching_turns(state, agent_id, |_| true);
}

pub(crate) fn drain_matching_turns(
    state: &mut AppState,
    agent_id: &str,
    matches_mission: impl Fn(Option<&str>) -> bool,
) -> usize {
    let agents = &mut state.agents;
    let before = agents.queued_codex_turns.len() + agents.queued_claude_turns.len();
    agents
        .queued_codex_turns
        .retain(|t| t.agent_id != agent_id || !matches_mission(t.mission_id.as_deref()));
    agents
        .queued_claude_turns
        .retain(|t| t.agent_id != agent_id || !matches_mission(t.mission_id.as_deref()));
    let removed = before - agents.queued_codex_turns.len() - agents.queued_claude_turns.len();
    if let Some(agent) = agents.agents_get_mut(agent_id) {
        agent.queue_len = agent.queue_len.saturating_sub(removed);
    }
    removed
}

pub(super) fn cleanup_swarm_clones_for_mission(state: &mut AppState, mission_id: &str) {
    let clone_ids: HashSet<String> = state
        .agents
        .agents
        .iter()
        .filter(|lane| is_swarm_clone_for_mission(lane.id.as_str(), mission_id))
        .map(|lane| lane.id.clone())
        .collect();
    if clone_ids.is_empty() {
        return;
    }

    drain_codex_queue_for_clones(state, &clone_ids);
    drain_claude_queue_for_clones(state, &clone_ids);
    purge_per_clone_runtime_state(state, &clone_ids);
    purge_per_mission_runtime_state(state, mission_id, &clone_ids);
    remove_clones_and_restore_selection(state, &clone_ids);
}

fn drain_codex_queue_for_clones(state: &mut AppState, clone_ids: &HashSet<String>) {
    drain_queue_for_clones(
        state,
        clone_ids,
        |s| &mut s.agents.queued_codex_turns,
        |turn| turn.agent_id.as_str(),
    );
}

fn drain_claude_queue_for_clones(state: &mut AppState, clone_ids: &HashSet<String>) {
    drain_queue_for_clones(
        state,
        clone_ids,
        |s| &mut s.agents.queued_claude_turns,
        |turn| turn.agent_id.as_str(),
    );
}

fn drain_queue_for_clones<T>(
    state: &mut AppState,
    clone_ids: &HashSet<String>,
    get_queue: impl Fn(&mut AppState) -> &mut VecDeque<T>,
    turn_agent_id: impl Fn(&T) -> &str,
) {
    let decrements: Vec<String> = get_queue(state)
        .iter()
        .filter(|turn| clone_ids.contains(turn_agent_id(turn)))
        .map(|turn| turn_agent_id(turn).to_string())
        .collect();
    for agent_id in decrements {
        if let Some(agent) = state.agents.agents_get_mut(&agent_id) {
            agent.queue_len = agent.queue_len.saturating_sub(1);
        }
    }
    get_queue(state).retain(|turn| !clone_ids.contains(turn_agent_id(turn)));
}

fn purge_per_clone_runtime_state(state: &mut AppState, clone_ids: &HashSet<String>) {
    for clone_id in clone_ids.iter() {
        state.agents.active_turns.remove(clone_id);
        state.agents.codex_thread_ids.remove(clone_id);
        state.agents.codex_used_tokens.remove(clone_id);
        state.agents.codex_context_remaining_pct.remove(clone_id);
        state
            .agents
            .codex_effective_context_window_tokens
            .remove(clone_id);
        state.agents.codex_default_reasoning_effort.remove(clone_id);
        state
            .agents
            .codex_supported_reasoning_efforts
            .remove(clone_id);
        state
            .agents
            .codex_selected_reasoning_effort
            .remove(clone_id);
        state.agents.claude_session_ids.remove(clone_id);
        state.agents.claude_used_tokens.remove(clone_id);
        state.agents.claude_context_remaining_pct.remove(clone_id);
        state
            .agents
            .claude_effective_context_window_tokens
            .remove(clone_id);
        state.agents.claude_default_effort.remove(clone_id);
        state.agents.claude_supported_efforts.remove(clone_id);
        state.agents.claude_selected_effort.remove(clone_id);
        state.agents.swarm_role_by_agent_id.remove(clone_id);
        state.agents.swarm_priority_agent_ids.remove(clone_id);
        state
            .agents
            .roster_tree_collapsed_agent_ids
            .remove(clone_id);
    }
}

fn purge_per_mission_runtime_state(
    state: &mut AppState,
    mission_id: &str,
    clone_ids: &HashSet<String>,
) {
    prune_mission_map(
        &mut state.agents.codex_mission_thread_ids,
        mission_id,
        clone_ids,
    );
    prune_mission_map(
        &mut state.agents.codex_mission_used_tokens,
        mission_id,
        clone_ids,
    );
    prune_mission_map(
        &mut state.agents.codex_mission_context_remaining_pct,
        mission_id,
        clone_ids,
    );
    prune_mission_map(
        &mut state.agents.claude_mission_session_ids,
        mission_id,
        clone_ids,
    );
    prune_mission_map(
        &mut state.agents.claude_mission_used_tokens,
        mission_id,
        clone_ids,
    );
    prune_mission_map(
        &mut state.agents.claude_mission_context_remaining_pct,
        mission_id,
        clone_ids,
    );
}

fn prune_mission_map<V>(
    map: &mut HashMap<String, HashMap<String, V>>,
    mission_id: &str,
    clone_ids: &HashSet<String>,
) {
    let drop_outer = if let Some(inner) = map.get_mut(mission_id) {
        inner.retain(|agent_id, _| !clone_ids.contains(agent_id.as_str()));
        inner.is_empty()
    } else {
        false
    };
    if drop_outer {
        map.remove(mission_id);
    }
}

fn remove_clones_and_restore_selection(state: &mut AppState, clone_ids: &HashSet<String>) {
    let selected_was_clone = state
        .agents
        .selected_agent
        .as_deref()
        .is_some_and(|id| clone_ids.contains(id));
    let base_of_selected = state
        .agents
        .selected_agent
        .as_deref()
        .and_then(swarm_clone_base_id)
        .map(str::to_string);

    state
        .agents
        .agents
        .retain(|lane| !clone_ids.contains(&lane.id));
    state.agents.rebuild_agents_index();

    if selected_was_clone {
        if let Some(ref base_id) = base_of_selected {
            state.agents.selected_agent = Some(base_id.clone());
            state.agents.roster_selected = state
                .agents
                .agents
                .iter()
                .position(|lane| lane.id == *base_id)
                .unwrap_or(0);
        } else {
            state.agents.roster_selected = state
                .agents
                .roster_selected
                .min(state.agents.agents.len().saturating_sub(1));
            state.agents.selected_agent = state
                .agents
                .agents
                .get(state.agents.roster_selected)
                .map(|lane| lane.id.clone());
        }
        state.agents.roster_tree_selected = None;
    } else if let Some(selected_id) = state.agents.selected_agent.clone() {
        if let Some(idx) = state
            .agents
            .agents
            .iter()
            .position(|lane| lane.id == selected_id)
        {
            state.agents.roster_selected = idx;
        }
    }
}

/// Remove a single idle chat clone from the roster, preserving messages and artifacts.
pub fn cleanup_idle_chat_clone(state: &mut AppState, clone_id: &str) {
    if !is_chat_clone_agent_id(clone_id) {
        return;
    }
    // Only remove if actually idle with nothing queued.
    let dominated = state
        .agents
        .agents
        .iter()
        .any(|a| a.id == clone_id && a.status == AgentStatus::Idle && a.queue_len == 0);
    if !dominated {
        return;
    }

    // Chat clone IDs are reused. Retire provider sessions and usage for
    // both direct turns and synthetic pane missions before releasing the ID.
    purge_per_clone_runtime_state(state, &HashSet::from([clone_id.to_owned()]));
    fn remove_clone<V>(map: &mut HashMap<String, HashMap<String, V>>, id: &str) {
        map.retain(|_, lanes| {
            lanes.remove(id);
            !lanes.is_empty()
        });
    }
    remove_clone(&mut state.agents.codex_mission_thread_ids, clone_id);
    remove_clone(&mut state.agents.codex_mission_used_tokens, clone_id);
    remove_clone(
        &mut state.agents.codex_mission_context_remaining_pct,
        clone_id,
    );
    remove_clone(&mut state.agents.claude_mission_session_ids, clone_id);
    remove_clone(&mut state.agents.claude_mission_used_tokens, clone_id);
    remove_clone(
        &mut state.agents.claude_mission_context_remaining_pct,
        clone_id,
    );

    let selected_clone_removed = state.agents.selected_agent.as_deref() == Some(clone_id);
    let old_roster_selected = state.agents.roster_selected;

    state.agents.agents.retain(|lane| lane.id != clone_id);
    state.agents.rebuild_agents_index();

    if state.agents.agents.is_empty() {
        state.agents.selected_agent = None;
        state.agents.roster_selected = 0;
        state.agents.roster_tree_selected = None;
        return;
    }

    if selected_clone_removed {
        state.agents.roster_selected =
            old_roster_selected.min(state.agents.agents.len().saturating_sub(1));
        state.agents.selected_agent = state
            .agents
            .agents
            .get(state.agents.roster_selected)
            .map(|lane| lane.id.clone());
        state.agents.roster_tree_selected = None;
    } else if let Some(selected_id) = state.agents.selected_agent.clone() {
        if let Some(idx) = state
            .agents
            .agents
            .iter()
            .position(|lane| lane.id == selected_id)
        {
            state.agents.roster_selected = idx;
        }
    }
}

pub fn create_chat_clone(state: &mut AppState, base_id: &str) -> Option<String> {
    let effective_base = chat_clone_base_id(base_id).unwrap_or(base_id);
    let base_lane = state
        .agents
        .agents
        .iter()
        .find(|lane| lane.id == effective_base)
        .cloned()?;

    let prefix = format!("{effective_base}#chat-clone-");
    let used: HashSet<_> = state
        .agents
        .agents
        .iter()
        .filter_map(|lane| lane.id.strip_prefix(&prefix)?.parse::<usize>().ok())
        .collect();
    let clone_num = (1..).find(|n| !used.contains(n))?;

    let clone_id = format!("{effective_base}#chat-clone-{clone_num:02}");
    let base_role = base_lane.role.trim();
    let display_role = if base_role.is_empty() {
        format!("(clone {clone_num:02})")
    } else {
        format!("{base_role} (clone {clone_num:02})")
    };

    let mut lane = base_lane;
    lane.id = clone_id.clone();
    lane.role = display_role;
    lane.status = AgentStatus::Idle;
    lane.queue_len = 0;
    lane.heartbeat_age_secs = 0;
    lane.current_mission = None;

    insert_swarm_clone_lane(state, effective_base, lane);
    copy_codex_runtime_metadata(state, effective_base, &clone_id);
    copy_claude_runtime_metadata(state, effective_base, &clone_id);

    Some(clone_id)
}

/// Reserve worker identities for planning without allocating provider lanes.
/// A follow-up can reuse the same identities even after cleanup.
pub(super) fn reserve_clone_ids(
    state: &mut AppState,
    mission_id: &str,
    template: SwarmTemplate,
    size: SwarmSize,
    planner_agent_id: &str,
    agents: &mut Vec<String>,
) -> bool {
    if !matches!(
        template,
        SwarmTemplate::Lab | SwarmTemplate::Parallel | SwarmTemplate::Bulk
    ) {
        return true;
    }

    let target = match size {
        SwarmSize::Default => DEFAULT_SWARM_SIZE,
        SwarmSize::All => return true,
        SwarmSize::Count(n) => n,
    }
    .max(1);
    if agents.len() >= target {
        return true;
    }

    // Additional clones always come from the planner (the original
    // roster-selected agent), regardless of how many priority agents
    // were already picked.
    if !state
        .agents
        .agents_get(planner_agent_id)
        .is_some_and(|lane| !lane.shadow && (lane.is_codex() || lane.is_claude()))
    {
        return true;
    }

    // Explicit counts are unbounded by policy. Reject allocation overflow
    // before changing the mission or its list of worker IDs.
    if agents.try_reserve_exact(target - agents.len()).is_err() {
        state.status = Some(format!("Cannot allocate a roster for {target} agents."));
        return false;
    }
    let prefix = format!("{planner_agent_id}{SWARM_CLONE_INFIX}{mission_id}-clone-");
    let needed = target - agents.len();
    agents.extend((1..=needed).map(|number| format!("{prefix}{number:02}")));
    true
}

/// Called with IDs from the run's reserved pool. Only the planner's own
/// mission clones can be instantiated. A missing marked model stays missing.
pub(super) fn is_deferred_clone(run: &SwarmRun, id: &str) -> bool {
    clone_number(run, id).is_some()
}

fn clone_number<'a>(run: &SwarmRun, id: &'a str) -> Option<&'a str> {
    let number = id
        .strip_prefix(&run.planner_agent_id)?
        .strip_prefix(SWARM_CLONE_INFIX)?
        .strip_prefix(&run.mission_id)?
        .strip_prefix("-clone-")?;
    number
        .parse::<usize>()
        .is_ok_and(|n| n > 0)
        .then_some(number)
}

/// A wave can include thousands of turns. Insert its new lanes in one
/// splice, preserving selection and the runtime state of returning workers.
pub(super) fn materialize_clones<'a>(
    state: &mut AppState,
    run: &SwarmRun,
    workers: impl Iterator<Item = &'a str>,
) {
    let mut requested: HashMap<_, _> = workers
        .filter(|id| !state.agents.agents_index.contains_key(*id))
        .filter_map(|id| clone_number(run, id).map(|number| (id, number)))
        .collect();
    if requested.is_empty() {
        return;
    }
    // Some callers build rosters directly, without updating the index.
    for lane in &state.agents.agents {
        requested.remove(lane.id.as_str());
    }
    let base = &run.planner_agent_id;
    let Some(mut template) = state
        .agents
        .agents_get(base)
        .filter(|lane| !lane.shadow && (lane.is_codex() || lane.is_claude()))
        .cloned()
    else {
        return;
    };
    template.status = AgentStatus::Idle;
    template.heartbeat_age_secs = 0;
    template.queue_len = 0;
    template.current_mission = None;
    template.last_message.clear();
    let base_role = template.role.trim();
    let mut lanes = Vec::with_capacity(requested.len());
    // Restrict creation to reserved IDs and keep their original order.
    for id in &run.agent_ids {
        let Some(number) = requested.remove(id.as_str()) else {
            continue;
        };
        let mut lane = template.clone();
        lane.id.clone_from(id);
        lane.role = if base_role.is_empty() {
            format!("(clone {number})")
        } else {
            format!("{base_role} (clone {number})")
        };
        copy_codex_runtime_metadata(state, base, id);
        copy_claude_runtime_metadata(state, base, id);
        lanes.push(lane);
        if requested.is_empty() {
            break;
        }
    }
    if lanes.is_empty() {
        return;
    }
    if let Some(mission) = state
        .agents
        .missions
        .iter_mut()
        .find(|m| m.id == run.mission_id)
    {
        mission
            .assigned_agents
            .extend(lanes.iter().map(|lane| lane.id.clone()));
    }
    let pos = clone_insert_pos(state, base);
    if (pos..state.agents.agents.len()).contains(&state.agents.roster_selected) {
        state.agents.roster_selected += lanes.len();
    }
    state.agents.agents.splice(pos..pos, lanes);
    state.agents.rebuild_agents_index();
}
