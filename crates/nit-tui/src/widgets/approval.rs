//! The only actionable rectangles are the buttons we actually painted.
//! Provider text stays inside the review area, separate from the controls.
use crate::Theme;
use nit_core::approval::{PendingApproval, TURN_PERMISSION};
use ratatui::{
    layout::{Alignment, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, Paragraph},
    Frame,
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Layout {
    pub allow: Option<Rect>,
    pub deny: Option<Rect>,
    pub max_scroll: usize,
    pub page: usize,
}

const DENY: &str = " Ctrl+N  Deny ";
const ALLOW: &str = " Ctrl+Y  Allow once ";
const TURN: &str = " Ctrl+Y  Allow for turn ";
const MIN_WIDTH: u16 = (TURN.len() + DENY.len() + 6) as u16;
const MIN_HEIGHT: u16 = 11;

// Preserve command quoting. Escape terminal controls, bidi overrides, other
// invisible codepoints and unusual whitespace instead of discarding them.
fn visible(text: &str, multiline: bool) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch.is_ascii_graphic() || ch == ' ' || (multiline && ch == '\n') {
            out.push(ch);
        } else if ch.is_whitespace()
            || ch.width().unwrap_or(0) == 0
            || ch.escape_debug().len() > 1
            || matches!(ch, '\u{115f}' | '\u{2800}' | '\u{3164}' | '\u{ffa0}')
        {
            out.extend(ch.escape_unicode());
        } else {
            out.push(ch);
        }
    }
    out
}

// Use slices, including for empty lines. A request can exceed u16::MAX
// display rows, so only convert the visible window to terminal coordinates.
fn wrap(text: &str, width: usize) -> Vec<(&str, bool)> {
    let mut rows = Vec::new();
    for line in text.split('\n') {
        let (mut start, mut used) = (0, 0);
        for (i, ch) in line.char_indices() {
            let cells = ch.width().unwrap_or(1);
            if used + cells > width {
                rows.push((&line[start..i], start != 0));
                start = i;
                used = 0;
            }
            used += cells;
        }
        rows.push((&line[start..], start != 0));
    }
    rows
}

fn centered(screen: Rect, width: u16, height: u16) -> Rect {
    Rect::new(
        screen.x + (screen.width - width) / 2,
        screen.y + (screen.height - height) / 2,
        width,
        height,
    )
}

fn resize(frame: &mut Frame<'_>, theme: &Theme) -> Layout {
    let screen = frame.size();
    let area = centered(screen, screen.width.min(48), screen.height.min(5));
    frame.render_widget(Clear, area);
    let style = Style::default()
        .fg(theme.warning)
        .bg(theme.popup_background);
    let mut layout = Layout::default();
    if area.height >= 2 && area.width >= DENY.len() as u16 {
        let hint = match area.width {
            40.. => format!("Resize to {MIN_WIDTH}×{MIN_HEIGHT} to review · Esc denies"),
            26.. => format!("Resize to {MIN_WIDTH}×{MIN_HEIGHT} to review"),
            _ => "Resize · Esc".into(),
        };
        let title = if area.height >= 3 && area.width >= 17 {
            "Approval required\n"
        } else {
            ""
        };
        frame.render_widget(
            Paragraph::new(format!("{title}{hint}"))
                .centered()
                .style(style),
            area,
        );
    }
    if area.height > 0 && area.width >= DENY.len() as u16 {
        let button = Rect::new(
            area.x + (area.width - DENY.len() as u16) / 2,
            area.bottom() - 1,
            DENY.len() as u16,
            1,
        );
        frame.render_widget(
            Paragraph::new(DENY).style(style.add_modifier(Modifier::BOLD)),
            button,
        );
        layout.deny = Some(button);
    } else {
        frame.render_widget(Paragraph::new("Esc denies").style(style), area);
    }
    layout
}

