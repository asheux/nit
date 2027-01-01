//! Read is a projection of the active buffer. It has its own viewport, so
//! neither resizing nor browsing a document changes the editor's caret.
mod document;
mod interaction;
mod source;
pub(crate) use interaction::Point;
mod table;

use crate::theme::Theme;
use nit_core::Buffer;
use ratatui::{
    layout::{Alignment, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{
        block::{Position, Title},
        Block, Borders, Clear, Paragraph,
    },
    Frame,
};

use super::editor_view::source_block;

pub(crate) const MAX_BYTES: usize = 1024 * 1024;
// Bound the size of generated rules and table padding in very large terminals.
const MAX_WIDTH: usize = 512;

struct LinkSpan {
    start: usize,
    end: usize,
    destination: std::sync::Arc<str>,
}

struct Row {
    links: Vec<LinkSpan>,
    content: std::ops::Range<usize>,
    // On a soft wrap, omit this many prefix cells and restore the word gap.
    continuation: Option<(usize, bool)>,
    source: usize,
    // (display cell, source line) only where prose folds another line into this row.
    source_breaks: Vec<(usize, usize)>,
    line: Line<'static>,
    heading: bool,
    code_edge: bool,
}

// A compact single action when the file name and two tabs won't both fit.
fn controls(width: u16, read: bool) -> [&'static str; 3] {
    match width {
        0..=10 => ["", "", ""],
        11..=18 => ["", "", " F7 "],
        19..=31 if read => ["", "", " F7 Edit "],
        19..=31 => ["", "", " F7 Read "],
        _ => [" Edit ", " Read ", " F7 "],
    }
}

pub(super) fn tabs(width: u16, read: bool, theme: &Theme) -> Line<'static> {
    let [edit, view, key] = controls(width, read);
    let selected = Style::default()
        .fg(theme.background)
        .bg(theme.accent)
        .add_modifier(Modifier::BOLD);
    let idle = Style::default()
        .fg(theme.foreground)
        .bg(theme.list_background);
    Line::from(vec![
        Span::styled(edit, if read { idle } else { selected }),
        Span::styled(view, if read { selected } else { idle }),
        Span::styled(key, Style::default().fg(theme.accent)),
    ])
}

pub(crate) fn hit_tab(area: Rect, x: u16, read: bool) -> Option<bool> {
    let [edit, view, key] = controls(area.width, read);
    let distance = usize::from(area.right().checked_sub(x + 1)?);
    match distance {
        0 => None, // corner
        d if d <= key.len() => Some(!read),
        d if d <= key.len() + view.len() => Some(true),
        d if d <= key.len() + view.len() + edit.len() => Some(false),
        _ => None,
    }
}

pub(crate) fn hint(
    frame: &mut Frame,
    area: Rect,
    cursor_y: Option<u16>,
    theme: &Theme,
) -> Option<Rect> {
    if area.width < 22 || area.height < 7 {
        return None;
    }
    let (width, label) = if area.width >= 36 {
        (32, " Switch to editing view ")
    } else {
        (20, " Edit text ")
    };
    let y = if cursor_y.is_some_and(|y| y >= area.bottom() - 4) {
        area.y + 1
    } else {
        area.bottom() - 4
    };
    let rect = Rect::new(area.right() - width - 1, y, width, 3);
    // In a seven-row pane a three-row hint can straddle the caret
    // at either edge. The border still advertises the shortcut.
    if cursor_y.is_some_and(|row| (rect.y..rect.bottom()).contains(&row)) {
        return None;
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.accent))
        .style(Style::default().bg(theme.popup_background))
        .title(Span::styled(
            " Markdown ",
            Style::default().fg(theme.accent),
        ));
    let text = Line::from(vec![
        Span::styled(
            " F7 ",
            Style::default()
                .fg(theme.background)
                .bg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(label, Style::default().fg(theme.foreground)),
    ]);
    frame.render_widget(Clear, rect);
    frame.render_widget(
        Paragraph::new(text)
            .alignment(Alignment::Center)
            .block(block),
        rect,
    );
    Some(rect)
}

#[derive(Default)]
pub(crate) struct Page {
    rows: Vec<Row>,
    // Keep the anchor distinct from the viewport: the last several headings
    // can all fit on the same page.
    anchor: usize,
    column: usize,
    goal: usize,
    selection: Option<Point>,
    link_starts: Vec<Point>,
    return_to: Option<Point>,
    // Folded paragraphs can hide a source position. Keep the exact line and
    // scalar column until the reader moves to another location.
    original_source: Option<(usize, usize)>,
    at_end: bool,
    top: usize,
    height: usize,
    layout: Option<(u64, usize)>,
}

impl Page {
    pub(crate) fn stale(&self, buffer: &Buffer) -> bool {
        self.layout.is_some_and(|(v, _)| v != buffer.version())
    }

    pub(crate) fn room_for_hint(&self) -> bool {
        self.rows.len() + 3 <= self.height
    }

