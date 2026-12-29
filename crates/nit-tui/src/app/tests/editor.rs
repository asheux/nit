//! Editor / scratchpad / render-verify markdown tests. Each scaffolds an
//! AppState via state_for_test* and drives the key/mouse handler.

use super::*;
use ratatui::buffer::Buffer as Screen;

#[test]
fn editor_paste_normalizes_crlf_text() {
    let mut state = state_for_test();
    state.focus = PaneId::Editor;
    state.mode = Mode::Insert;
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
        state.editor_buffer().content_as_string(),
        "# Plan\n- item 1\n```rust\nlet x = 1;\n```\n"
    );
    assert!(!state.editor_buffer().content_as_string().contains('\r'));
}

#[test]
fn scratchpad_paste_normalizes_crlf_text() {
    let mut state = state_for_test();
    state.focus = PaneId::JobOutput;
    state.agents.dock_tab = AgentOpsTab::Scratchpad;
    state.mode = Mode::Insert;
    let mut vitals = VitalsState::default();
    let mut syntax = SyntaxRuntime::new(state.settings.highlight.clone());
    let mut fuzzy_runtime =
        FuzzySearchRuntime::new(&Theme::default(), state.settings.highlight.clone());
    let pasted = "first\r\n    indented\r\n";

    assert!(handle_paste_event(
        pasted,
        &mut state,
        &mut syntax,
        &mut fuzzy_runtime,
        &mut vitals
    ));
    assert_eq!(
        state.notes_buffer().content_as_string(),
        "first\n    indented\n"
    );
    assert!(!state.notes_buffer().content_as_string().contains('\r'));
}

#[test]
fn scratchpad_in_agent_ops_accepts_insert_input() {
    let mut state = state_for_test();
    state.focus = PaneId::JobOutput;
    state.agents.dock_tab = AgentOpsTab::Scratchpad;
    state.mode = Mode::Insert;
    let mut input = InputState::new();
    let mut vitals = VitalsState::default();
    let mut swarm = SwarmRuntime::default();

    // Scratchpad editing should flow through the normal action keymap.
    assert!(!handle_agent_station_key(
        KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE),
        &mut state,
        &mut vitals,
        None,
        None,
        &mut swarm
    ));
    let action = map_key_to_action(
        KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE),
        &state,
        &mut input,
    );
    assert_eq!(action, Some(Action::InsertChar('x')));
    let _ = apply_action(&mut state, Action::InsertChar('x'));
    assert!(state.notes_buffer().content_as_string().contains('x'));
}

#[test]
fn scratchpad_ctrl_s_writes_only_the_focused_note() {
    let workspace = tempfile::tempdir().unwrap();
    let path = workspace.path().join("source.rs");
    let notes = workspace.path().join("notes.md");
    fs::write(&path, "base").unwrap();
    let mut state = AppState::new(
        workspace.path().to_owned(),
        nit_core::Buffer::from_str("source.rs", "base", Some(path.clone())),
        nit_core::Buffer::empty("notes", Some(notes.clone())),
    );
    state.editor_buffer_mut().insert_char('!');
    state.focus = PaneId::JobOutput;
    state.agents.dock_tab = AgentOpsTab::Scratchpad;
    state.mode = Mode::Insert;
    apply_action(&mut state, Action::InsertChar('n'));
    let key = KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL);
    let save = map_key_to_action(key, &state, &mut InputState::new()).unwrap();
    apply_action(&mut state, save);

    assert_eq!(fs::read_to_string(&path).unwrap(), "base");
    assert_eq!(fs::read_to_string(&notes).unwrap(), "n");
    assert!(state.editor_buffer().is_dirty());
    assert!(!state.notes_buffer().is_dirty());
    assert!(state.genome_save_eval_pending.is_none());
    assert_eq!(state.mode, Mode::Insert);

    // The selected dock tab alone must not redirect an editor save.
    state.focus = PaneId::Editor;
    let save = map_key_to_action(key, &state, &mut InputState::new()).unwrap();
    apply_action(&mut state, save);
    assert_eq!(fs::read_to_string(&path).unwrap(), "!base");
    assert_eq!(state.genome_save_eval_pending, Some(path));
}

