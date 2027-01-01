use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use nit_utils::paths::{is_safe_leaf_name, path_within};

use super::{apply_mutation, FileTreeMutation};

fn temp_root() -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let pid = std::process::id();
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("nit-file-tree-{pid}-{ts}-{n}"));
    fs::create_dir_all(&dir).unwrap();
    // Canonicalise so the jail check isn't tripped by macOS's /var -> /private/var symlink.
    fs::canonicalize(&dir).unwrap_or(dir)
}

fn cleanup(root: &Path) {
    let _ = fs::remove_dir_all(root);
}

#[test]
fn safe_leaf_name_accepts_ordinary_names() {
    assert!(is_safe_leaf_name("foo.rs"));
    assert!(is_safe_leaf_name("my_module-2"));
    assert!(is_safe_leaf_name("a file.txt"));
    assert!(is_safe_leaf_name(".hidden"));
}

#[test]
fn safe_leaf_name_rejects_empty_traversal_and_separators() {
    for bad in [
        "",
        "   ",
        ".",
        "..",
        "a/b",
        "a\\b",
        "/etc/passwd",
        "../escape",
    ] {
        assert!(!is_safe_leaf_name(bad), "should reject {bad:?}");
    }
}

#[test]
fn path_within_accepts_direct_and_nested_children() {
    let root = temp_root();
    assert!(path_within(&root, &root.join("new.txt")));
    fs::create_dir(root.join("sub")).unwrap();
    assert!(path_within(&root, &root.join("sub").join("child.txt")));
    cleanup(&root);
}

#[test]
fn path_within_rejects_parent_escape_absolute_and_missing_parent() {
    let root = temp_root();
    assert!(!path_within(&root, &root.join("..").join("evil.txt")));
    assert!(!path_within(&root, Path::new("/etc/passwd")));
    // A name with an embedded separator lands under a non-existent dir, whose
    // canonicalize() fails -> refused.
    assert!(!path_within(&root, &root.join("missing").join("x.txt")));
    cleanup(&root);
}

#[cfg(unix)]
#[test]
fn path_within_rejects_symlink_escape() {
    let root = temp_root();
    let outside = temp_root();
    std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
    // parent = root/link canonicalises to `outside`, outside the jail.
    assert!(!path_within(&root, &root.join("link").join("evil.txt")));
    cleanup(&root);
    cleanup(&outside);
}

#[test]
fn apply_mutation_creates_file_and_dir() {
    let root = temp_root();
    apply_mutation(
        &root,
        &FileTreeMutation::CreateFile {
            path: root.join("a.txt"),
        },
    )
    .unwrap();
    assert!(root.join("a.txt").is_file());
    apply_mutation(
        &root,
        &FileTreeMutation::CreateDir {
            path: root.join("d"),
        },
    )
    .unwrap();
    assert!(root.join("d").is_dir());
    cleanup(&root);
}

#[test]
fn apply_mutation_renames_within_tree() {
    let root = temp_root();
    fs::write(root.join("old.txt"), b"x").unwrap();
    apply_mutation(
        &root,
        &FileTreeMutation::Rename {
            from: root.join("old.txt"),
            to: root.join("new.txt"),
        },
    )
    .unwrap();
    assert!(!root.join("old.txt").exists());
    assert!(root.join("new.txt").is_file());
    cleanup(&root);
}

#[test]
fn apply_mutation_rejects_collision() {
    let root = temp_root();
    fs::write(root.join("exists.txt"), b"x").unwrap();
    let err = apply_mutation(
        &root,
        &FileTreeMutation::CreateFile {
            path: root.join("exists.txt"),
        },
    )
    .unwrap_err();
    assert!(err.contains("already exists"), "got: {err}");
    cleanup(&root);
}

#[test]
fn apply_mutation_rejects_escape_without_writing() {
    let root = temp_root();
    let escape = root.join("..").join("nit-escape-must-not-exist.txt");
    let err = apply_mutation(
        &root,
        &FileTreeMutation::CreateFile {
            path: escape.clone(),
        },
    )
    .unwrap_err();
    assert!(err.contains("escapes the workspace"), "got: {err}");
    assert!(!escape.exists());
    cleanup(&root);
}

