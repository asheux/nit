//! Ratatui flushes on resize, cursor changes and at the end of draw. Even
//! a large BufWriter can therefore expose an empty or partial screen.
use std::io::{self, Stdout, Write};
use std::sync::{Mutex, Weak};

use super::terminal::{KeyboardSession, TerminalState};

mod ansi;

use crossterm::{
    cursor::{MoveTo, SetCursorStyle},
    style::{Attribute, SetAttribute},
    terminal::{BeginSynchronizedUpdate, Clear, ClearType, EndSynchronizedUpdate},
    QueueableCommand,
};
use ratatui::{
    backend::{Backend, CrosstermBackend, WindowSize},
    buffer::Cell,
    layout::Rect,
    Frame, Terminal,
};

use crate::theme::Theme;

pub(super) fn ansi_output() -> bool {
    #[cfg(windows)]
    return crossterm::ansi_support::supports_ansi();
    #[cfg(not(windows))]
    true
}

// The ANSI path owns a single reusable frame. Legacy Windows consoles
// interleave text and WinAPI calls, so keep Crossterm's native flush order.
#[derive(Default)]
struct StagedFrame {
    bytes: Vec<u8>,
    erase: bool,
    paint_start: usize,
    cursor_start: usize,
    last_cursor: Vec<u8>,
}

impl StagedFrame {
    fn begin(&mut self) -> io::Result<()> {
        self.bytes.clear();
        self.bytes.queue(BeginSynchronizedUpdate)?;
        self.paint_start = self.bytes.len();
        Ok(())
    }

    fn publish(&mut self, output: &mut impl Write) -> io::Result<()> {
        // Ratatui writes the cursor after drawing cells. The small suffix
        // includes visibility, position, shape and the sync terminator.
        // A clear before draw counts as paint even for an empty diff.
        let cursor = &self.bytes[self.cursor_start..];
        if self.paint_start == self.cursor_start && cursor == self.last_cursor {
            return Ok(());
        }
        output.write_all(&self.bytes)?;
        output.flush()?;
        self.last_cursor.clear();
        self.last_cursor.extend_from_slice(cursor);
        Ok(())
    }
}

struct FrameBackend {
    staged: Option<StagedFrame>,
}

impl Write for FrameBackend {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        match &mut self.staged {
            Some(frame) => frame.bytes.write(data),
            None => io::stdout().write(data),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.staged.is_none() {
            io::stdout().flush()?;
        }
        Ok(())
    }
}

