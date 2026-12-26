//! OS-shell PTY: spawn/read/write/resize/kill. T6 owns; T7 consumes the
//! public API only. One reader thread feeds a `vt100::Parser` behind an
//! `Arc<Mutex>`; the UI thread locks it per render and pushes keystrokes
//! through `encode_key`. cwd is caller-side policy so this module stays pure.

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Duration;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize as PtyDims};

/// Rows retained above the live grid for scrollback. Generous so a long build
/// log stays reachable by mouse-wheel; vt100 caps its history at this many rows.
const SCROLLBACK_LINES: usize = 10_000;
const MAX_TERMINAL_TITLE_CHARS: usize = 160;
const PARSE_BATCH_DELAY: Duration = Duration::from_millis(3);
const MAX_PARSE_BATCH_BYTES: usize = 256 * 1024;

#[derive(Default)]
pub struct TerminalMetadata {
    // A terminal reply must not keep the writer alive during shutdown.
    replies: std::sync::Weak<Sender<Vec<u8>>>,
    title: String,
}

impl vt100::Callbacks for TerminalMetadata {
    fn unhandled_csi(
        &mut self,
        screen: &mut vt100::Screen,
        first: Option<u8>,
        second: Option<u8>,
        params: &[&[u16]],
        command: char,
    ) {
        if command != 'n'
            || second.is_some()
            || params != [&[6u16][..]]
            || !matches!(first, None | Some(b'?'))
        {
            return;
        }
        if let Some(tx) = self.replies.upgrade() {
            let (row, col) = screen.cursor_position();
            let (height, width) = screen.size();
            let marker = if first.is_some() { "?" } else { "" };
            // At the right margin vt100 may have a pending wrap.
            let row = row.saturating_add(1).min(height);
            let col = col.saturating_add(1).min(width);
            let _ = tx.send(format!("\x1b[{marker}{row};{col}R").into_bytes());
        }
    }

    fn set_window_title(&mut self, _: &mut vt100::Screen, title: &[u8]) {
        self.title = String::from_utf8_lossy(title)
            .chars()
            .filter(|character| !character.is_control())
            .take(MAX_TERMINAL_TITLE_CHARS)
            .collect::<String>()
            .trim()
            .to_string();
    }
}

pub type TerminalParser = vt100::Parser<TerminalMetadata>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PtySize {
    pub rows: u16,
    pub cols: u16,
}

pub struct PtySession {
    launch_dir: PathBuf,
    master: Box<dyn MasterPty + Send>,
    child: Box<dyn Child + Send + Sync>,
    // PTY writes are handed to a dedicated thread (never written on the UI
    // thread) so a shell that stops draining its stdin can't stall nit's loop.
    writer_tx: Option<Arc<Sender<Vec<u8>>>>,
    writer_thread: Option<JoinHandle<()>>,
    parser: Arc<Mutex<TerminalParser>>,
    reader: Option<JoinHandle<()>>,
    parser_thread: Option<JoinHandle<()>>,
    exited: Arc<AtomicBool>,
    output_changed: Arc<AtomicBool>,
    size: Mutex<PtySize>,
}

impl PtySession {
    /// Spawn `$SHELL` (fallback `/bin/sh`; `%COMSPEC%` on Windows) in `cwd`.
    pub fn spawn(cwd: &Path, size: PtySize) -> io::Result<Self> {
        Self::spawn_program(&default_shell(), &[], cwd, size)
    }

    /// Spawn one shell command directly in the PTY without simulated input.
    pub(crate) fn spawn_shell_command(
        cwd: &Path,
        size: PtySize,
        command: &str,
    ) -> io::Result<Self> {
        let shell = default_shell();
        #[cfg(windows)]
        let args = ["/D", "/S", "/C", command];
        #[cfg(not(windows))]
        let args = ["-c", command];
        Self::spawn_program(&shell, &args, cwd, size)
    }

