//! Swarm template / lab / parallel / propose_dispatch / shadow tests.
//! Verifies prompt construction, genome-landscape augment, role gates.

use super::*;

#[test]
fn swarm_bulk_preserves_operator_selected_ops_tab() {
    // The bulk template used to auto-switch the Agent Ops dock to DAG on
    // dispatch — operators reported that as a surprise that yanked focus
    // away from the tab they were watching. The dispatch now leaves
    // dock_tab alone; operators can switch to DAG themselves if they want
    // to watch the graph build.
    let (_workspace, mut state) = isolated_test_state();
    state.focus = PaneId::Notes;
    state.agents.dock_tab = AgentOpsTab::Roster;
    state.agents.agents.push(nit_core::AgentLane {
        id: "planner".into(),
        role: "Planner".into(),
        lane: "codex".into(),
        kind: nit_core::AgentLaneKind::Codex,
        status: nit_core::AgentStatus::Idle,
        heartbeat_age_secs: 0,
        queue_len: 0,
        current_mission: None,
        shadow: false,
        last_message: String::new(),
    });
    state.agents.agents.push(nit_core::AgentLane {
        id: "worker".into(),
        role: "Worker".into(),
        lane: "codex".into(),
        kind: nit_core::AgentLaneKind::Codex,
        status: nit_core::AgentStatus::Idle,
        heartbeat_age_secs: 0,
        queue_len: 0,
        current_mission: None,
        shadow: false,
        last_message: String::new(),
    });
    state.agents.chat_input = "@swarm 2 template=bulk do thing".into();
    state.agents.chat_input_cursor = state.agents.chat_input.chars().count();
    state.agents.selected_agent = state.agents.agents.first().map(|lane| lane.id.clone());
    state.agents.codex_cli_available = true;
    let (runner, _commands) = crate::codex_runner::CodexRunner::test_channel();
    let mut vitals = VitalsState::default();
    let mut swarm = SwarmRuntime::default();

    assert!(handle_agent_station_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        &mut vitals,
        Some(&runner),
        None,
        &mut swarm
    ));
    assert_eq!(state.agents.dock_tab, AgentOpsTab::Roster);
}

#[test]
fn swarm_auto_detects_template_line_without_prefix() {
    let (_workspace, mut state) = isolated_test_state();
    state.focus = PaneId::Notes;
    state.agents.agents.push(nit_core::AgentLane {
        id: "planner".into(),
        role: "Planner".into(),
        lane: "codex".into(),
        kind: nit_core::AgentLaneKind::Codex,
        status: nit_core::AgentStatus::Idle,
        heartbeat_age_secs: 0,
        queue_len: 0,
        current_mission: None,
        shadow: false,
        last_message: String::new(),
    });
    state.agents.agents.push(nit_core::AgentLane {
        id: "worker".into(),
        role: "Worker".into(),
        lane: "codex".into(),
        kind: nit_core::AgentLaneKind::Codex,
        status: nit_core::AgentStatus::Idle,
        heartbeat_age_secs: 0,
        queue_len: 0,
        current_mission: None,
        shadow: false,
        last_message: String::new(),
    });

    state.agents.chat_input =
        "You are the SWARM PLANNER inside nit.\nTemplate: `parallel`\nDo thing.".into();
    state.agents.chat_input_cursor = state.agents.chat_input.chars().count();
    state.agents.selected_agent = state.agents.agents.first().map(|lane| lane.id.clone());
    state.agents.codex_cli_available = true;
    let (runner, _commands) = crate::codex_runner::CodexRunner::test_channel();
    let mut vitals = VitalsState::default();
    let mut swarm = SwarmRuntime::default();

    assert!(handle_agent_station_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        &mut vitals,
        Some(&runner),
        None,
        &mut swarm
    ));
    assert!(state.agents.missions.iter().any(|mission| mission.swarm));
    assert!(state
        .agents
        .missions
        .first()
        .is_some_and(|mission| mission.title.contains("Swarm[parallel]")));
}

