#![allow(clippy::too_many_arguments)]

use arboard::Clipboard;
use crossterm::event::{KeyModifiers, MouseEvent, MouseEventKind};
use nit_core::{AgentOpsTab, AppState, UiSelection, UiSelectionPane, CONSOLE_SCROLL_BOTTOM};
use ratatui::layout::Rect;
use ratatui::widgets::{Block, Borders};

use crate::layout;
use crate::swarm::{is_any_clone_agent_id, SwarmRuntime};
use crate::theme::Theme;
use crate::widgets::{
    agent_console_view, agent_ops_view, artifacts_history_popup, artifacts_popup, editor_view,
    fuzzy_search_popup, gate_monitor_view, help_overlay, multiway_popup, substrate_overlay,
};

use super::*;

#[allow(clippy::too_many_arguments)]
pub(super) fn handle_mouse_event_with_swarm(
    swarm: &SwarmRuntime,
    mouse: MouseEvent,
    screen: ratatui::layout::Rect,
    syntax: &mut SyntaxRuntime,
    state: &mut AppState,
    fuzzy_runtime: &mut FuzzySearchRuntime,
    reader: &mut markdown::Reader,
    input_state: &mut InputState,
    clipboard: &mut Option<Clipboard>,
    theme: &Theme,
) -> bool {
    match mouse.kind {
        MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
            reader.handle(
                &crossterm::event::Event::Mouse(mouse),
                state,
                input_state,
                syntax,
                theme,
                clipboard,
            ) || handle_scroll_event(swarm, mouse, screen, state, fuzzy_runtime, theme)
        }
        MouseEventKind::Down(crossterm::event::MouseButton::Left) => {
            if state.fuzzy_search.in_tree {
                let tree = layout::split_for_state(screen, state).tree;
                let rows = file_tree_view::search_rows(tree);
                let point = (mouse.column, mouse.row).into();
                if rows.contains(point) {
                    let target = state.fuzzy_search.scroll_offset + usize::from(mouse.row - rows.y);
                    if target < state.fuzzy_search.file_results.len() {
                        state.fuzzy_search.selected = target;
                        let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
                        return handle_fuzzy_search_key(
                            &enter,
                            state,
                            syntax,
                            fuzzy_runtime,
                            reader,
                            screen,
                        );
                    }
                } else if !tree.contains(point) {
                    state.fuzzy_search.close();
                }
                true
            } else if state.fuzzy_search.open {
                handle_fuzzy_search_mouse_down(mouse, screen, state, fuzzy_runtime)
            } else {
                handle_mouse_down_with_swarm(
                    swarm,
                    mouse,
                    screen,
                    syntax,
                    state,
                    input_state,
                    clipboard,
                    theme,
                )
            }
        }
        MouseEventKind::Drag(crossterm::event::MouseButton::Left) => {
            handle_mouse_drag_with_swarm(swarm, mouse, screen, state, input_state, clipboard, theme)
        }
        MouseEventKind::Up(crossterm::event::MouseButton::Left) => {
            maybe_open_artifacts_popup_url_on_click(
                swarm,
                mouse,
                screen,
                state,
                input_state,
                theme,
            );
            input_state.mouse_select_anchor = None;
            true
        }
        _ => false,
    }
}

/// Terminals already send a burst of wheel events for a trackpad swipe.
/// Use one display row per tick so a slow gesture or a reversal stays precise.
/// Modified scrolling keeps at least half a page in view for orientation.
pub(crate) fn pane_scroll_delta(mouse: &MouseEvent, height: u16) -> i32 {
    let step = if mouse
        .modifiers
        .intersects(KeyModifiers::SHIFT | KeyModifiers::CONTROL)
    {
        i32::from(height / 2).clamp(1, SCROLL_LINES_FAST as i32)
    } else {
        1
    };
    if mouse.kind == MouseEventKind::ScrollUp {
        -step
    } else {
        step
    }
}

fn scroll_delta(mouse: &MouseEvent) -> i32 {
    let fast = mouse
        .modifiers
        .intersects(KeyModifiers::SHIFT | KeyModifiers::CONTROL);
    let step = if fast {
        SCROLL_LINES_FAST
    } else {
        SCROLL_LINES
    };
    if matches!(mouse.kind, MouseEventKind::ScrollUp) {
        -(step as i32)
    } else {
        step as i32
    }
}

fn scroll_clamped_in_rect(
    mouse: &MouseEvent,
    rect: Rect,
    delta: i32,
    target: &mut usize,
    max_scroll: usize,
) {
    if point_in_rect(mouse.column, mouse.row, rect) {
        bump_scroll_clamped(target, delta, max_scroll);
    }
}

fn scroll_fuzzy_search_popup(
    mouse: &MouseEvent,
    screen: Rect,
    state: &mut AppState,
    fuzzy_runtime: &mut FuzzySearchRuntime,
    delta: i32,
) {
    use ratatui::layout::{Constraint, Direction, Layout};
    let area = dynamic_popup_rect(screen, fuzzy_popup_size(screen, state));
    let list_height = area
        .height
        .saturating_sub(6) // outer(2) + header/footer(2) + results block(2)
        .max(1) as usize;
    let mut over_preview = false;
    if point_in_rect(mouse.column, mouse.row, area) {
        let inner = Rect {
            x: area.x.saturating_add(1),
            y: area.y.saturating_add(1),
            width: area.width.saturating_sub(2),
            height: area.height.saturating_sub(2),
        };
        let body = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(1),
                Constraint::Min(1),
                Constraint::Length(1),
            ])
            .split(inner)[1];
        let halves = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
            .split(body);
        over_preview = point_in_rect(mouse.column, mouse.row, halves[1]);
    }
    if over_preview {
        fuzzy_runtime.preview_scroll_delta =
            fuzzy_runtime.preview_scroll_delta.saturating_add(delta);
        return;
    }
    let len = fuzzy_results_len(state);
    if len == 0 {
        return;
    }
    if delta.is_negative() {
        state.fuzzy_search.selected = state
            .fuzzy_search
            .selected
            .saturating_sub(delta.unsigned_abs() as usize);
    } else {
        state.fuzzy_search.selected = (state.fuzzy_search.selected + delta as usize).min(len - 1);
    }
    adjust_fuzzy_scroll(state, list_height);
    fuzzy_runtime.request_preview_for_selection(state);
}

fn scroll_artifacts_popup(
    mouse: &MouseEvent,
    screen: Rect,
    swarm: &SwarmRuntime,
    state: &mut AppState,
    delta: i32,
    theme: &Theme,
) {
    let area = dynamic_popup_rect(screen, artifacts_popup::preferred_size(screen));
    if !point_in_rect(mouse.column, mouse.row, area) {
        return;
    }
    // Prefer the cached max_scroll from the last render; rebuilding the rendered
    // markdown for every wheel tick made scroll feel sluggish on large artifacts.
    // When the cache is still the `usize::MAX` sentinel (popup just opened, no
    // render yet) recompute once so a burst of pre-render scrolls cannot inflate
    // `artifacts_popup_scroll` past the real max and freeze reverse scrolling.
    let mut max_scroll = state.agents.artifacts_popup_last_max_scroll;
    if max_scroll == usize::MAX {
        let (computed, _) = artifacts_popup_scroll_metrics(state, swarm, screen, theme);
        max_scroll = computed;
        state.agents.artifacts_popup_last_max_scroll = computed;
    }
    bump_scroll_clamped(&mut state.agents.artifacts_popup_scroll, delta, max_scroll);
}

