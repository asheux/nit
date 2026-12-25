//! One foreground modal for all live provider lanes. Only a request drawn to
//! the screen can be answered. Replacing or resizing it invalidates hitboxes.
use crate::{
    claude_runner::ClaudeRunnerConfig, codex_runner::CodexRunnerConfig, widgets::approval, Theme,
};
use crossterm::event::{Event, KeyCode, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind};
use nit_core::approval::{ApprovalQueue, PendingApproval};
use ratatui::{layout::Rect, Frame};

#[derive(Default)]
pub(crate) struct ApprovalUi {
    queue: ApprovalQueue,
    shown: Option<PendingApproval>,
    layout: Option<approval::Layout>,
    scroll: usize,
    size: Rect,
    // Block click-through and key repeats until a replacement frame lands.
    transitioning: bool,
    last_click: Option<std::time::Instant>,
    // Classic terminals send Press for both the original keystroke and any
    // autorepeat. Elapsed time alone cannot prove the key was released.
    y_held: bool,
}

impl ApprovalUi {
    pub(crate) fn attach(codex: &mut CodexRunnerConfig, claude: &mut ClaudeRunnerConfig) -> Self {
        let ui = Self::default();
        codex.approvals = Some(ui.queue.clone());
        claude.approvals = Some(ui.queue.clone());
        ui
    }

    pub(crate) fn hide_controls(&mut self) {
        self.layout = None;
        self.scroll = 0;
    }

    pub(crate) fn visible(&self) -> bool {
        self.shown.is_some()
    }

    pub(crate) fn changed(&self) -> bool {
        let key = |item: &PendingApproval| (item.id, item.count);
        self.transitioning || self.queue.pending().as_ref().map(key) != self.shown.as_ref().map(key)
    }

    pub(crate) fn render(&mut self, frame: &mut Frame<'_>, theme: &Theme) -> bool {
        let next = self.queue.pending();
        if self.shown.as_ref().map(|p| p.id) != next.as_ref().map(|p| p.id)
            || self.size != frame.size()
        {
            self.scroll = 0;
        }
        self.size = frame.size();
        self.shown = next;
        self.transitioning = false;
        self.layout = self
            .shown
            .as_ref()
            .map(|p| approval::render(frame, theme, p, self.scroll, self.y_held));
        self.shown.is_some()
    }

    /// Accept only intentional presses. Never interpret ordinary typing,
    /// paste, key repeat, or Enter as authorization.
    pub(crate) fn consumes(&mut self, event: &Event) -> bool {
        if matches!(event, Event::Resize(..)) {
            self.hide_controls();
            return false;
        }
        if matches!(event, Event::Key(key) if crate::app::is_global_quit_key(key)) {
            return false;
        }
        let repeated = self.y_held;
        if let Event::Key(key) = event {
            if key.code == KeyCode::Char('y') {
                if key.kind == KeyEventKind::Release {
                    self.y_held = false;
                } else if key.modifiers == KeyModifiers::CONTROL {
                    // Also catch Ctrl+Y on the preceding workspace grant.
                    self.y_held = true;
                }
            }
        }
        let Some(pending) = self.shown.as_ref() else {
            return self.transitioning;
        };
        let Some(layout) = self.layout else {
            return true;
        };
        let hit = |rect: Option<Rect>, x: u16, y: u16| {
            rect.is_some_and(|r| (r.x..r.right()).contains(&x) && (r.y..r.bottom()).contains(&y))
        };
        let mut next = self.scroll;
        let mut decision = None;
        match event {
            Event::Key(key) if key.kind != KeyEventKind::Release => {
                let press = key.kind == KeyEventKind::Press;
                match (key.modifiers, key.code) {
                    (KeyModifiers::CONTROL, KeyCode::Char('y')) if press && !repeated => {
                        decision = Some(true)
                    }
                    (KeyModifiers::NONE, KeyCode::Tab) if press && self.y_held => {
                        self.y_held = false;
                        self.layout = None;
                    }
                    (KeyModifiers::CONTROL, KeyCode::Char('n'))
                    | (KeyModifiers::NONE, KeyCode::Esc)
                        if press =>
                    {
                        decision = Some(false)
                    }
                    (_, KeyCode::PageDown) => next += layout.page,
                    (_, KeyCode::PageUp) => next = next.saturating_sub(layout.page),
                    (_, KeyCode::Down) => next += 1,
                    (_, KeyCode::Up) => next = next.saturating_sub(1),
                    _ => {}
                }
            }
            Event::Mouse(mouse) => match mouse.kind {
                MouseEventKind::Down(MouseButton::Left) => {
                    if hit(layout.deny, mouse.column, mouse.row) {
                        decision = Some(false);
                    } else if hit(layout.allow, mouse.column, mouse.row) {
                        decision = Some(true);
                    }
                }
                MouseEventKind::ScrollDown => next += layout.page.min(3),
                MouseEventKind::ScrollUp => next = next.saturating_sub(layout.page.min(3)),
                _ => {}
            },
            _ => {}
        }
        if let Some(allow) = decision {
            if !allow || layout.allow.is_some() {
                if matches!(event, Event::Mouse(_)) {
                    let now = std::time::Instant::now();
                    let rapid = self.last_click.replace(now).is_some_and(|at| {
                        now.duration_since(at) < std::time::Duration::from_millis(500)
                    });
                    if allow && rapid {
                        return true;
                    }
                }
                self.queue.resolve(pending.id, allow);
                self.transitioning = true;
                self.layout = None;
            }
        } else if next != self.scroll {
            self.scroll = next.min(layout.max_scroll);
            // Don't skip a page or accept until the review position is painted.
            self.layout = None;
        }
        true
    }
}

