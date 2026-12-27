use super::*;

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
