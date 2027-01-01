use crate::theme::Theme;
use nit_core::buffer::{EditorRow, TableKind, TableRow};
use nit_core::viewport::DisplayGlyph;
use nit_core::{find_matching_bracket, BracketMatch, Buffer, LineDiffStatus, Mode, PaneId};
use nit_syntax::{hash_line_bytes, map_line_segments_to_chars, HighlightSnapshot, SegmentMapError};
use ratatui::{
    layout::{Alignment, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{block::Title, Block, Borders, Paragraph},
    Frame,
};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use unicode_width::UnicodeWidthChar;

/// Per-render search-highlight spec. `live` means a `/` prompt is open and
/// the term is being typed — `editor_view` paints those matches with a
/// stronger style on the cursor's own line so the operator can see which
/// hit `Enter` will commit to.
#[derive(Clone, Copy, Debug)]
pub struct SearchHighlight<'a> {
    pub term: &'a str,
    pub whole_word: bool,
    pub case_insensitive: bool,
    pub live: bool,
}

const DEFAULT_LINE_NUM_WIDTH: usize = 3;
const GUTTER_PAD_CHARS: usize = 4;

pub struct CursorPlacement {
    pub x: u16,
    pub y: u16,
}

struct LineData {
    content: String,
    wrapped: Vec<EditorRow>,
    next_part: Option<usize>,
    base_style: Style,
    is_cursor_line: bool,
    mapped_segments: Option<Vec<nit_syntax::MappedLineSegment>>,
    diff_status: LineDiffStatus,
}

#[allow(clippy::too_many_arguments)]
pub fn render_editor(
    frame: &mut Frame,
    area: Rect,
    buffer: &Buffer,
    snapshot: Option<&HighlightSnapshot>,
    line_map: Option<&[Option<usize>]>,
    focus: PaneId,
    mode: Mode,
    theme: &Theme,
    tab_width: usize,
) -> Option<CursorPlacement> {
    render_buffer(
        frame,
        area,
        buffer,
        snapshot,
        line_map,
        PaneId::Editor,
        focus,
        buffer.name(),
        theme,
        tab_width,
        true,
        mode,
        None,
    )
}