fn scroll_main_layout_panes(
    mouse: &MouseEvent,
    screen: Rect,
    swarm: &SwarmRuntime,
    state: &mut AppState,
    delta: i32,
    theme: &Theme,
) -> bool {
    let layout = layout::split_for_state(screen, state);
    let point = (mouse.column, mouse.row).into();
    if layout.changes.contains(point) {
        crate::widgets::change_review_view::mouse_scroll(
            &mut state.change_review,
            layout.changes,
            point,
            delta,
        );
        return true;
    }
    if layout.tree.contains(point) {
        if state.file_tree.prompt.is_none() {
            let rows = file_tree_view::rows_area(layout.tree, state);
            let delta = pane_scroll_delta(mouse, rows.height);
            let tree = &mut state.file_tree;
            scroll_tree_rows(
                &mut tree.scroll_offset,
                &mut tree.selected,
                tree.rows.len(),
                rows.height,
                delta,
            );
        }
        return true;
    }
    if layout.editor.contains(point) {
        let delta = pane_scroll_delta(mouse, layout.editor.height.saturating_sub(2));
        scroll_buffer(state.editor_buffer_mut(), delta);
        return true;
    }
    if point_in_rect(mouse.column, mouse.row, layout.notes) {
        if let Some((thread_area, input)) = agent_console_view::scroll_areas(layout.notes, state) {
            if input.area.contains(point) {
                let delta = pane_scroll_delta(mouse, input.area.height);
                let mut start = input.window_start;
                bump_scroll_clamped(&mut start, delta, input.max_scroll);
                state.agents.chat_input_scroll = start;
                return true;
            }
            let delta = pane_scroll_delta(mouse, thread_area.height);
            let width = thread_area.width.max(1) as usize;
            let height = thread_area.height.max(1) as usize;
            // Scroll the frame the user can see. Incoming tokens may have
            // invalidated its cache key. Rewrapping the whole conversation
            // per wheel tick would also count lines not on screen yet.
            let max_scroll = if state.agents.console_page_height == height {
                state.agents.console_max_scroll
            } else {
                agent_console_view::thread_lines_for_selection_with_swarm(state, swarm, width)
                    .len()
                    .saturating_sub(height)
            };
            bump_scroll_clamped(&mut state.agents.console_scroll, delta, max_scroll);
        } else {
            bump_scroll_clamped(
                &mut state.agents.console_scroll,
                pane_scroll_delta(mouse, layout.notes.height),
                state.agents.console_max_scroll,
            );
        }
        return true;
    }
    if point_in_rect(mouse.column, mouse.row, layout.gate) {
        if gate_monitor_view::verification::wheel(state, layout.gate, point, delta)
            || gate_monitor_view::skills::wheel(state, layout.gate, point, delta)
        {
            return true;
        }
        // Prefer the cached max_scroll populated during render. Fall back to
        // rebuilding the full genome report only when no render has run since
        // the panel became visible.
        let mut max_scroll = state.gate_monitor_last_max_scroll;
        if max_scroll == usize::MAX {
            let inner = Block::default().borders(Borders::ALL).inner(layout.gate);
            let lines = gate_monitor_view::build_lines(state, None, theme, inner.width as usize);
            max_scroll = lines.len().saturating_sub(inner.height as usize);
            state.gate_monitor_last_max_scroll = max_scroll;
        }
        bump_scroll_clamped(&mut state.gate_monitor_scroll, delta, max_scroll);
        return true;
    }
    if point_in_rect(mouse.column, mouse.row, layout.job) {
        if state.agents.dock_tab == AgentOpsTab::Scratchpad {
            scroll_buffer(state.notes_buffer_mut(), delta);
        } else {
            let text_area = job_output_text_area(layout.job);
            let text_width = text_area.width as usize;
            let lines =
                agent_ops_view::current_lines_for_width_with_swarm(state, Some(swarm), text_width);
            let height = text_area.height as usize;
            let max_scroll = lines.len().saturating_sub(height);
            let mut scroll = state.agents.ops_scroll;
            bump_scroll(&mut scroll, delta);
            state.agents.ops_scroll = scroll.min(max_scroll);
        }
        return true;
    }
    false
}

fn handle_scroll_event(
    swarm: &SwarmRuntime,
    mouse: MouseEvent,
    screen: Rect,
    state: &mut AppState,
    fuzzy_runtime: &mut FuzzySearchRuntime,
    theme: &Theme,
) -> bool {
    let delta = scroll_delta(&mouse);
    if state.command_line.is_some() || state.prompt.is_some() {
        return true;
    }
    if state.fuzzy_search.in_tree {
        let tree = layout::split_for_state(screen, state).tree;
        let rows = file_tree_view::search_rows(tree);
        let list = Rect::new(tree.x, rows.y, tree.width, rows.height);
        if point_in_rect(mouse.column, mouse.row, list) {
            let search = &mut state.fuzzy_search;
            scroll_tree_rows(
                &mut search.scroll_offset,
                &mut search.selected,
                search.file_results.len(),
                rows.height,
                pane_scroll_delta(&mouse, rows.height),
            );
        }
        return true;
    }
    if state.fuzzy_search.open {
        scroll_fuzzy_search_popup(&mouse, screen, state, fuzzy_runtime, delta);
        return true;
    }
    // Match the draw order. A wheel outside the modal must not move a pane beneath it.
    if state.agents.show_multiway_popup {
        if point_in_rect(
            mouse.column,
            mouse.row,
            multiway_popup::preferred_size(screen),
        ) {
            let scroll = &mut state.agents.multiway_popup_scroll;
            *scroll = scroll.saturating_add_signed(delta as i16);
        }
        return true;
    }
    if state.show_substrate_overlay {
        let area = substrate_overlay::preferred_size(screen, state.substrate_overlay_tab);
        let max_scroll = state.substrate_overlay_last_max_scroll;
        scroll_clamped_in_rect(
            &mouse,
            area,
            delta,
            &mut state.substrate_overlay_scroll,
            max_scroll,
        );
        return true;
    }
    if state.definition_popup.is_some() {
        let area = dynamic_popup_rect(
            screen,
            crate::widgets::definition_popup::preferred_size(screen),
        );
        let viewport = popup_text_area(area).height as usize;
        if let Some(view) = state.definition_popup.as_mut() {
            let max_scroll = view.lines.len().saturating_sub(viewport);
            scroll_clamped_in_rect(&mouse, area, delta, &mut view.scroll, max_scroll);
        }
        return true;
    }
    if state.agents.artifacts_popup_open {
        scroll_artifacts_popup(&mouse, screen, swarm, state, delta, theme);
        return true;
    }
    if state.agents.global_archive_open {
        let area = dynamic_popup_rect(screen, artifacts_history_popup::preferred_size(screen));
        let (max_scroll, _) = global_archive_scroll_metrics(state, screen, theme);
        scroll_clamped_in_rect(
            &mouse,
            area,
            delta,
            &mut state.agents.global_archive_scroll,
            max_scroll,
        );
        return true;
    }
    if state.show_help {
        let area = dynamic_popup_rect(screen, help_overlay::preferred_size(screen));
        let max_scroll = help_popup_max_scroll(screen, theme);
        scroll_clamped_in_rect(&mouse, area, delta, &mut state.help_scroll, max_scroll);
        return true;
    }
    scroll_main_layout_panes(&mouse, screen, swarm, state, delta, theme)
}

pub(super) const SCROLL_LINES: usize = 3;

pub(super) const SCROLL_LINES_FAST: usize = 10;

