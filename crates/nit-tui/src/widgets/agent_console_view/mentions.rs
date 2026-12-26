//! A transient list anchored to the input, without changing transcript scroll.
use super::{
    compute_console_layout, compute_pane_layout, AppState, ConsoleLayout, Frame, Line, Modifier,
    PaneSession, Paragraph, Rect, Span, Style, Theme,
};
use crate::composer::{Choice, Kind, Menu};
use ratatui::widgets::Clear;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

pub(super) fn placeholder(width: u16, theme: &Theme) -> Line<'static> {
    let key = Style::default()
        .fg(theme.accent)
        .add_modifier(Modifier::BOLD);
    let hint = theme.status_idle_style();
    // Leave the first cell free for the insertion cursor.
    let (at, slash) = match width {
        40.. => (" agents, files & actions   ", " commands"),
        33.. => (" agents & actions   ", " commands"),
        22.. => (" agents   ", " commands"),
        5.. => ("  ", ""),
        _ => ("", ""),
    };
    Line::from(vec![
        Span::raw(" "),
        Span::styled("@", key),
        Span::styled(at, hint),
        Span::styled("/", key),
        Span::styled(slash, hint),
    ])
}

struct Window {
    area: Rect,
    first: usize,
}

fn window(layout: &ConsoleLayout, count: usize, selected: usize) -> Window {
    let input = layout.input_chunk;
    // Both layouts reserve one context row and one thread row even at minimum height.
    let available = input.y - layout.thread_area.y + 1;
    let rows = count.clamp(1, 6).min(available.saturating_sub(1) as usize);
    let height = rows as u16 + 1;
    Window {
        area: Rect::new(input.x, input.y - height, input.width, height),
        first: selected
            .saturating_sub(rows / 2)
            .min(count.saturating_sub(rows)),
    }
}

pub(crate) enum Hit {
    Header,
    Item(usize),
}

fn hit(layout: ConsoleLayout, menu: &Menu, x: u16, y: u16) -> Option<Hit> {
    let Window { area, first } = window(&layout, menu.choices.len(), menu.selected.unwrap_or(0));
    area.contains((x, y).into()).then(|| {
        if y == area.y || menu.choices.is_empty() {
            Hit::Header
        } else {
            Hit::Item(first + usize::from(y - area.y - 1))
        }
    })
}

pub(crate) fn station_hit(
    area: Rect,
    state: &AppState,
    menu: &Menu,
    x: u16,
    y: u16,
) -> Option<Hit> {
    hit(compute_console_layout(area, state)?, menu, x, y)
}

pub(crate) fn pane_hit(area: Rect, pane: &PaneSession, menu: &Menu, x: u16, y: u16) -> Option<Hit> {
    hit(
        compute_pane_layout(area, &pane.chat_input, pane.chat_input_cursor)?,
        menu,
        x,
        y,
    )
}

