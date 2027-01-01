//! A completed turn keeps its answer in the transcript. Only the action
//! printed in its header opens the original, unformatted message.
use super::*;
use nit_core::state::{ConsoleAction, ReplyTone, TurnOutcome};
use unicode_segmentation::UnicodeSegmentation;

fn failed(msg: &AgentMessage, artifact: Option<usize>) -> Option<String> {
    match msg.turn.as_ref().map(|t| t.outcome) {
        Some(TurnOutcome::Failed) => Some(
            nit_core::agent_bus::provider_failure_reason(&msg.text).unwrap_or_else(|| {
                if artifact.is_some() {
                    "Failed · open Artifacts for details".into()
                } else {
                    "Failed · see Agent Ops → Diag".into()
                }
            }),
        ),
        Some(TurnOutcome::Aborted) => Some("Aborted locally · stop requested".into()),
        _ => None,
    }
}

/// Only fold successful internal work. A failure must remain visible even
/// when the rest of the mission has produced a summary.
pub(super) fn work_kind(state: &AppState, msg: &AgentMessage) -> Option<&'static str> {
    let src = msg.agent_id.as_deref()?;
    if !state.station_chat_center()
        || src == "swarm"
        || crate::swarm::is_chat_clone_agent_id(src)
        || matches!(
            msg.turn.as_ref().map(|t| t.outcome),
            Some(TurnOutcome::Failed | TurnOutcome::Aborted)
        )
    {
        return None;
    }
    match msg.kind.as_deref() {
        Some("plan") => Some("Plan"),
        Some("compile-retry") => None,
        Some(
            "synth"
            | "broadcast-reply"
            | "nit-skills"
            | "nit-tools"
            | "followup-history"
            | "multipane-system"
            | crate::swarm::SYSTEM_ALERT_KIND,
        ) => None,
        _ if crate::intake::parse_intake_lane_id(src).is_some() => Some("Intake"),
        _ if src.contains(SWARM_CLONE_INFIX)
            || msg.mission_id.as_deref().is_some_and(|mid| {
                state.agents.missions.iter().any(|m| m.id == mid && m.swarm)
            }) =>
        {
            Some("Worker")
        }
        _ => None,
    }
}

pub(super) fn updates(first: usize, count: usize, open: bool, width: usize) -> ThreadRow {
    let arrow = if open { "▾" } else { "▸" };
    let plural = if count == 1 { "" } else { "s" };
    let label = format!("{arrow} {count} team update{plural}");
    let text = if width >= label.width() + 10 {
        format!("  {label}  Ctrl+O")
    } else {
        fit(&label, width)
    };
    ThreadRow {
        text,
        kind: ThreadRowKind::TeamUpdates {
            first,
            pages: Vec::new(),
        },
    }
}

pub(super) fn rows(
    state: &AppState,
    msg: &AgentMessage,
    width: usize,
    artifact: Option<usize>,
) -> Vec<ThreadRow> {
    let src = msg.agent_id.as_deref().unwrap_or("Agent");
    let clone = swarm_clone_label(src);
    let agent = clone
        .as_deref()
        .or_else(|| state.agents.agents_get(src).map(|a| a.role.trim()))
        .filter(|name| !name.is_empty())
        .unwrap_or(src);
    let elapsed = msg
        .turn
        .as_ref()
        .and_then(|turn| turn.elapsed_ms)
        .map(|ms| {
            if ms < 1000 {
                "<1s".into()
            } else {
                format_duration_compact(Duration::from_millis(ms))
            }
        });
    if msg.kind.as_deref() == Some("compile-retry") && msg.turn.is_none() {
        return vec![header(
            &format!("  ↳ Compile retry · {agent}"),
            None,
            width,
            artifact,
        )];
    }
    if let Some(kind) = work_kind(state, msg) {
        let indent = if width < super::breather::WIDE_TURN {
            ""
        } else {
            "    "
        };
        let label = if clone.is_some() {
            format!("{indent}↳ {agent}")
        } else {
            format!("{indent}↳ {kind} · {agent}")
        };
        let mut rows = vec![header(&label, elapsed.as_deref(), width, artifact)];
        if let Some(note) = msg.turn.as_ref().and_then(|t| t.team_update.as_deref()) {
            super::progress::append_finished(&mut rows, agent, note, width);
        }
        return rows;
    }
    let mut rows = if state.multipane.is_some() {
        let outcome = match msg.turn.as_ref().map(|turn| turn.outcome) {
            Some(TurnOutcome::Failed) => "Failed",
            Some(TurnOutcome::Aborted) => "Aborted",
            _ => "Done",
        };
        let name =
            crate::multipane::agent_id::parse_pane_agent_id(agent).map_or(agent, |(base, _)| base);
        // Keep the original visible even when the grid only affords two
        // short lines. Reserve room for elapsed time before fitting the name.
        let status = elapsed
            .as_ref()
            .map_or_else(|| outcome.to_owned(), |t| format!("{outcome} {t}"));
        let label = format!("◆ {name} · {status}");
        let action = if width >= 25 { 12 } else { 6 };
        if label.width() + action <= width {
            vec![header(&label, None, width, artifact)]
        } else {
            vec![
                header(&format!("◆ {name}"), None, width, artifact),
                notice(&status, width),
            ]
        }
    } else {
        let label = if msg.kind.as_deref() == Some("synth") {
            format!("  ◆ Team summary · {agent}")
        } else {
            format!("  ◆ {agent}")
        };
        vec![header(&label, elapsed.as_deref(), width, artifact)]
    };
    if state.multipane.is_some() && width < 60 {
        return rows;
    }
    if let Some(reason) = failed(msg, artifact) {
        let (mut prefix, indent) = if width >= 16 {
            ("  ↳ ", "    ")
        } else {
            ("", "")
        };
        for line in wrap_visual_line(&reason, width.saturating_sub(indent.len())) {
            rows.push(notice(&format!("{prefix}{line}"), width));
            prefix = indent;
        }
    } else {
        let (body, truncated) = reply::body(&msg.text, width);
        if body.is_empty() && !truncated {
            rows.push(notice("  No reply text", width));
        }
        rows.extend(body);
        if truncated {
            rows.push(header("  … Full reply", None, width, artifact));
        }
    }
    rows
}

