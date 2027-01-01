use super::*;
use nit_core::{SearchResultFile, SearchResultMatch};
use ratatui::{backend::TestBackend, Terminal};

#[test]
fn file_row_highlights_match_offsets_after_multibyte_characters() {
    let theme = Theme::default();
    let path = "工具/世界.txt";
    let mut state = fixture();
    state.fuzzy_search.file_results[0] = SearchResultFile {
        rel_path: path.into(),
        abs_path: path.into(),
        score: 0,
        matched_indices: vec![path.find('世').unwrap(), path.find('t').unwrap()],
    };
    let buf = screen(&state, 100, 22, Ok(None));
    let rows = areas(buf.area, SearchMode::Files).results;
    let highlighted: String = (rows.x + 5..rows.right())
        .map(|x| buf.get(x, rows.y))
        .filter(|cell| cell.fg == theme.accent)
        .map(|cell| cell.symbol())
        .collect();
    assert_eq!(highlighted, "世t");
}

#[test]
fn file_row_keeps_combining_marks_attached_in_the_rendered_buffer() {
    let theme = Theme::default();
    let path = "界q\u{301}.rs";
    let q = path.find('q').unwrap();
    let dot = path.find('.').unwrap();
    let mut state = fixture();
    for indices in [vec![q], vec![q + 1], vec![q, q + 1, dot]] {
        let dot_matched = indices.contains(&dot);
        state.fuzzy_search.file_results[0] = SearchResultFile {
            rel_path: path.into(),
            abs_path: path.into(),
            score: 0,
            matched_indices: indices,
        };
        let buf = screen(&state, 80, 22, Ok(None));
        let rows = areas(buf.area, SearchMode::Files).results;
        // Selection, icon and a double-width character precede the q.
        let cell = buf.get(rows.x + 7, rows.y);
        assert_eq!(cell.symbol(), "q\u{301}");
        assert_eq!(cell.fg, theme.accent);
        let period = buf.get(rows.x + 8, rows.y);
        assert_eq!(period.symbol(), ".");
        assert_eq!(period.fg == theme.accent, dot_matched);
    }
}

fn fixture() -> AppState {
    let mut state = AppState::new(
        ".".into(),
        nit_core::Buffer::empty("editor", None),
        nit_core::Buffer::empty("notes", None),
    );
    state.fuzzy_search.file_results.push(SearchResultFile {
        rel_path: "src/needle.rs".into(),
        abs_path: "src/needle.rs".into(),
        score: 0,
        matched_indices: vec![4],
    });
    state
}

fn screen(
    state: &AppState,
    width: u16,
    height: u16,
    preview: Result<Option<&PreviewModel>, &str>,
) -> Buffer {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|f| {
            let _ = render(
                f,
                f.size(),
                state,
                &Theme::default(),
                preview,
                &mut PreviewView::default(),
            );
        })
        .unwrap();
    terminal.backend().buffer().clone()
}

fn row_text(buf: &Buffer, row: Rect) -> String {
    let mut text = String::new();
    let mut x = row.x;
    while x < row.right() {
        let symbol = buf.get(x, row.y).symbol();
        text.push_str(symbol);
        // Ratatui leaves a placeholder in the second cell of a wide glyph.
        x += symbol.width().max(1) as u16;
    }
    text
}

#[test]
fn selection_fills_the_row_and_preview_keeps_one_dark_surface() {
    let state = fixture();
    let theme = Theme::default();
    let model = PreviewModel {
        path: "src/needle.rs".into(),
        start_line: 1,
        anchor_line: 0,
        truncated: false,
        lines: vec![
            Line::styled("hello", bold(theme.success)),
            Line::from("short"),
        ]
        .into(),
    };
    for (width, height) in [(156, 44), (80, 22)] {
        let buf = screen(&state, width, height, Ok(Some(&model)));
        let panes = areas(buf.area, SearchMode::Files);
        assert!(row_text(&buf, panes.results).contains("src/needle.rs"));
        assert!(row_text(&buf, panes.preview).contains("1  hello"));
        assert!(row_text(&buf, panes.preview_header).contains("src/needle.rs"));
        assert_eq!(
            buf.get(panes.results.right() - 1, panes.results.y).bg,
            theme.selection_bg
        );
        assert!((panes.preview.x..panes.preview.right())
            .all(|x| buf.get(x, panes.preview.y).bg == theme.background));
    }
}

