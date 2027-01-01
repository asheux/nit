//! Keep the tab targets, body and scratchpad editor on the same terminal cells.
use super::{AgentOpsTab, AppState, Frame, Line, Modifier, Rect, Span, Style, Theme};
use ratatui::widgets::{Block, Borders};
use unicode_width::UnicodeWidthStr;

pub(crate) struct Areas {
    pub tabs: Rect,
    pub body: Rect,
    pub footer: Rect,
}

pub(crate) fn areas(outer: Rect) -> Areas {
    let inner = Block::default().borders(Borders::ALL).inner(outer);
    let tabs = Rect {
        height: if inner.height >= 4 {
            2
        } else {
            inner.height.min(1)
        },
        ..inner
    };
    let remaining = Rect {
        y: tabs.bottom(),
        height: inner.height - tabs.height,
        ..inner
    };
    let body = Rect {
        height: remaining
            .height
            .saturating_sub(u16::from(remaining.height > 1)),
        ..remaining
    };
    let footer = Rect {
        y: body.bottom(),
        height: remaining.height - body.height,
        ..inner
    };
    Areas { tabs, body, footer }
}

const TABS: [(AgentOpsTab, &str); 8] = [
    (AgentOpsTab::Roster, "Roster"),
    (AgentOpsTab::Missions, "Missions"),
    (AgentOpsTab::Dag, "DAG"),
    (AgentOpsTab::Evidence, "Artifacts"),
    (AgentOpsTab::Mcp, "MCP"),
    (AgentOpsTab::Alerts, "Alerts"),
    (AgentOpsTab::Diagnostics, "Diag"),
    (AgentOpsTab::Scratchpad, "Scratchpad"),
];

struct Tab {
    target: AgentOpsTab,
    label: &'static str,
    x: usize,
    row: usize,
}

fn visible_tab(tab: AgentOpsTab) -> AgentOpsTab {
    match tab {
        AgentOpsTab::Patch => AgentOpsTab::Diagnostics,
        tab => tab,
    }
}

/// Spread spare cells between columns, leaving a small inset on both sides.
fn columns<const N: usize>(sizes: [usize; N], width: usize) -> [usize; N] {
    let spare = width - sizes.iter().sum::<usize>() - (N - 1);
    let inset = (spare / 2).min(2);
    let extra = (spare - 2 * inset).min(4 * (N - 1));
    let mut x = inset;
    std::array::from_fn(|i| {
        let start = x + i * extra / (N - 1);
        x += sizes[i] + 1;
        start
    })
}

fn tabs(active: AgentOpsTab, width: usize, height: usize) -> Vec<Tab> {
    if width == 0 || height == 0 {
        return Vec::new();
    }
    let active = visible_tab(active);
    let mut names = TABS;
    let min = TABS.iter().map(|(_, label)| label.len()).sum::<usize>() + TABS.len() - 1;
    if width >= min {
        if width >= min + 7 + 2 * 4 {
            names[6].1 = "Diagnostics";
        }
        let starts = columns(names.map(|(_, name)| name.len()), width);
        return names
            .into_iter()
            .enumerate()
            .map(|(i, (target, label))| Tab {
                target,
                label,
                row: 0,
                x: starts[i],
            })
            .collect();
    }
    // The second row normally holds a rule. Use it for four more targets
    // before resorting to overflow arrows, without taking a row from the body.
    let sizes: [usize; 4] = std::array::from_fn(|i| names[i].1.len().max(names[i + 4].1.len()));
    if height >= 2 && width >= sizes.iter().sum::<usize>() + 3 {
        let starts = columns(sizes, width);
        return names
            .into_iter()
            .enumerate()
            .map(|(i, (target, label))| Tab {
                target,
                label,
                row: i / 4,
                x: starts[i % 4],
            })
            .collect();
    }

    // In a very narrow pane, center the active tab between its neighbours.
    let selected = names.iter().position(|&(tab, _)| tab == active).unwrap();
    let ascii = std::env::var_os("NIT_ASCII_FALLBACK").is_some();
    let mut parts = Vec::with_capacity(names.len());
    if names[selected].1.len() > width {
        names[selected].1 = ["1", "2", "3", "4", "5", "6", "7", "8"][selected];
    }
    let mut first = selected;
    let mut end = selected + 1;
    let mut used = names[selected].1.len();
    loop {
        let before = (first, end);
        // Try one neighbour on each side, reserving the arrow and its gap
        // only when more tabs remain beyond that neighbour.
        if first > 0 {
            let next = used + 2 + names[first - 1].1.len();
            if next + 2 * (usize::from(first > 1) + usize::from(end < names.len())) <= width {
                first -= 1;
                used = next;
            }
        }
        if end < names.len() {
            let next = used + 2 + names[end].1.len();
            if next + 2 * (usize::from(first > 0) + usize::from(end + 1 < names.len())) <= width {
                end += 1;
                used = next;
            }
        }
        if before == (first, end) {
            break;
        }
    }
    let spare = width - used;
    let left = first > 0 && spare > 0;
    let right = end < names.len() && spare > usize::from(left);
    if left {
        parts.push(Tab {
            target: names[first - 1].0,
            label: if ascii { "<" } else { "‹" },
            x: 0,
            row: 0,
        });
    }
    let mut x = if left {
        (spare - usize::from(right)).min(2)
    } else {
        0
    };
    for &(target, label) in &names[first..end] {
        parts.push(Tab {
            target,
            label,
            x,
            row: 0,
        });
        x += label.len() + 2;
    }
    if right {
        parts.push(Tab {
            target: names[end].0,
            label: if ascii { ">" } else { "›" },
            x: width - 1,
            row: 0,
        });
    }
    parts
}

