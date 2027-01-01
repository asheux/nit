// Exercise the common path used after planning, repair and fallback. A
// valid plan can still lose assignments if enrichment fills unused lanes.
fn prepare_deliverables(state: &mut AppState, run: &mut SwarmRun, tasks: Vec<SwarmTask>) {
    let mut parsed = ParsedSwarmPlan {
        tasks,
        integrator_agent_id: run.integrator_agent_id.clone(),
        synthesis_prompt: None,
        parts: Default::default(),
        warnings: Vec::new(),
    };
    super::runtime_events::enrich_plan_with_required_tasks(
        state,
        run,
        &mut parsed,
        &run.agent_ids,
        run.template == SwarmTemplate::Parallel,
        super::intent::read_only_request(&run.root_prompt),
    );
    run.tasks = parsed.tasks;
    initialize_task_graph(run);
    refresh_task_readiness(run);
}

#[test]
fn read_only_parallel_choices_do_not_require_an_implementation_or_file_list() {
    let (mut state, mut run) = team(&["a", "b", "c"]);
    run.template = SwarmTemplate::Parallel;
    run.root_prompt = "No edits. Compare two ferry schedules and recommend one in chat.".into();
    run.scope_files = vec!["unrelated.rs".into()];
    prepare_deliverables(
        &mut state,
        &mut run,
        vec![
            make_task("early", "a", Some("propose"), vec![]),
            make_task("late", "b", Some("propose"), vec![]),
        ],
    );
    assert_eq!(run.tasks.len(), 3);
    let judge = &run.tasks[2];
    assert_eq!(judge.role.as_deref(), Some("judge"));
    assert_eq!(judge.deps, ["early", "late"]);
    assert!(judge.artifacts.is_empty());
    for task in &run.tasks {
        let prompt = super::graph_exec::build_task_prompt(&run, task);
        assert!(prompt.contains("ferry schedules"));
        assert!(!prompt.contains("integrator must"), "{prompt}");
        assert!(!prompt.contains("verdict binds the writer"), "{prompt}");
        assert!(!prompt.contains("implementation plan"), "{prompt}");
        assert!(!prompt.contains("STRUCTURED ARTIFACTS"), "{prompt}");
    }
}

#[test]
fn separate_parallel_deliverables_keep_their_writers_all_the_way_to_dispatch() {
    let ids: Vec<_> = (0..255).map(|i| format!("worker-{i}")).collect();
    let (mut state, mut run) = team(&ids.iter().map(String::as_str).collect::<Vec<_>>());
    run.template = SwarmTemplate::Parallel;
    run.integrator_agent_id = Some(ids[0].clone());
    run.root_prompt = "Create three documents.\n- map.md\n- story.md\n- rules.md".into();
    let files = ["map.md", "story.md", "rules.md"];
    let tasks = files
        .iter()
        .zip(&ids)
        .map(|(file, owner)| {
            let mut task = make_writer_task(file, owner, Some("integrate"), true);
            task.task_prompt = format!("Write only {file}.");
            task
        })
        .collect();
    prepare_deliverables(&mut state, &mut run, tasks);
    assert_eq!(run.tasks.len(), files.len());
    let wave = dispatch_ready_tasks_in(&state, &mut run);
    assert_eq!(wave.len(), files.len());
    for (file, owner) in files.iter().zip(&ids) {
        let dispatch = wave.iter().find(|d| d.agent_id == *owner).unwrap();
        assert_eq!(dispatch.task_role.as_deref(), Some("integrate"));
        assert!(!dispatch.read_only);
        assert!(dispatch.prompt.contains(&format!("Write only {file}.")));
    }
}

#[test]
fn explicit_decision_and_review_do_not_expand_to_fill_the_roster() {
    for template in [
        SwarmTemplate::Lab,
        SwarmTemplate::Parallel,
        SwarmTemplate::Bulk,
    ] {
        let (mut state, mut run) = team(&["a", "b", "c", "d", "e", "spare-1", "spare-2"]);
        run.template = template;
        run.root_prompt =
            "Create hike.md with a hiking itinerary after comparing two routes.".into();
        run.integrator_agent_id = Some("d".into());
        let mut walk = ready("coast", "a");
        walk.task_prompt = "Assess the coastal walk.".into();
        let mut climb = ready("ridge", "b");
        climb.task_prompt = "Assess the ridge route.".into();
        let judge = make_task("choose", "c", Some("judge"), vec!["coast", "ridge"]);
        let mut writer = make_writer_task("itinerary", "d", Some("integrate"), true);
        writer.deps.push("choose".into());
        let review = make_task("check", "e", Some("review"), vec!["itinerary"]);
        prepare_deliverables(
            &mut state,
            &mut run,
            vec![walk, climb, judge, writer, review],
        );
        let roles: Vec<_> = run
            .tasks
            .iter()
            .map(|t| t.role.as_deref().unwrap())
            .collect();
        assert_eq!(
            roles,
            ["propose", "propose", "judge", "integrate", "review"],
            "{template:?}"
        );
        let first = dispatch_ready_tasks_in(&state, &mut run);
        assert_eq!(first.len(), 2);
        assert!(first
            .iter()
            .all(|d| d.task_role.as_deref() == Some("propose")));
        assert!(run.tasks[2..]
            .iter()
            .all(|t| t.state == SwarmTaskState::Pending));
    }
}

#[test]
fn reply_only_work_keeps_independent_questions_without_a_writer_or_reviewer() {
    for template in [
        SwarmTemplate::Lab,
        SwarmTemplate::Parallel,
        SwarmTemplate::Bulk,
    ] {
        for (mission, role) in [
            (SwarmMissionKind::General, "analyze"),
            (SwarmMissionKind::Research, "research"),
            (
                SwarmMissionKind::ComputationalResearch,
                COMPUTATIONAL_RESEARCH_ROLE,
            ),
        ] {
            let (mut state, mut run) = team(&["a", "b", "c", "d", "e"]);
            run.template = template;
            run.mission_kind = mission;
            run.root_prompt = "Compare travel time and cost. Reply in chat. No edits.".into();
            // A suggested writer is not an instruction to create a file.
            run.integrator_agent_id = Some("c".into());
            let questions = vec![
                make_task("time", "a", Some(role), vec![]),
                make_task("cost", "b", Some(role), vec![]),
            ];
            prepare_deliverables(&mut state, &mut run, questions);
            assert_eq!(run.tasks.len(), 2, "{template:?} {mission:?}");
            let wave = dispatch_ready_tasks_in(&state, &mut run);
            assert_eq!(wave.len(), 2);
            assert!(wave
                .iter()
                .all(|d| d.read_only && d.task_role.as_deref() == Some(role)));
        }
    }
}
