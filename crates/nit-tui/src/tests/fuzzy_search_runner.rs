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

fn content_events(root: &Path, generation: u64, query: &str) -> Receiver<ContentEvent> {
    let mut indexer = FileIndexRunner::spawn();
    indexer.build(1, root.to_owned(), false, false);
    let (cmd_tx, cmd_rx) = unbounded();
    cmd_tx
        .send(ContentCommand::Search {
            generation,
            root: root.to_owned(),
            query: query.into(),
            show_hidden: false,
            show_ignored: false,
        })
        .unwrap();
    cmd_tx.send(ContentCommand::Shutdown).unwrap();
    let (events, out) = unbounded();
    content_coordinator_loop(
        cmd_rx,
        events,
        Arc::new(AtomicU64::new(generation)),
        indexer.cmd_tx.clone(),
    );
    indexer.shutdown();
    out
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
    let event_rx = content_events(&tmp.path, generation, "main");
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
        )
        .unwrap();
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
        replace_with_fuzzy_matches(
            &state,
            &tx,
            Instant::now(),
            &AtomicU64::new(state.query_generation),
        );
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
        let rx = content_events(&tmp.path, generation, "match");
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
    let mut indexer = FileIndexRunner::spawn();
    indexer.build(30, tmp.path.clone(), false, false);
    content_coordinator_loop(
        content_rx,
        events,
        Arc::new(AtomicU64::new(30)),
        indexer.cmd_tx.clone(),
    );
    indexer.shutdown();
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

#[test]
#[ignore = "manual benchmark: 1,024 files, hot repeated content queries"]
fn time_repeated_content_queries() {
    let tmp = TempDir::new("content-timing");
    if git_available() {
        git(&["init", "-q"], &tmp.path);
    }
    let body = "    let state = current_workspace.selection();\n".repeat(128);
    for i in 0..1024 {
        write(
            &tmp.path.join(format!("src/mod{:02}/item{i}.rs", i / 32)),
            &format!("fn entry_{i}() {{\n{body}    dispatch_task_{i}();\n}}\n"),
        );
    }
    let mut indexer = FileIndexRunner::spawn();
    let mut content = ContentSearchRunner::spawn(&indexer);
    indexer.build(1, tmp.path.clone(), false, false);
    loop {
        match indexer.events.recv().unwrap() {
            IndexEvent::Done { total_files, .. } => {
                assert_eq!(total_files, 1024);
                break;
            }
            IndexEvent::Error { message, .. } => panic!("{message}"),
            _ => {}
        }
    }
    let mut generation = 0;
    for (case, queries, expected) in [
        ("capped", ["s", "st", "sta", "state"], MAX_MATCH_RESULTS),
        (
            "sparse",
            [
                "dispatch_task_100",
                "dispatch_task_101",
                "dispatch_task_100",
                "dispatch_task_101",
            ],
            11,
        ),
    ] {
        let mut times = Vec::new();
        for query in queries.into_iter().cycle().take(24) {
            generation += 1;
            let start = Instant::now();
            content.search(generation, tmp.path.clone(), query.into(), false, false);
            loop {
                match content.events.recv().unwrap() {
                    ContentEvent::Done { total_matches, .. } => {
                        assert_eq!(total_matches, expected);
                        break;
                    }
                    ContentEvent::Error { message, .. } => panic!("{message}"),
                    _ => {}
                }
            }
            times.push(start.elapsed());
        }
        let samples = &mut times[4..];
        samples.sort_unstable();
        eprintln!(
            "{case} (20 samples) median {:?}, p95 {:?}",
            samples[10], samples[18]
        );
    }
    content.shutdown();
    indexer.shutdown();
}

fn collect_matches(content: &ContentSearchRunner, generation: u64) -> Vec<SearchResultMatch> {
    let mut matches = Vec::new();
    loop {
        match content
            .events
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap()
        {
            ContentEvent::Started { generation: g } => assert_eq!(g, generation),
            ContentEvent::MatchBatch {
                generation: g,
                results,
            } => {
                assert_eq!(g, generation);
                matches.extend(results);
            }
            ContentEvent::Done {
                generation: g,
                total_matches,
                ..
            } => {
                assert_eq!(g, generation);
                assert_eq!(total_matches, matches.len());
                return matches;
            }
            ContentEvent::Error { message, .. } => panic!("{message}"),
        }
    }
}