pub(crate) fn tab_at(
    col: usize,
    row: usize,
    area: Rect,
    active: AgentOpsTab,
) -> Option<AgentOpsTab> {
    tabs(active, area.width.into(), area.height.into())
        .into_iter()
        .find(|tab| tab.row == row && (tab.x..tab.x + tab.label.width()).contains(&col))
        .map(|tab| tab.target)
}

pub fn tab_at_column(col: usize, width: usize, active: AgentOpsTab) -> Option<AgentOpsTab> {
    tab_at(
        col,
        0,
        Rect::new(0, 0, width.min(u16::MAX as usize) as u16, 2),
        active,
    )
}

pub fn render_tab_bar(frame: &mut Frame, area: Rect, state: &AppState, theme: &Theme) {
    let active = visible_tab(state.agents.dock_tab);
    let items = tabs(active, area.width.into(), area.height.into());
    let rule = area.height >= 2 && items.iter().all(|tab| tab.row == 0);
    let buffer = frame.buffer_mut();
    let ascii = std::env::var_os("NIT_ASCII_FALLBACK").is_some();
    if rule {
        for x in area.left()..area.right() {
            buffer
                .get_mut(x, area.y + 1)
                .set_char(if ascii { '-' } else { '─' })
                .set_fg(theme.border);
        }
    }
    for tab in items {
        let x = area.x + tab.x as u16;
        let style = if tab.target == active {
            let accent = Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD);
            if rule {
                for i in 0..tab.label.width() as u16 {
                    buffer
                        .get_mut(x + i, area.y + 1)
                        .set_char(if ascii { '=' } else { '━' })
                        .set_fg(theme.accent);
                }
                accent
            } else {
                accent
                    .bg(theme.selection_bg)
                    .add_modifier(Modifier::UNDERLINED)
            }
        } else {
            theme.status_idle_style()
        };
        buffer.set_string(x, area.y + tab.row as u16, tab.label, style);
    }
}

