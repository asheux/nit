use nit_core::state::file_tree::FileTreePromptKind;
use nit_core::{AppState, FileTreeKind, FileTreeRow, SearchResultFile};
use ratatui::{
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph},
    Frame,
};
use std::{
    borrow::Cow,
    collections::HashSet,
    path::{Path, PathBuf},
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

mod icons;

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
        let mut summary = tail(&display_name(&label), room);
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

    let markers = Markers::new(state);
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
            Row::new(f, rows, y, selected, focused, theme).search(item, &markers);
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
        Row::new(f, rows, y, index == tree.selected, focused, theme)
            .tree(state, row, index, &markers);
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
        Span::styled(
            tail(&display_name(value), room),
            Style::default().fg(theme.foreground),
        ),
        Span::styled("▏", active),
    ]);
    f.render_widget(
        Paragraph::new(line).style(Style::default().bg(theme.cursor_line_bg)),
        Rect::new(area.x, area.y, area.width, 1),
    );
}

/// One bounded lookup per visible file. The Git worker indexes the current
/// snapshot. Unsaved buffers can change between snapshots, so read them once
/// per frame. A clean editor allocates no dirty-path set.
struct Markers<'a> {
    review: &'a nit_core::state::ChangeReview,
    dirty: HashSet<&'a Path>,
    active: Option<&'a Path>,
}

impl<'a> Markers<'a> {
    fn new(state: &'a AppState) -> Self {
        Self {
            review: &state.change_review,
            dirty: state
                .buffers
                .iter()
                .filter(|b| b.is_dirty())
                .filter_map(|b| b.path().map(PathBuf::as_path))
                .collect(),
            active: state.editor_buffer().path().map(PathBuf::as_path),
        }
    }

    fn mark(&self, path: &Path, theme: &Theme) -> Option<(&'static str, Color)> {
        if self.dirty.contains(path) {
            return Some(("●", theme.warning));
        }
        if let Some(file) = path
            .strip_prefix(&self.review.root)
            .ok()
            .and_then(|rel| self.review.changed_file(rel))
        {
            if file.conflicted() {
                return Some(("!", theme.error));
            }
            return Some(match (file.index, file.worktree) {
                ('?', _) => ("?", theme.diff_added),
                ('A', _) => ("A", theme.diff_added),
                ('D', _) | (_, 'D') => ("D", theme.diff_deleted),
                ('R', _) | (_, 'R') => ("R", theme.diff_modified),
                _ => ("M", theme.diff_modified),
            });
        }
        (self.active == Some(path)).then_some(("•", theme.accent))
    }
}

/// Draw straight into the visible cells. Reserve the rightmost status column
/// before fitting the filename, independently of the icon on the left.
struct Row<'a> {
    buffer: &'a mut ratatui::buffer::Buffer,
    area: Rect,
    theme: &'a Theme,
}

impl<'a> Row<'a> {
    fn new(
        frame: &'a mut Frame,
        rows: Rect,
        y: usize,
        selected: bool,
        focused: bool,
        theme: &'a Theme,
    ) -> Self {
        let area = Rect::new(rows.x, rows.y + y as u16, rows.width, 1);
        let buffer = frame.buffer_mut();
        if selected {
            let style = if focused {
                Style::default()
                    .bg(theme.selection_bg)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().bg(theme.cursor_line_bg)
            };
            buffer.set_style(area, style);
        }
        let mut row = Self {
            buffer,
            area,
            theme,
        };
        if rows.width >= 6 {
            row.prefix(if selected && focused { "▸" } else { "" }, theme.accent, 2);
        }
        row
    }

    fn prefix(&mut self, text: &str, color: Color, width: u16) {
        let cells = self.area.width.min(width);
        if !text.is_empty() {
            self.buffer.set_stringn(
                self.area.x,
                self.area.y,
                text,
                cells as usize,
                Style::default().fg(color),
            );
        }
        self.area.x += cells;
        self.area.width -= cells;
    }

    fn status(&mut self, mark: Option<(&str, Color)>) {
        if let Some((mark, color)) = mark {
            if self.area.width >= 10 {
                self.area.width -= 2;
                self.buffer.set_stringn(
                    self.area.right() + 1,
                    self.area.y,
                    mark,
                    1,
                    Style::default().fg(color),
                );
            }
        }
    }

    fn icon(&mut self, icon: icons::Icon) {
        if self.area.width >= 7 {
            self.prefix(icon.glyph, icon.color, 3);
        }
    }

