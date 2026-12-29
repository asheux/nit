use super::{Buffer, EditorRow};
use crate::viewport::display_glyphs;

fn editor(text: &str) -> Buffer {
    Buffer::from_str("notes.md", text, Some("notes.md".into()))
}

#[test]
fn markdown_table_source_positions_survive_reflow_and_plain_wrap_fallback() {
    let source = concat!(
        "  | Key | Value | Right |  \r\n",
        "| :--- | :---: | ---: |\r\n",
        "|  界e\u{301}👩‍💻  | x\\|y and `p|q` | a\tZ |\r\n",
        "|| |   |\r\n",
        "Long key with words | other side wraps too | 42",
    );
    let mut b = editor(source);
    for (width, tab, aligned) in [
        (12, 4, false),
        (30, 4, true),
        (30, 8, false),
        (40, 8, true),
        (100, 4, true),
    ] {
        b.resize_editor_viewport(64, width, tab, true);
        let tab = usize::from(tab);
        for (line, text) in source.lines().enumerate() {
            b.cursor.line = line;
            b.move_end();
            b.ensure_visible();
            let rows: Vec<_> = b.wrapped_rows(line, text).collect();
            assert_eq!(
                matches!(rows[0], EditorRow::Table(_)),
                aligned,
                "{width} {tab}"
            );
            // Two different cells can wrap independently on the same screen
            // row. Locate each source grapheme by membership, not row order.
            let end = text.chars().count();
            let positions = display_glyphs(text, tab).map(|g| g.char_index).chain([end]);
            for col in positions {
                let mut containing = rows.iter().filter(|row| row.contains(col));
                let row = containing.next().expect("source position belongs to a row");
                assert!(containing.next().is_none(), "{line}:{col} appears twice");
                let x = row.cell_at(text, tab, col);
                assert!(x <= width, "{width} {line}:{col}");
                assert_eq!(row.char_at(text, tab, x), col, "{width} {line}:{col}");
                if col == end {
                    let y = b.cursor_screen_row().expect("visible end caret");
                    assert_eq!(b.wrapped_hit(y, x), (line, col));
                }
            }
            for row in &rows {
                let EditorRow::Table(part) = row else {
                    continue;
                };
                for glyph in &part.glyphs {
                    let Some(src) = &glyph.source else { continue };
                    assert!(glyph.column + glyph.width <= width + 1);
                    for scalar in src.clone() {
                        assert_eq!(row.cell_at(text, tab, scalar), glyph.column);
                    }
                    if glyph.text(text) == "\t" {
                        // In the right-aligned cell "a\tZ", the tab starts
                        // one cell after the start of the source body.
                        assert_eq!(glyph.width, tab - 1);
                    }
                    for x in glyph.column..glyph.column + glyph.width {
                        assert_eq!(row.char_at(text, tab, x), src.start);
                    }
                }
            }
        }
    }
    assert_eq!(b.content_as_string(), source);
    assert!(!b.is_dirty());
}

#[test]
fn markdown_table_edits_and_undo_refresh_other_rows() {
    let source = "A | B\n---|---\nx | y";
    let mut b = editor(source);
    b.resize_editor_viewport(6, 40, 4, true);
    let header_b = |b: &Buffer| {
        let row = b.wrapped_rows(0, "A | B").next().unwrap();
        matches!(row, EditorRow::Table(_)).then(|| row.cell_at("A | B", 4, 4))
    };
    let original = header_b(&b).unwrap();
    b.cursor.line = 2;
    b.insert_str("longer key ");
    assert!(header_b(&b).unwrap() > original);
    assert!(b.undo());
    assert_eq!(header_b(&b), Some(original));
    b.cursor.line = 1;
    b.insert_char('!');
    assert_eq!(header_b(&b), None);
    assert!(b.undo());
    assert_eq!(header_b(&b), Some(original));
    assert_eq!(b.content_as_string(), source);
}

#[test]
fn markdown_table_refresh_uses_new_source_before_positioning_the_caret() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("rules.md");
    let mut b = Buffer::from_str(
        "rules.md",
        "Long Header | Value\n---|---\nx|y",
        Some(file.clone()),
    );
    b.resize_editor_viewport(4, 48, 4, true);
    b.move_end();
    std::fs::write(&file, "a|b\n---|---\nx|y").unwrap();
    assert!(b.reload_from_disk());
    assert_eq!(b.cursor.col, 3);
    assert_eq!(b.cursor_screen_row(), Some(0));
    let row = b.wrapped_rows(0, "a|b").next().unwrap();
    assert_eq!(row.cell_at("a|b", 4, 2), 8);
}

#[test]
fn markdown_table_rename_reanchors_deep_continuations() {
    let source = format!("Name|Rule\n---|---\nKey|{}", "word ".repeat(20));
    let mut b = editor(&source);
    b.resize_editor_viewport(2, 18, 4, true);
    b.cursor.line = 2;
    b.move_end();
    b.viewport_top_on_cursor();
    assert!(b.wrap_offset().unwrap() > 7);
    b.follow_rename("notes.txt".into());
    assert!(b.cursor_screen_row().is_some());
    assert!(matches!(
        b.wrapped_rows(0, "Name|Rule").next(),
        Some(EditorRow::Text(_))
    ));
    b.set_path("notes.MARKDOWN".into());
    assert!(b.cursor_screen_row().is_some());
    assert!(matches!(
        b.wrapped_rows(0, "Name|Rule").next(),
        Some(EditorRow::Table(_))
    ));
}

#[test]
fn invisible_glyphs_do_not_capture_clicks_on_adjacent_text_or_the_end_caret() {
    let line = "\u{200b}X|Y\u{200b}";
    let mut b = editor(&format!("A|B\n---|---\n{line}"));
    b.resize_editor_viewport(5, 24, 4, true);
    let row = b.wrapped_rows(2, line).next().unwrap();
    for col in [1, 5] {
        let x = row.cell_at(line, 4, col);
        assert_eq!(row.char_at(line, 4, x), col);
    }
}

#[test]
fn incremental_table_edits_match_a_fresh_document() {
    // Exercise every insertion and deletion point, including an escaped
    // separator, a multi-byte character, both table edges and nearby prose.
    let source = "Title\n| K | Long |\n|---|---:|\n| 界 | a\\|b |\n| i | 3 |\nTail";
    let mut original = editor(source);
    original.resize_editor_viewport(16, 28, 4, true);
    let table = |b: &Buffer, i, text: &str| b.table_rows(i, text, 28, 4);
    assert!(table(&original, 1, "| K | Long |").is_some());
    for (line, s) in source.lines().enumerate() {
        for col in 0..=s.chars().count() {
            for added in ["", "|", "xλ", ":", "    ", "`", "\\", "~~~", "\n"] {
                let mut b = original.clone();
                b.cursor.line = line;
                b.cursor.col = col;
                if added.is_empty() {
                    b.delete_forward();
                } else {
                    b.insert_str(added);
                }
                let text = b.content_as_string();
                let mut fresh = editor(&text);
                fresh.resize_editor_viewport(16, 28, 4, true);
                for (i, row) in text.lines().enumerate() {
                    assert_eq!(
                        table(&b, i, row),
                        table(&fresh, i, row),
                        "{line}:{col} {added:?} on {i}"
                    );
                }
            }
        }
    }
}
