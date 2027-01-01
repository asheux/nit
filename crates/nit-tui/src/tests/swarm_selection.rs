use super::*;

#[path = "swarm_groups.rs"]
mod groups;

const CODEX: &str = "gpt-6.3-astra";
const CLAUDE: &str = "claude-opus-5-6";
const ORDERS: [[&str; 2]; 2] = [[CODEX, CLAUDE], [CLAUDE, CODEX]];

fn team(workers: &[&str]) -> AppState {
    let mut state = new_state();
    state.agents.agents = std::iter::once("planner")
        .chain(workers.iter().copied())
        .map(|id| {
            let kind = if id == CLAUDE {
                AgentLaneKind::Claude
            } else {
                AgentLaneKind::Codex
            };
            make_lane_for_intended_size(id, kind)
        })
        .collect();
    state.agents.rebuild_agents_index();
    state
}

fn launch(state: &mut AppState, workers: &[&str], template: &str) -> (SwarmRuntime, String) {
    let mut swarm = SwarmRuntime::default();
    let (mid, _) = swarm
        .start(
            state,
            "planner".into(),
            workers.iter().map(|id| id.to_string()).collect(),
            SwarmSize::Count(workers.len() + 1),
            Some(template.into()),
            None,
            "Fix the parser".into(),
        )
        .unwrap();
    (swarm, mid)
}

#[test]
fn explicit_roles_guide_either_backend_and_only_bulk_locks_a_designation() {
    for [first, second] in ORDERS {
        for template in ["lab", "parallel", "bulk"] {
            let mut state = team(&[first, second, "another"]);
            state.agents.swarm_role_by_agent_id.extend([
                (first.into(), "propose".into()),
                (second.into(), " Integrate ".into()),
                ("another".into(), "test".into()),
            ]);
            state.agents.agents_get_mut(second).unwrap().status = AgentStatus::Running;
            let (swarm, mid) = launch(&mut state, &[first, second, "another"], template);
            let run = &swarm.runs[&mid];
            assert_eq!(run.integrator_agent_id.as_deref(), Some(second));
            assert_eq!(run.integrator_locked, template == "bulk");
            assert_eq!(run.verifier_agent_id.as_deref(), Some("another"));
            assert!(state.agents.swarm_priority_agent_ids.is_empty());
            remove_chat_workspace(state.workspace_root);
        }
    }
}

#[test]
fn busy_state_and_queue_length_break_equal_role_ties_then_preserve_order() {
    for [first, second] in ORDERS {
        for (running, a, b, winner) in [
            (true, 0, 0, second),
            (true, 4, 1, second),
            (true, 1, 4, first),
            (false, 0, 0, first),
        ] {
            let mut state = team(&[first, second]);
            for (id, queue) in [(first, a), (second, b)] {
                let lane = state.agents.agents_get_mut(id).unwrap();
                lane.queue_len = queue;
                if (running && id == first) || queue > 0 {
                    lane.status = AgentStatus::Running;
                }
            }
            let (swarm, mid) = launch(&mut state, &[first, second], "lab");
            assert_eq!(
                swarm.runs[&mid].integrator_agent_id.as_deref(),
                Some(winner)
            );
            let workers = ["planner", "writer", first, second].map(String::from);
            let verifier =
                runtime::select_verifier(&state, "planner", Some("writer"), &workers, true, &[]);
            assert_eq!(verifier.as_deref(), Some(winner));
            remove_chat_workspace(state.workspace_root);
        }
    }
}

#[test]
fn excluded_workers_and_role_hints_do_not_expand_the_marked_roster() {
    for [first, second] in ORDERS {
        let mut state = team(&[first, second]);
        state.agents.swarm_priority_agent_ids.insert(first.into());
        state
            .agents
            .swarm_role_by_agent_id
            .insert(second.into(), "integrate".into());
        let workers = select_swarm_agents(&state, "planner", SwarmSize::All, Some("parallel"));
        assert_eq!(workers, ["planner", first]);
        let (swarm, mid) = launch(&mut state, &[first], "parallel");
        let run = &swarm.runs[&mid];
        assert_eq!(run.agent_ids, workers);
        assert_eq!(run.integrator_agent_id.as_deref(), Some(first));
        assert!(!run.integrator_locked);
        assert_eq!(run.verifier_agent_id.as_deref(), Some(first));
        remove_chat_workspace(state.workspace_root);
    }
}

