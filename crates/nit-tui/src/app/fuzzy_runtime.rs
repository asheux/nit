use std::path::{Path, PathBuf};

use nit_core::{AppState, Buffer, SearchMode};

use crate::{
    fuzzy_preview_runner::{PreviewModel, PreviewRunner},
    fuzzy_search_runner::{ContentSearchRunner, FileIndexRunner, FuzzyCommand, FuzzyMatcherRunner},
    theme::Theme,
};

use super::*;

pub(super) struct FuzzySearchRuntime {
    pub(super) indexer: FileIndexRunner,
    pub(super) fuzzy: FuzzyMatcherRunner,
    pub(super) content: ContentSearchRunner,
    pub(super) preview: PreviewRunner,

    pub(super) index_gen: u64,
    pub(super) file_gen: u64,
    pub(super) content_gen: u64,
    pub(super) preview_gen: u64,

    pub(super) indexed_count: Option<usize>,
    pub(super) index_filters: Option<(PathBuf, bool, bool, u64)>,

    pub(super) preview_model: Option<PreviewModel>,
    pub(super) preview_error: Option<String>,
    pub(super) last_preview_key: Option<PreviewKey>,
    pub(super) preview_view: fuzzy_search_popup::PreviewView,
    pub(super) last_open: bool,
    pub(super) pending_frame: Option<Instant>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PreviewKey {
    pub(super) mode: SearchMode,
    pub(super) path: PathBuf,
    pub(super) line_hint: usize,
    pub(super) query: String,
}

impl FuzzySearchRuntime {
    pub(super) fn new(theme: &Theme, highlight: nit_core::HighlightConfig) -> Self {
        let indexer = FileIndexRunner::spawn();
        let content = ContentSearchRunner::spawn(&indexer);
        Self {
            indexer,
            fuzzy: FuzzyMatcherRunner::spawn(),
            content,
            preview: PreviewRunner::spawn(theme.clone(), highlight),
            index_gen: 0,
            file_gen: 0,
            content_gen: 0,
            preview_gen: 0,
            indexed_count: None,
            index_filters: None,
            preview_model: None,
            preview_error: None,
            last_preview_key: None,
            preview_view: Default::default(),
            last_open: false,
            pending_frame: None,
        }
    }

    pub(super) fn shutdown(&mut self) {
        self.content.cancel();
        self.indexer.shutdown();
        self.content.shutdown();
        self.fuzzy.shutdown();
        self.preview.shutdown();
    }

    pub(super) fn update_syntax_config(&self, highlight: nit_core::HighlightConfig) {
        self.preview.update_config(highlight);
    }

    pub(super) fn tick_open(&mut self, state: &mut AppState) {
        let open_now = state.fuzzy_search.open;
        if open_now == self.last_open {
            return;
        }
        self.last_open = open_now;
        if open_now {
            self.run_search_for_mode(state);
            return;
        }
        // Closing: bump generation counters so any in-flight responses are
        // ignored, drain status flags, and quickly cancel content search.
        self.file_gen = self.file_gen.wrapping_add(1);
        self.invalidate_preview();
        self.preview_view = Default::default();
        self.pending_frame = None;
        self.fuzzy.send(FuzzyCommand::Query {
            generation: 0,
            query: String::new(),
        });
        state.fuzzy_search.status_msg.clear();
        state.fuzzy_search.indexing = false;
        state.fuzzy_search.searching = false;
        self.cancel_content();
    }

    fn cancel_content(&mut self) {
        self.content_gen = self.content_gen.wrapping_add(1);
        self.content.cancel();
    }

    fn ensure_index(&mut self, state: &mut AppState) {
        let search = &mut state.fuzzy_search;
        // Also check the watcher revision when the picker stays open. Keys
        // arriving mid-build share that build instead of restarting it.
        if self
            .index_filters
            .as_ref()
            .is_some_and(|(root, hidden, ignored, revision)| {
                root == &search.root
                    && *hidden == search.show_hidden
                    && *ignored == search.show_ignored
                    && *revision == search.index_revision
            })
        {
            search.indexing = self.indexed_count.is_none();
            return;
        }
        self.index_filters = Some((
            search.root.clone(),
            search.show_hidden,
            search.show_ignored,
            search.index_revision,
        ));
        self.indexed_count = None;
        self.index_gen = self.index_gen.wrapping_add(1);
        state.fuzzy_search.indexing = true;
        state.fuzzy_search.status_msg = "Indexing…".into();
        self.preview_model = None;
        self.preview_view.reset_scroll();

        self.fuzzy.send(FuzzyCommand::ResetIndex {
            generation: self.index_gen,
            root: state.fuzzy_search.root.clone(),
        });
        self.indexer.build(
            self.index_gen,
            state.fuzzy_search.root.clone(),
            state.fuzzy_search.show_hidden,
            state.fuzzy_search.show_ignored,
        );
    }

