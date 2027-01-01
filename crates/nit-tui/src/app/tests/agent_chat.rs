//! Chat input event-loop tests: paste / send / cursor navigation /
//! prompt history. Each scaffolds an `AppState` via `state_for_test*` and
//! drives the agent-station event handler directly.

use super::*;

#[path = "workspace_access.rs"]
mod workspace_access;

fn select_test_recipient(
    state: &mut AppState,
) -> (
    crate::codex_runner::CodexRunner,
    std::sync::mpsc::Receiver<crate::codex_runner::CodexCommand>,
) {
    state.agents.agents.push(nit_core::AgentLane {
        id: "codex-test".into(),
        role: "chat".into(),
        lane: "Codex".into(),
        kind: nit_core::AgentLaneKind::Codex,
        status: nit_core::AgentStatus::Idle,
        heartbeat_age_secs: 0,
        queue_len: 0,
        current_mission: None,
        shadow: false,
        last_message: String::new(),
    });
    state.agents.codex_cli_available = true;
    state.agents.selected_agent = Some("codex-test".into());
    crate::codex_runner::CodexRunner::test_channel()
}

#[test]
fn agent_chat_parses_all_prefix_as_broadcast() {
    let mut state = state_for_test();
    state.agents.chat_input = "@all hello swarm".into();
    let sent = push_chat_message(&mut state);
    assert_eq!(
        sent,
        Some((AgentChannel::Broadcast, "hello swarm".to_string()))
    );
    let last = state.agents.messages.last().expect("message");
    assert!(matches!(last.channel, AgentChannel::Broadcast));
    assert_eq!(last.text, "hello swarm");
}

#[test]
fn agent_chat_does_not_treat_allies_as_broadcast() {
    let mut state = state_for_test();
    state.agents.chat_input = "@allies hello".into();
    let sent = push_chat_message(&mut state);
    assert_eq!(
        sent,
        Some((AgentChannel::Agent, "@allies hello".to_string()))
    );
    let last = state.agents.messages.last().expect("message");
    assert!(matches!(last.channel, AgentChannel::Agent));
    assert_eq!(last.text, "@allies hello");
}

#[test]
fn agent_chat_accepts_input_and_sends_on_enter() {
    let mut state = state_for_test();
    let (runner, _commands) = select_test_recipient(&mut state);
    state.focus = PaneId::Notes;
    state.agents.console_scroll = 9;
    let mut vitals = VitalsState::default();
    let mut swarm = SwarmRuntime::default();

    assert!(handle_agent_station_key(
        KeyEvent::new(KeyCode::Char('h'), KeyModifiers::NONE),
        &mut state,
        &mut vitals,
        Some(&runner),
        None,
        &mut swarm
    ));
    assert!(handle_agent_station_key(
        KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE),
        &mut state,
        &mut vitals,
        Some(&runner),
        None,
        &mut swarm
    ));
    assert_eq!(state.agents.chat_input, "hi");
    assert_eq!(state.agents.chat_input_cursor, 2);

    assert!(handle_agent_station_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        &mut vitals,
        Some(&runner),
        None,
        &mut swarm
    ));
    assert_eq!(state.agents.chat_input, "");
    assert_eq!(state.agents.chat_input_cursor, 0);
    assert_eq!(state.agents.console_scroll, CONSOLE_SCROLL_BOTTOM);
    assert_eq!(state.agents.messages.len(), 1);
    assert_eq!(state.agents.messages[0].text, "hi");
}

#[test]
fn agent_chat_left_right_moves_cursor_and_inserts_at_cursor() {
    let mut state = state_for_test();
    state.focus = PaneId::Notes;
    state.agents.chat_input = "helo".into();
    state.agents.chat_input_cursor = 4;
    let mut vitals = VitalsState::default();
    let mut swarm = SwarmRuntime::default();

    assert!(handle_agent_station_key(
        KeyEvent::new(KeyCode::Left, KeyModifiers::empty()),
        &mut state,
        &mut vitals,
        None,
        None,
        &mut swarm
    ));
    assert!(handle_agent_station_key(
        KeyEvent::new(KeyCode::Char('l'), KeyModifiers::empty()),
        &mut state,
        &mut vitals,
        None,
        None,
        &mut swarm
    ));
    assert_eq!(state.agents.chat_input, "hello");

    assert!(handle_agent_station_key(
        KeyEvent::new(KeyCode::Right, KeyModifiers::empty()),
        &mut state,
        &mut vitals,
        None,
        None,
        &mut swarm
    ));
    assert_eq!(state.agents.chat_input_cursor, 5);
}

#[test]
fn agent_chat_up_down_moves_cursor_between_lines() {
    let mut state = state_for_test();
    state.focus = PaneId::Notes;
    state.agents.chat_input = "abcd\nxy\nlast".into();
    state.agents.chat_input_cursor = 3;
    let mut vitals = VitalsState::default();
    let mut swarm = SwarmRuntime::default();

    assert!(handle_agent_station_key(
        KeyEvent::new(KeyCode::Down, KeyModifiers::empty()),
        &mut state,
        &mut vitals,
        None,
        None,
        &mut swarm
    ));
    assert_eq!(state.agents.chat_input_cursor, 7);

    assert!(handle_agent_station_key(
        KeyEvent::new(KeyCode::Down, KeyModifiers::empty()),
        &mut state,
        &mut vitals,
        None,
        None,
        &mut swarm
    ));
    assert_eq!(state.agents.chat_input_cursor, 10);

    assert!(handle_agent_station_key(
        KeyEvent::new(KeyCode::Up, KeyModifiers::empty()),
        &mut state,
        &mut vitals,
        None,
        None,
        &mut swarm
    ));
    assert_eq!(state.agents.chat_input_cursor, 7);
}

#[test]
fn agent_chat_arrow_keys_move_cursor_not_thread_scroll() {
    let mut state = state_for_test();
    state.focus = PaneId::Notes;
    state.agents.chat_input = "one\ntwo".into();
    state.agents.chat_input_cursor = 0;
    state.agents.console_scroll = 3;
    let mut vitals = VitalsState::default();
    let mut swarm = SwarmRuntime::default();

    assert!(handle_agent_station_key(
        KeyEvent::new(KeyCode::Down, KeyModifiers::empty()),
        &mut state,
        &mut vitals,
        None,
        None,
        &mut swarm
    ));
    assert_eq!(state.agents.chat_input_cursor, 4);
    assert_eq!(state.agents.console_scroll, 3);

    assert!(handle_agent_station_key(
        KeyEvent::new(KeyCode::Up, KeyModifiers::empty()),
        &mut state,
        &mut vitals,
        None,
        None,
        &mut swarm
    ));
    assert_eq!(state.agents.chat_input_cursor, 0);
    assert_eq!(state.agents.console_scroll, 3);
}

#[test]
fn station_team_update_keys_keep_the_draft_and_chat_scroll_in_place() {
    use nit_core::state::{ConsoleAction, UpdatePage};
    let mut state = state_for_test();
    state.center_tab = Some(nit_core::StationCenterTab::Chat);
    state.focus = PaneId::Notes;
    state.agents.chat_input = "one\ntwo".into();
    state.agents.chat_input_cursor = 5;
    state.agents.console_scroll = 3;
    for (code, older) in [(KeyCode::PageUp, true), (KeyCode::PageDown, false)] {
        let page = UpdatePage {
            message: 7,
            part: 2,
            older,
        };
        state.agents.console_rows_cache.remember_button(
            0..8,
            1,
            1,
            ConsoleAction::UpdatePage(page),
        );
        assert!(handle_agent_station_key(
            KeyEvent::new(code, KeyModifiers::ALT),
            &mut state,
            &mut VitalsState::default(),
            None,
            None,
            &mut SwarmRuntime::default(),
        ));
        assert_eq!(state.agents.console_rows_cache.update_page, Some(page));
        assert_eq!(state.agents.console_scroll, 3);
        assert_eq!(state.agents.chat_input, "one\ntwo");
        assert_eq!(state.agents.chat_input_cursor, 5);
        assert_eq!(state.agents.console_rows_cache.button_at(0, 1), None);
    }
}

