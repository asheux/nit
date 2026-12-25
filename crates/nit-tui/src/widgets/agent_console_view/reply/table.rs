//! Pipe tables inside a bounded reply. Leave other lines to the prose renderer.
use super::*;

const MAX_COLUMNS: usize = 16;

#[derive(Clone, Copy)]
enum Align {
    Left,
    Center,
    Right,
}

fn alignment(cell: &str) -> Option<Align> {
    let cell = cell.trim();
    let middle = cell.strip_prefix(':').unwrap_or(cell);
    let dashes = middle.strip_suffix(':').unwrap_or(middle);
    if dashes.len() < 3 || !dashes.bytes().all(|b| b == b'-') {
        return None;
    }
    Some(match (cell.starts_with(':'), cell.ends_with(':')) {
        (true, true) => Align::Center,
        (false, true) => Align::Right,
        _ => Align::Left,
    })
}

// Pipes are structural only outside inline code. Strip optional outer
// delimiters without losing a final empty cell or a literal escaped pipe.
fn split(raw: &str) -> Option<Vec<String>> {
    if raw.len() > MAX_BYTES || !raw.contains('|') {
        return None;
    }
    let raw = raw.trim();
    let mut input = raw.strip_prefix('|').unwrap_or(raw).chars().peekable();
    let mut cells = Vec::new();
    let mut cell = String::new();
    let mut ticks = 0;
    while let Some(ch) = input.next() {
        match ch {
            '\\' if input.peek() == Some(&'|') => {
                input.next();
                cell.push('|');
            }
            '\\' if input.peek() == Some(&'\\') => {
                input.next();
                cell.push_str("\\\\");
            }
            '`' => {
                let mut count = 1;
                while input.next_if_eq(&'`').is_some() {
                    count += 1;
                }
                if ticks == 0 {
                    ticks = count;
                } else if ticks == count {
                    ticks = 0;
                }
                cell.push_str(&"`".repeat(count));
            }
            '|' if ticks == 0 => {
                cells.push(std::mem::take(&mut cell));
                if cells.len() > MAX_COLUMNS {
                    return None;
                }
            }
            _ => cell.push(ch),
        }
    }
    if !cell.is_empty() {
        cells.push(cell);
    }
    (ticks == 0 && (2..=MAX_COLUMNS).contains(&cells.len())).then_some(cells)
}

fn styled(cells: Vec<String>, heading: bool) -> Vec<Line> {
    cells
        .into_iter()
        .map(|cell| {
            let mut line = Line::default();
            line.prose(
                cell.trim(),
                if heading {
                    ReplyTone::Heading
                } else {
                    ReplyTone::Plain
                },
            );
            line
        })
        .collect()
}

fn append(line: &mut Line, text: &str, spans: &[(usize, ReplyTone)]) {
    let mut start = 0;
    for &(end, tone) in spans {
        line.push(&text[start..end], tone);
        start = end;
    }
}

fn widths(table: &[Vec<Line>], available: usize) -> Option<Vec<usize>> {
    let mut natural = vec![1; table[0].len()];
    for record in table {
        for (size, cell) in natural.iter_mut().zip(record) {
            *size = (*size).max(cell.text.width());
        }
    }
    let budget = available.checked_sub(3 * (natural.len() - 1))?;
    let mut sizes: Vec<_> = natural.iter().map(|&n| n.min(5)).collect();
    let mut spare = budget.checked_sub(sizes.iter().sum())?;
    // Compact columns stop growing once they fit, leaving space for prose.
    while spare > 0 {
        let before = spare;
        for (size, &target) in sizes.iter_mut().zip(&natural) {
            if spare > 0 && *size < target {
                *size += 1;
                spare -= 1;
            }
        }
        if before == spare {
            break;
        }
    }
    Some(sizes)
}