#[test]
fn swarm_auto_detects_swarm_role_and_uses_default_template() {
    let (_workspace, mut state) = isolated_test_state();
    state.focus = PaneId::Notes;
    state.agents.dock_tab = AgentOpsTab::Roster;
    state.agents.swarm_default_template = "bulk".into();
    state.agents.agents.push(nit_core::AgentLane {
        id: "planner".into(),
        role: "Planner".into(),
        lane: "codex".into(),
        kind: nit_core::AgentLaneKind::Codex,
        status: nit_core::AgentStatus::Idle,
        heartbeat_age_secs: 0,
        queue_len: 0,
        current_mission: None,
        shadow: false,
        last_message: String::new(),
    });
    state.agents.agents.push(nit_core::AgentLane {
        id: "worker".into(),
        role: "Worker".into(),
        lane: "codex".into(),
        kind: nit_core::AgentLaneKind::Codex,
        status: nit_core::AgentStatus::Idle,
        heartbeat_age_secs: 0,
        queue_len: 0,
        current_mission: None,
        shadow: false,
        last_message: String::new(),
    });
    state.agents.chat_input = "You are the SWARM SYNTHESIZER.\nCombine agent outputs.".into();
    state.agents.chat_input_cursor = state.agents.chat_input.chars().count();
    state.agents.selected_agent = state.agents.agents.first().map(|lane| lane.id.clone());
    state.agents.codex_cli_available = true;
    let (runner, _commands) = crate::codex_runner::CodexRunner::test_channel();
    let mut vitals = VitalsState::default();
    let mut swarm = SwarmRuntime::default();

    assert!(handle_agent_station_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        &mut vitals,
        Some(&runner),
        None,
        &mut swarm
    ));
    assert_eq!(state.agents.dock_tab, AgentOpsTab::Roster);
    assert!(state
        .agents
        .missions
        .first()
        .is_some_and(|mission| mission.title.contains("Swarm[bulk]")));
}

#[test]
fn swarm_auto_detects_plain_prompt_when_bulk_template_selected() {
    let (_workspace, mut state) = isolated_test_state();
    state.focus = PaneId::Notes;
    state.agents.dock_tab = AgentOpsTab::Roster;
    state.agents.swarm_default_template = "bulk".into();
    state.agents.agents.push(nit_core::AgentLane {
        id: "planner".into(),
        role: "Planner".into(),
        lane: "codex".into(),
        kind: nit_core::AgentLaneKind::Codex,
        status: nit_core::AgentStatus::Idle,
        heartbeat_age_secs: 0,
        queue_len: 0,
        current_mission: None,
        shadow: false,
        last_message: String::new(),
    });
    state.agents.agents.push(nit_core::AgentLane {
        id: "worker".into(),
        role: "Worker".into(),
        lane: "codex".into(),
        kind: nit_core::AgentLaneKind::Codex,
        status: nit_core::AgentStatus::Idle,
        heartbeat_age_secs: 0,
        queue_len: 0,
        current_mission: None,
        shadow: false,
        last_message: String::new(),
    });
    state.agents.chat_input = "do a quick repo health check and suggest next steps".into();
    state.agents.chat_input_cursor = state.agents.chat_input.chars().count();
    state.agents.selected_agent = state.agents.agents.first().map(|lane| lane.id.clone());
    state.agents.codex_cli_available = true;
    let (runner, _commands) = crate::codex_runner::CodexRunner::test_channel();
    let mut vitals = VitalsState::default();
    let mut swarm = SwarmRuntime::default();

    assert!(handle_agent_station_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        &mut vitals,
        Some(&runner),
        None,
        &mut swarm
    ));
    assert_eq!(state.agents.dock_tab, AgentOpsTab::Roster);
    assert!(state
        .agents
        .missions
        .first()
        .is_some_and(|mission| mission.title.contains("Swarm[bulk]")));
}

#[test]
fn swarm_autostart_keeps_the_team_with_one_active_turn() {
    let (_workspace, mut state) = isolated_test_state();
    state.focus = PaneId::Notes;
    state.agents.swarm_default_template = "bulk".into();
    state.agents.codex_max_parallel_turns = 1;
    for idx in 0..6 {
        let id = if idx == 0 {
            "planner".to_string()
        } else {
            format!("worker-{idx}")
        };
        state.agents.agents.push(nit_core::AgentLane {
            id,
            role: "Codex".into(),
            lane: "codex".into(),
            kind: nit_core::AgentLaneKind::Codex,
            status: nit_core::AgentStatus::Idle,
            heartbeat_age_secs: 0,
            queue_len: 0,
            current_mission: None,
            shadow: false,
            last_message: String::new(),
        });
    }
    state.agents.chat_input = "do a quick repo health check and suggest next steps".into();
    state.agents.chat_input_cursor = state.agents.chat_input.chars().count();
    state.agents.selected_agent = state.agents.agents.first().map(|lane| lane.id.clone());
    state.agents.codex_cli_available = true;
    let (runner, _commands) = crate::codex_runner::CodexRunner::test_channel();
    let mut vitals = VitalsState::default();
    let mut swarm = SwarmRuntime::default();

    assert!(handle_agent_station_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        &mut vitals,
        Some(&runner),
        None,
        &mut swarm
    ));
    let mission = state.agents.missions.first().unwrap();
    assert_eq!(swarm.session_config(&mission.id).unwrap().size, 4);
    assert_eq!(mission.assigned_agents, ["planner"]);
}

