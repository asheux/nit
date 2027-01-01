use crate::theme::Theme;
use ratatui::{layout::Rect, Frame};

/// Use the existing right border. The text width and hit targets stay
/// stable when a new line makes a previously short document scrollable.
pub(super) fn draw_border(
    frame: &mut Frame,
    content: Rect,
    offset: usize,
    max: usize,
    theme: &Theme,
) {
    if !content.is_empty() {
        let track = Rect::new(content.right(), content.y, 1, content.height);
        draw(frame, track, offset, max, theme);
    }
}

// Reserve the two end positions for actual edges when the track allows it.
// Round to the nearest cell without overflowing on large virtual documents.
fn position(height: u16, offset: usize, max: usize) -> usize {
    let last = usize::from(height.saturating_sub(1));
    if offset == 0 || max == 0 {
        return 0;
    }
    if offset >= max {
        return last;
    }
    let at = ((offset as u128 * last as u128 + max as u128 / 2) / max as u128) as usize;
    if last > 1 {
        at.clamp(1, last - 1)
    } else {
        at
    }
}

/// The caller reserves a column outside the text and its hit targets.
pub(super) fn draw(frame: &mut Frame, track: Rect, offset: usize, max: usize, theme: &Theme) {
    let visible = track.intersection(frame.size());
    if visible.is_empty() || max == 0 {
        return;
    }
    let thumb = position(track.height, offset, max);
    let buffer = frame.buffer_mut();
    for y in visible.top()..visible.bottom() {
        let symbol = if usize::from(y - track.y) == thumb {
            '█'
        } else {
            '│'
        };
        buffer
            .get_mut(visible.x, y)
            .set_char(symbol)
            .set_fg(theme.muted);
    }
}

#[test]
fn scroll_thumb_reaches_an_edge_only_at_that_edge() {
    assert_eq!(position(9, 0, 1000), 0);
    assert_eq!(position(9, 1, 1000), 1);
    assert_eq!(position(9, 500, 1000), 4);
    assert_eq!(position(9, 999, 1000), 7);
    assert_eq!(position(9, 1000, 1000), 8);
    assert_eq!(position(9, usize::MAX - 1, usize::MAX), 7);
    assert_eq!(position(1, 6, 10), 0);
    assert_eq!(position(2, 9, 10), 1);
}
