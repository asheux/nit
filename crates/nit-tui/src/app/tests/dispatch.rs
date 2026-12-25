//! Dispatch / queue smoke tests separate from the larger swarm flow.
//! Verifies queue_len accounting on AgentLane and AgentStatus transitions.

use super::*;

fn fresh_lane(id: &str, kind: nit_core::AgentLaneKind) -> nit_core::AgentLane {
    nit_core::AgentLane {
        id: id.to_string(),
        role: "main".to_string(),
        lane: "default".to_string(),
        kind,
        status: nit_core::AgentStatus::Idle,
        heartbeat_age_secs: 0,
        queue_len: 0,
        current_mission: None,
        last_message: String::new(),
        shadow: false,
    }
}

#[test]
fn fresh_lane_has_zero_queue_depth() {
    let lane = fresh_lane("codex-main", nit_core::AgentLaneKind::Codex);
    assert_eq!(lane.queue_len, 0);
}

#[test]
fn queue_len_increments_on_enqueue() {
    let mut lane = fresh_lane("codex-main", nit_core::AgentLaneKind::Codex);
    lane.queue_len = lane.queue_len.saturating_add(1);
    assert_eq!(lane.queue_len, 1);
}

#[test]
fn queue_len_saturates_subtract() {
    let mut lane = fresh_lane("claude-main", nit_core::AgentLaneKind::Claude);
    lane.queue_len = lane.queue_len.saturating_sub(1);
    assert_eq!(lane.queue_len, 0);
}

#[test]
fn status_transitions_back_to_idle() {
    let mut lane = fresh_lane("codex-main", nit_core::AgentLaneKind::Codex);
    lane.status = nit_core::AgentStatus::Running;
    lane.status = nit_core::AgentStatus::Idle;
    assert_eq!(lane.status, nit_core::AgentStatus::Idle);
}

#[test]
fn swarm_conflicts_and_interventions_warn_without_dispatching_writers() {
    let mut state = state_for_test();
    let mut lane = fresh_lane("worker", nit_core::AgentLaneKind::Codex);
    lane.current_mission = Some("mis-001".into());
    state.agents.agents.push(lane);
    state.agents.missions.push(verifying_swarm());
    state
        .pending_claim_retries
        .push(nit_core::ClaimRetryRequest {
            agent_id: "worker".into(),
            path: "parser.rs".into(),
            conflicting_holder: "other".into(),
            conflicting_kind: "ExclusiveWrite".into(),
            conflicting_rationale: "owns parser".into(),
        });
    state.pending_interventions.push(nit_core::Intervention {
        arbiter_name: "test",
        kind: nit_core::InterventionKind::RedispatchWithEscalatedPrompt {
            prompt: "fix".into(),
        },
        target: nit_core::InterventionTarget::Agent {
            agent_id: "worker".into(),
        },
        rationale: "duplicate work".into(),
        payload: serde_json::Value::Null,
        decided_at_gen: 0,
    });
    let mut vitals = VitalsState::default();
    let (codex, codex_commands) = CodexRunner::test_channel();
    let (claude, claude_commands) = ClaudeRunner::test_channel();
    drain_pending_claim_retries(&mut state, &mut vitals, &codex, &claude);
    drain_pending_interventions(&mut state, &mut vitals, &codex, &claude);
    let diagnostics = &state.agents.diag_events;
    assert!(diagnostics
        .iter()
        .any(|d| d.message.contains("owns parser")));
    assert!(diagnostics
        .iter()
        .any(|d| d.message.contains("duplicate work")));
    assert!(state.genome_retry_counts.is_empty());
    assert!(codex_commands.try_recv().is_err());
    assert!(claude_commands.try_recv().is_err());
    state
        .agents
        .agents_get_mut("worker")
        .unwrap()
        .current_mission = None;
    assert!(!swarm_owns_retry(&state, "worker", None));
}

