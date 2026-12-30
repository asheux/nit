use super::{
    compute_console_layout, wrap_visual_line, AppState, Block, BorderType, Borders, Frame, Line,
    Modifier, Paragraph, Rect, Span, Style, Theme,
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use nit_core::state::{AutoNotice, WorkspaceAccess};
use ratatui::layout::Alignment;
use ratatui::widgets::Clear;
use std::time::Duration;

const SWITCH: u16 = 11; // " Auto " + " OFF " or " ON  "
const HINT: u16 = 7; // " /auto "

/// Reuse the one-line hint above the composer. No prompt, queue or conversation
/// rows move when the notice appears or expires.
pub(super) fn render_notice(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    theme: &Theme,
) -> bool {
    let Some((since, notice)) = state.auto_notice else {
        return false;
    };
    if since.elapsed() >= Duration::from_secs(4) || pending(state) {
        return false;
    }
    let (title, detail, short) = match notice {
        AutoNotice::Enabled => (
            " Auto on ",
            "Claude and Codex · This session only",
            "Claude and Codex",
        ),
        AutoNotice::EnabledDuringTurn => (
            " Auto on ",
            "Running and queued turns keep their access",
            "New turns only",
        ),
        AutoNotice::Disabled => (
            " Auto off ",
            "New turns use default permissions",
            "Default permissions",
        ),
        AutoNotice::DisabledDuringTurn => (
            " Auto off ",
            "Running turns keep their access",
            "Active turns unchanged",
        ),
    };
    let width = usize::from(area.width);
    if title.len() > width {
        return false;
    }
    let mut spans = vec![Span::styled(
        title,
        Style::default()
            .fg(theme.accent)
            .bg(theme.selection_bg)
            .add_modifier(Modifier::BOLD),
    )];
    if let Some(text) = [detail, short]
        .into_iter()
        .find(|text| title.len() + unicode_width::UnicodeWidthStr::width(*text) + 2 <= width)
    {
        spans.push(Span::styled(
            format!(" {text} "),
            Style::default().fg(theme.foreground),
        ));
    }
    frame.render_widget(
        Paragraph::new(Line::from(spans)).alignment(Alignment::Right),
        area,
    );
    true
}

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
        if full {
            "New turns · Both backends · This session only"
        } else {
            "Both backends · This session only"
        },
        normal,
    );
    paragraph(
        &root.to_string_lossy().replace(char::is_control, "�"),
        Style::default().fg(theme.muted),
    );
    if full {
        // Order the explanations like the chat recipient. The grant itself
        // covers both providers, including later turns after switching models.
        let mut policies = [
            (
                "Codex",
                "Full access · No prompts, even outside this workspace",
            ),
            ("Claude", "Auto mode · Can still deny actions"),
        ];
        if state.agents.swarm_draft_target.is_none()
            && crate::app::chat_recipient(state)
                .and_then(|id| state.agents.agents_get(id))
                .is_some_and(|lane| lane.is_claude())
        {
            policies.reverse();
        }
        for (provider, policy) in policies {
            let label = Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD);
            for (index, text) in wrap_visual_line(policy, width.saturating_sub(8))
                .into_iter()
                .enumerate()
            {
                let name = if index == 0 { provider } else { "" };
                lines.push(Line::from(vec![
                    Span::styled(format!(" {name:<8}"), label),
                    Span::styled(text, normal),
                ]));
            }
        }
    } else {
        paragraph("Allow edits in this workspace.", normal);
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

    // A wrapped path can push the warning or choices out of view. Never
    // offer a partially drawn permission card or cover the pending draft.
    let height = lines.len() + 2;
    let columns = usize::from(inner.width.saturating_sub(2));
    if height > usize::from(composer.y.saturating_sub(inner.y))
        || title.len() > columns
        || lines.iter().any(|line| line.width() > columns)
    {
        return None;
    }
    let height = height as u16;
    let area = Rect::new(inner.x, composer.y - height, inner.width, height);
    Some(Prompt {
        area,
        title,
        emphasis,
        lines,
        buttons,
    })
}

fn pending(state: &AppState) -> bool {
    matches!(
        state.workspace_access,
        WorkspaceAccess::Pending { .. } | WorkspaceAccess::ConfirmAuto { .. }
    )
}

fn interactive_prompt(area: Rect, state: &AppState) -> Option<Prompt> {
    if state.terminal_pane_active
        || state.multipane.is_some()
        || state.agents.artifacts_popup_open
        || !pending(state)
    {
        return None;
    }
    let layout = compute_console_layout(area, state)?;
    let inner = Block::default().borders(Borders::ALL).inner(area);
    prompt(inner, layout.input_chunk, state, &Theme::default())
}

pub fn workspace_choice_visible(area: Rect, state: &AppState) -> bool {
    interactive_prompt(area, state).is_some()
}

pub fn workspace_choice_hit(
    area: Rect,
    state: &AppState,
    column: u16,
    row: u16,
) -> Option<KeyEvent> {
    let card = interactive_prompt(area, state)?;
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

pub(super) fn render_resize(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    theme: &Theme,
) -> bool {
    if !pending(state) {
        return false;
    }
    let hint = [
        "Resize chat to review access · Esc cancels",
        "Resize chat · Esc cancels",
        "Resize · Esc",
        "Resize",
    ]
    .into_iter()
    .find(|hint| hint.chars().count() <= usize::from(area.width))
    .unwrap_or("↔");
    frame.render_widget(Clear, area);
    frame.render_widget(
        Paragraph::new(hint).style(Style::default().fg(theme.warning)),
        area,
    );
    true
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
        let row = Rect::new(inner.x, composer.y.saturating_sub(1), inner.width, 1);
        return render_resize(frame, row, state, theme);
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

#[cfg(test)]
#[test]
fn resize_replaces_all_choices_until_the_warning_fits() {
    use nit_core::Buffer;
    use ratatui::{backend::TestBackend, Terminal};
    let mut state = AppState::new(
        "/work/project".into(),
        Buffer::empty("editor", None),
        Buffer::empty("notes", None),
    );
    state.workspace_access = WorkspaceAccess::ConfirmAuto {
        root: state.workspace_root.clone(),
        draft: String::new(),
        from_command: false,
        previous: Box::new(WorkspaceAccess::Ask),
    };
    for (w, h) in [(80, 4), (80, 9), (22, 30), (84, 18)] {
        let area = Rect::new(0, 0, w, h);
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        terminal
            .draw(|frame| {
                super::render(
                    frame,
                    area,
                    &mut state,
                    &Default::default(),
                    &Theme::default(),
                );
            })
            .unwrap();
        let text = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect::<String>();
        let visible = (w, h) == (84, 18);
        assert_eq!(workspace_choice_visible(area, &state), visible);
        assert_eq!(text.contains("Resize"), !visible);
        assert_eq!(text.contains("Ctrl+Y"), visible);
        assert_eq!(text.contains("outside this workspace"), visible);
        if !visible {
            assert!(workspace_choice_hit(area, &state, 4, h - 4).is_none());
        }
    }
}