fn header(menu: &Menu, width: usize, theme: &Theme) -> Line<'static> {
    let title = match menu.kind {
        Kind::At => "@ Agents & actions",
        Kind::Inline => "@ Mentions",
        Kind::Agent => "@ Agents",
        Kind::Task => "@ Tasks",
        Kind::Slash => "/ Commands",
        Kind::Tools => "/ MCP tools",
        Kind::Skills => "/ Skills",
    };
    let count = menu.choices.len();
    let working = menu.choices.iter().filter(|c| c.badge == "Running").count();
    let pos = if count == 0 {
        String::new()
    } else if let Some(index) = menu.selected {
        let mut position = format!("  {}/{}", index + 1, count);
        if working > 0 && width >= 75 {
            position.push_str(&format!("  ·  {working} working"));
        }
        position
    } else {
        "  Choose again".to_string()
    };
    let title = if title.width() + pos.width() + 2 + 13 <= width {
        title
    } else {
        &title[..1]
    };
    let left = format!(" {title}");
    let remaining = width.saturating_sub(left.width() + pos.width());
    let hints: &[&str] = if count == 0 {
        &["Esc dismiss", "Esc"]
    } else if menu.selected.is_none() {
        &["↑↓ choose   Esc dismiss", "↑↓ choose", "↑↓"]
    } else {
        &[
            "↑↓ move   Tab/Enter insert   Esc dismiss",
            "↑↓   Tab/Enter   Esc",
            "↑↓ Tab Esc",
            "Tab",
        ]
    };
    let keys = hints
        .iter()
        .copied()
        .find(|s| s.width() + 3 <= remaining)
        .unwrap_or("");
    let mut spans = vec![Span::styled(
        left,
        Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD),
    )];
    if pos.width() + 2 <= width {
        spans.push(Span::styled(pos, theme.status_idle_style()));
    }
    if !keys.is_empty() {
        let mut gap = remaining - keys.width() - 1;
        // Preview exactly what Tab will insert, especially when the visible
        // label is a friendly name or a task has multiple possible owners.
        if let Some(choice) = menu.selected.and_then(|i| menu.choices.get(i)) {
            let insert = choice.insert.trim();
            if insert != choice.label && insert.width() + 7 <= gap {
                let preview = format!("   → {insert}");
                gap -= preview.width();
                spans.push(Span::styled(preview, Style::default().fg(theme.foreground)));
            }
        }
        spans.push(Span::raw(" ".repeat(gap)));
        spans.push(Span::styled(keys, theme.status_idle_style()));
    }
    Line::from(spans)
}

// Keep each column on one line and never split a grapheme at a cell boundary.
pub(super) fn fit(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut used = 0;
    let mut end = 0;
    for g in text.graphemes(true) {
        let g = if g.contains(char::is_control) { " " } else { g };
        used += g.width();
        if used > width {
            out.truncate(end);
            out.push('…');
            break;
        }
        out.push_str(g);
        if used < width {
            end = out.len();
        }
    }
    out
}

fn highlight(row: &mut Vec<Span<'static>>, text: String, query: &str, base: Style, theme: &Theme) {
    // ASCII folding preserves byte offsets; non-ASCII queries still match literally.
    if !query.is_empty() {
        if let Some(start) = text.to_ascii_lowercase().find(&query.to_ascii_lowercase()) {
            let end = start + query.len();
            // Splitting the combining marks or joiners across spans would
            // change the number of terminal cells consumed by the label.
            let start = text
                .grapheme_indices(true)
                .take_while(|(i, _)| *i <= start)
                .last()
                .map_or(0, |(i, _)| i);
            let end = text
                .grapheme_indices(true)
                .find(|(i, _)| *i >= end)
                .map_or(text.len(), |(i, _)| i);
            row.push(Span::styled(text[..start].to_owned(), base));
            row.push(Span::styled(
                text[start..end].to_owned(),
                base.fg(theme.accent).add_modifier(Modifier::UNDERLINED),
            ));
            row.push(Span::styled(text[end..].to_owned(), base));
            return;
        }
    }
    row.push(Span::styled(text, base));
}

// Prefer the recipient over its role when both cannot fit. Reserve the
// clone number before truncating the model, otherwise siblings look alike.
fn fit_agent(label: &str, width: usize) -> String {
    if label.width() <= width {
        return fit(label, width);
    }
    let owner = label.rsplit_once(" · ").map_or(label, |(_, name)| name);
    if owner.width() <= width {
        return fit(owner, width);
    }
    let (base, kind, number) = if let Some((base, n)) = owner.rsplit_once("#chat-clone-") {
        (base, "c", n)
    } else if let Some((base, n)) = owner.rsplit_once("#clone-") {
        (base, "s", n)
    } else {
        return fit(owner, width);
    };
    if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
        return fit(owner, width);
    }
    let suffix = format!("#{kind}{number}");
    if width <= suffix.len() {
        // This suffix is entirely ASCII, including the validated digits.
        return suffix[suffix.len() - width..].to_owned();
    }
    format!("{}{suffix}", fit(base, width - suffix.len()))
}