#[test]
fn layout_is_bounded_stacks_and_prioritizes_results() {
    assert_eq!(preferred_size(Rect::new(0, 0, 292, 71)), (156, 44));
    let mut state = fixture();
    for (w, h) in [(156, 44), (80, 22), (60, 10), (26, 18), (4, 4), (1, 1)] {
        for mode in [SearchMode::Files, SearchMode::Content] {
            state.fuzzy_search.mode = mode;
            let buf = screen(&state, w, h, Ok(None));
            let panes = areas(buf.area, mode);
            assert!(!panes.results.intersects(panes.preview));
            if w == 156 {
                assert!(panes.preview.x > panes.results.x);
            }
            if w == 80 {
                assert!(panes.preview.y > panes.results.bottom());
            }
            if w <= 60 {
                assert!(panes.preview.is_empty());
            }
        }
    }
}

#[test]
fn actual_preview_failure_is_visible_and_a_missing_selection_never_spins() {
    let mut state = fixture();
    let buf = screen(&state, 120, 24, Err("Binary file"));
    let p = areas(buf.area, SearchMode::Files);
    assert!(row_text(&buf, p.preview).contains("Binary file"));
    state.fuzzy_search.file_results.clear();
    let buf = screen(&state, 120, 24, Ok(None));
    assert!(row_text(&buf, p.preview).trim().is_empty());
}

#[test]
fn long_query_shows_the_caret_and_does_not_split_unicode() {
    let panes = areas(Rect::new(0, 0, 16, 8), SearchMode::Files);
    let rect = panes.query;
    let mut buf = Buffer::empty(rect);
    let mut s = FuzzySearchState::default();
    s.insert_query("path/to/a/very/long/世界e\u{301}.rs");
    let (col, _) = render_query(&mut buf, &panes, &s, &Theme::default()).unwrap();
    assert!(col < rect.right());
    assert!(row_text(&buf, rect).trim_end().ends_with("e\u{301}.rs"));
    assert_eq!(buf.get(col - 1, rect.y).symbol(), "s");
    s.move_query_cursor(false);
    s.insert_query("u");
    assert!(s.query.ends_with(".rus"));
    assert!(s.erase_query(true, false));
    assert!(s.query.ends_with(".ru"));
    s.erase_query(false, true);
    assert!(s.query.is_empty());
    s.insert_query("e\u{301}");
    assert!(s.erase_query(false, false));
    assert!(s.query.is_empty());
}

#[test]
fn narrow_snippets_and_previews_keep_the_actual_hit_in_view() {
    let mut state = fixture();
    let s = &mut state.fuzzy_search;
    s.mode = SearchMode::Content;
    s.match_results.push(SearchResultMatch {
        rel_path: format!("{}main.rs", "src/".repeat(30)),
        abs_path: "main.rs".into(),
        line: 72,
        col: 101,
        snippet: format!("{}needle after", "界".repeat(100)),
        match_start: 100,
        match_len: 6,
    });
    let theme = Theme::default();
    let model = PreviewModel {
        path: "main.rs".into(),
        start_line: 72,
        anchor_line: 0,
        truncated: true,
        lines: vec![Line::from(vec![
            Span::raw("x".repeat(110)),
            Span::styled("needle", Style::default().bg(theme.selection_bg)),
        ])]
        .into(),
    };
    let buf = screen(&state, 110, 25, Ok(Some(&model)));
    let panes = areas(buf.area, SearchMode::Content);
    assert!(row_text(&buf, panes.results).contains("main.rs  72"));
    assert!(row_text(&buf, panes.results).contains("needle"));
    assert!((panes.preview.y..panes.preview.bottom())
        .any(|y| { row_text(&buf, Rect { y, ..panes.preview }).contains("needle") }));
    assert!(row_text(&buf, panes.preview_header).contains("72:101"));
}

