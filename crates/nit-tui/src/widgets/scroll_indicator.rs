use crate::theme::Theme;
use ratatui::{layout::Rect, Frame};

/// The caller reserves a column outside the text and its hit targets.
pub(super) fn draw(frame: &mut Frame, track: Rect, offset: usize, max: usize, theme: &Theme) {
    let visible = track.intersection(frame.size());
    if visible.is_empty() || max == 0 {
        return;
    }
    let thumb = offset.min(max) * usize::from(track.height - 1) / max;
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