#[test]
fn swarm_uses_roster_default_template_when_argument_missing() {
    let (_workspace, mut state) = isolated_test_state();
    state.focus = PaneId::Notes;
    state.agents.swarm_default_template = "parallel".into();
    state.agents.agents.push(nit_core::AgentLane {
        id: "planner".into(),
        role: "Planner".into(),
        lane: "codex".into(),
        kind: nit_core::AgentLaneKind::Codex,
        status: nit_core::AgentStatus::Idle,
        heartbeat_age_secs: 0,
        queue_len: 0,
        current_mission: None,
        shadow: false,
        last_message: String::new(),
    });
    state.agents.agents.push(nit_core::AgentLane {
        id: "worker".into(),
        role: "Worker".into(),
        lane: "codex".into(),
        kind: nit_core::AgentLaneKind::Codex,
        status: nit_core::AgentStatus::Idle,
        heartbeat_age_secs: 0,
        queue_len: 0,
        current_mission: None,
        shadow: false,
        last_message: String::new(),
    });
    state.agents.chat_input = "@swarm 2 do thing".into();
    state.agents.chat_input_cursor = state.agents.chat_input.chars().count();
    state.agents.selected_agent = state.agents.agents.first().map(|lane| lane.id.clone());
    state.agents.codex_cli_available = true;
    let (runner, _commands) = crate::codex_runner::CodexRunner::test_channel();
    let mut vitals = VitalsState::default();
    let mut swarm = SwarmRuntime::default();

    assert!(handle_agent_station_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        &mut vitals,
        Some(&runner),
        None,
        &mut swarm
    ));
    assert!(state
        .agents
        .missions
        .first()
        .is_some_and(|mission| mission.title.contains("Swarm[parallel]")));
}

#[test]
fn swarm_uses_roster_default_mission_when_argument_missing() {
    let (_workspace, mut state) = isolated_test_state();
    state.focus = PaneId::Notes;
    state.agents.swarm_default_template = "parallel".into();
    state.agents.swarm_default_mission = "research".into();
    state.agents.agents.push(nit_core::AgentLane {
        id: "planner".into(),
        role: "Planner".into(),
        lane: "codex".into(),
        kind: nit_core::AgentLaneKind::Codex,
        status: nit_core::AgentStatus::Idle,
        heartbeat_age_secs: 0,
        queue_len: 0,
        current_mission: None,
        shadow: false,
        last_message: String::new(),
    });
    state.agents.agents.push(nit_core::AgentLane {
        id: "worker".into(),
        role: "Worker".into(),
        lane: "codex".into(),
        kind: nit_core::AgentLaneKind::Codex,
        status: nit_core::AgentStatus::Idle,
        heartbeat_age_secs: 0,
        queue_len: 0,
        current_mission: None,
        shadow: false,
        last_message: String::new(),
    });
    state.agents.chat_input = "@swarm 2 read papers and compare ideas".into();
    state.agents.chat_input_cursor = state.agents.chat_input.chars().count();
    state.agents.selected_agent = state.agents.agents.first().map(|lane| lane.id.clone());
    state.agents.codex_cli_available = true;
    let (runner, _commands) = crate::codex_runner::CodexRunner::test_channel();
    let mut vitals = VitalsState::default();
    let mut swarm = SwarmRuntime::default();

    assert!(handle_agent_station_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        &mut vitals,
        Some(&runner),
        None,
        &mut swarm
    ));
    assert!(state
        .agents
        .missions
        .first()
        .is_some_and(|mission| mission.title.contains("(research)")));
}

#[test]
fn explicit_prompt_mission_overrides_roster_default_mission() {
    let (_workspace, mut state) = isolated_test_state();
    state.focus = PaneId::Notes;
    state.agents.swarm_default_template = "parallel".into();
    state.agents.swarm_default_mission = "general".into();
    state.agents.agents.push(nit_core::AgentLane {
        id: "planner".into(),
        role: "Planner".into(),
        lane: "codex".into(),
        kind: nit_core::AgentLaneKind::Codex,
        status: nit_core::AgentStatus::Idle,
        heartbeat_age_secs: 0,
        queue_len: 0,
        current_mission: None,
        shadow: false,
        last_message: String::new(),
    });
    state.agents.agents.push(nit_core::AgentLane {
        id: "worker".into(),
        role: "Worker".into(),
        lane: "codex".into(),
        kind: nit_core::AgentLaneKind::Codex,
        status: nit_core::AgentStatus::Idle,
        heartbeat_age_secs: 0,
        queue_len: 0,
        current_mission: None,
        shadow: false,
        last_message: String::new(),
    });
    state.agents.chat_input = "@swarm 2 Mission: research\nread papers and compare ideas".into();
    state.agents.chat_input_cursor = state.agents.chat_input.chars().count();
    state.agents.selected_agent = state.agents.agents.first().map(|lane| lane.id.clone());
    state.agents.codex_cli_available = true;
    let (runner, _commands) = crate::codex_runner::CodexRunner::test_channel();
    let mut vitals = VitalsState::default();
    let mut swarm = SwarmRuntime::default();

    assert!(handle_agent_station_key(
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        &mut vitals,
        Some(&runner),
        None,
        &mut swarm
    ));
    assert!(state
        .agents
        .missions
        .first()
        .is_some_and(|mission| mission.title.contains("(research)")));
}

