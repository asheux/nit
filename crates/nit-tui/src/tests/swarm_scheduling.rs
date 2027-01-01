use super::*;

fn team(ids: &[&str]) -> (AppState, SwarmRun) {
    let mut state = make_state_for_retry();
    let mut run = test_run("wave", state.workspace_root.clone());
    for (i, id) in ids.iter().enumerate() {
        run.agent_ids.push(id.to_string());
        let kind = if i % 2 == 0 {
            AgentLaneKind::Claude
        } else {
            AgentLaneKind::Codex
        };
        state
            .agents
            .agents
            .push(make_lane_for_intended_size(id, kind));
    }
    (state, run)
}

fn ready(id: &str, agent: &str) -> SwarmTask {
    let mut t = make_task(id, agent, Some("propose"), vec![]);
    t.state = SwarmTaskState::Ready;
    t
}

#[test]
fn adaptive_chain_is_order_independent_and_stops_at_completed_history() {
    let (state, mut run) = team(&["a"]);
    let mut end = make_task("end", "a", Some("review"), vec!["middle"]);
    end.state = SwarmTaskState::Pending;
    let mut first = ready("first", "a");
    first.state = SwarmTaskState::Done;
    let mut second = ready("second", "a");
    second.state = SwarmTaskState::Done;
    second.deps.push("first".into());
    let mut middle = ready("middle", "a");
    middle.deps.push("second".into());
    run.tasks = vec![ready("leaf", "a"), end, first, second, middle];
    assert_eq!(dispatch_ready_tasks_in(&state, &mut run).len(), 1);
    assert_eq!(run.tasks[4].state, SwarmTaskState::Dispatched);
    let history = run.schedule.history("middle");
    assert_eq!(history[0].depth, 2);
    assert_eq!(history[0].reason, "Critical path");
    assert!(dispatch_ready_tasks_in(&state, &mut run).is_empty());
}

#[test]
fn idle_workers_accept_only_unopened_read_tasks_inside_the_mission() {
    let (mut state, mut run) = team(&["a", "b", "c", "d", "e", "f", "g", "h", "i"]);
    let mut a = ready("live", "a");
    a.state = SwarmTaskState::Running;
    let mut retry = ready("retry", "a");
    retry.retries = 1;
    let mut write = ready("write", "a");
    write.writes = true;
    run.tasks = vec![
        a,
        retry,
        write,
        ready("fresh", "a"),
        ready("direct", "a"),
        ready("later", "a"),
        make_task("judge", "b", Some("judge"), vec!["fresh"]),
    ];
    run.schedule.pin("direct");
    run.verifier_agent_id = Some("c".into());
    state.agents.agents_get_mut("d").unwrap().queue_len = 1;
    state.agents.agents_get_mut("e").unwrap().shadow = true;
    state.agents.agents_get_mut("f").unwrap().status = nit_core::AgentStatus::Waiting;
    state
        .agents
        .swarm_role_by_agent_id
        .insert("g".into(), "review".into());
    run.integrator_agent_id = Some("h".into());
    state.agents.agents.push(make_lane_for_intended_size(
        "outsider",
        AgentLaneKind::Claude,
    ));
    let wave = dispatch_ready_tasks_in(&state, &mut run);
    assert_eq!(wave.len(), 1);
    assert_eq!(wave[0].agent_id, "i");
    assert!(wave[0].read_only);
    assert_eq!(run.tasks[3].agent_id, "i");
    assert_eq!(run.schedule.history("fresh")[0].from_agent, "a");
    assert!(dispatch_ready_tasks_in(&state, &mut run).is_empty());
    // A worker who becomes free may not take a task with an explicit owner role.
    state.agents.agents_get_mut("d").unwrap().queue_len = 0;
    state
        .agents
        .swarm_role_by_agent_id
        .insert("a".into(), "propose".into());
    assert!(dispatch_ready_tasks_in(&state, &mut run).is_empty());
    state.agents.swarm_role_by_agent_id.remove("a");
    run.spawn_cwd.push("other-pane");
    assert!(dispatch_ready_tasks_in(&state, &mut run).is_empty());
    run.spawn_cwd.pop();
    assert_eq!(dispatch_ready_tasks_in(&state, &mut run)[0].agent_id, "d");
    assert_eq!(run.tasks[5].agent_id, "d");
}

