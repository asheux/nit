//! Keybinding reference popup (F1 / ?). The section list, key labels, and
//! descriptions are load-bearing for tests and user docs — preserve their
//! exact text. This module only handles layout, styling, and scrolling.

use std::sync::OnceLock;

use nit_core::AppState;
use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Paragraph},
    Frame,
};

use crate::theme::Theme;
use crate::widgets::text_selection::apply_ui_selection;
use nit_core::UiSelectionPane;

type Section = (&'static str, &'static [(&'static str, &'static str)]);

/// Border padding applied by the outer frame — width/height are computed from
/// the screen size minus this amount before clamping.
const FRAME_PADDING: u16 = 4;
const WIDTH_MIN: u16 = 30;
const WIDTH_MAX: u16 = 110;
const HEIGHT_MIN: u16 = 12;
const HEIGHT_MAX: u16 = 36;

/// Compute the preferred popup dimensions from the host `screen`: shrinks
/// for small terminals and clamps to the width/height bounds above.
pub fn preferred_size(screen: Rect) -> (u16, u16) {
    let width = (screen.width.saturating_sub(FRAME_PADDING)).clamp(WIDTH_MIN, WIDTH_MAX);
    let height = (screen.height.saturating_sub(FRAME_PADDING)).clamp(HEIGHT_MIN, HEIGHT_MAX);
    (width, height)
}

/// The overlay content is static — theme only affects styling, not line
/// structure — so we can compute the row count once. Used by the scroll
/// hot path so wheel ticks don't rebuild the full styled buffer just to
/// clamp `max_scroll`.
pub fn line_count() -> usize {
    static CACHED: OnceLock<usize> = OnceLock::new();
    *CACHED.get_or_init(|| build_lines(&Theme::default()).len())
}

fn row(key: &'static str, desc: &'static str, theme: &Theme) -> Line<'static> {
    Line::from(vec![
        Span::styled(key, Style::default().fg(theme.accent)),
        Span::raw(desc),
    ])
}

