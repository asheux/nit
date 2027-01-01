use super::*;
use std::process::Command;
use std::sync::atomic::AtomicU64;

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("nit-test-{prefix}-{}-{nanos}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        Self { path: dir }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn git_available() -> bool {
    Command::new("git").arg("--version").output().is_ok()
}

fn git(cmd: &[&str], dir: &Path) {
    let status = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(cmd)
        .status()
        .expect("git command");
    assert!(status.success(), "git {cmd:?} failed");
}

fn write(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create parent dirs");
    }
    std::fs::write(path, content).expect("write file");
}

fn contains_path(paths: &[PathBuf], rel: &str) -> bool {
    paths.iter().any(|p| p == Path::new(rel))
}

#[test]
fn fuzzy_score_bytes_returns_matched_indices() {
    let hay = b"src/main.rs";
    let (score, indices) = fuzzy_score_bytes(hay, b"srs").expect("match should exist");
    assert!(score > 0);
    assert_eq!(indices, vec![0, 1, 10]);
    assert!(fuzzy_score_bytes(hay, b"zz").is_none());
}

#[test]
fn list_index_paths_respects_gitignore_and_hidden() {
    if !git_available() {
        return;
    }
    let tmp = TempDir::new("index");
    git(&["init", "-q"], &tmp.path);

    write(
        &tmp.path.join(".gitignore"),
        "ignored.txt\ntarget/\n# keep\n",
    );
    write(&tmp.path.join("src/main.rs"), "fn main() {}\n");
    write(&tmp.path.join(".env"), "SECRET=1\n");
    write(&tmp.path.join("ignored.txt"), "nope\n");
    write(&tmp.path.join("target/build.log"), "ignored\n");

    let paths = list_index_paths(&tmp.path, false, false, Command::new("git"), || false)
        .expect("list_index_paths");
    assert!(contains_path(&paths, "src/main.rs"));
    assert!(!contains_path(&paths, ".env"));
    assert!(!contains_path(&paths, "ignored.txt"));
    assert!(!contains_path(&paths, "target/build.log"));

    let paths = list_index_paths(&tmp.path, true, false, Command::new("git"), || false)
        .expect("list_index_paths");
    assert!(contains_path(&paths, "src/main.rs"));
    assert!(contains_path(&paths, ".env"));
    assert!(!contains_path(&paths, "ignored.txt"));

    let paths = list_index_paths(&tmp.path, true, true, Command::new("git"), || false)
        .expect("list_index_paths");
    assert!(contains_path(&paths, "src/main.rs"));
    assert!(contains_path(&paths, ".env"));
    assert!(contains_path(&paths, "ignored.txt"));
    assert!(contains_path(&paths, "target/build.log"));
}

#[test]
fn content_worker_finds_first_match_and_reports_position() {
    if !git_available() {
        return;
    }
    let tmp = TempDir::new("content");
    git(&["init", "-q"], &tmp.path);
    write(
        &tmp.path.join("src/main.rs"),
        "fn main() {\n    println!(\"hi\");\n}\n",
    );

    write(&tmp.path.join("src/binary.dat"), "main\0main");

    let generation = 7u64;
    let active = Arc::new(AtomicU64::new(generation));
    let (event_tx, event_rx) = unbounded();

    run_content_worker(
        generation,
        tmp.path.clone(),
        "main".to_string(),
        false,
        false,
        active,
        event_tx,
    );

    let mut match_rows = Vec::new();
    let mut done = None;
    for ev in event_rx.try_iter() {
        match ev {
            ContentEvent::Started { generation: g } => assert_eq!(g, generation),
            ContentEvent::MatchBatch {
                generation: g,
                results,
            } => {
                assert_eq!(g, generation);
                match_rows.extend(results);
            }
            ContentEvent::Done {
                generation: g,
                total_matches,
                ..
            } => {
                assert_eq!(g, generation);
                done = Some(total_matches);
            }
            ContentEvent::Error { generation: g, .. } => panic!("error for gen {g}"),
        }
    }

    assert_eq!(done, Some(1));
    assert_eq!(match_rows.len(), 1);
    let m = &match_rows[0];
    assert_eq!(m.rel_path, "src/main.rs");
    assert_eq!(m.line, 1);
    assert_eq!(m.col, 4);
    assert!(m.snippet.contains("fn main()"));
    assert!(m.match_len >= 1);
}

