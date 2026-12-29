//! A table row can contain several disjoint source spans. Keep the mapping
//! beside the glyphs so drawing, keyboard navigation and clicks all agree.
use super::columns::Columns;
use super::markdown::{Alignment, Table, TableIndex};
use super::Buffer;
use crate::viewport::{display_glyphs, wrap_cell, WrapRow};
use std::{ops::Range, path::Path};
use unicode_width::UnicodeWidthStr;

#[derive(Debug)]
pub enum EditorRow {
    Text(WrapRow),
    Table(TableRow),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableKind {
    Header,
    Divider,
    Body,
    Pipe,
}

#[derive(Debug, PartialEq, Eq)]
pub struct TableGlyph {
    pub column: usize,
    pub width: usize,
    pub source: Option<Range<usize>>,
    pub kind: TableKind,
    bytes: Range<usize>,
}

impl TableGlyph {
    pub fn text<'a>(&self, line: &'a str) -> &'a str {
        match (&self.source, self.kind) {
            (None, TableKind::Pipe) => "│",
            (None, _) => "-",
            _ => &line[self.bytes.clone()],
        }
    }

    fn decoration(kind: TableKind, column: usize) -> Self {
        Self {
            kind,
            column,
            width: 1,
            source: None,
            bytes: 0..0,
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct TableRow {
    pub glyphs: Vec<TableGlyph>,
    continuation: bool,
    // Insertion position after the last source glyph (scalar, screen x).
    end: Option<(usize, usize)>,
}

impl TableRow {
    fn position(&self, col: usize) -> Option<usize> {
        if let Some((end, x)) = self.end {
            if col >= end {
                return Some(x);
            }
        }
        self.glyphs
            .iter()
            .find_map(|g| g.source.as_ref()?.contains(&col).then_some(g.column))
    }

    fn nearest(&self, x: usize) -> usize {
        // The closing pipe doubles as the insertion point for an empty
        // cell. Its opening pipe would insert into the previous cell.
        let mut start = 0;
        let mut end = self.glyphs.len();
        let mut caret = self.end;
        for (i, g) in self.glyphs.iter().enumerate() {
            if g.kind != TableKind::Pipe {
                continue;
            }
            if x < g.column + g.width {
                // Continuation guides have no source. On the guide itself
                // the closest character can be on either side.
                if g.column == x && g.source.is_none() {
                    start = 0;
                    break;
                }
                end = i + 1;
                caret = None;
                break;
            }
            start = i + 1;
        }
        // If a short cell has no text on this continuation, use the nearest
        // character elsewhere on the same row so vertical motion progresses.
        Self::nearest_in(&self.glyphs[start..end], caret, x)
            .or_else(|| Self::nearest_in(&self.glyphs, self.end, x))
            .unwrap_or(0)
    }

    fn nearest_in(glyphs: &[TableGlyph], caret: Option<(usize, usize)>, x: usize) -> Option<usize> {
        glyphs
            .iter()
            .filter_map(|g| {
                let col = g.source.as_ref()?.start;
                let right = g.column + g.width.checked_sub(1)?;
                Some((x.abs_diff(x.clamp(g.column, right)), col))
            })
            .chain(caret.map(|(end, pos)| (x.abs_diff(pos), end)))
            .min()
            .map(|(_, col)| col)
    }
}

impl EditorRow {
    pub fn start_char(&self) -> usize {
        match self {
            Self::Text(row) => row.start_char(),
            Self::Table(row) => {
                row.glyphs
                    .iter()
                    .find_map(|g| g.source.as_ref())
                    .unwrap()
                    .start
            }
        }
    }

    pub fn end_char(&self) -> usize {
        match self {
            Self::Text(row) => row.end_char(),
            Self::Table(row) => {
                row.glyphs
                    .iter()
                    .rev()
                    .find_map(|g| g.source.as_ref())
                    .unwrap()
                    .end
            }
        }
    }

    pub fn is_continuation(&self) -> bool {
        match self {
            Self::Text(row) => row.is_continuation(),
            Self::Table(row) => row.continuation,
        }
    }

    pub fn contains(&self, col: usize) -> bool {
        match self {
            Self::Text(row) => row.contains(col),
            Self::Table(row) => row.position(col).is_some(),
        }
    }

    pub fn cell_at(&self, text: &str, tab: usize, col: usize) -> usize {
        match self {
            Self::Text(row) => row.cell_at(text, tab, col),
            Self::Table(row) => row.position(col).unwrap_or(0),
        }
    }

    pub fn char_at(&self, text: &str, tab: usize, x: usize) -> usize {
        match self {
            Self::Text(row) => row.char_at(text, tab, x),
            Self::Table(row) => row.nearest(x),
        }
    }
}

impl Buffer {
    pub fn is_markdown(&self) -> bool {
        self.path
            .as_deref()
            .unwrap_or_else(|| Path::new(&self.name))
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| {
                ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown")
            })
    }

    /// Apply the session preference without moving the source caret.
    pub fn set_markdown_style(&mut self, enabled: bool) {
        let plain = !enabled;
        if self.plain_markdown == plain {
            return;
        }
        self.plain_markdown = plain;
        if plain {
            // Don't maintain a table index during plain-text editing.
            self.table_index.take();
        }
        if self.is_markdown() {
            self.reflow_markdown();
        }
    }

    pub(super) fn reflow_after_rename(&mut self, was_markdown: bool) {
        if !self.plain_markdown && was_markdown != self.is_markdown() {
            self.reflow_markdown();
        }
    }

    fn reflow_markdown(&mut self) {
        if self.wrap_offset.is_some() {
            self.wrap_offset = Some(0);
            self.cursor.desired_col = None;
            self.ensure_visible();
        }
    }

    pub(super) fn clear_table_widths(&mut self) {
        if let Some(index) = self.table_index.get_mut() {
            index.clear_widths();
        }
    }

    pub(super) fn table_rows(
        &self,
        line: usize,
        text: &str,
        width: usize,
        tab: usize,
    ) -> Option<Vec<TableRow>> {
        if self.wrap_offset.is_none()
            || self.plain_markdown
            || !text.contains('|')
            || !self.is_markdown()
        {
            return None;
        }
        let index = self.table_index.get_or_init(|| TableIndex::new(&self.rope));
        let (table, row) = index.get(line)?;
        if self.row_text(line) != text {
            return None;
        }
        let columns = table
            .layout
            .get_or_init(|| Columns::measure(table, self, width, tab))
            .as_ref()?;
        layout(table, row, text, columns, tab)
    }
}

// Advance both indices in source order, even when placing glyphs on different rows.
#[derive(Default)]
struct Source {
    byte: usize,
    scalar: usize,
}

impl Source {
    fn take(&mut self, kind: TableKind, text: &str, column: usize, width: usize) -> TableGlyph {
        let byte = self.byte;
        let scalar = self.scalar;
        self.byte += text.len();
        self.scalar += text.chars().count();
        TableGlyph {
            column,
            width,
            kind,
            bytes: byte..self.byte,
            source: Some(scalar..self.scalar),
        }
    }
}

fn layout(
    table: &Table,
    index: usize,
    text: &str,
    columns: &Columns,
    tab: usize,
) -> Option<Vec<TableRow>> {
    let kind = match index {
        0 => TableKind::Header,
        1 => TableKind::Divider,
        _ => TableKind::Body,
    };
    let cells = &table.rows[index];
    let mut source = Source::default();
    let mut rows = vec![TableRow::default()];
    let mut rails = Vec::new();
    let mut left = 1 + columns.prefix;
    let prefix = &text[..cells[0].start];
    let prefix_start = left - prefix.width();
    for g in display_glyphs(prefix, tab) {
        let x = prefix_start + g.column;
        if g.text == "|" {
            rails.push(x);
        }
        rows[0]
            .glyphs
            .push(source.take(TableKind::Pipe, g.text, x, g.width));
    }

    for (i, range) in cells.iter().enumerate() {
        let width = columns.widths[i];
        let mut body = &text[range.clone()];
        if let Some(rest) = body.strip_prefix(' ') {
            rows[0].glyphs.push(source.take(kind, " ", left, 1));
            body = rest;
        }
        let trailing = body.ends_with(' ');
        body = body.strip_suffix(' ').unwrap_or(body);
        let mut last = 0;
        let mut after = left + 1;
        for (part, span) in wrap_cell(body, width, tab).enumerate() {
            if part == rows.len() {
                // Keep pathological wide tables with thousands of continuations bounded.
                if part * cells.len() > 16_384 {
                    return None;
                }
                rows.push(TableRow {
                    continuation: true,
                    ..Default::default()
                });
            }
            let glyphs = &mut rows[part].glyphs;
            let start = glyphs.len();
            for g in span.glyphs(body, tab) {
                glyphs.push(source.take(kind, g.text, left + g.column, g.width));
                after = left + g.column + g.width;
            }
            let spare = (left + width + 1).checked_sub(after)?;
            if kind == TableKind::Divider {
                // Extend the dash run before any closing colon and trailing padding.
                let end = start + glyphs[start..].iter().rposition(|g| g.text(text) == "-")? + 1;
                let x = glyphs[end - 1].column + 1;
                for g in &mut glyphs[end..] {
                    g.column += spare;
                }
                glyphs.splice(
                    end..end,
                    (x..x + spare).map(|x| TableGlyph::decoration(kind, x)),
                );
                after += spare;
            } else {
                let shift = match table.align[i] {
                    Alignment::Left => 0,
                    Alignment::Center => spare / 2,
                    Alignment::Right => spare,
                };
                for g in &mut glyphs[start..] {
                    g.column += shift;
                }
                after += shift;
            }
            last = part;
        }
        if trailing {
            rows[last].glyphs.push(source.take(kind, " ", after, 1));
        }
        left += width + 2;
        if i + 1 < cells.len() {
            rails.push(left);
            rows[0]
                .glyphs
                .push(source.take(TableKind::Pipe, "|", left, 1));
            left += 1;
        }
    }

    let suffix = &text[source.byte..];
    for g in display_glyphs(suffix, tab) {
        rows[0]
            .glyphs
            .push(source.take(TableKind::Pipe, g.text, left + g.column, g.width));
        if g.text == "|" {
            rails.push(left + g.column);
        }
    }
    for row in &mut rows {
        // The final source character identifies the row. A divider without
        // a closing pipe may have extra display-only dashes before the caret.
        let last_source = row.glyphs.iter().rev().find_map(|g| g.source.as_ref())?;
        if last_source.end == source.scalar {
            let edge = row.glyphs.last()?;
            row.end = Some((source.scalar, edge.column + edge.width));
        }
        if row.continuation {
            row.glyphs.extend(
                rails
                    .iter()
                    .map(|&x| TableGlyph::decoration(TableKind::Pipe, x)),
            );
            row.glyphs.sort_unstable_by_key(|g| g.column);
        }
    }
    Some(rows)
}
