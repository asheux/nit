use super::*;

const ASTRA: &str = "gpt-6.3-astra";

fn roster(ids: &[&str]) -> AppState {
    let mut state = new_state();
    state.agents.codex_cli_available = true;
    state.agents.agents = ids.iter().map(|id| make_lane(id, "Chat")).collect();
    state.agents.rebuild_agents_index();
    state
}

#[test]
fn prefers_newest_astra_worker_by_model_slug_then_roster_order() {
    let worker = |ids: &[&str]| {
        let agents = ids.iter().map(|id| id.to_string()).collect::<Vec<_>>();
        runtime::preferred_astra_worker(&agents[0], &agents)
    };
    let nested = "gpt-6.10-astra#mp-pane-01#swarm-mis-001-clone-01";
    assert_eq!(
        worker(&["planner", "gpt-6-astra", ASTRA, nested, "gpt-6.10-astra"]).as_deref(),
        Some(nested)
    );
    assert_eq!(
        worker(&["planner", "Astra#chat-clone-01"]).as_deref(),
        Some("Astra#chat-clone-01")
    );
    assert_eq!(
        worker(&[ASTRA, "astral", "worker#astra", "gpt-6-astra-mini"]),
        None
    );
}

#[test]
fn reserves_one_marked_astra_slot_before_roster_truncation() {
    let mut state = roster(&["planner", "a", "b", "gpt-6-astra", ASTRA, "gpt-7-astra"]);
    state
        .agents
        .swarm_priority_agent_ids
        .extend(["a", "b", "gpt-6-astra", ASTRA].map(String::from));
    state.agents.agents[4].status = AgentStatus::Running;
    let pick = |state: &AppState| select_swarm_agents(state, "planner", SwarmSize::Count(3), None);
    assert_eq!(pick(&state), ["planner", ASTRA, "a"]);
    assert_eq!(
        select_swarm_agents(&state, "gpt-7-astra", SwarmSize::Count(3), None),
        ["gpt-7-astra", "a", "b"]
    );
    state.agents.codex_cli_available = false;
    assert_eq!(pick(&state), ["planner", "a", "b"]);
    state.agents.codex_cli_available = true;
    state.agents.swarm_priority_agent_ids.clear();
    assert_eq!(pick(&state), ["planner"]);
    remove_chat_workspace(state.workspace_root);
}

#[test]
fn bulk_all_reserves_an_astra_clone_even_at_capacity() {
    let mut state = roster(&[ASTRA]);
    let limit = effective_max_swarm_size().min(BULK_PRACTICAL_MAX);
    let mut team = vec![ASTRA.to_owned()];
    team.extend((1..limit).map(|n| format!("worker-{n}")));
    ensure_size_clones(
        &mut state,
        "mis-001",
        SwarmTemplate::Bulk,
        SwarmSize::All,
        ASTRA,
        &mut team,
    );
    assert_eq!(team.len(), limit);
    assert_eq!(team[0], ASTRA);
    assert_eq!(team[limit - 1], "gpt-6.3-astra#swarm-mis-001-clone-01");
    remove_chat_workspace(state.workspace_root);
}

#[test]
fn astra_planner_reserves_a_worker_within_the_limit_and_preserves_metadata() {
    let planner = "gpt-6.3-astra#mp-pane-01";
    let mut state = roster(&[planner, "peer", "gpt-7-astra"]);
    state
        .agents
        .codex_selected_reasoning_effort
        .insert(planner.into(), "high".into());
    let mut swarm = SwarmRuntime::default();
    let (mid, _) = swarm
        .start(
            &mut state,
            planner.into(),
            vec!["peer".into(), planner.into()],
            SwarmSize::Count(2),
            None,
            None,
            "Implement the parser".into(),
        )
        .unwrap();
    let clone = format!("{planner}#swarm-{mid}-clone-01");
    let run = &swarm.runs[&mid];
    assert_eq!(run.agent_ids, [planner, &clone]);
    assert_eq!(run.integrator_agent_id.as_ref(), Some(&clone));
    assert!(run.integrator_locked);
    assert_eq!(state.agents.codex_selected_reasoning_effort[&clone], "high");
    assert_eq!(
        state.agents.missions.last().unwrap().assigned_agents,
        run.agent_ids
    );
    remove_chat_workspace(state.workspace_root);
}

