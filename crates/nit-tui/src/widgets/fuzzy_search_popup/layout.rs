use super::{Rect, SearchMode};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Control {
    Mode(SearchMode),
    Hidden,
    Ignored,
    Refresh,
}

pub(crate) struct Areas {
    pub(super) toolbar: Rect,
    pub(super) query: Rect,
    pub(super) results_header: Rect,
    pub results: Rect,
    pub(super) preview_header: Rect,
    pub preview: Rect,
    pub(super) footer: Rect,
}

pub fn preferred_size(screen: Rect) -> (u16, u16) {
    // Give smaller screens all available columns. Cap the line length on
    // ultrawide displays so names and previews stay close together.
    let width = (screen.width - screen.width / 8).clamp(100, 156);
    let height = (screen.height - screen.height / 5).clamp(24, 44);
    (width.min(screen.width), height.min(screen.height))
}

fn take_row(body: &mut Rect) -> Rect {
    let height = body.height.min(1);
    let row = Rect::new(body.x, body.y, body.width, height);
    body.y += height;
    body.height -= height;
    row
}

/// All hit tests and page sizes use the same viewports as the renderer.
pub(crate) fn areas(area: Rect, mode: SearchMode) -> Areas {
    let mut body = Rect::new(
        area.x.saturating_add(1),
        area.y.saturating_add(1),
        area.width.saturating_sub(2),
        area.height.saturating_sub(2),
    );
    let toolbar = if body.height >= 5 {
        take_row(&mut body)
    } else {
        Rect::default()
    };
    let query = take_row(&mut body);
    let footer = if body.height >= 3 {
        body.height -= 1;
        Rect::new(body.x, body.bottom(), body.width, 1)
    } else {
        Rect::default()
    };
    let (mut results, mut preview) =
        if body.width >= 94 && body.height >= 2 {
            let pct = if mode == SearchMode::Files { 39 } else { 49 };
            let left = ((u32::from(body.width) * pct / 100) as u16)
                .min(if mode == SearchMode::Files { 72 } else { 100 });
            (
                Rect::new(body.x, body.y, left, body.height),
                Rect::new(
                    body.x + left + 1,
                    body.y,
                    body.width - left - 1,
                    body.height,
                ),
            )
        } else if body.height >= 10 && body.width >= 28 {
            let top = body.height / 2;
            (
                Rect::new(body.x, body.y, body.width, top),
                Rect::new(body.x, body.y + top, body.width, body.height - top),
            )
        } else {
            (body, Rect::default())
        };
    let results_header = if results.height > 1 {
        take_row(&mut results)
    } else {
        Rect::default()
    };
    let preview_header = take_row(&mut preview);
    Areas {
        toolbar,
        query,
        results_header,
        results,
        preview_header,
        preview,
        footer,
    }
}

impl Areas {
    pub(crate) fn controls(&self) -> impl Iterator<Item = (Control, Rect)> {
        let bar = self.toolbar;
        let wide = bar.width >= 65;
        let switches = if wide { 39 } else { 23 };
        let tabs = 19;
        let right = bar.width.saturating_sub(switches);
        let button =
            |offset, width| Rect::new(bar.x.saturating_add(offset), bar.y, width, bar.height);
        [
            (Control::Mode(SearchMode::Files), button(1, 7)),
            (Control::Mode(SearchMode::Content), button(9, 9)),
            (Control::Hidden, button(right, if wide { 12 } else { 10 })),
            (
                Control::Ignored,
                button(
                    right + if wide { 14 } else { 11 },
                    if wide { 13 } else { 11 },
                ),
            ),
            (Control::Refresh, button(right + 28, 10)),
        ]
        .into_iter()
        .filter(move |(control, rect)| {
            !rect.is_empty()
                && rect.right() <= bar.right()
                && match control {
                    Control::Mode(_) => true,
                    Control::Refresh => wide,
                    _ => right >= tabs,
                }
        })
    }
}
