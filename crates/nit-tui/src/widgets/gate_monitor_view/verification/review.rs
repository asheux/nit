//! A session proof needs a deliberate operator action. The preview lists
//! every requested input and does no file access or checker discovery.
use super::{draw_line, row, Theme};
use crate::widgets::artifacts_popup::wrap_visual_line;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use nit_core::{verification::ProofRequest, AppState};
use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    Frame,
};

fn lines(request: &ProofRequest, width: u16) -> Vec<String> {
    let mut rows = Vec::new();
    for line in [
        "Only run reviewed files in a trusted project.",
        "Nit will check saved files now and after matching agent edits.",
        "Session only · no swarm gate · unwind 16 · timeout 60s",
        "",
    ] {
        rows.extend(wrap_visual_line(line, width as usize));
    }
    for (label, path) in std::iter::once(("Harness", &request.harness))
        .chain(request.sources.iter().map(|p| ("Source", p)))
    {
        rows.extend(wrap_visual_line(
            &format!("{label}  {}", path.display()),
            width as usize,
        ));
    }
    rows
}

pub(super) fn render(frame: &mut Frame, area: Rect, request: &mut ProofRequest, theme: &Theme) {
    request.shown = None;
    let heading = Style::default()
        .fg(theme.warning)
        .add_modifier(Modifier::BOLD);
    if area.width < 24 || area.height < 4 {
        draw_line(frame, row(area, 0), "Resize · Esc cancel", heading);
        return;
    }
    let body = Style::default().fg(theme.foreground);
    let rows = lines(request, area.width);
    let size = usize::from(area.height - 2);
    request.scroll = request.scroll.min(rows.len().saturating_sub(size));
    draw_line(frame, row(area, 0), "Review session proof", heading);
    for (i, text) in rows.iter().skip(request.scroll).take(size).enumerate() {
        draw_line(frame, row(area, i as u16 + 1), text, body);
    }
    let prompt = if request.snapshot.is_none() {
        "Reading inputs…"
    } else if request.scroll + size < rows.len() {
        "↓ More · Esc Cancel"
    } else {
        request.shown = Some((area.width, area.height, request.scroll));
        "Ctrl+R Run · Esc Cancel"
    };
    draw_line(
        frame,
        row(area, area.height - 1),
        prompt,
        body.fg(theme.accent),
    );
}

pub(super) fn key(state: &mut AppState, key: KeyEvent, area: Rect) -> bool {
    let Some(request) = state.verification.session_request.as_mut() else {
        return false;
    };
    let page = usize::from(area.height.saturating_sub(2));
    let visible = request.shown.take() == Some((area.width, area.height, request.scroll));
    match (key.code, key.modifiers) {
        (KeyCode::Esc, _) => {
            state.verification.session_request = None;
            state.status = Some("Session proof canceled".into());
        }
        (KeyCode::Char('r'), KeyModifiers::CONTROL) => {
            if visible
                && request.snapshot.is_some()
                && key.kind == crossterm::event::KeyEventKind::Press
            {
                request.confirmed = true;
            }
        }
        (KeyCode::Down, _) => request.scroll = request.scroll.saturating_add(1),
        (KeyCode::Up, _) => request.scroll = request.scroll.saturating_sub(1),
        (KeyCode::PageDown, _) => request.scroll = request.scroll.saturating_add(page),
        (KeyCode::PageUp, _) => request.scroll = request.scroll.saturating_sub(page),
        _ => return false,
    }
    true
}
