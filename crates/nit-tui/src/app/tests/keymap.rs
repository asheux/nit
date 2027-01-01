//! Keymap routing tests: agent_ops tabs, command_prompt,
//! file_tree, fuzzy_file_search, ctrl chords, parse_abort.

use super::*;

#[test]
fn expanded_commit_patch_scrolls_without_changing_the_selected_commit() {
    let mut state = state_for_test();
    state.focus = PaneId::Changes;
    let mut syntax = SyntaxRuntime::new(state.settings.highlight.clone());
    let area = ratatui::layout::Rect::new(0, 0, 66, 19);
    let mut press = |state: &mut AppState, key| {
        handle_change_review_key(
            KeyEvent::new(key, KeyModifiers::NONE),
            state,
            &mut syntax,
            area,
        )
    };
    state.change_review.commits = ["new", "old"]
        .map(|label| nit_core::state::ReviewCommit {
            id: label.into(),
            subject: label.into(),
            author: "Author".into(),
            date: "2026-01-01".into(),
        })
        .to_vec();
    assert!(press(&mut state, KeyCode::End));
    assert_eq!(state.change_review.selected, 1);
    state.change_review.preview_commit = Some("old".into());
    state.change_review.preview = (0..100).map(|n| n.to_string()).collect();
    assert!(press(&mut state, KeyCode::Enter));
    assert!(state.change_review.history_patch_open);
    assert!(press(&mut state, KeyCode::End));
    assert!(state.change_review.scroll > 50);
    assert!(press(&mut state, KeyCode::Home));
    assert!(press(&mut state, KeyCode::Char('j')));
    assert_eq!(state.change_review.scroll, 1);
    assert_eq!(state.change_review.selected, 1);
    assert!(press(&mut state, KeyCode::Esc));
    assert!(!state.change_review.history_patch_open);
    assert_eq!(state.focus, PaneId::Changes);
    assert!(press(&mut state, KeyCode::Home));
    assert_eq!(state.change_review.selected, 0);
    assert!(press(&mut state, KeyCode::Right));
    assert!(press(&mut state, KeyCode::Left));
    assert!(!state.change_review.history_patch_open);
}

#[test]
fn normal_editor_percent_matches_brackets_in_both_directions() {
    let mut state = state_for_test();
    state.focus = PaneId::Editor;
    state.mode = Mode::Normal;
    *state.editor_buffer_mut() = nit_core::Buffer::from_str("editor", "fn foo(x) { y }", None);
    state.editor_buffer_mut().cursor.col = 6;
    let mut input = InputState::new();

    for (modifiers, expected_col) in [(KeyModifiers::NONE, 8), (KeyModifiers::SHIFT, 6)] {
        let key = KeyEvent::new(KeyCode::Char('%'), modifiers);
        let action = map_key_to_action(key, &state, &mut input).expect("bracket motion");
        nit_core::apply_action(&mut state, action);
        assert_eq!(state.editor_buffer().cursor.col, expected_col);
    }
}

#[test]
fn normal_editor_counts_reach_motion_and_word_delete() {
    let mut state = state_for_test();
    state.focus = PaneId::Editor;
    state.mode = Mode::Normal;
    *state.editor_buffer_mut() =
        nit_core::Buffer::from_str("editor", "1\n2\n3\n4\n5\nalpha beta gamma delta", None);
    let mut input = InputState::new();

    for ch in "5j3dw".chars() {
        let key = KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE);
        if let Some(action) = map_key_to_action(key, &state, &mut input) {
            nit_core::apply_action(&mut state, action);
        }
    }
    assert_eq!(
        state.editor_buffer().content_as_string(),
        "1\n2\n3\n4\n5\ndelta"
    );
    assert_eq!(state.editor_buffer().cursor.line, 5);
    assert_eq!(state.pending_count, None);
}

#[test]
fn agent_ops_space_does_not_toggle_pause() {
    let mut state = state_for_test();
    state.focus = PaneId::JobOutput;
    let mut input = InputState::new();
    let key = KeyEvent::new(KeyCode::Char(' '), KeyModifiers::empty());
    let action = map_key_to_action(key, &state, &mut input);
    assert!(action.is_none());
}

#[test]
fn ctrl_focus_hotkeys_target_expected_panes() {
    let mut input = InputState::new();
    let state = state_for_test();
    let editor = map_key_to_action(
        KeyEvent::new(KeyCode::Char('1'), KeyModifiers::CONTROL),
        &state,
        &mut input,
    );
    assert_eq!(editor, Some(Action::FocusPane(PaneId::Editor)));
    let ops = map_key_to_action(
        KeyEvent::new(KeyCode::Char('2'), KeyModifiers::CONTROL),
        &state,
        &mut input,
    );
    assert_eq!(ops, Some(Action::FocusPane(PaneId::JobOutput)));
    let console = map_key_to_action(
        KeyEvent::new(KeyCode::Char('3'), KeyModifiers::CONTROL),
        &state,
        &mut input,
    );
    assert_eq!(console, Some(Action::FocusPane(PaneId::Notes)));
}

#[test]
fn ctrl_q_quits_but_ctrl_c_does_not() {
    let mut input = InputState::new();
    let state = state_for_test();
    let quit = map_key_to_action(
        KeyEvent::new(KeyCode::Char('q'), KeyModifiers::CONTROL),
        &state,
        &mut input,
    );
    assert_eq!(quit, Some(Action::Quit));
    let no_quit = map_key_to_action(
        KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
        &state,
        &mut input,
    );
    assert_eq!(no_quit, None);
}

#[test]
fn ctrl_c_clears_chat_input_when_chat_focused() {
    let mut state = state_for_test();
    state.focus = PaneId::Notes;
    state.agents.chat_input = "clear me".into();
    state.agents.chat_input_cursor = state.agents.chat_input.chars().count();
    let mut vitals = VitalsState::default();
    let mut swarm = SwarmRuntime::default();

    assert!(handle_agent_station_key(
        KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
        &mut state,
        &mut vitals,
        None,
        None,
        &mut swarm
    ));
    assert_eq!(state.agents.chat_input, "");
    assert_eq!(state.agents.chat_input_cursor, 0);
}

#[test]
fn agent_ops_tabs_are_clickable() {
    let mut state = state_for_test();
    state.focus = PaneId::Editor;
    state.mode = Mode::Normal;
    state.agents.dock_tab = AgentOpsTab::Roster;

    let mut input_state = InputState::new();
    let mut clipboard = None;
    let theme = Theme::default();
    use ratatui::{backend::TestBackend, layout::Rect, Terminal};
    for width in [160, 200, 247, 320] {
        let screen = Rect::new(0, 0, width, 42);
        let tabs_area = agent_ops_tab_bar_area(layout::split(screen).job);
        let mut terminal = Terminal::new(TestBackend::new(width, screen.height)).unwrap();
        for (name, target) in [
            ("Missions", AgentOpsTab::Missions),
            ("MCP", AgentOpsTab::Mcp),
            ("Scratchpad", AgentOpsTab::Scratchpad),
            ("Roster", AgentOpsTab::Roster),
        ] {
            terminal
                .draw(|f| agent_ops_view::render_tab_bar(f, tabs_area, &state, &theme))
                .unwrap();
            let buffer = terminal.backend().buffer();
            let (column, row) = (tabs_area.top()..tabs_area.bottom())
                .find_map(|y| {
                    let text: String = (tabs_area.left()..tabs_area.right())
                        .map(|x| buffer.get(x, y).symbol())
                        .collect();
                    text.find(name).map(|x| (tabs_area.left() + x as u16, y))
                })
                .unwrap_or_else(|| panic!("missing {name} at width {width}"));
            let click = MouseEvent {
                kind: MouseEventKind::Down(crossterm::event::MouseButton::Left),
                column,
                row,
                modifiers: KeyModifiers::NONE,
            };
            assert!(handle_mouse_down(
                click,
                screen,
                &mut state,
                &mut input_state,
                &mut clipboard,
                &theme
            ));
            assert_eq!(state.focus, PaneId::JobOutput);
            assert_eq!(state.agents.dock_tab, target);
        }
    }
}

#[test]
fn reverse_tab_enters_scratchpad_and_still_allows_cursor_keys() {
    let mut state = state_for_test();
    state.focus = PaneId::JobOutput;
    state.agents.dock_tab = AgentOpsTab::Roster;
    state.agents.ops_scroll = 32;
    let mut vitals = VitalsState::default();
    let mut swarm = SwarmRuntime::default();
    let mut press = |state: &mut AppState, code, modifiers| {
        handle_agent_station_key(
            KeyEvent::new(code, modifiers),
            state,
            &mut vitals,
            None,
            None,
            &mut swarm,
        )
    };
    assert!(press(&mut state, KeyCode::BackTab, KeyModifiers::SHIFT));
    assert_eq!(state.agents.dock_tab, AgentOpsTab::Scratchpad);
    assert_eq!(state.mode, Mode::Insert);
    assert_eq!(state.agents.ops_scroll, 0);
    assert!(!press(&mut state, KeyCode::Left, KeyModifiers::NONE));
    assert!(press(&mut state, KeyCode::Tab, KeyModifiers::SHIFT));
    assert_eq!(state.agents.dock_tab, AgentOpsTab::Diagnostics);
    assert_eq!(state.mode, Mode::Normal);
}

#[test]
fn scratchpad_click_maps_to_first_character_under_both_tab_layouts() {
    let mut state = state_for_test();
    state.focus = PaneId::JobOutput;
    state.agents.dock_tab = AgentOpsTab::Scratchpad;
    state.mode = Mode::Insert;
    nit_core::apply_action(&mut state, Action::InsertChar('a'));
    for width in [160, 280] {
        let screen = ratatui::layout::Rect::new(0, 0, width, 52);
        let body = job_output_text_area(layout::split(screen).job);
        state.notes_buffer_mut().cursor.col = 1;
        let click = MouseEvent {
            kind: MouseEventKind::Down(crossterm::event::MouseButton::Left),
            column: body.x + 7,
            row: body.y,
            modifiers: KeyModifiers::NONE,
        };
        assert!(handle_mouse_down(
            click,
            screen,
            &mut state,
            &mut InputState::new(),
            &mut None,
            &Theme::default()
        ));
        assert_eq!(state.notes_buffer().cursor.col, 0);
    }
}