#[test]
fn a_missing_runner_cannot_displace_an_available_marked_worker() {
    let mut state = new_state();
    state.settings.intake_enabled = false;
    // The CLI was found but the Claude runner is unavailable at dispatch.
    state.agents.claude_cli_available = true;
    state.agents.agents.extend([
        make_lane_for_intended_size(CLAUDE, AgentLaneKind::Claude),
        make_lane_for_intended_size(CODEX, AgentLaneKind::Codex),
    ]);
    state
        .agents
        .swarm_priority_agent_ids
        .extend([CLAUDE.into(), CODEX.into()]);
    state.agents.rebuild_agents_index();
    let mut swarm = SwarmRuntime::default();
    let _commands = submit_from_chat(&mut state, &mut swarm, "@swarm 2 Fix the parser");
    assert_eq!(state.agents.missions[0].assigned_agents, ["planner", CODEX]);
    remove_chat_workspace(state.workspace_root);
}

fn queue_claude(state: &mut AppState, id: &str) {
    state
        .agents
        .queued_claude_turns
        .push_back(nit_core::QueuedClaudeTurn {
            session: Default::default(),
            auto: None,
            operator_workspace: None,
            agent_id: id.into(),
            mission_id: None,
            prompt: "queued work".into(),
            prompt_msg_idx: None,
        });
}

#[test]
fn a_queued_claude_clone_keeps_only_its_own_family_busy() {
    let mut state = team(&[CODEX, CLAUDE]);
    let clone_id = create_chat_clone(&mut state, CLAUDE).unwrap();
    queue_claude(&mut state, &clone_id);
    assert!(is_agent_family_busy(&state, CLAUDE));
    assert!(is_agent_family_busy(&state, &clone_id));
    assert!(!is_agent_family_busy(&state, CODEX));
    state.agents.queued_claude_turns.clear();
    assert!(!is_agent_family_busy(&state, CLAUDE));
    remove_chat_workspace(state.workspace_root);
}

#[test]
fn a_large_roster_keeps_distinct_workers_with_the_same_display_label() {
    let mut state = team(&[]);
    for n in 0..160 {
        let id = format!("worker-{n:03}");
        let mut worker = make_lane(&id, "worker");
        if n % 2 == 1 {
            worker.kind = AgentLaneKind::Claude;
        }
        state.agents.swarm_priority_agent_ids.insert(id);
        if n == 2 {
            // A repeated roster entry must not consume two assignment slots.
            state.agents.agents.push(worker.clone());
        }
        state.agents.agents.push(worker);
    }
    let mut shadow = make_lane("worker-000#shadow-propose-a", "shadow");
    shadow.shadow = true;
    shadow.status = AgentStatus::Running;
    state.agents.agents.push(shadow);
    state.agents.rebuild_agents_index();
    state.agents.selected_agent = Some("planner".into());
    assert_eq!(swarm_intended_size(&state, SwarmSize::All), 161);
    queue_claude(&mut state, "worker-001");
    let selected = select_swarm_agents(&state, "planner", SwarmSize::Count(4), None);
    assert_eq!(
        selected,
        ["planner", "worker-002", "worker-003", "worker-004"]
    );
    remove_chat_workspace(state.workspace_root);
}