pub(super) fn footer_line(
    state: &AppState,
    width: usize,
    theme: &Theme,
    empty: bool,
    selected: Option<super::RosterSelectableRow>,
) -> Line<'static> {
    use super::RosterSelectableRow::*;
    use AgentOpsTab::*;
    let hints: &[(&str, &str)] = match state.agents.dock_tab {
        _ if empty => &[("Tab", "next"), ("Shift+Tab", "previous")],
        Roster => match selected {
            Some(Backend { backend }) if super::roster_backend_is_expanded(state, backend) => &[
                ("j/k", "move"),
                ("Enter", "collapse"),
                ("Space", "toggle"),
                ("Tab", "tabs"),
            ],
            Some(Backend { .. }) => &[
                ("j/k", "move"),
                ("Enter", "expand"),
                ("Space", "toggle"),
                ("Tab", "tabs"),
            ],
            Some(Agent { .. }) if state.agents.roster_tree_selected.is_some() => &[
                ("j/k", "move"),
                ("Enter", "choose"),
                ("h", "back"),
                ("Tab", "tabs"),
            ],
            Some(Agent { agent_idx }) => {
                let agent = &state.agents.agents[agent_idx];
                if super::is_any_clone_agent_id(&agent.id) || !agent.supports_swarm_priority() {
                    &[("j/k", "move"), ("Enter", "chat"), ("Tab", "tabs")]
                } else if super::roster_table::has_options(state, agent) {
                    &[
                        ("j/k", "move"),
                        ("Space", "priority"),
                        ("Enter", "chat"),
                        ("l", "options"),
                        ("c", "reset"),
                        ("Tab", "tabs"),
                    ]
                } else {
                    &[
                        ("j/k", "move"),
                        ("Space", "priority"),
                        ("Enter", "chat"),
                        ("c", "reset"),
                        ("Tab", "tabs"),
                    ]
                }
            }
            None => &[("Tab", "tabs")],
        },
        Missions => &[
            ("j/k", "move"),
            ("Enter", "chat"),
            ("n", "new"),
            ("Tab", "tabs"),
        ],
        Evidence => &[
            ("j/k", "move"),
            ("Enter", "open"),
            ("r", "history"),
            ("Tab", "tabs"),
        ],
        Mcp => &[
            ("r", "reconnect"),
            ("s", "start"),
            ("x", "stop"),
            ("j/k", "scroll"),
            ("Tab", "tabs"),
        ],
        Alerts => &[("j/k", "move"), ("Enter", "chat"), ("Tab", "tabs")],
        Dag | Diagnostics | Patch => &[("j/k", "scroll"), ("Tab", "tabs"), ("Enter", "chat")],
        Scratchpad => &[
            ("Ctrl+S", "save"),
            ("Tab", "tabs"),
            ("Ctrl+A", "all"),
            ("Ctrl+C", "copy"),
        ],
    };
    let mut right = Vec::new();
    let mut reserved = 0;
    if state.agents.dock_tab == Scratchpad {
        let notes = state.notes_buffer();
        // Leave room for the save shortcut before adding contextual details.
        if notes.is_dirty() && width >= 21 {
            right.push(Span::styled(
                "Unsaved",
                Style::default().fg(theme.diff_modified),
            ));
            reserved += 9;
        }
        let pos = format!("Ln {}  Col {}", notes.cursor.line + 1, notes.cursor.col + 1);
        if width >= reserved + pos.len() + 22 {
            right.push(Span::styled(format!("  {pos}"), theme.status_idle_style()));
            reserved += pos.len() + 2;
        }
    }
    let key_style = Style::default()
        .fg(theme.title)
        .add_modifier(Modifier::BOLD);
    let mut spans = Vec::with_capacity(3 * hints.len());
    let mut used = 0;
    for &(key, action) in hints {
        if key == "c"
            && !matches!(selected, Some(Agent{agent_idx}) if super::roster_reset_available(state,agent_idx))
        {
            continue;
        }
        let gap = if used == 0 { 0 } else { 2 };
        let cells = gap + key.len() + 1 + action.len();
        if used + cells + reserved > width {
            continue;
        }
        if gap > 0 {
            spans.push(Span::raw("  "));
        }
        spans.push(Span::styled(key, key_style));
        spans.push(Span::styled(
            format!(" {action}"),
            theme.status_idle_style(),
        ));
        used += cells;
    }
    if !right.is_empty() {
        let padding = width - used - right.iter().map(Span::width).sum::<usize>();
        spans.push(Span::raw(" ".repeat(padding)));
        spans.extend(right);
    }
    Line::from(spans)
}

#[test]
fn tab_strip_keeps_selection_and_mouse_targets_inside_the_pane() {
    for (active, _) in TABS {
        for height in 0..=2 {
            for width in 0..=110 {
                let area = Rect::new(0, 0, width as u16, height as u16);
                let parts = tabs(active, width, height);
                let mut ends = [0; 2];
                let mut selected = 0;
                for tab in &parts {
                    assert!(tab.row < height && tab.x >= ends[tab.row]);
                    ends[tab.row] = tab.x + tab.label.width();
                    assert!(ends[tab.row] <= width);
                    selected += usize::from(tab.target == active);
                    for col in [tab.x, ends[tab.row] - 1] {
                        assert_eq!(tab_at(col, tab.row, area, active), Some(tab.target));
                    }
                }
                assert_eq!(selected, usize::from(width > 0 && height > 0));
                if height == 2 && width >= 31 {
                    assert!(parts
                        .iter()
                        .map(|tab| tab.target)
                        .eq(TABS.map(|(target, _)| target)));
                }
            }
        }
    }
}

#[test]
fn footer_only_shows_complete_relevant_controls() {
    let mut state = super::tests::roster_state(false);
    for (active, _) in TABS {
        state.agents.dock_tab = active;
        let full = footer_line(&state, 120, &Theme::default(), false, None).to_string();
        assert!(full.matches("j/k").count() <= 1);
        for width in 0..80 {
            let line = footer_line(&state, width, &Theme::default(), false, None);
            assert!(line.width() <= width);
            for hint in line.to_string().split("  ") {
                assert!(full.contains(hint));
            }
        }
    }
}
