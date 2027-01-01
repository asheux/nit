//! Project search and preview share one frame. Only visible rows are painted.
use nit_core::{AppState, FuzzySearchState, SearchMode, SearchResultMatch};
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear},
    Frame,
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use super::file_tree_view::{display_name, render_file_results, tail};
use super::scroll_indicator;
use crate::fuzzy_preview_runner::PreviewModel;
use crate::theme::Theme;

mod layout;
pub use layout::preferred_size;
use layout::Areas;
pub(crate) use layout::{areas, Control};

pub(crate) fn render(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    theme: &Theme,
    preview: Result<Option<&PreviewModel>, &str>,
    preview_scroll_delta: &mut i32,
) -> Option<(u16, u16)> {
    if area.width < 3 || area.height < 3 {
        return None;
    }
    let search = &state.fuzzy_search;
    let panes = areas(area, search.mode);
    frame.render_widget(Clear, area);
    let title = if area.width < 24 {
        " Search "
    } else {
        " Project search "
    };
    let mut block = Block::default()
        .borders(Borders::ALL)
        .title(Span::styled(title, bold(theme.title_focused)))
        .border_style(Style::default().fg(theme.border_focused))
        .style(Style::default().bg(theme.background).fg(theme.foreground));
    let status = &search.status_msg;
    let busy = search.searching || (search.indexing && search.mode == SearchMode::Files);
    let error = status.contains("error:") || status.contains("failed");
    if !status.is_empty() && area.width as usize > title.len() + 9 {
        let color = if error {
            theme.error
        } else if busy {
            theme.warning
        } else {
            theme.muted
        };
        let text = display_name(status);
        let room = area.width as usize - title.len() - 6;
        let label = if text.width() > room {
            tail(&text, room)
        } else {
            text.into_owned()
        };
        block = block
            .title(Line::styled(format!(" {label} "), Style::default().fg(color)).right_aligned());
    }
    frame.render_widget(block, area);
    render_toolbar(frame.buffer_mut(), &panes, search, theme);
    let cursor = render_query(frame.buffer_mut(), &panes, search, theme);
    let (count, path) = match search.mode {
        SearchMode::Files => (
            search.file_results.len(),
            search
                .file_results
                .get(search.selected)
                .map(|item| item.rel_path.as_str()),
        ),
        SearchMode::Content => (
            search.match_results.len(),
            search
                .match_results
                .get(search.selected)
                .map(|item| item.rel_path.as_str()),
        ),
    };
    let position = if count > 0 {
        format!("{} / {count}", search.selected + 1)
    } else {
        String::new()
    };
    header(
        frame.buffer_mut(),
        panes.results_header,
        "Results",
        &position,
        theme,
    );
    let rows = panes.results;
    if !rows.is_empty() {
        if count == 0 {
            let message = if error {
                "Press F5 to retry"
            } else if busy {
                "Searching…"
            } else if search.mode == SearchMode::Content && search.query.trim().is_empty() {
                "One result per matching line"
            } else if search.query.is_empty() {
                "No files in this view"
            } else {
                "No matches"
            };
            notice(frame.buffer_mut(), rows, message, theme);
        } else if search.mode == SearchMode::Files {
            render_file_results(frame, rows, state, theme, true);
        } else {
            for (i, item) in search
                .match_results
                .iter()
                .skip(search.scroll_offset)
                .take(rows.height.into())
                .enumerate()
            {
                let row = Rect::new(rows.x, rows.y + i as u16, rows.width, 1);
                match_row(
                    frame.buffer_mut(),
                    row,
                    item,
                    search.scroll_offset + i == search.selected,
                    theme,
                );
            }
        }
        if panes.preview.x > rows.x {
            for y in panes.results_header.y..rows.bottom() {
                frame
                    .buffer_mut()
                    .get_mut(rows.right(), y)
                    .set_char('│')
                    .set_fg(theme.border);
            }
        }
        scroll_indicator::draw_border(
            frame,
            rows,
            search.scroll_offset,
            count.saturating_sub(rows.height.into()),
            theme,
        );
    }
    if !panes.preview.is_empty() {
        let excerpt = preview.is_ok_and(|p| p.is_some_and(|p| p.truncated));
        let mut detail = if excerpt {
            "Excerpt".to_owned()
        } else {
            String::new()
        };
        if let Some(hit) = search
            .match_results
            .get(search.selected)
            .filter(|_| search.mode == SearchMode::Content)
        {
            if !detail.is_empty() {
                detail.push_str(" · ");
            }
            detail.push_str(&format!("{}:{}", hit.line, hit.col));
        }
        let name = display_name(path.unwrap_or("Preview"));
        header(
            frame.buffer_mut(),
            panes.preview_header,
            &name,
            &detail,
            theme,
        );
        match (path, preview) {
            (None, _) => {}
            (_, Err(message)) => notice(
                frame.buffer_mut(),
                panes.preview,
                &display_name(message),
                theme,
            ),
            (_, Ok(None)) => notice(frame.buffer_mut(), panes.preview, "Loading preview…", theme),
            (_, Ok(Some(model))) => render_preview(
                frame,
                panes.preview,
                model,
                search.mode,
                preview_scroll_delta,
                theme,
            ),
        }
    }
    render_footer(frame.buffer_mut(), &panes, theme);
    cursor
}

