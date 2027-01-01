//! Mouse / drag / wheel tests across agent_console, chat thread, and
//! user-bubble selection. Coordinates through map_agent_console_mouse.

use super::*;

#[test]
fn modal_clicks_cannot_start_a_covered_verification() {
    let mut state = state_for_test();
    state.focus = PaneId::Editor;
    state.verification.enabled = true;
    let screen = Rect::new(0, 0, 80, 20);
    let gate = layout::split_for_state(screen, &state).gate;
    let click = MouseEvent {
        kind: MouseEventKind::Down(crossterm::event::MouseButton::Left),
        column: gate.x + gate.width / 2 - 2,
        row: gate.bottom() - 2,
        modifiers: KeyModifiers::NONE,
    };
    let point = (click.column, click.row).into();
    assert!(crate::widgets::multiway_popup::preferred_size(screen).contains(point));
    assert!(
        crate::widgets::substrate_overlay::preferred_size(screen, state.substrate_overlay_tab)
            .contains(point)
    );
    let mut input = InputState::new();
    let theme = Theme::default();
    for (substrate, multiway) in [(true, false), (false, true), (false, false)] {
        state.show_substrate_overlay = substrate;
        state.agents.show_multiway_popup = multiway;
        assert!(handle_mouse_down(
            click, screen, &mut state, &mut input, &mut None, &theme
        ));
        // The same cell must actually trigger Verify once both overlays close.
        assert_eq!(state.verification.requested, !substrate && !multiway);
        if substrate || multiway {
            assert_eq!(state.focus, PaneId::Editor);
        }
    }
}

#[test]
fn wheel_over_verification_scrolls_only_the_topmost_modal() {
    let mut state = state_for_test();
    state.verification.expanded = true;
    state.verification.max_scroll = 20;
    state.substrate_overlay_last_max_scroll = 20;
    let screen = Rect::new(0, 0, 80, 20);
    let gate = layout::split_for_state(screen, &state).gate;
    let wheel = MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: gate.x + 3,
        row: gate.y + 2,
        modifiers: KeyModifiers::NONE,
    };
    let theme = Theme::default();
    let mut fuzzy = FuzzySearchRuntime::new(&theme, state.settings.highlight.clone());
    let mut input = InputState::new();
    let mut scroll = |state: &mut AppState| {
        assert!(handle_mouse_event(
            wheel, screen, state, &mut fuzzy, &mut input, &mut None, &theme
        ));
    };
    state.show_substrate_overlay = true;
    state.agents.show_multiway_popup = true;
    scroll(&mut state);
    assert!(state.agents.multiway_popup_scroll > 0);
    assert_eq!(state.substrate_overlay_scroll, 0);
    assert_eq!(state.verification.scroll, 0);

    state.agents.show_multiway_popup = false;
    scroll(&mut state);
    assert!(state.substrate_overlay_scroll > 0);
    assert_eq!(state.verification.scroll, 0);

    state.show_substrate_overlay = false;
    scroll(&mut state);
    assert!(state.verification.scroll > 0);
}

