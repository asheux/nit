use crate::theme::Theme;
use crate::widgets::{artifacts_history_popup, help_overlay};
use nit_core::AppState;

use super::file_tree_fuzzy::fuzzy_results_len;
use super::layout_rects::{dynamic_popup_rect, popup_text_area};

pub(super) fn bump_scroll(value: &mut usize, delta: i32) {
    if delta.is_negative() {
        *value = value.saturating_sub(delta.unsigned_abs() as usize);
    } else if delta > 0 {
        *value = value.saturating_add(delta as usize);
    }
}

pub(super) fn bump_scroll_clamped(value: &mut usize, delta: i32, max_scroll: usize) {
    let mut scroll = (*value).min(max_scroll);
    bump_scroll(&mut scroll, delta);
    *value = scroll.min(max_scroll);
}

pub(super) fn popup_max_scroll(line_count: usize, text_area: ratatui::layout::Rect) -> usize {
    if text_area.height == 0 {
        return 0;
    }
    line_count.saturating_sub(text_area.height as usize)
}

pub(super) fn popup_page_step(text_area: ratatui::layout::Rect) -> usize {
    text_area.height.max(1) as usize
}

pub(super) fn popup_text_metrics(area: ratatui::layout::Rect, line_count: usize) -> (usize, usize) {
    let text_area = popup_text_area(area);
    (
        popup_max_scroll(line_count, text_area),
        popup_page_step(text_area),
    )
}

pub(super) fn global_archive_scroll_metrics(
    state: &AppState,
    screen: ratatui::layout::Rect,
    _theme: &Theme,
) -> (usize, usize) {
    // Cheap line count — avoids reallocating styled entry rows on every
    // wheel tick. Stays in sync with `artifacts_history_popup::build_lines`.
    let area = dynamic_popup_rect(screen, artifacts_history_popup::preferred_size(screen));
    let text_area = popup_text_area(area);
    (
        popup_max_scroll(artifacts_history_popup::line_count(state), text_area),
        popup_page_step(text_area),
    )
}

pub(super) fn help_popup_max_scroll(screen: ratatui::layout::Rect, _theme: &Theme) -> usize {
    // Help content is static — use the memoized line count instead of
    // rebuilding ~600 styled help lines on every scroll tick.
    let area = dynamic_popup_rect(screen, help_overlay::preferred_size(screen));
    let text_area = popup_text_area(area);
    popup_max_scroll(help_overlay::line_count(), text_area)
}

pub(super) fn help_popup_scroll_metrics(
    screen: ratatui::layout::Rect,
    _theme: &Theme,
) -> (usize, usize) {
    let area = dynamic_popup_rect(screen, help_overlay::preferred_size(screen));
    popup_text_metrics(area, help_overlay::line_count())
}

pub(super) fn clamp_modal_scroll_offsets(
    state: &mut AppState,
    screen: ratatui::layout::Rect,
    theme: &Theme,
) {
    if state.show_help {
        let max_scroll = help_popup_max_scroll(screen, theme);
        state.help_scroll = state.help_scroll.min(max_scroll);
    }
    if state.agents.global_archive_open {
        let (max_scroll, _) = global_archive_scroll_metrics(state, screen, theme);
        state.agents.global_archive_scroll = state.agents.global_archive_scroll.min(max_scroll);
        let max = state.agents.global_archive_filtered.len().saturating_sub(1);
        state.agents.global_archive_selected = state.agents.global_archive_selected.min(max);
    }
}

pub(super) fn scroll_buffer(buf: &mut nit_core::Buffer, delta: i32) {
    if buf.scroll_rows(delta as isize, buf.viewport.height) {
        // Scrolling away ends the current typing group.
        buf.break_undo_group();
    }
}

pub(super) fn adjust_fuzzy_scroll(state: &mut AppState, list_height: usize) {
    let len = fuzzy_results_len(state);
    if len == 0 || list_height == 0 {
        state.fuzzy_search.selected = 0;
        state.fuzzy_search.scroll_offset = 0;
        return;
    }
    state.fuzzy_search.selected = state.fuzzy_search.selected.min(len - 1);
    let selected = state.fuzzy_search.selected;
    let mut scroll = state.fuzzy_search.scroll_offset.min(len.saturating_sub(1));
    if selected < scroll {
        scroll = selected;
    } else if selected >= scroll + list_height {
        scroll = selected.saturating_sub(list_height - 1);
    }
    let max_scroll = len.saturating_sub(list_height);
    state.fuzzy_search.scroll_offset = scroll.min(max_scroll);
}

/// The wheel moves the viewport. Keep the same file selected until it leaves
/// the visible rows, so the next redraw doesn't undo the movement.
pub(super) fn scroll_tree_rows(
    offset: &mut usize,
    selected: &mut usize,
    total: usize,
    height: u16,
    delta: i32,
) {
    let height = usize::from(height);
    if height == 0 {
        return;
    }
    bump_scroll_clamped(offset, delta, total.saturating_sub(height));
    let last = (*offset + height).min(total).saturating_sub(1);
    *selected = (*selected).clamp(*offset, last);
}

pub(super) fn adjust_file_tree_scroll(state: &mut AppState, editor_area: ratatui::layout::Rect) {
    let inner_height =
        crate::widgets::file_tree_view::rows_area(editor_area, state).height as usize;
    if inner_height == 0 {
        return;
    }
    let total = state.file_tree.rows.len();
    if total == 0 {
        state.file_tree.scroll_offset = 0;
        state.file_tree.selected = 0;
        return;
    }
    state.file_tree.selected = state.file_tree.selected.min(total - 1);
    let selected = state.file_tree.selected;
    if selected < state.file_tree.scroll_offset {
        state.file_tree.scroll_offset = selected;
    } else if selected >= state.file_tree.scroll_offset + inner_height {
        state.file_tree.scroll_offset = selected.saturating_sub(inner_height - 1);
    }
    let max_scroll = total.saturating_sub(inner_height);
    state.file_tree.scroll_offset = state.file_tree.scroll_offset.min(max_scroll);
}

pub(super) fn adjust_global_archive_scroll(
    state: &mut AppState,
    screen: ratatui::layout::Rect,
    theme: &Theme,
) {
    let area = dynamic_popup_rect(screen, artifacts_history_popup::preferred_size(screen));
    let text_area = popup_text_area(area);
    let inner_height = text_area.height.max(1) as usize;
    let total = artifacts_history_popup::build_lines(state, theme, text_area.width).len();
    let max_scroll = total.saturating_sub(inner_height);
    // HEADER_LINES = 4 (search bar, status, blank, column headers)
    let selected_line = 4usize.saturating_add(state.agents.global_archive_selected);
    if selected_line < state.agents.global_archive_scroll {
        state.agents.global_archive_scroll = selected_line;
    } else if selected_line
        >= state
            .agents
            .global_archive_scroll
            .saturating_add(inner_height)
    {
        state.agents.global_archive_scroll =
            selected_line.saturating_sub(inner_height.saturating_sub(1));
    }
    state.agents.global_archive_scroll = state.agents.global_archive_scroll.min(max_scroll);
}
