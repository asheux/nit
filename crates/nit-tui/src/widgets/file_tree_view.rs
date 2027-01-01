use nit_core::state::file_tree::FileTreePromptKind;
use nit_core::{AppState, FileTreeKind, FileTreeRow, SearchResultFile};
use ratatui::{
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph},
    Frame,
};
use std::path::Path;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::theme::Theme;

const TREE_TITLE: &str = "NITTREE";

fn inner(area: Rect) -> Rect {
    Block::default().borders(Borders::ALL).inner(area)
}

/// Keep list painting, scrolling and mouse hit testing on the same rows.
pub(crate) fn rows_area(area: Rect, state: &AppState) -> Rect {
    let mut rows = inner(area);
    if state.file_tree.prompt.is_some() {
        rows.height = rows.height.saturating_sub(1);
    }
    rows
}

pub(crate) fn search_rows(area: Rect) -> Rect {
    let mut rows = inner(area);
    if rows.height > 0 {
        rows.height -= 1;
        rows.y += 1;
    }
    rows
}

pub fn render(f: &mut Frame, area: Rect, state: &AppState, theme: &Theme) {
    let tree = &state.file_tree;
    let search = &state.fuzzy_search;
    let finding = search.open && search.in_tree;
    let focused = state.tree_focused();
    let bounds = inner(area);
    let title = if focused {
        theme.title_focused
    } else {
        theme.title
    };
    let border = if focused {
        theme.border_focused
    } else {
        theme.border
    };
    let width = bounds.width as usize;
    let mut heading = vec![Span::styled(
        if width > TREE_TITLE.len() {
            " NITTREE"
        } else {
            TREE_TITLE
        },
        Style::default().fg(title).add_modifier(Modifier::BOLD),
    )];
    let room = width.saturating_sub(TREE_TITLE.len() + 4);
    if room >= 4 {
        let label = if finding {
            if search.indexing {
                "Indexing…".into()
            } else if search.searching {
                "Searching…".into()
            } else {
                match search.file_results.len() {
                    1 => "1 file".into(),
                    n => format!("{n} files"),
                }
            }
        } else {
            tree.root
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        };
        let mut summary = tail(&label, room);
        if !finding {
            for (on, tag) in [
                (tree.show_hidden, " · hidden"),
                (tree.show_ignored, " · ignored"),
            ] {
                if on && summary.width() + tag.width() <= room {
                    summary.push_str(tag);
                }
            }
        }
        heading.push(Span::styled(
            format!("  {summary} "),
            Style::default().fg(theme.muted),
        ));
    }
    if heading.len() == 1 && width >= TREE_TITLE.len() + 2 {
        heading.push(Span::raw(" "));
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .style(Style::default().bg(theme.background))
        .border_style(Style::default().fg(border))
        .title(Line::from(heading))
        .title_bottom(Line::styled(
            controls(state, finding, width),
            theme.status_idle_style(),
        ));
    f.render_widget(block, area);
    if bounds.is_empty() {
        return;
    }

    if finding {
        render_input(f, bounds, "/", &search.query, theme);
        let rows = search_rows(area);
        if search.file_results.is_empty() && !rows.is_empty() {
            let message = if search.status_msg.contains("error:") {
                &search.status_msg
            } else if search.indexing || search.searching {
                "Searching…"
            } else {
                "No matching files"
            };
            f.render_widget(
                Paragraph::new(format!("  {message}")).style(theme.status_idle_style()),
                rows,
            );
        }
        for (y, item) in search
            .file_results
            .iter()
            .skip(search.scroll_offset)
            .take(rows.height as usize)
            .enumerate()
        {
            let selected = y + search.scroll_offset == search.selected;
            let spans = search_path(item, width.saturating_sub(2), theme);
            render_row(f, rows, y, spans, selected, focused, theme);
        }
        let max = search
            .file_results
            .len()
            .saturating_sub(rows.height as usize);
        super::scroll_indicator::draw_border(f, rows, search.scroll_offset, max, theme);
        return;
    }

    let rows = rows_area(area, state);
    if tree.rows.is_empty() && !rows.is_empty() {
        f.render_widget(
            Paragraph::new(if tree.loading_dirs.contains(&tree.root) {
                "  Loading…"
            } else {
                match (tree.has_hidden, tree.has_ignored) {
                    (true, true) => "  No visible files  ·  . hidden  i ignored",
                    (true, false) => "  . Show hidden files",
                    (false, true) => "  i Show ignored files",
                    (false, false) => "  Empty folder",
                }
            })
            .style(theme.status_idle_style()),
            rows,
        );
    }
    for (y, row) in tree
        .rows
        .iter()
        .skip(tree.scroll_offset)
        .take(rows.height as usize)
        .enumerate()
    {
        let index = y + tree.scroll_offset;
        let spans = tree_row(row, index, width.saturating_sub(2), state, theme);
        render_row(f, rows, y, spans, index == tree.selected, focused, theme);
    }
    let max = tree.rows.len().saturating_sub(rows.height as usize);
    super::scroll_indicator::draw_border(f, rows, tree.scroll_offset, max, theme);
    if let Some(prompt) = &tree.prompt {
        let label = match prompt.kind {
            FileTreePromptKind::Rename => "Rename",
            FileTreePromptKind::NewFile => "New file",
            FileTreePromptKind::NewDir => "New dir",
        };
        render_input(
            f,
            Rect::new(bounds.x, rows.bottom(), bounds.width, 1),
            label,
            &prompt.input,
            theme,
        );
    }
}

fn controls(state: &AppState, finding: bool, width: usize) -> String {
    let hints: &[&str] = if finding {
        &["↵ Open", "Esc Back", "↑↓ Move"]
    } else if state.file_tree.prompt.is_some() {
        &["↵ Save", "Esc Cancel"]
    } else {
        &[
            "/ Find",
            "↵ Open",
            "n New",
            "r Rename",
            "N New dir",
            "F1 Help",
        ]
    };
    let mut text = String::new();
    for hint in hints {
        let separator = if text.is_empty() { " " } else { "  " };
        if text.width() + separator.len() + hint.width() + 1 > width {
            break;
        }
        text.push_str(separator);
        text.push_str(hint);
    }
    if !text.is_empty() {
        text.push(' ');
    }
    text
}

fn render_input(f: &mut Frame, area: Rect, label: &str, value: &str, theme: &Theme) {
    let active = Style::default()
        .fg(theme.accent)
        .add_modifier(Modifier::BOLD);
    let width = area.width as usize;
    let prefix = if width >= label.width() + 4 {
        format!(" {label} ")
    } else {
        String::new()
    };
    let room = width.saturating_sub(prefix.width() + 1);
    let line = Line::from(vec![
        Span::styled(prefix, active),
        Span::styled(tail(value, room), Style::default().fg(theme.foreground)),
        Span::styled("▏", active),
    ]);
    f.render_widget(
        Paragraph::new(line).style(Style::default().bg(theme.cursor_line_bg)),
        Rect::new(area.x, area.y, area.width, 1),
    );
}

fn render_row(
    f: &mut Frame,
    area: Rect,
    y: usize,
    mut spans: Vec<Span<'_>>,
    selected: bool,
    focused: bool,
    theme: &Theme,
) {
    let style = if selected && focused {
        Style::default()
            .bg(theme.selection_bg)
            .add_modifier(Modifier::BOLD)
    } else if selected {
        Style::default().bg(theme.cursor_line_bg)
    } else {
        Style::default().bg(theme.background)
    };
    let marker = if selected && focused { "▸ " } else { "  " };
    spans.insert(0, Span::styled(marker, Style::default().fg(theme.accent)));
    f.render_widget(
        Paragraph::new(Line::from(spans)).style(style),
        Rect::new(area.x, area.y + y as u16, area.width, 1),
    );
}

// Leave enough columns for the filename even when a deep folder is expanded.
fn tree_row(
    row: &FileTreeRow,
    index: usize,
    width: usize,
    state: &AppState,
    theme: &Theme,
) -> Vec<Span<'static>> {
    let tree = &state.file_tree;
    let mut spans = Vec::new();
    let depth = row.depth.min(width.saturating_sub(10) / 2);
    if depth > 0 {
        let last = tree
            .rows
            .get(index + 1)
            .is_none_or(|next| next.depth < row.depth);
        let mut guide = "│ ".repeat(depth - 1);
        guide.push_str(if last { "└ " } else { "│ " });
        spans.push(Span::styled(guide, Style::default().fg(theme.border)));
    }
    let mut style = Style::default().fg(theme.foreground);
    let (icon, color) = match row.kind {
        FileTreeKind::Root => {
            spans.push(Span::styled(
                short_name(&row.text, width),
                Style::default().fg(theme.title),
            ));
            return spans;
        }
        FileTreeKind::Loading => {
            let text = if tree.loading_dirs.contains(&row.path) {
                "Loading…"
            } else {
                "Empty folder"
            };
            spans.push(Span::styled(format!("  {text}"), theme.status_idle_style()));
            return spans;
        }
        FileTreeKind::Dir => {
            style = style.fg(theme.title);
            // A selected top-level folder already has a disclosure marker.
            let arrow = if tree.loading_dirs.contains(&row.path) {
                "… "
            } else if tree.expanded_dirs.contains(&row.path) {
                "▾ "
            } else if row.depth == 0 && index == tree.selected && state.tree_focused() {
                "  "
            } else {
                "› "
            };
            (arrow, theme.muted)
        }
        FileTreeKind::File => file_mark(&row.path, state, theme),
    };
    spans.push(Span::styled(icon, Style::default().fg(color)));
    let name = row.path.file_name().unwrap_or_default().to_string_lossy();
    spans.push(Span::styled(
        short_name(&name, width.saturating_sub(depth * 2 + 2)),
        style,
    ));
    spans
}