fn bold(color: Color) -> Style {
    Style::default().fg(color).add_modifier(Modifier::BOLD)
}

fn render_toolbar(buf: &mut Buffer, panes: &Areas, search: &FuzzySearchState, theme: &Theme) {
    if panes.toolbar.is_empty() {
        return;
    }
    buf.set_style(panes.toolbar, Style::default().bg(theme.list_background()));
    for (action, rect) in panes.controls() {
        let (label, active) = match action {
            Control::Mode(mode) => (
                if mode == SearchMode::Files {
                    " Files "
                } else {
                    " Content "
                },
                search.mode == mode,
            ),
            Control::Hidden => (
                if search.show_hidden {
                    "F2 ● Hidden"
                } else {
                    "F2 ○ Hidden"
                },
                search.show_hidden,
            ),
            Control::Ignored => (
                if search.show_ignored {
                    "F3 ● Ignored"
                } else {
                    "F3 ○ Ignored"
                },
                search.show_ignored,
            ),
            Control::Refresh => ("F5 Refresh", false),
        };
        let style = match (action, active) {
            (Control::Mode(_), true) => bold(theme.accent).bg(theme.selection_bg),
            (_, true) => bold(theme.accent),
            _ => Style::default().fg(theme.muted),
        };
        let label = if panes.toolbar.width < 65 {
            label
                .strip_prefix("F2 ")
                .or_else(|| label.strip_prefix("F3 "))
                .unwrap_or(label)
        } else {
            label
        };
        buf.set_stringn(rect.x, rect.y, label, rect.width as usize, style);
    }
}

/// Find the visible suffix before the caret by walking backwards. A large
/// paste costs at most one row of grapheme measurements on the next paint.
fn query_window(text: &str, caret: usize, room: usize) -> (usize, usize) {
    // Leave context to the right when editing a long query in the middle.
    let mut after = 0;
    for cluster in text[caret..].graphemes(true) {
        after += cluster.width();
        if after >= room / 4 {
            break;
        }
    }
    let available = room.saturating_sub(after.max(1));
    let mut used = 0;
    for (byte, cluster) in text[..caret].grapheme_indices(true).rev() {
        let next = used + cluster.width();
        if next > available {
            return (byte + cluster.len(), used);
        }
        used = next;
    }
    (0, used)
}

impl Areas {
    fn query_text(&self) -> Rect {
        let pad = if self.query.width > 5 { 3 } else { 0 };
        Rect::new(
            self.query.x + pad,
            self.query.y,
            self.query.width - pad,
            self.query.height,
        )
    }

