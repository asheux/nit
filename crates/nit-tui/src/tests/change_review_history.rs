use super::*;
use nit_core::{state::ReviewCommit, Buffer};
use ratatui::{backend::TestBackend, Terminal};

fn fixture() -> AppState {
    let mut state = AppState::new(
        ".".into(),
        Buffer::empty("e", None),
        Buffer::empty("n", None),
    );
    let r = &mut state.change_review;
    r.branch = "main".into();
    r.upstream = Some("origin/main".into());
    r.ahead = 2;
    r.behind = 1;
    for i in 0..9 {
        r.commits.push(ReviewCommit {
            id: format!("abc123{i}0123456789"),
            subject: format!("Commit {i}"),
            author: "Ada".into(),
            date: "2026-11-23".into(),
        });
    }
    r.preview_commit = Some(r.commits[0].id.clone());
    r.preview = (0..40).map(|i| format!("+patch line {i}")).collect();
    state
}

fn screen(state: &AppState, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal
        .draw(|frame| super::super::render(frame, frame.size(), state, &Theme::default()))
        .unwrap();
    let buffer = terminal.backend().buffer();
    (0..height)
        .map(|y| {
            (0..width)
                .map(|x| buffer.get(x, y).symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn clean_history_shows_tracking_selection_and_commit_patch() {
    let mut state = fixture();
    for width in [35, 70, 100] {
        let output = screen(&state, width, 17);
        for label in [
            "main",
            "Working tree clean",
            "origin/main",
            "2 ahead · 1 behind",
            "Recent commits",
            "abc1230",
            "Commit 0",
            "Patch",
            "2026-11-23 · Ada",
            "+patch line 0",
            "Open",
        ] {
            assert!(output.contains(label), "{label}: {output}");
        }
    }
    let area = Rect::new(8, 2, 40, 14);
    let r = layout(area, &state.change_review);
    mouse_select(
        &mut state.change_review,
        area,
        Position::new(r.commits.x + 1, r.commits.y + 1),
    );
    assert_eq!(state.change_review.selected, 1);
    let output = screen(&state, 35, 14);
    assert!(output.contains("Loading commit") && !output.contains("+patch"));
    mouse_scroll(
        &mut state.change_review,
        area,
        Position::new(r.commits.x, r.commits.y),
        1,
    );
    assert_eq!(state.change_review.selected, 2);
    state.change_review.preview_commit = Some(state.change_review.commits[2].id.clone());
    mouse_select(
        &mut state.change_review,
        area,
        Position::new(r.footer.x, r.footer.y),
    );
    let output = screen(&state, 35, 14);
    assert!(
        state.change_review.history_patch_open
            && output.contains("Commit 2")
            && output.contains("2026-11-23")
            && output.contains("‹ Back")
    );
    assert!(!output.contains("Recent commits"));
    let patch = layout(area, &state.change_review).patch;
    mouse_scroll(
        &mut state.change_review,
        area,
        Position::new(patch.x, patch.y),
        3,
    );
    assert_eq!(state.change_review.scroll, 3);
    mouse_select(
        &mut state.change_review,
        area,
        Position::new(r.footer.x, r.footer.y),
    );
    assert!(!state.change_review.history_patch_open);
}

#[test]
fn unborn_detached_and_failed_status_remain_distinct_in_compact_layout() {
    let mut state = fixture();
    state.change_review.detached = true;
    assert!(screen(&state, 35, 12).contains("Detached HEAD"));
    state.change_review.detached = false;
    state.change_review.upstream_gone = true;
    assert!(screen(&state, 35, 12).contains("Upstream gone · origin/main"));
    state.change_review.commits.clear();
    state.change_review.unborn = true;
    state.change_review.upstream = None;
    let output = screen(&state, 35, 12);
    assert!(output.contains("No commits yet") && !output.contains("Recent commits"));
    state.change_review.message = Some("No readable Git worktree here".into());
    let output = screen(&state, 35, 12);
    assert!(output.contains("No readable Git") && !output.contains("No commits yet"));
    for (width, height) in [(2, 2), (5, 3), (20, 6)] {
        screen(&fixture(), width, height);
    }
}

#[test]
fn changes_title_keeps_only_the_local_branch_when_files_change() {
    let mut state = fixture();
    state.change_review.branch = "fix/swarm-demand-planning".into();
    state.change_review.upstream = Some("origin/fix/swarm-demand-planning".into());
    let clean = screen(&state, 100, 15);
    assert!(clean.starts_with("┌ CHANGES  fix/swarm-demand-planning ─"));
    state
        .change_review
        .files
        .push(nit_core::state::ChangedFile {
            path: "main.rs".into(),
            index: 'M',
            worktree: ' ',
        });
    let output = screen(&state, 100, 15);
    assert_eq!(output.lines().next(), clean.lines().next());
    assert!(output.contains("1 staged"));
    assert!(!output.contains("Recent commits"));
}

#[test]
fn git_colors_keep_patch_headers_distinct_from_source_and_indices() {
    let theme = Theme::default();
    for (text, in_hunk, color) in [
        ("diff --git a/src.rs b/src.rs", false, theme.hl.r#type),
        ("index 123..abc", false, theme.muted),
        ("--- a/src.rs", false, theme.hl.r#type),
        ("+++ b/src.rs", false, theme.hl.r#type),
        ("+++ source begins with ++", true, theme.diff_added),
        ("--- source begins with --", true, theme.diff_deleted),
        ("Merge conflict", false, theme.error),
    ] {
        let line = patch_line(text, in_hunk, &theme);
        assert_eq!(line.to_string(), text);
        assert_eq!(line.style.fg, Some(color));
    }
    let range = patch_line("@@ -12,2 +13,5 @@ fn sample()", true, &theme);
    assert_eq!(range.spans[0].style.fg, Some(theme.hl.number));
    assert_eq!(range.spans[1].style.fg, Some(theme.muted));
    assert_eq!(status_color('M', true, false, &theme), theme.success);
    assert_eq!(status_color('M', false, false, &theme), theme.diff_modified);
    assert_eq!(status_color('U', true, true, &theme), theme.error);
}

#[test]
fn history_tints_only_file_navigation_and_keeps_the_commit_selection_distinct() {
    let mut state = fixture();
    state.change_review.commit_file_count = 4;
    state
        .change_review
        .preview_files
        .insert(0, "main.rs".into());
    let theme = Theme {
        background: Color::Rgb(9, 19, 29),
        list_background: Color::Rgb(70, 81, 92),
        ..Theme::default()
    };
    for (height, expanded, ruled) in [(17, false, false), (24, false, true), (24, true, true)] {
        let mut term = Terminal::new(TestBackend::new(70, height)).unwrap();
        state.change_review.history_patch_open = expanded;
        for loading in [false, true] {
            state.change_review.preview_commit =
                (!loading).then(|| state.change_review.commits[0].id.clone());
            term.draw(|f| super::super::render(f, f.size(), &state, &theme))
                .unwrap();
            let buf = term.backend().buffer();
            let r = layout(buf.area, &state.change_review);
            assert_eq!(r.detail.y - r.commits.bottom(), u16::from(ruled));
            assert_eq!(r.patch.y - r.path.bottom(), u16::from(ruled));
            if ruled {
                for y in [r.commits.bottom(), r.path.bottom()] {
                    for x in r.path.x..r.path.right() {
                        let cell = buf.get(x, y);
                        assert_eq!(cell.symbol(), "─");
                        assert_eq!(cell.fg, theme.border);
                        assert_eq!(cell.bg, theme.list_background());
                    }
                }
            }
            if !expanded {
                assert_eq!(buf.get(r.commits.x, r.commits.y).bg, theme.selection_bg);
                assert_eq!(buf.get(r.commits.x, r.commits.y + 1).bg, theme.background);
            }
            for (area, background) in [
                (r.summary, theme.background),
                (r.tracking, theme.background),
                (r.heading, theme.background),
                (r.detail, theme.list_background()),
                (r.path, theme.list_background()),
                (r.patch, theme.background),
                (r.footer, theme.background),
            ] {
                for y in area.y..area.bottom() {
                    for x in area.x..area.right() {
                        assert_eq!(buf.get(x, y).bg, background, "({x}, {y})");
                    }
                }
            }
        }
    }
}

#[test]
fn commit_dates_align_under_their_heading_and_yield_space_on_small_panes() {
    let mut state = fixture();
    state.change_review.commits[0].date = "2026-11-23 19:17:02".into();
    state.change_review.commits[1].date = "2026-11-23 19:09:50".into();
    for width in [28, 53, 54, 64, 73, 74, 100] {
        let output = screen(&state, width, 16);
        let heading = output
            .lines()
            .find(|line| line.contains("Recent commits"))
            .unwrap();
        let commit = output
            .lines()
            .find(|line| line.contains("Commit 0"))
            .unwrap();
        if width >= 54 {
            let column =
                |line: &str, label: &str| line[..line.find(label).unwrap()].chars().count();
            assert_eq!(column(heading, "Date"), column(commit, "2026-11-23"));
            assert!(heading.contains("newest first"));
            assert_eq!(commit.contains("19:17:02"), width >= 74);
            if width >= 74 {
                assert!(output.find("19:17:02").unwrap() < output.find("19:09:50").unwrap());
            }
        } else {
            assert!(!heading.contains("Date"));
            assert!(!commit.contains("2026-11-23"));
        }
    }
}

#[test]
fn newer_commits_link_returns_to_the_top_from_both_views() {
    for (width, expanded) in [(32, false), (64, false), (24, true), (86, true)] {
        let mut state = fixture();
        let review = &mut state.change_review;
        review.selected = 7;
        review.preview_commit = Some(review.commits[7].id.clone());
        review.scroll = 14;
        review.history_patch_open = expanded;
        review.commits[7].subject = "A long subject line covering the width of a small pane".into();
        let output = screen(&state, width, 17);
        let (y, row) = output
            .lines()
            .enumerate()
            .find(|(_, row)| row.contains("↑ 7 newer"))
            .unwrap();
        assert_eq!(row.contains("Home"), !expanded && width == 64);
        let x = row[..row.find('↑').unwrap()].chars().count() as u16;
        let area = Rect::new(0, 0, width, 17);
        let review = &mut state.change_review;
        mouse_select(review, area, Position::new(x - 1, y as u16));
        assert_eq!(review.selected, 7);
        mouse_select(review, area, Position::new(x, y as u16));
        assert_eq!((review.selected, review.scroll), (0, 0));
        assert!(review.refresh && !review.history_patch_open && review.preview_commit.is_none());
        assert!(!screen(&state, width, 17).contains("↑ 7 newer"));
    }
}

fn commit_diff() -> AppState {
    let mut state = fixture();
    let review = &mut state.change_review;
    review.commits[0].subject = "Validate quantity at payment".into();
    review.preview = [
        "diff --git a/src/lib.rs b/src/lib.rs",
        "index 5fdb..690a 100644",
        "--- a/src/lib.rs",
        "+++ b/src/lib.rs",
        "@@ -12,2 +12,2 @@ fn calculate()",
        " let count = read();",
        "-return count;",
        "+return count.max(1);",
        "diff --git a/other file b/other file",
        "index a1bc..6789 100644",
        "--- a/other file\t",
        "+++ b/other file\t",
        "@@ -28,2 +29,2 @@ fn confirm()",
        " unchanged",
        "--- a/source",
        "+++ b/source",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    crate::change_review::patch::prepare(review);
    state
}

#[test]
fn prepared_history_shows_file_numbers_and_clean_hunks_with_real_follow_up_context() {
    let mut state = commit_diff();
    let area = Rect::new(0, 0, 64, 23);
    let output = screen(&state, area.width, area.height);
    for hidden in [
        "diff --git",
        "index 5fdb",
        "--- a/src/lib.rs",
        "+++ b/src/lib.rs",
        "@@",
    ] {
        assert!(!output.contains(hidden), "{hidden}: {output}");
    }
    for shown in [
        "src/lib.rs",
        "12 12  let count",
        "-return count",
        "+return count",
        "fn calculate()",
        "[ 1/2 ]",
        "other file",
        "--- a/source",
        "+++ b/source",
    ] {
        assert!(output.contains(shown), "{shown}: {output}");
    }
    let row = layout(area, &state.change_review).path;
    for (x, delta) in [(row.right() - 2, 1), (row.right() - 8, -1)] {
        assert_eq!(
            hunk_hit(&state.change_review, area, Position::new(x, row.y)),
            Some(delta)
        );
    }
    assert!(!jump_hunk(&mut state.change_review, area, -1));
    assert!(jump_hunk(&mut state.change_review, area, 1));
    assert_eq!(state.change_review.scroll, 5);
    assert!(!jump_hunk(&mut state.change_review, area, 1));
    let output = screen(&state, area.width, area.height);
    assert!(
        output.contains("other file")
            && output.contains("[ 2/2 ]")
            && !output.contains("src/lib.rs")
    );
    let draft = interaction::context(&state).unwrap();
    assert_eq!(draft.0, "other file");
    assert_eq!(draft.2.as_deref(), Some("@@ -28,2 +29,2 @@ fn confirm()"));
    let patch = interaction::patch_area(&state.change_review, area);
    let hit = interaction::position(
        &state.change_review,
        area,
        Position::new(patch.x + 4, patch.y + 2),
        false,
    );
    assert_eq!(hit, Some((7, 4)));
    state.ui_selection = Some(nit_core::UiSelection {
        pane: nit_core::UiSelectionPane::ChangesPatch,
        start_line: 7,
        start_col: 0,
        end_line: 7,
        end_col: 4,
    });
    assert_eq!(interaction::source_line(&state), Some((true, 29)));
    assert_eq!(interaction::context(&state), Some(draft));
    assert!(jump_hunk(&mut state.change_review, area, -1));
    assert_eq!(state.change_review.scroll, 0);
    for (w, h) in [(2, 2), (20, 8), (32, 17)] {
        screen(&state, w, h);
    }
}

#[test]
fn file_arrows_jump_past_all_hunks_in_a_file_and_reach_mode_only_changes() {
    let mut state = fixture();
    let review = &mut state.change_review;
    review.preview = [
        "diff --git a/first b/first",
        "--- a/first",
        "+++ b/first",
        "@@ -2,1 +2,1 @@",
        "-removed",
        "+added",
        "@@ -20,0 +21,1 @@",
        "+extra",
        "diff --git a/second b/second",
        "old mode 100644",
        "new mode 100755",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    crate::change_review::patch::prepare(review);
    let area = Rect::new(6, 9, 50, 18);
    for expanded in [false, true] {
        state.change_review.history_patch_open = expanded;
        let detail = layout(area, &state.change_review).detail;
        assert_eq!(
            file_hit(
                &state.change_review,
                area,
                Position::new(detail.x + 8, detail.y)
            ),
            Some(-1)
        );
        assert_eq!(
            file_hit(
                &state.change_review,
                area,
                Position::new(detail.x + 14, detail.y)
            ),
            Some(1)
        );
        assert!(!jump_file(&mut state.change_review, area, -1));
        state.change_review.horizontal_scroll = 8;
        assert!(jump_file(&mut state.change_review, area, 1));
        assert!(screen(&state, 50, 18).contains("Files  ‹ 2/2 ›"));
        assert_eq!(state.change_review.horizontal_scroll, 0);
        assert_eq!(
            state.change_review.preview[state.change_review.scroll],
            "old mode 100644"
        );
        let draft = interaction::context(&state).unwrap();
        assert_eq!(draft.0, "second");
        assert!(draft.2.is_none());
        assert!(!jump_file(&mut state.change_review, area, 1));
        assert!(jump_file(&mut state.change_review, area, -1));
        assert_eq!(state.change_review.scroll, 0);
        assert_eq!(state.change_review.selected, 0);
    }
}

#[test]
fn bounded_file_controls_stay_clickable_while_next_patch_is_pending() {
    let mut state = commit_diff();
    let review = &mut state.change_review;
    review.commit_file_count = 500;
    review.file_list_limited = true;
    review.patch_limited = true;
    let area = Rect::new(0, 0, 54, 16);
    let detail = layout(area, review).detail;
    let output = screen(&state, area.width, area.height);
    assert!(output.contains("Files  ‹ 1/500+ ›") && output.contains("Partial patch"));
    assert!(jump_file(&mut state.change_review, area, 1));
    assert_eq!(layout(area, &state.change_review).detail, detail);
    let point = Position::new(detail.x + 17, detail.y);
    assert_eq!(file_hit(&state.change_review, area, point), Some(1));
    let output = screen(&state, area.width, area.height);
    assert!(output.contains("Files  ‹ 2/500+ ›") && output.contains("Loading file…"));
    assert!(!output.contains("Partial patch") && !output.contains("src/lib.rs"));
}

#[test]
fn stage_header_shows_the_hunk_count_before_the_first_jump() {
    let mut state = fixture();
    let r = &mut state.change_review;
    r.commits.clear();
    r.preview_commit = None;
    r.files.push(nit_core::state::ChangedFile {
        path: "a.rs".into(),
        index: 'M',
        worktree: 'M',
    });
    r.preview_path = Some("a.rs".into());
    r.preview = [
        "Staged",
        "@@ -1 +1 @@",
        "-old",
        "+staged",
        "Unstaged",
        "@@ -1 +1 @@",
        "-staged",
        "+new",
    ]
    .map(str::to_owned)
    .to_vec();
    let area = Rect::new(0, 0, 64, 20);
    assert!(screen(&state, 64, 20).contains("[ 2 hunks ]"));
    assert!(jump_hunk(&mut state.change_review, area, 1));
    assert!(screen(&state, 64, 20).contains("[ 1/2 ]"));
}

#[test]
fn followup_tracks_the_first_rendered_line_after_expansion_and_resize() {
    use crate::widgets::change_review_view::{interaction, scroll_patch};
    for (before, after, expanded) in [(60, 60, true), (30, 76, false), (30, 76, true)] {
        let mut state = fixture();
        let r = &mut state.change_review;
        r.preview = (1..=80).map(|i| format!("+number-{i:03}")).collect();
        r.line_numbers = (1..=80).map(|i| (0, i)).collect();
        scroll_patch(r, Rect::new(0, 0, 176, before), 999, false);
        r.history_patch_open = expanded;
        let output = screen(&state, 176, after);
        let (_, visible) = output.split_once("+number-").unwrap();
        let line = visible[..3].parse::<usize>().unwrap();
        assert!(line > 1);
        assert_eq!(interaction::source_line(&state), Some((false, line)));
    }
}