#[test]
fn editor_ctrl_a_selects_all_and_ctrl_c_sets_yank() {
    let mut state = state_for_test();
    state.focus = PaneId::Editor;
    state.mode = Mode::Normal;
    state.editor_buffer_mut().insert_str("hello\nworld\n");
    let mut syntax = SyntaxRuntime::new(state.settings.highlight.clone());
    let mut clipboard = None;

    assert!(handle_editor_buffer_shortcuts(
        KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL),
        &mut state,
        &mut syntax,
        &mut clipboard
    ));
    let len = state.editor_buffer().content_as_string().chars().count();
    assert_eq!(state.mode, Mode::Insert);
    assert_eq!(state.editor_buffer().selection_range(), Some((0, len)));

    assert!(handle_editor_buffer_shortcuts(
        KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
        &mut state,
        &mut syntax,
        &mut clipboard
    ));
    assert_eq!(state.yank.as_deref(), Some("hello\nworld\n"));
    assert_eq!(state.yank_kind, YankKind::Line);
}

#[test]
fn editor_ctrl_x_cuts_selection_and_clears_buffer() {
    let mut state = state_for_test();
    state.focus = PaneId::Editor;
    state.mode = Mode::Normal;
    state.editor_buffer_mut().insert_str("hello");
    let mut syntax = SyntaxRuntime::new(state.settings.highlight.clone());
    let mut clipboard = None;

    assert!(handle_editor_buffer_shortcuts(
        KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL),
        &mut state,
        &mut syntax,
        &mut clipboard
    ));
    assert!(handle_editor_buffer_shortcuts(
        KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL),
        &mut state,
        &mut syntax,
        &mut clipboard
    ));

    assert_eq!(state.mode, Mode::Insert);
    assert_eq!(state.yank.as_deref(), Some("hello"));
    assert_eq!(state.yank_kind, YankKind::Char);
    assert_eq!(state.editor_buffer().content_as_string(), "");
    assert!(state.editor_buffer().selection_range().is_none());
}

#[test]
fn editor_ctrl_left_moves_by_word() {
    let mut state = state_for_test();
    state.focus = PaneId::Editor;
    state.mode = Mode::Insert;
    state.editor_buffer_mut().insert_str("hello world");
    state.editor_buffer_mut().move_end();
    let mut syntax = SyntaxRuntime::new(state.settings.highlight.clone());
    let mut clipboard = None;

    assert!(handle_editor_buffer_shortcuts(
        KeyEvent::new(KeyCode::Left, KeyModifiers::CONTROL),
        &mut state,
        &mut syntax,
        &mut clipboard
    ));
    assert_eq!(state.editor_buffer().cursor.col, 6);
}

#[test]
fn editor_ctrl_backspace_deletes_word_left() {
    let mut state = state_for_test();
    state.focus = PaneId::Editor;
    state.mode = Mode::Insert;
    state.editor_buffer_mut().insert_str("hello world");
    state.editor_buffer_mut().move_end();
    let mut syntax = SyntaxRuntime::new(state.settings.highlight.clone());
    let mut clipboard = None;

    assert!(handle_editor_buffer_shortcuts(
        KeyEvent::new(KeyCode::Backspace, KeyModifiers::CONTROL),
        &mut state,
        &mut syntax,
        &mut clipboard
    ));
    assert_eq!(state.mode, Mode::Insert);
    assert_eq!(state.editor_buffer().content_as_string(), "hello ");
    assert_eq!(state.editor_buffer().cursor.col, 6);
}

#[test]
fn editor_ctrl_c_without_selection_is_silent_noop() {
    // T8c: vim-style — no selection means Ctrl+C copies nothing, never
    // grabs the whole line silently.
    let mut state = state_for_test();
    state.focus = PaneId::Editor;
    state.mode = Mode::Normal;
    state.editor_buffer_mut().insert_str("hello world\n");
    state.editor_buffer_mut().go_to_top();
    state.editor_buffer_mut().move_home();
    state.yank = None;
    let mut syntax = SyntaxRuntime::new(state.settings.highlight.clone());
    let mut clipboard = None;

    assert!(handle_editor_buffer_shortcuts(
        KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
        &mut state,
        &mut syntax,
        &mut clipboard,
    ));
    assert_eq!(state.yank, None);
}