#[test]
fn missing_lanes_are_not_queues_and_unopened_work_waits_for_a_peer() {
    for unavailable in ["removed", "shadow", "unsupported"] {
        let (mut state, mut run) = team(&["a", "b"]);
        match unavailable {
            "removed" => state.agents.agents.retain(|lane| lane.id != "a"),
            "shadow" => state.agents.agents_get_mut("a").unwrap().shadow = true,
            _ => state.agents.agents_get_mut("a").unwrap().kind = AgentLaneKind::Mock,
        }
        let mut live = ready("live", "b");
        live.state = SwarmTaskState::Running;
        run.tasks = vec![live, ready("next", "a")];
        assert!(
            dispatch_ready_tasks_in(&state, &mut run).is_empty(),
            "{unavailable}"
        );
        assert_eq!(run.tasks[1].state, SwarmTaskState::Ready);
        assert!(run.schedule.history("next").is_empty());
        run.tasks[0].state = SwarmTaskState::Done;
        let wave = dispatch_ready_tasks_in(&state, &mut run);
        assert_eq!(wave.len(), 1);
        assert_eq!(wave[0].agent_id, "b");
        assert_eq!(run.schedule.history("next")[0].from_agent, "a");
    }
}

#[test]
fn losing_a_pinned_writer_blocks_its_dependents_but_not_the_next_writer() {
    let (mut state, mut run) = team(&["a", "b", "c"]);
    state.agents.agents.retain(|lane| lane.id != "a");
    let mut missing = ready("first", "a");
    missing.role = Some("integrate".into());
    missing.writes = true;
    let mut independent = ready("other", "b");
    independent.role = Some("integrate".into());
    independent.writes = true;
    let check = make_task("test", "c", Some("test"), vec!["first"]);
    run.tasks = vec![missing, independent, check];
    let wave = dispatch_ready_tasks_in(&state, &mut run);
    assert_eq!(wave.len(), 1);
    assert_eq!(wave[0].agent_id, "b");
    assert!(!wave[0].read_only);
    assert_eq!(run.tasks[0].state, SwarmTaskState::Failed);
    assert_eq!(run.tasks[2].state, SwarmTaskState::Skipped);
    assert!(run.schedule.history("first").is_empty());
    assert!(run.report_output.as_deref().unwrap().contains("first"));
}

#[test]
fn orphaned_task_without_a_peer_ends_instead_of_waiting_forever() {
    let (mut state, mut run) = team(&["a"]);
    state.agents.agents.retain(|lane| lane.id != "a");
    let check = make_task("check", "planner", Some("review"), vec!["orphan"]);
    run.tasks = vec![ready("orphan", "a"), check];
    assert!(dispatch_ready_tasks_in(&state, &mut run).is_empty());
    assert_eq!(run.tasks[0].state, SwarmTaskState::Failed);
    assert_eq!(run.tasks[1].state, SwarmTaskState::Skipped);
    assert!(run.handoff_failed());
}

#[test]
fn signed_context_offer_moves_task_and_preserves_addressed_mail_once() {
    let (mut state, mut run) = team(&["a", "b", "c"]);
    let mut source = ready("source", "c");
    source.output =
        Some("Done.\n@next note: timer=7\n@next offer: context\n<SWARM_TASK_COMPLETE>".into());
    source.state = SwarmTaskState::Done;
    let mut next = ready("next", "a");
    next.deps.push("source".into());
    let mut current = ready("current", "a");
    current.state = SwarmTaskState::Running;
    run.tasks = vec![current, source, next];
    task_mail::capture(&mut run, &mut state.substrate, "source");
    let wave = dispatch_ready_tasks_in(&state, &mut run);
    assert_eq!(wave.len(), 1);
    assert_eq!(wave[0].agent_id, "c");
    assert_eq!(wave[0].prompt.matches("timer=7").count(), 1);
    assert_eq!(run.schedule.history("next")[0].reason, "Agent request");
    assert!(dispatch_ready_tasks_in(&state, &mut run).is_empty());
}

#[test]
fn delivery_history_is_role_and_workspace_local_and_never_overrides_idle_owner() {
    let (mut state, mut run) = team(&["a", "b", "c"]);
    let mut prior = test_run("old", run.spawn_cwd.clone());
    let mut success = ready("one", "c");
    success.state = SwarmTaskState::Done;
    prior.tasks = vec![success];
    let mut other = test_run("other", run.spawn_cwd.join("other"));
    let mut unrelated = ready("two", "b");
    unrelated.state = SwarmTaskState::Done;
    other.tasks = vec![unrelated.clone(), unrelated];
    run.schedule = scheduler::Schedule::learn(&run.spawn_cwd, [&prior, &other].into_iter());
    run.tasks = vec![ready("local", "a"), ready("flexible", "a")];
    let wave = dispatch_ready_tasks_in(&state, &mut run);
    assert_eq!(wave.len(), 2);
    assert_eq!(wave[0].agent_id, "a");
    assert_eq!(wave[1].agent_id, "c");
    assert_eq!(
        run.schedule.history("flexible")[0].reason,
        "Previous success"
    );
    let (mut run2, mut b) = (
        test_run("fresh", run.spawn_cwd.clone()),
        ready("other", "a"),
    );
    b.role = Some("research".into());
    run2.agent_ids = run.agent_ids.clone();
    run2.schedule = scheduler::Schedule::learn(&run.spawn_cwd, [&prior, &other].into_iter());
    run2.tasks.push(b);
    state.agents.agents_get_mut("a").unwrap().status = nit_core::AgentStatus::Running;
    assert_eq!(dispatch_ready_tasks_in(&state, &mut run2)[0].agent_id, "b");
}

