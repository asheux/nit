use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use nit_core::DirEntryModel;

pub enum FileTreeCommand {
    Watch {
        generation: u64,
        dirs: Vec<PathBuf>,
        requested: Vec<PathBuf>,
        show_hidden: bool,
        show_ignored: bool,
    },
    Mutate {
        workspace_root: PathBuf,
        parent: PathBuf,
        op: FileTreeMutation,
    },
    Shutdown,
}

pub enum FileTreeMutation {
    Rename { from: PathBuf, to: PathBuf },
    CreateFile { path: PathBuf },
    CreateDir { path: PathBuf },
}

impl FileTreeMutation {
    fn target(&self) -> &Path {
        match self {
            FileTreeMutation::Rename { to, .. } => to,
            FileTreeMutation::CreateFile { path } | FileTreeMutation::CreateDir { path } => path,
        }
    }
}

pub enum FileTreeEvent {
    // Unlike listings, an acknowledged filesystem mutation survives refreshes.
    RenameFinished(Result<(), String>),
    DirListed {
        generation: u64,
        dir: PathBuf,
        recovered_error: Option<String>,
        has_hidden: bool,
        has_ignored: bool,
        entries: Vec<DirEntryModel>,
    },
    Error {
        generation: u64,
        dir: PathBuf,
        message: String,
    },
}

pub struct FileTreeRunner {
    cmd_tx: Sender<FileTreeCommand>,
    pub events: Receiver<FileTreeEvent>,
    handle: Option<JoinHandle<()>>,
}