#[test]
fn expanding_then_removing_a_team_reuses_lanes_and_reindexes_the_roster() {
    let mut state = team(&[CLAUDE]);
    let mut swarm = SwarmRuntime::default();
    state.agents.selected_agent = Some(CLAUDE.into());
    state.agents.roster_selected = 1;
    let (mid, _) = swarm
        .start(
            &mut state,
            "planner".into(),
            vec![CLAUDE.into()],
            SwarmSize::Count(2048),
            Some("parallel".into()),
            None,
            "Reply in chat.".into(),
        )
        .unwrap();
    let run = &swarm.runs[&mid];
    let agents = &run.agent_ids;
    assert_eq!(agents.len(), 2048);
    assert_eq!(state.agents.agents.len(), 2);
    let reused = agents[3].clone();
    clones::materialize_clones(
        &mut state,
        run,
        [reused.as_str(), reused.as_str()].into_iter(),
    );
    assert_eq!(state.agents.agents.len(), 3);
    assert_eq!(state.agents.roster_selected, 2);
    state.agents.agents_get_mut(&reused).unwrap().last_message = "keep".into();
    clones::materialize_clones(&mut state, run, agents.iter().map(String::as_str));
    assert_eq!(
        state.agents.agents_get(&reused).unwrap().last_message,
        "keep"
    );
    assert_eq!(state.agents.agents.len(), agents.len());
    for (index, lane) in state.agents.agents.iter().enumerate() {
        assert_eq!(state.agents.agents_index[&lane.id], index);
    }
    assert_eq!(state.agents.agents.last().unwrap().id, CLAUDE);
    assert_eq!(state.agents.roster_selected, agents.len() - 1);
    cleanup_swarm_clones_for_mission(&mut state, &mid);
    assert_eq!(state.agents.roster_selected, 1);
    assert_eq!(state.agents.agents_index.len(), 2);
    assert_eq!(state.agents.agents_index[CLAUDE], 1);
    remove_chat_workspace(state.workspace_root);
}

fn complete(mid: &str, id: &str, message: &str) -> AgentBusEvent {
    AgentBusEvent::TurnCompleted {
        mission_id: Some(mid.into()),
        agent_id: id.into(),
        message: message.into(),
        thread_id: None,
        token_count: None,
    }
}

#[test]
fn a_sparse_plan_creates_only_the_chosen_workers_as_their_tasks_become_ready() {
    let mut state = team(&[CODEX]);
    state.agents.agents[0].kind = AgentLaneKind::Claude;
    state.agents.agents_get_mut(CODEX).unwrap().status = AgentStatus::Running;
    state
        .agents
        .claude_selected_effort
        .insert("planner".into(), "high".into());
    let mut swarm = SwarmRuntime::default();
    let (mid, _) = swarm
        .start(
            &mut state,
            "planner".into(),
            vec![CODEX.into()],
            SwarmSize::Count(100),
            Some("parallel".into()),
            None,
            "Compare the two methods. Reply in chat only. No edits.".into(),
        )
        .unwrap();
    let judge = swarm.runs[&mid].agent_ids[99].clone();
    assert_eq!(state.agents.agents.len(), 2);
    assert_eq!(state.agents.claude_selected_effort.len(), 1);
    let plan = serde_json::json!({
        "version":2,
        "tasks":[
            {"id":"draft","agent_id":CODEX,"role":"draft","title":"Compare","prompt":"Compare methods"},
            {"id":"judge","agent_id":judge,"role":"judge","title":"Decide","prompt":"Choose","deps":["draft"]}
        ]
    });
    let wave = swarm.handle_event(&mut state, &complete(&mid, "planner", &plan.to_string()));
    assert_eq!(wave.len(), 1);
    let substitute = &wave[0].agent_id;
    assert_ne!(substitute, CODEX);
    assert!(state.agents.agents_get(substitute).unwrap().is_claude());
    assert_eq!(state.agents.claude_selected_effort[substitute], "high");
    assert_eq!(state.agents.agents.len(), 3);
    assert!(state.agents.agents_get(&judge).is_none());
    assert_eq!(
        state.agents.missions[0].assigned_agents,
        ["planner", CODEX, substitute]
    );

    let next = swarm.handle_event(
        &mut state,
        &complete(&mid, substitute, "Draft\n<SWARM_TASK_COMPLETE>"),
    );
    assert_eq!(next.len(), 1);
    assert_eq!(next[0].agent_id, judge);
    assert!(state.agents.agents_get(&judge).unwrap().is_claude());
    assert_eq!(state.agents.agents.len(), 4);
    assert_eq!(
        state.agents.missions[0].assigned_agents,
        ["planner", CODEX, substitute, &judge]
    );
    remove_chat_workspace(state.workspace_root);
}

