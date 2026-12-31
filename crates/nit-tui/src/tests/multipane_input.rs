use super::*;
use crate::multipane::dir_search_runner::DirSearchRunner;
use crossterm::event::Event;

const SCREEN: Rect = Rect {
    x: 0,
    y: 0,
    width: 160,
    height: 50,
};

fn chat(path: &std::path::Path, count: usize) -> AppState {
    let mut state = fixture_state_no_backend();
    state.workspace_root = path.to_owned();
    state.agents.rebuild_agents_index();
    state.agents.codex_cli_available = true;
    crate::multipane::setup::install_filtered(&mut state, Some("gpt-5"), count, path.to_owned())
        .unwrap();
    state
}

fn key(code: KeyCode) -> Event {
    Event::Key(KeyEvent::new(code, KeyModifiers::NONE))
}

fn ctrl(ch: char) -> Event {
    Event::Key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL))
}

fn click(x: u16, y: u16) -> [Event; 2] {
    [
        MouseEventKind::Down(MouseButton::Left),
        MouseEventKind::Up(MouseButton::Left),
    ]
    .map(|kind| {
        Event::Mouse(MouseEvent {
            kind,
            column: x,
            row: y,
            modifiers: KeyModifiers::NONE,
        })
    })
}

// Exercise the actual routing order, including overlays above live shells.
fn burst(
    state: &mut AppState,
    dirs: &DirSearchRunner,
    events: impl IntoIterator<Item = Event>,
) -> bool {
    burst_with_popup(state, dirs, &mut None, events)
}

fn burst_with_popup(
    state: &mut AppState,
    dirs: &DirSearchRunner,
    popup: &mut Option<crate::pty::PtySession>,
    events: impl IntoIterator<Item = Event>,
) -> bool {
    let (codex, commands) = crate::codex_runner::CodexRunner::test_channel();
    let (claude, other) = crate::claude_runner::ClaudeRunner::test_channel();
    let quit = event_loop::drain_input_burst(
        state,
        &mut VitalsState::default(),
        &codex,
        &claude,
        &mut SwarmRuntime::default(),
        &mut crate::shadow::ShadowRuntime::default(),
        dirs,
        &mut Default::default(),
        popup,
        &mut None,
        &crate::theme::Theme::default(),
        SCREEN,
        &mut false,
        events.into_iter().map(Ok),
    )
    .unwrap();
    assert!(commands.try_recv().is_err() && other.try_recv().is_err());
    quit
}

#[test]
fn global_quit_precedes_help_and_shells_and_shift_enter_only_edits() {
    let workspace = tempfile::tempdir().unwrap();
    let mut state = chat(workspace.path(), 1);
    let dirs = DirSearchRunner::spawn();
    let newline = Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT));
    assert!(!burst(
        &mut state,
        &dirs,
        [
            Event::Paste("first".into()),
            newline,
            key(KeyCode::Char('4'))
        ]
    ));
    assert_eq!(
        state.multipane.as_ref().unwrap().panes[0].chat_input,
        "first\n4"
    );
    for ch in ['4', '\\'] {
        for expected in [true, false] {
            assert!(!burst(&mut state, &dirs, [ctrl(ch)]));
            assert_eq!(
                state.multipane.as_ref().unwrap().panes[0].terminal_active,
                expected
            );
        }
    }
    assert!(burst(&mut state, &dirs, [ctrl('4'), ctrl('q')]));
    assert!(burst(&mut state, &dirs, [key(KeyCode::F(1)), ctrl('q')]));
    state.multipane.as_mut().unwrap().help_open = false;
    state.terminal_popup.visible = true;
    assert!(burst(&mut state, &dirs, [ctrl('q')]));
}

#[test]
fn picker_paste_filters_the_directory_query_and_leaves_chat_intact() {
    let workspace = tempfile::tempdir().unwrap();
    let target = workspace.path().join("paste-target");
    std::fs::create_dir(&target).unwrap();
    std::fs::create_dir(workspace.path().join("alpha")).unwrap();
    let mut state = chat(workspace.path(), 2);
    let dirs = DirSearchRunner::spawn();
    burst(&mut state, &dirs, [Event::Paste("draft".into())]);
    for exit in [KeyCode::Esc, KeyCode::Enter] {
        burst(
            &mut state,
            &dirs,
            [key(KeyCode::F(2)), Event::Paste("paste-target\n".into())],
        );
        let generation = state.multipane.as_ref().unwrap().panes[0]
            .dir_search
            .as_ref()
            .unwrap()
            .generation;
        loop {
            let event = dirs
                .events
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap();
            let DirSearchEvent::Results { request_id, .. } = &event;
            let latest = *request_id == generation;
            apply_dir_search_event(&mut state, event);
            if latest {
                break;
            }
        }
        let ds = state.multipane.as_ref().unwrap().panes[0]
            .dir_search
            .as_ref()
            .unwrap();
        assert_eq!(ds.query, "paste-target");
        assert_eq!(ds.results, [target.clone()]);
        burst(&mut state, &dirs, [key(exit)]);
        let pane = &state.multipane.as_ref().unwrap().panes[0];
        assert_eq!(
            pane.cwd,
            if exit == KeyCode::Esc {
                workspace.path()
            } else {
                &target
            }
        );
        assert_eq!(pane.chat_input, "draft");
    }
}