fn notice(text: &str, width: usize) -> ThreadRow {
    ThreadRow {
        text: fit(text, width),
        kind: ThreadRowKind::StatusSubRow,
    }
}

pub(super) fn fit(text: &str, width: usize) -> String {
    let mut left = width;
    text.graphemes(true)
        .filter(|s| !s.chars().any(char::is_control))
        .take_while(|g| {
            if let Some(rest) = left.checked_sub(g.width()) {
                left = rest;
                true
            } else {
                false
            }
        })
        .collect()
}

fn header(name: &str, elapsed: Option<&str>, width: usize, artifact: Option<usize>) -> ThreadRow {
    let width = width.max(1);
    let action = match (artifact, width) {
        (None, _) => "",
        (_, 25..) => "[Artifacts]",
        (_, 11..) => "[Art]",
        _ => "…",
    };
    let room = width.saturating_sub(action.width() + usize::from(!action.is_empty()));
    let mut text = fit(if room < 8 { name.trim_start() } else { name }, room);
    let label_end = text.len();
    let used = text.width();
    let time = elapsed
        .filter(|s| used + s.width() + 3 <= room)
        .unwrap_or("");
    if !action.is_empty() || !time.is_empty() {
        let gap = if time.is_empty() || action.is_empty() {
            ""
        } else {
            "  "
        };
        text.push_str(&" ".repeat(width - used - time.width() - gap.len() - action.width()));
        text.push_str(time);
        text.push_str(gap);
        text.push_str(action);
    }
    ThreadRow {
        text,
        kind: ThreadRowKind::FinishedBand {
            artifact,
            label_end,
        },
    }
}

fn action_start(text: &str) -> usize {
    ["[Artifacts]", "[Art]", "…"]
        .iter()
        .find_map(|label| text.strip_suffix(label))
        .map_or(text.len(), str::len)
}

pub(super) fn line(text: &str, label_end: usize, action: bool, theme: &Theme) -> Line<'static> {
    let start = if action {
        action_start(text)
    } else {
        text.len()
    };
    let name = &text[..label_end];
    let style = if name.trim_start().starts_with('◆') {
        Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD)
    } else {
        theme.status_idle_style()
    };
    Line::from(vec![
        Span::styled(name.to_owned(), style),
        Span::styled(text[label_end..start].to_owned(), theme.status_idle_style()),
        Span::styled(
            text[start..].to_owned(),
            theme.status_idle_style().add_modifier(Modifier::UNDERLINED),
        ),
    ])
}

pub(super) fn body_line(text: &str, spans: &[(usize, ReplyTone)], theme: &Theme) -> Line<'static> {
    let normal = Style::default().fg(theme.foreground);
    let accent = normal.fg(theme.accent);
    let mut start = 0;
    let spans = spans.iter().map(|&(end, tone)| {
        let style = match tone {
            ReplyTone::Plain => normal,
            ReplyTone::Strong => normal.fg(theme.hl.heading).add_modifier(Modifier::BOLD),
            ReplyTone::Heading => accent.add_modifier(Modifier::BOLD),
            ReplyTone::Code => normal.fg(theme.hl.string).bg(user_prompt_bg(theme)),
            ReplyTone::Link => normal.fg(theme.hl.link).add_modifier(Modifier::UNDERLINED),
            ReplyTone::InlineCode => accent.bg(user_prompt_bg(theme)),
            ReplyTone::Accent => accent,
            ReplyTone::Muted => theme.status_idle_style(),
        };
        let span = Span::styled(text[start..end].to_owned(), style);
        start = end;
        span
    });
    Line::from(spans.collect::<Vec<_>>())
}

pub(super) fn remember(state: &mut AppState, row: &ThreadRow, line: usize, area: Rect, y: u16) {
    let (start, action) = match row.kind {
        ThreadRowKind::FinishedBand {
            artifact: Some(idx),
            ..
        } => (
            row.text[..action_start(&row.text)].width(),
            ConsoleAction::Artifact(idx),
        ),
        ThreadRowKind::TeamUpdates { first, ref pages } => {
            // The specific page buttons take precedence over the disclosure.
            for (range, page) in pages {
                let start = row.text[..range.start].width() as u16;
                let end = row.text[..range.end].width() as u16;
                state.agents.console_rows_cache.remember_button(
                    area.x + start..area.x + end,
                    y,
                    line,
                    ConsoleAction::UpdatePage(*page),
                );
            }
            (0, ConsoleAction::TeamUpdates(first))
        }
        _ => return,
    };
    state.agents.console_rows_cache.remember_button(
        area.x + start as u16..area.x + row.text.width() as u16,
        y,
        line,
        action,
    );
}

#[test]
fn header_and_action_fit_even_in_narrow_panes() {
    for width in 1..85 {
        let row = header("  ◆ 分析-agent", Some("2s"), width, Some(42));
        assert_eq!(row.text.width(), width);
        assert!(action_start(&row.text) < row.text.len());
        assert!(matches!(
            row.kind,
            ThreadRowKind::FinishedBand {
                artifact: Some(42),
                ..
            }
        ));
        if width >= 25 {
            assert!(row.text.contains('分'));
        }
    }
}
