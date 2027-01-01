//! Dispatch / queue smoke tests separate from the larger swarm flow.
//! Verifies queue_len accounting on AgentLane and AgentStatus transitions.

use super::*;

pub(super) fn fresh_lane(id: &str, kind: nit_core::AgentLaneKind) -> nit_core::AgentLane {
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
fn direct_dispatch_preserves_the_operator_prompt_on_both_providers() {
    use crate::claude_runner::ClaudeCommand;
    use crate::codex_runner::CodexCommand;
    use nit_core::AgentLaneKind::{Claude, Codex};

    let (_root, mut state) = isolated_test_state();
    let mut vitals = VitalsState::default();
    let (codex, codex_rx) = CodexRunner::test_channel();
    let (claude, claude_rx) = ClaudeRunner::test_channel();
    let text = "Review this diff\n  Keep the indentation.\n";
    for (id, kind) in [("codex", Codex), ("claude", Claude)] {
        state.agents.agents.push(fresh_lane(id, kind));
        super::super::dispatch::dispatch_agent_prompt(
            &mut state,
            &mut vitals,
            Some(&codex),
            Some(&claude),
            id.into(),
            None,
            text.into(),
        );
    }
    let CodexCommand::RunTurn { prompt: codex, .. } = codex_rx.try_recv().unwrap() else {
        panic!("expected a Codex turn");
    };
    let ClaudeCommand::RunTurn { prompt: claude, .. } = claude_rx.try_recv().unwrap() else {
        panic!("expected a Claude turn");
    };
    assert_eq!(codex, text);
    assert_eq!(claude, text);
}

#[test]
fn context_estimates_only_carry_usage_across_real_resumes() {
    use nit_core::AgentLaneKind::{Claude, Codex};

    for kind in [Codex, Claude] {
        for (prompt, has_session, expected) in [
            (TurnPrompt::fresh("task".into()), true, 1),
            (TurnPrompt::fresh_read_only("task".into()), true, 1),
            ("task".into(), false, 1),
            ("task".into(), true, 81),
        ] {
            let mut state = state_for_test();
            let mut vitals = VitalsState::default();
            let agents = &mut state.agents;
            agents.agents.push(fresh_lane("worker", kind));
            let (window, usage, sessions) = if kind == Codex {
                (
                    &mut agents.codex_effective_context_window_tokens,
                    &mut agents.codex_mission_used_tokens,
                    &mut agents.codex_mission_thread_ids,
                )
            } else {
                (
                    &mut agents.claude_effective_context_window_tokens,
                    &mut agents.claude_mission_used_tokens,
                    &mut agents.claude_mission_session_ids,
                )
            };
            window.insert("worker".into(), 100);
            usage
                .entry("mission".into())
                .or_default()
                .insert("worker".into(), 80);
            if has_session {
                sessions
                    .entry("mission".into())
                    .or_default()
                    .insert("worker".into(), "prior".into());
            }
            let (codex, _codex_rx) = CodexRunner::test_channel();
            let (claude, _claude_rx) = ClaudeRunner::test_channel();
            let remaining = if kind == Codex {
                dispatch_codex_prompt(
                    &mut state,
                    &mut vitals,
                    Some(&codex),
                    "worker".into(),
                    Some("mission".into()),
                    prompt,
                );
                &state.agents.codex_mission_context_remaining_pct
            } else {
                dispatch_claude_prompt(
                    &mut state,
                    &mut vitals,
                    Some(&claude),
                    "worker".into(),
                    Some("mission".into()),
                    prompt,
                );
                &state.agents.claude_mission_context_remaining_pct
            };
            assert_eq!(remaining["mission"]["worker"], 100 - expected);
        }
    }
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
    assert!(prompt.starts_with("\n[genome context]\n"));
    assert!(prompt.ends_with("[/genome context]\n\nCheck parser"));
    assert!(crate::steering::matches_chat_prompt(
        &prompt,
        "Check parser",
        str::eq
    ));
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
fn queued_writers_never_inherit_auto_from_a_later_toggle() {
    use crate::claude_runner::ClaudeCommand;
    use crate::codex_runner::CodexCommand;
    use nit_core::state::WorkspaceAccess;
    use nit_core::AgentLaneKind::{Claude, Codex};

    let mut state = state_for_test();
    let root = state.workspace_root.clone();
    let mut vitals = VitalsState::default();
    let (codex, codex_rx) = CodexRunner::test_channel();
    let (claude, claude_rx) = ClaudeRunner::test_channel();
    state.agents.agents.push(fresh_lane("codex", Codex));
    state.agents.agents.push(fresh_lane("claude", Claude));
    let mut queue = |state: &mut AppState, text: &str| {
        enqueue_codex_turn(
            state,
            &mut vitals,
            Some("codex".into()),
            None,
            text.into(),
            None,
        );
        enqueue_claude_turn(
            state,
            &mut vitals,
            Some("claude".into()),
            None,
            text.into(),
            None,
        );
    };
    state.workspace_access = WorkspaceAccess::Ask;
    queue(&mut state, "before Auto");
    state.workspace_access = WorkspaceAccess::enable_auto(root.clone());
    queue(&mut state, "first grant");
    state.workspace_access.grant_for(&root).unwrap().revoke();
    state.workspace_access = WorkspaceAccess::enable_auto(root.clone());
    queue(&mut state, "new grant");
    let current = state.workspace_access.grant_for(&root).unwrap().clone();

    for (text, expected) in [
        ("before Auto", None),
        ("first grant", None),
        ("new grant", Some(current.clone())),
    ] {
        maybe_dispatch_next_queued_codex_turn(&mut state, &mut vitals, Some(&codex));
        maybe_dispatch_next_queued_claude_turn(&mut state, &mut vitals, Some(&claude));
        let CodexCommand::RunTurn { auto, prompt, .. } = codex_rx.try_recv().unwrap() else {
            panic!("expected Codex turn");
        };
        assert_eq!(prompt, text);
        assert_eq!(auto, expected);
        let ClaudeCommand::RunTurn { auto, prompt, .. } = claude_rx.try_recv().unwrap() else {
            panic!("expected Claude turn");
        };
        assert_eq!(prompt, text);
        assert_eq!(auto, expected);
        state.agents.active_turns.clear();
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

#[test]
fn reset_context_waits_for_claude_then_dispatches_without_the_old_session() {
    use crate::claude_runner::ClaudeCommand;
    use nit_core::AgentLaneKind::{Claude, Codex};

    for mission in [None, Some("mis-001".to_owned())] {
        let mut state = state_for_test_in_workspace("reset-claude");
        let mut swarm = SwarmRuntime::default();
        let mut shadow = crate::shadow::ShadowRuntime::default();
        let mut vitals = VitalsState::default();
        let (runner, commands) = ClaudeRunner::test_channel();
        // The selected roster lane is idle. A different lane owns the turn.
        let agents = &mut state.agents;
        agents.agents = vec![fresh_lane("idle", Codex), fresh_lane("worker", Claude)];
        agents.selected_mission = mission.clone();
        agents
            .claude_session_ids
            .insert("worker".into(), "local".into());
        agents.claude_used_tokens.insert("worker".into(), 10);
        agents
            .claude_context_remaining_pct
            .insert("worker".into(), 70);
        for id in ["mis-001", "mis-002"] {
            agents
                .claude_mission_session_ids
                .entry(id.into())
                .or_default()
                .insert("worker".into(), id.into());
            agents
                .claude_mission_used_tokens
                .entry(id.into())
                .or_default()
                .insert("worker".into(), 25);
            agents
                .claude_mission_context_remaining_pct
                .entry(id.into())
                .or_default()
                .insert("worker".into(), 60);
            agents
                .claude_estimated_tokens_used_by_mission
                .insert(id.into(), 35);
        }
        agents.messages.push(AgentMessage {
            at: "t+0".into(),
            channel: AgentChannel::Agent,
            agent_id: None,
            mission_id: mission.clone(),
            text: "old".into(),
            prompt_msg_idx: None,
            turn: None,
            kind: None,
        });
        agents.claude_turn_prompt_idx.insert("worker".into(), 0);
        maybe_dispatch_claude_turn(
            &mut state,
            &mut vitals,
            Some(&runner),
            Some("worker".into()),
            mission.clone(),
            "old".into(),
            TurnOrigin::Direct,
        );
        let ClaudeCommand::RunTurn {
            resume_session_id, ..
        } = commands.try_recv().unwrap()
        else {
            panic!("expected a resumed Claude turn");
        };
        assert_eq!(
            resume_session_id.as_deref(),
            Some(mission.as_deref().unwrap_or("local"))
        );

        // A runner-queued turn can still finish before cancellation.
        assert!(reset_roster_context(&mut state, &mut swarm, &mut shadow));
        assert!(state.status.as_deref().unwrap().contains("Abort this turn"));
        assert!(state.agents.active_turns.contains_key("worker"));
        assert_eq!(state.agents.claude_turn_prompt_idx["worker"], 0);
        assert_eq!(state.agents.messages.len(), 1);
        apply_claude_event(
            &mut state,
            &AgentBusEvent::TurnCompleted {
                agent_id: "worker".into(),
                mission_id: mission.clone(),
                thread_id: Some("late-session".into()),
                token_count: None,
                message: "late answer".into(),
            },
        );
        assert_eq!(
            state.agents.messages.last().unwrap().prompt_msg_idx,
            Some(0)
        );

        assert!(reset_roster_context(&mut state, &mut swarm, &mut shadow));
        let agents = &state.agents;
        assert!(agents.messages.is_empty());
        assert_eq!(
            agents.claude_mission_session_ids["mis-002"]["worker"],
            "mis-002"
        );
        assert_eq!(agents.claude_mission_used_tokens["mis-002"]["worker"], 25);
        assert_eq!(
            agents.claude_mission_context_remaining_pct["mis-002"]["worker"],
            60
        );
        assert_eq!(
            agents.claude_estimated_tokens_used_by_mission["mis-002"],
            35
        );
        if let Some(id) = &mission {
            assert!(!agents.claude_mission_session_ids.contains_key(id));
            assert!(!agents.claude_mission_used_tokens.contains_key(id));
            assert!(!agents.claude_mission_context_remaining_pct.contains_key(id));
            assert!(!agents
                .claude_estimated_tokens_used_by_mission
                .contains_key(id));
            assert_eq!(agents.claude_session_ids["worker"], "local");
            assert_eq!(agents.claude_used_tokens["worker"], 10);
        } else {
            assert!(agents.claude_session_ids.is_empty());
            assert!(agents.claude_used_tokens.is_empty());
            assert!(agents.claude_context_remaining_pct.is_empty());
        }
        maybe_dispatch_claude_turn(
            &mut state,
            &mut vitals,
            Some(&runner),
            Some("worker".into()),
            mission,
            "fresh".into(),
            TurnOrigin::Direct,
        );
        assert!(matches!(
            commands.try_recv(),
            Ok(ClaudeCommand::RunTurn {
                resume_session_id: None,
                ..
            })
        ));
    }
}

#[test]
fn reset_context_preserves_dispatched_team_work_queued_behind_another_mission() {
    use nit_core::AgentLaneKind::{Claude, Codex};
    for kind in [Codex, Claude] {
        let mut state = state_for_test_in_workspace("reset-queued-team");
        let mut swarm = crate::swarm::test_runtime_with_running_and_queued_tasks(
            "mis-001",
            &[],
            &[("worker", "review")],
        );
        let mut shadow = crate::shadow::ShadowRuntime::default();
        let mut lane = fresh_lane("worker", kind);
        lane.status = AgentStatus::Running;
        lane.current_mission = Some("mis-002".into());
        state.agents.agents = vec![lane];
        state.agents.selected_mission = Some("mis-001".into());
        dispatch_swarm_prompt(
            &mut state,
            &mut VitalsState::default(),
            None,
            None,
            crate::swarm::SwarmDispatch {
                agent_id: "worker".into(),
                mission_id: "mis-001".into(),
                task_role: Some("review".into()),
                prompt: "inspect".into(),
                read_only: true,
            },
        );
        assert!(reset_roster_context(&mut state, &mut swarm, &mut shadow));
        assert!(state
            .status
            .as_deref()
            .unwrap()
            .contains("Abort this mission"));
        assert_eq!(state.agents.agents[0].queue_len, 1);
        let (mission, prompt) = if kind == Codex {
            let q = &state.agents.queued_codex_turns[0];
            (&q.mission_id, q.prompt_msg_idx)
        } else {
            let q = &state.agents.queued_claude_turns[0];
            (&q.mission_id, q.prompt_msg_idx)
        };
        assert_eq!(mission.as_deref(), Some("mis-001"));
        assert_eq!(prompt, None);
    }
}

#[test]
fn codex_swarm_preserves_long_unicode_requests_without_optional_context() {
    use crate::codex_runner::CodexCommand;
    use crate::swarm::{SwarmDispatch, CODEX_INPUT_BYTES};

    let mut state = state_for_test();
    state
        .agents
        .agents
        .push(fresh_lane("worker", nit_core::AgentLaneKind::Codex));
    state.agents.missions.push(verifying_swarm());
    let path = state.workspace_root.join("parser.rs");
    let report = nit_core::compute_source_report("fn parse() {}", &path);
    state.genome_reports.insert(path.clone(), report);
    state
        .genome_turn_modified
        .insert("worker".into(), [path].into_iter().collect());
    let mut swarm = crate::swarm::test_runtime_with_running_and_queued_tasks(
        "mis-001",
        &[("worker", "review")],
        &[],
    );
    swarm.set_scope_files_for_test("mis-001", vec!["parser.rs".into()]);
    let mut dispatch = SwarmDispatch {
        read_only: true,
        agent_id: "worker".into(),
        mission_id: "mis-001".into(),
        task_role: Some("review".into()),
        prompt: "é".repeat(CODEX_INPUT_BYTES),
    };
    augment_dispatch_prompt_with_landscape(&state, &swarm, &mut dispatch);
    let (codex, commands) = CodexRunner::test_channel();
    dispatch_swarm_prompt(
        &mut state,
        &mut VitalsState::default(),
        Some(&codex),
        None,
        dispatch,
    );
    let CodexCommand::RunTurn { prompt, .. } = commands.try_recv().unwrap() else {
        panic!("expected a Codex turn");
    };
    assert_eq!(prompt.chars().count(), CODEX_INPUT_BYTES);
    assert!(prompt.chars().all(|c| c == 'é'));
}

#[test]
fn oversized_queued_codex_swarm_turn_fails_locally_and_releases_its_lane() {
    use crate::swarm::{CODEX_INPUT_BYTES, INPUT_TOO_LARGE};
    let (dir, mut state) = isolated_test_state();
    state
        .agents
        .agents
        .push(fresh_lane("worker", nit_core::AgentLaneKind::Codex));
    state.agents.missions.push(verifying_swarm());
    let mut swarm = crate::swarm::test_runtime_with_running_and_queued_tasks(
        "mis-001",
        &[("peer", "review")],
        &[("worker", "integrate")],
    );
    swarm.set_test_workspace("mis-001", dir.path());
    let (codex, commands) = CodexRunner::test_channel();
    let mut vitals = VitalsState::default();
    enqueue_codex_turn(
        &mut state,
        &mut vitals,
        Some("worker".into()),
        Some("mis-001".into()),
        TurnPrompt::fresh("x".repeat(CODEX_INPUT_BYTES + 1)),
        None,
    );
    maybe_dispatch_next_queued_codex_turn(&mut state, &mut vitals, Some(&codex));
    assert!(commands.try_recv().is_err());
    assert!(state.agents.queued_codex_turns.is_empty());
    assert!(state.agents.active_turns.contains_key("worker"));
    assert_eq!(state.agents.agents_get("worker").unwrap().queue_len, 1);
    let event = state.agents.rejected_codex_turns.pop().unwrap();
    assert!(
        matches!(&event, AgentBusEvent::TurnFailed {message, ..} if message == INPUT_TOO_LARGE)
    );
    event_drain::drain_codex_event(
        &mut state,
        &mut vitals,
        &codex,
        &ClaudeRunner::disabled(),
        &mut swarm,
        &mut crate::shadow::ShadowRuntime::default(),
        None,
        None,
        event,
    );
    let dashboard = swarm.swarm_dashboard(&state, "mis-001").unwrap();
    assert_eq!(
        (dashboard.failed, dashboard.running, dashboard.queued),
        (1, 1, 0)
    );
    assert_eq!(state.agents.agents_get("worker").unwrap().queue_len, 0);
    assert!(!state.agents.active_turns.contains_key("worker"));
    assert!(state.agents.rejected_codex_turns.is_empty());
    assert!(commands.try_recv().is_err());
}

#[test]
fn disconnected_runner_cannot_strand_a_dispatched_swarm_worker() {
    use crate::swarm::SwarmDispatch;
    use nit_core::AgentLaneKind;
    for kind in [AgentLaneKind::Codex, AgentLaneKind::Claude] {
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_for_test();
        state.workspace_root = dir.path().to_owned();
        state.agents.agents.push(fresh_lane("worker", kind));
        state.agents.missions.push(verifying_swarm());
        let mut swarm = crate::swarm::test_runtime_with_running_and_queued_tasks(
            "mis-001",
            &[("peer", "review")],
            &[("worker", "integrate")],
        );
        swarm.set_test_workspace("mis-001", dir.path());
        let codex = CodexRunner::disabled();
        let claude = ClaudeRunner::disabled();
        let mut vitals = VitalsState::default();
        dispatch_swarm_prompt(
            &mut state,
            &mut vitals,
            Some(&codex),
            Some(&claude),
            SwarmDispatch {
                read_only: false,
                agent_id: "worker".into(),
                mission_id: "mis-001".into(),
                task_role: Some("integrate".into()),
                prompt: "Update the checklist".into(),
            },
        );
        // A closed runner cannot publish its own terminal event. Feed the
        // local failure through the same pipeline as a provider failure.
        let mut events = Vec::new();
        let drain = if kind == AgentLaneKind::Codex {
            events.append(&mut state.agents.rejected_codex_turns);
            event_drain::drain_codex_event
        } else {
            events.append(&mut state.agents.rejected_claude_turns);
            event_drain::drain_claude_event
        };
        assert_eq!(events.len(), 1, "the scheduled task needs a failure");
        drain(
            &mut state,
            &mut vitals,
            &codex,
            &claude,
            &mut swarm,
            &mut crate::shadow::ShadowRuntime::default(),
            None,
            None,
            events.into_iter().next().unwrap(),
        );
        let dashboard = swarm.swarm_dashboard(&state, "mis-001").unwrap();
        assert_eq!(
            (dashboard.failed, dashboard.running, dashboard.queued),
            (1, 1, 0)
        );
        assert!(state.agents.rejected_codex_turns.is_empty());
        assert!(state.agents.rejected_claude_turns.is_empty());
        assert_eq!(state.agents.agents_get("worker").unwrap().queue_len, 0);
        assert!(!state.agents.active_turns.contains_key("worker"));
        assert!(swarm.is_active_mission("mis-001"));
    }
}
