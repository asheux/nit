//! Only the visible window uses screen rows. File edits, syntax, search and
//! selections continue to use the rope's logical line and scalar columns.
use super::{Buffer, EditorRow};
use crate::viewport::wrap_rows;
use std::borrow::Cow;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Row {
    line: usize,
    part: usize,
}

impl Buffer {
    /// The number of continuations skipped at the top of a wrapped viewport.
    /// None keeps horizontal scrolling, including for the scratchpad.
    pub fn wrap_offset(&self) -> Option<usize> {
        self.wrap_offset
    }

    pub fn resize_editor_viewport(&mut self, height: usize, width: usize, tab: u8, wrap: bool) {
        let wrap = wrap && width > 0 && height > 0;
        if self.wrap_offset.is_some() == wrap
            && self.viewport.width == width
            && self.viewport.height == height
            && self.tab_width == Some(tab)
        {
            return;
        }
        // Preserve the first visible text through reflow, even halfway down
        // a paragraph. Only follow a caret the reader could already see.
        let reflow = wrap && self.wrap_offset.is_some();
        let follow = self.viewport.height == 0 || self.cursor_screen_row().is_some();
        let top = self.top_row();
        let anchor = if reflow && top.part != 0 {
            let text = self.row_text(top.line);
            let first = self.wrapped_rows(top.line, &text).nth(top.part);
            first.map(|row| row.start_char())
        } else {
            None
        };
        self.set_viewport_metrics(height, width, tab);
        self.wrap_offset = wrap.then_some(0);
        self.cursor.desired_col = None;
        if let Some(col) = anchor {
            self.set_top(self.row_for_char(top.line, col).0);
        }
        if follow {
            self.ensure_visible();
        }
        // A larger window or wider wrap may expose empty rows beyond EOF.
        // Keep the last page full without pulling a scrolled-away caret back.
        if wrap {
            self.set_top(self.clamp_page(self.top_row(), height));
        } else {
            self.viewport.offset_line = self
                .viewport
                .offset_line
                .min(self.lines_len().saturating_sub(height.max(1)));
        }
    }

    pub(super) fn set_viewport_metrics(&mut self, height: usize, width: usize, tab: u8) {
        if self.tab_width != Some(tab) {
            self.clear_table_widths();
        }
        self.set_viewport_size(height, width);
        self.tab_width = Some(tab);
    }

