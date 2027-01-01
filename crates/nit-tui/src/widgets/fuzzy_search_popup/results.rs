//! One line per hit. Repeat a file label at the viewport edge so a long
//! run of matches never scrolls its only identifying information away.
use super::{bold, display_name, tail, Buffer, FuzzySearchState, Modifier, Rect, Style, Theme};
use nit_core::SearchResultMatch;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

pub(super) fn render(buf: &mut Buffer, rows: Rect, search: &FuzzySearchState, theme: &Theme) {
    let Some(rest) = search.match_results.get(search.scroll_offset..) else {
        return;
    };
    let hits = &rest[..rest.len().min(usize::from(rows.height))];
    if hits.is_empty() || rows.width < 2 {
        return;
    }

    // Only size columns from this viewport. A long path elsewhere in the
    // project shouldn't create a blank column next to a page of LICENSE hits.
    let width = usize::from(rows.width) - 1;
    let marker = if width >= 8 { 2 } else { 0 };
    let max_line = hits.iter().map(|hit| hit.line).max().unwrap_or(1);
    let digits = max_line.max(1).ilog10() as usize + 1;
    let numbers = width >= marker + digits + 4;
    let cap = (width / 4)
        .min(20)
        .min(width.saturating_sub(marker + digits + 12));
    let groups = || hits.chunk_by(|a, b| a.rel_path == b.rel_path);
    let mut paths = 0;
    if cap >= 4 {
        for group in groups() {
            paths = paths.max(group[0].rel_path.width().min(cap));
            if paths == cap {
                break;
            }
        }
    }
    let name_x = rows.x + marker as u16;
    let line_x = name_x + if paths > 0 { paths as u16 + 2 } else { 0 };
    let text_x = line_x + if numbers { digits as u16 + 2 } else { 0 };
    let muted = Style::default().fg(theme.muted);
    let mut y = rows.y;
    for group in groups() {
        for (n, item) in group.iter().enumerate() {
            let selected = search.scroll_offset + usize::from(y - rows.y) == search.selected;
            if selected {
                buf.set_style(
                    Rect::new(rows.x, y, rows.width, 1),
                    Style::default().bg(theme.selection_bg),
                );
                if marker > 0 {
                    buf.set_string(rows.x, y, "▸", bold(theme.accent));
                }
            }
            if paths > 0 {
                if n == 0 {
                    let path = tail(&display_name(&item.rel_path), paths);
                    buf.set_stringn(name_x, y, path, paths, bold(theme.title));
                } else {
                    buf.set_string(name_x, y, "│", Style::default().fg(theme.border));
                }
            }
            if numbers {
                let style = if selected { bold(theme.accent) } else { muted };
                buf.set_string(line_x, y, format!("{:>digits$}", item.line), style);
            }
            let row = Rect::new(text_x, y, rows.right() - 1 - text_x, 1);
            excerpt(buf, row, item, theme);
            y += 1;
        }
    }
}

// Offsets count Unicode scalar values. Extend both edges outwards when
// either one would divide a displayed grapheme.
fn split_match(text: &str, start: usize, len: usize) -> (&str, &str, &str) {
    let end = start.saturating_add(len);
    if text.is_ascii() {
        let (left, after) = text.split_at(end.min(text.len()));
        let (before, hit) = left.split_at(start.min(left.len()));
        return (before, hit, after);
    }
    let (mut index, mut from) = (0, text.len());
    for (byte, cluster) in text.grapheme_indices(true) {
        if index >= end {
            return (
                &text[..from.min(byte)],
                &text[from.min(byte)..byte],
                &text[byte..],
            );
        }
        index += cluster.chars().count();
        if index > start && from == text.len() {
            from = byte;
        }
    }
    (&text[..from], &text[from..], "")
}

// Walk away from the hit. Prefer a nearby whole-word boundary, but don't
// discard most of the context on code, CJK or an unbroken identifier.
fn context(text: &str, width: usize, room: usize, left: bool) -> (&str, &'static str) {
    if room == 0 {
        return ("", "");
    }
    if width <= room {
        return (text, "");
    }
    let room = room - 1; // ellipsis
    let mut clusters = text.graphemes(true);
    let mut bytes = 0;
    let mut used = 0;
    let mut boundary = 0;
    while let Some(cluster) = if left {
        clusters.next_back()
    } else {
        clusters.next()
    } {
        if cluster == " " && used >= room / 2 && room - used <= 8 {
            boundary = bytes;
        }
        used += cluster.width();
        if used > room {
            if boundary > 0 {
                bytes = boundary;
            }
            break;
        }
        bytes += cluster.len();
    }
    let slice = if left {
        &text[text.len() - bytes..]
    } else {
        &text[..bytes]
    };
    (slice, "…")
}

