use super::*;
use unicode_width::UnicodeWidthStr;

pub(super) struct Layout {
    summary: Rect,
    tracking: Rect,
    heading: Rect,
    pub(super) commits: Rect,
    detail: Rect,
    pub(super) path: Rect,
    pub(super) patch: Rect,
    pub(super) footer: Rect,
}

impl Layout {
    pub(super) fn list_area(&self) -> Rect {
        Rect::new(
            self.summary.x,
            self.summary.y,
            self.summary.width,
            self.summary.height + self.tracking.height + self.heading.height + self.commits.height,
        )
    }
}

pub(super) fn layout(area: Rect, review: &ChangeReview) -> Layout {
    let inner = Block::default().borders(Borders::ALL).inner(area);
    let mut body = inner;
    let footer = if body.height >= 5 {
        body.height -= 1;
        Rect::new(body.x, body.bottom(), body.width, 1)
    } else {
        Rect::default()
    };
    let mut take = |n: u16| {
        let h = n.min(body.height);
        let result = Rect::new(body.x, body.y, body.width, h);
        body.y += h;
        body.height -= h;
        result
    };
    let summary = take(1);
    let tracking = take(u16::from(
        inner.height >= 8 && !review.history_patch_open && !inline_tracking(review, inner.width),
    ));
    let expanded = review.history_patch_open && !review.commits.is_empty();
    let heading = take(u16::from(!expanded && inner.height >= 9));
    let remaining = inner
        .height
        .saturating_sub(summary.height + tracking.height + heading.height + footer.height);
    // Hold the file arrows still while fetching a new large-commit page.
    let has_path = review.commit_file_count > 0
        || (interaction::ready(review) && !review.preview_files.is_empty());
    let count = if expanded {
        0
    } else if remaining < 4 {
        remaining.min(1)
    } else {
        (remaining
            .saturating_sub(u16::from(has_path))
            .saturating_mul(2)
            / 5)
        .clamp(1, 5)
    };
    let commits = take(count.min(review.commits.len() as u16));
    let details = remaining.saturating_sub(commits.height);
    let detail = take(u16::from(
        !review.commits.is_empty() && (!has_path || details >= 4),
    ));
    let path = take(u16::from(has_path));
    let patch = body;
    Layout {
        summary,
        tracking,
        heading,
        commits,
        detail,
        path,
        patch,
        footer,
    }
}

fn inline_tracking(review: &ChangeReview, width: u16) -> bool {
    !review.unborn && usize::from(width) >= tracking(review, width).width() + 24
}

fn file_position(review: &ChangeReview) -> Option<(usize, usize)> {
    if !review.files.is_empty() {
        return None;
    }
    // Keep accepting rapid file jumps while the worker is fetching a patch.
    if review.commit_file_count > 1 {
        return Some((review.commit_file, review.commit_file_count));
    }
    if review.preview_files.len() < 2 || !interaction::ready(review) {
        return None;
    }
    let current = review
        .preview_files
        .range(..=first_patch_row(review))
        .count()
        .checked_sub(1)?;
    Some((current, review.preview_files.len()))
}

pub(crate) fn jump_file(review: &mut ChangeReview, area: Rect, delta: isize) -> bool {
    let Some((current, total)) = file_position(review) else {
        return false;
    };
    let target = current.saturating_add_signed(delta).min(total - 1);
    if current == target || layout(area, review).patch.is_empty() {
        return false;
    }
    if review.commit_file_count > 0 {
        review.commit_file = target;
        review.preview_commit = None;
        review.preview.clear();
        review.preview_files.clear();
        review.hunks.clear();
        review.line_numbers.clear();
        review.preview_generation = review.preview_generation.wrapping_add(1);
        review.patch_limited = false;
        review.scroll = 0;
        review.refresh = true;
    } else {
        let Some((&start, path)) = review.preview_files.iter().nth(target) else {
            return false;
        };
        // Later files have an inline divider. Land on their first actual
        // change, including mode-only and binary changes without a hunk.
        review.scroll = (start + usize::from(start > 0 && !path.is_empty()))
            .min(review.preview.len().saturating_sub(1));
    }
    review.horizontal_scroll = 0;
    true
}

fn file_label(review: &ChangeReview) -> Option<String> {
    let (current, total) = file_position(review)?;
    let more = if review.file_list_limited { "+" } else { "" };
    Some(format!("Files  ‹ {}/{total}{more} ›", current + 1))
}

pub(crate) fn file_hit(review: &ChangeReview, area: Rect, point: Position) -> Option<isize> {
    let detail = layout(area, review).detail;
    if !detail.contains(point) {
        return None;
    }
    let label = file_label(review)?;
    let x = usize::from(point.x - detail.x);
    if (7..=9).contains(&x) {
        Some(-1)
    } else if (label.width() - 1..=label.width() + 1).contains(&x) {
        Some(1)
    } else {
        None
    }
}