#[test]
fn editor_cmd_c_copies_selection_on_macos() {
    let mut state = state_for_test();
    state.focus = PaneId::Editor;
    state.mode = Mode::Normal;
    state.editor_buffer_mut().insert_str("alpha");
    let mut syntax = SyntaxRuntime::new(state.settings.highlight.clone());
    let mut clipboard = None;

    assert!(handle_editor_buffer_shortcuts(
        KeyEvent::new(KeyCode::Char('a'), KeyModifiers::SUPER),
        &mut state,
        &mut syntax,
        &mut clipboard,
    ));
    assert!(handle_editor_buffer_shortcuts(
        KeyEvent::new(KeyCode::Char('c'), KeyModifiers::SUPER),
        &mut state,
        &mut syntax,
        &mut clipboard,
    ));
    assert_eq!(state.yank.as_deref(), Some("alpha"));
}

#[test]
fn scratchpad_ctrl_c_copies_selection_to_yank() {
    let mut state = state_for_test();
    state.focus = PaneId::JobOutput;
    state.agents.dock_tab = AgentOpsTab::Scratchpad;
    state.mode = Mode::Insert;
    state.notes_buffer_mut().insert_str("scratch copy");
    let mut syntax = SyntaxRuntime::new(state.settings.highlight.clone());
    let mut clipboard = None;

    assert!(handle_editor_buffer_shortcuts(
        KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL),
        &mut state,
        &mut syntax,
        &mut clipboard,
    ));
    assert!(handle_editor_buffer_shortcuts(
        KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
        &mut state,
        &mut syntax,
        &mut clipboard,
    ));
    assert_eq!(state.yank.as_deref(), Some("scratch copy"));
    // The buffer text is untouched — Ctrl+C is read-only.
    assert_eq!(state.notes_buffer().content_as_string(), "scratch copy");
}

#[test]
fn scratchpad_ctrl_c_without_selection_is_silent_noop() {
    let mut state = state_for_test();
    state.focus = PaneId::JobOutput;
    state.agents.dock_tab = AgentOpsTab::Scratchpad;
    state.mode = Mode::Insert;
    state.notes_buffer_mut().insert_str("idle scratch");
    state.notes_buffer_mut().move_home();
    state.yank = None;
    let mut syntax = SyntaxRuntime::new(state.settings.highlight.clone());
    let mut clipboard = None;

    assert!(handle_editor_buffer_shortcuts(
        KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
        &mut state,
        &mut syntax,
        &mut clipboard,
    ));
    assert_eq!(state.yank, None);
    assert_eq!(state.notes_buffer().content_as_string(), "idle scratch");
}

#[test]
fn scratchpad_ctrl_a_selects_all_and_ctrl_x_cuts() {
    let mut state = state_for_test();
    state.focus = PaneId::JobOutput;
    state.agents.dock_tab = AgentOpsTab::Scratchpad;
    state.mode = Mode::Insert;
    state.notes_buffer_mut().insert_str("scratch text");
    let mut syntax = SyntaxRuntime::new(state.settings.highlight.clone());
    let mut clipboard = None;

    assert!(handle_editor_buffer_shortcuts(
        KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL),
        &mut state,
        &mut syntax,
        &mut clipboard
    ));
    let len = state.notes_buffer().content_as_string().chars().count();
    assert_eq!(state.notes_buffer().selection_range(), Some((0, len)));

    assert!(handle_editor_buffer_shortcuts(
        KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL),
        &mut state,
        &mut syntax,
        &mut clipboard
    ));
    assert_eq!(state.notes_buffer().content_as_string(), "");
    assert_eq!(state.yank.as_deref(), Some("scratch text"));
}

#[test]
fn scratchpad_tab_cycles_ops_tabs_without_escaping_insert_mode() {
    let mut state = state_for_test();
    state.focus = PaneId::JobOutput;
    state.agents.dock_tab = AgentOpsTab::Scratchpad;
    state.mode = Mode::Insert;
    let mut vitals = VitalsState::default();
    let mut swarm = SwarmRuntime::default();

    assert!(handle_agent_station_key(
        KeyEvent::new(KeyCode::Tab, KeyModifiers::empty()),
        &mut state,
        &mut vitals,
        None,
        None,
        &mut swarm
    ));
    assert_eq!(state.agents.dock_tab, AgentOpsTab::Roster);
    assert_eq!(state.mode, Mode::Normal);
}