#[test]
fn late_swarm_source_reports_update_cache_without_queuing_writes() {
    let mut state = state_for_test_in_workspace("swarm-genome-late");
    let mut lane = fresh_lane("worker", nit_core::AgentLaneKind::Codex);
    lane.current_mission = Some("mis-001".into());
    state.agents.agents.push(lane);
    state.agents.missions.push(verifying_swarm());
    state.settings.genome.genome_context_enabled = true;
    let path = state.workspace_root.join("parser.rs");
    fs::write(&path, "fn parse() {}\n".repeat(60)).unwrap();
    state
        .genome_turn_modified
        .insert("worker".into(), [path.clone()].into_iter().collect());
    let mut scan = crate::workspace_scan::WorkspaceScanRuntime::new();
    let genome = crate::genome_worker::GenomeWorker::new();
    dispatch_turn_genome_evals(&mut state, &genome, "worker", &Some("mis-001".into()));
    state
        .agents
        .agents_get_mut("worker")
        .unwrap()
        .current_mission = None;
    let deadline = Instant::now() + std::time::Duration::from_secs(10);
    while state.genome_eval_batches.contains_key("worker") {
        assert!(Instant::now() < deadline);
        drain_genome_results(&mut state, &genome, &mut scan);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(state.genome_reports.contains_key(&path));
    assert_eq!(state.genome_reports[&path].function_scores.len(), 60);
    assert!(state.last_genome_diff.is_some());
    assert!(state.genome_retry_counts.is_empty());
}

#[test]
fn agent_context_shows_source_ranges_without_presets_or_other_agents_results() {
    use crate::codex_runner::CodexCommand;

    let mut state = state_for_test();
    state
        .agents
        .agents
        .push(fresh_lane("worker", nit_core::AgentLaneKind::Codex));
    let path = state.workspace_root.join("parser.rs");
    let text = "fn parse(ok: bool) { if ok { return; } }";
    let report = nit_core::genome_report::compute_source_report(text, &path);
    assert_eq!(report.function_scores.len(), 1);
    state.genome_reports.insert(path.clone(), report);
    state
        .genome_turn_modified
        .insert("worker".into(), [path].into_iter().collect());
    state.last_genome_diff = Some("unrelated.rs · 10 functions detected".into());
    let mut vitals = VitalsState::default();
    let (codex, rx) = CodexRunner::test_channel();
    super::super::dispatch::dispatch_agent_prompt(
        &mut state,
        &mut vitals,
        Some(&codex),
        None,
        "worker".into(),
        None,
        "Check parser".into(),
    );
    let CodexCommand::RunTurn { prompt, .. } = rx.try_recv().unwrap() else {
        panic!("expected a turn");
    };
    assert!(prompt.contains("parser.rs"));
    assert!(prompt.contains("lines 1-1: 2 control-flow nodes, nesting-weighted count 3"));
    assert!(!prompt.to_ascii_lowercase().contains("simulation"));
    assert!(prompt.contains("[/genome context]\n\nCheck parser"));
    assert!(prompt.contains("\"parser.rs\": 1 function"), "{prompt}");
    assert!(!prompt.contains("unrelated.rs"), "{prompt}");
}

#[test]
fn queued_claude_turns_only_send_selected_or_configured_effort() {
    use crate::claude_runner::ClaudeCommand;

    let mut state = state_for_test();
    let mut vitals = VitalsState::default();
    let (claude, commands) = ClaudeRunner::test_channel();
    for (id, default, selected, expected) in [
        ("claude", None, None, None),
        ("claude-novel-6", None, None, None),
        ("sonnet", Some("medium"), None, Some("medium")),
        ("opus", Some("high"), Some("low"), Some("low")),
    ] {
        state
            .agents
            .agents
            .push(fresh_lane(id, nit_core::AgentLaneKind::Claude));
        if let Some(value) = default {
            state
                .agents
                .claude_default_effort
                .insert(id.into(), value.into());
        }
        if let Some(value) = selected {
            state
                .agents
                .claude_selected_effort
                .insert(id.into(), value.into());
        }
        enqueue_claude_turn(
            &mut state,
            &mut vitals,
            Some(id.into()),
            None,
            "hello".into(),
            None,
        );
        maybe_dispatch_next_queued_claude_turn(&mut state, &mut vitals, Some(&claude));
        let ClaudeCommand::RunTurn { model, effort, .. } = commands.try_recv().unwrap() else {
            panic!("expected Claude turn");
        };
        assert_eq!(model, id);
        assert_eq!(effort.as_deref(), expected, "{id}");
    }
}

#[test]
fn swarm_dispatch_keeps_per_task_permissions_when_a_lane_is_reused() {
    use crate::claude_runner::ClaudeCommand;
    use crate::codex_runner::CodexCommand;
    use crate::swarm::SwarmDispatch;
    use nit_core::AgentLaneKind::{Claude, Codex};

    for kind in [Codex, Claude] {
        let mut state = state_for_test();
        state.workspace_access =
            nit_core::state::WorkspaceAccess::enable_auto(state.workspace_root.clone());
        let mut vitals = VitalsState::default();
        let (codex, codex_rx) = CodexRunner::test_channel();
        let (claude, claude_rx) = ClaudeRunner::test_channel();
        state.agents.agents.push(fresh_lane("worker", kind));
        for map in [
            &mut state.agents.codex_mission_thread_ids,
            &mut state.agents.claude_mission_session_ids,
        ] {
            map.entry("mission".into())
                .or_default()
                .insert("worker".into(), "prior-writer-session".into());
        }
        // The first task dispatches immediately. The next two share a
        // queue but require opposite permissions on the same roster lane.
        for read_only in [true, false, true] {
            dispatch_swarm_prompt(
                &mut state,
                &mut vitals,
                Some(&codex),
                Some(&claude),
                SwarmDispatch {
                    read_only,
                    agent_id: "worker".into(),
                    mission_id: "mission".into(),
                    task_role: None,
                    prompt: "same text".into(),
                },
            );
        }
        for expected in [true, false, true] {
            let (restricted, resume, granted) = if kind == Codex {
                let CodexCommand::RunTurn {
                    auto,
                    read_only,
                    resume_thread_id,
                    ..
                } = codex_rx.try_recv().unwrap()
                else {
                    panic!("expected Codex turn")
                };
                (read_only, resume_thread_id, auto)
            } else {
                let ClaudeCommand::RunTurn {
                    auto,
                    read_only,
                    resume_session_id,
                    ..
                } = claude_rx.try_recv().unwrap()
                else {
                    panic!("expected Claude turn")
                };
                (read_only, resume_session_id, auto)
            };
            assert_eq!(restricted, expected);
            assert_eq!(granted.is_some_and(|grant| grant.active()), !expected);
            assert!(resume.is_none());
            state.agents.active_turns.remove("worker");
            maybe_dispatch_next_queued_codex_turn(&mut state, &mut vitals, Some(&codex));
            maybe_dispatch_next_queued_claude_turn(&mut state, &mut vitals, Some(&claude));
        }
        assert!(state.agents.queued_codex_turns.is_empty());
        assert!(state.agents.queued_claude_turns.is_empty());
    }
}

#[test]
fn vitals_follow_the_oldest_running_turn_and_ignore_waiting_agents() {
    use crate::vitals::LabCriticality;
    use nit_core::{AgentLaneKind, McpConnectionState};

    let mut state = state_for_test();
    let mut vitals = VitalsState::default();
    let now = Instant::now();
    let dt = Duration::from_millis(250);
    let mut queued = fresh_lane("queued", AgentLaneKind::Codex);
    queued.queue_len = 1;
    queued.status = AgentStatus::Waiting;
    state.agents.agents.push(queued);
    state.agents.mcp.state = McpConnectionState::Connecting;
    state.agents.active_turns.insert(
        "queued".into(),
        nit_core::state::AgentTurnState {
            progress: None,
            started_at: now,
            last_heartbeat_at: now,
            last_output_at: now,
            stage: Some("queued".into()),
        },
    );
    let idle = sample_agent_vitals(&state, &mut vitals, now + Duration::from_secs(60), dt);
    assert_eq!(idle.criticality, LabCriticality::Idle);
    assert!(!idle.job_running && idle.hb_age.is_none());

    for id in ["integrate", "review"] {
        state
            .agents
            .agents
            .push(fresh_lane(id, AgentLaneKind::Codex));
        AgentBusEvent::TurnStarted {
            agent_id: id.into(),
            mission_id: None,
            resume_thread_id: None,
        }
        .apply(&mut state);
    }
    let start = state.agents.active_turns["integrate"].last_heartbeat_at;
    for (ms, level) in [
        (0, LabCriticality::Ok),
        (2250, LabCriticality::Ok),
        (4000, LabCriticality::Warn),
        (5000, LabCriticality::Hot),
        (10000, LabCriticality::Crit),
    ] {
        let age = Duration::from_millis(ms);
        let time = start + age;
        state
            .agents
            .active_turns
            .get_mut("review")
            .unwrap()
            .last_heartbeat_at = time;
        let snap = sample_agent_vitals(&state, &mut vitals, time, dt);
        assert_eq!(snap.criticality, level);
        assert_eq!(snap.hb_age, Some(age));
    }
    let recovered = start + Duration::from_secs(11);
    state
        .agents
        .active_turns
        .get_mut("integrate")
        .unwrap()
        .last_heartbeat_at = recovered;
    let snap = sample_agent_vitals(&state, &mut vitals, recovered, dt);
    assert_eq!(snap.criticality, LabCriticality::Ok);
    assert_eq!(snap.hb_age, Some(Duration::from_secs(1)));
    state.agents.mcp.state = McpConnectionState::Error;
    let snap = sample_agent_vitals(&state, &mut vitals, recovered, dt);
    assert_eq!(snap.criticality, LabCriticality::Warn);
    assert_eq!(snap.reason, "Link error");
}