#[test]
fn git_check_ignore_drains_large_ignored_listings() {
    use std::process::Command;
    use std::time::Duration;

    if Command::new("git").arg("--version").output().is_err() {
        return;
    }
    let root = tempfile::tempdir().unwrap();
    assert!(Command::new("git")
        .current_dir(root.path())
        .args(["init", "-q"])
        .status()
        .unwrap()
        .success());
    fs::write(root.path().join(".gitignore"), "*.ignored\n!visible.rs\n").unwrap();

    // Over a MiB of both input and output, without creating thousands of files.
    let mut paths: Vec<_> = (0..16_384)
        .map(|i| format!("build artifact {i:064}.ignored").into_bytes())
        .collect();
    paths.push(b"visible.rs".to_vec());
    let (send, recv) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let result =
            super::git_check_ignore(root.path(), paths.iter().map(|p| (p.as_slice(), false)));
        send.send((result, paths)).unwrap();
    });
    let (result, paths) = recv
        .recv_timeout(Duration::from_secs(15))
        .expect("git check-ignore blocked on a large listing");
    let ignored = result.unwrap();
    assert_eq!(ignored.len(), paths.len() - 1);
    assert!(paths[..paths.len() - 1].iter().all(|p| ignored.contains(p)));
    assert!(!ignored.contains(b"visible.rs".as_slice()));
}

#[cfg(unix)]
#[test]
fn ignore_filter_uses_literal_raw_names_including_pathspec_punctuation() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    assert!(std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(root)
        .status()
        .unwrap()
        .success());
    fs::write(root.join(".gitignore"), b":magic\n*.tmp\nbuild/\n").unwrap();
    for name in [":magic", ":(glob)*", "file.tmp", "keep.rs"] {
        fs::write(root.join(name), "").unwrap();
    }
    fs::create_dir(root.join("build")).unwrap();
    let mut list = super::collect_dir_entries(root, false).unwrap();
    list.filter_ignored(root);
    list.sort();
    assert!(list
        .entries
        .iter()
        .map(|e| e.name.as_str())
        .eq([":(glob)*", "keep.rs"]));

    // Some filesystems (including APFS) only accept UTF-8 file names.
    let raw = OsStr::from_bytes(b"file-\xff");
    if fs::write(root.join(raw), "").is_ok() {
        fs::write(root.join("file-�"), "").unwrap();
        fs::write(root.join(".gitignore"), b"file-\xff\n").unwrap();
        let mut list = super::collect_dir_entries(root, false).unwrap();
        list.filter_ignored(root);
        assert!(list.entries.iter().any(|e| e.path == root.join("file-�")));
        assert!(list.entries.iter().all(|e| e.path != root.join(raw)));
    }
}

#[test]
fn metadata_only_changes_do_not_resend_listings_but_explicit_requests_still_do() {
    use super::{TreeWatch, LISTING_RECHECK_DELAY};
    let root = temp_root();
    fs::write(root.join("keep.rs"), "").unwrap();
    fs::write(root.join(".hidden"), "").unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let mut watch = TreeWatch::default();
    watch.sync(1, vec![root.clone()], false, false);
    let now = std::time::Instant::now();
    watch.refresh_at(&tx, now);
    assert_eq!(rx.try_iter().count(), 1);
    watch.refresh_at(&tx, now + LISTING_RECHECK_DELAY);
    fs::write(root.join(".temporary"), "").unwrap();
    watch
        .dirs
        .get_mut(&root)
        .unwrap()
        .stamp
        .as_mut()
        .unwrap()
        .modified = None;
    watch.refresh_at(&tx, now + LISTING_RECHECK_DELAY);
    assert!(rx.try_recv().is_err());
    assert!(watch.dirs[&root].recheck.is_some());
    watch.dirs.get_mut(&root).unwrap().requested = true;
    watch.refresh_at(&tx, now + LISTING_RECHECK_DELAY);
    assert_eq!(rx.try_iter().count(), 1);
    cleanup(&root);
}

