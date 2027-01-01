use super::*;
use nit_core::Buffer;
use nit_core::PaneId;
use ratatui::{backend::TestBackend, Terminal};

#[test]
fn selected_row_spans_the_tree_interior_and_retains_nested_alignment() {
    let mut state = AppState::new(
        ".".into(),
        Buffer::empty("e", None),
        Buffer::empty("n", None),
    );
    state.file_tree.rows = [
        ("▾ src/", FileTreeKind::Dir, 0),
        ("    lib.rs", FileTreeKind::File, 1),
        ("    tests.rs", FileTreeKind::File, 1),
    ]
    .into_iter()
    .map(|(text, kind, depth)| FileTreeRow {
        text: text.into(),
        path: text.split_whitespace().last().unwrap().into(),
        kind,
        depth,
    })
    .collect();
    state.file_tree.selected = 1;
    let theme = Theme {
        editor_background: ratatui::style::Color::Rgb(7, 15, 25),
        background: ratatui::style::Color::Rgb(16, 31, 42),
        ..Theme::default()
    };
    state.file_tree.open = true;
    for width in [18, 65] {
        for focused in [true, false] {
            state.focus = if focused {
                PaneId::Editor
            } else {
                PaneId::Notes
            };
            let mut terminal = Terminal::new(TestBackend::new(width, 7)).unwrap();
            terminal
                .draw(|frame| render(frame, frame.size(), &state, &theme))
                .unwrap();
            let buf = terminal.backend().buffer();
            let bg = if focused {
                theme.selection_bg
            } else {
                theme.cursor_line_bg
            };
            assert!((1..width - 1).all(|x| buf.get(x, 2).bg == bg));
            assert_eq!(buf.get(1, 2).symbol(), if focused { "▸" } else { " " });
            assert_eq!(buf.get(7, 2).symbol(), "l");
            assert_eq!(buf.get(7, 3).symbol(), "t");
            assert_eq!(buf.get(7, 3).bg, theme.background);
            assert_eq!(buf.get(0, 2).bg, theme.background);
            assert_eq!(buf.get(width - 1, 2).bg, theme.background);
        }
    }
}

fn tree_state() -> AppState {
    let mut state = AppState::new(
        "project".into(),
        Buffer::empty("a.rs", Some("project/a.rs".into())),
        Buffer::empty("notes", None),
    );
    state.center_tab = Some(nit_core::StationCenterTab::Editor);
    state.focus_file_tree();
    state
}

fn draw(state: &AppState, width: u16, height: u16) -> ratatui::buffer::Buffer {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| render(frame, frame.size(), state, &Theme::default()))
        .unwrap();
    terminal.backend().buffer().clone()
}

fn line(buf: &ratatui::buffer::Buffer, y: u16) -> String {
    (0..buf.area.width)
        .map(|x| buf.get(x, y).symbol())
        .collect()
}

#[test]
fn title_and_footer_fit_and_expose_filter_state() {
    let mut state = tree_state();
    state.file_tree.show_hidden = true;
    state.file_tree.show_ignored = true;
    for width in [10, 20, 25, 40, 67, 120] {
        let buf = draw(&state, width, 5);
        let title = line(&buf, 0);
        assert!(title.contains(TREE_TITLE) && !title.contains("Open"));
        assert!(line(&buf, 4).contains("/ Find"));
        if width >= 20 {
            assert!(title.contains("project"));
            assert!(line(&buf, 4).contains("↵ Open"));
        }
        if width >= 40 {
            assert!(title.contains("hidden") && title.contains("ignored"));
        }
    }
}

#[test]
fn overflow_indicator_tracks_only_file_rows_on_the_right_border() {
    let mut state = tree_state();
    state.file_tree.rows = (0..5)
        .map(|i| FileTreeRow {
            text: format!("file-{i}.rs"),
            path: format!("file-{i}.rs").into(),
            kind: FileTreeKind::File,
            depth: 0,
        })
        .collect();
    let fit = draw(&state, 18, 7);
    assert!((1..6).all(|y| fit.get(17, y).symbol() == "│"));
    for offset in 0..=2 {
        state.file_tree.scroll_offset = offset;
        state.file_tree.selected = offset;
        let buf = draw(&state, 18, 5);
        assert_eq!(buf.get(17, offset as u16 + 1).symbol(), "█");
        assert_eq!(buf.get(16, 1).bg, Theme::default().selection_bg);
        assert!(line(&buf, 1).contains(&format!("file-{offset}.rs")));
    }
    let search = &mut state.fuzzy_search;
    search.open = true;
    search.in_tree = true;
    search.file_results = vec![
        SearchResultFile {
            rel_path: "src/lib.rs".into(),
            abs_path: "project/src/lib.rs".into(),
            score: 0,
            matched_indices: vec![],
        };
        3
    ];
    let buf = draw(&state, 18, 5);
    assert_eq!(buf.get(17, 1).symbol(), "│");
    assert_eq!(buf.get(17, 2).symbol(), "█");
    let fit = draw(&state, 18, 6);
    assert!((1..5).all(|y| fit.get(17, y).symbol() == "│"));
}