impl FileTreeRunner {
    pub fn spawn() -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::channel();
        let handle = thread::Builder::new()
            .name("nit-file-tree".into())
            .spawn(move || runner_loop(cmd_rx, event_tx))
            .expect("spawn file tree runner");
        Self {
            cmd_tx,
            events: event_rx,
            handle: Some(handle),
        }
    }

    pub fn send(&self, command: FileTreeCommand) {
        let _ = self.cmd_tx.send(command);
    }

    pub fn shutdown(&mut self) {
        let _ = self.cmd_tx.send(FileTreeCommand::Shutdown);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

// Directory metadata is the fast path for name changes and empty folders.
// This worker only watches the root and expanded folders. It never walks
// the workspace or starts a Git process on an unchanged polling tick.
const REFRESH_INTERVAL: Duration = Duration::from_millis(500);
// Multiple creates/renames can share one directory mtime. Recheck once
// after a coarse (two-second) timestamp window, then return to metadata only.
const LISTING_RECHECK_DELAY: Duration = Duration::from_secs(2);

#[derive(PartialEq, Eq)]
struct Stamp {
    modified: Option<SystemTime>,
    ignore: Option<(Option<SystemTime>, u64)>,
}

#[derive(Default)]
struct WatchedDir {
    stamp: Option<Stamp>,
    signature: Option<u64>,
    recheck: Option<Instant>,
    requested: bool,
    has_git: bool,
    children: HashSet<PathBuf>,
    error: Option<String>,
}

#[derive(Default)]
struct TreeWatch {
    generation: u64,
    show_hidden: bool,
    show_ignored: bool,
    dirs: BTreeMap<PathBuf, WatchedDir>,
}

impl TreeWatch {
    fn sync(&mut self, generation: u64, dirs: Vec<PathBuf>, show_hidden: bool, show_ignored: bool) {
        if self.generation != generation
            || self.show_hidden != show_hidden
            || self.show_ignored != show_ignored
        {
            self.dirs.clear();
        }
        self.generation = generation;
        self.show_hidden = show_hidden;
        self.show_ignored = show_ignored;
        // needed_dirs supplies the root first and descendants in path order.
        self.dirs.retain(|dir, _| dirs.binary_search(dir).is_ok());
        for dir in dirs {
            self.dirs.entry(dir).or_default();
        }
    }

    fn refresh(&mut self, tx: &Sender<FileTreeEvent>) {
        self.refresh_at(tx, Instant::now());
    }

    fn refresh_at(&mut self, tx: &Sender<FileTreeEvent>, now: Instant) {
        // Parents precede descendants. A replaced or filtered-out directory
        // must not be traversed using an old expansion, even for one tick.
        let mut visited = BTreeMap::<&Path, (&HashSet<PathBuf>, bool)>::new();
        for (index, (dir, watch)) in self.dirs.iter_mut().enumerate() {
            let (metadata, inherited_change) = if index == 0 {
                // The selected root can itself be a symlink. Always try to
                // list it, including when it does not exist yet.
                (fs::metadata(dir).ok(), false)
            } else {
                let Some((children, changed)) = dir.parent().and_then(|p| visited.get(p)) else {
                    continue;
                };
                if !children.contains(dir) {
                    continue;
                }
                // A child can be replaced after its parent was sampled.
                let Ok(metadata) = fs::symlink_metadata(dir) else {
                    continue;
                };
                if !metadata.is_dir() {
                    continue;
                }
                (Some(metadata), *changed)
            };
            let modified = metadata.and_then(|m| m.modified().ok());
            let ignore = if self.show_ignored {
                None
            } else {
                fs::metadata(dir.join(".gitignore"))
                    .ok()
                    .map(|m| (m.modified().ok(), m.len()))
            };
            let stamp = Stamp { modified, ignore };
            let mut refresh_filters = inherited_change
                || watch.error.is_some()
                || watch
                    .stamp
                    .as_ref()
                    .is_some_and(|prev| prev.ignore != stamp.ignore);
            let requested = std::mem::take(&mut watch.requested) || watch.stamp.is_none();
            let changed = requested || refresh_filters || watch.stamp.as_ref() != Some(&stamp);
            if changed || watch.recheck.is_some_and(|at| now >= at) {
                // Sample before read_dir so a concurrent write retriggers the next poll.
                watch.stamp = Some(stamp);
                watch.recheck = None;
                match collect_dir_entries(dir, self.show_hidden) {
                    Ok(mut list) => {
                        // Hidden temporary files and atomic editor saves can bump
                        // mtime without changing a single row. Recheck on coarse
                        // filesystems, but avoid running Git or resending the tree.
                        let names_changed =
                            watch.signature.replace(list.signature) != Some(list.signature);
                        if changed || names_changed {
                            watch.recheck = Some(now + LISTING_RECHECK_DELAY);
                        }
                        refresh_filters |= !self.show_ignored && watch.has_git != list.has_git;
                        watch.has_git = list.has_git;
                        if requested || refresh_filters || names_changed {
                            if !self.show_ignored {
                                list.filter_ignored(dir);
                            }
                            list.sort();
                            watch.children = list
                                .entries
                                .iter()
                                .filter(|entry| entry.is_dir)
                                .map(|entry| entry.path.clone())
                                .collect();
                            let _ = tx.send(FileTreeEvent::DirListed {
                                generation: self.generation,
                                dir: dir.clone(),
                                recovered_error: watch.error.take(),
                                entries: list.entries,
                                has_hidden: list.has_hidden,
                                has_ignored: list.has_ignored,
                            });
                        }
                    }
                    Err(message) => {
                        watch.children.clear();
                        if requested || watch.error.as_ref() != Some(&message) {
                            watch.error = Some(message.clone());
                            let _ = tx.send(FileTreeEvent::Error {
                                generation: self.generation,
                                dir: dir.clone(),
                                message,
                            });
                        }
                    }
                }
            }
            visited.insert(dir, (&watch.children, refresh_filters));
        }
    }
}

fn runner_loop(cmd_rx: Receiver<FileTreeCommand>, event_tx: Sender<FileTreeEvent>) {
    let mut watch = TreeWatch::default();
    let mut pending = None;
    loop {
        let command = if let Some(command) = pending.take() {
            command
        } else if watch.dirs.is_empty() {
            match cmd_rx.recv() {
                Ok(command) => command,
                Err(_) => break,
            }
        } else {
            match cmd_rx.recv_timeout(REFRESH_INTERVAL) {
                Ok(command) => command,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    watch.refresh(&event_tx);
                    continue;
                }
            }
        };
        match command {
            FileTreeCommand::Watch {
                generation,
                dirs,
                requested,
                show_hidden,
                show_ignored,
            } => {
                watch.sync(generation, dirs, show_hidden, show_ignored);
                // A collapse and re-expansion can be coalesced into one
                // command. The UI has dropped the listing even if the worker
                // never stopped watching this directory.
                for dir in requested {
                    if let Some(watched) = watch.dirs.get_mut(&dir) {
                        watched.requested = true;
                    }
                }
                // A burst of filter changes or expansions may arrive while
                // Git is busy. Keep outstanding requests for retained paths
                // but only read the final set. Mutations stay in queue order.
                pending = cmd_rx.try_recv().ok();
                if matches!(pending, Some(FileTreeCommand::Watch { .. })) {
                    continue;
                }
            }
            FileTreeCommand::Mutate {
                workspace_root,
                parent,
                op,
            } => {
                let result = apply_mutation(&workspace_root, &op);
                if matches!(op, FileTreeMutation::Rename { .. }) {
                    let success = result.is_ok();
                    let _ = event_tx.send(FileTreeEvent::RenameFinished(result));
                    if !success {
                        continue;
                    }
                } else if let Err(message) = result {
                    let _ = event_tx.send(FileTreeEvent::Error {
                        generation: watch.generation,
                        dir: parent,
                        message,
                    });
                    continue;
                }
                if let Some(dir) = watch.dirs.get_mut(&parent) {
                    // Keep the previous filter stamp so renaming or creating
                    // .gitignore also invalidates expanded descendants.
                    dir.requested = true;
                }
            }
            FileTreeCommand::Shutdown => break,
        }
        watch.refresh(&event_tx);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Destination {
    Free,
    SameEntry,
}

/// Check the directory entry itself, including a dangling symlink. A spelling
/// change on a case-insensitive volume resolves to the source without a
/// second name in the directory. Two hard links have separate names.
pub(crate) fn check_destination(from: Option<&Path>, target: &Path) -> Result<Destination, String> {
    let metadata = match fs::symlink_metadata(target) {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Destination::Free),
        Err(err) => return Err(format!("cannot check destination: {err}")),
    };
    if let Some(from) = from.filter(|p| *p != target && p.parent() == target.parent()) {
        if same_entry(from, target, &metadata)
            .map_err(|err| format!("cannot check source: {err}"))?
        {
            return Ok(Destination::SameEntry);
        }
    }
    Err(format!("{} already exists", target.display()))
}

fn same_entry(from: &Path, target: &Path, metadata: &fs::Metadata) -> std::io::Result<bool> {
    // An alternate spelling of a *different* hard link can also have the
    // same inode and no exact match in read_dir on a case-insensitive disk.
    let folded_name = |path: &Path| path.file_name()?.to_str().map(str::to_lowercase);
    if folded_name(from) != folded_name(target) {
        return Ok(false);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let source = fs::symlink_metadata(from)?;
        if (source.dev(), source.ino()) != (metadata.dev(), metadata.ino()) {
            return Ok(false);
        }
    }
    #[cfg(not(unix))]
    if metadata.is_symlink() || from.canonicalize()? != target.canonicalize()? {
        return Ok(false);
    }
    let Some(parent) = target.parent() else {
        return Ok(false);
    };
    let mut source_exists = false;
    for entry in fs::read_dir(parent)? {
        let path = entry?.path();
        if path == target {
            return Ok(false);
        }
        source_exists |= path == from;
    }
    Ok(source_exists)
}

fn rename_entry(from: &Path, to: &Path, destination: Destination) -> std::io::Result<()> {
    // Close the gap between checking a free name and committing the rename.
    // Case-only changes have an existing destination by definition.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if destination == Destination::Free {
        use rustix::fs::{renameat_with, RenameFlags, CWD};
        return Ok(renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE)?);
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let _ = destination;
    fs::rename(from, to)
}

