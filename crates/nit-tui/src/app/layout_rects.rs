use crate::widgets::{agent_ops_view, fuzzy_search_popup};
use nit_core::AppState;
use ratatui::layout::Rect;
use ratatui::widgets::{Block, Borders};

pub(super) fn dynamic_popup_rect(screen: Rect, desired: (u16, u16)) -> Rect {
    // Drawing and hit testing use this on each key and wheel step. A
    // centered rectangle needs no constraint solver or intermediate layouts.
    let width = desired
        .0
        .min(screen.width.saturating_sub(4).max(10))
        .min(screen.width);
    let height = desired
        .1
        .min(screen.height.saturating_sub(2).max(5))
        .min(screen.height);
    Rect::new(
        screen.x + (screen.width - width) / 2,
        screen.y + (screen.height - height) / 2,
        width,
        height,
    )
}

#[test]
fn centered_popups_stay_inside_their_viewport_even_when_tiny() {
    for (w, h) in [(292, 71), (101, 35), (80, 24), (8, 4), (0, 0)] {
        let screen = Rect::new(3, 1, w, h);
        let area = dynamic_popup_rect(screen, (156, 44));
        assert_eq!(area.width, 156.min(w.saturating_sub(4).max(10)).min(w));
        assert!(area.right() <= screen.right() && area.bottom() <= screen.bottom());
        assert_eq!(area.x - screen.x, (w - area.width) / 2);
        assert_eq!(area.y - screen.y, (h - area.height) / 2);
    }
}

pub(super) fn fuzzy_popup_size(screen: Rect, _state: &AppState) -> (u16, u16) {
    fuzzy_search_popup::preferred_size(screen)
}

pub(super) fn point_in_rect(x: u16, y: u16, rect: Rect) -> bool {
    x >= rect.x
        && x < rect.x.saturating_add(rect.width)
        && y >= rect.y
        && y < rect.y.saturating_add(rect.height)
}

pub(super) fn job_output_text_area(area: Rect) -> Rect {
    agent_ops_view::areas(area).body
}

pub(super) fn agent_ops_tab_bar_area(area: Rect) -> Rect {
    agent_ops_view::areas(area).tabs
}

pub(super) fn agent_ops_scratchpad_editor_area(area: Rect) -> Rect {
    // Mouse mapping and drag auto-scroll expect a one-cell frame around
    // the viewport. Scratchpad shares the outer frame with the other tabs.
    let body = job_output_text_area(area);
    Rect::new(
        area.x,
        body.y.saturating_sub(1),
        area.width,
        body.height.saturating_add(2),
    )
}

pub(super) fn popup_text_area(area: Rect) -> Rect {
    Block::default().borders(Borders::ALL).inner(area)
}