#[test]
fn roster_row_click_is_aligned_with_rendered_body() {
    let mut state = state_for_test();
    state.focus = PaneId::Editor;
    state.mode = Mode::Normal;
    state.agents.dock_tab = AgentOpsTab::Roster;
    state.agents.agents = vec![
        nit_core::AgentLane {
            id: "agent-1".into(),
            role: "Planner".into(),
            lane: "Lane A".into(),
            kind: nit_core::AgentLaneKind::Mock,
            status: nit_core::AgentStatus::Idle,
            heartbeat_age_secs: 0,
            queue_len: 0,
            current_mission: None,
            shadow: false,
            last_message: "idle".into(),
        },
        nit_core::AgentLane {
            id: "agent-2".into(),
            role: "Coder".into(),
            lane: "Lane B".into(),
            kind: nit_core::AgentLaneKind::Mock,
            status: nit_core::AgentStatus::Idle,
            heartbeat_age_secs: 0,
            queue_len: 0,
            current_mission: None,
            shadow: false,
            last_message: "idle".into(),
        },
    ];
    state
        .agents
        .roster_expanded_backend_kinds
        .insert(nit_core::AgentLaneKind::Mock);
    state.agents.roster_selected = 1;

    let mut input_state = InputState::new();
    let mut clipboard = None;
    let theme = Theme::default();
    let screen = ratatui::layout::Rect {
        x: 0,
        y: 0,
        width: 200,
        height: 42,
    };
    let layout = layout::split(screen);

    // Click inside the Agent Ops roster table body area at the first agent row.
    let inner = ratatui::widgets::Block::default()
        .borders(ratatui::widgets::Borders::ALL)
        .inner(layout.job);
    let chunks = ratatui::layout::Layout::default()
        .direction(ratatui::layout::Direction::Vertical)
        .constraints([
            ratatui::layout::Constraint::Length(1), // tabs
            ratatui::layout::Constraint::Length(1), // spacer below tabs
            ratatui::layout::Constraint::Min(1),    // body
            ratatui::layout::Constraint::Length(1), // footer hints
        ])
        .split(inner);
    let body_area = chunks[2];
    // The roster body now includes backend group headers; skip the first header row to land
    // on the first actual agent row.
    let agent_row_line = agent_ops_view::roster_body_offset(&state) + 1;
    let click = MouseEvent {
        kind: MouseEventKind::Down(crossterm::event::MouseButton::Left),
        column: body_area.x.saturating_add(10),
        row: body_area.y.saturating_add(agent_row_line as u16),
        modifiers: KeyModifiers::NONE,
    };

    assert!(handle_mouse_down(
        click,
        screen,
        &mut state,
        &mut input_state,
        &mut clipboard,
        &theme
    ));
    assert_eq!(state.agents.roster_selected, 0);
}

#[test]
fn roster_backend_row_click_toggles_backend_expansion() {
    let mut state = state_for_test();
    state.focus = PaneId::Editor;
    state.mode = Mode::Normal;
    state.agents.dock_tab = AgentOpsTab::Roster;
    state.agents.agents = vec![nit_core::AgentLane {
        id: "agent-1".into(),
        role: "Planner".into(),
        lane: "Local".into(),
        kind: nit_core::AgentLaneKind::Mock,
        status: nit_core::AgentStatus::Idle,
        heartbeat_age_secs: 0,
        queue_len: 0,
        current_mission: None,
        shadow: false,
        last_message: "idle".into(),
    }];

    let mut input_state = InputState::new();
    let mut clipboard = None;
    let theme = Theme::default();
    let screen = ratatui::layout::Rect {
        x: 0,
        y: 0,
        width: 200,
        height: 42,
    };
    let layout = layout::split(screen);
    let inner = ratatui::widgets::Block::default()
        .borders(ratatui::widgets::Borders::ALL)
        .inner(layout.job);
    let chunks = ratatui::layout::Layout::default()
        .direction(ratatui::layout::Direction::Vertical)
        .constraints([
            ratatui::layout::Constraint::Length(1),
            ratatui::layout::Constraint::Length(1),
            ratatui::layout::Constraint::Min(1),
            ratatui::layout::Constraint::Length(1),
        ])
        .split(inner);
    let body_area = chunks[2];
    let backend_row_line = agent_ops_view::roster_body_offset(&state);
    let click = MouseEvent {
        kind: MouseEventKind::Down(crossterm::event::MouseButton::Left),
        column: body_area.x.saturating_add(6),
        row: body_area.y.saturating_add(backend_row_line as u16),
        modifiers: KeyModifiers::NONE,
    };

    assert!(handle_mouse_down(
        click,
        screen,
        &mut state,
        &mut input_state,
        &mut clipboard,
        &theme
    ));
    assert!(state
        .agents
        .roster_expanded_backend_kinds
        .contains(&nit_core::AgentLaneKind::Mock));
    assert_eq!(
        state.agents.roster_selected_backend,
        Some(nit_core::AgentLaneKind::Mock)
    );

    assert!(handle_mouse_down(
        click,
        screen,
        &mut state,
        &mut input_state,
        &mut clipboard,
        &theme
    ));
    assert!(!state
        .agents
        .roster_expanded_backend_kinds
        .contains(&nit_core::AgentLaneKind::Mock));
    assert_eq!(
        state.agents.roster_selected_backend,
        Some(nit_core::AgentLaneKind::Mock)
    );
}

#[test]
fn roster_keyboard_navigation_includes_backend_rows() {
    let mut state = state_for_test();
    state.agents.dock_tab = AgentOpsTab::Roster;
    state.agents.agents = vec![
        nit_core::AgentLane {
            id: "gpt-5.4".into(),
            role: "gpt-5.4".into(),
            lane: "Codex".into(),
            kind: nit_core::AgentLaneKind::Codex,
            status: nit_core::AgentStatus::Idle,
            heartbeat_age_secs: 0,
            queue_len: 0,
            current_mission: None,
            shadow: false,
            last_message: String::new(),
        },
        nit_core::AgentLane {
            id: "claude-sonnet-4".into(),
            role: "claude-sonnet-4".into(),
            lane: "Claude".into(),
            kind: nit_core::AgentLaneKind::Claude,
            status: nit_core::AgentStatus::Idle,
            heartbeat_age_secs: 0,
            queue_len: 0,
            current_mission: None,
            shadow: false,
            last_message: String::new(),
        },
    ];
    state
        .agents
        .roster_expanded_backend_kinds
        .insert(nit_core::AgentLaneKind::Codex);
    state
        .agents
        .roster_expanded_backend_kinds
        .insert(nit_core::AgentLaneKind::Claude);
    state.agents.roster_selected = 1;

    assert!(move_agent_ops_selection(
        &mut state,
        &SwarmRuntime::default(),
        -1
    ));
    assert_eq!(
        agent_ops_view::roster_selected_row(&state),
        Some(agent_ops_view::RosterSelectableRow::Backend {
            backend: nit_core::AgentLaneKind::Claude,
        })
    );

    assert!(move_agent_ops_selection(
        &mut state,
        &SwarmRuntime::default(),
        -1
    ));
    assert_eq!(
        agent_ops_view::roster_selected_row(&state),
        Some(agent_ops_view::RosterSelectableRow::Agent { agent_idx: 0 })
    );
    assert_eq!(state.agents.roster_selected_backend, None);
}

#[test]
fn roster_enter_toggles_selected_backend() {
    let mut state = state_for_test();
    state.agents.dock_tab = AgentOpsTab::Roster;
    state.agents.agents.push(nit_core::AgentLane {
        id: "local".into(),
        role: "Local".into(),
        lane: "Local".into(),
        kind: nit_core::AgentLaneKind::Mock,
        status: nit_core::AgentStatus::Idle,
        heartbeat_age_secs: 0,
        queue_len: 0,
        current_mission: None,
        shadow: false,
        last_message: String::new(),
    });

    let mut vitals = VitalsState::default();
    let mut swarm = SwarmRuntime::default();

    assert_eq!(
        agent_ops_view::roster_selected_row(&state),
        Some(agent_ops_view::RosterSelectableRow::Backend {
            backend: nit_core::AgentLaneKind::Mock,
        })
    );
    assert!(handle_agent_ops_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        &mut vitals,
        None,
        None,
        &mut swarm,
        &mut crate::shadow::ShadowRuntime::default(),
    ));
    assert!(state
        .agents
        .roster_expanded_backend_kinds
        .contains(&nit_core::AgentLaneKind::Mock));
    assert_eq!(
        state.agents.roster_selected_backend,
        Some(nit_core::AgentLaneKind::Mock)
    );

    assert!(handle_agent_ops_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        &mut vitals,
        None,
        None,
        &mut swarm,
        &mut crate::shadow::ShadowRuntime::default(),
    ));
    assert!(!state
        .agents
        .roster_expanded_backend_kinds
        .contains(&nit_core::AgentLaneKind::Mock));
    assert_eq!(
        state.agents.roster_selected_backend,
        Some(nit_core::AgentLaneKind::Mock)
    );
}

fn provenance_run(name: &str) -> (AppState, SwarmRuntime, String, String) {
    let mut state = state_for_test_in_workspace(name);
    fs::write(state.workspace_root.join("Cargo.toml"), "[workspace]\n").unwrap();
    state.agents.messages.clear();
    state.agents.missions.clear();
    state.agents.agents.clear();
    state.agents.agents.push(nit_core::AgentLane {
        id: "planner".into(),
        role: "Planner".into(),
        lane: "Codex".into(),
        kind: nit_core::AgentLaneKind::Codex,
        status: nit_core::AgentStatus::Idle,
        heartbeat_age_secs: 0,
        queue_len: 0,
        current_mission: None,
        shadow: false,
        last_message: String::new(),
    });

    let mut swarm = SwarmRuntime::default();
    let (mission_id, _dispatches) = swarm
        .start(
            &mut state,
            "planner".into(),
            vec!["planner".into()],
            SwarmSize::Count(2),
            Some("parallel".into()),
            None,
            "root".into(),
        )
        .expect("swarm start");
    let clone_id = format!("planner#swarm-{mission_id}-clone-01");
    (state, swarm, mission_id, clone_id)
}

#[test]
fn write_swarm_run_provenance_records_dispatched_dependency_bytes_only() {
    let (mut state, mut swarm, mission_id, clone_id) = provenance_run("swarm-handoffs");
    let plan = serde_json::json!({
        "version": 2,
        "template": "parallel",
        "tasks": [
            {"id":"t1","agent_id":clone_id,"title":"Survey","prompt":"Survey"},
            {"id":"t2","agent_id":clone_id,"title":"Check","prompt":"Check","deps":["t1"]}
        ]
    });
    for (agent, message) in [
        ("planner", plan.to_string()),
        (
            clone_id.as_str(),
            "private 港\n<SWARM_TASK_COMPLETE>".into(),
        ),
    ] {
        let event = AgentBusEvent::TurnCompleted {
            agent_id: agent.into(),
            mission_id: Some(mission_id.clone()),
            thread_id: None,
            token_count: None,
            message,
        };
        event.apply(&mut state);
        swarm.handle_event_outcome(&mut state, &event);
    }
    write_swarm_run_provenance(&state, &swarm, &mission_id).unwrap();
    let run = state.workspace_root.join(".nit/swarm").join(mission_id);
    let data = fs::read_to_string(run.join("run.json")).unwrap();
    let metadata: serde_json::Value = serde_json::from_str(&data).unwrap();
    assert!(!data.contains("private 港"));
    let payload = fs::read_to_string(run.join("tasks/t1/output.md")).unwrap();
    assert_eq!(metadata["tasks"][0]["handoffs"], serde_json::json!([]));
    assert_eq!(
        metadata["tasks"][1]["handoffs"],
        serde_json::json!([{"from_task":"t1","dispatch":1,"mode":"full","bytes":payload.trim().len()}])
    );
}

