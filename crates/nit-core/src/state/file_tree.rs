use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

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

/// Bind the worker's pending rename to documents, not mutable buffer slots.
/// Record aliases before the old names disappear from the filesystem.
#[derive(Clone, Debug)]
pub struct PendingRename {
    pub from: PathBuf,
    pub to: PathBuf,
    pub documents: HashMap<u64, PathBuf>,
}

impl PendingRename {
    pub fn prepare(from: &Path, to: &Path, buffers: &[crate::Buffer]) -> Result<Self, PathBuf> {
        // A renamed symlink moves only that entry, not its target.
        let canonical = if from.is_symlink() {
            None
        } else {
            from.canonicalize().ok()
        };
        let documents: HashMap<_, _> = buffers
            .iter()
            .filter_map(|buffer| {
                let path = buffer.path()?;
                let resolved;
                let suffix = if let Ok(relative) = path.strip_prefix(from) {
                    relative
                } else {
                    resolved = path.canonicalize().ok()?;
                    resolved.strip_prefix(canonical.as_ref()?).ok()?
                };
                let path = if suffix.as_os_str().is_empty() {
                    to.to_owned()
                } else {
                    to.join(suffix)
                };
                Some((buffer.document_id(), path))
            })
            .collect();
        // A deleted file can still have a live document. Reserve its name
        // until that document closes, including descendants of missing folders.
        let destination = resolve_existing_prefix(to);
        for buffer in buffers {
            if documents.contains_key(&buffer.document_id()) {
                continue;
            }
            if let Some(path) = buffer.path() {
                if path.starts_with(to) || resolve_existing_prefix(path).starts_with(&destination) {
                    return Err(path.clone());
                }
            }
        }
        Ok(Self {
            from: from.to_owned(),
            to: to.to_owned(),
            documents,
        })
    }
}

fn resolve_existing_prefix(path: &Path) -> PathBuf {
    for ancestor in path.ancestors() {
        if let Ok(mut resolved) = ancestor.canonicalize() {
            if ancestor != path {
                resolved.push(path.strip_prefix(ancestor).expect("ancestor is a prefix"));
            }
            return resolved;
        }
    }
    path.to_owned()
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
    #[serde(skip)]
    pub pending_rename: Option<PendingRename>,
}
