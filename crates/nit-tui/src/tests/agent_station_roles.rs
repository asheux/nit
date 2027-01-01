use super::*;
use nit_core::{AgentLane, AgentLaneKind, Buffer, RosterTreeBranch, RosterTreeSelection};

#[test]
fn both_chat_backends_can_navigate_and_select_the_general_roles() {
    let swarm = SwarmRuntime::default();
    for kind in [AgentLaneKind::Claude, AgentLaneKind::Codex] {
        let mut state = AppState::new(
            ".".into(),
            Buffer::empty("editor", None),
            Buffer::empty("notes", None),
        );
        state.agents.dock_tab = AgentOpsTab::Roster;
        state.agents.swarm_default_template = "parallel".into();
        state.agents.agents = vec![AgentLane {
            id: "worker".into(),
            role: "worker".into(),
            kind,
            lane: "chat".into(),
            status: AgentStatus::Idle,
            heartbeat_age_secs: 0,
            queue_len: 0,
            current_mission: None,
            last_message: String::new(),
            shadow: false,
        }];
        state.agents.roster_selected = 0;
        state.agents.roster_tree_selected = Some(RosterTreeSelection {
            branch: RosterTreeBranch::Role,
            leaf_idx: 0,
        });
        let mut selected = Vec::new();
        for (idx, &role) in SWARM_ROLE_OPTIONS.iter().enumerate().skip(1) {
            assert!(move_agent_ops_selection(&mut state, &swarm, 1));
            assert_eq!(state.agents.roster_tree_selected.unwrap().leaf_idx, idx);
            if matches!(role, "analyze" | "draft" | "check") {
                assert!(select_roster_tree_leaf(&mut state));
                assert_eq!(state.agents.swarm_role_by_agent_id["worker"], role);
                selected.push(role);
            }
        }
        assert_eq!(selected, ["analyze", "draft", "check"]);
    }
}
