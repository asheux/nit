//! The setup rows share one cell layout for drawing, selection and clicks.
use super::{fit_left, fit_right, roster_backend_group_for_agent, roster_backend_group_label};
use crate::theme::Theme;
use nit_core::{AgentLaneKind, AgentStatus, AppState};
use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
};

pub(super) const BACKEND_COUNT: usize = 4;

#[derive(Clone, Copy)]
struct Backend {
    kind: AgentLaneKind,
    available: bool,
    running: usize,
    waiting: usize,
    errors: usize,
}

fn inventory(state: &AppState) -> [Backend; BACKEND_COUNT] {
    use AgentLaneKind::*;
    let agents = &state.agents;
    let mut rows = [
        (Codex, agents.codex_cli_available),
        (Claude, agents.claude_cli_available),
        (Gemini, agents.gemini_cli_available),
        (Mock, true),
    ]
    .map(|(kind, available)| Backend {
        kind,
        available,
        running: 0,
        waiting: 0,
        errors: 0,
    });
    for agent in &agents.agents {
        let row = match roster_backend_group_for_agent(agent) {
            Codex => &mut rows[0],
            Claude => &mut rows[1],
            Gemini => &mut rows[2],
            Mock => &mut rows[3],
            Unknown => continue,
        };
        row.available = true;
        match agent.status {
            AgentStatus::Running => row.running += 1,
            AgentStatus::Waiting => row.waiting += 1,
            AgentStatus::Error => row.errors += 1,
            AgentStatus::Idle => {}
        }
    }
    rows
}

impl Backend {
    fn status(self, theme: &Theme) -> (String, Style) {
        let muted = theme.status_idle_style();
        if !self.available {
            ("Not found".into(), muted)
        } else if self.kind == AgentLaneKind::Gemini {
            ("View only".into(), muted.fg(theme.hl.link))
        } else if self.running > 0 {
            (format!("{} running", self.running), theme.status_ok_style())
        } else if self.waiting > 0 {
            (
                format!("{} waiting", self.waiting),
                theme.status_warn_style(),
            )
        } else if self.errors > 0 {
            ("Error".into(), muted.fg(theme.error))
        } else {
            ("Idle".into(), muted)
        }
    }
}

/// Keep Activity and the model table's Status on the same right edge.
pub(super) fn inset(width: usize) -> usize {
    usize::from(width >= 22)
}

/// Collapse availability into status before the columns would collide.
/// Reserve enough space for a four-digit count and the activity label.
fn backend_line(row: Option<Backend>, width: usize, ascii: bool, theme: &Theme) -> Line<'static> {
    let heading = theme.status_idle_style().add_modifier(Modifier::BOLD);
    let wide = width >= 36;
    let inset = inset(width);
    let space = width.saturating_sub(inset * 2);
    let mut parts = vec![Span::raw(" ".repeat(inset))];
    let name_end = if wide {
        // Leave room for both "Availability" and "1000 running".
        (space.saturating_sub(12) / 2).clamp(8, space - 25)
    } else {
        space.min(8)
    };
    let (name, name_style) = match row {
        None => ("Backend", heading),
        Some(backend) => (
            roster_backend_group_label(backend.kind),
            if backend.available {
                Style::default()
                    .fg(theme.foreground)
                    .add_modifier(Modifier::BOLD)
            } else {
                theme.status_idle_style()
            },
        ),
    };
    parts.push(Span::styled(fit_left(name, name_end), name_style));
    let mut remaining = space - name_end;
    if wide {
        let (marker, label, color) = match row {
            None => ("", "Availability", theme.muted),
            Some(b) if b.kind == AgentLaneKind::Mock => {
                (if ascii { "+ " } else { "◆ " }, "Built-in", theme.hl.link)
            }
            Some(b) if b.available => (if ascii { "+ " } else { "● " }, "Available", theme.success),
            _ => (if ascii { "- " } else { "○ " }, "Not found", theme.muted),
        };
        parts.push(Span::styled(marker, Style::default().fg(color)));
        parts.push(Span::styled(
            label,
            if row.is_some() {
                theme.status_idle_style()
            } else {
                heading
            },
        ));
        remaining -= label.len() + if marker.is_empty() { 0 } else { 2 };
    }
    let (mut status, style) = match row {
        None => (if wide { "Activity" } else { "Status" }.to_owned(), heading),
        Some(b) if wide && !b.available => (
            if ascii { "-" } else { "—" }.to_owned(),
            theme.status_idle_style(),
        ),
        Some(b) => b.status(theme),
    };
    if remaining < status.len() {
        status = match status.as_str() {
            "View only" => "View".into(),
            "Not found" => "Missing".into(),
            _ => status
                .replace(" running", " run")
                .replace(" waiting", " wait"),
        };
    }
    parts.push(Span::styled(fit_right(&status, remaining), style));
    Line::from(parts)
}

