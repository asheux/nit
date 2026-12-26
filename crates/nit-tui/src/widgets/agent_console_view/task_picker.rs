//! Keep a rejected follow-up next to its possible recipients. Mouse hits
//! and rendering use the same window even after wrapping or resizing.
use super::{
    compute_console_layout, compute_pane_layout, AppState, ConsoleLayout, Frame, Line, Modifier,
    PaneSession, Paragraph, Rect, Span, Style, Theme,
};
use nit_core::SwarmDraftTarget;
use ratatui::widgets::Clear;
use unicode_width::UnicodeWidthStr;

struct Window {
    area: Rect,
    first: usize,
}

fn window(layout: &ConsoleLayout, target: &SwarmDraftTarget) -> Option<Window> {
    let input = layout.input_chunk;
    // In the smallest layout borrow the context line above the thread.
    let available = input
        .y
        .saturating_sub(layout.thread_area.y.saturating_sub(1));
    let rows = target
        .task_choices
        .len()
        .min(5)
        .min(available.saturating_sub(1) as usize);
    if rows == 0 {
        return None;
    }
    let height = rows as u16 + 1;
    let first = target
        .choice_cursor
        .saturating_sub(rows / 2)
        .min(target.task_choices.len() - rows);
    Some(Window {
        area: Rect::new(input.x, input.y - height, input.width, height),
        first,
    })
}

pub(super) fn render(
    frame: &mut Frame,
    layout: &ConsoleLayout,
    target: Option<&SwarmDraftTarget>,
    theme: &Theme,
) -> bool {
    let Some(target) = target else { return false };
    let Some(Window { area, first }) = window(layout, target) else {
        return false;
    };
    let width = area.width as usize;
    let count = target.task_choices.len();
    let accent = Style::default()
        .fg(theme.accent)
        .add_modifier(Modifier::BOLD);
    let hint = if width >= 64 {
        "  Click a row or ↑↓ Enter · Esc to edit"
    } else if width >= 40 {
        "  ↑↓  Enter  Esc"
    } else {
        ""
    };
    let mut lines = vec![Line::from(vec![
        Span::styled(" Choose a task ", accent),
        Span::styled(
            format!("{}/{}", target.choice_cursor + 1, count),
            theme.status_idle_style(),
        ),
        Span::styled(hint, theme.status_idle_style()),
    ])];
    for (idx, (id, title)) in target
        .task_choices
        .iter()
        .enumerate()
        .skip(first)
        .take(area.height as usize - 1)
    {
        let selected = idx == target.choice_cursor;
        let bg = if selected {
            theme.selection_bg
        } else {
            theme.cursor_line_bg
        };
        let mut row = vec![
            Span::styled(if selected { " › " } else { "   " }, accent),
            Span::styled(id.as_str(), accent),
        ];
        if width >= id.width() + 12 {
            row.push(Span::styled(
                format!("  {title}"),
                Style::default().fg(theme.foreground),
            ));
        }
        lines.push(Line::from(row).style(Style::default().bg(bg)));
    }
    frame.render_widget(Clear, area);
    frame.render_widget(
        Paragraph::new(lines).style(Style::default().bg(theme.background)),
        area,
    );
    true
}

pub(crate) enum Hit {
    Header,
    Task(usize),
}

fn hit(layout: ConsoleLayout, target: &SwarmDraftTarget, x: u16, y: u16) -> Option<Hit> {
    let Window { area, first } = window(&layout, target)?;
    if !area.contains((x, y).into()) {
        return None;
    }
    Some(if y == area.y {
        Hit::Header
    } else {
        Hit::Task(first + (y - area.y - 1) as usize)
    })
}

pub(crate) fn station_hit(area: Rect, state: &AppState, x: u16, y: u16) -> Option<Hit> {
    let target = state.agents.swarm_draft_target.as_ref()?;
    if target.task_choices.is_empty() || state.terminal_pane_active {
        return None;
    }
    hit(compute_console_layout(area, state)?, target, x, y)
}

pub(crate) fn pane_hit(area: Rect, pane: &PaneSession, x: u16, y: u16) -> Option<Hit> {
    let target = pane.swarm_draft_target.as_ref()?;
    if target.task_choices.is_empty() || pane.terminal_active {
        return None;
    }
    hit(
        compute_pane_layout(area, &pane.chat_input, pane.chat_input_cursor)?,
        target,
        x,
        y,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bottom_of_long_task_list_remains_selectable_after_resize() {
        let target = SwarmDraftTarget {
            task_choices: (0..9)
                .map(|n| (format!("id-{n}"), format!("task {n}")))
                .collect(),
            choice_cursor: 8,
            ..Default::default()
        };
        for (width, height) in [(92, 34), (32, 8), (19, 5)] {
            let pane = Rect::new(13, 4, width, height);
            let layout =
                || compute_pane_layout(pane, "shared follow-up ".repeat(10).as_str(), 0).unwrap();
            let input = layout().input_chunk;
            let menu = window(&layout(), &target).unwrap();
            assert_eq!(menu.area.bottom(), input.y);
            assert!(menu.area.y >= pane.y);
            assert!(matches!(
                hit(layout(), &target, 14, input.y - 1),
                Some(Hit::Task(8))
            ));
            assert!(matches!(
                hit(layout(), &target, 14, menu.area.y),
                Some(Hit::Header)
            ));
            assert!(hit(layout(), &target, 14, input.y).is_none());
        }
    }
}
