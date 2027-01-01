use super::*;
use nit_core::Buffer;
use ratatui::backend::TestBackend;

struct Editor {
    state: AppState,
    input: InputState,
    reader: Reader,
    syntax: SyntaxRuntime,
    theme: Theme,
}

impl Editor {
    fn new(source: &str) -> Self {
        let mut state = AppState::new(
            ".".into(),
            Buffer::from_str("manual.MARKDOWN", source, None),
            Buffer::from_str("notes", "", None),
        );
        state.focus_pane(PaneId::Editor);
        let syntax = SyntaxRuntime::new(state.settings.highlight.clone());
        let mut editor = Self {
            state,
            input: InputState::new(),
            reader: Reader::default(),
            syntax,
            theme: Theme::default(),
        };
        editor.draw(56, 14);
        editor
    }

    fn draw(&mut self, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        let page = terminal
            .draw(|frame| {
                self.reader.sync(&self.state, frame.size());
                if !self.reader.draw_page(frame, &mut self.state, &self.theme) {
                    self.reader
                        .draw_hint(frame, &self.state, Some(1), &self.theme);
                }
            })
            .unwrap();
        page.buffer.content().iter().map(|c| c.symbol()).collect()
    }

    fn event(&mut self, event: Event) -> bool {
        self.reader.handle(
            &event,
            &mut self.state,
            &mut self.input,
            &mut self.syntax,
            &self.theme,
            &mut None,
        )
    }

    fn key(&mut self, key: KeyCode) -> bool {
        self.event(Event::Key(KeyEvent::new(key, KeyModifiers::NONE)))
    }

    fn click(&mut self, column: u16, row: u16) -> bool {
        self.event(Event::Mouse(MouseEvent {
            column,
            row,
            kind: MouseEventKind::Down(MouseButton::Left),
            modifiers: KeyModifiers::NONE,
        }))
    }
}

#[test]
fn markdown_reader_popup_is_transient_clickable_and_document_specific() {
    let mut editor = Editor::new("# Hello");
    assert!(editor.draw(48, 12).contains("Switch to editing view"));
    let hint = editor.reader.hint_rect.unwrap();
    assert!(editor.click(hint.x + 2, hint.y + 1));
    assert!(!editor.reader.reading);
    assert!(editor.key(KeyCode::F(7)));
    let page = editor.draw(48, 12);
    assert!(page.contains("Edit here") && !page.contains("# Hello"));
    assert!(editor.click(34, 0)); // Edit
    assert!(!editor.reader.reading);
    assert!(!editor.draw(48, 12).contains("Markdown"));
    assert!(editor.click(40, 0)); // Read
    assert!(editor.reader.reading);
    *editor.state.editor_buffer_mut() = Buffer::from_str("main.rs", "", None);
    assert!(!editor.draw(48, 12).contains("Markdown"));
    assert!(!editor.key(KeyCode::F(7)));
    assert!(!editor.reader.reading);
    *editor.state.editor_buffer_mut() = Buffer::from_str("second.md", "one", None);
    assert!(editor.draw(30, 10).contains("Markdown"));
    editor.reader.hint_until = Some(Instant::now());
    assert!(editor.reader.expire_hint());
    assert!(!editor.draw(30, 10).contains("Markdown"));
    assert!(editor.key(KeyCode::Char('i')));
    assert!(editor.key(KeyCode::F(7)));
    assert!(!editor.key(KeyCode::Char('i')));
}

#[test]
fn markdown_reader_shows_pending_edits_preserves_caret_and_blocks_input() {
    let mut e = Editor::new("# Draft\r\n\r\nBody");
    assert!(e.key(KeyCode::F(7)));
    e.state.editor_buffer_mut().move_end();
    e.state.mode = Mode::Insert;
    e.input.pending_insert = Some(('j', Instant::now()));
    assert!(e.key(KeyCode::F(7)));
    let source = "# Draftj\r\n\r\nBody";
    let caret = e.state.editor_buffer().cursor;
    assert_eq!(caret.col, 8);
    assert!(e.draw(60, 20).contains("Draftj"));
    assert!(e.event(Event::Paste("not inserted".into())));
    for key in ['i', 'p', 'x', 'd', 'd', 'j'] {
        assert!(e.key(KeyCode::Char(key)));
    }
    assert!(e.key(KeyCode::Esc));
    assert_eq!(e.state.editor_buffer().cursor, caret);
    assert_eq!(e.state.editor_buffer().content_as_string(), source);
    assert!(e.state.editor_buffer().is_dirty());
    assert!(e.state.editor_buffer_mut().undo());
    assert!(e.key(KeyCode::F(7)));
    let preview = e.draw(60, 20);
    assert!(!preview.contains("Draftj") && preview.contains("Draft"));
}