/// Overlay a search highlight for `term` while a vim `/`, `*`, or `#`
/// search is active. Pass `SearchHighlight::live` to render the
/// "type-time" style — used while the `/` prompt is still open — which
/// matches every occurrence in the viewport and emphasises the cursor's
/// match more strongly than the committed-search style.
#[allow(clippy::too_many_arguments)]
pub fn render_editor_with_search(
    frame: &mut Frame,
    area: Rect,
    buffer: &Buffer,
    workspace: &std::path::Path,
    snapshot: Option<&HighlightSnapshot>,
    line_map: Option<&[Option<usize>]>,
    focus: PaneId,
    mode: Mode,
    theme: &Theme,
    tab_width: usize,
    search: Option<SearchHighlight<'_>>,
) -> Option<CursorPlacement> {
    let relative = buffer
        .path()
        .and_then(|p| p.strip_prefix(workspace).ok())
        .map(|p| p.to_string_lossy());
    render_buffer(
        frame,
        area,
        buffer,
        snapshot,
        line_map,
        PaneId::Editor,
        focus,
        relative.as_deref().unwrap_or(buffer.name()),
        theme,
        tab_width,
        true,
        mode,
        search,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn render_buffer(
    frame: &mut Frame,
    area: Rect,
    buffer: &Buffer,
    snapshot: Option<&HighlightSnapshot>,
    line_map: Option<&[Option<usize>]>,
    pane_id: PaneId,
    focus: PaneId,
    title: &str,
    theme: &Theme,
    tab_width: usize,
    show_cursor: bool,
    mode: Mode,
    search: Option<SearchHighlight<'_>>,
) -> Option<CursorPlacement> {
    let focused = focus == pane_id;
    let content_bg = match (pane_id, focused) {
        (PaneId::Editor, true) => theme.editor_background,
        (PaneId::Editor, false) => theme.editor_background_unfocused,
        _ => theme.input_background(focused),
    };
    let block = if pane_id == PaneId::Editor {
        source_block(
            theme,
            focused,
            title,
            buffer.is_dirty(),
            area.width,
            (buffer.is_markdown() && buffer.bytes_len() <= super::markdown_reader::MAX_BYTES)
                .then_some(false),
        )
    } else if pane_id == PaneId::JobOutput {
        // Scratchpad sits inside the shared Agent Ops frame.
        Block::default()
    } else {
        let color = if focused {
            theme.title_focused
        } else {
            theme.title
        };
        editor_border(theme, focused).title(Span::styled(
            title,
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        ))
    };

    let actual_lines = buffer.lines_len();
    let total_lines = actual_lines.max(1);
    let line_num_width = total_lines.to_string().len().max(DEFAULT_LINE_NUM_WIDTH);
    // Wrapped coordinates include the selectable gap after the separator.
    let gutter_width =
        line_num_width + GUTTER_PAD_CHARS - usize::from(buffer.wrap_offset().is_some());
    let start = buffer.viewport.offset_line;
    let height = buffer.viewport.height.max(1);
    let content_width = buffer.viewport.width.max(1);

    let selection = buffer.selection_range();
    let selection_active = mode == Mode::Visual && selection.is_some();
    let diff_statuses = buffer.diff_statuses();

    let (line_data, highlight_error) = collect_line_data(
        buffer,
        snapshot,
        line_map,
        theme,
        content_bg,
        start,
        height,
        total_lines,
        diff_statuses,
        selection_active,
    );

    if let Some(err) = highlight_error {
        log_rate_limited(&HIGHLIGHT_INVALID_SPAN_LOG, Duration::from_secs(1), || {
            tracing::warn!(
                start = err.start,
                end = err.end,
                line_len = err.line_len,
                "invalid highlight span; skipping highlight for line"
            );
        });
    }

    let bracket_pair = bracket_pair_for_render(buffer, &line_data, mode);
    let (lines, cursor) = render_lines(
        buffer,
        theme,
        content_bg,
        &line_data,
        start,
        total_lines,
        actual_lines,
        line_num_width,
        content_width,
        tab_width,
        selection,
        search,
        bracket_pair,
        pane_id == PaneId::JobOutput,
    );

    let inner = block.inner(area);
    let paragraph = Paragraph::new(lines)
        .style(Style::default().bg(content_bg).fg(theme.foreground))
        .block(block);
    frame.render_widget(paragraph, area);
    if matches!(pane_id, PaneId::Editor | PaneId::JobOutput) {
        let (offset, max) = scroll_position(buffer, &line_data);
        super::scroll_indicator::draw_border(frame, inner, offset, max, theme);
    }

    if show_cursor && focused {
        let (col, row) = cursor?;
        let inner_width = usize::from(inner.width).saturating_sub(gutter_width);
        if col >= inner_width || row >= usize::from(inner.height) {
            return None;
        }
        Some(CursorPlacement {
            x: inner.x + gutter_width as u16 + col as u16,
            y: inner.y + row as u16,
        })
    } else {
        None
    }
}

/// Use source positions for wrapped text. Both ends of the visible range
/// are already known, including when the entire file is one paragraph.
/// Looking up their rope offsets avoids wrapping the rest of the file.
fn scroll_position(buffer: &Buffer, visible: &[LineData]) -> (usize, usize) {
    let start = buffer.viewport.offset_line;
    let count = buffer.lines_len();
    if buffer.wrap_offset().is_none() {
        return (start, count.saturating_sub(visible.len()).max(start));
    }
    let Some(first) = visible.first().and_then(|line| line.wrapped.first()) else {
        return (0, 0);
    };
    let above = buffer.line_char_start(start.min(count - 1)) + first.start_char();
    let end = start + visible.len();
    let below = match visible.last().and_then(|line| line.next_part) {
        Some(column) => Some(buffer.line_char_start(end - 1) + column),
        None if end < count => Some(buffer.line_char_start(end)),
        None => None,
    };
    // A trailing newline or an end caret can occupy a row with no characters.
    let below = below.map_or(0, |at| {
        buffer.line_char_end(count - 1).saturating_sub(at).max(1)
    });
    (above, above + below)
}

fn editor_border<'a>(theme: &Theme, focused: bool) -> Block<'a> {
    let color = if focused {
        theme.border_focused
    } else {
        theme.border
    };
    Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(color))
        .style(Style::default().bg(theme.background))
}

pub(super) fn source_block(
    theme: &Theme,
    focused: bool,
    name: &str,
    dirty: bool,
    pane_width: u16,
    reading: Option<bool>,
) -> Block<'static> {
    use unicode_width::UnicodeWidthStr;
    let width = usize::from(pane_width.saturating_sub(2));
    let controls = if let Some(read) = reading {
        super::markdown_reader::tabs(pane_width, read, theme)
    } else {
        let save = if width >= 32 { " Ctrl+S SAVE " } else { "" };
        Line::from(Span::styled(save, theme.status_idle_style()))
    };
    let prefix = if width >= 24 { " EDITOR " } else { "" };
    let mark = if dirty { " ●" } else { "" };
    let room = width.saturating_sub(controls.width() + prefix.len() + mark.width() + 1);
    let mut name: String = name
        .chars()
        .map(|c| if c.is_control() { '�' } else { c })
        .collect();
    if name.width() > room {
        let mut remaining = room.saturating_sub(1);
        let mut start = name.len();
        for (i, ch) in name.char_indices().rev() {
            let cells = ch.width().unwrap_or(0);
            if cells > remaining {
                break;
            }
            start = i;
            remaining -= cells;
        }
        name = if room == 0 {
            String::new()
        } else {
            format!("…{}", &name[start..])
        };
    }
    let label = if focused {
        theme.title_focused
    } else {
        theme.title
    };
    let title = Line::from(vec![
        Span::styled(prefix, theme.status_idle_style()),
        Span::styled(
            name,
            Style::default().fg(label).add_modifier(Modifier::BOLD),
        ),
        Span::styled(mark, Style::default().fg(theme.diff_modified)),
    ]);
    editor_border(theme, focused)
        .title(title)
        .title(Title::from(controls).alignment(Alignment::Right))
}

