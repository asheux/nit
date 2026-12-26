#![allow(clippy::too_many_arguments)]

use crossterm::event::MouseEvent;
use nit_core::{AgentOpsTab, AppState, PaneId, CONSOLE_SCROLL_BOTTOM};
use ratatui::layout::Rect;
use ratatui::widgets::{Block, Borders};

use crate::layout;
use crate::swarm::SwarmRuntime;
use crate::theme::Theme;
use crate::widgets::{
    agent_console_view, agent_ops_view, artifacts_history_popup, artifacts_popup,
    gate_monitor_view, help_overlay,
};

use super::*;

pub(super) fn map_agent_console_mouse_with_swarm(
    swarm: &SwarmRuntime,
    mouse: MouseEvent,
    screen: ratatui::layout::Rect,
    state: &AppState,
    clamp: bool,
) -> Option<(usize, usize, Vec<String>)> {
    let layout = layout::split_for_state(screen, state);
    let text_area = agent_console_view::thread_text_area(layout.notes, state)?;
    if !point_in_rect(mouse.column, mouse.row, text_area) && !clamp {
        return None;
    }
    let lines = agent_console_view::thread_lines_for_selection_with_swarm(
        state,
        swarm,
        text_area.width as usize,
    );
    if lines.is_empty() {
        return None;
    }
    let height = text_area.height as usize;
    let total = lines.len();
    let max_scroll = total.saturating_sub(height);
    let scroll = state.agents.console_scroll.min(max_scroll);
    let (line_idx, col) = map_mouse_to_line_col(
        mouse,
        text_area,
        &lines,
        scroll,
        state.settings.editor.tab_width as usize,
        clamp,
    )?;
    Some((line_idx, col, lines))
}

pub(super) fn map_job_output_mouse_with_swarm(
    swarm: &SwarmRuntime,
    mouse: MouseEvent,
    screen: ratatui::layout::Rect,
    state: &AppState,
    clamp: bool,
) -> Option<(usize, usize, usize, Vec<String>)> {
    let layout = layout::split(screen);
    let text_area = job_output_text_area(layout.job);
    if !point_in_rect(mouse.column, mouse.row, text_area) && !clamp {
        return None;
    }
    let text_width = text_area.width as usize;
    let lines = agent_ops_view::current_lines_for_width_with_swarm(state, Some(swarm), text_width);
    if lines.is_empty() {
        return None;
    }
    let height = text_area.height as usize;
    let total = lines.len();
    let max_scroll = total.saturating_sub(height);
    let scroll = state.agents.ops_scroll.min(max_scroll);
    let start = scroll;
    let (line_idx, col) = map_mouse_to_line_col(
        mouse,
        text_area,
        &lines,
        start,
        state.settings.editor.tab_width as usize,
        clamp,
    )?;
    Some((line_idx, col, text_width, lines))
}

pub(super) fn map_help_popup_mouse(
    mouse: MouseEvent,
    screen: ratatui::layout::Rect,
    state: &AppState,
    theme: &Theme,
    clamp: bool,
) -> Option<(usize, usize, Vec<String>)> {
    if !state.show_help {
        return None;
    }
    let area = dynamic_popup_rect(screen, help_overlay::preferred_size(screen));
    let text_area = popup_text_area(area);
    if !point_in_rect(mouse.column, mouse.row, text_area) && !clamp {
        return None;
    }
    let lines = help_overlay::build_lines(theme);
    let text_lines = lines_to_strings(&lines);
    if text_lines.is_empty() {
        return None;
    }
    let height = text_area.height as usize;
    let max_scroll = text_lines.len().saturating_sub(height);
    let scroll = state.help_scroll.min(max_scroll);
    let (line_idx, col) = map_mouse_to_line_col(
        mouse,
        text_area,
        &text_lines,
        scroll,
        state.settings.editor.tab_width as usize,
        clamp,
    )?;
    Some((line_idx, col, text_lines))
}