#[test]
fn markdown_reader_tracks_soft_breaks_heading_targets_and_search_across_reflow() {
    let mut e = Editor::new("alpha\nbeta\n\n## Next\n\nTwo\n\n## Final\n\nthree");
    assert!(e.key(KeyCode::F(7)));
    e.state.editor_buffer_mut().go_to_line(2);
    assert!(e.key(KeyCode::F(7)));
    assert!(e.draw(46, 3).contains("alpha beta"));
    assert!(e.key(KeyCode::Enter));
    assert_eq!(e.state.editor_buffer().cursor.line, 1);
    e.draw(60, 22);
    assert!(e.key(KeyCode::F(7)));
    for _ in 0..2 {
        assert!(e.key(KeyCode::Char(']')));
    }
    assert!(e.draw(23, 4).contains("Final"));
    assert!(e.key(KeyCode::Enter));
    assert_eq!(e.state.editor_buffer().cursor.line, 7);
    assert!(e.key(KeyCode::F(7)));
    e.state.editor_buffer_mut().go_to_line(1);
    e.draw(43, 10);
    assert!(!e.reader.reading);
}

#[test]
fn markdown_reader_obeys_focus_and_modal_ownership_even_between_frames() {
    use nit_core::state::file_tree::{FileTreePrompt, FileTreePromptKind};
    let mut e = Editor::new("keep this");
    e.state.show_help = true;
    assert!(!e.key(KeyCode::F(7)));
    e.state.show_help = false;
    assert!(e.reader.reading);
    assert!(!e.key(KeyCode::Tab));
    assert!(!e.event(Event::Key(KeyEvent::new(
        KeyCode::Char('h'),
        KeyModifiers::CONTROL
    ))));
    e.state.file_tree.prompt = Some(FileTreePrompt {
        kind: FileTreePromptKind::NewFile,
        input: String::new(),
        target_dir: ".".into(),
        source: None,
        submitted: false,
    });
    e.state.focus = PaneId::FileTree;
    assert!(!e.key(KeyCode::Char('x')));
    assert!(!e.event(Event::Mouse(MouseEvent {
        column: 10,
        row: 4,
        kind: MouseEventKind::Up(MouseButton::Left),
        modifiers: KeyModifiers::NONE,
    })));
    assert!(e.click(10, 4));
    assert!(e.key(KeyCode::Char('x')));
    e.reader.sync(&e.state, Rect::default());
    assert!(e.key(KeyCode::Char('x')));
    e.state.show_help = true;
    assert!(!e.key(KeyCode::Esc));
    assert!(e.reader.reading);
    assert_eq!(e.state.editor_buffer().content_as_string(), "keep this");
}

#[test]
fn markdown_reader_keeps_the_end_in_view_when_rewrapped() {
    let mut e = Editor::new(&format!("{}\n\nLast line", "long paragraph ".repeat(80)));
    assert!(e.reader.reading);
    assert!(e.key(KeyCode::End));
    for (width, height) in [(74, 11), (33, 8), (19, 4), (92, 21)] {
        assert!(e.draw(width, height).contains("Last line"));
    }
    assert!(e.key(KeyCode::Home));
    assert!(e.draw(34, 5).contains("long paragraph"));
}

#[test]
fn markdown_reader_keeps_large_buffers_editable() {
    let mut e = Editor::new(&"hi\n".repeat(MAX_BYTES / 3 + 1));
    assert!(e.reader.hint_rect.is_none());
    assert!(!e.click(48, 0));
    assert!(e.state.status.is_none());
    assert!(e.key(KeyCode::F(7)));
    assert!(!e.reader.reading);
    assert!(e.state.status.as_deref().unwrap().contains("1 MiB"));
    assert!(!e.key(KeyCode::Char('i')));
}

