//! Scoped file revisions for advisory evidence. A missing entry means
//! "unknown", including when the file vanished or changed during the read.
use std::{
    collections::{BTreeMap, HashMap},
    fs::{File, Metadata},
    io::Read,
    path::{Component, Path},
    time::SystemTime,
};

/// Extend the evidence view without changing the scope used by gates.
/// No filesystem walk here. The snapshot validates each candidate on disk.
pub(super) fn evidence_scope(run: &super::SwarmRun) -> Vec<String> {
    let named = run.root_prompt.split_whitespace().map(|word| {
        word.trim_start_matches(['`', '\'', '"', '(', '[', '@'])
            .trim_end_matches(['`', '\'', '"', ')', ']', '.', ',', ';', ':', '?', '!'])
    });
    let delivered = run
        .tasks
        .iter()
        .filter(|t| {
            t.writes
                && t.state == super::SwarmTaskState::Done
                && !t.failed
                && !t.expected_artifacts_missing
        })
        .filter_map(|t| t.parsed_artifacts.as_ref())
        .flat_map(|a| a.files.iter().map(|f| f.path.as_str()));
    let sources = named.chain(delivered).filter(|name| {
        name.ends_with(".conf") || nit_core::languages::detect_by_path(Path::new(name)).is_some()
    });
    let mut files: Vec<_> = run
        .scope_files
        .iter()
        .map(String::as_str)
        .chain(sources)
        .map(|name| name.strip_prefix("./").unwrap_or(name))
        .filter(|name| {
            !name.contains([':', '*', '?'])
                && !name.chars().any(char::is_control)
                && name
                    .split(['/', '\\'])
                    .all(|part| !part.is_empty() && !part.starts_with('.'))
        })
        .map(String::from)
        .collect();
    files.sort_unstable();
    files.dedup();
    files
}

#[derive(Default)]
pub(super) struct Revisions {
    cache: HashMap<String, (Stamp, String)>,
}

#[derive(PartialEq)]
struct Stamp {
    len: u64,
    modified: SystemTime,
    #[cfg(unix)]
    identity: (u64, u64),
    #[cfg(unix)]
    changed: (i64, i64),
}

impl Stamp {
    fn new(meta: Metadata) -> Option<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        if !meta.is_file() {
            return None;
        }
        Some(Self {
            len: meta.len(),
            modified: meta.modified().ok()?,
            #[cfg(unix)]
            identity: (meta.dev(), meta.ino()),
            #[cfg(unix)]
            changed: (meta.ctime(), meta.ctime_nsec()),
        })
    }

    // Same-size rewrites can share a timestamp on coarse filesystems.
    // Cache only after the change time has aged out of that window, and
    // only where we have inode identity and a separate change timestamp.
    fn cacheable(&self, observed: SystemTime) -> bool {
        #[cfg(unix)]
        if let Ok(elapsed) = observed.duration_since(SystemTime::UNIX_EPOCH) {
            return self.changed.0 > 0 && elapsed.as_secs() > self.changed.0 as u64 + 2;
        }
        #[cfg(not(unix))]
        let _ = observed;
        false
    }
}

impl Revisions {
    pub(super) fn snapshot(&mut self, root: &Path, scope: &[String]) -> BTreeMap<String, String> {
        let mut revisions = BTreeMap::new();
        if scope.is_empty() || !root.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            return revisions;
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let root = {
            use rustix::fs::{open, Mode, OFlags};
            let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY | OFlags::NOFOLLOW;
            let Ok(fd) = open(root, flags, Mode::empty()) else {
                return revisions;
            };
            File::from(fd)
        };
        let observed = SystemTime::now();
        for name in scope {
            let path = Path::new(name);
            if !path.components().all(|p| matches!(p, Component::Normal(_))) {
                continue;
            }
            // Directory walks on Windows yield native separators. Task
            // evidence and git both use slash-separated paths.
            #[cfg(windows)]
            let key = name.replace('\\', "/");
            #[cfg(not(windows))]
            let key = name.clone();
            if revisions.contains_key(&key) {
                continue;
            }
            let Some(file) = open_source(&root, path) else {
                continue;
            };
            let Some(before) = file.metadata().ok().and_then(Stamp::new) else {
                continue;
            };
            let digest =
                if let Some((_, digest)) = self.cache.get(name).filter(|(s, _)| *s == before) {
                    digest.clone()
                } else {
                    let mut hash = blake3::Hasher::new();
                    // Stream through a fixed buffer, stopping even on a growing file.
                    if hash
                        .update_reader((&file).take(before.len.saturating_add(1)))
                        .is_err()
                        || hash.count() != before.len
                        || file.metadata().ok().and_then(Stamp::new).as_ref() != Some(&before)
                    {
                        continue;
                    }
                    hash.finalize().to_string()
                };
            if before.cacheable(observed) {
                self.cache.insert(name.clone(), (before, digest.clone()));
            }
            revisions.insert(key, digest);
        }
        revisions
    }
}