pub(super) fn handle_fuzzy_search_mouse_down(
    mouse: MouseEvent,
    screen: ratatui::layout::Rect,
    state: &mut AppState,
    runtime: &mut FuzzySearchRuntime,
) -> bool {
    use ratatui::layout::{Constraint, Direction, Layout, Rect};

    let area = dynamic_popup_rect(screen, fuzzy_popup_size(screen, state));
    // Modal: ignore clicks outside the popup (and prevent underlying panes from receiving them).
    if !point_in_rect(mouse.column, mouse.row, area) {
        return true;
    }

    let list_height = area
        .height
        .saturating_sub(6) // outer(2) + header/footer(2) + results block(2)
        .max(1) as usize;

    let inner = Rect {
        x: area.x.saturating_add(1),
        y: area.y.saturating_add(1),
        width: area.width.saturating_sub(2),
        height: area.height.saturating_sub(2),
    };
    let body = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(1),
        ])
        .split(inner)[1];
    let halves = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(body);

    // RESULTS block has its own border.
    let results_inner = Rect {
        x: halves[0].x.saturating_add(1),
        y: halves[0].y.saturating_add(1),
        width: halves[0].width.saturating_sub(2),
        height: halves[0].height.saturating_sub(2),
    };
    if point_in_rect(mouse.column, mouse.row, results_inner) {
        let idx_in_view = mouse.row.saturating_sub(results_inner.y) as usize;
        let target = state.fuzzy_search.scroll_offset.saturating_add(idx_in_view);
        let len = fuzzy_results_len(state);
        if len > 0 && target < len {
            state.fuzzy_search.selected = target;
            adjust_fuzzy_scroll(state, list_height);
            runtime.request_preview_for_selection(state);
        }
    }

    true
}

pub(super) fn maybe_open_artifacts_popup_url_on_click(
    swarm: &SwarmRuntime,
    mouse: MouseEvent,
    screen: ratatui::layout::Rect,
    state: &mut AppState,
    input_state: &InputState,
    theme: &Theme,
) {
    if !state.agents.artifacts_popup_open {
        return;
    }
    let Some(anchor) = input_state.mouse_select_anchor else {
        return;
    };
    if !matches!(
        anchor.target,
        MouseSelectTarget::Ui(UiSelectionPane::ArtifactsPopup)
    ) {
        return;
    }

    let Some(selection) = state.ui_selection else {
        return;
    };
    if selection.pane != UiSelectionPane::ArtifactsPopup {
        return;
    }
    if selection.start_line != selection.end_line || selection.start_col != selection.end_col {
        // Drag selection: never open.
        return;
    }
    if selection.start_line != anchor.line || selection.start_col != anchor.col {
        return;
    }

    let Some((line_idx, col, lines)) =
        map_artifacts_popup_mouse_with_swarm(swarm, mouse, screen, state, theme, false)
    else {
        return;
    };
    if line_idx != anchor.line || col != anchor.col {
        return;
    }

    let Some(url) = http_url_at_line_col(&lines, line_idx, col) else {
        return;
    };
    match open_url_in_browser(&url) {
        Ok(()) => {
            state.status = Some(format!("Opened {url}"));
        }
        Err(err) => {
            state.status = Some(format!("Open URL failed: {err}"));
        }
    }
}

pub(super) fn open_url_in_browser(url: &str) -> Result<(), String> {
    let url = url.trim();
    if url.is_empty() {
        return Err("empty url".into());
    }
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err("url must start with http:// or https://".into());
    }

    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(url)
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    #[cfg(target_os = "linux")]
    {
        std::process::Command::new("xdg-open")
            .arg(url)
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("cmd")
            .args(["/C", "start", "", url])
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = url;
        Err("unsupported platform".into())
    }
}

pub(super) fn http_url_at_line_col(
    lines: &[String],
    line_idx: usize,
    col: usize,
) -> Option<String> {
    let line = lines.get(line_idx)?.as_str();
    let (start, end) = token_bounds_at_col(line, col)?;
    let token = slice_by_char(line, start, end);
    if let Some(url) = normalize_http_url(&token) {
        return Some(url);
    }

    // Best-effort: if a long URL was wrapped mid-token, stitch contiguous chunks from adjacent
    // lines (where the token touches the line boundary) and then re-scan.
    let mut blob = token;
    let mut start_line = line_idx;
    let mut end_line = line_idx;
    let mut token_start = start;
    let mut token_end = end;

    for _ in 0..8 {
        if start_line == 0 {
            break;
        }
        let current = lines.get(start_line)?.as_str();
        let first_nonspace = current.chars().take_while(|ch| ch.is_whitespace()).count();
        if token_start > first_nonspace {
            break;
        }
        let prev = lines.get(start_line.saturating_sub(1))?.as_str();
        let (prev_token, prev_start, prev_end) = last_token(prev)?;
        let prev_trim_len = prev
            .trim_end_matches(|ch: char| ch.is_whitespace())
            .chars()
            .count();
        if prev_end != prev_trim_len {
            break;
        }
        if !looks_like_url_token(prev_token.as_str()) {
            break;
        }
        blob = format!("{prev_token}{blob}");
        start_line = start_line.saturating_sub(1);
        token_start = prev_start;
    }

    for _ in 0..8 {
        let current = lines.get(end_line)?.as_str();
        let trim_len = current
            .trim_end_matches(|ch: char| ch.is_whitespace())
            .chars()
            .count();
        if token_end < trim_len {
            break;
        }
        let next_line = end_line.saturating_add(1);
        if next_line >= lines.len() {
            break;
        }
        let next = lines.get(next_line)?.as_str();
        let (next_token, _next_start, next_end) = first_token(next)?;
        if !looks_like_url_token(next_token.as_str()) {
            break;
        }
        blob = format!("{blob}{next_token}");
        end_line = next_line;
        token_end = next_end;
    }

    normalize_http_url(&blob)
}

pub(super) fn token_bounds_at_col(line: &str, col: usize) -> Option<(usize, usize)> {
    let chars = line.chars().collect::<Vec<_>>();
    if chars.is_empty() {
        return None;
    }
    let mut pos = col.min(chars.len());
    if pos == chars.len() && pos > 0 {
        pos = pos.saturating_sub(1);
    }
    while pos > 0 && chars[pos].is_whitespace() {
        pos = pos.saturating_sub(1);
    }
    if chars[pos].is_whitespace() {
        return None;
    }
    let mut start = pos;
    while start > 0 && !chars[start - 1].is_whitespace() {
        start = start.saturating_sub(1);
    }
    let mut end = pos.saturating_add(1);
    while end < chars.len() && !chars[end].is_whitespace() {
        end = end.saturating_add(1);
    }
    Some((start, end))
}

pub(super) fn first_token(line: &str) -> Option<(String, usize, usize)> {
    let len = line.chars().count();
    if len == 0 {
        return None;
    }
    let start = line.chars().take_while(|ch| ch.is_whitespace()).count();
    if start >= len {
        return None;
    }
    let mut end = start;
    for (idx, ch) in line.chars().enumerate().skip(start) {
        if ch.is_whitespace() {
            break;
        }
        end = idx.saturating_add(1);
    }
    let token = slice_by_char(line, start, end);
    Some((token, start, end))
}

pub(super) fn last_token(line: &str) -> Option<(String, usize, usize)> {
    let trimmed = line.trim_end_matches(|ch: char| ch.is_whitespace());
    let len = trimmed.chars().count();
    if len == 0 {
        return None;
    }
    let end = len;
    let mut start = end.saturating_sub(1);
    let chars = trimmed.chars().collect::<Vec<_>>();
    while start > 0 && !chars[start - 1].is_whitespace() {
        start = start.saturating_sub(1);
    }
    let token = slice_by_char(trimmed, start, end);
    Some((token, start, end))
}