#[test]
fn write_swarm_run_provenance_persists_final_report_markdown() {
    let (mut state, mut swarm, mission_id, clone_id) = provenance_run("swarm-final-report");
    let planner_message = format!(
        r#"
```json
{{
  "version": 2,
  "template": "parallel",
  "tasks": [
{{ "id": "t1", "agent_id": "{clone_id}", "title": "T1", "prompt": "DONE t1" }}
  ]
}}
```
"#
    );
    let planner_event = AgentBusEvent::TurnCompleted {
        agent_id: "planner".into(),
        mission_id: Some(mission_id.clone()),
        thread_id: None,
        token_count: None,
        message: planner_message,
    };
    planner_event.apply(&mut state);
    let _ = swarm.handle_event_outcome(&mut state, &planner_event);

    let clone_event = AgentBusEvent::TurnCompleted {
        agent_id: clone_id.clone(),
        mission_id: Some(mission_id.clone()),
        thread_id: Some("thr-clone".into()),
        token_count: None,
        message: "clone output\n<SWARM_TASK_COMPLETE>".into(),
    };
    clone_event.apply(&mut state);
    let _ = swarm.handle_event_outcome(&mut state, &clone_event);

    let verify_event = AgentBusEvent::TurnCompleted {
        agent_id: clone_id,
        mission_id: Some(mission_id.clone()),
        thread_id: Some("thr-verify".into()),
        token_count: None,
        message: "verify output\n<SWARM_TASK_COMPLETE>".into(),
    };
    verify_event.apply(&mut state);
    let _ = swarm.handle_event_outcome(&mut state, &verify_event);

    let final_report = "# Final Report\n\nShip it.\n";
    let report_event = AgentBusEvent::TurnCompleted {
        agent_id: "planner".into(),
        mission_id: Some(mission_id.clone()),
        thread_id: None,
        token_count: None,
        message: final_report.into(),
    };
    report_event.apply(&mut state);
    let _ = swarm.handle_event_outcome(&mut state, &report_event);

    // Simulate a previous attempt in this mission. The malformed reply
    // above must not leave behind a passing machine-readable report.
    let gates = state
        .workspace_root
        .join(".nit/swarm")
        .join(&mission_id)
        .join("gates");
    fs::create_dir_all(&gates).unwrap();
    fs::write(gates.join("report.json"), r#"{"overall_ok":true}"#).unwrap();
    write_swarm_run_provenance(&state, &swarm, &mission_id).expect("write swarm provenance");
    assert!(!gates.join("report.json").exists());
    assert!(fs::read_to_string(gates.join("verify.md"))
        .unwrap()
        .contains("Status: `ERROR`"));

    let report_path = state
        .workspace_root
        .join(".nit")
        .join("swarm")
        .join(&mission_id)
        .join("report")
        .join("final.md");
    let saved = fs::read_to_string(&report_path).expect("saved final report");
    assert!(saved.contains("# Final Report"));
    assert!(saved.contains("Ship it."));

    let run = gates.parent().unwrap();
    fs::write(gates.join("proof.json"), r#"{"verdict":"verified"}"#).unwrap();
    fs::write(run.join("summary.json"), r#"{"summaries":[]}"#).unwrap();
    assert!(swarm.reactivate_for_followup(&mut state, &mission_id, Some("Revise the change")));
    write_swarm_run_provenance(&state, &swarm, &mission_id).unwrap();
    assert!(!report_path.exists());
    assert!(!gates.join("proof.json").exists());
    assert!(!run.join("summary.json").exists());
    let metadata: serde_json::Value =
        serde_json::from_slice(&fs::read(run.join("run.json")).unwrap()).unwrap();
    assert_eq!(metadata["report_present"], false);
    assert!(metadata["report_status"].is_null());
    assert!(metadata["proof_verdict"].is_null());
}

#[test]
fn non_artifact_swarm_console_row_does_not_open_artifact_popup() {
    let (_workspace, mut state) = isolated_test_state();
    state.agents.messages.clear();
    state.agents.missions.clear();
    state.agents.agents.clear();
    state.agents.ops_viewport_width = 120;
    state.agents.agents.push(nit_core::AgentLane {
        id: "planner".into(),
        role: "Planner".into(),
        lane: "Codex".into(),
        kind: nit_core::AgentLaneKind::Codex,
        status: nit_core::AgentStatus::Idle,
        heartbeat_age_secs: 0,
        queue_len: 0,
        current_mission: None,
        shadow: false,
        last_message: String::new(),
    });

    let mut swarm = SwarmRuntime::default();
    let (mission_id, _dispatches) = swarm
        .start(
            &mut state,
            "planner".into(),
            vec!["planner".into()],
            SwarmSize::Count(2),
            Some("parallel".into()),
            None,
            "root".into(),
        )
        .expect("swarm start");
    let clone_id = format!("planner#swarm-{mission_id}-clone-01");
    let planner_message = format!(
        r#"
```json
{{
  "version": 2,
  "template": "parallel",
  "tasks": [
{{ "id": "t1", "agent_id": "{clone_id}", "title": "T1", "prompt": "DONE t1" }}
  ]
}}
```
"#
    );
    let planner_event = AgentBusEvent::TurnCompleted {
        agent_id: "planner".into(),
        mission_id: Some(mission_id),
        thread_id: None,
        token_count: None,
        message: planner_message,
    };
    planner_event.apply(&mut state);
    let _ = swarm.handle_event_outcome(&mut state, &planner_event);

    let lines = agent_console_view::thread_lines_for_selection_with_swarm(&state, &swarm, 120);
    let line_idx = lines
        .iter()
        .position(|line| line.contains("done") && !line.contains("ARTIFACTS"))
        .expect("plain done row");

    assert!(!maybe_open_artifact_popup_from_console_line(
        &mut state,
        Some(&swarm),
        120,
        line_idx
    ));
    assert!(!state.agents.artifacts_popup_open);
}

#[test]
fn scrolled_chat_selection_maps_to_visible_line_not_top() {
    let mut state = state_for_test();
    state.focus = PaneId::Notes;
    state.agents.selected_mission = None;
    state.agents.selected_agent = None;
    state.agents.messages.clear();
    for i in 0..120 {
        state.agents.messages.push(AgentMessage {
            at: format!("10:00:{:02}", i % 60),
            channel: AgentChannel::Agent,
            agent_id: None,
            mission_id: None,
            text: format!("payload-{i:03}"),
            prompt_msg_idx: None,
            turn: None,
            kind: None,
        });
    }
    let mut fuzzy_runtime =
        FuzzySearchRuntime::new(&Theme::default(), state.settings.highlight.clone());
    let mut input_state = InputState::new();
    let mut clipboard = None;
    let theme = Theme::default();
    let screen = ratatui::layout::Rect {
        x: 0,
        y: 0,
        width: 140,
        height: 42,
    };
    let layout = layout::split(screen);
    let thread_area = agent_console_view::thread_text_area(layout.notes, &state)
        .expect("chat thread area should be available");
    let wheel_down = MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: thread_area.x.saturating_add(1),
        row: thread_area.y.saturating_add(1),
        modifiers: KeyModifiers::NONE,
    };
    for _ in 0..18 {
        assert!(handle_mouse_event(
            wheel_down,
            screen,
            &mut state,
            &mut fuzzy_runtime,
            &mut input_state,
            &mut clipboard,
            &theme
        ));
    }
    assert!(state.agents.console_scroll > 0);

    let lines = agent_console_view::thread_lines_for_selection(&state, thread_area.width as usize);
    let visible_height = thread_area.height as usize;
    let visible_start = state.agents.console_scroll;
    let maybe_target = (0..visible_height)
        .filter_map(|row| {
            let idx = visible_start.saturating_add(row);
            lines.get(idx).map(|line| (row, idx, line))
        })
        .find(|(_, _, line)| line.contains("payl"));
    let (row_rel, expected_line_idx, line) = if let Some(target) = maybe_target {
        target
    } else {
        let visible = (0..visible_height)
            .filter_map(|row| {
                let idx = visible_start.saturating_add(row);
                lines.get(idx).cloned()
            })
            .collect::<Vec<_>>();
        panic!("payl line visible after scroll; visible={visible:?}");
    };
    let marker_byte = line.find("payl").expect("marker in visible line");
    let marker_col = line[..marker_byte].chars().count();
    let select_col = marker_col + 1;
    let expected_char = line
        .chars()
        .nth(select_col)
        .expect("character at selection point")
        .to_string();

    let down = MouseEvent {
        kind: MouseEventKind::Down(crossterm::event::MouseButton::Left),
        column: thread_area.x.saturating_add(select_col as u16),
        row: thread_area.y.saturating_add(row_rel as u16),
        modifiers: KeyModifiers::NONE,
    };
    assert!(handle_mouse_down(
        down,
        screen,
        &mut state,
        &mut input_state,
        &mut clipboard,
        &theme
    ));
    let selection = state.ui_selection.expect("selection exists");
    assert_eq!(selection.start_line, expected_line_idx);
    assert_eq!(selection.start_col, select_col);

    let drag = MouseEvent {
        kind: MouseEventKind::Drag(crossterm::event::MouseButton::Left),
        column: down.column.saturating_add(1),
        row: down.row,
        modifiers: KeyModifiers::NONE,
    };
    assert!(handle_mouse_drag(
        drag,
        screen,
        &mut state,
        &mut input_state,
        &mut clipboard,
        &theme
    ));
    assert_eq!(state.yank.as_deref(), Some(expected_char.as_str()));
}

#[test]
fn scrolled_user_bubble_selection_can_span_multiple_messages() {
    let mut state = state_for_test();
    state.focus = PaneId::Notes;
    state.agents.selected_mission = None;
    state.agents.selected_agent = None;
    state.agents.missions.clear();
    state.agents.console_scroll = 0;
    state.agents.messages.clear();
    for i in 0..60 {
        state.agents.messages.push(AgentMessage {
            at: format!("10:00:{:02}", i % 60),
            channel: AgentChannel::Agent,
            agent_id: None,
            mission_id: None,
            text: format!("user-prompt-{i:02}"),
            prompt_msg_idx: None,
            turn: None,
            kind: None,
        });
    }
    let mut fuzzy_runtime =
        FuzzySearchRuntime::new(&Theme::default(), state.settings.highlight.clone());
    let mut input_state = InputState::new();
    let mut clipboard = None;
    let theme = Theme::default();
    let screen = ratatui::layout::Rect {
        x: 0,
        y: 0,
        width: 180,
        height: 42,
    };
    let layout = layout::split(screen);
    let thread_area = agent_console_view::thread_text_area(layout.notes, &state)
        .expect("chat thread area should be available");
    let wheel_down = MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: thread_area.x.saturating_add(1),
        row: thread_area.y.saturating_add(1),
        modifiers: KeyModifiers::NONE,
    };
    for _ in 0..12 {
        assert!(handle_mouse_event(
            wheel_down,
            screen,
            &mut state,
            &mut fuzzy_runtime,
            &mut input_state,
            &mut clipboard,
            &theme
        ));
    }
    let lines = agent_console_view::thread_lines_for_selection(&state, thread_area.width as usize);
    let visible_start = state.agents.console_scroll;
    let visible_end = visible_start.saturating_add(thread_area.height as usize);
    let visible = lines
        .iter()
        .enumerate()
        .filter(|(idx, _)| *idx >= visible_start && *idx < visible_end)
        .collect::<Vec<_>>();
    let (start_row_rel, start_col, _) = visible
        .iter()
        .find_map(|(idx, line)| {
            line.find("user-prompt-").map(|byte| {
                (
                    idx.saturating_sub(visible_start),
                    line[..byte].chars().count(),
                    *idx,
                )
            })
        })
        .expect("visible start prompt");
    let (end_row_rel, end_col, _) = visible
        .iter()
        .rev()
        .find_map(|(idx, line)| {
            line.find("user-prompt-").map(|byte| {
                (
                    idx.saturating_sub(visible_start),
                    line[..byte].chars().count() + 8,
                    *idx,
                )
            })
        })
        .expect("visible end prompt");
    let down = MouseEvent {
        kind: MouseEventKind::Down(crossterm::event::MouseButton::Left),
        column: thread_area.x.saturating_add(start_col as u16),
        row: thread_area.y.saturating_add(start_row_rel as u16),
        modifiers: KeyModifiers::NONE,
    };
    let drag = MouseEvent {
        kind: MouseEventKind::Drag(crossterm::event::MouseButton::Left),
        column: thread_area.x.saturating_add(end_col as u16),
        row: thread_area.y.saturating_add(end_row_rel as u16),
        modifiers: KeyModifiers::NONE,
    };
    assert!(handle_mouse_down(
        down,
        screen,
        &mut state,
        &mut input_state,
        &mut clipboard,
        &theme
    ));
    assert!(handle_mouse_drag(
        drag,
        screen,
        &mut state,
        &mut input_state,
        &mut clipboard,
        &theme
    ));
    let yank = state.yank.clone().unwrap_or_default();
    assert!(yank.contains("user-prompt-"));
    let unique_hits = yank.matches("user-prompt-").count();
    assert!(
        unique_hits >= 2,
        "expected >= 2 prompts in yank, got {unique_hits} from {yank:?}"
    );
}

#[test]
fn vertical_drag_across_user_bubbles_includes_end_message_text() {
    let mut state = state_for_test();
    state.focus = PaneId::Notes;
    state.agents.selected_mission = None;
    state.agents.selected_agent = None;
    state.agents.missions.clear();
    state.agents.console_scroll = 0;
    state.agents.messages.clear();
    state.agents.messages.push(AgentMessage {
        at: "10:00:00".into(),
        channel: AgentChannel::Agent,
        agent_id: None,
        mission_id: None,
        text: "first message has a wider bubble".into(),
        prompt_msg_idx: None,
        turn: None,
        kind: None,
    });
    state.agents.messages.push(AgentMessage {
        at: "10:00:01".into(),
        channel: AgentChannel::Agent,
        agent_id: None,
        mission_id: None,
        text: "short".into(),
        prompt_msg_idx: None,
        turn: None,
        kind: None,
    });

    let mut input_state = InputState::new();
    let mut clipboard = None;
    let theme = Theme::default();
    let screen = ratatui::layout::Rect {
        x: 0,
        y: 0,
        width: 180,
        height: 42,
    };
    let layout = layout::split(screen);
    let thread_area = agent_console_view::thread_text_area(layout.notes, &state)
        .expect("chat thread area should be available");
    let lines = agent_console_view::thread_lines_for_selection(&state, thread_area.width as usize);

    let (start_row, start_col) = lines
        .iter()
        .enumerate()
        .find_map(|(idx, line)| {
            line.find("first")
                .map(|byte| (idx, line[..byte].chars().count() + 2))
        })
        .expect("first row");
    let end_row = lines
        .iter()
        .enumerate()
        .find_map(|(idx, line)| line.contains("short").then_some(idx))
        .expect("short row");
    let end_col = lines
        .get(end_row)
        .and_then(|line| {
            line.find("short")
                .map(|byte| line[..byte].chars().count() + "short".chars().count())
        })
        .expect("short col");

    let down = MouseEvent {
        kind: MouseEventKind::Down(crossterm::event::MouseButton::Left),
        column: thread_area.x.saturating_add(start_col as u16),
        row: thread_area.y.saturating_add(start_row as u16),
        modifiers: KeyModifiers::NONE,
    };
    let drag = MouseEvent {
        kind: MouseEventKind::Drag(crossterm::event::MouseButton::Left),
        column: thread_area.x.saturating_add(end_col as u16),
        row: thread_area.y.saturating_add(end_row as u16),
        modifiers: KeyModifiers::NONE,
    };
    assert!(handle_mouse_down(
        down,
        screen,
        &mut state,
        &mut input_state,
        &mut clipboard,
        &theme
    ));
    assert!(handle_mouse_drag(
        drag,
        screen,
        &mut state,
        &mut input_state,
        &mut clipboard,
        &theme
    ));
    let yank = state.yank.clone().unwrap_or_default();
    assert!(
        yank.contains("short"),
        "end message text missing from yank: {yank:?}"
    );
}

#[test]
fn reverse_vertical_drag_across_user_bubbles_keeps_both_messages() {
    let mut state = state_for_test();
    state.focus = PaneId::Notes;
    state.agents.selected_mission = None;
    state.agents.selected_agent = None;
    state.agents.missions.clear();
    state.agents.console_scroll = 0;
    state.agents.messages.clear();
    state.agents.messages.push(AgentMessage {
        at: "10:00:00".into(),
        channel: AgentChannel::Agent,
        agent_id: None,
        mission_id: None,
        text: "first message has a wider bubble".into(),
        prompt_msg_idx: None,
        turn: None,
        kind: None,
    });
    state.agents.messages.push(AgentMessage {
        at: "10:00:01".into(),
        channel: AgentChannel::Agent,
        agent_id: None,
        mission_id: None,
        text: "short".into(),
        prompt_msg_idx: None,
        turn: None,
        kind: None,
    });

    let mut input_state = InputState::new();
    let mut clipboard = None;
    let theme = Theme::default();
    let screen = ratatui::layout::Rect {
        x: 0,
        y: 0,
        width: 180,
        height: 42,
    };
    let layout = layout::split(screen);
    let thread_area = agent_console_view::thread_text_area(layout.notes, &state)
        .expect("chat thread area should be available");
    let lines = agent_console_view::thread_lines_for_selection(&state, thread_area.width as usize);

    let (start_row, start_col) = lines
        .iter()
        .enumerate()
        .find_map(|(idx, line)| {
            line.find("short")
                .map(|byte| (idx, line[..byte].chars().count() + "short".chars().count()))
        })
        .expect("short row");
    let end_row = lines
        .iter()
        .enumerate()
        .find_map(|(idx, line)| line.contains("first").then_some(idx))
        .expect("first row");
    let end_payload_start = user_bubble_payload_start_col(
        lines
            .get(end_row)
            .expect("line for first message payload should exist"),
    )
    .expect("payload start for first message");
    let end_col = end_payload_start.saturating_sub(1);

    let down = MouseEvent {
        kind: MouseEventKind::Down(crossterm::event::MouseButton::Left),
        column: thread_area.x.saturating_add(start_col as u16),
        row: thread_area.y.saturating_add(start_row as u16),
        modifiers: KeyModifiers::NONE,
    };
    let drag = MouseEvent {
        kind: MouseEventKind::Drag(crossterm::event::MouseButton::Left),
        column: thread_area.x.saturating_add(end_col as u16),
        row: thread_area.y.saturating_add(end_row as u16),
        modifiers: KeyModifiers::NONE,
    };
    assert!(handle_mouse_down(
        down,
        screen,
        &mut state,
        &mut input_state,
        &mut clipboard,
        &theme
    ));
    assert!(handle_mouse_drag(
        drag,
        screen,
        &mut state,
        &mut input_state,
        &mut clipboard,
        &theme
    ));
    let yank = state.yank.clone().unwrap_or_default();
    assert!(
        yank.contains("first"),
        "first message missing from yank: {yank:?}"
    );
    assert!(
        yank.contains("short"),
        "second message missing from yank: {yank:?}"
    );
}

#[test]
fn scrolled_reverse_drag_across_user_bubbles_keeps_visible_messages() {
    let mut state = state_for_test();
    state.focus = PaneId::Notes;
    state.agents.selected_mission = None;
    state.agents.selected_agent = None;
    state.agents.missions.clear();
    state.agents.console_scroll = 0;
    state.agents.messages.clear();
    for i in 0..80 {
        state.agents.messages.push(AgentMessage {
            at: format!("10:00:{:02}", i % 60),
            channel: AgentChannel::Agent,
            agent_id: None,
            mission_id: None,
            text: format!("user-prompt-{i:02}"),
            prompt_msg_idx: None,
            turn: None,
            kind: None,
        });
    }

    let mut fuzzy_runtime =
        FuzzySearchRuntime::new(&Theme::default(), state.settings.highlight.clone());
    let mut input_state = InputState::new();
    let mut clipboard = None;
    let theme = Theme::default();
    let screen = ratatui::layout::Rect {
        x: 0,
        y: 0,
        width: 180,
        height: 42,
    };
    let layout = layout::split(screen);
    let thread_area = agent_console_view::thread_text_area(layout.notes, &state)
        .expect("chat thread area should be available");
    let wheel_down = MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: thread_area.x.saturating_add(1),
        row: thread_area.y.saturating_add(1),
        modifiers: KeyModifiers::NONE,
    };
    for _ in 0..16 {
        assert!(handle_mouse_event(
            wheel_down,
            screen,
            &mut state,
            &mut fuzzy_runtime,
            &mut input_state,
            &mut clipboard,
            &theme
        ));
    }

    let lines = agent_console_view::thread_lines_for_selection(&state, thread_area.width as usize);
    let visible_start = state.agents.console_scroll;
    let visible_end = visible_start.saturating_add(thread_area.height as usize);
    let visible_prompt_rows = lines
        .iter()
        .enumerate()
        .filter(|(idx, line)| {
            *idx >= visible_start && *idx < visible_end && line.contains("user-prompt-")
        })
        .collect::<Vec<_>>();
    assert!(
        visible_prompt_rows.len() >= 2,
        "need at least two visible prompt rows after scroll"
    );
    let (start_abs_row, start_line) = *visible_prompt_rows.last().expect("last visible prompt row");
    let (end_abs_row, end_line) = *visible_prompt_rows
        .first()
        .expect("first visible prompt row");
    let start_row_rel = start_abs_row.saturating_sub(visible_start);
    let end_row_rel = end_abs_row.saturating_sub(visible_start);
    let start_col = start_line
        .find("user-prompt-")
        .map(|byte| start_line[..byte].chars().count() + "user-prompt-".chars().count())
        .expect("start prompt marker");
    let end_payload_start =
        user_bubble_payload_start_col(end_line).expect("payload start in end prompt row");
    let end_col = end_payload_start.saturating_sub(1);

    let down = MouseEvent {
        kind: MouseEventKind::Down(crossterm::event::MouseButton::Left),
        column: thread_area.x.saturating_add(start_col as u16),
        row: thread_area.y.saturating_add(start_row_rel as u16),
        modifiers: KeyModifiers::NONE,
    };
    let drag = MouseEvent {
        kind: MouseEventKind::Drag(crossterm::event::MouseButton::Left),
        column: thread_area.x.saturating_add(end_col as u16),
        row: thread_area.y.saturating_add(end_row_rel as u16),
        modifiers: KeyModifiers::NONE,
    };
    assert!(handle_mouse_down(
        down,
        screen,
        &mut state,
        &mut input_state,
        &mut clipboard,
        &theme
    ));
    assert!(handle_mouse_drag(
        drag,
        screen,
        &mut state,
        &mut input_state,
        &mut clipboard,
        &theme
    ));
    let yank = state.yank.clone().unwrap_or_default();
    let hits = yank.matches("user-prompt-").count();
    assert!(
        hits >= 2,
        "expected >=2 prompt hits in yank after scrolled reverse drag, got {hits}: {yank:?}"
    );
}