#[test]
fn stopped_worker_stays_out_and_failure_preserves_other_queues() {
    for failure in [
        nit_core::OPERATOR_CANCEL_TURN_MESSAGE,
        "Cancelled (MCP stop)",
        "Cancelled (MCP reconnect)",
        crate::codex_runner::MCP_STOP_CONNECTION_LOST,
        "provider unavailable",
    ] {
        let (mut state, mut run) = team(&["a", "b"]);
        let mut runtime = SwarmRuntime::default();
        run.tasks = vec![
            ready("stopped", "b"),
            ready("live", "a"),
            ready("waiting", "a"),
        ];
        for t in &mut run.tasks[..2] {
            t.state = SwarmTaskState::Running;
        }
        runtime.runs.insert("wave".into(), run);
        for mission in [None, Some("wave"), Some("other")] {
            state
                .agents
                .queued_codex_turns
                .push_back(nit_core::QueuedCodexTurn {
                    session: Default::default(),
                    auto: None,
                    operator_workspace: None,
                    agent_id: "b".into(),
                    mission_id: mission.map(str::to_owned),
                    prompt: mission.unwrap_or("direct").into(),
                    prompt_msg_idx: None,
                });
        }
        let wave = runtime.handle_event(
            &mut state,
            &AgentBusEvent::TurnFailed {
                agent_id: "b".into(),
                mission_id: Some("wave".into()),
                thread_id: None,
                token_count: None,
                message: failure.into(),
            },
        );
        assert!(wave.is_empty());
        assert_eq!(
            state
                .agents
                .queued_codex_turns
                .iter()
                .map(|t| t.prompt.as_str())
                .collect::<Vec<_>>(),
            ["direct", "other"]
        );
        state.agents.queued_codex_turns.clear();
        state.agents.agents_get_mut("b").unwrap().queue_len = 0;
        let run = runtime.runs.get_mut("wave").unwrap();
        assert!(dispatch_ready_tasks_in(&state, run).is_empty());
        assert_eq!(run.tasks[2].state, SwarmTaskState::Ready);
    }
}

#[test]
fn stopping_a_planner_during_review_never_restarts_it_for_synthesis() {
    for failure in [
        nit_core::OPERATOR_CANCEL_TURN_MESSAGE,
        "Cancelled (MCP stop)",
        "Cancelled (MCP reconnect)",
        crate::codex_runner::MCP_STOP_CONNECTION_LOST,
    ] {
        let (mut state, mut run) = team(&["a", "b"]);
        run.planner_agent_id = "b".into();
        run.tasks = vec![ready("peer", "a"), ready("review", "b")];
        run.tasks[1].role = Some("review".into());
        for task in &mut run.tasks {
            task.state = SwarmTaskState::Running;
        }
        let mut runtime = SwarmRuntime::default();
        runtime.runs.insert("wave".into(), run);
        let stop = AgentBusEvent::TurnFailed {
            agent_id: "b".into(),
            mission_id: Some("wave".into()),
            thread_id: None,
            token_count: None,
            message: failure.into(),
        };
        assert!(runtime.handle_event(&mut state, &stop).is_empty());
        assert_eq!(runtime.runs["wave"].tasks[0].state, SwarmTaskState::Running);
        let finish = AgentBusEvent::TurnCompleted {
            agent_id: "a".into(),
            mission_id: Some("wave".into()),
            thread_id: None,
            token_count: None,
            message: "Peer finished.\n<SWARM_TASK_COMPLETE>".into(),
        };
        assert!(runtime.handle_event(&mut state, &finish).is_empty());
        let result = &runtime.completed_runs["wave"];
        assert_eq!(result.tasks[0].state, SwarmTaskState::Done);
        assert_eq!(result.report_status.as_deref(), Some("FAILED"));
    }
}