#[test]
fn propose_dispatch_distinguishes_unavailable_analysis_from_zero_functions() {
    let mut state = state_for_test_in_workspace("propose-landscape");
    let scope = ["broken.rs".to_owned(), "constants.rs".to_owned()];
    for (rel, source) in scope.iter().zip(["fn parse({", "const N: usize = 3;"]) {
        let path = state.workspace_root.join(rel);
        let report = nit_core::compute_source_report(source, &path);
        state.genome_reports.insert(path, report);
    }
    let section =
        super::super::dispatch::build_propose_genome_landscape(&state, &scope, Some("propose"))
            .expect("landscape section should be produced when reports exist");
    assert!(section.contains("GENOME LANDSCAPE"));
    assert!(
        section.contains("\"broken.rs\": source analysis unavailable"),
        "{section}"
    );
    assert!(
        section.contains("\"constants.rs\": 0 functions"),
        "{section}"
    );
}

#[test]
fn landscape_prioritizes_three_function_ranges_across_scope_without_scoring_presets() {
    let mut state = state_for_test();
    let scope = vec!["a.rs".to_string(), "b.rs".into(), "a.rs".into()];
    for (rel, source) in [
        ("a.rs", "fn a() { if true { if false {} } }\nfn b() { if true {} }\nfn c() {}"),
        ("b.rs", "fn f() { if true { if true { return; } } }\nfn g() { if true {} if false {} }\nfn h() {}"),
    ] {
        let path = state.workspace_root.join(rel);
        let report = nit_core::compute_source_report(source, &path);
        state.genome_reports.insert(path, report);
    }
    let section =
        super::super::dispatch::build_propose_genome_landscape(&state, &scope, Some("review"))
            .unwrap();
    assert_eq!(section.matches("control-flow nodes").count(), 3);
    let first = section
        .find("\"b.rs\" lines 1-1: 3 control-flow nodes, nesting-weighted count 6")
        .unwrap();
    let second = section.find("\"a.rs\" lines 1-1").unwrap();
    let third = section.find("\"b.rs\" lines 2-2").unwrap();
    assert!(first < second && second < third);
    assert_eq!(section.matches("3 functions").count(), 2);
    for misleading in ["THRESHOLDS BREACHED", "MANDATORY", "worst-scoring"] {
        assert!(!section.contains(misleading), "{section}");
    }
    state.settings.genome.genome_context_enabled = false;
    assert!(
        super::super::dispatch::build_propose_genome_landscape(&state, &scope, Some("review"))
            .is_none()
    );
}

#[test]
fn propose_dispatch_has_no_landscape_when_reports_are_empty() {
    // Cold cache: no reports loaded yet. Builder returns None and the
    // proposer dispatches without a landscape section (acceptable per the
    // design — don't block the agent on scan completion).
    let state = state_for_test_in_workspace("propose-no-landscape");
    let rel = "src/lib.rs".to_string();
    let section = super::super::dispatch::build_propose_genome_landscape(
        &state,
        std::slice::from_ref(&rel),
        Some("propose"),
    );
    assert!(section.is_none());
}

#[test]
fn shadow_proposer_prompt_receives_genome_landscape() {
    // Shadow proposer augmentation uses the active editor buffer's path as
    // the scope. Seed a report for that path; augment; assert the prompt
    // carries the landscape block.
    let mut state = state_for_test_in_workspace("shadow-landscape");
    let file = state.workspace_root.join("main.rs");
    fs::write(&file, "fn main() {}\n").unwrap();
    // Rebind the active editor buffer to the scope file so the shadow
    // augmenter derives its path from `state.editor_buffer()`.
    let text = std::fs::read_to_string(&file).unwrap();
    let buf = nit_core::Buffer::from_str("editor", &text, Some(file.clone()));
    let buf_id = state.active_editor_buffer_id;
    state.buffers[buf_id] = buf;

    state.genome_reports.insert(
        file.clone(),
        nit_core::compute_source_report("fn main() {}", &file),
    );

    let mut dispatch = crate::shadow::ShadowDispatch {
        // Shadow lane id format: <base>#shadow-<run>-<role>
        agent_id: "codex-main#shadow-01-propose-a".into(),
        prompt: String::from("original prompt body"),
        mission_id: None,
        prompt_msg_idx: None,
    };
    super::augment_shadow_prompt_with_landscape(&state, &mut dispatch);

    assert!(dispatch.prompt.contains("original prompt body"));
    assert!(
        dispatch.prompt.contains("GENOME LANDSCAPE"),
        "prompt was: {}",
        dispatch.prompt
    );
    assert!(dispatch.prompt.contains("\"main.rs\": 1 function"));
}

