#![allow(clippy::too_many_arguments)]

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use nit_core::AppState;

use crate::swarm::{chat_clone_base_id, SwarmRuntime};
use crate::theme::Theme;

use super::*;

pub(super) fn maybe_follow_swarm_artifact_in_popup(
    state: &mut AppState,
    swarm: &SwarmRuntime,
    focus: Option<&SwarmArtifactFocus>,
) {
    let Some(focus) = focus else {
        return;
    };
    // Following a result rebuilds the mission's cards. Leave the selection
    // alone when neither the artifact list nor its popup is visible.
    if (!state.agents.artifacts_popup_open
        && state.agents.dock_tab != nit_core::AgentOpsTab::Evidence)
        || state.agents.artifacts_selected_saved_run_path.is_some()
    {
        return;
    }
    let mission_id = match focus {
        SwarmArtifactFocus::Task { mission_id, .. } => mission_id.as_str(),
        SwarmArtifactFocus::Report { mission_id } => mission_id.as_str(),
    };
    if state.agents.selected_context_mission() != Some(mission_id) {
        return;
    }

    let width = state.agents.ops_viewport_width.max(32);
    let card_idx = match focus {
        SwarmArtifactFocus::Task {
            mission_id,
            task_id,
        } => agent_ops_view::artifacts_card_index_for_swarm_task(
            state, swarm, width, mission_id, task_id,
        ),
        SwarmArtifactFocus::Report { mission_id } => {
            agent_ops_view::artifacts_card_index_for_swarm_report(state, swarm, width, mission_id)
        }
    };
    let Some(card_idx) = card_idx else {
        return;
    };

    state.agents.artifacts_selected = card_idx;
    state.agents.artifacts_popup_scroll = 0;
    if let Some(selection) = state.ui_selection {
        if matches!(selection.pane, UiSelectionPane::ArtifactsPopup) {
            state.ui_selection = None;
        }
    }
}

pub fn maybe_open_artifact_popup_from_console_line(
    state: &mut AppState,
    swarm: Option<&SwarmRuntime>,
    text_width: usize,
    line_idx: usize,
) -> bool {
    maybe_open_artifact_popup_from_console_line_for_pane(state, swarm, None, text_width, line_idx)
}

/// Pane-aware variant of [`maybe_open_artifact_popup_from_console_line`].
/// Multipane callers must pass `Some(pane_idx)` so the artifact-line
/// resolver walks the same pane-scoped message list the renderer used —
/// otherwise the row cursor drifts whenever an inline breather (e.g.
/// active shadow run) shifts subsequent rows and the click silently
/// misses.
pub fn maybe_open_artifact_popup_from_console_line_for_pane(
    state: &mut AppState,
    swarm: Option<&SwarmRuntime>,
    pane_idx: Option<usize>,
    text_width: usize,
    line_idx: usize,
) -> bool {
    let Some(message_idx) = agent_console_view::artifact_message_index_for_line_with_pane(
        state, swarm, pane_idx, text_width, line_idx,
    ) else {
        return false;
    };
    if state.station_chat_center() || pane_idx.is_some() {
        return open_station_reply_artifact(state, message_idx);
    }
    let Some(message) = state.agents.messages.get(message_idx).cloned() else {
        return false;
    };

    // Look up the card BEFORE mutating selected_agent/selected_mission.
    // Setting the context first would cause the clicked message itself to appear
    // as an artifact card, creating a self-fulfilling match.
    let selected =
        agent_ops_view::artifacts_popup_ref_for_message(state, swarm, text_width, message_idx)
            .and_then(|popup_ref| {
                agent_ops_view::artifacts_card_index_for_popup_ref(
                    state, swarm, text_width, &popup_ref,
                )
            });
    let Some(card_idx) = selected else {
        return false;
    };

    // Now that we know we're opening the popup, update the context.
    if let Some(mission_id) = message.mission_id.as_deref() {
        state.agents.selected_mission = Some(mission_id.to_string());
        if let Some(mission_idx) = state
            .agents
            .missions
            .iter()
            .position(|mission| mission.id == mission_id)
        {
            state.agents.mission_selected = mission_idx;
        }
    } else if let Some(agent_id) = message.agent_id.as_deref() {
        // Resolve chat-clone ids to the base agent so the context stays on the
        // user-selected model and other artifacts remain visible.
        let resolved = chat_clone_base_id(agent_id).unwrap_or(agent_id);
        state.agents.selected_mission = None;
        state.agents.selected_agent = Some(resolved.to_string());
    }

    state.agents.artifacts_selected_saved_run_path = None;
    state.agents.artifacts_selected = card_idx;
    state.agents.artifacts_popup_open = true;
    state.agents.artifacts_popup_scroll = 0;
    true
}

