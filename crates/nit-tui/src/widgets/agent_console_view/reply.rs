//! A bounded, display-only view of a reply. The original message stays intact
//! for Artifacts. Each row's style offsets refer to its visible UTF-8 text.
use super::{ThreadRow, ThreadRowKind};
use nit_core::state::ReplyTone;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

const MAX_BYTES: usize = 16 * 1024;
const MAX_ROWS: usize = 128;
const MEASURE: usize = 92;

pub(super) fn body(text: &str, width: usize) -> (Vec<ThreadRow>, bool) {
    if width == 0 {
        return (Vec::new(), !text.is_empty());
    }
    let mut truncated = text.len() > MAX_BYTES;
    let text = if truncated {
        // Include the first character past the limit when finding the last
        // boundary, in case the limit split a combining or emoji sequence.
        let mut end = MAX_BYTES + 1;
        while !text.is_char_boundary(end) {
            end += 1;
        }
        &text[..text[..end].grapheme_indices(true).next_back().unwrap().0]
    } else {
        text
    };
    let mut rows = Vec::new();
    let gutter = if width >= 8 { "  " } else { "" };
    let mut fence = None;
    let mut blank = false;
    for raw in clean(text).lines() {
        let trimmed = raw.trim();
        if let Some(marker) = fence {
            if trimmed == marker {
                fence = None;
                continue;
            }
        } else if let Some(marker) = opening_fence(trimmed) {
            fence = Some(marker);
            continue;
        } else if trimmed.is_empty() {
            blank = !rows.is_empty();
            continue;
        }

        if rows.len() + usize::from(blank) >= MAX_ROWS {
            return (rows, true);
        }
        if blank {
            rows.push(Line::default().finish());
            blank = false;
        }
        let code = fence.is_some();
        let mut row = Line::default();
        let tone = if code {
            ReplyTone::Code
        } else {
            ReplyTone::Plain
        };
        row.push(gutter, tone);
        let mut limit = width;
        let mut content = Line::default();
        if code {
            content.push(raw, tone);
        } else {
            limit = limit.min(MEASURE + gutter.len());
            let (marker, prose) = list_marker(trimmed);
            if !marker.is_empty() && marker.width() + gutter.len() + 2 <= limit {
                row.push(&marker, ReplyTone::Accent);
                content.inline(prose);
            } else {
                content.inline(trimmed);
            }
        }
        truncated |= content.wrap(row, limit, tone, &mut rows);
    }
    (rows, truncated)
}

fn opening_fence(line: &str) -> Option<&str> {
    let ch = line.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let info = line.trim_start_matches(ch);
    let len = line.len() - info.len();
    (len >= 3 && !info.contains(ch)).then_some(&line[..len])
}

#[derive(Default)]
struct Line {
    text: String,
    spans: Vec<(usize, ReplyTone)>,
}

impl Line {
    fn push(&mut self, text: &str, tone: ReplyTone) {
        if text.is_empty() {
            return;
        }
        self.text.push_str(text);
        if let Some((end, _)) = self.spans.last_mut().filter(|(_, old)| *old == tone) {
            *end = self.text.len();
        } else {
            self.spans.push((self.text.len(), tone));
        }
    }

    fn finish(self) -> ThreadRow {
        ThreadRow {
            text: self.text,
            kind: ThreadRowKind::Reply {
                spans: self.spans.into_boxed_slice(),
            },
        }
    }

