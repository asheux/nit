//! Ratatui flushes on resize, cursor changes and at the end of draw. Even
//! a large BufWriter can therefore expose an empty or partial screen.
use std::{
    cell::RefCell,
    io::{self, Stdout, Write},
    rc::Rc,
};

use crossterm::{
    cursor::SetCursorStyle,
    terminal::{BeginSynchronizedUpdate, EndSynchronizedUpdate},
    QueueableCommand,
};
use ratatui::{backend::CrosstermBackend, layout::Rect, Frame, Terminal};

use crate::theme::Theme;

pub(super) fn ansi_output() -> bool {
    #[cfg(windows)]
    return crossterm::ansi_support::supports_ansi();
    #[cfg(not(windows))]
    true
}

// CrosstermBackend owns its writer. Share one reusable buffer with the
// frame publisher on the UI thread. On legacy Windows, Crossterm interleaves
// text with direct console calls, so its flushes must take effect immediately.
#[derive(Clone)]
struct FrameBytes(Option<Rc<RefCell<Vec<u8>>>>);

impl Write for FrameBytes {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if let Some(bytes) = &self.0 {
            bytes.borrow_mut().extend_from_slice(data);
            Ok(data.len())
        } else {
            io::stdout().write(data)
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.0.is_none() {
            io::stdout().flush()?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FrameResult {
    Painted(Rect),
    Retry,
    Hidden,
}

impl FrameBytes {
    fn publish(
        &self,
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
        if let Some(bytes) = &self.0 {
            output.write_all(&bytes.borrow())?;
            output.flush()?;
        }
        Ok(FrameResult::Painted(area))
    }
}

/// Shared fullscreen renderer for the station and Multipane.
pub struct FrameTerminal {
    terminal: Terminal<CrosstermBackend<FrameBytes>>,
    bytes: FrameBytes,
    output: Stdout,
    invalidated: bool,
}

impl FrameTerminal {
    pub fn new(output: Stdout) -> io::Result<Self> {
        let bytes = FrameBytes(ansi_output().then(Default::default));
        Ok(Self {
            terminal: Terminal::new(CrosstermBackend::new(bytes.clone()))?,
            bytes,
            output,
            invalidated: true,
        })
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
        if let Some(bytes) = &self.bytes.0 {
            bytes.borrow_mut().clear();
            self.terminal.backend_mut().queue(BeginSynchronizedUpdate)?;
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
        if self.bytes.0.is_some() {
            self.terminal.backend_mut().queue(EndSynchronizedUpdate)?;
        }

        // Ratatui swapped its buffers even if we discard a stale frame.
        // Invalidate its diff baseline before the next visible paint.
        let result = self
            .bytes
            .publish(area, self.size()?, &mut self.output.lock())?;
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
    fn flushes_are_deferred_and_stale_or_hidden_frames_never_escape() {
        let bytes = FrameBytes(Some(Default::default()));
        let mut writer = bytes.clone();
        let mut out = Vec::new();
        let area = Rect::new(0, 0, 180, 60);
        writer.write_all(b"clear").unwrap();
        writer.flush().unwrap();
        writer.write_all(b"paint").unwrap();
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
