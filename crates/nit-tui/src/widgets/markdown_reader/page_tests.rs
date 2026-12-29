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
