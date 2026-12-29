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
fn divider_end_follows_generated_dashes_without_a_closing_pipe() {
    let mut b = editor("A|Description\n---|---\na|b");
    b.resize_editor_viewport(3, 50, 4, true);
    b.cursor.line = 1;
    b.move_end();
    b.ensure_visible();
    let text = "---|---";
    let row = b.wrapped_rows(1, text).next().unwrap();
    let EditorRow::Table(part) = &row else {
        panic!("expected an aligned divider");
    };
    let last = part.glyphs.last().unwrap();
    assert!(last.source.is_none());
    let edge = last.column + last.width;
    assert_eq!(row.cell_at(text, 4, text.len()), edge);
    assert_eq!(b.wrapped_hit(1, edge), (1, text.len()));
}

#[test]
fn table_carets_and_clicks_round_trip_across_pipe_and_padding_variants() {
    fn check(source: &str) {
        let mut b = editor(source);
        for width in [20, 50] {
            b.resize_editor_viewport(20, width, 4, true);
            for (line, text) in source.lines().enumerate() {
                b.cursor.line = line;
                b.move_end();
                b.ensure_visible();
                let end = text.chars().count();
                let rows: Vec<_> = b.wrapped_rows(line, text).collect();
                assert!(matches!(rows[0], EditorRow::Table(_)), "{width} {source:?}");
                let mut containing = rows.iter().filter(|r| r.contains(end));
                let row = containing.next().unwrap();
                assert!(containing.next().is_none());
                let y = b.cursor_screen_row().unwrap();
                let x = row.cell_at(text, 4, end);
                assert!(x <= width);
                assert_eq!(b.wrapped_hit(y, x), (line, end), "{width} {text:?}");
                assert_eq!(b.wrapped_hit(y, width), (line, end), "{width} {text:?}");
                for row in &rows {
                    for x in 0..=width {
                        let col = row.char_at(text, 4, x);
                        assert!(row.contains(col), "{width} {text:?} {x}");
                        let caret = row.cell_at(text, 4, col);
                        assert_eq!(row.char_at(text, 4, caret), col, "{width} {text:?} {x}");
                    }
                }
            }
        }
    }

    for left in ["", "|", "  | "] {
        for right in ["", " ", "|", " |  "] {
            for rule in ["---", ":---", "---:", ":---:"] {
                check(&format!(
                    "{left}A|Description{right}\n{left}---|{rule}{right}\n{left}界|abc def ghi jkl mno{right}"
                ));
            }
        }
    }
    check("A|Description\n|---|---\n||a long wrapped line|\nempty||\n|a|b |  ");
}

#[test]
fn empty_cell_clicks_insert_between_the_pipes_and_vertical_motion_keeps_its_goal() {
    let text = "|1||3|";
    let mut b = editor(&format!("|A|B|C|\n|---|---|---|\n{text}"));
    b.resize_editor_viewport(6, 40, 4, true);
    let row = b.wrapped_rows(2, text).next().unwrap();
    let left = row.cell_at(text, 4, 2);
    let right = row.cell_at(text, 4, 3);
    assert!(right > left + 1);
    assert_eq!(b.wrapped_hit(2, left), (2, 2));
    for x in left + 1..=right {
        assert_eq!(b.wrapped_hit(2, x), (2, 3));
    }
    b.cursor.line = 1;
    b.cursor.col = 5;
    b.move_down();
    assert_eq!((b.cursor.line, b.cursor.col), (2, 3));
    b.move_up();
    assert_eq!((b.cursor.line, b.cursor.col), (1, 5));

    (b.cursor.line, b.cursor.col) = b.wrapped_hit(2, left + 1);
    b.insert_char('X');
    assert_eq!(b.line_as_string(2), "|1|X|3|");
}

#[test]
fn alignment_padding_targets_the_cell_after_the_separator() {
    let text = "x|y|z";
    let mut b = editor(&format!("A|Centered|Rightmost\n---|:---:|---:\n{text}"));
    b.resize_editor_viewport(6, 40, 4, true);
    let row = b.wrapped_rows(2, text).next().unwrap();
    for col in [2, 4] {
        let pipe = row.cell_at(text, 4, col - 1);
        let letter = row.cell_at(text, 4, col);
        assert!(letter > pipe + 1);
        for x in pipe + 1..=letter {
            assert_eq!(b.wrapped_hit(2, x), (2, col));
        }
    }
}