fn excerpt(buf: &mut Buffer, row: Rect, item: &SearchResultMatch, theme: &Theme) {
    let width = usize::from(row.width);
    // One space per tab keeps offsets intact and avoids a '?' for indentation.
    let spaces;
    let text = if item.snippet.contains('\t') {
        spaces = item.snippet.replace('\t', " ");
        display_name(&spaces)
    } else {
        display_name(&item.snippet)
    };
    let (before, hit, after) = split_match(&text, item.match_start, item.match_len);
    let plain = Style::default().fg(theme.foreground);
    let muted = Style::default().fg(theme.muted);
    let highlight = bold(theme.accent).add_modifier(Modifier::UNDERLINED);
    let hit_width = hit.width();
    if hit_width > width {
        let x = buf.set_stringn(row.x, row.y, hit, width - 1, highlight).0;
        buf.set_string(x, row.y, "…", muted);
        return;
    }
    let (before, after) = (before.trim_start(), after.trim_end());
    let (prefix, suffix) = (before.width(), after.width());
    let room = width - hit_width;
    // Center short matches, then give unused space back to the longer side.
    let right = suffix.min(room - prefix.min(room / 2));
    let left = room - right;
    let (before, start) = context(before, prefix, left, true);
    let (after, end) = context(after, suffix, right, false);
    let mut x = row.x;
    for (text, style) in [
        (start, muted),
        (before, plain),
        (hit, highlight),
        (after, plain),
        (end, muted),
    ] {
        x = buf
            .set_stringn(x, row.y, text, usize::from(row.right() - x), style)
            .0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn result(path: &str, line: usize, text: &str, needle: &str) -> SearchResultMatch {
        let start = text[..text.find(needle).unwrap()].chars().count();
        SearchResultMatch {
            rel_path: path.into(),
            abs_path: path.into(),
            line,
            col: start + 1,
            snippet: text.into(),
            match_start: start,
            match_len: needle.chars().count(),
        }
    }

    fn row(buf: &Buffer, y: u16) -> String {
        (0..buf.area.width)
            .map(|x| buf.get(x, y).symbol())
            .collect()
    }

    #[test]
    fn one_file_label_per_visible_group_and_one_aligned_row_per_match() {
        let theme = Theme::default();
        let mut search = FuzzySearchState {
            selected: 1,
            match_results: vec![
                result("LICENSE", 9, "we provide", "we"),
                result("LICENSE", 101, "we allow", "we"),
                result("LICENSE", 109, "we use", "we"),
                result("NOTES", 24, "we update", "we"),
                result("deep/project/path/example.md", 10000, "we plan", "we"),
            ],
            ..Default::default()
        };
        let rows = Rect::new(0, 0, 76, 4);
        let mut buf = Buffer::empty(rows);
        render(&mut buf, rows, &search, &theme);
        assert!(row(&buf, 0).starts_with("  LICENSE    9  we provide"));
        assert!(row(&buf, 1).starts_with("▸ │        101  we allow"));
        assert!(row(&buf, 2).starts_with("  │        109  we use"));
        assert!(row(&buf, 3).starts_with("  NOTES     24  we update"));
        assert!((0..rows.width).all(|x| buf.get(x, 1).bg == theme.selection_bg));

        search.scroll_offset = 1;
        let mut buf = Buffer::empty(rows);
        render(&mut buf, rows, &search, &theme);
        assert!(row(&buf, 0).starts_with("▸ LICENSE"));
        assert!(row(&buf, 3).contains("example.md  10000  we plan"));
    }

    #[test]
    fn clips_near_word_boundaries_and_marks_only_the_match_inside_a_word() {
        let item = result(
            "README",
            7,
            "\tThe documentation links to the website for more information and downloads",
            "we",
        );
        let area = Rect::new(0, 0, 32, 1);
        let mut buf = Buffer::empty(area);
        excerpt(&mut buf, area, &item, &Theme::default());
        let text = row(&buf, 0);
        assert_eq!(text.trim_end(), "…links to the website for more…");
        let marked: String = buf
            .content
            .iter()
            .filter(|cell| cell.modifier.contains(Modifier::UNDERLINED))
            .map(|cell| cell.symbol())
            .collect();
        assert_eq!(marked, "we");
    }

    #[test]
    fn narrow_rows_preserve_hit_clusters_and_leave_the_separator_clear() {
        assert_eq!(split_match("e\u{301}x", 1, 1), ("", "e\u{301}", "x"));
        let text = format!("{}e\u{301} end", "界".repeat(80));
        let search = FuzzySearchState {
            match_results: vec![result(&"nested/".repeat(500), 321, &text, "e")],
            ..Default::default()
        };
        for width in 1..90 {
            let mut buf = Buffer::empty(Rect::new(0, 0, width + 2, 1));
            let rows = Rect::new(1, 0, width, 1);
            render(&mut buf, rows, &search, &Theme::default());
            assert_eq!(buf.get(rows.right() - 1, 0).symbol(), " ");
            assert_eq!(buf.get(rows.right(), 0).symbol(), " ");
            if width > 1 {
                assert!(
                    buf.content
                        .iter()
                        .any(|c| c.symbol() == "e\u{301}"
                            && c.modifier.contains(Modifier::UNDERLINED)),
                    "width {width}"
                );
            }
        }
    }
}