impl Backend for FrameBackend {
    fn draw<'a, I>(&mut self, cells: I) -> io::Result<()>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>,
    {
        match &mut self.staged {
            Some(frame) => {
                ansi::draw(&mut frame.bytes, cells, frame.erase)?;
                frame.cursor_start = frame.bytes.len();
                Ok(())
            }
            None => CrosstermBackend::new(io::stdout()).draw(cells),
        }
    }
    fn size(&self) -> io::Result<Rect> {
        CrosstermBackend::new(io::sink()).size()
    }
    fn window_size(&mut self) -> io::Result<WindowSize> {
        CrosstermBackend::new(self).window_size()
    }
    fn clear(&mut self) -> io::Result<()> {
        if self.staged.is_none() {
            return CrosstermBackend::new(self).clear();
        }
        // A shell can enter the alternate screen with bold or reverse
        // still set. Establish the same baseline as the end of a diff.
        // iTerm2 can copy ED 2 and ED 0 at home into shell history even
        // on the alternate screen. Erase in both directions away from
        // home. Both include the cursor, even on a one-cell display.
        self.queue(SetAttribute(Attribute::Reset))?
            .queue(MoveTo(1, 1))?
            .queue(Clear(ClearType::FromCursorUp))?
            .queue(Clear(ClearType::FromCursorDown))?
            .queue(MoveTo(0, 0))?;
        Ok(())
    }
    fn show_cursor(&mut self) -> io::Result<()> {
        CrosstermBackend::new(self).show_cursor()
    }
    fn hide_cursor(&mut self) -> io::Result<()> {
        CrosstermBackend::new(self).hide_cursor()
    }
    fn get_cursor(&mut self) -> io::Result<(u16, u16)> {
        CrosstermBackend::new(self).get_cursor()
    }
    fn set_cursor(&mut self, x: u16, y: u16) -> io::Result<()> {
        CrosstermBackend::new(self).set_cursor(x, y)
    }
    fn flush(&mut self) -> io::Result<()> {
        Write::flush(self)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FrameResult {
    Painted(Rect),
    Retry,
    Hidden,
}

impl FrameBackend {
    fn publish(
        &mut self,
        area: Rect,
        current: Rect,
        output: &mut impl Write,
    ) -> io::Result<FrameResult> {
        if current.is_empty() {
            // Wait for an event instead of spinning while minimized.
            return Ok(FrameResult::Hidden);
        }
        if area != current {
            return Ok(FrameResult::Retry);
        }
        if let Some(frame) = &mut self.staged {
            frame.publish(output)?;
        }
        Ok(FrameResult::Painted(area))
    }
}

/// Shared fullscreen renderer for the station and Multipane.
pub struct FrameTerminal {
    terminal: Terminal<FrameBackend>,
    pub(super) session: Weak<Mutex<TerminalState>>,
    output: Stdout,
    invalidated: bool,
}

impl FrameTerminal {
    pub fn new(output: Stdout) -> io::Result<Self> {
        Ok(Self {
            terminal: Terminal::new(FrameBackend {
                staged: ansi_output().then(|| StagedFrame {
                    erase: ansi::can_erase(),
                    ..Default::default()
                }),
            })?,
            output,
            session: Weak::new(),
            invalidated: true,
        })
    }

    pub(crate) fn keyboard_session(&self) -> KeyboardSession {
        KeyboardSession::start(self.session.clone())
    }

    pub(crate) fn size(&self) -> io::Result<Rect> {
        self.terminal.size()
    }

    /// A shrink and restore can cost the host cells even when both size
    /// samples are identical. Multiple notifications need one repaint.
    pub(crate) fn invalidate(&mut self) {
        self.invalidated = true;
    }

    /// A renderer can return false to defer publication while input that
    /// arrived in a hidden pane drains. Keep the previous image in place.
    pub(crate) fn draw(
        &mut self,
        theme: &Theme,
        style: SetCursorStyle,
        render: impl FnOnce(&mut Frame) -> bool,
    ) -> io::Result<FrameResult> {
        if let Some(frame) = &mut self.terminal.backend_mut().staged {
            frame.begin()?;
        }
        if self.invalidated {
            let area = self.size()?;
            if area.is_empty() {
                return Ok(FrameResult::Hidden);
            }
            self.terminal.resize(area)?;
        }
        let mut ready = true;
        let area = self
            .terminal
            .draw(|frame| {
                if !frame.size().is_empty() {
                    paint_surface(frame, theme);
                    ready = render(frame);
                }
            })?
            .area;
        if !ready {
            self.invalidate();
            return Ok(FrameResult::Retry);
        }
        self.terminal.backend_mut().queue(style)?;
        if let Some(frame) = &mut self.terminal.backend_mut().staged {
            frame.bytes.queue(EndSynchronizedUpdate)?;
        }

        // Ratatui swapped its buffers even if we discard a stale frame.
        // Invalidate its diff baseline before the next visible paint.
        let current = self.size()?;
        let result = self
            .terminal
            .backend_mut()
            .publish(area, current, &mut self.output.lock())?;
        self.invalidated = !matches!(result, FrameResult::Painted(_));
        Ok(result)
    }
}

fn paint_surface(frame: &mut Frame, theme: &Theme) {
    // Give uncovered gutters and warning screens the same colors even
    // when the host has no session palette. Widgets still own their cells.
    for cell in &mut frame.buffer_mut().content {
        cell.fg = theme.foreground;
        cell.bg = theme.background;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{backend::TestBackend, style::Color, widgets::Paragraph};

    #[test]
    fn alternate_screen_repaint_erases_every_cell_without_a_history_clear() {
        if !ansi_output() {
            return;
        }
        let mut backend = FrameBackend {
            staged: Some(StagedFrame::default()),
        };
        backend.clear().unwrap();
        let clear = backend.staged.unwrap().bytes;
        assert!(clear.ends_with(b"\x1b[2;2H\x1b[1J\x1b[J\x1b[1;1H"));
        for (rows, cols) in [(1, 1), (1, 8), (8, 1), (2, 2), (24, 80)] {
            let mut parser = vt100::Parser::new(rows, cols, 0);
            parser.process(b"$\x1b[?1049h\x1b[7;41m");
            parser.process("x".repeat(usize::from(rows) * usize::from(cols)).as_bytes());
            parser.process(&clear);
            assert_eq!(parser.screen().cursor_position(), (0, 0));
            for row in 0..rows {
                for col in 0..cols {
                    let cell = parser.screen().cell(row, col).unwrap();
                    assert!(cell.contents().is_empty());
                    assert_eq!(cell.bgcolor(), vt100::Color::Default);
                    assert!(!cell.inverse());
                }
            }
            parser.process(b"\x1b[?1049l");
            assert_eq!(parser.screen().contents(), "$");
        }
    }

    #[test]
    fn flushes_are_deferred_and_stale_or_hidden_frames_never_escape() {
        let mut bytes = FrameBackend {
            staged: Some(StagedFrame::default()),
        };
        let mut out = Vec::new();
        let area = Rect::new(0, 0, 180, 60);
        bytes.write_all(b"clear").unwrap();
        Backend::flush(&mut bytes).unwrap();
        bytes.write_all(b"paint").unwrap();
        assert_eq!(
            bytes.publish(area, Rect::default(), &mut out).unwrap(),
            FrameResult::Hidden
        );
        assert_eq!(
            bytes
                .publish(area, Rect::new(0, 0, 90, 30), &mut out)
                .unwrap(),
            FrameResult::Retry
        );
        assert!(out.is_empty());
        assert_eq!(
            bytes.publish(area, area, &mut out).unwrap(),
            FrameResult::Painted(area)
        );
        assert_eq!(out, b"clearpaint");
    }

    #[test]
    fn unchanged_frames_are_silent_but_cursor_changes_and_clears_are_sent() {
        if !ansi_output() {
            return;
        }
        let mut backend = FrameBackend {
            staged: Some(StagedFrame::default()),
        };
        let area = Rect::new(0, 0, 80, 24);
        let mut emit = |x, style, clear, current| {
            backend.staged.as_mut().unwrap().begin().unwrap();
            if clear {
                backend.clear().unwrap();
            }
            backend.draw(std::iter::empty()).unwrap();
            if let Some(x) = x {
                backend.show_cursor().unwrap();
                backend.set_cursor(x, 1).unwrap();
            } else {
                backend.hide_cursor().unwrap();
            }
            backend
                .queue(style)
                .unwrap()
                .queue(EndSynchronizedUpdate)
                .unwrap();
            let mut out = Vec::new();
            backend.publish(area, current, &mut out).unwrap();
            !out.is_empty()
        };
        use SetCursorStyle::{SteadyBar, SteadyBlock};
        assert!(emit(None, SteadyBlock, false, area));
        assert!(!emit(None, SteadyBlock, false, area));
        assert!(emit(Some(2), SteadyBlock, false, area));
        assert!(!emit(Some(3), SteadyBlock, false, Rect::default()));
        assert!(emit(Some(3), SteadyBlock, false, area));
        assert!(emit(Some(3), SteadyBar, false, area));
        assert!(!emit(Some(3), SteadyBar, false, area));
        assert!(emit(Some(3), SteadyBar, true, area));
        assert!(emit(None, SteadyBar, false, area));
    }

    #[test]
    fn host_colors_do_not_leak_into_gutters_or_override_widgets() {
        let mut terminal = Terminal::new(TestBackend::new(12, 3)).unwrap();
        let theme = Theme::default();
        let result = terminal
            .draw(|frame| {
                paint_surface(frame, &theme);
                frame.render_widget(
                    Paragraph::new("x").style(ratatui::style::Style::default().bg(Color::Red)),
                    Rect::new(0, 0, 1, 1),
                );
            })
            .unwrap();
        assert_eq!(result.buffer.get(0, 0).bg, Color::Red);
        assert_eq!(result.buffer.get(11, 2).bg, theme.background);
        assert_eq!(result.buffer.get(11, 2).fg, theme.foreground);
    }
}
