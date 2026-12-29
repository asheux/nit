use std::time::Instant;

use crossterm::event::{KeyCode, KeyEvent};
use nit_core::{actions::Action, AgentOpsTab, AppState, Mode, PaneId, UiSelectionPane};

use super::*;

#[derive(Copy, Clone, Debug)]
pub(super) enum FocusDir {
    Left,
    Right,
    Up,
    Down,
}

pub(super) fn focus_by_direction(state: &AppState, dir: FocusDir) -> PaneId {
    use FocusDir::*;
    // The sidebar and the active center tab exchange physical slots in
    // the station.
    let station = state.station_chat_center();
    let upper_left = if station {
        PaneId::FileTree
    } else {
        PaneId::Notes
    };
    let center = if station && state.station_center_tab() != nit_core::StationCenterTab::Editor {
        PaneId::Notes
    } else {
        PaneId::Editor
    };
    match (state.focus, dir) {
        (pane, Right) if pane == upper_left || pane == PaneId::JobOutput => center,
        (PaneId::Changes | PaneId::GateMonitor, Left) => center,
        (PaneId::JobOutput, Up) => upper_left,
        (pane, Down) if pane == upper_left => PaneId::JobOutput,
        (PaneId::GateMonitor, Up) => PaneId::Changes,
        (PaneId::Changes, Down) => PaneId::GateMonitor,
        (pane, dir) if pane == center => {
            let buffer = state.editor_buffer();
            let cursor_row = buffer.cursor_screen_row().unwrap_or_else(|| {
                buffer
                    .cursor
                    .line
                    .saturating_sub(buffer.viewport.offset_line)
            });
            let top_half =
                pane == PaneId::Notes || cursor_row < (buffer.viewport.height / 2).max(1);
            match dir {
                Left if !top_half => PaneId::JobOutput,
                Left | Up => upper_left,
                Right if top_half => PaneId::Changes,
                Right => PaneId::GateMonitor,
                Down => PaneId::JobOutput,
            }
        }
        (pane, _) => pane,
    }
}

/// Pending vim operator waiting for its character argument.
/// Only consumed when the editor is in motion mode.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum PendingEditorOp {
    Replace,
    FindForward,
    FindBack,
    TillForward,
    TillBack,
    ZMotion,
    /// `d` waiting for its target motion (`w`/`W`/`e`/`E`/`b`/`B`/`d`/`$`).
    Delete,
    /// `c` waiting for its target motion (`w`/`W`/`e`/`E`/`b`/`B`/`c`/`$`).
    /// Vim quirk: `cw` and `cW` change to the END of the word (like `ce`/`cE`),
    /// not past trailing whitespace — see the `(Change, 'w' | 'W')` arms in
    /// `chords::handle_editor_pending_op`.
    Change,
}

pub(super) struct InputState {
    pub(super) normal_last_char: Option<char>,
    pub(super) normal_last_time: Instant,
    pub(super) pending_insert: Option<(char, Instant)>,
    pub(super) deferred_key: Option<KeyEvent>,
    /// Hand a permission-button click to the normal chat action handler
    /// before the next event. Never queue it as general keyboard input.
    pub(super) access_choice: Option<KeyEvent>,
    pub(super) last_selection: Option<SelectionSignature>,
    pub(super) mouse_select_anchor: Option<MouseSelectAnchor>,
    pub(super) last_ui_selection: Option<UiSelectionSignature>,
    pub(super) pending_editor_op: Option<PendingEditorOp>,
    pub(super) last_find: Option<(char, bool, bool)>,
}

impl InputState {
    pub(super) fn new() -> Self {
        Self {
            normal_last_char: None,
            normal_last_time: Instant::now(),
            pending_insert: None,
            deferred_key: None,
            access_choice: None,
            last_selection: None,
            mouse_select_anchor: None,
            last_ui_selection: None,
            pending_editor_op: None,
            last_find: None,
        }
    }

    /// Vim-style two-key chord recognition. Returns true on the second key of
    /// a matching pair (e.g. `gg`, `dd`, `yy`) when it lands within
    /// `CHORD_TIMEOUT`; otherwise records this key as a half-chord and returns
    /// false. The next call either completes the chord or starts a new one.
    pub(super) fn chord_normal(&mut self, c: char, now: Instant) -> bool {
        if self.normal_last_char == Some(c)
            && now.duration_since(self.normal_last_time) <= CHORD_TIMEOUT
        {
            self.normal_last_char = None;
            return true;
        }
        self.normal_last_char = Some(c);
        self.normal_last_time = now;
        false
    }

    pub(super) fn take_pending_insert(&mut self) -> Option<char> {
        self.pending_insert.take().map(|(c, _)| c)
    }

    /// Insert-mode chord (e.g. `jk` → escape) that ages out after
    /// `CHORD_TIMEOUT`. Returns the deferred char as a literal `InsertChar`
    /// action so the buffer still receives the keystroke when the second key
    /// never arrives.
    pub(super) fn flush_insert_timeout(&mut self) -> Option<Action> {
        let (c, t) = self.pending_insert?;
        if Instant::now().duration_since(t) < CHORD_TIMEOUT {
            return None;
        }
        self.pending_insert = None;
        Some(Action::InsertChar(c))
    }

    pub(super) fn pending_insert_matches(&self, key: &KeyEvent) -> bool {
        let Some((pending, _)) = self.pending_insert else {
            return false;
        };
        matches!(key.code, KeyCode::Char(c) if c == pending)
    }

    pub(super) fn take_deferred(&mut self) -> Option<KeyEvent> {
        self.deferred_key.take()
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) struct SelectionSignature {
    pub(super) pane: PaneId,
    pub(super) start: usize,
    pub(super) end: usize,
}

#[derive(Copy, Clone, Debug)]
pub(crate) struct MouseSelectAnchor {
    pub(crate) target: MouseSelectTarget,
    pub(crate) line: usize,
    pub(crate) col: usize,
}

#[derive(Copy, Clone, Debug)]
pub(crate) enum MouseSelectTarget {
    Buffer(PaneId),
    Ui(UiSelectionPane),
    ChatInput,
    PopupChatInput,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) struct UiSelectionSignature {
    pub(super) pane: UiSelectionPane,
    pub(super) start_line: usize,
    pub(super) start_col: usize,
    pub(super) end_line: usize,
    pub(super) end_col: usize,
}

pub(super) fn is_normal_mode(state: &AppState) -> bool {
    pane_accepts_text_input(state, state.focus) && state.mode == Mode::Normal
}

pub(super) fn is_visual_mode(state: &AppState) -> bool {
    pane_accepts_text_input(state, state.focus) && state.mode == Mode::Visual
}

pub(super) fn is_motion_mode(state: &AppState) -> bool {
    pane_accepts_text_input(state, state.focus) && matches!(state.mode, Mode::Normal | Mode::Visual)
}

pub(super) fn is_insert_editing(state: &AppState) -> bool {
    pane_accepts_text_input(state, state.focus) && state.mode == Mode::Insert
}

pub(super) fn pane_accepts_text_input(_state: &AppState, pane: PaneId) -> bool {
    match pane {
        PaneId::Editor => true,
        PaneId::JobOutput => _state.agents.dock_tab == AgentOpsTab::Scratchpad,
        _ => false,
    }
}
