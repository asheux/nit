use super::*;
use nit_core::verification::ProofObservation;
use nit_core::Buffer;
use std::path::PathBuf;

fn workspace() -> (tempfile::TempDir, AppState) {
    let dir = tempfile::tempdir().unwrap();
    let mut state = AppState::new(
        dir.path().to_owned(),
        Buffer::empty("open", Some(dir.path().join("unrelated.rs"))),
        Buffer::empty("notes", None),
    );
    state.verification.enabled = true;
    state.settings.genome.genome_context_enabled = false;
    (dir, state)
}

fn start(state: &mut AppState, agent: &str) {
    AgentBusEvent::TurnStarted {
        agent_id: agent.into(),
        mission_id: None,
        resume_thread_id: None,
    }
    .apply(state);
}

fn write(state: &mut AppState, agent: &str, path: impl Into<PathBuf>) {
    AgentBusEvent::FileWrite {
        agent_id: agent.into(),
        mission_id: None,
        path: path.into(),
    }
    .apply(state);
}

fn observe(state: &mut AppState, agent: &str, observation: ProofObservation) {
    AgentBusEvent::ProofObserved {
        agent_id: agent.into(),
        observation,
    }
    .apply(state);
}

fn finish(state: &mut AppState, agent: &str, failure: Option<&str>) {
    finish_with_workers(state, agent, failure, None, None);
}

fn finish_with_workers(
    state: &mut AppState,
    agent: &str,
    failure: Option<&str>,
    genome: Option<&GenomeWorker>,
    gate: Option<&CompileGateWorker>,
) {
    let event = match failure {
        Some(message) => AgentBusEvent::TurnFailed {
            agent_id: agent.into(),
            mission_id: None,
            thread_id: None,
            token_count: None,
            message: message.into(),
        },
        None => AgentBusEvent::TurnCompleted {
            agent_id: agent.into(),
            mission_id: None,
            thread_id: None,
            token_count: None,
            message: "done".into(),
        },
    };
    let (codex, _codex_commands) = CodexRunner::test_channel();
    let (claude, _claude_commands) = ClaudeRunner::test_channel();
    drain_codex_event(
        state,
        &mut VitalsState::default(),
        &codex,
        &claude,
        &mut SwarmRuntime::default(),
        &mut ShadowRuntime::default(),
        genome,
        gate,
        event,
    );
}

#[test]
fn advisory_checks_only_consume_edits_once_and_keep_partial_failures() {
    let (dir, mut state) = workspace();
    state.verification.enabled = false;
    state.settings.genome.genome_context_enabled = true;
    let genome = GenomeWorker::new();
    let gate = CompileGateWorker::new();
    let finish = |state: &mut AppState, error| {
        finish_with_workers(state, "writer", error, Some(&genome), Some(&gate));
    };
    let file = dir.path().join("crates/parser/src/lib.rs");
    start(&mut state, "writer");
    let mut queued = state.agents.active_turns["writer"].clone();
    write(&mut state, "writer", &file);
    finish(&mut state, Some("turn limit"));
    let batch = state.genome_eval_batches["writer"].submission_epoch;
    finish(&mut state, Some("turn limit"));
    finish(&mut state, None);
    assert_eq!(state.genome_eval_batches["writer"].submission_epoch, batch);

    // The next queued dispatch has reserved this lane but never started.
    queued.stage = Some("queued".into());
    state.agents.active_turns.insert("writer".into(), queued);
    finish(&mut state, Some("runner stopped before startup"));
    assert_eq!(state.genome_eval_batches["writer"].submission_epoch, batch);

    start(&mut state, "writer");
    write(&mut state, "writer", file);
    finish(&mut state, Some("Cancelled (MCP reconnect)"));
    assert!(state.genome_eval_batches.is_empty());
    assert!(gate.cancellations.cancelled_since("writer", 0));
}

