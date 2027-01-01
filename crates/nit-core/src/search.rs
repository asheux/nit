use std::path::PathBuf;
use unicode_segmentation::UnicodeSegmentation;

#[derive(
    Copy, Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize, Default,
)]
pub enum SearchMode {
    #[default]
    Files,
    Content,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct SearchResultFile {
    pub rel_path: String,
    pub abs_path: PathBuf,
    pub score: i64,
    #[serde(skip)]
    pub matched_indices: Vec<usize>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct SearchResultMatch {
    pub rel_path: String,
    pub abs_path: PathBuf,
    pub line: usize,
    pub col: usize,
    pub snippet: String,
    pub match_start: usize,
    pub match_len: usize,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct FuzzySearchState {
    pub open: bool,
    /// Render the file picker inside NITTREE and preserve its selection on cancel.
    #[serde(skip)]
    pub in_tree: bool,
    /// Preserve popup filters when using the tree's independent visibility settings.
    #[serde(skip)]
    pub popup_filters: Option<(bool, bool)>,
    /// Rebuild the cached path index on the next query after directory changes.
    #[serde(skip)]
    pub index_revision: u64,
    pub mode: SearchMode,
    pub root: PathBuf,
    pub query: String,
    /// Byte boundary in the single-line query. None follows its end.
    #[serde(skip)]
    pub query_cursor: Option<usize>,
    pub selected: usize,
    pub scroll_offset: usize,
    pub show_hidden: bool,
    pub show_ignored: bool,
    pub indexing: bool,
    pub searching: bool,
    pub status_msg: String,
    /// Bumped on every open/close so async runners can detect a stale
    /// invocation and discard their pending results.
    #[serde(skip)]
    pub generation: u64,
    #[serde(skip)]
    pub file_results: Vec<SearchResultFile>,
    #[serde(skip)]
    pub match_results: Vec<SearchResultMatch>,
}

impl FuzzySearchState {
    pub fn open(&mut self, mode: SearchMode, root: PathBuf) {
        self.reset_transient();
        self.open = true;
        self.mode = mode;
        self.root = root;
        self.query.clear();
        self.status_msg = "Indexing…".into();
        self.indexing = true;
    }

    pub fn close(&mut self) {
        self.reset_transient();
        self.open = false;
        self.status_msg.clear();
    }

    pub fn cursor_byte(&self) -> usize {
        self.query_cursor
            .filter(|&i| self.query.is_char_boundary(i))
            .unwrap_or(self.query.len())
    }

    fn previous_boundary(&self) -> usize {
        self.query[..self.cursor_byte()]
            .grapheme_indices(true)
            .next_back()
            .map_or(0, |(i, _)| i)
    }

    fn next_boundary(&self) -> usize {
        let at = self.cursor_byte();
        at + self.query[at..].graphemes(true).next().map_or(0, str::len)
    }

    pub fn move_query_cursor(&mut self, right: bool) {
        self.query_cursor = Some(if right {
            self.next_boundary()
        } else {
            self.previous_boundary()
        });
    }

    pub fn insert_query(&mut self, text: &str) {
        let at = self.cursor_byte();
        self.query.insert_str(at, text);
        self.after_edit(at + text.len());
    }

    fn after_edit(&mut self, end: usize) {
        // Inserting or deleting text may join two adjacent graphemes.
        self.query_cursor = if end == self.query.len() {
            None
        } else {
            self.query
                .grapheme_indices(true)
                .find(|(i, _)| *i >= end)
                .map(|(i, _)| i)
        };
    }

    pub fn erase_query(&mut self, forward: bool, word: bool) -> bool {
        let at = self.cursor_byte();
        let (start, end) = if forward {
            (at, self.next_boundary())
        } else if word {
            let left = self.query[..at].trim_end();
            (
                left.trim_end_matches(|ch: char| !ch.is_whitespace()).len(),
                at,
            )
        } else {
            (self.previous_boundary(), at)
        };
        if start == end {
            return false;
        }
        self.query.replace_range(start..end, "");
        self.after_edit(start);
        true
    }

    pub fn invalidate_paths(&mut self) {
        self.index_revision = self.index_revision.wrapping_add(1);
    }

    fn reset_transient(&mut self) {
        if let Some((hidden, ignored)) = self.popup_filters.take() {
            self.show_hidden = hidden;
            self.show_ignored = ignored;
        }
        self.in_tree = false;
        self.query_cursor = None;
        self.selected = 0;
        self.scroll_offset = 0;
        self.indexing = false;
        self.searching = false;
        self.file_results.clear();
        self.match_results.clear();
        self.generation = self.generation.wrapping_add(1);
    }
}

#[test]
fn query_edits_keep_whole_graphemes_and_reset_on_reopen() {
    let mut search = FuzzySearchState::default();
    search.insert_query("src/👋🏾界");
    search.move_query_cursor(false);
    assert!(search.erase_query(false, false));
    assert_eq!(search.query, "src/界");
    search.insert_query("e\u{301}");
    assert!(search.erase_query(true, false));
    assert_eq!(search.query, "src/e\u{301}");
    search.move_query_cursor(false);
    assert_eq!(search.cursor_byte(), 4);
    search.close();
    search.open(SearchMode::Content, PathBuf::new());
    search.insert_query("one two");
    assert!(search.erase_query(false, true));
    assert_eq!(search.query, "one ");
    assert_eq!(search.cursor_byte(), 4);
}
