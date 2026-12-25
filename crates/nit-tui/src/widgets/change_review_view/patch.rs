use super::*;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

pub(super) fn first_patch_row(review: &ChangeReview) -> usize {
    review.scroll.min(review.preview.len().saturating_sub(1))
}

fn starts(review: &ChangeReview) -> impl DoubleEndedIterator<Item = usize> + '_ {
    // Unprocessed previews can also arrive from an embedded caller.
    let raw = if review.line_numbers.is_empty() {
        &review.preview[..]
    } else {
        &[]
    };
    review.hunks.keys().copied().chain(
        raw.iter()
            .enumerate()
            .filter_map(|(i, s)| s.starts_with("@@").then_some(i)),
    )
}

pub(crate) fn jump_hunk(review: &mut ChangeReview, area: Rect, delta: isize) -> bool {
    if !interaction::ready(review) || interaction::patch_area(review, area).is_empty() {
        return false;
    }
    let top = first_patch_row(review);
    let target = match delta.signum() {
        -1 => starts(review).rfind(|&row| row < top),
        1 => starts(review).find(|&row| row > top),
        _ => None,
    };
    let Some(row) = target else { return false };
    // A short final hunk can still be the top row. This keeps the title,
    // the selected hunk and Follow up in sync across files.
    review.scroll = row;
    review.horizontal_scroll = 0;
    true
}

fn controls(review: &ChangeReview, area: Rect) -> Option<(String, u16)> {
    if !interaction::ready(review) || area.is_empty() {
        return None;
    }
    let total = starts(review).count();
    if total < 2 {
        return None;
    }
    let current = starts(review)
        .take_while(|&i| i <= first_patch_row(review))
        .count();
    let label = if current == 0 {
        format!(" [ {total} hunks ] ")
    } else {
        format!(" [ {current}/{total} ] ")
    };
    let width = label.width() as u16;
    (area.width >= width + 10).then_some((label, width))
}

pub(crate) fn hunk_hit(review: &ChangeReview, area: Rect, point: Position) -> Option<isize> {
    let row = if review.files.is_empty() {
        history::layout(area, review).path
    } else {
        regions(area, review.files.len()).detail
    };
    if !row.contains(point) {
        return None;
    }
    let (_, width) = controls(review, row)?;
    if point.x < row.right() - width {
        None
    } else if point.x < row.right() - width + 3 {
        Some(-1)
    } else if point.x >= row.right() - 3 {
        Some(1)
    } else {
        None
    }
}

// A filename usually distinguishes two files deeper in the same directory.
pub(super) fn path_tail(path: &str, width: u16) -> String {
    let path = visible(path);
    if path.width() <= usize::from(width) {
        return path.into_owned();
    }
    if width == 0 {
        return String::new();
    }
    let mut start = path.len();
    let mut left = usize::from(width - 1);
    for (idx, ch) in path.char_indices().rev() {
        let Some(rest) = left.checked_sub(ch.width().unwrap_or(0)) else {
            break;
        };
        left = rest;
        start = idx;
    }
    format!("…{}", &path[start..])
}

pub(super) fn path_title(
    frame: &mut Frame,
    area: Rect,
    review: &ChangeReview,
    path: &str,
    theme: &Theme,
) {
    if area.is_empty() {
        return;
    }
    let (buttons, width) = controls(review, area).unwrap_or_default();
    let prefix = match review.files.get(review.selected) {
        Some(file) if area.width >= width + 26 => match (file.index, file.worktree) {
            _ if file.conflicted() => " Conflict  ",
            ('?', _) => " Untracked  ",
            (' ', _) => " Unstaged  ",
            (_, ' ') => " Staged  ",
            _ => " Patch  ",
        },
        _ => " ",
    };
    let room = area.width.saturating_sub(width + prefix.len() as u16 + 1);
    let name = path_tail(path, room);
    let spare = usize::from(room).saturating_sub(name.width());
    let bold = Style::default().add_modifier(Modifier::BOLD);
    let mut line = Line::from(vec![
        Span::styled(prefix, theme.status_idle_style()),
        Span::styled(name, bold.fg(theme.title)),
    ]);
    if width > 0 && spare >= 5 && buttons.contains('/') {
        line.spans.push(Span::styled(
            format!("{:>size$}", "Hunk", size = spare + 1),
            theme.status_idle_style(),
        ));
    }
    frame.render_widget(Paragraph::new(line), area);
    if width > 0 {
        frame.render_widget(
            Paragraph::new(buttons).style(bold.fg(theme.accent)),
            Rect::new(area.right() - width, area.y, width, 1),
        );
    }
}