#[test]
fn real_pane_focus_closes_search_and_unused_cell_leaves_it_intact() {
    let workspace = tempfile::tempdir().unwrap();
    let mut state = chat(workspace.path(), 3);
    let dirs = DirSearchRunner::spawn();
    burst(&mut state, &dirs, [key(KeyCode::F(2))]);
    burst(&mut state, &dirs, click(82, 25));
    assert_eq!(state.multipane.as_ref().unwrap().focused, 0);
    assert!(focused_pane_dir_search_active(&state));
    burst(&mut state, &dirs, click(82, 1));
    burst(&mut state, &dirs, [key(KeyCode::Char('x'))]);
    let mp = state.multipane.as_ref().unwrap();
    assert_eq!(mp.focused, 1);
    assert_eq!(mp.panes[1].chat_input, "x");
    assert!(mp.panes[0].dir_search.is_none());
}

#[test]
fn directory_click_selects_visible_result_before_enter() {
    let workspace = tempfile::tempdir().unwrap();
    let mut state = chat(workspace.path(), 2);
    let dirs = DirSearchRunner::spawn();
    let paths: Vec<_> = (0..24)
        .map(|i| {
            let dir = workspace.path().join(i.to_string());
            std::fs::create_dir(&dir).unwrap();
            dir
        })
        .collect();
    open_dir_search_with_results(&mut state, paths.clone());
    with_focused_dir_search(&mut state, |ds| {
        ds.view_offset = 3;
        ds.selected = 3;
    });
    let inner = pane_inner_after_chrome(grid::pane_rect(render::grid_area(SCREEN), 2, 1, 0));
    let (_, _, dropdown) =
        render::compute_dir_search_layout(inner, &state.multipane.as_ref().unwrap().panes[0])
            .unwrap();
    burst(&mut state, &dirs, click(dropdown.x + 2, dropdown.y + 1));
    burst(&mut state, &dirs, [key(KeyCode::Enter)]);
    assert_eq!(state.multipane.as_ref().unwrap().panes[0].cwd, paths[4]);
}

#[test]
fn fresh_and_restored_rosters_expand_their_own_first_group() {
    use crate::multipane::setup::{install_filtered, restore_session};
    let dirs = DirSearchRunner::spawn();
    for (filter, first) in [
        (None, AgentLaneKind::Codex),
        (Some("claude"), AgentLaneKind::Claude),
    ] {
        let mut state = fixture_with_efforts();
        install_filtered(&mut state, filter, 2, "/workspace".into()).unwrap();
        let prior = state.multipane.clone().unwrap();
        restore_session(&mut state, prior);
        assert_eq!(
            state.multipane.as_ref().unwrap().panes[0].auto_expanded_backend,
            Some(first)
        );
        burst(&mut state, &dirs, [key(KeyCode::Left)]);
        assert_eq!(
            state.multipane.as_ref().unwrap().panes[0].auto_expanded_backend,
            None
        );
        burst(&mut state, &dirs, [key(KeyCode::Right)]);
        let pane = &state.multipane.as_ref().unwrap().panes[0];
        assert_eq!(pane.roster_cursor, 0);
        assert_eq!(pane.auto_expanded_backend, Some(first));
    }
}

