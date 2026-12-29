//! Keep source lines and styles separate from line breaking. A single word,
//! or even one grapheme, can cross several inline markup boundaries.
use ratatui::{
    style::Style,
    text::{Line, Span},
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

#[derive(Default)]
pub(super) struct Text {
    value: String,
    runs: Vec<Run>,
}

struct Run {
    end: usize,
    style: Style,
    source: usize,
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
        if let Some(run) = self
            .runs
            .last_mut()
            .filter(|r| r.style == style && r.source == source)
        {
            run.end = end;
        } else {
            self.runs.push(Run { end, style, source });
        }
    }

    pub fn line(&self) -> Line<'static> {
        self.rows(usize::MAX, true)
            .next()
            .map(|(_, line)| line)
            .unwrap_or_default()
    }

    pub fn rows(
        &self,
        width: usize,
        literal: bool,
    ) -> impl Iterator<Item = (usize, Line<'static>)> + '_ {
        let mut start = 0;
        let mut run = 0;
        std::iter::from_fn(move || {
            let rest = &self.value[start..];
            if rest.is_empty() {
                return None;
            }
            let (len, next) = split(rest, width, literal);
            let end = start + len;
            while self.runs[run].end <= start {
                run += 1;
            }
            let source = self.runs[run].source;
            let mut line = Line::default();
            if len == 0 {
                // A wide grapheme cannot be displayed in a one-cell pane.
                line.push_span(Span::styled("�", self.runs[run].style));
            }
            // ratatui measures each span separately, so a style change in
            // the middle of a joined emoji must wait for the next cluster.
            let mut chunk = start;
            if self.runs[run].end < end {
                for (offset, _) in self.value[start..end].grapheme_indices(true) {
                    let at = start + offset;
                    if self.runs[run].end <= at {
                        line.push_span(Span::styled(
                            self.value[chunk..at].to_owned(),
                            self.runs[run].style,
                        ));
                        chunk = at;
                        while self.runs[run].end <= at {
                            run += 1;
                        }
                    }
                }
            }
            if chunk < end {
                line.push_span(Span::styled(
                    self.value[chunk..end].to_owned(),
                    self.runs[run].style,
                ));
            }
            start += next;
            Some((source, line))
        })
    }
}

// Return the end of the visible text and where to resume. Code keeps every
// space and wraps only at the margin. Prose prefers a complete word.
fn split(text: &str, width: usize, literal: bool) -> (usize, usize) {
    let mut used = 0;
    let mut boundary = None;
    let mut in_space = false;
    for (at, glyph) in text.grapheme_indices(true) {
        let space = !literal && matches!(glyph, " " | "\u{3000}");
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
                let rest = text[end..].trim_start_matches([' ', '\u{3000}']);
                return (end, text.len() - rest.len());
            }
            return (at, at);
        }
    }
    (text.len(), text.len())
}