    fn wrap(
        &self,
        mut row: Line,
        limit: usize,
        tone: ReplyTone,
        rows: &mut Vec<ThreadRow>,
    ) -> bool {
        let mut truncated = false;
        let indent = " ".repeat(row.text.width());
        let mut cells = indent.len();
        let mut spans = self.spans.iter().peekable();
        let mut graphemes = self.text.grapheme_indices(true).peekable();
        let mut space = None;
        while let Some((i, glyph)) = graphemes.next() {
            while spans.peek().is_some_and(|(end, _)| *end <= i) {
                spans.next();
            }
            let style = spans.peek().unwrap().1;
            if glyph == " " && !matches!(style, ReplyTone::Code | ReplyTone::InlineCode) {
                space = (cells > indent.len()).then_some(style);
                continue;
            }
            // Look ahead once at each word boundary. Long tokens and code
            // wrap at grapheme boundaries, never in the middle of a glyph.
            let mut needed = glyph.width();
            if space.is_some() {
                needed += 1 + graphemes
                    .clone()
                    .take_while(|(_, g)| *g != " ")
                    .map(|(_, g)| g.width())
                    .sum::<usize>();
            }
            if cells + needed > limit && cells > indent.len() {
                rows.push(row.finish());
                if rows.len() == MAX_ROWS {
                    return true;
                }
                row = Line::default();
                row.push(&indent, tone);
                cells = indent.len();
            } else if let Some(space_tone) = space {
                row.push(" ", space_tone);
                cells += 1;
            }
            space = None;
            if cells + glyph.width() > limit {
                row.push("�", style);
                truncated = true;
                cells += 1;
            } else {
                row.push(glyph, style);
                cells += glyph.width();
            }
        }
        rows.push(row.finish());
        truncated
    }

    fn inline(&mut self, mut text: &str) {
        let hashes = text.bytes().take_while(|b| *b == b'#').count();
        let base = if (1..=6).contains(&hashes) && text[hashes..].starts_with(' ') {
            text = text[hashes..].trim_start();
            ReplyTone::Heading
        } else {
            ReplyTone::Plain
        };
        while let Some(start) = text.find(['`', '*']) {
            self.push(&text[..start], base);
            text = &text[start..];
            let (marker, tone) = if text.starts_with('`') {
                ("`", ReplyTone::InlineCode)
            } else if text.starts_with("**") {
                ("**", ReplyTone::Strong)
            } else {
                self.push("*", base);
                text = &text[1..];
                continue;
            };
            text = &text[marker.len()..];
            match text.split_once(marker) {
                Some((inner, rest)) if !inner.is_empty() => {
                    self.push(inner, tone);
                    text = rest;
                }
                _ => self.push(marker, base),
            }
        }
        self.push(text, base);
    }
}

fn list_marker(line: &str) -> (String, &str) {
    if let Some((first, rest)) = line.split_once(' ') {
        if matches!(first, "-" | "+" | "*" | "•") {
            return ("• ".into(), rest.trim_start());
        }
        if first
            .strip_suffix(['.', ')'])
            .is_some_and(|n| (1..=4).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_digit()))
        {
            return (format!("{first} "), rest.trim_start());
        }
    }
    (String::new(), line)
}