/// Build the full styled line buffer for the help popup. Section headers use
/// the focused-title style, key labels are accent-colored, and descriptions
/// render in the default foreground.
pub fn build_lines(theme: &Theme) -> Vec<Line<'static>> {
    let heading_style = Style::default()
        .fg(theme.title_focused)
        .add_modifier(Modifier::BOLD);

    let sections: &[Section] = &[
        (
            "GLOBAL",
            &[
                ("Ctrl+Q", " quit (confirm if dirty)"),
                ("Ctrl+S", " save"),
                ("Ctrl+T", " focus NITTree or return to center"),
                ("F6", " switch Chat / Editor in station"),
                ("Ctrl+P", " fuzzy file search"),
                ("Ctrl+F", " content search"),
                ("F4 / Ctrl+Shift+T", " open / close terminal popup"),
                ("F1 / ?", " toggle help"),
                (":changes", " review working changes or recent commits"),
                (":prove HARNESS SOURCE …", " review a session proof on saved code"),
                (":verification", " open the verification panel"),
                (":skills", " browse agent playbooks"),
                (":quality [stats|files|live]", " review source and workspace scans"),
                ("Tab/Shift+Tab", " focus panes"),
                ("Ctrl+1/2/3", " focus Editor / Agent Ops / Agent Chat"),
                (
                    "Ctrl+H/J/K/L",
                    " focus panes (left/down/up/right)",
                ),
                ("Ctrl+B", " toggle debug mode"),
                (":", " command prompt (Normal mode)"),
            ],
        ),
        (
            "VERIFICATION",
            &[
                ("v", " verify the workspace again"),
                ("w", " inspect workspace coverage and conditions"),
                ("Enter / Esc", " inspect evidence / return"),
                ("← / → / l", " older / newer / live"),
                ("e", " export the selected certificate"),
            ],
        ),
        (
            "CHANGES",
            &[
                ("j/k or ↑/↓", " select a changed file or a recent commit"),
                ("[ / ]", " previous or next change hunk"),
                (", / .", " previous or next file in this commit"),
                ("< / > · g / G", " ten files back or ahead · first or last file"),
                ("PgUp/PgDn", " scroll the selected patch"),
                ("Enter", " open the file or expand the commit patch"),
                ("Esc / ←", " return from the expanded patch to the commit list"),
                ("r", " refresh Git status from this checkout"),
            ],
        ),
        (
            "NITTREE",
            &[
                ("/", " find a path in collapsed folders · Enter open · Esc cancel"),
                ("Esc / q", " return to center"),
                ("j/k / Up/Down", " move selection"),
                ("h / Left", " collapse a folder or go to its parent"),
                ("l / Right", " expand a folder or go to its first child"),
                ("PageUp/PageDown", " jump by page"),
                ("Home/End", " select workspace root / last entry"),
                ("n / N", " create file / directory here · type or paste a name · Enter to confirm"),
                ("Enter / click", " open a file in Editor or expand / collapse a directory in the station"),
                ("R", " refresh tree"),
                ("r", " rename selected entry"),
                (".", " toggle hidden files"),
                ("i", " toggle ignored files"),
            ],
        ),
        (
            "COMMANDS (:)",
            &[
                (":q", " quit (confirm if dirty)"),
                (":w / :write", " save current file"),
                (
                    ":wq / :x",
                    " save + quit (file launch) or save + switch to last buffer / NITTree (dir launch)",
                ),
                (":e / :edit <path>", " open file at path (workspace-relative)"),
                (":set wrap / :set nowrap", " turn editor wrapping on / off for this session"),
                ("F7", " Markdown · switch between Read and Edit"),
                ("Arrows · Shift+Arrows", " Read · move the cursor or select and copy text"),
                ("Drag · 2/3 clicks", " Read · copy a selection, word or line"),
                ("n / N · o", " Read · next / previous link, open link"),
                ("[ / ] · Enter · Esc", " Read · previous / next heading, edit here, clear selection or return"),
                (":set mdstyle / :set nomdstyle", " align Markdown tables in Edit or show plain source"),
                (":<N>", " jump to line N (e.g. `:56` jumps to line 56)"),
                (":help / :commands", " open this help overlay"),
                (":tree / :nittree / :explore", " focus NITTree or return to center"),
                (":find / :ff", " open fuzzy file search"),
                (":grep / :rg / :search", " open content search"),
            ],
        ),
        (
            "EDITOR (FOCUSED)",
            &[
                ("Ctrl/Cmd+A", " select all (also Scratchpad)"),
                ("Ctrl/Cmd+C", " copy selection (also Scratchpad)"),
                ("Ctrl/Cmd+X", " cut selection (also Scratchpad)"),
                ("Ctrl/Cmd+V", " paste (replaces selection; also Scratchpad)"),
                ("Ctrl/Alt+←/→", " move by word (also Scratchpad)"),
                (
                    "Ctrl/Alt+Backspace/Delete",
                    " delete word (also Scratchpad)",
                ),
                ("Enter", " newline (preserves indentation)"),
                ("Esc", " switch to Normal mode"),
                ("H/J/K/L", " move in Normal mode"),
                (
                    "<N> + motion",
                    " repeat motion N times (`5j`, `3w`, `56G`)",
                ),
                ("I", " enter Insert mode"),
                ("a", " append + Insert (Normal mode)"),
                ("v", " Visual mode (Normal mode)"),
                ("o", " open line below + Insert (Normal mode)"),
                ("Shift+O", " open line above + Insert (Normal mode)"),
                ("JJ", " save + Normal (Insert mode)"),
                ("Shift+S", " toggle syntax highlight (Editor focus)"),
                ("GG / Shift+G", " top / bottom"),
                ("u / Ctrl/Cmd+Z", " undo"),
                ("Shift+R / Ctrl+Y / Ctrl/Cmd+Shift+Z", " redo"),
                ("e / b", " word end / word back (Normal mode)"),
                ("y", " yank selection (Visual mode)"),
                ("yy", " yank line (Normal mode)"),
                ("d", " delete selection (Visual mode)"),
                ("p", " paste (Normal mode)"),
                ("Shift+P", " paste above (Normal mode)"),
                ("dd", " delete line (Normal mode)"),
                ("$ / %", " end / start of line"),
            ],
        ),
        (
            "AGENT OPS (FOCUSED)",
            &[
                ("Tab / Shift+Tab / ←/→", " cycle Ops tabs"),
                ("j/k or ↑/↓", " move selection"),
                ("Enter", " focus Agent Chat with current context"),
                ("n", " create new mission (mock runner)"),
                ("r / s / x", " MCP reconnect / start / stop (MCP tab)"),
            ],
        ),
        (
            "AGENT CHAT (FOCUSED)",
            &[
                ("@ /", " find agents, tasks, context or commands"),
                ("↑/↓ then Tab or Enter", " insert a suggestion, Esc dismisses"),
                ("/tools [NAME]", " inspect MCP tools and arguments locally"),
                ("/skills [NAME]", " list or read built-in NitSkills"),
                ("Enter", " send message (@all <msg> broadcasts)"),
                ("Shift+Enter", " newline (preserves indentation)"),
                ("Tab", " insert tab"),
                ("Ctrl/Cmd+A", " select all"),
                ("Cmd+C / Ctrl+Shift+C", " copy selection"),
                ("Cmd+X / Ctrl+Shift+X", " cut selection"),
                ("Ctrl/Cmd+V", " paste"),
                ("Ctrl+U", " clear input"),
                ("Ctrl+C", " clear input (copies if selection)"),
                ("Esc", " clear selection / thread selection"),
                (
                    "←/→ / Home/End",
                    " move cursor (Shift selects; Ctrl/Alt moves by word)",
                ),
                ("↑/↓", " move cursor / prompt history"),
                ("Ctrl+↑/↓", " scroll chat thread"),
            ],
        ),
        (
            "LICENSE",
            &[
                ("nit © 2026 contributors", " GPLv3 or later · no warranty"),
                ("nit --license", " run in a terminal for terms and notices"),
            ],
        ),
    ];

    let total: usize = sections.iter().map(|(_, rows)| rows.len() + 1).sum();
    let mut lines = Vec::with_capacity(total);
    for (title, rows) in sections {
        lines.push(Line::from(Span::styled(*title, heading_style)));
        lines.extend(rows.iter().map(|(key, desc)| row(key, desc, theme)));
    }
    lines
}