#[allow(clippy::too_many_arguments)]
fn collect_line_data(
    buffer: &Buffer,
    snapshot: Option<&HighlightSnapshot>,
    line_map: Option<&[Option<usize>]>,
    theme: &Theme,
    content_bg: Color,
    start: usize,
    height: usize,
    total_lines: usize,
    diff_statuses: &[LineDiffStatus],
    selection_active: bool,
) -> (Vec<LineData>, Option<SegmentMapError>) {
    let mut line_data: Vec<LineData> = Vec::with_capacity(height);
    let mut highlight_error: Option<SegmentMapError> = None;

    let mut remaining = height;
    while remaining > 0 {
        let line_idx = start + line_data.len();
        let content = line_text_at(buffer, line_idx, total_lines);
        let is_cursor_line = line_idx == buffer.cursor.line;
        let mut next_part = None;
        let wrapped: Vec<_> = if let Some(skip) = buffer.wrap_offset() {
            let mut parts = buffer
                .wrapped_rows(line_idx, &content)
                .skip(if line_idx == start { skip } else { 0 });
            let rows = parts.by_ref().take(remaining).collect();
            next_part = parts.next().map(|row| row.start_char());
            rows
        } else {
            Vec::new()
        };
        remaining -= wrapped.len().max(1);
        let base_style = base_line_style(
            theme,
            content_bg,
            is_cursor_line && wrapped.is_empty(),
            selection_active,
        );
        let diff_status = diff_statuses
            .get(line_idx)
            .copied()
            .unwrap_or(LineDiffStatus::Unchanged);

        let mapped_segments = snapshot.and_then(|snap| {
            map_snapshot_for_line(snap, line_map, line_idx, &content, &mut highlight_error)
        });

        line_data.push(LineData {
            content,
            wrapped,
            next_part,
            base_style,
            is_cursor_line,
            mapped_segments,
            diff_status,
        });
    }

    (line_data, highlight_error)
}