#[test]
fn check_uses_a_peer_or_discloses_self_check_and_ignores_producer_offers() {
    use SwarmLaunch::{Inferred, Requested};
    let pair = &["a", "b"][..];
    for (ids, suggested_writer, locked, launch, expected, reason) in [
        (pair, None, false, Requested, "b", "Independent check"),
        (pair, Some("b"), false, Requested, "b", "Independent check"),
        (pair, Some("b"), true, Requested, "a", "Self-check"),
        (
            pair,
            Some("b"),
            false,
            Inferred("multi-part request"),
            "a",
            "Self-check",
        ),
        (&["a"][..], None, false, Requested, "a", "Self-check"),
    ] {
        let (state, mut run) = team(ids);
        run.launch = launch;
        run.root_prompt = "No edits. Write a label in chat and check it.".into();
        run.integrator_agent_id = suggested_writer.map(str::to_owned);
        run.integrator_locked = locked;
        let mut input = ready("label", "a");
        input.role = Some("draft".into());
        input.state = SwarmTaskState::Done;
        let mut check = ready("compare", "a");
        check.role = Some("check".into());
        check.deps.push("label".into());
        assert!(!scheduler::can_offer(&check));
        run.tasks = vec![input, check];
        let wave = dispatch_ready_tasks_in(&state, &mut run);
        assert_eq!(wave.len(), 1);
        assert_eq!(wave[0].agent_id, expected);
        assert_eq!(run.schedule.history("compare")[0].reason, reason);
    }
}

#[test]
fn future_checker_can_help_elsewhere_but_cannot_take_its_own_input() {
    let (state, mut run) = team(&["a", "b", "c"]);
    let mut live = ready("live", "a");
    live.state = SwarmTaskState::Running;
    let mut draft = ready("label", "a");
    draft.role = Some("draft".into());
    let mut check = make_task("compare", "b", Some("check"), vec!["label"]);
    check.state = SwarmTaskState::Pending;
    run.tasks = vec![live, draft, check, ready("unrelated", "a")];
    let wave = dispatch_ready_tasks_in(&state, &mut run);
    assert_eq!(wave.len(), 2);
    assert_eq!(run.tasks[1].agent_id, "c");
    assert_eq!(run.tasks[3].agent_id, "b");
}

#[test]
fn writing_a_reply_skips_only_detected_project_tests_until_the_next_edit() {
    let (state, mut run) = team(&["a", "b"]);
    run.root_prompt = "Draft an invitation in chat".into();
    run.gate_bundle = Some(GateBundle::Rust);
    run.gate_selection = "auto:rust-ci(Cargo.toml)".into();
    let mut draft = ready("invite", "a");
    draft.role = Some("draft".into());
    run.tasks = vec![
        draft,
        make_task("read", "b", Some("review"), vec!["invite"]),
    ];
    assert!(run_gates_label(&run).is_none());
    assert!(run_effective_gates(&state, &run).is_empty());
    run.gate_selection = "config:rust-ci".into();
    assert!(run_gates_label(&run).is_some());
    run.gate_selection = "auto:rust-ci(Cargo.toml)".into();
    run.root_prompt = "Run tests and draft a report.".into();
    assert!(run_gates_label(&run).is_some());
    run.root_prompt = "Save the invitation to invitation.md".into();
    run.tasks
        .push(make_writer_task("save", "b", Some("integrate"), true));
    assert!(!run_effective_gates(&state, &run).is_empty());
}

#[test]
fn preserve_explicit_reply_and_read_only_synthesis() {
    for (prompt, role) in [
        ("Prepare a workshop agenda", "draft"),
        ("No edits. Combine these ideas in chat", "integrate"),
    ] {
        let (mut state, mut run) = team(&["a", "b"]);
        run.root_prompt = prompt.into();
        run.integrator_agent_id = Some("a".into());
        let mut response = make_task("agenda", "a", Some(role), vec![]);
        response.task_prompt = "Include the breaks and closing time.".into();
        prepare_deliverables(&mut state, &mut run, vec![response]);
        assert_eq!(run.tasks.len(), 1);
        let dispatches = dispatch_ready_tasks_in(&state, &mut run);
        assert!(dispatches[0].read_only && dispatches[0].prompt.contains("Include the breaks"));
    }
}

#[test]
fn model_limit_is_not_evidence_for_a_dependent_draft() {
    let banner = "You've hit your Model X limit · resets tomorrow at 9am.";
    assert!(is_provider_quota_exhausted_in_result(banner));
    assert!(!is_provider_quota_exhausted_in_result(
        "You've hit your storage limit in this example."
    ));
    let (mut state, mut run) = team(&["a", "b", "c"]);
    let mut source = ready("numbers", "a");
    source.state = SwarmTaskState::Running;
    source.role = Some("analyze".into());
    let draft = make_task("memo", "b", Some("draft"), vec!["numbers"]);
    let check = make_task("verify", "c", Some("check"), vec!["memo"]);
    run.tasks = vec![source, draft, check, ready("unrelated", "b")];
    let mut runtime = SwarmRuntime::default();
    runtime.runs.insert("wave".into(), run);
    let wave = runtime.handle_event(
        &mut state,
        &AgentBusEvent::TurnFailed {
            agent_id: "a".into(),
            mission_id: Some("wave".into()),
            thread_id: None,
            token_count: None,
            message: banner.into(),
        },
    );
    let run = &runtime.runs["wave"];
    assert_eq!(wave.len(), 1);
    assert_eq!(run.tasks[0].state, SwarmTaskState::Failed);
    assert_eq!(run.tasks[1].state, SwarmTaskState::Skipped);
    assert_eq!(run.tasks[2].state, SwarmTaskState::Skipped);
    assert_eq!(run.tasks[3].state, SwarmTaskState::Dispatched);
    assert!(!wave[0].prompt.contains(banner));
}

