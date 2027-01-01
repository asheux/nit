use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChangedFile {
    pub path: PathBuf,
    pub index: char,
    pub worktree: char,
}

impl ChangedFile {
    /// Unmerged porcelain XY combinations include both-added and both-deleted.
    pub fn conflicted(&self) -> bool {
        self.index == 'U'
            || self.worktree == 'U'
            || matches!((self.index, self.worktree), ('A', 'A') | ('D', 'D'))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewCommit {
    pub id: String,
    pub subject: String,
    pub author: String,
    pub date: String,
}

#[derive(Clone, Debug, Default)]
pub struct ChangeReview {
    pub root: PathBuf,
    pub branch: String,
    pub upstream: Option<String>,
    pub ahead: usize,
    pub behind: usize,
    pub upstream_gone: bool,
    pub detached: bool,
    pub unborn: bool,
    pub commits: Vec<ReviewCommit>,
    pub preview_commit: Option<String>,
    pub history_patch_open: bool,
    /// Large commit patches are fetched one file at a time. Zero means
    /// the entire commit fits in the compact preview.
    pub commit_file_count: usize,
    pub commit_file: usize,
    pub file_list_limited: bool,
    pub patch_limited: bool,
    pub files: Vec<ChangedFile>,
    /// Auxiliary index into the last Git snapshot. Keep the porcelain order
    /// in `files` for Changes, but don't scan it for every visible tree row.
    pub file_by_path: std::collections::HashMap<PathBuf, usize>,
    pub selected: usize,
    pub scroll: usize,
    pub horizontal_scroll: u16,
    pub preview_generation: u64,
    pub preview: Vec<String>,
    /// Start row of each file in a commit patch. The first path is shown
    /// in the sticky heading, later paths also mark file transitions.
    pub preview_files: std::collections::BTreeMap<usize, String>,
    /// Original Git hunk headers, indexed by the displayed row for Follow up.
    pub hunks: std::collections::BTreeMap<usize, String>,
    /// Old and new source coordinates per preview row. Zero means absent.
    pub line_numbers: Vec<(usize, usize)>,
    pub preview_path: Option<PathBuf>,
    /// A staged deletion and an untracked copy can share a path.
    pub preview_untracked: bool,
    pub message: Option<String>,
    pub truncated: bool,
    pub refresh: bool,
}

impl ChangeReview {
    pub fn changed_file(&self, relative: &std::path::Path) -> Option<&ChangedFile> {
        if self.file_by_path.is_empty() {
            return self.files.iter().rev().find(|file| file.path == relative);
        }
        self.files
            .get(*self.file_by_path.get(relative)?)
            .filter(|file| file.path == relative)
    }
}
