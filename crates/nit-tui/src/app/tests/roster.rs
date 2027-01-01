//! Roster-picker smoke tests separate from the larger keymap/fuzzy flow.
//! Exercises AgentLaneKind variants and lane snapshot fields.

use super::*;

#[test]
fn lane_kind_codex_distinct_from_unknown() {
    assert_ne!(
        nit_core::AgentLaneKind::Codex,
        nit_core::AgentLaneKind::Unknown
    );
}

#[test]
fn lane_kind_claude_distinct_from_gemini() {
    assert_ne!(
        nit_core::AgentLaneKind::Claude,
        nit_core::AgentLaneKind::Gemini
    );
}

#[test]
fn lane_role_is_a_string_field() {
    let lane = nit_core::AgentLane {
        id: "x".to_string(),
        role: "clone".to_string(),
        lane: "swarm".to_string(),
        kind: nit_core::AgentLaneKind::Codex,
        status: nit_core::AgentStatus::Idle,
        heartbeat_age_secs: 0,
        queue_len: 0,
        current_mission: None,
        last_message: String::new(),
        shadow: false,
    };
    assert_eq!(lane.role, "clone");
}

#[test]
fn state_for_test_starts_with_empty_agents() {
    let state = state_for_test();
    assert!(state.agents.agents.is_empty());
}

#[test]
fn selecting_first_agent_preserves_skill_attached_to_empty_draft() {
    let mut state = state_for_test();
    state.focus = PaneId::GateMonitor;
    state.gate_monitor_sub_view = nit_core::GateMonitorSubView::Skills;
    assert!(state.agents.selected_context_agent().is_none());
    let key = KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE);
    assert!(gate_monitor_view::skills::handle_key(
        &mut state,
        key,
        Rect::new(0, 0, 60, 20)
    ));
    let draft = state.agents.chat_input.clone();
    assert!(draft.contains("nit skills genome-quality"));
    assert_eq!(state.focus, PaneId::Notes);
    assert_eq!(state.agents.chat_input_cursor, 0);

    state.agents.agents.push(nit_core::AgentLane {
        id: "model".into(),
        role: "agent".into(),
        lane: "chat".into(),
        kind: nit_core::AgentLaneKind::Codex,
        status: AgentStatus::Idle,
        heartbeat_age_secs: 0,
        queue_len: 0,
        current_mission: None,
        last_message: String::new(),
        shadow: false,
    });
    sync_roster_selected_agent(&mut state, 0);
    assert_eq!(state.agents.selected_context_agent(), Some("model"));
    assert_eq!(state.agents.chat_input, draft);
    assert_eq!(state.agents.chat_input_cursor, 0);
    assert!(state.agents.messages.is_empty() && state.agents.active_turns.is_empty());
}