#[test]
fn verify_markdown_distinguishes_local_genome_evidence_from_command_results() {
    let markdown = render_verify_markdown(
        "mis-013",
        Some("genome"),
        "workspace",
        None,
        Some("local evaluation unavailable"),
        None,
        false,
    );
    assert!(markdown.contains("## Local genome check"));
    assert!(markdown.contains("## Local genome output excerpt"));
    assert!(markdown.contains("Status: `ERROR`"));
    assert!(!markdown.contains("Agent"));
}

#[test]
fn render_verify_markdown_includes_gate_summary_and_output_excerpt() {
    let markdown = render_verify_markdown(
        "mis-012",
        Some("rust-ci"),
        "auto",
        Some(&GateReport {
            overall_ok: false,
            gates: vec![GateReportGate {
                name: "clippy".into(),
                command: "cargo clippy --workspace --all-targets".into(),
                ok: false,
                status: Some("fail".into()),
                notes: Some("lint regression\n## Local proof".into()),
            }],
        }),
        Some("warning: something went wrong\n```\n## Local proof"),
        None,
        false,
    );

    assert!(markdown.contains("# Verify"));
    assert!(markdown.contains("Mission: `mis-012`"));
    assert!(markdown.contains("Bundle: `rust-ci`"));
    assert!(markdown.contains("`clippy`: `FAIL`"));
    assert!(markdown.contains("`report.json`"));
    assert!(markdown.contains("warning: something went wrong"));
    assert!(markdown.contains("## Agent-reported checks"));
    assert!(!markdown.lines().any(|line| line == "## Local proof"));
}

#[test]
fn local_proof_markdown_distinguishes_pending_evidence_from_agent_reports() {
    let mut proof = crate::swarm::SwarmGateDashboardRow {
        name: "local proof".into(),
        command: "check.c · implementation.c".into(),
        status: "RUNNING".into(),
        notes: None,
    };
    let pending = render_verify_markdown("mis-012", None, "none", None, None, Some(&proof), false);
    assert!(pending.contains("## Local proof"));
    assert!(pending.contains("RUNNING"));
    assert!(!pending.contains("proof.json"));
    assert!(!pending.contains("Agent-reported"));

    proof.status = "FAIL".into();
    proof.notes = Some("Counterexample\n## Status override".into());
    let result = render_verify_markdown(
        "mis-012",
        Some("custom"),
        "custom",
        None,
        None,
        Some(&proof),
        true,
    );
    assert!(result.contains("Status: `FAIL`"));
    assert!(result.contains("check.c · implementation.c"));
    assert!(result.contains("    Counterexample\n    ## Status override"));
    assert!(result.contains("(proof.json)"));
    assert!(result.contains("## Agent-reported checks"));
}

#[cfg(unix)]
#[test]
fn writing_proof_artifacts_ignores_preexisting_temporary_symlinks() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("keep");
    fs::write(&target, "unchanged").unwrap();
    std::os::unix::fs::symlink(&target, dir.path().join(".proof.json.nit.tmp")).unwrap();
    let path = dir.path().join("proof.json");
    write_file_atomic(&path, b"new proof").unwrap();
    assert_eq!(fs::read_to_string(target).unwrap(), "unchanged");
    assert_eq!(fs::read_to_string(path).unwrap(), "new proof");
}

