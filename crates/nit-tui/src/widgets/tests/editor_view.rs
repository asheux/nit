//! Tests for the editor view span builder: trailing-space padding, tab
//! expansion style propagation, and highlight snapshot versioning.

use super::*;
use nit_syntax::{EngineKind, HighlightSnapshot, LanguageId, SyntaxStatus};
use ratatui::style::Color;

/// Concatenate span contents into a plain string for visible-range assertions.
fn spans_to_string(spans: &[Span<'_>]) -> String {
    spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect::<Vec<_>>()
        .join("")
}

#[test]
fn build_spans_fills_trailing_spaces() {
    let line = "ab";
    let base = Style::default();
    let styles = vec![base; line.len()];
    let spans = build_spans(line, &styles, 0, 6, 4, base);
    let rendered = spans_to_string(&spans);
    let visible: String = rendered.chars().take(6).collect();
    assert_eq!(&visible[..2], "ab");
    assert!(visible.chars().skip(2).all(|ch| ch == ' '));
}

#[test]
fn editor_overflow_marker_tracks_wrapped_rows_and_preserves_the_last_text_cell() {
    use ratatui::{backend::TestBackend, Terminal};
    let theme = Theme::default();
    let mut term = Terminal::new(TestBackend::new(14, 5)).unwrap();
    let mut marker = |buffer: &Buffer| {
        term.draw(|frame| {
            render_editor(
                frame,
                frame.size(),
                buffer,
                None,
                None,
                PaneId::Editor,
                Mode::Normal,
                &theme,
                4,
            );
        })
        .unwrap();
        let screen = term.backend().buffer();
        assert_eq!(screen.get(13, 0).symbol(), "┐");
        assert_eq!(screen.get(13, 4).symbol(), "┘");
        assert_eq!(screen.get(12, 1).symbol(), "e");
        (1..=3).find(|&y| screen.get(13, y).symbol() == "█")
    };
    for (text, wrap) in [("abcde".repeat(7), true), (["abcde"; 7].join("\n"), false)] {
        let mut buffer = Buffer::from_str("source", &text, None);
        buffer.resize_editor_viewport(3, 5, 4, wrap);
        assert_eq!(marker(&buffer), Some(1));
        assert!(buffer.scroll_rows(2, 3));
        assert_eq!(marker(&buffer), Some(2));
        assert!(buffer.scroll_rows(999, 3));
        assert_eq!(marker(&buffer), Some(3));
        assert!(!buffer.scroll_rows(1, 3));
        assert!(buffer.scroll_rows(-1, 3));
        assert_eq!(marker(&buffer), Some(2));
        assert_eq!((buffer.cursor.line, buffer.cursor.col), (0, 0));
    }
    let mut buffer = Buffer::from_str("source", &"abcde".repeat(3), None);
    buffer.resize_editor_viewport(3, 5, 4, true);
    assert_eq!(marker(&buffer), None);
    buffer.move_end();
    buffer.ensure_visible();
    assert_eq!(marker(&buffer), Some(3));
}

#[test]
fn tab_expands_with_style() {
    let line = "a\tb";
    let base = Style::default();
    let tab_style = Style::default().fg(Color::Red);
    let styles = vec![base, tab_style, base];
    let spans = build_spans(line, &styles, 0, 8, 4, base);
    let mut found = false;
    for span in &spans {
        let text = span.content.as_ref();
        if text.chars().all(|ch| ch == ' ') && text.len() == 3 {
            found = true;
            assert_eq!(span.style, tab_style);
        }
    }
    assert!(found, "expected tab expansion span with tab style");
}

#[test]
fn plain_snapshot_version_matches() {
    let snapshot = HighlightSnapshot::plain(
        1,
        1,
        LanguageId::PlainText,
        EngineKind::Plain,
        SyntaxStatus::Ok(EngineKind::Plain),
        "",
    );
    assert_eq!(snapshot.version, 1);
}

#[test]
fn source_title_keeps_filename_dirty_mark_and_save_hint_on_one_border() {
    use ratatui::{buffer::Buffer as Screen, widgets::Widget};
    let render = |width, dirty| {
        let area = Rect::new(0, 0, width, 4);
        let mut screen = Screen::empty(area);
        source_block(
            &Theme::default(),
            true,
            "src/very/long/module/解析.rs",
            dirty,
            width,
            None,
        )
        .render(area, &mut screen);
        (0..width)
            .map(|x| screen.get(x, 0).symbol())
            .collect::<String>()
    };
    let wide = render(70, true);
    assert!(wide.contains("src/very/long/module/解") && wide.contains(".rs ●"));
    assert!(wide.ends_with("Ctrl+S SAVE ┐"));
    let narrow = render(19, true);
    assert!(narrow.contains('…') && narrow.contains(".rs ●"));
    assert!(!render(70, false).contains('●'));
}

#[test]
fn pane_focus_changes_border_color_and_keeps_single_line_edges() {
    use ratatui::{buffer::Buffer as Screen, style::Color, widgets::Widget};
    let theme = Theme {
        border: Color::Green,
        border_focused: Color::Magenta,
        ..Theme::default()
    };
    let area = Rect::new(0, 0, 18, 4);
    for (focused, color) in [(true, theme.border_focused), (false, theme.border)] {
        let mut screen = Screen::empty(area);
        editor_border(&theme, focused).render(area, &mut screen);
        for (x, y, glyph) in [(0, 0, "┌"), (17, 3, "┘"), (0, 1, "│"), (8, 3, "─")] {
            let cell = screen.get(x, y);
            assert_eq!(cell.symbol(), glyph);
            assert_eq!(cell.fg, color);
        }
    }
}

#[test]
fn clipping_tabs_and_wide_glyphs_preserves_visible_cell_alignment() {
    let base = Style::default();
    let text = "界a\tcafe\u{301}T界";
    let styles = vec![base; text.chars().count()];
    let rendered = spans_to_string(&build_spans(text, &styles, 1, 9, 4, base));
    assert!(rendered.starts_with(" a cafe\u{301}T "));
    assert!(!rendered.contains('界'));
}

#[test]
fn wrapped_gutter_cursor_and_highlights_follow_the_visible_source_range() {
    use nit_syntax::{HighlightGroup, LineSegment};
    use ratatui::{backend::TestBackend, Terminal};
    let text = "hello world again\nnext";
    let mut snapshot = HighlightSnapshot::plain(
        1,
        1,
        LanguageId::PlainText,
        EngineKind::Plain,
        SyntaxStatus::Ok(EngineKind::Plain),
        text,
    );
    snapshot.per_line[0].push(LineSegment {
        start: 0,
        end: 17,
        group: HighlightGroup::Emphasis,
    });
    let mut buffer = Buffer::from_str("words.md", text, None);
    let theme = Theme::default();
    let mut term = Terminal::new(TestBackend::new(14, 5)).unwrap();
    buffer.resize_editor_viewport(3, 5, 4, true);
    buffer.cursor.col = 5;
    buffer.set_selection_anchor();
    buffer.cursor.col = 13;
    for scroll in [0, 1] {
        buffer.scroll_rows(scroll, 3);
        let mut cursor = None;
        term.draw(|frame| {
            cursor = render_editor(
                frame,
                frame.size(),
                &buffer,
                Some(&snapshot),
                None,
                PaneId::Editor,
                Mode::Visual,
                &theme,
                4,
            );
        })
        .unwrap();
        let screen = term.backend().buffer();
        let row = |y| {
            (1..13)
                .map(|x| screen.get(x, y).symbol())
                .collect::<String>()
        };
        let y = 2 - scroll as u16;
        if scroll == 0 {
            assert_eq!(row(1), "   1 │ hello");
        } else {
            assert_eq!(row(3), "   2 │ next ");
        }
        assert_eq!(row(y), "     │ world");
        assert_eq!(row(y + 1), "     │ again");
        assert!(screen.get(8, y).modifier.contains(Modifier::ITALIC));
        assert_eq!(screen.get(7, y).bg, theme.selection_bg);
        assert_eq!(screen.get(9, y + 1).bg, theme.selection_bg);
        assert_ne!(screen.get(10, y + 1).bg, theme.selection_bg);
        let caret = cursor.unwrap();
        assert_eq!((caret.x, caret.y), (9, y + 1));
    }
}

#[test]
fn long_wrapped_paragraph_allocates_styles_only_for_visible_text() {
    let mut buffer = Buffer::from_str("long.md", &"word ".repeat(20_000), None);
    buffer.resize_editor_viewport(4, 20, 4, true);
    let (data, err) = collect_line_data(
        &buffer,
        None,
        None,
        &Theme::default(),
        Color::Black,
        0,
        4,
        1,
        &[],
        false,
    );
    assert!(err.is_none());
    assert_eq!(data.len(), 1);
    assert_eq!(data[0].wrapped.len(), 4);
    assert_eq!(VisibleStyles::new(&data[0]).cells.len(), 80);
}

#[test]
fn markdown_table_colors_only_visible_source_glyphs_in_each_cell() {
    use nit_syntax::{HighlightGroup, LineSegment};
    use ratatui::{backend::TestBackend, Terminal};

    let body = "| AAAA BBBB CCCC DDDD EEEE FFFF | x\tZ |";
    let text = format!("| Key | Value |\n| --- | --- |\n{body}");
    let mut buffer = Buffer::from_str("data.md", &text, Some("data.md".into()));
    buffer.resize_editor_viewport(8, 26, 4, true);
    buffer.cursor.line = 2;
    buffer.cursor.col = body.find('A').unwrap();
    let mut snapshot = HighlightSnapshot::plain(
        1,
        1,
        LanguageId::PlainText,
        EngineKind::Plain,
        SyntaxStatus::Ok(EngineKind::Plain),
        &text,
    );
    let start = body.find('Z').unwrap();
    snapshot.per_line[2].push(LineSegment {
        start,
        end: start + 1,
        group: HighlightGroup::Emphasis,
    });

    let theme = Theme::default();
    let mut term = Terminal::new(TestBackend::new(35, 10)).unwrap();
    for mode in [Mode::Normal, Mode::Visual] {
        if mode == Mode::Visual {
            buffer.set_selection_anchor();
            buffer.cursor.col = body.rfind('F').unwrap();
        }
        term.draw(|frame| {
            render_editor(
                frame,
                frame.size(),
                &buffer,
                Some(&snapshot),
                None,
                PaneId::Editor,
                mode,
                &theme,
                4,
            )
            .expect("visible table cursor");
        })
        .unwrap();
        let screen = term.backend().buffer();
        let find = |symbol: &str| {
            (1..9)
                .flat_map(|y| (8..34).map(move |x| (x, y)))
                .find(|&(x, y)| screen.get(x, y).symbol() == symbol)
                .unwrap()
        };
        let (k, header) = find("K");
        assert!(screen.get(k, header).modifier.contains(Modifier::BOLD));
        let (a, first) = find("A");
        let (f, last) = find("F");
        let (z, right) = find("Z");
        assert!(first < last && first == right);
        assert!((8..34).all(|x| screen.get(x, right).symbol() != "\t"));
        assert!(screen.get(z, right).modifier.contains(Modifier::ITALIC));
        // F comes between A and Z in the source, but is on a different
        // screen row. Selecting the left column must leave Z untouched.
        if mode == Mode::Normal {
            assert_eq!(screen.get(a, first).bg, theme.cursor_line_bg);
            assert_eq!(screen.get(z, right).bg, theme.cursor_line_bg);
            assert_eq!(screen.get(f, last).bg, theme.editor_background);
        } else {
            assert_eq!(screen.get(a, first).bg, theme.selection_bg);
            assert_eq!(screen.get(f, last).bg, theme.selection_bg);
            assert_eq!(screen.get(z, right).bg, theme.editor_background);
            assert_eq!(
                buffer.yank_selection().as_deref(),
                Some("AAAA BBBB CCCC DDDD EEEE FFFF")
            );
        }
    }
}

#[test]
fn scratchpad_colors_only_editable_markers_and_respects_selection() {
    use ratatui::{backend::TestBackend, Terminal};
    let mut notes = Buffer::from_str(
        "notes",
        "# Plan\n- [ ] Buy milk\n- [x] Ship\n  * Review",
        None,
    );
    notes.resize_editor_viewport(5, 24, 4, true);
    let theme = Theme::default();
    let mut term = Terminal::new(TestBackend::new(31, 5)).unwrap();
    for selected in [false, true] {
        if selected {
            notes.cursor.line = 1;
            notes.cursor.col = 2;
            notes.set_selection_anchor();
            notes.cursor.col = 5;
        }
        term.draw(|f| {
            render_buffer(
                f,
                f.size(),
                &notes,
                None,
                None,
                PaneId::JobOutput,
                PaneId::JobOutput,
                "Scratchpad",
                &theme,
                4,
                true,
                Mode::Insert,
                None,
            );
        })
        .unwrap();
        let screen = term.backend().buffer();
        assert_eq!(screen.get(7, 0).fg, theme.hl.heading);
        assert_eq!(screen.get(9, 1).symbol(), "[");
        assert_eq!(screen.get(10, 2).fg, theme.success);
        assert_eq!(screen.get(9, 3).fg, theme.accent);
        assert_eq!(screen.get(13, 2).fg, theme.foreground);
        if selected {
            assert_eq!(screen.get(9, 1).bg, theme.selection_bg);
        } else {
            assert_eq!(screen.get(9, 1).fg, theme.diff_modified);
        }
    }
}