#[test]
fn markdown_reader_owns_edit_mode_after_returning_from_scratchpad() {
    let mut e = Editor::new("keep this");
    assert!(e.reader.reading);
    e.state.agents.dock_tab = AgentOpsTab::Scratchpad;
    e.state.focus_pane(PaneId::JobOutput);
    e.state.mode = Mode::Insert;
    assert!(!e.key(KeyCode::Char('x')));
    assert!(e.click(10, 4));
    let help = KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE);
    assert!(!e.event(Event::Key(help)));
    let action = map_key_to_action(help, &e.state, &mut e.input).unwrap();
    apply_action(&mut e.state, action);
    assert_eq!(e.state.editor_buffer().content_as_string(), "keep this");
    assert!(e.state.show_help);
    assert!(e.reader.reading);
}

#[test]
fn markdown_reader_never_inserts_a_pending_chord_from_another_document() {
    let mut e = Editor::new("first");
    assert!(e.key(KeyCode::F(7)));
    e.state.mode = Mode::Insert;
    let j = KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE);
    assert_eq!(map_key_to_action(j, &e.state, &mut e.input), None);
    assert!(e.input.pending_insert.is_some());
    let picker = KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL);
    assert!(!e.event(Event::Key(picker)));
    let action = map_key_to_action(picker, &e.state, &mut e.input).unwrap();
    apply_action(&mut e.state, action);
    assert_eq!(e.state.editor_buffer().content_as_string(), "jfirst");
    *e.state.editor_buffer_mut() = Buffer::from_str("other.md", "second", None);
    e.state.fuzzy_search.close();
    assert!(e.key(KeyCode::F(7)));
    assert_eq!(e.state.editor_buffer().content_as_string(), "second");
    assert!(!e.state.editor_buffer().is_dirty());
    assert!(e.input.pending_insert.is_none());
}

#[test]
fn markdown_reader_routes_command_and_global_overlay_shortcuts() {
    let mut e = Editor::new("# One\n\n## Two");
    assert!(e.reader.reading);
    assert!(!e.key(KeyCode::F(3)));
    // Only plain Ctrl+B toggles diagnostics. Other modifiers could otherwise
    // resolve to a word motion in the source.
    assert!(e.event(Event::Key(KeyEvent::new(
        KeyCode::Char('b'),
        KeyModifiers::CONTROL | KeyModifiers::SHIFT
    ))));
    assert!(e.reader.reading);
    assert!(e.key(KeyCode::Char(']')));
    let command = KeyEvent::new(KeyCode::Char(';'), KeyModifiers::SHIFT);
    assert!(!e.event(Event::Key(command)));
    assert_eq!(
        map_key_to_action(command, &e.state, &mut e.input),
        Some(Action::CommandPromptOpen)
    );
    assert!(!e.reader.reading);
    assert_eq!(e.state.editor_buffer().cursor.line, 2);
}

#[test]
fn markdown_reader_releases_keys_immediately_after_a_same_file_search_jump() {
    let mut e = Editor::new("One\n\nTwo");
    assert!(e.reader.reading);
    e.state.editor_buffer_mut().go_to_line(3);
    assert!(!e.key(KeyCode::Char('i')));
    assert!(!e.reader.reading);
}

#[test]
fn markdown_reader_opens_content_matches_at_the_saved_edit_cursor() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("manual.md");
    let source = format!("Title\n\n# Title\n\n{}", "Body\n\n".repeat(40));
    fs::write(&path, &source).unwrap();
    let mut e = Editor::new(&source);
    e.state.workspace_root = root.path().to_owned();
    e.state.editor_buffer_mut().set_path(path.clone());
    let mut runtime = FuzzySearchRuntime::new(&e.theme, e.state.settings.highlight.clone());

    for (line, col, snippet) in [(1, 1, "Title"), (3, 3, "# Title")] {
        if line > 1 {
            e.state.editor_buffer_mut().cursor = nit_core::Cursor::new(line - 1, col - 1);
            assert!(e.key(KeyCode::F(7)));
        }
        let origin = e.state.current_jump_entry();
        assert!(e.key(KeyCode::End));
        assert!(!e.draw(56, 14).contains("Title"));
        let find = KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL);
        assert!(!e.event(Event::Key(find)));
        let action = map_key_to_action(find, &e.state, &mut e.input).unwrap();
        apply_action(&mut e.state, action);
        e.state.fuzzy_search.query = "Title".into();
        e.state.fuzzy_search.match_results = vec![nit_core::SearchResultMatch {
            rel_path: "manual.md".into(),
            abs_path: path.clone(),
            line,
            col,
            snippet: snippet.into(),
            match_start: col - 1,
            match_len: 5,
        }];
        assert!(handle_fuzzy_search_key(
            &KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
            &mut e.state,
            &mut e.syntax,
            &mut runtime,
            &mut e.reader,
            Rect::new(0, 0, 56, 14),
        ));
        assert!(!e.state.fuzzy_search.open);
        assert_eq!(e.state.current_jump_entry(), origin);
        assert!(!e.reader.reading);
        assert!(!e.key(KeyCode::Char('i')));
    }
    runtime.shutdown();
}