fn line_text_at(buffer: &Buffer, line_idx: usize, total_lines: usize) -> String {
    if line_idx >= total_lines {
        return String::new();
    }
    let mut content = buffer.line_as_string(line_idx);
    let len = content.trim_end_matches(['\r', '\n']).len();
    content.truncate(len);
    content
}

fn base_line_style(
    theme: &Theme,
    content_bg: Color,
    is_cursor_line: bool,
    selection_active: bool,
) -> Style {
    let mut style = Style::default().fg(theme.foreground).bg(content_bg);
    if is_cursor_line && !selection_active {
        style = style.bg(theme.cursor_line_bg);
    }
    style
}

fn map_snapshot_for_line(
    snapshot: &HighlightSnapshot,
    line_map: Option<&[Option<usize>]>,
    line_idx: usize,
    content: &str,
    highlight_error: &mut Option<SegmentMapError>,
) -> Option<Vec<nit_syntax::MappedLineSegment>> {
    let mut snapshot_line = match line_map {
        Some(map) => map.get(line_idx).copied().flatten(),
        None => Some(line_idx),
    };
    let mut current_hash: Option<u64> = None;
    if snapshot_line.is_none() {
        if let Some(hash) = snapshot.line_hashes.get(line_idx) {
            let hash_now = hash_line_bytes(content.as_bytes());
            current_hash = Some(hash_now);
            if *hash == hash_now {
                snapshot_line = Some(line_idx);
            }
        }
    }
    let snapshot_line = snapshot_line?;
    if let Some(hash) = snapshot.line_hashes.get(snapshot_line) {
        let hash_now = current_hash.unwrap_or_else(|| hash_line_bytes(content.as_bytes()));
        if *hash != hash_now {
            return None;
        }
    }
    let segments = snapshot.per_line.get(snapshot_line)?;
    match map_line_segments_to_chars(content, segments) {
        Ok(mapped) => Some(mapped),
        Err(err) => {
            *highlight_error = Some(err);
            None
        }
    }
}

/// Bound the style buffer to the source range covered by the visible rows.
/// Table columns wrap independently, so the last row can end earlier in
/// the source than the first.
struct VisibleStyles {
    first: usize,
    cells: Vec<Style>,
}

impl VisibleStyles {
    fn new(data: &LineData) -> Self {
        let first = data
            .wrapped
            .iter()
            .map(EditorRow::start_char)
            .min()
            .unwrap_or(0);
        let end = data
            .wrapped
            .iter()
            .map(EditorRow::end_char)
            .max()
            .unwrap_or_else(|| data.content.chars().count());
        Self {
            first,
            cells: vec![data.base_style; end - first],
        }
    }

    fn range(&mut self, start: usize, end: usize) -> &mut [Style] {
        let lo = start.saturating_sub(self.first).min(self.cells.len());
        let hi = end.saturating_sub(self.first).min(self.cells.len());
        &mut self.cells[lo..hi.max(lo)]
    }
}