include!("swarm_deliverables.rs");

#[test]
fn a_check_cannot_be_routed_back_to_the_author_through_a_summary() {
    for (owner, expected, why) in [
        ("a", "c", "Independent check"),
        ("b", "c", "Independent check"),
    ] {
        let (state, mut run) = team(&["a", "b", "c"]);
        let mut draft = make_task("story", "a", Some("draft"), vec![]);
        let mut digest = make_task("brief", "b", Some("analyze"), vec!["story"]);
        draft.state = SwarmTaskState::Done;
        digest.state = SwarmTaskState::Done;
        let mut check = make_task("facts", owner, Some("check"), vec!["brief"]);
        check.state = SwarmTaskState::Ready;
        run.tasks = vec![draft, digest, check];
        let wave = dispatch_ready_tasks_in(&state, &mut run);
        assert_eq!(wave[0].agent_id, expected);
        assert_eq!(run.schedule.history("facts")[0].reason, why);
    }
}

#[test]
fn a_checker_cannot_volunteer_for_an_earlier_draft_and_a_reviewer_is_labeled_honestly() {
    let (state, mut run) = team(&["a", "b", "c", "d"]);
    let mut live = ready("live", "a");
    live.state = SwarmTaskState::Running;
    let draft = ready("story", "a");
    let digest = make_task("brief", "b", Some("analyze"), vec!["story"]);
    let check = make_task("facts", "c", Some("check"), vec!["brief"]);
    run.tasks = vec![live, draft, digest, check];
    // b is already assigned the next task. Reserve it here so only c and d can substitute.
    run.verifier_agent_id = Some("b".into());
    assert_eq!(dispatch_ready_tasks_in(&state, &mut run)[0].agent_id, "d");
    for role in ["review", "test"] {
        let (state, mut run) = team(&["a", "b"]);
        let mut writer = make_writer_task("write", "a", Some("integrate"), true);
        writer.state = SwarmTaskState::Done;
        let mut inspect = make_task("inspect", "a", Some(role), vec!["write"]);
        inspect.state = SwarmTaskState::Ready;
        run.tasks = vec![writer, inspect];
        assert_eq!(dispatch_ready_tasks_in(&state, &mut run)[0].agent_id, "a");
        assert_eq!(run.schedule.history("inspect")[0].reason, "Self-check");
    }
}

#[test]
fn role_mismatch_after_planning_never_assigns_a_draft_to_its_designated_checker() {
    for has_peer in [true, false] {
        let (mut state, mut run) = team(if has_peer { &["a", "b"] } else { &["a"] });
        state
            .agents
            .swarm_role_by_agent_id
            .insert("a".into(), "check".into());
        let mut draft = make_task("story", "a", Some("draft"), vec![]);
        draft.state = SwarmTaskState::Ready;
        let check = make_task("facts", "a", Some("check"), vec!["story"]);
        run.tasks = vec![draft, check];
        let wave = dispatch_ready_tasks_in(&state, &mut run);
        if has_peer {
            assert_eq!(wave[0].agent_id, "b");
            assert_eq!(run.schedule.history("story")[0].reason, "Role correction");
            run.tasks[0].state = SwarmTaskState::Done;
            refresh_task_readiness(&mut run);
            assert_eq!(dispatch_ready_tasks_in(&state, &mut run)[0].agent_id, "a");
        } else {
            assert!(wave.is_empty());
            assert_eq!(run.tasks[0].state, SwarmTaskState::Failed);
            assert_eq!(run.tasks[1].state, SwarmTaskState::Skipped);
            assert!(run.report_output.unwrap().contains("No eligible worker"));
        }
    }
}

#[test]
fn reroute_a_flexible_owner_before_queueing_another_job_on_a_busy_lane() {
    for reverse in [false, true] {
        let (mut state, mut run) = team(&["general", "drafter", "busy"]);
        state
            .agents
            .swarm_role_by_agent_id
            .insert("drafter".into(), "draft".into());
        state.agents.agents_get_mut("busy").unwrap().queue_len = 1;
        let mut draft = ready("label", "general");
        draft.role = Some("draft".into());
        run.tasks = vec![draft, ready("options", "busy")];
        if reverse {
            run.tasks.reverse();
        }
        let wave = dispatch_ready_tasks_in(&state, &mut run);
        assert_eq!(wave.len(), 2);
        assert_eq!(run.schedule.history("label")[0].to_agent, "drafter");
        assert_eq!(run.schedule.history("options")[0].to_agent, "general");
    }
}