/// Pin the original reply without changing the conversation or relying on a
/// card offset that may move when another agent finishes.
pub(super) fn open_station_reply_artifact(state: &mut AppState, message_idx: usize) -> bool {
    if state
        .agents
        .messages
        .get(message_idx)
        .is_none_or(|msg| msg.agent_id.is_none())
    {
        return false;
    }
    if state.multipane.is_some() {
        close_artifacts_popup(state);
        state.agents.restore_pane_reply_draft(message_idx);
    }
    state.agents.global_archive_opened_entry = None;
    state.agents.artifacts_popup_reply_idx = Some(message_idx);
    state.agents.artifacts_popup_open = true;
    state.agents.artifacts_popup_scroll = 0;
    true
}

pub(super) fn recompute_global_archive_filter(state: &mut AppState) {
    state.agents.global_archive_filtered = agent_ops_view::filter_global_archive(
        &state.agents.global_archive_index,
        &state.agents.global_archive_query,
        state.agents.global_archive_filter,
    );
    state.agents.global_archive_selected = 0;
    state.agents.global_archive_scroll = 0;
}

pub(super) fn close_global_archive(state: &mut AppState) {
    state.agents.global_archive_open = false;
    state.agents.global_archive_scroll = 0;
    state.agents.global_archive_index.clear();
    state.agents.global_archive_filtered.clear();
    if let Some(selection) = state.ui_selection {
        if matches!(selection.pane, UiSelectionPane::ArtifactsHistoryPopup) {
            state.ui_selection = None;
        }
    }
}

pub(super) fn load_selected_global_archive_entry(state: &mut AppState) {
    let selected = state.agents.global_archive_selected;
    let Some(&(_, entry_idx)) = state.agents.global_archive_filtered.get(selected) else {
        return;
    };
    let Some(entry) = state.agents.global_archive_index.get(entry_idx).cloned() else {
        return;
    };

    // Store the entry so the artifact popup loads content directly from the
    // run.json.  We intentionally do NOT change selected_mission,
    // selected_agent, artifacts_selected_saved_run_path, or dock_tab — those
    // control the Evidence tab which should keep showing current-session
    // artifacts only.
    state.agents.global_archive_opened_entry = Some(entry.clone());

    // Open the artifact viewer popup on top of the RAG browser.
    state.agents.artifacts_popup_open = true;
    state.agents.artifacts_popup_scroll = 0;

    state.status = Some(format!("Artifact: {} ({})", entry.source, entry.time_label,));
}