#[test]
fn clicking_a_scrolled_query_keeps_wide_graphemes_and_right_context() {
    let panes = areas(Rect::new(0, 0, 20, 10), SearchMode::Files);
    let mut s = FuzzySearchState::default();
    s.insert_query("long/long/path/to/界ab");
    let mut buf = Buffer::empty(panes.query);
    let (end, y) = render_query(&mut buf, &panes, &s, &Theme::default()).unwrap();
    for x in [end - 4, end - 3] {
        assert_eq!(panes.query_hit(&s, (x, y).into()), s.query.find('界'));
    }
    s.query_cursor = s.query.find('界');
    let (col, _) = render_query(&mut buf, &panes, &s, &Theme::default()).unwrap();
    assert_eq!(buf.get(col, y).symbol(), "界");
    assert_eq!(buf.get(col + 2, y).symbol(), "a");
}

fn preview_rows(
    view: &mut PreviewView,
    model: &PreviewModel,
    columns: u16,
    rows: u16,
) -> Vec<String> {
    // One digit, three gutter cells, a space before the scrollbar, and the thumb.
    let mut term = Terminal::new(TestBackend::new(columns + 6, rows)).unwrap();
    term.draw(|frame| {
        view.render(
            frame,
            Rect::new(0, 0, columns + 5, rows),
            model,
            SearchMode::Content,
            &Theme::default(),
        );
    })
    .unwrap();
    let buf = term.backend().buffer();
    (0..rows)
        .map(|y| {
            row_text(buf, Rect::new(0, y, columns + 5, 1))
                .trim_end()
                .to_owned()
        })
        .collect()
}

#[test]
fn preview_wraps_across_styles_and_scrolls_by_display_row() {
    let model = PreviewModel {
        path: "docs.md".into(),
        start_line: 1,
        anchor_line: 0,
        truncated: false,
        lines: vec![
            Line::from(vec![
                Span::raw("Read the "),
                Span::styled("we", Style::default().bg(Theme::default().selection_bg)),
                Span::raw("bsite here"),
            ]),
            Line::from("next"),
            Line::from("last"),
        ]
        .into(),
    };
    let mut view = PreviewView::default();
    assert_eq!(
        preview_rows(&mut view, &model, 12, 4),
        [" 1  Read the", " ↳  website here", " 2  next", " 3  last"]
    );
    view.scroll(1);
    assert_eq!(
        preview_rows(&mut view, &model, 12, 3),
        [" 1  website here", " 2  next", " 3  last"]
    );
    view.reset_scroll();
    assert_eq!(
        preview_rows(&mut view, &model, 8, 4),
        [" 1  Read the", " ↳  website", " ↳  here", " 2  next"]
    );
    // A preview upgrade or a stale-file refresh must invalidate the index.
    let refreshed = PreviewModel {
        lines: vec![Line::from("fresh")].into(),
        ..model
    };
    assert_eq!(preview_rows(&mut view, &refreshed, 8, 2), [" 1  fresh", ""]);
}

#[test]
fn preview_follows_a_late_match_and_preserves_adjacent_wide_clusters() {
    let model = PreviewModel {
        path: "long.txt".into(),
        start_line: 1,
        anchor_line: 0,
        truncated: false,
        lines: vec![Line::from(vec![
            Span::raw("x".repeat(398)),
            Span::styled("needle", Style::default().bg(Theme::default().selection_bg)),
            Span::raw("界e\u{301}"),
        ])]
        .into(),
    };
    let mut view = PreviewView::default();
    let rows = preview_rows(&mut view, &model, 10, 3);
    assert!(rows[0].starts_with(" 1  x"));
    assert_eq!(rows[2], " ↳  needle界e\u{301}");
    view.scroll(i32::MIN);
    assert_eq!(
        preview_rows(&mut view, &model, 10, 2),
        [" 1  xxxxxxxxxx", " ↳  xxxxxxxxxx"]
    );
    view.scroll(i32::MAX);
    assert_eq!(preview_rows(&mut view, &model, 10, 3), rows);
}
