//! Source-only worker, editor and turn-completion tests.

use super::*;

#[test]
fn observed_source_change_never_attributes_edits_or_advances_turn_metrics() {
    let mut state = state_for_test();
    state.workspace_root = "work".into();
    state.gitignored_dirs.push("private".into());
    let source = Path::new("work/src/game.c");
    note_source_activity(&mut state, source);
    assert!(state.last_source_change_seen.is_none());
    AgentBusEvent::TurnStarted {
        agent_id: "writer".into(),
        mission_id: None,
        resume_thread_id: None,
    }
    .apply(&mut state);
    let turn = &state.agents.active_turns["writer"];
    let times = (turn.last_output_at, turn.last_heartbeat_at);
    for path in [
        "other/game.c",
        "work/../game.c",
        "work/.nit/game.c",
        "work/target/game.c",
        "work/private/game.c",
        "work/cover.png",
    ] {
        note_source_activity(&mut state, Path::new(path));
        assert!(state.last_source_change_seen.is_none(), "{path}");
    }
    note_source_activity(&mut state, source);
    let turn = &state.agents.active_turns["writer"];
    assert!(state.last_source_change_seen.unwrap() >= turn.started_at);
    assert_eq!(times, (turn.last_output_at, turn.last_heartbeat_at));
    assert!(state.genome_turn_modified["writer"].is_empty());
    assert!(state.genome_mission_modified.is_empty());
}

#[test]
fn all_worker_paths_produce_only_source_reviews() {
    let state = state_for_test_in_workspace("source-review");
    let path = state.workspace_root.join("source.rs");
    let text = "fn parse(ok: bool) { if ok { return; } }\n".repeat(30);
    fs::write(&path, &text).unwrap();
    let worker = crate::genome_worker::GenomeWorker::new();
    assert!(worker.evaluate_editor(path.clone(), text));
    assert!(worker.evaluate_saved_file(path.clone()));
    assert!(worker.evaluate_from_disk_workspace_scan(path.clone()));
    assert!(worker.evaluate_from_disk(path, "worker".into()));
    for _ in 0..4 {
        let result = worker
            .rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap();
        let report = result.report.unwrap();
        assert_eq!(report.file_path, result.path);
        assert!(report.recommendations.is_empty());
        assert_eq!(report.function_scores.len(), 30);
        assert!(report
            .function_scores
            .iter()
            .all(|score| (score.cyclomatic, score.cognitive) == (2, 3)));
    }
}

#[test]
fn source_save_and_turn_report_function_counts() {
    let mut state = state_for_test_in_workspace("source-status");
    state.settings.genome.genome_context_enabled = true;
    let path = state.workspace_root.join("parser.rs");
    fs::write(&path, "fn parse() {}\n").unwrap();
    let worker = crate::genome_worker::GenomeWorker::new();
    let mut scan = crate::workspace_scan::WorkspaceScanRuntime::new();
    let mut drain = |state: &mut AppState| {
        drain_genome_results(state, &worker, &mut scan);
        std::thread::sleep(std::time::Duration::from_millis(2));
    };
    let deadline = Instant::now() + std::time::Duration::from_secs(10);
    assert!(worker.evaluate_saved_file(path.clone()));
    while !state.genome_reports.contains_key(&path) {
        assert!(Instant::now() < deadline);
        drain(&mut state);
    }
    assert_eq!(
        state.status.as_deref(),
        Some("Saved — source review · 1 function detected")
    );
    state
        .genome_turn_modified
        .insert("worker".into(), [path.clone()].into_iter().collect());
    fs::write(&path, "fn parse() {}\nfn render() {}\n").unwrap();
    dispatch_turn_genome_evals(&mut state, &worker, "worker", &None);
    while state.genome_eval_batches.contains_key("worker") {
        assert!(Instant::now() < deadline);
        drain(&mut state);
    }
    let diff = state.last_genome_diff.unwrap();
    assert!(diff.contains("source review · 2 functions detected"));
    assert!(!diff.contains("simulation"));
}

