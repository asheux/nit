use super::*;

fn wrap(line: Line<'static>, width: usize) -> Vec<Line<'static>> {
    let mut text = Text::default();
    for span in line.spans {
        text.push(&span.content, line.style.patch(span.style), 0);
    }
    if text.is_empty() {
        return vec![Line::default()];
    }
    text.rows(width, Wrapping::Prose)
        .map(|row| row.line)
        .collect()
}

fn page(source: &str, width: usize) -> Vec<Row> {
    let rows = render(source, width, &Theme::default());
    assert!(!rows.is_empty());
    for row in &rows {
        assert!(row.line.width() <= width.max(1), "{:?}", row.line);
        assert!(!row.line.to_string().chars().any(char::is_control));
    }
    assert!(rows.windows(2).all(|pair| pair[0].source <= pair[1].source));
    rows
}

#[test]
fn heading_navigation_skips_rules_and_continuations() {
    let rows = page(
        "# Long **heading** here\r\n\r\nBody text\r\n\r\n\r\nSection\r\n---\r\n\r\n***\r\n",
        9,
    );
    let headings: Vec<_> = rows
        .iter()
        .filter(|r| r.heading)
        .map(|r| r.source)
        .collect();
    assert_eq!(headings, [0, 5]);
    assert_eq!(rows[0].line.to_string(), "Long");
    assert_eq!(rows[1].line.to_string(), "heading");
    assert_eq!(
        rows.iter()
            .filter(|r| r.line.width() == 0 && r.source < 5)
            .count(),
        2
    );
    assert!(rows.last().unwrap().line.to_string().contains('─'));
}

#[test]
fn explicit_breaks_inside_a_heading_keep_one_navigation_target() {
    let rows = page("## First<br>Second\n\n# Next\n", 24);
    assert_eq!(rows[0].line.to_string(), "First");
    assert!(rows[1].line.to_string().starts_with("Second  ─"));
    let headings: Vec<_> = rows
        .iter()
        .filter(|r| r.heading)
        .map(|r| r.source)
        .collect();
    assert_eq!(headings, [0, 2]);
}

#[test]
fn empty_list_items_and_checkboxes_keep_their_markers() {
    let rows = page("- [x]\n- [ ]\n-\n- next\n", 24);
    let lines: Vec<_> = rows.iter().map(|r| r.line.to_string()).collect();
    assert_eq!(lines, ["☑", "☐", "•", "• next"]);
    assert_eq!(
        rows.iter().map(|r| r.source).collect::<Vec<_>>(),
        [0, 1, 2, 3]
    );

    // A nonempty item whose prefix didn't fit must not gain a blank row.
    assert_eq!(page("- hi\n", 2).len(), 1);
}

#[test]
fn table_budget_counts_sparse_rows_across_tables() {
    let table = format!(
        "{}\r\n{}\r\n{}\r\n",
        "a|".repeat(256),
        ":--|".repeat(256),
        "v\r\n".repeat(600)
    );
    assert!(tables_fit(&table));
    assert!(tables_fit(&format!(
        "{table}{}",
        "ordinary prose\n".repeat(1000)
    )));
    let source = format!("{table}{table}# Next\n");
    assert!(!tables_fit(&source));
    let rows = page(&source, 80);
    assert!(rows[0].line.to_string().contains("Table limit reached"));
    assert!(rows
        .iter()
        .any(|r| r.heading && r.line.to_string() == "Next"));
}

#[test]
fn word_wrap_keeps_graphemes_and_nested_inline_styles() {
    let rows = page("a **de*fg*hi** ~~old~~", 6);
    assert_eq!(rows[0].line.to_string(), "a");
    assert_eq!(rows[1].line.to_string(), "defghi");
    let middle = &rows[1].line.spans[1];
    assert!(middle
        .style
        .add_modifier
        .contains(Modifier::BOLD | Modifier::ITALIC));
    assert!(rows[2].line.spans[0]
        .style
        .add_modifier
        .contains(Modifier::CROSSED_OUT));

    let line = Line::styled("e\u{301}界👩‍💻", Color::Blue);
    let wrapped = wrap(line, 3);
    assert_eq!(wrapped[0].to_string(), "e\u{301}界");
    assert_eq!(wrapped[1].to_string(), "👩‍💻");
    let joined = Line::from(vec![
        Span::styled("👩", Color::Blue),
        Span::raw("\u{200d}💻!"),
    ]);
    let joined = wrap(joined, 2);
    assert_eq!(joined[0].width(), 2);
    assert_eq!(joined[0].spans[0].content, "👩‍💻");
    assert_eq!(joined[1].to_string(), "!");
    assert_eq!(wrapped[1].spans[0].style.fg, Some(Color::Blue));
    assert_eq!(wrap(Line::default(), 3).len(), 1);
}

#[test]
fn code_keeps_indent_tabs_blank_lines_and_literal_markup() {
    let rows = page("~~~rust ignore\r\n\t**bold**\r\n\r\nend\r\n~~~\r\n", 24);
    assert!(rows[0].line.to_string().contains("rust"));
    assert_eq!(rows[1].line.to_string(), "│     **bold**");
    assert_eq!(rows[2].line.to_string(), "│ ");
    assert_eq!(rows[3].line.to_string(), "│ end");
    assert_eq!(
        rows.iter().map(|r| r.source).collect::<Vec<_>>(),
        [0, 1, 2, 3, 4]
    );
}

#[test]
fn ordered_tasks_nested_lists_and_callouts_use_hanging_indents() {
    let rows = page(
        "3. First\n   - [x] ready now\n   - [ ] check\n4. Next\n\n> [!TIP]\n> Try this now\n",
        12,
    );
    let lines: Vec<_> = rows.iter().map(|r| r.line.to_string()).collect();
    for expected in [
        "3. First",
        "   ☑ ready",
        "     now",
        "   ☐ check",
        "4. Next",
        "│ Tip",
        "│ Try this",
        "│ now",
    ] {
        assert!(
            lines.iter().any(|s| s == expected),
            "{expected:?} missing in {lines:?}"
        );
    }
}

#[test]
fn links_and_images_render_only_labels_and_entities_cannot_inject_controls() {
    let rows = page("[More](file:///tmp/private) ![Stats](https://example.org/i) \u{1b}&#27;\u{7} $x + y$ `let`", 80);
    let line = &rows[0].line;
    let text = line.to_string();
    assert!(text.contains("More") && text.contains("Stats"));
    assert!(!text.contains("file:") && !text.contains("https:"));
    assert!(text.contains("x + y") && !text.contains('$'));
    assert!(line.spans[0]
        .style
        .add_modifier
        .contains(Modifier::UNDERLINED));
    assert!(line
        .spans
        .iter()
        .any(|span| span.content == "let" && span.style.bg.is_some()));
}

#[test]
fn source_lines_track_reflow_and_styled_table_cells() {
    let rows = page(
        "alpha\nbeta\n\n| Item | Count |\n| --- | ---: |\n| **界** | 12 |\n",
        24,
    );
    assert_eq!(rows[0].line.to_string(), "alpha beta");
    assert!(rows.iter().any(|r| r.source == 5
        && r.line.spans.iter().any(|s| {
            s.content.contains('界') && s.style.add_modifier.contains(Modifier::BOLD)
        })));
    let narrow = page("alpha\nbeta", 5);
    assert_eq!(narrow[1].source, 1);
    for width in 1..12 {
        page(
            "> > 12. 界 abc\n\n~~~sh\n\t界\n~~~\n\n> [!IMPORTANT]\n> Read me\n",
            width,
        );
    }
}

#[test]
fn fenced_code_and_headings_follow_editor_line_endings() {
    for eol in [
        "\n", "\r\n", "\r", "\u{b}", "\u{c}", "\u{85}", "\u{2028}", "\u{2029}",
    ] {
        let source = ["~~~text", "one", "two", "~~~", "# After"].join(eol);
        let rows = page(&source, 20);
        assert_eq!(rows[1].line.to_string(), "│ one", "{eol:?}");
        assert_eq!(rows[2].line.to_string(), "│ two", "{eol:?}");
        assert!(rows[4].heading);
        assert_eq!(rows[4].source, 4);
        assert_eq!(rows[4].line.to_string(), "After");
    }
}

#[test]
fn rules_use_the_cells_written_by_the_terminal_buffer() {
    let rows = page("## لا\n~~~لا\n~~~\n", 8);
    assert_eq!(rows[0].line.to_string(), "لا  ────");
    assert_eq!(rows[1].line.to_string(), "╭─ لا ──");
}

#[test]
fn wrapping_skips_only_complete_space_graphemes() {
    for space in [" ", "\u{3000}"] {
        let cluster = format!("{space}\u{301}");
        let rows = wrap(Line::from(format!("x {cluster}y")), 2);
        assert_eq!(rows[0].to_string(), "x");
        assert!(rows[1].to_string().starts_with(&cluster));
    }
}

#[test]
fn edit_here_tracks_wrapped_multiline_inline_code() {
    use super::super::Page;
    use nit_core::Buffer;
    use ratatui::layout::Rect;

    for (width, source) in [
        (7, "`one\ntwo\nthree`"),
        (7, "`` one\ntwo\nthree ``"),
        (9, "> `one\n> two\n> three`"),
        (9, "- `` one\n  two\n  three ``"),
        (11, "> - `one\n>   two\n>   three`"),
    ] {
        let buffer = Buffer::from_str("guide.md", source, None);
        let mut page = Page::default();
        page.open(&buffer, Rect::new(0, 0, width, 3), &Theme::default());
        page.scroll(1);
        assert_eq!(page.source(), 1);
        page.scroll(1);
        assert_eq!(page.source(), 2);
    }
}

#[test]
fn link_hits_distinguish_labels_destinations_and_prefixes() {
    let rows = page(
        "> [**go**](https://one.test)[go](https://two.test) [界](https://three.test)!",
        40,
    );
    let row = &rows[0];
    assert_eq!(row.line.to_string(), "│ gogo 界!");
    for (range, expected) in [
        (0..2, None),
        (2..4, Some("https://one.test")),
        (4..6, Some("https://two.test")),
        (6..7, None),
        (7..9, Some("https://three.test")),
        (9..11, None),
    ] {
        for col in range {
            assert_eq!(link_at(row, col), expected, "{col}");
        }
    }
}

#[test]
fn adjacent_links_to_same_url_stay_separate() {
    let rows = page("[**a**b](https://one.test)[c](https://one.test)", 20);
    assert_eq!(rows[0].links.len(), 2);
    assert_eq!(rows[0].links[0].end, 2);
    assert_eq!(rows[0].links[1].start, 2);
}

#[test]
fn wrapped_reference_link_preserves_inline_styles_and_hard_breaks() {
    let rows = page(
        "- [**abc**d`ef`  \ngh][ref] z\n\n[ref]: https://one.test/go",
        6,
    );
    assert_eq!(rows[0].line.to_string(), "• abcd");
    assert_eq!(rows[1].line.to_string(), "  ef");
    assert_eq!(rows[2].line.to_string(), "  gh z");
    for row in &rows[..3] {
        assert_eq!(row.links.len(), 1);
        assert_eq!(link_at(row, 1), None);
        assert_eq!(link_at(row, 2), Some("https://one.test/go"));
    }
    assert_eq!(link_at(&rows[0], 5), Some("https://one.test/go"));
    assert_eq!(link_at(&rows[2], 4), None);
    assert_eq!(rows[1].continuation, Some((2, false)));
    assert_eq!(rows[2].continuation, None);
}

#[test]
fn bare_and_angle_links_ignore_surrounding_prose_and_preserve_balanced_punctuation() {
    let rows = page(
        "See (https://one.test/a_(b)?a=1&amp;b=2), <https://two.test/x>.",
        9,
    );
    let mut hits = [String::new(), String::new()];
    let urls = ["https://one.test/a_(b)?a=1&b=2", "https://two.test/x"];
    for r in rows {
        let value = r.line.to_string();
        for link in &r.links {
            let index = urls
                .iter()
                .position(|&url| url == &*link.destination)
                .unwrap();
            hits[index].push_str(&value[link.start..link.end]);
        }
    }
    assert_eq!(hits, urls);
}

#[test]
fn code_images_and_embedded_urls_do_not_become_bare_links() {
    let rows = page(
        "\
`https://example.test/code` ![https://example.test/alt](https://example.test/image)
nohttps://example.test <b title='https://example.test/html'>no</b>

~~~
https://example.test/fence
~~~

[https://example.test/label](https://example.test/actual)",
        92,
    );
    let links = rows
        .iter()
        .flat_map(|row| &row.links)
        .map(|link| &*link.destination)
        .collect::<Vec<_>>();
    assert_eq!(links, ["https://example.test/actual"]);
}

#[test]
fn table_link_ranges_follow_alignment_wrapping_and_stacked_fields() {
    let source = "| ID | Details |\n|---|---:|\n| 界 | [abcd**efgh**ijkl](https://one.test) |\n| 7 | [ab](https://two.test) |";
    for width in 4..=30 {
        let rows = page(source, width);
        let mut hits = [String::new(), String::new()];
        for row in rows {
            let mut x = 0;
            for c in row.line.to_string().chars() {
                if let Some(url) = link_at(&row, x) {
                    assert!([2, 3].contains(&row.source));
                    assert_eq!(
                        url,
                        if row.source == 2 {
                            "https://one.test"
                        } else {
                            "https://two.test"
                        }
                    );
                    hits[row.source - 2].push(c);
                }
                x += unicode_width::UnicodeWidthChar::width(c).unwrap_or(0);
            }
        }
        assert_eq!(hits, ["abcdefghijkl", "ab"], "width {width}");
    }
}

#[test]
fn copy_ranges_skip_decoration_and_distinguish_wrapping_from_newlines() {
    let rows = page("## Note\n\n- one two three\n\n~~~\nabcdefghi\n\nz\n~~~", 10);
    assert_eq!(rows[0].content, 0..4);
    assert_eq!(rows[3].continuation, Some((2, true)));
    assert_eq!(rows[5].content, 0..0);
    assert_eq!(rows[6].content, 2..10);
    assert_eq!(rows[7].content, 2..3);
    assert_eq!(rows[7].continuation, Some((2, false)));
    assert_eq!(rows[8].content, 2..2);
    assert_eq!(rows[9].content, 2..3);
    assert_eq!(rows[10].content, 0..0);
}

#[test]
fn text_samples_break_at_words_but_copy_the_exact_line_and_keep_the_source() {
    use super::super::Page;
    let sample = "Show me the command to run it.  Leave the files unchanged.";
    let source = format!("1. Ask\n\n   ~~~text\n   {sample}\n   ~~~\n");
    for width in 10..=67 {
        let mut page = Page {
            height: 12,
            rows: page(&source, width),
            ..Page::default()
        };
        let line = page.rows.iter().position(|r| r.source == 3).unwrap();
        if width == 33 {
            assert_eq!(
                page.rows[line].line.to_string(),
                "   │ Show me the command to run"
            );
            assert!(page.rows[line + 1].line.to_string().starts_with("   │ it."));
        }
        page.select_line(line);
        assert_eq!(
            page.selected_text().as_deref(),
            Some(sample),
            "width {width}"
        );
    }
}

#[test]
fn text_sample_copy_respects_indentation_and_blank_lines_but_code_keeps_columns() {
    use super::super::Page;
    let text = "    lead   two\n\n界  end";
    let mut page = Page {
        height: 12,
        rows: page(&format!("~~~TXT\n{text}\n~~~"), 11),
        ..Page::default()
    };
    page.select_all();
    assert_eq!(page.selected_text().as_deref(), Some(text));
    let code = render("~~~rust\nabc defgh\n~~~", 8, &Theme::default());
    assert_eq!(code[1].line.to_string(), "│ abc de");
    assert_eq!(code[2].line.to_string(), "│ fgh");
}

#[test]
fn inline_breaks_respect_case_whitespace_and_styled_links() {
    let rows = page("[one<BR>two<br  />three](https://example.org)", 24);
    assert_eq!(rows.len(), 3);
    for (row, label) in rows.iter().zip(["one", "two", "three"]) {
        assert_eq!(row.line.to_string(), label);
        assert_eq!(link_at(row, 0), Some("https://example.org"));
    }
}
