use std::collections::VecDeque;
use std::io::{self, BufRead, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crossbeam_channel::{unbounded, Receiver, Sender};
use nit_core::{HighlightConfig, HighlightEngine, SearchMode};
use nit_syntax::{HighlightRequest, LanguageId, LineSegment, SyntaxEngine, SyntaxManager};
use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::fuzzy_search_runner::Stamp;
use crate::theme::Theme;

const PREVIEW_LINES: usize = 240;
const PREVIEW_CONTEXT_BEFORE: usize = 80;
const PREVIEW_MAX_BYTES: usize = 256 * 1024;
const PREVIEW_MAX_LINE_BYTES: usize = 4 * 1024;
const PREVIEW_CACHE_CAP: usize = 16;
// A query alternating with every other byte can otherwise pin hundreds
// of thousands of tiny strings in a single entry.
const MAX_CACHED_SPANS: usize = 8192;
// Bound scans of a single huge line, including the part discarded after clipping.
// This covers the whole file for every hit the content search can return (5 MiB).
const PREVIEW_SCAN_LIMIT: u64 = 8 * 1024 * 1024;
const PLAIN_PREVIEW_AFTER: Duration = Duration::from_millis(6);
const HIGHLIGHT_WAIT: Duration = Duration::from_secs(1);
const TAB_WIDTH: usize = 4;

#[derive(Clone, Debug)]
pub struct PreviewModel {
    pub path: PathBuf,
    pub start_line: usize,
    pub anchor_line: usize,
    pub truncated: bool,
    pub lines: Arc<[Line<'static>]>,
}

pub enum PreviewCommand {
    Request {
        generation: u64,
        mode: SearchMode,
        path: PathBuf,
        line_hint: Option<usize>,
        query: String,
        /// Live dirty-buffer content for `path` when an open editor
        /// buffer matches the path and has unsaved edits. When
        /// `Some`, the preview reads from this string instead of
        /// re-reading the on-disk file — closes the stale-preview
        /// gap operators saw via Ctrl+F / Ctrl+P after edits.
        override_content: Option<String>,
    },
    UpdateConfig {
        config: HighlightConfig,
    },
    ClearCache,
    Shutdown,
}

pub enum PreviewEvent {
    Ready {
        generation: u64,
        model: PreviewModel,
    },
    Error {
        generation: u64,
        message: String,
    },
}

pub struct PreviewRunner {
    cmd_tx: Sender<PreviewCommand>,
    pub events: Receiver<PreviewEvent>,
    handle: Option<JoinHandle<()>>,
    active: Arc<AtomicU64>,
}

impl PreviewRunner {
    pub fn spawn(theme: Theme, config: HighlightConfig) -> Self {
        let (cmd_tx, cmd_rx) = unbounded();
        let (event_tx, event_rx) = unbounded();
        let active = Arc::new(AtomicU64::new(0));
        let latest = Arc::clone(&active);
        let handle = thread::Builder::new()
            .name("nit-search-preview".into())
            .spawn(move || preview_loop(cmd_rx, event_tx, theme, config, &latest))
            .expect("spawn preview runner");
        Self {
            cmd_tx,
            events: event_rx,
            handle: Some(handle),
            active,
        }
    }

    pub fn request(
        &self,
        generation: u64,
        mode: SearchMode,
        path: PathBuf,
        line_hint: Option<usize>,
        query: String,
        override_content: Option<String>,
    ) {
        self.active.store(generation, Ordering::Relaxed);
        let _ = self.cmd_tx.send(PreviewCommand::Request {
            generation,
            mode,
            path,
            line_hint,
            query,
            override_content,
        });
        self.wake();
    }

    fn wake(&self) {
        if let Some(handle) = &self.handle {
            handle.thread().unpark();
        }
    }

    pub fn cancel(&self) {
        self.active.fetch_add(1, Ordering::Relaxed);
        self.wake();
    }

    pub fn update_config(&self, config: HighlightConfig) {
        let _ = self.cmd_tx.send(PreviewCommand::UpdateConfig { config });
    }

    pub fn clear_cache(&self) {
        let _ = self.cmd_tx.send(PreviewCommand::ClearCache);
    }

    pub fn shutdown(&mut self) {
        self.cancel();
        let _ = self.cmd_tx.send(PreviewCommand::Shutdown);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

struct PendingRequest {
    generation: u64,
    mode: SearchMode,
    path: PathBuf,
    line_hint: Option<usize>,
    query: String,
    override_content: Option<String>,
}

struct Window {
    start_line: usize,
    lines: Vec<String>,
    clipped: bool,
    more_below: bool,
}

/// Query overlays change as the user types, but the file, syntax spans and
/// adjacent hits usually share the same source window. Keep those together.
struct CachedPreview {
    path: PathBuf,
    stamp: Option<Stamp>,
    window: Window,
    syntax: Vec<Vec<LineSegment>>,
    pending: Option<(u64, Instant)>,
    query: String,
    rendered: Arc<[Line<'static>]>,
}

impl CachedPreview {
    fn covers(&self, line: usize) -> bool {
        let window = &self.window;
        // Recenter before the hit reaches the edge, unless this is the
        // beginning/end of the file. Narrow the margin for byte-limited rows.
        let offset = line.saturating_sub(window.start_line);
        let len = window.lines.len().max(1);
        let margin = (len / 4).min(PREVIEW_CONTEXT_BEFORE / 2);
        line >= window.start_line
            && offset < len
            && (window.start_line == 1 || offset >= margin)
            && (!window.more_below || offset + margin < len)
    }

    fn render(
        &mut self,
        line: usize,
        query: &str,
        theme: &Theme,
        cancelled: &impl Fn() -> bool,
    ) -> Option<PreviewModel> {
        if self.rendered.is_empty() || self.query != query {
            self.rendered =
                stylize_lines(&self.window.lines, &self.syntax, query, theme, cancelled)?.into();
            self.query = query.to_owned();
        }
        Some(PreviewModel {
            path: self.path.clone(),
            start_line: self.window.start_line,
            anchor_line: line
                .saturating_sub(self.window.start_line)
                .min(self.rendered.len() - 1),
            truncated: self.window.clipped || self.window.start_line > 1 || self.window.more_below,
            lines: Arc::clone(&self.rendered),
        })
    }
}

struct PreviewWorker {
    theme: Theme,
    manager: SyntaxManager,
    version: u64,
    cache: VecDeque<CachedPreview>,
    events: Sender<PreviewEvent>,
}

fn preview_loop(
    cmd_rx: Receiver<PreviewCommand>,
    events: Sender<PreviewEvent>,
    theme: Theme,
    config: HighlightConfig,
    active: &AtomicU64,
) {
    let mut worker = PreviewWorker {
        theme,
        manager: SyntaxManager::new(to_syntax_config(config)),
        version: 0,
        cache: VecDeque::new(),
        events,
    };
    while let Ok(cmd) = cmd_rx.recv() {
        let mut latest = None;
        for cmd in std::iter::once(cmd).chain(cmd_rx.try_iter()) {
            match cmd {
                PreviewCommand::Request {
                    generation,
                    mode,
                    path,
                    line_hint,
                    query,
                    override_content,
                } => {
                    latest = Some(PendingRequest {
                        generation,
                        mode,
                        path,
                        line_hint,
                        query,
                        override_content,
                    });
                }
                PreviewCommand::UpdateConfig { config } => {
                    worker.manager.update_config(to_syntax_config(config));
                    worker.cache.clear();
                }
                PreviewCommand::ClearCache => worker.cache.clear(),
                PreviewCommand::Shutdown => return,
            }
        }
        if let Some(request) = latest {
            let generation = request.generation;
            let cancelled = || active.load(Ordering::Relaxed) != generation;
            if let Err(message) = worker.serve(request, &cancelled) {
                if !cancelled() {
                    let _ = worker.events.send(PreviewEvent::Error {
                        generation,
                        message,
                    });
                }
            }
        }
    }
}

impl PreviewWorker {
    fn serve(
        &mut self,
        request: PendingRequest,
        cancelled: &impl Fn() -> bool,
    ) -> Result<(), String> {
        let PendingRequest {
            generation,
            mode,
            path,
            line_hint,
            query,
            override_content,
        } = request;
        let (line, query) = match mode {
            SearchMode::Files => (1, ""),
            SearchMode::Content => (line_hint.unwrap_or(1).max(1), query.as_str()),
        };
        // Never serve or pin a dirty editor buffer under the on-disk key.
        let stamp = if override_content.is_none() {
            let metadata = std::fs::symlink_metadata(&path).map_err(|err| err.to_string())?;
            if !metadata.is_file() {
                return Err("Not a regular file".into());
            }
            Stamp::from_metadata(&metadata)
        } else {
            None
        };
        let cached = self
            .cache
            .iter()
            .position(|item| item.path == path)
            .and_then(|pos| self.cache.remove(pos))
            .filter(|item| stamp.is_some() && item.stamp == stamp && item.covers(line));
        let mut item = if let Some(item) = cached {
            item
        } else {
            let window = read_window(&path, override_content.as_deref(), line, query, cancelled)?;
            if cancelled() {
                return Ok(());
            }
            let mut item = CachedPreview {
                path,
                stamp,
                window,
                syntax: Vec::new(),
                pending: None,
                rendered: Arc::default(),
                query: String::new(),
            };
            self.schedule_highlights(&mut item);
            item
        };
        // All previews share a single syntax buffer. A newer submission for
        // another file supersedes any unfinished parse for this window.
        if item
            .pending
            .is_some_and(|(version, _)| version != self.version)
        {
            self.schedule_highlights(&mut item);
        }
        self.publish(&mut item, generation, line, query, cancelled);
        let spans = item
            .rendered
            .iter()
            .map(|row| row.spans.len())
            .sum::<usize>();
        // A clipped source line is windowed around one specific hit.
        if stamp.is_some() && !item.window.clipped && spans <= MAX_CACHED_SPANS {
            self.cache.push_front(item);
            self.cache.truncate(PREVIEW_CACHE_CAP);
        }
        Ok(())
    }

    fn publish(
        &mut self,
        item: &mut CachedPreview,
        generation: u64,
        line: usize,
        query: &str,
        cancelled: &impl Fn() -> bool,
    ) {
        let send = |item: &mut CachedPreview| {
            if let Some(model) = item.render(line, query, &self.theme, cancelled) {
                let _ = self.events.send(PreviewEvent::Ready { generation, model });
            }
        };
        let mut sent_plain = false;
        while let Some((version, start)) = item.pending {
            if cancelled() {
                return;
            }
            if let Some(snapshot) = self.manager.take_highlights(0, version) {
                item.syntax = snapshot.per_line;
                item.pending = None;
                item.rendered = Arc::default();
                break;
            }
            // A cold grammar can take many frames. Publish readable text
            // first, then upgrade the same generation in place. Keep the
            // in-flight job if the user moves to the next hit in this file.
            if start.elapsed() >= PLAIN_PREVIEW_AFTER && !sent_plain {
                send(item);
                sent_plain = true;
            }
            if start.elapsed() >= HIGHLIGHT_WAIT {
                item.pending = None;
                return;
            }
            thread::park_timeout(Duration::from_millis(1));
        }
        if !cancelled() {
            send(item);
        }
    }

    fn schedule_highlights(&mut self, item: &mut CachedPreview) {
        let lines = &item.window.lines;
        let config = self.manager.config();
        if !config.enabled || config.engine == nit_syntax::EngineKind::Plain || lines.is_empty() {
            return;
        }
        let first = (item.window.start_line == 1).then(|| lines[0].as_str());
        let language = self.manager.detect_language(Some(&item.path), first, None);
        if language == LanguageId::PlainText {
            return;
        }
        let text = lines.join("\n");
        if text.len() > config.max_file_bytes {
            return;
        }
        self.version = self.version.wrapping_add(1);
        self.manager.schedule_rehighlight(HighlightRequest {
            buffer_id: 0,
            version: self.version,
            language,
            text,
            edits: Vec::new(),
            full_reparse: true,
            max_spans_per_line: config.max_spans_per_line,
            viewport: None,
        });
        item.pending = Some((self.version, Instant::now()));
    }
}

fn read_window(
    path: &Path,
    content: Option<&str>,
    line: usize,
    query: &str,
    cancelled: &impl Fn() -> bool,
) -> Result<Window, String> {
    let result = if let Some(content) = content {
        read_lines(content.as_bytes(), line, query, cancelled)
    } else {
        let file = std::fs::File::open(path).map_err(|err| err.to_string())?;
        read_lines(
            io::BufReader::new(file.take(PREVIEW_SCAN_LIMIT)),
            line,
            query,
            cancelled,
        )
    };
    result.map_err(|err| err.to_string())
}

/// Use identical UTF-8, CRLF, byte and line limits for the editor and disk.
/// Skip the prefix without allocating a String for each preceding source line.
fn read_lines(
    mut reader: impl BufRead,
    line: usize,
    query: &str,
    cancelled: &impl Fn() -> bool,
) -> io::Result<Window> {
    let binary = || io::Error::new(io::ErrorKind::InvalidData, "Binary file");
    let head = reader.fill_buf()?;
    if head[..head.len().min(8192)].contains(&0) {
        return Err(binary());
    }
    let mut start = line.saturating_sub(PREVIEW_CONTEXT_BEFORE).max(1);
    for _ in 1..start {
        if cancelled() || reader.skip_until(b'\n')? == 0 {
            return Err(io::Error::other("Preview line unavailable"));
        }
    }
    let mut lines = VecDeque::with_capacity(PREVIEW_LINES);
    let mut buf = Vec::new();
    let mut bytes = 0usize;
    let mut clipped = false;
    let mut more_below = false;
    while lines.len() < PREVIEW_LINES && !cancelled() {
        buf.clear();
        // Two extra bytes disambiguate an exactly full CRLF-terminated line.
        let anchor = start + lines.len() == line && !query.is_empty();
        // Only the selected row may need a deeper search for a late match.
        let limit = if anchor {
            PREVIEW_SCAN_LIMIT as usize
        } else {
            PREVIEW_MAX_LINE_BYTES + 2
        };
        if reader
            .by_ref()
            .take(limit as u64)
            .read_until(b'\n', &mut buf)?
            == 0
        {
            break;
        }
        if buf.last() == Some(&b'\n') {
            buf.pop();
            if buf.last() == Some(&b'\r') {
                buf.pop();
            }
        } else if buf.len() == limit {
            reader.skip_until(b'\n')?;
        }
        clipped |= buf.len() > PREVIEW_MAX_LINE_BYTES;
        let text = line_excerpt(&buf, if anchor { query } else { "" })?;
        // A run of long lines above a match must not consume its byte budget.
        if start + lines.len() <= line {
            while bytes + text.len() > PREVIEW_MAX_BYTES / 2 {
                let removed: String = lines.pop_front().expect("one line fits");
                bytes -= removed.len();
                start += 1;
            }
        }
        bytes += text.len();
        if bytes > PREVIEW_MAX_BYTES {
            more_below = true;
            break;
        }
        lines.push_back(text);
    }
    more_below |= !reader.fill_buf()?.is_empty();
    Ok(Window {
        start_line: start,
        lines: lines.into(),
        clipped,
        more_below,
    })
}

fn line_excerpt(buf: &[u8], query: &str) -> io::Result<String> {
    let text = match std::str::from_utf8(buf) {
        Ok(text) => text,
        Err(err) if buf.len() > PREVIEW_MAX_LINE_BYTES && err.error_len().is_none() => {
            std::str::from_utf8(&buf[..err.valid_up_to()]).expect("valid prefix")
        }
        Err(_) => return Err(io::Error::new(io::ErrorKind::InvalidData, "Binary file")),
    };
    if text.len() <= PREVIEW_MAX_LINE_BYTES {
        return Ok(text.to_owned());
    }
    let mut start = 0;
    let mut result = String::new();
    if !query.is_empty() {
        if let Some(pos) = text
            .find(query)
            .filter(|pos| pos + query.len() > PREVIEW_MAX_LINE_BYTES)
        {
            // Keep preceding context for the wrapped preview, including
            // wide text, while reserving room for the hit and ellipsis.
            let room = PREVIEW_MAX_LINE_BYTES.saturating_sub(query.len() + '…'.len_utf8());
            start = text[..pos]
                .grapheme_indices(true)
                .rev()
                .take(160)
                .take_while(|(byte, _)| pos - byte <= room)
                .last()
                .map_or(pos, |(byte, _)| byte);
            if start > 0 {
                result.push('…');
            }
        }
    }
    let mut end = (start + PREVIEW_MAX_LINE_BYTES - result.len()).min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    result.push_str(&text[start..end]);
    Ok(result)
}

fn stylize_lines(
    lines: &[String],
    syntax: &[Vec<LineSegment>],
    query: &str,
    theme: &Theme,
    cancelled: &impl Fn() -> bool,
) -> Option<Vec<Line<'static>>> {
    let mut output = Vec::with_capacity(lines.len().max(1));
    let mut styles = Vec::new();
    for (idx, line) in lines.iter().enumerate() {
        if cancelled() {
            return None;
        }
        let segments = syntax.get(idx).map(Vec::as_slice).unwrap_or_default();
        let base = Style::default().fg(theme.foreground);
        if segments.is_empty()
            && (query.is_empty() || !line.contains(query))
            && !line.chars().any(char::is_control)
        {
            output.push(Line::from(Span::styled(line.clone(), base)));
            continue;
        }
        // Both tree-sitter and match_indices supply byte offsets. Paint one
        // reusable row, then split spans only at whole grapheme boundaries.
        styles.clear();
        styles.resize(line.len(), base);
        for seg in segments {
            let end = seg.end.min(line.len());
            if seg.start < end {
                styles[seg.start..end].fill(theme.highlight_style(seg.group));
            }
        }
        if !query.is_empty() {
            for (start, _) in line.match_indices(query) {
                for style in &mut styles[start..start + query.len()] {
                    *style = style
                        .bg(theme.selection_bg)
                        .add_modifier(Modifier::UNDERLINED | Modifier::BOLD);
                }
            }
        }
        output.push(styled_line(line, &styles, base));
    }
    if output.is_empty() {
        output.push(Line::default());
    }
    Some(output)
}

fn styled_line(line: &str, styles: &[Style], base: Style) -> Line<'static> {
    let mut spans = Vec::new();
    let mut previous = base;
    let mut buf = String::new();
    let tabs = line.contains('\t');
    let mut col = 0;
    let mut append = |idx: usize, grapheme: &str| {
        let style = if grapheme.len() > 1 {
            // A search can begin inside a combining character sequence.
            styles[idx..idx + grapheme.len()]
                .iter()
                .copied()
                .find(|s| s.add_modifier.contains(Modifier::UNDERLINED))
                .unwrap_or(styles[idx])
        } else {
            styles[idx]
        };
        if previous != style {
            if !buf.is_empty() {
                spans.push(Span::styled(std::mem::take(&mut buf), previous));
            }
            previous = style;
        }
        if grapheme == "\t" {
            let n = TAB_WIDTH - col % TAB_WIDTH;
            buf.extend(std::iter::repeat_n(' ', n));
            col += n;
        } else if grapheme.chars().next().is_some_and(char::is_control) {
            buf.push('�');
            col += 1;
        } else {
            buf.push_str(grapheme);
            if tabs {
                col += grapheme.width();
            }
        }
    };
    if line.is_ascii() {
        for idx in 0..line.len() {
            append(idx, &line[idx..idx + 1]);
        }
    } else {
        for (idx, grapheme) in line.grapheme_indices(true) {
            append(idx, grapheme);
        }
    }
    if !buf.is_empty() {
        spans.push(Span::styled(buf, previous));
    }
    Line::from(spans)
}

fn to_syntax_config(config: HighlightConfig) -> nit_syntax::SyntaxConfig {
    let engine = match config.engine {
        HighlightEngine::TreeSitter => nit_syntax::EngineKind::TreeSitter,
        HighlightEngine::Plain => nit_syntax::EngineKind::Plain,
    };
    nit_syntax::SyntaxConfig {
        enabled: config.enabled,
        engine,
        debounce_ms: config.debounce_ms,
        max_file_bytes: config.max_file_bytes,
        max_spans_per_line: config.max_spans_per_line,
    }
}

#[cfg(test)]
#[path = "tests/fuzzy_preview_runner.rs"]
mod tests;

#[cfg(test)]
#[path = "tests/fuzzy_preview.rs"]
mod preview_tests;
