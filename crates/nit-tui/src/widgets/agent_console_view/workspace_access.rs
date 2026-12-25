use super::{
    compute_console_layout, wrap_visual_line, AppState, Block, BorderType, Borders, Frame, Line,
    Modifier, Paragraph, Rect, Span, Style, Theme,
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use nit_core::state::WorkspaceAccess;
use ratatui::widgets::Clear;

const SWITCH: u16 = 11; // " Auto " + " OFF " or " ON  "
const HINT: u16 = 7; // " /auto "

pub(super) fn switch_rect(composer: Rect, state: &AppState) -> Option<Rect> {
    if composer.width < SWITCH + 2
        || state.multipane.is_some()
        || state.terminal_pane_active
        || matches!(
            state.workspace_access,
            WorkspaceAccess::Configured
                | WorkspaceAccess::Pending { .. }
                | WorkspaceAccess::ConfirmAuto { .. }
        )
    {
        return None;
    }
    let has_queue =
        !state.agents.queued_codex_turns.is_empty() || !state.agents.queued_claude_turns.is_empty();
    let width = if composer.width >= 42 && !has_queue {
        SWITCH + HINT
    } else {
        SWITCH
    };
    Some(Rect::new(
        composer.right() - 1 - width,
        composer.bottom() - 1,
        width,
        1,
    ))
}

pub(super) fn render_switch(frame: &mut Frame, area: Rect, state: &AppState, theme: &Theme) {
    let active = state.workspace_access.unattended(&state.workspace_root);
    let bold = Style::default().add_modifier(Modifier::BOLD);
    let mut spans = vec![
        Span::styled(" Auto ", bold.bg(theme.cursor_line_bg).fg(theme.foreground)),
        Span::styled(
            if active { " ON  " } else { " OFF " },
            bold.bg(if active { theme.warning } else { theme.muted })
                .fg(theme.background),
        ),
    ];
    if area.width > SWITCH {
        spans.push(Span::styled(
            " /auto ",
            Style::default().fg(theme.muted).bg(theme.background),
        ));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

pub fn auto_toggle_hit(area: Rect, state: &AppState, column: u16, row: u16) -> bool {
    if row != area.bottom().saturating_sub(2) {
        return false;
    }
    compute_console_layout(area, state)
        .filter(|layout| layout.input_boxed)
        .and_then(|layout| switch_rect(layout.input_chunk, state))
        .is_some_and(|rect| rect.contains((column, row).into()))
}

struct Prompt {
    area: Rect,
    title: &'static str,
    emphasis: Style,
    lines: Vec<Line<'static>>,
    buttons: Vec<(Rect, KeyEvent)>,
}

fn prompt(inner: Rect, composer: Rect, state: &AppState, theme: &Theme) -> Option<Prompt> {
    let (root, full) = match &state.workspace_access {
        WorkspaceAccess::Pending { root, .. } => (root, false),
        WorkspaceAccess::ConfirmAuto { root, .. } => (root, true),
        _ => return None,
    };
    let accent = if full { theme.warning } else { theme.accent };
    let emphasis = Style::default().fg(accent).add_modifier(Modifier::BOLD);
    let normal = Style::default().fg(theme.foreground);
    let width = usize::from(inner.width.saturating_sub(4)).max(1);
    let title = if full {
        " Enable Auto? "
    } else {
        " Allow workspace edits? "
    };
    let mut lines = Vec::new();
    let mut paragraph = |text: &str, style| {
        lines.extend(
            wrap_visual_line(text, width)
                .into_iter()
                .map(|line| Line::styled(format!(" {line}"), style)),
        );
    };
    paragraph(
        &root.to_string_lossy().replace(char::is_control, "�"),
        emphasis,
    );
    if full {
        paragraph(
            "This session gives Codex full access, including edits outside this workspace.",
            normal,
        );
        paragraph("Claude uses automatic review.", normal);
    } else {
        paragraph("This workspace · This session only", normal);
        if width >= 44 {
            paragraph(
                "Codex workspace-write · Claude accepts edits",
                Style::default().fg(theme.muted),
            );
        }
    }

    let mut buttons = Vec::new();
    let mut row = Line::default();
    let mut choice = |key: &str, label: &str, event| {
        let size = key.len() + label.len() + 3;
        if row.width() + size > width + 2 && !row.spans.is_empty() {
            lines.push(std::mem::take(&mut row));
        }
        let rect = Rect::new(
            row.width() as u16 + 1,
            lines.len() as u16 + 1,
            size as u16,
            1,
        );
        buttons.push((rect, event));
        row.spans.push(Span::styled(format!(" {key} "), emphasis));
        row.spans.push(Span::styled(format!("{label} "), normal));
    };
    let ctrl = |ch| KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL);
    if full {
        choice("Ctrl+Y", "Enable Auto", ctrl('y'));
    } else {
        choice("Ctrl+Y", "Allow & send", ctrl('y'));
        choice(
            "Ctrl+N",
            if width >= 36 {
                "Keep provider settings & send"
            } else {
                "Keep settings & send"
            },
            ctrl('n'),
        );
    }
    choice(
        "Esc",
        "Cancel",
        KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
    );
    lines.push(row);

    let height = inner.height.min(lines.len() as u16 + 2);
    let y = composer.y.saturating_sub(height).max(inner.y);
    let area = Rect::new(inner.x, y, inner.width, height);
    Some(Prompt {
        area,
        title,
        emphasis,
        lines,
        buttons,
    })
}

pub fn workspace_choice_hit(
    area: Rect,
    state: &AppState,
    column: u16,
    row: u16,
) -> Option<KeyEvent> {
    if state.terminal_pane_active
        || state.multipane.is_some()
        || state.agents.artifacts_popup_open
        || !matches!(
            state.workspace_access,
            WorkspaceAccess::Pending { .. } | WorkspaceAccess::ConfirmAuto { .. }
        )
    {
        return None;
    }
    let layout = compute_console_layout(area, state)?;
    let inner = Block::default().borders(Borders::ALL).inner(area);
    let card = prompt(inner, layout.input_chunk, state, &Theme::default())?;
    if !Block::default()
        .borders(Borders::ALL)
        .inner(card.area)
        .contains((column, row).into())
    {
        return None;
    }
    let point = (column - card.area.x, row - card.area.y).into();
    card.buttons
        .into_iter()
        .find_map(|(rect, event)| rect.contains(point).then_some(event))
}

/// Draw immediately above the composer, leaving the exact draft in place.
pub(super) fn render(
    frame: &mut Frame,
    inner: Rect,
    composer: Rect,
    state: &AppState,
    theme: &Theme,
) -> bool {
    let Some(card) = prompt(inner, composer, state, theme) else {
        return false;
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(card.emphasis)
        .style(Style::default().bg(theme.popup_background))
        .title(Line::styled(card.title, card.emphasis));
    frame.render_widget(Clear, card.area);
    frame.render_widget(Paragraph::new(card.lines).block(block), card.area);
    true
}
