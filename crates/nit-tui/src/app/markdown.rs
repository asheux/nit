//! A transient reader for the active source document. No generated text is
//! ever installed into the buffer or sent to undo, saving, or verification.
mod external;
mod pointer;

use super::*;
use crate::widgets::markdown_reader::{self, Page, MAX_BYTES};
use crossterm::event::MouseButton;
use nit_core::YankRegister;

#[derive(Default)]
pub(super) struct Reader {
    document: Option<u64>,
    // Remember the user's choice when revisiting an open editor buffer.
    edit_documents: HashSet<u64>,
    pointer: pointer::Pointer,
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
            let origin = (buffer.cursor.line, buffer.cursor.col);
            // Respect explicit source jumps and leave empty drafts ready for input.
            let reading = document.is_some_and(|id| !self.edit_documents.contains(&id))
                && origin == (0, 0)
                && (1..=MAX_BYTES).contains(&buffer.bytes_len())
                && !buffer.is_dirty()
                && !(state.focus == PaneId::Editor && state.mode != Mode::Normal);
            *self = Self {
                document,
                edit_documents: std::mem::take(&mut self.edit_documents),
                area: self.area,
                reading,
                origin,
                show_hint: reading,
                ..Self::default()
            };
        }
        // A same-file search jump can be followed by input before the next draw.
        if self.reading && self.origin != (buffer.cursor.line, buffer.cursor.col) {
            self.leave();
        }
        if self.reading && self.page.stale(buffer) {
            self.pointer = pointer::Pointer::default();
        }
    }

    fn leave(&mut self) {
        self.reading = false;
        self.show_hint = false;
        self.pointer = pointer::Pointer::default();
        self.page.clear_selection();
        if let Some(id) = self.document {
            self.edit_documents.insert(id);
        }
    }

    pub(super) fn reveal_search_match(&mut self, state: &AppState) {
        // A match can land exactly at the saved Edit cursor, even in a new file.
        self.observe(state);
        if self.reading {
            self.leave();
        }
    }

    pub(super) fn position(&self) -> Option<(usize, usize)> {
        self.reading.then(|| self.page.point())
    }

    pub(super) fn cursor(&self) -> Option<crate::widgets::editor_view::CursorPlacement> {
        self.page.cursor(self.area)
    }

    pub(super) fn sync(&mut self, state: &AppState, area: Rect) {
        self.observe(state);
        if self.area != area || state.focus != PaneId::Editor || modal(state) {
            self.pointer = pointer::Pointer::default();
        }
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
            && self.reading
            && self.page.room_for_hint()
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
            if !self.page.ready() {
                self.page.open(state.editor_buffer(), self.area, theme);
            }
            self.page.render(frame, self.area, state, theme);
            self.draw_hint(frame, state, self.cursor().map(|pos| pos.y), theme);
        }
        self.reading
    }

    fn too_large(&mut self, state: &mut AppState) {
        self.leave();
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
            self.leave();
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
        self.edit_documents
            .remove(&state.editor_buffer().document_id());
        self.reading = true;
    }

    fn edit_here(&mut self, state: &mut AppState) {
        self.leave();
        let buffer = state.editor_buffer_mut();
        let (line, col) = self.page.edit_target(buffer);
        buffer.go_to_line(line + 1);
        buffer.cursor.col = col.min(buffer.line_char_len(buffer.cursor.line));
        buffer.cursor.desired_col = None;
        buffer.ensure_visible();
    }

    pub(super) fn handle(
        &mut self,
        event: &Event,
        state: &mut AppState,
        input: &mut InputState,
        syntax: &mut SyntaxRuntime,
        theme: &Theme,
        clipboard: &mut Option<Clipboard>,
    ) -> bool {
        self.observe(state);
        // Focus or the center tab can change before the cached area is redrawn.
        if self.document.is_none() || modal(state) || !editor_visible(state) {
            self.pointer = pointer::Pointer::default();
            return false;
        }
        let focused = state.focus == PaneId::Editor;
        if !focused
            || matches!(
                event,
                Event::Key(_) | Event::Resize(..) | Event::FocusLost | Event::Paste(_)
            )
        {
            self.pointer = pointer::Pointer::default();
        }
        if self.reading && state.editor_buffer().bytes_len() > MAX_BYTES {
            self.too_large(state);
        }
        if self.reading
            && (focused || matches!(event, Event::Mouse(_)))
            && (!self.page.ready() || self.page.stale(state.editor_buffer()))
        {
            // A key can arrive immediately after opening a file, before its first frame.
            if matches!(event, Event::Mouse(_)) {
                return matches!(event, Event::Mouse(m) if point_in_rect(m.column, m.row, self.area));
            }
            self.page.open(state.editor_buffer(), self.area, theme);
        }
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
                self.reading && self.read_key(key, state, clipboard)
            }
            Event::Paste(_) if focused => {
                self.show_hint = false;
                self.reading
            }
            Event::Mouse(m) => self.mouse(m, state, input, syntax, theme, clipboard),
            _ => false,
        }
    }

    fn copy(&self, state: &mut AppState, clipboard: &mut Option<Clipboard>) {
        let Some(text) = self.page.selected_text() else {
            return;
        };
        state.set_yank_register(YankRegister::from_selection(text.clone()));
        state.status = Some(
            if clipboard
                .as_mut()
                .is_some_and(|cb| cb.set_text(text).is_ok())
            {
                "Copied selection".into()
            } else {
                "Copied in nit. System clipboard unavailable.".into()
            },
        );
    }

    fn open_link(&mut self, state: &mut AppState) {
        let Some(url) = self.page.link() else {
            return;
        };
        if url.starts_with('#') {
            state.status = Some(if self.page.follow_section() {
                "Backspace returns to the link".into()
            } else {
                "Heading not found in this document".into()
            });
            return;
        }
        state.status = Some(match external::open(url) {
            Ok(()) => "Opening link in browser…".into(),
            Err(err) => err,
        });
    }

    fn read_key(
        &mut self,
        key: &KeyEvent,
        state: &mut AppState,
        clipboard: &mut Option<Clipboard>,
    ) -> bool {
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
        let before = self.page.point();
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        if key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::SUPER)
            || matches!(key.code, KeyCode::Char('\u{1}' | '\u{3}'))
        {
            match key.code {
                KeyCode::Char('a' | 'A' | '\u{1}') => {
                    self.page.select_all();
                    self.copy(state, clipboard);
                }
                KeyCode::Char('c' | 'C' | '\u{3}') | KeyCode::Insert => self.copy(state, clipboard),
                KeyCode::Char('d' | 'u') => {
                    self.page.clear_selection();
                    self.page.page(if key.code == KeyCode::Char('d') {
                        1
                    } else {
                        -1
                    });
                }
                KeyCode::Char('s' | 'q' | 't' | 'b' | 'B' | 'o' | 'i')
                    if key.modifiers == KeyModifiers::CONTROL =>
                {
                    return false
                }
                _ => {}
            }
            return true;
        }
        match key.code {
            KeyCode::Esc => {
                if !self.page.clear_selection() {
                    self.leave();
                }
                return true;
            }
            KeyCode::Enter => {
                self.edit_here(state);
                return true;
            }
            KeyCode::Char('y') => {
                self.copy(state, clipboard);
                return true;
            }
            KeyCode::Char('o') => {
                if key.kind == KeyEventKind::Press && key.modifiers.is_empty() {
                    self.open_link(state);
                }
                return true;
            }
            KeyCode::Backspace => self.page.back(),
            KeyCode::Char('n' | 'N') => self.page.seek_link(key.code == KeyCode::Char('n')),
            KeyCode::Down | KeyCode::Char('j') => self.page.vertical(true),
            KeyCode::Up | KeyCode::Char('k') => self.page.vertical(false),
            KeyCode::Right | KeyCode::Char('l') => self.page.horizontal(true),
            KeyCode::Left | KeyCode::Char('h') => self.page.horizontal(false),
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
            KeyCode::Tab | KeyCode::BackTab | KeyCode::Char('\u{f}') => return false,
            _ => return true,
        }
        if shift && !matches!(key.code, KeyCode::Char(_)) {
            if self.page.point() != before {
                self.page.extend(before);
                self.copy(state, clipboard);
            }
        } else {
            self.page.clear_selection();
        }
        true
    }
}

#[cfg(test)]
mod tests;
