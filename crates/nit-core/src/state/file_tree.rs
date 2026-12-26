use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileTreeKind {
    Root,
    File,
    Dir,
    Loading,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirEntryModel {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub is_symlink: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FileTreeRow {
    pub text: String,
    pub path: PathBuf,
    pub kind: FileTreeKind,
    pub depth: usize,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum FileTreePromptKind {
    Rename,
    NewFile,
    NewDir,
}

/// Live state of the inline name prompt shown at the bottom of the NITTREE
/// pane. `source` carries the original path for `Rename`; `submitted` flips
/// once the operator presses Enter so the per-frame tick dispatches the edit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileTreePrompt {
    pub kind: FileTreePromptKind,
    pub input: String,
    pub target_dir: PathBuf,
    pub source: Option<PathBuf>,
    pub submitted: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FileTreeState {
    pub open: bool,
    pub root: PathBuf,
    pub selected: usize,
    pub scroll_offset: usize,
    pub show_hidden: bool,
    pub show_ignored: bool,
    #[serde(skip)]
    pub rows: Vec<FileTreeRow>,
    /// True once this expansion and filter state has scheduled its directory reads.
    #[serde(skip)]
    pub listings_scheduled: bool,
    /// Reject background listings from a previous root or filter setting.
    #[serde(skip)]
    pub watch_generation: u64,
    #[serde(skip)]
    pub has_hidden: bool,
    #[serde(skip)]
    pub has_ignored: bool,
    #[serde(skip)]
    pub expanded_dirs: HashSet<PathBuf>,
    #[serde(skip)]
    pub loading_dirs: HashSet<PathBuf>,
    #[serde(skip)]
    pub cache: HashMap<PathBuf, Vec<DirEntryModel>>,
    #[serde(skip)]
    pub prompt: Option<FileTreePrompt>,
}
