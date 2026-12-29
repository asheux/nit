//! Index Markdown tables without rewriting source text. All offsets are byte
//! boundaries within a logical line, so even whitespace and escapes are editable.
use ropey::Rope;
use std::{borrow::Cow, ops::Range, sync::OnceLock};

const MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_LINES: usize = 100_000;
const MAX_LINE_BYTES: usize = 16 * 1024;
const MAX_TABLE_BYTES: usize = 256 * 1024;
const MAX_ROWS: usize = 512;
const MAX_COLUMNS: usize = 32;
const MAX_CELLS: usize = 65_536;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Alignment {
    Left,
    Center,
    Right,
}

#[derive(Clone, Debug)]
pub(super) struct Table {
    bytes: usize,
    pub(super) first_line: usize,
    pub(super) rows: Vec<Vec<Range<usize>>>,
    pub(super) align: Vec<Alignment>,
    pub(super) layout: OnceLock<Option<super::columns::Columns>>,
}

#[derive(Clone, Debug, Default)]
pub(super) struct TableIndex(Vec<Table>);

impl TableIndex {
    pub(super) fn clear_widths(&mut self) {
        for table in &mut self.0 {
            table.layout.take();
        }
    }

    pub(super) fn new(rope: &Rope) -> Self {
        let mut index = Self::default();
        if rope.len_bytes() > MAX_BYTES || rope.len_lines() > MAX_LINES {
            return index;
        }
        let mut fence = None;
        let mut header: Option<(Vec<Range<usize>>, usize)> = None;
        let mut budget = MAX_CELLS;
        for (number, raw) in rope.lines().enumerate() {
            let line: Cow<'_, str> = raw.into();
            let line = line.trim_end_matches(['\r', '\n']);
            if code_line(line, &mut fence) {
                header = None;
                continue;
            }
            let Some(cells) = split(line) else {
                if line.len() > MAX_LINE_BYTES
                    && line.contains('|')
                    && index
                        .0
                        .last()
                        .is_some_and(|t| t.first_line + t.rows.len() == number)
                {
                    index.0.pop();
                }
                header = None;
                continue;
            };
            let columns = cells.len();
            if let Some(table) = index
                .0
                .last_mut()
                .filter(|t| t.first_line + t.rows.len() == number && t.align.len() == columns)
            {
                table.bytes += line.len();
                if table.rows.len() == MAX_ROWS || table.bytes > MAX_TABLE_BYTES || budget < columns
                {
                    // Never lay out only the first part of an oversized table.
                    index.0.pop();
                    continue;
                }
                budget -= columns;
                table.rows.push(cells);
                continue;
            }
            let align: Option<Vec<_>> = cells.iter().map(|r| alignment(&line[r.clone()])).collect();
            if let Some(align) = align {
                if let Some((names, bytes)) =
                    header.take().filter(|(names, _)| names.len() == columns)
                {
                    if budget < 2 * columns {
                        break;
                    }
                    budget -= 2 * columns;
                    index.0.push(Table {
                        bytes: bytes + line.len(),
                        first_line: number - 1,
                        rows: vec![names, cells],
                        align,
                        layout: OnceLock::new(),
                    });
                }
            } else {
                header = cells
                    .iter()
                    .any(|r| !line[r.clone()].trim().is_empty())
                    .then_some((cells, line.len()));
            }
        }
        index
    }

    // Called just before an edit. Ordinary typing in a cell only changes
    // its row's byte offsets and its table's widths. Structural edits
    // (fences, delimiter rows, line breaks) require a fresh index.
    pub(super) fn apply_edit(&mut self, rope: &Rope, edit: &super::BufferEdit, text: &str) -> bool {
        let row = edit.start_point.row;
        if row != edit.old_end_point.row
            || rope.len_bytes() > MAX_BYTES
            || rope.len_bytes() + text.len() > MAX_BYTES
            || rope.line(row).len_bytes() + text.len() > MAX_LINE_BYTES
            || text.contains([
                '\r', '\n', '\u{b}', '\u{c}', '\u{85}', '\u{2028}', '\u{2029}',
            ])
        {
            return false;
        }
        let mut line = rope.line(row).to_string();
        line.truncate(line.trim_end_matches(['\r', '\n']).len());
        let old_len = line.len();
        if edit.old_end_point.column > old_len {
            return false;
        }
        // A fence can start after a list marker. Editing just the marker or
        // the intervening spaces can change the meaning of all later rows.
        let prose = |s: &str| !s.contains('|') && !s.contains("```") && !s.contains("~~~");
        let was_prose = prose(&line);
        line.replace_range(edit.start_point.column..edit.old_end_point.column, text);
        // Removing the whole line between CR and LF can join the two
        // terminators, changing row numbers despite a single-line edit.
        if line.is_empty() {
            return false;
        }
        if was_prose && prose(&line) {
            return true;
        }
        let next = self.0.partition_point(|t| t.first_line <= row);
        let Some(table) = self.0[..next].last_mut() else {
            return false;
        };
        let i = row - table.first_line;
        if i == 1 || i >= table.rows.len() || code_line(&line, &mut None) {
            return false;
        }
        let Some(cells) = split(&line) else {
            return false;
        };
        let bytes = table.bytes - old_len + line.len();
        if cells.len() != table.align.len() || bytes > MAX_TABLE_BYTES {
            return false;
        }
        if i == 0
            && (cells.iter().all(|r| line[r.clone()].trim().is_empty())
                || cells.iter().all(|r| alignment(&line[r.clone()]).is_some()))
        {
            return false;
        }
        table.bytes = bytes;
        table.rows[i] = cells;
        table.layout.take();
        true
    }

