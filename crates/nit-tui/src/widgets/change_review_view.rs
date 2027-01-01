use std::borrow::Cow;

use nit_core::{state::ChangeReview, AppState, PaneId};
use ratatui::{
    layout::{Position, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph},
    Frame,
};

use crate::theme::Theme;

mod history;
pub(crate) mod interaction;
mod patch;
pub(crate) use history::{file_hit, jump_file};
use patch::{first_patch_row, gutter_width, paint_patch, path_tail, path_title};
pub(crate) use patch::{hunk_hit, jump_hunk};

struct Regions {
    summary: Rect,
    heading: Rect,
    files: Rect,
    detail: Rect,
    patch: Rect,
    footer: Rect,
}

fn split_footer(mut body: Rect) -> (Rect, Rect) {
    let height = u16::from(body.height >= 5);
    body.height -= height;
    let footer = Rect::new(body.x, body.bottom(), body.width, height);
    (body, footer)
}

fn regions(area: Rect, count: usize) -> Regions {
    let (inner, footer) = split_footer(Block::default().borders(Borders::ALL).inner(area));
    let row = |offset, height| Rect::new(inner.x, inner.y + offset, inner.width, height);
    let summary = row(0, inner.height.min(1));
    let body = inner.height - summary.height;
    // Keep actual entries and diff lines available in short panes.
    let heading_height = u16::from(body >= 6);
    let detail_height = u16::from(body >= 4);
    let content = body - heading_height - detail_height;
    let file_rows = (content / 3).max(1).min(content).min(count.min(8) as u16);
    let heading = row(summary.height, heading_height);
    let files = row(summary.height + heading.height, file_rows);
    let detail = row(files.bottom() - inner.y, detail_height);
    Regions {
        summary,
        heading,
        files,
        detail,
        patch: row(detail.bottom() - inner.y, content - file_rows),
        footer,
    }
}

/// Keep section names and right-aligned column labels on a single row.
fn section(frame: &mut Frame, area: Rect, label: &str, context: &str, theme: &Theme) {
    use unicode_width::UnicodeWidthStr;
    let width = usize::from(area.width);
    let available = width.saturating_sub(label.width() + 3);
    let context = history::clipped(context, available as u16);
    let gap = width.saturating_sub(label.width() + context.width() + 2);
    let line = Line::from(vec![
        Span::styled(
            format!(" {label}"),
            Style::default()
                .fg(theme.title)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(" ".repeat(gap)),
        Span::styled(context, theme.status_idle_style()),
    ]);
    frame.render_widget(Paragraph::new(line), area);
}

fn first_row(review: &ChangeReview, height: u16) -> usize {
    review
        .selected
        .saturating_add(1)
        .saturating_sub(height as usize)
}

/// Keep the last column out of both text layout and mouse selection when
/// scrolling. A jump can pin a short final hunk at the top of the preview.
fn content_area(mut area: Rect, rows: usize, first: usize) -> Rect {
    if area.width >= 18 && area.height > 0 && (first > 0 || rows > usize::from(area.height)) {
        area.width -= 1;
    }
    area
}

fn scrollable_area(
    frame: &mut Frame,
    area: Rect,
    rows: usize,
    first: usize,
    theme: &Theme,
) -> Rect {
    let content = content_area(area, rows, first);
    if content.width < area.width {
        let track = Rect::new(content.right(), area.y, 1, area.height);
        let max = rows.saturating_sub(usize::from(area.height)).max(first);
        super::scroll_indicator::draw(frame, track, first, max, theme);
    }
    content
}

// Show control characters in both patch text and paths, including embedded
// terminal escapes. Tabs in patch lines retain a readable indentation.
fn visible(text: &str) -> Cow<'_, str> {
    if !text.chars().any(char::is_control) {
        return Cow::Borrowed(text);
    }
    let mut out = String::new();
    for ch in text.chars() {
        if ch == '\t' {
            out.push_str("    ");
        } else if ch.is_control() {
            out.extend(ch.escape_default());
        } else {
            out.push(ch);
        }
    }
    Cow::Owned(out)
}