#[test]
fn trailing_whitespace_in_the_query_does_not_hide_a_file() {
    let hay = b"rest_api/services/document_service.py";
    let needle = normalize_fuzzy_query("rest_api/services/document_service.py ");
    assert!(fuzzy_score_bytes(hay, &needle).is_some());
    assert!(normalize_fuzzy_query("   ").is_empty());
    assert_eq!(normalize_fuzzy_query("Doc Svc"), b"docsvc".to_vec());
}

#[test]
fn fuzzy_path_ranking_prefers_exact_names_and_highlights_filename_bytes() {
    let mut indices = Vec::new();
    let path = "main/工具/dir/main.rs";
    let exact = score_path(path, b"main.rs", &mut indices).unwrap();
    assert_eq!(indices, (path.len() - 7..path.len()).collect::<Vec<_>>());
    assert!(exact > score_path("main.rst", b"main.rs", &mut indices).unwrap());
    assert!(score_path(path, b"mdir/mrs", &mut indices).is_some());
    assert!(score_path(path, b"nomatch", &mut indices).is_none());
}

#[test]
fn fuzzy_path_matches_whole_characters_and_returns_byte_offsets() {
    let mut indices = Vec::new();
    // These paths contain each query byte in order, but not the character.
    for (path, query) in [("一化.txt", "世"), ("àΩ.txt", "é")] {
        assert!(score_path(path, query.as_bytes(), &mut indices).is_none());
    }

    let path = "工具/世界.txt";
    // Prefer the filename, then fall back to the full path.
    for (query, hits) in [("世t", ["世", "t"]), ("具界", ["具", "界"])] {
        score_path(path, query.as_bytes(), &mut indices).unwrap();
        assert_eq!(indices, hits.map(|ch| path.find(ch).unwrap()));
    }
}

#[test]
fn fuzzy_query_is_rescored_when_late_index_batches_finish() {
    let mut state = FuzzyState {
        index_generation: 4,
        query: "src".into(),
        ..Default::default()
    };
    let mut flags = TickFlags::default();
    apply_fuzzy_command(
        FuzzyCommand::IndexDone { generation: 3 },
        &mut state,
        &mut flags,
    );
    assert!(!flags.recompute);
    apply_fuzzy_command(
        FuzzyCommand::IndexDone { generation: 4 },
        &mut state,
        &mut flags,
    );
    assert!(flags.recompute);
}