#[test]
fn effort_keys_stay_on_the_same_model_and_commit_locally() {
    let dirs = DirSearchRunner::spawn();
    for choose in [KeyCode::Char(' '), KeyCode::Enter] {
        let mut state = fixture_with_efforts();
        state.agents.rebuild_agents_index();
        crate::multipane::setup::install_filtered(&mut state, None, 2, "/workspace".into())
            .unwrap();
        burst(
            &mut state,
            &dirs,
            [
                key(KeyCode::Right),
                key(KeyCode::Down),
                key(KeyCode::Char('j')),
                key(choose),
                key(KeyCode::Left),
                key(KeyCode::Enter),
            ],
        );
        let mp = state.multipane.as_ref().unwrap();
        assert_eq!(mp.panes[0].selected_effort["gpt-5"], "medium");
        let agent = mp.panes[0].selected_agent_id.clone().unwrap();
        assert_eq!(agent, crate::multipane::agent_id::pane_agent_id("gpt-5", 0));
        assert!(mp.panes[1].selected_effort.is_empty());
        crate::multipane::dispatch::bridge_pane_effort_to_runner_focused(&mut state, 0);
        assert_eq!(
            state.agents.codex_selected_reasoning_effort[&agent],
            "medium"
        );
    }
}

#[test]
fn keyboard_keeps_the_highlight_in_the_small_pane_after_rows_move() {
    let dirs = DirSearchRunner::spawn();
    let mut state = fixture_with_efforts();
    for i in 0..30 {
        let mut lane = state.agents.agents[1].clone();
        lane.id = format!("model-{i}");
        state.agents.agents.push(lane);
    }
    crate::multipane::setup::install_filtered(&mut state, None, 9, "/workspace".into()).unwrap();
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(112, 36)).unwrap();
    let mut draw = |state: &mut AppState| {
        terminal
            .draw(|frame| {
                render_grid(
                    frame,
                    frame.size(),
                    state,
                    &SwarmRuntime::default(),
                    &crate::theme::Theme::default(),
                );
            })
            .unwrap();
        let pane = &state.multipane.as_ref().unwrap().panes[0];
        let rows = roster_view::compute_rows(state, pane, None);
        let index = rows
            .iter()
            .enumerate()
            .filter(|(_, row)| row.is_selectable())
            .nth(pane.roster_cursor)
            .unwrap()
            .0;
        let rect = grid::pane_rect(render::grid_area(terminal.size().unwrap()), 3, 3, 0);
        let body = pane_inner_after_chrome(rect);
        let y = body.y + (index - pane.roster_scroll) as u16;
        assert!(y < body.bottom());
        assert!(
            (body.x..body.right()).any(|x| terminal.backend().buffer().get(x, y).symbol() == "➜")
        );
        assert_eq!(state.multipane.as_ref().unwrap().panes[1].roster_scroll, 0);
    };
    for code in [KeyCode::Char('j'); 7].into_iter().chain([
        KeyCode::PageDown,
        KeyCode::PageUp,
        KeyCode::Down,
        KeyCode::Up,
        KeyCode::Char('G'),
        KeyCode::Char('g'),
    ]) {
        burst(&mut state, &dirs, [key(code)]);
        draw(&mut state);
        if code == KeyCode::Char('G') {
            let pane = &state.multipane.as_ref().unwrap().panes[0];
            assert_eq!(pane.auto_expanded_backend, Some(AgentLaneKind::Claude));
            assert_eq!(pane.roster_cursor, 1);
        }
    }
}

fn send(state: &mut AppState, text: &str) -> crate::codex_runner::CodexCommand {
    let (codex, commands) = crate::codex_runner::CodexRunner::test_channel();
    let (claude, _) = crate::claude_runner::ClaudeRunner::test_channel();
    let pane = focused_pane_mut(state).unwrap();
    pane.chat_input = text.into();
    pane.chat_input_cursor = text.chars().count();
    crate::multipane::dispatch_focused::submit_focused_pane_input(
        state,
        &mut VitalsState::default(),
        &codex,
        &claude,
        &mut SwarmRuntime::default(),
        &mut crate::shadow::ShadowRuntime::default(),
    );
    commands.try_recv().unwrap()
}

fn finish(
    state: &mut AppState,
    command: crate::codex_runner::CodexCommand,
    thread: &str,
    expected: Option<&str>,
) {
    let crate::codex_runner::CodexCommand::RunTurn {
        model,
        mission_id,
        resume_thread_id,
        ..
    } = command
    else {
        panic!()
    };
    assert_eq!(resume_thread_id.as_deref(), expected);
    nit_core::AgentBusEvent::TurnCompleted {
        agent_id: model,
        mission_id,
        thread_id: Some(thread.into()),
        token_count: None,
        message: format!("reply on {thread}"),
    }
    .apply(state);
}

#[test]
fn explicit_new_skips_the_idle_thread_then_resumes_the_fresh_one() {
    let dir = tempfile::tempdir().unwrap();
    let mut state = chat(dir.path(), 1);
    for (text, thread, expected) in [
        ("first", "a", None),
        ("ordinary", "a", Some("a")),
        ("@new fresh", "b", None),
        ("continue", "b", Some("b")),
    ] {
        let command = send(&mut state, text);
        finish(&mut state, command, thread, expected);
    }
}