/// Accent only visible note text. Never substitute glyphs for editable
/// characters, so every checkbox, marker and heading remains selectable.
fn style_note(text: &str, styles: &mut VisibleStyles, theme: &Theme) {
    let line = text.trim_start_matches([' ', '\t']);
    let start = text.len() - line.len(); // Only ASCII indentation was skipped.
    let heading = line.trim_start_matches('#');
    let (end, color) =
        if (1..=6).contains(&(line.len() - heading.len())) && heading.starts_with(' ') {
            (usize::MAX, theme.hl.heading)
        } else if line.starts_with("- ") || line.starts_with("* ") || line.starts_with("+ ") {
            match line.get(2..5) {
                Some("[x]" | "[X]") => (start + 5, theme.success),
                Some("[ ]") => (start + 5, theme.diff_modified),
                _ => (start + 1, theme.accent),
            }
        } else {
            return;
        };
    for cell in styles.range(start, end) {
        *cell = cell.fg(color).add_modifier(Modifier::BOLD);
    }
}

#[allow(clippy::too_many_arguments)]
fn render_lines<'a>(
    buffer: &Buffer,
    theme: &Theme,
    content_bg: Color,
    line_data: &'a [LineData],
    start: usize,
    total_lines: usize,
    actual_lines: usize,
    line_num_width: usize,
    content_width: usize,
    tab_width: usize,
    selection: Option<(usize, usize)>,
    search: Option<SearchHighlight<'_>>,
    bracket_pair: Option<BracketRender>,
    scratchpad: bool,
) -> (Vec<Line<'a>>, Option<(usize, usize)>) {
    let mut cursor = None;
    let mut lines: Vec<Line> = Vec::with_capacity(buffer.viewport.height);
    for (row, data) in line_data.iter().enumerate() {
        let line_idx = start + row;
        let mut styles = VisibleStyles::new(data);
        if let Some(mapped) = data.mapped_segments.as_ref() {
            apply_syntax_spans(mapped, &mut styles, theme);
        }
        if scratchpad {
            style_note(&data.content, &mut styles, theme);
        }
        apply_search_highlights(&mut styles, buffer, line_idx, actual_lines, theme, search);
        apply_selection_highlight(
            &mut styles,
            buffer,
            line_idx,
            actual_lines,
            selection,
            theme,
        );
        apply_bracket_pair_highlight(&mut styles, line_idx, bracket_pair, theme);

        let (ln_text, ln_style, sep_style) = gutter_styles(
            theme,
            content_bg,
            data,
            line_idx,
            total_lines,
            line_num_width,
        );
        let (ln_style, sep_style) = if scratchpad && !data.is_cursor_line {
            (ln_style.fg(theme.border), sep_style.fg(theme.border))
        } else {
            (ln_style, sep_style)
        };
        let diff_sep_style = diff_sep_style(sep_style, data.diff_status, theme);
        let diff_indicator = match data.diff_status {
            LineDiffStatus::Added => "+",
            LineDiffStatus::Modified => "~",
            LineDiffStatus::DeletedAbove => "▔",
            LineDiffStatus::Unchanged => "│",
        };

        let gutter = || {
            vec![
                Span::styled(ln_text.clone(), ln_style),
                Span::styled(diff_indicator, diff_sep_style),
            ]
        };
        if data.wrapped.is_empty() {
            if data.is_cursor_line {
                let (column, _) =
                    nit_core::viewport::cursor_cells(&data.content, buffer.cursor.col, tab_width);
                cursor = column
                    .checked_sub(buffer.viewport.offset_col)
                    .map(|x| (x, lines.len()));
            }
            let mut spans = gutter();
            spans.push(Span::styled(" ", diff_sep_style));
            spans.extend(build_spans(
                &data.content,
                &styles.cells,
                buffer.viewport.offset_col,
                content_width,
                tab_width,
                data.base_style,
            ));
            lines.push(Line::from(spans));
            continue;
        }

        for part in &data.wrapped {
            let here = data.is_cursor_line && part.contains(buffer.cursor.col);
            if here {
                let x = part.cell_at(&data.content, tab_width, buffer.cursor.col);
                cursor = Some((x, lines.len()));
            }
            let mut spans = if part.is_continuation() {
                // No repeated numbers or change markers on soft breaks.
                let style = if scratchpad {
                    Style::default().fg(if here { theme.accent } else { theme.border })
                } else {
                    theme.status_idle_style()
                };
                vec![Span::styled(
                    format!(" {:>line_num_width$} │", ""),
                    style.bg(content_bg),
                )]
            } else {
                gutter()
            };
            let active = here && selection.is_none();
            match part {
                EditorRow::Text(text) => {
                    let mut style = data.base_style;
                    if active {
                        style = style.bg(theme.cursor_line_bg);
                        for cell in styles.range(text.start_char(), text.end_char()) {
                            if cell.bg == Some(content_bg) {
                                *cell = cell.bg(theme.cursor_line_bg);
                            }
                        }
                    }
                    if text.padding > 0 {
                        spans.push(Span::styled(" ".repeat(text.padding), style));
                    }
                    spans.extend(glyph_spans(
                        text.glyphs(&data.content, tab_width),
                        &styles.cells,
                        styles.first,
                        0,
                        content_width + 1,
                        style,
                    ));
                }
                EditorRow::Table(row) => {
                    append_table_row(
                        &mut spans,
                        row,
                        data,
                        &styles,
                        content_width + 1,
                        active,
                        theme,
                    );
                }
            }
            lines.push(Line::from(spans));
        }
    }
    (lines, cursor)
}