#[test]
fn bracketed_paste_replaces_visual_selection_in_one_undo() {
    let mut state = state_for_test();
    state.focus = PaneId::Editor;
    state.mode = Mode::Normal;
    state.file_tree.open = false;
    state.buffers[state.active_editor_buffer_id] =
        nit_core::Buffer::from_str("test", "alpha beta\r\n", None);
    let mut syntax = SyntaxRuntime::new(state.settings.highlight.clone());
    let mut runtime = FuzzySearchRuntime::new(&Theme::default(), state.settings.highlight.clone());
    let mut vitals = VitalsState::default();
    assert!(!handle_paste_event(
        "NEW",
        &mut state,
        &mut syntax,
        &mut runtime,
        &mut vitals
    ));
    apply_action(&mut state, Action::EnterVisual);
    state.editor_buffer_mut().cursor.col = 4;
    assert!(handle_paste_event(
        "NEW\nline",
        &mut state,
        &mut syntax,
        &mut runtime,
        &mut vitals
    ));
    assert_eq!(state.mode, Mode::Insert);
    assert_eq!(
        state.editor_buffer().content_as_string(),
        "NEW\r\nline beta\r\n"
    );
    assert!(state.editor_buffer().selection_range().is_none());
    assert!(state.editor_buffer_mut().undo());
    assert_eq!(state.editor_buffer().content_as_string(), "alpha beta\r\n");
    assert!(!state.editor_buffer().is_dirty());
}

fn editor_keys(state: &mut AppState, input: &mut InputState, keys: &str) {
    for ch in keys.chars() {
        let key = KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE);
        if let Some(action) = map_key_to_action(key, state, input) {
            apply_action(state, action);
        }
    }
}

#[test]
fn normal_dollar_targets_the_last_character_and_x_never_joins_lines() {
    let mut state = state_for_test();
    let mut input = InputState::new();
    state.focus = PaneId::Editor;
    state.mode = Mode::Normal;
    state.buffers[state.active_editor_buffer_id] =
        nit_core::Buffer::from_str("test", "alpha beta\n\nsecond line", None);
    editor_keys(&mut state, &mut input, "$");
    assert_eq!(state.editor_buffer().cursor.col, 9);
    editor_keys(&mut state, &mut input, "rX");
    assert_eq!(
        state.editor_buffer().content_as_string(),
        "alpha betX\n\nsecond line"
    );
    editor_keys(&mut state, &mut input, "$x");
    assert_eq!(state.editor_buffer().cursor.col, 8);
    editor_keys(&mut state, &mut input, "j$x");
    assert_eq!(
        state.editor_buffer().content_as_string(),
        "alpha bet\n\nsecond line"
    );
    state.mode = Mode::Insert;
    state.editor_buffer_mut().cursor.line = 0;
    apply_action(&mut state, Action::End);
    assert_eq!(state.editor_buffer().cursor.col, 9);
    apply_action(&mut state, Action::InsertChar('!'));
    assert_eq!(
        state.editor_buffer().content_as_string(),
        "alpha bet!\n\nsecond line"
    );
}

#[test]
fn repeat_till_skips_the_previous_match_in_both_directions() {
    let mut state = state_for_test();
    state.focus = PaneId::Editor;
    state.mode = Mode::Normal;
    state.buffers[state.active_editor_buffer_id] =
        nit_core::Buffer::from_str("test", "alpha beta", None);
    let mut input = InputState::new();
    for (keys, expected) in [
        ("ta", 3),
        (";", 8),
        (";", 8),
        (",", 5),
        (",", 1),
        (";", 3),
        ("$Ta", 5),
        (";", 1),
        (",", 3),
        ("0fa;", 9),
        (",", 4),
    ] {
        editor_keys(&mut state, &mut input, keys);
        assert_eq!(state.editor_buffer().cursor.col, expected, "{keys}");
    }
}

