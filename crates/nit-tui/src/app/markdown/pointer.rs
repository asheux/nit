//! Mouse capture belongs to the pane where a press started, even across borders.
use super::*;
use markdown_reader::Point;

#[derive(Default)]
pub(super) struct Pointer {
    press: Option<Press>,
    last: Option<(Point, Instant, u8)>,
}

#[derive(Clone, Copy)]
struct Press {
    screen: (u16, u16),
    start: Point,
    dragged: bool,
    on_text: bool,
    activate: bool,
}

impl Reader {
    pub(super) fn mouse(
        &mut self,
        mouse: &MouseEvent,
        state: &mut AppState,
        input: &mut InputState,
        syntax: &mut SyntaxRuntime,
        theme: &Theme,
        clipboard: &mut Option<Clipboard>,
    ) -> bool {
        let (x, y) = (mouse.column, mouse.row);
        let inside = point_in_rect(x, y, self.area);
        if self.reading
            && matches!(
                mouse.kind,
                MouseEventKind::Drag(MouseButton::Left) | MouseEventKind::Up(MouseButton::Left)
            )
        {
            let Some(mut press) = self.pointer.press.take() else {
                return false;
            };
            let dragging = matches!(mouse.kind, MouseEventKind::Drag(_));
            if dragging || press.dragged || press.screen != (x, y) {
                press.dragged = true;
                self.pointer.last = None;
                self.page.extend(press.start);
                self.page.drag_to(self.area, x, y, dragging);
                if !press.on_text
                    && self.page.point() == press.start
                    && self.page.hit(self.area, x, y).is_none()
                {
                    self.page.clear_selection();
                }
                if dragging {
                    self.pointer.press = Some(press);
                } else {
                    self.copy(state, clipboard);
                }
            } else if press.activate
                && mouse.modifiers.is_empty()
                && self.page.hit(self.area, x, y) == Some(press.start)
            {
                self.open_link(state);
            }
            return true;
        }
        if matches!(mouse.kind, MouseEventKind::Down(_)) {
            self.pointer.press = None;
            if !inside {
                self.pointer.last = None;
                self.page.clear_selection();
            }
        }
        if !inside {
            return false;
        }
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                if !self.reading && state.editor_buffer().bytes_len() > MAX_BYTES {
                    return false;
                }
                let hint = self
                    .hint_rect
                    .take()
                    .is_some_and(|rect| point_in_rect(x, y, rect));
                self.show_hint = false;
                let tab = if hint {
                    Some(false)
                } else if y == self.area.y {
                    markdown_reader::hit_tab(self.area, x, self.reading)
                } else {
                    None
                };
                if !self.reading && tab.is_none() {
                    return false;
                }
                if state.focus != PaneId::Editor {
                    state.focus_pane(PaneId::Editor);
                }
                if self.reading {
                    Self::normal_mode(state, input);
                    reset_ui_selection(state, input);
                }
                if let Some(read) = tab {
                    self.pointer = Pointer::default();
                    if read != self.reading {
                        self.toggle(state, input, syntax, theme);
                    }
                } else if y > self.area.y && y + 1 < self.area.bottom() && x + 1 < self.area.right()
                {
                    self.press(mouse, state, clipboard);
                }
            }
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown if self.reading => {
                self.show_hint = false;
                self.pointer.last = None;
                if let Some(press) = &mut self.pointer.press {
                    press.activate = false;
                }
                let delta =
                    crate::app::mouse::pane_scroll_delta(mouse, self.area.height.saturating_sub(2));
                self.page.scroll(delta as isize);
            }
            _ => return false,
        }
        true
    }

    fn press(
        &mut self,
        mouse: &MouseEvent,
        state: &mut AppState,
        clipboard: &mut Option<Clipboard>,
    ) {
        let (x, y) = (mouse.column, mouse.row);
        let hit = self.page.hit(self.area, x, y);
        let old = self.page.point();
        self.page.drag_to(self.area, x, y, false);
        let start = self.page.point();
        let mut count = 1;
        if mouse.modifiers == KeyModifiers::SHIFT {
            self.page.extend(old);
            self.copy(state, clipboard);
            self.pointer.last = None;
        } else {
            self.page.clear_selection();
            if let Some(point) = hit {
                if let Some((last, time, n)) = self.pointer.last {
                    if point == last && time.elapsed() < Duration::from_millis(400) {
                        count = n % 3 + 1;
                    }
                }
                self.pointer.last = Some((point, Instant::now(), count));
                if count == 2 {
                    self.page.select_word(point);
                    self.copy(state, clipboard);
                } else if count == 3 {
                    self.page.select_line(point.0);
                    self.copy(state, clipboard);
                }
            } else {
                self.pointer.last = None;
            }
        }
        self.pointer.press = Some(Press {
            screen: (x, y),
            start,
            dragged: false,
            on_text: hit.is_some(),
            activate: count == 1
                && hit.is_some()
                && mouse.modifiers.is_empty()
                && self.page.link().is_some(),
        });
    }
}
