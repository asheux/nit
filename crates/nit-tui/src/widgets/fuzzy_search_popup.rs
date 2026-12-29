use nit_core::{AppState, SearchMode, SearchResultFile, SearchResultMatch};
use ratatui::{
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Paragraph},
    Frame,
};
use unicode_segmentation::UnicodeSegmentation;

use crate::fuzzy_preview_runner::PreviewModel;
use crate::theme::Theme;

const MIN_WIDTH: u16 = 68;
const MIN_HEIGHT: u16 = 22;
const POPUP_WIDTH_PCT: u16 = 80;
const POPUP_HEIGHT_PCT: u16 = 76;
const PREVIEW_ANCHOR_DIVISOR: usize = 3;

pub fn preferred_size(screen: Rect) -> (u16, u16) {
    let width = (screen.width.saturating_mul(POPUP_WIDTH_PCT) / 100).max(MIN_WIDTH);
    let height = (screen.height.saturating_mul(POPUP_HEIGHT_PCT) / 100).max(MIN_HEIGHT);
    (width.min(screen.width), height.min(screen.height))
}

// `preview_scroll_delta` is clamped in place so reverse scrolling at edges
// doesn't accumulate phantom overshoot.
pub fn render(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    theme: &Theme,
    preview: Option<&PreviewModel>,
    preview_scroll_delta: &mut i32,
) {
    frame.render_widget(Clear, area);
    let block = popup_block(theme, " NIT FUZZY SEARCH ");
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(1),
        ])
        .split(inner);
    render_query_line(frame, layout[0], state, theme);
    render_status_line(frame, layout[1], state, theme);
    render_body(
        frame,
        layout[2],
        state,
        theme,
        preview,
        preview_scroll_delta,
    );
    render_footer(frame, layout[3], theme);
}

fn popup_block(theme: &Theme, title: &str) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .title(Span::styled(
            title.to_string(),
            Style::default()
                .fg(theme.title_focused)
                .add_modifier(Modifier::BOLD),
        ))
        .border_style(Style::default().fg(theme.border_focused))
        .style(Style::default().bg(theme.background))
}

/// Top row: mode label + `>` + the query input. Dedicated to the query
/// alone so long pasted paths can't collide with the status text — vim
/// and fzf both keep the query on its own line for the same reason.
fn render_query_line(frame: &mut Frame, area: Rect, state: &AppState, theme: &Theme) {
    let mode_label = match state.fuzzy_search.mode {
        SearchMode::Files => "[FILES]",
        SearchMode::Content => "[CONTENT]",
    };
    let line = Line::from(vec![
        Span::styled(
            mode_label.to_string(),
            Style::default()
                .fg(theme.title)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("  > ", dim_style(theme)),
        Span::styled(
            state.fuzzy_search.query.clone(),
            Style::default().fg(theme.foreground),
        ),
    ]);
    frame.render_widget(
        Paragraph::new(vec![line]).style(Style::default().bg(theme.background)),
        area,
    );
}

/// Second row: result count / search timing / `hidden:` / `ignored:`
/// flags. Lives below the query so paste-induced query length never
/// pushes the status off-screen or causes mid-line truncation.
fn render_status_line(frame: &mut Frame, area: Rect, state: &AppState, theme: &Theme) {
    let status_style = if state.fuzzy_search.indexing || state.fuzzy_search.searching {
        Style::default()
            .fg(theme.warning)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(theme.foreground)
    };
    let results = match state.fuzzy_search.mode {
        SearchMode::Files => state.fuzzy_search.file_results.len(),
        SearchMode::Content => state.fuzzy_search.match_results.len(),
    };
    let status = if state.fuzzy_search.status_msg.is_empty() {
        format!("{results} results")
    } else {
        state.fuzzy_search.status_msg.clone()
    };
    let hidden = on_off(state.fuzzy_search.show_hidden);
    let ignored = on_off(state.fuzzy_search.show_ignored);
    let line = Line::from(vec![Span::styled(
        format!("{status}  hidden:{hidden} ignored:{ignored}"),
        status_style,
    )]);
    frame.render_widget(
        Paragraph::new(vec![line]).style(Style::default().bg(theme.background)),
        area,
    );
}

fn render_body(
    frame: &mut Frame,
    area: Rect,
    state: &AppState,
    theme: &Theme,
    preview: Option<&PreviewModel>,
    preview_scroll_delta: &mut i32,
) {
    let halves = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
        .split(area);
    render_results(frame, halves[0], state, theme);
    render_preview(frame, halves[1], theme, preview, preview_scroll_delta);
}

fn render_footer(frame: &mut Frame, area: Rect, theme: &Theme) {
    let hint =
        "Enter open  Esc close  Tab mode  ↑↓ list  Ctrl+J/K list  Ctrl+↑/↓ preview  F2 hidden  F3 ignored  F5 refresh";
    let line = Line::from(Span::styled(hint, dim_style(theme)));
    frame.render_widget(
        Paragraph::new(vec![line]).style(Style::default().bg(theme.background)),
        area,
    );
}

fn render_results(frame: &mut Frame, area: Rect, state: &AppState, theme: &Theme) {
    let block = Block::default()
        .borders(Borders::ALL)
        .title(Span::styled(
            " RESULTS ",
            Style::default()
                .fg(theme.title)
                .add_modifier(Modifier::BOLD),
        ))
        .border_style(Style::default().fg(theme.border))
        .style(Style::default().bg(theme.background));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let height = inner.height as usize;
    if height == 0 {
        return;
    }

    let lines = match state.fuzzy_search.mode {
        SearchMode::Files => results_lines(
            &state.fuzzy_search.file_results,
            state.fuzzy_search.scroll_offset,
            state.fuzzy_search.selected,
            height,
            theme,
            render_file_row,
        ),
        SearchMode::Content => results_lines(
            &state.fuzzy_search.match_results,
            state.fuzzy_search.scroll_offset,
            state.fuzzy_search.selected,
            height,
            theme,
            render_match_row,
        ),
    };
    let paragraph = Paragraph::new(lines)
        .style(Style::default().bg(theme.background))
        .scroll((0, 0));
    frame.render_widget(paragraph, inner);
}

fn results_lines<T>(
    rows: &[T],
    scroll: usize,
    selected: usize,
    height: usize,
    theme: &Theme,
    render_row: fn(&T, bool, &Theme) -> Line<'static>,
) -> Vec<Line<'static>> {
    if rows.is_empty() {
        return vec![Line::from(Span::styled("No matches.", dim_style(theme)))];
    }
    let (scroll, selected) = scroll_state(rows.len(), scroll, selected, height);
    let end = (scroll + height).min(rows.len());
    rows.iter()
        .enumerate()
        .take(end)
        .skip(scroll)
        .map(|(idx, item)| render_row(item, idx == selected, theme))
        .collect()
}

