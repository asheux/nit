use super::*;
use ratatui::{backend::TestBackend, Terminal};

fn sample(text: &str) -> Buffer {
    let mut buffer = Buffer::from_str("guide.md", text, None);
    buffer.resize_editor_viewport(6, 21, 4, true);
    buffer
}

#[test]
fn open_follows_a_caret_inside_a_long_wrapped_paragraph() {
    let mut buffer = sample(&format!("{}last word", "one two three four ".repeat(100)));
    buffer.move_end();
    buffer.ensure_visible();
    let mut page = Page::default();
    page.open(&buffer, Rect::new(0, 0, 30, 8), &Theme::default());
    assert_eq!(page.top, page.last_top());
    assert_eq!(page.source(), 0);
}

#[test]
fn manual_scroll_before_open_keeps_the_visible_section() {
    let mut buffer = sample(
        &(0..100)
            .map(|n| format!("## Chapter {n}\n"))
            .collect::<String>(),
    );
    assert!(buffer.scroll_rows(40, 6));
    assert!(buffer.cursor_screen_row().is_none());
    let mut page = Page::default();
    page.open(&buffer, Rect::new(0, 0, 30, 8), &Theme::default());
    assert_eq!(page.source(), buffer.viewport.offset_line);
    assert_eq!(page.rows[page.top].source, buffer.viewport.offset_line);
}

#[test]
fn read_then_edit_here_keeps_the_scrolled_column_inside_a_single_paragraph() {
    let mut buffer = sample(&"one two three four ".repeat(80));
    assert!(buffer.scroll_rows(20, 6));
    let visible = buffer.wrapped_hit(0, 0);
    assert!(visible.1 > 0);
    let mut page = Page::default();
    page.open(&buffer, Rect::new(0, 0, 30, 8), &Theme::default());
    assert_eq!(page.edit_target(&buffer), visible);
    assert_eq!(buffer.cursor.col, 0);
}

#[test]
fn ineffective_scrolling_does_not_lose_the_selected_heading() {
    let mut page = Page::default();
    page.open(
        &sample("# Intro\n\n## Planning\n\n## Details"),
        Rect::new(0, 0, 48, 16),
        &Theme::default(),
    );
    page.seek_heading(true);
    assert_eq!(page.source(), 2);
    page.scroll(1);
    page.scroll(-3);
    assert_eq!(page.source(), 2);
    page.seek_heading(true);
    assert_eq!(page.source(), 4);
}

#[test]
fn arrow_navigation_after_scrolling_a_selection_starts_in_the_visible_page() {
    let mut page = Page::default();
    page.open(
        &sample(&"Text\n\n".repeat(40)),
        Rect::new(0, 0, 40, 8),
        &Theme::default(),
    );
    page.select_word((0, 0));
    page.scroll(24);
    assert_eq!(page.selected_text().as_deref(), Some("Text"));
    assert!(!page.anchor_visible());
    page.vertical(true);
    assert_eq!(page.top, 24);
    assert_eq!(page.point().0, 25);
}

#[test]
fn hint_never_covers_the_caret_in_short_panes() {
    let mut terminal = Terminal::new(TestBackend::new(40, 12)).unwrap();
    for height in 7..=10 {
        let area = Rect::new(2, 1, 36, height);
        for y in area.y + 1..area.bottom() - 1 {
            terminal
                .draw(|frame| {
                    if let Some(box_area) = hint(frame, area, Some(y), &Theme::default()) {
                        assert!(y < box_area.y || y >= box_area.bottom(), "{height} {y}");
                    }
                })
                .unwrap();
        }
    }
}

#[test]
fn wide_and_narrow_layouts_keep_both_selection_endpoints() {
    let text = "alpha left and right slightly longer **words** are here";
    let buffer = sample(text);
    let mut page = Page::default();
    page.open(&buffer, Rect::new(0, 0, 90, 10), &Theme::default());
    page.extend((0, 6));
    page.place((0, 19));
    for width in [12, 18, 28, 72, 100] {
        page.reflow(&buffer, Rect::new(0, 0, width, 10), &Theme::default());
        assert_eq!(
            page.selected_text().as_deref(),
            Some("left and right"),
            "{width}"
        );
    }
}

#[test]
fn one_stop_per_link_even_with_same_destination_or_wrapped_labels() {
    let mut page = Page::default();
    page.open(&sample("Go [a long label here](https://one.test) then [two](https://one.test) [end](https://end.test)"),Rect::new(0,0,12,6),&Theme::default());
    page.seek_link(true);
    let one = page.point();
    assert_eq!(page.link(), Some("https://one.test"));
    page.seek_link(true);
    let two = page.point();
    assert_ne!(one, two);
    assert_eq!(page.link(), Some("https://one.test"));
    page.seek_link(true);
    assert_eq!(page.link(), Some("https://end.test"));
    page.seek_link(false);
    assert_eq!(page.point(), two);
    page.seek_link(false);
    assert_eq!(page.point(), one);
}

#[test]
fn page_keys_never_move_the_cursor_in_the_opposite_direction() {
    let mut page = Page::default();
    page.open(
        &sample("A\n\nB\n\nC\n\nD\n\nE"),
        Rect::new(0, 0, 40, 8),
        &Theme::default(),
    );
    page.place((5, 0));
    page.page(1);
    assert_eq!(page.point(), (8, 0));
    page.page(-1);
    assert_eq!(page.point(), (4, 0));
}