/// Render the help overlay inside `area`. Scroll offset is clamped against
/// the total line count; only the viewport window is walked through the
/// selection pipeline so mouse-selection stays O(viewport_rows).
pub fn render(frame: &mut Frame, area: Rect, state: &AppState, theme: &Theme) {
    let panel_style = Style::default()
        .bg(theme.popup_background)
        .fg(theme.foreground);
    let outer_frame = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.border_focused))
        .title(Span::styled(
            "HELP",
            Style::default()
                .fg(theme.title_focused)
                .add_modifier(Modifier::BOLD),
        ))
        .style(panel_style);
    let content_area = outer_frame.inner(area);

    let all_lines = build_lines(theme);
    let viewport_rows = content_area.height as usize;
    let max_offset = all_lines.len().saturating_sub(viewport_rows);
    let offset = state.help_scroll.min(max_offset);
    let window: Vec<_> = all_lines
        .into_iter()
        .skip(offset)
        .take(viewport_rows)
        .collect();
    let with_selection = apply_ui_selection(
        window,
        state.ui_selection.as_ref(),
        UiSelectionPane::HelpPopup,
        theme.selection_bg,
        offset,
    );

    frame.render_widget(Clear, area);
    frame.render_widget(outer_frame, area);
    frame.render_widget(
        Paragraph::new(with_selection).style(panel_style),
        content_area,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_describes_station_navigation() {
        let rows: Vec<_> = build_lines(&Theme::default())
            .into_iter()
            .map(|line| line.to_string())
            .collect();
        for (key, words) in [
            ("nit --license", &["terminal", "notices"][..]),
            ("F6", &["Chat / Editor"][..]),
            ("Ctrl+T", &["focus NITTree", "return to center"][..]),
            ("Enter / click", &["open a file", "directory"][..]),
            ("R", &["refresh tree"][..]),
        ] {
            assert!(
                rows.iter().any(|row| row.trim_start().starts_with(key)
                    && words.iter().all(|word| row.contains(word))),
                "missing {key} station help"
            );
        }
    }
}
