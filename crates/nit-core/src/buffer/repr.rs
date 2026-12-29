use ropey::Rope;
use std::path::PathBuf;
use unicode_segmentation::UnicodeSegmentation;

use crate::cursor::Cursor;
use crate::viewport::Viewport;

use super::diff;
use super::types::{BufferEdit, LineDiffStatus};
use super::undo_log::UndoLog;

fn next_document_id() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Buffer {
    #[serde(skip, default = "next_document_id")]
    document_id: u64,
    pub(super) name: String,
    pub(super) path: Option<PathBuf>,
    /// None until this path has had a saved or loaded disk snapshot.
    #[serde(skip)]
    pub(crate) disk_present: Option<bool>,
    #[serde(skip)]
    pub(super) rope: Rope,
    #[serde(skip)]
    pub(super) saved_rope: Rope,
    #[serde(skip)]
    pub(super) undo_log: UndoLog,
    #[serde(skip)]
    pub(super) pending_edits: Vec<BufferEdit>,
    #[serde(skip)]
    pub(super) full_reparse: bool,
    #[serde(skip)]
    pub(super) version: u64,
    #[serde(skip)]
    pub(super) selection_anchor: Option<usize>,
    pub cursor: Cursor,
    pub viewport: Viewport,
    #[serde(skip)]
    pub(super) tab_width: Option<u8>,
    #[serde(skip)]
    pub(super) wrap_offset: Option<usize>,
    #[serde(skip)]
    pub(super) table_index: std::sync::OnceLock<super::markdown::TableIndex>,
    pub(super) dirty: bool,
    #[serde(skip)]
    pub(super) base_line_hashes: Vec<u64>,
    #[serde(skip)]
    pub(super) current_line_hashes: Vec<u64>,
    #[serde(skip)]
    pub(super) changed_lines: Option<std::ops::RangeInclusive<usize>>,
    #[serde(skip)]
    pub(super) diff_status: Vec<LineDiffStatus>,
    #[serde(skip)]
    pub(super) diff_version: u64,
}

impl Buffer {
    pub fn new(name: impl Into<String>, content: Rope, path: Option<PathBuf>) -> Self {
        let base_line_hashes = diff::rope_line_hashes(&content);
        Self {
            document_id: next_document_id(),
            name: name.into(),
            disk_present: path.as_ref().map(|_| true),
            path,
            saved_rope: content.clone(),
            rope: content,
            undo_log: UndoLog::new(),
            pending_edits: Vec::new(),
            full_reparse: false,
            version: 0,
            selection_anchor: None,
            cursor: Cursor::default(),
            viewport: Viewport::default(),
            tab_width: None,
            wrap_offset: None,
            table_index: Default::default(),
            dirty: false,
            current_line_hashes: base_line_hashes.clone(),
            changed_lines: None,
            base_line_hashes,
            diff_status: Vec::new(),
            diff_version: u64::MAX,
        }
    }

    pub fn empty(name: impl Into<String>, path: Option<PathBuf>) -> Self {
        let mut buffer = Self::new(name, Rope::new(), path);
        buffer.disk_present = None;
        buffer
    }

    pub fn from_str(name: impl Into<String>, content: &str, path: Option<PathBuf>) -> Self {
        Self::new(name, Rope::from_str(content), path)
    }

    pub fn first_line(&self) -> Option<String> {
        if self.rope.len_lines() == 0 {
            return None;
        }
        let mut line = self.rope.line(0).to_string();
        if line.ends_with('\n') {
            line.pop();
            if line.ends_with('\r') {
                line.pop();
            }
        }
        Some(line)
    }

