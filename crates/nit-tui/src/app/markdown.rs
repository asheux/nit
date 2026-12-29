//! A transient reader for the active source document. No generated text is
//! ever installed into the buffer or sent to undo, saving, or verification.
use super::*;
use crate::widgets::markdown_reader::{self, Page, MAX_BYTES};
use crossterm::event::MouseButton;

#[derive(Default)]
pub(super) struct Reader {
    document: Option<u64>,
    area: Rect,
    reading: bool,
    origin: (usize, usize),
    page: Page,
    show_hint: bool,
    hint_until: Option<Instant>,
    hint_rect: Option<Rect>,
}

fn editor_visible(state: &AppState) -> bool {
    if state.station_chat_center() {
        state.station_center_tab() == nit_core::StationCenterTab::Editor
    } else {
        !state.file_tree.open
    }
}

fn modal(state: &AppState) -> bool {
    state.terminal_popup.visible
        || state.prompt.is_some()
        || state.command_line.is_some()
        || state.search_prompt.is_some()
        || state.fuzzy_search.open
        || state.show_help
        || state.show_substrate_overlay
        || state.definition_popup.is_some()
        || state.agents.show_multiway_popup
        || state.agents.global_archive_open
        || state.agents.artifacts_popup_open
}

impl Reader {
    fn observe(&mut self, state: &AppState) {
        let buffer = state.editor_buffer();
        let document = buffer.is_markdown().then(|| buffer.document_id());
        if self.document != document {
            *self = Self {
                document,
                area: self.area,
                show_hint: document.is_some(),
                ..Self::default()
            };
        }
        // A same-file search jump can be followed by input before the next draw.
        if self.reading && self.origin != (buffer.cursor.line, buffer.cursor.col) {
            self.reading = false;
        }
    }

    pub(super) fn sync(&mut self, state: &AppState, area: Rect) {
        self.observe(state);
        self.area = area;
        self.hint_rect = None;
    }

    pub(super) fn expire_hint(&mut self) -> bool {
        if !self.show_hint || self.hint_until.is_some_and(|t| Instant::now() >= t) {
            self.hint_until = None;
            self.show_hint = false;
            return self.hint_rect.take().is_some();
        }
        false
    }

    pub(super) fn draw_hint(
        &mut self,
        frame: &mut ratatui::Frame,
        state: &AppState,
        cursor: Option<u16>,
        theme: &Theme,
    ) {
        if self.show_hint
            && state.focus == PaneId::Editor
            && !modal(state)
            && state.editor_buffer().bytes_len() <= MAX_BYTES
        {
            self.hint_rect = markdown_reader::hint(frame, self.area, cursor, theme);
            if self.hint_rect.is_some() {
                self.hint_until
                    .get_or_insert_with(|| Instant::now() + Duration::from_secs(4));
            }
        }
    }

    pub(super) fn draw_page(
        &mut self,
        frame: &mut ratatui::Frame,
        state: &mut AppState,
        theme: &Theme,
    ) -> bool {
        if self.reading && state.editor_buffer().bytes_len() > MAX_BYTES {
            self.too_large(state);
        }
        if self.reading {
            self.page.render(frame, self.area, state, theme);
        }
        self.reading
    }

    fn too_large(&mut self, state: &mut AppState) {
        self.reading = false;
        state.status =
            Some("Markdown Read supports files up to 1 MiB. Edit remains available.".into());
    }

    // The scratchpad shares the editor's mode and Vim key state. Restore
    // Normal before forwarding any shortcuts after the reader regains focus.
    fn normal_mode(state: &mut AppState, input: &mut InputState) {
        state.mode = Mode::Normal;
        input.normal_last_char = None;
        input.pending_editor_op = None;
        state.pending_count = None;
    }

    fn finish_insert(state: &mut AppState, input: &mut InputState, syntax: &mut SyntaxRuntime) {
        // Only a live Insert chord belongs to this buffer. Opening a file
        // can leave a deferred character from the previous document.
        if let Some(c) = input
            .take_pending_insert()
            .filter(|_| state.mode == Mode::Insert)
        {
            apply_action_with_syntax(state, syntax, Action::InsertChar(c));
        }
    }

    fn toggle(
        &mut self,
        state: &mut AppState,
        input: &mut InputState,
        syntax: &mut SyntaxRuntime,
        theme: &Theme,
    ) {
        if self.reading {
            self.reading = false;
            return;
        }
        Self::finish_insert(state, input, syntax);
        if state.editor_buffer().bytes_len() > MAX_BYTES {
            self.too_large(state);
            return;
        }
        // Switching the view is not Vim's Esc motion (which backs up a cell).
        Self::normal_mode(state, input);
        let buffer = state.editor_buffer_mut();
        buffer.break_undo_group();
        buffer.clear_selection();
        self.origin = (buffer.cursor.line, buffer.cursor.col);
        reset_ui_selection(state, input);
        self.page.open(state.editor_buffer(), self.area, theme);
        self.reading = true;
    }

