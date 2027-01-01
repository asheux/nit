use std::io::{self, Stdout};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};

use crossterm::{
    cursor::{SetCursorStyle, Show},
    event::{
        DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
        KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
    },
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use ctrlc::Error as CtrlcError;

mod appearance;

#[derive(Default)]
pub(super) struct TerminalState {
    active: bool,
    raw_mode: bool,
    alternate_screen: bool,
    keyboard_flags_pushed: bool,
    mouse_capture: bool,
    bracketed_paste: bool,
    cursor_hidden: bool,
    appearance: appearance::Saved,
}

impl TerminalState {
    fn set_keyboard_enhancement(&mut self, stdout: &mut impl io::Write, enabled: bool) {
        if !self.active || self.keyboard_flags_pushed == enabled {
            return;
        }
        let result = if enabled {
            let flags = KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
                | KeyboardEnhancementFlags::REPORT_EVENT_TYPES
                | KeyboardEnhancementFlags::REPORT_ALTERNATE_KEYS
                | KeyboardEnhancementFlags::REPORT_ALL_KEYS_AS_ESCAPE_CODES;
            execute!(stdout, PushKeyboardEnhancementFlags(flags))
        } else {
            execute!(stdout, PopKeyboardEnhancementFlags)
        };
        if result.is_ok() {
            self.keyboard_flags_pushed = enabled;
        }
    }

    pub(super) fn restore(&mut self) {
        if !self.active {
            return;
        }
        let mut stdout = io::stdout().lock();
        if super::frame_output::ansi_output() {
            let _ = execute!(stdout, crossterm::terminal::EndSynchronizedUpdate);
        }
        self.set_keyboard_enhancement(&mut stdout, false);
        self.appearance.restore(&mut stdout);
        if self.mouse_capture {
            let _ = execute!(stdout, DisableMouseCapture);
        }
        if self.bracketed_paste {
            let _ = execute!(stdout, DisableBracketedPaste);
        }
        let _ = execute!(stdout, SetCursorStyle::DefaultUserShape);
        if self.cursor_hidden {
            let _ = execute!(stdout, Show);
        }
        if self.alternate_screen {
            // Leaving restores the original screen. Clearing first can
            // copy the last frame into the user's scrollback in iTerm2.
            let _ = execute!(
                stdout,
                crossterm::terminal::EnableLineWrap,
                LeaveAlternateScreen
            );
        }
        if self.raw_mode {
            let _ = disable_raw_mode();
        }
        self.active = false;
    }
}

/// Keep enhanced input inside the lifetime of the sole terminal reader.
/// On an I/O error this drops before UiEvents, just as on normal shutdown.
pub(crate) struct KeyboardSession {
    state: Weak<Mutex<TerminalState>>,
    enabled: bool,
}

impl KeyboardSession {
    pub(super) fn start(state: Weak<Mutex<TerminalState>>) -> Self {
        let mut session = Self {
            state,
            enabled: false,
        };
        session.set_enabled(true);
        session
    }

    fn set_enabled(&mut self, enabled: bool) {
        if self.enabled == enabled {
            return;
        }
        self.enabled = enabled;
        if let Some(state) = self.state.upgrade() {
            if let Ok(mut state) = state.lock() {
                state.set_keyboard_enhancement(&mut io::stdout().lock(), enabled);
            }
        }
    }

    pub(super) fn sync(&mut self, prompt: Option<nit_core::Prompt>, approval_visible: bool) {
        // Stop requesting key-up reports before the user presses Y. A
        // release can otherwise land at the shell after the reader exits.
        // Resume repeat detection on cancellation or a provider approval.
        self.set_enabled(approval_visible || prompt != Some(nit_core::Prompt::ConfirmQuit));
    }
}

impl Drop for KeyboardSession {
    fn drop(&mut self) {
        self.set_enabled(false);
    }
}

pub(super) struct TerminalGuard {
    state: Arc<Mutex<TerminalState>>,
}

impl TerminalGuard {
    pub(super) fn activate() -> io::Result<(Self, Stdout)> {
        enable_raw_mode()?;
        let mut stdout = io::stdout();
        if let Err(err) = execute!(stdout, EnterAlternateScreen) {
            let _ = disable_raw_mode();
            return Err(err);
        }
        // A narrower host can otherwise reflow stale columns into the next row.
        if let Err(error) = execute!(stdout, crossterm::terminal::DisableLineWrap) {
            let _ = execute!(
                stdout,
                crossterm::terminal::EnableLineWrap,
                LeaveAlternateScreen
            );
            let _ = disable_raw_mode();
            return Err(error);
        }
        let state = TerminalState {
            active: true,
            raw_mode: true,
            alternate_screen: true,
            ..TerminalState::default()
        };
        Ok((
            Self {
                state: Arc::new(Mutex::new(state)),
            },
            stdout,
        ))
    }

    pub(super) fn weak_state(&self) -> Weak<Mutex<TerminalState>> {
        Arc::downgrade(&self.state)
    }

    pub(super) fn apply_appearance(
        &self,
        stdout: &mut Stdout,
        root: &Path,
        theme: &crate::theme::Theme,
    ) {
        use std::io::IsTerminal;

        if !stdout.is_terminal() || !super::frame_output::ansi_output() {
            return;
        }
        if let Some(style) = appearance::Style::detect() {
            if let Ok(mut state) = self.state.lock() {
                if let Err(err) = state.appearance.apply(stdout, style, root, theme) {
                    state.appearance.restore(stdout);
                    tracing::warn!("Could not set terminal appearance: {err}");
                }
            }
        }
    }

    pub(super) fn enable_mouse_capture(&self, stdout: &mut Stdout) -> io::Result<()> {
        execute!(stdout, EnableMouseCapture)?;
        if let Ok(mut state) = self.state.lock() {
            state.mouse_capture = true;
        }
        Ok(())
    }

    pub(super) fn enable_bracketed_paste(&self, stdout: &mut Stdout) -> io::Result<()> {
        execute!(stdout, EnableBracketedPaste)?;
        if let Ok(mut state) = self.state.lock() {
            state.bracketed_paste = true;
        }
        Ok(())
    }

    pub(super) fn mark_cursor_hidden(&self, hidden: bool) {
        if let Ok(mut state) = self.state.lock() {
            state.cursor_hidden = hidden;
        }
    }

    pub(super) fn restore(&self) {
        if let Ok(mut state) = self.state.lock() {
            state.restore();
        }
    }

    pub(super) fn install_sigint_handler(&self) -> Result<(), CtrlcError> {
        let weak = Arc::downgrade(&self.state);
        ctrlc::set_handler(move || {
            if let Some(state) = weak.upgrade() {
                if let Ok(mut state) = state.lock() {
                    // A frame can finish while this handler is restoring the
                    // shell. Serialize cleanup with publication and keep the
                    // lock until exit so no new frame can follow it.
                    let _output = io::stdout().lock();
                    state.restore();
                    std::process::exit(130);
                }
            }
            std::process::exit(130);
        })
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        self.restore();
    }
}

pub(super) fn install_terminal_panic_hook(state: Weak<Mutex<TerminalState>>) {
    let owner = std::thread::current().id();
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // A worker may unwind while the UI keeps drawing. Only the UI
        // owner (or a process-wide abort) should leave the alternate screen.
        if std::thread::current().id() == owner || cfg!(panic = "abort") {
            if let Some(state) = state.upgrade() {
                if let Ok(mut state) = state.try_lock() {
                    state.restore();
                }
            }
        }
        previous(info);
    }));
}

// Shells out to `git show HEAD:<relpath>` so the diff overlay can compare the
// on-disk buffer against the committed version. Returns `None` whenever the
// file isn't tracked, git is missing, or the resolution fails for any reason —
// callers just fall back to "no diff".
pub(super) fn git_head_content(path: &Path) -> Option<String> {
    use std::process::Command;
    let mut revision = std::ffi::OsString::from("HEAD:./");
    revision.push(path.file_name()?);
    let output = Command::new("git")
        .arg("show")
        .arg(revision)
        .current_dir(path.parent()?)
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8(output.stdout).ok())
        .flatten()
}