fn tracking(review: &ChangeReview, width: u16) -> String {
    if review.detached {
        return "Detached HEAD".into();
    }
    let Some(upstream) = &review.upstream else {
        return "No upstream configured".into();
    };
    let branch = visible(upstream);
    if review.upstream_gone {
        format!("Upstream gone · {branch}")
    } else if review.ahead == 0 && review.behind == 0 {
        format!("Matches {branch}")
    } else {
        let full = format!(
            "{} ahead · {} behind · {branch}",
            review.ahead, review.behind
        );
        if full.width() <= usize::from(width) {
            full
        } else {
            format!("↑{} ↓{} vs {branch}", review.ahead, review.behind)
        }
    }
}

pub(super) fn clipped(text: &str, width: u16) -> String {
    let text = visible(text);
    if text.width() <= usize::from(width) {
        return text.into_owned();
    }
    let mut value = String::new();
    let mut used = 1;
    for ch in text.chars() {
        used += unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if used > usize::from(width) {
            break;
        }
        value.push(ch);
    }
    if width > 0 {
        value.push('…');
    }
    value
}

pub(super) fn action(review: &ChangeReview, width: u16) -> &'static str {
    match (review.history_patch_open, width >= 30) {
        (true, true) => "‹ Back · Esc",
        (true, false) => "‹ Back",
        (false, true) => "Open · Enter",
        (false, false) => "Open",
    }
}

const RECENT: &str = "Recent commits";

// Count commits above the current one, including those outside the viewport.
// Use the same bounds for painting and clicking, even with the list folded.
fn newer_link(review: &ChangeReview, layout: &Layout) -> Option<(Rect, String)> {
    if review.selected == 0 || review.selected >= review.commits.len() {
        return None;
    }
    let mut text = format!("↑ {} newer", review.selected);
    let (row, start) = if review.history_patch_open {
        let row = layout.summary;
        let start = row.width.checked_sub(text.width() as u16 + 1)?;
        if start < 12 {
            return None;
        }
        (row, start)
    } else {
        let row = layout.heading;
        let start = RECENT.width() as u16 + 3;
        if row.width >= 40 {
            text.push_str(" · Home");
        }
        (row, start)
    };
    let width = text.width() as u16;
    (row.height > 0 && start + width < row.width)
        .then(|| (Rect::new(row.x + start, row.y, width, 1), text))
}

pub(super) fn click(review: &mut ChangeReview, area: Rect, point: Position) -> bool {
    let layout = layout(area, review);
    if newer_link(review, &layout).is_some_and(|(link, _)| link.contains(point)) {
        review.history_patch_open = false;
        select(review, 0);
        return true;
    }
    let footer = layout.footer;
    let label = action(review, footer.width);
    if !review.commits.is_empty()
        && footer.contains(point)
        && point.x - footer.x < label.width() as u16
    {
        review.history_patch_open = !review.history_patch_open;
        true
    } else {
        false
    }
}