// Drop terminal controls, including CSI styles and OSC hyperlinks. Keep
// printable link labels, line breaks, and the source's four-cell tab stops.
fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    let mut column = 0;
    let mut segment = 0;
    while let Some(ch) = chars.next() {
        match ch {
            '\n' => {
                out.push(ch);
                column = 0;
                segment = out.len();
            }
            '\t' => {
                column += out[segment..].width();
                let count = 4 - column % 4;
                out.push_str(&"    "[..count]);
                column += count;
                segment = out.len();
            }
            '\x1b' | '\u{9b}' | '\u{9d}' => {
                let kind = match ch {
                    '\x1b' => chars.next(),
                    '\u{9b}' => Some('['),
                    _ => Some(']'),
                };
                match kind {
                    Some('[') => {
                        chars.by_ref().find(|c| ('@'..='~').contains(c));
                    }
                    Some(']' | 'P' | '^' | '_') => {
                        let mut esc = false;
                        for c in chars.by_ref() {
                            if matches!(c, '\x07' | '\u{9c}') || (esc && c == '\\') {
                                break;
                            }
                            esc = c == '\x1b';
                        }
                    }
                    _ => {}
                }
            }
            '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => {}
            c if c.is_control() => {}
            _ => out.push(ch),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runs(row: &ThreadRow) -> Vec<(&str, ReplyTone)> {
        let ThreadRowKind::Reply { spans } = &row.kind else {
            panic!("expected a reply row")
        };
        let mut start = 0;
        let mut result = Vec::new();
        for &(end, tone) in spans {
            assert!(end > start);
            result.push((&row.text[start..end], tone));
            start = end;
        }
        assert_eq!(start, row.text.len());
        result
    }

    #[test]
    fn styles_and_hanging_indent_follow_visible_words() {
        let (rows, cut) = body("\n## Result\n\n\n- **two** `three` four\n", 13);
        assert!(!cut);
        assert_eq!(rows.len(), 4);
        assert_eq!(runs(&rows[0])[1], ("Result", ReplyTone::Heading));
        assert!(rows[1].text.is_empty());
        assert_eq!(rows[2].text, "  • two three");
        assert_eq!(runs(&rows[2])[2], ("two", ReplyTone::Strong));
        assert_eq!(runs(&rows[2])[4], ("three", ReplyTone::InlineCode));
        assert_eq!(rows[3].text, "    four");
    }

    #[test]
    fn narrow_rows_keep_graphemes_and_valid_style_boundaries() {
        let word = "a界e\u{301}👩‍💻";
        for width in 1..30 {
            let (rows, cut) = body(&format!("**{word}**"), width);
            assert_eq!(cut, width == 1);
            let mut actual = String::new();
            for row in &rows {
                assert!(row.text.width() <= width);
                for (text, tone) in runs(row) {
                    if tone == ReplyTone::Strong {
                        actual.push_str(text);
                        assert!(!text.starts_with(['\u{301}', '\u{200d}', '💻']));
                    }
                }
            }
            if width > 1 {
                assert_eq!(actual, word);
            }
        }
    }

    #[test]
    fn controls_are_removed_but_code_and_unmatched_markers_stay_literal() {
        let text = "\x1b[32mOK\x1b[0m \x1b]8;;https://example.org\x07link\x1b]8;;\x07\r\n\
                    ```rust\n\t**p = `x`;\n\n# test\n```\n**open and `unfinished";
        let (rows, cut) = body(text, 50);
        assert!(!cut);
        assert_eq!(rows[0].text, "  OK link");
        assert_eq!(runs(&rows[1]), [("      **p = `x`;", ReplyTone::Code)]);
        assert_eq!(runs(&rows[2]), [("  ", ReplyTone::Code)]);
        assert_eq!(runs(&rows[3]), [("  # test", ReplyTone::Code)]);
        assert_eq!(rows[4].text, "  **open and `unfinished");
        assert!(rows.iter().all(|r| !r.text.chars().any(char::is_control)));
    }

    #[test]
    fn fenced_code_wraps_without_changing_operators_or_indentation() {
        let literal = "    **ptr *= 界; ```";
        let text = format!("````\n{literal}\n````");
        for width in 8..24 {
            let (rows, cut) = body(&text, width);
            assert!(!cut);
            let mut actual = String::new();
            for row in rows {
                assert!(row.text.width() <= width);
                assert_eq!(runs(&row), [(row.text.as_str(), ReplyTone::Code)]);
                actual.push_str(row.text.strip_prefix("  ").unwrap());
            }
            assert_eq!(actual, literal);
        }
    }

    #[test]
    fn row_and_input_budgets_only_signal_actual_truncation() {
        let text = "x\n".repeat(MAX_ROWS);
        assert!(!body(&text, 10).1);
        for more in ["last", "\nlast", "wrap ".repeat(50).as_str()] {
            let (rows, cut) = body(&format!("{text}{more}"), 10);
            assert!(cut);
            assert_eq!(rows.len(), MAX_ROWS);
        }
        let (rows, cut) = body(&"界".repeat(500), 3);
        assert!(cut);
        assert_eq!(rows.len(), MAX_ROWS);

        let text = format!("```\n{}👩‍💻", "x".repeat(MAX_BYTES - 8));
        let (rows, cut) = body(&text, MAX_BYTES);
        assert!(cut);
        assert_eq!(rows[0].text.trim(), "x".repeat(MAX_BYTES - 8));
    }
}