#[test]
fn markdown_reader_does_not_steal_clicks_from_replacement_panes_before_redraw() {
    let mut e = Editor::new("hello");
    assert!(e.reader.reading);
    e.state.toggle_file_tree();
    assert!(!e.click(10, 4));
    assert!(e.state.tree_focused());
    e.state.center_tab = Some(nit_core::StationCenterTab::Editor);
    e.state
        .select_station_center(nit_core::StationCenterTab::Chat);
    assert!(!e.click(10, 4));
    assert_eq!(e.state.focus, PaneId::Notes);
    assert!(e.reader.reading);
}

impl Editor {
    fn mouse(&mut self, kind: MouseEventKind, column: u16, row: u16) -> bool {
        self.event(Event::Mouse(MouseEvent {
            kind,
            column,
            row,
            modifiers: KeyModifiers::NONE,
        }))
    }

    fn drag(&mut self, x: u16, y: u16) {
        assert!(self.mouse(MouseEventKind::Drag(MouseButton::Left), x, y));
    }

    fn up(&mut self, x: u16, y: u16) -> bool {
        self.mouse(MouseEventKind::Up(MouseButton::Left), x, y)
    }

    fn chord(&mut self, mods: KeyModifiers, code: KeyCode) {
        assert!(self.event(Event::Key(KeyEvent::new(code, mods))));
    }
}

#[test]
fn markdown_reader_wheel_keeps_visible_links_and_selection_in_document_coordinates() {
    let mut editor = Editor::new(&format!(
        "Top\n\nSome [linked](#last) text\n\n{}\n# Last",
        "more content\n\n".repeat(18)
    ));
    let source = editor.state.editor_buffer().cursor;
    assert!(editor.key(KeyCode::Char('n')));
    let link = editor.reader.page.point();
    let cursor = editor.reader.cursor().unwrap();
    assert!(editor.mouse(MouseEventKind::ScrollDown, 55, 5));
    assert_eq!(editor.reader.page.point(), link);
    assert_eq!(editor.reader.page.link(), Some("#last"));
    assert_eq!(editor.reader.cursor().unwrap().y, cursor.y - 1);
    assert!(editor.click(55, 5));
    assert_eq!(editor.reader.page.point(), link);
    assert!(editor.click(cursor.x, cursor.y - 1));
    editor.drag(cursor.x + 5, cursor.y - 1);
    assert!(editor.up(cursor.x + 5, cursor.y - 1));
    assert_eq!(
        editor.reader.page.selected_text().as_deref(),
        Some("linked")
    );
    assert!(editor.event(Event::Mouse(MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: 20,
        row: 5,
        modifiers: KeyModifiers::SHIFT,
    })));
    editor.draw(56, 14);
    assert!(editor.reader.cursor().is_none());
    assert!(editor.reader.page.link().is_none());
    assert_eq!(
        editor.reader.page.selected_text().as_deref(),
        Some("linked")
    );
    assert!(editor.key(KeyCode::Esc));
    assert!(editor.reader.page.selected_text().is_none());
    assert_eq!(editor.reader.cursor().unwrap().y, 1);
    assert!(editor.key(KeyCode::Down));
    assert_eq!(editor.reader.cursor().unwrap().y, 2);
    assert_eq!(editor.state.editor_buffer().cursor, source);
}

