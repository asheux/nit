//! Resolve the Read cursor only when entering Edit. A rendered column counts
//! terminal cells, while the editor counts Unicode characters in the source.
use super::{Page, Row};
use nit_core::Buffer;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

impl Page {
    pub(crate) fn edit_target(&self, buffer: &Buffer) -> (usize, usize) {
        let line = self.source();
        if self.original_line.is_some() {
            let column = if line == buffer.cursor.line {
                buffer.cursor.col
            } else {
                0
            };
            return (line, column);
        }
        let Some(row) = self.rows.get(self.anchor) else {
            return (line, 0);
        };
        if self.stale(buffer) || !row.content.contains(&self.column) {
            return (line, 0);
        }

        let raw = buffer.line_as_string(line);
        let mut first = self.anchor;
        while first > 0
            && self.rows[first].continuation.is_some()
            && self.rows[first - 1].source == line
        {
            first -= 1;
        }
        let column = literal_column(&self.rows[first..=self.anchor], self.column, &raw)
            .or_else(|| span_column(row, self.column, &raw));
        (line, column.unwrap_or(0))
    }
}

// Match from the beginning of the source line, so repeated words at different
// wrap positions remain distinct. Every cell of an expanded tab maps to the tab.
fn literal_column(rows: &[Row], column: usize, source: &str) -> Option<usize> {
    let mut input = source
        .chars()
        .enumerate()
        .flat_map(|(i, c)| {
            if c == '\t' {
                std::iter::repeat_n((i, ' '), 4)
            } else {
                std::iter::repeat_n((i, c), 1)
            }
        })
        .peekable();

    let mut target = None;
    for (i, row) in rows.iter().enumerate() {
        let (indent, space) = row.continuation.unwrap_or_default();
        if space {
            while matches!(input.peek(), Some((_, ' ' | '\u{3000}'))) {
                input.next();
            }
        }
        for (left, glyph) in row.glyphs() {
            if left < indent {
                continue;
            }
            let (at, _) = *input.peek()?;
            for expected in glyph.chars() {
                if input.next()?.1 != expected {
                    return None;
                }
            }
            if i + 1 == rows.len() && left == column {
                target = Some(at);
            }
        }
    }
    target
}

// Markdown hides delimiters around headings, emphasis, link labels and code.
// Use a verbatim span only if its position is unambiguous in the source.
fn span_column(row: &Row, column: usize, source: &str) -> Option<usize> {
    let unique = |text: &str| {
        let at = source.find(text)?;
        (source.rfind(text)? == at).then_some(at)
    };
    let mut x = 0;
    for span in &row.line.spans {
        let text = span.content.as_ref();
        for (offset, glyph) in text.grapheme_indices(true) {
            if x == column && !text.trim().is_empty() {
                let start = unique(text).or_else(|| {
                    super::document::link_at(row, column)?;
                    unique(&format!("[{text}]")).map(|at| at + 1)
                })?;
                return Some(source[..start + offset].chars().count());
            }
            x += glyph.width();
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Theme;
    use ratatui::layout::Rect;

    fn target(source: &str, width: u16, row: usize, column: usize) -> (usize, usize) {
        let buffer = Buffer::from_str("guide.md", source, None);
        let mut page = Page::default();
        page.open(&buffer, Rect::new(0, 0, width + 2, 8), &Theme::default());
        page.place((row, column));
        page.edit_target(&buffer)
    }

    #[test]
    fn exact_cells_follow_repeated_text_wrapping_and_wide_glyphs() {
        assert_eq!(target("test   test test", 5, 1, 2), (0, 9));
        assert_eq!(target("test   test test", 5, 2, 1), (0, 13));
        assert_eq!(target("a界e\u{301}z", 10, 0, 2), (0, 1));
        assert_eq!(target("a界e\u{301}z", 10, 0, 4), (0, 4));
        assert_eq!(target("~~~\n\tabcdef\n~~~", 7, 2, 4), (1, 4));
    }

    #[test]
    fn hidden_markdown_and_ambiguous_spans() {
        assert_eq!(target("## Hello", 14, 0, 1), (0, 4));
        assert_eq!(target("A **bold** note", 22, 0, 3), (0, 5));
        assert_eq!(target("[docs](https://docs.test)", 22, 0, 1), (0, 2));
        assert_eq!(target("**x** and **x**", 22, 0, 6), (0, 0));
        assert_eq!(target("# Title", 12, 1, 0), (0, 0));
    }

    #[test]
    fn entering_and_leaving_without_moving_preserves_the_original_caret() {
        let mut buffer = Buffer::from_str("guide.md", "# Long title", None);
        buffer.cursor.col = 8;
        let mut page = Page::default();
        page.open(&buffer, Rect::new(0, 0, 9, 7), &Theme::default());
        assert_eq!(page.edit_target(&buffer), (0, 8));
    }
}