#[test]
fn fallback_and_verification_reopen_without_creating_unused_workers() {
    let mut state = team(&[]);
    let mut swarm = SwarmRuntime::default();
    let request = "No edits. Inspect the parser and run tests.";
    let (mid, _) = swarm
        .start(
            &mut state,
            "planner".into(),
            vec![],
            SwarmSize::Count(100),
            Some("parallel".into()),
            None,
            request.into(),
        )
        .unwrap();
    for _ in 0..2 {
        assert_eq!(state.agents.missions[0].assigned_agents, ["planner"]);
        assert_eq!(state.agents.agents.len(), 1);
        assert_eq!(swarm.session_config(&mid).unwrap().size, 100);
        let fallback = swarm.handle_event(
            &mut state,
            &AgentBusEvent::TurnFailed {
                agent_id: "planner".into(),
                mission_id: Some(mid.clone()),
                message: "Planner did not finish.".into(),
                thread_id: None,
                token_count: None,
            },
        );
        assert_eq!(fallback.len(), 1);
        let worker = &fallback[0].agent_id;
        let verifier = swarm.runs[&mid].verifier_agent_id.clone().unwrap();
        assert!(state.agents.agents_get(worker).is_some());
        assert_eq!(state.agents.agents.len(), 2);
        assert!(state.agents.agents_get(&verifier).is_none());

        let checks = swarm.handle_event(
            &mut state,
            &complete(&mid, worker, "Checked\n<SWARM_TASK_COMPLETE>"),
        );
        assert_eq!(checks.len(), 1);
        assert_eq!(checks[0].agent_id, verifier);
        assert!(state.agents.agents_get(&verifier).is_some());
        assert_eq!(state.agents.agents.len(), 3);
        assert_eq!(
            swarm.abort_mission(&mut state, &mid),
            ["planner", worker, &verifier]
        );
        assert!(swarm.reactivate_for_followup(&mut state, &mid, Some(request)));
    }
    assert_eq!(swarm.abort_mission(&mut state, &mid), ["planner"]);
    remove_chat_workspace(state.workspace_root);
}

fn plan(mid: &str, first: &str, second: &str) -> AgentBusEvent {
    AgentBusEvent::TurnCompleted {
        mission_id: Some(mid.into()),
        agent_id: "planner".into(),
        message: serde_json::json!({
            "version":2, "integrator_agent_id":second,
            "tasks":[
                {"id":"p1","agent_id":first,"role":"propose","title":"Survey","prompt":"Survey code"},
                {"id":"p2","agent_id":"peer","role":"propose","title":"Compare","prompt":"Compare approaches"},
                {"id":"j","agent_id":first,"role":"judge","title":"Decide","prompt":"Compare","deps":["p1","p2"]},
                {"id":"i","agent_id":second,"role":"integrate","writes":true,"title":"Edit","prompt":"Fix parser","deps":["j"]},
                {"id":"r","agent_id":"peer","role":"review","title":"Review","prompt":"Review parser","deps":["i"]}
            ]
        }).to_string(),
        thread_id: None,
        token_count: None,
    }
}

#[test]
fn valid_single_writer_plan_replaces_an_unlocked_suggestion_and_guides_verification() {
    for [first, second] in ORDERS {
        for template in ["lab", "bulk"] {
            let workers = [first, second, "peer"];
            let mut state = team(&workers);
            let (mut swarm, mid) = launch(&mut state, &workers, template);
            swarm.legacy_planner = false;
            assert_eq!(swarm.runs[&mid].integrator_agent_id.as_deref(), Some(first));
            swarm.handle_event(&mut state, &plan(&mid, first, second));
            let run = &swarm.runs[&mid];
            assert_eq!(run.repair_round, 0);
            assert_eq!(run.integrator_agent_id.as_deref(), Some(second));
            assert_eq!(run.verifier_agent_id.as_deref(), Some("peer"));
            let writers: Vec<_> = run
                .tasks
                .iter()
                .filter(|t| t.is_implementation_writer())
                .map(|t| t.agent_id.as_str())
                .collect();
            assert_eq!(writers, [second]);
            remove_chat_workspace(state.workspace_root);
        }
    }
}