#[test]
fn painted_recipient_button_and_model_pick_leave_multiline_draft_unsent() {
    use ratatui::{backend::TestBackend, Terminal};
    let mut state = state_for_test();
    state.center_tab = Some(nit_core::StationCenterTab::Chat);
    state.select_station_center(nit_core::StationCenterTab::Chat);
    state.agents.codex_cli_available = true;
    let draft = "review\nthe fixture";
    state.agents.chat_input = draft.into();
    state.agents.chat_input_cursor = 3;
    for (id, role, kind) in [
        ("local", "Local", nit_core::AgentLaneKind::Mock),
        ("codex-a", "Alpha", nit_core::AgentLaneKind::Codex),
        ("codex-b", "Beta", nit_core::AgentLaneKind::Codex),
    ] {
        state.agents.agents.push(nit_core::AgentLane {
            id: id.into(),
            role: role.into(),
            lane: format!("{kind:?}"),
            kind,
            status: AgentStatus::Idle,
            heartbeat_age_secs: 0,
            queue_len: 0,
            current_mission: None,
            shadow: false,
            last_message: String::new(),
        });
    }
    state.agents.selected_mission = Some("draft-mission".into());
    state.agents.agents[2].current_mission = Some("another-mission".into());
    state.agents.selected_agent = Some("local".into());
    let screen = Rect::new(0, 0, 176, 60);
    let area = layout::split_for_state(screen, &state);
    let swarm = SwarmRuntime::default();
    let theme = Theme::default();
    let mut term = Terminal::new(TestBackend::new(screen.width, screen.height)).unwrap();
    let mut paint_find = |state: &mut AppState, where_: Rect, needle: &str| {
        term.draw(|frame| {
            agent_ops_view::render(frame, area.job, state, &swarm, &theme);
            agent_console_view::render(frame, area.notes, state, &swarm, &theme);
        })
        .unwrap();
        for y in where_.y..where_.bottom() {
            let row: String = (where_.x..where_.right())
                .map(|x| term.backend().buffer().get(x, y).symbol())
                .collect();
            if let Some(i) = row.find(needle) {
                return (
                    where_.x + unicode_width::UnicodeWidthStr::width(&row[..i]) as u16,
                    y,
                );
            }
        }
        panic!("missing {needle}");
    };
    let mut input = InputState::new();
    let mut click = |x, y, state: &mut AppState| {
        handle_mouse_down(
            MouseEvent {
                kind: MouseEventKind::Down(crossterm::event::MouseButton::Left),
                column: x,
                row: y,
                modifiers: KeyModifiers::NONE,
            },
            screen,
            state,
            &mut input,
            &mut None,
            &theme,
        )
    };
    let (x, y) = paint_find(&mut state, area.notes, "[Select agent]");
    click(x - 1, y, &mut state);
    assert!(!state.agents.chat_needs_recipient);
    assert!(click(x + 1, y, &mut state));
    assert_eq!(state.focus, PaneId::JobOutput);
    assert!(state.agents.chat_needs_recipient);
    assert_eq!(state.agents.chat_input, draft);
    let (x, y) = paint_find(&mut state, area.job, "Beta");
    assert!(click(x + 1, y, &mut state));
    assert_eq!(state.focus, PaneId::Notes);
    assert_eq!(state.agents.selected_agent.as_deref(), Some("codex-b"));
    assert_eq!(
        state.agents.selected_context_mission(),
        Some("draft-mission")
    );
    assert!(!state.agents.chat_needs_recipient);
    assert_eq!(state.agents.chat_input, draft);
    assert!(state.agents.messages.is_empty() && state.agents.active_turns.is_empty());
}

fn setup_effort_model(state: &mut AppState) {
    state.focus = PaneId::JobOutput;
    state.agents.dock_tab = AgentOpsTab::Roster;
    state.agents.agents.push(nit_core::AgentLane {
        id: "sonnet".into(),
        role: "Sonnet".into(),
        lane: "Claude".into(),
        kind: nit_core::AgentLaneKind::Claude,
        status: AgentStatus::Idle,
        heartbeat_age_secs: 0,
        queue_len: 0,
        current_mission: None,
        shadow: false,
        last_message: String::new(),
    });
    state
        .agents
        .roster_expanded_backend_kinds
        .insert(nit_core::AgentLaneKind::Claude);
    state.agents.claude_supported_efforts.insert(
        "sonnet".into(),
        vec!["low".into(), "medium".into(), "high".into()],
    );
    state
        .agents
        .claude_default_effort
        .insert("sonnet".into(), "medium".into());
    sync_roster_selected_agent(state, 0);
}

fn click_roster_node(state: &mut AppState, node: agent_ops_view::RosterBodyNode, col: usize) {
    let rows = agent_ops_view::current_lines_for_width(state, 72);
    let start = agent_ops_view::roster_body_offset(state);
    let idx = (start..rows.len())
        .find(|&i| {
            agent_ops_view::roster_meta_for_body_line(state, i - start)
                .is_some_and(|meta| meta.node == node)
        })
        .unwrap();
    apply_agent_ops_click_selection(state, idx, col, 72, &rows);
}

#[test]
fn backend_keys_never_change_the_remembered_models_priority_or_context() {
    use nit_core::AgentLaneKind::Claude;
    let (_dir, mut state) = isolated_test_state();
    setup_effort_model(&mut state);
    state
        .agents
        .claude_session_ids
        .insert("sonnet".into(), "keep".into());
    select_roster_backend(&mut state, Claude);
    let press = |state: &mut AppState, key| {
        handle_agent_station_key(
            KeyEvent::new(KeyCode::Char(key), KeyModifiers::NONE),
            state,
            &mut VitalsState::default(),
            None,
            None,
            &mut SwarmRuntime::default(),
        )
    };
    for expanded in [false, true] {
        assert!(!press(&mut state, 'c'));
        assert_eq!(state.agents.claude_session_ids["sonnet"], "keep");
        assert!(press(&mut state, ' '));
        assert_eq!(
            state.agents.roster_expanded_backend_kinds.contains(&Claude),
            expanded
        );
        assert!(state.agents.swarm_priority_agent_ids.is_empty());
        assert_eq!(state.agents.roster_selected_backend, Some(Claude));
    }
}

