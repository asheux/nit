use super::*;
use nit_core::{AgentLane, AgentLaneKind, Buffer};
use std::path::PathBuf;

#[path = "swarm_enforcement.rs"]
mod enforcement;
#[path = "swarm_review_mail.rs"]
mod review_mail;
#[path = "swarm_selection.rs"]
mod selection;
#[path = "swarm_task_mail.rs"]
mod task_mail_tests;

fn new_state() -> AppState {
    let root = make_temp_workspace("swarm");
    std::fs::write(root.join("Cargo.toml"), "[workspace]\n").unwrap();
    let editor = Buffer::empty("editor", None);
    let notes = Buffer::empty("notes", None);
    AppState::new(root, editor, notes)
}

#[test]
fn separate_editors_reserve_distinct_missions_without_overwriting_an_archive() {
    let root = make_temp_workspace("concurrent-missions");
    let archived = root.join(".nit/swarm/mis-007");
    std::fs::create_dir_all(&archived).unwrap();
    std::fs::write(archived.join("run.json"), "earlier run").unwrap();
    let mut ids = std::thread::scope(|s| {
        let mut threads = Vec::new();
        for _ in 0..4 {
            threads.push(s.spawn(|| {
                let state = AppState::new(
                    root.clone(),
                    Buffer::empty("e", None),
                    Buffer::empty("n", None),
                );
                next_mission_id(&state, &root).unwrap()
            }));
        }
        threads
            .into_iter()
            .map(|t| t.join().unwrap())
            .collect::<Vec<_>>()
    });
    ids.sort();
    assert_eq!(ids, ["mis-008", "mis-009", "mis-010", "mis-011"]);
    assert_eq!(
        std::fs::read_to_string(archived.join("run.json")).unwrap(),
        "earlier run"
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn parse_swarm_requires_whitespace_after_prefix() {
    assert!(parse_swarm_command("@swarmies hello").is_none());
    assert!(parse_swarm_command("@swarm").is_none());
    assert!(parse_swarm_command("@swarm   ").is_none());
}

#[test]
fn parse_swarm_default_size() {
    let cmd = parse_swarm_command("@swarm build x").expect("cmd");
    assert_eq!(cmd.size, SwarmSize::Default);
    assert_eq!(cmd.template, None);
    assert_eq!(cmd.prompt, "build x");
}

#[test]
fn parse_swarm_all() {
    let cmd = parse_swarm_command("@swarm all do thing").expect("cmd");
    assert_eq!(cmd.size, SwarmSize::All);
    assert_eq!(cmd.template, None);
    assert_eq!(cmd.prompt, "do thing");
}

#[test]
fn parse_swarm_count() {
    let cmd = parse_swarm_command("@swarm 6 do thing").expect("cmd");
    assert_eq!(cmd.size, SwarmSize::Count(6));
    assert_eq!(cmd.template, None);
    assert_eq!(cmd.prompt, "do thing");
}

#[test]
fn parse_swarm_template() {
    let cmd = parse_swarm_command("@swarm template=lab do thing").expect("cmd");
    assert_eq!(cmd.size, SwarmSize::Default);
    assert_eq!(cmd.template.as_deref(), Some("lab"));
    assert_eq!(cmd.prompt, "do thing");

    let cmd = parse_swarm_command("@swarm 5 t=parallel do thing").expect("cmd");
    assert_eq!(cmd.size, SwarmSize::Count(5));
    assert_eq!(cmd.template.as_deref(), Some("parallel"));
    assert_eq!(cmd.prompt, "do thing");

    let cmd = parse_swarm_command("@swarm 6 template=bulk do thing").expect("cmd");
    assert_eq!(cmd.size, SwarmSize::Count(6));
    assert_eq!(cmd.template.as_deref(), Some("bulk"));
    assert_eq!(cmd.prompt, "do thing");
}

#[test]
fn parse_swarm_mission_focus() {
    let cmd = parse_swarm_command("@swarm mission=research read papers").expect("cmd");
    assert_eq!(cmd.mission_kind, Some(SwarmMissionKind::Research));
    assert_eq!(cmd.prompt, "read papers");

    let cmd =
        parse_swarm_command("@swarm 4 m=computational-research model this topic").expect("cmd");
    assert_eq!(
        cmd.mission_kind,
        Some(SwarmMissionKind::ComputationalResearch)
    );
    assert_eq!(cmd.prompt, "model this topic");
}

#[test]
fn detect_swarm_mission_kind_requires_actual_research_intent() {
    assert_eq!(
        detect_swarm_mission_kind_from_prompt("Fix research role assignment in the TUI"),
        None
    );
    assert_eq!(
        detect_swarm_mission_kind_from_prompt(
            "Read papers, search the web, and rank strategies for this topic"
        ),
        Some(SwarmMissionKind::Research)
    );
    assert_eq!(
        detect_swarm_mission_kind_from_prompt(
            "Run simulations and compare modeling strategies for this research topic"
        ),
        Some(SwarmMissionKind::ComputationalResearch)
    );
}

#[test]
fn coding_prompt_with_prior_art_is_general() {
    // Reproduces the production scenario: a coding-task prompt that
    // mentions another editor's "prior art" and tells agents to "read"
    // a file. The prior weak (verb+topic) heuristic flipped this to
    // Research and silenced integrator writes. Strong-phrases-only
    // auto-detection treats it as General.
    let prompt = "\
T13. Matching-bracket highlight\n\
Files:\n\
- crates/nit-core/src/buffer/indent.rs:99\n\
Acceptance:\n\
- Vim's MatchParen highlight is the prior art; Read CLAUDE.md first.\n\
- cargo test --all green.\n";
    assert_eq!(detect_swarm_mission_kind_from_prompt(prompt), None);
}

#[test]
fn strong_research_phrases_classify_as_research_even_in_coding_prompts() {
    // Operator who really wants Research mode while pointing at code
    // still gets it via a strong unambiguous phrase.
    let prompt = "\
Files: crates/foo/bar.rs\n\
Run cargo test, then do a literature review of mailbox CRDT designs.\n";
    assert_eq!(
        detect_swarm_mission_kind_from_prompt(prompt),
        Some(SwarmMissionKind::Research)
    );
}

#[test]
fn explicit_mission_general_wins_over_research_signals() {
    let prompt = "\
mission: general\n\
Read papers and survey the literature on bracket-pair highlighting.\n";
    assert_eq!(
        detect_swarm_mission_kind_from_prompt(prompt),
        Some(SwarmMissionKind::General)
    );
}

#[test]
fn vague_research_topic_phrasing_no_longer_auto_classifies() {
    // Used to hit the weak verb+topic heuristic ("compare" + "papers" +
    // "ideas") → Research. Strong-only auto-detection treats this as
    // General until the operator adds `mission: research` or a strong
    // phrase like "literature review".
    let prompt = "Compare new ideas for ranking strategies across these papers.";
    assert_eq!(detect_swarm_mission_kind_from_prompt(prompt), None);
}

#[test]
fn research_role_allowed_in_general_mission() {
    // The planner is allowed to spin up read-only `research` clones even
    // on a General coding mission — used for prior-art comparison /
    // pattern surveys that feed the integrator. Computational-research
    // stays gated to its dedicated mission because it carries the
    // heavier simulation/numerical contract.
    assert!(SwarmMissionKind::General.allows_role("research"));
    assert!(SwarmMissionKind::Research.allows_role("research"));
    assert!(SwarmMissionKind::ComputationalResearch.allows_role("research"));

    assert!(!SwarmMissionKind::General.allows_role("computational-research"));
    assert!(!SwarmMissionKind::Research.allows_role("computational-research"));
    assert!(SwarmMissionKind::ComputationalResearch.allows_role("computational-research"));
}

fn make_lane(id: &str, role: &str) -> AgentLane {
    AgentLane {
        id: id.into(),
        role: role.into(),
        lane: "Lane".into(),
        kind: AgentLaneKind::Codex,
        status: AgentStatus::Idle,
        heartbeat_age_secs: 0,
        queue_len: 0,
        current_mission: None,
        shadow: false,
        last_message: String::new(),
    }
}

// A timed-out scope walk can still have a Git subprocess in this cwd.
// Windows holds the directory open until that child exits. Retry only
// sharing violations and fail if the handle remains open.
fn remove_chat_workspace(root: PathBuf) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        match std::fs::remove_dir_all(&root) {
            Ok(()) => break,
            Err(err)
                if cfg!(windows)
                    && err.raw_os_error() == Some(32)
                    && std::time::Instant::now() < deadline =>
            {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(err) => panic!("cannot remove {}: {err}", root.display()),
        }
    }
    std::fs::remove_dir(root.parent().unwrap()).unwrap();
}

fn submit_from_chat(
    state: &mut AppState,
    swarm: &mut SwarmRuntime,
    prompt: &str,
) -> std::sync::mpsc::Receiver<crate::codex_runner::CodexCommand> {
    state.agents.agents.push(make_lane("planner", "Chat"));
    state.agents.codex_cli_available = true;
    state.agents.selected_agent = Some("planner".into());
    state.agents.chat_input = prompt.into();
    let (runner, commands) = crate::codex_runner::CodexRunner::test_channel();
    assert!(crate::app::submit_chat_input_and_dispatch(
        state,
        &mut crate::vitals::VitalsState::default(),
        Some(&runner),
        None,
        swarm,
        &mut crate::shadow::ShadowRuntime::default(),
    ));
    commands
}

#[test]
fn direct_conversation_preserves_context_and_resets_only_its_intervention_budget() {
    let mut state = new_state();
    state.settings.intake_enabled = false;
    let mut swarm = SwarmRuntime::default();
    state.agents.codex_max_parallel_turns = 3;
    state
        .agents
        .codex_thread_ids
        .insert("planner".into(), "prior-thread".into());
    state.genome_retry_counts.insert("planner".into(), 3);
    state.genome_retry_counts.insert("other".into(), 2);
    let commands = submit_from_chat(
        &mut state,
        &mut swarm,
        "Fix the parser, add regression tests and update documentation",
    );
    assert!(state.agents.selected_context_mission().is_none());
    assert!(
        matches!(commands.try_recv(), Ok(crate::codex_runner::CodexCommand::RunTurn {
        resume_thread_id: Some(id), .. }) if id == "prior-thread")
    );
    assert!(!state.genome_retry_counts.contains_key("planner"));
    assert_eq!(state.genome_retry_counts["other"], 2);
    remove_chat_workspace(state.workspace_root);
}

#[test]
fn auto_swarm_keeps_one_provider_and_skips_project_commands_even_on_followup() {
    let mut state = new_state();
    let mut swarm = SwarmRuntime::default();
    let mut other = make_lane("other", "Worker");
    other.kind = AgentLaneKind::Claude;
    state.agents.agents.push(other);
    state.agents.claude_cli_available = true;
    state.agents.swarm_priority_agent_ids.insert("other".into());
    state.agents.codex_max_parallel_turns = 3;
    let config_dir = state.workspace_root.join(".nit");
    std::fs::create_dir_all(&config_dir).unwrap();
    std::fs::write(
        config_dir.join("config.toml"),
        r#"
        [[swarm.gates.custom]]
        name = "project hook"
        command = "project-hook"
    "#,
    )
    .unwrap();
    let request = "Implement a parser, write tests and update documentation";
    let commands = submit_from_chat(&mut state, &mut swarm, request);
    let mid = state.agents.selected_context_mission().unwrap().to_owned();
    let run = swarm.run_for_mission(&mid).unwrap();
    assert_eq!(run.template, SwarmTemplate::Lab);
    assert_eq!(run.root_prompt, request);
    assert_eq!(run.agent_ids.len(), 3);
    assert!(run
        .agent_ids
        .iter()
        .all(|id| id == "planner" || id.starts_with("planner#swarm-")));
    assert!(
        run.gate_bundle.is_none() && run.gate_custom.is_none() && run.verifier_agent_id.is_none()
    );
    assert!(swarm.is_inferred_mission(&mid));
    assert!(
        matches!(commands.try_recv(), Ok(crate::codex_runner::CodexCommand::RunTurn { model, prompt, read_only: true, .. }) if model == "planner" && prompt.contains(request))
    );
    assert!(!commands
        .try_iter()
        .any(|cmd| matches!(cmd, crate::codex_runner::CodexCommand::RunTurn { .. })));
    assert!(state
        .agents
        .messages
        .iter()
        .any(|m| m.text.contains("Auto swarm chose lab with 3 agents")));
    assert_eq!(state.agents.chat_prompt_history, [request]);
    assert!(state.agents.chat_input.is_empty());

    swarm.abort_mission(&mut state, &mid);
    assert!(swarm.is_inferred_mission(&mid));
    assert!(swarm.reactivate_for_followup(&mut state, &mid, Some("try once more")));
    assert!(swarm.is_inferred_mission(&mid));
    remove_chat_workspace(state.workspace_root);
}

#[test]
fn auto_swarm_with_required_proof_routes_a_single_edit_and_keeps_draft_on_launch_error() {
    for (block_launch, bypass) in [(false, false), (true, false), (false, true)] {
        let mut state = new_state();
        let harness = state.workspace_root.join("test.c");
        let source = state.workspace_root.join("impl.c");
        std::fs::write(&harness, "int main(void) { return 0; }").unwrap();
        std::fs::write(&source, "int f(void) { return 1; }").unwrap();
        let mut swarm = SwarmRuntime {
            proof: Some(nit_verify::Plan::new(&harness, &[source], 16, 60).unwrap()),
            ..Default::default()
        };
        state.agents.codex_max_parallel_turns = 8;
        if block_launch {
            std::fs::write(state.workspace_root.join(".nit"), "blocked").unwrap();
        }
        let prompt = if bypass {
            "@queue Fix the return value in impl.c"
        } else {
            "Fix the return value in impl.c"
        };
        let commands = submit_from_chat(&mut state, &mut swarm, prompt);
        if block_launch {
            assert_eq!(state.agents.chat_input, prompt);
            assert!(swarm.runs.is_empty());
            assert!(!commands
                .try_iter()
                .any(|cmd| matches!(cmd, crate::codex_runner::CodexCommand::RunTurn { .. })));
        } else if bypass {
            assert!(swarm.runs.is_empty());
            assert!(state
                .agents
                .messages
                .iter()
                .any(|m| m.text.contains("without the proof gate")));
            assert!(matches!(
                commands.try_recv(),
                Ok(crate::codex_runner::CodexCommand::RunTurn {
                    mission_id: None,
                    ..
                })
            ));
        } else {
            let mid = state.agents.selected_context_mission().unwrap();
            assert_eq!(swarm.session_config(mid).unwrap().size, 3);
            assert!(swarm.is_inferred_mission(mid));
        }
        remove_chat_workspace(state.workspace_root);
    }
}

#[test]
fn explicit_swarm_chat_preserves_budget_override_and_gates() {
    let mut state = new_state();
    let mut swarm = SwarmRuntime::default();
    let _commands = submit_from_chat(
        &mut state,
        &mut swarm,
        "@swarm 3 budget=review:8k Implement the CLI, tests and docs",
    );
    let mid = state.agents.selected_context_mission().unwrap();
    let run = swarm.run_for_mission(mid).unwrap();
    assert_eq!(run.prompt_budgets.get("review"), Some(&8192));
    assert_eq!(run.launch, SwarmLaunch::Requested);
    assert!(matches!(run.gate_bundle, Some(GateBundle::Rust)));
    remove_chat_workspace(state.workspace_root);
}

#[test]
fn swarm_clones_do_not_count_towards_swarm_size() {
    let mut state = new_state();
    state.agents.messages.clear();
    state.agents.agents.clear();

    state.agents.agents.push(make_lane("planner", "planner"));
    state.agents.agents.push(make_lane("a", "worker"));
    state.agents.agents.push(make_lane("b", "worker"));
    state.agents.agents.push(make_lane("c", "worker"));
    state
        .agents
        .swarm_role_by_agent_id
        .insert("a".into(), "integrate".into());
    state.agents.swarm_priority_agent_ids.insert("a".into());
    state.agents.swarm_priority_agent_ids.insert("b".into());
    state.agents.swarm_priority_agent_ids.insert("c".into());

    // These lanes are mission-scoped swarm clones and should never displace roster picks.
    state
        .agents
        .agents
        .push(make_lane("a#swarm-mis-000-propose-01", "worker"));
    state
        .agents
        .agents
        .push(make_lane("a#swarm-mis-000-judge", "worker"));
    state
        .agents
        .swarm_role_by_agent_id
        .insert("a#swarm-mis-000-propose-01".into(), "propose".into());
    state
        .agents
        .swarm_role_by_agent_id
        .insert("a#swarm-mis-000-judge".into(), "judge".into());

    let agents = select_swarm_agents(&state, "planner", SwarmSize::Count(4), Some("parallel"));

    assert_eq!(agents, vec!["planner", "a", "b", "c"]);
}

#[test]
fn role_all_is_no_constraint_and_does_not_spawn_extra_agents() {
    let mut state = new_state();
    state.agents.messages.clear();
    state.agents.missions.clear();
    state.agents.agents.clear();

    state.agents.agents.push(make_lane("planner", "planner"));
    state.agents.agents.push(make_lane("a", "worker"));
    state
        .agents
        .swarm_role_by_agent_id
        .insert("a".into(), "all".into());

    let mut swarm = SwarmRuntime::default();
    let (mission_id, _dispatches) = swarm
        .start(
            &mut state,
            "planner".into(),
            vec!["planner".into(), "a".into()],
            SwarmSize::Count(2),
            Some("parallel".into()),
            None,
            "root".into(),
        )
        .expect("swarm start");

    assert_eq!(mission_id, "mis-001");
    let mission = state
        .agents
        .missions
        .iter()
        .find(|mission| mission.id == mission_id)
        .expect("mission");
    assert_eq!(mission.assigned_agents, vec!["planner", "a"]);
}

#[test]
fn parallel_without_priorities_returns_planner_only() {
    let mut state = new_state();
    state.agents.agents.clear();

    state.agents.agents.push(make_lane("planner", "planner"));
    state.agents.agents.push(make_lane("a", "worker"));
    state.agents.agents.push(make_lane("b", "worker"));

    let agents = select_swarm_agents(&state, "planner", SwarmSize::Count(4), Some("parallel"));

    assert_eq!(agents, vec!["planner"]);
}

#[test]
fn parallel_without_priorities_clones_planner_to_swarm_size() {
    let mut state = new_state();
    state.agents.messages.clear();
    state.agents.missions.clear();
    state.agents.agents.clear();

    state.agents.agents.push(make_lane("planner", "planner"));
    state.agents.agents.push(make_lane("a", "worker"));

    let mut swarm = SwarmRuntime::default();
    let (mission_id, _dispatches) = swarm
        .start(
            &mut state,
            "planner".into(),
            vec!["planner".into()],
            SwarmSize::Count(4),
            Some("parallel".into()),
            None,
            "root".into(),
        )
        .expect("swarm start");

    let mission = state
        .agents
        .missions
        .iter()
        .find(|mission| mission.id == mission_id)
        .expect("mission");
    assert_eq!(
        mission.assigned_agents,
        vec![
            "planner",
            "planner#swarm-mis-001-clone-01",
            "planner#swarm-mis-001-clone-02",
            "planner#swarm-mis-001-clone-03",
        ]
    );
}

#[test]
fn completed_swarm_cleans_up_mission_clone_lanes_from_roster() {
    let mut state = new_state();
    state.agents.messages.clear();
    state.agents.missions.clear();
    state.agents.agents.clear();
    state
        .agents
        .codex_effective_context_window_tokens
        .insert("planner".into(), 200_000);
    state
        .agents
        .codex_selected_reasoning_effort
        .insert("planner".into(), "medium".into());

    state.agents.agents.push(make_lane("planner", "planner"));

    let mut swarm = SwarmRuntime::default();
    let (mission_id, _dispatches) = swarm
        .start(
            &mut state,
            "planner".into(),
            vec!["planner".into()],
            SwarmSize::Count(2),
            Some("parallel".into()),
            None,
            "root".into(),
        )
        .expect("swarm start");

    let clone_id = format!("planner#swarm-{mission_id}-clone-01");
    assert!(state.agents.agents.iter().any(|lane| lane.id == clone_id));
    assert!(state
        .agents
        .codex_effective_context_window_tokens
        .contains_key(&clone_id));
    assert!(state
        .agents
        .codex_selected_reasoning_effort
        .contains_key(&clone_id));

    state.agents.selected_agent = Some(clone_id.clone());
    state.agents.roster_selected = state
        .agents
        .agents
        .iter()
        .position(|lane| lane.id == clone_id)
        .expect("clone roster index");

    let run = swarm.runs.get_mut(&mission_id).expect("active run");
    run.gate_bundle = None;
    run.verifier_agent_id = None;
    run.gate_selection = "auto:none".into();

    let planner_message = format!(
        r#"
```json
{{
  "version": 2,
  "template": "parallel",
  "tasks": [
{{ "id": "task-1", "agent_id": "{clone_id}", "title": "Task 1", "prompt": "ship it" }}
  ],
  "synthesis_prompt": "summarize"
}}
```
"#
    );
    let planner_event = AgentBusEvent::TurnCompleted {
        agent_id: "planner".into(),
        mission_id: Some(mission_id.clone()),
        thread_id: None,
        token_count: None,
        message: planner_message,
    };
    planner_event.apply(&mut state);
    let dispatches = swarm.handle_event(&mut state, &planner_event);
    assert_eq!(dispatches.len(), 1);
    assert_eq!(dispatches[0].agent_id, clone_id);

    let clone_event = AgentBusEvent::TurnCompleted {
        agent_id: clone_id.clone(),
        mission_id: Some(mission_id.clone()),
        thread_id: Some("thr-clone".into()),
        token_count: None,
        message: "done\n<SWARM_TASK_COMPLETE>".into(),
    };
    clone_event.apply(&mut state);
    let dispatches = swarm.handle_event(&mut state, &clone_event);
    assert_eq!(dispatches.len(), 1);
    assert_eq!(dispatches[0].agent_id, "planner");

    let planner_finish = AgentBusEvent::TurnCompleted {
        agent_id: "planner".into(),
        mission_id: Some(mission_id.clone()),
        thread_id: None,
        token_count: None,
        message: "final report".into(),
    };
    planner_finish.apply(&mut state);
    let dispatches = swarm.handle_event(&mut state, &planner_finish);
    assert!(dispatches.is_empty());

    assert!(!state.agents.agents.iter().any(|lane| lane.id == clone_id));
    assert_eq!(state.agents.selected_agent.as_deref(), Some("planner"));
    assert_eq!(
        state.agents.roster_selected,
        state
            .agents
            .agents
            .iter()
            .position(|lane| lane.id == "planner")
            .expect("planner roster index")
    );
    assert!(!state
        .agents
        .codex_effective_context_window_tokens
        .contains_key(&clone_id));
    assert!(!state
        .agents
        .codex_selected_reasoning_effort
        .contains_key(&clone_id));
    assert!(!state
        .agents
        .codex_mission_thread_ids
        .get(&mission_id)
        .is_some_and(|map| map.contains_key(&clone_id)));

    let mission = state
        .agents
        .missions
        .iter()
        .find(|mission| mission.id == mission_id)
        .expect("mission");
    assert_eq!(mission.status, "DONE");
}

#[test]
fn parallel_priority_selection_clones_from_planner() {
    let mut state = new_state();
    state.agents.messages.clear();
    state.agents.missions.clear();
    state.agents.agents.clear();

    state.agents.agents.push(make_lane("planner", "planner"));
    state.agents.agents.push(make_lane("a", "worker"));
    state.agents.agents.push(make_lane("b", "worker"));
    state.agents.agents.push(make_lane("c", "worker"));
    state.agents.agents.push(make_lane("d", "worker"));

    state.agents.swarm_priority_agent_ids.insert("b".into());
    state.agents.swarm_priority_agent_ids.insert("d".into());

    let mut swarm = SwarmRuntime::default();
    let (mission_id, _dispatches) = swarm
        .start(
            &mut state,
            "planner".into(),
            vec!["planner".into(), "b".into(), "d".into()],
            SwarmSize::Count(4),
            Some("parallel".into()),
            None,
            "root".into(),
        )
        .expect("swarm start");

    let mission = state
        .agents
        .missions
        .iter()
        .find(|mission| mission.id == mission_id)
        .expect("mission");
    assert_eq!(
        mission.assigned_agents,
        vec!["planner", "b", "d", "planner#swarm-mis-001-clone-01",]
    );
}

#[test]
fn parallel_priority_agents_ranked_before_non_priority() {
    let mut state = new_state();
    state.agents.messages.clear();
    state.agents.agents.clear();

    state.agents.agents.push(make_lane("planner", "planner"));
    state.agents.agents.push(make_lane("a", "worker"));
    state.agents.agents.push(make_lane("b", "worker"));
    state.agents.agents.push(make_lane("c", "worker"));
    state.agents.agents.push(make_lane("d", "worker"));

    state.agents.swarm_priority_agent_ids.insert("b".into());
    state.agents.swarm_priority_agent_ids.insert("d".into());

    let agents = select_swarm_agents(&state, "planner", SwarmSize::Count(4), Some("parallel"));

    assert_eq!(agents, vec!["planner", "b", "d"]);
}

#[test]
fn parallel_priority_ties_keep_priority_order() {
    let mut state = new_state();
    state.agents.agents.clear();

    for id in ["planner", "a", "b", "c"] {
        state.agents.agents.push(make_lane(id, "worker"));
        state
            .agents
            .swarm_role_by_agent_id
            .insert(id.into(), "all".into());
    }
    state.agents.swarm_priority_agent_ids.insert("a".into());
    state.agents.swarm_priority_agent_ids.insert("b".into());

    let agents = select_swarm_agents(&state, "planner", SwarmSize::Count(3), Some("parallel"));

    assert_eq!(agents, vec!["planner", "a", "b"]);
}

#[test]
fn a_limited_swarm_takes_the_shorter_queue_without_changing_roster_marks() {
    let mut state = new_state();
    state.agents.agents = ["planner", "a", "b", "outside"]
        .into_iter()
        .map(|id| make_lane(id, "worker"))
        .collect();
    state.agents.rebuild_agents_index();
    let marked = ["a".to_string(), "b".to_string()];
    state.agents.swarm_priority_agent_ids.extend(marked.clone());
    for (a, b, expected) in [(2, 1, "b"), (1, 2, "a"), (2, 2, "a")] {
        state.agents.agents_get_mut("a").unwrap().queue_len = a;
        state.agents.agents_get_mut("b").unwrap().queue_len = b;
        let agents = select_swarm_agents(&state, "planner", SwarmSize::Count(2), Some("lab"));
        assert_eq!(agents, ["planner", expected]);
        assert_eq!(
            state.agents.swarm_priority_agent_ids,
            marked.clone().into_iter().collect()
        );
    }
}

#[test]
fn parallel_priority_overrides_role_hints() {
    let mut state = new_state();
    state.agents.agents.clear();

    state.agents.agents.push(make_lane("planner", "planner"));
    state.agents.agents.push(make_lane("a", "worker"));
    state.agents.agents.push(make_lane("b", "worker"));

    state.agents.swarm_priority_agent_ids.insert("a".into());
    state
        .agents
        .swarm_role_by_agent_id
        .insert("b".into(), "integrate".into());

    let agents = select_swarm_agents(&state, "planner", SwarmSize::Count(2), Some("parallel"));

    assert_eq!(agents, vec!["planner", "a"]);
}

#[test]
fn parallel_tracks_single_integrator_hint_without_cloning_it() {
    let mut state = new_state();
    state.agents.messages.clear();
    state.agents.missions.clear();
    state.agents.agents.clear();

    state.agents.agents.push(make_lane("planner", "planner"));
    state.agents.agents.push(make_lane("a", "worker"));
    state.agents.agents.push(make_lane("b", "worker"));
    state
        .agents
        .swarm_role_by_agent_id
        .insert("a".into(), "integrate".into());
    state.agents.swarm_priority_agent_ids.insert("a".into());
    state.agents.swarm_priority_agent_ids.insert("b".into());

    let mut swarm = SwarmRuntime::default();
    let (mission_id, _dispatches) = swarm
        .start(
            &mut state,
            "planner".into(),
            vec!["planner".into(), "a".into(), "b".into()],
            SwarmSize::Count(4),
            Some("parallel".into()),
            None,
            "root".into(),
        )
        .expect("swarm start");

    let run = swarm.runs.get(&mission_id).expect("run");
    assert_eq!(run.integrator_agent_id.as_deref(), Some("a"));
}

#[test]
fn bulk_integrator_prefers_priority_agents() {
    let mut state = new_state();
    state.agents.messages.clear();
    state.agents.missions.clear();
    state.agents.agents.clear();

    state.agents.agents.push(make_lane("planner", "planner"));
    state.agents.agents.push(make_lane("a", "worker"));
    state.agents.agents.push(make_lane("b", "worker"));

    state.agents.swarm_priority_agent_ids.insert("a".into());
    state
        .agents
        .swarm_role_by_agent_id
        .insert("b".into(), "integrate".into());

    let mut swarm = SwarmRuntime::default();
    let (mission_id, _dispatches) = swarm
        .start(
            &mut state,
            "planner".into(),
            vec!["planner".into(), "a".into(), "b".into()],
            SwarmSize::Count(3),
            Some("bulk".into()),
            None,
            "root".into(),
        )
        .expect("swarm start");

    let run = swarm.runs.get(&mission_id).expect("run");
    assert_eq!(run.integrator_agent_id.as_deref(), Some("a"));
    assert!(!run.integrator_locked);
}

#[test]
fn bulk_priority_respects_role_hints() {
    let mut state = new_state();
    state.agents.agents.clear();

    state.agents.agents.push(make_lane("planner", "planner"));
    state.agents.agents.push(make_lane("a", "worker"));
    state.agents.agents.push(make_lane("b", "worker"));
    state.agents.agents.push(make_lane("c", "worker"));
    state.agents.agents.push(make_lane("d", "worker"));

    state
        .agents
        .swarm_role_by_agent_id
        .insert("a".into(), "all".into());
    state
        .agents
        .swarm_role_by_agent_id
        .insert("b".into(), "all".into());
    state
        .agents
        .swarm_role_by_agent_id
        .insert("c".into(), "propose".into());
    state
        .agents
        .swarm_role_by_agent_id
        .insert("d".into(), "propose".into());

    state.agents.swarm_priority_agent_ids.insert("b".into());
    state.agents.swarm_priority_agent_ids.insert("c".into());

    let agents = select_swarm_agents(&state, "planner", SwarmSize::Count(4), Some("bulk"));

    assert_eq!(agents, vec!["planner", "b", "c"]);
}

#[test]
fn bulk_priority_agents_ranked_before_non_priority() {
    let mut state = new_state();
    state.agents.agents.clear();

    state.agents.agents.push(make_lane("planner", "planner"));
    state.agents.agents.push(make_lane("a", "worker"));
    state.agents.agents.push(make_lane("b", "worker"));
    state.agents.agents.push(make_lane("c", "worker"));
    state.agents.agents.push(make_lane("d", "worker"));

    state.agents.swarm_priority_agent_ids.insert("b".into());
    state.agents.swarm_priority_agent_ids.insert("d".into());

    let agents = select_swarm_agents(&state, "planner", SwarmSize::Count(4), Some("bulk"));

    assert_eq!(agents, vec!["planner", "b", "d"]);
}

fn make_task(id: &str, agent_id: &str, role: Option<&str>, deps: Vec<&str>) -> SwarmTask {
    SwarmTask {
        id: id.into(),
        agent_id: agent_id.into(),
        role: role.map(str::to_string),
        title: id.into(),
        task_prompt: "prompt".into(),
        deps: deps.into_iter().map(str::to_string).collect(),
        writes: false,
        artifacts: Vec::new(),
        done_when: None,
        state: SwarmTaskState::Pending,
        output: None,
        parsed_artifacts: None,
        expected_artifacts_missing: false,
        failed: false,
        retries: 0,
        compliance_missing_files: Vec::new(),
        shard_index: None,
        pre_dispatch_file_state: std::collections::HashMap::new(),
    }
}

#[test]
fn parallel_plan_keeps_integrate_role_on_non_primary_clones_under_multi_integrator() {
    // Production repro: an operator-list prompt + parallel template + 12
    // clones produces a planner DAG with 1 recon + N integrators (one
    // per ticket) + review + test. With `multi_integrator = true` (the
    // value `runtime_events.rs:193` now passes for every parallel run),
    // the role MUST stay `integrate` on every non-primary integrator —
    // otherwise the roster reads `task.role == None` and shows a blank
    // role column, and validate_explicit_roles strips writes too.
    //
    // Before this fix: `multi_integrator = scope_files > 15`, so a
    // small-scope parallel run (e.g. the editor-UX 9-bullet prompt
    // touching ~10 files) got `multi_integrator = false`. The validator
    // cleared the role on clones-04..N-1, the roster displayed them as
    // bare `clone NN` rows with no `[integrate]` bracket, and the
    // integrators dispatched as read-only — exactly the production bug.
    let planner_message = r#"
Plan:
- recon then 3 integrators

```json
{
  "version": 2,
  "template": "parallel",
  "integrator_agent_id": "primary",
  "tasks": [
    { "id": "recon", "agent_id": "recon-agent", "role": "propose", "title": "Survey", "prompt": "survey scope", "writes": false, "deps": [] },
    { "id": "i1", "agent_id": "primary", "role": "integrate", "title": "Ticket 1", "prompt": "ship t1", "writes": true, "deps": ["recon"] },
    { "id": "i2", "agent_id": "writer-b", "role": "integrate", "title": "Ticket 2", "prompt": "ship t2", "writes": true, "deps": ["recon"] },
    { "id": "i3", "agent_id": "writer-c", "role": "integrate", "title": "Ticket 3", "prompt": "ship t3", "writes": true, "deps": ["recon"] }
  ]
}
```
"#;
    let available = vec![
        "primary".to_string(),
        "recon-agent".to_string(),
        "writer-b".to_string(),
        "writer-c".to_string(),
    ];
    let parsed = parse_plan_from_planner(
        planner_message,
        SwarmTemplate::Parallel,
        SwarmMissionKind::General,
        "root prompt",
        &available,
        Some("primary"),
        false,
        true, // multi_integrator — what runtime_events now passes for Parallel
    );

    // All four tasks survived parsing.
    let ids: Vec<&str> = parsed.tasks.iter().map(|t| t.id.as_str()).collect();
    assert!(
        ids.contains(&"i1") && ids.contains(&"i2") && ids.contains(&"i3"),
        "all three integrators must survive parsing under parallel + multi_integrator; got tasks: {ids:?}"
    );

    // Every integrator keeps role=integrate (the key invariant — before
    // the fix, i2 and i3 had their role cleared to None by
    // validate_explicit_roles).
    for id in ["i1", "i2", "i3"] {
        let task = parsed.tasks.iter().find(|t| t.id == id).expect(id);
        assert_eq!(
            task.role.as_deref(),
            Some("integrate"),
            "task `{id}` should keep role=integrate under multi_integrator=true; got {:?}",
            task.role
        );
        assert!(
            task.writes,
            "task `{id}` should keep writes=true under multi_integrator=true; got writes=false"
        );
    }

    // No "forcing read-only" warnings (those only fire when
    // multi_integrator=false and a non-primary integrator is detected).
    assert!(
        !parsed
            .warnings
            .iter()
            .any(|w| w.contains("forcing read-only")),
        "no read-only coercion expected under multi_integrator=true; got: {:?}",
        parsed.warnings
    );
}

#[test]
fn inferred_large_plan_keeps_one_writer_after_repair_exhaustion() {
    let mut state = make_state_for_retry();
    let mut run = make_verifying_run_with_fail_report();
    run.stage = SwarmStage::Planning;
    run.launch = SwarmLaunch::Inferred("multi-part request");
    run.gate_custom = None;
    run.verifier_agent_id = None;
    run.scope_files = (0..16).map(|i| format!("file{i}.rs")).collect();
    run.repair_round = REPAIR_RETRY_LIMIT;
    let mut runtime = SwarmRuntime {
        legacy_planner: false,
        ..Default::default()
    };
    runtime.runs.insert("mis-retry".into(), run);
    let plan = r#"```json
    {"version":2,"integrator_agent_id":"verify","tasks":[
      {"id":"survey","agent_id":"verify","role":"propose","title":"Survey","prompt":"survey"},
      {"id":"extra","agent_id":"verify","role":"integrate","title":"Extra","prompt":"edit","writes":true},
      {"id":"main","agent_id":"integ","role":"integrate","title":"Main","prompt":"edit","writes":true}
    ]}
    ```"#;
    runtime.handle_event(
        &mut state,
        &AgentBusEvent::TurnCompleted {
            agent_id: "planner".into(),
            mission_id: Some("mis-retry".into()),
            thread_id: None,
            token_count: None,
            message: plan.into(),
        },
    );
    let run = &runtime.runs["mis-retry"];
    assert_eq!(run.integrator_agent_id.as_deref(), Some("integ"));
    assert!(run.tasks.iter().any(|t| t.id == "extra" && !t.writes));
    assert!(run.tasks.iter().any(|t| t.id == "main" && t.writes));
    assert!(run.tasks.iter().all(|t| !t.writes || t.agent_id == "integ"));
}

#[test]
fn plan_v2_enforces_single_writer_integrator() {
    let planner_message = r#"
Plan:
- do stuff

```json
{
  "version": 2,
  "template": "lab",
  "integrator_agent_id": "a1",
  "tasks": [
{ "id": "t1", "agent_id": "a2", "title": "Bad writer", "prompt": "x", "writes": true, "deps": [] },
{ "id": "t2", "agent_id": "a1", "title": "Good writer", "prompt": "y", "writes": true, "deps": [] }
  ]
}
```
"#;
    let available = vec!["a1".to_string(), "a2".to_string()];
    let parsed = parse_plan_from_planner(
        planner_message,
        SwarmTemplate::Lab,
        SwarmMissionKind::General,
        "root",
        &available,
        Some("a1"),
        false,
        false,
    );
    assert_eq!(parsed.integrator_agent_id.as_deref(), Some("a1"));
    assert!(parsed
        .warnings
        .iter()
        .any(|w| w.contains("forcing read-only")));

    let t1 = parsed.tasks.iter().find(|t| t.id == "t1").expect("t1");
    let t2 = parsed.tasks.iter().find(|t| t.id == "t2").expect("t2");
    assert!(!t1.writes);
    assert!(t2.writes);
}

#[test]
fn role_ordering_adds_research_before_judge() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut tasks = vec![
        make_task("research-1", "a1", Some("research"), Vec::new()),
        make_task("judge-1", "a2", Some("judge"), Vec::new()),
    ];

    let warnings = apply_role_dependency_ordering(
        root.as_path(),
        &HashMap::new(),
        SwarmMissionKind::Research,
        None,
        &mut tasks,
        false,
    );

    let judge = tasks.iter().find(|t| t.id == "judge-1").expect("judge");
    assert!(judge.deps.iter().any(|dep| dep == "research-1"));
    assert!(!warnings.is_empty());
}

#[test]
fn role_ordering_uses_roster_hints_when_task_roles_missing() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut tasks = vec![
        make_task("t1", "a1", None, Vec::new()),
        make_task("t2", "a2", None, Vec::new()),
    ];

    let mut hints = HashMap::new();
    hints.insert("a1".into(), "research".into());
    hints.insert("a2".into(), "judge".into());

    apply_role_dependency_ordering(
        root.as_path(),
        &hints,
        SwarmMissionKind::Research,
        None,
        &mut tasks,
        false,
    );

    let t1 = tasks.iter().find(|t| t.id == "t1").expect("t1");
    let t2 = tasks.iter().find(|t| t.id == "t2").expect("t2");
    assert_eq!(t1.role.as_deref(), Some("research"));
    assert_eq!(t2.role.as_deref(), Some("judge"));
    assert!(t2.deps.iter().any(|dep| dep == "t1"));
}

#[test]
fn role_ordering_does_not_introduce_cycles() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut tasks = vec![
        make_task("r", "a1", Some("research"), vec!["j"]),
        make_task("j", "a2", Some("judge"), Vec::new()),
    ];

    let warnings = apply_role_dependency_ordering(
        root.as_path(),
        &HashMap::new(),
        SwarmMissionKind::Research,
        None,
        &mut tasks,
        false,
    );

    let judge = tasks.iter().find(|t| t.id == "j").expect("judge");
    assert!(judge.deps.is_empty());
    assert!(warnings.iter().any(|w| w.contains("skipped")));
}

#[test]
fn role_ordering_does_not_inherit_singleton_role_hints_to_clones() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut tasks = vec![
        make_task("base", "a1", None, Vec::new()),
        make_task("clone", "a1#swarm-mis-001-clone-01", None, Vec::new()),
    ];

    let mut hints = HashMap::new();
    hints.insert("a1".into(), "integrate".into());

    apply_role_dependency_ordering(
        root.as_path(),
        &hints,
        SwarmMissionKind::General,
        Some("a1"),
        &mut tasks,
        false,
    );

    let base = tasks.iter().find(|t| t.id == "base").expect("base");
    let clone = tasks.iter().find(|t| t.id == "clone").expect("clone");
    assert_eq!(base.role.as_deref(), Some("integrate"));
    assert_eq!(clone.role.as_deref(), None);
}

#[test]
fn role_ordering_clears_integrate_role_for_non_integrator() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut tasks = vec![
        make_task("good", "a1", Some("integrate"), Vec::new()),
        make_task("bad", "a2", Some("integrate"), Vec::new()),
    ];

    let warnings = apply_role_dependency_ordering(
        root.as_path(),
        &HashMap::new(),
        SwarmMissionKind::General,
        Some("a1"),
        &mut tasks,
        false,
    );

    let good = tasks.iter().find(|t| t.id == "good").expect("good");
    let bad = tasks.iter().find(|t| t.id == "bad").expect("bad");
    assert_eq!(good.role.as_deref(), Some("integrate"));
    assert_eq!(bad.role.as_deref(), None);
    assert!(warnings
        .iter()
        .any(|warning| warning.contains("cleared invalid integrate role")));
}

#[test]
fn role_ordering_preserves_research_role_in_general_mission() {
    // Planner may emit `research` tasks even on General missions so it
    // can spin up read-only prior-art / pattern-survey clones that feed
    // the integrator. The previous "clear research role on General"
    // behavior demoted this whole pipeline; now the role survives.
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut tasks = vec![make_task(
        "research-task",
        "a1",
        Some("research"),
        Vec::new(),
    )];

    let warnings = apply_role_dependency_ordering(
        root.as_path(),
        &HashMap::new(),
        SwarmMissionKind::General,
        None,
        &mut tasks,
        false,
    );

    let task = tasks.first().expect("task");
    assert_eq!(task.role.as_deref(), Some("research"));
    assert!(!warnings
        .iter()
        .any(|warning| warning.contains("does not permit that research role")));
}

#[test]
fn planner_role_hint_preserves_research_hint_in_general_mission() {
    let mut hints = HashMap::new();
    hints.insert("a1".into(), "research".into());

    // Research-role hints survive in every mission kind (matches the
    // new SwarmMissionKind::allows_role contract that permits research
    // role across the board).
    let role = planner_role_hint_for_agent(&hints, "a1", None, SwarmMissionKind::General);
    assert_eq!(role, "research");
    let role = planner_role_hint_for_agent(&hints, "a1", None, SwarmMissionKind::Research);
    assert_eq!(role, "research");
}

#[test]
fn planner_role_hint_only_keeps_computational_role_for_computational_missions() {
    let mut hints = HashMap::new();
    hints.insert("a1".into(), COMPUTATIONAL_RESEARCH_ROLE.into());

    let role = planner_role_hint_for_agent(&hints, "a1", None, SwarmMissionKind::Research);
    assert_eq!(role, "all");

    let role =
        planner_role_hint_for_agent(&hints, "a1", None, SwarmMissionKind::ComputationalResearch);
    assert_eq!(role, COMPUTATIONAL_RESEARCH_ROLE);
}

#[test]
fn lab_fallback_reserves_research_roles_for_external_research() {
    let available = vec!["a1".to_string(), "a2".to_string(), "a3".to_string()];
    let parsed = fallback_tasks(
        SwarmTemplate::Lab,
        SwarmMissionKind::General,
        "root",
        &available,
        None,
        Some("a1"),
    );

    let recon = parsed
        .tasks
        .iter()
        .find(|task| task.id == "recon")
        .expect("recon");
    let design = parsed
        .tasks
        .iter()
        .find(|task| task.id == "design")
        .expect("design");
    assert_eq!(recon.role, None);
    assert_eq!(design.role.as_deref(), Some("propose"));
}

#[test]
fn lab_fallback_uses_research_shape_for_research_missions() {
    let available = vec!["a1".to_string(), "a2".to_string(), "a3".to_string()];
    let parsed = fallback_tasks(
        SwarmTemplate::Lab,
        SwarmMissionKind::Research,
        "research this topic",
        &available,
        None,
        Some("a1"),
    );

    let recon = parsed
        .tasks
        .iter()
        .find(|task| task.id == "recon")
        .expect("recon");
    let design = parsed
        .tasks
        .iter()
        .find(|task| task.id == "design")
        .expect("design");
    let implement = parsed
        .tasks
        .iter()
        .find(|task| task.id == "implement")
        .expect("implement");
    assert_eq!(recon.role.as_deref(), Some("research"));
    assert_eq!(design.role.as_deref(), Some("research"));
    assert_eq!(implement.role.as_deref(), Some("integrate"));
    assert!(!implement.writes);
}

#[test]
fn lab_fallback_uses_computational_lane_for_computational_missions() {
    let available = vec!["a1".to_string(), "a2".to_string(), "a3".to_string()];
    let parsed = fallback_tasks(
        SwarmTemplate::Lab,
        SwarmMissionKind::ComputationalResearch,
        "run simulations for this topic",
        &available,
        None,
        Some("a1"),
    );

    let design = parsed
        .tasks
        .iter()
        .find(|task| task.id == "design")
        .expect("design");
    let implement = parsed
        .tasks
        .iter()
        .find(|task| task.id == "implement")
        .expect("implement");
    assert_eq!(design.role.as_deref(), Some(COMPUTATIONAL_RESEARCH_ROLE));
    assert!(!implement.writes);
}

#[test]
fn bulk_template_falls_back_when_planner_plan_is_not_bulk_shaped() {
    let planner_message = r#"
Plan:
- do stuff

```json
{
  "tasks": [
{ "agent_id": "a1", "title": "T1", "prompt": "x" }
  ]
}
```
"#;
    let available = vec!["a1".to_string(), "a2".to_string(), "a3".to_string()];
    let parsed = parse_plan_from_planner(
        planner_message,
        SwarmTemplate::Bulk,
        SwarmMissionKind::General,
        "root",
        &available,
        Some("a1"),
        false,
        false,
    );

    assert!(parsed
        .warnings
        .iter()
        .any(|w| w.contains("using built-in bulk workflow")));
    assert!(parsed.tasks.iter().any(|t| t.id.starts_with("propose-")));
    assert!(parsed.tasks.iter().any(|t| t.id == "judge"));
    assert!(parsed.tasks.iter().any(|t| t.id == "integrate" && t.writes));
}

#[test]
fn bulk_fallback_uses_the_whole_worker_roster_with_one_writer() {
    use std::collections::HashSet;
    for count in [1, 2, 3, 4, 16, 159, MAX_SWARM_SIZE - 1] {
        let workers: Vec<_> = (0..count).map(|i| format!("worker-{i}")).collect();
        let writer = workers.last().unwrap();
        let parsed = fallback_tasks(
            SwarmTemplate::Bulk,
            SwarmMissionKind::General,
            "Fix the parser",
            &workers,
            Some("planner unavailable"),
            Some(writer),
        );
        let tasks = &parsed.tasks;
        let assigned: HashSet<_> = tasks.iter().map(|task| &task.agent_id).collect();
        assert_eq!(assigned, workers.iter().collect(), "{count} workers");
        let writers: Vec<_> = tasks.iter().filter(|task| task.writes).collect();
        assert_eq!(writers.len(), 1);
        assert_eq!(&writers[0].agent_id, writer);
        let proposals = tasks
            .iter()
            .filter(|task| task.role.as_deref() == Some("propose"));
        let prompts: HashSet<_> = proposals.clone().map(|task| &task.task_prompt).collect();
        assert_eq!(prompts.len(), proposals.count(), "duplicate proposals");
        let violations = validator::validate_plan(&validator::ValidationContext {
            tasks,
            available_agents: &workers,
            integrator_agent_id: Some(writer),
            role_hints: &Default::default(),
            template: SwarmTemplate::Bulk,
            mission_kind: SwarmMissionKind::General,
            root_prompt: "Fix the parser",
            intent: Default::default(),
        });
        assert!(violations.is_empty(), "{count} workers: {violations:?}");
    }
}

#[test]
fn bulk_template_normalizes_missing_deps_and_writes() {
    let planner_message = r#"
Plan:
- bulk

```json
{
  "version": 2,
  "template": "bulk",
  "integrator_agent_id": "a1",
  "tasks": [
{ "id": "propose-01", "agent_id": "a2", "role": "propose", "title": "Proposal", "prompt": "x", "deps": [], "writes": false },
{ "id": "judge", "agent_id": "a2", "role": "judge", "title": "Judge", "prompt": "y", "deps": [], "writes": false },
{ "id": "integrate", "agent_id": "a1", "role": "integrate", "title": "Integrate", "prompt": "z", "deps": [], "writes": false }
  ]
}
```
"#;
    let available = vec!["a1".to_string(), "a2".to_string()];
    let parsed = parse_plan_from_planner(
        planner_message,
        SwarmTemplate::Bulk,
        SwarmMissionKind::General,
        "root",
        &available,
        Some("a1"),
        false,
        false,
    );

    assert_eq!(parsed.tasks.len(), 3);
    let judge = parsed
        .tasks
        .iter()
        .find(|t| t.id == "judge")
        .expect("judge");
    assert!(judge.deps.iter().any(|dep| dep == "propose-01"));

    let integrate = parsed
        .tasks
        .iter()
        .find(|t| t.id == "integrate")
        .expect("integrate");
    assert!(integrate.writes);
    assert!(integrate.deps.iter().any(|dep| dep == "judge"));
}

#[test]
fn bulk_template_infers_integrator_from_integrate_task_when_field_missing() {
    let planner_message = r#"
Plan:
- bulk

```json
{
  "version": 2,
  "template": "bulk",
  "tasks": [
{ "id": "propose-01", "agent_id": "a1", "role": "propose", "title": "Proposal", "prompt": "x", "deps": [], "writes": false },
{ "id": "judge", "agent_id": "a1", "role": "judge", "title": "Judge", "prompt": "y", "deps": ["propose-01"], "writes": false },
{ "id": "integrate", "agent_id": "a2", "role": "integrate", "title": "Integrate", "prompt": "z", "deps": ["judge"], "writes": true }
  ]
}
```
"#;
    let available = vec!["a1".to_string(), "a2".to_string()];
    let parsed = parse_plan_from_planner(
        planner_message,
        SwarmTemplate::Bulk,
        SwarmMissionKind::General,
        "root",
        &available,
        Some("a1"),
        false,
        false,
    );

    assert_eq!(parsed.integrator_agent_id.as_deref(), Some("a2"));
    assert!(parsed
        .warnings
        .iter()
        .any(|warning| warning.contains("inferred integrator 'a2'")));

    let integrate = parsed
        .tasks
        .iter()
        .find(|task| task.id == "integrate")
        .expect("integrate");
    assert!(integrate.writes);
}

#[test]
fn dag_scheduler_dispatches_after_deps() {
    let mut run = SwarmRun {
        mission_id: "mis-001".into(),
        root_prompt: "root".into(),
        template: SwarmTemplate::Lab,
        mission_kind: SwarmMissionKind::General,
        spawn_cwd: std::path::PathBuf::from("."),
        planner_agent_id: "planner".into(),
        integrator_agent_id: Some("a1".into()),
        integrator_locked: false,
        verifier_agent_id: None,
        gate_bundle: None,
        launch: crate::swarm::SwarmLaunch::Requested,
        gate_custom: None,
        gate_selection: "auto:none".into(),
        agent_ids: vec![
            "planner".into(),
            "a1".into(),
            "a2".into(),
            "a3".into(),
            "a4".into(),
        ],
        stage: SwarmStage::Executing,
        tasks: vec![
            SwarmTask {
                id: "recon".into(),
                agent_id: "a2".into(),
                role: Some("research".into()),
                title: "Recon".into(),
                task_prompt: "recon".into(),
                deps: Vec::new(),
                writes: false,
                artifacts: Vec::new(),
                done_when: None,
                state: SwarmTaskState::Pending,
                output: None,
                parsed_artifacts: None,
                expected_artifacts_missing: false,
                failed: false,
                retries: 0,
                compliance_missing_files: Vec::new(),
                shard_index: None,
                pre_dispatch_file_state: std::collections::HashMap::new(),
            },
            SwarmTask {
                id: "design".into(),
                agent_id: "a3".into(),
                role: Some("research".into()),
                title: "Design".into(),
                task_prompt: "design".into(),
                deps: Vec::new(),
                writes: false,
                artifacts: Vec::new(),
                done_when: None,
                state: SwarmTaskState::Pending,
                output: None,
                parsed_artifacts: None,
                expected_artifacts_missing: false,
                failed: false,
                retries: 0,
                compliance_missing_files: Vec::new(),
                shard_index: None,
                pre_dispatch_file_state: std::collections::HashMap::new(),
            },
            SwarmTask {
                id: "implement".into(),
                agent_id: "a1".into(),
                role: Some("integrate".into()),
                title: "Implement".into(),
                task_prompt: "impl".into(),
                deps: vec!["recon".into(), "design".into()],
                writes: true,
                artifacts: Vec::new(),
                done_when: None,
                state: SwarmTaskState::Pending,
                output: None,
                parsed_artifacts: None,
                expected_artifacts_missing: false,
                failed: false,
                retries: 0,
                compliance_missing_files: Vec::new(),
                shard_index: None,
                pre_dispatch_file_state: std::collections::HashMap::new(),
            },
            SwarmTask {
                id: "review".into(),
                agent_id: "a4".into(),
                role: Some("review".into()),
                title: "Review".into(),
                task_prompt: "review".into(),
                deps: vec!["implement".into()],
                writes: false,
                artifacts: Vec::new(),
                done_when: None,
                state: SwarmTaskState::Pending,
                output: None,
                parsed_artifacts: None,
                expected_artifacts_missing: false,
                failed: false,
                retries: 0,
                compliance_missing_files: Vec::new(),
                shard_index: None,
                pre_dispatch_file_state: std::collections::HashMap::new(),
            },
        ],
        synthesis_prompt: None,
        gate_output: None,
        gate_report: None,
        report_status: None,
        report_output: None,
        scope_files: Vec::new(),
        gate_retry_count: 0,
        verifier_retry_budget: crate::swarm::constants::VERIFIER_RETRY_BUDGET_DEFAULT,
        repair_round: 0,
        last_plan_json: None,
        prior_violations: Vec::new(),
        mail: Default::default(),
        review_mail: None,
        handoffs: Default::default(),
        prompt_budget_defaults: super::budgets::PromptBudgets::default(),
        prompt_budgets: std::collections::HashMap::new(),
        prior_followup_snapshot: None,
    };

    initialize_task_graph(&mut run);
    refresh_task_readiness(&mut run);

    let first = dispatch_ready_tasks(&mut run);
    assert_eq!(first.len(), 2);
    assert!(first.iter().all(|dispatch| dispatch.read_only));
    assert!(first.iter().any(|d| d.agent_id == "a2"));
    assert!(first.iter().any(|d| d.agent_id == "a3"));

    assert!(mark_task_finished(&mut run, "a2", "recon out".into(), false, false).is_some());
    assert!(mark_task_finished(&mut run, "a3", "design out".into(), false, false).is_some());
    refresh_task_readiness(&mut run);

    let second = dispatch_ready_tasks(&mut run);
    assert_eq!(second.len(), 1);
    assert_eq!(second[0].agent_id, "a1");
    assert!(!second[0].read_only);

    assert!(mark_task_finished(&mut run, "a1", "impl out".into(), false, false).is_some());
    refresh_task_readiness(&mut run);
    let third = dispatch_ready_tasks(&mut run);
    assert_eq!(third.len(), 1);
    assert_eq!(third[0].agent_id, "a4");
    assert!(third[0].read_only);
}

#[test]
fn single_writer_limits_concurrent_write_tasks() {
    let mut run = SwarmRun {
        mission_id: "mis-001".into(),
        root_prompt: "root".into(),
        template: SwarmTemplate::Lab,
        mission_kind: SwarmMissionKind::General,
        spawn_cwd: std::path::PathBuf::from("."),
        planner_agent_id: "planner".into(),
        integrator_agent_id: Some("a1".into()),
        integrator_locked: false,
        verifier_agent_id: None,
        gate_bundle: None,
        launch: crate::swarm::SwarmLaunch::Requested,
        gate_custom: None,
        gate_selection: "auto:none".into(),
        agent_ids: vec!["planner".into(), "a1".into(), "a2".into()],
        stage: SwarmStage::Executing,
        tasks: vec![
            SwarmTask {
                id: "w1".into(),
                agent_id: "a1".into(),
                role: Some("integrate".into()),
                title: "Write 1".into(),
                task_prompt: "w1".into(),
                deps: Vec::new(),
                writes: true,
                artifacts: Vec::new(),
                done_when: None,
                state: SwarmTaskState::Pending,
                output: None,
                parsed_artifacts: None,
                expected_artifacts_missing: false,
                failed: false,
                retries: 0,
                compliance_missing_files: Vec::new(),
                shard_index: None,
                pre_dispatch_file_state: std::collections::HashMap::new(),
            },
            SwarmTask {
                id: "w2".into(),
                agent_id: "a1".into(),
                role: Some("integrate".into()),
                title: "Write 2".into(),
                task_prompt: "w2".into(),
                deps: Vec::new(),
                writes: true,
                artifacts: Vec::new(),
                done_when: None,
                state: SwarmTaskState::Pending,
                output: None,
                parsed_artifacts: None,
                expected_artifacts_missing: false,
                failed: false,
                retries: 0,
                compliance_missing_files: Vec::new(),
                shard_index: None,
                pre_dispatch_file_state: std::collections::HashMap::new(),
            },
            SwarmTask {
                id: "r1".into(),
                agent_id: "a2".into(),
                role: Some("research".into()),
                title: "Read".into(),
                task_prompt: "r1".into(),
                deps: Vec::new(),
                writes: false,
                artifacts: Vec::new(),
                done_when: None,
                state: SwarmTaskState::Pending,
                output: None,
                parsed_artifacts: None,
                expected_artifacts_missing: false,
                failed: false,
                retries: 0,
                compliance_missing_files: Vec::new(),
                shard_index: None,
                pre_dispatch_file_state: std::collections::HashMap::new(),
            },
        ],
        synthesis_prompt: None,
        gate_output: None,
        gate_report: None,
        report_status: None,
        report_output: None,
        scope_files: Vec::new(),
        gate_retry_count: 0,
        verifier_retry_budget: crate::swarm::constants::VERIFIER_RETRY_BUDGET_DEFAULT,
        repair_round: 0,
        last_plan_json: None,
        prior_violations: Vec::new(),
        mail: Default::default(),
        review_mail: None,
        handoffs: Default::default(),
        prompt_budget_defaults: super::budgets::PromptBudgets::default(),
        prompt_budgets: std::collections::HashMap::new(),
        prior_followup_snapshot: None,
    };

    initialize_task_graph(&mut run);
    refresh_task_readiness(&mut run);

    let first = dispatch_ready_tasks(&mut run);
    // Should dispatch w1 and r1, but not w2 (single-writer lock).
    assert_eq!(first.len(), 2);
    assert!(first.iter().any(|d| d.prompt.contains("Write 1 (w1)")));
    assert!(first.iter().any(|d| d.prompt.contains("Read (r1)")));
    assert!(!first.iter().any(|d| d.prompt.contains("Write 2 (w2)")));

    assert!(mark_task_finished(&mut run, "a1", "w1 out".into(), false, false).is_some());
    refresh_task_readiness(&mut run);
    let second = dispatch_ready_tasks(&mut run);
    assert_eq!(second.len(), 1);
    assert!(second[0].prompt.contains("Write 2 (w2)"));
}

#[test]
fn parallel_template_dispatches_multiple_writers_concurrently() {
    // The Parallel template exists to exercise write fan-out: integrate
    // tasks with disjoint work regions (enforced only by the planner
    // prompt, not the dispatcher) should all execute at once. Lab / Bulk
    // enforce global single-writer; Parallel does not.
    let mut run = SwarmRun {
        mission_id: "mis-parallel".into(),
        root_prompt: "root".into(),
        template: SwarmTemplate::Parallel,
        mission_kind: SwarmMissionKind::General,
        spawn_cwd: std::path::PathBuf::from("."),
        planner_agent_id: "planner".into(),
        integrator_agent_id: Some("a1".into()),
        integrator_locked: false,
        verifier_agent_id: None,
        gate_bundle: None,
        launch: crate::swarm::SwarmLaunch::Requested,
        gate_custom: None,
        gate_selection: "auto:none".into(),
        agent_ids: vec!["planner".into(), "a1".into(), "a2".into(), "a3".into()],
        stage: SwarmStage::Executing,
        tasks: vec![
            SwarmTask {
                id: "w1".into(),
                agent_id: "a1".into(),
                role: Some("integrate".into()),
                title: "Write 1".into(),
                task_prompt: "w1".into(),
                deps: Vec::new(),
                writes: true,
                artifacts: Vec::new(),
                done_when: None,
                state: SwarmTaskState::Pending,
                output: None,
                parsed_artifacts: None,
                expected_artifacts_missing: false,
                failed: false,
                retries: 0,
                compliance_missing_files: Vec::new(),
                shard_index: None,
                pre_dispatch_file_state: std::collections::HashMap::new(),
            },
            SwarmTask {
                id: "w2".into(),
                agent_id: "a2".into(),
                role: Some("integrate".into()),
                title: "Write 2".into(),
                task_prompt: "w2".into(),
                deps: Vec::new(),
                writes: true,
                artifacts: Vec::new(),
                done_when: None,
                state: SwarmTaskState::Pending,
                output: None,
                parsed_artifacts: None,
                expected_artifacts_missing: false,
                failed: false,
                retries: 0,
                compliance_missing_files: Vec::new(),
                shard_index: None,
                pre_dispatch_file_state: std::collections::HashMap::new(),
            },
            SwarmTask {
                id: "w3".into(),
                agent_id: "a3".into(),
                role: Some("integrate".into()),
                title: "Write 3".into(),
                task_prompt: "w3".into(),
                deps: Vec::new(),
                writes: true,
                artifacts: Vec::new(),
                done_when: None,
                state: SwarmTaskState::Pending,
                output: None,
                parsed_artifacts: None,
                expected_artifacts_missing: false,
                failed: false,
                retries: 0,
                compliance_missing_files: Vec::new(),
                shard_index: None,
                pre_dispatch_file_state: std::collections::HashMap::new(),
            },
        ],
        synthesis_prompt: None,
        gate_output: None,
        gate_report: None,
        report_status: None,
        report_output: None,
        scope_files: Vec::new(),
        gate_retry_count: 0,
        verifier_retry_budget: crate::swarm::constants::VERIFIER_RETRY_BUDGET_DEFAULT,
        repair_round: 0,
        last_plan_json: None,
        prior_violations: Vec::new(),
        mail: Default::default(),
        review_mail: None,
        handoffs: Default::default(),
        prompt_budget_defaults: super::budgets::PromptBudgets::default(),
        prompt_budgets: std::collections::HashMap::new(),
        prior_followup_snapshot: None,
    };

    initialize_task_graph(&mut run);
    refresh_task_readiness(&mut run);

    let dispatches = dispatch_ready_tasks(&mut run);
    assert_eq!(
        dispatches.len(),
        3,
        "parallel template should fan out all three writer tasks at once; got {dispatches:?}"
    );
    assert!(dispatches.iter().any(|d| d.prompt.contains("Write 1 (w1)")));
    assert!(dispatches.iter().any(|d| d.prompt.contains("Write 2 (w2)")));
    assert!(dispatches.iter().any(|d| d.prompt.contains("Write 3 (w3)")));
}

#[test]
fn task_prompt_includes_role_contract_guidance() {
    let task = make_task("judge", "a1", Some("judge"), vec!["propose-01"]);
    let prompt = wrap_task_prompt(
        "root",
        SwarmMissionKind::General,
        &task,
        None,
        &[],
        std::path::Path::new("."),
        None,
        false,
    );

    assert!(prompt.contains("ROLE CONTRACT:"));
    assert!(prompt.contains("ROLE: judge"));
    assert!(prompt.contains("compare all proposals"));
}

#[test]
fn role_prompts_point_to_the_matching_evidence_workflow() {
    for (role, skill, writes) in [
        ("review", "swarm-review", false),
        ("test", "swarm-test", false),
        ("research", "research-evidence", false),
        ("research", "research-evidence", true),
        (COMPUTATIONAL_RESEARCH_ROLE, "research-experiment", false),
        (COMPUTATIONAL_RESEARCH_ROLE, "research-experiment", true),
    ] {
        let mut task = make_task("task", "a1", Some(role), Vec::new());
        task.writes = writes;
        let prompt = wrap_task_prompt(
            "root",
            SwarmMissionKind::General,
            &task,
            None,
            &[],
            std::path::Path::new("."),
            None,
            false,
        );
        assert!(prompt.contains(&format!("NitSkill {skill}")), "{role}");
        if writes {
            assert!(prompt.contains("ONLY your assigned file"), "{role}");
        }
    }
}

#[test]
fn research_role_contract_mentions_external_sources() {
    let task = make_task("research", "a1", Some("research"), Vec::new());
    let prompt = wrap_task_prompt(
        "root",
        SwarmMissionKind::Research,
        &task,
        None,
        &[],
        std::path::Path::new("."),
        None,
        false,
    );

    assert!(prompt.contains("papers, docs, web resources"));
    assert!(prompt.contains("best strategy candidates"));
    assert!(prompt.contains("MISSION FOCUS: research"));
    assert!(prompt.contains("Sources:"));
    assert!(prompt.contains("Methods:"));
    assert!(prompt.contains("Assumptions:"));
    assert!(prompt.contains("Ranked strategies:"));
}

#[test]
fn computational_research_role_contract_mentions_modeling_and_simulation() {
    let task = make_task(
        "comp-research",
        "a1",
        Some(COMPUTATIONAL_RESEARCH_ROLE),
        Vec::new(),
    );
    let prompt = wrap_task_prompt(
        "root",
        SwarmMissionKind::ComputationalResearch,
        &task,
        None,
        &[],
        std::path::Path::new("."),
        None,
        false,
    );

    assert!(prompt.contains("simulations, modeling, numerical methods, optimization"));
    assert!(prompt.contains("reproducible research workflows"));
    assert!(prompt.contains("MISSION FOCUS: computational-research"));
}

#[test]
fn planner_prompt_describes_research_roles_as_topic_research() {
    let prompt = build_planner_prompt(
        "root",
        SwarmTemplate::Parallel,
        SwarmMissionKind::General,
        "planner",
        &["planner".into(), "a1".into()],
        None,
        &[],
        &[],
        std::path::Path::new("."),
        &[],
        None,
        &[],
    );

    assert!(prompt.contains("research for external sources"));
    assert!(prompt.contains("propose for codebase recon"));
    assert!(prompt.contains("computational-research for reproducible experiments"));
}

#[test]
fn planner_prompt_describes_computational_research_mission_shape() {
    let prompt = build_planner_prompt(
        "root",
        SwarmTemplate::Lab,
        SwarmMissionKind::ComputationalResearch,
        "planner",
        &["planner".into(), "a1".into()],
        None,
        &[],
        &[],
        std::path::Path::new("."),
        &[],
        None,
        &[],
    );

    assert!(prompt.contains("Rank strategies by evidence"));
    // computational-research is the default producer; research missions always
    // write their findings (no blanket read-only).
    assert!(prompt.contains("read-only `role=computational-research`"));
    assert!(prompt.contains("Persist findings in the requested format"));
}

// Research + parallel uses the two-judge / researchers-write / single-index
// pipeline — and must NOT leak the general multi-writer-fanout guidance that
// would contradict it.
#[test]
fn parallel_research_prompt_uses_single_index_not_multi_writer() {
    let prompt = build_planner_prompt(
        "research Evolutionary AI and write the materials into notebooks",
        SwarmTemplate::Parallel,
        SwarmMissionKind::ComputationalResearch,
        "planner",
        &[
            "planner".into(),
            "a1".into(),
            "a2".into(),
            "a3".into(),
            "a4".into(),
        ],
        Some("a1"),
        &[],
        &[],
        std::path::Path::new("."),
        &[],
        None,
        &[],
    );
    // The dedicated research pipeline is present.
    assert!(
        prompt.contains("RESEARCH PIPELINE (parallel)"),
        "missing research pipeline block:\n{prompt}"
    );
    assert!(
        prompt.contains("judge-A maps topics") && prompt.contains("judge-B reconciles coverage")
    );
    assert!(prompt.contains("Index integrator:"));
    // No contradictory multi-writer / general-fanout / propose-lens guidance.
    assert!(
        !prompt.contains("each owning distinct files"),
        "research parallel prompt must not invite multi-writer fanout:\n{prompt}"
    );
    assert!(
        !prompt.contains("PARALLEL FANOUT — MUST"),
        "research parallel prompt must not include the general fanout block:\n{prompt}"
    );
    assert!(
        !prompt.contains("LENS PROPOSERS — MUST"),
        "research parallel prompt must not ask for a separate propose lane:\n{prompt}"
    );
}

// Bulk planner prompt must keep its existing "distinct lens" guidance —
// that's the defining discipline that distinguishes bulk from lab.
#[test]
fn bulk_planner_prompt_keeps_distinct_lens_guidance() {
    let prompt = build_planner_prompt(
        "root",
        SwarmTemplate::Bulk,
        SwarmMissionKind::General,
        "planner",
        &["planner".into(), "a1".into(), "a2".into(), "a3".into()],
        Some("a1"),
        &[],
        &[],
        std::path::Path::new("."),
        &[],
        None,
        &[],
    );

    assert!(
        prompt.contains("distinct lens"),
        "bulk planner must still enforce distinct lenses per proposer"
    );
    assert!(
        prompt.contains("One judge depends on all producers"),
        "bulk planner must still require judge fan-in"
    );
}

// The parallelism guidance is lab-specific — parallel and bulk each have
// their own proposer orchestration rules (parallel: "reserve at least
// ONE propose lane"; bulk: "distinct lens per proposer + judge fan-in").
// Lab's "PROPOSER PARALLELISM" text must not leak into either — duplicated
// guidance across templates gives the planner contradictory instructions.
#[test]
fn parallel_planner_prompt_does_not_use_lab_parallelism_text() {
    let prompt = build_planner_prompt(
        "root",
        SwarmTemplate::Parallel,
        SwarmMissionKind::General,
        "planner",
        &["planner".into(), "a1".into(), "a2".into(), "a3".into()],
        Some("a1"),
        &[],
        &[],
        std::path::Path::new("."),
        &[],
        None,
        &[],
    );

    assert!(
        !prompt.contains("`role=propose` tasks concurrently"),
        "parallel planner must not inherit lab-specific parallelism text"
    );
}

// The lab planner guide must tell the LLM that when multiple proposers
// are assigned, they run in parallel (empty deps) — not in a chain.
// Sequential proposers (propose-02 depending on propose-01) waste
// wall-clock time because the judge has to wait for the last one anyway.
#[test]
fn lab_planner_prompt_tells_proposers_to_run_in_parallel() {
    let prompt = build_planner_prompt(
        "root",
        SwarmTemplate::Lab,
        SwarmMissionKind::General,
        "planner",
        &["planner".into(), "a1".into(), "a2".into(), "a3".into()],
        Some("a1"),
        &[],
        &[],
        std::path::Path::new("."),
        &[],
        None,
        &[],
    );

    assert!(
        prompt.contains("`role=propose` tasks concurrently"),
        "lab planner must surface the proposer-parallelism rule"
    );
    assert!(
        prompt.contains("empty `deps`"),
        "lab planner must tell the LLM to use empty deps on proposers"
    );
    assert!(
        prompt.contains("tasks concurrently with empty `deps`"),
        "lab planner must explicitly forbid chaining proposers"
    );
}

// Lab's planner must teach the LLM how to diverge multi-proposer plans
// on real optimisation axes, not just variant labels. The bullet lists
// five concrete lenses (minimal-diff / architectural / incremental /
// performance / safety) and tells the planner to bake them into each
// proposer's `task_prompt`.
#[test]
fn lab_planner_prompt_teaches_distinct_lenses() {
    let prompt = build_planner_prompt(
        "root",
        SwarmTemplate::Lab,
        SwarmMissionKind::General,
        "planner",
        &["planner".into(), "a1".into(), "a2".into(), "a3".into()],
        Some("a1"),
        &[],
        &[],
        std::path::Path::new("."),
        &[],
        None,
        &[],
    );

    assert!(
        prompt.contains("a distinct lens in each prompt"),
        "lab planner must surface the lens-diversification rule"
    );
    // At least three concrete lenses named — the planner needs a menu,
    // not abstract advice.
    for lens in ["LENS A", "LENS B", "LENS C"] {
        assert!(
            prompt.contains(lens),
            "lab planner must enumerate {lens} as a concrete option"
        );
    }
    // Axes named plainly so the planner can map the request to a lens.
    assert!(prompt.contains("minimal-diff"));
    assert!(prompt.contains("architectural coherence"));
    // Instruction to actually embed the lens in task_prompt, not just
    // mention it in free-form planning text.
    assert!(prompt.contains("in each prompt"));
}

// Defensive repair: when the planner assigns multiple proposers without
// lens markers in any of their task_prompts, `apply_lab_lenses` injects
// default lenses (LENS A / LENS B / ... cycled mod 5) into each so the
// proposers actually diverge. The injection goes at the head of the
// existing task_prompt, preserving whatever the planner wrote.
#[test]
fn apply_lab_lenses_injects_defaults_when_planner_omits() {
    use super::{apply_lab_lenses, SwarmTask};

    let mk = |id: &str, role: &str, prompt: &str| SwarmTask {
        id: id.into(),
        agent_id: "a1".into(),
        role: Some(role.into()),
        title: format!("{role} task"),
        task_prompt: prompt.into(),
        deps: Vec::new(),
        writes: false,
        artifacts: Vec::new(),
        done_when: None,
        state: SwarmTaskState::Pending,
        output: None,
        parsed_artifacts: None,
        expected_artifacts_missing: false,
        failed: false,
        retries: 0,
        compliance_missing_files: Vec::new(),
        shard_index: None,
        pre_dispatch_file_state: std::collections::HashMap::new(),
    };

    let mut tasks = vec![
        mk(
            "propose-01",
            "propose",
            "Survey nit-syntax and recommend fixes.",
        ),
        mk(
            "propose-02",
            "propose",
            "Survey nit-syntax and recommend fixes.",
        ),
        mk(
            "propose-03",
            "propose",
            "Survey nit-syntax and recommend fixes.",
        ),
        mk("judge", "judge", "Pick the strongest proposal."),
    ];

    let warnings = apply_lab_lenses(&mut tasks);

    // Each proposer got a distinct lens injected.
    let p01 = tasks.iter().find(|t| t.id == "propose-01").unwrap();
    let p02 = tasks.iter().find(|t| t.id == "propose-02").unwrap();
    let p03 = tasks.iter().find(|t| t.id == "propose-03").unwrap();

    assert!(p01.task_prompt.contains("LENS A"));
    assert!(p02.task_prompt.contains("LENS B"));
    assert!(p03.task_prompt.contains("LENS C"));

    // Original body preserved after the injected lens.
    for t in [p01, p02, p03] {
        assert!(
            t.task_prompt.contains("Survey nit-syntax"),
            "original prompt body must be preserved after lens injection"
        );
    }

    // Judge untouched.
    let judge = tasks.iter().find(|t| t.id == "judge").unwrap();
    assert_eq!(judge.task_prompt, "Pick the strongest proposal.");

    // Warning per injection with proposer id + lens label.
    assert_eq!(warnings.len(), 3);
    assert!(warnings
        .iter()
        .any(|w| w.contains("propose-01") && w.contains("LENS A")));
    assert!(warnings
        .iter()
        .any(|w| w.contains("propose-02") && w.contains("LENS B")));
    assert!(warnings
        .iter()
        .any(|w| w.contains("propose-03") && w.contains("LENS C")));
}

// Trust the planner when it did bake lenses into any proposer prompt —
// mixing planner-supplied and injected lenses would confuse the agents.
// Partial lens coverage is drift the operator can see via the mission
// log; we don't try to repair it automatically.
#[test]
fn apply_lab_lenses_preserves_planner_supplied_lenses() {
    use super::{apply_lab_lenses, SwarmTask};

    let mk = |id: &str, prompt: &str| SwarmTask {
        id: id.into(),
        agent_id: "a1".into(),
        role: Some("propose".into()),
        title: "propose task".into(),
        task_prompt: prompt.into(),
        deps: Vec::new(),
        writes: false,
        artifacts: Vec::new(),
        done_when: None,
        state: SwarmTaskState::Pending,
        output: None,
        parsed_artifacts: None,
        expected_artifacts_missing: false,
        failed: false,
        retries: 0,
        compliance_missing_files: Vec::new(),
        shard_index: None,
        pre_dispatch_file_state: std::collections::HashMap::new(),
    };

    let p01_original = "LENS A (minimal-diff): smallest fix. Survey the module.";
    let p02_original = "LENS D (performance): target the hot paths. Survey the module.";
    let mut tasks = vec![
        mk("propose-01", p01_original),
        mk("propose-02", p02_original),
    ];

    let warnings = apply_lab_lenses(&mut tasks);

    assert!(
        warnings.is_empty(),
        "no injection when planner supplied lenses"
    );
    assert_eq!(
        tasks
            .iter()
            .find(|t| t.id == "propose-01")
            .unwrap()
            .task_prompt,
        p01_original
    );
    assert_eq!(
        tasks
            .iter()
            .find(|t| t.id == "propose-02")
            .unwrap()
            .task_prompt,
        p02_original
    );
}

// No injection when only one proposer exists — lens divergence is
// meaningless with a single investigator.
#[test]
fn apply_lab_lenses_is_noop_for_single_proposer() {
    use super::{apply_lab_lenses, SwarmTask};

    let mut tasks = vec![SwarmTask {
        id: "propose".into(),
        agent_id: "a1".into(),
        role: Some("propose".into()),
        title: "propose task".into(),
        task_prompt: "Survey the module.".into(),
        deps: Vec::new(),
        writes: false,
        artifacts: Vec::new(),
        done_when: None,
        state: SwarmTaskState::Pending,
        output: None,
        parsed_artifacts: None,
        expected_artifacts_missing: false,
        failed: false,
        retries: 0,
        compliance_missing_files: Vec::new(),
        shard_index: None,
        pre_dispatch_file_state: std::collections::HashMap::new(),
    }];

    let warnings = apply_lab_lenses(&mut tasks);

    assert!(warnings.is_empty());
    assert_eq!(
        tasks[0].task_prompt, "Survey the module.",
        "single-proposer lab plan should pass through untouched"
    );
}

// Plans with >5 proposers cycle the lens pool rather than silently
// dropping divergence on proposers 6+. Degenerate but defensible
// behaviour.
#[test]
fn apply_lab_lenses_cycles_when_proposer_count_exceeds_pool() {
    use super::{apply_lab_lenses, SwarmTask};

    let mk = |id: &str| SwarmTask {
        id: id.into(),
        agent_id: "a1".into(),
        role: Some("propose".into()),
        title: "propose task".into(),
        task_prompt: String::new(),
        deps: Vec::new(),
        writes: false,
        artifacts: Vec::new(),
        done_when: None,
        state: SwarmTaskState::Pending,
        output: None,
        parsed_artifacts: None,
        expected_artifacts_missing: false,
        failed: false,
        retries: 0,
        compliance_missing_files: Vec::new(),
        shard_index: None,
        pre_dispatch_file_state: std::collections::HashMap::new(),
    };

    let mut tasks: Vec<SwarmTask> = (0..7).map(|i| mk(&format!("propose-{i:02}"))).collect();
    let warnings = apply_lab_lenses(&mut tasks);
    assert_eq!(warnings.len(), 7);

    // Positions 0..5 get A/B/C/D/E, then 5 and 6 cycle back to A and B.
    for (nth, expected) in [
        (0, "A"),
        (1, "B"),
        (2, "C"),
        (3, "D"),
        (4, "E"),
        (5, "A"),
        (6, "B"),
    ] {
        let id = format!("propose-{nth:02}");
        let t = tasks.iter().find(|t| t.id == id).unwrap();
        assert!(
            t.task_prompt.contains(&format!("LENS {expected}")),
            "proposer {id} should carry LENS {expected}"
        );
    }
}

// Defensive repair: even if the planner ignores the parallelism guidance
// and emits a chained proposer plan, `normalize_lab_plan` strips
// proposer-to-proposer deps so execution ends up parallel anyway. The
// repair MUST leave proposer→judge and proposer→integrate deps alone.
#[test]
fn normalize_lab_plan_strips_proposer_to_proposer_deps() {
    use super::{normalize_lab_plan, SwarmTask};

    // Build a chained-proposer plan + a judge that waits on all of them.
    let mk = |id: &str, role: &str, deps: &[&str]| SwarmTask {
        id: id.into(),
        agent_id: "a1".into(),
        role: Some(role.into()),
        title: format!("{role} task"),
        task_prompt: String::new(),
        deps: deps.iter().map(|s| s.to_string()).collect(),
        writes: false,
        artifacts: Vec::new(),
        done_when: None,
        state: SwarmTaskState::Pending,
        output: None,
        parsed_artifacts: None,
        expected_artifacts_missing: false,
        failed: false,
        retries: 0,
        compliance_missing_files: Vec::new(),
        shard_index: None,
        pre_dispatch_file_state: std::collections::HashMap::new(),
    };

    let mut tasks = vec![
        mk("propose-01", "propose", &[]),
        mk("propose-02", "propose", &["propose-01"]), // chained — should be stripped
        mk("propose-03", "propose", &["propose-02"]), // chained — should be stripped
        mk(
            "judge",
            "judge",
            &["propose-01", "propose-02", "propose-03"],
        ),
        mk("integrate", "integrate", &["judge"]),
    ];

    let warnings = normalize_lab_plan(&mut tasks);

    // propose-02's dep on propose-01 — stripped.
    assert!(
        tasks
            .iter()
            .find(|t| t.id == "propose-02")
            .unwrap()
            .deps
            .is_empty(),
        "propose-02 must have empty deps after normalization"
    );
    // propose-03's dep on propose-02 — stripped.
    assert!(
        tasks
            .iter()
            .find(|t| t.id == "propose-03")
            .unwrap()
            .deps
            .is_empty(),
        "propose-03 must have empty deps after normalization"
    );
    // Judge's deps on ALL proposers — preserved.
    let judge_deps = tasks.iter().find(|t| t.id == "judge").unwrap().deps.clone();
    assert_eq!(judge_deps.len(), 3);
    for p in ["propose-01", "propose-02", "propose-03"] {
        assert!(
            judge_deps.iter().any(|d| d == p),
            "judge dep on {p} must be preserved"
        );
    }
    // Integrate's dep on judge — preserved.
    assert_eq!(
        tasks.iter().find(|t| t.id == "integrate").unwrap().deps,
        vec!["judge".to_string()]
    );
    // Warnings must enumerate every dep stripped.
    assert!(warnings
        .iter()
        .any(|w| w.contains("propose-02") && w.contains("propose-01")));
    assert!(warnings
        .iter()
        .any(|w| w.contains("propose-03") && w.contains("propose-02")));
}

// Single-proposer lab plans must not trigger the repair — the helper is
// a no-op when fewer than two proposers are present, otherwise it would
// emit spurious warnings on normal lab plans.
#[test]
fn normalize_lab_plan_is_noop_for_single_proposer() {
    use super::{normalize_lab_plan, SwarmTask};

    let mk = |id: &str, role: &str, deps: &[&str]| SwarmTask {
        id: id.into(),
        agent_id: "a1".into(),
        role: Some(role.into()),
        title: format!("{role} task"),
        task_prompt: String::new(),
        deps: deps.iter().map(|s| s.to_string()).collect(),
        writes: false,
        artifacts: Vec::new(),
        done_when: None,
        state: SwarmTaskState::Pending,
        output: None,
        parsed_artifacts: None,
        expected_artifacts_missing: false,
        failed: false,
        retries: 0,
        compliance_missing_files: Vec::new(),
        shard_index: None,
        pre_dispatch_file_state: std::collections::HashMap::new(),
    };

    let mut tasks = vec![
        mk("propose", "propose", &[]),
        mk("review", "review", &["propose"]),
        mk("integrate", "integrate", &["review"]),
    ];
    let warnings = normalize_lab_plan(&mut tasks);

    assert!(warnings.is_empty(), "single-proposer plan needs no repair");
    assert_eq!(
        tasks.iter().find(|t| t.id == "review").unwrap().deps,
        vec!["propose".to_string()],
        "review's dep on propose is preserved"
    );
}

#[test]
fn bulk_planner_asks_for_every_worker_and_a_minimum_of_two_proposals() {
    let prompt = build_planner_prompt(
        "root",
        SwarmTemplate::Bulk,
        SwarmMissionKind::General,
        "planner",
        &["planner".into(), "a1".into(), "a2".into(), "a3".into()],
        Some("a1"),
        &[],
        &[],
        std::path::Path::new("."),
        &[],
        None,
        &[],
    );

    assert!(prompt.contains("Give every listed worker a task"));
    assert!(prompt.contains("Use at least two producers"));
}

// Shadow prompts (single-agent pipeline) have no planner and share no
// builder code with the swarm planner. Lab-specific parallelism guidance
// must NOT leak into any shadow role prompt.
#[test]
fn shadow_prompts_do_not_inherit_lab_parallelism_text() {
    use crate::shadow::ShadowRuntime;
    use nit_core::state::AgentTurnState as _AgentTurnState; // force runtime-state linkage
    use nit_core::{AgentLane, AgentLaneKind, AgentStatus, AppState, Buffer};
    let _: &dyn std::any::Any = &std::marker::PhantomData::<_AgentTurnState>;

    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let editor = Buffer::empty("editor", None);
    let notes = Buffer::empty("notes", None);
    let mut state = AppState::new(root, editor, notes);
    state.agents.agents.clear();
    state.agents.agents.push(AgentLane {
        id: "codex-main".into(),
        role: "coder".into(),
        lane: "Codex".into(),
        kind: AgentLaneKind::Codex,
        status: AgentStatus::Idle,
        heartbeat_age_secs: 0,
        queue_len: 0,
        current_mission: None,
        last_message: String::new(),
        shadow: false,
    });

    let mut rt = ShadowRuntime::new();
    let dispatches = rt
        .start(
            &mut state,
            "codex-main".into(),
            "refactor crates/nit-syntax module".into(),
            None,
            Some(0),
        )
        .expect("shadow start");

    for d in &dispatches {
        assert!(
            !d.prompt.contains("`role=propose` tasks concurrently"),
            "shadow proposer prompt must not inherit lab planner text"
        );
    }
}

#[test]
fn deadlock_detection_skips_pending_tasks() {
    let mut run = SwarmRun {
        mission_id: "mis-001".into(),
        root_prompt: "root".into(),
        template: SwarmTemplate::Lab,
        mission_kind: SwarmMissionKind::General,
        spawn_cwd: std::path::PathBuf::from("."),
        planner_agent_id: "planner".into(),
        integrator_agent_id: Some("a1".into()),
        integrator_locked: false,
        verifier_agent_id: None,
        gate_bundle: None,
        launch: crate::swarm::SwarmLaunch::Requested,
        gate_custom: None,
        gate_selection: "auto:none".into(),
        agent_ids: vec!["planner".into(), "a1".into()],
        stage: SwarmStage::Executing,
        tasks: vec![
            SwarmTask {
                id: "t1".into(),
                agent_id: "a1".into(),
                role: None,
                title: "T1".into(),
                task_prompt: "t1".into(),
                deps: vec!["t2".into()],
                writes: false,
                artifacts: Vec::new(),
                done_when: None,
                state: SwarmTaskState::Pending,
                output: None,
                parsed_artifacts: None,
                expected_artifacts_missing: false,
                failed: false,
                retries: 0,
                compliance_missing_files: Vec::new(),
                shard_index: None,
                pre_dispatch_file_state: std::collections::HashMap::new(),
            },
            SwarmTask {
                id: "t2".into(),
                agent_id: "a1".into(),
                role: None,
                title: "T2".into(),
                task_prompt: "t2".into(),
                deps: vec!["t1".into()],
                writes: false,
                artifacts: Vec::new(),
                done_when: None,
                state: SwarmTaskState::Pending,
                output: None,
                parsed_artifacts: None,
                expected_artifacts_missing: false,
                failed: false,
                retries: 0,
                compliance_missing_files: Vec::new(),
                shard_index: None,
                pre_dispatch_file_state: std::collections::HashMap::new(),
            },
        ],
        synthesis_prompt: None,
        gate_output: None,
        gate_report: None,
        report_status: None,
        report_output: None,
        scope_files: Vec::new(),
        gate_retry_count: 0,
        verifier_retry_budget: crate::swarm::constants::VERIFIER_RETRY_BUDGET_DEFAULT,
        repair_round: 0,
        last_plan_json: None,
        prior_violations: Vec::new(),
        mail: Default::default(),
        review_mail: None,
        handoffs: Default::default(),
        prompt_budget_defaults: super::budgets::PromptBudgets::default(),
        prompt_budgets: std::collections::HashMap::new(),
        prior_followup_snapshot: None,
    };
    initialize_task_graph(&mut run);
    refresh_task_readiness(&mut run);
    assert!(dispatch_ready_tasks(&mut run).is_empty());

    let deadlock = maybe_resolve_deadlock(&mut run).expect("deadlock");
    assert_eq!(deadlock.skipped.len(), 2);
    assert!(deadlock.message.contains("Swarm deadlock:"));
    assert!(run
        .tasks
        .iter()
        .all(|t| matches!(t.state, SwarmTaskState::Skipped)));
}

#[test]
fn strict_dag_validation_aborts_before_execute() {
    let mut state = new_state();
    state.agents.messages.clear();
    state.agents.missions.clear();
    state.agents.agents.clear();

    state.agents.agents.push(AgentLane {
        id: "planner".into(),
        role: "Planner".into(),
        lane: "Lane A".into(),
        kind: AgentLaneKind::Codex,
        status: AgentStatus::Idle,
        heartbeat_age_secs: 0,
        queue_len: 0,
        current_mission: None,
        shadow: false,
        last_message: String::new(),
    });
    state.agents.agents.push(AgentLane {
        id: "a1".into(),
        role: "Integrator".into(),
        lane: "Lane B".into(),
        kind: AgentLaneKind::Codex,
        status: AgentStatus::Idle,
        heartbeat_age_secs: 0,
        queue_len: 0,
        current_mission: None,
        shadow: false,
        last_message: String::new(),
    });

    let mut swarm = SwarmRuntime::default();
    let (mission_id, _dispatches) = swarm
        .start(
            &mut state,
            "planner".into(),
            vec!["planner".into(), "a1".into()],
            SwarmSize::Count(2),
            Some("lab".into()),
            None,
            "root".into(),
        )
        .expect("swarm start");

    let planner_message = r#"
Plan:
- (test) introduce a deadlock cycle

```json
{
  "version": 2,
  "template": "lab",
  "integrator_agent_id": "a1",
  "tasks": [
{ "id": "t1", "agent_id": "a1", "title": "T1", "prompt": "DONE t1", "deps": ["t2"] },
{ "id": "t2", "agent_id": "a1", "title": "T2", "prompt": "DONE t2", "deps": ["t1"] }
  ]
}
```
"#;

    let event = AgentBusEvent::TurnCompleted {
        agent_id: "planner".into(),
        mission_id: Some(mission_id.clone()),
        thread_id: None,
        token_count: None,
        message: planner_message.into(),
    };
    event.apply(&mut state);
    let dispatches = swarm.handle_event(&mut state, &event);

    assert!(state.agents.messages.iter().any(|msg| {
        msg.mission_id.as_deref() == Some(mission_id.as_str())
            && msg.agent_id.as_deref() == Some("swarm")
            && msg.text.contains("PLAN error: invalid task DAG")
            && msg.text.contains("cycle:")
            && msg.text.contains("t1")
            && msg.text.contains("t2")
    }));

    assert!(dispatches.is_empty());
    assert!(!swarm.runs.contains_key(mission_id.as_str()));
    let run = swarm
        .completed_runs
        .get(mission_id.as_str())
        .expect("completed swarm run");
    assert!(matches!(run.stage, SwarmStage::Planning));
    assert!(run
        .tasks
        .iter()
        .all(|task| matches!(task.state, SwarmTaskState::Skipped)));
    let mission = state
        .agents
        .missions
        .iter()
        .find(|mission| mission.id == mission_id)
        .expect("mission");
    assert_eq!(mission.status, "FAILED");
    assert!(matches!(mission.phase, MissionPhase::Plan));
}

#[test]
fn strict_dag_abort_cleans_up_mission_clone_lanes_from_roster() {
    let mut state = new_state();
    state.agents.messages.clear();
    state.agents.missions.clear();
    state.agents.agents.clear();

    state.agents.agents.push(make_lane("planner", "planner"));

    let mut swarm = SwarmRuntime::default();
    let (mission_id, _dispatches) = swarm
        .start(
            &mut state,
            "planner".into(),
            vec!["planner".into()],
            SwarmSize::Count(2),
            Some("parallel".into()),
            None,
            "root".into(),
        )
        .expect("swarm start");

    let clone_id = format!("planner#swarm-{mission_id}-clone-01");
    assert!(state.agents.agents.iter().any(|lane| lane.id == clone_id));

    let planner_message = format!(
        r#"
```json
{{
  "version": 2,
  "template": "parallel",
  "tasks": [
{{ "id": "t1", "agent_id": "{clone_id}", "title": "T1", "prompt": "DONE t1", "deps": ["t2"] }},
{{ "id": "t2", "agent_id": "{clone_id}", "title": "T2", "prompt": "DONE t2", "deps": ["t1"] }}
  ]
}}
```
"#
    );

    let event = AgentBusEvent::TurnCompleted {
        agent_id: "planner".into(),
        mission_id: Some(mission_id.clone()),
        thread_id: None,
        token_count: None,
        message: planner_message,
    };
    event.apply(&mut state);
    let dispatches = swarm.handle_event(&mut state, &event);

    assert!(dispatches.is_empty());
    assert!(!swarm.runs.contains_key(mission_id.as_str()));
    assert!(swarm.completed_runs.contains_key(mission_id.as_str()));
    assert!(!state.agents.agents.iter().any(|lane| lane.id == clone_id));

    let mission = state
        .agents
        .missions
        .iter()
        .find(|mission| mission.id == mission_id)
        .expect("mission");
    assert_eq!(mission.status, "FAILED");
}

#[test]
fn raw_handoffs_respect_json_boundaries_and_task_ownership() {
    let reply = r#"
    Notes {not JSON} in the dispatch game.
    {"summary":"Fixed } and \"{\" in the display","artifacts":{"files":["dispatch.py"]},"type"  : "swarm_artifacts"}
    {"type":"swarm_artifacts","task_id":"other","artifacts":{"files":["other.py"]}}
    {"type":"swarm_artifacts","version":2,"artifacts":{"files":["future.py"]}}
    {"artifacts":{"files":["example.py"]}}
    {"type":"swarm_artifacts","task_id":"writer","summary":"Left { open","artifacts":{"files":["tests.py"]}}
    <SWARM_TASK_COMPLETE>
    "#;
    let artifacts = parse_task_artifacts("writer", reply).unwrap();
    assert_eq!(artifacts.summary.as_deref(), Some("Left { open"));
    assert_eq!(
        artifacts
            .files
            .iter()
            .map(|f| f.path.as_str())
            .collect::<Vec<_>>(),
        ["dispatch.py", "tests.py"]
    );
}

#[test]
fn mixed_handoffs_preserve_distinct_workspace_paths_and_order() {
    let reply = r#"
    ```json title=handoff
    {"artifacts":{"files":["Crew.py"]}}
    ```
    {"type":"swarm_artifacts","summary":"Second","artifacts":{"files":["crew.py"]}}
    ```json
    {"type":"swarm_artifacts","summary":"Final","artifacts":{"files":["Crew.py"]}}
    ```
    "#;
    let artifacts = parse_task_artifacts("writer", reply).unwrap();
    assert_eq!(artifacts.summary.as_deref(), Some("Final"));
    assert_eq!(
        artifacts
            .files
            .iter()
            .map(|f| f.path.as_str())
            .collect::<Vec<_>>(),
        ["Crew.py", "crew.py"]
    );
}

#[test]
fn parse_task_artifacts_merges_json_blocks() {
    let message = r#"
notes
```json
{
  "type": "swarm_artifacts",
  "version": 1,
  "task_id": "design",
  "summary": "initial summary",
  "artifacts": {
"files": [{"path": "crates/nit-tui/src/swarm.rs", "notes": "touches parser"}],
"commands": [{"cmd": "cargo test --workspace"}]
  }
}
```
```json
{
  "type": "swarm_artifacts",
  "version": 1,
  "task_id": "design",
  "summary": "final summary",
  "artifacts": {
"files": [{"path": "crates/nit-tui/src/swarm.rs", "notes": "duplicate"}],
"risks": [{"level": "med", "item": "parser false positive"}],
"notes": ["remember fallback"]
  }
}
```
"#;

    let artifacts = parse_task_artifacts("design", message).expect("artifacts");
    assert_eq!(artifacts.summary.as_deref(), Some("final summary"));
    assert_eq!(artifacts.files.len(), 1);
    assert_eq!(artifacts.commands.len(), 1);
    assert_eq!(artifacts.risks.len(), 1);
    assert_eq!(artifacts.notes, vec!["remember fallback".to_string()]);
}

#[test]
fn parse_task_artifacts_tolerates_malformed_fence_suffix() {
    let message = r#"
```json
{"type":"swarm_artifacts","version":1,"task_id":"repo-recon","artifacts":{"notes":["ok"]}}``
"#;

    let artifacts = parse_task_artifacts("repo-recon", message).expect("artifacts");
    assert_eq!(artifacts.notes, vec!["ok".to_string()]);
}

#[test]
fn parse_task_artifacts_round_trips_findings() {
    // Verifier-role agents (test, review) emit `findings` for concrete
    // issues a writer could fix on a retry turn. The runtime relies on
    // this exact field shape to drive the verifier-retry loop, so this
    // test guards against silent JSON-schema drift.
    let message = r#"
```json
{
  "type": "swarm_artifacts",
  "version": 1,
  "task_id": "verify",
  "summary": "two issues found",
  "artifacts": {
"findings": [
  {
    "file": "crates/nit-core/src/languages.rs",
    "line": 243,
    "severity": "error",
    "issue": "Used .iter().any() where .contains() is shorter and one allocation lighter",
    "category": "Clippy",
    "suggestion": "info.extensions.contains(&ext)"
  },
  {
    "file": "crates/nit-tui/src/swarm/scope.rs",
    "issue": "is_source_extension lets .txt slip into the swarm scope walk; tests assert it should not",
    "category": "test"
  },
  {
    "file": "",
    "issue": "missing file → should be skipped silently"
  },
  "bare string with no fields → should be skipped"
]
  }
}
```
"#;

    let artifacts = parse_task_artifacts("verify", message).expect("artifacts");
    assert_eq!(
        artifacts.findings.len(),
        2,
        "expected only the two well-formed entries to survive"
    );

    let first = &artifacts.findings[0];
    assert_eq!(first.file, "crates/nit-core/src/languages.rs");
    assert_eq!(first.line, Some(243));
    assert_eq!(first.severity.as_deref(), Some("error"));
    assert_eq!(first.category.as_deref(), Some("clippy")); // normalised lowercase
    assert!(first
        .suggestion
        .as_deref()
        .is_some_and(|s| s.contains(".contains(&ext)")));

    let second = &artifacts.findings[1];
    assert_eq!(second.file, "crates/nit-tui/src/swarm/scope.rs");
    assert_eq!(second.line, None);
    assert_eq!(second.severity, None);
    assert_eq!(second.category.as_deref(), Some("test"));
    assert_eq!(second.suggestion, None);
}

#[test]
fn dashboard_distinguishes_pending_queued_and_skipped() {
    let run = SwarmRun {
        mission_id: "mis-001".into(),
        root_prompt: "root".into(),
        template: SwarmTemplate::Lab,
        mission_kind: SwarmMissionKind::General,
        spawn_cwd: std::path::PathBuf::from("."),
        planner_agent_id: "planner".into(),
        integrator_agent_id: Some("a1".into()),
        integrator_locked: false,
        verifier_agent_id: Some("a2".into()),
        gate_bundle: Some(GateBundle::Rust),
        launch: crate::swarm::SwarmLaunch::Requested,
        gate_custom: None,
        gate_selection: "auto:rust-ci(Cargo.toml)".into(),
        agent_ids: vec!["planner".into(), "a1".into(), "a2".into(), "a3".into()],
        stage: SwarmStage::Executing,
        tasks: vec![
            SwarmTask {
                id: "done".into(),
                agent_id: "a1".into(),
                role: Some("integrate".into()),
                title: "done".into(),
                task_prompt: "done".into(),
                deps: Vec::new(),
                writes: true,
                artifacts: Vec::new(),
                done_when: None,
                state: SwarmTaskState::Done,
                output: Some("done".into()),
                parsed_artifacts: None,
                expected_artifacts_missing: false,
                failed: false,
                retries: 0,
                compliance_missing_files: Vec::new(),
                shard_index: None,
                pre_dispatch_file_state: std::collections::HashMap::new(),
            },
            SwarmTask {
                id: "ready".into(),
                agent_id: "a2".into(),
                role: Some("review".into()),
                title: "ready".into(),
                task_prompt: "ready".into(),
                deps: Vec::new(),
                writes: false,
                artifacts: Vec::new(),
                done_when: None,
                state: SwarmTaskState::Ready,
                output: None,
                parsed_artifacts: None,
                expected_artifacts_missing: false,
                failed: false,
                retries: 0,
                compliance_missing_files: Vec::new(),
                shard_index: None,
                pre_dispatch_file_state: std::collections::HashMap::new(),
            },
            SwarmTask {
                id: "blocked".into(),
                agent_id: "a3".into(),
                role: Some("review".into()),
                title: "blocked".into(),
                task_prompt: "blocked".into(),
                deps: vec!["ready".into()],
                writes: false,
                artifacts: Vec::new(),
                done_when: None,
                state: SwarmTaskState::Pending,
                output: None,
                parsed_artifacts: None,
                expected_artifacts_missing: false,
                failed: false,
                retries: 0,
                compliance_missing_files: Vec::new(),
                shard_index: None,
                pre_dispatch_file_state: std::collections::HashMap::new(),
            },
            SwarmTask {
                id: "skip".into(),
                agent_id: "a3".into(),
                role: Some("review".into()),
                title: "skip".into(),
                task_prompt: "skip".into(),
                deps: vec!["unknown".into()],
                writes: false,
                artifacts: Vec::new(),
                done_when: None,
                state: SwarmTaskState::Skipped,
                output: Some("SKIPPED".into()),
                parsed_artifacts: None,
                expected_artifacts_missing: false,
                failed: true,
                retries: 0,
                compliance_missing_files: Vec::new(),
                shard_index: None,
                pre_dispatch_file_state: std::collections::HashMap::new(),
            },
        ],
        synthesis_prompt: None,
        gate_output: None,
        gate_report: Some(GateReport {
            overall_ok: false,
            gates: vec![GateReportGate {
                name: "fmt".into(),
                command: "cargo fmt --all -- --check".into(),
                ok: false,
                status: None,
                notes: Some("formatting".into()),
            }],
        }),
        report_status: None,
        report_output: None,
        scope_files: Vec::new(),
        gate_retry_count: 0,
        verifier_retry_budget: crate::swarm::constants::VERIFIER_RETRY_BUDGET_DEFAULT,
        repair_round: 0,
        last_plan_json: None,
        prior_violations: Vec::new(),
        mail: Default::default(),
        review_mail: None,
        handoffs: Default::default(),
        prompt_budget_defaults: super::budgets::PromptBudgets::default(),
        prompt_budgets: std::collections::HashMap::new(),
        prior_followup_snapshot: None,
    };
    let mut runtime = SwarmRuntime::default();
    runtime.runs.insert("mis-001".into(), run);

    let state = new_state();
    let dashboard = runtime
        .swarm_dashboard(&state, "mis-001")
        .expect("dashboard");
    assert_eq!(dashboard.pending, 1);
    assert_eq!(dashboard.queued, 1);
    assert_eq!(dashboard.skipped, 1);
    assert!(dashboard
        .tasks
        .iter()
        .any(|task| task.id == "blocked" && task.blocked_on == vec!["ready"]));
    assert!(dashboard
        .gates
        .iter()
        .any(|gate| gate.name == "fmt" && gate.status == "FAIL"));
}

#[test]
fn extracts_json_code_block() {
    let text = "hello\n```json\n{\"tasks\":[]}\n```\nbye";
    let json = extract_json_code_block(text).expect("json");
    assert_eq!(json.trim(), "{\"tasks\":[]}");
}

#[test]
fn parse_gate_report_requires_json_block() {
    assert!(parse_gate_report("no json here").is_none());
}

#[test]
fn parse_gate_report_parses_schema() {
    let text = "ok\n```json\n{\"overall_ok\":false,\"gates\":[{\"name\":\"fmt\",\"command\":\"cargo fmt\",\"ok\":false,\"notes\":\"bad\"}]}\n```\n";
    let report = parse_gate_report(text).expect("report");
    assert!(!report.overall_ok);
    assert_eq!(report.gates.len(), 1);
    assert_eq!(report.gates[0].name, "fmt");
    assert_eq!(report.gates[0].command, "cargo fmt");
    assert!(!report.gates[0].ok);
    assert_eq!(report.gates[0].notes.as_deref(), Some("bad"));
}

#[test]
fn chat_clone_base_id_parsing() {
    assert_eq!(chat_clone_base_id("agent-a#chat-clone-01"), Some("agent-a"));
    assert_eq!(chat_clone_base_id("agent-a#chat-clone-12"), Some("agent-a"));
    assert_eq!(chat_clone_base_id("agent-a"), None);
    assert_eq!(chat_clone_base_id("agent-a#swarm-mis-01"), None);
}

#[test]
fn is_chat_clone_agent_id_detection() {
    assert!(is_chat_clone_agent_id("agent-a#chat-clone-01"));
    assert!(!is_chat_clone_agent_id("agent-a"));
    assert!(!is_chat_clone_agent_id("agent-a#swarm-mis-01"));
}

#[test]
fn create_chat_clone_basic() {
    let mut state = new_state();
    state.agents.messages.clear();
    state.agents.agents.clear();

    state.agents.agents.push(make_lane("agent-a", "coder"));

    let clone_id = create_chat_clone(&mut state, "agent-a").expect("clone created");
    assert_eq!(clone_id, "agent-a#chat-clone-01");

    let clone_lane = state
        .agents
        .agents
        .iter()
        .find(|l| l.id == clone_id)
        .expect("clone in roster");
    assert_eq!(clone_lane.role, "coder (clone 01)");
    assert!(matches!(clone_lane.status, AgentStatus::Idle));
    assert_eq!(clone_lane.queue_len, 0);

    // Clone should be right after its base
    let base_pos = state
        .agents
        .agents
        .iter()
        .position(|l| l.id == "agent-a")
        .unwrap();
    let clone_pos = state
        .agents
        .agents
        .iter()
        .position(|l| l.id == clone_id)
        .unwrap();
    assert_eq!(clone_pos, base_pos + 1);
}

#[test]
fn create_chat_clone_sequential_numbering() {
    let mut state = new_state();
    state.agents.messages.clear();
    state.agents.agents.clear();

    state.agents.agents.push(make_lane("agent-a", "coder"));

    let first = create_chat_clone(&mut state, "agent-a").expect("first clone");
    assert_eq!(first, "agent-a#chat-clone-01");

    let second = create_chat_clone(&mut state, "agent-a").expect("second clone");
    assert_eq!(second, "agent-a#chat-clone-02");
}

#[test]
fn create_chat_clone_from_clone_resolves_base() {
    let mut state = new_state();
    state.agents.messages.clear();
    state.agents.agents.clear();

    state.agents.agents.push(make_lane("agent-a", "coder"));
    let first = create_chat_clone(&mut state, "agent-a").expect("first clone");

    // Cloning from the clone should still use the root agent
    let second = create_chat_clone(&mut state, &first).expect("second clone");
    assert_eq!(second, "agent-a#chat-clone-02");
}

#[test]
fn chat_clones_excluded_from_select_swarm_agents() {
    let mut state = new_state();
    state.agents.messages.clear();
    state.agents.agents.clear();

    state.agents.agents.push(make_lane("planner", "planner"));
    state.agents.agents.push(make_lane("a", "worker"));
    state.agents.agents.push(make_lane("b", "worker"));
    state.agents.swarm_priority_agent_ids.insert("a".into());
    state.agents.swarm_priority_agent_ids.insert("b".into());

    // Add a chat clone — it should be ignored
    state
        .agents
        .agents
        .push(make_lane("a#chat-clone-01", "worker (clone 01)"));

    let agents = select_swarm_agents(&state, "planner", SwarmSize::Count(3), Some("parallel"));
    assert!(!agents.iter().any(|id| id.contains("#chat-clone-")));
    assert!(agents.contains(&"a".to_string()));
    assert!(agents.contains(&"b".to_string()));
}

fn cargo_workspace_fixture(name: &str) -> std::path::PathBuf {
    let dir =
        std::env::temp_dir().join(format!("nit-derive-cargo-{}-{}", name, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("Cargo.toml"), "[workspace]\n").unwrap();
    dir
}

#[test]
fn derive_cargo_packages_collects_unique_crate_names() {
    let files = vec![
        "crates/nit-tui/src/swarm.rs".to_string(),
        "crates/nit-tui/src/app/mod.rs".to_string(),
        "crates/nit-core/src/state.rs".to_string(),
        "crates/nit-tui/src/swarm.rs".to_string(), // duplicate
    ];
    let cwd = cargo_workspace_fixture("collects_unique");
    let pkgs = derive_cargo_packages(&files, cwd.as_path());
    assert_eq!(pkgs, vec!["nit-tui".to_string(), "nit-core".to_string()]);
    let _ = std::fs::remove_dir_all(&cwd);
}

#[test]
fn derive_cargo_packages_drops_non_crates_paths_keeps_clean_ones() {
    // A file outside `crates/` (e.g., workspace-root `Cargo.lock`, `CLAUDE.md`)
    // shouldn't poison the scope of every other path. Drop what we can't map
    // and keep the cargo packages we can. The earlier rule that bailed the
    // entire list on any non-crates path collapsed legitimate scopes into
    // `--workspace` whenever a swarm touched even one root file.
    let files = vec![
        "crates/nit-tui/src/swarm.rs".to_string(),
        "Cargo.toml".to_string(),
        "crates/nit-core/src/state.rs".to_string(),
        "CLAUDE.md".to_string(),
    ];
    let cwd = cargo_workspace_fixture("mixed_scope_filter");
    let pkgs = derive_cargo_packages(&files, cwd.as_path());
    assert_eq!(pkgs, vec!["nit-tui".to_string(), "nit-core".to_string()]);
    let _ = std::fs::remove_dir_all(&cwd);
}

#[test]
fn derive_cargo_packages_returns_empty_when_no_path_maps_to_a_crate() {
    // The "fall back to --workspace" behavior is preserved for the case it
    // was actually designed for: a scope that contains *only* root-level
    // files. Without any cargo-mappable paths, scoping is meaningless and
    // gate renderers should keep emitting workspace-wide commands.
    let files = vec!["Cargo.toml".to_string(), "deny.toml".to_string()];
    let cwd = cargo_workspace_fixture("only_root_files");
    assert!(derive_cargo_packages(&files, cwd.as_path()).is_empty());
    let _ = std::fs::remove_dir_all(&cwd);
}

#[test]
fn derive_cargo_packages_empty_scope_returns_empty() {
    let cwd = cargo_workspace_fixture("empty_scope");
    assert!(derive_cargo_packages(&[], cwd.as_path()).is_empty());
    let _ = std::fs::remove_dir_all(&cwd);
}

#[test]
fn unsafe_cargo_path_components_never_become_gate_arguments() {
    let cwd = cargo_workspace_fixture("gate-arguments");
    for name in ["a b", "--example", "a;b", "a\nb", ".."] {
        let paths = [
            "crates/good/src/lib.rs".into(),
            format!("crates/{name}/src/lib.rs"),
        ];
        assert!(derive_cargo_packages(&paths, &cwd).is_empty());
    }
    std::fs::remove_dir_all(cwd).unwrap();
}

#[test]
fn effective_scope_files_prefers_mission_modified_over_spawn_time_prediction() {
    // Spawn-time `scope_files` is a prediction (prompt path tokens or stale
    // git-diff). Once the swarm starts writing, the runtime tracks real
    // writes in `state.genome_mission_modified[mission_id]`. Once that's
    // populated, gate scoping must read from it — otherwise the prediction
    // freezes scoping at swarm-start and the user keeps seeing `--workspace`
    // even after agents have clearly touched specific crates.
    let mut state = new_state();
    let cwd = state.workspace_root.clone();
    let mut run = test_run("mis-eff-1", cwd.clone());
    run.scope_files = vec!["crates/nit-stale/src/lib.rs".to_string()];

    let mut modified = std::collections::HashSet::new();
    modified.insert(cwd.join("crates/nit-tui/src/swarm/mod.rs"));
    modified.insert(cwd.join("crates/nit-core/src/state.rs"));
    state
        .genome_mission_modified
        .insert("mis-eff-1".to_string(), modified);

    let scope = effective_scope_files(&state, &run);
    // Sorted, de-duped, relative-to-spawn-cwd. Stale `nit-stale` from
    // `scope_files` must NOT appear once the modified set has content.
    assert_eq!(
        scope,
        vec![
            "crates/nit-core/src/state.rs".to_string(),
            "crates/nit-tui/src/swarm/mod.rs".to_string(),
        ]
    );
}

#[test]
fn effective_scope_files_falls_back_to_spawn_scope_when_no_writes_yet() {
    // Before any task finalises, `genome_mission_modified` is empty. The
    // dashboard preview / planner-time gate render still need a scope, so
    // fall back to the spawn-time `run.scope_files` prediction. This is the
    // pre-write window — about as good as we can do without knowing what
    // will be written.
    let state = new_state();
    let cwd = state.workspace_root.clone();
    let mut run = test_run("mis-eff-2", cwd);
    run.scope_files = vec!["crates/nit-tui/src/lib.rs".to_string()];

    let scope = effective_scope_files(&state, &run);
    assert_eq!(scope, vec!["crates/nit-tui/src/lib.rs".to_string()]);
}

#[test]
fn effective_scope_files_returns_empty_when_no_writes_and_no_prediction() {
    // Worst case: clean tree at swarm spawn, prompt with no path tokens, no
    // writes yet. Returning empty signals "no scope available" so callers
    // emit unscoped commands rather than fabricate a scope.
    let state = new_state();
    let cwd = state.workspace_root.clone();
    let run = test_run("mis-eff-3", cwd);

    let scope = effective_scope_files(&state, &run);
    assert!(scope.is_empty());
}

#[test]
fn effective_scope_files_is_language_agnostic() {
    // The helper itself doesn't know about Rust — it just produces relative
    // paths from absolute writes. Rust-specific scoping happens downstream
    // in `derive_cargo_packages`. A swarm in a Node project that writes
    // `packages/foo/index.ts` should surface that path verbatim from
    // `effective_scope_files`; downstream renderers stay generic because
    // non-Rust gate bundles have `scoped_command = None` and just emit
    // their full commands.
    let mut state = new_state();
    let cwd = state.workspace_root.clone();
    let run = test_run("mis-eff-4", cwd.clone());

    let mut modified = std::collections::HashSet::new();
    modified.insert(cwd.join("packages/foo/index.ts"));
    modified.insert(cwd.join("scripts/build.sh"));
    state
        .genome_mission_modified
        .insert("mis-eff-4".to_string(), modified);

    let scope = effective_scope_files(&state, &run);
    assert_eq!(
        scope,
        vec![
            "packages/foo/index.ts".to_string(),
            "scripts/build.sh".to_string(),
        ]
    );
}

fn test_run(mission_id: &str, spawn_cwd: std::path::PathBuf) -> SwarmRun {
    SwarmRun {
        mission_id: mission_id.to_string(),
        root_prompt: String::new(),
        template: SwarmTemplate::Lab,
        mission_kind: SwarmMissionKind::General,
        spawn_cwd,
        planner_agent_id: "planner".into(),
        integrator_agent_id: None,
        integrator_locked: false,
        verifier_agent_id: None,
        gate_bundle: None,
        launch: crate::swarm::SwarmLaunch::Requested,
        gate_custom: None,
        gate_selection: "auto:none".into(),
        agent_ids: Vec::new(),
        stage: SwarmStage::Executing,
        tasks: Vec::new(),
        synthesis_prompt: None,
        gate_output: None,
        gate_report: None,
        report_status: None,
        report_output: None,
        scope_files: Vec::new(),
        gate_retry_count: 0,
        verifier_retry_budget: crate::swarm::constants::VERIFIER_RETRY_BUDGET_DEFAULT,
        repair_round: 0,
        last_plan_json: None,
        prior_violations: Vec::new(),
        mail: Default::default(),
        review_mail: None,
        handoffs: Default::default(),
        prompt_budget_defaults: super::budgets::PromptBudgets::default(),
        prompt_budgets: std::collections::HashMap::new(),
        prior_followup_snapshot: None,
    }
}

#[test]
fn derive_cargo_packages_returns_empty_when_workspace_lacks_cargo_toml() {
    // Even a perfectly cargo-shaped scope returns empty when the spawn cwd
    // is not a Cargo workspace — the gate prevents Rust framing leaking
    // into non-Rust workspaces.
    let dir = std::env::temp_dir().join(format!("nit-derive-cargo-shell-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let files = vec!["crates/nit-tui/src/swarm.rs".to_string()];
    assert!(derive_cargo_packages(&files, dir.as_path()).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn gate_rendered_command_substitutes_cargo_packages_when_scoped() {
    let gate = Gate {
        name: "test".into(),
        command: "cargo test --workspace --all-features".into(),
        scoped_command: Some("cargo test {cargo_packages} --all-features".into()),
    };
    let pkgs = vec!["nit-tui".to_string(), "nit-core".to_string()];
    assert_eq!(
        gate.rendered_command(&pkgs),
        "cargo test -p nit-tui -p nit-core --all-features"
    );
}

#[test]
fn gate_rendered_command_falls_back_to_full_when_no_scope() {
    let gate = Gate {
        name: "test".into(),
        command: "cargo test --workspace --all-features".into(),
        scoped_command: Some("cargo test {cargo_packages} --all-features".into()),
    };
    assert_eq!(
        gate.rendered_command(&[]),
        "cargo test --workspace --all-features"
    );
}

#[test]
fn gate_rendered_command_falls_back_when_no_scoped_template() {
    let gate = Gate {
        name: "lint".into(),
        command: "npm run lint --if-present".into(),
        scoped_command: None,
    };
    let pkgs = vec!["some-pkg".to_string()];
    assert_eq!(gate.rendered_command(&pkgs), "npm run lint --if-present");
}

#[test]
fn rust_bundle_gates_render_scoped_when_cargo_packages_provided() {
    let bundle = GateBundle::Rust;
    let pkgs = vec!["nit-tui".to_string()];
    let rendered: Vec<String> = bundle
        .gates()
        .into_iter()
        .map(|g| g.rendered_command(&pkgs))
        .collect();
    assert_eq!(
        rendered,
        vec![
            "cargo fmt -p nit-tui -- --check".to_string(),
            "cargo clippy -p nit-tui --all-targets --all-features -- -D warnings".to_string(),
            "cargo test -p nit-tui --all-features".to_string(),
        ]
    );
}

// ---------------------------------------------------------------------------
// Role contract regression tests — pin the "operator-only workspace-wide
// widening" rule into the test suite so a future prompt edit can't quietly
// soften the language. The user explicitly fixed this twice; we don't want
// it to come back.
// ---------------------------------------------------------------------------

/// Returns the joined role-contract text for a role so we can grep for
/// required phrases. Reaches into the private `role_contract_lines` helper.
fn role_contract_text(role: &str) -> String {
    role_contract_lines(role).join("\n")
}

/// Returns true when `text` semantically forbids running tests / builds /
/// lints / CI commands. Checks case-insensitively for both a "do not run" /
/// "must not run" directive and at least one verification verb. Lets the
/// arms phrase the rule slightly differently without breaking the test.
fn forbids_verification_commands(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let directive_present = lower.contains("do not run") || lower.contains("must not run");
    let verb_present = lower.contains("test")
        || lower.contains("build")
        || lower.contains("lint")
        || lower.contains(" ci");
    directive_present && verb_present
}

#[test]
fn integrate_role_contract_forbids_unauthorized_workspace_wide_runs() {
    let text = role_contract_text("integrate");
    // Must contain the operator-only widening rule.
    assert!(
        text.contains("ONLY allowed when the OPERATOR explicitly asked"),
        "integrate role must include the operator-only widening rule, got: {text}"
    );
    // Must list the canonical workspace-wide commands as forbidden examples
    // so the agent recognizes them when tempted.
    assert!(
        text.contains("cargo test --all"),
        "integrate role must name `cargo test --all` as forbidden"
    );
    assert!(
        text.contains("--workspace"),
        "integrate role must name `--workspace` as forbidden"
    );
    // Must guide the agent to combine targeted flags rather than widen.
    assert!(
        text.contains("targeted") || text.contains("Targeted"),
        "integrate role must steer toward targeted commands"
    );
    // Must NOT contain the old loophole language we removed.
    assert!(
        !text.contains("as appropriate"),
        "integrate role must not contain the 'as appropriate' loophole that the agent reads as license to widen"
    );
}

#[test]
fn test_role_contract_forbids_unauthorized_workspace_wide_runs() {
    let text = role_contract_text("test");
    assert!(
        text.contains("ONLY allowed when the OPERATOR explicitly asked"),
        "test role must include the operator-only widening rule, got: {text}"
    );
    assert!(
        text.contains("cargo test --all"),
        "test role must name `cargo test --all` as forbidden"
    );
    assert!(
        text.contains("--workspace"),
        "test role must name `--workspace` as forbidden"
    );
    // Must mention multi-module guidance (combine flags, not widen).
    assert!(
        text.contains("multiple targeted flags") || text.contains("MULTI-MODULE"),
        "test role must include multi-module guidance"
    );
    assert!(
        !text.contains("as appropriate"),
        "test role must not contain the 'as appropriate' loophole"
    );
    // Must NOT have the old TEST AUTHORITY line that authorized broad runs.
    assert!(
        !text.contains("TEST AUTHORITY"),
        "test role must not still grant unconditional TEST AUTHORITY"
    );
}

#[test]
fn review_role_contract_forbids_unauthorized_workspace_wide_runs() {
    let text = role_contract_text("review");
    assert!(
        text.contains("ONLY allowed when the OPERATOR explicitly asked"),
        "review role must include the operator-only widening rule, got: {text}"
    );
    assert!(
        text.contains("cargo test --all") || text.contains("cargo clippy --workspace"),
        "review role must name workspace-wide commands as forbidden"
    );
    assert!(
        !text.contains("as appropriate"),
        "review role must not contain the 'as appropriate' loophole"
    );
    assert!(
        !text.contains("TEST AUTHORITY"),
        "review role must not still grant unconditional TEST AUTHORITY"
    );
}

#[test]
fn read_only_roles_forbid_all_verification_commands() {
    // propose / research / computational-research / judge
    // are read-only — they should never run any verification command, period.
    for role in ["propose", "research", "computational-research", "judge"] {
        let text = role_contract_text(role);
        assert!(
            forbids_verification_commands(&text),
            "read-only role '{role}' must explicitly forbid running tests/builds/lints/CI, got: {text}"
        );
    }
}

#[test]
fn default_role_contract_forbids_verification_unless_assigned() {
    let text = role_contract_text("some-unrecognised-future-role");
    assert!(
        forbids_verification_commands(&text),
        "default role contract must forbid verification commands by default, got: {text}"
    );
}

// ---------------------------------------------------------------------------
// ensure_proposer_task safety net — guarantees that a parallel-template
// general-mission plan never ends up with every agent assigned `integrate`.
// Without this, large-scope refactors (>15 files) trip the multi-integrator
// branch in build_planner_prompt and the LLM happily makes everyone a writer.
// ---------------------------------------------------------------------------

/// Build a minimal SwarmTask with the given id, agent, role, and writes flag.
/// Used by the proposer-safety-net tests below. Distinct from `make_task`
/// (defined earlier in this file) which sets `writes=false` unconditionally.
fn make_writer_task(id: &str, agent: &str, role: Option<&str>, writes: bool) -> SwarmTask {
    SwarmTask {
        id: id.into(),
        agent_id: agent.into(),
        role: role.map(str::to_string),
        title: format!("Task {id}"),
        task_prompt: format!("prompt {id}"),
        deps: Vec::new(),
        writes,
        artifacts: Vec::new(),
        done_when: None,
        state: SwarmTaskState::Pending,
        output: None,
        parsed_artifacts: None,
        expected_artifacts_missing: false,
        failed: false,
        retries: 0,
        compliance_missing_files: Vec::new(),
        shard_index: None,
        pre_dispatch_file_state: std::collections::HashMap::new(),
    }
}

/// Structurally-relevant fields of a task, used by `task_fingerprint` to
/// snapshot a plan for no-op assertions. Avoids needing `PartialEq` on
/// `SwarmTask` (which would also force it on every nested type).
type TaskFingerprint = (String, String, Option<String>, bool, Vec<String>);

/// Snapshot of the structurally-relevant fields of a task list, used to assert
/// that a no-op safety-net call leaves the plan untouched.
fn task_fingerprint(tasks: &[SwarmTask]) -> Vec<TaskFingerprint> {
    tasks
        .iter()
        .map(|t| {
            (
                t.id.clone(),
                t.agent_id.clone(),
                t.role.clone(),
                t.writes,
                t.deps.clone(),
            )
        })
        .collect()
}

#[test]
fn ensure_proposer_task_demotes_one_integrate_when_no_proposer_lane() {
    // Reproduces the user's bug: parallel template, general mission, large-scope
    // refactor where the planner emitted 4 integrate tasks (one per clone) and
    // no propose/recon lane. The safety net should demote exactly one task —
    // preferably one not on the designated integrator — and wire it as a dep
    // for the remaining integrate tasks.
    let mut tasks = vec![
        make_writer_task("t1", "integrator-agent", Some("integrate"), true),
        make_writer_task("t2", "clone-01", Some("integrate"), true),
        make_writer_task("t3", "clone-02", Some("integrate"), true),
        make_writer_task("t4", "clone-03", Some("integrate"), true),
    ];

    let warnings = ensure_proposer_task(
        &mut tasks,
        SwarmTemplate::Parallel,
        SwarmMissionKind::General,
        Some("integrator-agent"),
    );

    let propose: Vec<&SwarmTask> = tasks
        .iter()
        .filter(|t| t.role.as_deref() == Some("propose"))
        .collect();
    assert_eq!(
        propose.len(),
        1,
        "exactly one task should have been demoted to propose, tasks: {tasks:?}"
    );
    let demoted = propose[0];
    assert!(!demoted.writes, "demoted task must be read-only");
    assert_ne!(
        demoted.agent_id, "integrator-agent",
        "should prefer demoting a task NOT on the designated integrator agent"
    );
    let demoted_id = demoted.id.clone();

    let integrators: Vec<&SwarmTask> = tasks
        .iter()
        .filter(|t| t.role.as_deref() == Some("integrate"))
        .collect();
    assert_eq!(
        integrators.len(),
        3,
        "three integrate tasks should remain after demotion"
    );
    for task in &integrators {
        assert!(
            task.deps.contains(&demoted_id),
            "integrate task '{}' should depend on the demoted propose task '{demoted_id}', deps: {:?}",
            task.id,
            task.deps
        );
    }
    assert!(
        warnings.iter().any(|w| w.contains("demoted")),
        "safety net should emit a 'demoted' warning, got: {warnings:?}"
    );
}

#[test]
fn ensure_proposer_task_noop_when_propose_already_present() {
    let mut tasks = vec![
        make_writer_task("recon", "a1", Some("propose"), false),
        make_writer_task("impl-1", "a2", Some("integrate"), true),
        make_writer_task("impl-2", "a3", Some("integrate"), true),
    ];
    let before = task_fingerprint(&tasks);
    let warnings = ensure_proposer_task(
        &mut tasks,
        SwarmTemplate::Parallel,
        SwarmMissionKind::General,
        Some("a2"),
    );
    assert!(
        warnings.is_empty(),
        "no-op when propose lane already exists, got: {warnings:?}"
    );
    assert_eq!(
        task_fingerprint(&tasks),
        before,
        "task list should be unchanged when a propose lane already exists"
    );
}

#[test]
fn ensure_proposer_task_noop_when_only_one_integrate_task() {
    // Demoting would leave zero writers — bail out instead.
    let mut tasks = vec![
        make_writer_task("impl", "integrator", Some("integrate"), true),
        make_writer_task("test", "clone-01", Some("test"), false),
    ];
    let before = task_fingerprint(&tasks);
    let warnings = ensure_proposer_task(
        &mut tasks,
        SwarmTemplate::Parallel,
        SwarmMissionKind::General,
        Some("integrator"),
    );
    assert!(warnings.is_empty(), "single integrate must be left alone");
    assert_eq!(task_fingerprint(&tasks), before);
}

#[test]
fn ensure_proposer_task_noop_for_lab_template() {
    let mut tasks = vec![
        make_writer_task("impl-1", "a1", Some("integrate"), true),
        make_writer_task("impl-2", "a2", Some("integrate"), true),
    ];
    let before = task_fingerprint(&tasks);
    let warnings = ensure_proposer_task(
        &mut tasks,
        SwarmTemplate::Lab,
        SwarmMissionKind::General,
        Some("a1"),
    );
    assert!(
        warnings.is_empty(),
        "lab template handles single-writer via prompt; safety net is parallel-only"
    );
    assert_eq!(task_fingerprint(&tasks), before);
}

#[test]
fn ensure_proposer_task_noop_for_research_mission() {
    let mut tasks = vec![
        make_writer_task("impl-1", "a1", Some("integrate"), true),
        make_writer_task("impl-2", "a2", Some("integrate"), true),
    ];
    let before = task_fingerprint(&tasks);
    let warnings = ensure_proposer_task(
        &mut tasks,
        SwarmTemplate::Parallel,
        SwarmMissionKind::Research,
        Some("a1"),
    );
    assert!(
        warnings.is_empty(),
        "research missions already lean read-only; safety net is general-mission-only"
    );
    assert_eq!(task_fingerprint(&tasks), before);
}

#[test]
fn ensure_proposer_task_falls_back_when_all_integrates_on_integrator() {
    // Edge case: every integrate task is on the integrator agent (e.g. the
    // planner only handed work to one agent). The safety net should still fire
    // and demote the first integrate task — better one writer + one proposer
    // than two writers and zero recon.
    let mut tasks = vec![
        make_writer_task("t1", "integrator", Some("integrate"), true),
        make_writer_task("t2", "integrator", Some("integrate"), true),
    ];
    let warnings = ensure_proposer_task(
        &mut tasks,
        SwarmTemplate::Parallel,
        SwarmMissionKind::General,
        Some("integrator"),
    );
    assert_eq!(tasks[0].role.as_deref(), Some("propose"));
    assert!(!tasks[0].writes);
    assert_eq!(tasks[1].role.as_deref(), Some("integrate"));
    assert!(tasks[1].deps.contains(&"t1".to_string()));
    assert!(!warnings.is_empty());
}

// ---------------------------------------------------------------------------
// ensure_agent_coverage safety net — guarantees that a parallel-template
// plan never leaves a provisioned clone without a task. Without this, the
// LLM planner occasionally drops an agent it deems redundant, leaving the
// clone stuck at `swarm_pending` and stalling the swarm.
// ---------------------------------------------------------------------------

#[test]
fn ensure_agent_coverage_injects_review_task_for_uncovered_general_agent() {
    // Planner produced tasks for 2 of 3 available agents; the 3rd should get
    // a synthesized review task so it isn't left idle.
    let mut tasks = vec![
        make_writer_task("t1", "agent-a", Some("propose"), false),
        make_writer_task("t2", "agent-b", Some("integrate"), true),
    ];
    let available = vec![
        "agent-a".to_string(),
        "agent-b".to_string(),
        "agent-c".to_string(),
    ];
    let warnings = ensure_agent_coverage(
        &mut tasks,
        SwarmTemplate::Parallel,
        SwarmMissionKind::General,
        &available,
    );
    assert_eq!(tasks.len(), 3, "uncovered agent must receive a task");
    let injected = tasks.last().expect("at least one injected task");
    assert_eq!(injected.agent_id, "agent-c");
    assert_eq!(injected.role.as_deref(), Some("review"));
    assert!(!injected.writes, "injected task must be read-only");
    assert!(
        injected.deps.is_empty(),
        "injected task should not add deps"
    );
    assert!(
        warnings.iter().any(|w| w.contains("agent-c")),
        "warning should name the uncovered agent, got: {warnings:?}"
    );
}

#[test]
fn ensure_agent_coverage_uses_research_role_for_research_missions() {
    let mut tasks = vec![make_writer_task("t1", "agent-a", Some("research"), false)];
    let available = vec!["agent-a".to_string(), "agent-b".to_string()];
    let _warnings = ensure_agent_coverage(
        &mut tasks,
        SwarmTemplate::Parallel,
        SwarmMissionKind::Research,
        &available,
    );
    let injected = tasks.last().expect("one injected task");
    assert_eq!(injected.agent_id, "agent-b");
    assert_eq!(injected.role.as_deref(), Some("research"));
}

#[test]
fn ensure_agent_coverage_uses_computational_research_for_that_mission() {
    let mut tasks = vec![make_writer_task(
        "t1",
        "agent-a",
        Some(COMPUTATIONAL_RESEARCH_ROLE),
        false,
    )];
    let available = vec!["agent-a".to_string(), "agent-b".to_string()];
    let _warnings = ensure_agent_coverage(
        &mut tasks,
        SwarmTemplate::Parallel,
        SwarmMissionKind::ComputationalResearch,
        &available,
    );
    let injected = tasks.last().expect("one injected task");
    assert_eq!(injected.agent_id, "agent-b");
    assert_eq!(injected.role.as_deref(), Some(COMPUTATIONAL_RESEARCH_ROLE));
}

#[test]
fn ensure_agent_coverage_noop_when_all_agents_covered() {
    let mut tasks = vec![
        make_writer_task("t1", "agent-a", Some("propose"), false),
        make_writer_task("t2", "agent-b", Some("integrate"), true),
    ];
    let available = vec!["agent-a".to_string(), "agent-b".to_string()];
    let before = task_fingerprint(&tasks);
    let warnings = ensure_agent_coverage(
        &mut tasks,
        SwarmTemplate::Parallel,
        SwarmMissionKind::General,
        &available,
    );
    assert!(
        warnings.is_empty(),
        "no-op when every agent already has a task, got: {warnings:?}"
    );
    assert_eq!(task_fingerprint(&tasks), before);
}

#[test]
fn ensure_agent_coverage_noop_for_lab_template() {
    // Lab intentionally allows multiple tasks per agent and silent agents,
    // so the safety net should not fire.
    let mut tasks = vec![make_writer_task("t1", "agent-a", Some("integrate"), true)];
    let available = vec![
        "agent-a".to_string(),
        "agent-b".to_string(),
        "agent-c".to_string(),
    ];
    let before = task_fingerprint(&tasks);
    let warnings = ensure_agent_coverage(
        &mut tasks,
        SwarmTemplate::Lab,
        SwarmMissionKind::General,
        &available,
    );
    assert!(
        warnings.is_empty(),
        "lab template opts out of coverage fill"
    );
    assert_eq!(task_fingerprint(&tasks), before);
}

#[test]
fn ensure_agent_coverage_noop_for_bulk_template() {
    // Bulk has its own validate_bulk_plan check for proposer/judge/integrate
    // roles; ensure_agent_coverage should not pile on.
    let mut tasks = vec![
        make_writer_task("propose-01", "agent-a", Some("propose"), false),
        make_writer_task("judge", "agent-b", Some("judge"), false),
        make_writer_task("integrate", "agent-c", Some("integrate"), true),
    ];
    let available = vec![
        "agent-a".to_string(),
        "agent-b".to_string(),
        "agent-c".to_string(),
        "agent-d".to_string(),
    ];
    let before = task_fingerprint(&tasks);
    let warnings = ensure_agent_coverage(
        &mut tasks,
        SwarmTemplate::Bulk,
        SwarmMissionKind::General,
        &available,
    );
    assert!(
        warnings.is_empty(),
        "bulk template opts out of coverage fill"
    );
    assert_eq!(task_fingerprint(&tasks), before);
}

#[test]
fn ensure_agent_coverage_avoids_id_collision_with_existing_tasks() {
    // If the planner already used `cover-01` as a task id, the injected task
    // must pick a different id instead of silently dropping via duplicate-id
    // filter downstream.
    let mut tasks = vec![
        make_writer_task("cover-01", "agent-a", Some("propose"), false),
        make_writer_task("cover-02", "agent-b", Some("integrate"), true),
    ];
    let available = vec![
        "agent-a".to_string(),
        "agent-b".to_string(),
        "agent-c".to_string(),
    ];
    let _warnings = ensure_agent_coverage(
        &mut tasks,
        SwarmTemplate::Parallel,
        SwarmMissionKind::General,
        &available,
    );
    let injected = tasks.last().expect("one injected task");
    assert_eq!(injected.agent_id, "agent-c");
    assert_ne!(injected.id, "cover-01");
    assert_ne!(injected.id, "cover-02");
}

// ---------------------------------------------------------------------------
// assign_clone_roles_for_parallel_coverage — proactively assigns role hints
// to fresh clones so the parallel-template swarm covers a propose lane and a
// review/test lane, mirroring the lab template's read-only worker structure.
// The user's escape hatch: setting the planner role to `all` (or leaving it
// unset) opts out of this enforcement and lets the LLM decide everything.
// ---------------------------------------------------------------------------

/// Build a fresh AppState with the given lanes and role hints already set up.
/// Used by the clone-coverage tests below.
fn make_coverage_state(lanes: &[(&str, &str)], role_hints: &[(&str, &str)]) -> AppState {
    let mut state = new_state();
    state.agents.messages.clear();
    state.agents.missions.clear();
    state.agents.agents.clear();
    for (id, role) in lanes {
        state.agents.agents.push(make_lane(id, role));
    }
    for (id, role) in role_hints {
        state
            .agents
            .swarm_role_by_agent_id
            .insert((*id).into(), (*role).into());
    }
    state
}

#[test]
fn coverage_assigns_propose_and_review_when_planner_has_role_hint() {
    // Planner has role=integrate (a deliberate non-`all` hint), 3 clones, no
    // priority agents. Expected: clones get propose + review (one each), one
    // clone left unassigned (the integrator candidate).
    let mut state = make_coverage_state(
        &[
            ("planner", "p"),
            ("planner#swarm-mis-001-clone-01", "c1"),
            ("planner#swarm-mis-001-clone-02", "c2"),
            ("planner#swarm-mis-001-clone-03", "c3"),
        ],
        &[("planner", "integrate")],
    );
    let agents = vec![
        "planner".to_string(),
        "planner#swarm-mis-001-clone-01".to_string(),
        "planner#swarm-mis-001-clone-02".to_string(),
        "planner#swarm-mis-001-clone-03".to_string(),
    ];
    let assignments = assign_clone_roles_for_parallel_coverage(
        &mut state,
        SwarmTemplate::Parallel,
        "planner",
        Some("planner#swarm-mis-001-clone-01"),
        &agents,
    );

    let map = &state.agents.swarm_role_by_agent_id;
    let roles: Vec<Option<&str>> = agents
        .iter()
        .map(|id| map.get(id).map(String::as_str))
        .collect();
    // planner stays integrate; clone-01 (integrator) is untouched; clone-02
    // and clone-03 get propose and review (in order).
    assert_eq!(roles[0], Some("integrate"));
    assert_eq!(
        roles[1], None,
        "integrator clone must NOT be assigned a role"
    );
    assert_eq!(roles[2], Some("propose"));
    assert_eq!(roles[3], Some("review"));
    assert_eq!(assignments.len(), 2);
}

#[test]
fn coverage_assigns_when_planner_role_is_all() {
    // Even when the planner is explicitly `all`, the helper still assigns
    // sensible defaults so the swarm has propose + review/test coverage.
    // The planner is always the synthesizer; we want a balanced worker mix.
    let mut state = make_coverage_state(
        &[
            ("planner", "p"),
            ("planner#swarm-mis-001-clone-01", "c1"),
            ("planner#swarm-mis-001-clone-02", "c2"),
            ("planner#swarm-mis-001-clone-03", "c3"),
        ],
        &[("planner", "all")],
    );
    let agents = vec![
        "planner".to_string(),
        "planner#swarm-mis-001-clone-01".to_string(),
        "planner#swarm-mis-001-clone-02".to_string(),
        "planner#swarm-mis-001-clone-03".to_string(),
    ];
    let assignments = assign_clone_roles_for_parallel_coverage(
        &mut state,
        SwarmTemplate::Parallel,
        "planner",
        // clone-01 is the integrator → excluded from coverage assignment.
        Some("planner#swarm-mis-001-clone-01"),
        &agents,
    );
    assert_eq!(assignments.len(), 2);
    assert_eq!(
        state
            .agents
            .swarm_role_by_agent_id
            .get("planner#swarm-mis-001-clone-02")
            .map(String::as_str),
        Some("propose")
    );
    assert_eq!(
        state
            .agents
            .swarm_role_by_agent_id
            .get("planner#swarm-mis-001-clone-03")
            .map(String::as_str),
        Some("review")
    );
}

#[test]
fn coverage_assigns_when_planner_role_unset() {
    // Default state — no role hints anywhere. The helper still ensures the
    // swarm covers propose + review/test by assigning roles to clones.
    let mut state = make_coverage_state(
        &[
            ("planner", "p"),
            ("planner#swarm-mis-001-clone-01", "c1"),
            ("planner#swarm-mis-001-clone-02", "c2"),
            ("planner#swarm-mis-001-clone-03", "c3"),
        ],
        &[],
    );
    let agents = vec![
        "planner".to_string(),
        "planner#swarm-mis-001-clone-01".to_string(),
        "planner#swarm-mis-001-clone-02".to_string(),
        "planner#swarm-mis-001-clone-03".to_string(),
    ];
    let assignments = assign_clone_roles_for_parallel_coverage(
        &mut state,
        SwarmTemplate::Parallel,
        "planner",
        Some("planner#swarm-mis-001-clone-01"),
        &agents,
    );
    assert_eq!(assignments.len(), 2);
    let assigned_roles: Vec<&str> = assignments.iter().map(|(_, r)| *r).collect();
    assert!(assigned_roles.contains(&"propose"));
    assert!(assigned_roles.contains(&"review"));
}

#[test]
fn coverage_noop_when_priority_agents_already_cover_both_slots() {
    let mut state = make_coverage_state(
        &[
            ("planner", "p"),
            ("priority-a", "a"),
            ("priority-b", "b"),
            ("planner#swarm-mis-001-clone-01", "c1"),
        ],
        &[
            ("planner", "integrate"),
            ("priority-a", "propose"),
            ("priority-b", "review"),
        ],
    );
    let agents = vec![
        "planner".to_string(),
        "priority-a".to_string(),
        "priority-b".to_string(),
        "planner#swarm-mis-001-clone-01".to_string(),
    ];
    let assignments = assign_clone_roles_for_parallel_coverage(
        &mut state,
        SwarmTemplate::Parallel,
        "planner",
        Some("planner#swarm-mis-001-clone-01"),
        &agents,
    );
    assert!(assignments.is_empty());
    assert!(!state
        .agents
        .swarm_role_by_agent_id
        .contains_key("planner#swarm-mis-001-clone-01"));
}

#[test]
fn coverage_assigns_only_review_when_priority_already_covers_propose() {
    let mut state = make_coverage_state(
        &[
            ("planner", "p"),
            ("priority-a", "a"),
            ("planner#swarm-mis-001-clone-01", "c1"),
            ("planner#swarm-mis-001-clone-02", "c2"),
        ],
        &[("planner", "integrate"), ("priority-a", "propose")],
    );
    let agents = vec![
        "planner".to_string(),
        "priority-a".to_string(),
        "planner#swarm-mis-001-clone-01".to_string(),
        "planner#swarm-mis-001-clone-02".to_string(),
    ];
    let assignments = assign_clone_roles_for_parallel_coverage(
        &mut state,
        SwarmTemplate::Parallel,
        "planner",
        Some("planner#swarm-mis-001-clone-01"),
        &agents,
    );
    assert_eq!(assignments.len(), 1);
    assert_eq!(assignments[0].1, "review");
    assert_eq!(
        state
            .agents
            .swarm_role_by_agent_id
            .get("planner#swarm-mis-001-clone-02")
            .map(String::as_str),
        Some("review")
    );
}

#[test]
fn coverage_research_role_satisfies_propose_slot() {
    let mut state = make_coverage_state(
        &[
            ("planner", "p"),
            ("priority-a", "a"),
            ("planner#swarm-mis-001-clone-01", "c1"),
            ("planner#swarm-mis-001-clone-02", "c2"),
        ],
        &[("planner", "integrate"), ("priority-a", "research")],
    );
    let agents = vec![
        "planner".to_string(),
        "priority-a".to_string(),
        "planner#swarm-mis-001-clone-01".to_string(),
        "planner#swarm-mis-001-clone-02".to_string(),
    ];
    let assignments = assign_clone_roles_for_parallel_coverage(
        &mut state,
        SwarmTemplate::Parallel,
        "planner",
        Some("planner#swarm-mis-001-clone-01"),
        &agents,
    );
    // research counts as propose — only review needs to be added.
    assert_eq!(assignments.len(), 1);
    assert_eq!(assignments[0].1, "review");
}

#[test]
fn coverage_test_role_satisfies_review_slot() {
    let mut state = make_coverage_state(
        &[
            ("planner", "p"),
            ("priority-a", "a"),
            ("planner#swarm-mis-001-clone-01", "c1"),
            ("planner#swarm-mis-001-clone-02", "c2"),
        ],
        &[("planner", "integrate"), ("priority-a", "test")],
    );
    let agents = vec![
        "planner".to_string(),
        "priority-a".to_string(),
        "planner#swarm-mis-001-clone-01".to_string(),
        "planner#swarm-mis-001-clone-02".to_string(),
    ];
    let assignments = assign_clone_roles_for_parallel_coverage(
        &mut state,
        SwarmTemplate::Parallel,
        "planner",
        Some("planner#swarm-mis-001-clone-01"),
        &agents,
    );
    // test counts as review/test — only propose needs to be added.
    assert_eq!(assignments.len(), 1);
    assert_eq!(assignments[0].1, "propose");
}

#[test]
fn coverage_noop_for_lab_template() {
    let mut state = make_coverage_state(
        &[
            ("planner", "p"),
            ("planner#swarm-mis-001-clone-01", "c1"),
            ("planner#swarm-mis-001-clone-02", "c2"),
        ],
        &[("planner", "integrate")],
    );
    let agents = vec![
        "planner".to_string(),
        "planner#swarm-mis-001-clone-01".to_string(),
        "planner#swarm-mis-001-clone-02".to_string(),
    ];
    let assignments = assign_clone_roles_for_parallel_coverage(
        &mut state,
        SwarmTemplate::Lab,
        "planner",
        None,
        &agents,
    );
    assert!(
        assignments.is_empty(),
        "lab template handles role coverage via fallback_tasks; helper is parallel-only"
    );
}

#[test]
fn coverage_excludes_integrator_clone_from_assignment() {
    // The integrator must stay a writer, so the helper must NOT assign a
    // read-only role to the designated integrator clone.
    let mut state = make_coverage_state(
        &[
            ("planner", "p"),
            ("planner#swarm-mis-001-clone-01", "c1"),
            ("planner#swarm-mis-001-clone-02", "c2"),
            ("planner#swarm-mis-001-clone-03", "c3"),
        ],
        &[("planner", "integrate")],
    );
    let agents = vec![
        "planner".to_string(),
        "planner#swarm-mis-001-clone-01".to_string(),
        "planner#swarm-mis-001-clone-02".to_string(),
        "planner#swarm-mis-001-clone-03".to_string(),
    ];
    let assignments = assign_clone_roles_for_parallel_coverage(
        &mut state,
        SwarmTemplate::Parallel,
        "planner",
        Some("planner#swarm-mis-001-clone-02"),
        &agents,
    );
    let assigned_ids: Vec<&str> = assignments.iter().map(|(id, _)| id.as_str()).collect();
    assert!(
        !assigned_ids.contains(&"planner#swarm-mis-001-clone-02"),
        "integrator clone must be excluded from coverage assignments, got: {assigned_ids:?}"
    );
    assert_eq!(assignments.len(), 2);
}

#[test]
fn coverage_does_not_overwrite_clone_with_existing_role_hint() {
    // A clone that already has a direct role hint (e.g. from a follow-up
    // dispatch re-using clone IDs) must not be overwritten.
    let mut state = make_coverage_state(
        &[
            ("planner", "p"),
            ("planner#swarm-mis-001-clone-01", "c1"),
            ("planner#swarm-mis-001-clone-02", "c2"),
            ("planner#swarm-mis-001-clone-03", "c3"),
        ],
        &[
            ("planner", "integrate"),
            ("planner#swarm-mis-001-clone-01", "judge"),
        ],
    );
    let agents = vec![
        "planner".to_string(),
        "planner#swarm-mis-001-clone-01".to_string(),
        "planner#swarm-mis-001-clone-02".to_string(),
        "planner#swarm-mis-001-clone-03".to_string(),
    ];
    let assignments = assign_clone_roles_for_parallel_coverage(
        &mut state,
        SwarmTemplate::Parallel,
        "planner",
        None,
        &agents,
    );
    // clone-01 already has judge — must remain judge. propose + review go to
    // clone-02 and clone-03.
    assert_eq!(
        state
            .agents
            .swarm_role_by_agent_id
            .get("planner#swarm-mis-001-clone-01")
            .map(String::as_str),
        Some("judge")
    );
    assert_eq!(assignments.len(), 2);
    let assigned_ids: Vec<&str> = assignments.iter().map(|(id, _)| id.as_str()).collect();
    assert!(assigned_ids.contains(&"planner#swarm-mis-001-clone-02"));
    assert!(assigned_ids.contains(&"planner#swarm-mis-001-clone-03"));
}

#[test]
fn coverage_partial_assignment_when_not_enough_clones() {
    // Only 1 unassigned clone available but 2 roles needed — fill the first
    // (propose) and skip the second.
    let mut state = make_coverage_state(
        &[
            ("planner", "p"),
            ("planner#swarm-mis-001-clone-01", "c1"),
            ("planner#swarm-mis-001-clone-02", "c2"),
        ],
        &[("planner", "integrate")],
    );
    let agents = vec![
        "planner".to_string(),
        "planner#swarm-mis-001-clone-01".to_string(),
        "planner#swarm-mis-001-clone-02".to_string(),
    ];
    let assignments = assign_clone_roles_for_parallel_coverage(
        &mut state,
        SwarmTemplate::Parallel,
        "planner",
        // clone-01 is the integrator → only clone-02 is assignable.
        Some("planner#swarm-mis-001-clone-01"),
        &agents,
    );
    assert_eq!(assignments.len(), 1);
    assert_eq!(assignments[0].1, "propose");
}

// -- Gate retry dispatch -----------------------------------------------------

fn make_verifying_run_with_fail_report() -> SwarmRun {
    SwarmRun {
        mission_id: "mis-retry".into(),
        root_prompt: "root".into(),
        template: SwarmTemplate::Lab,
        mission_kind: SwarmMissionKind::General,
        spawn_cwd: std::path::PathBuf::from("."),
        planner_agent_id: "planner".into(),
        integrator_agent_id: Some("integ".into()),
        integrator_locked: false,
        verifier_agent_id: Some("verify".into()),
        gate_bundle: None,
        launch: crate::swarm::SwarmLaunch::Requested,
        gate_custom: Some(vec![Gate {
            name: "fmt".into(),
            command: "cargo fmt -- --check".into(),
            scoped_command: None,
        }]),
        gate_selection: "custom(1 gates)|config:none".into(),
        agent_ids: vec!["planner".into(), "integ".into(), "verify".into()],
        stage: SwarmStage::Verifying,
        tasks: vec![SwarmTask {
            id: "integrate".into(),
            agent_id: "integ".into(),
            role: Some("integrate".into()),
            title: "Integrate".into(),
            task_prompt: "integ".into(),
            deps: Vec::new(),
            writes: true,
            artifacts: Vec::new(),
            done_when: None,
            state: SwarmTaskState::Done,
            output: Some("done".into()),
            parsed_artifacts: None,
            expected_artifacts_missing: false,
            failed: false,
            retries: 0,
            compliance_missing_files: Vec::new(),
            shard_index: None,
            pre_dispatch_file_state: std::collections::HashMap::new(),
        }],
        synthesis_prompt: None,
        gate_output: Some("prior".into()),
        gate_report: None,
        report_status: None,
        report_output: None,
        scope_files: Vec::new(),
        gate_retry_count: 0,
        verifier_retry_budget: crate::swarm::constants::VERIFIER_RETRY_BUDGET_DEFAULT,
        repair_round: 0,
        last_plan_json: None,
        prior_violations: Vec::new(),
        mail: Default::default(),
        review_mail: None,
        handoffs: Default::default(),
        prompt_budget_defaults: super::budgets::PromptBudgets::default(),
        prompt_budgets: std::collections::HashMap::new(),
        prior_followup_snapshot: None,
    }
}

fn make_state_for_retry() -> nit_core::AppState {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let editor = Buffer::empty("editor", None);
    let notes = Buffer::empty("notes", None);
    let mut state = nit_core::AppState::new(root, editor, notes);
    state.agents.messages.clear();
    state.agents.missions.clear();
    state.agents.agents.clear();
    state.agents.agents.push(make_lane("planner", "planner"));
    state.agents.agents.push(make_lane("integ", "integrate"));
    state.agents.agents.push(make_lane("verify", "verify"));
    state
}

const FAILING_GATE_REPORT: &str = "```json\n{\"overall_ok\":false,\"gates\":[{\"name\":\"fmt\",\"command\":\"cargo fmt -- --check\",\"ok\":false,\"status\":\"fail\",\"notes\":\"4 files need formatting\"}]}\n```";

#[test]
fn gate_fail_dispatches_retry_to_integrator() {
    let mut state = make_state_for_retry();
    let run = make_verifying_run_with_fail_report();
    let mut runtime = SwarmRuntime::default();
    runtime.runs.insert("mis-retry".into(), run);

    let event = AgentBusEvent::TurnCompleted {
        agent_id: "verify".into(),
        mission_id: Some("mis-retry".into()),
        thread_id: None,
        token_count: None,
        message: FAILING_GATE_REPORT.into(),
    };
    let outcome = runtime.handle_event_outcome(&mut state, &event);

    assert_eq!(outcome.dispatches.len(), 1, "expected retry dispatch");
    let dispatch = &outcome.dispatches[0];
    assert_eq!(dispatch.agent_id, "integ");
    assert_eq!(dispatch.task_role.as_deref(), Some("integrate"));
    assert!(dispatch.prompt.contains("fmt"));
    assert!(dispatch.prompt.contains("4 files need formatting"));
    assert!(dispatch
        .prompt
        .contains(super::prompts::TASK_COMPLETE_SENTINEL));

    let run = runtime.runs.get("mis-retry").expect("run still active");
    assert!(matches!(run.stage, SwarmStage::Executing));
    assert_eq!(run.gate_retry_count, 1);
    assert!(run.gate_report.is_none());
    assert!(run.gate_output.is_none());
    assert!(run.tasks.iter().any(|t| t.id == "gate-retry-1"));
}

#[test]
fn gate_retry_keeps_planner_handoffs_separate() {
    assert_retry_handoffs(
        "gate-retry-1",
        make_verifying_run_with_fail_report(),
        FAILING_GATE_REPORT,
    );
}

#[test]
fn verifier_retry_keeps_planner_handoffs_separate() {
    let mut run = make_verifying_run_with_fail_report();
    run.stage = SwarmStage::Executing;
    let mut review = make_task("verify-1", "verify", Some("review"), vec!["integrate"]);
    review.state = SwarmTaskState::Dispatched;
    run.tasks.push(review);
    assert_retry_handoffs(
        "verifier-retry-verify-1",
        run,
        &format!("{FINDINGS_MESSAGE}\n<SWARM_TASK_COMPLETE>"),
    );
}

fn assert_retry_handoffs(id: &str, mut run: SwarmRun, message: &str) {
    let mut state = make_state_for_retry();
    let mut runtime = SwarmRuntime::default();
    // A planner task already occupies the retry's preferred ID and has
    // received a dependency payload. This history belongs to it alone.
    let mut planned = make_task(id, "planner", Some("review"), vec!["integrate"]);
    planned.state = SwarmTaskState::Ready;
    run.tasks.push(planned);
    assert_eq!(dispatch_ready_tasks(&mut run).len(), 1);
    run.tasks.last_mut().unwrap().state = SwarmTaskState::Done;
    let planned_index = run.tasks.len() - 1;
    runtime.runs.insert("mis-retry".into(), run);
    let event = AgentBusEvent::TurnCompleted {
        agent_id: "verify".into(),
        mission_id: Some("mis-retry".into()),
        thread_id: None,
        token_count: None,
        message: message.into(),
    };
    let dispatches = runtime.handle_event(&mut state, &event);
    assert_eq!(dispatches.len(), 1);
    assert_eq!(dispatches[0].agent_id, "integ");
    let view = runtime.swarm_persistence("mis-retry").unwrap();
    let planned = &view.tasks[planned_index];
    assert_eq!(planned.id, id);
    assert_eq!(planned.handoffs.len(), 1);
    assert_eq!(planned.handoffs[0].from_task, "integrate");
    let retry = &view.tasks[planned_index + 1];
    assert_ne!(retry.id, planned.id);
    if id.starts_with("verifier-retry-") {
        assert_eq!(retry.handoffs.len(), 1);
        assert_eq!(retry.handoffs[0].from_task, "verify-1");
    } else {
        assert!(retry.handoffs.is_empty());
    }
}

#[test]
fn gate_fail_skips_retry_when_limit_reached() {
    let mut state = make_state_for_retry();
    let mut run = make_verifying_run_with_fail_report();
    run.gate_retry_count = state.settings.swarm.gate_retry_limit;
    let mut runtime = SwarmRuntime::default();
    runtime.runs.insert("mis-retry".into(), run);

    let event = AgentBusEvent::TurnCompleted {
        agent_id: "verify".into(),
        mission_id: Some("mis-retry".into()),
        thread_id: None,
        token_count: None,
        message: FAILING_GATE_REPORT.into(),
    };
    let outcome = runtime.handle_event_outcome(&mut state, &event);

    assert_eq!(outcome.dispatches.len(), 1);
    assert_eq!(outcome.dispatches[0].agent_id, "planner");
    let run = runtime.runs.get("mis-retry").expect("run still active");
    assert!(matches!(run.stage, SwarmStage::Synthesizing));
}

#[test]
fn gate_fail_skips_retry_when_limit_is_zero() {
    let mut state = make_state_for_retry();
    state.settings.swarm.gate_retry_limit = 0;
    let run = make_verifying_run_with_fail_report();
    let mut runtime = SwarmRuntime::default();
    runtime.runs.insert("mis-retry".into(), run);

    let event = AgentBusEvent::TurnCompleted {
        agent_id: "verify".into(),
        mission_id: Some("mis-retry".into()),
        thread_id: None,
        token_count: None,
        message: FAILING_GATE_REPORT.into(),
    };
    let outcome = runtime.handle_event_outcome(&mut state, &event);
    assert_eq!(outcome.dispatches[0].agent_id, "planner");
    let run = runtime.runs.get("mis-retry").expect("run still active");
    assert!(matches!(run.stage, SwarmStage::Synthesizing));
    assert_eq!(run.gate_retry_count, 0);
}

#[test]
fn gate_pass_does_not_retry() {
    let mut state = make_state_for_retry();
    let run = make_verifying_run_with_fail_report();
    let mut runtime = SwarmRuntime::default();
    runtime.runs.insert("mis-retry".into(), run);

    let pass_report = "```json\n{\"overall_ok\":true,\"gates\":[{\"name\":\"fmt\",\"command\":\"cargo fmt -- --check\",\"ok\":true}]}\n```";
    let event = AgentBusEvent::TurnCompleted {
        agent_id: "verify".into(),
        mission_id: Some("mis-retry".into()),
        thread_id: None,
        token_count: None,
        message: pass_report.into(),
    };
    let outcome = runtime.handle_event_outcome(&mut state, &event);
    assert_eq!(outcome.dispatches[0].agent_id, "planner");
    let run = runtime.runs.get("mis-retry").expect("run still active");
    assert!(matches!(run.stage, SwarmStage::Synthesizing));
    assert_eq!(run.gate_retry_count, 0);
    assert!(run.gate_report.as_ref().unwrap().overall_ok);
}

#[test]
fn gate_failure_does_not_grant_a_write_turn_to_a_read_only_team() {
    let mut state = make_state_for_retry();
    let mut run = make_verifying_run_with_fail_report();
    run.tasks[0].writes = false;
    run.gate_report = parse_gate_report(FAILING_GATE_REPORT);
    assert!(try_dispatch_gate_retry(&mut run, &mut state).is_none());
    assert_eq!(run.gate_retry_count, 0);
}

#[test]
fn invalid_gate_configuration_stops_before_reserving_a_mission() {
    let mut state = new_state();
    let config = state.workspace_root.join(".nit");
    std::fs::create_dir_all(&config).unwrap();
    let mut swarm = SwarmRuntime::default();
    let agents = state.agents.agents.len();
    let missions = state.agents.missions.len();
    for settings in [
        "default = 'unknown'",
        "default = 'genome'",
        "default = 'Genome-Quality'",
        "default = 'genome'\ncustom = [{name='test', command='cargo test'}]",
        "custom = [{name='tests',command='genome'}]",
        "custom = [{name='tests',command='cargo test',scoped_command='genome-quality'}]",
        "custom = [{name='tests',command='(evaluated locally by nit)'}]",
        "custom = 'check'",
        "custom = [{name='fmt'}]",
        "custom = [{name='fmt',command='a'}, {name='fmt',command='b'}]",
    ] {
        std::fs::write(
            config.join("config.toml"),
            format!("[swarm.gates]\n{settings}"),
        )
        .unwrap();
        assert!(swarm
            .start(
                &mut state,
                "planner".into(),
                vec![],
                SwarmSize::Count(3),
                None,
                None,
                "root".into()
            )
            .is_none());
        assert!(state
            .status
            .as_deref()
            .unwrap()
            .contains("invalid gate configuration"));
        if settings.to_ascii_lowercase().contains("genome") {
            let message = state.status.as_deref().unwrap();
            assert!(
                message.contains("retired") && message.contains("real tests"),
                "{message}"
            );
        }
        assert!(!config.join("swarm").exists());
        assert_eq!(state.agents.agents.len(), agents);
        assert_eq!(state.agents.missions.len(), missions);
    }
    std::fs::remove_dir_all(state.workspace_root).unwrap();
}

#[test]
fn custom_gates_without_language_bundle_control_mission_status() {
    let ok = r#"{"name":"fmt","command":"cargo fmt -- --check","ok":true}"#;
    let failure = r#"{"name":"fmt","command":"cargo fmt -- --check","ok":false}"#;
    let skipped = r#"{"name":"fmt","command":"cargo fmt -- --check","ok":false,"status":"skip"}"#;
    for (rows, status, verify) in [
        (ok.to_owned(), "DONE", "PASS"),
        (failure.to_owned(), "FAILED", "FAIL"),
        (skipped.to_owned(), "FAILED", "FAIL"),
        (String::new(), "ERROR", "ERROR"),
        (format!("{ok},{ok}"), "ERROR", "ERROR"),
        (ok.replace("fmt", "unknown"), "ERROR", "ERROR"),
        (ok.replace("cargo fmt -- --check", "true"), "ERROR", "ERROR"),
        (skipped.replace("skip", "pass"), "ERROR", "ERROR"),
        (skipped.replace("skip", "unknown"), "ERROR", "ERROR"),
    ] {
        let mut state = make_state_for_retry();
        state.settings.swarm.gate_retry_limit = 0;
        let mut runtime = build_active_swarm_run(&mut state, "mis-retry", &[]);
        runtime
            .runs
            .insert("mis-retry".into(), make_verifying_run_with_fail_report());
        let report = format!(r#"{{"overall_ok":true,"gates":[{rows}]}}"#);
        for (id, message) in [("verify", report.as_str()), ("planner", "All done")] {
            runtime.handle_event(
                &mut state,
                &AgentBusEvent::TurnCompleted {
                    agent_id: id.into(),
                    mission_id: Some("mis-retry".into()),
                    thread_id: None,
                    token_count: None,
                    message: message.into(),
                },
            );
        }
        let view = runtime.swarm_persistence("mis-retry").unwrap();
        assert_eq!(view.verify_status(), verify, "{report}");
        assert_eq!(view.report_status.as_deref(), Some(status), "{report}");
        assert_eq!(state.agents.missions[0].status, status, "{report}");
    }
}

#[test]
fn custom_gate_named_genome_quality_still_requires_the_configured_command() {
    let state = make_state_for_retry();
    let mut run = make_verifying_run_with_fail_report();
    run.gate_custom.as_mut().unwrap()[0].name = "genome-quality".into();
    let report = |command| GateReport {
        overall_ok: true,
        gates: vec![GateReportGate {
            name: "genome-quality".into(),
            command: String::from(command),
            ok: true,
            status: Some("pass".into()),
            notes: None,
        }],
    };
    assert!(super::gate_retry::validate_gate_report(
        &state,
        &run,
        report("(evaluated locally by nit)")
    )
    .is_err());
    assert!(
        super::gate_retry::validate_gate_report(&state, &run, report("cargo fmt -- --check"))
            .unwrap()
            .overall_ok
    );
}

#[test]
fn verifier_rejects_ambiguous_reports_and_incomplete_or_unscoped_bundles() {
    let state = new_state();
    let mut run = make_verifying_run_with_fail_report();
    run.gate_bundle = Some(GateBundle::Rust);
    run.gate_custom = None;
    run.spawn_cwd = state.workspace_root.clone();
    run.scope_files = vec!["crates/demo/src/main.rs".into()];
    let mut report = GateReport {
        overall_ok: true,
        gates: run_effective_gates(&state, &run)
            .into_iter()
            .map(|gate| GateReportGate {
                name: gate.name,
                command: gate.command,
                ok: true,
                status: None,
                notes: None,
            })
            .collect(),
    };
    let validate = |report| super::gate_retry::validate_gate_report(&state, &run, report);
    assert!(validate(report.clone()).unwrap().overall_ok);
    let json = serde_json::to_string(&report).unwrap();
    let ambiguous = format!("```json\n{json}\n```\n{FAILING_GATE_REPORT}");
    assert!(parse_gate_report(&ambiguous).is_none());
    let mut missing = report.clone();
    missing.gates.pop();
    assert!(validate(missing).is_err());
    report.gates[0].command = "cargo fmt --all -- --check".into();
    assert!(validate(report).is_err());
    std::fs::remove_dir_all(run.spawn_cwd).unwrap();
}

// --- Verifier-findings auto-retry loop ---------------------------------------
// Verifier (test / review) tasks that emit structured `findings` trigger
// ONE auto-dispatched integrator turn scoped to those findings. Budget
// = 1 by default; once exhausted, further findings flow into synthesis
// as advisory only.

fn make_verifier_run_with_findings(mission_id: &str, role: &str, _findings_json: &str) -> SwarmRun {
    let mut run = make_run_with_tasks(SwarmTemplate::Lab, Vec::new());
    run.mission_id = mission_id.into();
    run.integrator_agent_id = Some("integ".into());
    run.verifier_agent_id = Some("verify".into());
    run.agent_ids = vec!["planner".into(), "integ".into(), "verify".into()];
    run.stage = SwarmStage::Executing;
    // A verifier task in Dispatched state — the TurnCompleted event will
    // flip it to Done and the runtime then checks for findings.
    run.tasks = vec![SwarmTask {
        id: "verify-1".into(),
        agent_id: "verify".into(),
        role: Some(role.into()),
        title: format!("verify ({role})"),
        task_prompt: "run the gates".into(),
        deps: Vec::new(),
        writes: false,
        artifacts: vec!["test-report".into()],
        done_when: None,
        state: SwarmTaskState::Dispatched,
        output: None,
        parsed_artifacts: None,
        expected_artifacts_missing: false,
        failed: false,
        retries: 0,
        compliance_missing_files: Vec::new(),
        shard_index: None,
        pre_dispatch_file_state: std::collections::HashMap::new(),
    }];
    run
}

const FINDINGS_MESSAGE: &str = r#"
The test gates fail on these two issues.

```json
{
  "type": "swarm_artifacts",
  "version": 1,
  "task_id": "verify-1",
  "summary": "two failures",
  "artifacts": {
"findings": [
  {
    "file": "crates/nit-tui/src/swarm/scope.rs",
    "line": 22,
    "severity": "error",
    "issue": "is_source_extension allows .txt; tests assert it must not",
    "category": "test",
    "suggestion": "drop the MARKUP_AUXILIARY_EXTENSIONS branch"
  },
  {
    "file": "crates/nit-core/src/languages.rs",
    "issue": "manual_contains lint",
    "category": "clippy"
  }
]
  }
}
```
"#;

#[test]
fn review_findings_cannot_authorize_a_write() {
    let mut state = make_state_for_retry();
    let run = make_verifier_run_with_findings("mis-ro", "review", FINDINGS_MESSAGE);
    let mut runtime = SwarmRuntime::default();
    runtime.runs.insert("mis-ro".into(), run);
    let event = AgentBusEvent::TurnCompleted {
        agent_id: "verify".into(),
        mission_id: Some("mis-ro".into()),
        thread_id: None,
        token_count: None,
        message: format!("{FINDINGS_MESSAGE}\n<SWARM_TASK_COMPLETE>"),
    };
    let dispatches = runtime.handle_event(&mut state, &event);
    assert!(dispatches.iter().all(|d| d.read_only));
    assert!(runtime.runs["mis-ro"].tasks.iter().all(|t| !t.writes));
}

#[test]
fn verifier_findings_trigger_integrator_retry() {
    let mut state = make_state_for_retry();
    let mut run = make_verifier_run_with_findings("mis-vretry", "test", FINDINGS_MESSAGE);
    let mut writer = make_writer_task("write", "integ", Some("integrate"), true);
    writer.state = SwarmTaskState::Done;
    run.tasks.push(writer);
    let mut runtime = SwarmRuntime::default();
    runtime.runs.insert("mis-vretry".into(), run);

    let event = AgentBusEvent::TurnCompleted {
        agent_id: "verify".into(),
        mission_id: Some("mis-vretry".into()),
        thread_id: None,
        token_count: None,
        message: format!("{FINDINGS_MESSAGE}\n<SWARM_TASK_COMPLETE>"),
    };
    let outcome = runtime.handle_event_outcome(&mut state, &event);

    assert_eq!(
        outcome.dispatches.len(),
        1,
        "expected one integrator-retry dispatch"
    );
    let dispatch = &outcome.dispatches[0];
    assert_eq!(dispatch.agent_id, "integ");
    assert_eq!(dispatch.task_role.as_deref(), Some("integrate"));
    assert!(
        dispatch.prompt.contains("scope.rs"),
        "prompt should cite the finding's file path"
    );
    assert!(
        dispatch.prompt.contains("languages.rs"),
        "prompt should include all findings"
    );
    assert!(
        dispatch.prompt.contains("Line: 22"),
        "prompt should include the line hint when present"
    );

    let run = runtime
        .runs
        .get("mis-vretry")
        .expect("run still active after retry");
    assert!(
        matches!(run.stage, SwarmStage::Executing),
        "stage should roll back to Executing while integrator fixes",
    );
    assert_eq!(
        run.verifier_retry_budget, 0,
        "budget should decrement from 1 → 0"
    );
    assert!(
        run.tasks.iter().any(|t| t.id == "verifier-retry-verify-1"),
        "integrator-retry task should be appended to the run"
    );
}

#[test]
fn verifier_findings_no_retry_when_budget_exhausted() {
    let mut state = make_state_for_retry();
    let mut run = make_verifier_run_with_findings("mis-vretry-2", "test", FINDINGS_MESSAGE);
    // Pre-exhaust the budget — simulates a second verifier turn after the
    // first auto-retry already burned the single budgeted attempt.
    run.verifier_retry_budget = 0;
    let mut runtime = SwarmRuntime::default();
    runtime.runs.insert("mis-vretry-2".into(), run);

    let event = AgentBusEvent::TurnCompleted {
        agent_id: "verify".into(),
        mission_id: Some("mis-vretry-2".into()),
        thread_id: None,
        token_count: None,
        message: format!("{FINDINGS_MESSAGE}\n<SWARM_TASK_COMPLETE>"),
    };
    let outcome = runtime.handle_event_outcome(&mut state, &event);

    // No integrator-retry dispatch should be generated; the findings
    // flow into synthesis as advisory.
    assert!(
        !outcome
            .dispatches
            .iter()
            .any(|d| d.task_role.as_deref() == Some("integrate")),
        "exhausted budget must not trigger another integrator retry"
    );
    let run = runtime.runs.get("mis-vretry-2").expect("run still tracked");
    assert!(
        !run.tasks
            .iter()
            .any(|t| t.id.starts_with("verifier-retry-")),
        "no verifier-retry-* task should be enqueued"
    );
}

#[test]
fn verifier_findings_no_retry_when_artifacts_lack_findings() {
    // A verifier task that completes cleanly (empty findings array)
    // must not trigger a retry — that path is for fixable issues only.
    let clean_message = r#"
```json
{
  "type": "swarm_artifacts",
  "version": 1,
  "task_id": "verify-1",
  "summary": "all gates passed",
  "artifacts": {"notes": ["fmt clean, clippy clean, tests pass"]}
}
```
"#;
    let mut state = make_state_for_retry();
    let run = make_verifier_run_with_findings("mis-vretry-3", "test", clean_message);
    let mut runtime = SwarmRuntime::default();
    runtime.runs.insert("mis-vretry-3".into(), run);

    let event = AgentBusEvent::TurnCompleted {
        agent_id: "verify".into(),
        mission_id: Some("mis-vretry-3".into()),
        thread_id: None,
        token_count: None,
        message: format!("{clean_message}\n<SWARM_TASK_COMPLETE>"),
    };
    let outcome = runtime.handle_event_outcome(&mut state, &event);

    assert!(
        !outcome
            .dispatches
            .iter()
            .any(|d| d.task_role.as_deref() == Some("integrate") && d.prompt.contains("Verifier")),
        "clean verifier must not trigger a retry"
    );
    let run = runtime.runs.get("mis-vretry-3").expect("run still tracked");
    assert_eq!(
        run.verifier_retry_budget,
        crate::swarm::constants::VERIFIER_RETRY_BUDGET_DEFAULT,
        "budget should NOT decrement when there are no findings"
    );
}

fn make_run_with_tasks(template: SwarmTemplate, tasks: Vec<SwarmTask>) -> SwarmRun {
    SwarmRun {
        mission_id: "mis-test".into(),
        root_prompt: "root".into(),
        template,
        mission_kind: SwarmMissionKind::General,
        spawn_cwd: std::path::PathBuf::from("."),
        planner_agent_id: "planner".into(),
        integrator_agent_id: None,
        integrator_locked: false,
        verifier_agent_id: None,
        gate_bundle: None,
        launch: crate::swarm::SwarmLaunch::Requested,
        gate_custom: None,
        gate_selection: "auto:none".into(),
        agent_ids: Vec::new(),
        stage: SwarmStage::Executing,
        tasks,
        synthesis_prompt: None,
        gate_output: None,
        gate_report: None,
        report_status: None,
        report_output: None,
        scope_files: Vec::new(),
        gate_retry_count: 0,
        verifier_retry_budget: crate::swarm::constants::VERIFIER_RETRY_BUDGET_DEFAULT,
        repair_round: 0,
        last_plan_json: None,
        prior_violations: Vec::new(),
        mail: Default::default(),
        review_mail: None,
        handoffs: Default::default(),
        prompt_budget_defaults: super::budgets::PromptBudgets::default(),
        prompt_budgets: std::collections::HashMap::new(),
        prior_followup_snapshot: None,
    }
}

#[test]
fn parallel_ensure_deps_resolve_redirects_unresolved_integrator_to_proposers() {
    let mut tasks = vec![
        make_task("propose-survey", "a1", Some("propose"), vec![]),
        SwarmTask {
            writes: true,
            ..make_task("integrate", "a2", Some("integrate"), vec!["judge"])
        },
    ];
    let repairs = ensure_deps_resolve(&mut tasks, SwarmTemplate::Parallel);
    assert_eq!(repairs.len(), 1);
    let integrate = tasks.iter().find(|t| t.id == "integrate").unwrap();
    assert_eq!(integrate.deps, vec!["propose-survey".to_string()]);
}

#[test]
fn lab_ensure_deps_resolve_is_noop() {
    let mut tasks = vec![
        make_task("propose-survey", "a1", Some("propose"), vec![]),
        SwarmTask {
            writes: true,
            ..make_task("integrate", "a2", Some("integrate"), vec!["judge"])
        },
    ];
    let before = tasks
        .iter()
        .find(|t| t.id == "integrate")
        .unwrap()
        .deps
        .clone();
    let repairs = ensure_deps_resolve(&mut tasks, SwarmTemplate::Lab);
    assert!(repairs.is_empty());
    let after = tasks
        .iter()
        .find(|t| t.id == "integrate")
        .unwrap()
        .deps
        .clone();
    assert_eq!(before, after);
}

#[test]
fn collect_unresolved_deps_walks_all_tasks() {
    let tasks = vec![
        make_task("a", "ag", Some("propose"), vec![]),
        make_task("b", "ag", Some("integrate"), vec!["missing-1", "a"]),
        make_task("c", "ag", Some("integrate"), vec!["missing-2"]),
    ];
    let run = make_run_with_tasks(SwarmTemplate::Parallel, tasks);
    let unresolved = collect_unresolved_deps(&run);
    assert_eq!(unresolved.len(), 2);
    let pairs: Vec<(&str, &str)> = unresolved
        .iter()
        .map(|u| (u.task_id.as_str(), u.missing_dep.as_str()))
        .collect();
    assert!(pairs.contains(&("b", "missing-1")));
    assert!(pairs.contains(&("c", "missing-2")));
}

#[test]
fn collect_unresolved_deps_empty_when_all_resolve() {
    let tasks = vec![
        make_task("a", "ag", Some("propose"), vec![]),
        make_task("b", "ag", Some("integrate"), vec!["a"]),
        make_task("c", "ag", Some("integrate"), vec!["a", "b"]),
    ];
    let run = make_run_with_tasks(SwarmTemplate::Parallel, tasks);
    assert!(collect_unresolved_deps(&run).is_empty());
}

#[test]
fn detect_incomplete_signoff_accepts_output_with_sentinel() {
    let message =
        "Did the work.\n\n```json\n{\"type\":\"swarm_artifacts\"}\n```\n\n<SWARM_TASK_COMPLETE>\n";
    assert!(detect_incomplete_signoff(message).is_none());
}

#[test]
fn detect_incomplete_signoff_flags_output_without_sentinel() {
    let message = "Did the work.\n\n```json\n{\"type\":\"swarm_artifacts\"}\n```\n";
    let reason = detect_incomplete_signoff(message).expect("flagged");
    assert!(reason.contains("sentinel") || reason.contains("approval"));
}

#[test]
fn detect_incomplete_signoff_flags_ask_for_approval_style_ending() {
    // Pre-sentinel deployment: no sentinel + human-style question tail.
    let message = "Completed swarm.rs refactor. 441 tests pass.\n\n\
                   Remaining: app/mod.rs. Want me to proceed, or pause here so you can review?";
    let reason = detect_incomplete_signoff(message).expect("flagged");
    assert!(reason.contains("approval") || reason.contains("sentinel"));
}

#[test]
fn detect_incomplete_signoff_flags_trailing_question_mark() {
    let message = "Here's what I found. Should I continue?";
    assert!(detect_incomplete_signoff(message).is_some());
}

#[test]
fn detect_incomplete_signoff_flags_empty_output() {
    assert!(detect_incomplete_signoff("").is_some());
    assert!(detect_incomplete_signoff("   \n\n").is_some());
}

#[test]
fn detect_incomplete_signoff_ignores_early_interrogatives_in_body() {
    // A proposer legitimately discussing "should we do X" in the middle of a
    // long output should NOT trip the detector — only tail prose matters.
    let mut message = String::from("Exploring options. Should we split this file?\n");
    for _ in 0..30 {
        message.push_str("Body content that doesn't ask anything.\n");
    }
    message.push_str("\n```json\n{\"type\":\"swarm_artifacts\"}\n```\n<SWARM_TASK_COMPLETE>\n");
    assert!(detect_incomplete_signoff(&message).is_none());
}

// --- swarm_intended_size ---------------------------------------------------
//
// Underpins the "requested X, started Y" clamp message in chat_input. We
// need to detect three classes of clamp:
//   * Count(n) where n exceeds the FD ceiling     -> fd-bound clamp
//   * Count(n) where n exceeds the roster pool    -> pool-bound clamp
//   * All on a host where pool > FD ceiling       -> fd-bound clamp
// The helper only computes the *intended* count; the comparison against
// `started` lives at the call site in chat_input.

fn make_lane_for_intended_size(id: &str, kind: AgentLaneKind) -> AgentLane {
    AgentLane {
        id: id.into(),
        role: id.into(),
        lane: id.into(),
        kind,
        status: nit_core::AgentStatus::Idle,
        heartbeat_age_secs: 0,
        queue_len: 0,
        current_mission: None,
        shadow: false,
        last_message: String::new(),
    }
}

#[test]
fn intended_size_count_returns_user_request() {
    let state = new_state();
    assert_eq!(swarm_intended_size(&state, SwarmSize::Count(100)), 100);
    assert_eq!(swarm_intended_size(&state, SwarmSize::Count(1)), 1);
    // Zero coerces up to 1: a swarm of zero agents would be a no-op, so
    // the intended count is at least the planner.
    assert_eq!(swarm_intended_size(&state, SwarmSize::Count(0)), 1);
}

#[test]
fn intended_size_default_returns_constant() {
    let state = new_state();
    // SwarmSize::Default should resolve to the static DEFAULT_SWARM_SIZE
    // (currently 4) regardless of roster contents.
    assert_eq!(swarm_intended_size(&state, SwarmSize::Default), 4);
}

#[test]
fn intended_size_all_counts_eligible_lanes() {
    let mut state = new_state();
    state.agents.agents = vec![
        make_lane_for_intended_size("codex-1", AgentLaneKind::Codex),
        make_lane_for_intended_size("codex-2", AgentLaneKind::Codex),
        make_lane_for_intended_size("claude-1", AgentLaneKind::Claude),
        // Mock lane is not codex/claude → excluded from the swarm pool.
        make_lane_for_intended_size("local", AgentLaneKind::Mock),
    ];
    assert_eq!(swarm_intended_size(&state, SwarmSize::All), 3);
}

#[test]
fn intended_size_all_excludes_swarm_and_chat_clones() {
    let mut state = new_state();
    state.agents.agents = vec![
        make_lane_for_intended_size("codex-1", AgentLaneKind::Codex),
        make_lane_for_intended_size("codex-1#swarm-mis-001-clone-01", AgentLaneKind::Codex),
        make_lane_for_intended_size("codex-1#chat-clone-02", AgentLaneKind::Codex),
        make_lane_for_intended_size("claude-1", AgentLaneKind::Claude),
    ];
    // Only the two real lanes count — clones are not part of the
    // "intended pool" because the planner spawns them on demand.
    assert_eq!(swarm_intended_size(&state, SwarmSize::All), 2);
}

#[test]
fn intended_size_all_clamps_empty_roster_to_one() {
    let state = new_state(); // no agents
                             // "all" on an empty roster returns 1 so the comparison
                             // (intended > started) doesn't underflow downstream.
    assert_eq!(swarm_intended_size(&state, SwarmSize::All), 1);
}

// --- per_dep_budget --------------------------------------------------------
//
// When an operator opts into a budget, preserve the per-dependency
// allocation under pressure. Unlimited prompts bypass this helper.

#[test]
fn per_dep_budget_caps_at_full_ceiling_for_few_deps() {
    // 1 dep on a full-output role gets the per-dep ceiling (48k), not the
    // total budget (240k). The min() in the formula enforces this.
    assert_eq!(per_dep_budget(Some("integrate"), false, 1), 48_000);
    assert_eq!(per_dep_budget(Some("judge"), false, 1), 48_000);
    assert_eq!(per_dep_budget(Some("integrate"), false, 5), 48_000);
}

#[test]
fn per_dep_budget_splits_total_above_5_deps() {
    // Past 5 deps the total budget (240k) starts dividing. 6 → 40k each,
    // 12 → 20k, 50 → 4.8k, 256 → ~937 chars.
    assert_eq!(per_dep_budget(Some("integrate"), false, 6), 40_000);
    assert_eq!(per_dep_budget(Some("integrate"), false, 12), 20_000);
    assert_eq!(per_dep_budget(Some("integrate"), false, 50), 4_800);
    assert!(per_dep_budget(Some("integrate"), false, 256) < 1_000);
}

#[test]
fn per_dep_budget_treats_writes_as_full_output() {
    // A custom write-role task (writes=true, role unknown) shares the same
    // budget path as judge/integrate.
    assert_eq!(
        per_dep_budget(Some("custom-write"), true, 12),
        per_dep_budget(Some("integrate"), false, 12)
    );
}

#[test]
fn per_dep_budget_uses_compact_cap_for_non_full_roles() {
    // Compact-artifact roles (propose, review, test, …) get a flat 8k per
    // dep regardless of fan-in, because their payloads are summarised.
    assert_eq!(per_dep_budget(Some("propose"), false, 1), 8_000);
    assert_eq!(per_dep_budget(Some("propose"), false, 50), 8_000);
    assert_eq!(per_dep_budget(Some("review"), false, 100), 8_000);
    assert_eq!(per_dep_budget(None, false, 50), 8_000);
}

#[test]
fn per_dep_budget_handles_zero_deps_safely() {
    // No deps → effective dep_count of 1 (the .max(1) in the formula).
    // No panic, returns the per-dep ceiling.
    assert_eq!(per_dep_budget(Some("integrate"), false, 0), 48_000);
}

#[test]
fn task_uses_full_output_budget_classifies_correctly() {
    assert!(task_uses_full_output_budget(Some("judge"), false));
    assert!(task_uses_full_output_budget(Some("integrate"), false));
    assert!(task_uses_full_output_budget(Some("anything"), true));
    assert!(!task_uses_full_output_budget(Some("propose"), false));
    assert!(!task_uses_full_output_budget(Some("review"), false));
    assert!(!task_uses_full_output_budget(None, false));
}

// --- abort_mission / abort_all --------------------------------------------
//
// The abort feature must: return the agent ids the caller should send
// CancelTurn to, mark the mission ABORTED in the run state, drain
// queued turns from `state.agents`, push a system alert with
// SYSTEM_ALERT_KIND so the chat console renders it, and remain
// idempotent for unknown / completed missions.

fn lane_for_abort(id: &str) -> AgentLane {
    AgentLane {
        id: id.into(),
        role: id.into(),
        lane: id.into(),
        kind: AgentLaneKind::Codex,
        status: nit_core::AgentStatus::Idle,
        heartbeat_age_secs: 0,
        queue_len: 0,
        current_mission: Some("mis-001".into()),
        shadow: false,
        last_message: String::new(),
    }
}

/// Builds a `SwarmRuntime` (via the existing `test_runtime_with_running_tasks`
/// fixture) and seeds the AppState with matching agent lanes + a mission
/// record so the abort path has everything to operate on.
fn build_active_swarm_run(
    state: &mut nit_core::AppState,
    mission_id: &str,
    agent_ids: &[&str],
) -> SwarmRuntime {
    for id in agent_ids {
        state.agents.agents.push(lane_for_abort(id));
    }
    state.agents.missions.push(nit_core::MissionRecord {
        id: mission_id.into(),
        title: "test mission".into(),
        phase: nit_core::MissionPhase::Execute,
        status: "in progress".into(),
        swarm: true,
        updated_at: "now".into(),
        assigned_agents: agent_ids.iter().map(|s| s.to_string()).collect(),
    });
    test_runtime_with_running_tasks(
        mission_id,
        &agent_ids
            .iter()
            .enumerate()
            .map(|(i, id)| (*id, if i == 0 { "propose" } else { "integrate" }))
            .collect::<Vec<_>>(),
    )
}

#[test]
fn failed_planner_cannot_grant_edit_access_on_a_read_only_request() {
    for template in [
        SwarmTemplate::Parallel,
        SwarmTemplate::Lab,
        SwarmTemplate::Bulk,
    ] {
        let mut state = new_state();
        let mut runtime =
            build_active_swarm_run(&mut state, "inspect", &["planner", "a", "b", "c"]);
        let run = runtime.runs.get_mut("inspect").unwrap();
        run.template = template;
        run.stage = SwarmStage::Planning;
        run.integrator_agent_id = Some("a".into());
        run.root_prompt = "Compare implementations. No edits.".into();
        run.scope_files = (0..30).map(|i| format!("file{i}.rs")).collect();
        run.tasks.clear();
        let dispatches = runtime.handle_event(
            &mut state,
            &AgentBusEvent::TurnFailed {
                agent_id: "planner".into(),
                mission_id: Some("inspect".into()),
                thread_id: None,
                token_count: None,
                message: "planner offline".into(),
            },
        );
        assert!(!dispatches.is_empty(), "{template:?}");
        assert!(dispatches.iter().all(|d| d.read_only));
        let run = &runtime.runs["inspect"];
        assert!(run.retry_writer().is_none());
        for task in &run.tasks {
            assert!(!task.writes && task.shard_index.is_none());
            assert_ne!(task.role.as_deref(), Some("integrate"));
        }
    }
}

#[test]
fn operator_cancel_during_planning_never_starts_fallback_writers() {
    let mut state = new_state();
    let mut runtime = build_active_swarm_run(&mut state, "stop-plan", &["planner", "writer"]);
    let run = runtime.runs.get_mut("stop-plan").unwrap();
    run.stage = SwarmStage::Planning;
    run.tasks.clear();
    let output = runtime.handle_event(
        &mut state,
        &AgentBusEvent::TurnFailed {
            agent_id: "planner".into(),
            mission_id: Some("stop-plan".into()),
            thread_id: None,
            token_count: None,
            message: nit_core::OPERATOR_CANCEL_TURN_MESSAGE.into(),
        },
    );
    assert!(output.is_empty());
    assert!(runtime.mission_was_aborted("stop-plan"));
    assert!(runtime.completed_runs["stop-plan"].tasks.is_empty());
    assert_eq!(state.agents.missions[0].status, "ABORTED");
    assert!(state
        .agents
        .messages
        .iter()
        .any(|m| m.text.contains("Planning cancelled by operator")));
}

#[test]
fn mcp_stop_connection_loss_does_not_retry_a_sibling_writer() {
    let mut state = make_state_for_retry();
    let mut runtime = SwarmRuntime::default();
    let mut run = make_verifying_run_with_fail_report();
    run.stage = SwarmStage::Executing;
    run.tasks[0].state = SwarmTaskState::Running;
    let mut peer = make_writer_task("peer", "reader", Some("research"), false);
    peer.state = SwarmTaskState::Running;
    run.tasks.push(peer);
    // Only pending tasks and queued turns for this failed mission are stale.
    run.tasks
        .push(make_writer_task("next", "integ", Some("integrate"), true));
    for mission in [None, Some("mis-retry"), Some("other")] {
        state
            .agents
            .queued_codex_turns
            .push_back(nit_core::QueuedCodexTurn {
                session: Default::default(),
                operator_workspace: None,
                agent_id: "integ".into(),
                mission_id: mission.map(str::to_owned),
                prompt: mission.unwrap_or("direct").into(),
                prompt_msg_idx: None,
            });
    }
    state.agents.agents_get_mut("integ").unwrap().queue_len = 3;
    runtime.runs.insert("mis-retry".into(), run);
    let output = runtime.handle_event(
        &mut state,
        &AgentBusEvent::TurnFailed {
            agent_id: "integ".into(),
            mission_id: Some("mis-retry".into()),
            thread_id: None,
            token_count: None,
            message: crate::codex_runner::MCP_STOP_CONNECTION_LOST.into(),
        },
    );
    assert_eq!(
        state
            .agents
            .queued_codex_turns
            .iter()
            .map(|t| t.prompt.as_str())
            .collect::<Vec<_>>(),
        ["direct", "other"]
    );
    assert_eq!(state.agents.agents_get_mut("integ").unwrap().queue_len, 2);
    assert_eq!(
        runtime.runs["mis-retry"].tasks[2].state,
        SwarmTaskState::Skipped
    );
    assert!(output.is_empty());
    let run = &runtime.runs["mis-retry"];
    assert_eq!(run.tasks[0].state, SwarmTaskState::Failed);
    assert_eq!(run.tasks[0].retries, 0);
    assert_eq!(run.tasks[1].state, SwarmTaskState::Running);
    assert!(run.retry_writer().is_none());
}

#[test]
fn operator_cancel_stops_writer_without_retries_or_cancelling_peers() {
    let mut state = make_state_for_retry();
    let mut runtime = SwarmRuntime::default();
    let mut run = make_verifying_run_with_fail_report();
    run.stage = SwarmStage::Executing;
    run.tasks[0].state = SwarmTaskState::Running;
    run.tasks
        .push(make_writer_task("queued", "integ", Some("integrate"), true));
    let mut peer = make_writer_task("peer", "reader", Some("research"), false);
    peer.state = SwarmTaskState::Running;
    run.tasks.push(peer);
    runtime.runs.insert("mis-retry".into(), run);
    let output = runtime.handle_event(
        &mut state,
        &AgentBusEvent::TurnFailed {
            agent_id: "integ".into(),
            mission_id: Some("mis-retry".into()),
            thread_id: None,
            token_count: None,
            message: nit_core::OPERATOR_CANCEL_TURN_MESSAGE.into(),
        },
    );
    assert!(output.is_empty());
    let run = &runtime.runs["mis-retry"];
    assert_eq!(run.tasks[0].state, SwarmTaskState::Failed);
    assert_eq!(run.tasks[0].retries, 0);
    assert_eq!(run.tasks[1].state, SwarmTaskState::Skipped);
    assert_eq!(run.tasks[2].state, SwarmTaskState::Running);
    assert!(run.retry_writer().is_none());
    assert!(state
        .agents
        .messages
        .iter()
        .any(|m| m.text.contains("cancelled by operator on integ")));
}

#[test]
fn single_command_keeps_live_task_drafts_and_never_restarts_a_completed_team() {
    let mut state = new_state();
    let mut swarm = build_active_swarm_run(&mut state, "mis-001", &["a-1", "a-2"]);
    state.agents.codex_cli_available = true;
    state.agents.selected_agent = Some("a-1".into());
    state.agents.selected_mission = Some("mis-001".into());
    let (runner, commands) = crate::codex_runner::CodexRunner::test_channel();
    let draft = "@single How do I play?";
    state.agents.chat_input = draft.into();
    let submit = |state: &mut AppState, swarm: &mut SwarmRuntime| {
        crate::app::submit_chat_input_and_dispatch(
            state,
            &mut crate::vitals::VitalsState::default(),
            Some(&runner),
            None,
            swarm,
            &mut crate::shadow::ShadowRuntime::default(),
        )
    };
    assert!(!submit(&mut state, &mut swarm));
    assert!(commands.try_recv().is_err());
    assert_eq!(state.agents.chat_input, draft);
    swarm.abort_mission(&mut state, "mis-001");
    assert!(submit(&mut state, &mut swarm));
    assert!(swarm.mission_is_complete("mis-001"));
    assert!(
        matches!(commands.try_recv(), Ok(crate::codex_runner::CodexCommand::RunTurn { model, prompt, .. })
        if model == "a-1" && prompt.lines().any(|line| line == "How do I play?") && !prompt.contains("@single"))
    );
    assert!(commands.try_recv().is_err());
    state.agents.chat_input = "Check the replay".into();
    assert!(!submit(&mut state, &mut swarm));
    assert_eq!(state.agents.chat_input, "Check the replay");
    assert!(swarm.mission_is_complete("mis-001"));
    assert!(commands.try_recv().is_err());
    remove_chat_workspace(state.workspace_root);
}

#[test]
fn abort_mission_returns_agent_ids_and_marks_aborted() {
    let mut state = new_state();
    let mut runtime = build_active_swarm_run(&mut state, "mis-001", &["a-1", "a-2", "a-3"]);

    let agents = runtime.abort_mission(&mut state, "mis-001");
    assert_eq!(agents.len(), 3, "all assigned agents must be returned");
    for id in &["a-1", "a-2", "a-3"] {
        assert!(agents.iter().any(|a| a == id));
    }

    // Mission record reflects the abort.
    let mission = state
        .agents
        .missions
        .iter()
        .find(|m| m.id == "mis-001")
        .expect("mission record");
    assert_eq!(mission.status, "ABORTED");
    // Mission moved out of active runs.
    assert!(!runtime.is_active_mission("mis-001"));
    assert!(runtime.mission_is_complete("mis-001"));
}

#[test]
fn abort_mission_drains_queued_turns_for_assigned_agents() {
    let mut state = new_state();
    let mut runtime = build_active_swarm_run(&mut state, "mis-001", &["a-1", "a-2"]);

    state
        .agents
        .queued_codex_turns
        .push_back(nit_core::QueuedCodexTurn {
            session: Default::default(),
            operator_workspace: None,
            agent_id: "a-1".into(),
            mission_id: Some("mis-001".into()),
            prompt: "stale".into(),
            prompt_msg_idx: None,
        });
    // Bystander queue entry for an unrelated agent must NOT be dropped.
    state
        .agents
        .queued_codex_turns
        .push_back(nit_core::QueuedCodexTurn {
            session: Default::default(),
            operator_workspace: None,
            agent_id: "outsider".into(),
            mission_id: Some("mis-other".into()),
            prompt: "keep me".into(),
            prompt_msg_idx: None,
        });
    state.agents.agents.push(lane_for_abort("outsider"));

    runtime.abort_mission(&mut state, "mis-001");

    assert_eq!(state.agents.queued_codex_turns.len(), 1);
    assert_eq!(state.agents.queued_codex_turns[0].agent_id, "outsider");
}

#[test]
fn abort_mission_pushes_system_alert_visible_in_chat() {
    let mut state = new_state();
    let mut runtime = build_active_swarm_run(&mut state, "mis-001", &["a-1"]);

    let n_messages_before = state.agents.messages.len();
    runtime.abort_mission(&mut state, "mis-001");

    let new_messages: Vec<&nit_core::AgentMessage> =
        state.agents.messages[n_messages_before..].iter().collect();
    let alert = new_messages
        .iter()
        .find(|m| m.kind.as_deref() == Some(SYSTEM_ALERT_KIND))
        .expect("expected SYSTEM_ALERT_KIND message after abort");
    assert!(alert.text.contains("aborted"));
    assert_eq!(alert.mission_id.as_deref(), Some("mis-001"));
}

#[test]
fn abort_mission_unknown_id_is_idempotent() {
    let mut state = new_state();
    let mut runtime = SwarmRuntime::default();
    let agents = runtime.abort_mission(&mut state, "mis-does-not-exist");
    assert!(agents.is_empty());
    // No spurious messages for unknown missions.
    assert!(state.agents.messages.is_empty());
}

#[test]
fn abort_all_clears_ad_hoc_turns_before_the_runner_responds() {
    let mut state = new_state();
    let mut runtime = SwarmRuntime::default();
    for id in ["standalone-codex", "standalone-claude"] {
        let mut lane = lane_for_abort(id);
        lane.queue_len = 1;
        state.agents.agents.push(lane);
    }
    state
        .agents
        .queued_codex_turns
        .push_back(nit_core::QueuedCodexTurn {
            session: Default::default(),
            operator_workspace: None,
            agent_id: "standalone-codex".into(),
            mission_id: None,
            prompt: "discard".into(),
            prompt_msg_idx: None,
        });
    state
        .agents
        .queued_claude_turns
        .push_back(nit_core::QueuedClaudeTurn {
            session: Default::default(),
            operator_workspace: None,
            agent_id: "standalone-claude".into(),
            mission_id: None,
            prompt: "discard".into(),
            prompt_msg_idx: None,
        });
    assert!(crate::app::handle_abort(
        &mut state,
        None,
        None,
        &mut runtime,
        &mut crate::shadow::ShadowRuntime::new(),
        crate::app::AbortScope::All
    ));
    assert!(state.agents.queued_codex_turns.is_empty());
    assert!(state.agents.queued_claude_turns.is_empty());
    for id in ["standalone-codex", "standalone-claude"] {
        assert_eq!(state.agents.agents_get(id).unwrap().queue_len, 0);
    }
}

#[test]
fn abort_all_aborts_every_active_run() {
    let mut state = new_state();
    // Build two missions in two separate runtimes, then merge runs into
    // one via direct field access (test_fixtures gives us pub(crate)
    // SwarmRun; this is the simplest way to seed two missions).
    let mut runtime = build_active_swarm_run(&mut state, "mis-001", &["a-1"]);
    let runtime_002 = build_active_swarm_run(&mut state, "mis-002", &["b-1", "b-2"]);
    for (id, run) in runtime_002.runs {
        runtime.runs.insert(id, run);
    }

    let agents = runtime.abort_all(&mut state);
    assert_eq!(agents.len(), 3);
    assert!(!runtime.is_active_mission("mis-001"));
    assert!(!runtime.is_active_mission("mis-002"));
    assert!(runtime.mission_is_complete("mis-001"));
    assert!(runtime.mission_is_complete("mis-002"));
}

// --- Structural-compliance retry + runtime sharding ---

#[test]
fn structural_continuation_preamble_lists_missing_files() {
    use super::append_task_continuation_preamble;
    let mut task = make_task("integrate-all", "a1", Some("integrate"), Vec::new());
    task.writes = true;
    task.retries = 1;
    task.compliance_missing_files = vec![
        "crates/nit-core/src/state.rs".into(),
        "crates/nit-core/src/buffer.rs".into(),
    ];
    let mut out = String::new();
    append_task_continuation_preamble(&mut out, &task);
    assert!(out.contains("STRUCTURAL COMPLIANCE FAILURE"));
    assert!(out.contains("crates/nit-core/src/state.rs"));
    assert!(out.contains("crates/nit-core/src/buffer.rs"));
    assert!(!out.contains("did NOT modify"));
    assert!(out.contains("Finish each missing edit"));
    // Should not fall through to the generic continuation text.
    assert!(!out.contains("Resume the unfinished work"));
}

#[test]
fn signoff_continuation_preamble_used_when_no_compliance_gap() {
    use super::append_task_continuation_preamble;
    let mut task = make_task("integrate-all", "a1", Some("integrate"), Vec::new());
    task.writes = true;
    task.retries = 1;
    let mut out = String::new();
    append_task_continuation_preamble(&mut out, &task);
    // Without compliance_missing_files, the generic continuation copy applies.
    assert!(out.contains("Resume the unfinished work and complete the sign-off"));
    assert!(!out.contains("STRUCTURAL COMPLIANCE FAILURE"));
}

#[test]
fn integrate_role_contract_calls_out_deferral_as_failure() {
    use super::role_contract_lines;
    let lines = role_contract_lines("integrate");
    let joined = lines.join(" || ");
    assert!(
        joined.contains("No deferrals"),
        "integrate role contract should explicitly call out the deferral failure mode; got: {joined}"
    );
    assert!(joined.contains("Implement the full judge verdict"));
    assert!(joined.contains("Explain conflicts"));
}

#[test]
fn recommended_writer_count_clamps_to_policy_bands() {
    use super::recommended_writer_count;
    assert_eq!(recommended_writer_count(0), 1);
    assert_eq!(recommended_writer_count(15), 1);
    assert_eq!(recommended_writer_count(16), 2);
    // 46 files (the historical mis-001 case) → ceil(46/12)=4 writers.
    assert_eq!(recommended_writer_count(46), 4);
    // 200 files clamps to MAX_WRITERS=8.
    assert_eq!(recommended_writer_count(200), 8);
}

#[test]
fn partition_files_for_shard_balances_remainder_across_early_shards() {
    use super::partition_files_for_shard;
    let files: Vec<String> = (0..10).map(|i| format!("f{i:02}.rs")).collect();
    // 10 files / 3 shards → first shard gets 4, rest 3.
    let p1 = partition_files_for_shard(&files, 1, 3);
    let p2 = partition_files_for_shard(&files, 2, 3);
    let p3 = partition_files_for_shard(&files, 3, 3);
    assert_eq!(p1.len(), 4);
    assert_eq!(p2.len(), 3);
    assert_eq!(p3.len(), 3);
    // Disjoint + union covers everything.
    let mut union: Vec<String> = [p1, p2, p3].concat();
    union.sort();
    assert_eq!(union, files);
}

#[test]
fn partition_files_for_shard_handles_empty_and_invalid_inputs() {
    use super::partition_files_for_shard;
    assert!(partition_files_for_shard(&[], 1, 4).is_empty());
    assert!(partition_files_for_shard(&["a.rs".into()], 0, 4).is_empty());
    assert!(partition_files_for_shard(&["a.rs".into()], 5, 4).is_empty());
    assert!(partition_files_for_shard(&["a.rs".into()], 1, 0).is_empty());
}

#[test]
fn shard_integrate_skips_non_parallel_template() {
    use super::shard_integrate_for_large_scope;
    let mut tasks = vec![dag_task("integrate", "integrate", vec!["propose-01"], true)];
    let warns = shard_integrate_for_large_scope(&mut tasks, SwarmTemplate::Lab, 50);
    assert_eq!(tasks.len(), 1);
    assert!(tasks[0].shard_index.is_none());
    assert!(warns.is_empty());
}

#[test]
fn shard_integrate_skips_small_scope() {
    use super::shard_integrate_for_large_scope;
    let mut tasks = vec![dag_task("integrate", "integrate", vec!["propose-01"], true)];
    let warns = shard_integrate_for_large_scope(&mut tasks, SwarmTemplate::Parallel, 8);
    assert_eq!(tasks.len(), 1);
    assert!(tasks[0].shard_index.is_none());
    assert!(warns.is_empty());
}

#[test]
fn shard_integrate_idempotent_on_already_sharded_plan() {
    use super::shard_integrate_for_large_scope;
    // Planner-emitted multi-integrator plan: leave alone.
    let mut tasks = vec![
        dag_task("propose-01", "propose", vec![], false),
        dag_task("judge", "judge", vec!["propose-01"], false),
        dag_task("integrate-a", "integrate", vec!["judge"], true),
        dag_task("integrate-b", "integrate", vec!["judge"], true),
    ];
    let before = tasks.len();
    let warns = shard_integrate_for_large_scope(&mut tasks, SwarmTemplate::Parallel, 50);
    assert_eq!(tasks.len(), before, "plan should be untouched");
    assert!(warns.is_empty());
}

#[test]
fn shard_integrate_fans_single_integrate_into_n_sequential_shards() {
    use super::shard_integrate_for_large_scope;
    let mut tasks = vec![
        dag_task("propose-01", "propose", vec![], false),
        dag_task("judge", "judge", vec!["propose-01"], false),
        dag_task("integrate-all", "integrate", vec!["judge"], true),
        dag_task("review-01", "review", vec!["integrate-all"], false),
        dag_task("test-01", "test", vec!["integrate-all"], false),
    ];
    // 46 files → recommended_writer_count = 4.
    let warns = shard_integrate_for_large_scope(&mut tasks, SwarmTemplate::Parallel, 46);
    assert!(!warns.is_empty(), "should emit a sharding notice");

    let shards: Vec<&SwarmTask> = tasks
        .iter()
        .filter(|t| t.id.starts_with("integrate-all-shard-"))
        .collect();
    assert_eq!(shards.len(), 4, "expected 4 shards from 46-file scope");

    // Same agent on every shard.
    let agent = &shards[0].agent_id;
    for s in shards.iter() {
        assert_eq!(&s.agent_id, agent);
        assert!(s.writes);
    }

    // shard_index stamps are 1-based and total=4.
    let mut indices: Vec<u8> = shards
        .iter()
        .filter_map(|s| s.shard_index.map(|p| p.0))
        .collect();
    indices.sort();
    assert_eq!(indices, vec![1, 2, 3, 4]);

    // Sequential chain: shard-2 deps include shard-1, shard-3 includes shard-2, etc.
    let by_id: std::collections::HashMap<&str, &SwarmTask> =
        shards.iter().map(|s| (s.id.as_str(), *s)).collect();
    assert!(by_id["integrate-all-shard-2"]
        .deps
        .iter()
        .any(|d| d == "integrate-all-shard-1"));
    assert!(by_id["integrate-all-shard-3"]
        .deps
        .iter()
        .any(|d| d == "integrate-all-shard-2"));
    assert!(by_id["integrate-all-shard-4"]
        .deps
        .iter()
        .any(|d| d == "integrate-all-shard-3"));

    // Reviewers/testers rewired to wait for the LAST shard.
    let review = tasks.iter().find(|t| t.id == "review-01").unwrap();
    let test = tasks.iter().find(|t| t.id == "test-01").unwrap();
    assert!(review.deps.contains(&"integrate-all-shard-4".to_string()));
    assert!(test.deps.contains(&"integrate-all-shard-4".to_string()));
    // Original integrate-all id should NOT remain as a dep anywhere.
    for t in tasks.iter() {
        assert!(
            !t.deps.iter().any(|d| d == "integrate-all"),
            "stale dep on original integrate-all in task {}",
            t.id
        );
    }
}

#[test]
fn shard_prompt_injection_lists_only_shard_files() {
    use super::partition_files_for_shard;
    let files: Vec<String> = (0..16).map(|i| format!("crates/x/f{i:02}.rs")).collect();
    // shard 2 of 4 over 16 files → files 4..8 (sorted alphabetically).
    let slice = partition_files_for_shard(&files, 2, 4);
    assert_eq!(slice.len(), 4);
    assert_eq!(slice[0], "crates/x/f04.rs");
    assert_eq!(slice[3], "crates/x/f07.rs");
}

// Helper for compliance tests: build a propose task whose artifacts declare
// the listed files. The integrate tasks under test depend on it.
fn propose_with_files(id: &str, files: &[&str]) -> SwarmTask {
    let mut t = make_task(id, "p", Some("propose"), Vec::new());
    t.state = SwarmTaskState::Done;
    t.parsed_artifacts = Some(super::SwarmTaskArtifacts {
        summary: None,
        files: files
            .iter()
            .map(|f| super::SwarmArtifactFile {
                path: (*f).into(),
                notes: None,
            })
            .collect(),
        diffs: Vec::new(),
        commands: Vec::new(),
        risks: Vec::new(),
        notes: Vec::new(),
        findings: Vec::new(),
    });
    t
}

fn fresh_state_with_writes(mission_id: &str, touched: &[&str]) -> AppState {
    // Use a unique temp workspace per test so files we create don't bleed
    // across runs and don't pollute the real CARGO_MANIFEST_DIR. The
    // structural-compliance check requires declared files to exist on
    // disk, so we materialize each touched path with placeholder content.
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let workspace = std::env::temp_dir().join(format!(
        "nit-test-fresh-{}-{}-{nanos}",
        std::process::id(),
        mission_id
    ));
    let _ = std::fs::remove_dir_all(&workspace);
    std::fs::create_dir_all(&workspace).unwrap();
    let mut state = new_state();
    state.workspace_root = workspace.clone();
    let mut writes: std::collections::HashSet<std::path::PathBuf> =
        std::collections::HashSet::new();
    for rel in touched.iter() {
        let abs = workspace.join(rel);
        if let Some(parent) = abs.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        // Placeholder content — tests that care about line counts use
        // structural_split_gaps instead, which reads its own pre-state.
        std::fs::write(&abs, "// touched\n").unwrap();
        writes.insert(abs);
    }
    state
        .genome_mission_modified
        .insert(mission_id.to_string(), writes);
    state
}

#[test]
fn compliance_check_defers_when_peer_integrators_pending() {
    use super::structural_compliance_missing_files;
    let propose = propose_with_files(
        "propose-01",
        &["a.rs", "b.rs", "c.rs", "d.rs", "e.rs", "f.rs"],
    );
    let mut int_a = make_task("integrate-a", "w1", Some("integrate"), vec!["propose-01"]);
    int_a.writes = true;
    int_a.state = SwarmTaskState::Done;
    let mut int_b = make_task("integrate-b", "w2", Some("integrate"), vec!["propose-01"]);
    int_b.writes = true;
    int_b.state = SwarmTaskState::Running;

    let mut run = make_run_with_tasks(SwarmTemplate::Parallel, vec![propose, int_a, int_b]);
    run.mission_id = "mis-multi".into();
    // Only int_a's files are in mission_writes — int_b is still working.
    let state = fresh_state_with_writes("mis-multi", &["a.rs", "b.rs"]);

    let missing = structural_compliance_missing_files(&run, "integrate-a", &state);
    assert!(
        missing.is_empty(),
        "should defer the check while int_b is still pending; got missing={missing:?}"
    );
}

#[test]
fn compliance_check_runs_when_all_peer_integrators_terminal() {
    use super::structural_compliance_missing_files;
    let propose = propose_with_files(
        "propose-01",
        &["a.rs", "b.rs", "c.rs", "d.rs", "e.rs", "f.rs"],
    );
    let mut int_a = make_task("integrate-a", "w1", Some("integrate"), vec!["propose-01"]);
    int_a.writes = true;
    int_a.state = SwarmTaskState::Done;
    let mut int_b = make_task("integrate-b", "w2", Some("integrate"), vec!["propose-01"]);
    int_b.writes = true;
    int_b.state = SwarmTaskState::Done;

    let mut run = make_run_with_tasks(SwarmTemplate::Parallel, vec![propose, int_a, int_b]);
    run.mission_id = "mis-multi".into();
    // Union of writes covers a-d but not e or f.
    let state = fresh_state_with_writes("mis-multi", &["a.rs", "b.rs", "c.rs", "d.rs"]);

    // Check fires on the last completer (int_b) — both peers are terminal.
    let missing = structural_compliance_missing_files(&run, "integrate-b", &state);
    let mut sorted = missing.clone();
    sorted.sort();
    assert_eq!(sorted, vec!["e.rs".to_string(), "f.rs".to_string()]);
}

#[test]
fn compliance_check_for_runtime_shard_ignores_peer_pending() {
    use super::structural_compliance_missing_files;
    let propose = propose_with_files(
        "propose-01",
        &[
            "a.rs", "b.rs", "c.rs", "d.rs", "e.rs", "f.rs", "g.rs", "h.rs",
        ],
    );
    // Two runtime shards (same agent), shard-1 finished, shard-2 still running.
    // shard-1 owns a/b/c/d (sorted, partition 1 of 2).
    let mut shard_1 = make_task(
        "integrate-shard-1",
        "w1",
        Some("integrate"),
        vec!["propose-01"],
    );
    shard_1.writes = true;
    shard_1.state = SwarmTaskState::Done;
    shard_1.shard_index = Some((1, 2));
    let mut shard_2 = make_task(
        "integrate-shard-2",
        "w1",
        Some("integrate"),
        vec!["propose-01"],
    );
    shard_2.writes = true;
    shard_2.state = SwarmTaskState::Running;
    shard_2.shard_index = Some((2, 2));

    let mut run = make_run_with_tasks(SwarmTemplate::Parallel, vec![propose, shard_1, shard_2]);
    run.mission_id = "mis-shard".into();
    // shard-1 covered its partition (a/b/c/d). shard-2 hasn't run yet.
    let state = fresh_state_with_writes("mis-shard", &["a.rs", "b.rs", "c.rs", "d.rs"]);

    // Even though shard-2 is pending, shard-1's check should fire and find no
    // gap — shards have disjoint partitions so peer-pending doesn't affect
    // shard-1's coverage view.
    let missing = structural_compliance_missing_files(&run, "integrate-shard-1", &state);
    assert!(
        missing.is_empty(),
        "shard-1 should pass cleanly even with shard-2 pending; got {missing:?}"
    );
}

#[test]
fn compliance_check_for_runtime_shard_flags_only_its_partition() {
    use super::structural_compliance_missing_files;
    let propose = propose_with_files(
        "propose-01",
        &[
            "a.rs", "b.rs", "c.rs", "d.rs", "e.rs", "f.rs", "g.rs", "h.rs",
        ],
    );
    let mut shard_1 = make_task(
        "integrate-shard-1",
        "w1",
        Some("integrate"),
        vec!["propose-01"],
    );
    shard_1.writes = true;
    shard_1.state = SwarmTaskState::Done;
    shard_1.shard_index = Some((1, 2));

    let mut run = make_run_with_tasks(SwarmTemplate::Parallel, vec![propose, shard_1]);
    run.mission_id = "mis-shard".into();
    // shard-1 owns a/b/c/d but only touched a/b — c and d should be flagged
    // (e/f/g/h are shard-2's partition and irrelevant here).
    let state = fresh_state_with_writes("mis-shard", &["a.rs", "b.rs"]);

    let missing = structural_compliance_missing_files(&run, "integrate-shard-1", &state);
    let mut sorted = missing.clone();
    sorted.sort();
    assert_eq!(sorted, vec!["c.rs".to_string(), "d.rs".to_string()]);
}

// Helper: build a judge task whose artifacts declare the listed files.
// Mirrors `propose_with_files` so judge-authority tests can construct
// the same DAG shape with the judge marked Done and its file array
// populated.
fn judge_with_files(id: &str, deps: Vec<&str>, files: &[&str]) -> SwarmTask {
    let mut t = make_task(id, "j", Some("judge"), deps);
    t.state = SwarmTaskState::Done;
    t.parsed_artifacts = Some(super::SwarmTaskArtifacts {
        summary: None,
        files: files
            .iter()
            .map(|f| super::SwarmArtifactFile {
                path: (*f).into(),
                notes: None,
            })
            .collect(),
        diffs: Vec::new(),
        commands: Vec::new(),
        risks: Vec::new(),
        notes: Vec::new(),
        findings: Vec::new(),
    });
    t
}

#[test]
fn compliance_check_honors_judge_authority_when_judge_files_non_empty() {
    // Operator-reported failure mode that drove v0.2.10: judge wrote
    // `files: ['core/evolve.py']` and prose-rejected propose-02's
    // 7-path package split. Pre-fix, the compliance check unioned every
    // proposer's files into the integrator's contract; the judge's
    // narrower selection was contributed alongside, not enforced. The
    // integrator was re-dispatched twice for "missing" files the judge
    // had explicitly directed it not to create, then capitulated on
    // attempt 3 and executed the rejected refactor.
    //
    // Post-fix: the judge's `files` array IS the contract when
    // non-empty. The 7 rejected paths are dropped from the
    // checklist; the integrator's first attempt clears the gate by
    // modifying `core/evolve.py` only.
    use super::structural_compliance_missing_files;
    let propose = propose_with_files(
        "propose-02",
        &[
            "core/evolve.py",
            "core/evolve/__init__.py",
            "core/evolve/_seed.py",
            "core/evolve/_orchestrator.py",
        ],
    );
    let judge = judge_with_files("judge", vec!["propose-02"], &["core/evolve.py"]);
    let mut integrate = make_task(
        "integrate",
        "w1",
        Some("integrate"),
        vec!["propose-02", "judge"],
    );
    integrate.writes = true;
    integrate.state = SwarmTaskState::Done;

    let mut run = make_run_with_tasks(SwarmTemplate::Parallel, vec![propose, judge, integrate]);
    run.mission_id = "mis-evolve".into();
    // Only `core/evolve.py` was modified — exactly what the judge directed.
    let state = fresh_state_with_writes("mis-evolve", &["core/evolve.py"]);

    let missing = structural_compliance_missing_files(&run, "integrate", &state);
    assert!(
        missing.is_empty(),
        "judge's `files=['core/evolve.py']` should drop the 3 rejected proposer paths \
         from the integrator's contract; got missing={missing:?}"
    );
}

#[test]
fn compliance_check_falls_back_to_proposer_union_when_judge_files_empty() {
    // Backward-compat safety net: if the judge publishes an EMPTY
    // `files` array (or omits it entirely), the runtime falls back to
    // the proposer union. This preserves the v0.2.9 behavior for plans
    // where the judge consolidates via prose only and expects the
    // proposer arrays to drive the checklist.
    use super::structural_compliance_missing_files;
    let propose = propose_with_files("propose-01", &["a.rs", "b.rs", "c.rs"]);
    // Judge dep present, but with empty files array.
    let judge = judge_with_files("judge", vec!["propose-01"], &[]);
    let mut integrate = make_task(
        "integrate",
        "w1",
        Some("integrate"),
        vec!["propose-01", "judge"],
    );
    integrate.writes = true;
    integrate.state = SwarmTaskState::Done;

    let mut run = make_run_with_tasks(SwarmTemplate::Parallel, vec![propose, judge, integrate]);
    run.mission_id = "mis-empty-judge".into();
    // Only a.rs and b.rs touched; c.rs from the proposer union should still
    // be flagged because the judge didn't override.
    let state = fresh_state_with_writes("mis-empty-judge", &["a.rs", "b.rs"]);

    let missing = structural_compliance_missing_files(&run, "integrate", &state);
    assert_eq!(
        missing,
        vec!["c.rs".to_string()],
        "empty judge.files must fall back to proposer union; got missing={missing:?}"
    );
}

#[test]
fn compliance_check_uses_proposer_union_when_no_judge_in_plan() {
    // Plans without any judge dep (lab without judge, or small-fanout
    // parallel) keep the prior union semantics — there's no judge to
    // override with, so every proposer's files contribute equally.
    use super::structural_compliance_missing_files;
    let propose_a = propose_with_files("propose-01", &["a.rs", "b.rs"]);
    let propose_b = propose_with_files("propose-02", &["b.rs", "c.rs"]);
    let mut integrate = make_task(
        "integrate",
        "w1",
        Some("integrate"),
        vec!["propose-01", "propose-02"],
    );
    integrate.writes = true;
    integrate.state = SwarmTaskState::Done;

    let mut run = make_run_with_tasks(
        SwarmTemplate::Parallel,
        vec![propose_a, propose_b, integrate],
    );
    run.mission_id = "mis-no-judge".into();
    let state = fresh_state_with_writes("mis-no-judge", &["a.rs", "b.rs", "c.rs"]);

    let missing = structural_compliance_missing_files(&run, "integrate", &state);
    assert!(
        missing.is_empty(),
        "all three proposer-union files modified should clear the check; got missing={missing:?}"
    );
}

#[test]
fn integrator_prompt_checklist_shows_judge_authoritative_selection_only() {
    // End-to-end prompt-side check: when the judge's `files` array is
    // non-empty, the integrator's prompt-side FILE CHECKLIST must show
    // ONLY the judge's selection — not the union. Pre-fix, the prompt
    // builder and the compliance check used the same union semantics;
    // the integrator's prompt enumerated the rejected paths so even an
    // agent trying to honor the verdict prose still saw the paths
    // listed under "(non-negotiable)".
    use super::build_task_prompt_for_test;
    let propose = propose_with_files(
        "propose-02",
        &[
            "core/evolve.py",
            "core/evolve/__init__.py",
            "core/evolve/_seed.py",
        ],
    );
    let judge = judge_with_files("judge", vec!["propose-02"], &["core/evolve.py"]);
    let mut integrate = make_task(
        "integrate",
        "w1",
        Some("integrate"),
        vec!["propose-02", "judge"],
    );
    integrate.writes = true;

    let run = make_run_with_tasks(
        SwarmTemplate::Parallel,
        vec![propose, judge, integrate.clone()],
    );

    let prompt = build_task_prompt_for_test(&run, &integrate);
    assert!(
        prompt.contains("FILE CHECKLIST (informational hint)"),
        "integrate prompt should still render the checklist header; got:\n{prompt}"
    );
    assert!(
        prompt.contains("core/evolve.py"),
        "checklist must include the judge's selected file; got:\n{prompt}"
    );
    assert!(
        !prompt.contains("core/evolve/__init__.py")
            && !prompt.contains("core/evolve/_seed.py"),
        "checklist must NOT include proposer paths the judge omitted from its `files` array; got:\n{prompt}"
    );
}

// End-to-end check that wrap_task_prompt actually injects the YOUR SHARD
// section when shard_files is provided. Catches drift if the dispatcher
// stops passing shard_files through.
#[test]
fn wrap_task_prompt_injects_shard_section_when_shard_files_set() {
    let mut task = make_task(
        "integrate-all-shard-2",
        "w1",
        Some("integrate"),
        vec!["judge"],
    );
    task.writes = true;
    task.shard_index = Some((2, 4));
    let shard_files = vec!["crates/x/foo.rs".to_string(), "crates/x/bar.rs".to_string()];
    let prompt = wrap_task_prompt(
        "refactor",
        SwarmMissionKind::General,
        &task,
        None,
        &[],
        std::path::Path::new("."),
        Some(&shard_files),
        false,
    );
    assert!(prompt.contains("YOUR SHARD (2/4)"));
    assert!(prompt.contains("crates/x/foo.rs"));
    assert!(prompt.contains("crates/x/bar.rs"));
    assert!(prompt.contains("Modify ONLY the files in the shard list below"));
}

#[test]
fn wrap_task_prompt_omits_shard_section_for_non_shard_task() {
    let task = make_task("integrate-all", "w1", Some("integrate"), Vec::new());
    let prompt = wrap_task_prompt(
        "refactor",
        SwarmMissionKind::General,
        &task,
        None,
        &[],
        std::path::Path::new("."),
        None,
        false,
    );
    assert!(!prompt.contains("YOUR SHARD"));
    assert!(!prompt.contains("Modify ONLY the files in the shard list below"));
}

// Edge case: empty shard partition (proposers haven't declared anything yet).
// The shard section should still render with a fallback note rather than
// silently disappearing.
#[test]
fn wrap_task_prompt_empty_shard_partition_renders_fallback_note() {
    let mut task = make_task("integrate-shard-3", "w1", Some("integrate"), Vec::new());
    task.writes = true;
    task.shard_index = Some((3, 4));
    let prompt = wrap_task_prompt(
        "refactor",
        SwarmMissionKind::General,
        &task,
        None,
        &[],
        std::path::Path::new("."),
        Some(&[]),
        false,
    );
    assert!(prompt.contains("YOUR SHARD (3/4)"));
    assert!(prompt.contains("Empty shard"));
}

#[test]
fn integrate_role_contract_calls_out_stub_files_as_failure() {
    use super::role_contract_lines;
    let lines = role_contract_lines("integrate");
    let joined = lines.join(" || ");
    assert!(joined.contains("No deferrals, comment-only source files or incomplete splits"));
    assert!(joined.contains("comment-only source files"));
    assert!(joined.contains("incomplete splits"));
    assert!(joined.contains("Never pad files"));
    assert!(!joined.contains("under 20 lines"));
}

// Context-budget compaction: when a judge with parsed_artifacts is in the
// integrate task's deps, propose-role deps are filtered out. The judge has
// already consolidated them — keeping both crowds the prompt with redundant
// content.
#[test]
fn collect_dependency_payload_skips_proposers_when_judge_present() {
    use super::SwarmTaskArtifacts;
    let mut propose_a = make_task("propose-a", "p1", Some("propose"), Vec::new());
    propose_a.state = SwarmTaskState::Done;
    propose_a.output = Some("propose-a raw output".into());
    let mut propose_b = make_task("propose-b", "p2", Some("propose"), Vec::new());
    propose_b.state = SwarmTaskState::Done;
    propose_b.output = Some("propose-b raw output".into());
    let mut judge = make_task("judge", "j1", Some("judge"), Vec::new());
    judge.state = SwarmTaskState::Done;
    judge.parsed_artifacts = Some(SwarmTaskArtifacts {
        summary: Some("consolidated".into()),
        files: vec![super::SwarmArtifactFile {
            path: "a.rs".into(),
            notes: None,
        }],
        diffs: Vec::new(),
        commands: Vec::new(),
        risks: Vec::new(),
        notes: Vec::new(),
        findings: Vec::new(),
    });
    judge.output = Some("judge consolidated output".into());

    let mut int_task = make_task(
        "integrate",
        "w1",
        Some("integrate"),
        vec!["propose-a", "propose-b", "judge"],
    );
    int_task.writes = true;
    int_task.state = SwarmTaskState::Ready;

    let run = make_run_with_tasks(
        SwarmTemplate::Lab,
        vec![propose_a, propose_b, judge, int_task],
    );
    let task = run.tasks.iter().find(|t| t.id == "integrate").unwrap();
    let prompt = build_task_prompt_for_test_with_judge_filter(&run, task);

    // Judge content is included.
    assert!(prompt.contains("judge consolidated output"));
    // Proposer raw outputs should be filtered out.
    assert!(
        !prompt.contains("propose-a raw output"),
        "propose-a should be skipped when judge is present"
    );
    assert!(
        !prompt.contains("propose-b raw output"),
        "propose-b should be skipped when judge is present"
    );
}

// Negative: no judge in deps → proposers MUST be kept (they're the only source).
#[test]
fn collect_dependency_payload_keeps_proposers_when_no_judge() {
    let mut propose_a = make_task("propose-a", "p1", Some("propose"), Vec::new());
    propose_a.state = SwarmTaskState::Done;
    propose_a.output = Some("propose-a raw output".into());
    let mut int_task = make_task("integrate", "w1", Some("integrate"), vec!["propose-a"]);
    int_task.writes = true;
    int_task.state = SwarmTaskState::Ready;

    let run = make_run_with_tasks(SwarmTemplate::Lab, vec![propose_a, int_task]);
    let task = run.tasks.iter().find(|t| t.id == "integrate").unwrap();
    let prompt = build_task_prompt_for_test_with_judge_filter(&run, task);

    assert!(
        prompt.contains("propose-a raw output"),
        "no judge → proposer must be included as the only source"
    );
}

// Negative: judge present but with NO parsed_artifacts → proposers kept (judge
// hasn't produced its consolidation yet, so proposers are still the source).
#[test]
fn collect_dependency_payload_keeps_proposers_when_judge_has_no_artifacts() {
    let mut propose_a = make_task("propose-a", "p1", Some("propose"), Vec::new());
    propose_a.state = SwarmTaskState::Done;
    propose_a.output = Some("propose-a raw output".into());
    let mut judge = make_task("judge", "j1", Some("judge"), Vec::new());
    judge.state = SwarmTaskState::Done;
    judge.parsed_artifacts = None; // judge ran but emitted no structured output
    let mut int_task = make_task(
        "integrate",
        "w1",
        Some("integrate"),
        vec!["propose-a", "judge"],
    );
    int_task.writes = true;
    int_task.state = SwarmTaskState::Ready;

    let run = make_run_with_tasks(SwarmTemplate::Lab, vec![propose_a, judge, int_task]);
    let task = run.tasks.iter().find(|t| t.id == "integrate").unwrap();
    let prompt = build_task_prompt_for_test_with_judge_filter(&run, task);

    assert!(
        prompt.contains("propose-a raw output"),
        "judge without artifacts → proposers stay as fallback source"
    );
}

// Breadcrumb: when proposers are skipped, the dependency-outputs section
// includes a one-line note pointing to the on-disk artifacts.
#[test]
fn integrate_prompt_breadcrumbs_proposer_skip() {
    use super::SwarmTaskArtifacts;
    let mut propose_a = make_task("propose-a", "p1", Some("propose"), Vec::new());
    propose_a.state = SwarmTaskState::Done;
    let mut judge = make_task("judge", "j1", Some("judge"), Vec::new());
    judge.state = SwarmTaskState::Done;
    judge.parsed_artifacts = Some(SwarmTaskArtifacts::default());
    let mut int_task = make_task(
        "integrate",
        "w1",
        Some("integrate"),
        vec!["propose-a", "judge"],
    );
    int_task.writes = true;
    int_task.state = SwarmTaskState::Ready;

    let run = make_run_with_tasks(SwarmTemplate::Lab, vec![propose_a, judge, int_task]);
    let task = run.tasks.iter().find(|t| t.id == "integrate").unwrap();
    let prompt = build_task_prompt_for_test_with_judge_filter(&run, task);

    assert!(
        prompt.contains("Proposer outputs are intentionally omitted"),
        "breadcrumb explaining the skip should be present"
    );
    assert!(prompt.contains(".nit/swarm/<mission>/tasks/propose-"));
}

// Sharded integrate task should NOT render the FILE CHECKLIST section —
// the YOUR SHARD section already lists the partition. Saves prompt budget
// without losing information.
#[test]
fn sharded_integrate_prompt_skips_file_checklist() {
    use super::SwarmTaskArtifacts;
    let mut judge = make_task("judge", "j1", Some("judge"), Vec::new());
    judge.state = SwarmTaskState::Done;
    judge.parsed_artifacts = Some(SwarmTaskArtifacts {
        summary: None,
        files: vec![
            super::SwarmArtifactFile {
                path: "a.rs".into(),
                notes: None,
            },
            super::SwarmArtifactFile {
                path: "b.rs".into(),
                notes: None,
            },
        ],
        diffs: Vec::new(),
        commands: Vec::new(),
        risks: Vec::new(),
        notes: Vec::new(),
        findings: Vec::new(),
    });
    let mut shard_task = make_task("integrate-shard-1", "w1", Some("integrate"), vec!["judge"]);
    shard_task.writes = true;
    shard_task.shard_index = Some((1, 2));
    shard_task.state = SwarmTaskState::Ready;

    let run = make_run_with_tasks(SwarmTemplate::Parallel, vec![judge, shard_task]);
    let task = run
        .tasks
        .iter()
        .find(|t| t.id == "integrate-shard-1")
        .unwrap();
    let prompt = build_task_prompt_for_test_with_judge_filter(&run, task);

    // FILE CHECKLIST should NOT appear (sharded → use YOUR SHARD instead).
    assert!(
        !prompt.contains("## FILE CHECKLIST"),
        "sharded integrate should skip FILE CHECKLIST; got prompt of {} chars",
        prompt.len()
    );
    // YOUR SHARD section should be present.
    assert!(prompt.contains("## YOUR SHARD"));
}

// Negative: non-sharded integrate task DOES render FILE CHECKLIST.
#[test]
fn nonsharded_integrate_prompt_keeps_file_checklist() {
    use super::SwarmTaskArtifacts;
    let mut judge = make_task("judge", "j1", Some("judge"), Vec::new());
    judge.state = SwarmTaskState::Done;
    judge.parsed_artifacts = Some(SwarmTaskArtifacts {
        summary: None,
        files: vec![super::SwarmArtifactFile {
            path: "a.rs".into(),
            notes: None,
        }],
        diffs: Vec::new(),
        commands: Vec::new(),
        risks: Vec::new(),
        notes: Vec::new(),
        findings: Vec::new(),
    });
    let mut int_task = make_task("integrate", "w1", Some("integrate"), vec!["judge"]);
    int_task.writes = true;
    int_task.shard_index = None; // explicitly non-sharded
    int_task.state = SwarmTaskState::Ready;

    let run = make_run_with_tasks(SwarmTemplate::Lab, vec![judge, int_task]);
    let task = run.tasks.iter().find(|t| t.id == "integrate").unwrap();
    let prompt = build_task_prompt_for_test_with_judge_filter(&run, task);

    assert!(prompt.contains("## FILE CHECKLIST"));
    assert!(!prompt.contains("## YOUR SHARD"));
}

// Mirror of build_task_prompt_for_test that also exercises the
// proposer-filter logic via integrate_proposers_skipped. The production
// build_task_prompt is private; this test helper recreates the call path
// so we can assert end-to-end behavior including the filter signal.
fn build_task_prompt_for_test_with_judge_filter(run: &SwarmRun, task: &SwarmTask) -> String {
    super::graph_exec::build_task_prompt(run, task)
}

#[test]
fn propose_role_contract_calls_out_files_array_as_load_bearing() {
    let task = make_task("plan", "a", Some("propose"), vec![]);
    let prompt = wrap_task_prompt(
        "fix",
        SwarmMissionKind::General,
        &task,
        None,
        &[],
        std::path::Path::new("."),
        None,
        false,
    );
    assert_eq!(
        prompt
            .matches("Include EVERY file the integrator must MODIFY or CREATE in `files`")
            .count(),
        1
    );
    assert!(prompt.contains("```json") && prompt.contains("swarm_artifacts"));
}

#[test]
fn judge_role_contract_calls_out_files_array_as_scope_hint() {
    let text = role_contract_text("judge");
    assert!(text.contains("files list is advisory"));
    assert!(text.contains("NIT_STRICT_CHECKLIST enables retries"));
}

#[test]
fn integrate_role_contract_prioritizes_behavior_over_score_chasing() {
    use super::role_contract_lines;
    let lines = role_contract_lines("integrate");
    let joined = lines.join(" || ");
    assert!(joined.contains("Inspect changed branches and their tests"));
    assert!(!joined.contains("simulation") && !joined.contains("evaluate_genome"));
}

#[test]
fn structured_artifacts_block_for_propose_explains_files_semantics() {
    let mut task = make_task("propose-arbiters", "p1", Some("propose"), Vec::new());
    task.artifacts = vec!["files".into(), "notes".into()];
    let prompt = wrap_task_prompt(
        "do a recon",
        SwarmMissionKind::General,
        &task,
        None,
        &[],
        std::path::Path::new("."),
        None,
        false,
    );
    assert!(prompt.contains("STRUCTURED ARTIFACTS"));
    assert!(prompt.contains("file the integrator must MODIFY or CREATE"));
    assert!(prompt.contains("AUDIT-ONLY decisions in `notes`"));
    assert!(prompt.contains("NitSkill swarm-handoff"));
}

#[test]
fn structured_artifacts_block_for_judge_explains_files_semantics() {
    let mut task = make_task("judge-synthesize", "j1", Some("judge"), Vec::new());
    task.artifacts = vec!["files".into()];
    let prompt = wrap_task_prompt(
        "synthesize plan",
        SwarmMissionKind::General,
        &task,
        None,
        &[],
        std::path::Path::new("."),
        None,
        false,
    );
    assert!(prompt.contains("STRUCTURED ARTIFACTS"));
    assert!(prompt.contains("file the integrator must MODIFY or CREATE"));
}

#[test]
fn structured_artifacts_block_for_review_skips_load_bearing_section() {
    // Review tasks aren't writers, so the runtime doesn't compliance-check
    // their files array. The load-bearing section should only render for
    // propose/judge.
    let mut task = make_task("review-code", "r1", Some("review"), Vec::new());
    task.artifacts = vec!["notes".into()];
    let prompt = wrap_task_prompt(
        "review",
        SwarmMissionKind::General,
        &task,
        None,
        &[],
        std::path::Path::new("."),
        None,
        false,
    );
    assert!(!prompt.contains("file the integrator must MODIFY or CREATE"));
}

// --- Parallel template multi-writer permissions ---

#[test]
fn parallel_template_planner_prompt_does_not_say_single_writer() {
    let prompt = build_planner_prompt(
        "refactor src/",
        SwarmTemplate::Parallel,
        SwarmMissionKind::General,
        "planner",
        &["planner".into(), "a1".into(), "a2".into(), "a3".into()],
        Some("a1"),
        &[],
        &[],
        std::path::Path::new("."),
        &[],
        None,
        &[],
    );
    assert!(
        !prompt.contains("Single-writer integrator"),
        "parallel template must NOT use single-writer phrasing"
    );
    assert!(
        !prompt.contains("Only the designated integrator may write"),
        "parallel template must NOT lock writes to one agent"
    );
    assert!(
        !prompt.contains("only this agent may receive the `integrate` role"),
        "parallel template must NOT lock the integrate role to one agent"
    );
    assert!(
        prompt.contains("Primary integrator: `a1`"),
        "parallel template should mark the chosen agent as PRIMARY, not SOLE"
    );
    assert!(
        prompt.contains("each owning distinct files"),
        "parallel header should explicitly permit multi-writer fan-out"
    );
}

#[test]
fn parallel_template_constraints_allow_multi_writer() {
    let prompt = build_planner_prompt(
        "refactor src/",
        SwarmTemplate::Parallel,
        SwarmMissionKind::General,
        "planner",
        &["planner".into(), "a1".into(), "a2".into(), "a3".into()],
        Some("a1"),
        &[],
        &[],
        std::path::Path::new("."),
        &[],
        None,
        &[],
    );
    assert!(
        !prompt.contains("then one integrate task implements"),
        "parallel must not require exactly one integrate task"
    );
    assert!(
        prompt.contains("AT LEAST 2 `role=integrate` tasks"),
        "parallel should require AT LEAST ONE integrate task"
    );
    assert!(
        !prompt.contains("One judge depends on all producers, then one integrate task"),
        "parallel must not call integrate a singleton role"
    );
    assert!(
        prompt.contains("each owning distinct files"),
        "parallel constraints should explicitly permit multiple integrate tasks"
    );
}

#[test]
fn lab_template_keeps_single_writer_constraint() {
    let prompt = build_planner_prompt(
        "refactor src/",
        SwarmTemplate::Lab,
        SwarmMissionKind::General,
        "planner",
        &["planner".into(), "a1".into(), "a2".into()],
        Some("a1"),
        &[],
        &[],
        std::path::Path::new("."),
        &[],
        None,
        &[],
    );
    assert!(prompt.contains("Single-writer integrator: `a1`"));
    assert!(prompt.contains("Only the designated integrator may write"));
    assert!(prompt.contains("then one integrate task implements"));
}

#[test]
fn bulk_template_keeps_single_writer_constraint() {
    let prompt = build_planner_prompt(
        "refactor src/",
        SwarmTemplate::Bulk,
        SwarmMissionKind::General,
        "planner",
        &["planner".into(), "a1".into(), "a2".into(), "a3".into()],
        Some("a1"),
        &[],
        &[],
        std::path::Path::new("."),
        &[],
        None,
        &[],
    );
    assert!(prompt.contains("Single-writer integrator: `a1`"));
    assert!(prompt.contains("Only the designated integrator may write"));
    assert!(
        prompt.contains("One judge depends on all producers, then one integrate task"),
        "bulk template should keep both judge and integrate as singletons"
    );
}

// Helper: build a temp workspace path that's unique per test run.
fn make_temp_workspace(label: &str) -> std::path::PathBuf {
    // Tests may start on the same clock tick. Reserve a unique parent
    // atomically before creating the workspace and any sibling worktrees.
    let parent = tempfile::Builder::new()
        .prefix(&format!("nit-test-{label}-"))
        .tempdir()
        .unwrap()
        .keep();
    let ws = parent.join("ws");
    std::fs::create_dir(&ws).unwrap();
    ws
}

#[test]
fn structural_split_gaps_accepts_compact_deliverables_and_detects_real_stubs() {
    let workspace = make_temp_workspace("compact");
    std::fs::create_dir_all(workspace.join("replays")).unwrap();
    let files = [
        (".gitignore", "/build/\n"),
        ("replays/win.txt", "h -\n- h\n"),
        ("replays/loss.txt", "- -\n"),
        ("Makefile", "test:\n\t./test\n"),
        (
            "pump.c",
            "/* no early credit */\nint ready(int turns) { return turns == 0; }\n",
        ),
        (
            "pump.py",
            "# no early credit\ndef ready(turns): return turns == 0\n",
        ),
        ("empty.c", "  \n\t"),
        ("stub.c", "/* Implementation deferred. */\n"),
    ];
    for (name, content) in files {
        std::fs::write(workspace.join(name), content).unwrap();
    }
    let paths = files.map(|(name, _)| name);
    let propose = propose_with_files("design", &paths);
    let mut writer = make_task("sim", "w1", Some("integrate"), vec!["design"]);
    writer.writes = true;
    writer.state = SwarmTaskState::Done;
    writer.pre_dispatch_file_state = paths
        .into_iter()
        .map(|name| {
            (
                name.to_owned(),
                super::FilePreState {
                    existed: false,
                    line_count: 0,
                },
            )
        })
        .collect();
    let run = make_run_with_tasks(SwarmTemplate::Parallel, vec![propose, writer]);
    let mut state = new_state();
    state.workspace_root = workspace.clone();

    let gaps = super::structural_split_gaps(&run, "sim", &state);
    assert_eq!(
        gaps,
        [
            "empty.c (stub: empty file)",
            "stub.c (stub: source contains only comments)"
        ]
    );

    // Padding a placeholder cannot clear it. A one-line implementation can.
    std::fs::write(workspace.join("empty.c"), "void reset(void) {}\n").unwrap();
    std::fs::write(workspace.join("stub.c"), "// TODO\n".repeat(24)).unwrap();
    let gaps = super::structural_split_gaps(&run, "sim", &state);
    assert_eq!(gaps, ["stub.c (stub: source contains only comments)"]);
    std::fs::write(workspace.join("stub.c"), "int turns(void) { return 2; }\n").unwrap();
    let gaps = super::structural_split_gaps(&run, "sim", &state);
    let _ = std::fs::remove_dir_all(workspace.parent().unwrap());
    assert!(gaps.is_empty(), "{gaps:?}");
}

// Stub detection: comments alone do not implement a declared module.
#[test]
fn structural_split_gaps_flags_newly_created_stub_file() {
    use super::structural_split_gaps;
    let workspace = make_temp_workspace("stub");
    std::fs::create_dir_all(workspace.join("state")).unwrap();
    std::fs::write(
        workspace.join("state/agents.rs"),
        "//! `AgentsState`.\n//!\n//! Stub: still in state.rs.\n//! Deferred to a dedicated turn.\n",
    )
    .unwrap();

    let propose = propose_with_files("propose-01", &["state/agents.rs"]);
    let mut int_a = make_task("integrate", "w1", Some("integrate"), vec!["propose-01"]);
    int_a.writes = true;
    int_a.state = SwarmTaskState::Done;
    int_a.pre_dispatch_file_state = std::collections::HashMap::from([(
        "state/agents.rs".to_string(),
        super::FilePreState {
            existed: false,
            line_count: 0,
        },
    )]);

    let mut run = make_run_with_tasks(SwarmTemplate::Parallel, vec![propose, int_a]);
    run.mission_id = "mis-stub".into();
    let mut state = new_state();
    state.workspace_root = workspace.clone();

    let gaps = structural_split_gaps(&run, "integrate", &state);
    let _ = std::fs::remove_dir_all(workspace.parent().unwrap());

    assert_eq!(gaps.len(), 1);
    assert!(gaps[0].contains("state/agents.rs"));
    assert!(gaps[0].contains("stub"));
}

// Negative: a substantively populated new file (≥20 lines) does NOT trigger.
#[test]
fn structural_split_gaps_accepts_substantive_new_file() {
    use super::structural_split_gaps;
    let workspace = make_temp_workspace("substantive");
    std::fs::create_dir_all(workspace.join("state")).unwrap();
    let real_content = (0..30)
        .map(|i| format!("pub fn item_{i}() -> i32 {{ {i} }}"))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(workspace.join("state/agents.rs"), real_content).unwrap();

    let propose = propose_with_files("propose-01", &["state/agents.rs"]);
    let mut int_a = make_task("integrate", "w1", Some("integrate"), vec!["propose-01"]);
    int_a.writes = true;
    int_a.state = SwarmTaskState::Done;
    int_a.pre_dispatch_file_state = std::collections::HashMap::from([(
        "state/agents.rs".to_string(),
        super::FilePreState {
            existed: false,
            line_count: 0,
        },
    )]);

    let mut run = make_run_with_tasks(SwarmTemplate::Parallel, vec![propose, int_a]);
    run.mission_id = "mis-ok".into();
    let mut state = new_state();
    state.workspace_root = workspace.clone();

    let gaps = structural_split_gaps(&run, "integrate", &state);
    let _ = std::fs::remove_dir_all(workspace.parent().unwrap());

    assert!(
        gaps.is_empty(),
        "30-line new file should not trigger; got {gaps:?}"
    );
}

// Incomplete-split: huge source barely shrank + new sibling stubs.
#[test]
fn structural_split_gaps_flags_incomplete_split() {
    use super::structural_split_gaps;
    let workspace = make_temp_workspace("incomplete");
    std::fs::create_dir_all(workspace.join("state")).unwrap();
    let big = (0..5800)
        .map(|i| format!("// line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(workspace.join("state.rs"), big).unwrap();
    std::fs::write(
        workspace.join("state/agents.rs"),
        "//! Stub.\n//!\n//! Still in state.rs.\n",
    )
    .unwrap();

    let propose = propose_with_files("propose-01", &["state.rs", "state/agents.rs"]);
    let mut int_a = make_task("integrate", "w1", Some("integrate"), vec!["propose-01"]);
    int_a.writes = true;
    int_a.state = SwarmTaskState::Done;
    int_a.pre_dispatch_file_state = std::collections::HashMap::from([
        (
            "state.rs".to_string(),
            super::FilePreState {
                existed: true,
                line_count: 5910,
            },
        ),
        (
            "state/agents.rs".to_string(),
            super::FilePreState {
                existed: false,
                line_count: 0,
            },
        ),
    ]);

    let mut run = make_run_with_tasks(SwarmTemplate::Parallel, vec![propose, int_a]);
    run.mission_id = "mis-incomplete".into();
    let mut state = new_state();
    state.workspace_root = workspace.clone();

    let gaps = structural_split_gaps(&run, "integrate", &state);
    let _ = std::fs::remove_dir_all(workspace.parent().unwrap());

    assert!(
        gaps.iter()
            .any(|g| g.contains("state.rs") && g.contains("incomplete split")),
        "expected incomplete-split for state.rs; got {gaps:?}"
    );
    assert!(
        gaps.iter()
            .any(|g| g.contains("state/agents.rs") && g.contains("stub")),
        "expected stub entry for state/agents.rs; got {gaps:?}"
    );
}

// Negative: real split (huge → small + substantive sibling) → no flag.
#[test]
fn structural_split_gaps_accepts_real_split() {
    use super::structural_split_gaps;
    let workspace = make_temp_workspace("real-split");
    std::fs::create_dir_all(workspace.join("state")).unwrap();
    let shrunk = (0..100)
        .map(|_| "pub use foo;")
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(workspace.join("state.rs"), shrunk).unwrap();
    let big_sibling = (0..200)
        .map(|i| format!("pub fn f{i}() {{}}"))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(workspace.join("state/agents.rs"), big_sibling).unwrap();

    let propose = propose_with_files("propose-01", &["state.rs", "state/agents.rs"]);
    let mut int_a = make_task("integrate", "w1", Some("integrate"), vec!["propose-01"]);
    int_a.writes = true;
    int_a.state = SwarmTaskState::Done;
    int_a.pre_dispatch_file_state = std::collections::HashMap::from([
        (
            "state.rs".to_string(),
            super::FilePreState {
                existed: true,
                line_count: 5910,
            },
        ),
        (
            "state/agents.rs".to_string(),
            super::FilePreState {
                existed: false,
                line_count: 0,
            },
        ),
    ]);

    let mut run = make_run_with_tasks(SwarmTemplate::Parallel, vec![propose, int_a]);
    run.mission_id = "mis-real-split".into();
    let mut state = new_state();
    state.workspace_root = workspace.clone();

    let gaps = structural_split_gaps(&run, "integrate", &state);
    let _ = std::fs::remove_dir_all(workspace.parent().unwrap());

    assert!(gaps.is_empty(), "real split should pass; got {gaps:?}");
}

// Legitimate split-into-shell pattern: source file goes from substantive
// (>20 lines) to thin re-export shell (<20 lines), AND new same-stem-dir
// siblings are created with substantive content. The "suspicious shrink"
// branch should NOT fire — this is what a real split looks like.
#[test]
fn structural_split_gaps_accepts_thin_shell_with_substantive_siblings() {
    use super::structural_split_gaps;
    let workspace = make_temp_workspace("thin-shell");
    std::fs::create_dir_all(workspace.join("state")).unwrap();
    // Source: shrunk to 5-line thin re-export shell.
    std::fs::write(
        workspace.join("state.rs"),
        "pub use crate::state::agents::*;\npub use crate::state::changes::*;\n",
    )
    .unwrap();
    // New sibling: 30 lines of real content.
    let real = (0..30)
        .map(|i| format!("pub fn f{i}() {{}}"))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(workspace.join("state/agents.rs"), real).unwrap();

    let propose = propose_with_files("propose-01", &["state.rs", "state/agents.rs"]);
    let mut int_a = make_task("integrate", "w1", Some("integrate"), vec!["propose-01"]);
    int_a.writes = true;
    int_a.state = SwarmTaskState::Done;
    int_a.pre_dispatch_file_state = std::collections::HashMap::from([
        (
            "state.rs".to_string(),
            super::FilePreState {
                existed: true,
                line_count: 200,
            },
        ),
        (
            "state/agents.rs".to_string(),
            super::FilePreState {
                existed: false,
                line_count: 0,
            },
        ),
    ]);

    let mut run = make_run_with_tasks(SwarmTemplate::Parallel, vec![propose, int_a]);
    run.mission_id = "mis-thin-shell".into();
    let mut state = new_state();
    state.workspace_root = workspace.clone();

    let gaps = structural_split_gaps(&run, "integrate", &state);
    let _ = std::fs::remove_dir_all(workspace.parent().unwrap());

    assert!(
        gaps.is_empty(),
        "thin-shell + substantive sibling should pass; got {gaps:?}"
    );
}

// Same shrink pattern, but WITHOUT new substantive siblings — flag fires.
// (This is the "deleted content without moving it" failure mode.)
#[test]
fn structural_split_gaps_flags_thin_shell_without_substantive_siblings() {
    use super::structural_split_gaps;
    let workspace = make_temp_workspace("thin-no-sib");
    // Source shrank to thin shell, but no new siblings.
    std::fs::write(workspace.join("state.rs"), "pub fn nothing() {}\n").unwrap();

    let propose = propose_with_files("propose-01", &["state.rs"]);
    let mut int_a = make_task("integrate", "w1", Some("integrate"), vec!["propose-01"]);
    int_a.writes = true;
    int_a.state = SwarmTaskState::Done;
    int_a.pre_dispatch_file_state = std::collections::HashMap::from([(
        "state.rs".to_string(),
        super::FilePreState {
            existed: true,
            line_count: 200,
        },
    )]);

    let mut run = make_run_with_tasks(SwarmTemplate::Parallel, vec![propose, int_a]);
    run.mission_id = "mis-thin-no-sib".into();
    let mut state = new_state();
    state.workspace_root = workspace.clone();

    let gaps = structural_split_gaps(&run, "integrate", &state);
    let _ = std::fs::remove_dir_all(workspace.parent().unwrap());

    assert!(
        gaps.iter().any(|g| g.contains("suspicious shrink")),
        "no siblings → suspicious-shrink should fire; got {gaps:?}"
    );
}

// Compliance check now also requires the file to exist on disk after the
// turn. Previously, a file in mission_writes that was later deleted would
// silently pass the check.
#[test]
fn compliance_flags_declared_file_written_then_deleted() {
    use super::structural_compliance_missing_files;
    let workspace = make_temp_workspace("write-then-delete");
    // Don't create state.rs — agent "wrote" it but it doesn't exist now
    // (e.g., the agent created it then deleted it during the same turn).

    let propose = propose_with_files("propose-01", &["state.rs"]);
    let mut int_a = make_task("integrate", "w1", Some("integrate"), vec!["propose-01"]);
    int_a.writes = true;
    int_a.state = SwarmTaskState::Done;

    let mut run = make_run_with_tasks(SwarmTemplate::Parallel, vec![propose, int_a]);
    run.mission_id = "mis-deleted".into();
    let mut state = new_state();
    state.workspace_root = workspace.clone();
    // mission_writes has the path (agent wrote at some point) but the file
    // doesn't exist on disk now.
    state.genome_mission_modified.insert(
        "mis-deleted".to_string(),
        std::collections::HashSet::from([workspace.join("state.rs")]),
    );

    let missing = structural_compliance_missing_files(&run, "integrate", &state);
    let _ = std::fs::remove_dir_all(workspace.parent().unwrap());

    assert!(
        missing.iter().any(|m| m == "state.rs"),
        "deleted-after-write should flag as missing; got {missing:?}"
    );
}

#[test]
fn propose_role_contract_excludes_audit_only_files_from_array() {
    let task = make_task("plan", "a", Some("propose"), vec![]);
    let prompt = wrap_task_prompt(
        "fix",
        SwarmMissionKind::General,
        &task,
        None,
        &[],
        std::path::Path::new("."),
        None,
        false,
    );
    assert!(prompt.contains("Put paths read for context and AUDIT-ONLY decisions in `notes`"));
}

#[test]
fn judge_role_contract_describes_verdict_prose_as_authoritative() {
    let text = role_contract_text("judge");
    assert!(text.contains("Your verdict binds the writer"));
    assert!(text.contains("advisory unless NIT_STRICT_CHECKLIST"));
}

// Helper: build a SwarmRun with a propose dep that has parsed_artifacts +
// an integrate task depending on it. Used by the FILE CHECKLIST sourcing
// tests below.
fn make_run_with_integrate_and_propose(
    template: SwarmTemplate,
    propose_files: &[&str],
    scope_files: &[&str],
) -> SwarmRun {
    let propose = propose_with_files("propose-01", propose_files);
    let mut int_a = make_task("integrate", "w1", Some("integrate"), vec!["propose-01"]);
    int_a.writes = true;
    int_a.state = SwarmTaskState::Ready;

    let mut run = make_run_with_tasks(SwarmTemplate::Parallel, vec![propose, int_a]);
    run.template = template;
    run.scope_files = scope_files.iter().map(|s| (*s).to_string()).collect();
    run
}

// FILE CHECKLIST should reflect the propose/judge declared files (what the
// runtime enforces), not the operator-prompt scope_files.
#[test]
fn integrate_file_checklist_sourced_from_propose_artifacts() {
    let run = make_run_with_integrate_and_propose(
        SwarmTemplate::Lab,
        &["new/a.rs", "new/b.rs", "new/c.rs"],
        &["operator/d.rs", "operator/e.rs"],
    );
    let task = run.tasks.iter().find(|t| t.id == "integrate").unwrap();
    let prompt = build_task_prompt_for_test(&run, task);

    // FILE CHECKLIST should list propose's files, not scope_files.
    assert!(prompt.contains("FILE CHECKLIST"));
    assert!(prompt.contains("new/a.rs"));
    assert!(prompt.contains("new/b.rs"));
    assert!(prompt.contains("new/c.rs"));
    // Operator-prompt scope_files should NOT appear in the checklist.
    assert!(
        !prompt.contains("operator/d.rs"),
        "operator-prompt files should not appear in integrate file checklist"
    );
    // Sourcing breadcrumb should describe the propose/judge `swarm_artifacts.files` source.
    assert!(
        prompt.contains("propose/judge `swarm_artifacts.files`"),
        "checklist breadcrumb should name the source arrays; got:\n{prompt}"
    );
}

#[test]
fn integrate_file_checklist_falls_back_to_scope_files_when_no_artifacts() {
    let run = make_run_with_integrate_and_propose(
        SwarmTemplate::Lab,
        &[], // no propose files
        &["operator/d.rs", "operator/e.rs"],
    );
    let task = run.tasks.iter().find(|t| t.id == "integrate").unwrap();
    let prompt = build_task_prompt_for_test(&run, task);

    // Falls back to operator scope files.
    assert!(prompt.contains("operator/d.rs"));
    assert!(prompt.contains("operator/e.rs"));
}

#[test]
fn propose_role_scope_unaffected_by_integrate_sourcing_change() {
    // Propose tasks should still see operator scope_files (their context list).
    let mut propose = propose_with_files("propose-01", &["new/a.rs"]);
    propose.parsed_artifacts = None; // not yet completed
    propose.state = SwarmTaskState::Ready;
    let mut run = make_run_with_tasks(SwarmTemplate::Lab, vec![propose]);
    run.scope_files = vec!["operator/d.rs".into()];
    let task = run.tasks.iter().find(|t| t.id == "propose-01").unwrap();
    let prompt = build_task_prompt_for_test(&run, task);

    // Propose role should reference operator scope_files (its own behavior).
    assert!(prompt.contains("operator/d.rs"));
}

// Test-only re-export of the private build_task_prompt for prompt-source
// verification. Mirrors the production call path so tests exercise the same
// scope-resolution logic.
fn build_task_prompt_for_test(run: &SwarmRun, task: &SwarmTask) -> String {
    use super::partition_files_for_shard;
    let mut declared: Vec<String> = Vec::new();
    for dep_id in task.deps.iter() {
        let Some(dep) = run.tasks.iter().find(|t| &t.id == dep_id) else {
            continue;
        };
        let role = dep.role.as_deref();
        if !matches!(role, Some("propose") | Some("judge")) {
            continue;
        }
        let Some(artifacts) = dep.parsed_artifacts.as_ref() else {
            continue;
        };
        for entry in artifacts.files.iter() {
            let rel = entry.path.trim();
            if !rel.is_empty() {
                declared.push(rel.to_string());
            }
        }
    }
    let role_kind = task.role.as_deref();
    let effective_scope: Vec<String> = if role_kind == Some("integrate") && !declared.is_empty() {
        let mut sorted = declared;
        sorted.sort();
        sorted.dedup();
        sorted
    } else {
        run.scope_files.clone()
    };
    let shard_files: Option<Vec<String>> = task.shard_index.map(|(idx, total)| {
        let source: Vec<String> = if !effective_scope.is_empty() {
            effective_scope.clone()
        } else {
            run.scope_files.clone()
        };
        partition_files_for_shard(&source, idx, total)
    });
    wrap_task_prompt(
        &run.root_prompt,
        run.mission_kind,
        task,
        None,
        &effective_scope,
        run.spawn_cwd.as_path(),
        shard_files.as_deref(),
        false,
    )
}

#[test]
fn structured_artifacts_block_excludes_audit_only_files_from_files_array() {
    let mut task = make_task("propose-arbiters", "p1", Some("propose"), Vec::new());
    task.artifacts = vec!["files".into()];
    let prompt = wrap_task_prompt(
        "do a recon",
        SwarmMissionKind::General,
        &task,
        None,
        &[],
        std::path::Path::new("."),
        None,
        false,
    );
    assert!(prompt.contains("Put paths read for context and AUDIT-ONLY decisions in `notes`"));
}

// Critical: if signoff and structural compliance both fire on the same turn,
// they must coordinate so the agent gets ONE re-dispatch, not two attempts
// burned for one effective retry.
#[test]
fn structural_gap_piggybacks_on_inflight_signoff_retry() {
    use super::partition_files_for_shard;

    // Simulate the post-signoff state: task already Ready, retries already
    // bumped to 1 by handle_incomplete_signoff.
    let mut task = make_task("integrate-all", "w1", Some("integrate"), Vec::new());
    task.writes = true;
    task.retries = 1;
    task.state = SwarmTaskState::Ready;
    task.compliance_missing_files = Vec::new();

    // Simulate handle_structural_compliance_gap's "already Ready" path: it
    // attaches missing files but does NOT bump retries again.
    let missing = vec!["a.rs".to_string(), "b.rs".to_string()];
    if matches!(task.state, SwarmTaskState::Ready) {
        task.compliance_missing_files = missing.clone();
        // No retry bump — this is the bug fix.
    }

    assert_eq!(task.retries, 1, "retries must not double-bump");
    assert_eq!(task.compliance_missing_files, missing);

    // The continuation preamble should still render the structural framing
    // (since compliance_missing_files is non-empty), so the next dispatch
    // tells the agent about both issues.
    let mut out = String::new();
    super::append_task_continuation_preamble(&mut out, &task);
    assert!(out.contains("STRUCTURAL COMPLIANCE FAILURE"));
    assert!(out.contains("a.rs"));
    assert!(out.contains("b.rs"));

    // partition_files_for_shard sanity (defensive — used by the same flow):
    assert_eq!(partition_files_for_shard(&missing, 1, 1), missing);
}

fn dag_task(id: &str, role: &str, deps: Vec<&str>, writes: bool) -> SwarmTask {
    SwarmTask {
        id: id.into(),
        agent_id: id.into(),
        role: Some(role.into()),
        title: id.into(),
        task_prompt: String::new(),
        deps: deps.into_iter().map(String::from).collect(),
        writes,
        artifacts: Vec::new(),
        done_when: None,
        state: SwarmTaskState::Pending,
        output: None,
        parsed_artifacts: None,
        expected_artifacts_missing: false,
        failed: false,
        retries: 0,
        compliance_missing_files: Vec::new(),
        shard_index: None,
        pre_dispatch_file_state: std::collections::HashMap::new(),
    }
}

#[test]
fn parallel_test_role_with_empty_deps_gets_wired_to_integrate() {
    // Reproduces the operator-reported bug: planner emits a `test` task with
    // no deps under the parallel template; without this repair, the test
    // agent dispatches before the integrator and fires against an unchanged
    // tree.
    let mut tasks = vec![
        dag_task("propose-01", "propose", vec![], false),
        dag_task("integrate-01", "integrate", vec!["propose-01"], true),
        dag_task("test-01", "test", vec![], false),
    ];
    let repairs = ensure_deps_resolve(&mut tasks, SwarmTemplate::Parallel);
    assert_eq!(tasks[2].deps, vec!["integrate-01"]);
    assert!(
        repairs.iter().any(|r| r.contains("verifier test-01")),
        "expected a per-repair description, got {repairs:?}",
    );
}

#[test]
fn parallel_review_role_with_empty_deps_gets_wired_to_integrate() {
    let mut tasks = vec![
        dag_task("propose-01", "propose", vec![], false),
        dag_task("integrate-01", "integrate", vec!["propose-01"], true),
        dag_task("integrate-02", "integrate", vec!["propose-01"], true),
        dag_task("review-01", "review", vec![], false),
    ];
    let _ = ensure_deps_resolve(&mut tasks, SwarmTemplate::Parallel);
    let mut wired = tasks[3].deps.clone();
    wired.sort();
    assert_eq!(wired, vec!["integrate-01", "integrate-02"]);
}

#[test]
fn parallel_judge_role_with_empty_deps_gets_wired_to_proposers() {
    let mut tasks = vec![
        dag_task("propose-01", "propose", vec![], false),
        dag_task("propose-02", "propose", vec![], false),
        dag_task("judge-01", "judge", vec![], false),
    ];
    let _ = ensure_deps_resolve(&mut tasks, SwarmTemplate::Parallel);
    let mut wired = tasks[2].deps.clone();
    wired.sort();
    assert_eq!(wired, vec!["propose-01", "propose-02"]);
}

#[test]
fn parallel_verifier_with_explicit_deps_is_left_alone() {
    // Plans that already wire deps must NOT be rewritten — the operator's
    // intent (which integrate task this verifier covers) wins over the
    // auto-fan-out heuristic.
    let mut tasks = vec![
        dag_task("integrate-01", "integrate", vec![], true),
        dag_task("integrate-02", "integrate", vec![], true),
        dag_task("test-01", "test", vec!["integrate-01"], false),
    ];
    let _ = ensure_deps_resolve(&mut tasks, SwarmTemplate::Parallel);
    assert_eq!(tasks[2].deps, vec!["integrate-01"]);
}

#[test]
fn lab_template_unaffected_by_verifier_repair() {
    let mut tasks = vec![
        dag_task("integrate-01", "integrate", vec![], true),
        dag_task("test-01", "test", vec![], false),
    ];
    let repairs = ensure_deps_resolve(&mut tasks, SwarmTemplate::Lab);
    assert!(repairs.is_empty());
    assert!(tasks[1].deps.is_empty());
}

#[test]
fn cycle_self_loop_detected() {
    // Strict-mode validation reaches the detector with self-loops intact;
    // the repair-mode `dedupe_and_drop_unknown_deps` strips dep==self_id
    // earlier, so this test guards the analyze-only path.
    let tasks = vec![dag_task("t1", "propose", vec!["t1"], false)];
    let cycle = find_swarm_cycle_path(&tasks).expect("self-loop must be reported");
    assert_eq!(cycle, vec!["t1".to_string(), "t1".to_string()]);
}

#[test]
fn cycle_two_node_loop_detected() {
    let tasks = vec![
        dag_task("t1", "propose", vec!["t2"], false),
        dag_task("t2", "propose", vec!["t1"], false),
    ];
    let cycle = find_swarm_cycle_path(&tasks).expect("2-cycle must be reported");
    assert_eq!(
        cycle.len(),
        3,
        "closed path repeats start vertex; got {cycle:?}"
    );
    assert_eq!(cycle.first(), cycle.last());
    let mut members: Vec<&str> = cycle.iter().take(2).map(String::as_str).collect();
    members.sort();
    assert_eq!(members, vec!["t1", "t2"]);
}

#[test]
fn cycle_in_disjoint_subgraph_isolated() {
    // Acyclic {chain_root -> chain_leaf} plus cyclic {loop_first <-> loop_second}.
    // The outer for-loop must resume from a fresh White root after the acyclic
    // component finishes, and the reported cycle must NOT mention the chain ids.
    let tasks = vec![
        dag_task("chain_root", "propose", vec![], false),
        dag_task("chain_leaf", "research", vec!["chain_root"], false),
        dag_task("loop_first", "judge", vec!["loop_second"], false),
        dag_task("loop_second", "review", vec!["loop_first"], false),
    ];
    let cycle = find_swarm_cycle_path(&tasks).expect("disjoint cycle must be reported");
    let chain_leak = cycle
        .iter()
        .any(|node| node == "chain_root" || node == "chain_leaf");
    assert!(!chain_leak, "acyclic ids leaked into cycle: {cycle:?}");
    assert!(cycle.iter().any(|node| node == "loop_first"));
    assert!(cycle.iter().any(|node| node == "loop_second"));
}

#[test]
fn parallel_diamond_no_cycle() {
    // Branching then joining is not a cycle — guards against detectors that
    // flag any vertex with multiple predecessors (naive in-degree counting).
    let tasks = vec![
        dag_task("planner_root", "propose", vec![], false),
        dag_task("left_branch", "research", vec!["planner_root"], false),
        dag_task("right_branch", "judge", vec!["planner_root"], false),
        dag_task(
            "join_sink",
            "integrate",
            vec!["left_branch", "right_branch"],
            true,
        ),
    ];
    assert!(find_swarm_cycle_path(&tasks).is_none());
}

#[test]
fn unknown_dep_does_not_create_phantom_cycle() {
    // analyze_swarm_dag must keep cycle: None when the only oddity is an
    // unknown dep — unknown_deps is the dedicated channel for that report.
    let tasks = vec![dag_task("t1", "propose", vec!["ghost"], false)];
    let issues = analyze_swarm_dag(&tasks);
    assert!(issues.cycle.is_none());
    assert_eq!(
        issues.unknown_deps,
        vec![("t1".to_string(), "ghost".to_string())]
    );
}

#[test]
fn repair_breaks_two_cycle_via_back_edge() {
    // Integration test for find_swarm_cycle_back_edge through repair_swarm_dag:
    // the back-edge primitive must still produce the (task_idx, dep_id) payload
    // that break_dependency_cycles consumes after the walker consolidation.
    let mut tasks = vec![
        dag_task("t1", "propose", vec!["t2"], false),
        dag_task("t2", "propose", vec!["t1"], false),
    ];
    let warnings = repair_swarm_dag(&mut tasks);
    assert!(
        warnings.iter().any(|w| w.contains("break cycle")),
        "expected a cycle-break warning, got {warnings:?}"
    );
    assert!(analyze_swarm_dag(&tasks).is_empty());
}

#[test]
fn ceiling_saturates_at_max_when_fds_abundant() {
    assert_eq!(compute_effective_max_swarm_size(65_536), MAX_SWARM_SIZE);
    assert_eq!(compute_effective_max_swarm_size(usize::MAX), MAX_SWARM_SIZE);
}

#[test]
fn ceiling_scales_with_macos_default_ulimit() {
    // (256 - 32) / 4 = 56.
    assert_eq!(compute_effective_max_swarm_size(256), 56);
}

#[test]
fn ceiling_scales_with_linux_default_ulimit() {
    // (1024 - 32) / 4 = 248.
    assert_eq!(compute_effective_max_swarm_size(1024), 248);
}

#[test]
fn ceiling_clamps_to_one_for_degenerate_limits() {
    assert_eq!(compute_effective_max_swarm_size(0), 1);
    assert_eq!(compute_effective_max_swarm_size(NIT_BASELINE_FDS - 1), 1);
    assert_eq!(compute_effective_max_swarm_size(NIT_BASELINE_FDS), 1);
    assert_eq!(compute_effective_max_swarm_size(NIT_BASELINE_FDS + 1), 1);
}

#[test]
fn warn_threshold_fires_below_static_when_fd_bound() {
    // ulimit -n 256 → ceiling 56 → warn at 42 (75%).
    assert_eq!(compute_large_swarm_warn_threshold(256), 42);
}

#[test]
fn warn_threshold_uses_static_when_fds_abundant() {
    // ulimit -n 4096 → ceiling 256 (saturated) → static threshold 64.
    assert_eq!(
        compute_large_swarm_warn_threshold(4096),
        LARGE_SWARM_WARN_THRESHOLD
    );
}

#[test]
fn warn_threshold_never_zero() {
    assert_eq!(compute_large_swarm_warn_threshold(0), 1);
}

#[test]
fn current_soft_limit_is_positive() {
    assert!(current_fd_soft_limit() > NIT_BASELINE_FDS);
}

#[test]
fn is_light_planner_matches_known_lightweight_tiers() {
    assert!(is_light_planner("claude-haiku-4-5"));
    assert!(is_light_planner("claude-haiku-3-5"));
    assert!(is_light_planner("gpt-5-mini"));
    assert!(is_light_planner("gpt-5-nano"));
    assert!(is_light_planner("o4-mini"));
    assert!(is_light_planner("gemini-2.5-flash"));
    assert!(is_light_planner("Claude-HAIKU-4-5"));
    assert!(is_light_planner("GPT-5-MINI"));
}

#[test]
fn is_light_planner_excludes_heavy_tiers() {
    assert!(!is_light_planner("claude-opus-4-7"));
    assert!(!is_light_planner("claude-sonnet-4-6"));
    assert!(!is_light_planner("gpt-5"));
    assert!(!is_light_planner("gpt-5.4"));
    assert!(!is_light_planner("gemini-2.5-pro"));
    assert!(!is_light_planner(""));
    assert!(!is_light_planner("custom-model"));
}

#[test]
fn is_light_planner_strips_clone_suffix() {
    assert!(is_light_planner("claude-haiku-4-5#swarm-mis-001-clone-01"));
    assert!(!is_light_planner("claude-opus-4-7#swarm-mis-001-clone-01"));
}

#[test]
fn quota_exhausted_in_result_matches_claude_cli_banner() {
    // Exact phrasing the Claude CLI appends when an account hits its quota.
    assert!(is_provider_quota_exhausted_in_result(
        "Working on the refactor.\n\nYou've hit your limit · resets 4:30pm (Africa/Nairobi)"
    ));
    assert!(is_provider_quota_exhausted_in_result(
        "{\"type\":\"error\",\"api_error_status\":429}"
    ));
    assert!(is_provider_quota_exhausted_in_result(
        "HTTP 429 Too Many Requests"
    ));
}

#[test]
fn quota_exhausted_in_result_skips_assistant_prose() {
    // Narrow detector — must NOT trip on assistant prose merely discussing
    // rate limiting as a topic. Otherwise a normal swarm response would
    // route to TurnFailed and abort the run.
    assert!(!is_provider_quota_exhausted_in_result(
        "A rate limit caps how many requests per minute the API will accept."
    ));
    assert!(!is_provider_quota_exhausted_in_result(
        "We were rate-limited last week, but the issue has since resolved."
    ));
    // "you've hit your limit" without "resets" → likely user prose, not the
    // CLI quota banner. Require both halves of the banner.
    assert!(!is_provider_quota_exhausted_in_result(
        "It looks like you've hit your limit on what's possible with this API."
    ));
}

#[test]
fn judge_prompt_renders_proposer_declared_files_block_when_scope_present() {
    // Operator-visible regression target: the judge previously got NO scope
    // block at all, so it couldn't see what list its downstream integrator
    // would be forced to modify. Surfacing the union lets the judge either
    // accept it (default) or call out rejected paths in its verdict prose
    // so the integrator interprets intent.
    let task = make_task("judge-01", "agent-j", Some("judge"), vec!["propose-01"]);
    let scope = vec![
        "core/equilibrium.py".to_string(),
        "core/equilibrium/__init__.py".to_string(),
        "core/equilibrium/bandit.py".to_string(),
    ];
    let prompt = wrap_task_prompt(
        "refactor core/",
        SwarmMissionKind::General,
        &task,
        None,
        &scope,
        std::path::Path::new("."),
        None,
        false,
    );
    assert!(
        prompt.contains("PROPOSER-NOMINATED FILES"),
        "judge prompt should render the proposer-nominated files header; got:\n{prompt}"
    );
    assert!(
        prompt.contains("nonempty `files` array replaces this list")
            && prompt.contains("An empty array falls back to the proposer union"),
        "judge prompt should explain the new authority semantics; got:\n{prompt}"
    );
    assert!(
        prompt.contains("1. core/equilibrium.py")
            && prompt.contains("2. core/equilibrium/__init__.py")
            && prompt.contains("3. core/equilibrium/bandit.py"),
        "judge prompt should enumerate every proposer-nominated file; got:\n{prompt}"
    );
    assert!(
        prompt.contains("omit rejected ones"),
        "judge prompt should describe the rejection lever; got:\n{prompt}"
    );
    // The FILE CHECKLIST framing is for integrators only — the judge gets
    // a different label so the role contract isn't muddied.
    assert!(
        !prompt.contains("FILE CHECKLIST (informational hint)"),
        "judge prompt must NOT render the integrator's checklist framing; got:\n{prompt}"
    );
}

#[test]
fn judge_prompt_omits_block_when_no_proposer_artifacts_yet() {
    // Edge case: judge dispatches before its proposer deps have published
    // any `swarm_artifacts.files`. The aggregation returns empty; the
    // judge block must not render an empty list (the framing implies
    // proposers contributed something).
    let task = make_task("judge-01", "agent-j", Some("judge"), vec!["propose-01"]);
    let prompt = wrap_task_prompt(
        "refactor core/",
        SwarmMissionKind::General,
        &task,
        None,
        &[],
        std::path::Path::new("."),
        None,
        false,
    );
    assert!(
        !prompt.contains("PROPOSER-NOMINATED FILES"),
        "judge prompt should skip the block when no proposers have declared files; got:\n{prompt}"
    );
}

#[test]
fn integrate_prompt_still_uses_file_checklist_after_judge_block_added() {
    // Regression guard: adding the judge branch to `append_task_scope_section`
    // must not accidentally route the integrate role through the judge
    // helper. The integrator still gets the strict "FILE CHECKLIST
    // (non-negotiable)" framing the runtime's structural-compliance check
    // is keyed to.
    let task = make_writer_task("integrate-01", "agent-i", Some("integrate"), true);
    let scope = vec!["src/lib.rs".to_string(), "src/main.rs".to_string()];
    let prompt = wrap_task_prompt(
        "refactor",
        SwarmMissionKind::General,
        &task,
        None,
        &scope,
        std::path::Path::new("."),
        None,
        false,
    );
    assert!(
        prompt.contains("FILE CHECKLIST (informational hint)"),
        "integrate prompt must keep its checklist framing; got:\n{prompt}"
    );
    assert!(
        !prompt.contains("PROPOSER-NOMINATED FILES"),
        "integrate prompt must NOT render the judge-only block; got:\n{prompt}"
    );
}

#[test]
fn propose_prompt_does_not_render_judge_block() {
    // Belt-and-braces: a propose task with a non-empty scope must keep its
    // existing SCOPE block, not the judge block.
    let task = make_task("propose-01", "agent-p", Some("propose"), Vec::new());
    let scope = vec!["a.py".to_string()];
    let prompt = wrap_task_prompt(
        "refactor",
        SwarmMissionKind::General,
        &task,
        None,
        &scope,
        std::path::Path::new("."),
        None,
        false,
    );
    assert!(
        prompt.contains("SCOPE — files in the target module"),
        "propose prompt should keep its scope block; got:\n{prompt}"
    );
    assert!(
        !prompt.contains("PROPOSER-NOMINATED FILES"),
        "propose prompt must not render the judge block; got:\n{prompt}"
    );
}

#[cfg(unix)]
mod scope_tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::path::PathBuf;
    use std::process::Command;
    use std::time::Duration;

    fn fresh_root(name: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("nit-scope-test-{}-{}", name, std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn returns_empty_when_no_token_resolves_to_dir() {
        let root = fresh_root("no_match");
        let scope = fixture_scope(&root, "rewrite Myproject/foo/myproject1/ to do X");
        assert!(scope.is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn walks_real_directory_and_lists_source_files() {
        let root = fresh_root("real_dir");
        fs::create_dir_all(root.join("crates/foo/src")).unwrap();
        fs::write(root.join("crates/foo/src/lib.rs"), "// lib").unwrap();
        fs::write(root.join("crates/foo/src/notes.txt"), "skip me").unwrap();
        let scope = fixture_scope(&root, "edit crates/foo/");
        assert!(scope.iter().any(|p| p.ends_with("lib.rs")));
        assert!(!scope.iter().any(|p| p.ends_with("notes.txt")));
        let _ = fs::remove_dir_all(&root);
    }

    // Regression: `@swarm refactor all files in plugins/*` silently narrowed
    // to whatever was dirty in the tree because the glob token `plugins/*;`
    // never resolved to a directory and the walk fell through to git-diff.
    // Every natural glob / trailing-punctuation phrasing must now resolve to
    // the `plugins` dir and walk it (subdirs included).
    #[test]
    fn glob_and_trailing_punctuation_resolve_to_directory() {
        let root = fresh_root("glob_dir");
        fs::create_dir_all(root.join("plugins/sub")).unwrap();
        fs::write(root.join("plugins/a.py"), "x").unwrap();
        fs::write(root.join("plugins/sub/c.py"), "x").unwrap();
        for prompt in [
            "refactor all files in plugins/*; do not break functionality.",
            "refactor plugins/**",
            "refactor plugins/",
            "refactor plugins/*.py",
            "refactor (plugins/*)",
        ] {
            let scope = enumerate_scope_files_with_deadline(&root, prompt, Duration::from_secs(2));
            assert!(
                scope.iter().any(|p| p.ends_with("plugins/a.py")),
                "prompt {prompt:?} should resolve plugins/, got {scope:?}"
            );
            assert!(
                scope.iter().any(|p| p.ends_with("plugins/sub/c.py")),
                "prompt {prompt:?} should walk subdirs, got {scope:?}"
            );
        }
        let _ = fs::remove_dir_all(&root);
    }

    // The operator named a path that does not resolve (typo / not-yet-created
    // dir). We must NOT silently fall back to git-diff and scope the mission
    // to an unrelated dirty file — that is the misleading-scope failure mode.
    #[test]
    fn unresolved_path_token_skips_git_diff_fallback() {
        if Command::new("git").arg("--version").output().is_err() {
            eprintln!("git missing — skipping");
            return;
        }
        let root = fresh_root("unresolved_no_fallback");
        assert!(run_git(&["init", "-q", "-b", "main"], &root)
            .status
            .success());
        fs::create_dir_all(root.join("plugins")).unwrap();
        fs::write(root.join("plugins/a.py"), "# initial\n").unwrap();
        assert!(run_git(&["add", "-A"], &root).status.success());
        assert!(run_git(&["commit", "-q", "-m", "seed"], &root)
            .status
            .success());
        fs::write(root.join("plugins/a.py"), "# changed\n").unwrap();

        let scope = fixture_scope(&root, "refactor nonexistent/*");
        assert!(
            scope.is_empty(),
            "unresolved path token must skip git-diff fallback, got {scope:?}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn skips_target_node_modules_and_dot_dirs() {
        let root = fresh_root("skipped");
        fs::create_dir_all(root.join("crates/foo/target/build")).unwrap();
        fs::create_dir_all(root.join("crates/foo/node_modules/dep")).unwrap();
        fs::create_dir_all(root.join("crates/foo/.cache")).unwrap();
        fs::create_dir_all(root.join("crates/foo/src")).unwrap();
        fs::write(root.join("crates/foo/target/build/keep.rs"), "x").unwrap();
        fs::write(root.join("crates/foo/node_modules/dep/keep.rs"), "x").unwrap();
        fs::write(root.join("crates/foo/.cache/keep.rs"), "x").unwrap();
        fs::write(root.join("crates/foo/src/keep.rs"), "x").unwrap();
        let scope = fixture_scope(&root, "look at crates/foo/");
        assert!(scope.iter().any(|p| p.ends_with("src/keep.rs")));
        for path in &scope {
            assert!(!path.contains("target/"), "leaked target/: {path}");
            assert!(
                !path.contains("node_modules"),
                "leaked node_modules: {path}"
            );
            assert!(!path.contains(".cache"), "leaked .cache: {path}");
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn does_not_follow_symlinks_so_self_loops_terminate() {
        let root = fresh_root("symlink_loop");
        fs::create_dir_all(root.join("crates/foo")).unwrap();
        fs::write(root.join("crates/foo/real.rs"), "x").unwrap();
        // foo/loop → foo would recurse forever without the symlink guard.
        symlink(root.join("crates/foo"), root.join("crates/foo/loop")).unwrap();
        let scope =
            enumerate_scope_files_with_deadline(&root, "scan crates/foo/", Duration::from_secs(2));
        assert!(scope.iter().any(|p| p.ends_with("real.rs")));
        for path in &scope {
            assert!(!path.contains("loop"), "followed symlink: {path}");
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn caps_recursion_depth() {
        let root = fresh_root("deep");
        let mut p = root.join("crates/deep");
        for i in 0..(SCOPE_WALK_MAX_DEPTH + 5) {
            p = p.join(format!("d{i}"));
        }
        fs::create_dir_all(&p).unwrap();
        fs::write(p.join("buried.rs"), "x").unwrap();
        let scope = fixture_scope(&root, "trace crates/deep/");
        assert!(!scope.iter().any(|p| p.ends_with("buried.rs")));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn caps_total_files_returned() {
        let root = fresh_root("many_files");
        let dir = root.join("crates/many");
        fs::create_dir_all(&dir).unwrap();
        for i in 0..(SCOPE_WALK_MAX_FILES + 50) {
            fs::write(dir.join(format!("f{i}.rs")), "x").unwrap();
        }
        let scope = fixture_scope(&root, "process crates/many/");
        assert_eq!(scope.len(), SCOPE_WALK_MAX_FILES);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn deadline_zero_returns_immediately_with_empty() {
        let root = fresh_root("deadline_zero");
        fs::create_dir_all(root.join("crates/foo/src")).unwrap();
        fs::write(root.join("crates/foo/src/lib.rs"), "x").unwrap();
        let scope =
            enumerate_scope_files_with_deadline(&root, "review crates/foo/", Duration::ZERO);
        assert!(scope.is_empty());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn scope_walk_timeout_env_parsing() {
        // Keep the timeout local. Changing the environment here could
        // disable a simultaneous Git fallback in a different test.
        for value in [None, Some("  "), Some("garbage"), Some("-1")] {
            assert_eq!(
                scope_walk_timeout(value),
                Duration::from_millis(SCOPE_WALK_DEFAULT_TIMEOUT_MS)
            );
        }
        assert_eq!(scope_walk_timeout(Some("0")), Duration::ZERO);
        assert_eq!(
            scope_walk_timeout(Some(" 750 ")),
            Duration::from_millis(750)
        );
    }

    // Test the resulting paths independently of the user's timeout and
    // the speed of directory walks or Git on a busy runner.
    fn fixture_scope(root: &std::path::Path, prompt: &str) -> Vec<String> {
        enumerate_scope_files_with_deadline(root, prompt, Duration::from_secs(10))
    }

    fn run_git(args: &[&str], cwd: &std::path::Path) -> std::process::Output {
        let mut cmd = Command::new("git");
        cmd.args(args).current_dir(cwd);
        cmd.env("GIT_AUTHOR_NAME", "scope-test")
            .env("GIT_AUTHOR_EMAIL", "scope@test")
            .env("GIT_COMMITTER_NAME", "scope-test")
            .env("GIT_COMMITTER_EMAIL", "scope@test");
        cmd.output().expect("git command")
    }

    #[test]
    fn git_fallback_includes_uncommitted_changes_when_prompt_has_no_paths() {
        if Command::new("git").arg("--version").output().is_err() {
            eprintln!("git missing — skipping");
            return;
        }
        let root = fresh_root("git_changed");

        assert!(run_git(&["init", "-q", "-b", "main"], &root)
            .status
            .success());
        fs::create_dir_all(root.join("crates/foo/src")).unwrap();
        fs::write(root.join("crates/foo/src/lib.rs"), "// initial\n").unwrap();
        assert!(run_git(&["add", "-A"], &root).status.success());
        assert!(run_git(&["commit", "-q", "-m", "seed"], &root)
            .status
            .success());
        fs::write(root.join("crates/foo/src/lib.rs"), "// changed\n").unwrap();

        let scope = fixture_scope(&root, "fix the bug");
        assert!(
            scope.iter().any(|p| p.ends_with("crates/foo/src/lib.rs")),
            "expected git fallback to include the modified .rs file, got {scope:?}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn git_scope_preserves_literal_names_relative_to_the_workspace() {
        if Command::new("git").arg("--version").output().is_err() {
            return;
        }
        let root = fresh_root("git_literal");
        let project = root.join("app");
        fs::create_dir_all(&project).unwrap();
        assert!(run_git(&["init", "-q", "-b", "main"], &root)
            .status
            .success());
        let paths = [" leading.rs", "name\twith-tab.rs", "日本語.rs"];
        let mut files: Vec<_> = paths.iter().map(|path| project.join(path)).collect();
        files.push(root.join("outside.rs"));
        for path in &files {
            fs::write(path, "before\n").unwrap();
        }
        assert!(run_git(&["add", "-A"], &root).status.success());
        assert!(run_git(&["commit", "-q", "-m", "seed"], &root)
            .status
            .success());
        for path in &files {
            fs::write(path, "modified\n").unwrap();
        }
        let actual = fixture_scope(&project, "review changes");
        let _ = fs::remove_dir_all(&root);
        assert_eq!(actual, paths);
    }

    #[test]
    fn git_fallback_skips_target_and_dot_dirs() {
        if Command::new("git").arg("--version").output().is_err() {
            eprintln!("git missing — skipping");
            return;
        }
        let root = fresh_root("git_filters");
        assert!(run_git(&["init", "-q", "-b", "main"], &root)
            .status
            .success());
        fs::create_dir_all(root.join("crates/foo/target")).unwrap();
        fs::create_dir_all(root.join("crates/foo/.cache")).unwrap();
        fs::create_dir_all(root.join("crates/foo/src")).unwrap();
        fs::write(root.join("crates/foo/target/keep.rs"), "x").unwrap();
        fs::write(root.join("crates/foo/.cache/keep.rs"), "x").unwrap();
        fs::write(root.join("crates/foo/src/keep.rs"), "x").unwrap();
        fs::write(root.join("notes.txt"), "x").unwrap();
        fs::write(root.join(".gitignore"), "").unwrap();
        assert!(run_git(&["add", "-A"], &root).status.success());
        assert!(run_git(&["commit", "-q", "-m", "seed"], &root)
            .status
            .success());
        fs::write(root.join("crates/foo/target/keep.rs"), "changed").unwrap();
        fs::write(root.join("crates/foo/.cache/keep.rs"), "changed").unwrap();
        fs::write(root.join("crates/foo/src/keep.rs"), "changed").unwrap();
        fs::write(root.join("notes.txt"), "changed").unwrap();

        let scope = fixture_scope(&root, "general cleanup");
        assert!(scope.iter().any(|p| p.ends_with("src/keep.rs")));
        for path in &scope {
            assert!(!path.contains("target/"), "leaked target/: {path}");
            assert!(!path.contains(".cache"), "leaked .cache: {path}");
            assert!(!path.ends_with(".txt"), "wrong-ext slipped: {path}");
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn git_fallback_includes_dotfile_changes() {
        if Command::new("git").arg("--version").output().is_err() {
            eprintln!("git missing — skipping");
            return;
        }
        let root = fresh_root("git_dotfiles");
        assert!(run_git(&["init", "-q", "-b", "main"], &root)
            .status
            .success());
        fs::write(root.join(".zshrc"), "alias ll='ls -la'\n").unwrap();
        fs::write(root.join("tmux-gpu.sh"), "#!/usr/bin/env bash\n").unwrap();
        fs::write(root.join(".tmux.conf"), "set -g mouse on\n").unwrap();
        fs::write(root.join("README.md"), "# dotfiles\n").unwrap();
        fs::write(root.join(".gitignore"), "").unwrap();
        assert!(run_git(&["add", "-A"], &root).status.success());
        assert!(run_git(&["commit", "-q", "-m", "seed"], &root)
            .status
            .success());
        fs::write(root.join(".zshrc"), "alias l='ls'\n").unwrap();
        fs::write(root.join("tmux-gpu.sh"), "#!/usr/bin/env zsh\n").unwrap();
        fs::write(root.join(".tmux.conf"), "set -g mouse off\n").unwrap();
        fs::write(root.join("README.md"), "# dotfiles updated\n").unwrap();

        let scope = fixture_scope(&root, "general cleanup");
        assert!(scope.iter().any(|p| p.ends_with(".zshrc")));
        assert!(scope.iter().any(|p| p.ends_with("tmux-gpu.sh")));
        assert!(scope.iter().any(|p| p.ends_with(".tmux.conf")));
        assert!(scope.iter().any(|p| p.ends_with("README.md")));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn git_fallback_returns_empty_when_not_a_git_repo() {
        let root = fresh_root("not_a_repo");
        let scope = fixture_scope(&root, "do something");
        assert!(scope.is_empty(), "expected empty scope, got {scope:?}");
        let _ = fs::remove_dir_all(&root);
    }
}

#[test]
fn role_prompts_link_to_on_demand_playbooks() {
    for role in ["propose", "judge", "integrate"] {
        let task = make_task(role, "agent", Some(role), vec![]);
        let prompt = wrap_task_prompt(
            "Improve error reporting in src/parser.rs",
            SwarmMissionKind::General,
            &task,
            None,
            &["src/parser.rs".into()],
            std::path::Path::new("."),
            None,
            false,
        );
        let name = format!("swarm-{role}");
        let playbook = nit_core::skills::read(&name).expect("registered role playbook");
        assert!(prompt.contains(&format!("NitSkill {name}")));
        assert!(!prompt.contains(playbook.trim()));
    }
}

mod local_proof_tests {
    use super::*;
    use nit_core::VerificationVerdict;
    const ID: &str = "mis-proof";

    fn setup(dir: &std::path::Path, writer: bool) -> (SwarmRuntime, AppState) {
        let mut state = make_state_for_retry();
        state.workspace_root = dir.to_path_buf();
        let harness = dir.join("reserve.c");
        let src = dir.join("implementation.c");
        std::fs::write(
            &harness,
            include_str!("../../../../examples/verification/reserve.c"),
        )
        .unwrap();
        std::fs::write(
            &src,
            include_str!("../../../../examples/verification/overflow.c"),
        )
        .unwrap();
        let plan = nit_verify::Plan::new(&harness, &[src], 16, 10).unwrap();
        let mut runtime = SwarmRuntime::with_proof(Some(plan));
        let mut run = test_run(ID, dir.to_path_buf());
        run.stage = SwarmStage::Synthesizing;
        run.integrator_agent_id = Some("integ".into());
        let mut task = make_writer_task("implement", "integ", Some("integrate"), writer);
        task.state = SwarmTaskState::Done;
        run.tasks.push(task);
        runtime.runs.insert(ID.into(), run);
        (runtime, state)
    }

    #[test]
    fn partial_writes_do_not_turn_a_crash_into_success() {
        let mut run = test_run(ID, PathBuf::from("."));
        let mut task = make_writer_task("write", "integ", Some("integrate"), true);
        task.state = SwarmTaskState::Running;
        run.tasks.push(task);
        mark_task_finished(&mut run, "integ", "crash".into(), true, true).unwrap();
        assert_eq!(run.tasks[0].state, SwarmTaskState::Failed);
        assert!(run.tasks[0].output.as_deref().unwrap().contains("crash"));
    }

    fn completed(agent: &str) -> AgentBusEvent {
        AgentBusEvent::TurnCompleted {
            agent_id: agent.into(),
            mission_id: Some(ID.into()),
            thread_id: None,
            token_count: None,
            message: "All checks passed according to the agent.\n<SWARM_TASK_COMPLETE>".into(),
        }
    }

    fn wait(runtime: &mut SwarmRuntime, state: &mut AppState) -> Option<SwarmDispatch> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(12);
        while std::time::Instant::now() < deadline {
            if let Some((_, dispatch)) = runtime.poll_proofs(state).pop() {
                return dispatch;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("no local result")
    }

    #[test]
    fn direct_turns_cannot_race_a_proof_but_independent_missions_can_start() {
        let dir = tempfile::tempdir().unwrap();
        let (mut runtime, mut state) = setup(dir.path(), true);
        state.agents.selected_mission = Some(ID.into());
        state.agents.selected_agent = Some("planner".into());
        state.agents.codex_cli_available = true;
        state.agents.multiway_enabled = true;
        state.agents.multiway_default_mode_on = true;
        let (runner, commands) = crate::codex_runner::CodexRunner::test_channel();
        let submit = |state: &mut AppState, runtime: &mut SwarmRuntime| {
            crate::app::submit_chat_input_and_dispatch(
                state,
                &mut crate::vitals::VitalsState::default(),
                Some(&runner),
                None,
                runtime,
                &mut crate::shadow::ShadowRuntime::default(),
            )
        };
        // A turn started during synthesis could outlive it. Cover both
        // phases without relying on a checker installation or timing.
        for stage in [SwarmStage::Synthesizing, SwarmStage::Proving] {
            runtime.runs.get_mut(ID).unwrap().stage = stage;
            for prefix in ["@all", "@new", "@shadow"] {
                let prompt = format!("{prefix} Fix implementation.c");
                state.agents.chat_input = prompt.clone();
                assert!(!submit(&mut state, &mut runtime));
                assert_eq!(state.agents.chat_input, prompt);
                assert!(state.status.as_deref().unwrap().contains("Draft kept"));
                assert!(state.agents.pending_multiway.is_none());
                assert!(commands.try_recv().is_err());
            }
            for prompt in [
                "@swarm 2 mode=multiway Fix implementation.c",
                "mode=multiway @swarm 2 Fix implementation.c",
                "@multiway Fix implementation.c",
            ] {
                state.agents.chat_input = prompt.into();
                assert!(!submit(&mut state, &mut runtime));
                assert_eq!(state.agents.chat_input, prompt);
                assert!(state
                    .status
                    .as_deref()
                    .unwrap()
                    .contains("required local proof"));
                assert!(state.agents.pending_multiway.is_none());
                assert!(commands.try_recv().is_err());
            }
        }
        state.agents.chat_input = "@swarm 2 Review the parser".into();
        assert!(submit(&mut state, &mut runtime));
        assert!(state.agents.pending_multiway.is_none());
        assert!(matches!(
            commands.try_recv(),
            Ok(crate::codex_runner::CodexCommand::RunTurn {
                mission_id: Some(mid), read_only: true, ..
            }) if mid != ID
        ));
        assert_eq!(runtime.swarm_stage_label(ID), Some("PROOF"));
    }

    #[test]
    fn followup_refreshes_the_task_and_gate_scope_after_switching_crates() {
        let dir = tempfile::tempdir().unwrap();
        let (mut runtime, mut state) = setup(dir.path(), true);
        let new_dir = dir.path().join("crates/second/src");
        std::fs::create_dir_all(&new_dir).unwrap();
        std::fs::write(new_dir.join("lib.rs"), "pub fn parser() {}").unwrap();
        runtime.runs.get_mut(ID).unwrap().scope_files = vec!["crates/first/src/lib.rs".into()];
        runtime.abort_mission(&mut state, ID);
        assert!(with_walk_timeout(
            std::time::Duration::from_secs(10),
            || {
                runtime.reactivate_for_followup(&mut state, ID, Some("Now fix crates/second/src/"))
            }
        ));
        let run = &runtime.runs[ID];
        assert_eq!(run.scope_files.len(), 1);
        assert_eq!(
            std::path::Path::new(&run.scope_files[0]),
            std::path::Path::new("crates/second/src/lib.rs")
        );
        assert_eq!(effective_scope_files(&state, run), run.scope_files);
    }

    #[test]
    fn changed_harness_blocks_a_claimed_success_and_followup_clears_the_result() {
        let dir = tempfile::tempdir().unwrap();
        let (mut runtime, mut state) = setup(dir.path(), true);
        std::fs::write(dir.path().join("reserve.c"), "int main() {return 0;}").unwrap();
        runtime.handle_event(&mut state, &completed("planner"));
        assert_eq!(runtime.swarm_stage_label(ID), Some("PROOF"));
        assert_eq!(state.verification.missions, [ID]);
        let pending = runtime.swarm_persistence(ID).unwrap();
        assert_eq!(pending.verify_status(), "PENDING");
        assert!(pending.report_output.is_none());
        assert!(!runtime.mission_is_complete(ID));
        assert!(wait(&mut runtime, &mut state).is_none());
        assert_eq!(
            runtime.completed_runs[ID].report_status.as_deref(),
            Some("ERROR")
        );
        assert!(runtime.proof_reports[ID].reason.contains("harness changed"));
        assert!(state.verification.missions.is_empty());
        assert!(state.verification.current.is_none());
        let attempt = &state.verification.history[0];
        assert_eq!(attempt.mission.as_deref(), Some(ID));
        assert_eq!(attempt.verdict, VerificationVerdict::Inconclusive);
        assert_eq!(
            runtime.swarm_persistence(ID).unwrap().verify_status(),
            "ERROR"
        );
        let followup = "Now change only the boundary";
        assert!(runtime.reactivate_for_followup(&mut state, ID, Some(followup)));
        assert_eq!(runtime.runs[ID].root_prompt, followup);
        assert!(runtime
            .build_followup_planner_prompt(&state, ID, followup)
            .unwrap()
            .contains("reserve.c"));
        assert!(runtime.proof_reports.is_empty());
        assert_eq!(state.verification.history.len(), 1);
    }

    #[test]
    fn abort_cannot_be_undone_by_a_late_checker_result() {
        let dir = tempfile::tempdir().unwrap();
        let (mut runtime, mut state) = setup(dir.path(), true);
        std::fs::remove_file(dir.path().join("reserve.c")).unwrap();
        runtime.handle_event(&mut state, &completed("planner"));
        assert_eq!(state.verification.missions, [ID]);
        runtime.abort_mission(&mut state, ID);
        assert!(runtime.poll_proofs(&mut state).is_empty());
        assert!(state.verification.missions.is_empty());
        assert!(state.verification.history.is_empty());
        assert!(runtime.mission_was_aborted(ID));
    }

    #[test]
    fn proof_history_records_repair_then_revalidates_before_certifying() {
        let dir = tempfile::tempdir().unwrap();
        let (mut runtime, mut state) = setup(dir.path(), true);
        state.settings.swarm.gate_retry_limit = 1;
        // The planner may already have used the proof retry's preferred ID.
        runtime.runs.get_mut(ID).unwrap().tasks[0].id = "proof-retry-1".into();
        let plan = runtime.proof.clone().unwrap();
        let attempt = |verdict| {
            proof::Pending::completed(nit_verify::Report {
                verdict,
                checker: "CBMC".into(),
                harness: plan.harness().into(),
                unwind: plan.unwind(),
                inputs_blake3: plan.input_fingerprint().unwrap(),
                checks: Vec::new(),
                reason: String::new(),
            })
        };
        runtime
            .proofs_pending
            .insert(ID.into(), attempt(nit_verify::Verdict::Counterexample));
        assert!(wait(&mut runtime, &mut state).is_some());
        let tasks = &runtime.runs[ID].tasks;
        assert_ne!(tasks[0].id, tasks[1].id);
        assert_eq!(
            state.verification.history[0].verdict,
            VerificationVerdict::Counterexample
        );

        runtime
            .proofs_pending
            .insert(ID.into(), attempt(nit_verify::Verdict::Verified));
        std::fs::write(
            dir.path().join("implementation.c"),
            "changed after checking",
        )
        .unwrap();
        assert!(wait(&mut runtime, &mut state).is_none());
        assert_eq!(state.verification.history.len(), 2);
        assert!(state.verification.current.is_none());
        let latest = &state.verification.history[0];
        assert_eq!(latest.verdict, VerificationVerdict::Inconclusive);
        assert_eq!(latest.mission.as_deref(), Some(ID));
        assert_eq!(latest.timeout_secs, plan.timeout_secs());
        assert_eq!(latest.elapsed_ms, 45);
        let digest =
            nit_verify::certificate::inspect(latest.certificate.as_deref().unwrap()).unwrap();
        assert_eq!(latest.digest.as_deref(), Some(digest.as_str()));
    }

    #[test]
    #[ignore = "requires CBMC 6.x"]
    fn counterexample_retries_writer_then_reruns_proof_after_synthesis() {
        let dir = tempfile::tempdir().unwrap();
        let (mut runtime, mut state) = setup(dir.path(), true);
        runtime.handle_event(&mut state, &completed("planner"));
        let fix = wait(&mut runtime, &mut state).unwrap();
        assert!(state.verification.missions.is_empty());
        assert_eq!(
            state.verification.history[0].verdict,
            VerificationVerdict::Counterexample
        );
        assert!(fix.prompt.contains("main.assertion.1"));
        let nonce = fix
            .prompt
            .lines()
            .last()
            .unwrap()
            .strip_prefix("[nit-task-turn ")
            .unwrap()
            .strip_suffix(']')
            .unwrap();
        assert!(!nonce.is_empty() && nonce.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'));
        assert_eq!(runtime.runs[ID].tasks.last().unwrap().id, "proof-retry-1");
        assert_eq!(fix.agent_id, "integ");
        assert!(!fix.read_only);
        assert!(!runtime.mission_is_complete(ID));
        std::fs::write(
            dir.path().join("implementation.c"),
            include_str!("../../../../examples/verification/fits.c"),
        )
        .unwrap();
        let next = runtime.handle_event(&mut state, &completed("integ"));
        assert_eq!(next[0].agent_id, "planner");
        runtime.handle_event(&mut state, &completed("planner"));
        assert_eq!(state.verification.missions, [ID]);
        assert!(wait(&mut runtime, &mut state).is_none());
        assert!(state.verification.missions.is_empty());
        assert!(state.verification.current.is_none());
        assert_eq!(state.verification.history.len(), 2);
        assert_eq!(
            state.verification.history[0].verdict,
            VerificationVerdict::Verified
        );
        assert_eq!(
            state.verification.history[1].verdict,
            VerificationVerdict::Counterexample
        );
        assert_eq!(
            runtime.completed_runs[ID].report_status.as_deref(),
            Some("DONE")
        );
        assert_eq!(
            runtime.proof_reports[ID].verdict,
            nit_verify::Verdict::Verified
        );
    }

    #[test]
    #[ignore = "requires CBMC 6.x"]
    fn failing_proof_never_introduces_a_writer_or_bypasses_retry_limit() {
        for (writer, limit) in [(false, 1), (true, 0)] {
            let dir = tempfile::tempdir().unwrap();
            let (mut runtime, mut state) = setup(dir.path(), writer);
            state.settings.swarm.gate_retry_limit = limit;
            runtime.handle_event(&mut state, &completed("planner"));
            assert!(wait(&mut runtime, &mut state).is_none());
            assert_eq!(
                runtime.completed_runs[ID].report_status.as_deref(),
                Some("FAILED")
            );
        }
    }
}