pub(super) fn setup(state: &AppState, width: usize, theme: &Theme) -> Vec<Line<'static>> {
    let ascii = std::env::var_os("NIT_ASCII_FALLBACK").is_some();
    let width = width.min(240);
    let mut lines = Vec::with_capacity(BACKEND_COUNT + 4);
    lines.push(backend_line(None, width, ascii, theme));
    for row in inventory(state) {
        lines.push(backend_line(Some(row), width, ascii, theme));
    }
    let divider = if ascii { "-" } else { "─" };
    let inset = usize::from(width >= 2);
    lines.push(Line::styled(
        format!("{}{}", " ".repeat(inset), divider.repeat(width - 2 * inset)),
        Style::default().fg(theme.border),
    ));
    for choice in [RosterChoice::Template, RosterChoice::Mission] {
        lines.push(choice.styled(state, width, ascii, theme));
    }
    lines
}

#[derive(Clone, Copy)]
pub(crate) enum RosterChoice {
    Template,
    Mission,
}

#[derive(Clone, Copy)]
struct OptionCell {
    start: usize,
    label: &'static str,
    target: &'static str,
    selected: bool,
    radio: bool,
}

impl OptionCell {
    fn end(self) -> usize {
        self.start + self.label.len() + if self.radio { 2 } else { 0 }
    }
}

impl RosterChoice {
    // Both rows use the longest label in each column. A click on a radio
    // marker or its label picks the option; the gap between columns is inert.
    fn cells(self, state: &AppState, width: usize) -> (&'static str, Vec<OptionCell>) {
        let (title, short_title, current, options): (_, _, _, &[(&str, &str, &str)]) = match self {
            Self::Template => (
                "Template",
                "Tpl",
                &state.agents.swarm_default_template,
                &[
                    ("Lab", "Lab", "lab"),
                    ("Parallel", "Par", "parallel"),
                    ("Bulk", "Bulk", "bulk"),
                ],
            ),
            Self::Mission => (
                "Mission",
                "Kind",
                &state.agents.swarm_default_mission,
                &[
                    ("Auto", "Auto", "auto"),
                    ("General", "Gen", "general"),
                    ("Research", "Res", "research"),
                    ("Computational", "Comp", "computational-research"),
                ],
            ),
        };
        let selected = options
            .iter()
            .position(|o| current.eq_ignore_ascii_case(o.2))
            .unwrap_or(0);
        if width < 18 {
            // Even if the four abbreviations won't fit, every option is
            // reachable by clicking the visible choice to cycle.
            let label = options[selected].1;
            let (title, start) = if width >= 13 {
                (title, 9)
            } else if width >= 9 {
                (short_title, 5)
            } else {
                ("", 0)
            };
            return (
                title,
                vec![OptionCell {
                    start,
                    label: &label[..label.len().min(width - start)],
                    target: options[(selected + 1) % options.len()].2,
                    selected: true,
                    radio: false,
                }],
            );
        }
        let (title, first, sizes, radio) = match width {
            55.. => (title, 11, [4, 8, 8, 13], true),
            48.. => (title, 10, [4, 8, 8, 7], true),
            45.. => (title, 10, [4, 8, 8, 4], true),
            40.. => (title, 10, [4, 8, 8, 7], false),
            37.. => (title, 11, [4, 3, 4, 4], true),
            27.. => (title, 9, [4, 3, 4, 4], false),
            23.. => (short_title, 5, [4, 3, 4, 4], false),
            _ => ("", 0, [4, 3, 4, 4], false),
        };
        let marker = if radio { 2 } else { 0 };
        let spare = width - first - sizes.iter().sum::<usize>() - 4 * marker;
        let gap = (spare / 3).clamp(1, 6);
        let mut start = first;
        let mut cells = Vec::with_capacity(options.len());
        for (i, &(full, short, target)) in options.iter().enumerate() {
            cells.push(OptionCell {
                start,
                label: if full.len() <= sizes[i] {
                    full
                } else if sizes[i] == 7 {
                    "Compute"
                } else {
                    short
                },
                target,
                selected: i == selected,
                radio,
            });
            start += sizes[i] + marker + gap;
        }
        (title, cells)
    }

    pub(crate) fn hit(self, state: &AppState, col: usize, width: usize) -> Option<&'static str> {
        self.cells(state, width)
            .1
            .into_iter()
            .find(|c| (c.start..c.end()).contains(&col))
            .map(|cell| cell.target)
    }

    pub(super) fn styled(
        self,
        state: &AppState,
        width: usize,
        ascii: bool,
        theme: &Theme,
    ) -> Line<'static> {
        let (title, cells) = self.cells(state, width);
        let mut spans = Vec::with_capacity(9);
        let mut pos = 0;
        if !title.is_empty() {
            let indent = usize::from(cells[0].start >= 10);
            spans.push(Span::styled(
                format!("{}{title}", " ".repeat(indent)),
                theme.status_idle_style(),
            ));
            pos = title.len() + indent;
        }
        for cell in cells {
            spans.push(Span::raw(" ".repeat(cell.start - pos)));
            let style = if cell.selected {
                let style = Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD);
                if cell.radio {
                    style
                } else {
                    style.add_modifier(Modifier::UNDERLINED)
                }
            } else {
                Style::default().fg(theme.muted)
            };
            let marker = match (cell.radio, cell.selected, ascii) {
                (false, _, _) => "",
                (true, true, false) => "● ",
                (true, false, false) => "○ ",
                (true, true, true) => "* ",
                (true, false, true) => "- ",
            };
            spans.push(Span::styled(format!("{marker}{}", cell.label), style));
            pos = cell.end();
        }
        Line::from(spans)
    }
}
