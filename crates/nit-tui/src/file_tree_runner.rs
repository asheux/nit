use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime};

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

// Directory metadata covers names of every file type and empty folders.
// This worker only watches the root and expanded folders. It never walks
// the workspace or starts a Git process on an unchanged polling tick.
const REFRESH_INTERVAL: Duration = Duration::from_millis(500);

#[derive(PartialEq, Eq)]
struct Stamp {
    modified: Option<SystemTime>,
    ignore: Option<SystemTime>,
}

#[derive(Default)]
struct WatchedDir {
    stamp: Option<Stamp>,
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
                    .and_then(|m| m.modified().ok())
            };
            let stamp = Stamp { modified, ignore };
            let refresh_filters = inherited_change
                || watch.error.is_some()
                || watch
                    .stamp
                    .as_ref()
                    .is_some_and(|prev| prev.ignore != stamp.ignore);
            if refresh_filters || watch.stamp.as_ref() != Some(&stamp) {
                // Sample before read_dir so a concurrent write retriggers the next poll.
                let requested = watch.stamp.is_none();
                watch.stamp = Some(stamp);
                match list_dir(dir, self.show_hidden, self.show_ignored) {
                    Ok(list) => {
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
    loop {
        let command = if watch.dirs.is_empty() {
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
                        watched.stamp = None;
                    }
                }
            }
            FileTreeCommand::Mutate {
                workspace_root,
                parent,
                op,
            } => {
                if let Err(message) = apply_mutation(&workspace_root, &op) {
                    let _ = event_tx.send(FileTreeEvent::Error {
                        generation: watch.generation,
                        dir: parent,
                        message,
                    });
                    continue;
                }
                if let Some(dir) = watch.dirs.get_mut(&parent) {
                    dir.stamp = None;
                }
            }
            FileTreeCommand::Shutdown => break,
        }
        watch.refresh(&event_tx);
    }
}

// Re-checks the workspace jail at write time (TOCTOU): a symlink swapped in
// after the submit-time check still cannot redirect the write outside the tree.
fn apply_mutation(workspace_root: &Path, op: &FileTreeMutation) -> Result<(), String> {
    let target = op.target();
    if !nit_utils::paths::path_within(workspace_root, target) {
        return Err(format!(
            "refused: {} escapes the workspace",
            target.display()
        ));
    }
    if target.exists() {
        return Err(format!("{} already exists", target.display()));
    }
    match op {
        FileTreeMutation::Rename { from, to } => {
            fs::rename(from, to).map_err(|e| format!("rename failed: {e}"))
        }
        FileTreeMutation::CreateFile { path } => fs::File::create(path)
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
}

fn list_dir(dir: &Path, show_hidden: bool, show_ignored: bool) -> Result<Listing, String> {
    let mut list = collect_dir_entries(dir, show_hidden)?;
    let entries = &mut list.entries;
    if !show_ignored && !entries.is_empty() {
        let keys: Vec<Vec<u8>> = entries.iter().map(git_check_key).collect();
        let ignored = git_check_ignore(dir, &keys).unwrap_or_default();
        if !ignored.is_empty() {
            list.has_ignored = true;
            entries.retain(|e| !ignored.contains(&git_check_key(e)));
        }
    }
    entries.sort_by_cached_key(|e| (!e.is_dir, e.name.to_ascii_lowercase()));
    Ok(list)
}

fn collect_dir_entries(dir: &Path, show_hidden: bool) -> Result<Listing, String> {
    let read_dir =
        fs::read_dir(dir).map_err(|e| format!("Failed to read {}: {e}", dir.display()))?;
    let mut list = Listing::default();
    for entry in read_dir {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == ".git" {
            continue;
        }
        if !show_hidden && name.starts_with('.') {
            list.has_hidden = true;
            continue;
        }
        let file_type = entry.file_type().map_err(|e| e.to_string())?;
        list.entries.push(DirEntryModel {
            name,
            path: entry.path(),
            is_dir: file_type.is_dir(),
            is_symlink: file_type.is_symlink(),
        });
    }
    Ok(list)
}

fn git_check_key(entry: &DirEntryModel) -> Vec<u8> {
    let mut key = entry.name.as_bytes().to_vec();
    if entry.is_dir {
        key.push(b'/');
    }
    key
}

fn git_check_ignore(dir: &Path, paths: &[Vec<u8>]) -> Result<HashSet<Vec<u8>>, String> {
    // Git can fill stdout before it finishes reading stdin. Stage the NUL
    // records in a private file with independent read and write offsets.
    let (input, writer) = crate::runner_output::private_output_stream()
        .map_err(|e| format!("git check-ignore stdin unavailable: {e}"))?;
    {
        let mut writer = std::io::BufWriter::new(writer);
        for path in paths {
            writer
                .write_all(path)
                .and_then(|_| writer.write_all(b"\0"))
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
        .filter(|part| !part.is_empty())
        .map(<[u8]>::to_vec)
        .collect())
}

#[cfg(test)]
#[path = "tests/file_tree.rs"]
mod tests;