#[test]
fn agent_console_selection_strips_user_bubble_edges_from_clipboard() {
    let mut state = state_for_test();
    state.agents.selected_mission = None;
    state.agents.selected_agent = None;
    state.agents.console_scroll = 0;
    state.agents.messages.clear();
    state.agents.messages.push(AgentMessage {
        at: "10:00:00".into(),
        channel: AgentChannel::Agent,
        agent_id: None,
        mission_id: None,
        text: "hello".into(),
        prompt_msg_idx: None,
        turn: None,
        kind: None,
    });
    let screen = ratatui::layout::Rect {
        x: 0,
        y: 0,
        width: 120,
        height: 36,
    };
    let layout = layout::split(screen);
    let thread_area =
        agent_console_view::thread_text_area(layout.notes, &state).expect("thread area");
    let lines = agent_console_view::thread_lines_for_selection(&state, thread_area.width as usize);
    let (line_idx, line) = lines
        .iter()
        .enumerate()
        .find(|(_, line)| line.contains("hello"))
        .expect("hello bubble line");
    let line_len = line.chars().count();
    let selection = UiSelection {
        pane: UiSelectionPane::AgentConsole,
        start_line: line_idx,
        start_col: 0,
        end_line: line_idx,
        end_col: line_len,
    };
    let text = selection_text_agent_console(&lines, selection);
    assert_eq!(text, "hello");
}