#[test]
fn continuation_clicks_respect_cell_boundaries_and_stay_on_the_visible_row() {
    let text = "|abcdefghi|abcde|";
    let mut b = editor(&format!("|A|B|\n|---|---:|\n{text}"));
    b.resize_editor_viewport(6, 15, 4, true);
    let row = b.wrapped_rows(2, text).next().unwrap();
    let pipe = row.cell_at(text, 4, 10);
    // The second cell has only 'e' on the first continuation and no
    // text on the second. The latter should land at the end of 'ghi'.
    assert_eq!(b.wrapped_hit(3, pipe + 1), (2, 15));
    assert_eq!(b.wrapped_hit(4, pipe + 1), (2, 9));

    let mut b = editor("|A|B|\n|---|---:|\n|abcd|abcdefghi|");
    b.resize_editor_viewport(6, 15, 4, true);
    // The guide itself has 'd' on the left and 'efgh' closer on the right.
    assert_eq!(b.wrapped_hit(3, pipe), (2, 10));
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
fn markdown_style_reanchors_wrapped_tables_and_preserves_manual_scroll_on_redraw() {
    let source = format!("Name|Rule\n---|---\nKey|{}", "word ".repeat(20));
    let mut b = editor(&source);
    b.resize_editor_viewport(2, 18, 4, true);
    b.cursor.line = 2;
    b.move_end();
    b.viewport_top_on_cursor();
    let col = b.cursor.col;
    let aligned = b.wrap_offset().unwrap();
    assert!(aligned > 7);

    b.set_markdown_style(false);
    assert!(b.is_markdown());
    assert!(b.table_rows(0, "Name|Rule", 18, 4).is_none());
    assert!(b.wrap_offset().unwrap() < aligned);
    assert!(b.cursor_screen_row().is_some());
    assert!(b.scroll_rows(-3, 2));
    let scrolled = b.wrap_offset();
    b.set_markdown_style(false);
    assert_eq!(b.wrap_offset(), scrolled);
    b.set_markdown_style(true);
    assert!(b.table_rows(0, "Name|Rule", 18, 4).is_some());
    assert!(b.cursor_screen_row().is_some());
    assert_eq!((b.cursor.line, b.cursor.col), (2, col));
    assert_eq!(b.content_as_string(), source);
    assert!(!b.is_dirty());

    b.resize_editor_viewport(2, 18, 4, false);
    b.set_markdown_style(false);
    b.set_markdown_style(true);
    assert_eq!(b.wrap_offset(), None);
}

#[test]
fn markdown_tables_exclude_lone_cr_from_visible_caret_positions() {
    let source = "A|B\r---|---\r界|y\r";
    let mut b = editor(source);
    b.resize_editor_viewport(5, 30, 4, true);
    for (line, text) in source.split_terminator('\r').enumerate() {
        b.cursor.line = line;
        b.move_end();
        let end = text.chars().count();
        assert_eq!(b.cursor.col, end);
        let row = b.wrapped_rows(line, text).next().unwrap();
        assert!(matches!(row, EditorRow::Table(_)));
        assert_eq!(b.wrapped_hit(line, row.cell_at(text, 4, end)), (line, end));
    }
    assert_eq!(b.content_as_string(), source);
}

#[test]
fn editing_list_fences_refreshes_tables_inside_and_after_the_block() {
    let mut b = editor("- ``md\n  A|B\n  ---|---\n  ```\nX|Y\n---|---");
    b.resize_editor_viewport(8, 40, 4, true);
    let tables = |b: &Buffer| {
        (
            b.table_rows(1, "  A|B", 40, 4).is_some(),
            b.table_rows(4, "X|Y", 40, 4).is_some(),
        )
    };
    assert_eq!(tables(&b), (true, false));
    b.cursor.col = 2;
    b.insert_char('`');
    assert_eq!(tables(&b), (false, true));
    b.cursor.col = 1;
    b.delete_forward();
    assert_eq!(tables(&b), (true, false));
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

#[test]
fn pasted_table_keeps_the_caret_at_the_end_of_the_last_row() {
    let mut b = editor("");
    b.resize_editor_viewport(12, 24, 4, true);
    let source = "Name|City\r---|---\rMira|京都";
    b.insert_str(source);
    assert_eq!((b.cursor.line, b.cursor.col), (2, 7));
    b.insert_char('!');
    assert_eq!(b.content_as_string(), format!("{source}!"));
    let text = "Mira|京都!";
    let row = b.wrapped_rows(2, text).next().unwrap();
    assert!(matches!(row, EditorRow::Table(_)));
    assert_eq!(b.wrapped_hit(2, row.cell_at(text, 4, 8)), (2, 8));
}

#[test]
fn cell_padding_and_separators_do_not_split_graphemes() {
    for line in ["a| \u{301}b", "a|\u{301}b", "a\u{600}|b", "a\u{600} |b"] {
        let mut b = editor(&format!("A|B\n---|---\n{line}"));
        b.resize_editor_viewport(5, 24, 4, true);
        let row = b.wrapped_rows(2, line).next().unwrap();
        for glyph in display_glyphs(line, 4) {
            let x = row.cell_at(line, 4, glyph.char_index);
            for i in 0..glyph.text.chars().count() {
                assert_eq!(row.cell_at(line, 4, glyph.char_index + i), x, "{line:?}");
            }
        }
    }
}

#[test]
fn editing_a_cr_table_preserves_row_breaks_and_source_positions() {
    let source = "Key|Value\r---|---\ra|b\rc|d";
    let mut b = editor(source);
    b.resize_editor_viewport(10, 24, 4, true);
    b.cursor.line = 2;
    b.open_line_above();
    assert_eq!(b.content_as_string(), "Key|Value\r---|---\r\ra|b\rc|d");
    assert!(b.undo());
    let row = b.yank_line();
    assert_eq!(row, "a|b\r");
    b.paste_line_below(&row);
    assert_eq!(b.content_as_string(), "Key|Value\r---|---\ra|b\ra|b\rc|d");
    assert_eq!(b.delete_line(), row);
    assert_eq!(b.content_as_string(), source);
    b.paste_line_above(&row);
    assert_eq!(b.content_as_string(), "Key|Value\r---|---\ra|b\ra|b\rc|d");
}