fn append_table_row(
    spans: &mut Vec<Span<'static>>,
    row: &TableRow,
    data: &LineData,
    styles: &VisibleStyles,
    width: usize,
    active: bool,
    theme: &Theme,
) {
    let mut push = |text: &str, style: Style| {
        if let Some(last) = spans.last_mut().filter(|span| span.style == style) {
            last.content.to_mut().push_str(text);
        } else {
            spans.push(Span::styled(text.to_owned(), style));
        }
    };
    let spaces = " ".repeat(width);
    let mut column = 0;
    for glyph in &row.glyphs {
        if glyph.column >= width {
            break;
        }
        if glyph.width == 0 {
            continue;
        }
        if column < glyph.column {
            push(&spaces[..glyph.column - column], data.base_style);
        }
        // Only actual source glyphs inherit syntax, selection or cursor
        // shading. Adjacent screen cells can be far apart in the source.
        let mut style = if let Some(source) = &glyph.source {
            let mut style = styles.cells[source.start - styles.first];
            if active && style.bg == data.base_style.bg {
                style = style.bg(theme.cursor_line_bg);
            }
            style
        } else {
            data.base_style.fg(theme.border)
        };
        if glyph.kind == TableKind::Header {
            style = style.add_modifier(Modifier::BOLD);
        }
        if style.fg == data.base_style.fg {
            style = match glyph.kind {
                TableKind::Header => style.fg(theme.hl.heading),
                TableKind::Pipe => style.fg(theme.muted),
                TableKind::Divider => style.fg(theme.hl.comment),
                TableKind::Body => style,
            };
        }
        let cells = glyph.width.min(width - glyph.column);
        let text = glyph.text(&data.content);
        if text == "\t" || cells < glyph.width {
            push(&spaces[..cells], style);
        } else {
            push(text, style);
        }
        column = glyph.column + cells;
    }
    if column < width {
        push(&spaces[..width - column], data.base_style);
    }
}

fn apply_search_highlights(
    styles: &mut VisibleStyles,
    buffer: &Buffer,
    line_idx: usize,
    actual_lines: usize,
    theme: &Theme,
    search: Option<SearchHighlight<'_>>,
) {
    let Some(highlight) = search else {
        return;
    };
    if highlight.term.is_empty() || line_idx >= actual_lines {
        return;
    }
    let matches = buffer.search_line_matches_opt(
        line_idx,
        highlight.term,
        highlight.whole_word,
        highlight.case_insensitive,
    );
    let cursor_on_line = highlight.live && line_idx == buffer.cursor.line;
    for (m_start, m_end) in matches {
        let is_current =
            cursor_on_line && buffer.cursor.col >= m_start && buffer.cursor.col < m_end;
        for cell in styles.range(m_start, m_end) {
            let mut style = cell.bg(theme.selection_bg).add_modifier(Modifier::BOLD);
            if is_current {
                // Reverse-video the active match so the operator can see
                // which hit `Enter` will commit when the `/` prompt is open.
                style = style.add_modifier(Modifier::REVERSED);
            }
            *cell = style;
        }
    }
}