#[test]
fn shadow_judge_role_receives_judge_framing_not_propose_framing() {
    // The landscape framing differs by role (propose / judge / integrate).
    // Shadow's "judge" lane maps to the "judge" framing — verify the
    // judge-specific wording appears.
    let mut state = state_for_test_in_workspace("shadow-judge-landscape");
    let file = state.workspace_root.join("main.rs");
    fs::write(&file, "fn main() {}\n").unwrap();
    let text = std::fs::read_to_string(&file).unwrap();
    let buf = nit_core::Buffer::from_str("editor", &text, Some(file.clone()));
    let buf_id = state.active_editor_buffer_id;
    state.buffers[buf_id] = buf;

    state.genome_reports.insert(
        file.clone(),
        nit_core::compute_source_report("fn main() {}", &file),
    );

    let mut dispatch = crate::shadow::ShadowDispatch {
        agent_id: "codex-main#shadow-01-judge".into(),
        prompt: String::new(),
        mission_id: None,
        prompt_msg_idx: None,
    };
    super::augment_shadow_prompt_with_landscape(&state, &mut dispatch);
    assert!(
        dispatch
            .prompt
            .contains("Compare proposals against the requested behavior"),
        "judge framing missing; prompt was: {}",
        dispatch.prompt
    );
}

#[test]
fn shadow_review_role_uses_integrate_framing() {
    // Shadow review uses the integration role for its final check.
    let mut state = state_for_test_in_workspace("shadow-review-landscape");
    let file = state.workspace_root.join("main.rs");
    fs::write(&file, "fn main() {}\n").unwrap();
    let text = std::fs::read_to_string(&file).unwrap();
    let buf = nit_core::Buffer::from_str("editor", &text, Some(file.clone()));
    let buf_id = state.active_editor_buffer_id;
    state.buffers[buf_id] = buf;

    state.genome_reports.insert(
        file.clone(),
        nit_core::compute_source_report("fn main() {}", &file),
    );

    let mut dispatch = crate::shadow::ShadowDispatch {
        agent_id: "codex-main#shadow-01-review".into(),
        prompt: String::new(),
        mission_id: None,
        prompt_msg_idx: None,
    };
    super::augment_shadow_prompt_with_landscape(&state, &mut dispatch);
    assert!(
        dispatch.prompt.contains("Keep edits within scope"),
        "integrate framing missing; prompt was: {}",
        dispatch.prompt
    );
}

#[test]
fn swarm_dispatch_augment_gates_non_landscape_roles() {
    // research / test / planner must NOT receive a landscape section —
    // they either operate on external sources or run verification commands,
    // neither of which wants unrelated source observations bloating the prompt.
    let state = state_for_test_in_workspace("swarm-role-gate");
    let swarm = crate::swarm::SwarmRuntime::default();
    for role in ["research", "test", "planner", "computational-research"] {
        let mut dispatch = crate::swarm::SwarmDispatch {
            read_only: true,
            agent_id: format!("clone-{role}"),
            mission_id: "mission-xyz".into(),
            prompt: format!("{role} prompt"),
            task_role: Some(role.into()),
        };
        let original = dispatch.prompt.clone();
        super::augment_dispatch_prompt_with_landscape(&state, &swarm, &mut dispatch);
        assert_eq!(
            dispatch.prompt, original,
            "role '{role}' must not receive landscape"
        );
        assert!(
            !dispatch.prompt.contains("GENOME LANDSCAPE"),
            "role '{role}' prompt leaked a GENOME LANDSCAPE section"
        );
    }
}