#[test]
fn bursts_only_list_the_latest_tree_and_keep_requested_children() {
    use super::{FileTreeCommand, FileTreeEvent};
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let child = root.join("child");
    fs::create_dir(&child).unwrap();
    let (commands, input) = std::sync::mpsc::channel();
    let (events, output) = std::sync::mpsc::channel();
    for generation in [0, 1] {
        commands
            .send(FileTreeCommand::Watch {
                generation,
                dirs: vec![root.to_owned(), child.clone()],
                requested: vec![root.to_owned(), child.clone()],
                show_hidden: generation == 1,
                show_ignored: true,
            })
            .unwrap();
    }
    // The next sync should include the first listing even with no new requests.
    commands
        .send(FileTreeCommand::Watch {
            generation: 1,
            dirs: vec![root.to_owned(), child.clone()],
            requested: vec![],
            show_hidden: true,
            show_ignored: true,
        })
        .unwrap();
    commands.send(FileTreeCommand::Shutdown).unwrap();
    super::runner_loop(input, events);
    let paths = output.try_iter().map(|event| match event {
        FileTreeEvent::DirListed {
            generation: 1, dir, ..
        } => dir,
        _ => panic!("unexpected or obsolete listing"),
    });
    assert!(paths.eq([root.to_owned(), child]));
}

#[test]
fn folders_sort_first_with_deterministic_case_ties() {
    let mut list = super::Listing::default();
    for (name, is_dir) in [("z", false), ("a", false), ("A", false), ("Zed", true)] {
        list.entries.push(nit_core::DirEntryModel {
            name: name.into(),
            path: name.into(),
            is_dir,
            is_symlink: false,
        });
    }
    list.sort();
    assert!(list
        .entries
        .iter()
        .map(|e| e.name.as_str())
        .eq(["Zed", "A", "a", "z"]));
}

#[test]
fn watch_respects_visibility_filters_and_sleeps_on_unchanged_listings() {
    use super::{FileTreeEvent, TreeWatch};
    let root = temp_root();
    let _ = std::process::Command::new("git")
        .arg("init")
        .arg("-q")
        .arg(&root)
        .status()
        .unwrap();
    fs::write(root.join(".gitignore"), "ignored\n").unwrap();
    fs::write(root.join("ignored"), "file").unwrap();
    fs::create_dir(root.join(".nit")).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let mut watch = TreeWatch::default();
    watch.sync(0, vec![root.clone()], false, false);
    watch.refresh(&tx);
    assert!(matches!(rx.try_recv(), Ok(FileTreeEvent::DirListed {
        generation: 0, entries, has_hidden: true, has_ignored: true, ..
    }) if entries.is_empty()));
    watch.refresh(&tx);
    assert!(rx.try_recv().is_err());
    watch.sync(1, vec![root.clone()], true, true);
    watch.refresh(&tx);
    assert!(matches!(rx.try_recv(), Ok(FileTreeEvent::DirListed {
        generation: 1, entries, has_hidden: false, has_ignored: false, ..
    }) if entries.iter().map(|e| e.name.as_str()).eq([".nit", ".gitignore", "ignored"])));
    watch.sync(2, vec![], false, false);
    fs::write(root.join("late"), "").unwrap();
    watch.refresh(&tx);
    assert!(rx.try_recv().is_err());
    cleanup(&root);
}

#[cfg(unix)]
#[test]
fn watch_skips_replaced_symlink_even_with_a_cached_parent_listing() {
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let child = root.path().join("child");
    fs::create_dir(&child).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let mut watch = super::TreeWatch::default();
    watch.sync(1, vec![root.path().to_owned(), child.clone()], false, true);
    watch.refresh(&tx);
    assert_eq!(rx.try_iter().count(), 2);

    fs::remove_dir(&child).unwrap();
    fs::write(outside.path().join("outside"), "").unwrap();
    std::os::unix::fs::symlink(outside.path(), &child).unwrap();
    // Simulate a swap after the parent poll, independent of clock resolution.
    let parent = watch.dirs.get_mut(root.path()).unwrap();
    parent.stamp.as_mut().unwrap().modified = fs::metadata(root.path()).unwrap().modified().ok();
    watch.dirs.get_mut(&child).unwrap().stamp = None;
    watch.refresh(&tx);
    assert!(rx.try_recv().is_err());
}