    /// Spawn an explicit program — used by tests to drive a deterministic
    /// command instead of an interactive shell.
    pub(crate) fn spawn_program(
        program: &str,
        args: &[&str],
        cwd: &Path,
        size: PtySize,
    ) -> io::Result<Self> {
        // portable-pty otherwise silently substitutes home for a missing
        // directory, including one removed after a saved session was loaded.
        if !cwd.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("expected an existing directory: {}", cwd.display()),
            ));
        }
        let pty_system = native_pty_system();
        let pair = pty_system.openpty(pty_dims(size)).map_err(to_io)?;
        let mut cmd = CommandBuilder::new(program);
        for arg in args {
            cmd.arg(arg);
        }
        cmd.cwd(cwd);
        // vt100 speaks xterm; advertising it keeps shell prompts/colours sane.
        cmd.env("TERM", "xterm-256color");
        let child = pair.slave.spawn_command(cmd).map_err(to_io)?;
        // Drop the slave handle so the master read sees EOF once the child dies.
        drop(pair.slave);
        let reader = pair.master.try_clone_reader().map_err(to_io)?;
        let writer = pair.master.take_writer().map_err(to_io)?;

        let (writer_tx, writer_rx) = mpsc::channel::<Vec<u8>>();
        let writer_tx = Arc::new(writer_tx);
        let parser = Arc::new(Mutex::new(TerminalParser::new_with_callbacks(
            size.rows,
            size.cols,
            SCROLLBACK_LINES,
            TerminalMetadata {
                replies: Arc::downgrade(&writer_tx),
                ..Default::default()
            },
        )));
        let exited = Arc::new(AtomicBool::new(false));
        let (parser_tx, parser_rx) = mpsc::channel::<Vec<u8>>();
        let reader = spawn_reader(reader, parser_tx);
        let output_changed = Arc::new(AtomicBool::new(false));
        let parser_thread = spawn_parser(
            parser_rx,
            parser.clone(),
            exited.clone(),
            output_changed.clone(),
        );
        let writer_thread = spawn_writer(writer, writer_rx);

        Ok(Self {
            launch_dir: cwd.to_owned(),
            master: pair.master,
            child,
            writer_tx: Some(writer_tx),
            writer_thread: Some(writer_thread),
            parser,
            reader: Some(reader),
            parser_thread: Some(parser_thread),
            exited,
            output_changed,
            size: Mutex::new(size),
        })
    }

    /// Directory used at spawn, independent of subsequent changes to a pane.
    pub(crate) fn launch_dir(&self) -> &Path {
        &self.launch_dir
    }

    /// Forward already-encoded operator bytes to the shell stdin.
    pub fn write_input(&self, bytes: &[u8]) -> io::Result<()> {
        // Typing snaps the viewport back to the live bottom, matching how a
        // real terminal behaves when you start typing while scrolled up.
        lock(&self.parser).screen_mut().set_scrollback(0);
        // Hand the bytes to the writer thread instead of writing here. A
        // blocking `write_all` on this (the UI/event-loop) thread would freeze
        // ALL of nit whenever the shell stops reading its stdin — e.g. a prompt
        // or program waiting on a terminal-query reply that the vt100 parser
        // never sends. The writer thread absorbs that block; bytes stay
        // FIFO-ordered and are never dropped.
        if let Some(tx) = self.writer_tx.as_ref() {
            let _ = tx.send(bytes.to_vec());
        }
        Ok(())
    }

    /// Paste `text` into the shell as one chunk, honouring the foreground
    /// program's bracketed-paste mode. See [`paste_bytes`].
    pub fn paste(&self, text: &str) -> io::Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        let bracketed = lock(&self.parser).screen().bracketed_paste();
        self.write_input(&paste_bytes(text, bracketed))
    }

    /// Scroll the viewport `lines` rows toward older output. vt100 clamps the
    /// offset to the oldest retained row, so over-scrolling is a no-op.
    pub fn scroll_up(&self, lines: usize) {
        let mut parser = lock(&self.parser);
        let offset = parser.screen().scrollback();
        parser
            .screen_mut()
            .set_scrollback(offset.saturating_add(lines));
    }

    /// Scroll the viewport `lines` rows toward the live bottom (offset 0).
    pub fn scroll_down(&self, lines: usize) {
        let mut parser = lock(&self.parser);
        let offset = parser.screen().scrollback();
        parser
            .screen_mut()
            .set_scrollback(offset.saturating_sub(lines));
    }

    /// Push winsize to the pty + parser on resize; no-op when unchanged so a
    /// per-tick caller can blindly resync without thrashing the slave.
    pub fn resize(&self, size: PtySize) -> io::Result<()> {
        resize_if_changed(&self.size, size, || {
            self.master.resize(pty_dims(size)).map_err(to_io)?;
            lock(&self.parser)
                .screen_mut()
                .set_size(size.rows, size.cols);
            Ok(())
        })
    }

    /// Lock the parsed screen grid for one render pass.
    pub fn screen(&self) -> MutexGuard<'_, TerminalParser> {
        lock(&self.parser)
    }

    /// Latest title published by the foreground terminal program via OSC 0/2.
    pub fn title(&self) -> Option<String> {
        let title = lock(&self.parser).callbacks().title.clone();
        (!title.is_empty()).then_some(title)
    }

    /// True once the child exited (reader EOF) — caller reverts pane / closes popup.
    pub fn has_exited(&self) -> bool {
        self.exited.load(Ordering::SeqCst)
    }

    pub(crate) fn take_output_changed(&self) -> bool {
        self.output_changed.swap(false, Ordering::AcqRel)
    }

    /// OS pid of the spawned shell, or `None` if the platform backend
    /// doesn't expose one. Used by the popup title bar to poll the
    /// shell's live cwd via sysinfo so `cd` updates the header.
    pub fn process_id(&self) -> Option<u32> {
        self.child.process_id()
    }

    /// Idempotent kill + helper-thread join. Called by `Drop` AND quit teardown.
    pub fn shutdown(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        // Close the writer channel so the writer thread's `recv()` returns; any
        // in-flight `write_all` already failed against the now-killed PTY. Join
        // both helper threads so rapid terminal open/close can't leak them.
        self.writer_tx.take();
        if let Some(handle) = self.writer_thread.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.reader.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.parser_thread.take() {
            let _ = handle.join();
        }
        self.exited.store(true, Ordering::SeqCst);
    }
}