pub(super) fn handle_global_archive_key(
    key: &KeyEvent,
    state: &mut AppState,
    screen: ratatui::layout::Rect,
    theme: &Theme,
) -> bool {
    if !state.agents.global_archive_open {
        return false;
    }
    if is_global_quit_key(key) {
        return false;
    }

    let query_empty = state.agents.global_archive_query.is_empty();
    let max = state.agents.global_archive_filtered.len().saturating_sub(1);
    let (_, page_step) = global_archive_scroll_metrics(state, screen, theme);

    match key.code {
        KeyCode::Esc => {
            if !query_empty {
                // First Esc clears the query.
                state.agents.global_archive_query.clear();
                state.agents.global_archive_query_cursor = 0;
                recompute_global_archive_filter(state);
            } else {
                close_global_archive(state);
            }
            true
        }
        KeyCode::Char('q') if query_empty => {
            close_global_archive(state);
            true
        }
        KeyCode::Enter => {
            load_selected_global_archive_entry(state);
            true
        }
        // Navigation: always available.
        KeyCode::Up => {
            state.agents.global_archive_selected =
                state.agents.global_archive_selected.saturating_sub(1);
            adjust_global_archive_scroll(state, screen, theme);
            true
        }
        KeyCode::Down => {
            state.agents.global_archive_selected =
                (state.agents.global_archive_selected + 1).min(max);
            adjust_global_archive_scroll(state, screen, theme);
            true
        }
        KeyCode::PageUp => {
            state.agents.global_archive_selected = state
                .agents
                .global_archive_selected
                .saturating_sub(page_step);
            adjust_global_archive_scroll(state, screen, theme);
            true
        }
        KeyCode::PageDown => {
            state.agents.global_archive_selected =
                (state.agents.global_archive_selected + page_step).min(max);
            adjust_global_archive_scroll(state, screen, theme);
            true
        }
        KeyCode::Home => {
            state.agents.global_archive_selected = 0;
            adjust_global_archive_scroll(state, screen, theme);
            true
        }
        KeyCode::End => {
            state.agents.global_archive_selected = max;
            adjust_global_archive_scroll(state, screen, theme);
            true
        }
        // Backspace: remove last char from query.
        KeyCode::Backspace => {
            if !query_empty {
                state.agents.global_archive_query.pop();
                state.agents.global_archive_query_cursor =
                    state.agents.global_archive_query.chars().count();
                recompute_global_archive_filter(state);
            }
            true
        }
        // Ctrl+U: clear query.
        KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            state.agents.global_archive_query.clear();
            state.agents.global_archive_query_cursor = 0;
            recompute_global_archive_filter(state);
            true
        }
        // Filter shortcuts: only when query is empty.
        KeyCode::Char('a') | KeyCode::Char('A') if query_empty => {
            state.agents.global_archive_filter = SavedRunHistoryFilter::All;
            recompute_global_archive_filter(state);
            true
        }
        KeyCode::Char('d') | KeyCode::Char('D') if query_empty => {
            state.agents.global_archive_filter = SavedRunHistoryFilter::LastDay;
            recompute_global_archive_filter(state);
            true
        }
        KeyCode::Char('w') | KeyCode::Char('W') if query_empty => {
            state.agents.global_archive_filter = SavedRunHistoryFilter::LastWeek;
            recompute_global_archive_filter(state);
            true
        }
        KeyCode::Char('m') | KeyCode::Char('M') if query_empty => {
            state.agents.global_archive_filter = SavedRunHistoryFilter::LastMonth;
            recompute_global_archive_filter(state);
            true
        }
        // All other printable chars: append to search query.
        KeyCode::Char(ch) => {
            state.agents.global_archive_query.push(ch);
            state.agents.global_archive_query_cursor =
                state.agents.global_archive_query.chars().count();
            recompute_global_archive_filter(state);
            true
        }
        _ => true,
    }
}