    fn search(&mut self, item: &SearchResultFile, markers: &Markers) {
        self.status(markers.mark(&item.abs_path, self.theme));
        let name = item.rel_path.rsplit('/').next().unwrap_or_default();
        self.icon(icons::file(name, *icons::NERD, self.theme));
        let text = display_name(&item.rel_path);
        let spans = search_path(
            &text,
            &item.matched_indices,
            self.area.width as usize,
            self.theme,
        );
        self.buffer.set_line(
            self.area.x,
            self.area.y,
            &Line::from(spans),
            self.area.width,
        );
    }

    fn tree(&mut self, state: &AppState, row: &FileTreeRow, index: usize, markers: &Markers) {
        let tree = &state.file_tree;
        let theme = self.theme;
        // Derive indentation from the same width for all siblings before
        // reserving status cells, so opening a file never shifts its name.
        // Drop the oldest guides first. Even very deep paths retain the
        // distinguishing start of the name and its extension.
        let depth = row
            .depth
            .min(self.area.width.saturating_sub(11) as usize / 2);
        if row.kind == FileTreeKind::File {
            self.status(markers.mark(&row.path, theme));
        }
        let last = tree
            .rows
            .get(index + 1)
            .is_none_or(|next| next.depth < row.depth);
        for level in 0..depth {
            self.prefix(
                if last && level + 1 == depth {
                    "└"
                } else {
                    "│"
                },
                theme.border,
                2,
            );
        }
        let name = row.path.file_name().unwrap_or_default().to_string_lossy();
        let (label, color) = match row.kind {
            FileTreeKind::Root => (row.text.as_str(), theme.title),
            FileTreeKind::Loading => {
                let label = if tree.loading_dirs.contains(&row.path) {
                    "Loading…"
                } else {
                    "Empty folder"
                };
                (label, theme.muted)
            }
            FileTreeKind::Dir => {
                let open = tree.expanded_dirs.contains(&row.path);
                let loading = tree.loading_dirs.contains(&row.path);
                let mut icon = icons::directory(open, loading, *icons::NERD, theme);
                if !open
                    && !loading
                    && !*icons::NERD
                    && index == tree.selected
                    && state.tree_focused()
                    && depth == 0
                {
                    // The selection marker already points into this folder.
                    icon.glyph = "";
                }
                self.icon(icon);
                (&*name, if open { theme.foreground } else { theme.title })
            }
            FileTreeKind::File => {
                self.icon(icons::file(&name, *icons::NERD, theme));
                (&*name, theme.foreground)
            }
        };
        let width = self.area.width as usize;
        self.buffer.set_stringn(
            self.area.x,
            self.area.y,
            short_name(&display_name(label), width),
            width,
            Style::default().fg(color),
        );
    }
}

// File names may contain tabs, newlines or terminal controls. Substitute
// only in the view. Preserve UTF-8 byte offsets for fuzzy search matches.
fn display_name(text: &str) -> Cow<'_, str> {
    if !text.chars().any(char::is_control) {
        return Cow::Borrowed(text);
    }
    Cow::Owned(
        text.chars()
            .map(|ch| match ch {
                '\x00'..='\x1f' | '\x7f' => '?',
                '\u{80}'..='\u{9f}' => '·',
                _ => ch,
            })
            .collect(),
    )
}

fn search_path<'a>(text: &'a str, matches: &[usize], width: usize, theme: &Theme) -> Vec<Span<'a>> {
    let start = tail_start(text, width);
    let file = text.rfind('/').map_or(0, |i| i + 1);
    let muted = Style::default().fg(theme.muted);
    let mut spans = Vec::new();
    if start > 0 {
        spans.push(Span::styled("…", muted));
    }
    // The matcher returns byte offsets in the original, unshortened path.
    let mut hit = matches.partition_point(|&offset| offset < start);
    let mut from = start;
    let mut style = muted;
    for (relative, grapheme) in text[start..].grapheme_indices(true) {
        let index = start + relative;
        let before = hit;
        while matches
            .get(hit)
            .is_some_and(|&offset| offset < index + grapheme.len())
        {
            hit += 1;
        }
        let next = if hit != before {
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
fn short_name(name: &str, width: usize) -> Cow<'_, str> {
    if name.len() <= width || name.width() <= width {
        return Cow::Borrowed(name);
    }
    if width < 5 {
        return Cow::Owned(tail(name, width));
    }
    let mut columns = 0;
    for (index, ch) in name.grapheme_indices(true) {
        let next = columns + ch.width();
        if next > width / 2 {
            return Cow::Owned(format!(
                "{}{}",
                &name[..index],
                tail(&name[index..], width - columns)
            ));
        }
        columns = next;
    }
    Cow::Borrowed(name)
}

fn tail_start(text: &str, width: usize) -> usize {
    if text.width() <= width {
        return 0;
    }
    let mut room = width.saturating_sub(1);
    for (i, ch) in text.grapheme_indices(true).rev() {
        let Some(left) = room.checked_sub(ch.width()) else {
            return i + ch.len();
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