    pub(super) fn get(&self, line: usize) -> Option<(&Table, usize)> {
        let next = self.0.partition_point(|t| t.first_line <= line);
        let table = self.0.get(next.checked_sub(1)?)?;
        let row = line - table.first_line;
        (row < table.rows.len()).then_some((table, row))
    }
}

struct Fence {
    marker: u8,
    size: usize,
    list_indent: usize,
}

// An opening fence may be the first block of a bullet or numbered item.
// Closing fences use the item's indentation, without repeating the marker.
fn list_content(text: &str) -> Option<&str> {
    let rest = if let Some(rest) = text.strip_prefix(['-', '+', '*']) {
        rest
    } else {
        let digits = text.bytes().take(10).take_while(u8::is_ascii_digit).count();
        if !(1..=9).contains(&digits) {
            return None;
        }
        text[digits..].strip_prefix(['.', ')'])?
    };
    let content = rest.trim_start_matches([' ', '\t']);
    (1..=4)
        .contains(&(rest.len() - content.len()))
        .then_some(content)
}

fn code_line(line: &str, fence: &mut Option<Fence>) -> bool {
    let text = line.trim_start_matches(' ');
    if let Some(open) = fence {
        // A shorter run or a line with info text cannot close a fence.
        if line.len() - text.len() <= open.list_indent + 3
            && text.as_bytes().first() == Some(&open.marker)
        {
            let tail = text.trim_start_matches(char::from(open.marker));
            if text.len() - tail.len() >= open.size && tail.trim().is_empty() {
                *fence = None;
            }
        }
        return true;
    }
    if line.len() - text.len() >= 4 || text.starts_with('\t') {
        return true;
    }
    let (text, list_indent) = match list_content(text) {
        Some(content) => (content, line.len() - content.len()),
        None => (text, 0),
    };
    let Some(marker @ (b'`' | b'~')) = text.as_bytes().first().copied() else {
        return false;
    };
    let count = text.bytes().take_while(|&b| b == marker).count();
    let tail = &text[count..];
    if count >= 3 && (marker == b'~' || !tail.contains('`')) {
        *fence = Some(Fence {
            marker,
            size: count,
            list_indent,
        });
        return true;
    }
    false
}

fn alignment(cell: &str) -> Option<Alignment> {
    let value = cell.trim_matches([' ', '\t']);
    let middle = value.strip_prefix(':').unwrap_or(value);
    let dashes = middle.strip_suffix(':').unwrap_or(middle);
    if dashes.is_empty() || !dashes.bytes().all(|b| b == b'-') {
        return None;
    }
    Some(match (value.starts_with(':'), value.ends_with(':')) {
        (true, true) => Alignment::Center,
        (false, true) => Alignment::Right,
        _ => Alignment::Left,
    })
}

