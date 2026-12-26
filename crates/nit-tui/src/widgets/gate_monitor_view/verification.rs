//! Live, workspace-local proof view. The radial pattern identifies a specific
//! record. The overview can flag a failed scan alongside a passing guard.
mod detail;
mod export;
mod overview;
mod review;
mod seal;

use crate::{theme::Theme, widgets::text_utils::truncate_with_ellipsis};
use crossterm::event::{KeyCode, KeyEvent};
use nit_core::{
    verification::ScanScope, AppState, GateMonitorSubView, PaneId, VerificationPanel,
    VerificationRecord, VerificationVerdict,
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

pub(crate) fn animating(state: &AppState) -> bool {
    let p = &state.verification;
    active(state)
        && !p.expanded
        && p.selected.is_none()
        && (p.running_since.is_some()
            || p.mission_since.is_some()
            || p.coverage.running_since.is_some())
}

fn selected(panel: &VerificationPanel) -> Option<&VerificationRecord> {
    // Drill-down alone never revives an invalidated result. A mission's
    // report is a historical snapshot and cannot stand in for the watcher.
    if panel.workspace_snapshot.is_some() {
        return panel.workspace_pin.as_deref();
    }
    if panel.selected.is_none() && panel.mission_since.is_some() {
        return None;
    }
    if panel.selected.is_none() && panel.agent_only {
        return panel.source_record.as_deref();
    }
    let id = panel.selected.or(panel.current)?;
    panel
        .history
        .iter()
        .find(|r| r.id == id)
        .map(|r| r.as_ref())
}

fn verdict(v: VerificationVerdict, theme: &Theme) -> (char, &'static str, Color) {
    match v {
        VerificationVerdict::Verified => ('✓', "PROOF PASSED", theme.accent),
        VerificationVerdict::Counterexample => ('×', "PROOF FAILED", theme.error),
        VerificationVerdict::Inconclusive => ('?', "INCONCLUSIVE", theme.warning),
    }
}

fn badge(r: &VerificationRecord, theme: &Theme) -> (char, &'static str, Color) {
    if r.checker == nit_verify::certificate::GUARD_CHECKER {
        match r.verdict {
            VerificationVerdict::Verified => return ('◇', "BRANCH SCAN", theme.accent),
            VerificationVerdict::Counterexample => return ('!', "CONSTANT IF", theme.warning),
            _ => {}
        }
    }
    verdict(r.verdict, theme)
}

fn historical(panel: &VerificationPanel, record: &VerificationRecord) -> bool {
    if panel.workspace_snapshot.is_some() {
        return !panel
            .source_record
            .as_deref()
            .is_some_and(|row| std::ptr::eq(row, record));
    }
    panel.live_id() != Some(record.id)
}

fn busy(panel: &VerificationPanel) -> bool {
    panel.running_since.is_some() || panel.coverage.running_since.is_some()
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
    if panel.workspace_snapshot.is_some() || area.height < 6 || panel.history.is_empty() {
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
    Verify,
    Workspace,
    Older,
    Newer,
    Detail,
    Export,
    TogglePath,
    Live,
}

fn buttons(area: Rect, panel: &VerificationPanel) -> Vec<(Rect, &'static str, Action)> {
    if area.height < 3 {
        return Vec::new();
    }
    let mut actions = Vec::new();
    let wide = area.width >= 58;
    let narrow = area.width < 37;
    if panel.enabled {
        actions.push((
            if area.width >= 68 {
                " v Verify workspace "
            } else if area.width < 19 {
                " v All "
            } else {
                " v Workspace "
            },
            Action::Verify,
        ));
    }
    let label = match (panel.expanded, selected(panel).is_some()) {
        _ if narrow => " ↵ ",
        (true, _) => " ↵ Back ",
        (_, true) if wide => " ↵ Evidence ",
        (_, true) => " ↵ View ",
        _ => " ↵ Scope ",
    };
    actions.push((label, Action::Detail));
    if let Some(label) = export::path_label(panel) {
        actions.push((label, Action::TogglePath));
    }
    if panel.enabled
        && panel.workspace_snapshot.is_none()
        && (panel.coverage.scope != ScanScope::Watching
            || panel.coverage.unavailable
            || panel.coverage.running_since.is_some())
    {
        actions.push((
            if wide {
                " w Scan report "
            } else if narrow {
                " w "
            } else {
                " w Scan "
            },
            Action::Workspace,
        ));
    }
    if panel.selected.is_some() {
        actions.push((
            if area.width < 24 { " l " } else { " l Live " },
            Action::Live,
        ));
    }
    if selected(panel).is_some_and(|r| r.certificate.is_some()) {
        actions.push((
            if wide {
                " e Export JSON "
            } else if narrow {
                " e ↓ "
            } else {
                " e JSON "
            },
            Action::Export,
        ));
    }
    if !panel.history.is_empty() && !narrow && panel.workspace_snapshot.is_none() {
        actions.push((" ← ", Action::Older));
        actions.push((" → ", Action::Newer));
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
    if let Some(request) = &mut state.verification.session_request {
        review::render(frame, area, request, theme);
        return;
    }
    let panel = &state.verification;
    let record = selected(panel);
    let since = panel
        .running_since
        .or(panel.mission_since)
        .or(panel.coverage.running_since);
    let live = since.is_some();
    let sweeping = animating(state);
    let scan = panel.workspace_snapshot.as_ref().unwrap_or(&panel.coverage);
    let scope = match scan.scope {
        ScanScope::Watching => "",
        ScanScope::Agent(_) if panel.workspace_snapshot.is_some() => "SAVED AGENT SCAN",
        ScanScope::Agent(_) if scan.earlier_models.is_some() => "LATEST AGENT SCAN",
        ScanScope::Agent(_) => "AGENT REPORT",
        ScanScope::Workspace => "WORKSPACE",
    };
    // A successful branch certificate covers only the guards. When showing
    // the scan, do not let it mask a counterexample or an unreadable model.
    // A pinned scan owns its own coverage. Individual certificates (including
    // the timeline, expanded evidence and harnesses) retain their verdict.
    let historical = record.is_some_and(|r| historical(panel, r));
    let shows_scan = panel.workspace_snapshot.is_some() || (!panel.expanded && !historical);
    let review_models = shows_scan
        && panel.enabled
        && !scan.unavailable
        && scan.running_since.is_none()
        && scan.scope != ScanScope::Watching
        && record.is_some_and(|r| {
            r.checker == nit_verify::certificate::GUARD_CHECKER
                && r.verdict == VerificationVerdict::Verified
        })
        && scan.model_problems() > 0;
    let (symbol, label, color) = if sweeping {
        ('◇', "CHECKING", theme.accent)
    } else if review_models {
        ('!', "REVIEW MODELS", theme.warning)
    } else if let Some(r) = record {
        badge(r, theme)
    } else if scan.running_since.is_some() || (live && panel.workspace_snapshot.is_none()) {
        ('◇', "CHECKING", theme.accent)
    } else if !panel.enabled {
        ('◇', "INACTIVE", theme.muted)
    } else if panel.workspace_snapshot.is_none() && panel.harness.is_some() && !panel.agent_only {
        if panel.proof_waiting {
            ('◇', "READY", theme.accent)
        } else {
            ('?', "INCONCLUSIVE", theme.warning)
        }
    } else if scan.unavailable {
        ('?', "SCAN ERROR", theme.warning)
    } else if scan.scope == ScanScope::Watching {
        ('◇', "READY", theme.accent)
    } else if panel.workspace_snapshot.is_some() {
        ('◇', "SCAN REPORT", theme.accent)
    } else if scan.model_problems() + scan.text_warnings > 0 {
        ('!', "REVIEW", theme.warning)
    } else if !scan.models.is_empty() {
        ('◇', "MODEL CHECK", theme.accent)
    } else if scan.text_only > 0 && scan.parsed == 0 {
        ('◇', "TEXT ONLY", theme.accent)
    } else if scan.parsed == 0 {
        ('◇', "NO FILES PARSED", theme.warning)
    } else {
        ('◇', "SYNTAX", theme.accent)
    };
    let muted = Style::default().fg(theme.muted);
    let strong = Style::default().fg(color).add_modifier(Modifier::BOLD);
    let context = match record {
        _ if sweeping && scan.running_since.is_some() => scope,
        Some(r) if r.mission.is_some() => "SWARM RUN",
        Some(_) if historical => "PAST RUN",
        _ if review_models => scope,
        _ if panel.workspace_snapshot.is_some() => scope,
        Some(r) if r.checker == nit_verify::certificate::GUARD_CHECKER => {
            if area.width < 34 {
                "MODEL"
            } else {
                "MODEL ONLY"
            }
        }
        None if panel.mission_since.is_some() && panel.running_since.is_none() => "SWARM RUN",
        None if panel.agent_only => scope,
        None if panel.proof_waiting && !live => {
            if scan.scope == ScanScope::Watching {
                ""
            } else {
                "PROOF"
            }
        }
        Some(r) if r.inputs.len() == 1 => "HARNESS ONLY",
        _ if panel.builtin => "Swarm size",
        _ if panel.harness.is_some() => "ON DISK",
        _ if !panel.enabled => "EDITOR ONLY",
        _ => scope,
    };
    let right = match record {
        _ if sweeping && scan.running_since.is_some() => {
            format!(" {} ", overview::count(scan.visited, "file", "files"))
        }
        _ if sweeping => " Saved files ".into(),
        Some(r) if panel.workspace_snapshot.is_some() => {
            format!(" {} ", overview::elapsed(r.elapsed_ms))
        }
        Some(r) => format!(" Run {}  ·  {} ", r.id, overview::elapsed(r.elapsed_ms)),
        None if live && panel.workspace_snapshot.is_none() => format!(" {} ", panel.checker),
        _ => String::new(),
    };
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
        let idle_scope = panel.enabled
            && record.is_none()
            && scan.scope == ScanScope::Watching
            && !scan.unavailable
            && scan.running_since.is_none();
        if idle_scope && !live && symbol == '◇' && body.width >= 70 && body.height >= 11 {
            // Keep the idle mark alongside the scope when there is space.
            // On small screens every column goes to the text.
            let size = ((body.width - 50) / 2).min(13).min(body.height - 2);
            let w = size * 2 + 1;
            let gutter = ((body.width - w - 46) / 3).clamp(1, 6);
            let seal_area = Rect::new(body.x + gutter, body.y + (body.height - size) / 2, w, size);
            seal::render(frame, seal_area, None, symbol, color, theme, None);
            let offset = 2 * gutter + w;
            body.x += offset;
            body.width -= offset;
        }
        let width = body.width as usize;
        let mut lines = if idle_scope {
            detail::scope(panel, width, theme)
        } else if let Some(scope) = &panel.workspace_snapshot {
            let mut rows = overview::report(scope, width, theme);
            if let Some(record) = record {
                rows.extend(detail::lines(record, width, theme));
            }
            rows
        } else if let Some(record) = record {
            detail::lines(record, width, theme)
        } else if !panel.enabled {
            vec![Line::raw(
                "Open the single-pane editor to verify saved files.",
            )]
        } else if panel.harness.is_some() && !panel.agent_only {
            detail::scope(panel, width, theme)
        } else {
            overview::report(&panel.coverage, width, theme)
        };
        if let Some(note) = &panel.notice {
            let mut message = export::lines(note, width, theme);
            message.push(Line::raw(""));
            message.extend(lines);
            lines = message;
        }
        if idle_scope && lines.len() < usize::from(body.height) {
            let offset = (body.height - lines.len() as u16) / 2;
            body.y += offset;
            body.height -= offset;
        }
        max_scroll = lines.len().saturating_sub(body.height as usize);
        let scroll = panel.scroll.min(max_scroll);
        frame.render_widget(
            Paragraph::new(lines).scroll((scroll.min(65535) as u16, 0)),
            body,
        );
        // Only paint in the reserved margin. An overlaid scrollbar could
        // otherwise turn e.g. a witness of size=999 into size=99.
        if max_scroll > 0 && pad > 0 {
            let track = Rect::new(area.right() - 1, body.y, 1, body.height);
            crate::widgets::scroll_indicator::draw(frame, track, scroll, max_scroll, theme);
        }
    } else {
        let short_proof =
            !historical && body.height < 7 && panel.harness.is_some() && !panel.agent_only;
        let mut info = if short_proof {
            overview::compact(panel, theme, strong)
        } else {
            overview::lines(panel, record, historical, theme, color)
        };
        let size = body
            .height
            .saturating_sub(u16::from(body.height >= 9) * 2)
            .min((body.width.saturating_sub(41)) / 2)
            .min(15);
        let fingerprint = record
            .filter(|_| !sweeping && !review_models)
            .and_then(|r| r.digest.as_deref());
        let offset = if size >= 4 {
            let w = 2 * size + 1;
            let gutter = ((body.width - w) / 9).clamp(1, 6);
            let seal_area = Rect::new(body.x + gutter, body.y + (body.height - size) / 2, w, size);
            seal::render(
                frame,
                seal_area,
                fingerprint,
                symbol,
                color,
                theme,
                since.filter(|_| sweeping).map(|start| start.elapsed()),
            );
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
        // Preserve all existing scan, warning and proof rows in a short pane.
        // Only the short proof summary puts a harness before the reporter.
        if panel.enabled && !historical && info.len() < usize::from(info_area.height) {
            if let Some(path) =
                overview::agent_path(scan, usize::from(info_area.width), short_proof)
            {
                let after_reporter = 1 + usize::from(short_proof);
                info.insert(after_reporter.min(info.len()), (path, muted));
            }
            if let Some(earlier) = &scan.earlier_models {
                overview::append_earlier_models(
                    &mut info,
                    earlier,
                    usize::from(info_area.width),
                    theme,
                );
            }
        }
        let spacing = if body.height >= 11
            && usize::from(body.height) >= (info.len() * 2).saturating_sub(1)
        {
            2
        } else {
            1
        };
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
        let (mark, _, tone) = badge(item, theme);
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
        let style = if matches!(act, Action::Verify) && !busy(panel)
            || matches!(act, Action::Detail) && !panel.enabled
        {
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
        Action::Verify => {
            if p.enabled && !busy(p) && !p.requested {
                p.request_live();
            }
        }
        Action::Workspace => {
            if p.workspace_snapshot.is_some() {
                activate(state, Action::Live);
            } else if p.enabled {
                p.select(None);
                p.workspace_snapshot = Some(p.coverage.clone());
                p.workspace_pin.clone_from(&p.source_record);
                p.expanded = true;
            }
        }
        Action::Older => p.step(1),
        Action::Newer => p.step(-1),
        Action::Live => {
            p.workspace_pin = None;
            p.workspace_snapshot = None;
            p.expanded = false;
            p.select(None);
        }
        Action::Detail if p.workspace_snapshot.is_some() => activate(state, Action::Live),
        Action::Detail => {
            // Pin the displayed result while reading, even when a new
            // background check completes between keystrokes.
            if !p.expanded {
                p.selected = selected(p).map(|r| r.id);
            } else if p.selected == p.live_id() {
                p.selected = None;
            }
            p.expanded = !p.expanded;
            p.scroll = 0;
            p.notice = None;
        }
        Action::Export => {
            let Some(r) = selected(p).filter(|r| r.certificate.is_some()) else {
                return;
            };
            let id = r.id;
            let result = crate::verification::export(r, &state.workspace_root);
            export::save(state, id, result);
        }
        Action::TogglePath => export::toggle(p),
    }
}

pub(crate) fn handle_key(state: &mut AppState, key: KeyEvent, area: Rect) -> bool {
    if !active(state) || !super::skills::pane_focused(state) {
        return false;
    }
    if state.verification.session_request.is_some() {
        return review::key(state, key, inner(area));
    }
    if !key.modifiers.is_empty() {
        return false;
    }
    let page = area.height.saturating_sub(6).max(1) as isize;
    let p = &mut state.verification;
    match key.code {
        KeyCode::Char('v') => activate(state, Action::Verify),
        KeyCode::Char('w') => activate(state, Action::Workspace),
        KeyCode::Enter => activate(state, Action::Detail),
        KeyCode::Char('e') => activate(state, Action::Export),
        KeyCode::Char('p') if export::path_label(p).is_some() => {
            activate(state, Action::TogglePath)
        }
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
    if state.verification.session_request.is_some() {
        return true;
    }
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
    if let Some(request) = p.session_request.as_mut() {
        request.scroll = request.scroll.saturating_add_signed(delta as isize);
        return true;
    }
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
        state.verification.enabled = true;
        state.verification.harness = Some("proof.c".into());
        state.verification.inputs = vec!["code.c".into()];
        state.verification.checker = "CBMC".into();
        state
    }

    fn proof_report() -> Report {
        Report {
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
            checks: vec![nit_verify::Check {
                property: "main.assertion.1".into(),
                location: "proof.c:4".into(),
                status: "SUCCESS".into(),
                description: "Validate site index".into(),
                witness: vec![],
                harness_assertion: true,
            }],
        }
    }

    fn result(mid: Option<&str>) -> VerificationRecord {
        crate::verification::summarize(&proof_report(), mid, Duration::from_millis(55), 60)
    }

    #[test]
    fn oversized_certificate_preserves_only_complete_proofs_and_disables_export() {
        let mut report = proof_report();
        report.checks[0].description = "x".repeat(nit_verify::certificate::MAX_BYTES);
        let summarize =
            |report: &Report| crate::verification::summarize(report, None, Duration::ZERO, 60);
        let record = summarize(&report);
        assert_eq!(record.verdict, VerificationVerdict::Verified);
        assert!(record.digest.is_none() && record.certificate.is_none());
        let mut s = state();
        s.verification.push(record);
        let summary = draw(&mut s, 100, 28);
        assert!(summary.contains("PROOF PASSED") && !summary.contains("Export JSON"));
        activate(&mut s, Action::Detail);
        let details = draw(&mut s, 100, 28);
        assert!(details.contains("1 MiB export limit") && details.contains("All checks passed."));
        activate(&mut s, Action::Export);
        assert!(s.verification.notice.is_none());

        report.checks[0].harness_assertion = false;
        assert_eq!(
            summarize(&report).verdict,
            VerificationVerdict::Inconclusive
        );
        report.checks[0].harness_assertion = true;
        report.inputs_blake3.clear();
        let invalid = summarize(&report);
        assert_eq!(invalid.verdict, VerificationVerdict::Inconclusive);
        assert!(!invalid.reason.contains("1 MiB"));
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
    fn export_path_is_opt_in_and_dismissed_when_leaving_the_record() {
        let mut s = state();
        let area = Rect::new(3, 5, 100, 30);
        let key = KeyEvent::new(KeyCode::Char('p'), crossterm::event::KeyModifiers::NONE);
        s.verification.push(result(None));
        assert!(!handle_key(&mut s, key, area));
        let path = std::path::PathBuf::from("sample home")
            .join("certificates")
            .join("nit-sample.json");
        export::save(&mut s, 1, Ok(path));
        let compact = draw(&mut s, 98, 28);
        assert!(compact.contains("nit-sample.json") && compact.contains("p Path"));
        assert!(!compact.contains("sample home"));
        let target = buttons(inner(area), &s.verification)
            .into_iter()
            .find(|(_, _, action)| matches!(action, Action::TogglePath))
            .unwrap()
            .0;
        assert!(click(&mut s, area, Position::new(target.x, target.y)));
        assert!(draw(&mut s, 98, 28).contains("sample home"));
        assert!(handle_key(&mut s, key, area));
        assert!(!draw(&mut s, 98, 28).contains("sample home"));
        activate(&mut s, Action::Detail);
        assert!(!handle_key(&mut s, key, area));
        assert!(s.verification.notice.is_none());
    }

    #[test]
    fn scrollable_evidence_keeps_the_final_witness_digit() {
        let mut s = state();
        let mut run = result(None);
        run.verdict = VerificationVerdict::Counterexample;
        run.reason.clear();
        run.total_properties = 1;
        run.properties.clear();
        run.properties.push(nit_core::PropertyEvidence {
            property: "range".into(),
            status: "FAILURE".into(),
            witness: vec!["size=999".into()],
            location: String::new(),
            description: String::new(),
            harness_assertion: true,
        });
        s.verification.push(run);
        activate(&mut s, Action::Detail);
        // Eight text columns inside the borders, with more rows below.
        let rendered = draw(&mut s, 8, 12);
        assert!(rendered.contains("size=999"), "{rendered}");
    }

    #[test]
    fn session_confirmation_needs_a_visible_final_page_and_a_fresh_press() {
        use crossterm::event::{KeyEventKind, KeyModifiers};
        let mut s = state();
        s.verification.harness = None;
        s.verification.session_request = Some(nit_core::verification::ProofRequest {
            harness: "proof.c".into(),
            sources: vec!["src/game.c".into()],
            confirmed: false,
            scroll: 0,
            snapshot: Some(Default::default()),
            shown: None,
        });
        let confirm = KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL);
        let area = Rect::new(0, 0, 80, 20);
        let approved = |s: &AppState| s.verification.session_request.as_ref().unwrap().confirmed;
        assert!(review::key(&mut s, confirm, area));
        assert!(!approved(&s));
        let small = draw(&mut s, 32, 5);
        assert!(small.contains("More") && !small.contains("Ctrl+R"));
        assert!(review::key(&mut s, confirm, Rect::new(0, 0, 32, 5)));
        assert!(!approved(&s));
        assert!(draw(&mut s, 80, 20).contains("Ctrl+R Run"));
        assert!(review::key(
            &mut s,
            KeyEvent {
                kind: KeyEventKind::Repeat,
                ..confirm
            },
            area
        ));
        assert!(!approved(&s));
        draw(&mut s, 80, 20);
        assert!(review::key(&mut s, confirm, Rect::new(0, 0, 79, 20)));
        assert!(!approved(&s));
        draw(&mut s, 80, 20);
        assert!(review::key(&mut s, confirm, area));
        assert!(approved(&s));
    }

    #[test]
    fn branch_examples_have_no_pass_mark_even_in_history_and_evidence() {
        let mut s = state();
        s.verification.harness = None;
        s.verification.coverage.scope = ScanScope::Agent("Astra".into());
        s.verification.coverage.visited = 1;
        s.verification.coverage.guards = 1;
        s.verification.coverage.guard_files = 1;
        let mut guard = result(None);
        guard.checker = nit_verify::certificate::GUARD_CHECKER.into();
        guard.properties[0].witness = vec!["site = -1 → true".into(), "site = 0 → false".into()];
        s.verification.push_source(guard);
        for width in [22, 42, 100] {
            let page = draw(&mut s, width, 28);
            assert!(
                page.contains("BRANCH SCAN") && !page.contains('✓'),
                "{page}"
            );
        }
        let live = draw(&mut s, 100, 28);
        for row in [
            "MODEL ONLY",
            "Both outcomes in the model",
            "site = -1 → true",
            "site = 0 → false",
        ] {
            assert!(live.contains(row), "{live}");
        }
        activate(&mut s, Action::Detail);
        let details = draw(&mut s, 92, 26);
        assert!(
            details.contains("Model examples") && !details.contains('✓'),
            "{details}"
        );
        activate(&mut s, Action::Live);
        s.verification.push(result(None));
        let proof = draw(&mut s, 100, 28);
        assert!(
            proof.contains("✓ PROOF PASSED") && proof.contains("Validate site index"),
            "{proof}"
        );
        assert!(
            proof.contains("CBMC") && proof.contains("unwind 16"),
            "{proof}"
        );
        s.verification.step(1);
        let old = draw(&mut s, 100, 28);
        assert!(
            old.contains("PAST RUN") && old.contains("◇ BRANCH SCAN"),
            "{old}"
        );
    }

    #[test]
    fn successful_proofs_and_conditions_use_the_active_accent() {
        let mut s = state();
        let mut theme = Theme::default();
        std::mem::swap(&mut theme.accent, &mut theme.foreground);
        assert_ne!(theme.accent, theme.success);
        let mut terminal = Terminal::new(TestBackend::new(84, 24)).unwrap();
        for checker in ["CBMC 6", nit_verify::certificate::GUARD_CHECKER] {
            let mut run = result(None);
            run.checker = checker.into();
            s.verification.push(run);
            terminal
                .draw(|f| render(f, f.size(), &mut s, &theme))
                .unwrap();
            let buffer = terminal.backend().buffer();
            assert_eq!(buffer.get(1, 0).bg, theme.accent);
            let mark = timeline(buffer.area, &s.verification).last().unwrap().0;
            assert_eq!(buffer.get(mark.x + 1, mark.y).fg, theme.accent);
            assert!(buffer.content.iter().any(|cell| {
                cell.symbol()
                    .starts_with(|ch| ('\u{2800}'..='\u{28ff}').contains(&ch))
                    && cell.fg == theme.accent
            }));
        }
    }

    #[test]
    fn idle_explains_automatic_and_manual_scope_without_claiming_a_result() {
        let mut s = state();
        s.verification.proof_waiting = true;
        for builtin in [true, false] {
            s.verification.builtin = builtin;
            let compact = draw(&mut s, 26, 7);
            for part in [
                "READY",
                "Agents · automatic",
                "Workspace · on demand",
                "v Workspace",
            ] {
                assert!(compact.contains(part), "{compact}");
            }
            assert!(!compact.contains("INCONCLUSIVE") && !animating(&s));
        }
        s.verification.harness = None;
        s.verification.proof_waiting = false;
        let idle = draw(&mut s, 80, 18);
        assert!(idle.contains("READY") && !idle.contains("SYNTAX"));
        activate(&mut s, Action::Detail);
        let details = draw(&mut s, 100, 24);
        for part in [
            "Auto · reported files on disk",
            "Clear affected results · no rerun",
            "On demand · press v",
            "4,096 files · 512 conditions",
            "Syntax only",
        ] {
            assert!(details.contains(part), "{details}");
        }
        assert!(!details.contains("Certificate") && !details.contains("Ready"));
        assert!(!details.contains("Scan report"));
        for width in [1, 19, 36, 69, 72, 83, 100] {
            draw(&mut s, width, 16);
        }
    }

    #[test]
    fn agent_result_takes_priority_over_an_unrelated_saved_proof() {
        let mut s = state();
        s.verification.push(result(None));
        s.verification.agent_only = true;
        s.verification.coverage.scope = ScanScope::Agent("Codex".into());
        s.verification.coverage.visited = 1;
        s.verification.coverage.parsed = 1;
        let syntax = draw(&mut s, 80, 16);
        assert!(syntax.contains("SYNTAX") && !syntax.contains("PROOF PASSED"));
        let mut guard = result(None);
        guard.checker = nit_verify::certificate::GUARD_CHECKER.into();
        guard.verdict = VerificationVerdict::Counterexample;
        s.verification.push_source(guard);
        let live = draw(&mut s, 80, 16);
        assert!(live.contains("CONSTANT IF") && !live.contains("PROOF PASSED"));
        assert_eq!(selected(&s.verification).unwrap().id, 2);
        assert_eq!(s.verification.current, Some(1));
        activate(&mut s, Action::Detail);
        activate(&mut s, Action::Detail);
        assert_eq!(s.verification.selected, None);
        s.verification.step(1);
        activate(&mut s, Action::Detail);
        activate(&mut s, Action::Detail);
        assert_eq!(s.verification.selected, Some(1));
        assert!(draw(&mut s, 80, 16).contains("PAST RUN"));
    }

    #[test]
    fn agent_scan_names_the_reporter_and_pins_paths_independently_of_a_proof() {
        let mut s = state();
        s.verification.push(result(None));
        let c = &mut s.verification.coverage;
        c.scope = ScanScope::Agent("Codex".into());
        c.paths = vec!["src/lib.rs".into(), "src/main.rs".into()];
        c.visited = 2;
        c.parsed = 1;
        c.errors = 1;
        let compact = draw(&mut s, 26, 7);
        for part in [
            "PROOF PASSED",
            "Proof · proof.c",
            "Reported by Codex",
            "2 files · 1 warning",
        ] {
            assert!(compact.contains(part), "{compact}");
        }
        assert!(!compact.contains("Last scan"));
        let roomier = draw(&mut s, 58, 9);
        for part in [
            "Proof · proof.c",
            "Last scan · src/lib.rs +1",
            "2 files · 1 warning",
        ] {
            assert!(roomier.contains(part), "{roomier}");
        }
        activate(&mut s, Action::Workspace);
        assert!(selected(&s.verification).is_none());
        s.verification.coverage = Default::default();
        let report = draw(&mut s, 80, 24);
        for part in [
            "Reported by Codex",
            "saved snapshot",
            "2 files scanned",
            "src/lib.rs",
            "src/main.rs",
        ] {
            assert!(report.contains(part), "{report}");
        }
        assert!(!report.contains("PROOF PASSED") && !report.contains("Export JSON"));
        activate(&mut s, Action::Live);
        assert!(!draw(&mut s, 80, 24).contains("Reported by Codex"));
    }

    #[test]
    fn prior_model_problems_are_distinct_from_the_current_file_and_its_warnings() {
        use nit_core::verification::{EarlierAgentModels, ModelEvidence};
        let mut s = state();
        s.verification.harness = None;
        s.verification.agent_only = true;
        let c = &mut s.verification.coverage;
        c.scope = ScanScope::Agent("Observer".into());
        c.paths = vec!["watch.c".into()];
        c.visited = 1;
        c.parsed = 1;
        let mut earlier = EarlierAgentModels {
            agent: "Modeler".into(),
            models: vec![],
        };
        for (path, verdict) in [
            ("ok.nit-model.json", VerificationVerdict::Verified),
            ("late.nit-model.json", VerificationVerdict::Counterexample),
        ] {
            earlier.models.push(ModelEvidence {
                path: format!("verification/{path}"),
                digest: String::new(),
                verdict,
                detail: "Deadline exceeded · shortest repair takes 15 events".into(),
                additional_details: vec![],
                failed_properties: vec![],
                progress_bound: None,
            });
        }
        c.earlier_models = Some(earlier.into());
        let short = draw(&mut s, 60, 7);
        assert!(short.contains("Last scan · watch.c"), "{short}");
        let narrow = draw(&mut s, 36, 22);
        assert!(
            narrow.contains("Earlier model") && !narrow.contains("Deadline exceeded"),
            "{narrow}"
        );
        let overview = draw(&mut s, 100, 22);
        for label in [
            "SYNTAX",
            "LATEST AGENT SCAN",
            "Earlier model · Counterexample",
            "late.nit-model.json +1",
            "Deadline exceeded · shortest repair takes 15 events",
        ] {
            assert!(overview.contains(label), "{overview}");
        }
        assert!(!overview.contains("PROOF PASSED") && !overview.contains("No matching property"));
        s.verification
            .coverage
            .issues
            .push("Current warning".into());
        activate(&mut s, Action::Workspace);
        s.verification.coverage = Default::default();
        let report = draw(&mut s, 90, 38);
        assert!(
            report.contains("SAVED AGENT SCAN") && !report.contains("LATEST AGENT SCAN"),
            "{report}"
        );
        assert!(report.find("Current warning").unwrap() < report.find("Earlier model").unwrap());
        assert!(
            report.contains("Reported by Modeler")
                && report.contains("verification/late.nit-model.json")
        );
        assert!(!report.contains("Export JSON"));
    }

    #[test]
    fn compact_agent_report_names_only_the_latest_scan() {
        use nit_core::verification::ModelEvidence;
        let mut s = state();
        s.verification.agent_only = true;
        let c = &mut s.verification.coverage;
        c.scope = ScanScope::Agent("Ada".into());
        c.visited = 1;
        c.paths = vec!["service.nit-model.json".into()];
        c.models.push(ModelEvidence {
            path: c.paths[0].clone(),
            digest: String::new(),
            verdict: VerificationVerdict::Counterexample,
            detail: "Cannot reach goal".into(),
            additional_details: Vec::new(),
            failed_properties: vec!["progress"],
            progress_bound: None,
        });
        let first = draw(&mut s, 85, 20);
        assert!(first.contains("REVIEW") && first.contains("1 model · 0 passed"));
        assert_eq!(first.matches("service.nit-model.json").count(), 1);

        let mut with_proof = state();
        with_proof.verification.push(result(None));
        let mixed = &mut with_proof.verification.coverage;
        mixed.scope = ScanScope::Agent("Ada".into());
        mixed.visited = 2;
        mixed.models = vec![
            ModelEvidence {
                path: "other.nit-model.json".into(),
                verdict: VerificationVerdict::Verified,
                ..s.verification.coverage.models[0].clone()
            },
            s.verification.coverage.models[0].clone(),
        ];
        let short = draw(&mut with_proof, 58, 9);
        assert!(short.contains("service.nit-model.json +1"), "{short}");
        assert!(short.contains("1 warning"), "{short}");

        let c = &mut s.verification.coverage;
        c.paths[0] = "other.nit-model.json".into();
        c.models[0].path = c.paths[0].clone();
        c.models[0].verdict = VerificationVerdict::Verified;
        let second = draw(&mut s, 85, 20);
        for text in [
            "Reported by Ada",
            "Last scan · other.nit-model.json",
            "1 model · 1 passed",
        ] {
            assert!(second.contains(text), "{second}");
        }
        assert!(!second.contains("service.nit-model.json"));
        let tiny = draw(&mut s, 26, 5);
        assert!(tiny.contains("Reported by Ada") && tiny.contains("1 model · 1 passed"));
        assert!(!tiny.contains("Last scan"));

        // Prefer the model even when a source path comes first in a mixed scan.
        let c = &mut s.verification.coverage;
        c.visited = 2;
        c.paths.insert(0, "code.py".into());
        c.parsed = 1;
        assert!(draw(&mut s, 85, 20).contains("Last scan · other.nit-model.json +1"));
        s.verification.coverage.scope = ScanScope::Workspace;
        let workspace = draw(&mut s, 85, 20);
        assert!(workspace.contains("WORKSPACE") && !workspace.contains("Last scan"));
    }

    #[test]
    fn agent_progress_and_failure_never_claim_workspace_coverage() {
        let mut s = state();
        s.verification.harness = None;
        s.verification.coverage.scope = ScanScope::Agent("Claude".into());
        s.verification.coverage.running_since = Some(std::time::Instant::now());
        let progress = draw(&mut s, 74, 16);
        assert!(progress.contains("CHECKING") && progress.contains("Reported by Claude"));
        assert!(!progress.contains("WORKSPACE"));
        s.verification.coverage.running_since = None;
        s.verification.coverage.unavailable = true;
        let error = draw(&mut s, 74, 16);
        assert!(error.contains("SCAN ERROR") && !error.contains("SYNTAX"));
        activate(&mut s, Action::Detail);
        let report = draw(&mut s, 74, 16);
        assert!(report.contains("Reported by Claude") && report.contains("Scan unavailable"));
    }

    #[test]
    fn verify_click_and_key_return_to_live_and_busy_clicks_do_not_queue() {
        let mut s = state();
        s.verification.enabled = true;
        s.verification.push(result(None));
        s.verification.select(Some(1));
        s.verification.expanded = true;
        let gate = Rect::new(5, 5, 70, 18);
        let btn = buttons(inner(gate), &s.verification)
            .into_iter()
            .find(|(_, label, _)| label.contains("Verify"))
            .unwrap()
            .0;
        let point = Position::new(btn.x + 4, btn.y);
        assert!(click(&mut s, gate, point));
        assert!(s.verification.requested && s.verification.scan_requested);
        assert!(!s.verification.expanded && s.verification.selected.is_none());
        s.verification.requested = false;
        s.verification.current = None;
        s.verification.running_since = Some(std::time::Instant::now());
        assert!(animating(&s));
        assert!(draw(&mut s, 58, 15).contains("CHECKING"));
        assert!(click(&mut s, gate, point));
        assert!(!s.verification.requested);
        s.verification.running_since = None;
        assert!(!animating(&s));
        let key = KeyEvent::new(KeyCode::Char('v'), crossterm::event::KeyModifiers::NONE);
        assert!(handle_key(&mut s, key, gate));
        assert!(s.verification.requested);
        s.focus = PaneId::Editor;
        assert!(!handle_key(&mut s, key, gate));
    }

    #[test]
    fn mixed_scan_does_not_hide_a_model_failure_behind_a_branch_pass() {
        use nit_core::verification::ModelEvidence;
        use VerificationVerdict::{Counterexample, Inconclusive, Verified};

        let mut s = state();
        s.verification.agent_only = true;
        s.verification.coverage.scope = ScanScope::Agent("Ada".into());
        s.verification.coverage.visited = 2;
        s.verification.coverage.guards = 1;
        s.verification.coverage.guard_files = 1;
        s.verification.coverage.models.push(ModelEvidence {
            path: "loop.nit-model.json".into(),
            digest: String::new(),
            verdict: Counterexample,
            detail: "Can avoid done forever".into(),
            additional_details: vec![],
            failed_properties: vec!["progress"],
            progress_bound: None,
        });
        let mut guard = result(None);
        guard.checker = nit_verify::certificate::GUARD_CHECKER.into();
        s.verification.push_source(guard);
        for verdict in [Counterexample, Inconclusive] {
            s.verification.coverage.models[0].verdict = verdict;
            for (width, height) in [(26, 6), (100, 28)] {
                let page = draw(&mut s, width, height);
                for expected in ["REVIEW MODELS", "Reported by Ada", "1 model · 0 passed"] {
                    assert!(page.contains(expected), "{expected}: {page}");
                }
                assert!(!page.contains("BRANCH SCAN"));
            }
        }
        s.verification.step(-1);
        assert_eq!(s.verification.selected, s.verification.live_id());
        assert!(draw(&mut s, 26, 6).contains("REVIEW MODELS"));
        activate(&mut s, Action::Detail);
        assert!(draw(&mut s, 100, 28).contains("BRANCH SCAN"));
        activate(&mut s, Action::Live);
        s.verification.coverage.scope = ScanScope::Workspace;
        activate(&mut s, Action::Workspace);
        s.verification.coverage.models[0].verdict = Verified;
        assert!(draw(&mut s, 100, 28).contains("REVIEW MODELS"));
        activate(&mut s, Action::Live);
        assert!(draw(&mut s, 100, 28).contains("BRANCH SCAN"));
        activate(&mut s, Action::Workspace);
        s.verification.coverage.models[0].verdict = Counterexample;
        assert!(!draw(&mut s, 100, 28).contains("REVIEW MODELS"));
        activate(&mut s, Action::Live);
        s.verification.agent_only = false;
        s.verification.push(result(None));
        assert!(draw(&mut s, 100, 28).contains("PROOF PASSED"));
        s.verification.step(1);
        let past = draw(&mut s, 100, 28);
        assert!(past.contains("PAST RUN") && past.contains("BRANCH SCAN"));
    }

    #[test]
    fn proof_and_workspace_coverage_stay_separate_when_reading_a_scan() {
        use std::sync::Arc;
        let mut s = state();
        s.verification.push(result(None));
        s.verification.coverage.scope = ScanScope::Workspace;
        s.verification.coverage.visited = 676;
        s.verification.coverage.parsed = 671;
        s.verification.coverage.errors = 5;
        s.verification.coverage.guards = 27;
        s.verification.coverage.guard_files = 16;
        s.verification.coverage.issues = vec!["Parser warning · overlay.rs".into()];
        s.verification.coverage.truncated = true;
        let mut guard = result(None);
        guard.checker = nit_verify::certificate::GUARD_CHECKER.into();
        guard.harness = "sample.rs".into();
        s.verification.source_record = Some(Arc::new(guard));
        let title = draw(&mut s, 100, 28);
        for part in [
            "676 files scanned",
            "5 parser warnings",
            "27 conditions in 16 files",
            "Partial scan",
            "PROOF PASSED",
            "v Verify workspace",
            "w Scan report",
        ] {
            assert!(title.contains(part), "{part}");
        }
        let rect = Rect::new(3, 5, 100, 30);
        let button = buttons(inner(rect), &s.verification)
            .into_iter()
            .find(|(_, label, _)| label.contains("Scan report"))
            .unwrap()
            .0;
        click(&mut s, rect, Position::new(button.x, button.y));
        assert_eq!(selected(&s.verification).unwrap().harness, "sample.rs");
        s.verification.source_record = None;
        s.verification.coverage = Default::default();
        s.verification.push(result(None));
        let scan = draw(&mut s, 100, 28);
        assert!(
            scan.contains("PAST RUN") && scan.contains("overlay.rs") && scan.contains("671 parsed")
        );
        assert!(!scan.contains("PROOF PASSED"));
        activate(&mut s, Action::Detail);
        assert_eq!(selected(&s.verification).unwrap().harness, "proof.c");
        assert!(!s.verification.expanded);
        assert!(s.verification.workspace_pin.is_none());
    }

    #[test]
    fn pending_scan_never_exports_the_proof_instead() {
        let mut s = state();
        s.verification.push(result(None));
        s.verification.coverage.scope = ScanScope::Workspace;
        s.verification.coverage.running_since = Some(std::time::Instant::now());
        activate(&mut s, Action::Workspace);
        assert!(selected(&s.verification).is_none());
        assert!(!draw(&mut s, 84, 30).contains("Export JSON"));
        s.verification.coverage.running_since = None;
        let mut guard = result(None);
        guard.checker = nit_verify::certificate::GUARD_CHECKER.into();
        s.verification.source_record = Some(std::sync::Arc::new(guard));
        s.verification.finish_pending_scan_view();
        assert_eq!(
            selected(&s.verification).unwrap().checker,
            nit_verify::certificate::GUARD_CHECKER
        );
        activate(&mut s, Action::Live);
        let compact = draw(&mut s, 26, 7);
        assert!(compact.contains("Proof · proof.c"), "{compact}");
    }

    #[test]
    fn only_a_current_watch_supplies_the_live_verdict() {
        let mut s = state();
        s.verification.push(result(None));
        assert!(draw(&mut s, 72, 22).contains("PROOF PASSED"));
        s.verification.push(result(Some("swarm-1")));
        assert_eq!(selected(&s.verification).unwrap().id, 1);
        s.verification.current = None;
        activate(&mut s, Action::Detail);
        let scope = draw(&mut s, 50, 18);
        assert!(scope.contains("code.c") && !scope.contains("PROOF PASSED"));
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
        s.verification.coverage.scope = ScanScope::Workspace;
        s.verification.coverage.visited = 1;
        s.verification.coverage.parsed = 1;
        let text = draw(&mut s, 50, 20);
        assert!(text.contains("SYNTAX") && text.contains("No matching property"));
        assert!(!text.contains("NO PROOF") && !text.contains("PROOF PASSED"));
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
        assert!(draw(&mut s, 60, 30).contains("Certificate"));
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
