use std::collections::HashMap;

use super::{
    SwarmMissionKind, SwarmRun, SwarmRuntime, SwarmStage, SwarmTask, SwarmTaskArtifacts,
    SwarmTaskState, SwarmTemplate,
};

/// Merge a single-mission fixture into an accumulator. Lets multipane tests
/// build a runtime where multiple missions are simultaneously active without
/// exposing the private `runs` field.
pub(crate) fn merge_single_mission_runtime(accumulator: &mut SwarmRuntime, single: SwarmRuntime) {
    for (k, v) in single.runs {
        accumulator.runs.insert(k, v);
    }
}

/// Build a `SwarmRuntime` fixture with one Running task per `(agent_id, role)`
/// pair AND one Dispatched (dashboard label "Queued") task per entry in
/// `queued`. Used by the breather regression test that reproduces a queued
/// task poisoning the role-uniformity check.
pub(crate) fn test_runtime_with_running_and_queued_tasks(
    mission_id: &str,
    running: &[(&str, &str)],
    queued: &[(&str, &str)],
) -> SwarmRuntime {
    let mut runtime = test_runtime_with_running_tasks(mission_id, running);
    if let Some(run) = runtime.runs.get_mut(mission_id) {
        let base = run.tasks.len();
        for (idx, (agent_id, role)) in queued.iter().enumerate() {
            run.tasks.push(make_task(
                base + idx,
                agent_id,
                role,
                SwarmTaskState::Dispatched,
            ));
            if !run.agent_ids.iter().any(|id| id == agent_id) {
                run.agent_ids.push(agent_id.to_string());
            }
        }
    }
    runtime
}

pub(crate) fn test_runtime_with_running_tasks(
    mission_id: &str,
    tasks: &[(&str, &str)],
) -> SwarmRuntime {
    test_runtime_with_running_tasks_and_template(mission_id, tasks, SwarmTemplate::Parallel)
}

/// Same as `test_runtime_with_running_tasks` but pins the mission kind —
/// used to verify the breather's mission-kind shortcut (research missions
/// label as "Researching ..." even when clones run mixed roles).
pub(crate) fn test_runtime_with_running_tasks_and_kind(
    mission_id: &str,
    tasks: &[(&str, &str)],
    mission_kind: SwarmMissionKind,
) -> SwarmRuntime {
    let mut runtime =
        test_runtime_with_running_tasks_and_template(mission_id, tasks, SwarmTemplate::Parallel);
    if let Some(run) = runtime.runs.get_mut(mission_id) {
        run.mission_kind = mission_kind;
    }
    runtime
}

/// Same as `test_runtime_with_running_tasks` but lets callers pin the
/// template — needed for tests that verify prompt parity across parallel /
/// lab / bulk templates.
pub(crate) fn test_runtime_with_running_tasks_and_template(
    mission_id: &str,
    tasks: &[(&str, &str)],
    template: SwarmTemplate,
) -> SwarmRuntime {
    let mut runtime = SwarmRuntime::default();
    let agent_ids: Vec<String> = tasks.iter().map(|(id, _)| id.to_string()).collect();
    let swarm_tasks: Vec<SwarmTask> = tasks
        .iter()
        .enumerate()
        .map(|(idx, (agent_id, role))| make_task(idx, agent_id, role, SwarmTaskState::Running))
        .collect();
    let run = SwarmRun {
        mission_id: mission_id.to_string(),
        root_prompt: String::new(),
        template,
        mission_kind: SwarmMissionKind::General,
        spawn_cwd: std::path::PathBuf::from("."),
        planner_agent_id: agent_ids
            .first()
            .cloned()
            .unwrap_or_else(|| "planner".into()),
        integrator_agent_id: None,
        integrator_locked: false,
        verifier_agent_id: None,
        gate_bundle: None,
        launch: crate::swarm::SwarmLaunch::Requested,
        gate_custom: None,
        gate_selection: "auto:none".into(),
        agent_ids,
        stage: SwarmStage::Executing,
        tasks: swarm_tasks,
        synthesis_prompt: None,
        gate_output: None,
        gate_report: None,
        report_status: None,
        report_output: None,
        scope_files: Vec::new(),
        gate_retry_count: 0,
        verifier_retry_budget: super::constants::VERIFIER_RETRY_BUDGET_DEFAULT,
        repair_round: 0,
        last_plan_json: None,
        prior_violations: Vec::new(),
        schedule: Default::default(),
        mail: Default::default(),
        review_mail: None,
        handoffs: Default::default(),
        prompt_budget_defaults: runtime.prompt_budgets.clone(),
        prompt_budgets: HashMap::new(),
        prior_followup_snapshot: None,
    };
    runtime.runs.insert(mission_id.to_string(), run);
    runtime
}