pub(super) fn handle_substrate_overlay_key(key: &KeyEvent, state: &mut AppState) -> bool {
    if !state.show_substrate_overlay {
        return false;
    }
    if is_global_quit_key(key) {
        return false;
    }
    let max_scroll = state.substrate_overlay_last_max_scroll;
    let page_step: i32 = 10;

    match key.code {
        KeyCode::Esc | KeyCode::F(3) | KeyCode::Char('q') => {
            state.show_substrate_overlay = false;
            true
        }
        // Ctrl+Space also toggles the overlay closed.
        KeyCode::Char(' ') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            state.show_substrate_overlay = false;
            true
        }
        KeyCode::Tab => {
            state.substrate_overlay_tab = match state.substrate_overlay_tab {
                nit_core::SubstrateOverlayTab::Signals => nit_core::SubstrateOverlayTab::Claims,
                nit_core::SubstrateOverlayTab::Claims => nit_core::SubstrateOverlayTab::Assumptions,
                nit_core::SubstrateOverlayTab::Assumptions => {
                    nit_core::SubstrateOverlayTab::Signals
                }
            };
            state.substrate_overlay_scroll = 0;
            true
        }
        KeyCode::Up | KeyCode::Char('k') => {
            bump_scroll_clamped(&mut state.substrate_overlay_scroll, -1, max_scroll);
            true
        }
        KeyCode::Down | KeyCode::Char('j') => {
            bump_scroll_clamped(&mut state.substrate_overlay_scroll, 1, max_scroll);
            true
        }
        KeyCode::PageUp => {
            bump_scroll_clamped(&mut state.substrate_overlay_scroll, -page_step, max_scroll);
            true
        }
        KeyCode::PageDown => {
            bump_scroll_clamped(&mut state.substrate_overlay_scroll, page_step, max_scroll);
            true
        }
        KeyCode::Home => {
            state.substrate_overlay_scroll = 0;
            true
        }
        KeyCode::End => {
            state.substrate_overlay_scroll = max_scroll;
            true
        }
        // Any other key is consumed so it cannot leak into editor/nittree
        // handlers while the overlay is open.
        _ => true,
    }
}

pub(super) fn handle_definition_popup_key(
    key: &KeyEvent,
    state: &mut AppState,
    screen: ratatui::layout::Rect,
) -> bool {
    if state.definition_popup.is_none() {
        return false;
    }
    if is_global_quit_key(key) {
        return false;
    }
    if matches!(key.code, KeyCode::Esc | KeyCode::Char('q')) {
        state.definition_popup = None;
        return true;
    }
    let area = dynamic_popup_rect(
        screen,
        crate::widgets::definition_popup::preferred_size(screen),
    );
    let viewport = popup_text_area(area).height as usize;
    let Some(view) = state.definition_popup.as_mut() else {
        return false;
    };
    let max_scroll = view.lines.len().saturating_sub(viewport);
    let page = viewport.max(1) as i32;
    match key.code {
        KeyCode::Up | KeyCode::Char('k') => bump_scroll_clamped(&mut view.scroll, -1, max_scroll),
        KeyCode::Down | KeyCode::Char('j') => bump_scroll_clamped(&mut view.scroll, 1, max_scroll),
        KeyCode::PageUp => bump_scroll_clamped(&mut view.scroll, -page, max_scroll),
        KeyCode::PageDown => bump_scroll_clamped(&mut view.scroll, page, max_scroll),
        KeyCode::Home => view.scroll = 0,
        KeyCode::End => view.scroll = max_scroll,
        _ => {}
    }
    true
}

pub(super) fn handle_help_popup_key(
    key: &KeyEvent,
    state: &mut AppState,
    screen: ratatui::layout::Rect,
    theme: &Theme,
) -> bool {
    if !state.show_help {
        return false;
    }
    if is_global_quit_key(key) {
        return false;
    }
    let (max_scroll, page_step) = help_popup_scroll_metrics(screen, theme);
    let close = match key.code {
        KeyCode::Esc | KeyCode::F(1) | KeyCode::Enter | KeyCode::Char('q') => true,
        KeyCode::Char('?') if key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT => {
            true
        }
        _ => false,
    };
    if close {
        state.show_help = false;
        state.help_scroll = 0;
        if let Some(selection) = state.ui_selection {
            if matches!(selection.pane, UiSelectionPane::HelpPopup) {
                state.ui_selection = None;
            }
        }
        true
    } else {
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                bump_scroll_clamped(&mut state.help_scroll, -1, max_scroll);
                true
            }
            KeyCode::Down | KeyCode::Char('j') => {
                bump_scroll_clamped(&mut state.help_scroll, 1, max_scroll);
                true
            }
            KeyCode::PageUp => {
                bump_scroll_clamped(&mut state.help_scroll, -(page_step as i32), max_scroll);
                true
            }
            KeyCode::PageDown => {
                bump_scroll_clamped(&mut state.help_scroll, page_step as i32, max_scroll);
                true
            }
            KeyCode::Home => {
                state.help_scroll = 0;
                true
            }
            KeyCode::End => {
                state.help_scroll = max_scroll;
                true
            }
            _ => true,
        }
    }
}