#[test]
fn dispatch_turn_genome_evals_tracks_per_agent_batches_independently() {
    let mut state = state_for_test_in_workspace("genome-batches");
    state.settings.genome.genome_context_enabled = true;

    let workspace = state.workspace_root.clone();
    let file_a1 = workspace.join("a1.rs");
    let file_a2 = workspace.join("a2.rs");
    let file_b1 = workspace.join("b1.rs");
    fs::write(&file_a1, "fn a1() {}\n").unwrap();
    fs::write(&file_a2, "fn a2() {}\n").unwrap();
    fs::write(&file_b1, "fn b1() {}\n").unwrap();

    state.genome_turn_modified.insert(
        "agent-A".into(),
        [file_a1.clone(), file_a2.clone()].into_iter().collect(),
    );
    state
        .genome_turn_modified
        .insert("agent-B".into(), [file_b1.clone()].into_iter().collect());

    let genome = crate::genome_worker::GenomeWorker::new();

    // Interleave the dispatches the way parallel swarm would.
    super::dispatch_turn_genome_evals(&mut state, &genome, "agent-A", &Some("mis-A".into()));
    super::dispatch_turn_genome_evals(&mut state, &genome, "agent-B", &Some("mis-B".into()));

    let batch_a = state
        .genome_eval_batches
        .get("agent-A")
        .expect("agent-A batch present");
    let batch_b = state
        .genome_eval_batches
        .get("agent-B")
        .expect("agent-B batch present");
    assert_eq!(batch_a.pending, 2, "A has 2 pending files");
    assert_eq!(batch_b.pending, 1, "B has 1 pending file");
    assert_eq!(batch_a.mission_id.as_deref(), Some("mis-A"));
    assert_eq!(batch_b.mission_id.as_deref(), Some("mis-B"));
}

#[test]
fn unreadable_file_does_not_stall_a_batch() {
    let mut state = state_for_test_in_workspace("source-missing");
    state.settings.genome.genome_context_enabled = true;
    let missing = state.workspace_root.join("missing.rs");
    state
        .genome_turn_modified
        .insert("worker".into(), [missing].into_iter().collect());
    let worker = crate::genome_worker::GenomeWorker::new();
    let mut scan = crate::workspace_scan::WorkspaceScanRuntime::new();
    dispatch_turn_genome_evals(&mut state, &worker, "worker", &None);
    let deadline = Instant::now() + std::time::Duration::from_secs(10);
    while state.genome_eval_batches.contains_key("worker") {
        assert!(Instant::now() < deadline);
        drain_genome_results(&mut state, &worker, &mut scan);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(state.last_genome_diff.is_none());
}

/// Each authoritative eval request must carry the dispatching agent_id all
/// the way to the worker's output so `drain_genome_results` can route
/// decrements to the right batch.
#[test]
fn genome_worker_evaluate_from_disk_tags_result_with_agent_id() {
    let workspace = std::env::temp_dir().join(format!(
        "nit-genome-tag-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos(),
    ));
    fs::create_dir_all(&workspace).expect("create workspace");
    let path = workspace.join("tagged.rs");
    fs::write(&path, "fn main() {}\n").unwrap();

    let genome = crate::genome_worker::GenomeWorker::new();
    assert!(genome.evaluate_from_disk(path.clone(), "agent-X".into()));

    let result = genome
        .rx
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("eval result");
    assert_eq!(result.agent_id.as_deref(), Some("agent-X"));
    assert_eq!(result.path, path);
    assert!(!result.save_eval);
    assert!(result.report.is_some());

    let _ = fs::remove_dir_all(&workspace);
}

#[test]
fn prior_turn_cannot_finish_a_new_batch_or_replace_current_source() {
    for mid in [None, Some("same-mission".to_string())] {
        let mut state = state_for_test_in_workspace("ordered-review");
        let path = state.workspace_root.join("changed.rs");
        state
            .genome_turn_modified
            .insert("worker".into(), [path.clone()].into_iter().collect());
        let worker = crate::genome_worker::GenomeWorker::new();
        let mut scan = crate::workspace_scan::WorkspaceScanRuntime::new();
        let submit = |state: &mut AppState, text: &str| {
            fs::write(&path, text).unwrap();
            dispatch_turn_genome_evals(state, &worker, "worker", &mid);
            worker
                .rx
                .recv_timeout(std::time::Duration::from_secs(10))
                .unwrap()
        };
        let first = submit(&mut state, "fn old() {}");
        let second = submit(&mut state, "fn current() {}\nfn added() {}");
        worker.deliver(first);
        drain_genome_results(&mut state, &worker, &mut scan);
        assert_eq!(state.genome_eval_batches["worker"].pending, 1);
        assert!(!state.genome_reports.contains_key(&path));
        worker.deliver(second);
        drain_genome_results(&mut state, &worker, &mut scan);
        assert!(state.genome_eval_batches.is_empty());
        assert_eq!(state.genome_reports[&path].function_scores.len(), 2);
    }
}