pub(super) fn render(frame: &mut Frame, area: Rect, state: &AppState, theme: &Theme) {
    let review = &state.change_review;
    let r = layout(area, review);
    if !review.history_patch_open {
        frame.render_widget(
            Block::default().style(Style::default().bg(theme.list_background())),
            r.list_area(),
        );
    }
    let muted = theme.status_idle_style();
    let title = Style::default()
        .fg(theme.title)
        .add_modifier(Modifier::BOLD);
    if review.commits.is_empty() {
        if let Some(message) = review.message.as_deref() {
            frame.render_widget(Paragraph::new(visible(message)).style(muted), r.summary);
            return;
        }
    }
    let status = if review.unborn {
        "No commits yet"
    } else {
        "Working tree clean"
    };
    let newer = newer_link(review, &r);
    if let Some(commit) = review
        .commits
        .get(review.selected)
        .filter(|_| review.history_patch_open)
    {
        let subject_width = newer.as_ref().map_or(r.summary.width, |(link, _)| {
            link.x.saturating_sub(r.summary.x + 1)
        });
        frame.render_widget(
            Paragraph::new(format!(
                " {}",
                clipped(&commit.subject, subject_width.saturating_sub(1))
            ))
            .style(title),
            r.summary,
        );
    } else {
        frame.render_widget(
            Paragraph::new(format!(" {status}")).style(if review.unborn {
                muted
            } else {
                Style::default().fg(theme.success)
            }),
            r.summary,
        );
    }
    let tracking_area = if !review.history_patch_open && inline_tracking(review, r.summary.width) {
        let width = tracking(review, r.summary.width).width() as u16 + 2;
        Rect::new(
            r.summary.right() - width,
            r.summary.y,
            width,
            r.summary.height,
        )
    } else {
        r.tracking
    };
    frame.render_widget(
        Paragraph::new(format!(
            " {}",
            clipped(
                &tracking(review, tracking_area.width.saturating_sub(1)),
                tracking_area.width.saturating_sub(1),
            )
        ))
        .style(if review.upstream_gone || review.behind > 0 {
            Style::default().fg(theme.warning)
        } else if review.upstream.is_some() && !review.detached {
            Style::default().fg(theme.hl.link)
        } else {
            muted
        }),
        tracking_area,
    );
    if review.commits.is_empty() {
        return;
    }
    let (date_label, date_width) = match r.commits.width {
        72.. => ("Date and time", 19),
        52.. => ("Date", 10),
        _ => ("", 0),
    };
    let show_date = date_width > 0;
    section(
        frame,
        r.heading,
        if review.selected == 0 && r.heading.width >= 32 {
            "Recent commits · newest first"
        } else {
            RECENT
        },
        &format!("{date_label:<date_width$}"),
        theme,
    );
    if let Some((link, text)) = newer {
        frame.render_widget(
            Paragraph::new(text).style(Style::default().fg(theme.hl.link)),
            link,
        );
    }
    let first = first_row(review, r.commits.height);
    let commits = scrollable_area(frame, r.commits, review.commits.len(), first, theme);
    for (i, commit) in review
        .commits
        .iter()
        .enumerate()
        .skip(first)
        .take(r.commits.height.into())
    {
        let selected = i == review.selected;
        let style = if selected {
            Style::default().bg(theme.selection_bg)
        } else {
            Style::default()
        };
        let hash: String = commit.id.chars().take(7).collect();
        // Date rows already leave a trailing cell aligned with the heading.
        let subject_width = if show_date {
            r.commits.width.saturating_sub(12 + date_width as u16)
        } else {
            commits.width.saturating_sub(10)
        };
        let subject = clipped(&commit.subject, subject_width);
        let mut spans = vec![
            Span::styled(
                if selected { "› " } else { "  " },
                style.fg(theme.title_focused),
            ),
            Span::styled(
                format!("{hash} "),
                if selected {
                    style.fg(theme.title_focused)
                } else {
                    style.fg(theme.muted)
                },
            ),
            Span::styled(
                subject.clone(),
                if selected {
                    style.fg(theme.foreground).add_modifier(Modifier::BOLD)
                } else {
                    style.fg(theme.foreground)
                },
            ),
        ];
        if show_date {
            spans.push(Span::raw(" ".repeat(
                usize::from(subject_width).saturating_sub(subject.width()) + 1,
            )));
            let date = commit.date.get(..date_width).unwrap_or(&commit.date);
            spans.push(Span::styled(date, style.fg(theme.muted)));
        }
        let line = Line::from(spans);
        frame.render_widget(
            Paragraph::new(line).style(style),
            Rect::new(commits.x, commits.y + (i - first) as u16, commits.width, 1),
        );
    }
    if let Some(commit) = review.commits.get(review.selected) {
        let id: String = commit.id.chars().take(7).collect();
        let files = file_label(review);
        let label = if let Some(label) = files.as_deref() {
            label
        } else if review.history_patch_open {
            id.as_str()
        } else {
            "Patch"
        };
        let author = visible(&commit.author);
        // In a narrow pane prioritize the complete date over a clipped author.
        let available = usize::from(r.detail.width).saturating_sub(label.width() + 3);
        let date = if available < commit.date.len() {
            commit.date.split_whitespace().next().unwrap_or_default()
        } else {
            &commit.date
        };
        let date = visible(date);
        let info = if review.patch_limited && interaction::ready(review) {
            "Partial patch".to_owned()
        } else if (show_date && !review.history_patch_open && !review.preview_files.is_empty())
            || available < date.width()
        {
            author.into_owned()
        } else if author.is_empty() || available < date.width() + 6 {
            date.into_owned()
        } else {
            format!("{date} · {author}")
        };
        section(frame, r.detail, label, &info, theme);
        if review.preview_commit.as_deref() != Some(commit.id.as_str()) || review.message.is_some()
        {
            frame.render_widget(
                Paragraph::new(visible(review.message.as_deref().unwrap_or(
                    if review.commit_file_count > 0 {
                        "Loading file…"
                    } else {
                        "Loading commit…"
                    },
                )))
                .style(muted.bg(theme.background)),
                if r.path.is_empty() { r.patch } else { r.path },
            );
        } else {
            if let Some((_, path)) = review
                .preview_files
                .range(..=first_patch_row(review))
                .next_back()
            {
                path_title(
                    frame,
                    r.path,
                    review,
                    if path.is_empty() {
                        "Unknown path"
                    } else {
                        path
                    },
                    theme,
                );
            }
            paint_patch(frame, state, r.patch, theme);
        }
    }
    let label = action(review, r.footer.width);
    let mut hints = vec![Span::styled(label, Style::default().fg(theme.accent))];
    let mut used = label.width();
    let files = if file_position(review).is_some() {
        "  , . file"
    } else {
        ""
    };
    let options = if review.history_patch_open {
        [
            "  f Follow up",
            files,
            "  ↑↓ scroll",
            "  PgUp/PgDn page",
            "  r refresh",
        ]
    } else {
        [
            "  f Follow up",
            files,
            "  ↑↓ commit",
            "  PgUp/PgDn patch",
            "  r refresh",
        ]
    };
    for hint in options {
        if used + hint.width() <= usize::from(r.footer.width) {
            hints.push(Span::styled(hint, muted));
            used += hint.width();
        }
    }
    frame.render_widget(Paragraph::new(Line::from(hints)), r.footer);
}

#[cfg(test)]
#[path = "../../tests/change_review_history.rs"]
mod tests;
