//! Soft breaks are ranges in the original line. Keep byte, scalar and display
//! coordinates separate so wrapping never changes tab stops or splits a cluster.
use super::{display_glyphs_from, DisplayGlyph};

#[derive(Clone, Copy, Debug, Default)]
struct Position {
    byte: usize,
    index: usize,
    cell: usize,
}

#[derive(Clone, Copy, Debug)]
pub struct WrapRow {
    start: Position,
    end: Position,
    /// Cells before the text, including the usual one-cell gutter gap.
    pub padding: usize,
    last: bool,
}

impl WrapRow {
    pub fn start_char(self) -> usize {
        self.start.index
    }

    pub fn end_char(self) -> usize {
        self.end.index
    }

    pub fn is_continuation(self) -> bool {
        self.start.byte != 0
    }

    pub fn contains(self, col: usize) -> bool {
        col >= self.start.index && (col < self.end.index || self.last)
    }

    /// Visual x is local to this row. Character indices remain source-relative.
    pub fn glyphs(self, text: &str, tab: usize) -> impl Iterator<Item = DisplayGlyph<'_>> {
        display_glyphs_from(&text[self.start.byte..self.end.byte], tab, self.start.cell).map(
            move |mut glyph| {
                glyph.column = self.padding + (glyph.column - self.start.cell);
                glyph.char_index += self.start.index;
                glyph
            },
        )
    }

    pub fn cell_at(self, text: &str, tab: usize, col: usize) -> usize {
        self.glyphs(text, tab)
            .find(|g| col < g.char_index + g.text.chars().count())
            .map_or(self.padding + self.end.cell - self.start.cell, |g| g.column)
    }

    pub fn char_at(self, text: &str, tab: usize, x: usize) -> usize {
        let mut last = self.start.index;
        for g in self.glyphs(text, tab) {
            if x < g.column + g.width {
                return g.char_index;
            }
            last = g.char_index;
        }
        // Clicking past a soft break stays on the clicked row.
        if self.last {
            self.end.index
        } else {
            last
        }
    }
}

/// Prefer a word boundary. A token that cannot fit even on a fresh row is
/// split at a grapheme boundary. Only scan the rows the caller actually needs.
pub fn wrap_rows(
    line: &str,
    width: usize,
    tab: usize,
    end_caret: bool,
) -> impl Iterator<Item = WrapRow> + '_ {
    wrap(line, width, tab, end_caret, true)
}

// Cell boundaries already supply indentation. Keep the whole column
// available on every continuation, even for lists or a full-width tab.
pub(crate) fn wrap_cell(
    line: &str,
    width: usize,
    tab: usize,
) -> impl Iterator<Item = WrapRow> + '_ {
    wrap(line, width, tab, false, false)
}

fn wrap(
    line: &str,
    width: usize,
    tab: usize,
    end_caret: bool,
    indent: bool,
) -> impl Iterator<Item = WrapRow> + '_ {
    let width = width.clamp(1, usize::MAX - 1);
    // Most source lines fit in one row. Printable ASCII has one cell per
    // byte, so these need neither a grapheme scan nor prefix analysis.
    let fits = line.len() < width && line.bytes().all(|b| (b' '..=b'~').contains(&b));
    let (prefix, hanging) = if fits || !indent {
        (0, 0)
    } else {
        continuation_indent(line, width, tab)
    };
    let mut next = Some(Position::default());
    std::iter::from_fn(move || {
        let start = next.take()?;
        if fits {
            let n = line.len();
            return Some(WrapRow {
                start,
                end: Position {
                    byte: n,
                    index: n,
                    cell: n,
                },
                padding: 1,
                last: true,
            });
        }
        // If the previous row fit exactly, let its separating space occupy
        // the gutter gap. "hello world" at width five then needs two rows,
        // and even the space is still selectable and addressable.
        let padding = if start.byte == 0 {
            1
        } else if line[start.byte..].starts_with(' ') {
            hanging
        } else {
            1 + hanging
        };
        let limit = width + 1 - padding;
        let mut end = start;
        let mut word_break: Option<Position> = None;
        let mut token_break: Option<Position> = None;
        let mut seen_text = false;
        for g in display_glyphs_from(&line[start.byte..], tab, start.cell) {
            let space = breakable_space(g.text);
            let used = g.column - start.cell;
            if used + g.width > limit && used > 0 {
                if !space {
                    // Keep a hyphenated word or short path together when it
                    // fits on the next row. For longer tokens prefer a slash
                    // or other natural break to leaving half a row empty.
                    end = match (word_break, token_break) {
                        (Some(word), Some(token))
                            if word.cell - start.cell < limit / 2
                                && token.cell > word.cell
                                && !token_fits(
                                    &line[word.byte..],
                                    width - hanging,
                                    tab,
                                    word.cell,
                                ) =>
                        {
                            token
                        }
                        (word, token) => word.or(token).unwrap_or(end),
                    };
                }
                break;
            }
            end.byte += g.text.len();
            end.index += g.text.chars().count();
            end.cell += g.width;
            if end.byte <= prefix {
                continue;
            }
            if space && seen_text {
                word_break = Some(end);
            } else if matches!(g.text, "/" | "-" | "?" | "&" | "=" | ",") {
                token_break = Some(end);
            }
            seen_text |= !space;
        }
        // At an exact fit the insertion gap belongs to the next screen row.
        // Don't add a phantom row to every full line in the rest of the file.
        let last = end.byte == line.len() && !(end_caret && end.cell - start.cell >= limit);
        if !last {
            next = Some(end);
        }
        Some(WrapRow {
            start,
            end,
            padding,
            last,
        })
    })
}

fn breakable_space(text: &str) -> bool {
    text.starts_with(char::is_whitespace) && !text.starts_with(['\u{a0}', '\u{202f}', '\u{2007}'])
}

fn token_fits(text: &str, width: usize, tab: usize, column: usize) -> bool {
    display_glyphs_from(text, tab, column)
        .take_while(|g| !breakable_space(g.text))
        .all(|g| g.column - column + g.width <= width)
}

/// Carry indentation and Markdown list/quote prefixes over as blank cells.
/// Cap the indent so a deep nesting level never consumes the reading area.
fn continuation_indent(line: &str, width: usize, tab: usize) -> (usize, usize) {
    let mut rest = line.trim_start_matches([' ', '\t']);
    while let Some(tail) = rest.strip_prefix("> ") {
        rest = tail.trim_start_matches(' ');
    }
    let digits = rest.trim_start_matches(|c: char| c.is_ascii_digit());
    let bullet = if digits.len() != rest.len() {
        digits
            .strip_prefix(". ")
            .or_else(|| digits.strip_prefix(") "))
    } else {
        rest.strip_prefix(['*', '-', '+'])
            .and_then(|s| s.strip_prefix(' '))
    };
    if let Some(s) = bullet {
        let item = s.trim_start_matches(' ');
        rest = ["[ ] ", "[x] ", "[X] "]
            .iter()
            .find_map(|s| item.strip_prefix(s))
            .unwrap_or(item);
    }
    let prefix = &line[..line.len() - rest.len()];
    let cells = super::display_glyphs(prefix, tab)
        .map(|g| g.width)
        .sum::<usize>()
        .min(width / 3);
    (prefix.len(), cells)
}