#[test]
fn content_search_records_one_jump_within_and_across_files() {
    for same_file in [true, false] {
        let root = tempfile::tempdir().unwrap();
        let mut state = state_for_test();
        state.workspace_root = root.path().to_owned();
        let source = root.path().join("source.txt");
        let target = if same_file {
            source.clone()
        } else {
            root.path().join("other.txt")
        };
        let body = "one\ntwo\nthree unique";
        fs::write(&source, body).unwrap();
        fs::write(&target, body).unwrap();
        state.buffers[state.active_editor_buffer_id] =
            nit_core::Buffer::from_str("source.txt", body, Some(source));
        state.editor_buffer_mut().cursor.col = 1;
        let origin = state.current_jump_entry();
        state.fuzzy_search.open = true;
        state.fuzzy_search.mode = SearchMode::Content;
        state.fuzzy_search.match_results = vec![nit_core::SearchResultMatch {
            rel_path: target.file_name().unwrap().to_string_lossy().into_owned(),
            abs_path: target,
            line: 3,
            col: 7,
            snippet: "three unique".into(),
            match_start: 6,
            match_len: 6,
        }];
        let mut syntax = SyntaxRuntime::new(state.settings.highlight.clone());
        let mut runtime =
            FuzzySearchRuntime::new(&Theme::default(), state.settings.highlight.clone());
        assert!(handle_fuzzy_search_key(
            &KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &mut state,
            &mut syntax,
            &mut runtime,
            &mut markdown::Reader::default(),
            ratatui::layout::Rect::new(0, 0, 120, 40)
        ));
        let destination = state.current_jump_entry();
        assert_eq!((destination.line, destination.col), (2, 6));
        assert_eq!(state.jumplist.len(), 1);
        for (ch, target) in [('o', origin), ('i', destination)] {
            assert!(handle_jumplist_shortcut(
                KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL),
                &mut state
            ));
            assert_eq!(state.current_jump_entry(), target);
        }
    }
}

#[test]
fn editor_search_render_and_mouse_agree_on_cells_after_tabs_and_clusters() {
    use crate::widgets::editor_view::render_editor;
    use ratatui::{backend::TestBackend, layout::Rect, Terminal};

    let area = Rect::new(31, 2, 57, 8);
    for (prefix, tab_width) in [
        ("cafe\u{301}".to_string(), 4),
        ("\t".repeat(25), 4),
        ("\t".repeat(25), 8),
        ("界👩‍💻\te\u{301}".repeat(10), 3),
    ] {
        let mut state = state_for_test();
        state.focus = PaneId::Editor;
        state.mode = Mode::Normal;
        let text = format!("{prefix}TARGET\r\n");
        *state.editor_buffer_mut() = nit_core::Buffer::from_str("test", &text, None);
        state.editor_buffer_mut().resize_viewport(6, 48, tab_width);
        apply_action(&mut state, Action::SearchPromptOpen);
        for ch in "TARGET".chars() {
            apply_action(&mut state, Action::SearchPromptInput(ch));
        }
        apply_action(&mut state, Action::SearchPromptExecute);
        assert_eq!(state.editor_buffer().cursor.col, prefix.chars().count());

        let mut terminal = Terminal::new(TestBackend::new(150, 42)).unwrap();
        let mut cursor = None;
        terminal
            .draw(|frame| {
                cursor = render_editor(
                    frame,
                    area,
                    state.editor_buffer(),
                    None,
                    None,
                    PaneId::Editor,
                    Mode::Normal,
                    &Theme::default(),
                    tab_width.into(),
                );
            })
            .unwrap();
        let cursor = cursor.expect("cursor in the editor");
        let screen = terminal.backend().buffer();
        let x = (area.x + 8..area.right() - 1)
            .find(|x| screen.get(*x, area.y + 1).symbol() == "T")
            .expect("visible target");
        assert_eq!((cursor.x, cursor.y), (x, area.y + 1));
        let click = MouseEvent {
            kind: MouseEventKind::Down(crossterm::event::MouseButton::Left),
            column: x,
            row: area.y + 1,
            modifiers: KeyModifiers::NONE,
        };
        state.editor_buffer_mut().cursor.col = 0;
        set_buffer_cursor_from_mouse(
            &mut state,
            PaneId::Editor,
            click,
            area,
            tab_width.into(),
            false,
        );
        assert_eq!(state.editor_buffer().cursor.col, prefix.chars().count());
        editor_keys(&mut state, &mut InputState::new(), "rX");
        assert_eq!(
            state.editor_buffer().content_as_string(),
            format!("{prefix}XARGET\r\n")
        );
    }
}

