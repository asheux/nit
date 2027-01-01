use super::*;
use std::collections::HashSet;

fn pool(size: usize) -> (AppState, SwarmRuntime, String, String) {
    let mut state = team(&[]);
    let mut swarm = SwarmRuntime::default();
    let (mid, actions) = swarm
        .start(
            &mut state,
            "planner".into(),
            vec![],
            SwarmSize::Count(size),
            Some("lab".into()),
            None,
            "Compare the independent observations. No edits. Reply in chat.".into(),
        )
        .unwrap();
    assert_eq!(state.agents.agents.len(), 1);
    assert_eq!(actions.len(), 1);
    (
        state,
        swarm,
        mid,
        actions.into_iter().next().unwrap().prompt,
    )
}

fn group_plan(mid: &str, parts: serde_json::Value) -> String {
    serde_json::json!({"version":2,"tasks":[
        {"id":"survey","role":"analyze","title":"Survey","prompt":"Check the dates",
         "agent_id":format!("planner#swarm-{mid}-clone-01"),"parts":parts},
        {"id":"nit-part-1","role":"check","title":"Verify","prompt":"Check sources",
         "agent_id":format!("planner#swarm-{mid}-clone-02"),"deps":["survey"]}
    ]})
    .to_string()
}

#[test]
fn compact_pool_preserves_names_gaps_and_all_valid_worker_numbers() {
    let mut sizes = vec![];
    for count in [100, 1000, 2000] {
        let (state, swarm, mid, prompt) = pool(count);
        let run = &swarm.runs[&mid];
        assert_eq!(run.agent_ids.len(), count);
        assert!(prompt.contains(&format!(
            "clone-01 through planner#swarm-{mid}-clone-{} (inclusive)",
            count - 1
        )));
        assert!(!prompt.contains("clone-23\n"));
        sizes.push(prompt.len());
        eprintln!("Team {count}, {} bytes in planner prompt", prompt.len());
        remove_chat_workspace(state.workspace_root);
    }
    assert!(sizes[2] <= sizes[0] + 10, "{sizes:?}");
    let ids = ["first", "m#swarm-s-clone-01", "m#swarm-s-clone-03", "last"].map(String::from);
    assert_eq!(crate::swarm::prompts::worker_labels(&ids), ids);
}

#[test]
fn grouped_reports_reach_the_original_reviewer_once_and_keep_direct_mail_private() {
    let (mut state, mut swarm, mid, _) = pool(100);
    let plan = group_plan(
        &mid,
        serde_json::json!(["Book A", "Book B", " Book A ", ""]),
    );
    let leaves = swarm.handle_event(&mut state, &complete(&mid, "planner", &plan));
    assert_eq!(leaves.len(), 2);
    assert!(leaves.iter().all(|leaf| leaf.read_only));
    assert_ne!(leaves[0].agent_id, leaves[1].agent_id);
    for (index, leaf) in leaves.iter().enumerate() {
        assert_eq!(leaf.prompt.contains("Your only part: Book A"), index == 0);
        assert_eq!(leaf.prompt.contains("Your only part: Book B"), index == 1);
        assert!(leaf.prompt.contains("Check the dates"));
    }
    assert_eq!(state.agents.agents.len(), 3);
    let a = swarm.handle_event(
        &mut state,
        &complete(
            &mid,
            &leaves[0].agent_id,
            "First finding.\n@survey note: source A\n<SWARM_TASK_COMPLETE>",
        ),
    );
    assert!(a.is_empty());
    let b = swarm.handle_event(
        &mut state,
        &complete(
            &mid,
            &leaves[1].agent_id,
            "Second finding.\n<SWARM_TASK_COMPLETE>",
        ),
    );
    assert_eq!(b.len(), 1);
    assert!(b[0].prompt.contains("First finding.") && b[0].prompt.contains("Second finding."));
    assert!(b[0].prompt.contains("source A"));
    let review = swarm.handle_event(
        &mut state,
        &complete(
            &mid,
            &b[0].agent_id,
            "Combined evidence.\n<SWARM_TASK_COMPLETE>",
        ),
    );
    assert_eq!(review.len(), 1);
    assert!(review[0].prompt.contains("Combined evidence."));
    assert!(!review[0].prompt.contains("source A"));
    assert!(leaves
        .iter()
        .chain(&b)
        .all(|leaf| leaf.agent_id != review[0].agent_id));
    let summary = swarm.handle_event(
        &mut state,
        &complete(
            &mid,
            &review[0].agent_id,
            "Independent review.\n<SWARM_TASK_COMPLETE>",
        ),
    );
    assert_eq!(summary.len(), 1);
    let prompt = &summary[0].prompt;
    assert!(prompt.contains("Combined evidence.") && prompt.contains("Independent review."));
    assert!(!prompt.contains("First finding.") && !prompt.contains("source A"));
    let run = swarm.runs.get_mut(&mid).unwrap();
    let id = run
        .tasks
        .iter()
        .find(|t| t.title == "Book A")
        .unwrap()
        .id
        .clone();
    run.mail.updated_by_operator.insert(id);
    run.tasks
        .iter_mut()
        .find(|t| t.title == "Book B")
        .unwrap()
        .failed = true;
    let summary = crate::swarm::prompts::build_synthesis_prompt(&state, run);
    assert!(summary.contains("First finding.") && summary.contains("Second finding."));
    assert!(!summary.contains("source A"));
    remove_chat_workspace(state.workspace_root);
}

