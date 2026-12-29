//! A physical row always points back to the record it came from.
use super::document::{display_width, wrap, ROW_LIMIT};
use crate::theme::Theme;
use pulldown_cmark::Alignment;
use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
};

type Record = (usize, Vec<Line<'static>>);
type DisplayRow = (usize, Line<'static>);

const MAX_GRID_CELLS: usize = 128 * 1024;
const MAX_LABEL_BYTES: usize = 2 * 1024 * 1024;

pub(super) fn render(
    rows: Vec<Record>,
    align: &[Alignment],
    width: usize,
    theme: &Theme,
) -> Vec<DisplayRow> {
    if width == 0 || rows.is_empty() {
        return Vec::new();
    }
    let width = width.min(512);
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
            *w = (*w).max(display_width(cell));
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
            .map(|(cell, &w)| display_width(cell).div_ceil(w))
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

// Flatten the line style before joining cells. Inline code, emphasis and link
// colors can override the base color without affecting adjacent fields.
fn append(spans: &mut Vec<Span<'static>>, cell: Line<'static>, base: Style) {
    let base = base.patch(cell.style);
    spans.extend(cell.spans.into_iter().map(|mut span| {
        span.style = base.patch(span.style);
        span
    }));
}

fn grid(
    rows: Vec<Record>,
    widths: &[usize],
    align: &[Alignment],
    theme: &Theme,
) -> Vec<DisplayRow> {
    let rule = Style::default().fg(theme.border);
    let mut out = Vec::new();
    for (index, (source, cells)) in rows.into_iter().enumerate() {
        let base = if index == 0 {
            header(theme)
        } else {
            Style::default().fg(theme.foreground)
        };
        let mut columns: Vec<_> = cells
            .into_iter()
            .zip(widths)
            .map(|(cell, &w)| {
                let parts = if display_width(&cell) <= w {
                    vec![cell]
                } else {
                    wrap(cell, w)
                };
                parts.into_iter()
            })
            .collect();
        let height = columns
            .iter()
            .map(ExactSizeIterator::len)
            .max()
            .unwrap_or(1);
        for _ in 0..height {
            let mut spans = Vec::new();
            for (i, &w) in widths.iter().enumerate() {
                if i > 0 {
                    spans.push(Span::styled(" │ ", rule));
                }
                let part = columns
                    .get_mut(i)
                    .and_then(Iterator::next)
                    .unwrap_or_default();
                let space = w.saturating_sub(display_width(&part));
                let left = match align.get(i) {
                    Some(Alignment::Center) => space / 2,
                    Some(Alignment::Right) => space,
                    _ => 0,
                };
                if left > 0 {
                    spans.push(Span::raw(" ".repeat(left)));
                }
                append(&mut spans, part, base);
                if i + 1 < widths.len() && space > left {
                    spans.push(Span::raw(" ".repeat(space - left)));
                }
            }
            out.push((source, Line::from(spans)));
            // Leave one overflow row for the reader's limit warning.
            if out.len() > ROW_LIMIT {
                return out;
            }
        }
        if index == 0 {
            let parts: Vec<_> = widths.iter().map(|&w| "─".repeat(w)).collect();
            // The thin rule represents the Markdown delimiter row.
            out.push((
                source.saturating_add(1),
                Line::styled(parts.join("─┼─"), rule),
            ));
        }
    }
    out
}

fn stacked(rows: Vec<Record>, width: usize, theme: &Theme) -> Vec<DisplayRow> {
    let mut out = Vec::new();
    let muted = Style::default().fg(theme.border);
    let labels = &rows[0].1;
    // Avoid multiplying a large header by the number of body rows. Give
    // its fields matching numbers in the header and records instead.
    let label_bytes = std::mem::size_of_val(labels.as_slice())
        + labels
            .iter()
            .flat_map(|cell| &cell.spans)
            .map(|span| span.content.len() + std::mem::size_of_val(span))
            .sum::<usize>();
    let numbered = label_bytes.saturating_mul(rows.len() - 1) > MAX_LABEL_BYTES;
    let repeat = !numbered && rows.len() > 1;
    let labels = if repeat { labels.clone() } else { Vec::new() };
    for (index, (source, cells)) in rows.into_iter().enumerate().skip(usize::from(repeat)) {
        if !out.is_empty() {
            out.push((source, Line::styled("─".repeat(width.min(32)), muted)));
        }
        let mut cells = cells.into_iter();
        for i in 0..cells.len().max(labels.len()) {
            let cell = cells.next().unwrap_or_default();
            let mut spans = Vec::new();
            if let Some(label) = labels.get(i).filter(|l| l.width() > 0) {
                append(&mut spans, label.clone(), header(theme));
                spans.push(Span::raw("  "));
            } else if numbered || repeat {
                spans.push(Span::styled(format!("{}  ", i + 1), header(theme)));
            }
            if cell.spans.iter().all(|s| s.content.is_empty()) {
                spans.push(Span::styled("—", Style::default().fg(theme.muted)));
            } else {
                let base = if index == 0 {
                    header(theme)
                } else {
                    Style::default().fg(theme.foreground)
                };
                append(&mut spans, cell, base);
            }
            let remaining = (ROW_LIMIT + 1).saturating_sub(out.len());
            out.extend(
                wrap(Line::from(spans), width)
                    .into_iter()
                    .take(remaining)
                    .map(|line| (source, line)),
            );
            if out.len() > ROW_LIMIT {
                return out;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use unicode_width::UnicodeWidthStr;

    fn row(source: usize, cells: &[&'static str]) -> Record {
        (source, cells.iter().copied().map(Line::from).collect())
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
        assert_eq!(output.iter().map(|r| r.0).collect::<Vec<_>>(), [7, 8, 9]);
        assert_eq!(output[0].1.to_string(), "Key │ Label │ Count");
        assert_eq!(output[1].1.to_string(), "────┼───────┼──────");
        assert_eq!(output[2].1.to_string(), "界  │   e\u{301}   │     3");
        assert!(output.iter().all(|(_, line)| line.width() == 19));
        let style = output[0].1.spans[0].style;
        assert_eq!(style.fg, Some(t.accent));
        assert!(style.add_modifier.contains(Modifier::BOLD));
    }

    #[test]
    fn script_ligatures_do_not_shift_columns_or_clip_final_values() {
        use ratatui::{buffer::Buffer, layout::Rect};

        let rows = vec![row(0, &["A", "B"]), row(2, &["لا", "Z"])];
        let output = render(rows.clone(), &[], 6, &Theme::default());
        let mut buffer = Buffer::empty(Rect::new(0, 0, 6, 3));
        for (y, (_, line)) in output.iter().enumerate() {
            buffer.set_line(0, y as u16, line, 6);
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
                    Line::from("7"),
                    Line::from(vec![Span::raw("See "), Span::styled(token, link)]),
                    Line::from("read this second column as well"),
                ],
            ),
        ];
        assert_eq!(column_widths(&rows, 26).unwrap(), [2, 9, 9]);
        let output = render(rows, &[], 26, &t);
        assert!(output.len() > 4);
        let mut link_text = String::new();
        let mut notes = String::new();
        for (source, line) in &output[2..] {
            assert_eq!(*source, 21);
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
                .all(|(source, line)| [2, 3].contains(source) && line.width() <= width));
            let text: String = output
                .iter()
                .flat_map(|(_, line)| &line.spans)
                .flat_map(|s| s.content.chars())
                .filter(|c| !c.is_whitespace() && *c != '─')
                .collect();
            assert_eq!(text, "KeyADetailslongdescriptionKeyBDetails—");
        }
    }

    #[test]
    fn oversized_grids_and_headers_do_not_multiply_their_contents() {
        let mut cells = vec![Line::from("X"); 32];
        cells[0] = Line::from("Y".repeat(32_768));
        assert!(column_widths(&[(0, cells)], 131).is_none());

        let mut rows = vec![(0, vec![Line::from("Q".repeat(2048)), Line::from("Cost")])];
        rows.extend((2..=1050).map(|i| row(i, &["A", "B"])));
        let output = render(rows, &[], 10, &Theme::default());
        assert_eq!(output.first().unwrap().0, 0);
        assert_eq!(output.last().unwrap().0, 1050);
        let count: usize = output
            .iter()
            .map(|(_, l)| l.to_string().matches('Q').count())
            .sum();
        assert_eq!(count, 2048);
        assert!(output.len() < 4000);
    }
}