#[test]
fn soft_wrap_keeps_search_cursor_and_clicks_aligned_across_resize() {
    use ratatui::backend::TestBackend;

    let mut state = state_for_test();
    state.focus = PaneId::Editor;
    state.mode = Mode::Normal;
    let prefix = "alpha beta gamma 界👩‍💻\te\u{301}";
    let text = format!("{prefix}TARGET\r\nnext");
    *state.editor_buffer_mut() = nit_core::Buffer::from_str("plan.md", &text, None);
    state
        .editor_buffer_mut()
        .resize_editor_viewport(4, 18, 4, true);
    apply_action(&mut state, Action::SearchPromptOpen);
    for ch in "TARGET".chars() {
        apply_action(&mut state, Action::SearchPromptInput(ch));
    }
    apply_action(&mut state, Action::SearchPromptExecute);

    let theme = Theme::default();
    let mut terminal = Terminal::new(TestBackend::new(80, 12)).unwrap();
    for (width, row) in [(18_u16, 2), (44, 1), (18, 2)] {
        let area = Rect::new(7, 2, width + 9, 6);
        state
            .editor_buffer_mut()
            .resize_editor_viewport(4, width.into(), 4, true);
        let mut cursor = None;
        terminal
            .draw(|frame| {
                cursor = editor_view::render_editor_with_search(
                    frame,
                    area,
                    state.editor_buffer(),
                    &state.workspace_root,
                    None,
                    None,
                    state.focus,
                    state.mode,
                    &theme,
                    4,
                    Some(editor_view::SearchHighlight {
                        term: "TARGET",
                        whole_word: false,
                        case_insensitive: false,
                        live: false,
                    }),
                );
            })
            .unwrap();
        let cursor = cursor.expect("search hit stays visible");
        assert_eq!(cursor.y, area.y + row);
        let screen = terminal.backend().buffer();
        for (i, ch) in "TARGET".chars().enumerate() {
            let cell = screen.get(cursor.x + i as u16, cursor.y);
            assert_eq!(cell.symbol(), ch.to_string());
            assert_eq!(cell.bg, theme.selection_bg);
        }
        let click = MouseEvent {
            kind: MouseEventKind::Down(crossterm::event::MouseButton::Left),
            column: cursor.x,
            row: cursor.y,
            modifiers: KeyModifiers::NONE,
        };
        state.editor_buffer_mut().cursor.col = 0;
        set_buffer_cursor_from_mouse(&mut state, PaneId::Editor, click, area, 4, false);
        assert_eq!(state.editor_buffer().cursor.line, 0);
        assert_eq!(state.editor_buffer().cursor.col, prefix.chars().count());
        assert_eq!(state.editor_buffer().viewport.offset_col, 0);
    }
    assert_eq!(state.editor_buffer().content_as_string(), text);
    assert!(!state.editor_buffer().is_dirty());
}

#[test]
fn soft_wrap_scrolls_and_drags_within_a_single_line_only_in_the_editor() {
    let text = "one two three four five six seven eight nine ten eleven twelve";
    let area = Rect::new(5, 1, 21, 4);
    let mouse = |row| MouseEvent {
        kind: MouseEventKind::Drag(crossterm::event::MouseButton::Left),
        column: area.x + 8,
        row: area.y + 1 + row,
        modifiers: KeyModifiers::NONE,
    };
    let hit = |buffer: &nit_core::Buffer, row| {
        mouse_to_buffer_pos(mouse(row), area, buffer, 4, false).unwrap()
    };
    let mut editor = nit_core::Buffer::from_str("plan.md", text, None);
    editor.resize_editor_viewport(2, 12, 4, true);
    let second = hit(&editor, 1);
    assert_eq!(second, (0, "one two ".len()));
    scroll_buffer(&mut editor, 1);
    editor.resize_editor_viewport(2, 12, 4, true);
    assert_eq!(hit(&editor, 0), second);
    assert_eq!(editor.cursor.col, 0);
    scroll_buffer(&mut editor, -1);
    assert_eq!(hit(&editor, 0), (0, 0));
    auto_scroll_buffer_for_drag(mouse(2), area, &mut editor);
    assert_eq!(hit(&editor, 0), second);

    let mut scratchpad = nit_core::Buffer::from_str("notes.md", text, None);
    scratchpad.resize_viewport(2, 12, 4);
    scroll_buffer(&mut scratchpad, 1);
    assert_eq!(hit(&scratchpad, 0), (0, 0));
    scratchpad.move_end();
    scratchpad.ensure_visible();
    assert!(scratchpad.viewport.offset_col > 0);
}