    pub(super) fn switch_mode(&mut self, state: &mut AppState, mode: SearchMode) {
        if state.fuzzy_search.mode == mode {
            return;
        }
        state.fuzzy_search.in_tree = false;
        state.fuzzy_search.mode = mode;
        if mode == SearchMode::Files {
            self.cancel_content();
            state.fuzzy_search.match_results.clear();
        } else {
            self.fuzzy.send(FuzzyCommand::Query {
                generation: 0,
                query: String::new(),
            });
            state.fuzzy_search.file_results.clear();
        }
        self.run_search_for_mode(state);
    }

    pub(super) fn run_search_for_mode(&mut self, state: &mut AppState) {
        self.ensure_index(state);
        match state.fuzzy_search.mode {
            SearchMode::Files => self.run_file_query(state),
            SearchMode::Content => self.run_content_query(state),
        }
    }

    fn run_file_query(&mut self, state: &mut AppState) {
        self.invalidate_preview();
        self.file_gen = self.file_gen.wrapping_add(1);
        state.fuzzy_search.searching = true;
        state.fuzzy_search.status_msg = if state.fuzzy_search.indexing {
            "Indexing…"
        } else {
            "Searching…"
        }
        .into();
        state.fuzzy_search.file_results.clear();
        state.fuzzy_search.selected = 0;
        state.fuzzy_search.scroll_offset = 0;
        self.fuzzy.send(FuzzyCommand::Query {
            generation: self.file_gen,
            query: state.fuzzy_search.query.clone(),
        });
    }

    fn run_content_query(&mut self, state: &mut AppState) {
        self.invalidate_preview();
        state.fuzzy_search.match_results.clear();
        state.fuzzy_search.selected = 0;
        state.fuzzy_search.scroll_offset = 0;
        let query = state.fuzzy_search.query.trim().to_string();
        if query.is_empty() {
            state.fuzzy_search.searching = false;
            state.fuzzy_search.status_msg = "Case sensitive".into();
            self.cancel_content();
            return;
        }
        state.fuzzy_search.searching = true;
        state.fuzzy_search.status_msg = "Searching…".into();
        self.content_gen = self.content_gen.wrapping_add(1);
        self.content.search(
            self.content_gen,
            state.fuzzy_search.root.clone(),
            query,
            state.fuzzy_search.show_hidden,
            state.fuzzy_search.show_ignored,
        );
    }

    /// Let a fast result and its preview paint together instead of flashing
    /// an empty list for a whole frame. Input stays live and slow searches
    /// show progress. Repeated keys never push the deadline back.
    pub(super) fn paint_delay(&self, state: &AppState) -> Duration {
        let search = &state.fuzzy_search;
        if !search.open
            || self.preview_model.is_some()
            || self.preview_error.is_some()
            || !(search.searching || self.last_preview_key.is_some())
        {
            return Duration::ZERO;
        }
        self.pending_frame.map_or(Duration::ZERO, |start| {
            Duration::from_millis(8).saturating_sub(start.elapsed())
        })
    }

    pub(super) fn invalidate_preview(&mut self) {
        self.pending_frame.get_or_insert_with(Instant::now);
        self.preview.cancel();
        self.preview_gen = self.preview_gen.wrapping_add(1);
        self.preview_model = None;
        self.preview_error = None;
        self.last_preview_key = None;
        self.preview_view.reset_scroll();
    }

    pub(super) fn request_preview_for_selection(&mut self, state: &AppState) {
        if !state.fuzzy_search.open || state.fuzzy_search.in_tree {
            return;
        }
        let search = &state.fuzzy_search;
        let Some((path, line_hint, query)) = (match search.mode {
            SearchMode::Files => search
                .file_results
                .get(search.selected)
                .map(|file| (&file.abs_path, None, "")),
            SearchMode::Content => search
                .match_results
                .get(search.selected)
                .map(|hit| (&hit.abs_path, Some(hit.line), search.query.trim())),
        }) else {
            self.invalidate_preview();
            return;
        };
        // Most batches extend the list without changing the selected row.
        if self.last_preview_key.as_ref().is_some_and(|key| {
            key.mode == search.mode
                && key.path == *path
                && key.line_hint == line_hint.unwrap_or(0)
                && key.query == query
        }) {
            return;
        }
        let override_content = dirty_buffer_override(&state.buffers, path);
        self.invalidate_preview();
        self.last_preview_key = Some(PreviewKey {
            mode: search.mode,
            path: path.clone(),
            line_hint: line_hint.unwrap_or(0),
            query: query.into(),
        });
        self.preview.request(
            self.preview_gen,
            state.fuzzy_search.mode,
            path.clone(),
            line_hint,
            query.into(),
            override_content,
        );
    }
}

/// Live unsaved-buffer content for `path`, so previews reflect edits not disk.
pub(crate) fn dirty_buffer_override(buffers: &[Buffer], path: &Path) -> Option<String> {
    let target = std::cell::OnceCell::new();
    buffers.iter().find_map(|buf| {
        if !buf.is_dirty() {
            return None;
        }
        let buf_path = buf.path()?;
        // Skip filesystem lookups for clean buffers and direct path hits.
        let same = buf_path == path
            || target
                .get_or_init(|| path.canonicalize().ok())
                .as_ref()
                .is_some_and(|t| buf_path.canonicalize().is_ok_and(|b| b == *t));
        same.then(|| buf.content_as_string())
    })
}