    pub(crate) fn query_hit(
        &self,
        search: &FuzzySearchState,
        point: ratatui::layout::Position,
    ) -> Option<usize> {
        if !self.query.contains(point) {
            return None;
        }
        let area = self.query_text();
        let (start, _) = query_window(&search.query, search.cursor_byte(), area.width.into());
        let mut col = usize::from(point.x.saturating_sub(area.x));
        for (offset, cluster) in search.query[start..].grapheme_indices(true) {
            let width = cluster.width();
            if col < width {
                return Some(start + offset);
            }
            col -= width;
        }
        Some(search.query.len())
    }
}

fn render_query(
    buf: &mut Buffer,
    panes: &Areas,
    search: &FuzzySearchState,
    theme: &Theme,
) -> Option<(u16, u16)> {
    let area = panes.query_text();
    if area.is_empty() {
        return None;
    }
    let x = area.x;
    let room = usize::from(area.width);
    let (start, col) = query_window(&search.query, search.cursor_byte(), room);
    if area.x > panes.query.x {
        buf.set_string(
            panes.query.x + 1,
            area.y,
            if start == 0 { "›" } else { "…" },
            bold(theme.accent),
        );
    }
    if search.query.is_empty() {
        let hint = match search.mode {
            SearchMode::Files => "Find a file by name or path",
            SearchMode::Content => "Find exact text in files",
        };
        buf.set_stringn(
            x,
            area.y,
            hint,
            room,
            Style::default()
                .fg(theme.muted)
                .add_modifier(Modifier::ITALIC),
        );
    } else {
        buf.set_stringn(
            x,
            area.y,
            &search.query[start..],
            room,
            Style::default().fg(theme.foreground),
        );
    }
    Some((x + col as u16, area.y))
}

fn header(buf: &mut Buffer, area: Rect, title: &str, detail: &str, theme: &Theme) {
    if area.is_empty() {
        return;
    }
    buf.set_style(area, Style::default().bg(theme.list_background()));
    let mut room = usize::from(area.width.saturating_sub(2));
    let width = detail.width();
    if width > 0 && width + 10 <= room {
        buf.set_string(
            area.right() - 1 - width as u16,
            area.y,
            detail,
            Style::default().fg(theme.muted),
        );
        room -= width + 2;
    }
    if room > 0 {
        buf.set_string(area.x + 1, area.y, tail(title, room), bold(theme.title));
    }
}

fn notice(buf: &mut Buffer, rows: Rect, text: &str, theme: &Theme) {
    if rows.width > 1 {
        buf.set_stringn(
            rows.x + 1,
            rows.y,
            text,
            (rows.width - 1) as usize,
            Style::default().fg(theme.muted),
        );
    }
}

fn render_footer(buf: &mut Buffer, panes: &Areas, theme: &Theme) {
    let area = panes.footer;
    if area.is_empty() {
        return;
    }
    let mut x = area.x + 1;
    for (key, label) in [
        ("Enter", "open"),
        ("Esc", "close"),
        ("Tab", "mode"),
        ("↑↓", "select"),
        ("Ctrl+↑↓", "preview"),
        ("PgUp/PgDn", "page"),
        ("←→", "edit query"),
    ] {
        if label == "preview" && panes.preview.is_empty() {
            continue;
        }
        if x + (key.width() + label.len() + 1) as u16 >= area.right() {
            break;
        }
        x = buf
            .set_stringn(x, area.y, key, key.width(), bold(theme.title))
            .0
            + 1;
        x =
            buf.set_stringn(
                x,
                area.y,
                label,
                label.len(),
                Style::default().fg(theme.muted),
            )
            .0 + 3;
    }
}