#[test]
fn file_tree_mouse_selects_visible_rows_without_moving_the_source_buffer() {
    let mut state = state_for_test_in_workspace("tree-pointer");
    let text = (0..80).map(|i| format!("line {i}\n")).collect::<String>();
    *state.editor_buffer_mut() = nit_core::Buffer::from_str("source", &text, None);
    state.editor_buffer_mut().set_viewport_size(12, 50);
    state.file_tree.open = true;
    state.file_tree.rows = (0..40)
        .map(|i| nit_core::FileTreeRow {
            text: format!("file-{i}"),
            path: state.workspace_root.join(format!("file-{i}")),
            kind: nit_core::FileTreeKind::File,
            depth: 0,
        })
        .collect();
    state.file_tree.scroll_offset = 9;
    let screen = Rect::new(0, 0, 150, 24);
    let area = layout::split(screen).editor;
    let mut input = InputState::new();
    let theme = Theme::default();
    let mut fuzzy = FuzzySearchRuntime::new(&theme, state.settings.highlight.clone());
    let mut clipboard = None;
    let mut mouse = MouseEvent {
        kind: MouseEventKind::Down(crossterm::event::MouseButton::Left),
        column: area.x + 12,
        row: area.y + 3,
        modifiers: KeyModifiers::NONE,
    };
    assert!(handle_mouse_event(
        mouse,
        screen,
        &mut state,
        &mut fuzzy,
        &mut input,
        &mut clipboard,
        &theme
    ));
    assert_eq!(state.file_tree.selected, 11);
    state.focus = PaneId::Notes;
    mouse.kind = MouseEventKind::ScrollDown;
    assert!(handle_mouse_event(
        mouse,
        screen,
        &mut state,
        &mut fuzzy,
        &mut input,
        &mut clipboard,
        &theme
    ));
    assert_eq!(state.file_tree.scroll_offset, 10);
    assert_eq!(state.file_tree.selected, 11);
    assert_eq!(state.focus, PaneId::Notes);
    mouse.kind = MouseEventKind::Down(crossterm::event::MouseButton::Left);
    mouse.column = area.right() - 1;
    assert!(handle_mouse_down(
        mouse,
        screen,
        &mut state,
        &mut input,
        &mut clipboard,
        &theme
    ));
    assert_eq!(state.file_tree.selected, 11);
    assert_eq!(state.focus, PaneId::Notes);
    assert_eq!(state.editor_buffer().cursor.line, 0);
    assert_eq!(state.editor_buffer().cursor.col, 0);
    assert_eq!(state.editor_buffer().viewport.offset_line, 0);
    state.focus_file_tree();
    let mut syntax = SyntaxRuntime::new(state.settings.highlight.clone());
    let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
    assert!(handle_file_tree_key(&enter, &mut state, &mut syntax, area));
    assert!(state.file_tree.open);
    assert!(state.status.as_deref().unwrap().contains("Open failed"));
    fs::remove_dir_all(state.workspace_root).unwrap();
}

#[test]
fn file_tree_wheel_pins_selection_only_at_the_viewport_edges() {
    let mut state = state_for_test();
    state.file_tree.rows = (0..10)
        .map(|i| nit_core::FileTreeRow {
            text: format!("file-{i}"),
            path: format!("file-{i}").into(),
            kind: nit_core::FileTreeKind::File,
            depth: 0,
        })
        .collect();
    state.file_tree.selected = 2;
    let area = Rect::new(0, 0, 20, 6);
    let rows = file_tree_view::rows_area(area, &state);
    for (delta, offset, selected) in [
        (-1, 0, 2),
        (1, 1, 2),
        (2, 3, 3),
        (9, 6, 6),
        (1, 6, 6),
        (-1, 5, 6),
        (-9, 0, 3),
    ] {
        let tree = &mut state.file_tree;
        scroll_tree_rows(
            &mut tree.scroll_offset,
            &mut tree.selected,
            tree.rows.len(),
            rows.height,
            delta,
        );
        adjust_file_tree_scroll(&mut state, area);
        assert_eq!(state.file_tree.scroll_offset, offset);
        assert_eq!(state.file_tree.selected, selected);
    }
    adjust_file_tree_scroll(&mut state, Rect::new(0, 0, 20, 4));
    assert_eq!(state.file_tree.scroll_offset, 2);
    adjust_file_tree_scroll(&mut state, Rect::new(0, 0, 20, 12));
    assert_eq!(state.file_tree.scroll_offset, 0);
    assert_eq!(state.file_tree.selected, 3);
}