impl Drop for ApprovalUi {
    fn drop(&mut self) {
        self.queue.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyEvent;
    use nit_core::approval::{ApprovalRequest, ApprovalTicket};
    use ratatui::{backend::TestBackend, Terminal};

    fn ask(ui: &ApprovalUi, details: String) -> ApprovalTicket {
        ui.queue
            .request(ApprovalRequest {
                provider: "Test",
                agent: "writer".into(),
                mission: None,
                cwd: "/project".into(),
                action: "Write file".into(),
                details,
            })
            .unwrap()
    }

    fn draw(ui: &mut ApprovalUi, width: u16, height: u16) {
        Terminal::new(TestBackend::new(width, height))
            .unwrap()
            .draw(|frame| assert!(ui.render(frame, &Theme::default())))
            .unwrap();
    }

    fn answer() -> Event {
        Event::Key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL))
    }

    #[test]
    fn stale_cards_paste_repeats_and_double_press_cannot_authorize_another_ticket() {
        let mut ui = ApprovalUi::default();
        let withdrawn = ask(&ui, "first".into());
        let current = ask(&ui, "second".into());
        let next = ask(&ui, "third".into());
        draw(&mut ui, 80, 24);
        drop(withdrawn);
        ui.consumes(&answer());
        assert_eq!(current.decision(), None);
        draw(&mut ui, 80, 24);
        let Event::Key(mut repeat) = answer() else {
            unreachable!()
        };
        repeat.kind = KeyEventKind::Repeat;
        for event in [
            Event::Key(repeat),
            Event::Paste("\x19".into()),
            Event::Key(KeyCode::Enter.into()),
        ] {
            assert!(ui.consumes(&event));
            assert_eq!(current.decision(), None);
        }
        ui.consumes(&Event::Key(KeyCode::Tab.into()));
        draw(&mut ui, 80, 24);
        assert!(ui.consumes(&answer()));
        assert_eq!(current.decision(), Some(true));
        assert!(ui.consumes(&answer()));
        draw(&mut ui, 80, 24);
        ui.consumes(&answer());
        assert_eq!(next.decision(), None);
        ui.consumes(&Event::Key(KeyCode::Esc.into()));
        assert_eq!(next.decision(), Some(false));
    }

    #[test]
    fn delayed_press_is_still_a_repeat_until_release_or_explicit_rearm() {
        for rearm in [KeyCode::Tab, KeyCode::Char('y')] {
            let mut ui = ApprovalUi::default();
            let first = ask(&ui, "one".into());
            let second = ask(&ui, "two".into());
            draw(&mut ui, 80, 24);
            ui.consumes(&answer());
            assert_eq!(first.decision(), Some(true));
            draw(&mut ui, 80, 24);
            // Keyboard approvals have no timer. Even with a long gap and a
            // second fully drawn prompt, another Press alone cannot grant it.
            ui.last_click =
                std::time::Instant::now().checked_sub(std::time::Duration::from_secs(1));
            ui.consumes(&answer());
            assert_eq!(second.decision(), None);
            let mut key: KeyEvent = rearm.into();
            if rearm != KeyCode::Tab {
                key.kind = KeyEventKind::Release;
            }
            ui.consumes(&Event::Key(key));
            draw(&mut ui, 80, 24);
            ui.consumes(&answer());
            assert_eq!(second.decision(), Some(true));
        }
    }

    #[test]
    fn each_page_must_be_drawn_and_resize_clears_old_hitboxes() {
        let mut ui = ApprovalUi::default();
        let ticket = ask(&ui, "read this\n".repeat(32));
        let down = Event::Key(KeyCode::PageDown.into());
        draw(&mut ui, 80, 18);
        ui.consumes(&answer());
        let page = ui.layout.unwrap().page;
        for _ in 0..12 {
            ui.consumes(&down);
        }
        assert_eq!(ui.scroll, page);
        assert_eq!(ticket.decision(), None);
        draw(&mut ui, 80, 18);
        while ui.layout.unwrap().allow.is_none() {
            ui.consumes(&down);
            draw(&mut ui, 80, 18);
        }
        ui.consumes(&Event::Resize(30, 12));
        ui.consumes(&answer());
        draw(&mut ui, 30, 12);
        ui.consumes(&answer());
        assert_eq!(ticket.decision(), None);
        drop(ui);
        assert_eq!(ticket.decision(), Some(false));
    }
}