fn match_row(buf: &mut Buffer, row: Rect, item: &SearchResultMatch, selected: bool, theme: &Theme) {
    let mut x = row.x;
    if selected {
        buf.set_style(row, Style::default().bg(theme.selection_bg));
    }
    if row.width >= 8 {
        if selected {
            buf.set_string(x, row.y, "▸", bold(theme.accent));
        }
        x += 2;
    }
    // Keep the line number and a useful excerpt even on deeply nested paths.
    if row.width >= 20 {
        let location = format!(":{}", item.line);
        let column = (row.width * 2 / 5).min(34);
        let room = usize::from(column).saturating_sub(location.len());
        let name = tail(&display_name(&item.rel_path), room);
        buf.set_stringn(
            x,
            row.y,
            format!("{name}{location}"),
            column as usize,
            Style::default().fg(theme.muted),
        );
        x += column + 2;
    }
    let width = usize::from(row.right() - x);
    let text = display_name(&item.snippet);
    let (before, hit, after) = split_match(&text, item.match_start, item.match_len);
    let room = width.saturating_sub(hit.width());
    let before = tail(
        before,
        if before.width() > room {
            room / 2
        } else {
            room
        },
    );
    let hit_style = bold(theme.accent).add_modifier(Modifier::UNDERLINED);
    let line = Line::from(vec![
        Span::raw(before),
        Span::styled(hit, hit_style),
        Span::raw(after),
    ]);
    buf.set_line(x, row.y, &line, width as u16);
}

// Search offsets count Unicode scalar values. Never divide a displayed
// grapheme when a match starts or ends at a combining mark.
fn split_match(text: &str, start: usize, len: usize) -> (&str, &str, &str) {
    let end = start.saturating_add(len);
    let (mut index, mut from) = (0, text.len());
    for (byte, cluster) in text.grapheme_indices(true) {
        if index >= end {
            return (
                &text[..from.min(byte)],
                &text[from.min(byte)..byte],
                &text[byte..],
            );
        }
        index += cluster.chars().count();
        if index > start && from == text.len() {
            from = byte;
        }
    }
    (&text[..from], &text[from..], "")
}

fn render_preview(
    frame: &mut Frame,
    area: Rect,
    model: &PreviewModel,
    mode: SearchMode,
    delta: &mut i32,
    theme: &Theme,
) {
    let height = usize::from(area.height);
    let max = model.lines.len().saturating_sub(height);
    let base = model.anchor_line.saturating_sub(height / 3).min(max);
    let scroll = base.saturating_add_signed(*delta as isize).min(max);
    *delta = scroll as i32 - base as i32;
    let end = (scroll + height).min(model.lines.len());
    let digits = model
        .start_line
        .saturating_add(end.saturating_sub(1))
        .to_string()
        .len();
    let gutter = (digits as u16 + 3).min(area.width);
    let buf = frame.buffer_mut();
    for (i, line) in model.lines[scroll..end].iter().enumerate() {
        let y = area.y + i as u16;
        let active = mode == SearchMode::Content && scroll + i == model.anchor_line;
        let style = if active {
            buf.set_style(
                Rect::new(area.x, y, area.width, 1),
                Style::default().bg(theme.cursor_line_bg),
            );
            bold(theme.accent)
        } else {
            Style::default().fg(theme.border_focused)
        };
        let number = model.start_line + scroll + i;
        buf.set_stringn(
            area.x,
            y,
            format!(" {number:>digits$}"),
            gutter as usize,
            style,
        );
        let x = area.x + gutter;
        let width = area.width - gutter;
        if active {
            // A match deep in a long line should still be visible.
            if let Some(first) = line
                .spans
                .iter()
                .position(|s| s.style.bg == Some(theme.selection_bg))
            {
                let prefix: usize = line.spans[..first].iter().map(Span::width).sum();
                if prefix + line.spans[first].width() > width as usize {
                    buf.set_stringn(x, y, "…", width as usize, style);
                    let mut at = x + 1;
                    for span in &line.spans[first..] {
                        if at >= area.right() {
                            break;
                        }
                        at = buf.set_span(at, y, span, area.right() - at).0;
                    }
                    continue;
                }
            }
        }
        buf.set_line(x, y, line, width);
    }
    scroll_indicator::draw_border(frame, area, scroll, max, theme);
}

#[cfg(test)]
#[path = "../tests/fuzzy_search_popup.rs"]
mod tests;