// Task-level prompts (what each agent actually receives) must be identical
// across swarm templates for the same role. Template only affects the
// PLANNER prompt and DAG scheduling (single-writer invariant, concurrent
// integrate fan-out, DAG shape) — it does NOT affect what a dispatched
// propose/judge/integrate/review role sees. `wrap_task_prompt` takes no
// template argument, so the output is necessarily template-agnostic, but
// this test catches any future drift and proves the landscape augment
// produces byte-identical output for lab vs parallel dispatches of the
// same role.
#[test]
fn lab_and_parallel_templates_produce_equivalent_propose_prompts() {
    use crate::swarm::{
        test_runtime_with_running_tasks_and_template, SwarmDispatch, SwarmTemplateForTests,
    };

    let mut state = state_for_test_in_workspace("swarm-template-parity");
    let rel = "src/lib.rs".to_string();
    let abs = state.workspace_root.join(&rel);
    fs::create_dir_all(abs.parent().unwrap()).unwrap();
    fs::write(&abs, "fn main() {}\n").unwrap();
    state.genome_reports.insert(
        abs.clone(),
        nit_core::compute_source_report("fn main() {}", &abs),
    );

    let mut parallel_runtime = test_runtime_with_running_tasks_and_template(
        "mission-parallel",
        &[("clone-1", "propose")],
        SwarmTemplateForTests::Parallel,
    );
    parallel_runtime.set_scope_files_for_test("mission-parallel", vec![rel.clone()]);

    let mut lab_runtime = test_runtime_with_running_tasks_and_template(
        "mission-lab",
        &[("clone-1", "propose")],
        SwarmTemplateForTests::Lab,
    );
    lab_runtime.set_scope_files_for_test("mission-lab", vec![rel.clone()]);

    let make_dispatch = |mission: &str| SwarmDispatch {
        read_only: true,
        agent_id: "clone-1".into(),
        mission_id: mission.into(),
        prompt: "propose task body".into(),
        task_role: Some("propose".into()),
    };

    let mut parallel_dispatch = make_dispatch("mission-parallel");
    super::augment_dispatch_prompt_with_landscape(
        &state,
        &parallel_runtime,
        &mut parallel_dispatch,
    );

    let mut lab_dispatch = make_dispatch("mission-lab");
    super::augment_dispatch_prompt_with_landscape(&state, &lab_runtime, &mut lab_dispatch);

    let parallel_landscape = parallel_dispatch
        .prompt
        .split_once("## GENOME LANDSCAPE")
        .map(|(_, rest)| rest)
        .expect("parallel dispatch missing landscape");
    let lab_landscape = lab_dispatch
        .prompt
        .split_once("## GENOME LANDSCAPE")
        .map(|(_, rest)| rest)
        .expect("lab dispatch missing landscape");
    assert_eq!(
        parallel_landscape, lab_landscape,
        "landscape content must be template-agnostic"
    );

    for expected in [
        "GENOME LANDSCAPE",
        "Ground proposals in the requested behavior",
        "1 function",
        "src/lib.rs",
    ] {
        assert!(
            parallel_dispatch.prompt.contains(expected),
            "parallel prompt missing: {expected}"
        );
        assert!(
            lab_dispatch.prompt.contains(expected),
            "lab prompt missing: {expected}"
        );
    }
}

// Landscape augment fires for every landscape-eligible role under the
// lab template — proves the strong clauses aren't gated on parallel.
#[test]
fn lab_template_augments_all_landscape_roles() {
    use crate::swarm::{test_runtime_with_running_tasks_and_template, SwarmTemplateForTests};

    let mut state = state_for_test_in_workspace("swarm-lab-role-coverage");
    let rel = "src/lib.rs".to_string();
    let abs = state.workspace_root.join(&rel);
    fs::create_dir_all(abs.parent().unwrap()).unwrap();
    fs::write(&abs, "fn main() {}\n").unwrap();
    state.genome_reports.insert(
        abs.clone(),
        nit_core::compute_source_report("fn main() {}", &abs),
    );

    for role in ["propose", "integrate", "judge", "review"] {
        let mut rt = test_runtime_with_running_tasks_and_template(
            &format!("mission-{role}"),
            &[("clone-1", role)],
            SwarmTemplateForTests::Lab,
        );
        rt.set_scope_files_for_test(&format!("mission-{role}"), vec![rel.clone()]);

        let mut dispatch = crate::swarm::SwarmDispatch {
            read_only: true,
            agent_id: "clone-1".into(),
            mission_id: format!("mission-{role}"),
            prompt: format!("{role} task body"),
            task_role: Some(role.into()),
        };
        super::augment_dispatch_prompt_with_landscape(&state, &rt, &mut dispatch);

        assert!(
            dispatch.prompt.contains("GENOME LANDSCAPE"),
            "lab-template {role} dispatch missing landscape"
        );
        assert!(
            dispatch.prompt.contains("src/lib.rs") && dispatch.prompt.contains("1 function"),
            "lab-template {role} dispatch must include source context only"
        );
    }
}