#[test]
fn status_updates_skip_artifact_resolution_but_terminal_events_keep_the_pin() {
    let (_dir, mut state) = workspace();
    let swarm = SwarmRuntime::default();
    state.agents.artifacts_popup_open = true;
    state.agents.artifacts_popup_reply_idx = Some(3);
    for event in [
        AgentBusEvent::TurnHeartbeat {
            agent_id: "writer".into(),
            mission_id: None,
        },
        AgentBusEvent::TurnStage {
            agent_id: "writer".into(),
            mission_id: None,
            stage: "Working".into(),
        },
        AgentBusEvent::TurnProgress {
            agent_id: "writer".into(),
            mission_id: None,
            message: "Checking the result".into(),
        },
    ] {
        assert!(snapshot_pinned_popup_ref(&state, &swarm, &event).is_none());
    }
    let finished = AgentBusEvent::TurnCompleted {
        agent_id: "writer".into(),
        mission_id: None,
        thread_id: None,
        token_count: None,
        message: "Done".into(),
    };
    assert!(matches!(
        snapshot_pinned_popup_ref(&state, &swarm, &finished),
        Some(agent_ops_view::ArtifactsPopupRef::Message { idx: 3 })
    ));
    state
        .pending_claim_retries
        .push(nit_core::state::ClaimRetryRequest {
            agent_id: "writer".into(),
            path: "report.md".into(),
            conflicting_holder: "other".into(),
            conflicting_kind: "ExclusiveWrite".into(),
            conflicting_rationale: "Pending work".into(),
        });
    let heartbeat = AgentBusEvent::TurnHeartbeat {
        agent_id: "writer".into(),
        mission_id: None,
    };
    assert!(snapshot_pinned_popup_ref(&state, &swarm, &heartbeat).is_some());
}

#[test]
fn proof_observations_only_survive_the_corresponding_terminal() {
    let (_dir, mut state) = workspace();
    state.verification.harness = Some("proof.c".into());
    let first = ProofObservation {
        after: Some(Default::default()),
        changed: true,
    };
    let second = ProofObservation {
        after: None,
        changed: false,
    };
    start(&mut state, "first");
    observe(&mut state, "first", first.clone());
    start(&mut state, "second");
    observe(&mut state, "second", second.clone());
    finish(&mut state, "second", Some("turn limit"));
    assert_eq!(state.verification.pending_observations.pop(), Some(second));
    finish(&mut state, "second", None);
    assert!(state.verification.pending_observations.is_empty());
    finish(&mut state, "first", None);
    assert_eq!(state.verification.pending_observations.pop(), Some(first));
    assert!(state.verification.turn_observations.is_empty());
    assert!(state.verification.pending_turns.is_empty());

    for message in [
        nit_core::OPERATOR_CANCEL_TURN_MESSAGE,
        "Cancelled (MCP stop)",
    ] {
        start(&mut state, "writer");
        observe(
            &mut state,
            "writer",
            ProofObservation {
                after: None,
                changed: false,
            },
        );
        write(&mut state, "writer", "partial.c");
        finish(&mut state, "writer", Some(message));
        assert!(state.verification.turn_observations.is_empty());
        assert!(state.verification.pending_observations.is_empty());
        assert!(state.verification.pending_turns.is_empty());
    }
}

#[test]
fn evicting_a_reported_input_from_the_scan_queue_preserves_its_proof_request() {
    let (_dir, mut state) = workspace();
    state
        .verification
        .watched_paths
        .insert(state.workspace_root.join("watched.c"));
    start(&mut state, "first");
    write(&mut state, "first", "watched.c");
    finish(&mut state, "first", None);
    for _ in 0..MAX_VERIFICATION_TURNS {
        start(&mut state, "other");
        write(&mut state, "other", "other.c");
        finish(&mut state, "other", None);
    }
    assert!(state
        .verification
        .pending_turns
        .iter()
        .all(|turn| turn.agent == "other"));
    assert!(state.verification.agent_proof_requested);
}

#[test]
fn interleaved_and_reused_lanes_keep_independent_reports() {
    let (dir, mut state) = workspace();
    start(&mut state, "first");
    start(&mut state, "second");
    write(&mut state, "first", "a.rs");
    write(&mut state, "second", "b.py");
    finish(&mut state, "second", Some("turn limit"));
    write(&mut state, "first", dir.path().join("a.rs"));
    finish(&mut state, "first", None);
    start(&mut state, "second");
    write(&mut state, "second", "c.rs");
    finish(&mut state, "second", None);
    finish(&mut state, "second", None);
    start(&mut state, "first");
    finish(&mut state, "first", None);

    let pending = &state.verification.pending_turns;
    assert_eq!(pending.len(), 3);
    let expected = [("second", "b.py"), ("first", "a.rs"), ("second", "c.rs")];
    for (turn, (agent, file)) in pending.iter().zip(expected) {
        assert_eq!(turn.agent, agent);
        assert_eq!(turn.paths, [dir.path().join(file)]);
        assert!(!turn.truncated);
    }
    assert!(!state.verification.scan_requested);
    assert!(!state.verification.requested);
}