#[test]
fn repair_checks_only_the_effective_integrator_hint() {
    for [first, second] in ORDERS {
        for template in ["lab", "bulk"] {
            let workers = [first, second, "peer"];
            let mut state = team(&workers);
            state
                .agents
                .swarm_role_by_agent_id
                .insert(first.into(), " Integrate ".into());
            let locked = template == "bulk";
            if locked {
                // Both are designated. The idle worker wins the single slot.
                state
                    .agents
                    .swarm_role_by_agent_id
                    .insert(second.into(), "integrate".into());
                state.agents.agents_get_mut(first).unwrap().status = AgentStatus::Running;
            }
            let (mut swarm, mid) = launch(&mut state, &workers, template);
            swarm.legacy_planner = false;
            let run = &swarm.runs[&mid];
            assert_eq!(run.integrator_locked, locked);
            assert_eq!(
                run.integrator_agent_id.as_deref(),
                Some(if locked { second } else { first })
            );
            swarm.handle_event(&mut state, &plan(&mid, first, second));
            let run = &swarm.runs[&mid];
            assert_eq!(
                run.repair_round, 0,
                "{template}: {:?}",
                run.prior_violations
            );
            assert_eq!(run.integrator_agent_id.as_deref(), Some(second));
            assert!(run.tasks.iter().any(|t| t.writes && t.agent_id == second));
            assert!(run.tasks.iter().all(|t| !t.writes || t.agent_id == second));
            remove_chat_workspace(state.workspace_root);
        }
    }
}

#[test]
fn replacing_a_writer_suggestion_still_checks_other_roles() {
    let workers = [CODEX, CLAUDE, "peer"];
    let mut state = team(&workers);
    state.agents.swarm_role_by_agent_id.extend([
        (CODEX.into(), "integrate".into()),
        ("peer".into(), "test".into()),
    ]);
    let (mut swarm, mid) = launch(&mut state, &workers, "lab");
    swarm.legacy_planner = false;
    swarm.handle_event(&mut state, &plan(&mid, CODEX, CLAUDE));
    let violations = &swarm.runs[&mid].prior_violations;
    assert_eq!(violations.len(), 1);
    assert_eq!(violations[0].id, "INV-14 role_hint_honored");
    assert_eq!(violations[0].agent_id.as_deref(), Some("peer"));
    remove_chat_workspace(state.workspace_root);
}

#[test]
fn explicit_bulk_and_inferred_writer_constraints_survive_a_planner_override() {
    for [first, second] in ORDERS {
        for template in ["bulk", "lab"] {
            let workers = [first, second, "peer"];
            let mut state = team(&workers);
            if template == "bulk" {
                state
                    .agents
                    .swarm_role_by_agent_id
                    .insert(first.into(), "integrate".into());
            }
            let (mut swarm, mid) = launch(&mut state, &workers, template);
            if template == "lab" {
                swarm.runs.get_mut(&mid).unwrap().launch = SwarmLaunch::Inferred("test");
            }
            swarm.legacy_planner = true;
            let dispatches = swarm.handle_event(&mut state, &plan(&mid, first, second));
            // A blocked override can fail preflight when no writer remains.
            let run = swarm.run_for_mission(&mid).unwrap();
            assert_eq!(run.integrator_agent_id.as_deref(), Some(first));
            assert!(run.tasks.iter().all(|t| !t.writes || t.agent_id == first));
            if template == "lab" {
                assert!(dispatches.is_empty());
                assert_eq!(run.report_status.as_deref(), Some("FAILED"));
            } else {
                assert!(run.tasks.iter().any(|t| t.writes && t.agent_id == first));
            }
            remove_chat_workspace(state.workspace_root);
        }
    }
}