#[test]
fn directory_switch_separates_chats_in_both_completion_orders() {
    use crate::codex_runner::CodexCommand;
    for late in [true, false] {
        let old = tempfile::tempdir().unwrap();
        let new = tempfile::tempdir().unwrap();
        let mut state = chat(old.path(), 2);
        let first = send(&mut state, "first");
        finish(&mut state, first, "A", None);
        let previous = state.multipane.as_ref().unwrap().panes[0]
            .chat_mission_id
            .clone();
        let second = send(&mut state, "second");
        let switch = |state: &mut AppState| {
            open_dir_search_with_results(state, vec![new.path().to_owned()]);
            commit_dir_search(state);
        };
        if late {
            switch(&mut state);
        }
        finish(&mut state, second, "A", Some("A"));
        event_loop::capture_pane_mission_ids(&mut state);
        if !late {
            switch(&mut state);
        }
        let reply = state
            .agents
            .messages
            .iter()
            .rev()
            .find(|m| m.text == "reply on A")
            .unwrap();
        assert_eq!(reply.mission_id.as_ref(), Some(&previous));
        assert_eq!(
            state.agents.messages[reply.prompt_msg_idx.unwrap()].text,
            "second"
        );
        let next = send(&mut state, "third");
        let CodexCommand::RunTurn {
            cwd, mission_id, ..
        } = &next
        else {
            panic!()
        };
        assert_eq!(cwd, new.path());
        assert_ne!(mission_id.as_ref(), Some(&previous));
        finish(&mut state, next, "B", None);
        let final_turn = send(&mut state, "fourth");
        finish(&mut state, final_turn, "B", Some("B"));
    }
}

#[test]
fn directory_switch_queues_the_new_chat_without_losing_the_running_reply() {
    use crate::codex_runner::{CodexCommand, CodexRunner};
    let old = tempfile::tempdir().unwrap();
    let new = tempfile::tempdir().unwrap();
    let mut state = chat(old.path(), 1);
    let CodexCommand::RunTurn {
        model, mission_id, ..
    } = send(&mut state, "first")
    else {
        panic!()
    };
    open_dir_search_with_results(&mut state, vec![new.path().to_owned()]);
    commit_dir_search(&mut state);
    let next = focused_pane_mut(&mut state)
        .unwrap()
        .chat_mission_id
        .clone();
    assert_ne!(mission_id.as_ref(), Some(&next));
    assert!(!burst(
        &mut state,
        &DirSearchRunner::spawn(),
        [Event::Paste("second".into()), key(KeyCode::Enter)],
    ));
    assert_eq!(state.agents.queued_codex_turns.len(), 1);

    let (codex, commands) = CodexRunner::test_channel();
    let (claude, _other) = crate::claude_runner::ClaudeRunner::test_channel();
    crate::app::event_drain::drain_codex_event(
        &mut state,
        &mut VitalsState::default(),
        &codex,
        &claude,
        &mut SwarmRuntime::default(),
        &mut crate::shadow::ShadowRuntime::default(),
        None,
        None,
        nit_core::AgentBusEvent::TurnCompleted {
            agent_id: model,
            mission_id: mission_id.clone(),
            thread_id: Some("old-thread".into()),
            token_count: None,
            message: "original reply".into(),
        },
    );
    let reply = state
        .agents
        .messages
        .iter()
        .find(|msg| msg.text == "original reply")
        .expect("the original turn must complete in the old chat");
    assert_eq!(reply.mission_id, mission_id);
    assert_eq!(
        state.agents.messages[reply.prompt_msg_idx.unwrap()].text,
        "first"
    );
    let queued = commands.try_recv().expect("the new chat must start");
    let CodexCommand::RunTurn {
        cwd, mission_id, ..
    } = &queued
    else {
        panic!()
    };
    assert_eq!(cwd, new.path());
    assert_eq!(mission_id.as_ref(), Some(&next));
    finish(&mut state, queued, "new-thread", None);
}