/// Outcome of a key pressed while the modal terminal popup owns input.
pub(crate) enum TerminalPopupKey {
    /// `F4` or `Ctrl+Shift+T` — hide the popup; the shell keeps running.
    Close,
    /// Encoded bytes to forward to the shell stdin.
    Forward(Vec<u8>),
    /// Forward `bytes` to the shell AND hide the popup. Used by the
    /// double-Esc close affordance: the first Esc reaches vim/less/fzf
    /// inside the shell; the second within
    /// `chat_input::ESC_ESC_ABORT_WINDOW` (~500ms) also closes the popup.
    ForwardAndClose(Vec<u8>),
    /// A key with no terminal byte sequence — absorbed, never forwarded.
    Ignore,
}

// Per-thread tracker for the popup's double-Esc close affordance.
// Mirrors `chat_input::record_chat_esc_press`'s pattern — independent
// from chat's tracker so an Esc in chat then Esc in popup doesn't
// trigger a phantom close.
thread_local! {
    static LAST_POPUP_ESC_AT: std::cell::Cell<Option<std::time::Instant>>
        = const { std::cell::Cell::new(None) };
}

/// Returns true when an Esc key event lands within
/// `ESC_ESC_ABORT_WINDOW` of the previous one. Updates the timestamp
/// regardless. Caller resets via `clear_popup_esc_state` once the
/// close fires so a third Esc doesn't immediately re-trigger.
pub(crate) fn record_popup_esc_press() -> bool {
    let now = std::time::Instant::now();
    LAST_POPUP_ESC_AT.with(|cell| {
        let prev = cell.get();
        cell.set(Some(now));
        prev.is_some_and(|t| now.duration_since(t) <= super::chat_input::ESC_ESC_ABORT_WINDOW)
    })
}

pub(crate) fn clear_popup_esc_state() {
    LAST_POPUP_ESC_AT.with(|cell| cell.set(None));
}

/// `F4` or `Ctrl+Shift+T`: the keys that both open (`key_dispatch`) and
/// close (here) the popup. Centralised so the two paths cannot diverge.
/// `F4` is the quick single key; the chord is kept for muscle memory.
///
/// Two encoding schemes need to match because terminals vary on how
/// they report Shift for letter chords:
///
///   1. Modern (kitty keyboard protocol / crossterm DISAMBIGUATE
///      enhancements): modifiers contains BOTH CONTROL and SHIFT,
///      code is `Char('t')` or `Char('T')`.
///   2. Legacy (macOS Terminal.app, plain xterm-256color): modifiers
///      contains only CONTROL, code is `Char('T')` — uppercase IS
///      the shift signal.
///
/// Accepting both keeps `Ctrl+Shift+T` working on every terminal we
/// support. The lower-case `Ctrl+t` (no shift) is deliberately NOT
/// matched — that's an unrelated chord operators may want for
/// future bindings.
pub(crate) fn is_terminal_popup_toggle_key(key: &KeyEvent) -> bool {
    if matches!(key.code, KeyCode::F(4)) {
        return true;
    }
    if !key.modifiers.contains(KeyModifiers::CONTROL) {
        return false;
    }
    let shift_explicit = key.modifiers.contains(KeyModifiers::SHIFT);
    let shift_implicit_via_uppercase = matches!(key.code, KeyCode::Char('T'));
    if !(shift_explicit || shift_implicit_via_uppercase) {
        return false;
    }
    matches!(key.code, KeyCode::Char('t') | KeyCode::Char('T'))
}

