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
    assert!(editor.draw(48, 12).contains("Switch to reading view"));
    let hint = editor.reader.hint_rect.unwrap();
    assert!(editor.click(hint.x + 2, hint.y + 1));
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
    *editor.state.editor_buffer_mut() = Buffer::from_str("second.md", "", None);
    assert!(editor.draw(30, 10).contains("Markdown"));
    editor.reader.hint_until = Some(Instant::now());
    assert!(editor.reader.expire_hint());
    assert!(!editor.draw(30, 10).contains("Markdown"));
    assert!(!editor.key(KeyCode::Char('i')));
}

#[test]
fn markdown_reader_shows_pending_edits_preserves_caret_and_blocks_input() {
    let mut e = Editor::new("# Draft\r\n\r\nBody");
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
    assert!(e.key(KeyCode::F(7)));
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
    assert!(e.key(KeyCode::F(7)));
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
    assert!(e.key(KeyCode::F(7)));
    assert!(!e.reader.reading);
    assert!(e.state.status.as_deref().unwrap().contains("1 MiB"));
    assert!(!e.key(KeyCode::Char('i')));
}
