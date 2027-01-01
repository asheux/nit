//! A physical row always points back to the record it came from.
use super::document::{decoration, plain_row, Text, Wrapping, ROW_LIMIT};
use super::Row;
use crate::theme::Theme;
use pulldown_cmark::Alignment;
use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
};

type Record = (usize, Vec<Text>);

const MAX_GRID_CELLS: usize = 128 * 1024;
const MAX_LABEL_BYTES: usize = 2 * 1024 * 1024;

pub(super) fn render(
    rows: Vec<Record>,
    align: &[Alignment],
    width: usize,
    theme: &Theme,
) -> Vec<Row> {
    if width == 0 || rows.is_empty() {
        return Vec::new();
    }
    let width = width.min(super::MAX_WIDTH);
    match column_widths(&rows, width) {
        Some(widths) => grid(rows, &widths, align, theme),
        None => stacked(rows, width, theme),
    }
}

fn column_widths(rows: &[Record], width: usize) -> Option<Vec<usize>> {
    let n = rows.iter().map(|(_, cells)| cells.len()).max()?;
    if n == 0 || n > 32 || n * rows.len() > MAX_GRID_CELLS {
        return None;
    }
    let mut budget = width.checked_sub(3 * (n - 1))?;
    let mut widths = vec![1; n];
    for (_, cells) in rows {
        for (w, cell) in widths.iter_mut().zip(cells) {
            *w = (*w).max(cell.width());
        }
    }
    // Keep compact fields intact. If even a short word in a prose column
    // would break every few letters, switch to a vertical list of fields.
    if widths.iter().map(|&w| w.min(7)).sum::<usize>() > budget {
        return None;
    }
    let mut order: Vec<_> = (0..n).collect();
    order.sort_by_key(|&i| widths[i]);
    for (k, i) in order.into_iter().enumerate() {
        widths[i] = widths[i].min(budget / (n - k));
        budget -= widths[i];
    }

    // A single long cell can otherwise generate thousands of padded copies
    // of every other column. Estimate the expanded grid before allocating it.
    let mut slots = MAX_GRID_CELLS;
    for (_, cells) in rows {
        let height = cells
            .iter()
            .zip(&widths)
            .map(|(cell, &w)| cell.width().div_ceil(w))
            .max()
            .unwrap_or(0)
            .max(1);
        slots = slots.checked_sub(height * n)?;
    }
    Some(widths)
}

fn header(theme: &Theme) -> Style {
    Style::default()
        .fg(theme.accent)
        .add_modifier(Modifier::BOLD)
}

fn grid(rows: Vec<Record>, widths: &[usize], align: &[Alignment], theme: &Theme) -> Vec<Row> {
    let rule = Style::default().fg(theme.border);
    let mut out = Vec::new();
    for (index, (source, cells)) in rows.into_iter().enumerate() {
        let base = if index == 0 {
            header(theme)
        } else {
            Style::default().fg(theme.foreground)
        };
        // Stream each column one line at a time. A single long cell need
        // not allocate a copy of its entire wrapped contents up front.
        let mut columns: Vec<_> = cells
            .iter()
            .zip(widths)
            .map(|(cell, &w)| cell.rows(w, Wrapping::Prose).peekable())
            .collect();
        loop {
            let mut row = plain_row(source, Line::default());
            let mut offset = 0;
            for (i, &w) in widths.iter().enumerate() {
                if i > 0 {
                    row.line.push_span(Span::styled(" │ ", rule));
                    offset += 3;
                }
                let part = columns
                    .get_mut(i)
                    .and_then(Iterator::next)
                    .unwrap_or_else(|| plain_row(source, Line::default()));
                let space = w.saturating_sub(part.content.end);
                let left = match align.get(i) {
                    Some(Alignment::Center) => space / 2,
                    Some(Alignment::Right) => space,
                    _ => 0,
                };
                // A single column has one unambiguous reading order. Omit
                // the visual alignment padding when rejoining its wraps.
                if widths.len() == 1 {
                    row.continuation = part.continuation.map(|(_, gap)| (left, gap));
                }
                if left > 0 {
                    row.line.push_span(Span::raw(" ".repeat(left)));
                }
                for mut link in part.links {
                    link.start += offset + left;
                    link.end += offset + left;
                    row.links.push(link);
                }
                row.line
                    .spans
                    .extend(part.line.spans.into_iter().map(|mut span| {
                        span.style = base.patch(span.style);
                        span
                    }));
                row.content.end = offset + left + part.content.end;
                if i + 1 < widths.len() && space > left {
                    row.line.push_span(Span::raw(" ".repeat(space - left)));
                }
                offset += w;
            }
            out.push(row);
            // Leave one overflow row for the reader's limit warning.
            if out.len() > ROW_LIMIT {
                return out;
            }
            if !columns.iter_mut().any(|col| col.peek().is_some()) {
                break;
            }
        }
        if index == 0 {
            let parts: Vec<_> = widths.iter().map(|&w| "─".repeat(w)).collect();
            // The thin rule represents the Markdown delimiter row.
            out.push(decoration(
                source.saturating_add(1),
                Line::styled(parts.join("─┼─"), rule),
            ));
        }
    }
    out
}

