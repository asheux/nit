//! Index visual rows without cloning highlighted lines. Adjacent matches
//! share the same Arc, so scrolling and changing the anchor reuse the index.
use super::{
    bold, scroll_indicator, Buffer, Frame, Line, PreviewModel, Rect, SearchMode, Style, Theme,
};
use std::sync::{Arc, Weak};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

#[derive(Default)]
pub(crate) struct PreviewView {
    source: Option<Weak<[Line<'static>]>>,
    width: usize,
    starts: Vec<Start>,
    delta: i32,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Start {
    line: usize,
    span: usize,
    byte: usize,
}

impl PreviewView {
    pub(crate) fn scroll(&mut self, by: i32) {
        self.delta = self.delta.saturating_add(by);
    }

    pub(crate) fn reset_scroll(&mut self) {
        self.delta = 0;
    }

    fn reflow(&mut self, model: &PreviewModel, width: usize) {
        let source = Arc::downgrade(&model.lines);
        if self.width == width && self.source.as_ref().is_some_and(|old| old.ptr_eq(&source)) {
            return;
        }
        self.source = Some(source);
        self.width = width;
        self.starts.clear();
        for (line, text) in model.lines.iter().enumerate() {
            self.starts.push(Start {
                line,
                span: 0,
                byte: 0,
            });
            // Even a wide glyph takes no more cells than its UTF-8 length.
            if text.spans.iter().map(|s| s.content.len()).sum::<usize>() <= width {
                continue;
            }
            let mut used = 0;
            let mut gap = false;
            let mut word: Option<(Start, usize)> = None;
            for (span, part) in text.spans.iter().enumerate() {
                let matched = part.style.bg.is_some();
                // Keep a short match intact even in a long identifier with
                // no word boundary. Also handle matches crossing styles.
                if matched && used != 0 && !gap {
                    let cells = part.width();
                    let previous = word.map_or(0, |(_, at)| at);
                    if cells <= width && used - previous + cells > width {
                        word = Some((
                            Start {
                                line,
                                span,
                                byte: 0,
                            },
                            used,
                        ));
                    }
                }
                let mut append = |byte, cells, space: bool| {
                    let here = Start { line, span, byte };
                    if gap && !space {
                        word = Some((here, used));
                    }
                    // A single space just beyond the margin belongs to the
                    // preceding row. Don't indent the next word by one.
                    let margin_gap = used == width && space && !gap && !matched;
                    if used + cells > width && !margin_gap {
                        // Prefer complete words across syntax and match spans.
                        // Break a long identifier only if it cannot fit.
                        let (start, consumed) =
                            word.take().filter(|_| !space).unwrap_or((here, used));
                        self.starts.push(start);
                        used -= consumed;
                    }
                    gap = space;
                    used += cells;
                };
                if part.content.is_ascii() {
                    for (at, ch) in part.content.bytes().enumerate() {
                        append(at, 1, ch == b' ');
                    }
                } else {
                    for (at, glyph) in part.content.grapheme_indices(true) {
                        append(at, glyph.width(), matches!(glyph, " " | "\u{3000}"));
                    }
                }
            }
        }
    }

    pub(super) fn render(
        &mut self,
        frame: &mut Frame,
        area: Rect,
        model: &PreviewModel,
        mode: SearchMode,
        theme: &Theme,
    ) {
        let last = model
            .start_line
            .saturating_add(model.lines.len().saturating_sub(1));
        let digits = last.max(1).ilog10() as usize + 1;
        let gutter = digits as u16 + 3;
        let width = area.width.saturating_sub(gutter + 1);
        if width < 2 || area.height == 0 {
            return;
        }
        self.reflow(model, width.into());
        let span = model
            .lines
            .get(model.anchor_line)
            .and_then(|line| {
                line.spans
                    .iter()
                    .position(|s| s.style.bg == Some(theme.selection_bg))
            })
            .unwrap_or_default();
        let hit = Start {
            line: model.anchor_line,
            span,
            byte: 0,
        };
        let anchor = self
            .starts
            .partition_point(|&start| start <= hit)
            .saturating_sub(1);
        let height = usize::from(area.height);
        let max = self.starts.len().saturating_sub(height);
        let base = anchor.saturating_sub(height / 3).min(max);
        let scroll = base.saturating_add_signed(self.delta as isize).min(max);
        self.delta = scroll as i32 - base as i32;
        let buf = frame.buffer_mut();
        for (i, &start) in self.starts.iter().enumerate().skip(scroll).take(height) {
            let y = area.y + (i - scroll) as u16;
            let selected_line = mode == SearchMode::Content && start.line == model.anchor_line;
            if selected_line && i == anchor {
                buf.set_style(
                    Rect::new(area.x, y, area.width, 1),
                    Style::default().bg(theme.cursor_line_bg),
                );
            }
            if i == scroll || (start.span == 0 && start.byte == 0) {
                let style = if selected_line {
                    bold(theme.accent)
                } else {
                    Style::default().fg(theme.border_focused)
                };
                let n = model.start_line + start.line;
                buf.set_string(area.x + 1, y, format!("{n:>digits$}"), style);
            } else {
                buf.set_string(
                    area.x + digits as u16,
                    y,
                    "↳",
                    Style::default().fg(if selected_line {
                        theme.accent
                    } else {
                        theme.border
                    }),
                );
            }
            let row = Rect::new(area.x + gutter, y, width, 1);
            let end = self.starts.get(i + 1).filter(|p| p.line == start.line);
            paint(buf, row, &model.lines[start.line], start, end);
        }
        scroll_indicator::draw_border(frame, area, scroll, max, theme);
    }
}

fn paint(buf: &mut Buffer, row: Rect, line: &Line<'_>, start: Start, end: Option<&Start>) {
    let mut x = row.x;
    for (index, span) in line.spans.iter().enumerate().skip(start.span) {
        let from = if index == start.span { start.byte } else { 0 };
        let stop = end.filter(|p| p.span == index);
        let to = stop.map_or(span.content.len(), |p| p.byte);
        x = buf
            .set_stringn(
                x,
                row.y,
                &span.content[from..to],
                usize::from(row.right() - x),
                line.style.patch(span.style),
            )
            .0;
        if stop.is_some() || x >= row.right() {
            break;
        }
    }
}