fn render_preview(
    frame: &mut Frame,
    area: Rect,
    theme: &Theme,
    preview: Option<&PreviewModel>,
    preview_scroll_delta: &mut i32,
) {
    let truncated = preview.map(|p| p.truncated).unwrap_or(false);
    let title = if truncated {
        " PREVIEW [truncated] ".to_string()
    } else {
        " PREVIEW ".to_string()
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .title(Span::styled(
            title,
            Style::default()
                .fg(theme.title)
                .add_modifier(Modifier::BOLD),
        ))
        .border_style(Style::default().fg(theme.border))
        .style(Style::default().bg(theme.background));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let Some(model) = preview else {
        let paragraph = Paragraph::new(vec![Line::from(Span::styled(
            "Loading preview...",
            dim_style(theme),
        ))])
        .style(Style::default().bg(theme.background));
        frame.render_widget(paragraph, inner);
        return;
    };

    let height = inner.height as usize;
    let max_scroll = model.lines.len().saturating_sub(height.max(1));
    let desired = model
        .anchor_line
        .saturating_sub(height / PREVIEW_ANCHOR_DIVISOR);
    let base = desired.min(max_scroll) as i32;
    let scroll = (base + *preview_scroll_delta).clamp(0, max_scroll as i32);
    // Snap back to the clamped offset so edge scrolls don't accumulate overshoot:
    // without this, reverse scrolling first has to work off the overshoot.
    *preview_scroll_delta = scroll - base;

    let paragraph = Paragraph::new(model.lines.clone())
        .style(Style::default().bg(theme.background))
        .scroll((scroll as u16, 0));
    frame.render_widget(paragraph, inner);
}

fn render_file_row(item: &SearchResultFile, selected: bool, theme: &Theme) -> Line<'static> {
    let row_style = row_style(theme, selected);
    let hi_bg = highlight_bg(theme, selected);
    let match_style = Style::default()
        .fg(theme.accent)
        .bg(hi_bg)
        .add_modifier(Modifier::BOLD);

    let mut spans: Vec<Span<'static>> = vec![Span::styled(prefix(selected).to_string(), row_style)];
    if item.matched_indices.is_empty() {
        spans.push(Span::styled(item.rel_path.clone(), row_style));
        return Line::from(spans);
    }

    let mut highlight = item.matched_indices.clone();
    highlight.sort_unstable();
    let mut hi_pos = 0usize;
    let mut cur_style = row_style;
    let mut buf = String::new();
    // Ratatui renders spans separately. Keep a base and its combining marks together.
    for (pos, grapheme) in item.rel_path.grapheme_indices(true) {
        let start = hi_pos;
        while highlight
            .get(hi_pos)
            .is_some_and(|&idx| idx < pos + grapheme.len())
        {
            hi_pos += 1;
        }
        let next_style = if hi_pos != start {
            match_style
        } else {
            row_style
        };
        if next_style != cur_style {
            if !buf.is_empty() {
                spans.push(Span::styled(std::mem::take(&mut buf), cur_style));
            }
            cur_style = next_style;
        }
        buf.push_str(grapheme);
    }
    if !buf.is_empty() {
        spans.push(Span::styled(buf, cur_style));
    }
    Line::from(spans)
}