fn stacked(rows: Vec<Record>, width: usize, theme: &Theme) -> Vec<Row> {
    let mut out = Vec::new();
    let muted = Style::default().fg(theme.border);
    let labels = &rows[0].1;
    // Avoid multiplying a large header by the number of body rows. Give
    // its fields matching numbers in the header and records instead.
    let label_bytes = std::mem::size_of_val(labels.as_slice())
        + labels.iter().map(Text::heap_bytes).sum::<usize>();
    let numbered = label_bytes.saturating_mul(rows.len() - 1) > MAX_LABEL_BYTES;
    let repeat = !numbered && rows.len() > 1;
    let labels = if repeat { labels.as_slice() } else { &[] };
    for (index, (source, cells)) in rows.iter().enumerate().skip(usize::from(repeat)) {
        if !out.is_empty() {
            out.push(decoration(
                *source,
                Line::styled("─".repeat(width.min(32)), muted),
            ));
        }
        for i in 0..cells.len().max(labels.len()) {
            let mut text = Text::default();
            if let Some(label) = labels.get(i).filter(|l| l.width() > 0) {
                text.append(label, header(theme), *source);
                text.push("  ", Style::default(), *source);
            } else if numbered || repeat {
                text.push(&format!("{}  ", i + 1), header(theme), *source);
            }
            if let Some(cell) = cells.get(i).filter(|cell| !cell.is_empty()) {
                let base = if index == 0 {
                    header(theme)
                } else {
                    Style::default().fg(theme.foreground)
                };
                text.append(cell, base, *source);
            } else {
                text.push("—", Style::default().fg(theme.muted), *source);
            }
            // Each field is one logical line. Keep its soft wraps so a
            // triple-click and copy rejoin words and wrapped link labels.
            for row in text.rows(width, Wrapping::Prose) {
                out.push(row);
                if out.len() > ROW_LIMIT {
                    return out;
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use unicode_width::UnicodeWidthStr;

    fn cell(value: &str) -> Text {
        let mut text = Text::default();
        text.push(value, Style::default(), 0);
        text
    }

    fn row(source: usize, cells: &[&str]) -> Record {
        (source, cells.iter().map(|value| cell(value)).collect())
    }

    #[test]
    fn aligns_unicode_cells_and_accents_the_header() {
        let t = Theme::default();
        let output = render(
            vec![
                row(7, &["Key", "Label", "Count"]),
                row(9, &["界", "e\u{301}", "3"]),
            ],
            &[Alignment::Left, Alignment::Center, Alignment::Right],
            80,
            &t,
        );
        assert_eq!(
            output.iter().map(|r| r.source).collect::<Vec<_>>(),
            [7, 8, 9]
        );
        assert_eq!(output[0].line.to_string(), "Key │ Label │ Count");
        assert_eq!(output[1].line.to_string(), "────┼───────┼──────");
        assert_eq!(output[2].line.to_string(), "界  │   e\u{301}   │     3");
        assert!(output.iter().all(|r| r.line.width() == 19));
        let style = output[0].line.spans[0].style;
        assert_eq!(style.fg, Some(t.accent));
        assert!(style.add_modifier.contains(Modifier::BOLD));
    }

    #[test]
    fn script_ligatures_do_not_shift_columns_or_clip_final_values() {
        use ratatui::{buffer::Buffer, layout::Rect};

        let rows = vec![row(0, &["A", "B"]), row(2, &["لا", "Z"])];
        let output = render(rows.clone(), &[], 6, &Theme::default());
        let mut buffer = Buffer::empty(Rect::new(0, 0, 6, 3));
        for (y, r) in output.iter().enumerate() {
            buffer.set_line(0, y as u16, &r.line, 6);
        }
        assert_eq!(buffer.get(3, 0).symbol(), "│");
        assert_eq!(buffer.get(3, 1).symbol(), "┼");
        assert_eq!(buffer.get(3, 2).symbol(), "│");
        assert_eq!(buffer.get(5, 2).symbol(), "Z");
        assert!(column_widths(&rows, 5).is_none());
    }

    #[test]
    fn short_keys_leave_room_for_independently_wrapped_styled_columns() {
        let t = Theme::default();
        let link = Style::default()
            .fg(t.hl.link)
            .add_modifier(Modifier::UNDERLINED);
        let token = "abc👩‍💻defghijklmnop";
        let rows = vec![
            row(19, &["ID", "Details", "Notes"]),
            (
                21,
                vec![
                    cell("7"),
                    {
                        let mut text = cell("See ");
                        text.push(token, link, 21);
                        text
                    },
                    cell("read this second column as well"),
                ],
            ),
        ];
        assert_eq!(column_widths(&rows, 26).unwrap(), [2, 9, 9]);
        let output = render(rows, &[], 26, &t);
        assert!(output.len() > 4);
        let mut link_text = String::new();
        let mut notes = String::new();
        for r in &output[2..] {
            assert_eq!(r.source, 21);
            let line = &r.line;
            assert!(line.width() <= 26);
            let text = line.to_string();
            let cells: Vec<_> = text.split(" │ ").collect();
            assert_eq!(cells[0].width(), 2);
            assert_eq!(cells[1].width(), 9);
            notes.extend(cells[2].chars().filter(|c| !c.is_whitespace()));
            for span in &line.spans {
                if span.style.add_modifier.contains(Modifier::UNDERLINED) {
                    assert_eq!(span.style.fg, Some(t.hl.link));
                    link_text.push_str(&span.content);
                }
            }
        }
        assert_eq!(link_text, token);
        assert_eq!(notes, "readthissecondcolumnaswell");
    }

    #[test]
    fn narrow_cards_repeat_labels_and_preserve_source_rows_and_missing_values() {
        let rows = vec![
            row(0, &["Key", "Details"]),
            row(2, &["A", "long description"]),
            row(3, &["B"]),
        ];
        for width in 1..=12 {
            let output = render(rows.clone(), &[], width, &Theme::default());
            assert!(output
                .iter()
                .all(|r| [2, 3].contains(&r.source) && r.line.width() <= width));
            let text: String = output
                .iter()
                .flat_map(|r| &r.line.spans)
                .flat_map(|s| s.content.chars())
                .filter(|c| !c.is_whitespace() && *c != '─')
                .collect();
            assert_eq!(text, "KeyADetailslongdescriptionKeyBDetails—");
        }
    }

    #[test]
    fn single_column_wraps_skip_alignment_padding_and_quote_prefix_on_copy() {
        use super::super::{document, Page};

        let mut page = Page {
            height: 10,
            rows: document::render(
                "> | Name |\n> | ---: |\n> | [abcdefghijk](https://one.test) |",
                10,
                &Theme::default(),
            ),
            ..Page::default()
        };
        let last = page.rows.iter().rposition(|r| !r.links.is_empty()).unwrap();
        assert_eq!(page.rows[last].line.to_string(), "│      ijk");
        assert_eq!(document::link_at(&page.rows[last], 6), None);
        assert_eq!(
            document::link_at(&page.rows[last], 7),
            Some("https://one.test")
        );
        page.select_line(last);
        assert_eq!(page.selected_text().as_deref(), Some("│ abcdefghijk"));
    }

    #[test]
    fn stacked_fields_keep_wrapped_words_and_links_together_when_copied() {
        use super::super::{document, Page};

        let mut page = Page {
            height: 12,
            rows: document::render(
                "| Key | Details |\n| --- | --- |\n| A | [abcdefghijkl](https://one.test) next word |\n| B | last |",
                9,
                &Theme::default(),
            ),
            ..Page::default()
        };
        let linked_rows = page
            .rows
            .iter()
            .enumerate()
            .filter(|(_, row)| !row.links.is_empty())
            .map(|(index, _)| index)
            .collect::<Vec<_>>();
        assert!(linked_rows.len() > 1);
        for i in linked_rows {
            assert_eq!(page.rows[i].source, 2);
            assert_eq!(
                document::link_at(&page.rows[i], 0),
                Some("https://one.test")
            );
            page.select_line(i);
            assert_eq!(
                page.selected_text().as_deref(),
                Some("Details abcdefghijkl next word")
            );
        }
        page.select_all();
        assert_eq!(
            page.selected_text().as_deref(),
            Some("Key  A\nDetails abcdefghijkl next word\nKey  B\nDetails last")
        );
    }

    #[test]
    fn oversized_grids_and_headers_do_not_multiply_their_contents() {
        let mut cells = vec![cell("X"); 32];
        cells[0] = cell(&"Y".repeat(32_768));
        assert!(column_widths(&[(0, cells)], 131).is_none());

        let mut rows = vec![(0, vec![cell(&"Q".repeat(2048)), cell("Cost")])];
        rows.extend((2..=1050).map(|i| row(i, &["A", "B"])));
        let output = render(rows, &[], 10, &Theme::default());
        assert_eq!(output.first().unwrap().source, 0);
        assert_eq!(output.last().unwrap().source, 1050);
        let count: usize = output
            .iter()
            .map(|r| r.line.to_string().matches('Q').count())
            .sum();
        assert_eq!(count, 2048);
        assert!(output.len() < 4000);
    }
}