// Keep at least 20 columns of code, dropping the old number first.
#[derive(Default)]
struct Gutter {
    digits: usize,
    dual: bool,
}

impl Gutter {
    fn new(review: &ChangeReview, width: u16) -> Self {
        let Some(largest) = review
            .line_numbers
            .iter()
            .map(|&(a, b)| a.max(b))
            .max()
            .filter(|n| *n > 0)
        else {
            return Self::default();
        };
        let digits = (largest.ilog10() as usize + 1).max(2);
        if usize::from(width) < digits + 22 {
            return Self::default();
        }
        Self {
            digits,
            dual: usize::from(width) >= digits * 2 + 34,
        }
    }

    fn width(&self) -> u16 {
        match (self.digits as u16, self.dual) {
            (0, _) => 0,
            (n, true) => n * 2 + 3,
            (n, false) => n + 2,
        }
    }

    fn line(&self, (old, new): (usize, usize), theme: &Theme) -> Line<'static> {
        let number = |n, color| {
            let digits = self.digits;
            let text = if n == 0 {
                " ".repeat(digits + 1)
            } else {
                format!("{n:>digits$} ")
            };
            Span::styled(text, Style::default().fg(color))
        };
        let mut spans = vec![Span::raw(" ")];
        if self.dual || new == 0 {
            spans.push(number(
                old,
                if new == 0 {
                    theme.diff_deleted
                } else {
                    theme.muted
                },
            ));
        }
        if self.dual || new > 0 {
            spans.push(number(
                new,
                if old == 0 {
                    theme.diff_added
                } else {
                    theme.muted
                },
            ));
        }
        Line::from(spans)
    }
}

pub(super) fn gutter_width(review: &ChangeReview, width: u16) -> u16 {
    Gutter::new(review, width).width()
}

fn hunk_heading(text: &str, theme: &Theme) -> Line<'static> {
    let (range, context) = text.split_once("  ·  ").unwrap_or((text, ""));
    let mut spans = vec![Span::styled(
        visible(range).into_owned(),
        Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD),
    )];
    if !context.is_empty() {
        spans.push(Span::styled("  ·  ", theme.status_idle_style()));
        spans.push(Span::styled(
            visible(context).into_owned(),
            Style::default().fg(theme.title),
        ));
    }
    Line::from(spans)
}

pub(super) fn paint_patch(frame: &mut Frame, state: &AppState, patch: Rect, theme: &Theme) {
    if patch.is_empty() {
        return;
    }
    let review = &state.change_review;
    let start = first_patch_row(review);
    let patch = scrollable_area(frame, patch, review.preview.len(), start, theme);
    let numbers = Gutter::new(review, patch.width);
    let width = numbers.width();
    let mut in_hunk = review.line_numbers.is_empty()
        && review.preview[..start]
            .iter()
            .rev()
            .find_map(|l| hunk_boundary(l))
            .unwrap_or(false);
    let rows = review.preview[start..]
        .iter()
        .take(usize::from(patch.height))
        .enumerate();
    let mut lines = Vec::new();
    let mut gutter = Vec::new();
    for (i, text) in rows {
        let index = i + start;
        let coords = review.line_numbers.get(index).copied().unwrap_or_default();
        let heading = review.hunks.contains_key(&index);
        if let Some(boundary) = hunk_boundary(text) {
            in_hunk = boundary;
        }
        let line = if heading {
            hunk_heading(text, theme)
        } else if review.preview_files.contains_key(&index) && index != 0 {
            Line::styled(
                visible(text).into_owned(),
                Style::default()
                    .fg(theme.title)
                    .add_modifier(Modifier::BOLD),
            )
        } else {
            patch_line(text, in_hunk || coords != (0, 0), theme)
        };
        if width > 0 {
            gutter.push(if heading {
                Line::styled(" ▸", Style::default().fg(theme.accent))
            } else {
                numbers.line(coords, theme)
            });
        }
        lines.push(line);
    }
    if width > 0 {
        frame.render_widget(
            Paragraph::new(gutter),
            Rect::new(patch.x, patch.y, width, patch.height),
        );
    }
    let text_area = Rect::new(patch.x + width, patch.y, patch.width - width, patch.height);
    frame.render_widget(
        Paragraph::new(interaction::highlight(state, lines, start, theme))
            .style(Style::default().bg(theme.background))
            .scroll((0, review.horizontal_scroll)),
        text_area,
    );
}