// Review dispatches receive read-only review guidance instead of proposal instructions.
#[test]
fn swarm_review_role_receives_genome_landscape() {
    use crate::swarm::SwarmRuntime;

    // Seed the scope and a cached report so the landscape builder has
    // content. Use the same `state_for_test_in_workspace` scaffold as the
    // propose-landscape tests for consistency.
    let mut state = state_for_test_in_workspace("swarm-review-landscape");
    let rel = "src/lib.rs".to_string();
    let abs = state.workspace_root.join(&rel);
    fs::create_dir_all(abs.parent().unwrap()).unwrap();
    fs::write(&abs, "fn main() {}\n").unwrap();
    state.genome_reports.insert(
        abs.clone(),
        nit_core::compute_source_report("fn main() {}", &abs),
    );

    // Reviewers should verify findings against the current source.
    let section = super::super::dispatch::build_propose_genome_landscape(
        &state,
        std::slice::from_ref(&rel),
        Some("review"),
    )
    .expect("review framing should produce a landscape section");
    assert!(section.contains("GENOME LANDSCAPE"));
    assert!(section.contains("Trace relevant paths in the current source"));
    assert!(
        section.contains("Cite concrete failures or risks"),
        "review framing should require actionable evidence"
    );
    assert!(section.contains("src/lib.rs"));
    assert!(section.contains("1 function"));

    // And the runtime-wide augment helper must now include review in its
    // eligible-role set. Build a SwarmRuntime with a run that has
    // `scope_files = [rel]` via the existing fixture.
    let mut runtime: SwarmRuntime =
        crate::swarm::test_runtime_with_running_tasks("mission-review", &[("clone-1", "review")]);
    // Point the run's scope_files at our seeded file so the augment helper
    // can resolve it. `scope_files_for_mission` is public; we mutate via a
    // test-only fixture accessor below.
    runtime.set_scope_files_for_test("mission-review", vec![rel.clone()]);

    let mut dispatch = crate::swarm::SwarmDispatch {
        read_only: true,
        agent_id: "clone-1".into(),
        mission_id: "mission-review".into(),
        prompt: "review task body".into(),
        task_role: Some("review".into()),
    };
    super::augment_dispatch_prompt_with_landscape(&state, &runtime, &mut dispatch);

    assert!(
        dispatch.prompt.contains("review task body"),
        "original body preserved"
    );
    assert!(
        dispatch.prompt.contains("GENOME LANDSCAPE"),
        "review dispatch must receive the landscape section"
    );
    assert!(dispatch
        .prompt
        .contains("Trace relevant paths in the current source"));
    assert!(dispatch.prompt.contains("1 function"));
}

