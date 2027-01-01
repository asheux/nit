//! Keep source lines and styles separate from line breaking. A single word,
//! or even one grapheme, can cross several inline markup boundaries.
use super::super::LinkSpan;
use super::{plain_row, width_of, Row};
use ratatui::{
    style::Style,
    text::{Line, Span},
};
use std::sync::Arc;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(in super::super) enum Wrapping {
    #[default]
    Prose,
    /// Source code and diagrams keep their original horizontal layout.
    Literal,
    /// A prompt or text sample keeps its whitespace but prefers whole words.
    TextBlock,
}

#[derive(Default, Clone)]
pub(in super::super) struct Text {
    pub(super) link: Option<Arc<str>>,
    value: String,
    runs: Vec<Run>,
}

#[derive(Clone)]
struct Run {
    link: Option<Arc<str>>,
    end: usize,
    style: Style,
    source: usize,
}

impl Run {
    fn emit(&self, row: &mut Row, content: &str) {
        let start = row.content.end;
        let end = start + width_of(content);
        if row.source_at(start) != self.source {
            row.source_breaks.push((start, self.source));
        }
        row.content.end = end;
        row.line
            .push_span(Span::styled(content.to_owned(), self.style));

        // One link can span several styles. Two adjacent links can also
        // share the same destination. Only join fragments of the same link.
        let Some(destination) = self.link.as_ref().filter(|_| start < end) else {
            return;
        };
        if let Some(last) = row
            .links
            .last_mut()
            .filter(|last| last.end == start && Arc::ptr_eq(&last.destination, destination))
        {
            last.end = end;
        } else {
            row.links.push(LinkSpan {
                start,
                end,
                destination: destination.clone(),
            });
        }
    }
}

impl Text {
    pub fn is_empty(&self) -> bool {
        self.value.is_empty()
    }

    pub fn push(&mut self, text: &str, style: Style, source: usize) {
        if text.is_empty() {
            return;
        }
        for ch in text.chars() {
            match ch {
                '\t' => self.value.push_str("    "),
                '\n' | '\r' => self.value.push(' '),
                ch if ch.is_control() => self.value.push('�'),
                ch => self.value.push(ch),
            }
        }
        let end = self.value.len();
        if let Some(run) = self.runs.last_mut().filter(|r| {
            r.style == style && r.source == source && r.link.is_none() && self.link.is_none()
        }) {
            run.end = end;
        } else {
            self.runs.push(Run {
                end,
                style,
                source,
                link: self.link.clone(),
            });
        }
    }

    // Inline code folds newlines to spaces and may trim one space at
    // either end. Only reuse source breaks when they exactly reproduce
    // the parser's text, since it can also remove container prefixes.
    pub fn push_code(&mut self, code: &str, raw: &str, style: Style, source: usize) {
        if raw.contains('\n') {
            let body = raw.trim_matches('`');
            // Try the literal first so that indentation and > inside code
            // are preserved. Then try removing quote and list prefixes.
            let without_prefixes = || {
                let mut lines = body.split('\n');
                let mut stripped = lines.next().unwrap_or_default().to_owned();
                for part in lines {
                    stripped.push('\n');
                    stripped.push_str(part.trim_start_matches(['>', ' ', '\t']));
                }
                stripped
            };
            for strip in [false, true] {
                let stripped = strip.then(without_prefixes);
                let mut body = stripped.as_deref().unwrap_or(body);
                let mut line = source;
                if body.len() == code.len() + 2 {
                    if let Some(inner) = body
                        .strip_prefix([' ', '\n'])
                        .and_then(|s| s.strip_suffix([' ', '\n']))
                    {
                        line += usize::from(body.starts_with('\n'));
                        body = inner;
                    }
                }
                if body.len() == code.len() && body.replace('\n', " ") == code {
                    for (i, part) in body.split_inclusive('\n').enumerate() {
                        self.push(part, style, line + i);
                    }
                    return;
                }
            }
        }
        self.push(code, style, source);
    }

    pub fn width(&self) -> usize {
        width_of(&self.value)
    }

    pub fn heap_bytes(&self) -> usize {
        self.value.len() + std::mem::size_of_val(self.runs.as_slice())
    }

    pub fn append(&mut self, other: &Self, base: Style, source: usize) {
        let offset = self.value.len();
        self.value.push_str(&other.value);
        self.runs.extend(other.runs.iter().map(|run| Run {
            end: offset + run.end,
            style: base.patch(run.style),
            source,
            ..run.clone()
        }));
    }

    pub fn rows(&self, width: usize, wrapping: Wrapping) -> impl Iterator<Item = Row> + '_ {
        let mut continuation = None;
        let mut start = 0;
        let mut run = 0;
        std::iter::from_fn(move || {
            let rest = &self.value[start..];
            if rest.is_empty() {
                return None;
            }
            let (len, next) = split(rest, width, wrapping);
            let end = start + len;
            while self.runs[run].end <= start {
                run += 1;
            }
            let source = self.runs[run].source;
            let mut row = plain_row(source, Line::default());
            row.continuation = continuation;
            continuation = Some((0, next > len && len != 0));
            if len == 0 {
                // A wide grapheme cannot be displayed in a one-cell pane.
                self.runs[run].emit(&mut row, "�");
            }
            // ratatui measures each span separately, so a style change in
            // the middle of a joined emoji must wait for the next cluster.
            let mut chunk = start;
            if self.runs[run].end < end {
                for (offset, _) in self.value[start..end].grapheme_indices(true) {
                    let at = start + offset;
                    if self.runs[run].end <= at {
                        self.runs[run].emit(&mut row, &self.value[chunk..at]);
                        chunk = at;
                        while self.runs[run].end <= at {
                            run += 1;
                        }
                    }
                }
            }
            if chunk < end {
                self.runs[run].emit(&mut row, &self.value[chunk..end]);
            }
            start += next;
            Some(row)
        })
    }
}

// Return the end of the visible text and where to resume. Code keeps every
// space and wraps only at the margin. Prose prefers a complete word.
fn split(text: &str, width: usize, wrapping: Wrapping) -> (usize, usize) {
    let mut used = 0;
    let mut boundary = None;
    let mut in_space = false;
    let is_space = |glyph: &str| matches!(glyph, " " | "\u{3000}");
    for (at, glyph) in text.grapheme_indices(true) {
        let space = wrapping != Wrapping::Literal && is_space(glyph);
        if space && !in_space && at > 0 {
            boundary = Some(at);
        }
        in_space = space;
        used += glyph.width();
        if used > width {
            if at == 0 {
                return (0, glyph.len());
            }
            if let Some(end) = boundary {
                // For a text sample, restore just one ASCII word gap on
                // copy. Keep the rest of the whitespace in the next row.
                if wrapping == Wrapping::TextBlock {
                    let skip = usize::from(text[end..].starts_with(' ') && end + 1 < text.len());
                    return (end, end + skip);
                }
                // A space followed by a combining mark is a visible cluster.
                let gap = text[end..]
                    .graphemes(true)
                    .take_while(|g| is_space(g))
                    .map(str::len)
                    .sum::<usize>();
                return (end, end + gap);
            }
            return (at, at);
        }
    }
    (text.len(), text.len())
}