/// Per-frame bracket-pair locations in viewport-relative form. Both ends are
/// stored so the painter can flag whichever one is on-screen — either the
/// cursor's bracket (when it carries syntax-driven styling) or its partner
/// (which the syntax pass might color identically to surrounding code).
#[derive(Copy, Clone)]
struct BracketRender {
    cursor_line: usize,
    cursor_col: usize,
    partner_line: usize,
    partner_col: usize,
}

/// Decide whether to compute a bracket-pair highlight this frame and return
/// the buffer coordinates of both ends if so. Skips the scan in Visual mode
/// (selection styling already dominates that case) and when the cursor sits
/// inside a string/comment syntax segment — naive char matching there
/// produces noisy flicker inside `"({"` literals.
fn bracket_pair_for_render(
    buffer: &Buffer,
    line_data: &[LineData],
    mode: Mode,
) -> Option<BracketRender> {
    if mode == Mode::Visual {
        return None;
    }
    let cursor_line = buffer.cursor.line;
    let cursor_col = buffer.cursor.col;
    let cursor_row = cursor_line.checked_sub(buffer.viewport.offset_line)?;
    let cursor_data = line_data.get(cursor_row)?;
    if cursor_in_string_or_comment(cursor_data, cursor_col) {
        return None;
    }
    let pair: BracketMatch = find_matching_bracket(buffer, cursor_line, cursor_col)?;
    let (partner_line, partner_col) = buffer.char_to_point(pair.partner_idx)?;
    Some(BracketRender {
        cursor_line,
        cursor_col,
        partner_line,
        partner_col,
    })
}

fn cursor_in_string_or_comment(line: &LineData, col: usize) -> bool {
    use nit_syntax::HighlightGroup;
    let Some(segments) = line.mapped_segments.as_ref() else {
        return false;
    };
    segments.iter().any(|seg| {
        col >= seg.start
            && col < seg.end
            && matches!(
                seg.group,
                HighlightGroup::String
                    | HighlightGroup::Char
                    | HighlightGroup::Comment
                    | HighlightGroup::DocComment
            )
    })
}

fn apply_bracket_pair_highlight(
    styles: &mut VisibleStyles,
    line_idx: usize,
    pair: Option<BracketRender>,
    theme: &Theme,
) {
    let Some(pair) = pair else {
        return;
    };
    let ends = [
        (pair.cursor_line, pair.cursor_col),
        (pair.partner_line, pair.partner_col),
    ];
    for (target_line, col) in ends {
        if target_line != line_idx {
            continue;
        }
        if let Some(slot) = styles.range(col, col + 1).first_mut() {
            *slot = slot
                .bg(theme.bracket_match)
                .add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
        }
    }
}

fn apply_selection_highlight(
    styles: &mut VisibleStyles,
    buffer: &Buffer,
    line_idx: usize,
    actual_lines: usize,
    selection: Option<(usize, usize)>,
    theme: &Theme,
) {
    if line_idx >= actual_lines {
        return;
    }
    let Some((start, end)) = selection else {
        return;
    };
    let line_start = buffer.line_char_start(line_idx);
    let line_end = buffer.line_char_end(line_idx);
    if end <= line_start || start >= line_end {
        return;
    }
    for cell in styles.range(start.saturating_sub(line_start), end - line_start) {
        *cell = cell.bg(theme.selection_bg);
    }
}