#[test]
fn map_agent_console_mouse_maps_chat_thread_lines() {
    let mut state = state_for_test();
    state.agents.selected_mission = None;
    state.agents.selected_agent = None;
    // In normal usage the roster provides a selected agent context; include a lane so the
    // thread renders in single-agent mode (no repeating badge) and preserves content width.
    state.agents.agents.push(nit_core::AgentLane {
        id: "planner".into(),
        role: "Planner".into(),
        lane: "Lane A".into(),
        kind: nit_core::AgentLaneKind::Mock,
        status: nit_core::AgentStatus::Idle,
        heartbeat_age_secs: 0,
        queue_len: 0,
        current_mission: None,
        shadow: false,
        last_message: "idle".into(),
    });
    state.agents.messages.push(AgentMessage {
        at: "10:00:00".into(),
        channel: AgentChannel::Agent,
        agent_id: Some("planner".into()),
        mission_id: None,
        text: "hello world".into(),
        prompt_msg_idx: None,
        turn: None,
        kind: None,
    });
    let screen = ratatui::layout::Rect {
        x: 0,
        y: 0,
        width: 160,
        height: 48,
    };
    let layout = layout::split(screen);
    let text_area = agent_console_view::thread_text_area(layout.notes, &state)
        .expect("thread area should be available");
    let mouse = MouseEvent {
        kind: MouseEventKind::Down(crossterm::event::MouseButton::Left),
        column: text_area.x,
        row: text_area.y,
        modifiers: KeyModifiers::NONE,
    };

    let (line_idx, col, lines) = map_agent_console_mouse(mouse, screen, &state, false)
        .expect("mouse should map into chat thread");
    assert_eq!(line_idx, 0);
    assert_eq!(col, 0);
    let flattened = lines.concat();
    assert!(flattened.contains("[Planner]"));
    assert!(flattened.contains("done (see ARTIFACTS)"));
}

