//! Live commentary uses the same scroll window as the conversation.
//! Only the latest public update per visible speaker survives a redraw.
use super::{
    breather::WIDE_TURN, dim_bg_towards, Line, Span, Style, Theme, ThreadRow, ThreadRowKind,
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

// Both ends of each link occupy the same number of cells. The last row
// turns toward the message, including when there is only one row.
const LIVE: (&str, &str) = ("  │  ", "  ╰─ ");
const FINISHED: (&str, &str) = ("    │  ", "    ╰─ ");
const COMPACT: (&str, &str) = ("│ ", "╰ ");
const MIN_WIDTH: usize = 7;

/// Leave the full task width in small splits. The frame uses two extra
/// cells on the right and fits the connector in the existing left margin.
pub(super) fn frame_width(width: usize) -> Option<u16> {
    u16::try_from(width)
        .ok()
        .filter(|w| *w >= 40)
        .map(|w| w - 1)
}

pub(super) fn detail(text: &str, width: usize) -> ThreadRow {
    let stem = if width < WIDE_TURN { COMPACT.0 } else { LIVE.0 };
    let frame_width = frame_width(width);
    let room = body_width(width, stem, frame_width);
    ThreadRow {
        text: format!("{stem}{}", super::finished::fit(text, room)),
        kind: ThreadRowKind::ProgressDetail {
            body_start: stem.len(),
            frame_width,
        },
    }
}

fn body_width(width: usize, stem: &str, frame_width: Option<u16>) -> usize {
    frame_width.map_or(width - 1, |w| usize::from(w) - 2) - stem.width()
}

pub(super) fn visible(text: &str, width: usize) -> bool {
    width >= MIN_WIDTH && !text.is_empty()
}

pub(super) fn append(rows: &mut Vec<ThreadRow>, badge: &str, text: &str, width: usize) {
    append_note(rows, badge, text, width, LIVE, frame_width(width));
}

pub(super) fn append_debug(rows: &mut Vec<ThreadRow>, badge: &str, text: &str, width: usize) {
    append_note(rows, badge, text, width, LIVE, None);
}

pub(super) fn append_finished(rows: &mut Vec<ThreadRow>, badge: &str, text: &str, width: usize) {
    append_note(rows, badge, text, width, FINISHED, None);
}

fn append_note(
    rows: &mut Vec<ThreadRow>,
    badge: &str,
    text: &str,
    width: usize,
    link: (&str, &str),
    frame_width: Option<u16>,
) {
    if !visible(text, width) {
        return;
    }
    let (stem, end) = if width < WIDE_TURN { COMPACT } else { link };
    let speaker: std::sync::Arc<str> = badge.into();
    let room = body_width(width, stem, frame_width);
    let mut lines = wrap(text, room).into_iter().peekable();
    while let Some(body) = lines.next() {
        let prefix = if lines.peek().is_some() { stem } else { end };
        rows.push(ThreadRow {
            text: format!("{prefix}{body}"),
            kind: ThreadRowKind::Progress {
                speaker: speaker.clone(),
                body_start: prefix.len(),
                frame_width,
            },
        });
    }
    if let Some(width) = frame_width {
        rows.push(ThreadRow {
            text: String::new(),
            kind: ThreadRowKind::ProgressBottom { width },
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
    let short = speaker.split_once(" · ").map_or_else(
        || speaker.rsplit_once('/').map_or(speaker, |(_, id)| id),
        |(callsign, _)| callsign,
    );
    let compact = short.rfind('#').map_or(short, |i| &short[i..]);
    [
        format!("▴ {speaker} · Update"),
        format!("▴ {short}"),
        format!("▴ {compact}"),
    ]
    .into_iter()
    .find(|label| label.width() <= free)
}

pub(super) fn edge(theme: &Theme) -> Style {
    let tint = dim_bg_towards(theme.accent, theme.muted, 50);
    Style::default().fg(dim_bg_towards(tint, theme.background, 62))
}

pub(super) fn line(
    text: &str,
    body_start: usize,
    frame_width: Option<u16>,
    detail: bool,
    theme: &Theme,
) -> Line<'static> {
    let (prefix, mut body) = text.split_at_checked(body_start).unwrap_or(("", text));
    let bar = dim_bg_towards(theme.accent, theme.background, 35);
    let normal = Style::default().fg(theme.hl.heading);
    let mut spans = Vec::with_capacity(4);
    let prefix = if frame_width.is_some() {
        spans.push(Span::styled("│", edge(theme)));
        prefix.strip_prefix(' ').unwrap_or(prefix)
    } else {
        prefix
    };
    spans.push(Span::styled(prefix.to_owned(), Style::default().fg(bar)));
    if detail {
        spans.push(Span::styled(body.to_owned(), theme.status_idle_style()));
        body = "";
    }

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
    // Paint the right margin only for visible rows. Keep it out of copied text.
    if let Some(width) = frame_width {
        let gap = usize::from(width).saturating_sub(text.width() + 1);
        let mut right = " ".repeat(gap);
        right.push('│');
        spans.push(Span::styled(right, edge(theme)));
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
        assert_eq!(
            speaker_label("Arctic Kite · vendor/model", 13).unwrap(),
            "▴ Arctic Kite"
        );
    }

    #[test]
    fn progress_keeps_the_chat_background_and_highlights_complete_code() {
        let theme = Theme::default();
        for prefix in [LIVE, FINISHED, COMPACT]
            .into_iter()
            .flat_map(|(stem, end)| [stem, end])
        {
            let text = format!("{prefix}Running `cargo test` on 風 and `unfinished");
            let row = line(&text, prefix.len(), None, false, &theme);
            assert_eq!(row.width(), text.width());
            assert_eq!(row.to_string(), text);
            assert!(row.style.bg.is_none());
            assert!(row.spans.iter().all(|span| span.style.bg.is_none()));
            assert_eq!(row.spans[0].content, prefix);
            assert_ne!(row.spans[0].style.fg, row.spans[1].style.fg);
            assert_eq!(row.spans[1].style.fg, Some(theme.hl.heading));
            assert_eq!(row.spans[2].style.fg, Some(theme.accent));
            assert_eq!(row.spans[3].style.fg, Some(theme.hl.heading));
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