/// Build a fixture with a Done SwarmRun parked in `completed_runs` so a
/// follow-up dispatch (reactivate_for_followup -> build_followup_planner_prompt)
/// can splice the prior synthesis, per-task artifacts, and scope into a new
/// planner prompt. Each `(agent_id, role, artifact_note)` tuple becomes a
/// Done task with a single-entry `parsed_artifacts.notes` so the
/// `## Prior task artifacts` block has a deterministic 80-char headline to
/// assert against. Keep the temporary workspace alive while the
/// planner reads and rebuilds its mission memory index.
pub(crate) fn completed_run_with_synthesis(
    mission_id: &str,
    mission_kind: SwarmMissionKind,
    template: SwarmTemplate,
    tasks: &[(&str, &str, &str)],
    synthesis: &str,
    scope_files: &[&str],
) -> (tempfile::TempDir, SwarmRuntime, nit_core::AppState) {
    let workspace = tempfile::tempdir().unwrap();
    let mut runtime = SwarmRuntime::default();
    let agent_ids: Vec<String> = tasks.iter().map(|(id, _, _)| id.to_string()).collect();
    let swarm_tasks: Vec<SwarmTask> = tasks
        .iter()
        .enumerate()
        .map(|(idx, (agent_id, role, note))| {
            let mut task = make_task(idx, agent_id, role, SwarmTaskState::Done);
            task.parsed_artifacts = Some(SwarmTaskArtifacts {
                summary: None,
                files: Vec::new(),
                diffs: Vec::new(),
                commands: Vec::new(),
                risks: Vec::new(),
                notes: vec![note.to_string()],
                findings: Vec::new(),
            });
            task
        })
        .collect();
    let run = SwarmRun {
        mission_id: mission_id.to_string(),
        root_prompt: String::new(),
        template,
        mission_kind,
        spawn_cwd: workspace.path().to_path_buf(),
        planner_agent_id: agent_ids
            .first()
            .cloned()
            .unwrap_or_else(|| "planner".into()),
        integrator_agent_id: None,
        integrator_locked: false,
        verifier_agent_id: None,
        gate_bundle: None,
        launch: crate::swarm::SwarmLaunch::Requested,
        gate_custom: None,
        gate_selection: "auto:none".into(),
        agent_ids: agent_ids.clone(),
        stage: SwarmStage::Synthesizing,
        tasks: swarm_tasks,
        synthesis_prompt: None,
        gate_output: None,
        gate_report: None,
        report_status: Some("OK".into()),
        report_output: Some(synthesis.to_string()),
        scope_files: scope_files.iter().map(|s| s.to_string()).collect(),
        gate_retry_count: 0,
        verifier_retry_budget: super::constants::VERIFIER_RETRY_BUDGET_DEFAULT,
        repair_round: 0,
        last_plan_json: None,
        prior_violations: Vec::new(),
        schedule: Default::default(),
        mail: Default::default(),
        review_mail: None,
        handoffs: Default::default(),
        prompt_budget_defaults: runtime.prompt_budgets.clone(),
        prompt_budgets: HashMap::new(),
        prior_followup_snapshot: None,
    };
    runtime.completed_runs.insert(mission_id.to_string(), run);

    let editor = nit_core::Buffer::from_str("editor", "", None);
    let notes = nit_core::Buffer::from_str("notes", "", None);
    let mut state = nit_core::AppState::new(workspace.path().to_path_buf(), editor, notes);
    for id in &agent_ids {
        state.agents.agents.push(nit_core::AgentLane {
            id: id.clone(),
            role: "all".into(),
            lane: "Claude".into(),
            kind: nit_core::AgentLaneKind::Claude,
            status: nit_core::AgentStatus::Idle,
            heartbeat_age_secs: 0,
            queue_len: 0,
            current_mission: None,
            last_message: String::new(),
            shadow: false,
        });
    }
    (workspace, runtime, state)
}

pub(crate) fn push_mission_message(
    state: &mut nit_core::AppState,
    mission_id: &str,
    agent_id: Option<&str>,
    text: &str,
) {
    state.agents.messages.push(nit_core::AgentMessage {
        at: String::new(),
        channel: nit_core::AgentChannel::Agent,
        agent_id: agent_id.map(str::to_string),
        mission_id: Some(mission_id.to_string()),
        text: text.to_string(),
        prompt_msg_idx: None,
        turn: None,
        kind: None,
    });
}

// Zero-pad indices to 3 digits ({prefix}-{i:03}) — non-negotiable for the
// N=20 cap test's absence assertion: without padding, asserting "msg-1
// absent" would false-fire on msg-10..msg-19 substring matches.
pub(crate) fn seed_n_mission_messages(
    state: &mut nit_core::AppState,
    mission_id: &str,
    prefix: &str,
    n: usize,
) {
    for i in 1..=n {
        push_mission_message(state, mission_id, None, &format!("{prefix}-{i:03}"));
    }
}