fn render_match_row(item: &SearchResultMatch, selected: bool, theme: &Theme) -> Line<'static> {
    let row_style = row_style(theme, selected);
    let hi_bg = highlight_bg(theme, selected);
    let dim = Style::default().fg(theme.muted).bg(hi_bg);
    let match_style = Style::default()
        .fg(theme.accent)
        .bg(hi_bg)
        .add_modifier(Modifier::BOLD | Modifier::UNDERLINED);

    let rel_path = &item.rel_path;
    let line = item.line;
    let col = item.col;
    let mut spans: Vec<Span<'static>> = vec![
        Span::styled(prefix(selected).to_string(), row_style),
        Span::styled(format!("{rel_path}:{line}:{col}  "), dim),
    ];

    let snippet_len = item.snippet.chars().count();
    let start = item.match_start.min(snippet_len);
    let end = (item.match_start + item.match_len).min(snippet_len);
    spans.extend(split_snippet_spans(
        &item.snippet,
        start,
        end,
        row_style,
        match_style,
    ));
    Line::from(spans)
}

fn row_style(theme: &Theme, selected: bool) -> Style {
    let base = Style::default().fg(theme.foreground).bg(theme.background);
    if selected {
        base.bg(theme.selection_bg).add_modifier(Modifier::BOLD)
    } else {
        base
    }
}

fn highlight_bg(theme: &Theme, selected: bool) -> Color {
    if selected {
        theme.selection_bg
    } else {
        theme.background
    }
}

fn dim_style(theme: &Theme) -> Style {
    Style::default().fg(theme.muted)
}

fn prefix(selected: bool) -> &'static str {
    if selected {
        "› "
    } else {
        "  "
    }
}

fn on_off(flag: bool) -> &'static str {
    if flag {
        "ON"
    } else {
        "OFF"
    }
}

fn split_snippet_spans(
    text: &str,
    start: usize,
    end: usize,
    base: Style,
    highlight: Style,
) -> Vec<Span<'static>> {
    if start >= end {
        return vec![Span::styled(text.to_string(), base)];
    }
    let before = slice_by_char(text, 0, start);
    let mid = slice_by_char(text, start, end);
    let after = slice_by_char(text, end, text.chars().count());
    let mut spans = Vec::new();
    if !before.is_empty() {
        spans.push(Span::styled(before, base));
    }
    if !mid.is_empty() {
        spans.push(Span::styled(mid, highlight));
    }
    if !after.is_empty() {
        spans.push(Span::styled(after, base));
    }
    spans
}

fn slice_by_char(input: &str, start: usize, end: usize) -> String {
    if start >= end {
        return String::new();
    }
    let mut start_byte = None;
    let mut end_byte = None;
    for (count, (idx, _)) in input.char_indices().enumerate() {
        if count == start {
            start_byte = Some(idx);
        }
        if count == end {
            end_byte = Some(idx);
            break;
        }
    }
    let start_byte = start_byte.unwrap_or(input.len());
    let end_byte = end_byte.unwrap_or(input.len());
    input[start_byte..end_byte].to_string()
}

fn scroll_state(len: usize, scroll: usize, selected: usize, height: usize) -> (usize, usize) {
    if len == 0 || height == 0 {
        return (0, 0);
    }
    let selected = selected.min(len - 1);
    let mut scroll = scroll.min(len.saturating_sub(1));
    if selected < scroll {
        scroll = selected;
    } else if selected >= scroll + height {
        scroll = selected.saturating_sub(height - 1);
    }
    let max_scroll = len.saturating_sub(height);
    scroll = scroll.min(max_scroll);
    (scroll, selected)
}

#[cfg(test)]
#[path = "../tests/fuzzy_search_popup.rs"]
mod tests;