#[test]
fn role_correction_can_move_a_future_check_as_a_last_resort() {
    for (ids, pin, author) in [
        (&["a", "b"][..], false, Some("b")),
        (&["a", "b", "c"][..], false, Some("c")),
        (&["a", "b"][..], true, None),
    ] {
        let (mut state, mut run) = team(ids);
        state
            .agents
            .swarm_role_by_agent_id
            .insert("a".into(), "check".into());
        let mut draft = ready("story", "a");
        draft.role = Some("draft".into());
        let check = make_task("facts", "b", Some("check"), vec!["story"]);
        run.tasks = vec![draft, check];
        if pin {
            run.schedule.pin("facts");
        }
        let wave = dispatch_ready_tasks_in(&state, &mut run);
        let Some(author) = author else {
            assert!(wave.is_empty());
            assert_eq!(run.tasks[0].state, SwarmTaskState::Failed);
            assert_eq!(run.tasks[1].state, SwarmTaskState::Skipped);
            continue;
        };
        assert_eq!(wave.len(), 1, "{ids:?}");
        assert_eq!(wave[0].agent_id, author);
        run.tasks[0].state = SwarmTaskState::Done;
        refresh_task_readiness(&mut run);
        let check = dispatch_ready_tasks_in(&state, &mut run);
        assert_eq!(check.len(), 1);
        assert_eq!(check[0].agent_id, if author == "b" { "a" } else { "b" });
        assert_ne!(run.tasks[0].agent_id, run.tasks[1].agent_id);
    }
}

#[test]
fn idle_substitutes_use_the_same_mission_role_rules_as_planned_owners() {
    for (hint, mission, locked, usable) in [
        ("integrate", SwarmMissionKind::General, false, true),
        ("integrate", SwarmMissionKind::General, true, false),
        (
            "computational-research",
            SwarmMissionKind::General,
            false,
            true,
        ),
        (
            "computational-research",
            SwarmMissionKind::ComputationalResearch,
            false,
            false,
        ),
    ] {
        let (mut state, mut run) = team(&["a", "b"]);
        run.root_prompt = "No edits. Draft a label in chat.".into();
        run.mission_kind = mission;
        run.integrator_agent_id = Some("b".into());
        run.integrator_locked = locked;
        for (id, role) in [("a", "check"), ("b", hint)] {
            state
                .agents
                .swarm_role_by_agent_id
                .insert(id.into(), role.into());
        }
        let mut draft = ready("story", "a");
        draft.role = Some("draft".into());
        run.tasks.push(draft);
        let wave = dispatch_ready_tasks_in(&state, &mut run);
        assert_eq!(
            wave.len(),
            usize::from(usable),
            "{hint} {mission:?} {locked}"
        );
        if usable {
            assert_eq!(wave[0].agent_id, "b");
            assert!(wave[0].read_only);
        } else {
            assert_eq!(run.tasks[0].state, SwarmTaskState::Failed);
        }
    }
}

#[test]
fn swapped_draft_and_check_roles_recover_without_using_a_pinned_checker_as_author() {
    for (ids, pin_check, author, checker) in [
        (&["a", "b"][..], false, "a", "b"),
        (&["a", "b", "c"][..], true, "c", "a"),
    ] {
        let (mut state, mut run) = team(ids);
        for (agent, role) in [("a", "draft"), ("b", "check")] {
            state
                .agents
                .swarm_role_by_agent_id
                .insert(agent.into(), role.into());
        }
        let mut draft = make_task("story", "b", Some("draft"), vec![]);
        draft.state = SwarmTaskState::Ready;
        let check = make_task("facts", "a", Some("check"), vec!["story"]);
        run.tasks = vec![draft, check];
        if pin_check {
            run.schedule.pin("facts");
        }

        let wave = dispatch_ready_tasks_in(&state, &mut run);
        assert_eq!(wave.len(), 1);
        assert_eq!(wave[0].agent_id, author);
        assert_eq!(wave[0].task_role.as_deref(), Some("draft"));
        assert!(wave[0].read_only);
        run.tasks[0].state = SwarmTaskState::Done;
        refresh_task_readiness(&mut run);
        let wave = dispatch_ready_tasks_in(&state, &mut run);
        assert_eq!(wave.len(), 1);
        assert_eq!(wave[0].agent_id, checker);
        assert_eq!(wave[0].task_role.as_deref(), Some("check"));
        assert!(wave[0].read_only);
        assert_ne!(run.tasks[0].agent_id, run.tasks[1].agent_id);
    }
}

