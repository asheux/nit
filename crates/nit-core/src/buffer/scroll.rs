use super::Buffer;

impl Buffer {
    /// Called on draw. Preserve manual scrolling when dimensions have not changed.
    pub fn resize_viewport(&mut self, height: usize, width: usize, tab_width: u8) {
        if self.viewport.height != height
            || self.viewport.width != width
            || self.tab_width != Some(tab_width)
        {
            self.set_viewport_size(height, width);
            self.tab_width = Some(tab_width);
            self.ensure_visible();
        }
    }

    pub fn ensure_visible(&mut self) {
        if self.wrap_offset.is_some() {
            return self.follow_wrapped_cursor();
        }
        if self.viewport.width == 0 {
            self.viewport.ensure_visible(self.cursor.line, 0);
            return;
        }
        let tab_width = self
            .tab_width
            .unwrap_or_else(|| crate::EditorConfig::default().tab_width);
        let line: std::borrow::Cow<'_, str> = self.rope.line(self.clamped_cursor_line()).into();
        let (col, width) = crate::viewport::cursor_cells(
            line.trim_end_matches(['\r', '\n']),
            self.cursor.col,
            tab_width.into(),
        );
        let last_cell = col + width.min(self.viewport.width) - 1;
        // A jump beyond the right edge should reveal the surrounding text.
        // Ordinary one-cell motions still scroll by a single cell.
        if col > self.viewport.offset_col.saturating_add(self.viewport.width) {
            self.viewport.offset_col = col.saturating_sub(self.viewport.width / 2);
        }
        self.viewport.ensure_visible(self.cursor.line, last_cell);
        self.viewport.offset_col = self.viewport.offset_col.min(col);
    }

    /// vim `Ctrl-d`: scroll half a screen down and move the cursor with it.
    /// Honours `desired_col` so scrolling through a stretch of short lines
    /// and back to longer ones restores the original column instead of
    /// stranding the cursor near col 0.
    pub fn scroll_half_page_down(&mut self) {
        let half = self.half_viewport();
        if self.wrap_offset.is_some() {
            self.end_edit_group();
            self.scroll_rows(half as isize, self.viewport.height);
            self.move_wrapped(half as isize, false);
            if self.cursor.line > self.last_content_line() {
                self.move_wrapped(-1, false);
            }
            return;
        }
        let max_line = self.last_content_line();
        let prev_line = self.cursor.line;
        let next_line = prev_line.saturating_add(half).min(max_line);
        if next_line != prev_line {
            self.end_edit_group();
        }
        self.cursor.line = next_line;
        self.viewport.offset_line = self.viewport.offset_line.saturating_add(half).min(max_line);
        self.apply_desired_col();
    }

    /// vim `Ctrl-u`: scroll half a screen up and move the cursor with it.
    /// Same `desired_col` invariant as the downward counterpart.
    pub fn scroll_half_page_up(&mut self) {
        let half = self.half_viewport();
        if self.wrap_offset.is_some() {
            self.end_edit_group();
            self.scroll_rows(-(half as isize), self.viewport.height);
            return self.move_wrapped(-(half as isize), false);
        }
        let prev_line = self.cursor.line;
        let next_line = prev_line.saturating_sub(half);
        if next_line != prev_line {
            self.end_edit_group();
        }
        self.cursor.line = next_line;
        self.viewport.offset_line = self.viewport.offset_line.saturating_sub(half);
        self.apply_desired_col();
    }

    /// vim `zz`: center the viewport on the cursor line.
    pub fn center_viewport_on_cursor(&mut self) {
        if self.wrap_offset.is_some() {
            return self.align_wrapped_cursor(self.viewport.height / 2);
        }
        self.viewport.offset_line = self.cursor.line.saturating_sub(self.half_viewport());
    }

    /// vim `zt`: scroll so the cursor line is at the top of the viewport.
    pub fn viewport_top_on_cursor(&mut self) {
        if self.wrap_offset.is_some() {
            return self.align_wrapped_cursor(0);
        }
        self.viewport.offset_line = self.cursor.line;
    }

    /// vim `zb`: scroll so the cursor line is at the bottom of the viewport.
    pub fn viewport_bottom_on_cursor(&mut self) {
        if self.wrap_offset.is_some() {
            return self.align_wrapped_cursor(self.viewport.height.saturating_sub(1));
        }
        let last_visible_row = self.viewport.height.max(1).saturating_sub(1);
        self.viewport.offset_line = self.cursor.line.saturating_sub(last_visible_row);
    }

    fn half_viewport(&self) -> usize {
        (self.viewport.height.max(1) / 2).max(1)
    }

    /// Last logical line index — like `len_lines() - 1`, but backs off the
    /// trailing empty "phantom" line that ropey produces when the buffer
    /// ends with `\n`. Vim's `Ctrl-D`/`Ctrl-U` stop on the last line that
    /// actually has content, not the synthetic empty trailer.
    fn last_content_line(&self) -> usize {
        let lines = self.rope.len_lines();
        let last = lines.saturating_sub(1);
        if last > 0 && self.line_char_len(last) == 0 {
            last - 1
        } else {
            last
        }
    }
}