#[test]
fn two_thousand_questions_keep_one_independent_reviewer_and_no_stranded_tasks() {
    let (mut state, mut swarm, mid, _) = pool(2000);
    let observations = (0..2000).map(|n| format!("Record {n}")).collect::<Vec<_>>();
    let plan = group_plan(&mid, serde_json::json!(observations));
    let mut wave = swarm.handle_event(&mut state, &complete(&mid, "planner", &plan));
    let run = swarm.runs.get_mut(&mid).unwrap();
    let mut processed = HashSet::new();
    let mut waves = vec![];
    while !wave.is_empty() {
        let unique: HashSet<_> = wave.iter().map(|w| &w.agent_id).collect();
        assert_eq!(unique.len(), wave.len());
        waves.push(wave.len());
        for t in run
            .tasks
            .iter_mut()
            .filter(|t| t.state == SwarmTaskState::Dispatched)
        {
            assert!(processed.insert(t.id.clone()));
            assert!(!t.writes);
            if t.id != "nit-part-1" {
                assert!(!t.agent_id.ends_with("-clone-02"));
            }
            assert!(t.deps.iter().all(|d| processed.contains(d)));
            t.state = SwarmTaskState::Done;
            t.output = Some("Cited findings".into());
        }
        refresh_task_readiness(run);
        wave = dispatch_ready_tasks_in(&state, run);
    }
    eprintln!("Worker waves {waves:?}, {} total tasks", processed.len());
    assert_eq!(waves[0], 1998);
    assert_eq!(processed.len(), run.tasks.len());
    assert!(run.tasks.iter().all(|t| t.state == SwarmTaskState::Done));
    assert_eq!(run.tasks.iter().filter(|t| t.deps.is_empty()).count(), 2000);
    assert!(run
        .tasks
        .iter()
        .filter(|t| run.schedule.groups.contains(&t.id))
        .all(|t| (2..=30).contains(&t.deps.len())));
    let summary = crate::swarm::prompts::build_synthesis_prompt(&state, run);
    assert_eq!(summary.matches("Cited findings").count(), 2);
    remove_chat_workspace(state.workspace_root);
}

#[test]
fn malformed_or_repeated_parts_do_not_lose_dependencies_or_multiply_work() {
    for items in [
        serde_json::json!(["one", " one "]),
        serde_json::json!({"wrong":"format"}),
    ] {
        let (mut state, mut swarm, mid, _) = pool(1000);
        let plan = group_plan(&mid, items);
        let wave = swarm.handle_event(&mut state, &complete(&mid, "planner", &plan));
        assert_eq!(wave.len(), 1);
        let run = &swarm.runs[&mid];
        assert_eq!(run.tasks.len(), 2);
        assert_eq!(run.tasks[1].deps, ["survey"]);
        assert!(run.schedule.groups.is_empty());
        remove_chat_workspace(state.workspace_root);
    }
}

#[test]
fn invalid_assignment_requests_repair_and_never_starts_a_partial_team() {
    let (mut state, mut swarm, mid, _) = pool(2000);
    let plan =
        group_plan(&mid, serde_json::json!(["Book A", "Book B"])).replace("clone-02", "clone-2000");
    let mut repairs = 0;
    while swarm.runs.contains_key(&mid) {
        let wave = swarm.handle_event(&mut state, &complete(&mid, "planner", &plan));
        if !wave.is_empty() {
            repairs += 1;
            assert!(repairs <= REPAIR_RETRY_LIMIT);
            assert_eq!(wave.len(), 1);
            assert_eq!(wave[0].agent_id, "planner");
            assert!(wave[0].prompt.contains("INV-03"));
            assert!(wave[0].prompt.contains("clone-1999 (inclusive)"));
            assert!(!wave[0].prompt.contains("clone-1555"));
        } else {
            assert!(!swarm.runs.contains_key(&mid));
        }
    }
    assert!(repairs > 0);
    assert_eq!(state.agents.agents.len(), 1);
    assert_eq!(
        swarm.completed_runs[&mid].report_status.as_deref(),
        Some("FAILED")
    );
    remove_chat_workspace(state.workspace_root);
}