#[test]
fn parallel_reviews_keep_their_own_inputs_and_explicit_workspace_rules_win() {
    for strict in [false, true] {
        let (mut state, mut run) = team(&["a", "b", "c", "d", "e"]);
        let dir = tempfile::tempdir().unwrap();
        state.workspace_root = dir.path().into();
        run.spawn_cwd = state.workspace_root.clone();
        if strict {
            std::fs::create_dir(dir.path().join(".nit")).unwrap();
            std::fs::write(
                dir.path().join(".nit/config.toml"),
                r#"[swarm.role_deps]
review = ["integrate"]
test = ["integrate"]
"#,
            )
            .unwrap();
        }
        run.template = SwarmTemplate::Parallel;
        run.root_prompt = "Create the story and the map.".into();
        run.integrator_agent_id = Some("a".into());
        let map = make_writer_task("map", "a", Some("integrate"), true);
        let story = make_writer_task("story", "b", Some("integrate"), true);
        let review = make_task("editor", "c", Some("review"), vec!["story"]);
        let test = make_task("walk", "d", Some("test"), vec!["map"]);
        let full = make_task("all", "e", Some("review"), vec![]);
        prepare_deliverables(&mut state, &mut run, vec![map, story, review, test, full]);
        assert_eq!(run.tasks[2].deps.len(), if strict { 2 } else { 1 });
        assert_eq!(run.tasks[3].deps.len(), if strict { 2 } else { 1 });
        assert_eq!(run.tasks[4].deps.len(), 2);
        super::delivery::skip_dependents(&mut run, "map");
        assert_eq!(run.tasks[2].state == SwarmTaskState::Skipped, strict);
        assert_eq!(run.tasks[3].state, SwarmTaskState::Skipped);
        assert_eq!(run.tasks[4].state, SwarmTaskState::Skipped);
    }
}

#[test]
fn provider_failure_never_supplies_missing_research_to_a_writer() {
    let (mut state, mut run) = team(&["reader", "writer", "peer"]);
    let mut source = ready("sources", "reader");
    source.state = SwarmTaskState::Running;
    source.role = Some("research".into());
    let summary = make_task("brief", "peer", Some("draft"), vec!["sources"]);
    let mut writer = make_task("save", "writer", Some("integrate"), vec!["brief"]);
    writer.writes = true;
    run.tasks = vec![source, summary, writer, ready("independent", "peer")];
    let mut runtime = SwarmRuntime::default();
    runtime.runs.insert("wave".into(), run);
    let wave = runtime.handle_event(
        &mut state,
        &AgentBusEvent::TurnFailed {
            agent_id: "reader".into(),
            mission_id: Some("wave".into()),
            thread_id: None,
            token_count: None,
            message: "provider unavailable".into(),
        },
    );
    let run = &runtime.runs["wave"];
    assert_eq!(run.tasks[1].state, SwarmTaskState::Skipped);
    assert_eq!(run.tasks[2].state, SwarmTaskState::Skipped);
    assert_eq!(run.tasks[3].state, SwarmTaskState::Dispatched);
    assert_eq!(wave.len(), 1);
    assert!(!wave[0].prompt.contains("provider unavailable"));
    assert!(run.handoff_failed());
    assert!(run.report_output.as_ref().unwrap().contains("sources"));
}

#[test]
fn broad_joins_share_inputs_and_followups_can_add_new_ones() {
    let workers: Vec<_> = (0..=1024).map(|i| format!("w{i}")).collect();
    let (state, mut run) = team(&workers.iter().map(String::as_str).collect::<Vec<_>>());
    let sources = ["alpha", "beta", "gamma", "delta", "epsilon"];
    for id in sources {
        let mut source = ready(id, "w0");
        source.state = SwarmTaskState::Done;
        source.output = Some(format!("observed-{id}"));
        run.tasks.push(source);
    }
    for worker in &workers[1..] {
        let mut task = make_task(
            &format!("check-{worker}"),
            worker,
            Some("check"),
            sources.to_vec(),
        );
        task.state = SwarmTaskState::Ready;
        run.tasks.push(task);
    }
    let wave = dispatch_ready_tasks_in(&state, &mut run);
    assert_eq!(wave.len(), workers.len() - 1);
    assert!(wave.iter().all(|d| sources
        .iter()
        .all(|id| d.prompt.contains(&format!("observed-{id}")))));
    for task in &mut run.tasks {
        task.state = SwarmTaskState::Done;
    }
    let mut update = ready("update", "w0");
    update.state = SwarmTaskState::Done;
    update.output = Some("new-observation".into());
    let mut followup = ready("followup", "w1");
    followup.deps = vec!["update".into(), "beta".into()];
    run.tasks.extend([update, followup]);
    let next = dispatch_ready_tasks_in(&state, &mut run);
    assert_eq!(next.len(), 1);
    assert!(next[0].prompt.contains("new-observation"));
    assert!(next[0].prompt.contains("observed-beta"));
}

