//! Live commentary uses the same scroll window as the conversation.
//! Only the latest public update per visible speaker survives a redraw.
use super::{
    agent_roster_label, user_prompt_bg, AppState, Line, Span, Style, Theme, ThreadRow,
    ThreadRowKind,
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

pub(super) fn append(
    rows: &mut Vec<ThreadRow>,
    state: &AppState,
    id: &str,
    mission: Option<&str>,
    width: usize,
) {
    let Some(agent) = state.agents.agents_get(id) else {
        return;
    };
    if width < 7 || agent.shadow || mission != agent.current_mission.as_deref() {
        return;
    }
    let Some(text) = state
        .agents
        .active_turns
        .get(id)
        .and_then(|turn| turn.progress_for(mission))
    else {
        return;
    };

    // Leave one cell of breathing room on the right. Avoid stretching
    // paragraphs across an entire ultra-wide display.
    let measure = (width - 5).min(92);
    let kind = ThreadRowKind::Progress {
        speaker: agent_roster_label(agent).into(),
        panel_width: measure + 5,
    };
    let lines = wrap(text, measure);
    for (i, body) in lines.iter().enumerate() {
        let rail = match (i == 0, i + 1 == lines.len()) {
            (true, true) => '▸',
            (true, false) => '╭',
            (false, true) => '╰',
            _ => '│',
        };
        rows.push(ThreadRow {
            text: format!("  {rail} {body}"),
            kind: kind.clone(),
        });
    }
}

fn wrap(text: &str, measure: usize) -> Vec<&str> {
    let mut lines = Vec::new();
    for paragraph in text.lines() {
        let mut start = 0;
        let mut cells = 0;
        // Whitespace was normalized when the public event arrived.
        let mut end = 0;
        for piece in paragraph.split_inclusive(' ') {
            let offset = end;
            end += piece.len();
            let word = piece.trim_end();
            let size = word.width();
            let gap = usize::from(cells > 0);
            if cells + gap + size <= measure {
                cells += gap + size;
                continue;
            }
            if offset > start {
                lines.push(&paragraph[start..offset - 1]);
                start = offset;
            }
            cells = size;
            if size > measure {
                cells = 0;
                for (idx, glyph) in word.grapheme_indices(true) {
                    let n = glyph.width();
                    if cells + n > measure && cells > 0 {
                        lines.push(&paragraph[start..offset + idx]);
                        start = offset + idx;
                        cells = 0;
                    }
                    cells += n;
                }
            }
        }
        lines.push(&paragraph[start..]);
    }
    lines
}

pub(super) fn line(text: &str, width: usize, theme: &Theme) -> Line<'static> {
    let (rail, body) = text.split_at_checked("  │ ".len()).unwrap_or(("", text));
    Line::from(vec![
        Span::styled(rail.to_owned(), Style::default().fg(theme.accent)),
        Span::styled(body.to_owned(), Style::default().fg(theme.foreground)),
        // Fill the panel only for visible rows. Selection still uses the
        // original text, without trailing spaces.
        Span::raw(" ".repeat(width.saturating_sub(text.width()))),
    ])
    .style(Style::default().bg(user_prompt_bg(theme)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_panel_fills_every_row_in_the_active_theme() {
        let theme = Theme::default();
        for text in ["  ╭ A longer opening", "  │ 風", "  ╰ Finish", "  ▸ Update"] {
            let row = line(text, 40, &theme);
            assert_eq!(row.width(), 40);
            assert_eq!(row.style.bg, Some(user_prompt_bg(&theme)));
            assert_eq!(row.spans[0].style.fg, Some(theme.accent));
            assert_eq!(row.spans[1].style.fg, Some(theme.foreground));
        }
    }

    #[test]
    fn wrapped_note_preserves_paragraphs_long_tokens_and_joined_emoji() {
        let note = "Undo a crossing\n👩‍💻👩‍💻👩‍💻 refuels\nDone";
        assert_eq!(
            wrap(note, 4),
            [
                "Undo",
                "a",
                "cros",
                "sing",
                "👩‍💻👩‍💻",
                "👩‍💻",
                "refu",
                "els",
                "Done"
            ]
        );
    }
}