#[test]
fn markdown_reader_indicator_tracks_the_last_visible_page_across_reflow() {
    let mut editor = Editor::new(&"word ".repeat(120));
    let marker = |editor: &mut Editor, width, height| {
        let page = editor.draw(width, height);
        page.chars().position(|ch| ch == '█').map(|pos| {
            assert_eq!(pos % width as usize, width as usize - 1);
            pos / width as usize
        })
    };
    assert_eq!(marker(&mut editor, 42, 10), Some(1));
    assert!(editor.mouse(MouseEventKind::ScrollDown, 20, 2));
    assert_eq!(marker(&mut editor, 42, 10), Some(2));
    assert!(editor.key(KeyCode::End));
    assert_eq!(marker(&mut editor, 42, 10), Some(8));
    assert_eq!(marker(&mut editor, 27, 7), Some(5));
    assert!(editor.mouse(MouseEventKind::ScrollUp, 20, 2));
    assert_eq!(marker(&mut editor, 27, 7), Some(4));
    assert_eq!(marker(&mut editor, 92, 24), None);
}

#[test]
fn markdown_reader_default_preserves_explicit_edit_and_respects_source_jumps() {
    let mut e = Editor::new("note");
    assert!(e.reader.reading);
    assert!(e.key(KeyCode::F(7)));
    let first = std::mem::replace(
        e.state.editor_buffer_mut(),
        Buffer::from_str("empty.md", "", None),
    );
    e.draw(40, 10);
    assert!(!e.reader.reading);
    assert!(!e.key(KeyCode::Char('i')));
    *e.state.editor_buffer_mut() = Buffer::from_str("next.md", "title", None);
    assert!(e.key(KeyCode::Right)); // before the next frame
    assert!(e.reader.reading);
    assert_eq!(e.reader.page.point(), (0, 1));
    *e.state.editor_buffer_mut() = first;
    e.draw(40, 10);
    assert!(!e.reader.reading);
    let mut target = Buffer::from_str("search.md", "one\ntwo\nthree", None);
    target.go_to_line(3);
    *e.state.editor_buffer_mut() = target;
    e.draw(40, 10);
    assert!(!e.reader.reading);
    assert_eq!(e.state.editor_buffer().cursor.line, 2);
}

#[test]
fn markdown_reader_drag_copies_display_text_both_ways_without_mutating_source() {
    let source = "Hello **世**界 e\u{301}nd\n\nNext";
    let mut e = Editor::new(source);
    let x = e.reader.cursor().unwrap().x;
    let y = e.reader.cursor().unwrap().y;
    let initial = e.state.editor_buffer().cursor;
    assert!(e.click(x + 7, y)); // trailing cell of 世
    assert_eq!(e.reader.cursor().unwrap().x, x + 6);
    assert!(e.state.yank.is_none());
    e.drag(x + 11, y);
    assert_eq!(
        e.reader.page.selected_text().as_deref(),
        Some("世界 e\u{301}")
    );
    assert!(e.up(x + 11, y));
    assert_eq!(e.state.yank.as_deref(), Some("世界 e\u{301}"));
    assert!(e.click(x + 1, y + 2));
    e.drag(x + 6, y);
    assert!(e.up(x + 6, y));
    assert_eq!(e.state.yank.as_deref(), Some("世界 e\u{301}nd\n\nNe"));
    assert!(e.key(KeyCode::Esc));
    assert!(e.reader.reading);
    assert!(e.reader.page.selected_text().is_none());
    assert!(e.key(KeyCode::F(7)));
    let b = e.state.editor_buffer();
    assert_eq!(b.cursor, initial);
    assert_eq!(b.content_as_string(), source);
    assert!(!b.is_dirty());
    assert!(b.selection_range().is_none());
}

#[test]
fn markdown_reader_double_and_triple_click_copy_a_word_and_rejoin_wrapped_text() {
    let source = "Some clever words on a very long and winding road.";
    let mut e = Editor::new(source);
    e.draw(20, 10);
    let x = e.reader.cursor().unwrap().x + 7;
    for expected in [None, Some("clever"), Some(source)] {
        assert!(e.click(x, 1));
        assert!(e.up(x, 1));
        assert_eq!(e.state.yank.as_deref(), expected);
    }
}