/// When a mouse drag-selection's cursor leaves the visible area through
/// the top or bottom edge, bump the surface's scroll offset so the
/// caller's subsequent hit-test (with `clamp = true`) lands on freshly
/// revealed content. Returns `true` if the scroll changed.
///
/// `area_y` / `area_height` describe the rendered content rect. `scroll`
/// is whatever line-offset the surface uses; `max_scroll` clamps the
/// downward direction. The delta scales with how far past the edge the
/// cursor has gone, so a single drag tick can scroll many rows when the
/// operator slams the mouse to the screen edge — terminals don't fire
/// drag events while the mouse is stationary, so we can't rely on a
/// timer-driven autorepeat.
pub(crate) fn drag_auto_scroll(
    mouse_y: u16,
    area_y: u16,
    area_height: u16,
    scroll: &mut usize,
    max_scroll: usize,
) -> bool {
    if area_height == 0 {
        return false;
    }
    let bottom = area_y.saturating_add(area_height);
    if mouse_y < area_y {
        let delta = (area_y - mouse_y).max(1) as usize;
        let next = scroll.saturating_sub(delta);
        if next != *scroll {
            *scroll = next;
            return true;
        }
    } else if mouse_y >= bottom {
        let delta = (mouse_y - bottom + 1).max(1) as usize;
        let next = scroll.saturating_add(delta).min(max_scroll);
        if next != *scroll {
            *scroll = next;
            return true;
        }
    }
    false
}

/// Auto-scroll the artifacts popup body when the operator drags past
/// the top or bottom of the visible content area. Reads the popup's
/// renderer-cached `last_max_scroll` (so the bound matches what the
/// renderer last painted, not a stale guess) and bumps
/// `state.agents.artifacts_popup_scroll` in place. The drag handler
/// must call this BEFORE invoking `map_artifacts_popup_mouse_with_swarm`
/// so the mapper's hit-test sees the new scroll.
pub(crate) fn auto_scroll_artifacts_popup_for_drag(
    swarm: &SwarmRuntime,
    mouse: MouseEvent,
    screen: ratatui::layout::Rect,
    state: &mut AppState,
) {
    if !state.agents.artifacts_popup_open {
        return;
    }
    let area = dynamic_popup_rect(screen, artifacts_popup::preferred_size(screen));
    let inner = popup_text_area(area);
    let content_height = artifacts_popup::content_area_height(state, swarm, area);
    let max_scroll = state.agents.artifacts_popup_last_max_scroll;
    drag_auto_scroll(
        mouse.row,
        inner.y,
        content_height,
        &mut state.agents.artifacts_popup_scroll,
        max_scroll,
    );
}

/// Single-pane variant of `auto_scroll_artifacts_popup_for_drag` for
/// the agent-console chat thread. Uses `state.agents.console_max_scroll`
/// (refreshed by the console renderer) and the chat thread text area
/// computed from the current layout. Treats the
/// `CONSOLE_SCROLL_BOTTOM` sentinel as `max_scroll` so a drag that
/// started while the operator was follow-tailing the bottom doesn't
/// snap to row 0 on the first up-edge tick.
pub(crate) fn auto_scroll_agent_console_for_drag(
    mouse: MouseEvent,
    screen: ratatui::layout::Rect,
    state: &mut AppState,
) {
    let layout = layout::split_for_state(screen, state);
    let Some(text_area) = agent_console_view::thread_text_area(layout.notes, state) else {
        return;
    };
    let max_scroll = state.agents.console_max_scroll;
    let mut scroll = if state.agents.console_scroll == CONSOLE_SCROLL_BOTTOM {
        max_scroll
    } else {
        state.agents.console_scroll.min(max_scroll)
    };
    if drag_auto_scroll(
        mouse.row,
        text_area.y,
        text_area.height,
        &mut scroll,
        max_scroll,
    ) {
        state.agents.console_scroll = scroll;
    }
}