fn label_for(choice: &Choice, width: usize) -> String {
    if choice.group == "Agent" {
        return fit_agent(&choice.label, width);
    }
    if choice.group != "File" || choice.label.width() <= width {
        return fit(&choice.label, width);
    }
    // Long repository paths often share a prefix. Keep the filename visible.
    let mut cells = 1;
    let mut start = choice.label.len();
    for (offset, g) in choice.label.grapheme_indices(true).rev() {
        cells += g.width();
        if cells > width {
            break;
        }
        start = offset;
    }
    format!("…{}", &choice.label[start..])
}

pub(super) fn render(frame: &mut Frame, layout: &ConsoleLayout, menu: &Menu, theme: &Theme) {
    let Window { area, first } = window(layout, menu.choices.len(), menu.selected.unwrap_or(0));
    let width = usize::from(area.width);
    let mut lines = vec![header(menu, width, theme)];
    if menu.choices.is_empty() {
        lines.push(Line::styled(
            fit(" No matches · Try a shorter query", width),
            theme.status_idle_style(),
        ));
    }
    let visible =
        &menu.choices[first..(first + usize::from(area.height - 1)).min(menu.choices.len())];
    let marker = if width >= 12 { " › " } else { "›" };
    let space = width - marker.width();
    let column =
        |value: fn(&Choice) -> &str| visible.iter().map(|c| value(c).width()).max().unwrap_or(0);
    let group = if space >= 32 {
        column(|c| c.group).min(12) + 2
    } else {
        0
    };
    let badge = if space >= 19 {
        column(|c| &c.badge).min(space / 3)
    } else {
        0
    };
    let body = space - group - if badge > 0 { badge + 2 } else { 0 };
    let name = if body >= 26 {
        column(|c| &c.label).min(body / 2)
    } else {
        body
    };
    for (i, choice) in visible.iter().enumerate() {
        let selected = Some(first + i) == menu.selected;
        let base = Style::default().fg(theme.foreground);
        let accent = Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD);
        let muted = if selected {
            base
        } else {
            theme.status_idle_style()
        };
        let mut row = vec![Span::styled(
            if selected {
                marker.to_string()
            } else {
                " ".repeat(marker.width())
            },
            accent,
        )];
        if group > 0 {
            let category = fit(choice.group, group - 2);
            let gap = group - category.width();
            row.push(Span::styled(category, Style::default().fg(theme.accent_2)));
            row.push(Span::raw(" ".repeat(gap)));
        }
        let label = label_for(choice, name);
        let gap = name.saturating_sub(label.width());
        highlight(
            &mut row,
            label,
            &menu.query,
            base.add_modifier(Modifier::BOLD),
            theme,
        );
        if body > name {
            row.push(Span::raw(" ".repeat(gap + 2)));
            highlight(
                &mut row,
                if choice.group == "Task" {
                    fit_agent(&choice.detail, body - name - 2)
                } else {
                    fit(&choice.detail, body - name - 2)
                },
                &menu.query,
                muted,
                theme,
            );
        }
        if badge > 0 && !choice.badge.is_empty() {
            let status = fit(&choice.badge, badge);
            let gap = width
                .saturating_sub(row.iter().map(Span::width).sum::<usize>() + status.width() + 1);
            row.push(Span::raw(" ".repeat(gap)));
            let color = match choice.badge.as_str() {
                "Error" | "Failed" => theme.error,
                "Waiting" | "Queued" | "Pending" | "Busy elsewhere" => theme.warning,
                "Running" | "Done" => theme.success,
                "Idle" => theme.muted,
                _ => theme.accent,
            };
            row.push(Span::styled(status, accent.fg(color)));
        }
        // Line style only paints occupied cells. Continue the selection to the edge.
        row.push(Span::raw(
            " ".repeat(width.saturating_sub(row.iter().map(Span::width).sum())),
        ));
        let bg = if selected {
            theme.selection_bg
        } else {
            theme.cursor_line_bg
        };
        lines.push(Line::from(row).style(Style::default().bg(bg)));
    }
    frame.render_widget(Clear, area);
    frame.render_widget(
        Paragraph::new(lines).style(Style::default().bg(theme.popup_background)),
        area,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_and_hints_fit_even_in_tiny_panes() {
        let theme = Theme::default();
        for width in 4..=80 {
            assert!(placeholder(width, &theme).width() <= usize::from(width));
        }
        assert_eq!(fit("e\u{301}海水", 4), "e\u{301}海…");
        assert_eq!(fit("海水", 2), "…");
        assert_eq!(fit("one\ntwo", 7), "one two");
    }

    #[test]
    fn narrow_agent_labels_preserve_clone_identity() {
        for (prefix, compact) in [
            ("writer#chat-clone-", "writer#c"),
            ("integrate · writer#clone-", "writer#s"),
        ] {
            let first = format!("{prefix}01");
            let second = format!("{prefix}02");
            assert_eq!(fit_agent(&first, 12), format!("{compact}01"));
            for width in 0..=first.width() + 2 {
                let shown = fit_agent(&first, width);
                assert!(shown.width() <= width, "{shown} at {width}");
                if width > 0 {
                    assert_ne!(shown, fit_agent(&second, width));
                }
                if width >= first.width() {
                    assert_eq!(shown, first);
                }
            }
        }
        assert_ne!(
            fit_agent("writer#chat-clone-01", 12),
            fit_agent("writer#clone-01", 12)
        );
        assert_eq!(fit_agent("review · writer", 8), "writer");
        assert_eq!(fit_agent("review · 海海海#clone-02", 7), "海…#s02");
        assert_eq!(fit_agent("e\u{301}ditor#chat-clone-10", 6), "e\u{301}…#c10");
    }

    #[test]
    fn narrow_panes_keep_highlights_and_hits_inside_the_picker() {
        use ratatui::{backend::TestBackend, Terminal};

        let theme = Theme::default();
        let mut menu = Menu {
            selected: Some(8),
            kind: Kind::Inline,
            query: "海".into(),
            choices: vec![
                Choice {
                    label: "src/海/another/path/to/海.rs".into(),
                    detail: "Long status".into(),
                    group: "File",
                    badge: "Bus disconnected".into(),
                    insert: "`src/海/another/path/to/海.rs` ".into(),
                    aliases: String::new(),
                    ids: String::new(),
                };
                9
            ],
        };
        for width in 4..=100 {
            let area = Rect::new(3, 1, width, 5);
            let pane = PaneSession {
                chat_input: "look @海".into(),
                chat_input_cursor: 7,
                ..Default::default()
            };
            let layout =
                compute_pane_layout(area, &pane.chat_input, pane.chat_input_cursor).unwrap();
            let mut term = Terminal::new(TestBackend::new(area.right(), area.bottom())).unwrap();
            term.draw(|frame| render(frame, &layout, &menu, &theme))
                .unwrap();
            let y = layout.input_chunk.y - 1;
            assert!(matches!(
                pane_hit(area, &pane, &menu, area.x, y),
                Some(Hit::Item(8))
            ));
            let buffer = term.backend().buffer();
            assert_eq!(buffer.get(area.x, y).bg, theme.selection_bg);
            if width >= 12 {
                assert!((area.x..area.right()).any(|x| {
                    let cell = buffer.get(x, y);
                    cell.symbol() == "海" && cell.modifier.contains(Modifier::UNDERLINED)
                }));
            }
        }
        menu.choices.clear();
        let area = Rect::new(0, 0, 32, 5);
        let layout = compute_pane_layout(area, "@", 1).unwrap();
        assert!(matches!(hit(layout, &menu, 0, 1), Some(Hit::Header)));
    }

    #[test]
    fn long_list_keeps_selection_visible_above_wrapped_pane_input() {
        for (width, height) in [(96, 24), (24, 6), (4, 3)] {
            let area = Rect::new(7, 5, width, height);
            let layout = compute_pane_layout(area, &"海".repeat(60), 60).unwrap();
            for selected in 0..20 {
                let Window { area: popup, first } = window(&layout, 20, selected);
                assert_eq!(popup.bottom(), layout.input_chunk.y);
                assert!(popup.y >= area.y);
                assert!((first..first + usize::from(popup.height - 1)).contains(&selected));
            }
        }
    }
}
