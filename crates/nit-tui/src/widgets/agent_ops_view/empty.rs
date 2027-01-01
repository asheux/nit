//! Empty views have one action. Keep its hit area with the exact rows painted
//! so clicks in the whitespace below it cannot activate it.
use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Action {
    NewMission,
    Chat,
    SavedRuns,
    Tab(AgentOpsTab),
}

pub(super) struct Button {
    pub action: Action,
    pub row: usize,
    pub cols: std::ops::Range<usize>,
}

struct Panel {
    title: &'static str,
    detail: &'static str,
    art: [&'static str; 4],
    key: &'static str,
    label: &'static str,
    action: Action,
}

fn panel(state: &AppState) -> Option<Panel> {
    use AgentOpsTab::*;
    let agents = &state.agents;
    Some(match agents.dock_tab {
        Missions => Panel {
            title: "No missions yet",
            detail: "Create a mission to track work and results.",
            art: ["╭─────╮", "│ ◇ ─ │", "│ ○ ─ │", "╰─────╯"],
            key: "n",
            label: "New mission",
            action: Action::NewMission,
        },
        Dag => {
            let selected = agents.selected_context_mission();
            let solo = agents
                .missions
                .iter()
                .any(|m| Some(m.id.as_str()) == selected && !m.swarm);
            let other = agents
                .missions
                .iter()
                .any(|m| m.swarm && Some(m.id.as_str()) != selected);
            let (title, detail) = if solo {
                ("Solo mission", "Only team missions have a task graph.")
            } else if selected.is_some() {
                ("No graph yet", "Check Agent Chat for mission progress.")
            } else if other {
                (
                    "No team selected",
                    "Choose a team mission to see its dependencies.",
                )
            } else {
                (
                    "Task dependencies",
                    "Use @swarm to start a team and see task order.",
                )
            };
            let (key, label, action) = if other {
                ("Left", "Missions", Action::Tab(Missions))
            } else {
                ("Enter", "Agent Chat", Action::Chat)
            };
            Panel {
                title,
                detail,
                art: ["   ╭──○", "◇──┤   ", "   ├──○", "   ╰──○"],
                key,
                label,
                action,
            }
        }
        Evidence => Panel {
            title: "No artifacts yet",
            detail: "Prompts, replies and patches will appear here.",
            art: [" ╭───╮ ", " │ ─ │ ", "╭┴───┴╮", "╰─────╯"],
            key: "r",
            label: "Saved runs",
            action: Action::SavedRuns,
        },
        Alerts => Panel {
            title: "No alerts",
            detail: "Agent activity and warnings will appear here.",
            art: ["╭─────╮", "│  ✓  │", "│     │", "╰─────╯"],
            key: "Tab",
            label: "Diagnostics",
            action: Action::Tab(Diagnostics),
        },
        _ => return None,
    })
}

pub(super) fn document(state: &AppState, width: usize, theme: &Theme) -> Document {
    let Some(p) = panel(state) else {
        return Document::default();
    };
    let height = state.agents.ops_viewport_height;
    let roomy = (height == 0 || height >= 7) && width >= 36;
    let art = roomy && width >= 50 && arrow_glyph() == ARROW_PRIMARY;
    let left = if art {
        13
    } else if width >= 22 {
        2
    } else {
        0
    };
    let available = width.saturating_sub(left);
    let ink = if state.agents.dock_tab == AgentOpsTab::Alerts {
        theme.success
    } else {
        theme.accent
    };
    let mut lines = Vec::new();
    if roomy {
        lines.push(Line::default());
    }
    let prefix = |i: usize| {
        if art && i < p.art.len() {
            Span::styled(format!("   {}   ", p.art[i]), Style::default().fg(ink))
        } else {
            Span::raw(" ".repeat(left))
        }
    };
    if height != 1 {
        lines.push(Line::from(vec![
            prefix(0),
            Span::styled(
                fit_left(p.title, available).trim_end().to_owned(),
                Style::default()
                    .fg(theme.foreground)
                    .add_modifier(Modifier::BOLD),
            ),
        ]));
    }
    let detail = wrap_cell_text(p.detail, available.saturating_sub(1));
    if height == 0 || height > lines.len() + detail.len() {
        for (i, row) in detail.iter().enumerate() {
            lines.push(Line::from(vec![
                prefix(i + 1),
                Span::styled(row.clone(), theme.status_idle_style()),
            ]));
        }
    }
    if roomy {
        lines.push(Line::from(prefix(lines.len() - 1)));
    }
    let mut spans = vec![prefix(lines.len().saturating_sub(usize::from(roomy)))];
    let key = format!(" {} ", p.key);
    if key.len() <= available {
        spans.push(Span::styled(
            key.clone(),
            Style::default()
                .bg(ink)
                .fg(theme.background)
                .add_modifier(Modifier::BOLD),
        ));
        if key.len() + p.label.len() < available {
            spans.push(Span::styled(
                format!(" {}", p.label),
                Style::default().fg(ink),
            ));
        }
    }
    let action = Line::from(spans);
    let button = Button {
        row: lines.len(),
        cols: left..action.width(),
        action: p.action,
    };
    lines.push(action);
    Document {
        rows: lines.iter().map(ToString::to_string).collect(),
        styled: lines,
        button: Some(button),
        roster: None,
    }
}

#[test]
fn compact_empty_actions_fit_and_keep_exact_mouse_targets() {
    let mut state = super::tests::roster_state(false);
    let theme = Theme::default();
    for (tab, action) in [
        (AgentOpsTab::Missions, Action::NewMission),
        (AgentOpsTab::Dag, Action::Chat),
        (AgentOpsTab::Evidence, Action::SavedRuns),
        (AgentOpsTab::Alerts, Action::Tab(AgentOpsTab::Diagnostics)),
    ] {
        state.agents.dock_tab = tab;
        for height in [1, 2, 4, 7, 30] {
            state.agents.ops_viewport_height = height;
            for width in 18..=96 {
                let doc = super::document(&state, None, width, &theme);
                let b = doc.button.as_ref().unwrap();
                assert!(doc.rows.len() <= height && b.row < height);
                assert!(doc.styled.iter().all(|line| line.width() <= width));
                assert_eq!(doc.action_at(b.row, b.cols.start), Some(action));
                assert_eq!(doc.action_at(b.row, b.cols.end - 1), Some(action));
                assert_eq!(doc.action_at(b.row, b.cols.end), None);
                assert_eq!(doc.action_at(b.row + 1, b.cols.start), None);
            }
        }
    }
}