pub(crate) fn map_artifacts_popup_mouse_with_swarm(
    swarm: &SwarmRuntime,
    mouse: MouseEvent,
    screen: ratatui::layout::Rect,
    state: &AppState,
    theme: &Theme,
    clamp: bool,
) -> Option<(usize, usize, Vec<String>)> {
    if !state.agents.artifacts_popup_open {
        return None;
    }
    let area = dynamic_popup_rect(screen, artifacts_popup::preferred_size(screen));
    let inner = popup_text_area(area);
    // The popup's body and chat-input share the inner area: body on top,
    // chat-input on the bottom. `popup_text_area` returns the FULL inner
    // (border-only); using it for the body click rect causes two bugs:
    //   1. Clicks inside the chat-input rows still resolve to a body line
    //      under `clamp = true`.
    //   2. After scrolling, the mapper's `max_scroll` (computed against
    //      the full inner height) is SMALLER than the renderer's (which
    //      uses the content area height); the stored `artifacts_popup_scroll`
    //      sits at the renderer's max, the mapper clamps it down, and
    //      `scroll + row` lands on a line `input_box_height` rows above
    //      what the operator actually sees. The selection drifts upward
    //      by the chat-input box height.
    // Fix: reconstruct the body rect using `content_area_height`, the
    // same helper the renderer uses to size `content_area`.
    let content_height = artifacts_popup::content_area_height(state, swarm, area);
    let body_rect = ratatui::layout::Rect {
        x: inner.x,
        y: inner.y,
        width: inner.width,
        height: content_height,
    };
    if !point_in_rect(mouse.column, mouse.row, body_rect) && !clamp {
        return None;
    }
    let lines = artifacts_popup::build_lines(state, swarm, theme, body_rect.width);
    let text_lines = lines_to_strings(&lines);
    if text_lines.is_empty() {
        return None;
    }
    let height = body_rect.height as usize;
    let max_scroll = text_lines.len().saturating_sub(height);
    let scroll = state.agents.artifacts_popup_scroll.min(max_scroll);
    let (line_idx, col) = map_mouse_to_line_col(
        mouse,
        body_rect,
        &text_lines,
        scroll,
        state.settings.editor.tab_width as usize,
        clamp,
    )?;
    Some((line_idx, col, text_lines))
}

pub(super) fn map_artifacts_history_popup_mouse(
    mouse: MouseEvent,
    screen: ratatui::layout::Rect,
    state: &AppState,
    theme: &Theme,
    clamp: bool,
) -> Option<(usize, usize, Vec<String>)> {
    if !state.agents.global_archive_open {
        return None;
    }
    let area = dynamic_popup_rect(screen, artifacts_history_popup::preferred_size(screen));
    let text_area = popup_text_area(area);
    if !point_in_rect(mouse.column, mouse.row, text_area) && !clamp {
        return None;
    }
    let lines = artifacts_history_popup::build_lines(state, theme, text_area.width);
    let text_lines = lines_to_strings(&lines);
    if text_lines.is_empty() {
        return None;
    }
    let height = text_area.height as usize;
    let max_scroll = text_lines.len().saturating_sub(height);
    let scroll = state.agents.global_archive_scroll.min(max_scroll);
    let (line_idx, col) = map_mouse_to_line_col(
        mouse,
        text_area,
        &text_lines,
        scroll,
        state.settings.editor.tab_width as usize,
        clamp,
    )?;
    Some((line_idx, col, text_lines))
}

fn gate_document_rect(state: &AppState, gate: Rect) -> Rect {
    if gate_monitor_view::skills::active(state) {
        gate_monitor_view::skills::document_area(state, gate)
    } else {
        Block::default().borders(Borders::ALL).inner(gate)
    }
}

pub(super) fn map_gate_monitor_mouse(
    mouse: MouseEvent,
    screen: ratatui::layout::Rect,
    state: &AppState,
    theme: &Theme,
    clamp: bool,
) -> Option<(usize, usize, Vec<String>)> {
    let layout = layout::split(screen);
    let inner = gate_document_rect(state, layout.gate);
    if inner.width == 0 || inner.height == 0 {
        return None;
    }
    if !point_in_rect(mouse.column, mouse.row, inner) && !clamp {
        return None;
    }
    let lines = gate_monitor_view::build_lines(state, None, theme, inner.width as usize);
    let text_lines = lines_to_strings(&lines);
    if text_lines.is_empty() {
        return None;
    }
    // Pass the renderer's scroll, not 0 — the renderer paints with
    // `Paragraph::scroll((state.gate_monitor_scroll, 0))`, so a click on
    // visible row N actually targets `scroll + N`. Hardcoding `0` here
    // made selection in Stats / FileScores tabs always pick the
    // pre-scroll content. Mirrors the same fix applied to the artifact
    // popup mapper.
    let scroll = state
        .gate_monitor_scroll
        .min(text_lines.len().saturating_sub(1));
    let (line_idx, col) = map_mouse_to_line_col(
        mouse,
        inner,
        &text_lines,
        scroll,
        state.settings.editor.tab_width as usize,
        clamp,
    )?;
    Some((line_idx, col, text_lines))
}