    fn edit_here(&mut self, state: &mut AppState) {
        self.reading = false;
        let buffer = state.editor_buffer_mut();
        buffer.go_to_line(self.page.source() + 1);
        buffer.move_home();
        buffer.ensure_visible();
    }

    pub(super) fn handle(
        &mut self,
        event: &Event,
        state: &mut AppState,
        input: &mut InputState,
        syntax: &mut SyntaxRuntime,
        theme: &Theme,
    ) -> bool {
        self.observe(state);
        // Focus or the center tab can change before the cached area is redrawn.
        if self.document.is_none() || modal(state) || !editor_visible(state) {
            return false;
        }
        let focused = state.focus == PaneId::Editor;
        match event {
            Event::Key(key) if focused && key.kind != KeyEventKind::Release => {
                self.show_hint = false;
                if self.reading {
                    Self::normal_mode(state, input);
                }
                if key.modifiers.contains(KeyModifiers::CONTROL)
                    && matches!(key.code, KeyCode::Char('p' | 'P' | 'f' | 'F'))
                {
                    // The picker leaves Insert before the chord timeout runs.
                    Self::finish_insert(state, input, syntax);
                    return false;
                }
                if key.code == KeyCode::F(7) && key.modifiers.is_empty() {
                    if key.kind == KeyEventKind::Press {
                        self.toggle(state, input, syntax, theme);
                    }
                    return true;
                }
                self.reading && self.read_key(key, state)
            }
            Event::Paste(_) if focused => {
                self.show_hint = false;
                self.reading
            }
            Event::Mouse(m) if point_in_rect(m.column, m.row, self.area) => {
                if matches!(m.kind, MouseEventKind::Down(MouseButton::Left)) {
                    if !self.reading && state.editor_buffer().bytes_len() > MAX_BYTES {
                        return false;
                    }
                    let clicked_hint = self
                        .hint_rect
                        .take()
                        .is_some_and(|r| point_in_rect(m.column, m.row, r));
                    self.show_hint = false;
                    let tab = if clicked_hint {
                        Some(true)
                    } else if m.row == self.area.y {
                        markdown_reader::hit_tab(self.area, m.column, self.reading)
                    } else {
                        None
                    };
                    if self.reading || tab.is_some() {
                        if !focused {
                            state.focus_pane(PaneId::Editor);
                        }
                        if self.reading {
                            Self::normal_mode(state, input);
                            reset_ui_selection(state, input);
                        }
                        if tab.is_some_and(|read| read != self.reading) {
                            self.toggle(state, input, syntax, theme);
                        }
                        return true;
                    }
                }
                self.reading && self.read_mouse(m)
            }
            _ => false,
        }
    }

    fn read_mouse(&mut self, mouse: &MouseEvent) -> bool {
        match mouse.kind {
            MouseEventKind::ScrollUp => self.page.scroll(-3),
            MouseEventKind::ScrollDown => self.page.scroll(3),
            // A drag begun in another pane still belongs to that pane.
            _ => return false,
        }
        true
    }

    fn read_key(&mut self, key: &KeyEvent, state: &mut AppState) -> bool {
        if map_focus_hotkey(key).is_some()
            || ctrl_nav_dir(key).is_some()
            || is_job_pause_key(key)
            || is_help_toggle_key(key)
            || key.code == KeyCode::F(3)
            || popup_keys::is_terminal_popup_toggle_key(key)
            || crate::pty::is_terminal_toggle_key(key)
            || popup_keys::is_multiway_popup_toggle_key(key)
        {
            return false;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('d') => self.page.page(1),
                KeyCode::Char('u') => self.page.page(-1),
                KeyCode::Char('s' | 'q' | 't' | 'b' | 'B')
                    if key.modifiers == KeyModifiers::CONTROL =>
                {
                    return false
                }
                _ => {}
            }
            return true;
        }
        match key.code {
            KeyCode::Esc => self.reading = false,
            KeyCode::Enter => self.edit_here(state),
            KeyCode::Down | KeyCode::Char('j') => self.page.scroll(1),
            KeyCode::Up | KeyCode::Char('k') => self.page.scroll(-1),
            KeyCode::PageDown | KeyCode::Char(' ') => self.page.page(1),
            KeyCode::PageUp => self.page.page(-1),
            KeyCode::Home | KeyCode::Char('g') => self.page.scroll(isize::MIN),
            KeyCode::End | KeyCode::Char('G') => self.page.scroll(isize::MAX),
            KeyCode::Char('[') => self.page.seek_heading(false),
            KeyCode::Char(']') => self.page.seek_heading(true),
            _ if (is_command_prompt_open_key(key)
                && key.modifiers.difference(KeyModifiers::SHIFT).is_empty())
                || (key.code == KeyCode::Char('/') && key.modifiers.is_empty()) =>
            {
                self.edit_here(state);
                return false;
            }
            KeyCode::Tab | KeyCode::BackTab => return false,
            _ => {}
        }
        true
    }
}

#[cfg(test)]
mod tests;
