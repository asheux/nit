//! Live, workspace-local proof view. The radial pattern identifies a specific
//! record. Only a checker verdict controls the center symbol and color.
mod detail;
mod seal;

use crate::{theme::Theme, widgets::text_utils::truncate_with_ellipsis};
use crossterm::event::{KeyCode, KeyEvent};
use nit_core::{
    AppState, GateMonitorSubView, PaneId, VerificationPanel, VerificationRecord,
    VerificationVerdict,
};
use ratatui::{
    layout::{Position, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph},
    Frame,
};
use unicode_width::UnicodeWidthStr;

fn active(state: &AppState) -> bool {
    state.gate_monitor_sub_view == GateMonitorSubView::Verification
}

fn selected(panel: &VerificationPanel) -> Option<&VerificationRecord> {
    // Drill-down alone never revives an invalidated result. A mission's
    // report is a historical snapshot and cannot stand in for the watcher.
    let id = panel.selected.or(panel.current)?;
    panel
        .history
        .iter()
        .find(|r| r.id == id)
        .map(|r| r.as_ref())
}

fn verdict(v: VerificationVerdict, theme: &Theme) -> (char, &'static str, Color) {
    match v {
        VerificationVerdict::Verified => ('✓', "VERIFIED", theme.success),
        VerificationVerdict::Counterexample => ('×', "COUNTEREXAMPLE", theme.error),
        VerificationVerdict::Inconclusive => ('?', "INCONCLUSIVE", theme.warning),
    }
}

fn short_id(digest: &str) -> String {
    digest.chars().take(12).collect()
}

fn title(record: &VerificationRecord) -> &str {
    if record.verdict == VerificationVerdict::Inconclusive {
        return &record.reason;
    }
    if let Some(c) = record.properties.first() {
        if !c.description.is_empty() && c.harness_assertion {
            return &c.description;
        }
        if !c.property.is_empty() {
            return &c.property;
        }
    }
    &record.reason
}

fn inner(area: Rect) -> Rect {
    Block::default().borders(Borders::ALL).inner(area)
}

fn row(area: Rect, offset: u16) -> Rect {
    Rect::new(
        area.x,
        area.y + offset.min(area.height),
        area.width,
        u16::from(offset < area.height),
    )
}

fn draw_line(frame: &mut Frame, rect: Rect, text: &str, style: Style) {
    if !rect.is_empty() {
        frame.render_widget(
            Paragraph::new(truncate_with_ellipsis(text, rect.width as usize)).style(style),
            rect,
        );
    }
}

fn timeline(area: Rect, panel: &VerificationPanel) -> Vec<(Rect, usize)> {
    if area.height < 6 || panel.history.is_empty() {
        return Vec::new();
    }
    let width = if area.width >= 42 { 9 } else { 6 };
    let count = panel.history.len().min(usize::from(area.width / width));
    if count == 0 {
        return Vec::new();
    }
    let first = panel
        .index()
        .saturating_sub(count / 2)
        .min(panel.history.len() - count);
    let x = area.x + (area.width - count as u16 * width) / 2;
    (0..count)
        .map(|i| {
            (
                Rect::new(x + i as u16 * width, area.bottom() - 3, width, 1),
                first + count - i - 1,
            )
        })
        .collect()
}

#[derive(Clone, Copy)]
enum Action {
    Older,
    Newer,
    Detail,
    Export,
    Live,
}

fn buttons(area: Rect, panel: &VerificationPanel) -> Vec<(Rect, &'static str, Action)> {
    if area.height < 3 {
        return Vec::new();
    }
    let mut actions = Vec::new();
    let wide = area.width >= 55;
    if !panel.history.is_empty() {
        actions.push((" ← ", Action::Older));
        actions.push((" → ", Action::Newer));
    }
    let label = match (
        panel.expanded,
        selected(panel).is_some(),
        panel.harness.is_some(),
    ) {
        (true, _, _) => " ↵ Back ",
        (_, true, _) if wide => " ↵ Evidence ",
        (_, true, _) => " ↵ View ",
        (_, false, false) => " ↵ Set up ",
        _ => " ↵ Scope ",
    };
    actions.push((label, Action::Detail));
    if selected(panel).is_some_and(|r| r.certificate.is_some()) {
        actions.push((
            if wide {
                " e Export JSON "
            } else if area.width < 30 {
                " e ↓"
            } else {
                " e JSON "
            },
            Action::Export,
        ));
    }
    if panel.selected.is_some() {
        actions.push((" l Live ", Action::Live));
    }
    let mut left = area.width;
    let mut placed = Vec::new();
    for (text, action) in actions {
        let w = text.width() as u16;
        if w <= left {
            placed.push((
                Rect::new(area.right() - left, area.bottom() - 1, w, 1),
                text,
                action,
            ));
            left -= w;
        }
    }
    for (r, _, _) in &mut placed {
        r.x += left / 2;
    }
    placed
}