#[test]
fn thousands_of_checks_use_distinct_workers_and_exclude_the_author() {
    let n = 2048;
    let workers: Vec<_> = (0..=n).map(|i| format!("w{i}")).collect();
    let (state, mut run) = team(&workers.iter().map(String::as_str).collect::<Vec<_>>());
    let mut source = ready("paper", "w0");
    source.state = SwarmTaskState::Done;
    run.tasks.push(source);
    for i in 0..n {
        let mut task = make_task(&format!("c{i}"), "w1", Some("check"), vec!["paper"]);
        task.state = SwarmTaskState::Ready;
        run.tasks.push(task);
    }
    let now = std::time::Instant::now();
    let wave = scheduler::select(Some(&state), &mut run);
    eprintln!("Schedule {n} independent checks: {:?}", now.elapsed());
    assert_eq!(wave.len(), n);
    let assigned: std::collections::HashSet<_> = wave
        .iter()
        .map(|&i| run.tasks[i].agent_id.as_str())
        .collect();
    assert_eq!(assigned.len(), n);
    assert!(!assigned.contains("w0"));
    for i in wave {
        assert_eq!(run.tasks[i].agent_id, workers[i]);
    }
}

#[test]
fn overlapping_checks_only_exclude_reviewers_of_each_draft() {
    let (state, mut run) = team(&["a", "b", "c"]);
    run.tasks = vec![
        ready("first", "a"),
        ready("second", "b"),
        make_task("both", "a", Some("check"), vec!["first", "second"]),
        make_task("one", "b", Some("check"), vec!["first"]),
    ];
    assert_eq!(scheduler::select(Some(&state), &mut run), [0, 1]);
    assert_eq!(run.tasks[0].agent_id, "c");
    assert_eq!(run.tasks[1].agent_id, "b");
}

#[test]
fn many_pending_checks_keep_their_shared_inputs_independent() {
    let n = 1024;
    let workers: Vec<_> = (0..2 * n).map(|i| format!("w{i}")).collect();
    let (state, mut run) = team(&workers.iter().map(String::as_str).collect::<Vec<_>>());
    let mut summary = make_task("summary", "w0", Some("analyze"), vec![]);
    for id in &workers[..n] {
        let draft = ready(&format!("draft-{id}"), id);
        summary.deps.push(draft.id.clone());
        run.tasks.push(draft);
    }
    run.tasks.push(summary);
    for id in &workers[..n] {
        run.tasks.push(make_task(
            &format!("check-{id}"),
            id,
            Some("check"),
            vec!["summary"],
        ));
    }
    let now = std::time::Instant::now();
    let wave = scheduler::select(Some(&state), &mut run);
    eprintln!(
        "Schedule {n} drafts feeding {n} checks: {:?}",
        now.elapsed()
    );
    assert_eq!(wave.len(), n);
    let assigned: std::collections::HashSet<_> = wave
        .iter()
        .map(|&i| run.tasks[i].agent_id.as_str())
        .collect();
    assert_eq!(assigned.len(), n);
    assert!(workers[n..].iter().all(|id| assigned.contains(id.as_str())));
}

#[test]
fn draft_moves_off_its_future_reviewer_if_a_peer_is_idle() {
    let (state, mut run) = team(&["a", "b"]);
    let mut draft = ready("story", "a");
    draft.role = Some("draft".into());
    run.tasks = vec![
        draft,
        make_task("review", "a", Some("review"), vec!["story"]),
    ];
    assert_eq!(scheduler::select(Some(&state), &mut run), [0]);
    assert_eq!(run.tasks[0].agent_id, "b");
    assert_eq!(run.tasks[1].agent_id, "a");
}

#[test]
fn ten_thousand_distinct_owners_keep_their_tasks() {
    let workers: Vec<_> = (0..10000).map(|i| format!("w{i}")).collect();
    let (state, mut run) = team(&workers.iter().map(String::as_str).collect::<Vec<_>>());
    run.tasks = workers
        .iter()
        .map(|id| ready(&format!("job-{id}"), id))
        .collect();
    let now = std::time::Instant::now();
    let wave = scheduler::select(Some(&state), &mut run);
    eprintln!(
        "Assigned {} distinct owners in {:?}",
        wave.len(),
        now.elapsed()
    );
    assert_eq!(wave.len(), workers.len());
    assert!(wave.iter().all(|&i| run.tasks[i].agent_id == workers[i]));
}