#[test]
fn ignore_changes_only_relist_the_affected_subtree() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let folder = root.join("a");
    let nested = folder.join("nested");
    let sibling = root.join("b");
    fs::create_dir_all(&nested).unwrap();
    fs::create_dir(&sibling).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let mut watch = super::TreeWatch::default();
    watch.sync(
        0,
        vec![root.to_owned(), folder.clone(), nested.clone(), sibling],
        false,
        false,
    );
    watch.refresh(&tx);
    assert_eq!(rx.try_iter().count(), 4);
    fs::write(folder.join(".gitignore"), "*.tmp\n").unwrap();
    // The mutation worker also requests a listing of the edited directory.
    // That request must not discard its previous ignore stamp.
    watch.dirs.get_mut(&folder).unwrap().requested = true;
    watch.refresh(&tx);
    let refreshed = rx.try_iter().map(|event| match event {
        super::FileTreeEvent::DirListed { dir, .. } => dir,
        super::FileTreeEvent::Error { message, .. } => panic!("{message}"),
        super::FileTreeEvent::RenameFinished(_) => panic!("unexpected rename"),
    });
    assert!(refreshed.eq([folder, nested]));
}

#[test]
fn watch_rechecks_names_once_after_directory_timestamp_collisions() {
    use super::{FileTreeEvent, TreeWatch, LISTING_RECHECK_DELAY};
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir(root.join(".nit")).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let mut watch = TreeWatch::default();
    watch.sync(0, vec![root.to_owned()], false, true);
    let mut now = std::time::Instant::now();
    watch.refresh_at(&tx, now);
    assert!(matches!(rx.try_recv(), Ok(FileTreeEvent::DirListed {
        entries, has_hidden: true, ..
    }) if entries.is_empty()));

    for name in ["selected", "renamed"] {
        if name == "selected" {
            fs::write(root.join(name), "").unwrap();
        } else {
            fs::rename(root.join("selected"), root.join(name)).unwrap();
        }
        // Force the cached stamp to match, even on high-resolution filesystems.
        let dir = watch.dirs.get_mut(root).unwrap();
        dir.stamp.as_mut().unwrap().modified = fs::metadata(root).unwrap().modified().ok();
        watch.refresh_at(&tx, now);
        assert!(rx.try_recv().is_err());
        now += LISTING_RECHECK_DELAY;
        watch.refresh_at(&tx, now);
        assert!(matches!(rx.try_recv(), Ok(FileTreeEvent::DirListed {
            entries, has_hidden: true, ..
        }) if entries.len() == 1 && entries[0].name == name));
    }
    watch.refresh_at(&tx, now + LISTING_RECHECK_DELAY);
    assert!(rx.try_recv().is_err());
    assert!(watch.dirs[root].recheck.is_none());
}

#[cfg(unix)]
#[test]
fn dangling_symlinks_are_occupied_for_create_and_rename() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("link");
    let absent = root.path().join("missing");
    std::os::unix::fs::symlink(&absent, &path).unwrap();
    let from = root.path().join("original");
    fs::write(&from, "text").unwrap();
    for op in [
        FileTreeMutation::CreateFile { path: path.clone() },
        FileTreeMutation::CreateDir { path: path.clone() },
        FileTreeMutation::Rename {
            from: from.clone(),
            to: path.clone(),
        },
    ] {
        assert!(apply_mutation(root.path(), &op)
            .unwrap_err()
            .contains("already exists"));
    }
    assert!(path.is_symlink());
    assert!(!absent.exists());
    assert_eq!(fs::read_to_string(from).unwrap(), "text");
}

#[test]
fn destination_check_rejects_distinct_hard_links_and_noop_renames() {
    let root = tempfile::tempdir().unwrap();
    let from = root.path().join("old");
    let other = root.path().join("other");
    fs::write(&from, "text").unwrap();
    fs::hard_link(&from, &other).unwrap();
    for to in [&from, &other] {
        let op = FileTreeMutation::Rename {
            from: from.clone(),
            to: to.clone(),
        };
        assert!(apply_mutation(root.path(), &op)
            .unwrap_err()
            .contains("already exists"));
    }
    let other_case = root.path().join("Other");
    if other_case.exists() {
        assert!(super::check_destination(Some(&from), &other_case).is_err());
    }
    assert!(from.is_file() && other.is_file());
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn a_newly_occupied_destination_is_never_replaced() {
    let root = tempfile::tempdir().unwrap();
    let from = root.path().join("old");
    let to = root.path().join("new");
    fs::write(&from, "local").unwrap();
    let destination = super::check_destination(Some(&from), &to).unwrap();
    fs::write(&to, "other").unwrap();
    assert!(super::rename_entry(&from, &to, destination).is_err());
    assert_eq!(fs::read_to_string(from).unwrap(), "local");
    assert_eq!(fs::read_to_string(to).unwrap(), "other");
}