pub(super) fn render(frame: &mut Frame, area: Rect, state: &mut AppState, theme: &Theme) {
    if area.is_empty() {
        return;
    }
    let panel = &state.verification;
    let record = selected(panel);
    let live = panel.running_since.is_some();
    let (symbol, label, color) = if let Some(r) = record {
        verdict(r.verdict, theme)
    } else if live {
        ('◌', "CHECKING", theme.accent)
    } else if panel.harness.is_some() {
        ('?', "INCONCLUSIVE", theme.warning)
    } else {
        ('◇', "SYNTAX ONLY", theme.accent)
    };
    let muted = Style::default().fg(theme.muted);
    let strong = Style::default().fg(color).add_modifier(Modifier::BOLD);
    let context = match record {
        Some(r) if r.mission.is_some() => "SWARM RUN",
        Some(r) if panel.current != Some(r.id) => "PAST RUN",
        Some(_) => "ON DISK",
        None if panel.harness.is_some() => "ON DISK",
        _ => "NO PROOF",
    };
    let right = match record {
        Some(r) => format!(" #{:03}  {} ms ", r.id, r.elapsed_ms),
        None if live => format!(" {} ", panel.checker),
        _ => String::new(),
    };
    let historical = record.is_some_and(|r| panel.current != Some(r.id));
    let tag = if historical && area.width < 32 {
        if area.width >= (label.len() + 7) as u16 {
            format!(" PAST {label} ")
        } else {
            format!(" PAST {symbol} ")
        }
    } else if area.width >= 38 {
        format!(" {symbol} {label} ")
    } else {
        format!(" {label} ")
    };
    let context = if historical && area.width < 32 {
        String::new()
    } else if area.width >= (tag.width() + context.width() + 2) as u16 {
        format!("  {context}")
    } else {
        String::new()
    };
    let gap = (area.width as usize).saturating_sub(tag.width() + context.width() + right.width());
    let mut header = vec![
        Span::styled(
            tag,
            Style::default()
                .fg(theme.background)
                .bg(color)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(context, muted),
    ];
    if gap > 0 {
        header.push(Span::styled(format!("{}{right}", " ".repeat(gap)), muted));
    }
    frame.render_widget(Paragraph::new(Line::from(header)), row(area, 0));
    if area.height < 2 {
        return;
    }

    let points = timeline(area, panel);
    let reserved = if !points.is_empty() {
        3
    } else {
        u16::from(area.height >= 3)
    };
    let mut body = Rect::new(
        area.x,
        area.y + 1,
        area.width,
        area.height.saturating_sub(1 + reserved),
    );
    let mut max_scroll = 0;
    if panel.expanded {
        let pad = u16::from(body.width >= 18);
        body.x += pad;
        body.width = body.width.saturating_sub(2 * pad);
        let mut lines = if record.is_none() && panel.harness.is_some() {
            let mut lines = vec![
                Line::styled(
                    format!(
                        "{} · unwind {} · {} s",
                        panel.checker, panel.unwind, panel.timeout_secs
                    ),
                    strong,
                ),
                Line::raw(format!(
                    "Harness   {}",
                    panel.harness.as_deref().unwrap_or_default()
                )),
            ];
            lines.extend(
                panel
                    .inputs
                    .iter()
                    .map(|s| Line::raw(format!("Source    {s}"))),
            );
            lines
        } else {
            detail::lines(record, body.width as usize, theme)
        };
        if let Some(note) = &panel.notice {
            let mut message = crate::widgets::picker_utils::wrap_text(note, body.width as usize)
                .into_iter()
                .map(|s| Line::styled(s, Style::default().fg(theme.accent)))
                .collect::<Vec<_>>();
            message.push(Line::raw(""));
            message.extend(lines);
            lines = message;
        }
        max_scroll = lines.len().saturating_sub(body.height as usize);
        let scroll = panel.scroll.min(max_scroll);
        frame.render_widget(
            Paragraph::new(lines).scroll((scroll.min(65535) as u16, 0)),
            body,
        );
        if max_scroll > 0 && area.width > 2 {
            let track = Rect::new(area.right() - 1, body.y, 1, body.height);
            let thumb = scroll * track.height.saturating_sub(1) as usize / max_scroll;
            for y in 0..track.height {
                draw_line(
                    frame,
                    row(track, y),
                    if y as usize == thumb { "█" } else { "│" },
                    muted,
                );
            }
        }
    } else {
        let mut info: Vec<(String, Style)> = Vec::new();
        if let Some(r) = record {
            let engine = r.checker.split(" (").next().unwrap_or(&r.checker);
            let scope = if r.inputs.len() == 2 {
                r.inputs
                    .iter()
                    .find(|(name, _)| name != &r.harness)
                    .map(|(name, _)| format!("{} + {name}", r.harness))
                    .unwrap_or_else(|| r.harness.clone())
            } else {
                r.harness.clone()
            };
            info.push((
                scope,
                Style::default()
                    .fg(theme.foreground)
                    .add_modifier(Modifier::BOLD),
            ));
            info.push((format!("{}  ·  {} files", engine, r.inputs.len()), muted));
            info.push((title(r).into(), strong));
            info.push((
                format!("Unwind {}  ·  {} s limit", r.unwind, r.timeout_secs),
                muted,
            ));
            if let Some(id) = &r.digest {
                info.push((format!("◇ {}", short_id(id)), muted));
            } else {
                info.push(("Export unavailable".into(), muted));
            }
        } else if let Some(harness) = &panel.harness {
            info.push((harness.clone(), strong));
            info.push((
                format!("{}  ·  {} files", panel.checker, panel.inputs.len() + 1),
                muted,
            ));
            info.push((
                format!("Unwind {}  ·  {} s limit", panel.unwind, panel.timeout_secs),
                muted,
            ));
            if !live {
                info.push(("Review saved inputs".into(), strong));
            }
        } else {
            info.push((
                "No harness selected".into(),
                Style::default()
                    .fg(theme.foreground)
                    .add_modifier(Modifier::BOLD),
            ));
            let sample = state.verification_status.as_deref().unwrap_or("No sample");
            let sample = sample.strip_prefix("Syntax sample · ").unwrap_or(sample);
            let sample = sample
                .split(" · no proof configured")
                .next()
                .unwrap_or(sample);
            for part in sample.split(" · ").take(3) {
                info.push((part.into(), muted));
            }
        }
        if !panel.missions.is_empty() {
            info.insert(
                0,
                (
                    format!("◌ {} swarm check(s)", panel.missions.len()),
                    Style::default().fg(theme.accent),
                ),
            );
        }
        if live && record.is_some() {
            info.insert(
                0,
                (
                    "◌ Rechecking on disk".to_owned(),
                    Style::default().fg(theme.accent),
                ),
            );
        }
        let size = body
            .height
            .saturating_sub(u16::from(body.height >= 9) * 2)
            .min((body.width.saturating_sub(21)) / 2)
            .min(15);
        let fingerprint = record.and_then(|r| r.digest.as_deref());
        let offset = if size >= 4 {
            let w = 2 * size + 1;
            let gutter = ((body.width - w) / 9).clamp(1, 6);
            let seal_area = Rect::new(body.x + gutter, body.y + (body.height - size) / 2, w, size);
            seal::render(frame, seal_area, fingerprint, symbol, color, theme);
            w + gutter * 2
        } else {
            u16::from(body.width > 12)
        };
        let info_area = Rect::new(
            body.x + offset,
            body.y,
            body.width.saturating_sub(offset + 1),
            body.height,
        );
        let spacing = if body.height >= 11 { 2 } else { 1 };
        let visible = info.len().min(usize::from(body.height.div_ceil(spacing)));
        let start = body
            .height
            .saturating_sub((visible as u16).saturating_sub(1) * spacing + 1)
            / 2;
        for (i, (s, style)) in info.iter().take(visible).enumerate() {
            draw_line(frame, row(info_area, start + i as u16 * spacing), s, *style);
        }
    }
    for (rect, i) in points {
        let item = &panel.history[i];
        let (mark, _, tone) = verdict(item.verdict, theme);
        let style = Style::default().fg(tone);
        let style = if record.is_some_and(|r| r.id == item.id) {
            style.bg(theme.selection_bg).add_modifier(Modifier::BOLD)
        } else {
            style
        };
        let tag = if rect.width >= 9 {
            format!(" {mark} #{:03} ", item.id)
        } else {
            format!(" {mark} {:02}", item.id)
        };
        draw_line(frame, rect, &tag, style);
        if i > 0 {
            draw_line(frame, Rect::new(rect.right() - 1, rect.y, 1, 1), "─", muted);
        }
    }
    for (rect, text, act) in buttons(area, panel) {
        let style = if matches!(act, Action::Detail) {
            Style::default()
                .fg(theme.accent)
                .bg(theme.selection_bg)
                .add_modifier(Modifier::BOLD)
        } else {
            muted
        };
        draw_line(frame, rect, text, style);
    }
    state.verification.max_scroll = max_scroll;
    state.verification.scroll = state.verification.scroll.min(max_scroll);
}

fn activate(state: &mut AppState, action: Action) {
    let p = &mut state.verification;
    match action {
        Action::Older => p.step(1),
        Action::Newer => p.step(-1),
        Action::Live => {
            p.expanded = false;
            p.select(None);
        }
        Action::Detail => {
            // Pin the displayed result while reading, even when a new
            // background check completes between keystrokes.
            if !p.expanded {
                p.selected = selected(p).map(|r| r.id);
            } else if p.selected == p.current {
                p.selected = None;
            }
            p.expanded = !p.expanded;
            p.scroll = 0;
            p.notice = None;
        }
        Action::Export => {
            let Some(r) = selected(p) else { return };
            let id = r.id;
            let message = match crate::verification::export(r, &state.workspace_root) {
                Ok(path) => format!("Saved {}", path.display()),
                Err(e) => format!("Export failed · {e}"),
            };
            p.select(Some(id));
            p.expanded = true;
            p.notice = Some(message.clone());
            state.status = Some(message);
        }
    }
}

pub(crate) fn handle_key(state: &mut AppState, key: KeyEvent, area: Rect) -> bool {
    if !active(state) || !super::skills::pane_focused(state) || !key.modifiers.is_empty() {
        return false;
    }
    let page = area.height.saturating_sub(6).max(1) as isize;
    let p = &mut state.verification;
    match key.code {
        KeyCode::Enter => activate(state, Action::Detail),
        KeyCode::Char('e') => activate(state, Action::Export),
        KeyCode::Char('l') | KeyCode::Home => activate(state, Action::Live),
        KeyCode::Esc if p.expanded => activate(state, Action::Detail),
        KeyCode::Left => activate(state, Action::Older),
        KeyCode::Right => activate(state, Action::Newer),
        KeyCode::Up
        | KeyCode::Char('k')
        | KeyCode::Down
        | KeyCode::Char('j')
        | KeyCode::PageUp
        | KeyCode::PageDown => {
            let delta = match key.code {
                KeyCode::Up | KeyCode::Char('k') => -1,
                KeyCode::PageUp => -page,
                KeyCode::PageDown => page,
                _ => 1,
            };
            if p.expanded {
                p.scroll = p.scroll.saturating_add_signed(delta).min(p.max_scroll);
            } else {
                p.step(-delta.signum());
            }
        }
        _ => return false,
    }
    true
}

pub(crate) fn click(state: &mut AppState, area: Rect, point: Position) -> bool {
    let a = inner(area);
    if !active(state) || !a.contains(point) {
        return false;
    }
    state.focus = PaneId::GateMonitor;
    if let Some((_, _, act)) = buttons(a, &state.verification)
        .into_iter()
        .find(|(r, _, _)| r.contains(point))
    {
        activate(state, act);
    } else if let Some((_, i)) = timeline(a, &state.verification)
        .into_iter()
        .find(|(r, _)| r.contains(point))
    {
        let id = state.verification.history[i].id;
        state.verification.select(Some(id));
    } else if !state.verification.expanded && point.y > a.y && point.y + 1 < a.bottom() {
        activate(state, Action::Detail);
    }
    true
}

pub(crate) fn wheel(state: &mut AppState, area: Rect, point: Position, delta: i32) -> bool {
    if !active(state) {
        return false;
    }
    let p = &mut state.verification;
    let on_track = timeline(inner(area), p).iter().any(|(r, _)| r.y == point.y);
    if p.expanded && !on_track {
        p.scroll = p
            .scroll
            .saturating_add_signed(delta as isize)
            .min(p.max_scroll);
    } else {
        p.step(-(delta.signum() as isize));
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use nit_core::Buffer;
    use nit_verify::{Report, Verdict};
    use ratatui::{backend::TestBackend, Terminal};
    use std::time::Duration;

    fn state() -> AppState {
        let mut state = AppState::new(
            std::env::temp_dir(),
            Buffer::empty("src", None),
            Buffer::empty("notes", None),
        );
        state.focus = PaneId::GateMonitor;
        state.verification.harness = Some("proof.c".into());
        state.verification.inputs = vec!["code.c".into()];
        state.verification.checker = "CBMC".into();
        state
    }

    fn result(mid: Option<&str>) -> VerificationRecord {
        crate::verification::summarize(
            &Report {
                verdict: Verdict::Verified,
                checker: "CBMC 6".into(),
                harness: "proof.c".into(),
                unwind: 16,
                inputs_blake3: [
                    ("proof.c".into(), "a".repeat(64)),
                    ("code.c".into(), "b".repeat(64)),
                ]
                .into(),
                reason: "All checks passed.".into(),
                checks: vec![],
            },
            mid,
            Duration::from_millis(55),
            60,
        )
    }

    fn draw(state: &mut AppState, w: u16, h: u16) -> String {
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
        t.draw(|f| render(f, f.size(), state, &Theme::default()))
            .unwrap();
        t.backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect()
    }

    #[test]
    fn only_a_current_watch_supplies_the_live_verdict() {
        let mut s = state();
        s.verification.push(result(None));
        assert!(draw(&mut s, 72, 22).contains("VERIFIED"));
        s.verification.push(result(Some("swarm-1")));
        assert_eq!(selected(&s.verification).unwrap().id, 1);
        s.verification.current = None;
        activate(&mut s, Action::Detail);
        let scope = draw(&mut s, 50, 18);
        assert!(scope.contains("code.c") && !scope.contains("VERIFIED"));
        assert!(!scope.contains("JSON"));
        activate(&mut s, Action::Older);
        let past = draw(&mut s, 20, 11);
        assert!(past.starts_with(" PAST "));
        assert_eq!(s.verification.selected, Some(2));
        s.verification.push(result(None));
        assert_eq!(selected(&s.verification).unwrap().id, 2);
        activate(&mut s, Action::Live);
        assert_eq!(selected(&s.verification).unwrap().id, 3);
    }

    #[test]
    fn timeline_clicks_read_the_selected_run_and_never_imply_syntax_is_proof() {
        let mut s = state();
        s.verification.harness = None;
        assert!(draw(&mut s, 50, 20).contains("SYNTAX ONLY"));
        s.verification.harness = Some("proof.c".into());
        for _ in 0..35 {
            s.verification.push(result(None));
        }
        assert_eq!(s.verification.history.len(), 32);
        let gate = Rect::new(5, 5, 70, 18);
        let (rect, i) = timeline(inner(gate), &s.verification)[0];
        assert!(click(&mut s, gate, Position::new(rect.x, rect.y)));
        assert_eq!(s.verification.selected, Some(s.verification.history[i].id));
        activate(&mut s, Action::Detail);
        assert!(draw(&mut s, 60, 30).contains("CERTIFICATE ID"));
        for (w, h) in [(1, 1), (2, 6), (15, 3), (34, 7), (100, 28)] {
            draw(&mut s, w, h);
        }
    }

    #[test]
    fn a_busy_swarm_does_not_evict_the_current_proof_and_arrows_pin_history() {
        let mut s = state();
        s.verification.push(result(None));
        s.verification.current = None;
        activate(&mut s, Action::Older);
        assert_eq!(s.verification.selected, Some(1));
        activate(&mut s, Action::Live);
        s.verification.push(result(None));
        for _ in 0..40 {
            s.verification.push(result(Some("repair")));
        }
        assert_eq!(s.verification.history.len(), 32);
        assert_eq!(selected(&s.verification).unwrap().id, 2);
        activate(&mut s, Action::Newer);
        assert_eq!(selected(&s.verification).unwrap().id, 12);
    }
}