#[test]
fn priority_click_stops_at_the_bracket_and_first_model_click_keeps_efforts_open() {
    use agent_ops_view::RosterBodyNode::Agent;
    let mut state = state_for_test();
    setup_effort_model(&mut state);
    select_roster_backend(&mut state, nit_core::AgentLaneKind::Claude);
    for col in 1..4 {
        click_roster_node(&mut state, Agent, col);
        assert_eq!(
            state.agents.swarm_priority_agent_ids.contains("sonnet"),
            col % 2 == 1
        );
        assert!(state.agents.roster_selected_backend.is_some());
    }
    click_roster_node(&mut state, Agent, 4);
    assert!(state.agents.swarm_priority_agent_ids.contains("sonnet"));
    assert!(state.agents.roster_selected_backend.is_none());
    assert!(!state
        .agents
        .roster_tree_collapsed_agent_ids
        .contains("sonnet"));
    click_roster_node(&mut state, Agent, 5);
    assert!(state
        .agents
        .roster_tree_collapsed_agent_ids
        .contains("sonnet"));
}

#[test]
fn claude_size_branch_follows_the_checked_effort_with_mouse_and_keyboard() {
    use nit_core::RosterTreeBranch::Size;
    let mut state = state_for_test();
    setup_effort_model(&mut state);
    for expected in [1, 2] {
        if expected == 2 {
            state
                .agents
                .claude_selected_effort
                .insert("sonnet".into(), "high".into());
        }
        sync_roster_selected_agent(&mut state, 0);
        click_roster_node(
            &mut state,
            agent_ops_view::RosterBodyNode::Branch { branch: Size },
            6,
        );
        let chosen = state.agents.roster_tree_selected.unwrap();
        assert_eq!(chosen.leaf_idx, expected);
        assert_eq!(chosen.branch, Size);
        sync_roster_selected_agent(&mut state, 0);
        assert!(enter_roster_tree_cursor(&mut state));
        assert_eq!(state.agents.roster_tree_selected, Some(chosen));
    }
}

#[test]
fn roster_reset_cannot_clear_the_previous_models_mission() {
    let (_dir, mut state) = isolated_test_state();
    setup_effort_model(&mut state);
    let mut other = state.agents.agents[0].clone();
    other.id = "opus".into();
    other.role = "Opus".into();
    state.agents.agents.push(other);
    state.agents.agents[0].current_mission = Some("mis-123".into());
    state
        .agents
        .claude_mission_session_ids
        .entry("mis-123".into())
        .or_default()
        .insert("sonnet".into(), "saved".into());
    sync_roster_selected_agent(&mut state, 0);
    assert!(agent_ops_view::roster_reset_available(&state, 0));
    sync_roster_selected_agent(&mut state, 1);
    assert_eq!(state.agents.selected_context_mission(), Some("mis-123"));
    assert!(!agent_ops_view::roster_reset_available(&state, 1));
    assert!(handle_agent_station_key(
        KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE),
        &mut state,
        &mut VitalsState::default(),
        None,
        None,
        &mut SwarmRuntime::default(),
    ));
    assert_eq!(
        state.agents.claude_mission_session_ids["mis-123"]["sonnet"],
        "saved"
    );
    assert!(state.status.as_deref().unwrap().contains("current chat"));
}

#[test]
fn clicking_a_mission_after_a_wide_model_name_keeps_options_open() {
    let mut state = state_for_test();
    setup_effort_model(&mut state);
    let lane = &mut state.agents.agents[0];
    lane.role = "研究モデル".into();
    lane.current_mission = Some("mis-123".into());
    lane.status = AgentStatus::Running;
    let rows = agent_ops_view::current_lines_for_width(&state, 47);
    let index = rows
        .iter()
        .position(|row| row.contains("研究モデル"))
        .unwrap();
    let offset = rows[index].split_once("mis-123").unwrap().0.chars().count();
    apply_agent_ops_click_selection(&mut state, index, offset, 47, &rows);
    assert!(!state
        .agents
        .roster_tree_collapsed_agent_ids
        .contains("sonnet"));
    apply_agent_ops_click_selection(&mut state, index, 5, 47, &rows);
    assert!(state
        .agents
        .roster_tree_collapsed_agent_ids
        .contains("sonnet"));
}