    pub(super) fn row_text(&self, line: usize) -> Cow<'_, str> {
        let slice = self.rope.line(line);
        slice.slice(..self.line_char_len(line)).into()
    }

    pub fn wrapped_rows<'a>(
        &self,
        line: usize,
        text: &'a str,
    ) -> impl Iterator<Item = EditorRow> + 'a {
        let width = self.viewport.width;
        let tab = self.tab_width.unwrap_or(4).into();
        let table = self.table_rows(line, text, width, tab);
        let plain = table.is_none();
        let end_caret = line == self.cursor.line && self.cursor.col == self.line_char_len(line);
        table.into_iter().flatten().map(EditorRow::Table).chain(
            plain
                .then_some(())
                .into_iter()
                .flat_map(move |_| wrap_rows(text, width, tab, end_caret))
                .map(EditorRow::Text),
        )
    }

    fn top_row(&self) -> Row {
        Row {
            line: self.viewport.offset_line.min(self.lines_len() - 1),
            part: self.wrap_offset.unwrap_or(0),
        }
    }

    fn set_top(&mut self, top: Row) {
        self.viewport.offset_line = top.line;
        self.viewport.offset_col = 0;
        self.wrap_offset = Some(top.part);
    }

    fn row_for_char(&self, line: usize, col: usize) -> (Row, usize) {
        let text = self.row_text(line);
        let (part, row) = self
            .wrapped_rows(line, &text)
            .enumerate()
            .find(|(_, r)| r.contains(col))
            .expect("every source position belongs to a display row");
        (
            Row { line, part },
            row.cell_at(&text, self.tab_width.unwrap_or(4).into(), col),
        )
    }

    fn cursor_row(&self) -> (Row, usize) {
        self.row_for_char(self.clamped_cursor_line(), self.cursor.col)
    }

    fn char_on_row(&self, pos: Row, x: usize) -> usize {
        let text = self.row_text(pos.line);
        let row = self.wrapped_rows(pos.line, &text).nth(pos.part);
        row.map_or(0, |r| {
            r.char_at(&text, self.tab_width.unwrap_or(4).into(), x)
        })
    }

    /// Walk only as far as requested. No global reflow or scan from line 1.
    fn shift_row(&self, mut pos: Row, delta: isize) -> Row {
        let mut left = delta.unsigned_abs();
        if delta < 0 {
            while left > pos.part && pos.line > 0 {
                left -= pos.part + 1;
                pos.line -= 1;
                pos.part = self
                    .wrapped_rows(pos.line, &self.row_text(pos.line))
                    .count()
                    - 1;
            }
            pos.part = pos.part.saturating_sub(left);
            return pos;
        }
        loop {
            let target = pos.part.saturating_add(left);
            let count = self
                .wrapped_rows(pos.line, &self.row_text(pos.line))
                .take(target.saturating_add(1))
                .count();
            if target < count || pos.line + 1 == self.lines_len() {
                pos.part = target.min(count - 1);
                return pos;
            }
            left = target - count;
            pos = Row {
                line: pos.line + 1,
                part: 0,
            };
        }
    }

    pub fn cursor_screen_row(&self) -> Option<usize> {
        let top = self.top_row();
        if top.line != self.viewport.offset_line {
            return None;
        }
        let height = self.viewport.height;
        let delta = self.cursor.line.checked_sub(top.line)?;
        if delta >= height {
            return None;
        }
        if self.wrap_offset.is_none() {
            return Some(delta);
        }
        let (cursor, _) = self.cursor_row();
        self.screen_row_from(top, cursor)
    }

    fn screen_row_from(&self, top: Row, cursor: Row) -> Option<usize> {
        let height = self.viewport.height;
        let mut row = 0;
        for line in top.line..cursor.line {
            let skip = if line == top.line { top.part } else { 0 };
            row += self
                .wrapped_rows(line, &self.row_text(line))
                .skip(skip)
                .take(height - row)
                .count();
            // A split, join or disappearing end caret can invalidate the
            // continuation at the top. Reanchor before painting or hit testing.
            if row == 0 || row >= height {
                return None;
            }
        }
        let skip = if cursor.line == top.line { top.part } else { 0 };
        let row = row + cursor.part.checked_sub(skip)?;
        (row < height).then_some(row)
    }

    pub(super) fn follow_wrapped_cursor(&mut self) {
        self.viewport.offset_col = 0;
        let (cursor, _) = self.cursor_row();
        let top = self.top_row();
        if top.line == self.viewport.offset_line
            && cursor >= top
            && cursor.line - top.line < self.viewport.height
            && self.screen_row_from(top, cursor).is_some()
        {
            return;
        }
        let back = if cursor < top {
            0
        } else {
            self.viewport.height.saturating_sub(1)
        };
        self.set_top(self.shift_row(cursor, -(back as isize)));
    }

    /// x starts at the gap immediately after the gutter separator.
    pub fn wrapped_hit(&self, row: usize, x: usize) -> (usize, usize) {
        let target = self.shift_row(self.top_row(), row as isize);
        (target.line, self.char_on_row(target, x))
    }

    fn clamp_page(&self, top: Row, height: usize) -> Row {
        // Each remaining source line supplies at least one screen row.
        if (top.line == 0 && top.part == 0) || self.lines_len() - top.line >= height {
            return top;
        }
        let tail = height.saturating_sub(1) as isize;
        let bottom = self.shift_row(top, tail);
        if bottom.line + 1 == self.lines_len() {
            self.shift_row(bottom, -tail)
        } else {
            top
        }
    }

    /// Scroll text without moving the caret. Clamp at the last full screen.
    pub fn scroll_rows(&mut self, delta: isize, height: usize) -> bool {
        let old = self.top_row();
        if self.wrap_offset.is_some() {
            let mut next = self.shift_row(old, delta);
            if delta > 0 {
                next = self.clamp_page(next, height).max(old);
            }
            self.set_top(next);
        } else {
            self.viewport.offset_line = old
                .line
                .saturating_add_signed(delta)
                .min(self.lines_len().saturating_sub(height.max(1)));
        }
        self.top_row() != old
    }

    pub(super) fn align_wrapped_cursor(&mut self, row: usize) {
        self.set_top(self.shift_row(self.cursor_row().0, -(row as isize)));
    }

    pub(super) fn move_wrapped(&mut self, delta: isize, from_top: bool) {
        let (current, x) = self.cursor_row();
        let target = self.shift_row(if from_top { self.top_row() } else { current }, delta);
        if current == target {
            return;
        }
        let goal = *self.cursor.desired_col.get_or_insert(x);
        self.cursor.col = self.char_on_row(target, goal);
        self.cursor.line = target.line;
    }
}