pub(super) fn looks_like_url_token(token: &str) -> bool {
    let token = token.trim_matches(|ch: char| matches!(ch, '`' | '<' | '>' | '"' | '\''));
    if token.is_empty() {
        return false;
    }
    token.chars().all(|ch| {
        ch.is_ascii_alphanumeric()
            || matches!(
                ch,
                ':' | '/'
                    | '?'
                    | '#'
                    | '['
                    | ']'
                    | '@'
                    | '!'
                    | '$'
                    | '&'
                    | '\''
                    | '('
                    | ')'
                    | '*'
                    | '+'
                    | ','
                    | ';'
                    | '='
                    | '.'
                    | '_'
                    | '-'
                    | '~'
                    | '%'
            )
    })
}

pub(super) fn normalize_http_url(text: &str) -> Option<String> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let https = text.find("https://");
    let http = text.find("http://");
    let start = match (https, http) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }?;
    let mut url = &text[start..];
    url = url.trim_matches(|ch: char| matches!(ch, '`' | '<' | '>' | '"' | '\''));
    url = url.trim_end_matches(['.', ',', ';', ':', ')', ']', '}']);
    if url.starts_with("http://") || url.starts_with("https://") {
        Some(url.to_string())
    } else {
        None
    }
}

// Start a terminal text selection if the click landed on a selectable terminal
// grid (modal popup wins over an inline terminal behind it). Mirrors the other
// pane down-handlers: reset any prior selection, seed a collapsed UiSelection +
// drag anchor on the terminal pane, and autocopy (a no-op until the drag makes
// the selection non-empty). Returns false when the point is over no terminal.
fn try_start_terminal_selection(
    state: &mut AppState,
    input_state: &mut InputState,
    clipboard: &mut Option<Clipboard>,
    mouse: MouseEvent,
) -> bool {
    let Some((pane, line_idx, col, lines)) =
        terminal_mouse_down_hit(state, mouse.column, mouse.row)
    else {
        return false;
    };
    reset_ui_selection(state, input_state);
    // Focus the chat pane for the inline terminal so a follow-up keystroke goes
    // to the shell; the popup is a modal overlay and owns focus already.
    if pane == UiSelectionPane::Terminal {
        state.focus = PaneId::Notes;
    }
    state.ui_selection = Some(UiSelection {
        pane,
        start_line: line_idx,
        start_col: col,
        end_line: line_idx,
        end_col: col,
    });
    input_state.mouse_select_anchor = Some(MouseSelectAnchor {
        target: MouseSelectTarget::Ui(pane),
        line: line_idx,
        col,
    });
    update_ui_selection_text(state, pane, &lines, clipboard, input_state);
    true
}