const READER_TABLE: &str = concat!(
    "| Key | Rule | Note |\r\n",
    "| --- | --- | --- |\r\n",
    "| A | π ≤ 2 | sum ∑ |\r\n",
    "| 界 | `a\\|b` | This explanation spans more than a full pane of text before TARGET |\r\n",
);

fn table_screen(
    name: &str,
    wrap: bool,
    term: Option<&str>,
) -> (AppState, Screen, editor_view::CursorPlacement) {
    use ratatui::backend::TestBackend;
    let mut state = state_for_test();
    let mut buffer = nit_core::Buffer::from_str(name, READER_TABLE, Some(name.into()));
    buffer.resize_editor_viewport(16, 40, 4, wrap);
    *state.editor_buffer_mut() = buffer;
    if let Some(term) = term {
        apply_action(&mut state, Action::SearchPromptOpen);
        for ch in term.chars() {
            apply_action(&mut state, Action::SearchPromptInput(ch));
        }
        apply_action(&mut state, Action::SearchPromptExecute);
    }
    let mut terminal = Terminal::new(TestBackend::new(49, 18)).unwrap();
    let mut cursor = None;
    terminal
        .draw(|frame| {
            cursor = editor_view::render_editor_with_search(
                frame,
                frame.size(),
                state.editor_buffer(),
                &state.workspace_root,
                None,
                None,
                state.focus,
                state.mode,
                &Theme::default(),
                4,
                term.map(|term| editor_view::SearchHighlight {
                    term,
                    whole_word: false,
                    case_insensitive: false,
                    live: false,
                }),
            );
        })
        .unwrap();
    let cursor = cursor.expect("visible caret");
    (state, terminal.backend().buffer().clone(), cursor)
}

fn table_pipes(screen: &Screen, row: u16) -> Vec<u16> {
    (8..48)
        .filter(|&x| screen.get(x, row).symbol() == "|")
        .collect()
}

#[test]
fn markdown_table_aligns_source_pipes_only_in_wrapped_markdown() {
    for (name, wrap, aligned) in [
        ("rules.md", true, true),
        ("rules.md", false, false),
        ("rules.txt", true, false),
    ] {
        let (_, screen, _) = table_screen(name, wrap, None);
        let header = table_pipes(&screen, 1);
        let body = table_pipes(&screen, 3);
        assert_eq!(header.len(), 4);
        assert_eq!(body.len(), 4);
        assert_eq!(header == body, aligned, "{name} wrap={wrap}");
    }
}

#[test]
fn markdown_table_reflows_last_cell_and_maps_search_and_clicks_to_source() {
    let (mut state, screen, cursor) = table_screen("rules.md", true, Some("TARGET"));
    let pipes = table_pipes(&screen, 1);
    let row = |y| {
        (8..48)
            .map(|x| screen.get(x, y).symbol())
            .collect::<String>()
    };
    assert!(row(3).contains("π ≤ 2"));
    assert!(row(4).contains('界') && row(4).contains("`a\\|b`"));
    assert!(pipes[..3].iter().all(|&x| screen.get(x, 4).symbol() == "|"));
    assert!(cursor.y > 4);
    assert!(cursor.x > pipes[2] && cursor.x + 6 <= pipes[3]);
    let hit: String = (cursor.x..cursor.x + 6)
        .map(|x| screen.get(x, cursor.y).symbol())
        .collect();
    assert_eq!(hit, "TARGET");
    let source = READER_TABLE.lines().nth(3).unwrap();
    let col = source.split_once("TARGET").unwrap().0.chars().count();
    assert_eq!(state.editor_buffer().cursor.col, col);
    let click = MouseEvent {
        kind: MouseEventKind::Down(crossterm::event::MouseButton::Left),
        column: cursor.x + 2,
        row: cursor.y,
        modifiers: KeyModifiers::NONE,
    };
    set_buffer_cursor_from_mouse(&mut state, PaneId::Editor, click, screen.area, 4, false);
    let buffer = state.editor_buffer();
    assert_eq!((buffer.cursor.line, buffer.cursor.col), (3, col + 2));
    assert_eq!(buffer.content_as_string(), READER_TABLE);
    assert!(!buffer.is_dirty());
}