#[test]
fn agent_console_selection_does_not_strip_markdown_table_pipes_in_user_prompt() {
    let mut state = state_for_test();
    state.agents.selected_mission = None;
    state.agents.selected_agent = None;
    state.agents.console_scroll = 0;
    state.agents.messages.clear();
    state.agents.agents.push(nit_core::AgentLane {
        id: "coder".into(),
        role: "Coder".into(),
        lane: "Lane B".into(),
        kind: nit_core::AgentLaneKind::Mock,
        status: AgentStatus::Running,
        heartbeat_age_secs: 1,
        queue_len: 1,
        current_mission: None,
        shadow: false,
        last_message: "active".into(),
    });
    state.agents.messages.push(AgentMessage {
        at: "10:00:00".into(),
        channel: AgentChannel::Agent,
        agent_id: None,
        mission_id: None,
        text: "intro\n| table row |".into(),
        prompt_msg_idx: None,
        turn: None,
        kind: None,
    });

    let screen = ratatui::layout::Rect {
        x: 0,
        y: 0,
        width: 140,
        height: 42,
    };
    let layout = layout::split(screen);
    let thread_area =
        agent_console_view::thread_text_area(layout.notes, &state).expect("thread area");
    let lines = agent_console_view::thread_lines_for_selection(&state, thread_area.width as usize);
    let (line_idx, line) = lines
        .iter()
        .enumerate()
        .find(|(_, line)| line.contains("| table row |"))
        .expect("table row line");
    let line_len = line.chars().count();
    let selection = UiSelection {
        pane: UiSelectionPane::AgentConsole,
        start_line: line_idx,
        start_col: 0,
        end_line: line_idx,
        end_col: line_len,
    };
    let text = selection_text_agent_console(&lines, selection);
    assert!(
        text.contains("| table row |"),
        "unexpected stripped text: {text:?}"
    );
    assert_eq!(text, "| table row |");
}

#[test]
fn agent_ops_left_right_arrows_switch_tabs() {
    let mut state = state_for_test();
    state.focus = PaneId::JobOutput;
    state.agents.dock_tab = AgentOpsTab::Roster;
    let mut vitals = VitalsState::default();
    let mut swarm = SwarmRuntime::default();

    assert!(handle_agent_station_key(
        KeyEvent::new(KeyCode::Right, KeyModifiers::empty()),
        &mut state,
        &mut vitals,
        None,
        None,
        &mut swarm
    ));
    assert_eq!(state.agents.dock_tab, AgentOpsTab::Missions);

    assert!(handle_agent_station_key(
        KeyEvent::new(KeyCode::Left, KeyModifiers::empty()),
        &mut state,
        &mut vitals,
        None,
        None,
        &mut swarm
    ));
    assert_eq!(state.agents.dock_tab, AgentOpsTab::Roster);
}

#[test]
fn job_pause_key_matches_ctrl_space_and_f6() {
    let ctrl_space = KeyEvent::new(KeyCode::Char(' '), KeyModifiers::CONTROL);
    assert!(is_job_pause_key(&ctrl_space));

    let f6 = KeyEvent::new(KeyCode::F(6), KeyModifiers::empty());
    assert!(is_job_pause_key(&f6));

    // Depending on terminal + crossterm backend, Ctrl+Space can also arrive as NULL.
    let nul_code = KeyEvent::new(KeyCode::Char('\u{0}'), KeyModifiers::empty());
    assert!(is_job_pause_key(&nul_code));

    let null_code = KeyEvent::new(KeyCode::Null, KeyModifiers::empty());
    assert!(is_job_pause_key(&null_code));
}

#[test]
fn command_prompt_open_key_matches_colon_and_shift_semicolon() {
    let colon = KeyEvent::new(KeyCode::Char(':'), KeyModifiers::empty());
    assert!(is_command_prompt_open_key(&colon));

    let semicolon_shift = KeyEvent::new(KeyCode::Char(';'), KeyModifiers::SHIFT);
    assert!(is_command_prompt_open_key(&semicolon_shift));
}

#[test]
fn command_prompt_open_key_does_not_trigger_in_insert_mode() {
    let mut state = state_for_test();
    state.focus = PaneId::Editor;
    state.mode = Mode::Insert;
    let mut input = InputState::new();

    let colon = KeyEvent::new(KeyCode::Char(':'), KeyModifiers::SHIFT);
    assert_eq!(
        map_key_to_action(colon, &state, &mut input),
        Some(Action::InsertChar(':'))
    );
}

#[test]
fn command_prompt_open_key_triggers_in_normal_mode() {
    let mut state = state_for_test();
    state.focus = PaneId::Editor;
    state.mode = Mode::Normal;
    let mut input = InputState::new();

    let colon = KeyEvent::new(KeyCode::Char(':'), KeyModifiers::empty());
    assert_eq!(
        map_key_to_action(colon, &state, &mut input),
        Some(Action::CommandPromptOpen)
    );
}

#[test]
fn file_tree_does_not_consume_command_or_help_toggle_keys() {
    let mut state = state_for_test();
    state.file_tree.open = true;
    let mut syntax = SyntaxRuntime::new(state.settings.highlight.clone());
    let area = ratatui::layout::Rect {
        x: 0,
        y: 0,
        width: 80,
        height: 24,
    };

    let colon = KeyEvent::new(KeyCode::Char(':'), KeyModifiers::empty());
    assert!(!handle_file_tree_key(&colon, &mut state, &mut syntax, area));

    let help = KeyEvent::new(KeyCode::Char('?'), KeyModifiers::SHIFT);
    assert!(!handle_file_tree_key(&help, &mut state, &mut syntax, area));
}

#[test]
fn file_tree_opens_selected_file_when_current_editor_buffer_is_dirty() {
    let mut state = state_for_test_in_workspace("file-tree-dirty-open");
    let file_a = state.workspace_root.join("a.txt");
    let file_b = state.workspace_root.join("b.txt");
    fs::write(&file_a, "alpha").expect("write a");
    fs::write(&file_b, "beta").expect("write b");
    state.buffers[state.active_editor_buffer_id] =
        nit_core::Buffer::from_str("a.txt", "alpha", Some(file_a.clone()));
    state.editor_buffer_mut().insert_char('!');
    state.file_tree.open = true;
    state.file_tree.rows = vec![nit_core::FileTreeRow {
        text: "b.txt".into(),
        path: file_b.clone(),
        kind: nit_core::FileTreeKind::File,
        depth: 0,
    }];
    state.file_tree.selected = 0;

    let mut syntax = SyntaxRuntime::new(state.settings.highlight.clone());
    let area = ratatui::layout::Rect {
        x: 0,
        y: 0,
        width: 80,
        height: 24,
    };
    let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::empty());

    assert!(handle_file_tree_key(&enter, &mut state, &mut syntax, area));
    assert!(!state.file_tree.open);
    assert_eq!(state.editor_buffer().path(), Some(&file_b));
    assert_eq!(state.editor_buffer().content_as_string(), "beta");

    let original = state.buffer(0).expect("original editor buffer");
    assert_eq!(original.path(), Some(&file_a));
    assert!(original.is_dirty());
}