#[test]
fn markdown_reader_link_click_is_distinct_from_drag_or_padding() {
    // The non-web scheme lets us test the activation path without an OS launch.
    let mut e = Editor::new("[two words](custom:demo)");
    let x = e.reader.cursor().unwrap().x;
    assert!(e.click(x + 10, 1));
    assert!(e.up(x + 10, 1));
    assert!(e.state.status.is_none());
    assert!(e.click(x + 1, 1));
    assert!(e.state.status.is_none());
    assert!(e.up(x + 1, 1));
    assert!(e.state.status.take().unwrap().contains("HTTP"));
    assert!(e.click(x + 4, 1));
    e.drag(x + 8, 1);
    e.drag(x + 4, 1);
    assert!(e.up(x + 4, 1));
    assert_eq!(e.state.yank.as_deref(), Some("w"));
    assert!(!e.state.status.take().unwrap().contains("HTTP"));
    assert!(e.click(x, 1));
    e.draw(80, 10);
    assert!(!e.up(x, 1));
    assert!(e.state.status.is_none());
}

#[test]
fn markdown_reader_keyboard_copy_omits_hidden_markup_and_code_borders() {
    let mut e = Editor::new(
        "# Title\n\nA [label](https://example.org)\n\n```sh\necho hello\n  echo world\n```",
    );
    e.chord(KeyModifiers::SHIFT, KeyCode::Right);
    assert_eq!(e.state.yank.as_deref(), Some("Ti"));
    e.chord(KeyModifiers::SUPER, KeyCode::Char('a'));
    let expected = "Title\n\nA label\n\necho hello\n  echo world";
    assert_eq!(e.state.yank.as_deref(), Some(expected));
    for (mods, key) in [
        (KeyModifiers::CONTROL, KeyCode::Char('c')),
        (KeyModifiers::SUPER, KeyCode::Char('c')),
        (KeyModifiers::CONTROL, KeyCode::Insert),
    ] {
        e.state.clear_yank_register();
        e.chord(mods, key);
        assert_eq!(e.state.yank.as_deref(), Some(expected));
    }
    assert!(e.reader.reading);
    assert_eq!(e.state.mode, Mode::Normal);
    assert!(!e.state.editor_buffer().is_dirty());
}

#[test]
fn markdown_reader_owns_only_its_drag_across_pane_boundaries() {
    let mut e = Editor::new("first\n\nsecond\n\nthird\n\nlast");
    e.draw(40, 5);
    assert!(!e.up(3, 1));
    assert!(e.click(2, 1));
    e.drag(90, 14);
    assert!(e.up(90, 14));
    assert_eq!(
        e.state.yank.as_deref(),
        Some("first\n\nsecond\n\nthird\n\nlast")
    );
    assert!(!e.up(90, 14));
}

#[test]
fn markdown_reader_preserves_cursor_column_across_short_rows() {
    let mut e = Editor::new("界xabc\n\nabcdef");
    assert!(e.key(KeyCode::Right));
    assert_eq!(e.reader.page.point(), (0, 2));
    assert!(e.key(KeyCode::Down));
    assert_eq!(e.reader.page.point(), (1, 0));
    assert!(e.key(KeyCode::Down));
    assert_eq!(e.reader.page.point(), (2, 2));
    assert!(e.key(KeyCode::Home));
    assert_eq!(e.reader.page.point(), (0, 0));
    assert!(e.key(KeyCode::End));
    assert_eq!(e.reader.page.point(), (2, 5));
}

#[test]
fn markdown_reader_blank_drag_preserves_clipboard_and_enter_follows_a_click() {
    let mut e = Editor::new("Some **bold** text");
    let x = e.reader.cursor().unwrap().x;
    assert!(e.click(x + 30, 1));
    e.drag(x + 36, 1);
    assert!(e.up(x + 36, 1));
    assert!(e.state.yank.is_none());
    assert!(e.click(x + 6, 1));
    assert!(e.up(x + 6, 1));
    assert!(e.key(KeyCode::Enter));
    assert_eq!(e.state.editor_buffer().cursor.col, 8);
    assert!(!e.reader.reading);
}

#[test]
fn markdown_reader_table_of_contents_follows_a_wrapped_heading_and_returns() {
    let mut e = Editor::new(
        "[Jump](#reading-just-this-section)\n\n## Intro\n\n## Reading just **this** section",
    );
    e.draw(16, 6);
    assert!(e.key(KeyCode::Char('o')));
    assert_eq!(e.reader.page.source(), 4);
    e.draw(40, 12);
    assert!(e.key(KeyCode::Backspace));
    assert_eq!(e.reader.page.link(), Some("#reading-just-this-section"));
    assert!(e.reader.reading);
}