#[test]
fn all_keeps_marked_peers_and_clones_only_when_planner_is_stronger() {
    let mut state = roster(&[ASTRA, "gpt-6-astra", "gpt-7-astra"]);
    let mut size = |team: &mut Vec<String>, n| {
        ensure_size_clones(&mut state, "mis-001", SwarmTemplate::Lab, n, ASTRA, team);
    };
    let mut team = vec![ASTRA.to_owned(), "gpt-6-astra".into()];
    size(&mut team, SwarmSize::All);
    size(&mut team, SwarmSize::All);
    assert_eq!(
        team,
        [ASTRA, "gpt-6-astra", "gpt-6.3-astra#swarm-mis-001-clone-01"]
    );
    let mut team = vec![ASTRA.to_owned(), "gpt-7-astra".into()];
    size(&mut team, SwarmSize::All);
    assert_eq!(team, [ASTRA, "gpt-7-astra"]);
    let mut team = vec![ASTRA.to_owned()];
    size(&mut team, SwarmSize::Count(1));
    assert_eq!(team, [ASTRA]);
    remove_chat_workspace(state.workspace_root);
}

#[test]
fn astra_lock_overrides_conflicting_role_hints_and_returns_on_followup() {
    for template in ["lab", "parallel", "bulk"] {
        let mut state = roster(&["planner", "peer", ASTRA]);
        state.agents.swarm_priority_agent_ids.insert("peer".into());
        state.agents.swarm_role_by_agent_id.extend([
            (ASTRA.into(), "review".into()),
            ("peer".into(), "integrate".into()),
        ]);
        let mut swarm = SwarmRuntime::default();
        let (mid, dispatches) = swarm
            .start(
                &mut state,
                "planner".into(),
                vec!["planner".into(), "peer".into(), ASTRA.into()],
                SwarmSize::Count(3),
                Some(template.into()),
                None,
                "Implement a change".into(),
            )
            .unwrap();
        let mut run = swarm.runs.remove(&mid).unwrap();
        assert!(run.integrator_locked);
        assert_eq!(run.integrator_agent_id.as_deref(), Some(ASTRA));
        assert!(!dispatches[0].prompt.contains("peer: integrate"));
        assert!(!dispatches[0].prompt.contains("gpt-6.3-astra: review"));
        run.integrator_agent_id = None;
        run.integrator_locked = false;
        swarm.completed_runs.insert(mid.clone(), run);
        assert!(swarm.reactivate_for_followup(&mut state, &mid, Some("Update the tests")));
        let run = &swarm.runs[&mid];
        assert!(run.integrator_locked);
        assert_eq!(run.integrator_agent_id.as_deref(), Some(ASTRA));
        remove_chat_workspace(state.workspace_root);
    }
}

#[test]
fn followup_replaces_a_missing_astra_without_recruiting_a_new_provider() {
    let mut state = roster(&["planner", ASTRA, "gpt-7-astra"]);
    let mut swarm = SwarmRuntime::default();
    let (mid, _) = swarm
        .start(
            &mut state,
            "planner".into(),
            vec!["planner".into(), ASTRA.into()],
            SwarmSize::Count(2),
            None,
            None,
            "Implement the parser".into(),
        )
        .unwrap();
    let config = swarm.session_config(&mid).unwrap();
    swarm.abort_mission(&mut state, &mid);
    state.agents.agents.retain(|lane| lane.id != ASTRA);
    state.agents.rebuild_agents_index();
    state
        .agents
        .swarm_priority_agent_ids
        .insert("gpt-7-astra".into());
    let actual = ensure_swarm_agents_for_followup(&mut state, &mid, &config);
    assert!(swarm.reactivate_for_followup(&mut state, &mid, Some("Update the tests")));
    let run = &swarm.runs[&mid];
    let replacement = format!("planner#swarm-{mid}-clone-01");
    assert_eq!(actual, ["planner", &replacement]);
    assert_eq!(run.agent_ids, actual);
    assert_eq!(run.integrator_agent_id.as_ref(), Some(&replacement));
    assert!(!run.integrator_locked);
    assert_ne!(run.verifier_agent_id.as_deref(), Some(ASTRA));
    remove_chat_workspace(state.workspace_root);
}
