use std::fs::ReadDir;
use std::path::{Path, PathBuf};

use super::{is_excluded_directory, is_trackable_source, is_verification_file, verification};

/// Only recurse into real directories. A repository can contain links to
/// ancestor directories, other checkouts and special devices.
pub(super) struct SourceTreeWalker {
    directories: Vec<PathBuf>,
    files: Vec<PathBuf>,
    gitignored: Vec<String>,
    verification_root: Option<PathBuf>,
    pending: Option<(PathBuf, ReadDir)>,
}

impl SourceTreeWalker {
    fn new(start: &Path, gitignored: Vec<String>, verification_root: Option<PathBuf>) -> Self {
        Self {
            directories: vec![start.to_path_buf()],
            files: Vec::new(),
            gitignored,
            verification_root,
            pending: None,
        }
    }

    // Polling remains best-effort. Verification must report traversal failures.
    pub(super) fn rooted_at(
        start: &Path,
        gitignored: Vec<String>,
    ) -> impl Iterator<Item = PathBuf> {
        Self::new(start, gitignored, None).flatten()
    }

    pub(super) fn for_verification(start: &Path, gitignored: Vec<String>) -> Self {
        Self::new(start, gitignored, Some(start.to_path_buf()))
    }

    fn entries(&mut self) -> Option<Result<(PathBuf, ReadDir), PathBuf>> {
        if let Some(entries) = self.pending.take() {
            return Some(Ok(entries));
        }
        let dir = self.directories.pop()?;
        // Recheck queued directories from the root down. A directory or
        // an ancestor may have been replaced while checking another file.
        if let Some(root) = &self.verification_root {
            let mut current = root.clone();
            if !current.symlink_metadata().is_ok_and(|meta| meta.is_dir()) {
                return Some(Err(current));
            }
            let Ok(relative) = dir.strip_prefix(root) else {
                return Some(Err(dir));
            };
            for part in relative.components() {
                current.push(part);
                if !current.symlink_metadata().is_ok_and(|meta| meta.is_dir()) {
                    return Some(Err(current));
                }
            }
        }
        Some(match std::fs::read_dir(&dir) {
            Ok(entries) => Ok((dir, entries)),
            Err(_) => Err(dir),
        })
    }
}

impl Iterator for SourceTreeWalker {
    type Item = Result<PathBuf, PathBuf>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(file) = self.files.pop() {
                return Some(Ok(file));
            }
            let (dir, mut entries) = match self.entries()? {
                Ok(entries) => entries,
                Err(dir) => return Some(Err(dir)),
            };
            for entry in entries.by_ref() {
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(_) => {
                        self.pending = Some((dir.clone(), entries));
                        return Some(Err(dir));
                    }
                };
                let Ok(kind) = entry.file_type() else {
                    self.pending = Some((dir, entries));
                    return Some(Err(entry.path()));
                };
                if kind.is_dir() {
                    let name = entry.file_name();
                    let name = name.to_string_lossy();
                    if is_excluded_directory(&name, &self.gitignored)
                        || (self.verification_root.is_some() && verification::output_dir(&name))
                    {
                        continue;
                    }
                    self.directories.push(entry.path());
                } else if kind.is_file() {
                    if self.verification_root.is_some() {
                        // Let the worker stop at its file/byte limits without
                        // first buffering a whole directory of unknown files.
                        let name = entry.file_name();
                        if name.to_str().is_none() || is_verification_file(Path::new(&name)) {
                            self.pending = Some((dir, entries));
                            return Some(Ok(entry.path()));
                        }
                    } else if is_trackable_source(&entry.path()) {
                        self.files.push(entry.path());
                    }
                }
            }
        }
    }
}
