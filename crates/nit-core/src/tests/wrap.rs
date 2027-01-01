use super::Buffer;
use crate::viewport::wrap_rows;

fn editor(text: &str, height: usize, width: usize) -> Buffer {
    let mut b = Buffer::from_str("reader.md", text, None);
    b.resize_editor_viewport(height, width, 4, true);
    b
}

#[test]
fn wrap_prefers_words_and_hangs_markdown_without_orphan_markers() {
    let layout = |s: &str, width| {
        wrap_rows(s, width, 4, false)
            .map(|row| {
                let visible: String = row.glyphs(s, 4).map(|g| g.text).collect();
                (row.padding, visible)
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        layout("hello world", 5),
        [(1, "hello".into()), (0, " world".into())]
    );
    assert_eq!(
        layout("one two three", 10),
        [(1, "one two ".into()), (1, "three".into())]
    );
    assert_eq!(
        layout("Try well-known", 11),
        [(1, "Try ".into()), (1, "well-known".into())]
    );
    assert_eq!(
        layout("See a/b/cdefghijk", 11),
        [(1, "See a/b/".into()), (1, "cdefghijk".into())]
    );
    assert_eq!(
        layout("cost 10\u{a0}USD", 8),
        [(1, "cost ".into()), (1, "10\u{a0}USD".into())]
    );
    assert_eq!(
        layout("- abcdefghijkl", 8),
        [(1, "- abcdef".into()), (3, "ghijkl".into())]
    );
    for (prefix, indent) in [
        ("  ", 2),
        ("- ", 2),
        ("> ", 2),
        ("  1. ", 5),
        ("- [x] ", 6),
        ("> - ", 4),
        ("\t", 4),
    ] {
        let rows = layout(&format!("{prefix}Here are some words to wrap."), 20);
        assert!(rows.len() > 1);
        assert_eq!(rows[1].0, indent + 1, "{prefix:?}");
    }
}

#[test]
fn wrap_preserves_all_source_cells_and_graphemes_at_every_width() {
    for text in [
        "",
        "  ",
        "hello world",
        "- [x] a very long list item",
        "界e\u{301}👩‍💻a\tb🇰🇪",
        "aa\t\tbc def",
        "https://example.org/abc-def?q=1&x=2",
    ] {
        for width in 1..=32 {
            for tab in [1, 3, 4, 8] {
                let mut recovered = String::new();
                let rows: Vec<_> = wrap_rows(text, width, tab, true)
                    .take(text.chars().count() + 2)
                    .collect();
                assert!(rows.len() <= text.chars().count() + 1);
                for row in &rows {
                    for glyph in row.glyphs(text, tab) {
                        assert_eq!(glyph.char_index, recovered.chars().count());
                        assert!(glyph.column <= width, "{text:?} width {width} tab {tab}");
                        assert_eq!(row.char_at(text, tab, glyph.column), glyph.char_index);
                        assert_eq!(row.cell_at(text, tab, glyph.char_index), glyph.column);
                        recovered.push_str(glyph.text);
                    }
                }
                assert_eq!(recovered, text);
                for col in 0..=text.chars().count() {
                    assert_eq!(rows.iter().filter(|r| r.contains(col)).count(), 1);
                }
                let caret = rows.last().unwrap();
                assert!(caret.cell_at(text, tab, text.chars().count()) <= width);
            }
        }
    }
}

#[test]
fn wrap_reanchors_after_enter_backspace_and_exact_width_caret() {
    let mut b = editor("abcdefghijkl", 2, 4);
    b.cursor.col = 8;
    b.ensure_visible();
    assert_eq!(b.wrap_offset(), Some(1));
    b.move_up();
    assert_eq!(b.cursor.col, 4);
    b.insert_newline();
    b.ensure_visible();
    assert_eq!(b.wrap_offset(), Some(0));
    assert_eq!(b.cursor_screen_row(), Some(1));
    assert_eq!(b.wrapped_hit(1, 1), (1, 0));
    b.viewport_top_on_cursor();
    b.backspace();
    b.ensure_visible();
    assert_eq!(b.viewport.offset_line, 0);
    assert_eq!(b.content_as_string(), "abcdefghijkl");

    let mut b = editor("abcd\nfoo", 2, 4);
    b.move_end();
    b.viewport_top_on_cursor();
    assert_eq!(b.wrap_offset(), Some(1));
    b.move_down();
    b.ensure_visible();
    assert_eq!(b.cursor_screen_row(), Some(1));
    assert_eq!(b.wrapped_hit(0, 1), (0, 0));
    assert_eq!(b.wrapped_hit(1, 1), (1, 0));
}

#[test]
fn wrap_visual_motions_and_file_jumps_keep_separate_columns() {
    let mut b = editor("abcdefghijkl\nabcdefghijkl", 3, 4);
    b.cursor.col = 9;
    b.go_to_bottom();
    b.move_up();
    assert_eq!((b.cursor.line, b.cursor.col), (1, 5));
    b.center_viewport_on_cursor();
    assert_eq!(b.cursor_screen_row(), Some(1));
    b.move_viewport_top();
    assert_eq!((b.cursor.line, b.cursor.col), (1, 1));
    b.move_viewport_bottom();
    assert_eq!(b.cursor.col, 9);
    b.page_up(3);
    b.ensure_visible();
    assert_eq!((b.cursor.line, b.cursor.col), (0, 9));
    assert_eq!(b.cursor_screen_row(), Some(2));
    b.page_down(3);
    b.ensure_visible();
    assert_eq!(b.cursor_screen_row(), Some(2));
    let mut b = editor("a\nb\n", 4, 80);
    b.scroll_half_page_down();
    assert_eq!(b.cursor.line, 1);
}

#[test]
fn resizing_keeps_the_first_visible_words_with_a_visible_caret() {
    let mut b = editor("0123456789".repeat(10).as_str(), 3, 5);
    b.cursor.col = 46;
    b.ensure_visible();
    b.center_viewport_on_cursor();
    assert_eq!(b.wrapped_hit(0, 1), (0, 40));
    b.resize_editor_viewport(6, 5, 4, true);
    assert_eq!(b.wrapped_hit(0, 1), (0, 40));
    b.resize_editor_viewport(6, 8, 4, true);
    assert_eq!(b.wrapped_hit(0, 1), (0, 40));
    assert_eq!(b.cursor_screen_row(), Some(0));
    // Shrinking the screen still prioritizes the caret.
    b.resize_editor_viewport(1, 3, 4, true);
    assert_eq!(b.cursor_screen_row(), Some(0));
    b.center_viewport_on_cursor();
    assert_eq!(b.cursor_screen_row(), Some(0));
    assert_eq!(b.wrapped_hit(0, 2), (0, 46));
}

#[test]
fn resizing_a_manually_scrolled_editor_preserves_the_view_and_fills_the_last_page() {
    let text = (0..20)
        .map(|n| format!("line {n}"))
        .collect::<Vec<_>>()
        .join("\n");
    for wrap in [false, true] {
        let mut b = Buffer::from_str("notes.md", &text, None);
        b.resize_editor_viewport(4, 20, 4, wrap);
        assert!(b.scroll_rows(7, 4));
        b.resize_editor_viewport(6, 30, 4, wrap);
        assert_eq!(b.viewport.offset_line, 7);
        assert_eq!(b.cursor_screen_row(), None);
        assert!(b.scroll_rows(100, 6));
        b.resize_editor_viewport(9, 20, 4, wrap);
        assert_eq!(b.viewport.offset_line, 11);
        assert!(!b.scroll_rows(1, 9));
        assert!(b.scroll_rows(-1, 9));
        assert_eq!(b.viewport.offset_line, 10);
        assert_eq!((b.cursor.line, b.cursor.col), (0, 0));
        b.resize_editor_viewport(24, 20, 4, wrap);
        assert_eq!(b.viewport.offset_line, 0);
    }
    let mut b = editor(&"abcdef".repeat(10), 3, 6);
    assert!(b.scroll_rows(99, 3));
    assert_eq!(b.wrap_offset(), Some(7));
    b.resize_editor_viewport(4, 12, 4, true);
    assert_eq!(b.wrap_offset(), Some(1));
    assert_eq!(b.wrapped_hit(0, 1), (0, 12));
}

#[test]
fn wrap_scroll_anchor_selection_and_toggle_do_not_edit_the_file() {
    let source = "0123456789012345678901234567890123456789\r\nlast";
    let mut b = editor(source, 2, 5);
    assert!(b.scroll_rows(4, 2));
    let (line, anchor) = b.wrapped_hit(0, 1);
    assert_eq!((line, anchor), (0, 20));
    b.resize_editor_viewport(2, 9, 4, true);
    assert_eq!(b.wrapped_hit(0, 1), (0, 18));
    b.cursor.col = 20;
    b.set_selection_anchor();
    b.move_down();
    b.ensure_visible();
    let selected = b.yank_selection();
    assert_eq!(selected.as_deref(), Some("0123456789"));
    b.resize_editor_viewport(2, 9, 4, false);
    assert!(b.viewport.offset_col > 0);
    b.resize_editor_viewport(2, 9, 4, true);
    assert_eq!(b.viewport.offset_col, 0);
    assert_eq!(b.yank_selection(), selected);
    assert_eq!(b.content_as_string(), source);
    assert!(!b.is_dirty());
}