/// `Ctrl+Shift+V` pastes the clipboard into a terminal. Shift may arrive
/// explicitly (kitty protocol) or folded into an uppercase `V` (legacy
/// terminals). Plain `Ctrl+V` stays a literal `0x16` for the shell.
pub(crate) fn is_terminal_paste_key(key: &KeyEvent) -> bool {
    ctrl_shift_letter(key, 'v')
}

/// `Ctrl+Shift+C` copies the current terminal selection to the clipboard.
/// Plain `Ctrl+C` stays the interrupt the shell expects.
pub(crate) fn is_terminal_copy_key(key: &KeyEvent) -> bool {
    ctrl_shift_letter(key, 'c')
}

fn ctrl_shift_letter(key: &KeyEvent, lower: char) -> bool {
    if !key.modifiers.contains(KeyModifiers::CONTROL) {
        return false;
    }
    let upper = lower.to_ascii_uppercase();
    let shift = key.modifiers.contains(KeyModifiers::SHIFT)
        || matches!(key.code, KeyCode::Char(c) if c == upper);
    shift && matches!(key.code, KeyCode::Char(c) if c == lower || c == upper)
}

/// Paste the system clipboard into `session`. Returns `true` when text was sent.
pub(crate) fn paste_clipboard_into_terminal(
    session: &crate::pty::PtySession,
    clipboard: &mut Option<arboard::Clipboard>,
) -> bool {
    let Some(cb) = clipboard.as_mut() else {
        return false;
    };
    let Ok(text) = cb.get_text() else {
        return false;
    };
    if text.is_empty() {
        return false;
    }
    session.paste(&text).is_ok()
}

/// Copy the current terminal selection to the clipboard again. Selecting
/// already copies on release; this is the explicit chord for the times a
/// clipboard was not ready then. Returns `true` when a terminal selection
/// with text existed.
pub(crate) fn copy_terminal_selection(
    state: &AppState,
    clipboard: &mut Option<arboard::Clipboard>,
) -> bool {
    let in_terminal = state.ui_selection.is_some_and(|sel| {
        matches!(
            sel.pane,
            nit_core::UiSelectionPane::Terminal | nit_core::UiSelectionPane::TerminalPopup
        )
    });
    if !in_terminal {
        return false;
    }
    let Some(text) = state.yank.as_deref().filter(|t| !t.is_empty()) else {
        return false;
    };
    if let Some(cb) = clipboard.as_mut() {
        let _ = cb.set_text(text.to_owned());
    }
    true
}

/// Deliver one keystroke to a live terminal session. The copy and paste
/// chords act on the clipboard; everything else encodes to PTY bytes.
pub(crate) fn forward_terminal_key(
    session: &crate::pty::PtySession,
    key: KeyEvent,
    state: &AppState,
    clipboard: &mut Option<arboard::Clipboard>,
) {
    if is_terminal_paste_key(&key) {
        paste_clipboard_into_terminal(session, clipboard);
    } else if is_terminal_copy_key(&key) {
        copy_terminal_selection(state, clipboard);
    } else if let Some(bytes) = crate::pty::encode_session_key(key, Some(session)) {
        let _ = session.write_input(&bytes);
    }
}

/// Clipboard chords inside the terminal popup, checked before the close and
/// forward routing. Returns `true` when the key was a copy or paste chord.
pub(crate) fn handle_terminal_popup_clipboard_key(
    key: &KeyEvent,
    state: &AppState,
    session: Option<&crate::pty::PtySession>,
    clipboard: &mut Option<arboard::Clipboard>,
) -> bool {
    if is_terminal_paste_key(key) {
        if let Some(session) = session {
            paste_clipboard_into_terminal(session, clipboard);
        }
        return true;
    }
    if is_terminal_copy_key(key) {
        copy_terminal_selection(state, clipboard);
        return true;
    }
    false
}

