//! One snapshot per roster frame. The group totals include hidden lanes, while
//! row metadata follows exactly the visible groups, models and open branches.
use super::*;
use std::collections::{HashMap, HashSet};

type Group = (AgentLaneKind, Vec<usize>);

const BACKENDS: [AgentLaneKind; 5] = [
    AgentLaneKind::Codex,
    AgentLaneKind::Claude,
    AgentLaneKind::Gemini,
    AgentLaneKind::Mock,
    AgentLaneKind::Unknown,
];

fn slot(kind: AgentLaneKind) -> usize {
    match kind {
        AgentLaneKind::Codex => 0,
        AgentLaneKind::Claude => 1,
        AgentLaneKind::Gemini => 2,
        AgentLaneKind::Mock => 3,
        AgentLaneKind::Unknown => 4,
    }
}

#[derive(Default, Clone, Copy)]
pub(super) struct Counts {
    pub total: usize,
    pub clones: usize,
    pub running: usize,
    pub waiting: usize,
    pub errors: usize,
    pub idle: usize,
    pub has_mission: bool,
}

pub(super) struct RosterLayout {
    pub groups: Vec<Group>,
    pub selected: Option<RosterSelectableRow>,
    pub body: Vec<RosterBodyMeta>,
    counts: [Counts; BACKENDS.len()],
}

impl RosterLayout {
    pub fn counts(&self, backend: AgentLaneKind) -> Counts {
        self.counts[slot(backend)]
    }

    pub fn new(state: &AppState) -> Self {
        let (groups, counts) = inventory(state);
        let selected = selected_row(state, &groups);
        let mut body = Vec::new();
        let agents = &state.agents;
        let show_roles = ["bulk", "parallel"]
            .iter()
            .any(|name| agents.swarm_default_template.eq_ignore_ascii_case(name));
        for &(backend, ref indices) in &groups {
            body.push(RosterBodyMeta {
                agent_idx: None,
                node: RosterBodyNode::Backend { backend },
            });
            if !roster_backend_is_expanded(state, backend) {
                continue;
            }
            if roster_shows_backend_notice(state, backend) {
                body.push(RosterBodyMeta {
                    agent_idx: None,
                    node: RosterBodyNode::BackendNotice,
                });
            }
            for &idx in indices {
                let agent_idx = Some(idx);
                body.push(RosterBodyMeta {
                    agent_idx,
                    node: RosterBodyNode::Agent,
                });
                let agent = &agents.agents[idx];
                if idx != agents.roster_selected
                    || is_any_clone_agent_id(&agent.id)
                    || agents.roster_tree_collapsed_agent_ids.contains(&agent.id)
                {
                    continue;
                }
                let efforts = agents
                    .codex_supported_reasoning_efforts
                    .get(&agent.id)
                    .or_else(|| agents.claude_supported_efforts.get(&agent.id))
                    .map_or(0, Vec::len);
                let roles = if show_roles && (agent.is_codex() || agent.is_claude()) {
                    ROSTER_ROLE_OPTIONS.len()
                } else {
                    0
                };
                for (branch, len) in [
                    (RosterTreeBranch::Size, efforts),
                    (RosterTreeBranch::Role, roles),
                ] {
                    if len == 0 {
                        continue;
                    }
                    body.push(RosterBodyMeta {
                        agent_idx,
                        node: RosterBodyNode::Branch { branch },
                    });
                    body.extend((0..len).map(|leaf_idx| RosterBodyMeta {
                        agent_idx,
                        node: RosterBodyNode::Leaf { branch, leaf_idx },
                    }));
                }
            }
        }
        Self {
            groups,
            selected,
            body,
            counts,
        }
    }
}

pub(super) fn selected_row(state: &AppState, groups: &[Group]) -> Option<RosterSelectableRow> {
    let agents = &state.agents;
    if let Some(backend) = agents.roster_selected_backend {
        if groups.iter().any(|(kind, _)| *kind == backend) {
            return Some(RosterSelectableRow::Backend { backend });
        }
    }
    let agent_idx = agents.roster_selected;
    if let Some(agent) = agents.agents.get(agent_idx) {
        let backend = roster_backend_group_for_agent(agent);
        if let Some((_, indices)) = groups.iter().find(|(kind, _)| *kind == backend) {
            return Some(
                if roster_backend_is_expanded(state, backend) && indices.contains(&agent_idx) {
                    RosterSelectableRow::Agent { agent_idx }
                } else {
                    RosterSelectableRow::Backend { backend }
                },
            );
        }
    }
    groups
        .first()
        .map(|&(backend, _)| RosterSelectableRow::Backend { backend })
}

