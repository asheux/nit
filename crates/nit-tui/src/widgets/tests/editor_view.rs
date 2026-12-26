//! Tests for the editor view span builder: trailing-space padding, tab
//! expansion style propagation, and highlight snapshot versioning.

use super::*;
use nit_syntax::{EngineKind, HighlightSnapshot, LanguageId, SyntaxStatus};
use ratatui::style::Color;

/// Concatenate span contents into a plain string for visible-range assertions.
fn spans_to_string(spans: &[Span<'_>]) -> String {
    spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect::<Vec<_>>()
        .join("")
}

#[test]
fn build_spans_fills_trailing_spaces() {
    let line = "ab";
    let base = Style::default();
    let styles = vec![base; line.len()];
    let spans = build_spans(line, &styles, 0, 6, 4, base);
    let rendered = spans_to_string(&spans);
    let visible: String = rendered.chars().take(6).collect();
    assert_eq!(&visible[..2], "ab");
    assert!(visible.chars().skip(2).all(|ch| ch == ' '));
}

#[test]
fn tab_expands_with_style() {
    let line = "a\tb";
    let base = Style::default();
    let tab_style = Style::default().fg(Color::Red);
    let styles = vec![base, tab_style, base];
    let spans = build_spans(line, &styles, 0, 8, 4, base);
    let mut found = false;
    for span in &spans {
        let text = span.content.as_ref();
        if text.chars().all(|ch| ch == ' ') && text.len() == 3 {
            found = true;
            assert_eq!(span.style, tab_style);
        }
    }
    assert!(found, "expected tab expansion span with tab style");
}

#[test]
fn plain_snapshot_version_matches() {
    let snapshot = HighlightSnapshot::plain(
        1,
        1,
        LanguageId::PlainText,
        EngineKind::Plain,
        SyntaxStatus::Ok(EngineKind::Plain),
        "",
    );
    assert_eq!(snapshot.version, 1);
}

#[test]
fn source_title_keeps_filename_dirty_mark_and_save_hint_on_one_border() {
    use ratatui::{buffer::Buffer as Screen, widgets::Widget};
    let render = |width, dirty| {
        let area = Rect::new(0, 0, width, 4);
        let mut screen = Screen::empty(area);
        source_block(
            &Theme::default(),
            true,
            "src/very/long/module/解析.rs",
            dirty,
            width,
        )
        .render(area, &mut screen);
        (0..width)
            .map(|x| screen.get(x, 0).symbol())
            .collect::<String>()
    };
    let wide = render(70, true);
    assert!(wide.contains("src/very/long/module/解") && wide.contains(".rs ●"));
    assert!(wide.ends_with("Ctrl+S SAVE ┐"));
    let narrow = render(19, true);
    assert!(narrow.contains('…') && narrow.contains(".rs ●"));
    assert!(!render(70, false).contains('●'));
}

#[test]
fn pane_focus_changes_border_color_and_keeps_single_line_edges() {
    use ratatui::{buffer::Buffer as Screen, style::Color, widgets::Widget};
    let theme = Theme {
        border: Color::Green,
        border_focused: Color::Magenta,
        ..Theme::default()
    };
    let area = Rect::new(0, 0, 18, 4);
    for (focused, color) in [(true, theme.border_focused), (false, theme.border)] {
        let mut screen = Screen::empty(area);
        editor_border(&theme, focused).render(area, &mut screen);
        for (x, y, glyph) in [(0, 0, "┌"), (17, 3, "┘"), (0, 1, "│"), (8, 3, "─")] {
            let cell = screen.get(x, y);
            assert_eq!(cell.symbol(), glyph);
            assert_eq!(cell.fg, color);
        }
    }
}

#[test]
fn clipping_tabs_and_wide_glyphs_preserves_visible_cell_alignment() {
    let base = Style::default();
    let text = "界a\tcafe\u{301}T界";
    let styles = vec![base; text.chars().count()];
    let rendered = spans_to_string(&build_spans(text, &styles, 1, 9, 4, base));
    assert!(rendered.starts_with(" a cafe\u{301}T "));
    assert!(!rendered.contains('界'));
}