    pub(crate) fn open(&mut self, buffer: &Buffer, area: Rect, theme: &Theme) {
        self.at_end = false;
        self.selection = None;
        self.return_to = None;
        self.reflow(buffer, area, theme);
        let offset = buffer.viewport.offset_line;
        let part = buffer.wrap_offset().unwrap_or_default();
        let start_col = if part == 0 {
            0
        } else {
            buffer.wrapped_hit(0, 0).1
        };
        let start = self.position(buffer, offset, start_col);
        // Scrolling with the wheel doesn't move the edit caret. Prefer the
        // portion on screen when the user has scrolled away from it.
        if buffer.viewport.height > 0 && buffer.cursor_screen_row().is_none() {
            self.top = start.min(self.last_top());
            self.place((start, 0));
            self.original_source = Some((offset, start_col));
            return;
        }
        let caret = self.position(buffer, buffer.cursor.line, buffer.cursor.col);
        self.top = if caret >= start && caret < start + self.height {
            start
        } else {
            caret.saturating_sub(self.height / 3)
        }
        .min(self.last_top());
        self.place((caret, 0));
        self.original_source = Some((buffer.cursor.line, buffer.cursor.col));
    }

    // Markup and repeated table labels change the number of display cells.
    // Use the source column's relative position within a multi-row line.
    fn position(&self, buffer: &Buffer, line: usize, col: usize) -> usize {
        let start = Self::row_at(&self.rows, line);
        if col == 0 || self.rows[start].source != line {
            return start;
        }
        let count = self.rows[start..]
            .iter()
            .take_while(|r| r.source == line)
            .count();
        let offset = col.saturating_mul(count) / buffer.line_char_len(line).max(1);
        start + offset.min(count - 1)
    }

    fn row_at(rows: &[Row], source: usize) -> usize {
        match rows.iter().position(|r| r.source >= source) {
            Some(i) if rows[i].source == source => i,
            at => at.unwrap_or(rows.len()).saturating_sub(1),
        }
    }

    // Preserve relative position inside long wrapped paragraphs on resize.
    fn remap(&self, at: usize, rows: &[Row]) -> usize {
        let Some(old) = self.rows.get(at) else {
            return 0;
        };
        let new = Self::row_at(rows, old.source);
        let first = Self::row_at(&self.rows, old.source);
        if first >= at || rows[new].source != old.source {
            return new;
        }
        let run = |rows: &[Row], i| {
            rows[i..]
                .iter()
                .take_while(|r| r.source == old.source)
                .count()
        };
        new + (at - first) * run(rows, new) / run(&self.rows, first).max(1)
    }

    fn reflow(&mut self, buffer: &Buffer, area: Rect, theme: &Theme) {
        let was_visible = self.anchor_visible();
        let inner = area.width.saturating_sub(2) as usize;
        // Add a one-cell margin on each side as space becomes available.
        // Growing the pane must never make the text column narrower.
        let width = inner
            .saturating_sub(2)
            .max(inner.min(25))
            .clamp(1, MAX_WIDTH);
        self.height = usize::from(area.height.saturating_sub(2)).max(1);
        let key = (buffer.version(), width);
        if self.layout != Some(key) {
            let rows = document::render(&buffer.content_as_string(), width, theme);
            if self.layout.is_some_and(|(version, _)| version != key.0) {
                self.selection = None;
                self.return_to = None;
                self.original_source = None;
            } else {
                self.selection = self.selection.map(|point| self.remap_point(point, &rows));
                self.return_to = self.return_to.map(|point| self.remap_point(point, &rows));
            }
            self.top = self.remap(self.top, &rows);
            (self.anchor, self.column) = self.remap_point(self.point(), &rows);
            self.goal = self.column;
            self.link_starts = Self::index_links(&rows);
            self.rows = rows;
            self.layout = Some(key);
        }
        if self.at_end {
            self.top = self.last_top();
            self.anchor = self.rows.len() - 1;
            self.column = self.rows[self.anchor].snap(self.goal);
            return;
        }
        self.top = self.top.min(self.last_top());
        if was_visible || self.selection.is_none() {
            // Keep a visible cursor in view after reflow. A selection can
            // remain offscreen while the reader browses another section.
            self.top = self
                .top
                .clamp((self.anchor + 1).saturating_sub(self.height), self.anchor);
        }
    }

    fn last_top(&self) -> usize {
        self.rows.len().saturating_sub(self.height)
    }

    fn anchor_visible(&self) -> bool {
        (self.top..self.top + self.height).contains(&self.anchor)
    }

    pub(crate) fn source(&self) -> usize {
        self.original_source.map(|pos| pos.0).unwrap_or_else(|| {
            self.rows
                .get(self.anchor)
                .map_or(0, |row| row.source_at(self.column))
        })
    }