/// Bump `state.gate_monitor_scroll` when a drag selection's cursor
/// leaves the visible gate-monitor pane through the top or bottom.
/// Uses `state.gate_monitor_last_max_scroll` (the renderer-cached
/// bound) so the scroll never advances past what the renderer can
/// actually paint.
pub(crate) fn auto_scroll_gate_monitor_for_drag(
    mouse: MouseEvent,
    screen: ratatui::layout::Rect,
    state: &mut AppState,
) {
    let layout = layout::split(screen);
    let inner = gate_document_rect(state, layout.gate);
    if inner.height == 0 {
        return;
    }
    let max_scroll = state.gate_monitor_last_max_scroll;
    drag_auto_scroll(
        mouse.row,
        inner.y,
        inner.height,
        &mut state.gate_monitor_scroll,
        max_scroll,
    );
}

/// Bump the buffer's viewport offset when a drag selection's mouse
/// cursor has left the editor's visible area through the top or
/// bottom. Should be called BEFORE `mouse_to_buffer_pos` so the
/// subsequent clamp lands on a freshly-revealed line. The buffer's
/// `ensure_visible()` post-call then keeps the cursor inside the new
/// viewport.
pub(crate) fn auto_scroll_buffer_for_drag(
    mouse: MouseEvent,
    pane_rect: ratatui::layout::Rect,
    buffer: &mut nit_core::Buffer,
) {
    // Match the inner rect `mouse_to_buffer_pos` carves out of `pane_rect`
    // (1-cell border on each side). Without this alignment the auto-scroll
    // edge detection fires one row too early at the top and too late at
    // the bottom.
    let inner_y = pane_rect.y.saturating_add(1);
    let inner_height = pane_rect.height.saturating_sub(2);
    if inner_height == 0 {
        return;
    }
    let total_lines = buffer.lines_len().max(1);
    let max_offset = total_lines.saturating_sub(inner_height as usize);
    let bottom = inner_y.saturating_add(inner_height);
    if mouse.row < inner_y {
        let delta = (inner_y - mouse.row).max(1) as usize;
        buffer.viewport.offset_line = buffer.viewport.offset_line.saturating_sub(delta);
    } else if mouse.row >= bottom {
        let delta = (mouse.row - bottom + 1).max(1) as usize;
        buffer.viewport.offset_line = buffer
            .viewport
            .offset_line
            .saturating_add(delta)
            .min(max_offset);
    }
}

pub(super) fn map_mouse_to_line_col(
    mouse: MouseEvent,
    area: ratatui::layout::Rect,
    lines: &[String],
    scroll: usize,
    tab_width: usize,
    clamp: bool,
) -> Option<(usize, usize)> {
    if lines.is_empty() || area.height == 0 || area.width == 0 {
        return None;
    }
    let max_row = area.height.saturating_sub(1);
    let row = if clamp {
        if mouse.row < area.y {
            0
        } else {
            mouse.row.saturating_sub(area.y).min(max_row) as usize
        }
    } else if mouse.row < area.y || mouse.row > area.y.saturating_add(max_row) {
        return None;
    } else {
        mouse.row.saturating_sub(area.y) as usize
    };
    let line_idx = scroll
        .saturating_add(row)
        .min(lines.len().saturating_sub(1));
    let line = &lines[line_idx];
    let display_col = if mouse.column <= area.x {
        0
    } else {
        (mouse.column - area.x) as usize
    };
    let col = rendered_char_idx(line, display_col, tab_width);
    Some((line_idx, col))
}