// Anchor every lookup to the previously opened directory even if an agent
// replaces a parent while we are walking the path.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn open_source(root: &File, path: &Path) -> Option<File> {
    use rustix::fs::{openat, Mode, OFlags};
    let mut dir = None;
    let mut parts = path.iter().peekable();
    while let Some(name) = parts.next() {
        let mut flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
        if parts.peek().is_some() {
            flags |= OFlags::DIRECTORY;
        }
        let fd = openat(dir.as_ref().unwrap_or(root), name, flags, Mode::empty()).ok()?;
        dir = Some(File::from(fd));
    }
    dir
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn open_source(root: &Path, path: &Path) -> Option<File> {
    let mut current = root.to_owned();
    for part in path {
        current.push(part);
        let meta = current.symlink_metadata().ok()?;
        if meta.is_symlink() {
            return None;
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 {
                return None; // Includes junctions.
            }
        }
    }
    if !current
        .canonicalize()
        .ok()?
        .starts_with(root.canonicalize().ok()?)
    {
        return None;
    }
    crate::file_watcher::open_regular(&current).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn evidence_includes_named_sources_and_only_successful_writer_files() {
        use crate::swarm::{
            test_runtime_with_running_tasks, SwarmArtifactFile, SwarmTaskArtifacts, SwarmTaskState,
        };
        let mut runtime = test_runtime_with_running_tasks("m", &[("worker", "integrate")]);
        let run = runtime.runs.get_mut("m").unwrap();
        run.scope_files = vec!["existing.rs".into()];
        run.root_prompt = "Check `./src/timer.rs`, (@game.py) and src/timer.rs. Skip ../a.rs /b.rs .nit/c.rs src/.git/d.rs .env data.bin src/ and */e.rs".into();
        run.tasks[0].parsed_artifacts = Some(SwarmTaskArtifacts {
            files: ["./new.c", ".nit/log.json", "../escape.rs", "asset.png"]
                .map(|path| SwarmArtifactFile {
                    path: path.into(),
                    notes: None,
                })
                .into(),
            ..Default::default()
        });
        run.tasks[0].writes = true;
        let initial = ["existing.rs", "game.py", "src/timer.rs"];
        assert_eq!(evidence_scope(run), initial);
        run.tasks[0].state = SwarmTaskState::Done;
        run.tasks[0].writes = false;
        assert_eq!(evidence_scope(run), initial);
        run.tasks[0].writes = true;
        run.tasks[0].failed = true;
        assert_eq!(evidence_scope(run), initial);
        run.tasks[0].failed = false;
        assert_eq!(
            evidence_scope(run),
            ["existing.rs", "game.py", "new.c", "src/timer.rs"]
        );
        assert_eq!(run.scope_files, ["existing.rs"]);
    }

    #[test]
    fn scope_uses_native_paths_but_revision_keys_use_slashes() {
        let dir = tempfile::tempdir().unwrap();
        let path = Path::new("game").join("timer.rs");
        fs::create_dir(dir.path().join("game")).unwrap();
        fs::write(dir.path().join(&path), "v1").unwrap();
        let scope = [path.display().to_string(), "game/timer.rs".into()];
        let result = Revisions::default().snapshot(dir.path(), &scope);
        assert_eq!(result.keys().collect::<Vec<_>>(), ["game/timer.rs"]);
    }

    #[test]
    fn revisions_follow_same_size_edits_replacements_and_deletion() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let file = root.join("logic.rs");
        let scope = ["logic.rs".into()];
        let mut revisions = Revisions::default();
        fs::write(&file, "abc").unwrap();
        let initial = revisions.snapshot(root, &scope);
        assert_eq!(initial["logic.rs"], blake3::hash(b"abc").to_string());
        assert_eq!(revisions.snapshot(root, &scope), initial);
        let old_time = file.metadata().unwrap().modified().unwrap();
        fs::write(&file, "def").unwrap();
        File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(old_time)
            .unwrap();
        assert_eq!(
            revisions.snapshot(root, &scope)["logic.rs"],
            blake3::hash(b"def").to_string()
        );
        fs::remove_file(&file).unwrap();
        assert!(revisions.snapshot(root, &scope).is_empty());
        fs::write(&file, "abc").unwrap();
        assert_eq!(revisions.snapshot(root, &scope), initial);
    }

    #[test]
    fn stream_large_scoped_files_and_reject_nonrelative_paths() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("src");
        fs::create_dir(&root).unwrap();
        fs::write(dir.path().join("outside.rs"), "").unwrap();
        fs::write(root.join("other.rs"), "").unwrap();
        let source = "const X: u8 = 1;\n".repeat(150_000);
        fs::write(root.join("huge.rs"), &source).unwrap();
        let scope = vec![
            "../outside.rs".into(),
            root.join("other.rs").display().to_string(),
            "huge.rs".into(),
            "missing.rs".into(),
            ".".into(),
        ];
        let mut revisions = Revisions::default();
        let result = revisions.snapshot(&root, &scope);
        assert_eq!(result.len(), 1);
        assert_eq!(
            result["huge.rs"],
            blake3::hash(source.as_bytes()).to_string()
        );
        assert!(revisions.snapshot(&root, &[]).is_empty());
        assert!(revisions.snapshot(&root.join("missing"), &scope).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn links_and_special_files_are_never_sources() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir(root.join("src")).unwrap();
        fs::write(root.join("src/a.rs"), "ok").unwrap();
        std::os::unix::fs::symlink("src", root.join("linked")).unwrap();
        std::os::unix::fs::symlink("src/a.rs", root.join("link.rs")).unwrap();
        let _socket = std::os::unix::net::UnixListener::bind(root.join("s.rs")).unwrap();
        let scope = ["linked/a.rs", "link.rs", "s.rs", "src", "src/a.rs"].map(String::from);
        let result = Revisions::default().snapshot(root, &scope);
        assert_eq!(result.keys().collect::<Vec<_>>(), ["src/a.rs"]);
    }
}