fn queue_ids(state: &AppState) -> HashSet<&str> {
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
        .collect()
}

fn priority(state: &AppState, agent: &nit_core::AgentLane, queued: &HashSet<&str>) -> u8 {
    if state.agents.active_turns.contains_key(&agent.id) {
        0
    } else if queued.contains(agent.id.as_str()) {
        1
    } else {
        match agent.status {
            AgentStatus::Running | AgentStatus::Waiting => 2,
            AgentStatus::Error => 3,
            AgentStatus::Idle => 4,
        }
    }
}

struct Rank {
    parent: usize,
    // An active worker promotes its parent, even after the planner goes idle.
    group: u8,
    own: u8,
}

fn inventory(state: &AppState) -> (Vec<Group>, [Counts; BACKENDS.len()]) {
    let agents = &state.agents;
    let queued = queue_ids(state);
    let mut lanes = BACKENDS.map(|_| Vec::new());
    let mut counts = [Counts::default(); BACKENDS.len()];
    let mut parents = HashMap::new();
    let mut children = Vec::new();
    let mut rank = Vec::with_capacity(agents.agents.len());

    // Resolve parents once, including parents listed after their children.
    // No queue, ID or roster scans belong in the sort comparator.
    for (idx, agent) in agents.agents.iter().enumerate() {
        let own = priority(state, agent, &queued);
        rank.push(Rank {
            parent: idx,
            group: own,
            own,
        });
        if agent.shadow {
            continue;
        }
        let backend = slot(roster_backend_group_for_agent(agent));
        lanes[backend].push(idx);
        let count = &mut counts[backend];
        count.total += 1;
        count.has_mission |= agent.current_mission.is_some();
        match agent.status {
            AgentStatus::Running => count.running += 1,
            AgentStatus::Waiting => count.waiting += 1,
            AgentStatus::Error => count.errors += 1,
            AgentStatus::Idle if agent.queue_len > 0 => count.waiting += 1,
            AgentStatus::Idle => count.idle += 1,
        }
        let base = agent
            .id
            .split_once(SWARM_CLONE_INFIX)
            .map(|(base, _)| base)
            .or_else(|| chat_clone_base_id(&agent.id));
        if let Some(base) = base {
            count.clones += 1;
            children.push((idx, base));
        } else {
            parents.entry(agent.id.as_str()).or_insert(idx);
        }
    }
    for (idx, base) in children {
        if let Some(&parent) = parents.get(base) {
            rank[idx].parent = parent;
            rank[parent].group = rank[parent].group.min(rank[idx].own);
        }
    }
    let key = |&idx: &usize| {
        let r = &rank[idx];
        (rank[r.parent].group, r.parent, r.parent != idx, r.own, idx)
    };
    let selected_parent = rank.get(agents.roster_selected).map(|r| r.parent);
    let truncate = !roster_truncation_disabled();
    let cap = ROSTER_VISIBLE_AGENTS_PER_BACKEND;
    let mut groups = Vec::with_capacity(BACKENDS.len());
    for (kind, mut indices) in BACKENDS.into_iter().zip(lanes) {
        let loading = match kind {
            AgentLaneKind::Claude => agents.claude_models_loading,
            AgentLaneKind::Gemini => agents.gemini_models_loading,
            _ => false,
        };
        if indices.is_empty() && !loading {
            continue;
        }
        // Pick the bounded window in linear time. Preserve selection and
        // favor busy or failed workers over idle siblings, then restore
        // parent/worker adjacency and stable insertion order for ties.
        if truncate && indices.len() > cap {
            indices.select_nth_unstable_by_key(cap, |&idx| {
                let r = &rank[idx];
                let priority = if idx == r.parent { r.group } else { r.own };
                let pinned = idx == agents.roster_selected || Some(idx) == selected_parent;
                (!pinned, priority, key(&idx))
            });
            indices.truncate(cap);
        }
        indices.sort_unstable_by_key(key);
        groups.push((kind, indices));
    }
    (groups, counts)
}

pub(super) fn roster_grouped_agent_indices(state: &AppState) -> Vec<Group> {
    inventory(state).0
}

#[cfg(test)]
pub(super) fn roster_running_priority(state: &AppState, agent_idx: usize) -> u8 {
    priority(state, &state.agents.agents[agent_idx], &queue_ids(state))
}

#[cfg(test)]
pub(super) fn roster_backend_total_counts(state: &AppState) -> Vec<(AgentLaneKind, usize)> {
    BACKENDS
        .into_iter()
        .zip(inventory(state).1)
        .filter(|(_, c)| c.total > 0)
        .map(|(backend, c)| (backend, c.total))
        .collect()
}