fn routing_lane(id: &str, kind: nit_core::AgentLaneKind) -> nit_core::AgentLane {
    nit_core::AgentLane {
        id: id.into(),
        role: "worker".into(),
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
fn swarm_all_without_marks_uses_only_the_selected_provider_and_excludes_helpers() {
    use nit_core::AgentLaneKind::{Claude, Codex};
    let dir = tempfile::tempdir().unwrap();
    let mut state = state_for_test();
    state.workspace_root = dir.path().to_owned();
    let mut helper = routing_lane("planner#shadow-run", Codex);
    helper.shadow = true;
    state.agents.agents = vec![
        routing_lane("planner", Codex),
        routing_lane("unmarked", Codex),
        routing_lane("missing-runner", Claude),
        routing_lane("planner#chat-clone-01", Codex),
        helper,
    ];
    state.agents.rebuild_agents_index();
    state.agents.codex_cli_available = true;
    state.agents.claude_cli_available = true;
    state.agents.selected_agent = Some("planner".into());
    state.agents.chat_input = "@swarm all check the parser".into();
    let (runner, _commands) = crate::codex_runner::CodexRunner::test_channel();
    let mut swarm = SwarmRuntime::default();
    submit_chat_input_and_dispatch(
        &mut state,
        &mut VitalsState::default(),
        Some(&runner),
        None,
        &mut swarm,
        &mut crate::shadow::ShadowRuntime::default(),
    );
    let mission = state.agents.missions.first().expect("all starts a team");
    assert_eq!(swarm.session_config(&mission.id).unwrap().size, 2);
    assert_eq!(mission.assigned_agents, ["planner"]);
    assert_eq!(
        crate::app::chat_input::broadcast_target_agents(&state, Some(&mission.id)),
        ["planner"]
    );
    let global = crate::app::chat_input::broadcast_target_agents(&state, None);
    assert_eq!(global, ["planner", "unmarked", "missing-runner"]);
}

#[test]
fn swarm_bulk_honors_explicit_sizes_and_marks_and_counts_all_runnable_lanes() {
    use crate::swarm::DEFAULT_SWARM_SIZE;
    use nit_core::AgentLaneKind::{Claude, Codex};
    for (request, marked, expected) in [
        ("template=bulk", 0, DEFAULT_SWARM_SIZE),
        ("all template=bulk", 0, 21),
        ("all template=bulk", 1, 2),
        ("all template=bulk", 16, 17),
        ("24 template=bulk", 0, 24),
        ("1025 template=bo", 0, 1025),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_for_test();
        state.workspace_root = dir.path().to_owned();
        state.agents.agents = vec![
            routing_lane("planner", Codex),
            routing_lane("missing-runner", Claude),
        ];
        for index in 0..20 {
            let id = format!("worker-{index}");
            state.agents.agents.push(routing_lane(&id, Codex));
            if index < marked {
                state.agents.swarm_priority_agent_ids.insert(id);
            }
        }
        state.agents.rebuild_agents_index();
        state.agents.codex_cli_available = true;
        state.agents.claude_cli_available = true;
        if marked > 0 {
            state
                .agents
                .swarm_priority_agent_ids
                .insert("missing-runner".into());
        }
        state.agents.selected_agent = Some("planner".into());
        state.agents.chat_input = format!("@swarm {request} review the parser");
        let (runner, _commands) = crate::codex_runner::CodexRunner::test_channel();
        let mut swarm = SwarmRuntime::default();
        submit_chat_input_and_dispatch(
            &mut state,
            &mut VitalsState::default(),
            Some(&runner),
            None,
            &mut swarm,
            &mut crate::shadow::ShadowRuntime::default(),
        );
        let mission = state.agents.missions.first().unwrap();
        assert_eq!(
            swarm.session_config(&mission.id).unwrap().size,
            expected,
            "{request}"
        );
        let agents = &mission.assigned_agents;
        assert_eq!(agents.len(), marked + 1);
        assert_eq!(agents[0], "planner");
        for (index, id) in agents[1..].iter().enumerate() {
            assert_eq!(id, &format!("worker-{index}"));
        }
        assert_eq!(state.agents.agents.len(), 22);
    }
}

#[test]
fn swarm_chat_clone_reuse_does_not_inherit_a_claude_session() {
    use crate::swarm::{cleanup_idle_chat_clone, create_chat_clone};
    let mut state = state_for_test();
    state.agents.agents = vec![routing_lane("main", nit_core::AgentLaneKind::Claude)];
    state.agents.rebuild_agents_index();
    let clone = create_chat_clone(&mut state, "main").unwrap();
    state
        .agents
        .claude_session_ids
        .insert(clone.clone(), "previous".into());
    state.agents.claude_used_tokens.insert(clone.clone(), 800);
    state
        .agents
        .claude_mission_session_ids
        .entry("mp-pane-00-chat".into())
        .or_default()
        .insert(clone.clone(), "previous".into());
    state
        .agents
        .claude_session_ids
        .insert("main".into(), "keep".into());
    cleanup_idle_chat_clone(&mut state, &clone);
    let next = create_chat_clone(&mut state, "main").unwrap();
    assert_eq!(next, clone);
    assert!(!state.agents.claude_session_ids.contains_key(&next));
    assert!(!state.agents.claude_used_tokens.contains_key(&next));
    assert!(!state
        .agents
        .claude_mission_session_ids
        .values()
        .any(|entries| entries.contains_key(&next)));
    assert_eq!(state.agents.claude_session_ids["main"], "keep");
}

#[test]
fn swarm_unsupported_recipients_never_fall_back_to_a_different_provider() {
    use nit_core::AgentLaneKind::{Codex, Gemini, Mock};
    for (recipient, input) in [
        ("planner", "@agent gemini review this"),
        ("planner", "@agent local review this"),
        ("gemini", "@swarm 2 review this"),
        ("planner", "@gemini review this"),
        ("planner", "@local review this"),
        ("local", "@swarm 2 review this"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut state = state_for_test();
        state.workspace_root = dir.path().to_owned();
        state.agents.agents = vec![
            routing_lane("planner", Codex),
            routing_lane("gemini", Gemini),
            routing_lane("local", Mock),
        ];
        state.agents.rebuild_agents_index();
        state.agents.codex_cli_available = true;
        state.agents.selected_agent = Some(recipient.into());
        state.agents.chat_input = input.into();
        let (runner, commands) = crate::codex_runner::CodexRunner::test_channel();
        let sent = submit_chat_input_and_dispatch(
            &mut state,
            &mut VitalsState::default(),
            Some(&runner),
            None,
            &mut SwarmRuntime::default(),
            &mut crate::shadow::ShadowRuntime::default(),
        );
        assert!(
            commands.try_recv().is_err(),
            "unexpected command for {recipient} {input}"
        );
        assert!(!sent);
        assert!(state.agents.missions.is_empty());
        assert_eq!(state.agents.chat_input, input);
    }
}