pub(super) fn handle_mouse_down_with_swarm(
    swarm: &SwarmRuntime,
    mouse: MouseEvent,
    screen: ratatui::layout::Rect,
    syntax: &mut SyntaxRuntime,
    state: &mut AppState,
    input_state: &mut InputState,
    clipboard: &mut Option<Clipboard>,
    theme: &Theme,
) -> bool {
    if state.command_line.is_some() || state.prompt.is_some() {
        return true;
    }
    // Modal terminal popup: a click on its grid starts a text selection; any
    // other click while it's open is absorbed so it can't reach the layout
    // behind (the runner handles the outside-click close before dispatching).
    if state.terminal_popup.visible {
        try_start_terminal_selection(state, input_state, clipboard, mouse);
        return true;
    }
    if state.agents.show_multiway_popup || state.show_substrate_overlay {
        input_state.mouse_select_anchor = None;
        return true;
    }
    if state.definition_popup.is_some() {
        // Modal: a click outside closes the goto-definition popup; clicks
        // inside are absorbed so they don't fall through to the editor.
        let area = dynamic_popup_rect(
            screen,
            crate::widgets::definition_popup::preferred_size(screen),
        );
        if !point_in_rect(mouse.column, mouse.row, area) {
            state.definition_popup = None;
        }
        return true;
    }
    if state.agents.artifacts_popup_open {
        // Check if the click is inside the popup's chat input box first.
        let popup_area = dynamic_popup_rect(screen, artifacts_popup::preferred_size(screen));
        if let Some(cursor_char_idx) = artifacts_popup::map_chat_input_point_to_cursor(
            state,
            swarm,
            popup_area,
            mouse.column,
            mouse.row,
            false,
        ) {
            reset_ui_selection(state, input_state);
            let total_chars = state.agents.artifacts_popup_chat_input.chars().count();
            let new_cursor = cursor_char_idx.min(total_chars);
            if mouse.modifiers.contains(KeyModifiers::SHIFT) {
                if state.agents.artifacts_popup_chat_selection_anchor.is_none() {
                    state.agents.artifacts_popup_chat_selection_anchor =
                        Some(state.agents.artifacts_popup_chat_cursor.min(total_chars));
                }
            } else {
                state.agents.artifacts_popup_chat_selection_anchor = Some(new_cursor);
            }
            state.agents.artifacts_popup_chat_cursor = new_cursor;
            input_state.mouse_select_anchor = Some(MouseSelectAnchor {
                target: MouseSelectTarget::PopupChatInput,
                line: 0,
                col: 0,
            });
            copy_popup_chat_input_selection(state, clipboard);
        } else if let Some((line_idx, col, lines)) =
            map_artifacts_popup_mouse_with_swarm(swarm, mouse, screen, state, theme, false)
        {
            reset_ui_selection(state, input_state);
            state.ui_selection = Some(UiSelection {
                pane: UiSelectionPane::ArtifactsPopup,
                start_line: line_idx,
                start_col: col,
                end_line: line_idx,
                end_col: col,
            });
            input_state.mouse_select_anchor = Some(MouseSelectAnchor {
                target: MouseSelectTarget::Ui(UiSelectionPane::ArtifactsPopup),
                line: line_idx,
                col,
            });
            update_ui_selection_text(
                state,
                UiSelectionPane::ArtifactsPopup,
                &lines,
                clipboard,
                input_state,
            );
        } else if !point_in_rect(mouse.column, mouse.row, popup_area) {
            reset_ui_selection(state, input_state);
            state.agents.artifacts_popup_reply_idx = None;
            state.agents.artifacts_popup_open = false;
            state.agents.artifacts_popup_scroll = 0;
            state.agents.global_archive_opened_entry = None;
        }
        return true;
    }
    if state.agents.global_archive_open {
        if let Some((line_idx, col, lines)) =
            map_artifacts_history_popup_mouse(mouse, screen, state, theme, false)
        {
            if let Some(entry_idx) = artifacts_history_popup::entry_index_for_line(state, line_idx)
            {
                // Click on already-selected entry opens it.
                if state.agents.global_archive_selected == entry_idx {
                    load_selected_global_archive_entry(state);
                    return true;
                }
                state.agents.global_archive_selected = entry_idx;
            }
            reset_ui_selection(state, input_state);
            state.ui_selection = Some(UiSelection {
                pane: UiSelectionPane::ArtifactsHistoryPopup,
                start_line: line_idx,
                start_col: col,
                end_line: line_idx,
                end_col: col,
            });
            input_state.mouse_select_anchor = Some(MouseSelectAnchor {
                target: MouseSelectTarget::Ui(UiSelectionPane::ArtifactsHistoryPopup),
                line: line_idx,
                col,
            });
            update_ui_selection_text(
                state,
                UiSelectionPane::ArtifactsHistoryPopup,
                &lines,
                clipboard,
                input_state,
            );
        }
        // Swallow clicks outside — don't close the RAG popup.
        return true;
    }
    if state.show_help {
        if let Some((line_idx, col, lines)) =
            map_help_popup_mouse(mouse, screen, state, theme, false)
        {
            reset_ui_selection(state, input_state);
            state.ui_selection = Some(UiSelection {
                pane: UiSelectionPane::HelpPopup,
                start_line: line_idx,
                start_col: col,
                end_line: line_idx,
                end_col: col,
            });
            input_state.mouse_select_anchor = Some(MouseSelectAnchor {
                target: MouseSelectTarget::Ui(UiSelectionPane::HelpPopup),
                line: line_idx,
                col,
            });
            update_ui_selection_text(
                state,
                UiSelectionPane::HelpPopup,
                &lines,
                clipboard,
                input_state,
            );
        }
        return true;
    }
    reset_ui_selection(state, input_state);
    let layout = layout::split_for_state(screen, state);
    let point = (mouse.column, mouse.row).into();
    if let Some(tab) = crate::widgets::station_tabs::tab_at(layout.center_tabs, point) {
        state.select_station_center(tab);
        input_state.mouse_select_anchor = None;
        return true;
    }
    if layout.tree.contains(point) {
        if mouse.column + 1 == layout.tree.right() {
            input_state.mouse_select_anchor = None;
            return true;
        }
        let station = state.station_chat_center();
        state.focus_file_tree();
        let inner = file_tree_view::rows_area(layout.tree, state);
        if state.file_tree.prompt.is_none() && inner.contains(point) {
            let index = state.file_tree.scroll_offset + usize::from(mouse.row - inner.y);
            if index < state.file_tree.rows.len() {
                state.file_tree.selected = index;
                if station {
                    let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
                    handle_file_tree_key(&enter, state, syntax, layout.tree);
                }
            }
        }
        input_state.mouse_select_anchor = None;
        return true;
    }
    if layout.editor.contains(point) {
        // The right border carries the scroll indicator, outside the text.
        if mouse.column + 1 == layout.editor.right() {
            input_state.mouse_select_anchor = None;
            return true;
        }
        set_buffer_cursor_from_mouse(
            state,
            PaneId::Editor,
            mouse,
            layout.editor,
            state.settings.editor.tab_width as usize,
            false,
        );
        if state.mode == Mode::Visual {
            state.mode = Mode::Normal;
        }
        state.editor_buffer_mut().clear_selection();
        input_state.mouse_select_anchor = Some(MouseSelectAnchor {
            target: MouseSelectTarget::Buffer(PaneId::Editor),
            line: state.editor_buffer().cursor.line,
            col: state.editor_buffer().cursor.col,
        });
        return true;
    }
    // Chat-pane title tabs: clicking " AGENT CHAT " or " TERMINAL "
    // on the top border row swaps the chat-pane surface between the
    // chat console and the inline T6 PTY pane via Action::Toggle
    // TerminalPane. The Ctrl+Shift+T popup stays its own keybinding
    // and is NOT triggered here — see `popup_keys.rs`. No-op when the
    // click already matches the active surface.
    if !state.station_chat_center() && mouse.row == layout.notes.y && layout.notes.contains(point) {
        let col_in_rect = mouse.column.saturating_sub(layout.notes.x);
        if let Some(tab) = agent_console_view::chat_tab_at_column(col_in_rect) {
            reset_ui_selection(state, input_state);
            state.focus = PaneId::Notes;
            input_state.mouse_select_anchor = None;
            let need_toggle = match tab {
                agent_console_view::ChatPaneTab::AgentChat => state.terminal_pane_active,
                agent_console_view::ChatPaneTab::Terminal => !state.terminal_pane_active,
            };
            if need_toggle {
                apply_action(state, Action::ToggleTerminalPane);
            }
            return true;
        }
    }
    if state.multipane.is_none() && layout.notes.contains(point) {
        let area = layout.notes;
        let (x, y) = (mouse.column, mouse.row);
        if let Some(choice) = agent_console_view::workspace_choice_hit(area, state, x, y) {
            input_state.mouse_select_anchor = None;
            state.focus = PaneId::Notes;
            input_state.access_choice = Some(choice);
            return true;
        }
        // A click on the access prompt must not select an underlying
        // recipient or change which task receives the pending draft.
        if matches!(
            state.workspace_access,
            nit_core::state::WorkspaceAccess::Pending { .. }
                | nit_core::state::WorkspaceAccess::ConfirmAuto { .. }
        ) {
            return true;
        }
        if let Some(hit) = agent_console_view::task_picker::station_hit(area, state, x, y) {
            input_state.mouse_select_anchor = None;
            state.focus = PaneId::Notes;
            if let agent_console_view::task_picker::Hit::Task(index) = hit {
                super::choose_followup_task(state, swarm, index);
            }
            return true;
        }
        if state.focus == PaneId::Notes {
            if let Some(menu) = crate::composer::menu(state, None, Some(swarm)) {
                if let Some(hit) =
                    agent_console_view::mentions::station_hit(area, state, &menu, x, y)
                {
                    input_state.mouse_select_anchor = None;
                    if let agent_console_view::mentions::Hit::Item(index) = hit {
                        crate::composer::accept(state, swarm, &menu, index);
                    }
                    return true;
                }
            }
        }
        if agent_console_view::auto_toggle_hit(area, state, x, y) {
            input_state.mouse_select_anchor = None;
            state.focus = PaneId::Notes;
            super::chat_input::workspace_access::toggle(state, swarm);
            return true;
        }
    }
    if agent_console_view::select_agent_button_at(
        state,
        swarm,
        layout.notes,
        mouse.column,
        mouse.row,
    ) {
        input_state.mouse_select_anchor = None;
        choose_chat_recipient(state);
        return true;
    }
    if let Some(cursor_char_idx) = agent_console_view::map_chat_input_point_to_cursor(
        layout.notes,
        state,
        mouse.column,
        mouse.row,
        false,
    ) {
        reset_ui_selection(state, input_state);
        state.focus = PaneId::Notes;
        state.mode = Mode::Normal;
        if let Some(target) = state.agents.swarm_draft_target.as_mut() {
            target.task_choices.clear();
        }
        let total_chars = state.agents.chat_input.chars().count();
        let new_cursor = cursor_char_idx.min(total_chars);
        if mouse.modifiers.contains(KeyModifiers::SHIFT) {
            if state.agents.chat_input_selection_anchor.is_none() {
                state.agents.chat_input_selection_anchor =
                    Some(state.agents.chat_input_cursor.min(total_chars));
            }
        } else {
            state.agents.chat_input_selection_anchor = Some(new_cursor);
        }
        state.agents.chat_input_cursor = new_cursor;
        input_state.mouse_select_anchor = Some(MouseSelectAnchor {
            target: MouseSelectTarget::ChatInput,
            line: 0,
            col: 0,
        });
        copy_chat_input_selection(state, clipboard);
        return true;
    }
    // Inline agent-chat terminal: select its grid before falling into the
    // chat-console hit-test (the terminal renders in the same notes pane when
    // its tab is active, so the console mapper returns None there anyway).
    if try_start_terminal_selection(state, input_state, clipboard, mouse) {
        return true;
    }
    if state.station_chat_center() && point_in_rect(mouse.column, mouse.row, layout.notes) {
        if let Some(action) = agent_console_view::console_action_at(state, mouse.column, mouse.row)
        {
            let handled = match action {
                nit_core::state::ConsoleAction::Artifact(idx) => {
                    super::popup_keys::open_station_reply_artifact(state, idx)
                }
                nit_core::state::ConsoleAction::UpdatePage(page) => {
                    agent_console_view::page_updates(state, Some(page));
                    true
                }
                nit_core::state::ConsoleAction::TeamUpdates(first) => {
                    agent_console_view::toggle_updates(state, first);
                    true
                }
            };
            if handled {
                state.focus = PaneId::Notes;
                input_state.mouse_select_anchor = None;
                return true;
            }
        }
    }
    if let Some((line_idx, col, lines)) =
        map_agent_console_mouse_with_swarm(swarm, mouse, screen, state, false)
    {
        state.focus = PaneId::Notes;
        state.mode = Mode::Normal;
        state.agents.chat_input_selection_anchor = None;
        if let Some(text_area) = agent_console_view::thread_text_area(layout.notes, state) {
            if !state.station_chat_center()
                && maybe_open_artifact_popup_from_console_line(
                    state,
                    Some(swarm),
                    text_area.width as usize,
                    line_idx,
                )
            {
                input_state.mouse_select_anchor = None;
                return true;
            }
        }
        state.ui_selection = Some(UiSelection {
            pane: UiSelectionPane::AgentConsole,
            start_line: line_idx,
            start_col: col,
            end_line: line_idx,
            end_col: col,
        });
        input_state.mouse_select_anchor = Some(MouseSelectAnchor {
            target: MouseSelectTarget::Ui(UiSelectionPane::AgentConsole),
            line: line_idx,
            col,
        });
        update_ui_selection_text(
            state,
            UiSelectionPane::AgentConsole,
            &lines,
            clipboard,
            input_state,
        );
        return true;
    }
    if point_in_rect(mouse.column, mouse.row, layout.notes) {
        reset_ui_selection(state, input_state);
        state.focus = PaneId::Notes;
        state.mode = Mode::Normal;
        state.agents.chat_input_selection_anchor = None;
        input_state.mouse_select_anchor = None;
        return true;
    }
    let agent_ops_tabs_area = agent_ops_tab_bar_area(layout.job);
    if point_in_rect(mouse.column, mouse.row, agent_ops_tabs_area) {
        reset_ui_selection(state, input_state);
        state.focus = PaneId::JobOutput;
        let rel_col = mouse.column.saturating_sub(agent_ops_tabs_area.x) as usize;
        if let Some(tab) = agent_ops_view::tab_at_column(
            rel_col,
            agent_ops_tabs_area.width as usize,
            state.agents.dock_tab,
        ) {
            if state.agents.dock_tab != tab {
                state.agents.dock_tab = tab;
                state.agents.roster_tree_selected = None;
                state.agents.ops_scroll = 0;
            }
            state.mode = if state.agents.dock_tab == AgentOpsTab::Scratchpad {
                Mode::Insert
            } else {
                Mode::Normal
            };
            state.agents.note_event();
        }
        input_state.mouse_select_anchor = None;
        return true;
    }
    let scratchpad_area = agent_ops_scratchpad_editor_area(layout.job);
    if point_in_rect(mouse.column, mouse.row, scratchpad_area)
        && state.agents.dock_tab == AgentOpsTab::Scratchpad
    {
        set_buffer_cursor_from_mouse(
            state,
            PaneId::JobOutput,
            mouse,
            scratchpad_area,
            state.settings.editor.tab_width as usize,
            false,
        );
        if state.mode == Mode::Visual {
            state.mode = Mode::Normal;
        }
        state.notes_buffer_mut().clear_selection();
        input_state.mouse_select_anchor = Some(MouseSelectAnchor {
            target: MouseSelectTarget::Buffer(PaneId::JobOutput),
            line: state.notes_buffer().cursor.line,
            col: state.notes_buffer().cursor.col,
        });
        return true;
    }
    if point_in_rect(mouse.column, mouse.row, layout.job)
        && state.agents.dock_tab == AgentOpsTab::Scratchpad
    {
        state.focus = PaneId::JobOutput;
        state.mode = Mode::Insert;
        input_state.mouse_select_anchor = None;
        return true;
    }
    {
        let layout = layout::split_for_state(screen, state);
        let point = (mouse.column, mouse.row).into();
        if layout.changes.contains(point) {
            state.focus = PaneId::Changes;
            state.mode = Mode::Normal;
            use crate::widgets::change_review_view::interaction;
            use crate::widgets::change_review_view::{file_hit, hunk_hit};
            if let Some(jump) = hunk_hit(&state.change_review, layout.changes, point)
                .map(ReviewJump::Hunk)
                .or_else(|| {
                    file_hit(&state.change_review, layout.changes, point).map(ReviewJump::File)
                })
            {
                jump_review(state, layout.changes, jump);
                input_state.mouse_select_anchor = None;
                return true;
            }
            if interaction::follow_hit(&state.change_review, layout.changes, point) {
                change_followup::draft(state, swarm, None);
                return true;
            }
            if let Some((line, col)) =
                interaction::position(&state.change_review, layout.changes, point, false)
            {
                state.ui_selection = Some(UiSelection {
                    pane: UiSelectionPane::ChangesPatch,
                    start_line: line,
                    start_col: col,
                    end_line: line,
                    end_col: col,
                });
                input_state.mouse_select_anchor = Some(MouseSelectAnchor {
                    target: MouseSelectTarget::Ui(UiSelectionPane::ChangesPatch),
                    line,
                    col,
                });
                input_state.last_ui_selection = None;
                return true;
            }
            state.ui_selection = None;
            input_state.mouse_select_anchor = None;
            crate::widgets::change_review_view::mouse_select(
                &mut state.change_review,
                layout.changes,
                point,
            );
            return true;
        }
        if gate_monitor_view::verification::click(state, layout.gate, point)
            || gate_monitor_view::skills::click(state, layout.gate, point)
        {
            input_state.mouse_select_anchor = None;
            return true;
        }
        if mouse.row == layout.gate.bottom().saturating_sub(1) && layout.gate.contains(point) {
            let col = mouse.column - layout.gate.x;
            if let Some(action) = gate_monitor_view::footer_hit(col, layout.gate.width, state) {
                state.focus = PaneId::GateMonitor;
                apply_action(state, action);
                return true;
            }
        }
    }
    if let Some((line_idx, col, lines)) = map_gate_monitor_mouse(mouse, screen, state, theme, false)
    {
        state.focus = PaneId::GateMonitor;
        state.ui_selection = Some(UiSelection {
            pane: UiSelectionPane::GateMonitor,
            start_line: line_idx,
            start_col: col,
            end_line: line_idx,
            end_col: col,
        });
        input_state.mouse_select_anchor = Some(MouseSelectAnchor {
            target: MouseSelectTarget::Ui(UiSelectionPane::GateMonitor),
            line: line_idx,
            col,
        });
        update_ui_selection_text(
            state,
            UiSelectionPane::GateMonitor,
            &lines,
            clipboard,
            input_state,
        );
        return true;
    }
    if let Some((line_idx, col, text_width, lines)) =
        map_job_output_mouse_with_swarm(swarm, mouse, screen, state, false)
    {
        state.focus = PaneId::JobOutput;
        apply_agent_ops_click_selection(state, line_idx, col, text_width, &lines);
        if state.focus == PaneId::Notes {
            reset_ui_selection(state, input_state);
            return true;
        }
        if state.agents.dock_tab == AgentOpsTab::Scratchpad {
            state.mode = Mode::Insert;
        }
        state.ui_selection = Some(UiSelection {
            pane: UiSelectionPane::JobOutput,
            start_line: line_idx,
            start_col: col,
            end_line: line_idx,
            end_col: col,
        });
        input_state.mouse_select_anchor = Some(MouseSelectAnchor {
            target: MouseSelectTarget::Ui(UiSelectionPane::JobOutput),
            line: line_idx,
            col,
        });
        update_ui_selection_text(
            state,
            UiSelectionPane::JobOutput,
            &lines,
            clipboard,
            input_state,
        );
        return true;
    }
    false
}