#[test]
fn station_chat_pages_overlap_and_leave_the_composer_untouched() {
    let mut state = state_for_test();
    state.center_tab = Some(nit_core::StationCenterTab::Chat);
    state.focus = PaneId::Notes;
    state.agents.chat_input = "one\ntwo".into();
    state.agents.chat_input_cursor = 5;
    state.agents.chat_input_selection_anchor = Some(4);
    state.agents.chat_input_scroll = 1;
    state.agents.console_scroll = CONSOLE_SCROLL_BOTTOM;
    state.agents.console_max_scroll = 14;
    state.agents.console_page_height = 9;
    let mut vitals = VitalsState::default();
    let mut swarm = SwarmRuntime::default();
    for (code, expected) in [
        (KeyCode::PageUp, 6),
        (KeyCode::PageUp, 0),
        (KeyCode::PageDown, 8),
        (KeyCode::PageDown, 14),
    ] {
        assert!(handle_agent_station_key(
            KeyEvent::new(code, KeyModifiers::NONE),
            &mut state,
            &mut vitals,
            None,
            None,
            &mut swarm,
        ));
        assert_eq!(state.agents.console_scroll, expected);
        assert_eq!(state.agents.chat_input, "one\ntwo");
        assert_eq!(state.agents.chat_input_cursor, 5);
        assert_eq!(state.agents.chat_input_selection_anchor, Some(4));
        assert_eq!(state.agents.chat_input_scroll, 1);
    }
    state.agents.console_scroll = 0;
    assert!(handle_agent_station_key(
        KeyEvent::new(KeyCode::PageDown, KeyModifiers::CONTROL),
        &mut state,
        &mut vitals,
        None,
        None,
        &mut swarm,
    ));
    assert_eq!(state.agents.console_scroll, CONSOLE_SCROLL_BOTTOM);
    assert_eq!(state.agents.chat_input, "one\ntwo");
}

#[test]
fn agent_chat_prompt_history_cycles_with_up_down() {
    let (_workspace, mut state) = isolated_test_state();
    let (runner, _commands) = select_test_recipient(&mut state);
    state.focus = PaneId::Notes;
    let mut vitals = VitalsState::default();
    let mut swarm = SwarmRuntime::default();

    state.agents.chat_input = "first".into();
    state.agents.chat_input_cursor = state.agents.chat_input.chars().count();
    assert!(handle_agent_station_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::empty()),
        &mut state,
        &mut vitals,
        Some(&runner),
        None,
        &mut swarm
    ));

    state.agents.chat_input = "second".into();
    state.agents.chat_input_cursor = state.agents.chat_input.chars().count();
    assert!(handle_agent_station_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::empty()),
        &mut state,
        &mut vitals,
        Some(&runner),
        None,
        &mut swarm
    ));

    assert!(handle_agent_station_key(
        KeyEvent::new(KeyCode::Up, KeyModifiers::empty()),
        &mut state,
        &mut vitals,
        Some(&runner),
        None,
        &mut swarm
    ));
    assert_eq!(state.agents.chat_input, "second");
    assert_eq!(state.agents.chat_input_cursor, 6);

    assert!(handle_agent_station_key(
        KeyEvent::new(KeyCode::Up, KeyModifiers::empty()),
        &mut state,
        &mut vitals,
        Some(&runner),
        None,
        &mut swarm
    ));
    assert_eq!(state.agents.chat_input, "first");
    assert_eq!(state.agents.chat_input_cursor, 5);

    assert!(handle_agent_station_key(
        KeyEvent::new(KeyCode::Down, KeyModifiers::empty()),
        &mut state,
        &mut vitals,
        Some(&runner),
        None,
        &mut swarm
    ));
    assert_eq!(state.agents.chat_input, "second");

    assert!(handle_agent_station_key(
        KeyEvent::new(KeyCode::Down, KeyModifiers::empty()),
        &mut state,
        &mut vitals,
        Some(&runner),
        None,
        &mut swarm
    ));
    assert_eq!(state.agents.chat_input, "");
    assert_eq!(state.agents.chat_input_cursor, 0);
}

#[test]
fn agent_chat_prompt_history_restores_draft() {
    let (_workspace, mut state) = isolated_test_state();
    let (runner, _commands) = select_test_recipient(&mut state);
    state.focus = PaneId::Notes;
    let mut vitals = VitalsState::default();
    let mut swarm = SwarmRuntime::default();

    state.agents.chat_input = "one".into();
    state.agents.chat_input_cursor = state.agents.chat_input.chars().count();
    assert!(handle_agent_station_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::empty()),
        &mut state,
        &mut vitals,
        Some(&runner),
        None,
        &mut swarm
    ));
    state.agents.chat_input = "two".into();
    state.agents.chat_input_cursor = state.agents.chat_input.chars().count();
    assert!(handle_agent_station_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::empty()),
        &mut state,
        &mut vitals,
        Some(&runner),
        None,
        &mut swarm
    ));

    state.agents.chat_input = "draft".into();
    state.agents.chat_input_cursor = state.agents.chat_input.chars().count();
    assert!(handle_agent_station_key(
        KeyEvent::new(KeyCode::Up, KeyModifiers::empty()),
        &mut state,
        &mut vitals,
        Some(&runner),
        None,
        &mut swarm
    ));
    assert_eq!(state.agents.chat_input, "two");

    assert!(handle_agent_station_key(
        KeyEvent::new(KeyCode::Down, KeyModifiers::empty()),
        &mut state,
        &mut vitals,
        Some(&runner),
        None,
        &mut swarm
    ));
    assert_eq!(state.agents.chat_input, "draft");
    assert_eq!(state.agents.chat_input_cursor, 5);
}

#[test]
fn chat_paste_inserts_raw_text_without_sending_or_opening_command_prompt() {
    let mut state = state_for_test();
    state.focus = PaneId::Notes;
    let mut vitals = VitalsState::default();
    let mut syntax = SyntaxRuntime::new(state.settings.highlight.clone());
    let mut fuzzy_runtime =
        FuzzySearchRuntime::new(&Theme::default(), state.settings.highlight.clone());
    let pasted = ":run now\n  keep this exactly\n@all is plain text";

    assert!(handle_paste_event(
        pasted,
        &mut state,
        &mut syntax,
        &mut fuzzy_runtime,
        &mut vitals
    ));
    assert_eq!(state.agents.chat_input, pasted);
    assert_eq!(state.agents.chat_input_cursor, pasted.chars().count());
    assert!(state.agents.messages.is_empty());
    assert!(state.command_line.is_none());
}

#[test]
fn chat_paste_normalizes_crlf_markdown_for_chat_box() {
    let mut state = state_for_test();
    state.focus = PaneId::Notes;
    let mut vitals = VitalsState::default();
    let mut syntax = SyntaxRuntime::new(state.settings.highlight.clone());
    let mut fuzzy_runtime =
        FuzzySearchRuntime::new(&Theme::default(), state.settings.highlight.clone());
    let pasted = "# Plan\r\n- item 1\r\n```rust\r\nlet x = 1;\r\n```\r\n";

    assert!(handle_paste_event(
        pasted,
        &mut state,
        &mut syntax,
        &mut fuzzy_runtime,
        &mut vitals
    ));
    assert_eq!(
        state.agents.chat_input,
        "# Plan\n- item 1\n```rust\nlet x = 1;\n```\n"
    );
    assert!(!state.agents.chat_input.contains('\r'));
    assert_eq!(
        state.agents.chat_input_cursor,
        state.agents.chat_input.chars().count()
    );
    assert!(state.agents.messages.is_empty());
    assert!(state.command_line.is_none());
}