fn make_task(idx: usize, agent_id: &str, role: &str, state: SwarmTaskState) -> SwarmTask {
    let (id, title) = match state {
        SwarmTaskState::Dispatched => (format!("queued-{idx:02}"), format!("{role} task (queued)")),
        _ => (format!("task-{idx:02}"), format!("{role} task")),
    };
    SwarmTask {
        id,
        agent_id: agent_id.to_string(),
        role: Some(role.to_string()),
        title,
        task_prompt: String::new(),
        deps: Vec::new(),
        writes: false,
        artifacts: Vec::new(),
        done_when: None,
        state,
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
fn compact_prompt_sizes() {
    let dir = tempfile::tempdir().unwrap();
    let ids: Vec<String> = (0..4).map(|n| format!("worker-{n}")).collect();
    let task_line = "Check the parser boundary.";
    for req in [
        "Fix the parser boundary.",
        "Inspect the parser. Report the result without changing files.",
    ] {
        for template in [
            SwarmTemplate::Lab,
            SwarmTemplate::Parallel,
            SwarmTemplate::Bulk,
        ] {
            let p = super::prompts::build_planner_prompt(
                req,
                template,
                SwarmMissionKind::General,
                &ids[0],
                &ids,
                Some(&ids[1]),
                &[],
                &[],
                dir.path(),
                &[],
                None,
                &[],
            );
            assert!(p.len() < 2048);
            println!(
                "SIZE planner {template:?} original={} assembled={} words={}",
                req.len(),
                p.len(),
                p.split_whitespace().count()
            );
        }
    }
    for r in [
        "propose",
        "judge",
        "integrate",
        "review",
        "test",
        "research",
    ] {
        let mut t = make_task(1, &ids[1], r, SwarmTaskState::Dispatched);
        t.writes = r == "integrate";
        t.task_prompt = task_line.into();
        let req = "Fix the parser boundary.";
        let p = super::prompts::wrap_task_prompt(
            req,
            SwarmMissionKind::General,
            &t,
            None,
            &[],
            dir.path(),
            None,
            false,
        );
        assert!(p.len() < 2048);
        println!(
            "SIZE {r}: combined={} assembled={} words={} contract={}",
            req.len() + task_line.len(),
            p.len(),
            p.split_whitespace().count(),
            p.matches("ROLE CONTRACT:").count()
        );
    }
}

#[test]
fn planner_routes_work_and_preserves_unicode_across_rosters() {
    let dir = tempfile::tempdir().unwrap();
    for count in [2, 3, 4, 8, 16, 32, 150, 256] {
        let ids: Vec<_> = (0..count).map(|i| format!("worker-{i}")).collect();
        for template in [
            SwarmTemplate::Lab,
            SwarmTemplate::Parallel,
            SwarmTemplate::Bulk,
        ] {
            for kind in [
                SwarmMissionKind::General,
                SwarmMissionKind::Research,
                SwarmMissionKind::ComputationalResearch,
            ] {
                for (req, read_only) in [
                    ("Build a playable game — café", false),
                    ("Review these only. No edits.\n- 調\n- 🌙\n- café", true),
                ] {
                    let prompt = super::prompts::build_scoped_planner_prompt(
                        req,
                        template,
                        kind,
                        &ids[0],
                        &ids,
                        Some(&ids[1]),
                        &[],
                        &[],
                        dir.path(),
                        &[],
                        None,
                        &[],
                        &["engine.c".into()],
                    );
                    assert!(prompt.trim_end().ends_with(req));
                    assert_eq!(prompt.matches("engine.c").count(), 1);
                    assert!(prompt.contains(&format!("  - worker-{}\n", count - 1)));
                    assert!(!prompt.contains("  - worker-0\n"));
                    assert_eq!(prompt.contains("This turn is read-only"), read_only);
                    assert_eq!(prompt.contains("writes=false on every task"), read_only);
                    if read_only {
                        for marker in [
                            "writes=true",
                            "PARALLEL FANOUT",
                            "writer integrator:",
                            "RESEARCH PIPELINE",
                        ] {
                            assert!(!prompt.contains(marker), "{template:?} {kind:?} {marker}");
                        }
                    } else {
                        assert!(prompt.contains("writes=true"));
                        assert_eq!(
                            prompt.contains("PARALLEL FANOUT"),
                            template == SwarmTemplate::Parallel
                                && kind == SwarmMissionKind::General
                        );
                    }
                }
            }
        }
    }
}