#[test]
fn composer_click_uses_the_visible_grapheme_boundary() {
    let dir = tempfile::tempdir().unwrap();
    let dirs = DirSearchRunner::spawn();
    for (prefix, col) in [("code", 4), ("界", 2), ("cafe\u{301}", 4), ("👩‍💻", 2)] {
        let mut state = chat(dir.path(), 1);
        burst(&mut state, &dirs, [Event::Paste(format!("{prefix}TARGET"))]);
        let pane = &state.multipane.as_ref().unwrap().panes[0];
        let inner = pane_inner_after_chrome(render::grid_area(SCREEN));
        let input =
            crate::widgets::agent_console_view::pane_chat_input_text_area(inner, pane).unwrap();
        burst(&mut state, &dirs, click(input.x + col, input.y));
        burst(&mut state, &dirs, [key(KeyCode::Char('X'))]);
        assert_eq!(
            state.multipane.as_ref().unwrap().panes[0].chat_input,
            format!("{prefix}XTARGET")
        );
    }
}

#[test]
fn highlighted_and_copied_transcript_use_the_same_cells() {
    let dir = tempfile::tempdir().unwrap();
    let dirs = DirSearchRunner::spawn();
    for prefix in ["abcd", "日本語", "cafe\u{301}"] {
        let mut state = chat(dir.path(), 1);
        let turn = send(&mut state, &format!("{prefix} abcdef"));
        finish(&mut state, turn, "reply", None);
        let theme = crate::theme::Theme::default();
        let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(
            SCREEN.width,
            SCREEN.height,
        ))
        .unwrap();
        let draw = |terminal: &mut ratatui::Terminal<ratatui::backend::TestBackend>,
                    state: &mut AppState| {
            terminal
                .draw(|frame| {
                    render_grid(frame, SCREEN, state, &SwarmRuntime::default(), &theme);
                })
                .unwrap();
        };
        draw(&mut terminal, &mut state);
        let buffer = terminal.backend().buffer();
        let (x, y) = (0..SCREEN.height)
            .flat_map(|y| (0..SCREEN.width - 6).map(move |x| (x, y)))
            .find(|&(x, y)| {
                "abcdef"
                    .chars()
                    .enumerate()
                    .all(|(i, c)| buffer.get(x + i as u16, y).symbol() == c.to_string())
            })
            .unwrap();
        burst(
            &mut state,
            &dirs,
            [
                click(x, y)[0].clone(),
                Event::Mouse(MouseEvent {
                    kind: MouseEventKind::Drag(MouseButton::Left),
                    column: x + 3,
                    row: y,
                    modifiers: KeyModifiers::NONE,
                }),
                click(x + 3, y)[1].clone(),
            ],
        );
        draw(&mut terminal, &mut state);
        for i in 0..6 {
            assert_eq!(
                terminal.backend().buffer().get(x + i, y).bg == theme.selection_bg,
                i < 3
            );
        }
        burst(&mut state, &dirs, [ctrl('c')]);
        assert_eq!(state.yank.as_deref(), Some("abc"));
    }
}

fn open_reply(state: &mut AppState, dirs: &DirSearchRunner, owner: usize, ordinal: usize) -> usize {
    let mp = state.multipane.as_ref().unwrap();
    let pane = &mp.panes[owner];
    let area = render::grid_area(SCREEN);
    let thread =
        crate::multipane::scroll::pane_thread_area_for_pane(state, area, owner, pane).unwrap();
    let rows = crate::widgets::agent_console_view::build_pane_thread_rows_with_breathers_for_pane(
        state,
        None,
        Some(owner),
        Some(&pane.agent_id),
        Some(&pane.chat_mission_id),
        thread.width as usize,
        false,
    );
    let (row, index) = rows
        .iter()
        .enumerate()
        .filter_map(|(i, r)| match r.kind {
            nit_core::AgentConsoleRowKind::FinishedBand {
                artifact: Some(idx),
                ..
            } => Some((i, idx)),
            _ => None,
        })
        .nth(ordinal)
        .unwrap();
    assert!(rows[row].text.ends_with("[Artifacts]"));
    burst(
        state,
        dirs,
        click(thread.right() - 4, thread.y + row as u16),
    );
    assert!(state.agents.artifacts_popup_open);
    assert_eq!(state.agents.artifacts_popup_reply_idx, Some(index));
    index
}