fn gutter_styles(
    theme: &Theme,
    content_bg: Color,
    data: &LineData,
    line_idx: usize,
    total_lines: usize,
    line_num_width: usize,
) -> (String, Style, Style) {
    let gutter_bg = if data.is_cursor_line {
        Style::default().bg(theme.cursor_line_bg)
    } else {
        Style::default().bg(content_bg)
    };
    let ln_style = if data.is_cursor_line {
        Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD)
            .patch(gutter_bg)
    } else {
        theme.status_idle_style().patch(gutter_bg)
    };
    let sep_style = if data.is_cursor_line {
        Style::default().fg(theme.accent).patch(gutter_bg)
    } else {
        theme.status_idle_style().patch(gutter_bg)
    };
    let ln_text = if line_idx < total_lines {
        let ln = format!("{:>width$}", line_idx + 1, width = line_num_width);
        format!(" {ln} ")
    } else {
        let ln_blank = " ".repeat(line_num_width);
        format!(" {ln_blank} ")
    };
    (ln_text, ln_style, sep_style)
}

fn diff_sep_style(sep_style: Style, status: LineDiffStatus, theme: &Theme) -> Style {
    match status {
        LineDiffStatus::Added => sep_style.fg(theme.diff_added),
        LineDiffStatus::Modified => sep_style.fg(theme.diff_modified),
        LineDiffStatus::DeletedAbove => sep_style.fg(theme.diff_deleted),
        LineDiffStatus::Unchanged => sep_style,
    }
}

fn apply_syntax_spans(
    segments: &[nit_syntax::MappedLineSegment],
    styles: &mut VisibleStyles,
    theme: &Theme,
) {
    for seg in segments {
        let style = theme.highlight_style(seg.group);
        for cell in styles.range(seg.start, seg.end) {
            *cell = cell.patch(style);
        }
    }
}

fn build_spans(
    line: &str,
    styles: &[Style],
    offset_col: usize,
    width: usize,
    tab_width: usize,
    base_style: Style,
) -> Vec<Span<'static>> {
    glyph_spans(
        nit_core::viewport::display_glyphs(line, tab_width),
        styles,
        0,
        offset_col,
        width,
        base_style,
    )
}

fn glyph_spans<'a>(
    glyphs: impl Iterator<Item = DisplayGlyph<'a>>,
    styles: &[Style],
    first_char: usize,
    offset_col: usize,
    width: usize,
    base_style: Style,
) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let mut current_style = base_style;
    let mut buffer = String::new();
    let visible_end = offset_col.saturating_add(width);
    for glyph in glyphs {
        if glyph.column >= visible_end {
            break;
        }
        let end = glyph.column + glyph.width;
        if end <= offset_col || glyph.width == 0 {
            continue;
        }
        let style = styles[glyph.char_index - first_char];
        if style != current_style {
            if !buffer.is_empty() {
                spans.push(Span::styled(std::mem::take(&mut buffer), current_style));
            }
            current_style = style;
        }
        if glyph.text == "\t" || glyph.column < offset_col || end > visible_end {
            // A clipped wide glyph can't be drawn in half a cell. Reserve
            // its visible part so subsequent text still aligns with clicks.
            let cells = end.min(visible_end) - glyph.column.max(offset_col);
            buffer.extend(std::iter::repeat_n(' ', cells));
        } else {
            buffer.push_str(glyph.text);
        }
    }
    if !buffer.is_empty() {
        spans.push(Span::styled(buffer, current_style));
    }
    spans.push(Span::styled(" ".repeat(width.max(1)), base_style));
    spans
}

fn log_rate_limited(lock: &'static OnceLock<Mutex<Instant>>, interval: Duration, f: impl FnOnce()) {
    let now = Instant::now();
    let guard = lock.get_or_init(|| Mutex::new(now - interval));
    let mut last = guard.lock().unwrap();
    if now.duration_since(*last) >= interval {
        *last = now;
        f();
    }
}

static HIGHLIGHT_INVALID_SPAN_LOG: OnceLock<Mutex<Instant>> = OnceLock::new();

#[cfg(test)]
#[path = "tests/editor_view.rs"]
mod tests;