#[test]
fn cancelled_disabled_and_out_of_scope_turns_do_not_request_checks() {
    let (dir, mut state) = workspace();
    for cancel in [
        nit_core::OPERATOR_CANCEL_TURN_MESSAGE,
        "Cancelled (MCP stop)",
    ] {
        start(&mut state, "writer");
        write(&mut state, "writer", "partial.rs");
        finish(&mut state, "writer", Some(cancel));
    }
    state.gitignored_dirs.push("cache".into());
    start(&mut state, "writer");
    for path in ["docs.md", "target/x.rs", "cache/i.rs", "src/../../x.rs"] {
        write(&mut state, "writer", path);
    }
    write(
        &mut state,
        "writer",
        dir.path().with_file_name("outside.rs"),
    );
    finish(&mut state, "writer", None);
    state.verification.enabled = false;
    start(&mut state, "writer");
    write(&mut state, "writer", "inside.rs");
    finish(&mut state, "writer", None);
    assert!(state.verification.pending_turns.is_empty());
}

#[test]
fn exec_hints_are_private_to_one_live_turn_and_never_claim_writes() {
    let (dir, mut state) = workspace();
    let path = dir.path().join("src/local.rs");
    let hint = AgentBusEvent::VerificationHints {
        turn: nit_core::verification::VerificationTurn {
            agent: "exec".into(),
            paths: vec![path.clone()],
            truncated: false,
        },
    };
    hint.apply(&mut state);
    assert!(state.verification.turn_hints.is_empty());
    start(&mut state, "exec");
    hint.apply(&mut state);
    start(&mut state, "exec");
    assert!(state.verification.turn_hints.is_empty());
    hint.apply(&mut state);
    finish(
        &mut state,
        "exec",
        Some(nit_core::OPERATOR_CANCEL_TURN_MESSAGE),
    );
    assert!(state.verification.turn_hints.is_empty());
    assert!(state.verification.pending_turns.is_empty());

    start(&mut state, "exec");
    hint.apply(&mut state);
    start(&mut state, "other");
    finish(&mut state, "other", None);
    assert!(state.verification.pending_turns.is_empty());
    assert!(state.genome_turn_modified["exec"].is_empty());
    assert!(state.genome_mission_modified.is_empty());
    assert!(state.substrate.claims.is_empty());
    assert!(state.pending_claim_retries.is_empty());
    finish(&mut state, "exec", Some("partial failure"));
    finish(&mut state, "exec", None);
    assert!(state.verification.turn_hints.is_empty());
    assert_eq!(state.verification.pending_turns.len(), 1);
    assert_eq!(state.verification.pending_turns[0].paths, [path]);
}

#[test]
fn queue_and_path_overflows_are_visible_and_agent_labels_are_safe() {
    let (_dir, mut state) = workspace();
    let agent = format!("writer\n\u{1b}\u{202e}{}", "x".repeat(100));
    state.genome_turn_modified.insert(
        agent.clone(),
        (0..=MAX_TURN_PATHS)
            .map(|n| PathBuf::from(format!("{n}.rs")))
            .collect(),
    );
    capture_verification_turn(&mut state, &agent);
    let turn = &state.verification.pending_turns[0];
    assert_eq!(turn.paths.len(), MAX_TURN_PATHS);
    assert!(turn.truncated);
    assert!(turn.agent.len() <= 40 && turn.agent.chars().all(|c| c.is_ascii_graphic()));

    state.genome_turn_modified.insert(
        "writer".into(),
        [PathBuf::from("only.rs")].into_iter().collect(),
    );
    for _ in 0..MAX_VERIFICATION_TURNS {
        capture_verification_turn(&mut state, "writer");
    }
    let pending = &state.verification.pending_turns;
    assert_eq!(pending.len(), MAX_VERIFICATION_TURNS);
    assert_eq!(pending[0].agent, "writer");
    assert!(!pending[0].truncated);
    assert!(pending.back().unwrap().truncated);
}