#[test]
fn reply_drafts_follow_the_exact_artifact_across_panes_and_directory_changes() {
    let original = tempfile::tempdir().unwrap();
    let next = tempfile::tempdir().unwrap();
    let mut state = chat(original.path(), 2);
    let dirs = DirSearchRunner::spawn();
    let first = send(&mut state, "first");
    open_dir_search_with_results(&mut state, vec![next.path().to_owned()]);
    commit_dir_search(&mut state);
    finish(&mut state, first, "A", None);
    let second = send(&mut state, "second");
    finish(&mut state, second, "B", None);
    burst(&mut state, &dirs, [key(KeyCode::Tab)]);
    let peer = send(&mut state, "peer");
    finish(&mut state, peer, "C", None);

    let index = open_reply(&mut state, &dirs, 0, 0);
    assert_eq!(state.agents.messages[index].text, "reply on A");
    burst(&mut state, &dirs, [Event::Paste("for A".into())]);
    burst(&mut state, &dirs, click(1, 1));
    assert!(!state.agents.artifacts_popup_open);
    assert!(state.agents.artifacts_popup_chat_input.is_empty());
    for (owner, ordinal, text) in [(1, 0, "reply on C"), (0, 1, "reply on B")] {
        let i = open_reply(&mut state, &dirs, owner, ordinal);
        assert_eq!(state.agents.messages[i].text, text);
        assert!(state.agents.artifacts_popup_chat_input.is_empty());
        burst(
            &mut state,
            &dirs,
            [
                key(KeyCode::Enter),
                Event::Paste(text.into()),
                key(KeyCode::Esc),
            ],
        );
    }
    assert_eq!(open_reply(&mut state, &dirs, 0, 0), index);
    assert_eq!(state.agents.artifacts_popup_chat_input, "for A");
    assert_eq!(state.agents.artifacts_popup_chat_cursor, 5);
    let command = submit_reply(&mut state);
    let crate::codex_runner::CodexCommand::RunTurn { cwd, prompt, .. } = &command else {
        panic!()
    };
    assert_eq!(cwd, original.path());
    assert!(prompt.contains("for A"));
    finish(&mut state, command, "A", Some("A"));
    assert_eq!(open_reply(&mut state, &dirs, 0, 0), index);
    assert!(state.agents.artifacts_popup_chat_input.is_empty());
}