    /// Runtime identity survives edits and moves between buffer slots.
    pub fn document_id(&self) -> u64 {
        self.document_id
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn path(&self) -> Option<&PathBuf> {
        self.path.as_ref()
    }
    pub fn is_missing_on_disk(&self) -> bool {
        self.disk_present == Some(false)
    }
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }
    pub fn version(&self) -> u64 {
        self.version
    }
    pub fn bytes_len(&self) -> usize {
        self.rope.len_bytes()
    }
    pub fn lines_len(&self) -> usize {
        self.rope.len_lines()
    }
    pub fn content_as_string(&self) -> String {
        self.rope.to_string()
    }
    pub fn grapheme_width_at_line(&self, line: usize) -> usize {
        self.line_as_string(line).graphemes(true).count()
    }
    pub fn line_as_string(&self, line: usize) -> String {
        if line >= self.rope.len_lines() {
            return String::new();
        }
        self.rope.line(line).to_string()
    }
    pub fn line_char_start(&self, line: usize) -> usize {
        self.rope.line_to_char(line)
    }
    pub fn line_char_end(&self, line: usize) -> usize {
        if line + 1 < self.rope.len_lines() {
            self.rope.line_to_char(line + 1)
        } else {
            self.rope.len_chars()
        }
    }
    pub fn peek_char_at_cursor(&self) -> Option<char> {
        let idx = self.char_index();
        (idx < self.rope.len_chars()).then(|| self.rope.char(idx))
    }
    pub fn peek_char_before_cursor(&self) -> Option<char> {
        let idx = self.char_index();
        (idx > 0).then(|| self.rope.char(idx - 1))
    }
    pub fn set_path(&mut self, path: PathBuf) {
        let markdown = self.is_markdown();
        self.disk_present = None;
        self.path = Some(path);
        self.reflow_after_rename(markdown);
    }
    /// Retarget the same document without resetting the saved text or undo log.
    pub fn follow_rename(&mut self, path: PathBuf) {
        let markdown = self.is_markdown();
        if let Some(name) = path.file_name() {
            self.name = name.to_string_lossy().into_owned();
        }
        self.path = Some(path);
        // A previous watcher tick may have observed the old name disappear.
        self.disk_present = Some(true);
        self.record_full_reparse();
        self.reflow_after_rename(markdown);
    }
    pub fn set_viewport_size(&mut self, height: usize, width: usize) {
        if self.viewport.width != width {
            self.clear_table_widths();
        }
        self.viewport.height = height;
        self.viewport.width = width;
    }
    pub fn line_char_len(&self, line: usize) -> usize {
        if line >= self.rope.len_lines() {
            return 0;
        }
        let slice = self.rope.line(line);
        let mut len = slice.len_chars();
        // Strip the trailing newline so col == 0..line_char_len reflects
        // visible character width (vim semantics).
        if len > 0 && slice.char(len - 1) == '\n' {
            len -= 1;
            if len > 0 && slice.char(len - 1) == '\r' {
                len -= 1;
            }
        }
        len
    }
    /// Use the local terminator, falling back to the previous line at EOF.
    /// The saved snapshot retains the convention if all breaks were deleted.
    pub fn line_ending(&self) -> &'static str {
        let line = self.clamped_cursor_line();
        let (rope, end) = if self.rope.len_lines() > 1 {
            let next = (line + 1).min(self.rope.len_lines() - 1);
            (&self.rope, self.rope.line_to_char(next))
        } else if self.saved_rope.len_lines() > 1 {
            (&self.saved_rope, self.saved_rope.line_to_char(1))
        } else {
            return "\n";
        };
        if end >= 2 && rope.char(end - 2) == '\r' && rope.char(end - 1) == '\n' {
            "\r\n"
        } else {
            "\n"
        }
    }
    pub(in crate::buffer) fn char_index(&self) -> usize {
        let line_start = self.rope.line_to_char(self.cursor.line);
        let col = self.cursor.col.min(self.line_char_len(self.cursor.line));
        line_start + col
    }
    pub(in crate::buffer) fn clamp_col(&mut self) {
        let len = self.line_char_len(self.cursor.line);
        // Strict `>`: cursor may sit one past last char during `append`.
        if self.cursor.col > len {
            self.cursor.col = len;
        }
    }
    pub(in crate::buffer) fn is_line_blank(&self, line: usize) -> bool {
        if line >= self.rope.len_lines() {
            return true;
        }
        let text = self.rope.line(line).to_string();
        text.trim_end_matches('\n').trim().is_empty()
    }
    pub(in crate::buffer) fn clamped_cursor_line(&self) -> usize {
        self.cursor
            .line
            .min(self.rope.len_lines().saturating_sub(1))
    }
}
