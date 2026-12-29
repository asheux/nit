//! Cell widths for one Markdown table at the current viewport size.
use super::{markdown::Table, Buffer};
use crate::viewport::display_glyphs;
use unicode_segmentation::GraphemeCursor;
use unicode_width::UnicodeWidthStr;

#[derive(Clone, Debug)]
pub(super) struct Columns {
    pub(super) prefix: usize,
    pub(super) widths: Vec<usize>,
}

impl Columns {
    pub(super) fn measure(
        table: &Table,
        buffer: &Buffer,
        width: usize,
        tab: usize,
    ) -> Option<Self> {
        let n = table.align.len();
        let mut widths = vec![3; n];
        let mut natural = widths.clone();
        let mut header_word = vec![0; n];
        let mut prose = vec![false; n];
        let (mut prefix, mut suffix) = (0, 0);
        for (row, cells) in table.rows.iter().enumerate() {
            let line = buffer.line_as_string(table.first_line + row);
            let line = line.trim_end_matches(['\r', '\n']);
            let before = line.get(..cells.first()?.start)?;
            let after = line.get(cells.last()?.end..)?;
            if before.contains('\t') || after.contains('\t') {
                return None;
            }
            prefix = prefix.max(before.width());
            suffix = suffix.max(after.width());

            for (i, range) in cells.iter().enumerate() {
                // Only the first and last space can double as cell padding.
                let raw = line.get(range.clone())?;
                let body = raw.strip_prefix(' ').unwrap_or(raw);
                let body = body.strip_suffix(' ').unwrap_or(body);
                // Widths are remeasured after each edit. Printable ASCII is
                // one cell per byte and needs no grapheme or tab scan.
                let size = if raw.bytes().all(|b| (b' '..=b'~').contains(&b)) {
                    body.len()
                } else {
                    // A combining mark can attach to a pipe or padding space.
                    // Ordinary wrapping keeps these clusters intact.
                    let start = range.start + usize::from(raw.starts_with(' '));
                    for at in [range.start, start, start + body.len(), range.end] {
                        if !GraphemeCursor::new(at, line.len(), true)
                            .is_boundary(line, 0)
                            .ok()?
                        {
                            return None;
                        }
                    }
                    let mut size = 0;
                    for glyph in display_glyphs(body, tab) {
                        let min = if glyph.text == "\t" { tab } else { glyph.width };
                        widths[i] = widths[i].max(min);
                        size = glyph.column + glyph.width;
                    }
                    size
                };
                if row == 0 {
                    header_word[i] = body
                        .split_whitespace()
                        .map(UnicodeWidthStr::width)
                        .max()
                        .unwrap_or(0);
                } else if row == 1 {
                    // The alignment rule and its colons must fit on one row.
                    widths[i] = widths[i].max(size);
                } else if !prose[i] {
                    prose[i] = body.split_whitespace().nth(2).is_some();
                }
                natural[i] = natural[i].max(size).max(widths[i]);
            }
        }

        // Two spaces per column, n - 1 separators and one end-of-line caret.
        let available = width.checked_sub(prefix + suffix + 3 * n)?;
        if n >= 3 {
            // Avoid long stacks of word fragments in a narrow pane. Short
            // keys can stay compact, as can simple two-column lists.
            for (min, &max) in widths.iter_mut().zip(&natural) {
                *min = (*min).max(max.min(5));
            }
        }
        if widths.iter().sum::<usize>() > available {
            return None;
        }
        // Find the largest common width that fits. Short columns stop growing
        // at their natural width and longer descriptions share the rest.
        let mut low = 0;
        let mut high = *natural.iter().max()?;
        while low < high {
            let mid = (low + high).div_ceil(2);
            let used: usize = widths
                .iter()
                .zip(&natural)
                .map(|(&min, &max)| mid.clamp(min, max))
                .sum();
            if used <= available {
                low = mid;
            } else {
                high = mid - 1;
            }
        }
        for (w, &max) in widths.iter_mut().zip(&natural) {
            *w = low.clamp(*w, max);
        }
        // One extra cell can keep a heading intact. Otherwise give it to
        // a column with running text before widening a key or a number.
        let spare = available - widths.iter().sum::<usize>();
        if spare > 0 {
            let mut candidates: Vec<_> = (0..n)
                .filter(|&i| widths[i] == low && widths[i] < natural[i])
                .collect();
            candidates.sort_by_key(|&i| (header_word[i] != low + 1, !prose[i]));
            for i in candidates.into_iter().take(spare) {
                widths[i] += 1;
            }
        }
        Some(Self { prefix, widths })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buffer::markdown::TableIndex;

    fn measure(text: &str, width: usize, tab: usize) -> Option<Columns> {
        let buffer = Buffer::from_str("table.md", text, None);
        let index = TableIndex::new(&buffer.rope);
        Columns::measure(index.get(0).unwrap().0, &buffer, width, tab)
    }

    #[test]
    fn table_columns_reserve_widest_edges_caret_and_alignment_rules() {
        let text =
            "  | Key | Explanation |\r\n| :--: | ---: |\r\n| id | This is a long description |  ";
        assert!(measure(text, 19, 4).is_none());
        assert_eq!(measure(text, 20, 4).unwrap().widths, [4, 4]);
        let cols = measure(text, 30, 4).unwrap();
        assert_eq!(cols.prefix, 3);
        assert_eq!(cols.widths, [4, 14]);
    }

    #[test]
    fn table_columns_keep_short_keys_and_share_remaining_width() {
        let text =
            "ID|Description|Details\n---|---|---\n1001|a long description|another long explanation";
        let cols = measure(text, 34, 4).unwrap();
        assert_eq!(cols.prefix, 0);
        assert_eq!(cols.widths, [4, 11, 10]);
        let text = "A | B\n---|---\n界界 |  e\u{301}👩‍💻  ";
        assert_eq!(measure(text, usize::MAX, 4).unwrap().widths, [4, 5]);
    }

    #[test]
    fn narrow_tables_keep_header_words_whole_then_favor_prose() {
        let text = "| Key | Reading | Note |\n|---|---|---|\n| abcdefghi | 123456789 | one two three four |";
        assert!(measure(text, 25, 4).is_none());
        assert_eq!(measure(text, 30, 4).unwrap().widths, [6, 7, 6]);
        assert_eq!(measure(text, 33, 4).unwrap().widths, [7, 7, 8]);
        let short = "ID|A|Note\n---|---|---\n1|2|a longer description";
        assert_eq!(measure(short, 20, 4).unwrap().widths, [3, 3, 5]);
    }

    #[test]
    fn table_columns_measure_tabs_inside_cells_only() {
        let text = "A|B\n---|---\na\tb|c";
        assert!(measure(text, 16, 8).is_none());
        assert_eq!(measure(text, 17, 8).unwrap().widths, [8, 3]);
        assert_eq!(measure(text, 18, 8).unwrap().widths, [9, 3]);
        assert_eq!(measure(text, 18, 4).unwrap().widths, [5, 3]);
        assert!(measure("|A|B|\t\n|---|---|", 80, 4).is_none());
    }
}
