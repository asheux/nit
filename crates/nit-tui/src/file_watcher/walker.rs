use std::path::{Path, PathBuf};

use super::{is_excluded_directory, is_trackable_source, is_verification_file, verification};

/// Only recurse into real directories. A repository can contain links to
/// ancestor directories, other checkouts and special devices.
pub(super) struct SourceTreeWalker {
    directories: Vec<PathBuf>,
    files: Vec<PathBuf>,
    gitignored: Vec<String>,
    verification: bool,
    pending: Option<std::fs::ReadDir>,
}

impl SourceTreeWalker {
    pub(super) fn rooted_at(start: &Path, gitignored: Vec<String>) -> Self {
        Self {
            directories: vec![start.to_path_buf()],
            files: Vec::new(),
            gitignored,
            verification: false,
            pending: None,
        }
    }

    pub(super) fn for_verification(start: &Path, gitignored: Vec<String>) -> Self {
        Self {
            verification: true,
            ..Self::rooted_at(start, gitignored)
        }
    }

    fn entries(&mut self) -> Option<std::fs::ReadDir> {
        if let Some(entries) = self.pending.take() {
            return Some(entries);
        }
        while let Some(dir) = self.directories.pop() {
            // The root is not a DirEntry. Also recheck queued directories in
            // case a link replaced one while an earlier file was checked.
            if self.verification && !dir.symlink_metadata().is_ok_and(|meta| meta.is_dir()) {
                continue;
            }
            if let Ok(entries) = std::fs::read_dir(dir) {
                return Some(entries);
            }
        }
        None
    }
}

impl Iterator for SourceTreeWalker {
    type Item = PathBuf;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(file) = self.files.pop() {
                return Some(file);
            }
            let mut entries = self.entries()?;
            for entry in entries.by_ref().flatten() {
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                if kind.is_dir() {
                    let name = entry.file_name();
                    let name = name.to_string_lossy();
                    if is_excluded_directory(&name, &self.gitignored)
                        || (self.verification && verification::output_dir(&name))
                    {
                        continue;
                    }
                    self.directories.push(entry.path());
                } else if kind.is_file() {
                    if self.verification {
                        // Let the worker stop at its file/byte limits without
                        // first buffering a whole directory of unknown files.
                        if is_verification_file(Path::new(&entry.file_name())) {
                            self.pending = Some(entries);
                            return Some(entry.path());
                        }
                    } else if is_trackable_source(&entry.path()) {
                        self.files.push(entry.path());
                    }
                }
            }
        }
    }
}