    pub(crate) fn scroll(&mut self, delta: isize) {
        let next = self.top.saturating_add_signed(delta).min(self.last_top());
        let jump = matches!(delta, isize::MIN | isize::MAX);
        if next == self.top && !jump {
            return;
        }
        self.top = next;
        self.at_end = delta == isize::MAX;
        if !jump {
            if self.selection.is_none() {
                self.clamp_cursor_to_page();
            }
            return;
        }
        self.original_source = None;
        self.anchor = if self.at_end {
            self.rows.len() - 1
        } else {
            self.top
        };
        self.goal = if self.at_end { usize::MAX } else { 0 };
        self.column = self.rows[self.anchor].snap(self.goal);
    }

    fn clamp_cursor_to_page(&mut self) {
        let row = self.anchor.clamp(self.top, self.top + self.height - 1);
        if row != self.anchor {
            self.anchor = row;
            self.column = self.rows[row].snap(self.goal);
            self.original_source = None;
        }
    }

    pub(crate) fn page(&mut self, direction: isize) {
        self.clamp_cursor_to_page();
        let delta = direction * self.height.saturating_sub(2).max(1) as isize;
        let goal = self.goal;
        self.top = self.top.saturating_add_signed(delta).min(self.last_top());
        let row = self
            .anchor
            .saturating_add_signed(delta)
            .min(self.rows.len() - 1);
        self.place((row, goal));
        self.goal = goal;
    }

    pub(crate) fn seek_heading(&mut self, forward: bool) {
        self.clamp_cursor_to_page();
        let heading = if forward {
            (self.anchor + 1..self.rows.len()).find(|&i| self.rows[i].heading)
        } else {
            (0..self.anchor).rev().find(|&i| self.rows[i].heading)
        };
        if let Some(i) = heading {
            self.place((i, 0));
            self.top = i.min(self.last_top());
        }
    }

    pub(crate) fn render(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        state: &nit_core::AppState,
        theme: &Theme,
    ) {
        let buffer = state.editor_buffer();
        self.reflow(buffer, area, theme);
        let name = buffer
            .path()
            .and_then(|path| path.strip_prefix(&state.workspace_root).ok())
            .map(|p| p.to_string_lossy());
        let focused = state.focus == nit_core::PaneId::Editor;
        let mut block = source_block(
            theme,
            focused,
            name.as_deref().unwrap_or(buffer.name()),
            buffer.is_dirty(),
            area.width,
            Some(true),
        );
        let progress = (self.top + self.height).saturating_mul(100) / self.rows.len().max(1);
        let keys = match area.width {
            78.. => " Drag to copy   [ ] Headings   n/N Links   Enter Edit here ",
            48..=77 => " Drag to copy   Enter Edit here ",
            32..=47 => " Enter Edit here ",
            _ => "",
        };
        let preview = self
            .link()
            .filter(|_| focused && area.width >= 32 && self.selection.is_none())
            .map(|url| {
                let mut text = String::from(" o Open  ");
                let mut left = usize::from(area.width).saturating_sub(19);
                for ch in url.chars().take(256).filter(|c| !c.is_control()) {
                    let Some(next) =
                        left.checked_sub(unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0))
                    else {
                        text.push('…');
                        break;
                    };
                    left = next;
                    text.push(ch);
                }
                text
            });
        if area.width >= 14 {
            let footer = Line::from(vec![
                Span::styled(
                    preview.as_deref().unwrap_or(keys),
                    Style::default().fg(theme.muted),
                ),
                Span::styled(
                    format!(" {}% ", progress.min(100)),
                    Style::default().fg(theme.accent),
                ),
            ]);
            block = block.title(
                Title::from(footer)
                    .position(Position::Bottom)
                    .alignment(Alignment::Right),
            );
        }
        let inner = block.inner(area);
        let bg = if focused {
            theme.editor_background
        } else {
            theme.editor_background_unfocused
        };
        frame.render_widget(
            block.style(Style::default().fg(theme.foreground).bg(bg)),
            area,
        );
        super::scroll_indicator::draw_border(frame, inner, self.top, self.last_top(), theme);
        let Rect { x, width, .. } = self.text_rect(area);
        for (offset, row) in self
            .rows
            .iter()
            .skip(self.top)
            .take(inner.height as usize)
            .enumerate()
        {
            if inner.width == 0 {
                break;
            }
            let y = inner.y + offset as u16;
            frame
                .buffer_mut()
                .set_line(x, y, &row.line, width.min(inner.width));
            // Paint only visible edges. Storing trailing spaces on every code
            // line would also put that padding in the way of text selection.
            if row.code_edge {
                frame.buffer_mut().set_string(
                    x + width - 1,
                    y,
                    "│",
                    Style::default().fg(theme.border),
                );
            }
            if let Some(range) = self.highlight(self.top + offset) {
                let start = range.start.min(usize::from(width)) as u16;
                let end = range.end.min(usize::from(width)) as u16;
                frame.buffer_mut().set_style(
                    Rect::new(x + start, y, end - start, 1),
                    Style::default().fg(theme.foreground).bg(theme.selection_bg),
                );
            }
            if row.heading && self.top + offset == self.anchor && x > inner.x {
                frame
                    .buffer_mut()
                    .set_string(x - 1, y, "▸", Style::default().fg(theme.accent));
            }
        }
    }
}

#[cfg(test)]
mod page_tests;
