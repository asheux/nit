//! Editor viewport — line/col offsets, visible dimensions, and the
//! `ensure_visible` cursor-following invariant.

mod wrap;
pub(crate) use wrap::wrap_cell;
pub use wrap::{wrap_rows, WrapRow};

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Viewport {
    pub offset_line: usize,
    /// Horizontal offset in rendered terminal cells, matching width.
    pub offset_col: usize,
    pub height: usize,
    pub width: usize,
}

impl Viewport {
    pub fn with_dims(height: usize, width: usize) -> Self {
        Self {
            height,
            width,
            ..Default::default()
        }
    }

    /// Pull `offset_line` / `offset_col` toward the cursor so
    /// `(cursor_line, cursor_col)` lands inside the visible rect. The cursor
    /// tracks the *last visible* row/column (`offset + span - 1`) — vim's
    /// "scrolloff = 0" behavior — rather than the past-the-end edge.
    pub fn ensure_visible(&mut self, cursor_line: usize, cursor_col: usize) {
        self.offset_line = clamp_offset(self.offset_line, cursor_line, self.height);
        if self.width != 0 {
            self.offset_col = clamp_offset(self.offset_col, cursor_col, self.width);
        }
    }
}

fn clamp_offset(offset: usize, cursor: usize, span: usize) -> usize {
    if cursor < offset {
        return cursor;
    }
    let last_visible = span.saturating_sub(1);
    if cursor >= offset.saturating_add(last_visible) {
        return cursor.saturating_sub(last_visible);
    }
    offset
}

/// A single terminal glyph. Buffer positions are scalar indices, while
/// tabs and grapheme clusters consume a variable number of terminal cells.
pub struct DisplayGlyph<'a> {
    pub text: &'a str,
    pub char_index: usize,
    pub column: usize,
    pub width: usize,
}

pub fn display_glyphs(line: &str, tab_width: usize) -> impl Iterator<Item = DisplayGlyph<'_>> {
    display_glyphs_from(line, tab_width, 0)
}

fn display_glyphs_from(
    line: &str,
    tab_width: usize,
    mut column: usize,
) -> impl Iterator<Item = DisplayGlyph<'_>> {
    use unicode_segmentation::UnicodeSegmentation;
    use unicode_width::UnicodeWidthStr;

    let tab = tab_width.max(1);
    let mut char_index = 0;
    line.graphemes(true).map(move |text| {
        let width = if text == "\t" {
            tab - column % tab
        } else {
            text.width()
        };
        let glyph = DisplayGlyph {
            text,
            char_index,
            column,
            width,
        };
        column += width;
        char_index += text.chars().count();
        glyph
    })
}

/// Translate a buffer position into the start and width of the cursor cell.
/// A tab or end-of-line caret only needs a single cell.
pub fn cursor_cells(line: &str, char_index: usize, tab_width: usize) -> (usize, usize) {
    let mut end = 0;
    for glyph in display_glyphs(line, tab_width) {
        if char_index < glyph.char_index + glyph.text.chars().count() {
            let width = if glyph.text == "\t" {
                1
            } else {
                glyph.width.max(1)
            };
            return (glyph.column, width);
        }
        end = glyph.column + glyph.width;
    }
    (end, 1)
}