#[test]
fn compact_completion_keeps_each_outcome_time_and_exact_reply() {
    use nit_core::state::{AgentTurnReceipt, TurnOutcome};
    use unicode_width::UnicodeWidthStr;
    let dir = tempfile::tempdir().unwrap();
    let mut state = chat(dir.path(), 9);
    let outcomes = [
        (TurnOutcome::Completed, "Done"),
        (TurnOutcome::Failed, "Failed"),
        (TurnOutcome::Aborted, "Aborted"),
    ];
    for (outcome, status) in outcomes {
        state.agents.messages.push(nit_core::AgentMessage {
            at: "12:00".into(),
            channel: nit_core::AgentChannel::Agent,
            agent_id: Some("gpt-5#mp-pane-00".into()),
            mission_id: Some("mp-pane-00-chat".into()),
            text: format!("unique {status}"),
            prompt_msg_idx: None,
            kind: None,
            turn: Some(AgentTurnReceipt {
                team_update: None,
                outcome,
                elapsed_ms: Some(3250),
            }),
        });
    }
    state.agents.selected_mission = Some("mp-pane-00-chat".into());
    for width in [18, 26, 40, 80] {
        let rows =
            crate::widgets::agent_console_view::build_pane_thread_rows_with_breathers_for_pane(
                &state,
                None,
                Some(0),
                Some("gpt-5#mp-pane-00"),
                Some("mp-pane-00-chat"),
                width,
                false,
            );
        assert!(rows.iter().all(|row| row.text.width() <= width));
        let text = rows
            .iter()
            .map(|r| r.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        for (_, status) in outcomes {
            assert!(text.contains(&format!("{status} 3s")), "{text}");
        }
        assert_eq!(text.matches("gpt-5").count(), 3);
        let hits = rows
            .iter()
            .enumerate()
            .filter(|(_, r)| r.text.contains("[Art"))
            .map(|(line, _)| {
                crate::widgets::agent_console_view::artifact_message_index_for_line_with_pane(
                    &state,
                    None,
                    Some(0),
                    width,
                    line,
                )
                .unwrap()
            })
            .collect::<Vec<_>>();
        assert_eq!(hits, [0, 1, 2]);
    }
}

#[test]
fn closing_terminal_popup_routes_the_rest_of_the_burst_to_chat() {
    let workspace = tempfile::tempdir().unwrap();
    let dirs = DirSearchRunner::spawn();
    for close in [key(KeyCode::F(4)), click(0, 0)[0].clone()] {
        let mut state = chat(workspace.path(), 1);
        state.terminal_popup.visible = true;
        assert!(!burst(
            &mut state,
            &dirs,
            [close, key(KeyCode::Char('a')), Event::Paste("bc".into())],
        ));
        assert!(!state.terminal_popup.visible);
        assert!(!state.terminal_popup.toggle_requested);
        assert_eq!(state.multipane.as_ref().unwrap().panes[0].chat_input, "abc");
    }
}

#[cfg(unix)]
#[test]
fn queued_enter_after_opening_the_terminal_does_not_submit_the_chat_draft() {
    let workspace = tempfile::tempdir().unwrap();
    let dirs = DirSearchRunner::spawn();
    let mut state = chat(workspace.path(), 1);
    let mut popup = Some(
        crate::pty::PtySession::spawn_program(
            "/bin/cat",
            &[],
            workspace.path(),
            crate::pty::PtySize { rows: 10, cols: 40 },
        )
        .unwrap(),
    );
    assert!(!burst_with_popup(
        &mut state,
        &dirs,
        &mut popup,
        [
            Event::Paste("draft".into()),
            key(KeyCode::F(4)),
            key(KeyCode::Char('z')),
            key(KeyCode::Enter),
            key(KeyCode::F(4)),
            key(KeyCode::Char('!')),
        ],
    ));
    assert!(!state.terminal_popup.visible);
    assert!(!state.terminal_popup.toggle_requested);
    assert_eq!(
        state.multipane.as_ref().unwrap().panes[0].chat_input,
        "draft!"
    );
}

#[test]
fn paste_before_shell_start_reports_failure_without_touching_the_draft() {
    let workspace = tempfile::tempdir().unwrap();
    let dirs = DirSearchRunner::spawn();
    for toggle in [ctrl('4'), key(KeyCode::F(4))] {
        let mut state = chat(workspace.path(), 1);
        burst(
            &mut state,
            &dirs,
            [
                Event::Paste("draft".into()),
                toggle,
                Event::Paste("shell input".into()),
            ],
        );
        assert_eq!(
            state.multipane.as_ref().unwrap().panes[0].chat_input,
            "draft"
        );
        assert!(state
            .status
            .as_deref()
            .unwrap()
            .starts_with("Paste not sent"));
    }
}

#[test]
fn directory_search_caret_tracks_home_paste_and_end_in_terminal_cells() {
    let workspace = tempfile::tempdir().unwrap();
    let mut state = chat(workspace.path(), 1);
    let dirs = DirSearchRunner::spawn();
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(
        SCREEN.width,
        SCREEN.height,
    ))
    .unwrap();
    let x = |state: &mut AppState,
             terminal: &mut ratatui::Terminal<ratatui::backend::TestBackend>| {
        let mut caret = None;
        terminal
            .draw(|frame| {
                caret = render_grid(
                    frame,
                    SCREEN,
                    state,
                    &SwarmRuntime::default(),
                    &crate::theme::Theme::default(),
                );
            })
            .unwrap();
        caret.unwrap().x
    };
    burst(&mut state, &dirs, [key(KeyCode::F(2))]);
    let start = x(&mut state, &mut terminal);
    burst(
        &mut state,
        &dirs,
        [Event::Paste("tail".into()), key(KeyCode::Home)],
    );
    assert_eq!(x(&mut state, &mut terminal), start);
    burst(&mut state, &dirs, [Event::Paste("界e\u{301}".into())]);
    assert_eq!(x(&mut state, &mut terminal), start + 3);
    assert_eq!(
        state.multipane.as_ref().unwrap().panes[0]
            .dir_search
            .as_ref()
            .unwrap()
            .query,
        "界e\u{301}tail"
    );
    burst(&mut state, &dirs, [key(KeyCode::End)]);
    assert_eq!(x(&mut state, &mut terminal), start + 7);
}

fn submit_reply(state: &mut AppState) -> crate::codex_runner::CodexCommand {
    let (codex, commands) = crate::codex_runner::CodexRunner::test_channel();
    crate::app::handle_artifacts_popup_key(
        &KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        state,
        &mut SwarmRuntime::default(),
        &mut crate::shadow::ShadowRuntime::default(),
        &mut VitalsState::default(),
        Some(&codex),
        None,
        &mut None,
        SCREEN,
        &crate::theme::Theme::default(),
    );
    commands.try_recv().unwrap()
}

#[test]
fn same_pane_new_chat_preserves_old_artifact_thread_and_active_conversation() {
    let dir = tempfile::tempdir().unwrap();
    let dirs = DirSearchRunner::spawn();
    let mut state = chat(dir.path(), 1);
    let first = send(&mut state, "first");
    finish(&mut state, first, "A", None);
    let original = open_reply(&mut state, &dirs, 0, 0);
    burst(
        &mut state,
        &dirs,
        [Event::Paste("for A".into()), key(KeyCode::Esc)],
    );
    let second = send(&mut state, "@new fresh");
    finish(&mut state, second, "B", None);
    assert_eq!(open_reply(&mut state, &dirs, 0, 0), original);
    assert_eq!(state.agents.artifacts_popup_chat_input, "for A");
    let command = submit_reply(&mut state);
    finish(&mut state, command, "A", Some("A"));
    let third = send(&mut state, "continue");
    finish(&mut state, third, "B", Some("B"));
}