#[test]
fn search_preserves_byte_matches_and_selection_after_shortening() {
    let mut state = tree_state();
    let search = &mut state.fuzzy_search;
    search.open = true;
    search.in_tree = true;
    search.query = "lib".into();
    search.selected = 1;
    search.scroll_offset = 1;
    let path = "crates/名前/very-long-folder/é_lib.rs";
    let first = path.find("lib").unwrap();
    search.file_results = vec![
        SearchResultFile {
            rel_path: path.into(),
            abs_path: path.into(),
            score: 0,
            matched_indices: (first..first + 3).collect(),
        };
        2
    ];
    let buf = draw(&state, 24, 7);
    let rows = search_rows(buf.area);
    assert_eq!(rows, Rect::new(1, 2, 22, 4));
    assert!(line(&buf, 1).contains("/ lib"));
    assert!(line(&buf, 2).contains("…") && line(&buf, 2).contains("é_lib.rs"));
    assert!(line(&buf, 6).contains("Esc Back"));
    let x = (1..23)
        .find(|&x| buf.get(x, rows.y).symbol() == "b")
        .unwrap();
    for col in x - 2..=x {
        assert_eq!(buf.get(col, rows.y).fg, Theme::default().accent);
        assert_eq!(buf.get(col, rows.y).bg, Theme::default().selection_bg);
    }
    assert_eq!(buf.get(x + 1, rows.y).fg, Theme::default().foreground);
    for width in [1, 2, 3, 4, 8, 19] {
        draw(&state, width, 3);
    }
}

#[test]
fn prompt_and_file_markers_respect_the_active_buffer() {
    use nit_core::state::{file_tree::FileTreePrompt, ChangedFile};
    let mut state = tree_state();
    let theme = Theme::default();
    let path = Path::new("project/a.rs");
    assert_eq!(file_mark(path, &state, &theme), ("• ", theme.accent));
    state.change_review.root = "project".into();
    state.change_review.files.push(ChangedFile {
        path: "a.rs".into(),
        index: ' ',
        worktree: 'M',
    });
    assert_eq!(file_mark(path, &state, &theme), ("M ", theme.diff_modified));
    assert_eq!(
        file_mark(Path::new("project/sub/a.rs"), &state, &theme).0,
        "  "
    );
    state.editor_buffer_mut().insert_char('x');
    assert_eq!(file_mark(path, &state, &theme), ("● ", theme.warning));
    state.file_tree.prompt = Some(FileTreePrompt {
        kind: FileTreePromptKind::Rename,
        input: "long_name_for_renamed_file.rs".into(),
        target_dir: state.file_tree.root.clone(),
        source: Some(path.into()),
        submitted: false,
    });
    let buf = draw(&state, 25, 5);
    let rows = rows_area(buf.area, &state);
    assert_eq!(rows, Rect::new(1, 1, 23, 2));
    assert!(line(&buf, rows.bottom()).contains("file.rs▏"));
    assert!(line(&buf, 4).contains("Esc Cancel"));
    assert!(line(&draw(&state, 9, 5), rows.bottom()).contains(".rs▏"));
}

#[test]
fn deeply_nested_files_with_matching_suffixes_stay_distinct() {
    let mut state = tree_state();
    state.file_tree.rows = ["auth_configuration.rs", "data_configuration.rs"]
        .into_iter()
        .map(|name| FileTreeRow {
            text: name.into(),
            path: name.into(),
            kind: FileTreeKind::File,
            depth: 40,
        })
        .collect();
    let buf = draw(&state, 18, 5);
    assert!(line(&buf, 1).contains("auth….rs"));
    assert!(line(&buf, 2).contains("data….rs"));
    assert_eq!(short_name("名前の長い文書.rs", 8), "名前….rs");
}

#[test]
fn empty_tree_explains_how_to_reveal_filtered_entries() {
    let mut state = AppState::new(
        ".".into(),
        Buffer::empty("e", None),
        Buffer::empty("n", None),
    );
    state.file_tree.open = true;
    for (hidden, ignored, expected) in [
        (false, false, "Empty folder"),
        (true, false, ". Show hidden files"),
        (false, true, "i Show ignored files"),
        (true, true, ". hidden  i ignored"),
    ] {
        state.file_tree.has_hidden = hidden;
        state.file_tree.has_ignored = ignored;
        let mut terminal = Terminal::new(TestBackend::new(65, 8)).unwrap();
        terminal
            .draw(|f| render(f, f.size(), &state, &Theme::default()))
            .unwrap();
        let buf = terminal.backend().buffer();
        let text = buf.content.iter().map(|c| c.symbol()).collect::<String>();
        assert!(text.contains(expected), "{text}");
    }
}