#[test]
fn insert_newline_preserves_indent_in_editor() {
    let mut state = state_for_test();
    state.focus = PaneId::Editor;
    state.mode = Mode::Insert;
    state.editor_buffer_mut().insert_str("    let x = 1;");

    let _ = apply_action(&mut state, Action::InsertNewline);
    assert_eq!(
        state.editor_buffer().content_as_string(),
        "    let x = 1;\n    "
    );
    assert_eq!(state.editor_buffer().cursor.line, 1);
    assert_eq!(state.editor_buffer().cursor.col, 4);
}

#[test]
fn agent_chat_send_preserves_pasted_formatting() {
    let mut state = state_for_test();
    let (runner, _commands) = select_test_recipient(&mut state);
    state.focus = PaneId::Notes;
    state.agents.chat_input = "  code block:\n    let x = 1;\n".into();
    state.agents.chat_input_cursor = state.agents.chat_input.chars().count();
    let mut vitals = VitalsState::default();
    let mut swarm = SwarmRuntime::default();

    assert!(handle_agent_station_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        &mut vitals,
        Some(&runner),
        None,
        &mut swarm
    ));
    assert_eq!(state.agents.messages.len(), 1);
    assert_eq!(
        state.agents.messages[0].text,
        "  code block:\n    let x = 1;\n"
    );
}

#[test]
fn agent_chat_send_preserves_markdown_text() {
    let mut state = state_for_test();
    let (runner, _commands) = select_test_recipient(&mut state);
    state.focus = PaneId::Notes;
    let markdown = "# Plan\n- item 1\n- item 2\n```rust\nlet x = 1;\n```\n";
    state.agents.chat_input = markdown.into();
    state.agents.chat_input_cursor = state.agents.chat_input.chars().count();
    let mut vitals = VitalsState::default();
    let mut swarm = SwarmRuntime::default();

    assert!(handle_agent_station_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        &mut vitals,
        Some(&runner),
        None,
        &mut swarm
    ));
    assert_eq!(state.agents.messages.len(), 1);
    assert_eq!(state.agents.messages[0].text, markdown);
}