// Re-check the workspace and the destination in the worker, after submission.
fn apply_mutation(workspace_root: &Path, op: &FileTreeMutation) -> Result<(), String> {
    let target = op.target();
    if !nit_utils::paths::path_within(workspace_root, target) {
        return Err(format!(
            "refused: {} escapes the workspace",
            target.display()
        ));
    }
    let source = match op {
        FileTreeMutation::Rename { from, .. } => {
            if from.parent() != target.parent() {
                return Err("rename must stay in the same directory".into());
            }
            Some(from.as_path())
        }
        _ => None,
    };
    let destination = check_destination(source, target)?;
    match op {
        FileTreeMutation::Rename { from, to } => {
            rename_entry(from, to, destination).map_err(|e| format!("rename failed: {e}"))
        }
        FileTreeMutation::CreateFile { path } => fs::File::create_new(path)
            .map(drop)
            .map_err(|e| format!("create file failed: {e}")),
        FileTreeMutation::CreateDir { path } => {
            fs::create_dir(path).map_err(|e| format!("create dir failed: {e}"))
        }
    }
}

#[derive(Default)]
struct Listing {
    entries: Vec<DirEntryModel>,
    has_hidden: bool,
    has_ignored: bool,
    has_git: bool,
    signature: u64,
}

impl Listing {
    fn sort(&mut self) {
        self.entries
            .sort_by_cached_key(|e| (!e.is_dir, e.name.to_ascii_lowercase()));
        // Preserve a stable order for case variants and lossy display names.
        for ties in self
            .entries
            .chunk_by_mut(|a, b| a.is_dir == b.is_dir && a.name.eq_ignore_ascii_case(&b.name))
        {
            if ties.len() > 1 {
                ties.sort_unstable_by(|a, b| entry_key(a).cmp(entry_key(b)));
            }
        }
    }

