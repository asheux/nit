//! Read-only Markdown. The only input is the current buffer. In particular,
//! link targets, image paths and HTML never leave the parser as actions.
#[cfg(test)]
mod tests;
mod text;

use super::{table, Row};
use crate::theme::Theme;
use pulldown_cmark::{
    Alignment, BlockQuoteKind, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd,
};
use ratatui::{
    style::{Color, Modifier, Style},
    text::{Line, Span},
};
use std::mem;
use text::Text;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

pub(super) const ROW_LIMIT: usize = 50_000;

// Buffer::set_line advances by grapheme. Measuring an entire span at once
// can count a ligature such as Arabic lam-alef as a single terminal cell.
pub(super) fn display_width(line: &Line<'_>) -> usize {
    line.spans
        .iter()
        .map(|span| {
            let text = &span.content;
            if text.is_ascii() {
                text.len()
            } else {
                text.graphemes(true).map(UnicodeWidthStr::width).sum()
            }
        })
        .sum()
}

pub(super) fn wrap(line: Line<'static>, width: usize) -> Vec<Line<'static>> {
    let mut text = Text::default();
    for span in line.spans {
        text.push(&span.content, line.style.patch(span.style), 0);
    }
    if text.is_empty() {
        return vec![Line::default()];
    }
    let parts = text.rows(width.max(1), false);
    parts.take(ROW_LIMIT + 1).map(|(_, row)| row).collect()
}

#[derive(Default)]
struct Document {
    width: usize,
    rows: Vec<Row>,
    text: Text,
    styles: Vec<Style>,
    // List labels become a hanging indent after the first line. Quote
    // and code rails repeat on every screen row, even inside nested lists.
    prefixes: Vec<Prefix>,
    lists: Vec<Option<u64>>,
    heading_start: Option<usize>,
    code: bool,
    align: Vec<Alignment>,
    cells: Vec<(usize, Vec<Line<'static>>)>,
}

struct Prefix {
    span: Span<'static>,
    item_start: Option<usize>,
}

// The parser eagerly pads short rows to the header width. Its per-table
// limit doesn't bound the whole document. Count one row for the header at
// each possible delimiter, then allow for every line up to a blank line.
fn tables_fit(source: &str) -> bool {
    const MAX_CELLS: usize = 256 * 1024;
    if !source.contains('|') {
        return true;
    }
    let mut cells = 0;
    let mut columns = 0;
    for line in source.lines().flat_map(|line| line.split('\r')) {
        let line = line.trim_matches([' ', '\t']);
        if line.is_empty() {
            columns = 0;
            continue;
        }
        if line.contains('|') && line.contains('-') {
            let divider = line.trim_start_matches(['>', ' ', '\t']);
            if divider
                .bytes()
                .all(|b| matches!(b, b'|' | b'-' | b':' | b' '))
            {
                columns = columns.max(divider.trim_matches('|').split('|').count());
            }
        }
        cells += columns;
        if cells > MAX_CELLS {
            return false;
        }
    }
    true
}

pub(super) fn render(source: &str, width: usize, theme: &Theme) -> Vec<Row> {
    let mut options = Options::ENABLE_TASKLISTS
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_GFM
        | Options::ENABLE_MATH
        | Options::ENABLE_FOOTNOTES;
    // Match Ropey's source lines even for separators the Markdown parser
    // treats as ordinary text. Keep offsets and parsing on the same copy.
    const OTHER_BREAKS: [char; 6] = ['\r', '\u{b}', '\u{c}', '\u{85}', '\u{2028}', '\u{2029}'];
    let normalized = source
        .contains(OTHER_BREAKS)
        .then(|| source.replace("\r\n", "\n").replace(OTHER_BREAKS, "\n"));
    let source = normalized.as_deref().unwrap_or(source);
    let breaks: Vec<_> = source.match_indices('\n').map(|(i, _)| i).collect();
    let line_at = |offset| breaks.partition_point(|&i| i < offset);
    let mut doc = Document {
        width: width.clamp(1, 512),
        ..Document::default()
    };
    if tables_fit(source) {
        options.insert(Options::ENABLE_TABLES);
    } else {
        doc.text.push(
            "Table limit reached. Showing tables as text.",
            Style::default().fg(theme.warning),
            0,
        );
        doc.flush();
    }

    for (event, range) in Parser::new_ext(source, options).into_offset_iter() {
        if doc.full() {
            break;
        }
        let line = line_at(range.start);
        let style = doc.styles.last().copied().unwrap_or_default();
        if matches!(
            event,
            Event::Rule
                | Event::Start(
                    Tag::Paragraph
                        | Tag::Heading { .. }
                        | Tag::CodeBlock(_)
                        | Tag::BlockQuote(_)
                        | Tag::List(_)
                        | Tag::Item
                        | Tag::Table(_)
                        | Tag::HtmlBlock
                        | Tag::FootnoteDefinition(_)
                )
        ) {
            doc.flush();
            // Collapse multiple source blank lines to a single visual
            // gap. A Setext underline or table divider isn't a gap.
            if line > 0 && doc.rows.last().is_some_and(|r| r.source + 1 < line) {
                let start = if line > 1 { breaks[line - 2] + 1 } else { 0 };
                if source[start..breaks[line - 1]].trim().is_empty() {
                    doc.emit(line - 1, Line::default(), false);
                }
            }
        }
        match event {
            Event::Start(tag) => doc.start(tag, line, style, theme),
            Event::End(TagEnd::Item) => doc.end(TagEnd::Item, line, theme),
            Event::End(tag) => doc.end(tag, line_at(range.end.saturating_sub(1)), theme),
            Event::Text(s) if doc.code => doc.literal(&s, line, style),
            Event::Text(s) => doc.text.push(&s, style, line),
            Event::Code(s) => doc.text.push_code(
                &s,
                &source[range],
                style.fg(theme.hl.emphasis).bg(theme.list_background),
                line,
            ),
            Event::InlineMath(s) => doc.text.push(&s, style.fg(theme.hl.keyword), line),
            Event::DisplayMath(s) if doc.align.is_empty() => {
                doc.flush();
                doc.literal(&s, line, style.fg(theme.hl.keyword));
                doc.flush();
            }
            Event::DisplayMath(s) => doc.text.push(&s, style.fg(theme.hl.keyword), line),
            Event::Html(s) => doc.literal(&s, line, style.fg(theme.muted)),
            Event::InlineHtml(s)
                if doc.align.is_empty() && matches!(&*s, "<br>" | "<br/>" | "<br />") =>
            {
                doc.flush()
            }
            Event::InlineHtml(s) => doc.text.push(&s, style.fg(theme.muted), line),
            Event::FootnoteReference(id) => {
                doc.text
                    .push(&format!("[{id}]"), style.fg(theme.hl.link), line)
            }
            Event::HardBreak if doc.align.is_empty() => doc.flush(),
            Event::HardBreak | Event::SoftBreak => doc.text.push(" ", style, line),
            Event::Rule => doc.emit(
                line,
                Line::styled("─".repeat(doc.available()), theme.border),
                false,
            ),
            Event::TaskListMarker(done) => doc.task(done, theme),
        }
    }
    doc.flush();
    if doc.rows.len() > ROW_LIMIT {
        doc.rows.truncate(ROW_LIMIT);
        let line = doc.rows.last().map_or(0, |r| r.source);
        let note = "Reader limit reached. Open the source to continue.";
        doc.rows.push(Row {
            source: line,
            line: Line::styled(note[..doc.width.min(note.len())].to_owned(), theme.warning),
            heading: false,
        });
    } else if doc.rows.is_empty() {
        doc.emit(0, Line::default(), false);
    }
    doc.rows
}

impl Document {
    fn full(&self) -> bool {
        self.rows.len() > ROW_LIMIT
    }

    fn available(&self) -> usize {
        // Drop outer indents first in a very narrow pane. Keep enough room
        // for a wide glyph even in a deeply nested quote.
        let mut room = self.width;
        for prefix in self.prefixes.iter().rev() {
            let size = prefix.span.width();
            if size + 2 > room {
                break;
            }
            room -= size;
        }
        room
    }

    fn emit(&mut self, source: usize, mut line: Line<'static>, heading: bool) {
        if self.full() {
            return;
        }
        if !self.prefixes.is_empty() {
            let mut room = self.width;
            let mut spans = Vec::new();
            for prefix in self.prefixes.iter_mut().rev() {
                let size = prefix.span.width();
                if size + 2 > room {
                    break;
                }
                room -= size;
                if prefix.item_start.take().is_some() {
                    spans.push(mem::replace(&mut prefix.span, Span::raw(" ".repeat(size))));
                } else {
                    spans.push(prefix.span.clone());
                }
            }
            spans.reverse();
            spans.append(&mut line.spans);
            line.spans = spans;
        }
        self.rows.push(Row {
            source,
            line,
            heading,
        });
    }

    fn flush(&mut self) {
        if self.text.is_empty() || !self.align.is_empty() || self.full() {
            return;
        }
        let width = self.available();
        let text = mem::take(&mut self.text);
        for (source, line) in text.rows(width, self.code) {
            if self.full() {
                break;
            }
            let first = self.heading_start == Some(self.rows.len());
            self.emit(source, line, first);
        }
    }

    fn literal(&mut self, s: &str, line: usize, style: Style) {
        for (i, part) in s.split_inclusive('\n').enumerate() {
            if self.full() {
                break;
            }
            let body = part.trim_end_matches(['\r', '\n']);
            self.text.push(body, style, line + i);
            if part.ends_with('\n') {
                if self.text.is_empty() {
                    self.emit(line + i, Line::default(), false);
                } else {
                    self.flush();
                }
            }
        }
    }

    fn start(&mut self, tag: Tag<'_>, line: usize, style: Style, theme: &Theme) {
        let bold = style.add_modifier(Modifier::BOLD);
        match tag {
            Tag::Heading { level, .. } => {
                self.heading_start = Some(self.rows.len());
                self.styles.push(match level {
                    HeadingLevel::H1 => bold.fg(theme.title_focused),
                    HeadingLevel::H2 => bold.fg(theme.hl.heading),
                    HeadingLevel::H3 => bold.fg(theme.hl.emphasis),
                    HeadingLevel::H4 => bold.fg(theme.foreground),
                    _ => bold.fg(theme.muted).add_modifier(Modifier::ITALIC),
                });
            }
            Tag::Emphasis => self.styles.push(style.add_modifier(Modifier::ITALIC)),
            Tag::Strong => self.styles.push(bold),
            Tag::Strikethrough => self.styles.push(style.add_modifier(Modifier::CROSSED_OUT)),
            Tag::Link { .. } => self
                .styles
                .push(style.fg(theme.hl.link).add_modifier(Modifier::UNDERLINED)),
            Tag::Image { .. } => {
                let alt = style.fg(theme.hl.link).add_modifier(Modifier::ITALIC);
                self.text.push("▧ ", alt, line);
                self.styles.push(alt);
            }
            Tag::FootnoteDefinition(id) => {
                self.text
                    .push(&format!("[{id}] "), bold.fg(theme.hl.link), line);
            }
            Tag::BlockQuote(kind) => {
                let (label, color) = match kind {
                    Some(BlockQuoteKind::Note) => ("Note", theme.hl.heading),
                    Some(BlockQuoteKind::Tip) => ("Tip", theme.success),
                    Some(BlockQuoteKind::Important) => ("Important", theme.accent_2),
                    Some(BlockQuoteKind::Warning) => ("Warning", theme.warning),
                    Some(BlockQuoteKind::Caution) => ("Caution", theme.error),
                    None => ("", theme.border_focused),
                };
                self.rail(color);
                if kind.is_some() {
                    self.text.push(label, bold.fg(color), line);
                    self.flush();
                    self.styles.push(style);
                } else {
                    self.styles
                        .push(style.fg(theme.muted).add_modifier(Modifier::ITALIC));
                }
            }
            Tag::List(start) => self.lists.push(start),
            Tag::Item => {
                let label = if let Some(Some(number)) = self.lists.last_mut() {
                    let label = format!("{number}. ");
                    *number += 1;
                    label
                } else if self.lists.len() == 1 {
                    "• ".into()
                } else {
                    "◦ ".into()
                };
                self.prefixes.push(Prefix {
                    span: Span::styled(label, bold.fg(theme.hl.heading)),
                    item_start: Some(self.rows.len()),
                });
            }
            Tag::CodeBlock(kind) => {
                let language = match &kind {
                    CodeBlockKind::Fenced(info) => info.split_whitespace().next().unwrap_or("code"),
                    CodeBlockKind::Indented => "code",
                };
                let width = self.available();
                let mut title = Text::default();
                title.push("╭─ ", Style::default().fg(theme.border), line);
                title.push(language, bold.fg(theme.hl.r#type), line);
                let mut row = title.rows(width, true).next().unwrap().1;
                let room = width.saturating_sub(display_width(&row));
                if room >= 2 {
                    row.push_span(Span::styled(
                        format!(" {}", "─".repeat(room - 1)),
                        theme.border,
                    ));
                }
                self.emit(line, row, false);
                self.rail(theme.border);
                self.code = true;
                self.styles.push(
                    Style::default()
                        .fg(theme.foreground)
                        .bg(theme.list_background),
                );
            }
            Tag::Table(align) => self.align = align,
            Tag::TableHead | Tag::TableRow => self.cells.push((line, Vec::new())),
            _ => {}
        }
    }

    fn rail(&mut self, color: Color) {
        self.prefixes.push(Prefix {
            span: Span::styled("│ ", color),
            item_start: None,
        });
    }

    fn task(&mut self, done: bool, theme: &Theme) {
        if let Some(prefix) = self.prefixes.last_mut() {
            let (mark, color) = if done {
                ("☑ ", theme.success)
            } else {
                ("☐ ", theme.muted)
            };
            if matches!(self.lists.last(), Some(Some(_))) {
                prefix.span.content.to_mut().push_str(mark);
            } else {
                prefix.span.content = mark.into();
            }
            prefix.span.style = prefix.span.style.fg(color);
        }
    }

    fn end(&mut self, tag: TagEnd, line: usize, theme: &Theme) {
        match tag {
            TagEnd::Emphasis
            | TagEnd::Strong
            | TagEnd::Strikethrough
            | TagEnd::Link
            | TagEnd::Image => {
                self.styles.pop();
            }
            TagEnd::Heading(level) => {
                self.flush();
                self.styles.pop();
                let start = self.heading_start.take().unwrap_or(self.rows.len());
                if level == HeadingLevel::H1 {
                    self.emit(
                        line,
                        Line::styled("━".repeat(self.available()), theme.border_focused),
                        false,
                    );
                } else if level == HeadingLevel::H2 {
                    if let Some(last) = self.rows[start..].last_mut() {
                        let room = self.width.saturating_sub(display_width(&last.line));
                        if room >= 6 {
                            last.line.push_span(Span::styled(
                                format!("  {}", "─".repeat(room - 2)),
                                theme.border,
                            ));
                        }
                    }
                }
            }
            TagEnd::Paragraph | TagEnd::HtmlBlock | TagEnd::FootnoteDefinition => self.flush(),
            TagEnd::List(_) => {
                self.lists.pop();
            }
            TagEnd::Item => {
                self.flush();
                // An empty item (including a bare checkbox) has no text to
                // carry its marker. Render the marker itself as its body.
                if let Some(prefix) = self.prefixes.pop() {
                    if prefix.item_start == Some(self.rows.len()) {
                        self.text
                            .push(prefix.span.content.trim_end(), prefix.span.style, line);
                        self.flush();
                    }
                }
            }
            TagEnd::BlockQuote(_) | TagEnd::CodeBlock => {
                self.flush();
                self.prefixes.pop();
                self.styles.pop();
                if tag == TagEnd::CodeBlock {
                    self.code = false;
                    let rule = format!("╰{}", "─".repeat(self.available() - 1));
                    self.emit(line, Line::styled(rule, theme.border), false);
                }
            }
            TagEnd::TableCell => {
                if let Some((_, cells)) = self.cells.last_mut() {
                    cells.push(mem::take(&mut self.text).line());
                }
            }
            TagEnd::Table => {
                let cells = mem::take(&mut self.cells);
                let align = mem::take(&mut self.align);
                for (source, row) in table::render(cells, &align, self.available(), theme) {
                    self.emit(source, row, false);
                }
            }
            _ => {}
        }
    }
}