#[test]
fn chat_thread_selection_starts_at_clicked_column() {
    let mut state = state_for_test();
    state.agents.selected_mission = None;
    state.agents.selected_agent = None;
    state.agents.console_scroll = 0;
    // Include the agent lane so the transcript renders in single-agent context and doesn't
    // waste horizontal space on redundant agent badges.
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
        agent_id: None,
        mission_id: None,
        text: "selection precision".into(),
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
    let text_area = agent_console_view::thread_text_area(layout.notes, &state)
        .expect("thread area should be available");
    let lines = agent_console_view::thread_lines_for_selection(&state, text_area.width as usize);
    let line_idx = lines
        .iter()
        .position(|line| line.contains("precision"))
        .expect("precision line");
    let line = &lines[line_idx];
    let marker_byte = line.find("precision").expect("precision marker");
    let target_col = line[..marker_byte].chars().count();
    let click = MouseEvent {
        kind: MouseEventKind::Down(crossterm::event::MouseButton::Left),
        column: text_area.x.saturating_add(target_col as u16),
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
    let selection = state.ui_selection.expect("selection should exist");
    assert_eq!(selection.pane, UiSelectionPane::AgentConsole);
    assert_eq!(selection.start_line, line_idx);
    assert_eq!(selection.start_col, target_col);
    let selected_char = line
        .chars()
        .nth(selection.start_col)
        .expect("selected char at cursor");
    assert_eq!(selected_char, 'p');
}

#[test]
fn esc_in_agent_chat_clears_thread_selection_before_chat_input() {
    let mut state = state_for_test();
    state.focus = PaneId::Notes;
    state.ui_selection = Some(nit_core::UiSelection {
        pane: UiSelectionPane::AgentConsole,
        start_line: 0,
        start_col: 0,
        end_line: 0,
        end_col: 1,
    });
    state.agents.chat_input = "draft message".into();
    state.agents.chat_input_cursor = state.agents.chat_input.chars().count();
    let mut vitals = VitalsState::default();
    let mut swarm = SwarmRuntime::default();

    assert!(handle_agent_station_key(
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        &mut state,
        &mut vitals,
        None,
        None,
        &mut swarm
    ));
    assert!(state.ui_selection.is_none());
    assert_eq!(state.agents.chat_input, "draft message");
}

#[test]
fn esc_in_agent_chat_does_not_clear_chat_input_when_no_selection() {
    let mut state = state_for_test();
    state.focus = PaneId::Notes;
    state.ui_selection = None;
    state.agents.chat_input = "draft message".into();
    state.agents.chat_input_cursor = state.agents.chat_input.chars().count();
    let mut vitals = VitalsState::default();
    let mut swarm = SwarmRuntime::default();

    assert!(!handle_agent_station_key(
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        &mut state,
        &mut vitals,
        None,
        None,
        &mut swarm
    ));
    assert!(state.ui_selection.is_none());
    assert_eq!(state.agents.chat_input, "draft message");
}

#[test]
fn active_swarm_draft_survives_ambiguity_and_queues_once_to_chosen_task() {
    let mut state = state_for_test_in_workspace("followup-ui");
    let mid = "mission-ui";
    let mut swarm = crate::swarm::test_runtime_with_running_tasks(
        mid,
        &[("writer", "integrate"), ("reader", "review")],
    );
    swarm.set_test_workspace(mid, &state.workspace_root);
    state.agents.selected_mission = Some(mid.into());
    state.focus = PaneId::Notes;
    state.agents.chat_input = "Preserve the public option.".into();
    state.agents.chat_input_cursor = 4;
    let mut vitals = VitalsState::default();
    let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
    assert!(handle_agent_station_key(
        enter,
        &mut state,
        &mut vitals,
        None,
        None,
        &mut swarm
    ));
    assert_eq!(state.agents.chat_input, "Preserve the public option.");
    assert_eq!(state.agents.chat_input_cursor, 4);
    let choices = &state
        .agents
        .swarm_draft_target
        .as_ref()
        .unwrap()
        .task_choices;
    assert_eq!(
        choices
            .iter()
            .map(|(id, _)| id.as_str())
            .collect::<Vec<_>>(),
        ["task-00", "task-01"]
    );
    assert!(state.status.as_deref().unwrap().contains("Draft kept"));
    assert!(handle_agent_station_key(
        KeyEvent::new(KeyCode::Right, KeyModifiers::ALT),
        &mut state,
        &mut vitals,
        None,
        None,
        &mut swarm
    ));
    assert_eq!(
        state
            .agents
            .swarm_draft_target
            .as_ref()
            .unwrap()
            .task_id
            .as_deref(),
        Some("task-00")
    );
    // Browsing another mission must never retarget an existing draft.
    state.agents.selected_mission = Some("unrelated".into());
    for _ in 0..2 {
        assert!(handle_agent_station_key(
            enter,
            &mut state,
            &mut vitals,
            None,
            None,
            &mut swarm
        ));
    }
    assert!(state.agents.chat_input.is_empty());
    assert!(state.agents.swarm_draft_target.is_none());
    assert!(swarm.is_active_mission(mid));
    assert_eq!(
        swarm.operator_followup_tasks(mid),
        vec!["task-00", "task-01"]
    );
    let receipts = nit_core::followups::directory(&state.workspace_root, mid);
    let files: Vec<_> = fs::read_dir(receipts).unwrap().flatten().collect();
    assert_eq!(files.len(), 1);
    let receipt: nit_core::followups::Receipt =
        serde_json::from_slice(&fs::read(files[0].path()).unwrap()).unwrap();
    assert_eq!(receipt.text, "Preserve the public option.");
    assert_eq!(receipt.task_id, "task-00");
    assert_eq!(receipt.agent_id, "writer");
    fs::remove_dir_all(&state.workspace_root).unwrap();
}

#[test]
fn changes_followup_keeps_an_existing_draft_and_rejects_a_conflicting_handoff() {
    let mut state = state_for_test();
    state.agents.chat_input = "My draft".into();
    state.agents.chat_input_cursor = 2;
    let source = nit_core::followups::Source {
        path: "src/lib.rs".into(),
        revision: None,
        hunk: Some("@@ -3 +3 @@".into()),
        section: None,
    };
    prepare_swarm_followup_draft(&mut state, "one", Some("edit"), Some(source.clone())).unwrap();
    assert!(prepare_swarm_followup_draft(&mut state, "two", Some("test"), None).is_err());
    assert_eq!(state.agents.chat_input, "My draft");
    assert_eq!(state.agents.chat_input_cursor, 2);
    let target = state.agents.swarm_draft_target.as_ref().unwrap();
    assert_eq!(target.mission_id, "one");
    assert_eq!(target.source.as_ref(), Some(&source));
}

#[test]
fn rejected_swarm_draft_recovers_without_dispatching_to_a_reused_mission() {
    let mut before = state_for_test_in_workspace("followup-restart");
    let mid = "mission-1";
    let mut swarm = crate::swarm::test_runtime_with_running_tasks(
        mid,
        &[("writer", "integrate"), ("reviewer", "review")],
    );
    swarm.set_test_workspace(mid, &before.workspace_root);
    before.agents.selected_mission = Some(mid.into());
    before.agents.chat_input = "@task wrong-id Keep the selected lines.\n".repeat(160);
    let mut vitals = VitalsState::default();
    before.focus = PaneId::Notes;
    let send = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
    for _ in 0..2 {
        handle_agent_station_key(send, &mut before, &mut vitals, None, None, &mut swarm);
    }
    let files = before.workspace_root.join(".nit/followup-drafts");
    assert_eq!(fs::read_dir(&files).unwrap().count(), 1);
    let mut after = state_for_test();
    after.workspace_root = before.workspace_root.clone();
    after.agents.selected_mission = Some(mid.into());
    after.focus = PaneId::Notes;
    restore_followup_drafts(&mut after);
    assert_eq!(after.agents.chat_input, before.agents.chat_input);
    handle_agent_station_key(send, &mut after, &mut vitals, None, None, &mut swarm);
    assert!(
        after
            .agents
            .swarm_draft_target
            .as_ref()
            .unwrap()
            .needs_choice
    );
    assert!(!nit_core::followups::directory(&after.workspace_root, mid).exists());
    handle_agent_station_key(
        KeyEvent::new(KeyCode::Right, KeyModifiers::ALT),
        &mut after,
        &mut vitals,
        None,
        None,
        &mut swarm,
    );
    assert!(after.agents.chat_input.starts_with("@task task-00 Keep"));
    handle_agent_station_key(send, &mut after, &mut vitals, None, None, &mut swarm);
    assert!(after.agents.chat_input.is_empty());
    assert_eq!(fs::read_dir(&files).unwrap().count(), 0);
    assert_eq!(
        fs::read_dir(nit_core::followups::directory(&after.workspace_root, mid))
            .unwrap()
            .count(),
        1
    );
    fs::remove_dir_all(after.workspace_root).unwrap();
}

#[test]
fn missing_chat_targets_keep_the_exact_draft_and_never_emit_a_prompt() {
    for raw in [
        "  first\nsecond λ",
        "@q  first\nsecond λ",
        "@single first",
        "@new first",
        "@shadow first",
        "@all first",
        "@swarm 2 first",
        "SWARM PLANNER: sample pasted from a file",
        "@agent missing first",
    ] {
        let mut state = state_for_test();
        state.agents.chat_input = raw.into();
        state.agents.chat_input_cursor = 3;
        state.agents.chat_input_selection_anchor = Some(1);
        let (runner, commands) = crate::codex_runner::CodexRunner::test_channel();
        let sent = submit_chat_input_and_dispatch(
            &mut state,
            &mut VitalsState::default(),
            Some(&runner),
            None,
            &mut SwarmRuntime::default(),
            &mut crate::shadow::ShadowRuntime::default(),
        );
        assert!(!sent, "{raw}");
        assert_eq!(state.agents.chat_input, raw);
        assert_eq!(state.agents.chat_input_cursor, 3);
        assert_eq!(state.agents.chat_input_selection_anchor, Some(1));
        assert!(state.agents.messages.is_empty());
        assert!(state.agents.chat_needs_recipient);
        assert!(commands.try_recv().is_err());
    }
}

#[test]
fn single_command_only_strips_the_first_exact_token() {
    for (draft, expected) in [
        (" \t@single\n @all stays literal λ", "@all stays literal λ"),
        ("@singleton hello", "@singleton hello"),
    ] {
        let mut state = state_for_test();
        let (runner, commands) = select_test_recipient(&mut state);
        state.agents.chat_input = draft.into();
        assert!(submit_chat_input_and_dispatch(
            &mut state,
            &mut VitalsState::default(),
            Some(&runner),
            None,
            &mut SwarmRuntime::default(),
            &mut crate::shadow::ShadowRuntime::default(),
        ));
        assert_eq!(state.agents.messages[0].channel, AgentChannel::Agent);
        assert_eq!(state.agents.messages[0].text, expected);
        assert_eq!(state.agents.chat_prompt_history, [draft]);
        assert!(
            matches!(commands.try_recv(), Ok(crate::codex_runner::CodexCommand::RunTurn { prompt, .. }) if prompt.lines().any(|line| line == expected) && !prompt.split_whitespace().any(|token| token == "@single"))
        );
        assert!(commands.try_recv().is_err());
    }
}

#[test]
fn single_command_bypasses_multiway_and_intake_on_claude() {
    use crate::claude_runner::{ClaudeCommand, ClaudeRunner};
    let mut state = state_for_test();
    let (codex, other) = select_test_recipient(&mut state);
    let mut lane = state.agents.agents_get("codex-test").unwrap().clone();
    lane.kind = nit_core::AgentLaneKind::Claude;
    lane.id = "claude-test".into();
    state.agents.selected_agent = Some(lane.id.clone());
    state.agents.agents.push(lane);
    state.agents.claude_cli_available = true;
    state.agents.multiway_enabled = true;
    state.agents.multiway_default_mode_on = true;
    state.settings.intake_enabled = true;
    state.agents.swarm_default_template = "bulk".into();
    state.agents.chat_input = "@single Implement a game with tests and documentation".into();
    let (claude, commands) = ClaudeRunner::test_channel();
    assert!(submit_chat_input_and_dispatch(
        &mut state,
        &mut VitalsState::default(),
        Some(&codex),
        Some(&claude),
        &mut SwarmRuntime::default(),
        &mut crate::shadow::ShadowRuntime::default(),
    ));
    assert!(state.agents.pending_multiway.is_none());
    assert!(
        matches!(commands.try_recv(), Ok(ClaudeCommand::RunTurn { model, prompt, .. })
        if model == "claude-test" && prompt.contains("Implement a game") && !prompt.contains("@single"))
    );
    assert!(commands.try_recv().is_err());
    assert!(other.try_recv().is_err());
}

#[test]
fn direct_address_queues_only_the_named_model_and_keeps_failed_submits_unsent() {
    let mut state = state_for_test();
    let (runner, commands) = select_test_recipient(&mut state);
    state.agents.selected_agent = None;
    state.agents.chat_input = "Review this file".into();
    let mut vitals = VitalsState::default();
    let mut swarm = SwarmRuntime::default();
    let mut shadow = crate::shadow::ShadowRuntime::default();
    assert!(!submit_chat_input_and_dispatch(
        &mut state,
        &mut vitals,
        Some(&runner),
        None,
        &mut swarm,
        &mut shadow
    ));
    assert!(commands.try_recv().is_err());
    state.settings.intake_enabled = true;
    let body = "@all remains literal even if I say implement or refactor";
    assert!(crate::shadow::should_auto_enable_shadows(body));
    state.agents.chat_input = format!("@agent codex-test {body}");
    assert!(submit_chat_input_and_dispatch(
        &mut state,
        &mut vitals,
        Some(&runner),
        None,
        &mut swarm,
        &mut shadow
    ));
    assert_eq!(state.agents.messages.len(), 1);
    assert_eq!(state.agents.messages[0].channel, AgentChannel::Agent);
    assert_eq!(state.agents.messages[0].text, body);
    assert!(!shadow.has_run_for("codex-test"));
    assert!(
        matches!(commands.try_recv(), Ok(crate::codex_runner::CodexCommand::RunTurn { model, .. }) if model == "codex-test")
    );
    assert!(commands.try_recv().is_err());
}

#[test]
fn direct_address_rechecks_clone_ownership_before_approval_or_dispatch() {
    let mut state = state_for_test();
    let (runner, commands) = select_test_recipient(&mut state);
    state.workspace_access = nit_core::state::WorkspaceAccess::Ask;
    let base = state.agents.agents_get("codex-test").unwrap().clone();
    for (id, status, mission) in [
        ("codex-test#chat-clone-01", AgentStatus::Idle, None),
        (
            "codex-test#chat-clone-02",
            AgentStatus::Running,
            Some("other"),
        ),
        ("codex-test#mp-pane-00", AgentStatus::Running, None),
        ("codex-test#mp-pane-bad", AgentStatus::Running, None),
        ("codex-test#unknown", AgentStatus::Running, None),
        ("codex-test#chat-clone-", AgentStatus::Running, None),
        ("codex-test#chat-clone-00", AgentStatus::Running, None),
        ("codex-test#chat-clone-xx", AgentStatus::Running, None),
        ("codex-test#chat-clone-100", AgentStatus::Running, None),
        (
            "codex-test#swarm-mis-000-clone-01",
            AgentStatus::Running,
            None,
        ),
        ("codex-test#shadow-123-judge", AgentStatus::Running, None),
        ("codex-test#intake-123", AgentStatus::Running, None),
        (
            "codex-test#chat-clone-03#intake-123",
            AgentStatus::Running,
            None,
        ),
    ] {
        state.agents.agents.push(nit_core::AgentLane {
            id: id.into(),
            status,
            current_mission: mission.map(str::to_owned),
            ..base.clone()
        });
        let draft = format!("@agent {id} Edit the README");
        state.agents.chat_input = draft.clone();
        assert!(
            !submit_chat_input_and_dispatch(
                &mut state,
                &mut VitalsState::default(),
                Some(&runner),
                None,
                &mut SwarmRuntime::default(),
                &mut crate::shadow::ShadowRuntime::default(),
            ),
            "{id}"
        );
        assert_eq!(state.agents.chat_input, draft);
        assert_eq!(state.agents.selected_agent.as_deref(), Some("codex-test"));
        assert_eq!(
            state.workspace_access,
            nit_core::state::WorkspaceAccess::Ask
        );
        assert!(state.agents.messages.is_empty());
        assert!(state.agents.queued_codex_turns.is_empty());
        assert!(commands.try_recv().is_err());
    }
}

#[test]
fn direct_recipient_accepts_canonical_clones_and_checks_shadow_scope() {
    let mut state = state_for_test();
    let _runner = select_test_recipient(&mut state);
    let mut base = state.agents.agents_get("codex-test").unwrap().clone();
    base.id = "vendor/model-2.1:latest".into();
    assert!(direct_recipient_available(&state, &base, None, None));
    let mut clone = base.clone();
    clone.id = format!("{}#chat-clone-99", base.id);
    clone.status = AgentStatus::Idle;
    clone.current_mission = None;
    state.agents.agents.push(clone.clone());
    let mut worker = clone.clone();
    worker.id = crate::shadow::shadow_lane_id(&clone.id, "01", "judge");
    worker.status = AgentStatus::Running;
    worker.shadow = true;
    worker.current_mission = Some("foreign".into());
    state.agents.agents.push(worker);
    assert!(!direct_recipient_available(&state, &clone, None, None));
    state.agents.agents.last_mut().unwrap().current_mission = None;
    assert!(direct_recipient_available(&state, &clone, None, None));
}

#[test]
fn pane_chat_clone_followup_stays_on_its_lane_and_workspace() {
    let mut state = state_for_test();
    let (runner, commands) = select_test_recipient(&mut state);
    let workspace = tempfile::tempdir().unwrap();
    let id = "codex-test#mp-pane-00";
    let mid = "mp-pane-00-chat";
    let base = state.agents.agents_get("codex-test").unwrap().clone();
    state.agents.agents.push(nit_core::AgentLane {
        id: id.into(),
        ..base
    });
    let clone = crate::swarm::create_chat_clone(&mut state, id).unwrap();
    let lane = state.agents.agents_get_mut(&clone).unwrap();
    lane.status = AgentStatus::Running;
    lane.current_mission = Some(mid.into());
    let pane = nit_core::PaneSession {
        agent_id: id.into(),
        selected_agent_id: Some(id.into()),
        chat_mission_id: mid.into(),
        cwd: workspace.path().to_owned(),
        chat_input: format!("@agent {clone} Check the change"),
        ..nit_core::PaneSession::for_pane(0)
    };
    let lane = state.agents.agents_get(&clone).unwrap();
    assert!(direct_recipient_available(&state, lane, Some(&pane), None));
    assert!(!direct_recipient_available(
        &state,
        lane,
        Some(&pane),
        Some("mp-pane-01-chat")
    ));
    assert!(!direct_recipient_available(&state, lane, None, None));
    state.multipane = Some(nit_core::MultipaneState {
        panes: vec![pane],
        ..Default::default()
    });
    let sent = crate::multipane::dispatch::with_pane_aliased(&mut state, 0, |state| {
        submit_chat_input_and_dispatch(
            state,
            &mut VitalsState::default(),
            Some(&runner),
            None,
            &mut SwarmRuntime::default(),
            &mut crate::shadow::ShadowRuntime::default(),
        )
    });
    assert!(sent);
    assert!(commands.try_recv().is_err());
    assert_eq!(state.agents.queued_codex_turns.len(), 1);
    let turn = &state.agents.queued_codex_turns[0];
    assert_eq!(turn.agent_id, clone);
    assert_eq!(turn.mission_id.as_deref(), Some(mid));
    assert_eq!(turn.prompt, "Check the change");
    assert_eq!(turn.operator_workspace.as_deref(), Some(workspace.path()));
    assert_eq!(state.agents.selected_agent.as_deref(), Some("codex-test"));
    assert!(state.multipane.as_ref().unwrap().panes[0]
        .chat_input
        .is_empty());
}

#[test]
fn offline_or_disconnected_runner_leaves_first_send_editable() {
    let mut state = state_for_test();
    let (runner, commands) = select_test_recipient(&mut state);
    drop(commands);
    for installed in [false, true] {
        state.agents.chat_needs_recipient = false;
        state.agents.codex_cli_available = installed;
        state.agents.chat_input = "Please review the change".into();
        state.agents.chat_input_cursor = 6;
        assert!(!submit_chat_input_and_dispatch(
            &mut state,
            &mut VitalsState::default(),
            Some(&runner),
            None,
            &mut SwarmRuntime::default(),
            &mut crate::shadow::ShadowRuntime::default()
        ));
        assert!(state.agents.messages.is_empty());
        assert_eq!(state.agents.chat_input, "Please review the change");
        assert_eq!(state.agents.chat_input_cursor, 6);
    }
}

#[test]
fn scoped_abort_keeps_codex_targets_in_one_command() {
    use crate::codex_runner::{CodexCommand, CodexRunner};
    let (runner, commands) = CodexRunner::test_channel();
    let targets = ["writer".to_owned(), "reviewer".to_owned()];
    assert!(crate::app::chat_input::cancel_targets(
        Some(&runner),
        None,
        &mut SwarmRuntime::default(),
        &targets,
    ));
    assert!(matches!(
        commands.try_recv(),
        Ok(CodexCommand::CancelTurns { agent_ids }) if agent_ids == targets.into()
    ));
    assert!(commands.try_recv().is_err());
}

#[test]
fn abort_named_agent_preserves_a_queued_team_planner() {
    let (_workspace, mut state) = isolated_test_state();
    let (runner, commands) = select_test_recipient(&mut state);
    let mut vitals = VitalsState::default();
    let mut swarm = SwarmRuntime::default();
    let mut shadow = crate::shadow::ShadowRuntime::default();
    for prompt in [
        "Direct question",
        "@swarm 2 template=lab compare schedules",
        "/abort codex-test",
    ] {
        state.agents.chat_input = prompt.into();
        assert!(submit_chat_input_and_dispatch(
            &mut state,
            &mut vitals,
            Some(&runner),
            None,
            &mut swarm,
            &mut shadow,
        ));
    }
    let mid = state.agents.selected_mission.clone().unwrap();
    assert!(swarm.is_active_mission(&mid));
    assert_eq!(
        state.agents.queued_codex_turns.len(),
        1,
        "a queued planner has no runner to send a cancellation event"
    );
    assert_eq!(
        state.agents.queued_codex_turns[0].mission_id.as_ref(),
        Some(&mid)
    );
    assert!(matches!(
        commands.try_recv(),
        Ok(crate::codex_runner::CodexCommand::RunTurn {
            mission_id: None,
            ..
        })
    ));
    assert!(matches!(
        commands.try_recv(),
        Ok(crate::codex_runner::CodexCommand::CancelTurn { .. })
    ));
}

#[test]
fn abort_selected_swarm_queued_behind_an_unrelated_shadow() {
    for (command, abort_team) in [("/abort", true), ("/abort codex-test", false)] {
        let (_workspace, mut state) = isolated_test_state();
        let (runner, _commands) = select_test_recipient(&mut state);
        let mut vitals = VitalsState::default();
        let mut swarm = SwarmRuntime::default();
        let mut shadow = crate::shadow::ShadowRuntime::default();
        for prompt in [
            "@shadow original",
            "@swarm 2 template=lab compare schedules",
        ] {
            state.agents.chat_input = prompt.into();
            assert!(submit_chat_input_and_dispatch(
                &mut state,
                &mut vitals,
                Some(&runner),
                None,
                &mut swarm,
                &mut shadow,
            ));
        }
        let mid = state.agents.selected_mission.clone().unwrap();
        assert!(swarm.is_active_mission(&mid));
        assert!(shadow.has_run_for("codex-test"));
        assert_eq!(state.agents.queued_codex_turns.len(), 1);
        assert_eq!(
            state.agents.queued_codex_turns[0].mission_id.as_ref(),
            Some(&mid)
        );

        state.agents.chat_input = command.into();
        assert!(submit_chat_input_and_dispatch(
            &mut state,
            &mut vitals,
            Some(&runner),
            None,
            &mut swarm,
            &mut shadow,
        ));
        assert_eq!(swarm.mission_was_aborted(&mid), abort_team);
        assert_eq!(shadow.has_run_for("codex-test"), abort_team);
        assert_eq!(state.agents.queued_codex_turns.is_empty(), abort_team);
    }
}

#[test]
fn direct_abort_preserves_other_mission_turns_on_the_same_agent() {
    use crate::codex_runner::CodexCommand;
    for already_started in [false, true] {
        let mut state = state_for_test_in_workspace("shared-agent-abort");
        let (runner, commands) = select_test_recipient(&mut state);
        state.center_tab = Some(nit_core::StationCenterTab::Chat);
        state.agents.mission_selected = usize::MAX;
        let mut vitals = VitalsState::default();
        let mut swarm = SwarmRuntime::default();
        let mut shadow = crate::shadow::ShadowRuntime::default();
        let agent = "codex-test";
        let submit = |state: &mut AppState,
                      vitals: &mut VitalsState,
                      swarm: &mut SwarmRuntime,
                      shadow: &mut crate::shadow::ShadowRuntime,
                      text: &str| {
            state.agents.chat_input = text.into();
            submit_chat_input_and_dispatch(state, vitals, Some(&runner), None, swarm, shadow)
        };
        assert!(submit(
            &mut state,
            &mut vitals,
            &mut swarm,
            &mut shadow,
            "Direct question"
        ));
        assert!(matches!(
            commands.try_recv(),
            Ok(CodexCommand::RunTurn {
                mission_id: None,
                ..
            })
        ));
        if already_started {
            state.agents.agents_get_mut(agent).unwrap().status = AgentStatus::Running;
        }
        assert!(submit(
            &mut state,
            &mut vitals,
            &mut swarm,
            &mut shadow,
            "@queue Another question"
        ));
        crate::app::dispatch_agent_prompt(
            &mut state,
            &mut vitals,
            Some(&runner),
            None,
            agent.into(),
            Some("background".into()),
            "Plan a team task".into(),
        );
        assert_eq!(state.agents.queued_codex_turns.len(), 2);
        assert!(submit(
            &mut state,
            &mut vitals,
            &mut swarm,
            &mut shadow,
            "/abort"
        ));
        assert!(
            matches!(commands.try_recv(), Ok(CodexCommand::CancelTurn { agent_id }) if agent_id == agent)
        );
        assert_eq!(state.agents.queued_codex_turns.len(), 1);
        state.agents.active_turns.remove(agent);
        state.agents.agents_get_mut(agent).unwrap().status = AgentStatus::Idle;
        maybe_dispatch_next_queued_codex_turn(&mut state, &mut vitals, Some(&runner));
        assert!(
            matches!(commands.try_recv(), Ok(CodexCommand::RunTurn { mission_id: Some(mid), .. }) if mid == "background")
        );
        state.agents.selected_mission = Some("done".into());
        assert!(!submit(
            &mut state,
            &mut vitals,
            &mut swarm,
            &mut shadow,
            "/abort"
        ));
        assert!(commands.try_recv().is_err());
    }
}

#[test]
fn busy_chat_shows_the_accepted_followup_until_its_fifo_turn_starts() {
    use ratatui::{backend::TestBackend, Terminal};
    let mut state = state_for_test_in_workspace("busy-chat-fifo");
    let (runner, commands) = select_test_recipient(&mut state);
    state.center_tab = Some(nit_core::StationCenterTab::Chat);
    let mut vitals = VitalsState::default();
    let mut swarm = SwarmRuntime::default();
    let mut shadow = crate::shadow::ShadowRuntime::default();
    let render = |state: &mut AppState, swarm: &SwarmRuntime| {
        let mut t = Terminal::new(TestBackend::new(70, 16)).unwrap();
        t.draw(|f| {
            agent_console_view::render(f, Rect::new(0, 0, 70, 16), state, swarm, &Theme::default());
        })
        .unwrap();
        let buf = t.backend().buffer();
        (0..16)
            .map(|y| (0..70).map(|x| buf.get(x, y).symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    };
    for prompt in ["initial", "first followup", "second followup"] {
        state.agents.chat_input = prompt.into();
        assert!(submit_chat_input_and_dispatch(
            &mut state,
            &mut vitals,
            Some(&runner),
            None,
            &mut swarm,
            &mut shadow
        ));
        let screen = render(&mut state, &swarm);
        match prompt {
            "initial" => assert!(!screen.contains("Queued for codex-test")),
            "first followup" => assert!(
                screen.contains("Queued for codex-test · first followup"),
                "{screen}"
            ),
            _ => assert!(
                screen.contains("Queued for codex-test · 2 waiting · second followup"),
                "{screen}"
            ),
        }
    }
    assert_eq!(state.agents.messages.len(), 3);
    for expected in ["initial", "first followup", "second followup"] {
        assert!(
            matches!(commands.try_recv(),Ok(crate::codex_runner::CodexCommand::RunTurn{prompt,..}) if prompt.lines().any(|line|line==expected))
        );
        assert!(commands.try_recv().is_err());
        state.agents.active_turns.remove("codex-test");
        maybe_dispatch_next_queued_codex_turn(&mut state, &mut vitals, Some(&runner));
    }
    assert!(!render(&mut state, &swarm).contains("Queued for codex-test"));
}

#[test]
fn queued_turn_waits_for_shadow_writer_and_resumes_its_session() {
    use crate::{claude_runner::ClaudeCommand, codex_runner::CodexCommand};
    for (is_claude, failed_review) in [(false, false), (true, false), (false, true), (true, true)] {
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_for_test();
        state.workspace_root = dir.path().to_owned();
        let (codex, commands) = select_test_recipient(&mut state);
        let (claude, replies) = ClaudeRunner::test_channel();
        let mut vitals = VitalsState::default();
        let mut swarm = SwarmRuntime::default();
        let mut shadow = crate::shadow::ShadowRuntime::default();
        let main = "codex-test";
        let drain = if is_claude {
            state.agents.claude_cli_available = true;
            state.agents.agents[0].kind = nit_core::AgentLaneKind::Claude;
            event_drain::drain_claude_event
        } else {
            event_drain::drain_codex_event
        };
        for prompt in ["@shadow original", "@queue followup", "@queue last"] {
            state.agents.chat_input = prompt.into();
            assert!(submit_chat_input_and_dispatch(
                &mut state,
                &mut vitals,
                Some(&codex),
                Some(&claude),
                &mut swarm,
                &mut shadow
            ));
        }
        // Feed actual commands back through the station's event pipeline.
        for (n, role) in [
            "propose-a",
            "propose-b",
            "judge",
            "review",
            "original",
            "followup",
            "last",
        ]
        .into_iter()
        .enumerate()
        {
            let (model, prompt, resume) = if is_claude {
                let ClaudeCommand::RunTurn {
                    model,
                    prompt,
                    resume_session_id,
                    ..
                } = replies.try_recv().unwrap()
                else {
                    panic!("expected Claude turn")
                };
                (model, prompt, resume_session_id)
            } else {
                let CodexCommand::RunTurn {
                    model,
                    prompt,
                    resume_thread_id,
                    ..
                } = commands.try_recv().unwrap()
                else {
                    panic!("expected Codex turn")
                };
                (model, prompt, resume_thread_id)
            };
            if n < 4 {
                assert_eq!(model, crate::shadow::shadow_lane_id(main, "01", role));
                assert!(resume.is_none());
            } else {
                assert_eq!(model, main);
                assert!(prompt.contains(role), "expected {role}");
                if n == 4 {
                    assert_eq!(
                        prompt.contains("IMPLEMENTATION PLAN (BINDING"),
                        !failed_review
                    );
                }
                assert_eq!(resume, (n > 4).then(|| format!("session-{}", n - 1)));
                let agents = &state.agents;
                let links = if is_claude {
                    &agents.claude_turn_prompt_idx
                } else {
                    &agents.codex_turn_prompt_idx
                };
                assert_eq!(links[main], n - 4);
            }
            if n > 0 {
                assert!(
                    commands.try_recv().is_err() && replies.try_recv().is_err(),
                    "extra turn before {role} finished"
                );
            }
            drain(
                &mut state,
                &mut vitals,
                &codex,
                &claude,
                &mut swarm,
                &mut shadow,
                None,
                None,
                if role == "review" && failed_review {
                    AgentBusEvent::TurnFailed {
                        agent_id: model,
                        mission_id: None,
                        thread_id: None,
                        token_count: None,
                        message: "review unavailable".into(),
                    }
                } else {
                    AgentBusEvent::TurnCompleted {
                        agent_id: model,
                        mission_id: None,
                        thread_id: Some(format!("session-{n}")),
                        token_count: None,
                        message: role.into(),
                    }
                },
            );
        }
        assert!(!shadow.has_run_for(main));
        assert!(!is_agent_busy(&state, main));
        assert_eq!(state.agents.agents_get(main).unwrap().queue_len, 0);
    }
}

#[test]
fn earlier_main_failures_do_not_drop_the_shadow_writer() {
    use crate::codex_runner::CodexCommand;

    // Fail one earlier turn per run. The first can end during proposals
    // or after review parks the writer. The second can end with the
    // writer already queued, before its actual dispatch.
    for (fail_before_review, fail_queued) in [(false, false), (true, false), (false, true)] {
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_for_test();
        state.workspace_root = dir.path().to_owned();
        let (codex, commands) = select_test_recipient(&mut state);
        let (claude, _replies) = ClaudeRunner::test_channel();
        let mut vitals = VitalsState::default();
        let mut swarm = SwarmRuntime::default();
        let mut shadow = crate::shadow::ShadowRuntime::default();
        let main = "codex-test";
        for prompt in [
            "first",
            "@queue second",
            "@shadow original",
            "@queue followup",
        ] {
            state.agents.chat_input = prompt.into();
            assert!(submit_chat_input_and_dispatch(
                &mut state,
                &mut vitals,
                Some(&codex),
                Some(&claude),
                &mut swarm,
                &mut shadow,
            ));
        }
        let next = || {
            let CodexCommand::RunTurn { model, prompt, .. } = commands.try_recv().unwrap() else {
                panic!("expected Codex turn");
            };
            (model, prompt)
        };
        let mut finish = |state: &mut AppState,
                          shadow: &mut crate::shadow::ShadowRuntime,
                          id: String,
                          failed: bool| {
            let event = if failed {
                AgentBusEvent::TurnFailed {
                    agent_id: id,
                    mission_id: None,
                    thread_id: None,
                    token_count: None,
                    message: "ordinary failure".into(),
                }
            } else {
                AgentBusEvent::TurnCompleted {
                    agent_id: id,
                    mission_id: None,
                    thread_id: None,
                    token_count: None,
                    message: "done".into(),
                }
            };
            event_drain::drain_codex_event(
                state,
                &mut vitals,
                &codex,
                &claude,
                &mut swarm,
                shadow,
                None,
                None,
                event,
            );
        };
        let (prior, _) = next();
        assert_eq!(prior, main);
        if fail_before_review {
            finish(&mut state, &mut shadow, prior.clone(), true);
            assert!(shadow.has_run_for(main));
        }
        for role in ["propose-a", "propose-b", "judge", "review"] {
            let (id, _) = next();
            assert_eq!(id, crate::shadow::shadow_lane_id(main, "01", role));
            finish(&mut state, &mut shadow, id, false);
        }
        if !fail_before_review {
            assert!(commands.try_recv().is_err());
            finish(&mut state, &mut shadow, prior, !fail_queued);
        }
        for (index, expected) in [(1, "second"), (2, "original"), (3, "followup")] {
            let (id, prompt) = next();
            assert_eq!(id, main);
            assert!(prompt.contains(expected), "expected {expected}");
            assert_eq!(state.agents.codex_turn_prompt_idx[main], index);
            assert_eq!(shadow.has_run_for(main), index <= 2);
            assert_eq!(prompt.contains("IMPLEMENTATION PLAN (BINDING"), index == 2);
            finish(&mut state, &mut shadow, id, index == 1 && fail_queued);
        }
        assert!(!shadow.has_run_for(main));
        assert!(!is_agent_busy(&state, main));
        assert!(commands.try_recv().is_err());
    }
}

#[test]
fn shared_lane_dispatch_recognizes_legacy_claude_rosters() {
    let mut state = state_for_test();
    let (codex, commands) = select_test_recipient(&mut state);
    let (claude, replies) = ClaudeRunner::test_channel();
    let lane = &mut state.agents.agents[0];
    lane.kind = nit_core::AgentLaneKind::Unknown;
    lane.lane = "cLAUDE".into();
    state.agents.claude_cli_available = true;
    dispatch_swarm_prompt(
        &mut state,
        &mut VitalsState::default(),
        Some(&codex),
        Some(&claude),
        crate::swarm::SwarmDispatch {
            read_only: true,
            agent_id: "codex-test".into(),
            mission_id: "review".into(),
            task_role: Some("review".into()),
            prompt: "Review the report".into(),
        },
    );
    assert!(commands.try_recv().is_err());
    assert!(
        matches!(replies.try_recv(), Ok(crate::claude_runner::ClaudeCommand::RunTurn {
        mission_id: Some(mid), read_only: true, ..
    }) if mid == "review")
    );
}

#[test]
fn shared_lane_late_terminal_does_not_displace_active_provider_or_trigger_verification() {
    for is_claude in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_for_test();
        state.workspace_root = dir.path().to_owned();
        let (codex, _commands) = select_test_recipient(&mut state);
        let (claude, _replies) = ClaudeRunner::test_channel();
        let drain = if is_claude {
            state.agents.agents[0].kind = nit_core::AgentLaneKind::Claude;
            event_drain::drain_claude_event
        } else {
            event_drain::drain_codex_event
        };
        let agent = "codex-test";
        nit_core::AgentBusEvent::TurnStarted {
            agent_id: agent.into(),
            mission_id: Some("active".into()),
            resume_thread_id: None,
        }
        .apply(&mut state);
        state.verification.enabled = true;
        state
            .genome_turn_modified
            .get_mut(agent)
            .unwrap()
            .insert("module.rs".into());
        drain(
            &mut state,
            &mut VitalsState::default(),
            &codex,
            &claude,
            &mut SwarmRuntime::default(),
            &mut crate::shadow::ShadowRuntime::default(),
            None,
            None,
            nit_core::AgentBusEvent::TurnCompleted {
                agent_id: agent.into(),
                mission_id: Some("old".into()),
                thread_id: Some("old-thread".into()),
                token_count: None,
                message: "duplicate reply".into(),
            },
        );
        assert!(state.verification.pending_turns.is_empty());
        assert!(state.agents.active_turns.contains_key(agent));
        assert!(!state.agents.claude_mission_session_ids.contains_key("old"));
    }
}

#[test]
fn shared_planner_reopen_keeps_prompt_links_on_their_turns() {
    for is_claude in [false, true] {
        let (_workspace, mut state) = isolated_test_state();
        let (codex, commands) = select_test_recipient(&mut state);
        let (claude, replies) = ClaudeRunner::test_channel();
        let drain = if is_claude {
            state.agents.agents[0].kind = nit_core::AgentLaneKind::Claude;
            state.agents.claude_cli_available = true;
            event_drain::drain_claude_event
        } else {
            event_drain::drain_codex_event
        };
        let mut vitals = VitalsState::default();
        let mut swarm = SwarmRuntime::default();
        let mut shadow = crate::shadow::ShadowRuntime::default();
        let agent = "codex-test#mp-pane-00";
        state.agents.agents[0].id = agent.into();
        state.agents.selected_agent = Some(agent.into());
        let original = tempfile::tempdir().unwrap();
        let project = original.path().to_owned();
        state.multipane = Some(nit_core::MultipaneState {
            panes: vec![nit_core::PaneSession {
                agent_id: agent.into(),
                selected_agent_id: Some(agent.into()),
                chat_mission_id: "mp-pane-00-chat".into(),
                cwd: project.clone(),
                ..nit_core::PaneSession::for_pane(0)
            }],
            ..Default::default()
        });
        let active_prompt = |state: &AppState| {
            if is_claude {
                state.agents.claude_turn_prompt_idx[agent]
            } else {
                state.agents.codex_turn_prompt_idx[agent]
            }
        };

        let (mid, _) = swarm
            .start(
                &mut state,
                agent.into(),
                vec![agent.into()],
                crate::swarm::SwarmSize::Count(2),
                Some("lab".into()),
                None,
                "Compare departures.".into(),
            )
            .unwrap();
        assert_eq!(state.agents.followup_workspaces[&mid], project);
        swarm.abort_mission(&mut state, &mid);
        assert!(!state.agents.followup_workspaces.contains_key(&mid));
        assert!(swarm.mission_is_complete(&mid));
        state.agents.selected_mission = Some("mp-pane-00-chat".into());
        state.agents.selected_agent = Some(agent.into());
        state.agents.chat_input = "Direct question".into();
        assert!(submit_chat_input_and_dispatch(
            &mut state,
            &mut vitals,
            Some(&codex),
            Some(&claude),
            &mut swarm,
            &mut shadow,
        ));
        let first = active_prompt(&state);

        state.agents.selected_mission = Some(mid.clone());
        state.agents.chat_input = "Check the totals again".into();
        let second = state.agents.messages.len();
        assert!(
            submit_chat_input_and_dispatch(
                &mut state,
                &mut vitals,
                Some(&codex),
                Some(&claude),
                &mut swarm,
                &mut shadow,
            ),
            "{:?}",
            state.status
        );
        assert!(swarm.is_active_mission(&mid));
        assert_eq!(active_prompt(&state), first);
        let (link, session, auto, workspace) = if is_claude {
            let turn = &state.agents.queued_claude_turns[0];
            (
                turn.prompt_msg_idx,
                turn.session,
                &turn.auto,
                turn.operator_workspace.as_ref(),
            )
        } else {
            let turn = &state.agents.queued_codex_turns[0];
            (
                turn.prompt_msg_idx,
                turn.session,
                &turn.auto,
                turn.operator_workspace.as_ref(),
            )
        };
        assert_eq!(link, Some(second));
        assert_eq!(session, nit_core::state::TurnSession::FreshReadOnly);
        assert!(auto.is_none());
        assert_eq!(workspace, Some(&project));

        // The operator can change directories before the first answer arrives.
        let other = tempfile::tempdir().unwrap();
        let pane = &mut state.multipane.as_mut().unwrap().panes[0];
        crate::multipane::agent_id::advance_chat(pane, "mp-pane-00-visit-1-chat".into());
        pane.cwd = other.path().to_owned();

        drain(
            &mut state,
            &mut vitals,
            &codex,
            &claude,
            &mut swarm,
            &mut shadow,
            None,
            None,
            nit_core::AgentBusEvent::TurnCompleted {
                agent_id: agent.into(),
                mission_id: Some("mp-pane-00-chat".into()),
                thread_id: None,
                token_count: None,
                message: "Direct answer".into(),
            },
        );
        let answer = state
            .agents
            .messages
            .iter()
            .find(|m| m.text == "Direct answer")
            .unwrap();
        assert_eq!(answer.prompt_msg_idx, Some(first));
        let submitted = if is_claude {
            replies.try_iter().find_map(|command| match command {
                crate::claude_runner::ClaudeCommand::RunTurn {
                    mission_id: Some(id),
                    cwd,
                    read_only,
                    ..
                } if id == mid => Some((cwd, read_only)),
                _ => None,
            })
        } else {
            commands.try_iter().find_map(|command| match command {
                crate::codex_runner::CodexCommand::RunTurn {
                    mission_id: Some(id),
                    cwd,
                    read_only,
                    ..
                } if id == mid => Some((cwd, read_only)),
                _ => None,
            })
        };
        assert_eq!(submitted, Some((project.clone(), true)));
        assert_eq!(active_prompt(&state), second);
        assert_eq!(
            crate::app::dispatch::turn_workspace(&state, agent, None),
            other.path()
        );
        let peer = format!("{agent}#swarm-{mid}-clone-01");
        assert_eq!(swarm.session_config(&mid).unwrap().size, 2);
        assert!(state.agents.agents_get(&peer).is_none());
        assert_eq!(
            crate::app::dispatch::turn_workspace(&state, &peer, Some(&mid)),
            project
        );
        assert_eq!(
            state
                .agents
                .agents_get(agent)
                .unwrap()
                .current_mission
                .as_ref(),
            Some(&mid)
        );
    }
}