pub(super) fn apply_agent_ops_click_selection(
    state: &mut AppState,
    line_idx: usize,
    col: usize,
    text_width: usize,
    lines: &[String],
) {
    let offset = match state.agents.dock_tab {
        AgentOpsTab::Roster => agent_ops_view::roster_body_offset(state),
        _ => 2,
    };
    if state.agents.dock_tab == AgentOpsTab::Roster
        && line_idx == agent_ops_view::roster_swarm_template_line_idx(state)
    {
        if let Some(template) = agent_ops_view::RosterChoice::Template.hit(state, col, text_width) {
            state.agents.swarm_default_template = template.to_string();
            state.agents.roster_tree_selected = None;
        }
        return;
    }
    if state.agents.dock_tab == AgentOpsTab::Roster
        && line_idx == agent_ops_view::roster_swarm_mission_line_idx(state)
    {
        if let Some(mission) = agent_ops_view::RosterChoice::Mission.hit(state, col, text_width) {
            state.agents.swarm_default_mission = mission.to_string();
            state.agents.roster_tree_selected = None;
        }
        return;
    }
    // Phase 9 multiway rows. The `*_line_idx` accessors return `Some` only when
    // `multiway_enabled`, so the flag-off roster never matches here (byte-identical).
    if state.agents.dock_tab == AgentOpsTab::Roster
        && Some(line_idx) == agent_ops_view::roster_multiway_mood_line_idx(state)
    {
        if let Some(mood) = agent_ops_view::roster_multiway_mood_hit(col) {
            state.agents.multiway_default_mood = mood;
            state.agents.roster_tree_selected = None;
        }
        return;
    }
    if state.agents.dock_tab == AgentOpsTab::Roster
        && Some(line_idx) == agent_ops_view::roster_multiway_mode_line_idx(state)
    {
        if let Some(on) = agent_ops_view::roster_multiway_mode_hit(col) {
            state.agents.multiway_default_mode_on = on;
            state.agents.roster_tree_selected = None;
        }
        return;
    }
    if state.agents.dock_tab == AgentOpsTab::Roster
        && Some(line_idx) == agent_ops_view::roster_multiway_buttons_line_idx(state)
    {
        if let Some(button) = agent_ops_view::roster_multiway_button_hit(col) {
            match button {
                agent_ops_view::RosterMultiwayButton::LiveView => {
                    state.agents.show_multiway_popup = !state.agents.show_multiway_popup;
                }
                agent_ops_view::RosterMultiwayButton::Graph => {
                    state.agents.pending_multiway_graph = true;
                }
            }
        }
        return;
    }
    if line_idx < offset {
        return;
    }
    let data_line = line_idx.saturating_sub(offset);
    match state.agents.dock_tab {
        AgentOpsTab::Roster => {
            let Some(meta) = agent_ops_view::roster_meta_for_body_line(state, data_line) else {
                return;
            };
            if let agent_ops_view::RosterBodyNode::Backend { backend } = meta.node {
                select_roster_backend(state, backend);
                let _ = toggle_roster_backend_expanded(state, backend);
                return;
            }
            let Some(agent_idx) = meta.agent_idx else {
                return;
            };
            // Clicking the roster priority checkbox should NOT change selection or expand/collapse.
            if matches!(meta.node, agent_ops_view::RosterBodyNode::Agent) {
                if let Some(agent) = state.agents.agents.get(agent_idx) {
                    let checkbox_hit = agent.supports_swarm_priority()
                        && !is_any_clone_agent_id(&agent.id)
                        && (1..5).contains(&col);
                    if checkbox_hit {
                        if !state.agents.swarm_priority_agent_ids.remove(&agent.id) {
                            state
                                .agents
                                .swarm_priority_agent_ids
                                .insert(agent.id.clone());
                        }
                        return;
                    }
                }
            }

            let was_selected = agent_idx == state.agents.roster_selected;
            sync_roster_selected_agent(state, agent_idx);
            if matches!(meta.node, agent_ops_view::RosterBodyNode::Agent)
                && confirm_chat_recipient(state)
            {
                return;
            }
            if let Some(agent) = state.agents.agents.get(agent_idx) {
                match meta.node {
                    agent_ops_view::RosterBodyNode::Agent => {
                        if is_any_clone_agent_id(&agent.id) {
                            return;
                        }
                        let model_hit = agent_ops_view::roster_role_cell_hit(col, text_width);
                        if model_hit && !was_selected {
                            state
                                .agents
                                .roster_tree_collapsed_agent_ids
                                .remove(&agent.id);
                        } else if was_selected
                            && model_hit
                            && !state
                                .agents
                                .roster_tree_collapsed_agent_ids
                                .remove(&agent.id)
                        {
                            state
                                .agents
                                .roster_tree_collapsed_agent_ids
                                .insert(agent.id.clone());
                        }
                    }
                    agent_ops_view::RosterBodyNode::Branch { branch } => {
                        let leaf_idx = match branch {
                            nit_core::RosterTreeBranch::Size => {
                                let efforts = state
                                    .agents
                                    .codex_supported_reasoning_efforts
                                    .get(&agent.id)
                                    .map(|v| v.as_slice())
                                    .unwrap_or(&[]);
                                let current = state
                                    .agents
                                    .codex_selected_reasoning_effort
                                    .get(&agent.id)
                                    .or_else(|| {
                                        state.agents.codex_default_reasoning_effort.get(&agent.id)
                                    })
                                    .map(|s| s.as_str());
                                current
                                    .and_then(|effort| efforts.iter().position(|e| e == effort))
                                    .unwrap_or(0)
                                    .min(efforts.len().saturating_sub(1))
                            }
                            nit_core::RosterTreeBranch::Role => {
                                let current = state
                                    .agents
                                    .swarm_role_by_agent_id
                                    .get(&agent.id)
                                    .map(|s| s.trim())
                                    .filter(|s| !s.is_empty());
                                current
                                    .and_then(|role| {
                                        let current = normalize_swarm_role_hint_for_roster(role);
                                        SWARM_ROLE_OPTIONS.iter().position(|candidate| {
                                            current
                                                == normalize_swarm_role_hint_for_roster(candidate)
                                        })
                                    })
                                    .unwrap_or(0)
                                    .min(SWARM_ROLE_OPTIONS.len().saturating_sub(1))
                            }
                        };
                        state.agents.roster_tree_selected =
                            Some(nit_core::RosterTreeSelection { branch, leaf_idx });
                    }
                    agent_ops_view::RosterBodyNode::Leaf { branch, leaf_idx } => {
                        state.agents.roster_tree_selected =
                            Some(nit_core::RosterTreeSelection { branch, leaf_idx });
                        let _ = select_roster_tree_leaf(state);
                    }
                    agent_ops_view::RosterBodyNode::Backend { .. }
                    | agent_ops_view::RosterBodyNode::BackendNotice => (),
                }
            }
        }
        AgentOpsTab::Missions => {
            let Some(mission_idx) = agent_ops_view::mission_index_for_body_line(state, data_line)
            else {
                return;
            };
            state.agents.mission_selected = mission_idx;
            if let Some(mission) = state.agents.missions.get(mission_idx) {
                state.agents.selected_mission = Some(mission.id.clone());
            }
        }
        AgentOpsTab::Alerts => {
            let Some(alert_idx) =
                agent_ops_view::alert_index_for_body_line(state, text_width, data_line)
            else {
                return;
            };
            state.agents.alert_selected = alert_idx;
        }
        AgentOpsTab::Evidence => {
            if let Some(card_idx) = agent_ops_view::artifacts_card_index_for_line(lines, line_idx) {
                state.agents.artifacts_selected = card_idx;
                state.agents.artifacts_popup_open = true;
                state.agents.artifacts_popup_scroll = 0;
            }
        }
        AgentOpsTab::Patch
        | AgentOpsTab::Diagnostics
        | AgentOpsTab::Dag
        | AgentOpsTab::Scratchpad => {}
        AgentOpsTab::Mcp => {}
    }
}

