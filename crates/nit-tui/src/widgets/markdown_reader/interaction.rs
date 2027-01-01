//! Positions in the rendered document use terminal cells, never UTF-8 indexes.
//! A block cursor and both ends of a selection include the whole grapheme.
use super::{document, Page, Row};
use crate::widgets::editor_view::CursorPlacement;
use ratatui::layout::Rect;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

pub(crate) type Point = (usize, usize);

impl Row {
    pub(super) fn glyphs(&self) -> impl Iterator<Item = (usize, &str)> {
        self.line
            .spans
            .iter()
            .flat_map(|s| s.content.graphemes(true))
            .scan(0, |x, glyph| {
                let left = *x;
                *x += glyph.width();
                Some((left, glyph))
            })
            .filter(|(x, _)| self.content.contains(x))
    }

    // Both cells of a wide character resolve to its leading cell.
    pub(super) fn snap(&self, column: usize) -> usize {
        self.glyphs()
            .take_while(|(x, _)| *x <= column)
            .last()
            .map_or(self.content.start, |(x, _)| x)
    }

    fn word(&self, column: usize) -> (usize, usize) {
        let mut start = column;
        let mut end = column;
        let mut previous = None;
        for (x, glyph) in self.glyphs() {
            let class = if glyph.trim().is_empty() {
                0
            } else if glyph.starts_with(|c: char| c.is_alphanumeric() || c == '_') {
                1
            } else {
                2
            };
            if previous != Some(class) {
                if x > column {
                    break;
                }
                start = x;
            }
            previous = Some(class);
            end = x;
        }
        (start, end)
    }
}

impl Page {
    pub(crate) fn ready(&self) -> bool {
        !self.rows.is_empty()
    }

    pub(crate) fn point(&self) -> Point {
        (self.anchor, self.column)
    }

    pub(crate) fn cursor(&self, area: Rect) -> Option<CursorPlacement> {
        let text = self.text_rect(area);
        let y = self.anchor.checked_sub(self.top)?;
        (y < usize::from(text.height) && self.column < usize::from(text.width)).then(|| {
            CursorPlacement {
                x: text.x + self.column as u16,
                y: text.y + y as u16,
            }
        })
    }

    pub(super) fn text_rect(&self, area: Rect) -> Rect {
        let inner = area.width.saturating_sub(2);
        let width = inner.min(self.layout.map_or(0, |(_, w)| w as u16));
        Rect::new(
            area.x.saturating_add(1 + (inner - width) / 2),
            area.y.saturating_add(1),
            width,
            area.height.saturating_sub(2),
        )
    }

    pub(crate) fn hit(&self, area: Rect, x: u16, y: u16) -> Option<Point> {
        let text = self.text_rect(area);
        if !text.contains((x, y).into()) {
            return None;
        }
        let i = self.top + usize::from(y - text.y);
        let row = self.rows.get(i)?;
        let col = usize::from(x - text.x);
        row.content.contains(&col).then(|| (i, row.snap(col)))
    }

    pub(crate) fn drag_to(&mut self, area: Rect, x: u16, y: u16, scroll: bool) {
        let text = self.text_rect(area);
        if text.is_empty() {
            return;
        }
        let last = text.bottom() - 1;
        if scroll {
            let overshoot = y as isize - y.clamp(text.y, last) as isize;
            self.top = self
                .top
                .saturating_add_signed(overshoot)
                .min(self.last_top());
        }
        let i = self.top + usize::from(y.clamp(text.y, last) - text.y);
        let point = if i >= self.rows.len() {
            (self.rows.len() - 1, usize::MAX)
        } else {
            (i, usize::from(x.saturating_sub(text.x)))
        };
        self.place(point);
    }

    pub(crate) fn place(&mut self, (row, col): Point) {
        self.anchor = row;
        self.column = self.rows[row].snap(col);
        self.goal = self.column;
        self.original_source = None;
        self.at_end = false;
        self.top = self.top.clamp((row + 1).saturating_sub(self.height), row);
    }

    pub(crate) fn vertical(&mut self, down: bool) {
        self.clamp_cursor_to_page();
        let goal = self.goal;
        let row = self
            .anchor
            .saturating_add_signed(if down { 1 } else { -1 })
            .min(self.rows.len() - 1);
        self.place((row, goal));
        self.goal = goal;
    }

    pub(crate) fn horizontal(&mut self, right: bool) {
        self.clamp_cursor_to_page();
        let (i, col) = self.point();
        let next = if right {
            self.rows[i]
                .glyphs()
                .find(|(x, _)| *x > col)
                .map(|(x, _)| (i, x))
                .or_else(|| (i + 1 < self.rows.len()).then_some((i + 1, 0)))
        } else if col > self.rows[i].content.start {
            Some((i, col - 1))
        } else {
            i.checked_sub(1).map(|n| (n, usize::MAX))
        };
        if let Some(next) = next {
            self.place(next);
        }
    }

    pub(crate) fn clear_selection(&mut self) -> bool {
        let selected = self.selection.take().is_some();
        if selected {
            self.clamp_cursor_to_page();
        }
        selected
    }

    pub(crate) fn extend(&mut self, from: Point) {
        self.selection.get_or_insert(from);
    }

    pub(crate) fn select_word(&mut self, (i, x): Point) {
        let (lo, hi) = self.rows[i].word(x);
        self.selection = Some((i, lo));
        self.place((i, hi));
    }

    pub(crate) fn select_line(&mut self, i: usize) {
        let mut first = i;
        let mut last = i;
        while first > 0 && self.rows[first].continuation.is_some() {
            first -= 1;
        }
        while self
            .rows
            .get(last + 1)
            .is_some_and(|r| r.continuation.is_some())
        {
            last += 1;
        }
        self.selection = Some((first, self.rows[first].content.start));
        self.place((last, usize::MAX));
    }