/// `Ctrl+Shift+M` — the global toggle for the Phase 6b multiway popup ("watch the
/// agents think"), mirroring the `Ctrl+Shift+T` terminal-popup chord. Shift may
/// arrive explicitly or implicitly as an uppercase `M` on terminals that fold the
/// modifier into the character.
pub(crate) fn is_multiway_popup_toggle_key(key: &KeyEvent) -> bool {
    if !key.modifiers.contains(KeyModifiers::CONTROL) {
        return false;
    }
    let shift =
        key.modifiers.contains(KeyModifiers::SHIFT) || matches!(key.code, KeyCode::Char('M'));
    shift && matches!(key.code, KeyCode::Char('m') | KeyCode::Char('M'))
}

/// Modal key handling for the live multiway popup. While it is open it owns scroll
/// and close; the global quit chord still falls through so the operator can always
/// exit. Returns `true` when the key was consumed. Scroll floors at 0 here and is
/// clamped to the content height at render — this handler holds no view geometry,
/// so the popup widget stays the single owner of layout.
pub(super) fn handle_multiway_popup_key(key: &KeyEvent, state: &mut AppState) -> bool {
    if !state.agents.show_multiway_popup {
        return false;
    }
    if is_global_quit_key(key) {
        return false;
    }
    const PAGE: u16 = 10;
    match key.code {
        KeyCode::Esc | KeyCode::Char('q') => state.agents.show_multiway_popup = false,
        KeyCode::Up | KeyCode::Char('k') => {
            state.agents.multiway_popup_scroll =
                state.agents.multiway_popup_scroll.saturating_sub(1);
        }
        KeyCode::Down | KeyCode::Char('j') => {
            state.agents.multiway_popup_scroll =
                state.agents.multiway_popup_scroll.saturating_add(1);
        }
        KeyCode::PageUp => {
            state.agents.multiway_popup_scroll =
                state.agents.multiway_popup_scroll.saturating_sub(PAGE);
        }
        KeyCode::PageDown => {
            state.agents.multiway_popup_scroll =
                state.agents.multiway_popup_scroll.saturating_add(PAGE);
        }
        KeyCode::Home => state.agents.multiway_popup_scroll = 0,
        // Modal: swallow every other key so it never leaks to the pane beneath.
        _ => {}
    }
    true
}

/// Route a key while the terminal popup is focused. Three close
/// affordances exist; everything else encodes to PTY bytes:
///
///   * `F4` or `Ctrl+Shift+T` — direct close, no PTY forwarding.
///   * `Esc Esc` within ~500ms — first Esc reaches the shell so vim /
///     less / fzf can react, second Esc also closes the popup.
///   * Click outside the popup rect — handled in the runner's mouse
///     branch, not here.
#[cfg(test)]
pub(crate) fn terminal_popup_key(key: &KeyEvent) -> TerminalPopupKey {
    terminal_popup_session_key(key, None)
}
pub(crate) fn terminal_popup_session_key(
    key: &KeyEvent,
    session: Option<&crate::pty::PtySession>,
) -> TerminalPopupKey {
    if is_terminal_popup_toggle_key(key) {
        clear_popup_esc_state();
        return TerminalPopupKey::Close;
    }
    if matches!(key.code, KeyCode::Esc) {
        let bytes = crate::pty::encode_key(*key).unwrap_or_else(|| b"\x1b".to_vec());
        let double_tap = record_popup_esc_press();
        if double_tap {
            clear_popup_esc_state();
            return TerminalPopupKey::ForwardAndClose(bytes);
        }
        return TerminalPopupKey::Forward(bytes);
    }
    // Any other key in the popup resets the double-Esc tracker so a
    // stray Esc minutes ago can't pair with a fresh one to close.
    clear_popup_esc_state();
    match crate::pty::encode_session_key(*key, session) {
        Some(bytes) => TerminalPopupKey::Forward(bytes),
        None => TerminalPopupKey::Ignore,
    }
}
