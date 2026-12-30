//! Live commentary uses the same scroll window as the conversation.
//! Only the latest public update per visible speaker survives a redraw.
use super::{
    breather::WIDE_TURN, dim_bg_towards, Line, Span, Style, Theme, ThreadRow, ThreadRowKind,
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

pub(super) fn append(rows: &mut Vec<ThreadRow>, badge: &str, text: &str, width: usize) {
    if width < 7 {
        return;
    }

    let (stem, end) = if width >= WIDE_TURN {
        ("  │  ", "  ╰─ ")
    } else {
        ("│ ", "╰ ")
    };
    append_note(rows, badge, text, width, stem, end);
}

pub(super) fn append_finished(rows: &mut Vec<ThreadRow>, badge: &str, text: &str, width: usize) {
    if width < WIDE_TURN {
        return append(rows, badge, text, width);
    }
    append_note(rows, badge, text, width, "    │  ", "    ╰─ ");
}

fn append_note(
    rows: &mut Vec<ThreadRow>,
    badge: &str,
    text: &str,
    width: usize,
    stem: &str,
    end: &str,
) {
    let lines = wrap(text, width - stem.width() - 1);
    let speaker: std::sync::Arc<str> = badge.replace("#clone-", " #").into();
    for (i, body) in lines.iter().enumerate() {
        let rail = if i + 1 == lines.len() { end } else { stem };
        rows.push(ThreadRow {
            text: format!("{rail}{body}"),
            kind: ThreadRowKind::Progress {
                speaker: speaker.clone(),
                body_start: rail.len(),
            },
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

/// Preserve the distinguishing part of a lane name in compact panes.
/// Do not truncate two different teammates to the same visible prefix.
pub(super) fn speaker_label(speaker: &str, free: usize) -> Option<String> {
    let short = speaker.rsplit_once('/').map_or(speaker, |(_, id)| id);
    let compact = short.rfind('#').map_or(short, |i| &short[i..]);
    [
        format!("▴ {speaker} · Update"),
        format!("▴ {short}"),
        format!("▴ {compact}"),
    ]
    .into_iter()
    .find(|label| label.width() <= free)
}

pub(super) fn line(text: &str, body_start: usize, theme: &Theme) -> Line<'static> {
    let (rail, mut body) = text.split_at_checked(body_start).unwrap_or(("", text));
    let connector = dim_bg_towards(theme.accent, theme.background, 45);
    let normal = Style::default().fg(theme.foreground);
    let mut spans = vec![Span::styled(
        rail.to_owned(),
        Style::default().fg(connector),
    )];

    // Preserve the original characters for selection. A streamed code span
    // stays plain until its closing backtick appears on the same line.
    while let Some(start) = body.find('`') {
        let Some(close) = body[start + 1..].find('`') else {
            break;
        };
        let end = start + close + 2;
        if start > 0 {
            spans.push(Span::styled(body[..start].to_owned(), normal));
        }
        spans.push(Span::styled(
            body[start..end].to_owned(),
            normal.fg(theme.accent),
        ));
        body = &body[end..];
    }
    if !body.is_empty() {
        spans.push(Span::styled(body.to_owned(), normal));
    }
    Line::from(spans)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speaker_label_keeps_the_lane_when_the_role_will_not_fit() {
        let lane = "Writer/メイン#clone-02";
        assert_eq!(
            speaker_label(lane, 48).unwrap(),
            "▴ Writer/メイン#clone-02 · Update"
        );
        assert_eq!(speaker_label(lane, 17).unwrap(), "▴ メイン#clone-02");
        assert_eq!(speaker_label(lane, 16).unwrap(), "▴ #clone-02");
        assert!(speaker_label(lane, 10).is_none());
    }

    #[test]
    fn progress_keeps_the_chat_background_and_highlights_complete_code() {
        let theme = Theme::default();
        for rail in ["  │  ", "  ╰─ ", "│ ", "╰ "] {
            let text = format!("{rail}Running `cargo test` on 風 and `unfinished");
            let row = line(&text, rail.len(), &theme);
            assert_eq!(row.width(), text.width());
            assert_eq!(row.to_string(), text);
            assert!(row.style.bg.is_none());
            assert!(row.spans.iter().all(|span| span.style.bg.is_none()));
            assert_eq!(row.spans[0].content, rail);
            assert_eq!(row.spans[1].style.fg, Some(theme.foreground));
            assert_eq!(row.spans[2].style.fg, Some(theme.accent));
            assert_eq!(row.spans[3].style.fg, Some(theme.foreground));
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