fn stacked(table: &[Vec<Line>], available: usize, gutter: &str, rows: &mut Vec<ThreadRow>) -> bool {
    let mut cut = false;
    // Repeat labels per record to keep values identifiable in split panes.
    for (index, record) in table.iter().enumerate().skip(usize::from(table.len() > 1)) {
        if index > 1 {
            if rows.len() >= MAX_ROWS {
                return true;
            }
            let mut rule = Line::default();
            rule.push(gutter, ReplyTone::Muted);
            rule.push(&"─".repeat(available.min(10)), ReplyTone::Muted);
            rows.push(rule.finish());
        }
        for (heading, cell) in table[0].iter().zip(record) {
            if rows.len() >= MAX_ROWS {
                return true;
            }
            let mut field = Line::default();
            if index != 0 && !heading.text.is_empty() {
                append(&mut field, &heading.text, &heading.spans);
                field.push(" ", ReplyTone::Muted);
            }
            append(&mut field, &cell.text, &cell.spans);
            let mut row = Line::default();
            row.push(gutter, ReplyTone::Muted);
            cut |= field.wrap(row, available + gutter.width(), ReplyTone::Plain, rows);
        }
    }
    cut
}

pub(super) fn render(
    lines: &[&str],
    width: usize,
    gutter: &str,
    rows: &mut Vec<ThreadRow>,
) -> Option<(usize, bool)> {
    let available = width.checked_sub(gutter.width())?.min(MEASURE);
    if available == 0 {
        return None;
    }
    let head = split(lines.first()?)?;
    let align: Vec<_> = split(lines.get(1)?)?
        .iter()
        .map(|s| alignment(s))
        .collect::<Option<_>>()?;
    if head.len() != align.len() {
        return None;
    }
    let mut table = vec![styled(head, true)];
    for raw in lines.iter().skip(2).take(MAX_ROWS) {
        let Some(cells) = split(raw).filter(|cells| cells.len() == align.len()) else {
            break;
        };
        table.push(styled(cells, false));
    }
    let used = table.len() + 1;
    let Some(sizes) = widths(&table, available) else {
        return Some((used, stacked(&table, available, gutter, rows)));
    };
    let mut cut = false;
    for (index, record) in table.iter().enumerate() {
        if rows.len() >= MAX_ROWS {
            return Some((used, true));
        }
        let mut columns = Vec::new();
        let mut height = 0;
        for (cell, &size) in record.iter().zip(&sizes) {
            let mut wrapped = Vec::new();
            cut |= cell.wrap(Line::default(), size, ReplyTone::Plain, &mut wrapped);
            height = height.max(wrapped.len());
            columns.push(wrapped);
        }
        for y in 0..height {
            if rows.len() >= MAX_ROWS {
                return Some((used, true));
            }
            let mut line = Line::default();
            line.push(gutter, ReplyTone::Muted);
            for (x, &size) in sizes.iter().enumerate() {
                if x > 0 {
                    line.push(" │ ", ReplyTone::Muted);
                }
                let part = columns[x].get(y);
                let space = size.saturating_sub(part.map_or(0, |r| r.text.width()));
                let pad = match align[x] {
                    Align::Left => 0,
                    Align::Center => space / 2,
                    Align::Right => space,
                };
                line.push(&" ".repeat(pad), ReplyTone::Muted);
                if let Some(ThreadRow {
                    text,
                    kind: ThreadRowKind::Reply { spans },
                }) = part
                {
                    append(&mut line, text, spans);
                }
                if x + 1 < sizes.len() {
                    line.push(&" ".repeat(space - pad), ReplyTone::Muted);
                }
            }
            rows.push(line.finish());
        }
        if index == 0 {
            if rows.len() >= MAX_ROWS {
                return Some((used, true));
            }
            let mut rule = Line::default();
            rule.push(gutter, ReplyTone::Muted);
            for (i, &size) in sizes.iter().enumerate() {
                if i > 0 {
                    rule.push("─┼─", ReplyTone::Muted);
                }
                rule.push(&"─".repeat(size), ReplyTone::Muted);
            }
            rows.push(rule.finish());
        }
    }
    Some((used, cut))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid(rows: &[ThreadRow], width: usize) {
        assert!(rows.len() <= MAX_ROWS);
        for row in rows {
            assert!(row.text.width() <= width, "{:?} at {width}", row.text);
            let ThreadRowKind::Reply { spans } = &row.kind else {
                panic!("unexpected table row");
            };
            let mut start = 0;
            for &(end, _) in spans {
                assert!(start < end && row.text.is_char_boundary(end));
                start = end;
            }
            assert_eq!(start, row.text.len());
        }
    }

    #[test]
    fn key_action_table_uses_compact_rules_and_keeps_surrounding_text() {
        let (rows, cut) = body(
            "Controls\n| Key | Action |\n| --- | --- |\n| `Enter` | Send |\n| `Esc` | Cancel |\nNext",
            80,
        );
        assert!(!cut);
        valid(&rows, 80);
        let lines: Vec<_> = rows.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(
            lines,
            [
                "  Controls",
                "  Key   │ Action",
                "  ──────┼───────",
                "  Enter │ Send",
                "  Esc   │ Cancel",
                "  Next",
            ]
        );
        for (index, tone) in [
            (1, ReplyTone::Heading),
            (2, ReplyTone::Muted),
            (3, ReplyTone::InlineCode),
        ] {
            let ThreadRowKind::Reply { spans } = &rows[index].kind else {
                unreachable!()
            };
            assert!(spans.iter().any(|&(_, style)| style == tone));
        }
    }

    #[test]
    fn literals_and_wide_glyphs_keep_columns_aligned() {
        let markdown =
            "Name | Note | Count\n:---|:---:|---:\n界 | `a|b` | 1\ne\u{301}👩‍💻 | x\\|y | 123";
        let (rows, cut) = body(markdown, 60);
        assert!(!cut);
        valid(&rows, 60);
        assert_eq!(rows.len(), 4);
        assert!(rows[2].text.contains("a|b"));
        assert!(rows[3].text.contains("x|y"));
        assert!(rows[2].text.ends_with("│     1"));
        for i in [2, 3] {
            assert_eq!(rows[i].text.width(), rows[0].text.width());
            assert_eq!(rows[i].text.split_once('│').unwrap().0.width(), 7);
        }
    }

    #[test]
    fn wrapped_and_stacked_cells_keep_text_in_narrow_panes() {
        let text = "| Key | Action |\n| --- | --- |\n| `Tab` | abcdefghijklmnop |\n| E | 界👩‍💻 |";
        for width in 1..36 {
            let (rows, cut) = body(text, width);
            valid(&rows, width);
            assert_eq!(cut, width == 1);
            let output: String = rows
                .iter()
                .flat_map(|r| r.text.chars())
                .filter(|&c| !c.is_whitespace() && c != '│')
                .collect();
            assert!(output.contains("Tab"));
            assert!(output.contains("abcdefghijklmnop"));
            if width >= 2 {
                assert!(output.contains("界👩‍💻"));
            }
            if width == 9 {
                assert!(!output.contains('┼'));
                assert_eq!(output.matches("Action").count(), 2);
            }
        }
    }

    #[test]
    fn malformed_tables_do_not_consume_prose_or_discard_extra_fields() {
        let mut rows = Vec::new();
        for separator in [
            "---",
            "--- | --",
            "--x | ---",
            "--- | --- | ---",
            "::--- | ---",
        ] {
            assert!(render(&["A | B", separator], 40, "", &mut rows).is_none());
        }
        assert!(rows.is_empty());
        assert_eq!(
            render(&["A | B", "---|---", "x|y", "a|b|extra"], 30, "", &mut rows),
            Some((3, false))
        );
        assert!(split("unclosed ` a | b").is_none());
        assert!(split(&"x|".repeat(MAX_COLUMNS + 1)).is_none());
    }

    #[test]
    fn table_budgets_bound_rows_and_extreme_widths() {
        let mut lines = vec!["A|B", "---|---"];
        lines.resize(MAX_ROWS, "x|y");
        let mut rows = Vec::new();
        assert_eq!(
            render(&lines, usize::MAX, "", &mut rows),
            Some((MAX_ROWS, false))
        );
        valid(&rows, MEASURE);
        assert_eq!(rows.len(), MAX_ROWS);
        rows.truncate(MAX_ROWS - 1);
        assert_eq!(render(&lines, 20, "", &mut rows), Some((MAX_ROWS, true)));
        assert_eq!(rows.len(), MAX_ROWS);
        let huge = format!("{}|z", "x".repeat(MAX_BYTES - 2));
        let mut rows = Vec::new();
        assert_eq!(
            render(&["A|B", "---|---", &huge], 12, "", &mut rows),
            Some((3, true))
        );
        valid(&rows, 12);
        assert_eq!(rows.len(), MAX_ROWS);
    }
}