pub(super) fn handle_mouse_drag_with_swarm(
    swarm: &SwarmRuntime,
    mouse: MouseEvent,
    screen: ratatui::layout::Rect,
    state: &mut AppState,
    input_state: &mut InputState,
    clipboard: &mut Option<Clipboard>,
    theme: &Theme,
) -> bool {
    let Some(anchor) = input_state.mouse_select_anchor else {
        return false;
    };
    if !mouse_drag_allowed(state, anchor) {
        input_state.mouse_select_anchor = None;
        return true;
    }
    match anchor.target {
        MouseSelectTarget::Buffer(pane) => {
            let layout = layout::split_for_state(screen, state);
            let (pane_rect, tab_width) = match pane {
                PaneId::Editor => (layout.editor, state.settings.editor.tab_width as usize),
                PaneId::JobOutput if state.agents.dock_tab == AgentOpsTab::Scratchpad => (
                    agent_ops_scratchpad_editor_area(layout.job),
                    state.settings.editor.tab_width as usize,
                ),
                _ => return false,
            };
            state.focus = pane;
            let buffer = match pane {
                PaneId::Editor => state.editor_buffer_mut(),
                PaneId::JobOutput if state.agents.dock_tab == AgentOpsTab::Scratchpad => {
                    state.notes_buffer_mut()
                }
                _ => return false,
            };
            // Drag past the editor's top or bottom edge → bump the
            // buffer viewport BEFORE mapping the click. Without this
            // the `mouse_to_buffer_pos` clamp pins the line to whatever
            // was visible at click time, `ensure_visible` is a no-op
            // (cursor already in view), and selection gets stuck.
            auto_scroll_buffer_for_drag(mouse, pane_rect, buffer);
            let Some((line, col)) = mouse_to_buffer_pos(mouse, pane_rect, buffer, tab_width, true)
            else {
                return false;
            };
            if buffer.selection_range().is_none() {
                buffer.cursor.line = anchor.line;
                buffer.cursor.col = anchor.col;
                buffer.set_selection_anchor();
            }
            buffer.cursor.line = line;
            buffer.cursor.col = col;
            buffer.cursor.desired_col = None;
            buffer.ensure_visible();
            state.mode = Mode::Visual;
            handle_selection_autocopy(state, clipboard, input_state);
            true
        }
        MouseSelectTarget::ChatInput => {
            let layout = layout::split_for_state(screen, state);
            state.focus = PaneId::Notes;
            state.mode = Mode::Normal;
            let Some(cursor_char_idx) = agent_console_view::map_chat_input_point_to_cursor(
                layout.notes,
                state,
                mouse.column,
                mouse.row,
                true,
            ) else {
                return false;
            };
            let total_chars = state.agents.chat_input.chars().count();
            if state.agents.chat_input_selection_anchor.is_none() {
                state.agents.chat_input_selection_anchor =
                    Some(state.agents.chat_input_cursor.min(total_chars));
            }
            state.agents.chat_input_cursor = cursor_char_idx.min(total_chars);
            state.agents.chat_input_scroll = usize::MAX;
            copy_chat_input_selection(state, clipboard);
            true
        }
        MouseSelectTarget::PopupChatInput => {
            let popup_area = dynamic_popup_rect(screen, artifacts_popup::preferred_size(screen));
            let Some(cursor_char_idx) = artifacts_popup::map_chat_input_point_to_cursor(
                state,
                swarm,
                popup_area,
                mouse.column,
                mouse.row,
                true,
            ) else {
                return false;
            };
            let total_chars = state.agents.artifacts_popup_chat_input.chars().count();
            if state.agents.artifacts_popup_chat_selection_anchor.is_none() {
                state.agents.artifacts_popup_chat_selection_anchor =
                    Some(state.agents.artifacts_popup_chat_cursor.min(total_chars));
            }
            state.agents.artifacts_popup_chat_cursor = cursor_char_idx.min(total_chars);
            state.agents.artifacts_popup_chat_scroll = usize::MAX;
            copy_popup_chat_input_selection(state, clipboard);
            true
        }
        MouseSelectTarget::Ui(pane) => {
            let result = match pane {
                UiSelectionPane::JobOutput => {
                    { map_job_output_mouse_with_swarm(swarm, mouse, screen, state, true) }
                        .map(|(line_idx, col, _text_width, lines)| (line_idx, col, lines))
                }
                UiSelectionPane::AgentConsole => {
                    auto_scroll_agent_console_for_drag(mouse, screen, state);
                    map_agent_console_mouse_with_swarm(swarm, mouse, screen, state, true)
                }
                UiSelectionPane::ChangesPatch => {
                    use crate::widgets::change_review_view::interaction;
                    let area = layout::split(screen).changes;
                    let patch = interaction::patch_area(&state.change_review, area);
                    if mouse.row < patch.y || mouse.row >= patch.bottom() {
                        crate::widgets::change_review_view::scroll_patch(
                            &mut state.change_review,
                            area,
                            if mouse.row < patch.y { -1 } else { 1 },
                            false,
                        );
                    }
                    if mouse.column < patch.x || mouse.column >= patch.right() {
                        interaction::horizontal(
                            &mut state.change_review,
                            area,
                            if mouse.column < patch.x { -4 } else { 4 },
                        );
                    }
                    let Some((line, col)) = interaction::position(
                        &state.change_review,
                        area,
                        (mouse.column, mouse.row).into(),
                        true,
                    ) else {
                        return false;
                    };
                    Some((line, col, state.change_review.preview.clone()))
                }
                UiSelectionPane::GateMonitor => {
                    auto_scroll_gate_monitor_for_drag(mouse, screen, state);
                    map_gate_monitor_mouse(mouse, screen, state, theme, true)
                }
                UiSelectionPane::HelpPopup => {
                    map_help_popup_mouse(mouse, screen, state, theme, true)
                }
                UiSelectionPane::ArtifactsHistoryPopup => {
                    map_artifacts_history_popup_mouse(mouse, screen, state, theme, true)
                }
                UiSelectionPane::ArtifactsPopup => {
                    // Drag past the popup's top or bottom edge → bump
                    // scroll so the next hit-test (with clamp = true)
                    // resolves to a freshly-revealed line. Without this
                    // the operator can only select the rectangle that
                    // happened to be visible at click time.
                    auto_scroll_artifacts_popup_for_drag(swarm, mouse, screen, state);
                    map_artifacts_popup_mouse_with_swarm(swarm, mouse, screen, state, theme, true)
                }
                UiSelectionPane::Terminal | UiSelectionPane::TerminalPopup => {
                    terminal_region_for_pane(state, pane).and_then(|region| {
                        map_terminal_region(region, mouse.column, mouse.row, true)
                    })
                }
            };
            let Some((line_idx, col, lines)) = result else {
                return false;
            };
            let adjusted_col = if matches!(pane, UiSelectionPane::AgentConsole) {
                adjust_agent_console_drag_col(&lines, anchor.line, line_idx, col)
            } else {
                col
            };
            state.ui_selection = Some(UiSelection {
                pane,
                start_line: anchor.line,
                start_col: anchor.col,
                end_line: line_idx,
                end_col: adjusted_col,
            });
            update_ui_selection_text(state, pane, &lines, clipboard, input_state);
            true
        }
    }
}