fn branch_label(review: &ChangeReview) -> Cow<'_, str> {
    let branch = visible(&review.branch);
    if review.files.is_empty() {
        return branch;
    }
    if review.detached {
        return Cow::Borrowed("HEAD (no branch)");
    }
    if review.unborn {
        return format!("No commits yet on {branch}").into();
    }
    let Some(upstream) = review.upstream.as_deref() else {
        return branch;
    };
    let mut label = format!("{branch}...{}", visible(upstream));
    let mut status = Vec::new();
    if review.upstream_gone {
        status.push("gone".into());
    }
    if review.ahead > 0 {
        status.push(format!("ahead {}", review.ahead));
    }
    if review.behind > 0 {
        status.push(format!("behind {}", review.behind));
    }
    if !status.is_empty() {
        label.push_str(&format!(" [{}]", status.join(", ")));
    }
    label.into()
}

pub fn render(frame: &mut Frame, area: Rect, state: &AppState, theme: &Theme) {
    let review = &state.change_review;
    let focused = state.focus == PaneId::Changes;
    let block = Block::default()
        .borders(Borders::ALL)
        .style(Style::default().bg(theme.background).fg(theme.foreground))
        .border_style(Style::default().fg(if focused {
            theme.border_focused
        } else {
            theme.border
        }))
        .title(Line::styled(
            format!(" CHANGES  {} ", branch_label(review)),
            Style::default()
                .fg(theme.title)
                .add_modifier(Modifier::BOLD),
        ));
    let (body, _) = split_footer(block.inner(area));
    frame.render_widget(block, area);
    frame
        .buffer_mut()
        .set_style(body, Style::default().bg(theme.list_background()));
    if review.files.is_empty() {
        history::render(frame, area, state, theme);
        return;
    }
    let r = regions(area, review.files.len());
    let muted = theme.status_idle_style();
    let mut conflicts = 0;
    let mut staged = 0;
    let mut unstaged = 0;
    let mut untracked = 0;
    for file in &review.files {
        if file.conflicted() {
            conflicts += 1;
        } else if file.index == '?' {
            untracked += 1;
        } else {
            staged += usize::from(file.index != ' ');
            unstaged += usize::from(file.worktree != ' ');
        }
    }
    let categories = [
        (conflicts, "conflicted", "!", theme.error),
        (staged, "staged", "S", theme.success),
        (unstaged, "unstaged", "W", theme.diff_modified),
        (untracked, "untracked", "?", theme.hl.r#type),
    ];
    let include_zero = r.summary.width >= 38 && conflicts == 0;
    let mut labels = categories
        .iter()
        .filter(|(n, _, _, _)| *n > 0 || include_zero)
        .filter(|(n, label, _, _)| *label != "conflicted" || *n > 0)
        .map(|(n, label, short, color)| (format!("{n} {label}"), *short, *n, *color))
        .collect::<Vec<_>>();
    let needed =
        labels.iter().map(|v| v.0.len()).sum::<usize>() + 3 * labels.len().saturating_sub(1) + 1;
    if needed > usize::from(r.summary.width) {
        labels.retain(|(_, _, n, _)| *n > 0);
        for (label, short, n, _) in &mut labels {
            *label = format!("{short} {n}");
        }
    }
    let mut summary = vec![Span::raw(" ")];
    for (i, (label, _, count, color)) in labels.into_iter().enumerate() {
        if i > 0 {
            summary.push(Span::styled(" · ", muted));
        }
        summary.push(Span::styled(
            label,
            if count > 0 {
                Style::default().fg(color)
            } else {
                muted
            },
        ));
    }
    if review.truncated {
        summary.push(Span::styled(" · limited", muted));
    }
    frame.render_widget(Paragraph::new(Line::from(summary)), r.summary);
    section(
        frame,
        r.heading,
        "Changed files",
        &format!("{}", review.files.len()),
        theme,
    );
    let first = first_row(review, r.files.height);
    let files = scrollable_area(frame, r.files, review.files.len(), first, theme);
    for (row, file) in review
        .files
        .iter()
        .skip(first)
        .take(r.files.height as usize)
        .enumerate()
    {
        let selected = first + row == review.selected;
        let style = if selected {
            Style::default().bg(theme.selection_bg)
        } else {
            Style::default()
        };
        let path = file.path.to_string_lossy();
        let line = Line::from(vec![
            Span::styled(if selected { "› " } else { "  " }, style.fg(theme.accent)),
            Span::styled(
                file.index.to_string(),
                style.fg(status_color(file.index, true, file.conflicted(), theme)),
            ),
            Span::styled(
                format!("{} ", file.worktree),
                style.fg(status_color(file.worktree, false, file.conflicted(), theme)),
            ),
            Span::styled(
                path_tail(&path, files.width.saturating_sub(5)),
                style.fg(theme.foreground),
            ),
        ]);
        frame.render_widget(
            Paragraph::new(line).style(style),
            Rect::new(files.x, files.y + row as u16, files.width, 1),
        );
    }
    if let Some(file) = review.files.get(review.selected) {
        path_title(frame, r.detail, review, &file.path.to_string_lossy(), theme);
    }
    let current = interaction::ready(review);
    if let Some(message) = &review.message {
        frame.render_widget(Paragraph::new(visible(message)).style(muted), r.patch);
    } else if !current {
        frame.render_widget(Paragraph::new("Loading diff…").style(muted), r.patch);
    } else {
        paint_patch(frame, state, r.patch, theme);
    }
    let mut footer = Vec::new();
    let mut remaining = usize::from(r.footer.width);
    for (label, style) in [
        ("f Follow up", Style::default().fg(theme.accent)),
        ("  ↑↓ file", muted),
        ("  ↵ open", muted),
        ("  PgDn diff", muted),
    ] {
        let width = unicode_width::UnicodeWidthStr::width(label);
        if width <= remaining {
            footer.push(Span::styled(label, style));
            remaining -= width;
        }
    }
    frame.render_widget(Paragraph::new(Line::from(footer)), r.footer);
}

fn status_color(code: char, staged: bool, conflict: bool, theme: &Theme) -> Color {
    if conflict {
        return theme.error;
    }
    match code {
        'D' => theme.diff_deleted,
        '?' => theme.hl.r#type,
        'A' => theme.diff_added,
        ' ' => theme.muted,
        _ if staged => theme.success,
        _ => theme.diff_modified,
    }
}

fn hunk_boundary(line: &str) -> Option<bool> {
    if line.starts_with("@@") {
        Some(true)
    } else if line.starts_with("diff --")
        || matches!(line, "Staged" | "Unstaged" | "Merge conflict")
    {
        Some(false)
    } else {
        None
    }
}

fn patch_line(text: &str, in_hunk: bool, theme: &Theme) -> Line<'static> {
    let plain = Style::default();
    let heading = plain.add_modifier(Modifier::BOLD);
    let style = match text {
        "Staged" => heading.fg(theme.success),
        "Unstaged" => heading.fg(theme.diff_modified),
        "Merge conflict" => heading.fg(theme.error),
        _ if text.starts_with("@@") => {
            let delimiter = if text.starts_with("@@@") { "@@@" } else { "@@" };
            if let Some((range, context)) = text[delimiter.len()..].split_once(delimiter) {
                return Line::from(vec![
                    Span::styled(
                        format!("{delimiter}{range}{delimiter}"),
                        heading.fg(theme.hl.number),
                    ),
                    Span::styled(visible(context).into_owned(), plain.fg(theme.muted)),
                ]);
            }
            heading.fg(theme.hl.number)
        }
        _ if text.starts_with("diff --") => heading.fg(theme.hl.r#type),
        _ if text.starts_with("+++ ") || text.starts_with("--- ") => {
            // A source line can itself start with "++ " or "-- ". Only the
            // pre-hunk path pair belongs to the patch header.
            if !in_hunk {
                heading.fg(theme.hl.r#type)
            } else if text.starts_with('+') {
                plain.fg(theme.diff_added)
            } else {
                plain.fg(theme.diff_deleted)
            }
        }
        _ if text.starts_with('+') => plain.fg(theme.diff_added),
        _ if text.starts_with('-') => plain.fg(theme.diff_deleted),
        _ if text.starts_with(' ') => plain.fg(theme.foreground),
        _ => plain.fg(theme.muted),
    };
    Line::styled(visible(text).into_owned(), style)
}

pub(crate) fn select(review: &mut ChangeReview, index: usize) {
    let count = if review.files.is_empty() {
        review.commits.len()
    } else {
        review.files.len()
    };
    let next = index.min(count.saturating_sub(1));
    if next != review.selected {
        review.selected = next;
        review.preview_commit = None;
        review.commit_file = 0;
        review.commit_file_count = 0;
        review.file_list_limited = false;
        review.patch_limited = false;
        review.scroll = 0;
        review.horizontal_scroll = 0;
        review.refresh = true;
    }
}

pub(crate) fn move_file(review: &mut ChangeReview, delta: isize) {
    select(review, review.selected.saturating_add_signed(delta));
}

pub(crate) fn scroll_patch(review: &mut ChangeReview, area: Rect, delta: isize, page: bool) {
    let patch = if review.files.is_empty() {
        history::layout(area, review).patch
    } else {
        regions(area, review.files.len()).patch
    };
    let rows = patch.height.max(1) as usize;
    let amount = if page {
        delta.saturating_mul(rows as isize)
    } else {
        delta
    };
    review.scroll = review.scroll.saturating_add_signed(amount).min(
        review
            .preview
            .len()
            .saturating_sub(rows)
            .max(first_patch_row(review)),
    );
}

pub(crate) fn mouse_select(review: &mut ChangeReview, area: Rect, point: Position) {
    if review.files.is_empty() {
        if history::click(review, area, point) {
            return;
        }
        let rows = history::layout(area, review).commits;
        let first = first_row(review, rows.height);
        if content_area(rows, review.commits.len(), first).contains(point) {
            select(review, first + usize::from(point.y - rows.y));
        }
        return;
    }
    let r = regions(area, review.files.len());
    let first = first_row(review, r.files.height);
    if content_area(r.files, review.files.len(), first).contains(point) {
        select(review, first + usize::from(point.y - r.files.y));
    }
}

pub(crate) fn mouse_scroll(review: &mut ChangeReview, area: Rect, point: Position, delta: i32) {
    if review.files.is_empty() {
        let r = history::layout(area, review);
        if r.commits.contains(point) {
            move_file(review, delta as isize);
        } else if r.patch.contains(point) {
            scroll_patch(review, area, delta as isize, false);
        }
        return;
    }
    if regions(area, review.files.len()).files.contains(point) {
        move_file(review, delta as isize);
    } else {
        scroll_patch(review, area, delta as isize, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nit_core::{state::ChangedFile, Buffer};
    use ratatui::{backend::TestBackend, Terminal};

    fn state() -> AppState {
        let mut state = AppState::new(
            ".".into(),
            Buffer::empty("e", None),
            Buffer::empty("n", None),
        );
        state.change_review.files = vec![
            ChangedFile {
                path: "one.rs".into(),
                index: 'M',
                worktree: 'M',
            },
            ChangedFile {
                path: "new\nfile".into(),
                index: '?',
                worktree: '?',
            },
        ];
        state.change_review.preview_path = Some("one.rs".into());
        state.change_review.preview = vec!["@@ -1 +1 @@".into(), "-old".into(), "+new".into()];
        state
    }

    fn screen(state: &AppState, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|f| render(f, f.size(), state, &Theme::default()))
            .unwrap();
        terminal
            .backend()
            .buffer()
            .content
            .chunks(width as usize)
            .map(|row| row.iter().map(|c| c.symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn review_paints_the_theme_on_empty_and_populated_worktrees() {
        let theme = Theme {
            background: Color::Rgb(9, 19, 29),
            list_background: Color::Rgb(70, 81, 92),
            ..Theme::default()
        };
        let mut state = state();
        let mut terminal = Terminal::new(TestBackend::new(64, 15)).unwrap();
        for empty in [false, true] {
            if empty {
                state.change_review.files.clear();
            }
            terminal
                .draw(|frame| render(frame, frame.size(), &state, &theme))
                .unwrap();
            let buffer = terminal.backend().buffer();
            let r = regions(buffer.area, state.change_review.files.len());
            // Leave the border and the bottom row of shortcuts on the main canvas.
            let body = Rect::new(1, 1, buffer.area.width - 2, buffer.area.height - 3);
            for y in 0..buffer.area.height {
                for x in 0..buffer.area.width {
                    let point = Position::new(x, y);
                    let expected = if !empty && r.files.contains(point) && y == r.files.y {
                        theme.selection_bg
                    } else if body.contains(point) {
                        theme.list_background()
                    } else {
                        theme.background
                    };
                    assert_eq!(buffer.get(x, y).bg, expected, "{point:?}");
                }
            }
            let status = buffer.get(2, 1);
            assert_eq!(status.fg, theme.success);
            assert!(!status.modifier.contains(Modifier::DIM));
        }
    }

    #[test]
    fn patch_selection_keeps_diff_colors_and_leaves_the_gutter_unselected() {
        let mut state = state();
        state.change_review.line_numbers = vec![(0, 0), (1, 0), (0, 1)];
        state.ui_selection = Some(nit_core::UiSelection {
            pane: nit_core::UiSelectionPane::ChangesPatch,
            start_line: 1,
            start_col: 0,
            end_line: 2,
            end_col: 2,
        });
        let theme = Theme::default();
        let mut terminal = Terminal::new(TestBackend::new(64, 15)).unwrap();
        terminal
            .draw(|f| render(f, f.size(), &state, &theme))
            .unwrap();
        let buffer = terminal.backend().buffer();
        let text = interaction::patch_area(&state.change_review, buffer.area);
        for (y, color) in [
            (text.y + 1, theme.diff_deleted),
            (text.y + 2, theme.diff_added),
        ] {
            let sign = buffer.get(text.x, y);
            assert_eq!(sign.fg, color);
            assert_eq!(sign.bg, theme.selection_bg);
            assert_eq!(buffer.get(text.x - 1, y).bg, theme.list_background());
        }
        assert_eq!(
            buffer.get(text.x + 3, text.y + 2).bg,
            theme.list_background()
        );
    }

    #[test]
    fn review_shows_status_counts_and_only_the_selected_patch() {
        let mut state = state();
        let output = screen(&state, 62, 15);
        for s in [
            "1 staged · 1 unstaged · 1 untracked",
            "Changed files",
            "Patch",
            "› MM one.rs",
            "?? new\\nfile",
            "-old",
            "+new",
        ] {
            assert!(output.contains(s), "{s}: {output}");
        }
        let area = Rect::new(0, 0, 62, 15);
        let rows = regions(area, 2).files;
        mouse_select(
            &mut state.change_review,
            area,
            Position::new(rows.x, rows.y + 1),
        );
        assert_eq!(state.change_review.selected, 1);
        assert!(state.change_review.refresh);
        let output = screen(&state, 22, 10);
        assert!(output.contains("Loading diff"));
        assert!(!output.contains("-old"));
        screen(&state, 3, 2);
    }

    #[test]
    fn patch_thumb_tracks_the_viewport_and_never_masks_the_last_column() {
        let mut state = state();
        for width in [20, 26, 40, 73] {
            let area = Rect::new(0, 0, width, 18);
            let patch = regions(area, 2).patch;
            let page = usize::from(patch.height);
            let review = &mut state.change_review;
            review.scroll = 0;
            review.horizontal_scroll = 0;
            review.preview = vec![format!("+{}Z", "x".repeat(80)); page * 2];
            review.line_numbers = vec![(0, 23); page * 2];
            let rail = Position::new(patch.right() - 1, patch.y);
            assert_eq!(interaction::position(review, area, rail, false), None);
            interaction::horizontal(review, area, 500);
            let last = Position::new(rail.x - 1, rail.y);
            assert_eq!(
                interaction::position(review, area, last, false),
                Some((0, 81))
            );
            let painted = screen(&state, width, area.height);
            assert!(
                painted
                    .lines()
                    .nth(patch.y as usize)
                    .unwrap()
                    .ends_with("Z█│"),
                "{painted}"
            );

            mouse_scroll(&mut state.change_review, area, rail, page as i32);
            let painted = screen(&state, width, area.height);
            assert!(painted
                .lines()
                .nth(patch.y as usize)
                .unwrap()
                .ends_with("Z││"));
            assert!(painted
                .lines()
                .nth(patch.bottom() as usize - 1)
                .unwrap()
                .ends_with("Z█│"));
        }
    }

    #[test]
    fn fitting_patches_hide_the_track_until_a_hunk_jump_hides_rows() {
        let mut state = state();
        let area = Rect::new(0, 0, 45, 20);
        let patch = regions(area, 2).patch;
        let page = usize::from(patch.height);
        state.change_review.preview.resize(page, " context".into());
        state.change_review.preview[page - 1] = "@@ -9 +9 @@".into();
        assert!(!screen(&state, 45, 20).contains('█'));
        assert!(jump_hunk(&mut state.change_review, area, 1));
        assert_eq!(state.change_review.scroll, page - 1);
        let painted = screen(&state, 45, 20);
        assert!(painted
            .lines()
            .nth(patch.y as usize)
            .unwrap()
            .contains("@@ -9 +9 @@"));
        assert!(painted
            .lines()
            .nth(patch.bottom() as usize - 1)
            .unwrap()
            .ends_with("█│"));
        assert!(!screen(&state, 19, 20).contains('█'));
        state.change_review.message = Some("Loading".into());
        assert!(!screen(&state, 45, 20).contains('█'));
    }

    #[test]
    fn lists_and_patches_scroll_independently_in_changes_and_history() {
        use nit_core::state::ReviewCommit;
        let mut state = state();
        let area = Rect::new(0, 0, 60, 24);
        let review = &mut state.change_review;
        review.files.resize(12, review.files[0].clone());
        review.preview = vec![" context".into(); 50];
        let files = regions(area, 12).files;
        let last = Position::new(files.right() - 1, files.bottom() - 1);
        mouse_select(review, area, last);
        assert_eq!(review.selected, 0);
        assert_eq!(screen(&state, 60, 24).matches('█').count(), 2);
        mouse_scroll(&mut state.change_review, area, last, 11);
        assert!(screen(&state, 60, 24)
            .lines()
            .nth(last.y as usize)
            .unwrap()
            .ends_with("█│"));

        let review = &mut state.change_review;
        review.files.clear();
        review.commits = (0..12)
            .map(|i| ReviewCommit {
                id: format!("{i:07}"),
                subject: "A long subject ".repeat(6),
                author: "Author".into(),
                date: "2026-12-26".into(),
            })
            .collect();
        review.preview_commit = Some(review.commits[11].id.clone());
        let commits = history::layout(area, review).commits;
        mouse_select(review, area, Position::new(commits.right() - 1, commits.y));
        assert_eq!(review.selected, 11);
        let painted = screen(&state, 60, 24);
        assert!(painted.contains("2026-12-26█│"), "{painted}");
        assert_eq!(painted.matches('█').count(), 2);
        state.change_review.history_patch_open = true;
        assert_eq!(screen(&state, 60, 24).matches('█').count(), 1);
    }

    #[test]
    fn review_scroll_bounds_match_visible_rows() {
        let mut state = state();
        let area = Rect::new(0, 0, 35, 10);
        state.change_review.preview = vec!["context".into(); 20];
        let visible = regions(area, 2).patch.height as usize;
        scroll_patch(&mut state.change_review, area, 1, true);
        assert_eq!(state.change_review.scroll, visible);
        scroll_patch(&mut state.change_review, area, 100, false);
        assert_eq!(state.change_review.scroll, 20 - visible);
        move_file(&mut state.change_review, 1);
        assert_eq!(state.change_review.scroll, 0);
    }
}