    fn filter_ignored(&mut self, dir: &Path) {
        if self.entries.is_empty() {
            return;
        }
        let keys = self.entries.iter().map(|e| (entry_key(e), e.is_dir));
        let ignored = git_check_ignore(dir, keys).unwrap_or_default();
        if !ignored.is_empty() {
            self.has_ignored = true;
            self.entries.retain(|e| !ignored.contains(entry_key(e)));
        }
    }
}

fn collect_dir_entries(dir: &Path, show_hidden: bool) -> Result<Listing, String> {
    let read_dir =
        fs::read_dir(dir).map_err(|e| format!("Failed to read {}: {e}", dir.display()))?;
    let mut list = Listing::default();
    for entry in read_dir {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name();
        if name == ".git" {
            list.has_git = true;
            continue;
        }
        if !show_hidden && name.as_encoded_bytes().starts_with(b".") {
            list.has_hidden = true;
            continue;
        }
        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            // The directory may be changing during enumeration.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.to_string()),
        };
        // read_dir has no guaranteed order. Combine per-name hashes so we
        // only sort visible entries, and only when sending a new listing.
        let mut hash = DefaultHasher::new();
        (name.as_os_str(), file_type.is_dir(), file_type.is_symlink()).hash(&mut hash);
        list.signature = list.signature.wrapping_add(hash.finish());
        list.entries.push(DirEntryModel {
            name: name
                .into_string()
                .unwrap_or_else(|s| s.to_string_lossy().into_owned()),
            path: entry.path(),
            is_dir: file_type.is_dir(),
            is_symlink: file_type.is_symlink(),
        });
    }
    list.signature ^= u64::from(list.has_hidden);
    Ok(list)
}

fn entry_key(entry: &DirEntryModel) -> &[u8] {
    entry
        .path
        .file_name()
        .unwrap_or_default()
        .as_encoded_bytes()
}

fn git_check_ignore<'a>(
    dir: &Path,
    paths: impl IntoIterator<Item = (&'a [u8], bool)>,
) -> Result<HashSet<Vec<u8>>, String> {
    // Git can fill stdout before it finishes reading stdin. Stage the NUL
    // records in a private file with independent read and write offsets.
    let (input, writer) = crate::runner_output::private_output_stream()
        .map_err(|e| format!("git check-ignore stdin unavailable: {e}"))?;
    {
        let mut writer = std::io::BufWriter::new(writer);
        for (path, is_dir) in paths {
            // Prefix literal names with ./ so leading : and pathspec magic
            // cannot invalidate other records in the same check-ignore call.
            writer
                .write_all(b"./")
                .and_then(|_| writer.write_all(path))
                .and_then(|_| writer.write_all(if is_dir { b"/\0" } else { b"\0" }))
                .map_err(|e| format!("git check-ignore stdin write failed: {e}"))?;
        }
        writer
            .flush()
            .map_err(|e| format!("git check-ignore stdin flush failed: {e}"))?;
    }

    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .arg("check-ignore")
        .arg("-z")
        .arg("--stdin")
        .stdin(input)
        .stderr(Stdio::null())
        .output()
        .map_err(|e| format!("git check-ignore failed: {e}"))?;

    // Exit code 0 = ignored matches present; 1 = none ignored; 128 = not a git repo.
    // Anything else (including signals) returns an empty set rather than an error.
    if !matches!(output.status.code(), Some(0) | Some(1)) {
        return Ok(HashSet::new());
    }

    Ok(output
        .stdout
        .split(|b| *b == 0)
        .filter_map(|part| part.strip_prefix(b"./"))
        .map(|part| part.strip_suffix(b"/").unwrap_or(part).to_vec())
        .collect())
}

#[cfg(test)]
#[path = "tests/file_tree.rs"]
mod tests;