#[test]
fn fuzzy_file_search_opens_selected_file_when_current_editor_buffer_is_dirty() {
    let mut state = state_for_test_in_workspace("fuzzy-dirty-open");
    let file_a = state.workspace_root.join("a.txt");
    let file_b = state.workspace_root.join("b.txt");
    fs::write(&file_a, "alpha").expect("write a");
    fs::write(&file_b, "beta").expect("write b");
    state.buffers[state.active_editor_buffer_id] =
        nit_core::Buffer::from_str("a.txt", "alpha", Some(file_a.clone()));
    state.editor_buffer_mut().insert_char('!');
    state.fuzzy_search.open = true;
    state.fuzzy_search.mode = SearchMode::Files;
    state.fuzzy_search.file_results = vec![nit_core::SearchResultFile {
        rel_path: "b.txt".into(),
        abs_path: file_b.clone(),
        score: 42,
        matched_indices: vec![0],
    }];
    state.fuzzy_search.selected = 0;

    let mut syntax = SyntaxRuntime::new(state.settings.highlight.clone());
    let mut fuzzy_runtime =
        FuzzySearchRuntime::new(&Theme::default(), state.settings.highlight.clone());
    let screen = ratatui::layout::Rect {
        x: 0,
        y: 0,
        width: 120,
        height: 40,
    };
    let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::empty());

    assert!(handle_fuzzy_search_key(
        &enter,
        &mut state,
        &mut syntax,
        &mut fuzzy_runtime,
        &mut markdown::Reader::default(),
        screen
    ));
    assert!(!state.fuzzy_search.open);
    assert_eq!(state.editor_buffer().path(), Some(&file_b));
    assert_eq!(state.editor_buffer().content_as_string(), "beta");

    let original = state.buffer(0).expect("original editor buffer");
    assert_eq!(original.path(), Some(&file_a));
    assert!(original.is_dirty());
}

#[test]
fn toggle_roster_priority_supports_claude_and_gemini_models() {
    let mut state = state_for_test();
    state
        .agents
        .roster_expanded_backend_kinds
        .insert(nit_core::AgentLaneKind::Claude);
    state
        .agents
        .roster_expanded_backend_kinds
        .insert(nit_core::AgentLaneKind::Gemini);
    state.agents.agents.push(nit_core::AgentLane {
        id: "claude-sonnet-4".into(),
        role: "claude-sonnet-4".into(),
        lane: "Claude".into(),
        kind: nit_core::AgentLaneKind::Claude,
        status: AgentStatus::Idle,
        heartbeat_age_secs: 0,
        queue_len: 0,
        current_mission: None,
        shadow: false,
        last_message: String::new(),
    });
    state.agents.agents.push(nit_core::AgentLane {
        id: "gemini-2.5-pro".into(),
        role: "gemini-2.5-pro".into(),
        lane: "Gemini".into(),
        kind: nit_core::AgentLaneKind::Gemini,
        status: AgentStatus::Idle,
        heartbeat_age_secs: 0,
        queue_len: 0,
        current_mission: None,
        shadow: false,
        last_message: String::new(),
    });

    state.agents.roster_selected = 0;
    assert!(toggle_roster_priority(&mut state));
    assert!(state
        .agents
        .swarm_priority_agent_ids
        .contains("claude-sonnet-4"));

    state.agents.roster_selected = 1;
    assert!(toggle_roster_priority(&mut state));
    assert!(state
        .agents
        .swarm_priority_agent_ids
        .contains("gemini-2.5-pro"));
}

#[test]
fn log_line_vitals_do_not_refresh_job_heartbeat_without_real_activity() {
    let mut vitals = VitalsState::default();
    let start = Instant::now();
    vitals.record_job_event(start);

    let later = start + Duration::from_secs(3);
    record_log_line_vitals(&mut vitals, later, "INFO just a message");

    let age = vitals.job_hb.age(later).unwrap_or_default();
    assert!(age >= Duration::from_secs(3));
}

#[test]
fn status_looks_busy_matches_expected_keywords() {
    assert!(status_looks_busy("Analysis started"));
    assert!(status_looks_busy("Preparing run config..."));
    assert!(status_looks_busy("Loading workspace..."));
    assert!(!status_looks_busy("Analysis completed"));
    assert!(!status_looks_busy("Saved"));
}

#[test]
fn artifact_popup_context_overrides_agent_and_mission() {
    let mut state = state_for_test();

    // Set up two agents.
    state.agents.agents.push(nit_core::AgentLane {
        id: "base-model".into(),
        role: "Base".into(),
        lane: "Codex".into(),
        kind: nit_core::AgentLaneKind::Codex,
        status: nit_core::AgentStatus::Idle,
        heartbeat_age_secs: 0,
        queue_len: 0,
        current_mission: None,
        shadow: false,
        last_message: String::new(),
    });
    state.agents.agents.push(nit_core::AgentLane {
        id: "clone-agent".into(),
        role: "Clone".into(),
        lane: "Codex".into(),
        kind: nit_core::AgentLaneKind::Codex,
        status: nit_core::AgentStatus::Idle,
        heartbeat_age_secs: 0,
        queue_len: 0,
        current_mission: None,
        shadow: false,
        last_message: String::new(),
    });

    // Push a message from the clone in mis-002.
    state.agents.messages.push(nit_core::AgentMessage {
        at: "t+1".into(),
        channel: nit_core::AgentChannel::Agent,
        agent_id: Some("clone-agent".into()),
        mission_id: Some("mis-002".into()),
        text: "Clone result".into(),
        prompt_msg_idx: None,
        turn: None,
        kind: None,
    });

    // Roster has base-model selected, mis-001 selected.
    state.agents.selected_agent = Some("base-model".into());
    state.agents.selected_mission = Some("mis-001".into());

    // Before override: context points to base-model + mis-001.
    assert_eq!(state.agents.selected_context_agent(), Some("base-model"));
    assert_eq!(state.agents.selected_context_mission(), Some("mis-001"));

    // Simulate what the artifacts popup Enter handler does:
    // override agent and mission from the artifact.
    let prev_agent = state.agents.selected_agent.clone();
    let prev_mission = state.agents.selected_mission.clone();
    state.agents.selected_agent = Some("clone-agent".into());
    state.agents.selected_mission = Some("mis-002".into());

    // After override: context points to clone-agent + mis-002.
    assert_eq!(state.agents.selected_context_agent(), Some("clone-agent"));
    assert_eq!(state.agents.selected_context_mission(), Some("mis-002"));

    // Restore: context reverts.
    state.agents.selected_agent = prev_agent;
    state.agents.selected_mission = prev_mission;
    assert_eq!(state.agents.selected_context_agent(), Some("base-model"));
    assert_eq!(state.agents.selected_context_mission(), Some("mis-001"));
}

#[test]
fn artifact_popup_dispatches_idle_agent_even_when_other_agents_busy() {
    let mut state = state_for_test();
    let mut vitals = VitalsState::default();
    let (codex, commands) = CodexRunner::test_channel();

    // Agent A is busy (running a turn).
    state.agents.agents.push(nit_core::AgentLane {
        id: "agent-a".into(),
        role: "A".into(),
        lane: "Codex".into(),
        kind: nit_core::AgentLaneKind::Codex,
        status: nit_core::AgentStatus::Running,
        heartbeat_age_secs: 0,
        queue_len: 1,
        current_mission: None,
        shadow: false,
        last_message: String::new(),
    });
    state.agents.active_turns.insert(
        "agent-a".into(),
        nit_core::state::AgentTurnState {
            progress: None,
            started_at: Instant::now(),
            last_heartbeat_at: Instant::now(),
            last_output_at: Instant::now(),
            stage: None,
        },
    );
    state
        .agents
        .codex_effective_context_window_tokens
        .insert("agent-a".into(), 128_000);

    // Agent B is idle (the artifact's agent).
    state.agents.agents.push(nit_core::AgentLane {
        id: "agent-b".into(),
        role: "B".into(),
        lane: "Codex".into(),
        kind: nit_core::AgentLaneKind::Codex,
        status: nit_core::AgentStatus::Idle,
        heartbeat_age_secs: 0,
        queue_len: 0,
        current_mission: None,
        shadow: false,
        last_message: String::new(),
    });
    state
        .agents
        .codex_effective_context_window_tokens
        .insert("agent-b".into(), 128_000);

    // Agent A is busy — verify.
    assert!(is_agent_busy(&state, "agent-a"));
    // Agent B is idle — verify.
    assert!(!is_agent_busy(&state, "agent-b"));

    // Direct dispatch to agent-b (simulating what the artifact popup does).
    // Even though agent-a is busy, agent-b should dispatch immediately.
    maybe_dispatch_codex_turn(
        &mut state,
        &mut vitals,
        Some(&codex),
        Some("agent-b".into()),
        None,
        "question about artifact".into(),
        TurnOrigin::Direct,
    );

    assert!(matches!(
        commands.try_recv().unwrap(),
        CodexCommand::RunTurn { model, .. } if model == "agent-b"
    ));
    // Agent B should now have an active turn (dispatched, not queued).
    assert!(
        state.agents.active_turns.contains_key("agent-b"),
        "agent-b should be dispatched immediately, not queued"
    );
    // Agent A should still be running (unchanged).
    assert!(state.agents.active_turns.contains_key("agent-a"));
}

#[test]
fn artifact_popup_queues_when_artifact_agent_is_busy() {
    let mut state = state_for_test();
    let mut vitals = VitalsState::default();

    // Agent B is busy (has an active turn).
    state.agents.agents.push(nit_core::AgentLane {
        id: "agent-b".into(),
        role: "B".into(),
        lane: "Codex".into(),
        kind: nit_core::AgentLaneKind::Codex,
        status: nit_core::AgentStatus::Running,
        heartbeat_age_secs: 0,
        queue_len: 1,
        current_mission: None,
        shadow: false,
        last_message: String::new(),
    });
    state.agents.active_turns.insert(
        "agent-b".into(),
        nit_core::state::AgentTurnState {
            progress: None,
            started_at: Instant::now(),
            last_heartbeat_at: Instant::now(),
            last_output_at: Instant::now(),
            stage: None,
        },
    );

    assert!(is_agent_busy(&state, "agent-b"));

    // Enqueue for agent-b since it's busy.
    enqueue_codex_turn(
        &mut state,
        &mut vitals,
        Some("agent-b".into()),
        None,
        "follow-up".into(),
        Some(0),
    );

    // Should be queued, not dispatched.
    assert_eq!(state.agents.queued_codex_turns.len(), 1);
    assert_eq!(state.agents.queued_codex_turns[0].agent_id, "agent-b");
}