#[test]
fn followup_keeps_the_original_roster_for_planning_and_broadcasts() {
    use crate::codex_runner::{CodexCommand, CodexRunner};

    for (marked, count) in [(false, 4), (true, 2), (true, 4)] {
        let mut state = team(&["peer"]);
        state.settings.intake_enabled = false;
        state
            .agents
            .swarm_role_by_agent_id
            .insert("planner".into(), "review".into());
        state.agents.codex_cli_available = true;
        state.agents.codex_max_parallel_turns = 8;
        state.agents.selected_agent = Some("planner".into());
        if marked {
            state.agents.swarm_priority_agent_ids.insert("peer".into());
        }
        let mut swarm = SwarmRuntime::default();
        let size = SwarmSize::Count(count);
        let agents = select_swarm_agents(&state, "planner", size, Some("parallel"));
        let (mid, _) = swarm
            .start(
                &mut state,
                "planner".into(),
                agents,
                size,
                Some("parallel".into()),
                None,
                "Fix the parser".into(),
            )
            .unwrap();
        let run = swarm.runs.get_mut(&mid).unwrap();
        let original = run.agent_ids.clone();
        let writer = run.integrator_agent_id.clone().unwrap();
        let roles = state.agents.swarm_role_by_agent_id.clone();
        run.stage = SwarmStage::Synthesizing;
        run.gate_bundle = None;
        swarm.handle_event(
            &mut state,
            &AgentBusEvent::TurnCompleted {
                mission_id: Some(mid.clone()),
                agent_id: "planner".into(),
                message: "Done".into(),
                thread_id: None,
                token_count: None,
            },
        );
        assert!(swarm.mission_is_complete(&mid));
        // A changed roster mark should affect new missions only.
        if marked {
            state.agents.swarm_priority_agent_ids.clear();
        } else {
            state.agents.swarm_priority_agent_ids.insert("peer".into());
        }
        state.agents.roster_selected = 1;
        assert_eq!(state.agents.agents[1].id, "peer");
        let (runner, commands) = CodexRunner::test_channel();
        let send = |state: &mut AppState, swarm: &mut SwarmRuntime, text: &str| {
            state.agents.chat_input = text.into();
            assert!(crate::app::submit_chat_input_and_dispatch(
                state,
                &mut crate::vitals::VitalsState::default(),
                Some(&runner),
                None,
                swarm,
                &mut crate::shadow::ShadowRuntime::default(),
            ));
        };
        send(&mut state, &mut swarm, "Update the parser");
        let CodexCommand::RunTurn { prompt, .. } = commands.try_recv().unwrap() else {
            panic!("expected the follow-up planner prompt")
        };
        assert_eq!(state.agents.agents[state.agents.roster_selected].id, "peer");
        let bases = if marked {
            vec!["planner", "peer"]
        } else {
            vec!["planner"]
        };
        assert_eq!(state.agents.missions[0].assigned_agents, bases);
        assert_eq!(
            ensure_swarm_agents_for_followup(
                &mut state,
                &mid,
                &swarm.session_config(&mid).unwrap(),
            ),
            original
        );
        assert_eq!(swarm.runs[&mid].agent_ids, original);
        assert_eq!(state.agents.swarm_role_by_agent_id, roles);
        assert!(prompt.contains(&format!("Primary integrator: `{writer}`")));
        assert!(!prompt.contains(&format!("  - {writer}: propose")));
        assert!(!prompt.contains(&format!("  - {writer}: review")));

        send(&mut state, &mut swarm, "@all Check the parser");
        let targets: Vec<_> = commands
            .try_iter()
            .filter_map(|command| match command {
                CodexCommand::RunTurn { model, .. } => Some(model),
                _ => None,
            })
            .collect();
        // The planner is still busy, so its broadcast is queued. Unused
        // clone reservations are not recipients during follow-up planning.
        assert_eq!(state.agents.agents.len(), 2);
        assert_eq!(targets, if marked { vec!["peer"] } else { vec![] });
        remove_chat_workspace(state.workspace_root);
    }
}

#[test]
fn parallel_clones_stay_flexible_across_launch_and_follow_up() {
    for [first, second] in ORDERS {
        for role in ["draft", "check", "integrate", "all"] {
            let mut state = team(&[first, second]);
            state
                .agents
                .swarm_role_by_agent_id
                .insert(first.into(), role.into());
            let hints = state.agents.swarm_role_by_agent_id.clone();
            let mut swarm = SwarmRuntime::default();
            let (mid, _) = swarm
                .start(
                    &mut state,
                    "planner".into(),
                    vec!["planner".into(), first.into(), second.into()],
                    SwarmSize::Count(7),
                    Some("parallel".into()),
                    None,
                    "Translate the welcome note. Reply in chat.".into(),
                )
                .unwrap();
            let run = swarm.runs.remove(&mid).unwrap();
            assert!(run.agent_ids.iter().any(|id| is_swarm_clone_agent_id(id)));
            assert_eq!(state.agents.swarm_role_by_agent_id, hints);
            swarm.completed_runs.insert(mid.clone(), run);
            assert!(swarm.reactivate_for_followup(
                &mut state,
                &mid,
                Some("Compare the two translations.")
            ));
            assert_eq!(state.agents.swarm_role_by_agent_id, hints);
            remove_chat_workspace(state.workspace_root);
        }
    }
}