impl Drop for PtySession {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn spawn_reader(mut reader: Box<dyn Read + Send>, parser_tx: Sender<Vec<u8>>) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) if parser_tx.send(buf[..n].to_vec()).is_err() => break,
                Ok(_) => {}
            }
        }
    })
}

/// Parse short PTY bursts under one lock so a renderer sees the old or new
/// frame, never the clear-screen chunk between them.
fn spawn_parser(
    parser_rx: Receiver<Vec<u8>>,
    parser: Arc<Mutex<TerminalParser>>,
    exited: Arc<AtomicBool>,
    output_changed: Arc<AtomicBool>,
) -> JoinHandle<()> {
    std::thread::spawn(move || {
        while let Ok(mut batch) = parser_rx.recv() {
            std::thread::sleep(PARSE_BATCH_DELAY);
            while batch.len() < MAX_PARSE_BATCH_BYTES {
                match parser_rx.try_recv() {
                    Ok(chunk) => batch.extend_from_slice(&chunk),
                    Err(_) => break,
                }
            }
            lock(&parser).process(&batch);
            output_changed.store(true, Ordering::Release);
        }
        exited.store(true, Ordering::SeqCst);
        output_changed.store(true, Ordering::Release);
    })
}

/// Drains operator keystrokes onto the PTY on a dedicated thread. The blocking
/// `write_all` lives here so a shell that has stopped reading its stdin stalls
/// only this thread, never nit's UI/event loop. Exits when the channel closes
/// (session shutdown) or the PTY write fails (child gone).
fn spawn_writer(mut writer: Box<dyn Write + Send>, rx: Receiver<Vec<u8>>) -> JoinHandle<()> {
    std::thread::spawn(move || {
        while let Ok(bytes) = rx.recv() {
            if writer
                .write_all(&bytes)
                .and_then(|()| writer.flush())
                .is_err()
            {
                break;
            }
        }
    })
}

/// Bytes to write for pasted `text`. Newlines become carriage returns, as a
/// real terminal does on paste, so a multi-line paste runs line by line. When
/// the foreground program turned on bracketed paste (DECSET 2004), the text is
/// wrapped in the `ESC [ 200 ~` / `ESC [ 201 ~` markers so shells and editors
/// treat it as one paste instead of typed keys.
pub fn paste_bytes(text: &str, bracketed: bool) -> Vec<u8> {
    let body = text.replace("\r\n", "\r").replace('\n', "\r");
    if !bracketed {
        return body.into_bytes();
    }
    let mut out = Vec::with_capacity(body.len() + 12);
    out.extend_from_slice(b"\x1b[200~");
    out.extend_from_slice(body.as_bytes());
    out.extend_from_slice(b"\x1b[201~");
    out
}

/// `Ctrl+\` toggles the chat pane to/from the terminal. Crossterm maps the
/// `0x1C` byte to `'\'` + CONTROL on legacy terminals; the raw C0 form is
/// matched too for terminals that deliver it directly.
pub fn is_terminal_toggle_key(key: &KeyEvent) -> bool {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    matches!(key.code, KeyCode::Char('\\') if ctrl) || matches!(key.code, KeyCode::Char('\u{1c}'))
}

/// The single crossterm-key → PTY-bytes encoder shared by T6 and T7. Returns
/// `None` for keys with no terminal byte sequence (the caller drops them).
pub fn encode_key(key: KeyEvent) -> Option<Vec<u8>> {
    encode_key_with_mode(key, false)
}