#[test]
fn inline_shell_owns_mouse_selection_even_over_the_hidden_composer() {
    let workspace = tempfile::tempdir().unwrap();
    let mut state = chat(workspace.path(), 1);
    let dirs = DirSearchRunner::spawn();
    burst(
        &mut state,
        &dirs,
        [Event::Paste("SAVEDTEXT".into()), ctrl('4')],
    );
    let grid = render::grid_area(SCREEN);
    let pane = &state.multipane.as_ref().unwrap().panes[0];
    let input = crate::widgets::agent_console_view::pane_chat_input_text_area(
        pane_inner_after_chrome(grid),
        pane,
    )
    .unwrap();
    // The clicked terminal row overlaps the covered input. Select two
    // terminal glyphs, accounting for both wide and combining characters.
    let x = input.x + 1;
    let y = input.y;
    state
        .terminal_select_regions
        .push(nit_core::TerminalSelectRegion {
            pane: nit_core::UiSelectionPane::Terminal,
            x,
            y,
            width: 4,
            height: 1,
            lines: vec!["日e\u{301}X".into()],
        });
    burst(
        &mut state,
        &dirs,
        [
            click(x, y)[0].clone(),
            Event::Mouse(MouseEvent {
                kind: MouseEventKind::Drag(MouseButton::Left),
                column: x + 3,
                row: y,
                modifiers: KeyModifiers::NONE,
            }),
            click(x + 3, y)[1].clone(),
        ],
    );
    assert_eq!(state.yank.as_deref(), Some("日e\u{301}"));
    burst(&mut state, &dirs, [ctrl('4'), key(KeyCode::Char('X'))]);
    assert_eq!(
        state.multipane.as_ref().unwrap().panes[0].chat_input,
        "SAVEDTEXTX"
    );
}

#[test]
fn first_click_on_an_unfocused_shell_only_focuses_it_before_its_snapshot_exists() {
    let workspace = tempfile::tempdir().unwrap();
    let mut state = chat(workspace.path(), 2);
    let dirs = DirSearchRunner::spawn();
    let pane = &mut state.multipane.as_mut().unwrap().panes[1];
    pane.terminal_active = true;
    pane.chat_input = "draft".into();
    pane.chat_input_cursor = 5;
    let area = grid::pane_rect(render::grid_area(SCREEN), 2, 1, 1);
    let input = crate::widgets::agent_console_view::pane_chat_input_text_area(
        pane_inner_after_chrome(area),
        pane,
    )
    .unwrap();
    burst(&mut state, &dirs, click(input.x, input.y));
    let mp = state.multipane.as_ref().unwrap();
    assert_eq!(mp.focused, 1);
    assert_eq!(mp.panes[1].chat_input_cursor, 5);
    burst(&mut state, &dirs, click(area.x + 2, area.y));
    assert!(state.multipane.as_ref().unwrap().panes[1].terminal_active);
    let nit = area.x + 1 + render::pane_tab_prefix_width(1);
    burst(&mut state, &dirs, click(nit, area.y));
    assert!(!state.multipane.as_ref().unwrap().panes[1].terminal_active);
}

#[test]
fn inline_shell_without_a_snapshot_cannot_change_hidden_roster_settings() {
    let mut state = fixture_state_no_backend();
    let dirs = DirSearchRunner::spawn();
    let pane = &mut state.multipane.as_mut().unwrap().panes[1];
    pane.terminal_active = true;
    let area = grid::pane_rect(render::grid_area(SCREEN), 2, 1, 1);
    let body = pane_inner_after_chrome(area);
    let x = (0..body.width)
        .find(|&col| roster_view::template_word_at_x(col as usize) == Some("parallel"))
        .unwrap()
        + body.x;
    burst(&mut state, &dirs, click(x, body.y));
    burst(
        &mut state,
        &dirs,
        [Event::Mouse(MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: x,
            row: body.y,
            modifiers: KeyModifiers::NONE,
        })],
    );
    let pane = &state.multipane.as_ref().unwrap().panes[1];
    assert_eq!(pane.swarm_template, "lab");
    assert!(!pane.roster_manual_scroll);
}