#[test]
fn parse_abort_handles_plain_command() {
    use super::super::chat_input::{parse_abort_command, AbortScope};
    assert_eq!(parse_abort_command("/abort"), Some(AbortScope::Current));
    assert_eq!(parse_abort_command("@abort"), Some(AbortScope::Current));
    assert_eq!(parse_abort_command("/abort   "), Some(AbortScope::Current));
    // Leading whitespace tolerated.
    assert_eq!(parse_abort_command("   /abort"), Some(AbortScope::Current));
}

#[test]
fn parse_abort_handles_all_argument() {
    use super::super::chat_input::{parse_abort_command, AbortScope};
    assert_eq!(parse_abort_command("/abort all"), Some(AbortScope::All));
    assert_eq!(parse_abort_command("/abort ALL"), Some(AbortScope::All));
    assert_eq!(parse_abort_command("@abort All"), Some(AbortScope::All));
}

#[test]
fn parse_abort_handles_agent_id_argument() {
    use super::super::chat_input::{parse_abort_command, AbortScope};
    assert_eq!(
        parse_abort_command("/abort claude-haiku-4-5"),
        Some(AbortScope::Agent("claude-haiku-4-5".into()))
    );
    assert_eq!(
        parse_abort_command("@abort gpt-5.4#swarm-mis-001-clone-03"),
        Some(AbortScope::Agent("gpt-5.4#swarm-mis-001-clone-03".into()))
    );
}

#[test]
fn parse_abort_rejects_substring_matches() {
    use super::super::chat_input::parse_abort_command;
    // Substring traps: `/abortif`, `@abortion` must NOT be commands.
    assert_eq!(parse_abort_command("/abortif you can"), None);
    assert_eq!(parse_abort_command("@abortion"), None);
    // Unrelated prompts pass through.
    assert_eq!(parse_abort_command("hello"), None);
    assert_eq!(parse_abort_command(""), None);
}

#[test]
fn question_mark_is_typed_in_insert_mode_and_toggles_help_otherwise() {
    let mut state = state_for_test();
    state.focus = PaneId::Editor;
    let mut input = InputState::new();
    let question_mark = KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE);
    state.mode = Mode::Insert;
    assert_eq!(
        map_key_to_action(question_mark, &state, &mut input),
        Some(Action::InsertChar('?'))
    );
    state.mode = Mode::Normal;
    assert_eq!(
        map_key_to_action(question_mark, &state, &mut input),
        Some(Action::ShowHelp)
    );
}

#[test]
fn f1_toggles_help_even_in_insert_mode() {
    let mut state = state_for_test();
    state.focus = PaneId::Editor;
    state.mode = Mode::Insert;
    let mut input = InputState::new();
    let f1 = KeyEvent::new(KeyCode::F(1), KeyModifiers::NONE);
    assert_eq!(
        map_key_to_action(f1, &state, &mut input),
        Some(Action::ShowHelp)
    );
}

#[test]
fn station_tree_directories_keep_tree_focus_and_files_open_in_center() {
    use nit_core::StationCenterTab;
    let mut state = state_for_test_in_workspace("center-file-tree");
    state.center_tab = Some(StationCenterTab::Chat);
    state.focus_file_tree();
    let dir = state.workspace_root.join("src");
    fs::create_dir(&dir).unwrap();
    let path = dir.join("file.rs");
    fs::write(&path, "fn first() {}").unwrap();
    let area = ratatui::layout::Rect::new(0, 3, 32, 20);
    let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
    let mut syntax = SyntaxRuntime::new(state.settings.highlight.clone());
    state.file_tree.rows = vec![nit_core::FileTreeRow {
        text: "src".into(),
        path: dir.clone(),
        depth: 0,
        kind: nit_core::FileTreeKind::Dir,
    }];
    assert!(handle_file_tree_key(&enter, &mut state, &mut syntax, area));
    assert!(state.tree_focused() && state.file_tree.expanded_dirs.contains(&dir));
    assert_eq!(state.station_center_tab(), StationCenterTab::Chat);
    state.file_tree.rows = vec![nit_core::FileTreeRow {
        text: "file.rs".into(),
        path: path.clone(),
        depth: 1,
        kind: nit_core::FileTreeKind::File,
    }];
    assert!(handle_file_tree_key(&enter, &mut state, &mut syntax, area));
    assert_eq!(state.editor_buffer().path(), Some(&path));
    assert_eq!(state.station_center_tab(), StationCenterTab::Editor);
    assert_eq!(state.focus, PaneId::Editor);
    assert!(state.file_tree.open && !state.tree_focused());
    state.agents.chat_input = "unsent".into();
    state.select_station_center(StationCenterTab::Chat);
    assert_eq!(state.agents.chat_input, "unsent");
    assert_eq!(state.editor_buffer().path(), Some(&path));
    fs::remove_dir_all(&state.workspace_root).unwrap();
}

#[test]
fn station_terminal_exit_keeps_other_pane_focus_and_restores_chat() {
    use nit_core::StationCenterTab;
    let mut state = state_for_test();
    state.center_tab = Some(StationCenterTab::Chat);
    state.select_station_center(StationCenterTab::Terminal);
    state.focus_file_tree();
    state.terminal_pane_ended();
    assert_eq!(state.station_center_tab(), StationCenterTab::Chat);
    assert!(state.tree_focused());
    assert!(!state.terminal_pane_active);
    state.toggle_file_tree();
    assert_eq!(state.focus, PaneId::Notes);
}

#[test]
fn idle_empty_station_tree_lists_once_until_manual_refresh() {
    use crate::file_tree_runner::{FileTreeEvent, FileTreeRunner};
    let mut state = state_for_test_in_workspace("idle-empty-tree");
    state.center_tab = Some(nit_core::StationCenterTab::Chat);
    let mut runner = FileTreeRunner::spawn();
    assert!(file_tree_tick(&mut state, &runner));
    let list = || match runner
        .events
        .recv_timeout(std::time::Duration::from_secs(5))
        .unwrap()
    {
        FileTreeEvent::DirListed { dir, entries, .. } => (dir, entries),
        FileTreeEvent::Error { message, .. } => panic!("{message}"),
        FileTreeEvent::RenameFinished(_) => panic!("unexpected rename"),
    };
    let (dir, entries) = list();
    assert!(entries.is_empty());
    state.file_tree.loading_dirs.remove(&dir);
    state.file_tree.cache.insert(dir, entries);
    crate::file_tree::rebuild_view(&mut state, None);
    assert!(!file_tree_tick(&mut state, &runner));

    fs::write(state.workspace_root.join("new-file"), "").unwrap();
    state.focus_file_tree();
    let mut syntax = SyntaxRuntime::new(state.settings.highlight.clone());
    assert!(handle_file_tree_key(
        &KeyEvent::new(KeyCode::Char('R'), KeyModifiers::SHIFT),
        &mut state,
        &mut syntax,
        ratatui::layout::Rect::new(0, 0, 32, 20)
    ));
    assert!(file_tree_tick(&mut state, &runner));
    let (_, entries) = list();
    assert_eq!(entries.len(), 1);
    assert!(!file_tree_tick(&mut state, &runner));
    runner.shutdown();
    fs::remove_dir_all(&state.workspace_root).unwrap();
}

#[test]
fn tree_fuzzy_search_can_open_a_collapsed_path_typed_before_index_completion() {
    use std::time::{Duration, Instant};
    let mut state = state_for_test_in_workspace("inline-fuzzy");
    let path = state.workspace_root.join("packages/ui/src/main.rs");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, "fn main() {}").unwrap();
    fs::write(state.workspace_root.join("main_thread.rs"), "other").unwrap();
    let screen = Rect::new(0, 0, 180, 52);
    let mut syntax = SyntaxRuntime::new(state.settings.highlight.clone());
    let mut runtime = FuzzySearchRuntime::new(&Theme::default(), state.settings.highlight.clone());
    let mut reader = markdown::Reader::default();
    let key = |c| KeyEvent::new(c, KeyModifiers::NONE);
    state.focus_file_tree();
    let tree = layout::split_for_state(screen, &state).tree;
    let open = key(KeyCode::Char('/'));
    for cancel in [true, false] {
        assert!(handle_file_tree_key(&open, &mut state, &mut syntax, tree));
        assert!(state.fuzzy_search.in_tree);
        runtime.tick_open(&mut state);
        for c in "mainrs".chars() {
            handle_fuzzy_search_key(
                &key(KeyCode::Char(c)),
                &mut state,
                &mut syntax,
                &mut runtime,
                &mut reader,
                screen,
            );
        }
        let until = Instant::now() + Duration::from_secs(5);
        while state.fuzzy_search.indexing || state.fuzzy_search.file_results.is_empty() {
            assert!(Instant::now() < until, "{:?}", state.fuzzy_search);
            while let Ok(event) = runtime.indexer.events.try_recv() {
                handle_fuzzy_index_event(&mut state, &mut runtime, event);
            }
            while let Ok(event) = runtime.fuzzy.events.try_recv() {
                handle_fuzzy_file_event(&mut state, &mut runtime, event);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(state.fuzzy_search.file_results[0].abs_path, path);
        assert!(runtime.last_preview_key.is_none());
        assert!(state.file_tree.expanded_dirs.is_empty());
        let action = if cancel { KeyCode::Esc } else { KeyCode::Enter };
        handle_fuzzy_search_key(
            &key(action),
            &mut state,
            &mut syntax,
            &mut runtime,
            &mut reader,
            screen,
        );
        assert!(!state.fuzzy_search.open && !state.fuzzy_search.in_tree);
        runtime.tick_open(&mut state);
        if cancel {
            assert!(state.tree_focused());
            assert!(state.editor_buffer().path().is_none());
        }
    }
    assert_eq!(state.editor_buffer().path(), Some(&path));
    assert_eq!(runtime.index_gen, 1, "second query must reuse the index");
    runtime.shutdown();
    fs::remove_dir_all(state.workspace_root).unwrap();
}

#[test]
fn review_jump_keys_follow_the_same_commit_across_files_and_hunks() {
    use nit_core::{UiSelection, UiSelectionPane};
    let mut state = state_for_test();
    let mut syntax = SyntaxRuntime::new(state.settings.highlight.clone());
    let review = &mut state.change_review;
    review.commits.push(nit_core::state::ReviewCommit {
        id: "sha".into(),
        subject: "a change".into(),
        author: "a".into(),
        date: "today".into(),
    });
    review.preview_commit = Some("sha".into());
    review.preview_files = [(0, "a.rs".into()), (5, "b.rs".into())].into();
    review.preview = (0..10)
        .map(|n| {
            if matches!(n, 0 | 3 | 6) {
                "@@ -1 +1 @@".into()
            } else {
                n.to_string()
            }
        })
        .collect();
    state.ui_selection = Some(UiSelection {
        pane: UiSelectionPane::ChangesPatch,
        start_line: 0,
        start_col: 0,
        end_line: 0,
        end_col: 1,
    });
    for (c, row) in [(']', 3), ('.', 6), (',', 0), (']', 3), ('[', 0)] {
        assert!(handle_change_review_key(
            KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE),
            &mut state,
            &mut syntax,
            Rect::new(0, 0, 80, 26)
        ));
        assert_eq!(state.change_review.scroll, row);
        assert_eq!(state.change_review.selected, 0);
        assert!(state.ui_selection.is_none());
    }
}