// Ratatui lays out rendered lines by grapheme. Selection offsets refer
// to scalar values, so advancing one glyph can skip several characters.
pub(super) fn rendered_char_idx(line: &str, target: usize, tab_width: usize) -> usize {
    use unicode_segmentation::UnicodeSegmentation;
    use unicode_width::UnicodeWidthStr;

    let tab = tab_width.max(1);
    let mut col = 0;
    let mut idx = 0;
    for glyph in line.graphemes(true) {
        let cells = if glyph == "\t" {
            tab - col % tab
        } else {
            glyph.width()
        };
        if col + cells > target {
            break;
        }
        col += cells;
        idx += glyph.chars().count();
    }
    idx
}

pub(super) fn set_buffer_cursor_from_mouse(
    state: &mut AppState,
    pane: PaneId,
    mouse: MouseEvent,
    area: ratatui::layout::Rect,
    tab_width: usize,
    clamp: bool,
) {
    state.focus = pane;
    let buffer = match pane {
        PaneId::Editor => state.editor_buffer_mut(),
        PaneId::Notes => state.notes_buffer_mut(),
        PaneId::JobOutput if state.agents.dock_tab == AgentOpsTab::Scratchpad => {
            state.notes_buffer_mut()
        }
        _ => return,
    };
    let Some((line, col)) = mouse_to_buffer_pos(mouse, area, buffer, tab_width, clamp) else {
        return;
    };
    buffer.cursor.line = line;
    buffer.cursor.col = col;
    buffer.ensure_visible();
}

pub(super) fn mouse_to_buffer_pos(
    mouse: MouseEvent,
    area: ratatui::layout::Rect,
    buffer: &nit_core::Buffer,
    tab_width: usize,
    clamp: bool,
) -> Option<(usize, usize)> {
    let inner_x = area.x.saturating_add(1);
    let inner_y = area.y.saturating_add(1);
    let inner_width = area.width.saturating_sub(2) as usize;
    let inner_height = area.height.saturating_sub(2) as usize;
    if inner_width == 0 || inner_height == 0 {
        return None;
    }

    let total_lines = buffer.lines_len().max(1);
    let line_num_width = total_lines.to_string().len().max(3);
    let gutter_width = line_num_width + 4;
    let content_x = inner_x.saturating_add(gutter_width as u16);

    let row = if clamp {
        if mouse.row < inner_y {
            0
        } else {
            let max_row = inner_height.saturating_sub(1) as u16;
            mouse.row.saturating_sub(inner_y).min(max_row) as usize
        }
    } else if mouse.row < inner_y || mouse.row >= inner_y.saturating_add(inner_height as u16) {
        return None;
    } else {
        mouse.row.saturating_sub(inner_y) as usize
    };

    let line_idx = buffer
        .viewport
        .offset_line
        .saturating_add(row)
        .min(total_lines.saturating_sub(1));

    let mut line = buffer.line_as_string(line_idx);
    if line.ends_with('\n') {
        line.pop();
    }

    let display_offset = display_col_for_char_idx(&line, buffer.viewport.offset_col, tab_width);
    let display_col = if mouse.column <= content_x {
        0
    } else {
        (mouse.column - content_x) as usize
    };
    let target_display = display_offset.saturating_add(display_col);
    let col = char_idx_for_display_col(&line, target_display, tab_width);
    Some((line_idx, col))
}

pub(super) fn display_col_for_char_idx(line: &str, char_idx: usize, tab_width: usize) -> usize {
    let mut col = 0;
    for (count, ch) in line.chars().enumerate() {
        if count >= char_idx {
            break;
        }
        if ch == '\t' {
            let tab = tab_width.max(1);
            let advance = tab - (col % tab);
            col += advance;
        } else {
            let w = unicode_width::UnicodeWidthChar::width(ch)
                .unwrap_or(1)
                .max(1);
            col += w;
        }
    }
    col
}

pub(super) fn char_idx_for_display_col(line: &str, target_col: usize, tab_width: usize) -> usize {
    let mut col = 0;
    let mut idx = 0;
    for ch in line.chars() {
        let w = if ch == '\t' {
            let tab = tab_width.max(1);
            tab - (col % tab)
        } else {
            unicode_width::UnicodeWidthChar::width(ch)
                .unwrap_or(1)
                .max(1)
        };
        if col + w > target_col {
            break;
        }
        col += w;
        idx += 1;
    }
    idx
}

#[cfg(test)]
#[path = "../tests/mouse_mappers.rs"]
mod drag_auto_scroll_tests;