pub(crate) fn render(
    frame: &mut Frame<'_>,
    theme: &Theme,
    pending: &PendingApproval,
    scroll: usize,
    y_held: bool,
) -> Layout {
    let screen = frame.size();
    if screen.width < MIN_WIDTH || screen.height < MIN_HEIGHT {
        return resize(frame, theme);
    }
    let width = screen.width.saturating_sub(4).clamp(MIN_WIDTH, 96);
    let content = width - 4;
    let request = &pending.request;
    let folder = request
        .cwd
        .to_str()
        .map(str::to_owned)
        .unwrap_or_else(|| format!("{:?}", request.cwd));
    let mut fields = [
        ("Action", request.action.clone()),
        ("Agent", format!("{} · {}", request.provider, request.agent)),
        (
            "Mission",
            request
                .mission
                .as_deref()
                .unwrap_or("Direct chat")
                .to_owned(),
        ),
        ("Folder", folder),
    ];
    let mut text = String::new();
    for (label, value) in &mut fields {
        *value = visible(value, false);
        if value.width() + 9 > usize::from(content) {
            // The pinned summary can be compact only if the complete value
            // is available in the paginated review, before the action text.
            text.push_str(&format!("{label} · {value}\n"));
            let end = wrap(value, usize::from(content) - 10)[0].0.len();
            value.truncate(end);
            value.push('…');
        }
    }
    if !text.is_empty() {
        text.push('\n');
    }
    text.push_str(&visible(&request.details, true));
    let rows = wrap(&text, usize::from(content) - 2);
    // Borders, four fixed fields, details heading, scroll hint and decisions.
    let height =
        (9 + rows.len().clamp(4, 23) as u16).min(screen.height.saturating_sub(2).max(MIN_HEIGHT));
    let area = centered(screen, width, height);
    let page = usize::from(height - 9);
    let max_scroll = rows.len().saturating_sub(page);
    let start = scroll.min(max_scroll);
    let end = (start + page).min(rows.len());

    let normal = Style::default()
        .fg(theme.foreground)
        .bg(theme.popup_background);
    let muted = normal.fg(theme.muted);
    let bold = normal.add_modifier(Modifier::BOLD);
    let warning = bold.fg(theme.warning);
    let mut block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(warning)
        .style(normal)
        .title(Line::styled(" Approval required ", warning))
        .title_bottom(Line::styled(" Esc to deny ", muted));
    let mut queue = format!(" #{} · {} pending ", pending.id, pending.count);
    if queue.width() + 20 > usize::from(content) {
        queue = format!(" {} pending ", pending.count);
    }
    block = block.title(Line::styled(queue, muted).alignment(Alignment::Right));
    frame.render_widget(Clear, area);
    frame.render_widget(block, area);
    let row = |offset| Rect::new(area.x + 2, area.y + offset, content, 1);
    for (idx, (label, value)) in fields.into_iter().enumerate() {
        let style = if label == "Action" { warning } else { normal };
        let line = Line::from(vec![
            Span::styled(format!("{label:<9}"), muted),
            Span::styled(value, style),
        ]);
        frame.render_widget(Paragraph::new(line), row(1 + idx as u16));
    }

    let range = format!("{}–{} of {}", start + 1, end, rows.len());
    let heading = Line::from(vec![
        Span::styled("Details", bold.fg(theme.accent)),
        Span::styled(
            format!("{range:>width$}", width = usize::from(content) - 7),
            muted,
        ),
    ]);
    frame.render_widget(Paragraph::new(heading), row(5));
    let body = Rect::new(area.x + 2, area.y + 6, content, page as u16);
    let lines = rows[start..end]
        .iter()
        .map(|&(text, continued)| {
            Line::from(vec![
                Span::styled(if continued { "↳ " } else { "  " }, muted),
                Span::raw(text),
            ])
        })
        .collect::<Vec<_>>();
    frame.render_widget(
        Paragraph::new(lines).style(normal.bg(theme.panel_background)),
        body,
    );

    let ready = start == max_scroll;
    let for_turn = request.action == TURN_PERMISSION;
    let hint = if !ready {
        "PgDn to review more · ↑/↓ scroll"
    } else if y_held {
        "Click Allow or press Tab then Ctrl+Y"
    } else if max_scroll > 0 {
        "End of request · PgUp to review"
    } else if for_turn {
        "Permission lasts through this turn"
    } else {
        "Only this action will be allowed"
    };
    frame.render_widget(
        Paragraph::new(hint).style(if ready { muted } else { warning }),
        row(height - 3),
    );
    let label = match (ready, for_turn) {
        (true, true) if y_held => " Allow for turn ",
        (true, false) if y_held => " Allow once ",
        (true, true) => TURN,
        (true, false) => ALLOW,
        (false, true) => " Allow for turn (locked)",
        (false, false) => " Allow once (locked)",
    };
    let mut allow = row(height - 2);
    allow.width = label.len() as u16;
    let deny = Rect::new(allow.x + allow.width + 2, allow.y, DENY.len() as u16, 1);
    let active = bold.bg(theme.accent).fg(theme.background);
    frame.render_widget(
        Paragraph::new(label).style(if ready {
            active
        } else {
            muted.bg(theme.cursor_line_bg)
        }),
        allow,
    );
    frame.render_widget(
        Paragraph::new(DENY).style(bold.bg(theme.selection_bg)),
        deny,
    );
    Layout {
        allow: ready.then_some(allow),
        deny: Some(deny),
        max_scroll,
        page,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nit_core::approval::ApprovalRequest;
    use ratatui::{backend::TestBackend, Terminal};

    fn request(action: &str, details: &str) -> PendingApproval {
        PendingApproval {
            id: 17,
            count: 3,
            request: ApprovalRequest {
                provider: "Codex",
                agent: "writer-02".into(),
                mission: Some("mis-42".into()),
                cwd: "/work/project".into(),
                action: action.into(),
                details: details.into(),
            }
            .into(),
        }
    }

    fn draw(pending: &PendingApproval, width: u16, height: u16, scroll: usize) -> (Layout, String) {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        let mut layout = Layout::default();
        terminal
            .draw(|frame| {
                layout = render(frame, &Theme::default(), pending, scroll, false);
            })
            .unwrap();
        let text = terminal
            .backend()
            .buffer()
            .content()
            .chunks(width as usize)
            .map(|cells| cells.iter().map(|cell| cell.symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        (layout, text)
    }

    #[test]
    fn identity_scope_and_hitboxes_match_the_rendered_request() {
        for (action, label) in [("Run command", ALLOW), (TURN_PERMISSION, TURN)] {
            let pending = request(action, "touch 'a file'");
            let (layout, text) = draw(&pending, MIN_WIDTH, MIN_HEIGHT, 0);
            for item in [
                "Approval required",
                "3 pending",
                "Codex · writer-02",
                "mis-42",
                "/work/project",
                action,
                "touch 'a file'",
                "Esc to deny",
            ] {
                assert!(text.contains(item), "{item}\n{text}");
            }
            for (rect, expected) in [(layout.allow.unwrap(), label), (layout.deny.unwrap(), DENY)] {
                let actual = text
                    .lines()
                    .nth(rect.y as usize)
                    .unwrap()
                    .chars()
                    .skip(rect.x as usize)
                    .take(rect.width as usize)
                    .collect::<String>();
                assert_eq!(actual, expected, "{text}");
            }
        }
    }

    #[test]
    fn long_metadata_and_details_require_review_before_approval() {
        let mut pending = request("Run command", &format!("{}\nlast command", "x".repeat(250)));
        std::sync::Arc::get_mut(&mut pending.request).unwrap().cwd =
            format!("/work/{}/end-folder", "nested/".repeat(20)).into();
        let mut offset = 0;
        let mut seen = String::new();
        loop {
            let (layout, text) = draw(&pending, 52, 13, offset);
            seen.push_str(&text);
            assert!(layout.deny.is_some());
            if offset == layout.max_scroll {
                assert!(
                    layout.allow.is_some() && text.contains("last command"),
                    "{text}"
                );
                break;
            }
            assert!(layout.allow.is_none() && text.contains("PgDn"), "{text}");
            assert!(text.contains("(locked)") && !text.contains("Ctrl+Y"));
            assert!(layout.page > 0);
            offset = (offset + layout.page).min(layout.max_scroll);
        }
        assert!(seen.contains("end-folder"), "{seen}");
    }

    #[test]
    fn unsafe_text_is_visible_and_rows_preserve_hard_breaks_and_wide_cells() {
        let escaped = visible("a\x1b[2J\r\t\u{202e}\u{200b}\u{2800}\nb", true);
        assert_eq!(
            escaped,
            r"a\u{1b}[2J\u{d}\u{9}\u{202e}\u{200b}\u{2800}
b"
        );
        assert_eq!(visible("a\nb", false), r"a\u{a}b");
        assert_eq!(
            wrap("abc界z\n\nz", 4),
            [("abc", false), ("界z", true), ("", false), ("z", false)]
        );
        let pending = request("Read", &format!("{}z", "\n".repeat(65535)));
        let (layout, _) = draw(&pending, 70, 14, 0);
        assert_eq!(layout.page + layout.max_scroll, 65536);
        assert!(layout.allow.is_none());
    }

    #[test]
    fn insufficient_space_offers_denial_only() {
        let pending = request("Edit", "a.txt");
        for (width, height) in [(43, 20), (80, 10), (16, 3)] {
            let (layout, text) = draw(&pending, width, height, 0);
            assert!(layout.allow.is_none() && layout.deny.is_some());
            assert!(text.contains("Resize") && text.contains("Deny"), "{text}");
            assert!(!text.contains("Ctrl+Y"));
        }
    }
}