#[test]
fn content_uses_current_index_even_during_rebuild_and_rechecks_cached_text() {
    let tmp = TempDir::new("content-rebuild");
    let file = tmp.path.join("first.rs");
    write(&file, "original target");
    write(&tmp.path.join(".hidden"), "target");
    let mut indexer = FileIndexRunner::spawn();
    let mut content = ContentSearchRunner::spawn(&indexer);
    let search = |generation, hidden| {
        content.search(generation, tmp.path.clone(), "target".into(), hidden, false);
        collect_matches(&content, generation)
    };
    // No waits for index events. A search must use the requested index,
    // including when the build has been queued but has not completed.
    indexer.build(1, tmp.path.clone(), false, false);
    assert_eq!(search(1, false).len(), 1);
    write(&file, "different contents");
    write(&tmp.path.join("second.rs"), "target");
    assert!(search(2, false).is_empty());
    indexer.build(2, tmp.path.clone(), false, false);
    let fresh = search(3, false);
    assert_eq!(fresh.len(), 1);
    assert_eq!(fresh[0].rel_path, "second.rs");
    indexer.build(3, tmp.path.clone(), true, false);
    assert_eq!(search(4, true).len(), 2);
    content.cancel();
    content.shutdown();
    indexer.shutdown();
}

#[test]
fn content_counts_unicode_columns_and_returns_one_match_per_crlf_line() {
    let tmp = TempDir::new("content-utf8");
    write(
        &tmp.path.join("demo.txt"),
        &format!(
            "skip\r\n\r\n漢字 🙃 café café\r\nother\r\n{}café",
            "λ".repeat(400)
        ),
    );
    let events = content_events(&tmp.path, 1, "café");
    let rows = events
        .try_iter()
        .flat_map(|event| match event {
            ContentEvent::MatchBatch { results, .. } => results,
            _ => vec![],
        })
        .collect::<Vec<_>>();
    assert_eq!(rows.len(), 2);
    assert_eq!((rows[0].line, rows[0].col), (3, 6));
    assert_eq!(rows[0].snippet, "漢字 🙃 café café");
    assert_eq!((rows[1].line, rows[1].col), (5, 401));
    for row in rows {
        assert_eq!(row.match_len, 4);
        assert_eq!(
            row.snippet
                .chars()
                .skip(row.match_start)
                .take(row.match_len)
                .collect::<String>(),
            "café"
        );
    }
}

#[cfg(unix)]
#[test]
fn replaced_files_and_directories_do_not_follow_links_outside_workspace() {
    use std::os::unix::fs::symlink;
    let tmp = TempDir::new("content-links");
    let root = tmp.path.join("workspace");
    write(&root.join("sub/file.rs"), "target");
    write(&root.join("leaf.rs"), "target");
    write(&tmp.path.join("external/file.rs"), "target outside");
    let mut indexer = FileIndexRunner::spawn();
    let mut content = ContentSearchRunner::spawn(&indexer);
    indexer.build(1, root.clone(), false, false);
    content.search(1, root.clone(), "target".into(), false, false);
    assert_eq!(collect_matches(&content, 1).len(), 2);
    fs::remove_dir_all(root.join("sub")).unwrap();
    fs::remove_file(root.join("leaf.rs")).unwrap();
    symlink(tmp.path.join("external"), root.join("sub")).unwrap();
    symlink(tmp.path.join("external/file.rs"), root.join("leaf.rs")).unwrap();
    content.search(2, root, "target".into(), false, false);
    assert!(collect_matches(&content, 2).is_empty());
    content.shutdown();
    indexer.shutdown();
}

#[test]
fn blank_query_and_index_batch_publish_only_one_window() {
    let (tx, rx) = unbounded();
    let (events, out) = unbounded();
    for cmd in [
        FuzzyCommand::ResetIndex {
            generation: 1,
            root: PathBuf::from("."),
        },
        FuzzyCommand::Query {
            generation: 2,
            query: String::new(),
        },
        FuzzyCommand::IndexBatch {
            generation: 1,
            files: vec![IndexedFile {
                rel_path: Arc::from(Path::new("foo")),
                rel_lower: "foo".into(),
            }],
        },
        FuzzyCommand::IndexDone { generation: 1 },
    ] {
        tx.send(cmd).unwrap();
    }
    drop(tx);
    fuzzy_loop(rx, events, &AtomicU64::new(2));
    assert!(matches!(
        out.try_iter().collect::<Vec<_>>().as_slice(),
        [FuzzyEvent::ResultsReplace {
            generation: 2,
            total_matches: 1,
            ..
        }]
    ));
}

#[test]
fn superseded_file_query_drops_the_partial_result_set() {
    let state = FuzzyState {
        query: "foo".to_owned(),
        query_generation: 8,
        index: vec![
            IndexedFile {
                rel_path: Arc::from(Path::new("foo.rs")),
                rel_lower: "foo.rs".to_string()
            };
            1024
        ],
        ..Default::default()
    };
    let (tx, rx) = unbounded();
    replace_with_fuzzy_matches(&state, &tx, Instant::now(), &AtomicU64::new(9));
    assert!(rx.is_empty());
}