#[test]
fn vitals_only_latch_panic_hook_errors_and_ignore_soft_cancels() {
    use crate::vitals::LabCriticality;
    let state = state_for_test();
    let mut vitals = VitalsState::default();
    let now = Instant::now();
    let dt = Duration::from_millis(250);
    for line in [
        "INFO nit: opened panic.rs",
        "INFO nit: ERROR source: BACKTRACE: 42",
        "WARN nit: RUST_BACKTRACE=1",
    ] {
        record_log_line_vitals(&mut vitals, now, line);
    }
    for message in [
        nit_core::OPERATOR_CANCEL_TURN_MESSAGE,
        "Cancelled (MCP stop)",
        "Cancelled (MCP reconnect)",
    ] {
        record_agent_bus_vitals(
            &mut vitals,
            &AgentBusEvent::TurnFailed {
                agent_id: "agent".into(),
                mission_id: None,
                thread_id: None,
                token_count: None,
                message: message.into(),
            },
        );
    }
    assert_eq!(
        sample_agent_vitals(&state, &mut vitals, now, dt).criticality,
        LabCriticality::Idle
    );
    record_log_line_vitals(&mut vitals, now, "ERROR nit: failed to open panic.rs");
    assert_eq!(
        sample_agent_vitals(&state, &mut vitals, now, dt).criticality,
        LabCriticality::Warn
    );
    record_log_line_vitals(
        &mut vitals,
        now,
        "2026-12-25T12:00:00Z ERROR nit::logging: PANIC: thread panicked",
    );
    let snap = sample_agent_vitals(&state, &mut vitals, now, dt);
    assert_eq!(snap.criticality, LabCriticality::Crit);
    assert_eq!(snap.reason, "Panic");
    assert_eq!(
        sample_agent_vitals(&state, &mut vitals, now + Duration::from_secs(61), dt).criticality,
        LabCriticality::Idle
    );
}

#[test]
fn live_tree_follows_external_changes_while_chat_keeps_focus() {
    let mut state = state_for_test_in_workspace("live-tree");
    state.center_tab = Some(nit_core::StationCenterTab::Chat);
    let mut runner = FileTreeRunner::spawn();
    let mut vitals = VitalsState::default();
    let root = state.workspace_root.clone();
    let folder = root.join("folder");
    let selected = root.join("selected");
    let hidden = root.join(".nit");
    fs::create_dir(&hidden).unwrap();
    let mut wait = |state: &mut AppState, names: &[&str]| {
        let deadline = Instant::now() + Duration::from_secs(5);
        let expected: Vec<_> = names.iter().map(|name| root.join(name)).collect();
        loop {
            file_tree_tick(state, &runner);
            drain_tree_events(state, &runner, &mut vitals);
            let paths: Vec<_> = state
                .file_tree
                .rows
                .iter()
                .filter(|row| row.kind != nit_core::FileTreeKind::Root)
                .map(|row| &row.path)
                .collect();
            if state.file_tree.loading_dirs.is_empty() && paths.iter().copied().eq(&expected) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "expected {names:?}, found {paths:?}"
            );
            std::thread::sleep(Duration::from_millis(15));
        }
    };
    wait(&mut state, &[]);
    assert!(state.file_tree.has_hidden);
    fs::write(&selected, "").unwrap();
    wait(&mut state, &["selected"]);
    fs::create_dir(&folder).unwrap();
    wait(&mut state, &["folder", "selected"]);
    assert_eq!(file_tree::selected_path(&state), selected);
    state.file_tree.expanded_dirs.insert(folder.clone());
    state.file_tree.listings_scheduled = false;
    wait(&mut state, &["folder", "selected"]);
    fs::write(folder.join("child"), "").unwrap();
    wait(&mut state, &["folder", "folder/child", "selected"]);
    fs::rename(&folder, root.join("moved")).unwrap();
    wait(&mut state, &["moved", "selected"]);
    assert_eq!(file_tree::selected_path(&state), selected);
    assert!(!state.file_tree.cache.contains_key(&folder));
    assert!(state.file_tree.expanded_dirs.is_empty());
    fs::remove_file(&selected).unwrap();
    wait(&mut state, &["moved"]);
    assert_eq!(file_tree::selected_path(&state), root.join("moved"));
    runner.shutdown();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn tree_recovers_a_missing_root_and_reopens_a_folder_between_ticks() {
    let temp = tempfile::tempdir().unwrap();
    let mut state = state_for_test();
    state.file_tree.root = temp.path().join("workspace");
    state.file_tree.open = true;
    state.file_tree.show_ignored = true;
    let folder = state.file_tree.root.join("folder");
    let child = folder.join("child");
    let mut runner = FileTreeRunner::spawn();
    let mut vitals = VitalsState::default();
    let mut wait = |state: &mut AppState| {
        file_tree_tick(state, &runner);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !drain_tree_events(state, &runner, &mut vitals) {
            assert!(
                Instant::now() < deadline,
                "no listing for {:?}",
                state.file_tree.loading_dirs
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    wait(&mut state);
    assert!(state
        .status
        .as_deref()
        .unwrap()
        .starts_with("NITTree: Failed to read"));
    fs::create_dir_all(&folder).unwrap();
    fs::write(&child, "").unwrap();
    wait(&mut state);
    assert!(state.status.is_none());
    assert_eq!(file_tree::selected_path(&state), folder);

    let mut syntax = SyntaxRuntime::new(state.settings.highlight.clone());
    let mut enter = |state: &mut AppState| {
        assert!(handle_file_tree_key(
            &KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            state,
            &mut syntax,
            ratatui::layout::Rect::new(0, 0, 32, 20)
        ));
    };
    enter(&mut state);
    wait(&mut state);
    assert_eq!(state.file_tree.rows[2].path, child);
    enter(&mut state);
    assert_eq!(state.file_tree.rows.len(), 2);
    enter(&mut state);
    wait(&mut state);
    assert_eq!(state.file_tree.rows[2].path, child);
    assert!(state.file_tree.loading_dirs.is_empty());
    runner.shutdown();
}

#[test]
fn empty_agent_ops_buttons_work_at_both_tab_heights_and_ignore_blank_space() {
    for width in [164, 292] {
        for (tab, label) in [
            (AgentOpsTab::Missions, "New mission"),
            (AgentOpsTab::Dag, "Agent Chat"),
            (AgentOpsTab::Evidence, "Saved runs"),
            (AgentOpsTab::Alerts, "Diagnostics"),
        ] {
            let (_dir, mut state) = isolated_test_state();
            state.focus = PaneId::JobOutput;
            state.agents.dock_tab = tab;
            let screen = ratatui::layout::Rect::new(0, 0, width, 60);
            let body = job_output_text_area(layout::split(screen).job);
            state.agents.ops_viewport_height = body.height as usize;
            let lines = agent_ops_view::current_lines_for_width(&state, body.width.into());
            let (row, col) = lines
                .iter()
                .enumerate()
                .rev()
                .find_map(|(y, line)| line.find(label).map(|i| (y, line[..i].chars().count())))
                .unwrap();
            let click = |state: &mut AppState, y: u16| {
                handle_mouse_down(
                    MouseEvent {
                        kind: MouseEventKind::Down(crossterm::event::MouseButton::Left),
                        column: body.x + col as u16,
                        row: y,
                        modifiers: KeyModifiers::NONE,
                    },
                    screen,
                    state,
                    &mut InputState::new(),
                    &mut None,
                    &Theme::default(),
                )
            };
            click(&mut state, body.bottom() - 1);
            assert!(state.agents.missions.is_empty());
            assert_eq!(state.agents.dock_tab, tab);
            assert!(!state.agents.global_archive_open);
            assert!(click(&mut state, body.y + row as u16));
            match tab {
                AgentOpsTab::Missions => assert_eq!(state.agents.missions.len(), 1),
                AgentOpsTab::Dag => assert_eq!(state.focus, PaneId::Notes),
                AgentOpsTab::Evidence => assert!(state.agents.global_archive_open),
                AgentOpsTab::Alerts => assert_eq!(state.agents.dock_tab, AgentOpsTab::Diagnostics),
                _ => unreachable!(),
            }
        }
    }
}

#[test]
fn scratchpad_soft_wrap_hit_tracks_source_after_resize() {
    let mut state = state_for_test();
    state.focus = PaneId::JobOutput;
    state.agents.dock_tab = AgentOpsTab::Scratchpad;
    state.mode = Mode::Insert;
    let text =
        "- [ ] Follow up on the highlighted Unicode 界 title and verify the next line. ".repeat(3);
    *state.notes_buffer_mut() = nit_core::Buffer::from_str("notes", &text, None);
    for width in [160, 292, 195] {
        let screen = ratatui::layout::Rect::new(0, 0, width, 60);
        let body = job_output_text_area(layout::split(screen).job);
        let notes = state.notes_buffer_mut();
        notes.resize_editor_viewport(body.height.into(), usize::from(body.width) - 7, 4, true);
        let second = notes.wrapped_rows(0, &text).nth(1).unwrap().start_char();
        let click = MouseEvent {
            kind: MouseEventKind::Down(crossterm::event::MouseButton::Left),
            column: body.x + 7,
            row: body.y + 1,
            modifiers: KeyModifiers::NONE,
        };
        assert!(handle_mouse_down(
            click,
            screen,
            &mut state,
            &mut InputState::new(),
            &mut None,
            &Theme::default()
        ));
        assert_eq!(state.notes_buffer().cursor.col, second);
        assert_eq!(state.notes_buffer().lines_len(), 1);
    }
}

#[test]
fn discard_requires_a_plain_or_shifted_press() {
    let mut state = state_for_test();
    let mut input = InputState::new();
    for prompt in [Prompt::ConfirmQuit, Prompt::ConfirmCloseBuffer] {
        state.prompt = Some(prompt);
        let mut key = KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL);
        assert!(map_key_to_action(key, &state, &mut input).is_none());
        key.modifiers = KeyModifiers::NONE;
        for kind in [KeyEventKind::Release, KeyEventKind::Repeat] {
            key.kind = kind;
            assert!(map_key_to_action(key, &state, &mut input).is_none());
        }
        let yes = KeyEvent::new(KeyCode::Char('Y'), KeyModifiers::SHIFT);
        assert!(matches!(
            map_key_to_action(yes, &state, &mut input),
            Some(Action::ConfirmQuitYes | Action::ConfirmCloseBufferYes)
        ));
    }
}