#[test]
fn clicking_agent_console_artifact_row_opens_matching_artifact_popup() {
    let mut state = state_for_test();
    state.agents.selected_agent = Some("planner".into());
    state.agents.agents.push(nit_core::AgentLane {
        id: "planner".into(),
        role: "Planner".into(),
        lane: "Lane A".into(),
        kind: nit_core::AgentLaneKind::Mock,
        status: nit_core::AgentStatus::Idle,
        heartbeat_age_secs: 0,
        queue_len: 0,
        current_mission: None,
        shadow: false,
        last_message: "idle".into(),
    });
    state.agents.messages.push(AgentMessage {
        at: "10:00:00".into(),
        channel: AgentChannel::Agent,
        agent_id: Some("planner".into()),
        mission_id: None,
        text: "hello world".into(),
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
        width: 160,
        height: 48,
    };
    let layout = layout::split(screen);
    let text_area = agent_console_view::thread_text_area(layout.notes, &state)
        .expect("thread area should be available");
    let lines = agent_console_view::thread_lines_for_selection(&state, text_area.width as usize);
    let line_idx = lines
        .iter()
        .position(|line| line.contains("ARTIFACTS"))
        .expect("artifact row");
    let click = MouseEvent {
        kind: MouseEventKind::Down(crossterm::event::MouseButton::Left),
        column: text_area
            .x
            .saturating_add(text_area.width.saturating_sub(1)),
        row: text_area.y.saturating_add(line_idx as u16),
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
    assert!(state.agents.artifacts_popup_open);
    assert!(matches!(
        agent_ops_view::artifacts_popup_ref(&state, &SwarmRuntime::default(), 120),
        Some(agent_ops_view::ArtifactsPopupRef::Message { idx: 0 })
    ));
}

#[test]
fn clicking_outside_artifacts_popup_closes_it() {
    let mut state = state_for_test();
    state.agents.artifacts_popup_open = true;
    state.ui_selection = Some(UiSelection {
        pane: UiSelectionPane::ArtifactsPopup,
        start_line: 0,
        start_col: 0,
        end_line: 0,
        end_col: 0,
    });

    let mut input_state = InputState::new();
    input_state.mouse_select_anchor = Some(MouseSelectAnchor {
        target: MouseSelectTarget::Ui(UiSelectionPane::ArtifactsPopup),
        line: 0,
        col: 0,
    });
    let mut clipboard = None;
    let theme = Theme::default();
    let screen = ratatui::layout::Rect {
        x: 0,
        y: 0,
        width: 160,
        height: 48,
    };
    let area = dynamic_popup_rect(screen, artifacts_popup::preferred_size(screen));
    let click = MouseEvent {
        kind: MouseEventKind::Down(crossterm::event::MouseButton::Left),
        column: if area.x > 0 {
            area.x - 1
        } else {
            area.x.saturating_add(area.width)
        },
        row: area.y,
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
    assert!(!state.agents.artifacts_popup_open);
    assert_eq!(state.agents.artifacts_popup_scroll, 0);
    assert!(state.ui_selection.is_none());
    assert!(input_state.mouse_select_anchor.is_none());
}

#[test]
fn click_in_chat_input_box_moves_chat_cursor() {
    let mut state = state_for_test();
    state.agents.chat_input = "hello\nworld".into();
    state.agents.chat_input_cursor = 0;
    let mut input_state = InputState::new();
    let mut clipboard = None;
    let theme = Theme::default();
    let screen = ratatui::layout::Rect {
        x: 0,
        y: 0,
        width: 220,
        height: 42,
    };
    let layout = layout::split(screen);
    let input_area = agent_console_view::chat_input_text_area(layout.notes, &state)
        .expect("chat input area should be available");
    let down = MouseEvent {
        kind: MouseEventKind::Down(crossterm::event::MouseButton::Left),
        column: input_area.x.saturating_add(2),
        row: input_area.y.saturating_add(1),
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
    assert_eq!(state.focus, PaneId::Notes);
    assert_eq!(state.agents.chat_input_cursor, 8);
}

#[test]
fn click_in_chat_header_does_not_start_thread_selection() {
    let mut state = state_for_test();
    state.agents.selected_mission = None;
    state.agents.selected_agent = None;
    state.agents.messages.push(AgentMessage {
        at: "10:00:00".into(),
        channel: AgentChannel::Agent,
        agent_id: Some("planner".into()),
        mission_id: None,
        text: "select me".into(),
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
        width: 140,
        height: 42,
    };
    let layout = layout::split(screen);
    let context_click = MouseEvent {
        kind: MouseEventKind::Down(crossterm::event::MouseButton::Left),
        column: layout.notes.x.saturating_add(3),
        row: layout.notes.y.saturating_add(1),
        modifiers: KeyModifiers::NONE,
    };
    assert!(handle_mouse_down(
        context_click,
        screen,
        &mut state,
        &mut input_state,
        &mut clipboard,
        &theme
    ));
    assert_eq!(state.focus, PaneId::Notes);
    assert!(state.ui_selection.is_none());
}

#[test]
fn clicking_swarm_clone_artifact_row_opens_matching_task_card() {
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
    state.agents.selected_mission = Some(mission_id.clone());
    state.agents.console_scroll = 0;
    if let Some(mission_idx) = state
        .agents
        .missions
        .iter()
        .position(|mission| mission.id == mission_id)
    {
        state.agents.mission_selected = mission_idx;
    }

    let mut input_state = InputState::new();
    let mut clipboard = None;
    let theme = Theme::default();
    let screen = ratatui::layout::Rect {
        x: 0,
        y: 0,
        width: 160,
        height: 48,
    };
    let layout = layout::split(screen);
    let text_area = agent_console_view::thread_text_area(layout.notes, &state)
        .expect("thread area should be available");
    let width = text_area.width as usize;
    let lines = agent_console_view::thread_lines_for_selection_with_swarm(&state, &swarm, width);
    let line_idx = lines
        .iter()
        .enumerate()
        .find_map(|(idx, _)| {
            let message_idx = agent_console_view::artifact_message_index_for_line_with_swarm(
                &state,
                Some(&swarm),
                width,
                idx,
            )?;
            (state.agents.messages[message_idx].agent_id.as_deref() == Some(clone_id.as_str()))
                .then_some(idx)
        })
        .expect("clone artifact row");
    let click = MouseEvent {
        kind: MouseEventKind::Down(crossterm::event::MouseButton::Left),
        column: text_area.x.saturating_add(4),
        row: text_area.y.saturating_add(line_idx as u16),
        modifiers: KeyModifiers::NONE,
    };

    assert!(handle_mouse_down_with_swarm(
        &swarm,
        click,
        screen,
        &mut SyntaxRuntime::new(state.settings.highlight.clone()),
        &mut state,
        &mut input_state,
        &mut clipboard,
        &theme
    ));
    assert!(state.agents.artifacts_popup_open);
    assert!(matches!(
        agent_ops_view::artifacts_popup_ref(&state, &swarm, 120),
        Some(agent_ops_view::ArtifactsPopupRef::SwarmTask {
            mission_id: ref mid,
            ref task_id,
        }) if mid == &mission_id && task_id == "t1"
    ));
}

#[test]
fn mouse_wheel_in_chat_input_scrolls_input_not_thread() {
    let mut state = state_for_test();
    state.focus = PaneId::Notes;
    state.agents.chat_input = (0..40).map(|i| format!("line-{i}\n")).collect();
    state.agents.chat_input_cursor = 0;
    state.agents.chat_input_scroll = 0;
    state.agents.console_scroll = 6;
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
    let input_area = agent_console_view::chat_input_text_area(layout.notes, &state)
        .expect("chat input area should be available");
    let wheel = MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: input_area.x.saturating_add(1),
        row: input_area.y.saturating_add(1),
        modifiers: KeyModifiers::NONE,
    };
    assert!(handle_mouse_event(
        wheel,
        screen,
        &mut state,
        &mut fuzzy_runtime,
        &mut input_state,
        &mut clipboard,
        &theme
    ));
    assert!(state.agents.chat_input_scroll > 0);
    assert_eq!(state.agents.console_scroll, 6);
}

#[test]
fn mouse_wheel_in_chat_thread_clamps_at_bottom_without_wrap() {
    let mut state = state_for_test();
    state.focus = PaneId::Notes;
    state.agents.selected_mission = None;
    state.agents.selected_agent = None;
    state.agents.missions.clear();
    state.agents.console_scroll = 0;
    state.agents.messages.clear();
    for i in 0..120 {
        state.agents.messages.push(AgentMessage {
            at: format!("10:00:{:02}", i % 60),
            channel: AgentChannel::Agent,
            agent_id: Some("planner".into()),
            mission_id: None,
            text: format!("message-{i}"),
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
        width: 120,
        height: 36,
    };
    let layout = layout::split(screen);
    let thread_area = agent_console_view::thread_text_area(layout.notes, &state)
        .expect("chat thread area should be available");
    let lines = agent_console_view::thread_lines_for_selection(&state, thread_area.width as usize);
    let max_scroll = lines.len().saturating_sub(thread_area.height as usize);
    let wheel_down = MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: thread_area.x.saturating_add(1),
        row: thread_area.y.saturating_add(1),
        modifiers: KeyModifiers::NONE,
    };

    for _ in 0..(max_scroll + 50) {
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
    assert_eq!(state.agents.console_scroll, max_scroll);

    assert!(handle_mouse_event(
        wheel_down,
        screen,
        &mut state,
        &mut fuzzy_runtime,
        &mut input_state,
        &mut clipboard,
        &theme
    ));
    assert_eq!(state.agents.console_scroll, max_scroll);
}

#[test]
fn user_bubble_selection_can_span_multiple_messages() {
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
        text: "alpha prompt".into(),
        prompt_msg_idx: None,
        turn: None,
        kind: None,
    });
    state.agents.messages.push(AgentMessage {
        at: "10:00:01".into(),
        channel: AgentChannel::Agent,
        agent_id: None,
        mission_id: None,
        text: "omega prompt".into(),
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
            line.find("alpha")
                .map(|byte| (idx, line[..byte].chars().count()))
        })
        .expect("alpha row");
    let (end_row, end_col) = lines
        .iter()
        .enumerate()
        .find_map(|(idx, line)| {
            line.find("omega")
                .map(|byte| (idx, line[..byte].chars().count() + "omega".chars().count()))
        })
        .expect("omega row");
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
    assert!(yank.contains("alpha"));
    assert!(yank.contains("omega"));
}

#[test]
fn agent_console_mouse_drag_copies_selected_chat_text() {
    let mut state = state_for_test();
    state.agents.messages.push(AgentMessage {
        at: "10:00:00".into(),
        channel: AgentChannel::Agent,
        agent_id: Some("planner".into()),
        mission_id: None,
        text: "selection copy works".into(),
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
        width: 160,
        height: 48,
    };
    let layout = layout::split(screen);
    let text_area = agent_console_view::thread_text_area(layout.notes, &state)
        .expect("thread area should be available");
    let down = MouseEvent {
        kind: MouseEventKind::Down(crossterm::event::MouseButton::Left),
        column: text_area.x,
        // Agent messages are rendered as a combined callout row.
        row: text_area.y,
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
    let drag = MouseEvent {
        kind: MouseEventKind::Drag(crossterm::event::MouseButton::Left),
        column: text_area.x.saturating_add(24),
        row: text_area.y.saturating_add(1),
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
    assert_eq!(state.focus, PaneId::Notes);
    assert!(matches!(
        state.ui_selection.map(|s| s.pane),
        Some(UiSelectionPane::AgentConsole)
    ));
    assert!(state
        .yank
        .as_deref()
        .unwrap_or_default()
        .contains("done (see ARTIFACTS)"));
}

#[test]
fn station_tree_click_opens_source_and_keeps_the_chat_draft() {
    use nit_core::{FileTreeKind, FileTreeRow, StationCenterTab};
    let mut state = state_for_test_in_workspace("station-tree-open");
    let root = state.workspace_root.clone();
    let filename = root.join("audit.rs");
    fs::write(&filename, "fn main() {}\n").unwrap();
    state.center_tab = Some(StationCenterTab::Chat);
    state.select_station_center(StationCenterTab::Chat);
    state.file_tree.open = true;
    state.agents.chat_input = "Read the return value.".into();
    state.file_tree.rows = vec![FileTreeRow {
        text: "audit.rs".into(),
        path: filename.clone(),
        kind: FileTreeKind::File,
        depth: 0,
    }];
    let screen = Rect::new(0, 0, 140, 42);
    let tree = layout::split_for_state(screen, &state).tree;
    let theme = Theme::default();
    let mut fuzzy = FuzzySearchRuntime::new(&theme, state.settings.highlight.clone());
    let mut input = InputState::new();
    let mut clipboard = None;
    let point = MouseEvent {
        kind: MouseEventKind::Down(crossterm::event::MouseButton::Left),
        column: tree.x + 4,
        row: tree.y + 1,
        modifiers: KeyModifiers::NONE,
    };
    assert!(handle_mouse_event(
        point,
        screen,
        &mut state,
        &mut fuzzy,
        &mut input,
        &mut clipboard,
        &theme
    ));
    assert_eq!(state.focus, PaneId::Editor);
    assert_eq!(state.station_center_tab(), StationCenterTab::Editor);
    assert_eq!(state.editor_buffer().path(), Some(&filename));
    assert!(state.file_tree.open);
    let areas = layout::split_for_state(screen, &state);
    assert!(areas.notes.is_empty());
    assert_eq!(areas.tree, tree);
    let choose_chat = MouseEvent {
        column: areas.center_tabs.x + 3,
        row: areas.center_tabs.y,
        ..point
    };
    assert!(handle_mouse_event(
        choose_chat,
        screen,
        &mut state,
        &mut fuzzy,
        &mut input,
        &mut clipboard,
        &theme
    ));
    assert_eq!(state.focus, PaneId::Notes);
    assert_eq!(state.station_center_tab(), StationCenterTab::Chat);
    assert_eq!(state.agents.chat_input, "Read the return value.");
    assert_eq!(state.editor_buffer().path(), Some(&filename));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn station_artifacts_button_pins_original_reply_after_scrolling_and_new_completions() {
    use ratatui::{backend::TestBackend, Terminal};
    let mut state = state_for_test();
    state.center_tab = Some(nit_core::StationCenterTab::Chat);
    state.select_station_center(nit_core::StationCenterTab::Chat);
    state.agents.selected_mission = Some("mission".into());
    let add_reply = |state: &mut AppState, agent: &str, text: String| {
        state.agents.messages.push(AgentMessage {
            at: "12:00:00".into(),
            channel: AgentChannel::Agent,
            agent_id: Some(agent.into()),
            mission_id: Some("mission".into()),
            text,
            prompt_msg_idx: None,
            turn: None,
            kind: Some("turn-completed".into()),
        });
    };
    for i in 0..48 {
        add_reply(
            &mut state,
            if i % 3 == 0 { "claude" } else { "codex" },
            format!(
                "Original response number {i}.{}",
                "\nAnother line".repeat(i % 4)
            ),
        );
    }
    state.agents.console_scroll = 5;
    let screen = Rect::new(0, 0, 160, 48);
    let area = layout::split_for_state(screen, &state).notes;
    let theme = Theme::default();
    let swarm = SwarmRuntime::default();
    let mut terminal = Terminal::new(TestBackend::new(screen.width, screen.height)).unwrap();
    terminal
        .draw(|frame| {
            agent_console_view::render(frame, area, &mut state, &swarm, &theme);
        })
        .unwrap();
    let buf = terminal.backend().buffer();
    let mut candidates = Vec::new();
    for y in area.y..area.bottom() {
        let row: String = (area.x..area.right())
            .map(|x| buf.get(x, y).symbol())
            .collect();
        if let Some(offset) = row.to_ascii_lowercase().find("artifacts") {
            let x = area.x + unicode_width::UnicodeWidthStr::width(&row[..offset]) as u16;
            // Identify the reply by its rendered body, independently of
            // the hit map and of the variable number of rows it occupies.
            if y + 1 < area.bottom() {
                let body: String = (area.x..area.right())
                    .map(|x| buf.get(x, y + 1).symbol())
                    .collect();
                if let Some((_, suffix)) = body.split_once("Original response number ") {
                    let idx = suffix.split_once('.').unwrap().0.parse::<usize>().unwrap();
                    candidates.push((x, y, idx));
                }
            }
        }
    }
    assert!(state.agents.console_scroll > 0);
    let (x, y, idx) = *candidates
        .iter()
        .find(|(_, _, idx)| *idx % 3 != 0)
        .expect("visible codex reply");
    let click = |x, y, state: &mut AppState| {
        handle_mouse_down(
            MouseEvent {
                kind: MouseEventKind::Down(crossterm::event::MouseButton::Left),
                column: x,
                row: y,
                modifiers: KeyModifiers::NONE,
            },
            screen,
            state,
            &mut InputState::new(),
            &mut None,
            &theme,
        )
    };
    assert!(click(area.x + 4, y, &mut state));
    assert!(!state.agents.artifacts_popup_open);
    assert!(click(x, y, &mut state));
    add_reply(&mut state, "codex", "Arrived after the click".into());
    assert_eq!(state.agents.artifacts_popup_reply_idx, Some(idx));
    assert_eq!(
        agent_ops_view::selected_artifact_agent_id(&state, &swarm, 80).as_deref(),
        Some("codex")
    );
    let body = artifacts_popup::build_lines(&state, &swarm, &theme, 80)
        .into_iter()
        .map(|line| line.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        body.contains(&format!("Original response number {idx}.")),
        "{body}"
    );
    assert!(!body.contains("Arrived after the click"));
    close_artifacts_popup(&mut state);
    assert!(state.agents.artifacts_popup_reply_idx.is_none());
}

#[test]
fn tree_fuzzy_click_uses_the_scrolled_row_and_skips_the_query_line() {
    let mut state = state_for_test_in_workspace("tree-mouse");
    state.focus_file_tree();
    state
        .fuzzy_search
        .open(SearchMode::Files, state.workspace_root.clone());
    state.fuzzy_search.in_tree = true;
    let screen = Rect::new(0, 0, 180, 52);
    let area = file_tree_view::search_rows(layout::split_for_state(screen, &state).tree);
    assert!(area.height > 2);
    let path = state.workspace_root.join("chosen.rs");
    fs::write(&path, "fn selected() {}").unwrap();
    for n in 0..80 {
        state
            .fuzzy_search
            .file_results
            .push(nit_core::SearchResultFile {
                rel_path: n.to_string(),
                abs_path: if n == 8 {
                    path.clone()
                } else {
                    state.workspace_root.join("other")
                },
                score: 0,
                matched_indices: vec![],
            });
    }
    state.fuzzy_search.scroll_offset = 6;
    state.fuzzy_search.selected = 9;
    let theme = Theme::default();
    let mut runtime = FuzzySearchRuntime::new(&theme, state.settings.highlight.clone());
    let wheel = MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: area.right(),
        row: area.y,
        modifiers: KeyModifiers::NONE,
    };
    assert!(handle_mouse_event(
        wheel,
        screen,
        &mut state,
        &mut runtime,
        &mut InputState::new(),
        &mut None,
        &theme,
    ));
    assert_eq!(state.fuzzy_search.scroll_offset, 7);
    assert_eq!(state.fuzzy_search.selected, 9);
    assert_eq!(state.file_tree.scroll_offset, 0);
    for (column, row, remains_open) in [
        (area.x + 2, area.y - 1, true),
        (area.right(), area.y + 1, true),
        (area.x + 2, area.y + 1, false),
    ] {
        let click = MouseEvent {
            kind: MouseEventKind::Down(crossterm::event::MouseButton::Left),
            column,
            row,
            modifiers: KeyModifiers::NONE,
        };
        assert!(handle_mouse_event(
            click,
            screen,
            &mut state,
            &mut runtime,
            &mut InputState::new(),
            &mut None,
            &theme
        ));
        assert_eq!(state.fuzzy_search.open, remains_open);
    }
    assert_eq!(state.editor_buffer().path(), Some(&path));
    runtime.shutdown();
    fs::remove_dir_all(state.workspace_root).unwrap();
}

#[test]
fn pane_wheel_reverses_immediately_and_keeps_context_in_small_splits() {
    let mut wheel = MouseEvent {
        kind: MouseEventKind::ScrollUp,
        column: 1,
        row: 1,
        modifiers: KeyModifiers::NONE,
    };
    assert_eq!(pane_scroll_delta(&wheel, 30), -1);
    wheel.kind = MouseEventKind::ScrollDown;
    assert_eq!(pane_scroll_delta(&wheel, 30), 1);
    for key in [KeyModifiers::SHIFT, KeyModifiers::CONTROL] {
        wheel.modifiers = key;
        assert_eq!(pane_scroll_delta(&wheel, 0), 1);
        assert_eq!(pane_scroll_delta(&wheel, 7), 3);
        assert_eq!(pane_scroll_delta(&wheel, 60), 10);
    }
}