    pub(crate) fn select_all(&mut self) {
        self.selection = Some((0, 0));
        self.place((self.rows.len() - 1, usize::MAX));
    }

    fn range(&self) -> Option<(Point, Point)> {
        let from = self.selection?;
        Some((from.min(self.point()), from.max(self.point())))
    }

    pub(super) fn highlight(&self, i: usize) -> Option<std::ops::Range<usize>> {
        let ((first, start), (last, end)) = self.range()?;
        if !(first..=last).contains(&i) {
            return None;
        }
        let row = &self.rows[i];
        let left = if first == i { start } else { row.content.start };
        let right = if last == i {
            row.glyphs()
                .find(|(x, _)| *x > end)
                .map_or(row.content.end, |(x, _)| x)
        } else {
            row.content.end
        };
        (left < right).then_some(left..right)
    }

    pub(crate) fn selected_text(&self) -> Option<String> {
        let ((first, start), (last, end)) = self.range()?;
        let mut result = String::new();
        let mut seen = false;
        for i in first..=last {
            let row = &self.rows[i];
            // Generated rules are visible but aren't part of the text.
            if row.content.is_empty() && !row.line.spans.is_empty() && row.content.start == 0 {
                continue;
            }
            let mut left = if first == i { start } else { 0 };
            if seen {
                if let Some((indent, space)) = row.continuation {
                    left = indent;
                    if space {
                        result.push(' ');
                    }
                } else {
                    result.push('\n');
                }
            }
            seen = true;
            for (x, g) in row.glyphs() {
                if i == last && x > end {
                    break;
                }
                if x >= left {
                    result.push_str(g);
                }
            }
        }
        (!result.is_empty()).then_some(result)
    }

    pub(crate) fn link(&self) -> Option<&str> {
        if !self.anchor_visible() {
            return None;
        }
        document::link_at(self.rows.get(self.anchor)?, self.column)
    }

    // A link may cover multiple styles, rows and even wrapped table cells.
    // Use the parser's link identity, since two labels can point to the same URL.
    pub(super) fn index_links(rows: &[Row]) -> Vec<Point> {
        let mut seen = std::collections::HashSet::new();
        let mut points = Vec::new();
        for (i, row) in rows.iter().enumerate() {
            for link in &row.links {
                if seen.insert(link.destination.as_ptr()) {
                    points.push((i, link.start));
                }
            }
        }
        points
    }

    pub(crate) fn seek_link(&mut self, forward: bool) {
        self.clamp_cursor_to_page();
        let stops = &self.link_starts;
        let next = if forward {
            let i = stops.partition_point(|p| *p <= self.point());
            stops.get(i).or_else(|| stops.first())
        } else {
            let i = stops.partition_point(|p| *p < self.point());
            stops[..i].last().or_else(|| stops.last())
        };
        if let Some(&point) = next {
            self.place(point);
        }
    }

    // Table-of-contents links stay in the reader. Derive each heading from
    // its visible words, joining any lines split only by the pane width.
    pub(crate) fn follow_section(&mut self) -> bool {
        let Some(target) = self.link().and_then(|url| url.strip_prefix('#')) else {
            return false;
        };
        let mut matches = std::collections::HashMap::<String, usize>::new();
        for (i, _) in self.rows.iter().enumerate().filter(|(_, r)| r.heading) {
            let mut id = String::new();
            for (offset, part) in self.rows[i..].iter().enumerate() {
                if offset != 0 && part.continuation.is_none() {
                    break;
                }
                let (indent, space) = part.continuation.unwrap_or_default();
                if space {
                    id.push('-');
                }
                for c in part
                    .glyphs()
                    .filter(|(x, _)| *x >= indent)
                    .flat_map(|(_, g)| g.chars())
                {
                    if c.is_whitespace() {
                        id.push('-');
                    } else if c.is_alphanumeric() || matches!(c, '-' | '_') {
                        id.extend(c.to_lowercase());
                    }
                }
            }
            let n = matches.entry(id.clone()).or_default();
            if *n > 0 {
                id.push_str(&format!("-{n}"));
            }
            *n += 1;
            if target == id {
                self.return_to = Some(self.point());
                self.place((i, 0));
                self.top = i.min(self.last_top());
                self.clear_selection();
                return true;
            }
        }
        false
    }

    pub(crate) fn back(&mut self) {
        if let Some(point) = self.return_to.take() {
            self.place(point);
        }
    }

    // Resolve the same text cell after a resize. A wrapped paragraph may span
    // several Markdown source lines, so measure from its first rendered row.
    pub(super) fn remap_point(&self, (i, x): Point, rows: &[Row]) -> Point {
        if self.rows.is_empty() {
            return (0, 0);
        }
        let start = |r: &Row| r.continuation.map_or(r.content.start, |(indent, _)| indent);
        let gap = |r: &Row| usize::from(matches!(r.continuation, Some((_, true))));
        let mut first = i;
        while first > 0 && self.rows[first].continuation.is_some() {
            first -= 1;
        }
        let mut offset = x.saturating_sub(start(&self.rows[i]));
        for old in &self.rows[first..i] {
            offset += old.content.end.saturating_sub(start(old)) + gap(old);
        }
        offset += gap(&self.rows[i]);
        let mut at = self.remap(first, rows);
        while at + 1 < rows.len() && rows[at + 1].continuation.is_some() {
            let next = rows[at].content.end.saturating_sub(start(&rows[at])) + gap(&rows[at + 1]);
            if offset < next {
                break;
            }
            at += 1;
            offset -= next;
        }
        (at, rows[at].snap(start(&rows[at]) + offset))
    }
}