/// Only inspect the buffers and the last bounded Git snapshot while painting.
fn file_mark(path: &Path, state: &AppState, theme: &Theme) -> (&'static str, Color) {
    if state
        .buffers
        .iter()
        .any(|b| b.is_dirty() && b.path().is_some_and(|p| p == path))
    {
        return ("● ", theme.warning);
    }
    let review = &state.change_review;
    if let Some(file) = path
        .strip_prefix(&review.root)
        .ok()
        .and_then(|rel| review.files.iter().find(|file| file.path == rel))
    {
        if file.conflicted() {
            return ("! ", theme.error);
        }
        return match (file.index, file.worktree) {
            ('?', _) => ("? ", theme.diff_added),
            ('A', _) => ("A ", theme.diff_added),
            _ => ("M ", theme.diff_modified),
        };
    }
    if state.editor_buffer().path().is_some_and(|p| p == path) {
        ("• ", theme.accent)
    } else {
        ("  ", theme.muted)
    }
}

fn search_path<'a>(item: &'a SearchResultFile, width: usize, theme: &Theme) -> Vec<Span<'a>> {
    let text = &item.rel_path;
    let start = tail_start(text, width);
    let file = text.rfind(['/', '\\']).map_or(0, |i| i + 1);
    let muted = Style::default().fg(theme.muted);
    let mut spans = Vec::new();
    if start > 0 {
        spans.push(Span::styled("…", muted));
    }
    // The matcher returns byte offsets in the original, unshortened path.
    let mut from = start;
    let mut style = muted;
    for (relative, _) in text[start..].char_indices() {
        let index = start + relative;
        let next = if item.matched_indices.binary_search(&index).is_ok() {
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD)
        } else if index >= file {
            Style::default().fg(theme.foreground)
        } else {
            muted
        };
        if next != style {
            if from < index {
                spans.push(Span::styled(&text[from..index], style));
            }
            style = next;
            from = index;
        }
    }
    spans.push(Span::styled(&text[from..], style));
    spans
}

// Keep both the distinguishing prefix and the extension of long filenames.
fn short_name(name: &str, width: usize) -> String {
    if name.width() <= width || width < 5 {
        return tail(name, width);
    }
    let mut columns = 0;
    for (index, ch) in name.char_indices() {
        let next = columns + ch.width().unwrap_or(0);
        if next > width / 2 {
            return format!(
                "{}{}",
                &name[..index],
                tail(&name[index..], width - columns)
            );
        }
        columns = next;
    }
    name.to_owned()
}

fn tail_start(text: &str, width: usize) -> usize {
    if text.width() <= width {
        return 0;
    }
    let mut room = width.saturating_sub(1);
    for (i, ch) in text.char_indices().rev() {
        let Some(left) = room.checked_sub(ch.width().unwrap_or(0)) else {
            return i + ch.len_utf8();
        };
        room = left;
    }
    0
}

fn tail(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let start = tail_start(text, width);
    if start == 0 {
        text.to_owned()
    } else {
        format!("…{}", &text[start..])
    }
}

#[cfg(test)]
#[path = "../tests/file_tree_view.rs"]
mod tests;