fn split(line: &str) -> Option<Vec<Range<usize>>> {
    if line.len() > MAX_LINE_BYTES || !line.contains('|') {
        return None;
    }
    let mut cells = Vec::new();
    let (mut start, mut ticks) = (0, 0);
    let mut chars = line.char_indices().peekable();
    while let Some((at, ch)) = chars.next() {
        match ch {
            '\\' if ticks == 0 => {
                chars.next();
            }
            '`' => {
                let mut count = 1;
                while chars.next_if(|&(_, c)| c == '`').is_some() {
                    count += 1;
                }
                if ticks == 0 {
                    ticks = count;
                } else if count == ticks {
                    ticks = 0;
                }
            }
            '|' if ticks == 0 => {
                if start != 0 || !line[..at].trim().is_empty() {
                    cells.push(start..at);
                    if cells.len() > MAX_COLUMNS {
                        return None;
                    }
                }
                start = at + 1;
            }
            _ => {}
        }
    }
    if !line[start..].trim().is_empty() {
        cells.push(start..line.len());
    }
    (ticks == 0 && (2..=MAX_COLUMNS).contains(&cells.len())).then_some(cells)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index(text: &str) -> TableIndex {
        TableIndex::new(&Rope::from_str(text))
    }

    #[test]
    fn markdown_table_ranges_preserve_source_and_alignment() {
        let body = r"  |  α₁  | $x^2 \leq n$ | ``a`|b`` + x\|y |  ";
        let tables = index(&format!(
            "before\r\n  | Name | Expression | Result |\r\n|:---|:--:|--:|\r\n{body}\r\nnext\r\nA|B\r\n---|---\r\n界|👩‍💻"
        ));
        assert!(tables.get(0).is_none());
        let (table, row) = tables.get(3).unwrap();
        assert_eq!((table.first_line, row), (1, 2));
        assert_eq!(
            table.align,
            [Alignment::Left, Alignment::Center, Alignment::Right]
        );
        assert_eq!(table.rows[0], [3..9, 10..22, 23..31]);
        assert_eq!(table.rows[1], [1..5, 6..10, 11..14]);
        let cells: Vec<_> = table.rows[row].iter().map(|r| &body[r.clone()]).collect();
        assert_eq!(cells, ["  α₁  ", r" $x^2 \leq n$ ", r" ``a`|b`` + x\|y "]);
        assert!(tables.get(4).is_none());
        assert_eq!(tables.get(5).unwrap().1, 0);
        assert_eq!(tables.get(6).unwrap().1, 1);
        assert_eq!(tables.get(7).unwrap().0.rows[2], [0..3, 4..15]);
        assert!(tables.get(usize::MAX).is_none());
    }

    #[test]
    fn optional_edges_escapes_and_empty_cells() {
        for (line, expected) in [
            (" A | B ", [" A ", " B "]),
            ("|a|b", ["a", "b"]),
            ("a|b|", ["a", "b"]),
            ("|a||", ["a", ""]),
            ("||b|", ["", "b"]),
            (r"a\\|b\|", [r"a\\", r"b\|"]),
            (r"\`a|`b|c`", [r"\`a", "`b|c`"]),
        ] {
            let ranges = split(line).unwrap();
            assert_eq!(
                ranges.iter().map(|r| &line[r.clone()]).collect::<Vec<_>>(),
                expected
            );
        }
        assert!(split("a|`unclosed").is_none());
    }

    #[test]
    fn markdown_tables_skip_fences_indented_code_and_malformed_rows() {
        let table = "A | B\n--- | ---\na | b";
        for (open, close) in [("  ````md\n```", " ````"), ("~~~\n```\n~~~x", "~~~~")] {
            let text = format!("{open}\n{table}\n{close}\n{table}");
            let tables = index(&text);
            assert_eq!(tables.0.len(), 1);
            assert_eq!(tables.0[0].first_line, text.lines().count() - 3);
        }
        for (prefix, marker) in [
            ("- ", "```"),
            ("* ", "~~~"),
            ("1. ", "```"),
            ("  10) ", "~~~"),
        ] {
            let indent = " ".repeat(prefix.len());
            let text = format!(
                "{prefix}{marker}md\n{indent}A|B\n{indent}---|---\n{indent}{marker}\n\n{table}"
            );
            let tables = index(&text);
            assert_eq!(tables.0.len(), 1, "{text}");
            assert_eq!(tables.0[0].first_line, 5, "{text}");
        }
        for invalid in [
            "    a|b\n    ---|---",
            "\ta|b\n---|---",
            "a | b\n---|---|---",
            "a | b\n---|::---",
            "a | b\n---|:",
            "a | b\n\n---|---",
            "a | b\nx | y",
            "a | b\n---",
            "let x = a | b;\nlet y = x | z;",
            "~~~md\nA|B\n---|---",
        ] {
            assert!(index(invalid).0.is_empty(), "{invalid:?}");
        }
        let tables = index(&format!("{table}\na | b | c\nprose"));
        assert_eq!(tables.get(0).unwrap().0.rows.len(), 3);
        assert!(tables.get(3).is_none());
    }

    #[test]
    fn markdown_table_limits_fall_back_to_plain_text() {
        let heading = "a|b\n---|---\n";
        assert!(split(&"|x".repeat(MAX_COLUMNS + 1)).is_none());
        for rows in [
            "x|y\n".repeat(MAX_ROWS),
            format!("{}|y", "x".repeat(MAX_LINE_BYTES)),
            format!("{}|y\n", "x".repeat(8192)).repeat(33),
            "\n".repeat(MAX_LINES),
        ] {
            assert!(index(&format!("{heading}{rows}")).0.is_empty());
        }
    }
}