pub(crate) fn encode_session_key(key: KeyEvent, session: Option<&PtySession>) -> Option<Vec<u8>> {
    let application = matches!(
        key.code,
        KeyCode::Left | KeyCode::Right | KeyCode::Up | KeyCode::Down
    ) && session.is_some_and(|s| s.screen().screen().application_cursor());
    if application {
        encode_key_with_mode(key, true)
    } else {
        encode_key(key)
    }
}

fn encode_key_with_mode(key: KeyEvent, application: bool) -> Option<Vec<u8>> {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let base = match key.code {
        KeyCode::Char(c) => encode_char(c, ctrl)?,
        KeyCode::Enter => vec![b'\r'],
        KeyCode::Tab => vec![b'\t'],
        KeyCode::BackTab => b"\x1b[Z".to_vec(),
        KeyCode::Backspace => vec![0x7f],
        KeyCode::Esc => vec![0x1b],
        KeyCode::Left | KeyCode::Right | KeyCode::Up | KeyCode::Down => {
            let suffix = match key.code {
                KeyCode::Left => b'D',
                KeyCode::Right => b'C',
                KeyCode::Up => b'A',
                _ => b'B',
            };
            let modifier = 1
                + u8::from(key.modifiers.contains(KeyModifiers::SHIFT))
                + 2 * u8::from(alt)
                + 4 * u8::from(ctrl);
            return Some(if modifier == 1 {
                vec![0x1b, if application { b'O' } else { b'[' }, suffix]
            } else {
                vec![0x1b, b'[', b'1', b';', b'0' + modifier, suffix]
            });
        }
        KeyCode::Home => b"\x1b[H".to_vec(),
        KeyCode::End => b"\x1b[F".to_vec(),
        KeyCode::PageUp => b"\x1b[5~".to_vec(),
        KeyCode::PageDown => b"\x1b[6~".to_vec(),
        KeyCode::Delete => b"\x1b[3~".to_vec(),
        KeyCode::Insert => b"\x1b[2~".to_vec(),
        KeyCode::F(n) => function_key(n)?,
        _ => return None,
    };
    if alt {
        // Meta/Alt is the ESC prefix in xterm-style encodings.
        let mut out = Vec::with_capacity(base.len() + 1);
        out.push(0x1b);
        out.extend_from_slice(&base);
        Some(out)
    } else {
        Some(base)
    }
}

fn encode_char(c: char, ctrl: bool) -> Option<Vec<u8>> {
    if !ctrl {
        let mut buf = [0u8; 4];
        return Some(c.encode_utf8(&mut buf).as_bytes().to_vec());
    }
    let byte = match c {
        ' ' | '@' | '2' => 0x00,
        'a'..='z' => c as u8 - b'a' + 1,
        'A'..='Z' => c as u8 - b'A' + 1,
        '[' => 0x1b,
        '\\' => 0x1c,
        ']' => 0x1d,
        '^' | '6' => 0x1e,
        '_' | '/' | '?' => 0x1f,
        _ => return None,
    };
    Some(vec![byte])
}

fn function_key(n: u8) -> Option<Vec<u8>> {
    let seq: &[u8] = match n {
        1 => b"\x1bOP",
        2 => b"\x1bOQ",
        3 => b"\x1bOR",
        4 => b"\x1bOS",
        5 => b"\x1b[15~",
        6 => b"\x1b[17~",
        7 => b"\x1b[18~",
        8 => b"\x1b[19~",
        9 => b"\x1b[20~",
        10 => b"\x1b[21~",
        11 => b"\x1b[23~",
        12 => b"\x1b[24~",
        _ => return None,
    };
    Some(seq.to_vec())
}

fn default_shell() -> String {
    #[cfg(windows)]
    {
        std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".to_string())
    }
    #[cfg(not(windows))]
    {
        std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_string())
    }
}

fn resize_if_changed(
    current: &Mutex<PtySize>,
    requested: PtySize,
    apply: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let mut size = lock(current);
    if *size != requested {
        // Reconciliation retries the same size on the next tick if the PTY
        // refuses it. Cache only dimensions the terminal and parser applied.
        apply()?;
        *size = requested;
    }
    Ok(())
}

fn pty_dims(size: PtySize) -> PtyDims {
    PtyDims {
        rows: size.rows,
        cols: size.cols,
        pixel_width: 0,
        pixel_height: 0,
    }
}

// portable-pty surfaces `anyhow::Error`; staying generic keeps nit-tui off a
// direct anyhow dependency while still flattening to `io::Error`.
fn to_io<E: std::fmt::Display>(err: E) -> io::Error {
    io::Error::other(err.to_string())
}

// Poison recovery: a panicked render/reader thread must not wedge the PTY —
// the grid is plain data, so reusing the inner value is safe.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
#[path = "tests/pty.rs"]
mod tests;