#[cfg(unix)]
#[test]
fn posix_backslashes_survive_git_walk_file_search_and_content_search() {
    if !git_available() {
        return;
    }
    for git_workspace in [false, true] {
        let tmp = TempDir::new("posix-paths");
        if git_workspace {
            git(&["init", "-q"], &tmp.path);
        }
        let files = [
            (r"report\draft.rs", "flat match"),
            ("report/draft.rs", "nested match"),
        ];
        for (name, content) in files {
            write(&tmp.path.join(name), content);
        }
        let generation = 1;
        let active = Arc::new(AtomicU64::new(generation));
        let (tx, rx) = unbounded();
        run_index_worker(
            generation,
            tmp.path.clone(),
            false,
            false,
            Arc::clone(&active),
            tx,
        );
        let mut state = FuzzyState {
            root: tmp.path.clone(),
            query: "draft.rs".into(),
            ..Default::default()
        };
        for event in rx.try_iter() {
            if let IndexEvent::Batch { files, .. } = event {
                state.index.extend(files);
            }
        }
        let (tx, rx) = unbounded();
        replace_with_fuzzy_matches(&state, &tx, Instant::now());
        let FuzzyEvent::ResultsReplace { results, .. } = rx.try_recv().unwrap() else {
            panic!()
        };
        for rows in [results, build_unmatched_results(&state.index, &tmp.path)] {
            assert_eq!(rows.len(), files.len());
            for (name, content) in files {
                let row = rows.iter().find(|row| row.rel_path == name).unwrap();
                assert_eq!(row.abs_path, tmp.path.join(name));
                assert_eq!(fs::read_to_string(&row.abs_path).unwrap(), content);
            }
        }
        let (tx, rx) = unbounded();
        run_content_worker(
            generation,
            tmp.path.clone(),
            "match".into(),
            false,
            false,
            active,
            tx,
        );
        let mut matches = Vec::new();
        for event in rx.try_iter() {
            if let ContentEvent::MatchBatch { results, .. } = event {
                matches.extend(results);
            }
        }
        assert_eq!(matches.len(), 2);
        for (name, content) in files {
            let row = matches.iter().find(|row| row.rel_path == name).unwrap();
            assert_eq!(row.abs_path, tmp.path.join(name));
            assert_eq!(row.snippet, content);
        }
    }
}

#[test]
fn a_missing_git_executable_falls_back_to_visible_files() {
    let tmp = TempDir::new("missing-git");
    write(&tmp.path.join("src/main.rs"), "");
    write(&tmp.path.join(".hidden/private"), "");
    write(&tmp.path.join(".git/internal"), "");
    let git = || Command::new(tmp.path.join("unavailable-git"));
    let paths = list_index_paths(&tmp.path, false, false, git(), || false).unwrap();
    assert_eq!(paths, [PathBuf::from("src/main.rs")]);
    let paths = list_index_paths(&tmp.path, true, false, git(), || false).unwrap();
    assert_eq!(paths.len(), 2);
    assert!(contains_path(&paths, ".hidden/private"));
    assert!(list_index_paths(&tmp.path, true, false, git(), || true)
        .unwrap()
        .is_empty());
}

#[test]
fn stale_requests_cannot_restart_an_old_index_or_content_scan() {
    let tmp = TempDir::new("latest-search");
    write(&tmp.path.join("demo.rs"), "needle");
    let (index_tx, index_rx) = unbounded();
    let (content_tx, content_rx) = unbounded();
    for generation in 1..=30 {
        index_tx
            .send(IndexCommand::BuildIndex {
                generation,
                root: tmp.path.clone(),
                show_ignored: false,
                show_hidden: false,
            })
            .unwrap();
        content_tx
            .send(ContentCommand::Search {
                generation,
                root: tmp.path.clone(),
                query: "needle".into(),
                show_ignored: false,
                show_hidden: false,
            })
            .unwrap();
    }
    index_tx.send(IndexCommand::Shutdown).unwrap();
    content_tx.send(ContentCommand::Shutdown).unwrap();
    let (events, out) = unbounded();
    index_coordinator_loop(index_rx, events, Arc::new(AtomicU64::new(30)));
    assert!(matches!(
        out.try_iter().collect::<Vec<_>>().as_slice(),
        [
            IndexEvent::Started { generation: 30 },
            IndexEvent::Batch {
                generation: 30,
                total_indexed: 1,
                ..
            },
            IndexEvent::Done {
                generation: 30,
                total_files: 1,
                ..
            }
        ]
    ));
    let (events, out) = unbounded();
    content_coordinator_loop(content_rx, events, Arc::new(AtomicU64::new(30)));
    assert!(matches!(
        out.try_iter().collect::<Vec<_>>().as_slice(),
        [
            ContentEvent::Started { generation: 30 },
            ContentEvent::MatchBatch { generation: 30, .. },
            ContentEvent::Done {
                generation: 30,
                total_matches: 1,
                ..
            }
        ]
    ));
}
