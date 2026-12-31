use super::*;
use crate::swarm::test_fixtures::test_runtime_with_running_tasks;
use nit_core::{followups::directory, AgentBusEvent, Buffer};
use std::fs;
const MID: &str = "mis-001";
fn fixture() -> (SwarmRuntime, AppState, PathBuf) {
    let dir = std::env::temp_dir().join(format!("nit-operator-note-{}", unique_id()));
    fs::create_dir_all(&dir).unwrap();
    let mut runtime = test_runtime_with_running_tasks(MID, &[("a", "review"), ("b", "test")]);
    runtime.set_test_workspace(MID, &dir);
    let mut state = AppState::new(
        dir.clone(),
        Buffer::empty("editor", None),
        Buffer::empty("notes", None),
    );
    state.agents.agents = vec![
        crate::swarm::tests::make_lane("a", "review"),
        crate::swarm::tests::make_lane("b", "test"),
    ];
    (runtime, state, dir)
}
fn completed(agent: &str) -> AgentBusEvent {
    AgentBusEvent::TurnCompleted {
        agent_id: agent.into(),
        mission_id: Some(MID.into()),
        thread_id: None,
        token_count: None,
        message: "Prior review result.\n<SWARM_TASK_COMPLETE>".into(),
    }
}
fn completed_with_finding(agent: &str, task_id: &str) -> AgentBusEvent {
    let mut event = completed(agent);
    if let AgentBusEvent::TurnCompleted { message, .. } = &mut event {
        let artifacts = serde_json::json!({
            "type": "swarm_artifacts", "version": 1, "task_id": task_id, "summary": "failure",
            "artifacts": {"findings": [{"file": "src/fees.rs", "issue": "Missing test"}]}
        });
        *message = format!("```json\n{artifacts}\n```\n<SWARM_TASK_COMPLETE>");
    }
    event
}
fn receipt(workspace: &Path) -> Receipt {
    let file = fs::read_dir(directory(workspace, MID))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    serde_json::from_slice(&fs::read(file).unwrap()).unwrap()
}
#[test]
fn active_worker_continues_before_dependents_and_confirms_exact_provider_input() {
    let (mut runtime, mut state, dir) = fixture();
    let text = "Please cover the empty input.";
    assert!(runtime
        .queue_operator_followup(&state, MID, None, text, None)
        .is_err());
    runtime
        .queue_operator_followup(&state, MID, Some("task-00"), text, None)
        .unwrap();
    assert_eq!(receipt(&dir).status, Status::Pending);
    assert!(runtime
        .handle_event(&mut state, &completed("b"))
        .iter()
        .all(|d| !d.prompt.contains(text)));
    let dispatch = runtime
        .handle_event(&mut state, &completed("a"))
        .pop()
        .unwrap();
    assert_eq!(dispatch.agent_id, "a");
    assert_eq!(dispatch.task_role.as_deref(), Some("review"));
    assert!(dispatch.prompt.contains(text) && dispatch.prompt.contains("Prior review result."));
    assert_eq!(receipt(&dir).status, Status::Submitted);
    // An old completion from the same lane cannot acknowledge a queued
    // follow-up before the correct worker input has reached the runner.
    assert!(runtime.handle_event(&mut state, &completed("a")).is_empty());
    assert_eq!(receipt(&dir).status, Status::Submitted);
    let (tx, rx) = crossbeam_channel::unbounded();
    report_provider_followup_input(&tx, "a", Some(MID), &dispatch.prompt);
    runtime.handle_event(&mut state, &rx.try_recv().unwrap());
    runtime.handle_event(&mut state, &completed("a"));
    assert_eq!(receipt(&dir).status, Status::Delivered);
    fs::remove_dir_all(dir).unwrap();
}
#[test]
fn waiting_task_receives_its_note_on_first_dispatch_and_provider_failure_stays_recoverable() {
    let (mut runtime, mut state, dir) = fixture();
    let task = &mut runtime.runs.get_mut(MID).unwrap().tasks[1];
    task.deps = vec!["task-00".into()];
    task.state = SwarmTaskState::Pending;
    runtime
        .queue_operator_followup(
            &state,
            MID,
            Some("task-01"),
            "Test unicode empty input",
            None,
        )
        .unwrap();
    let dispatches = runtime.handle_event(&mut state, &completed("a"));
    assert_eq!(dispatches.len(), 1);
    let dispatch = &dispatches[0];
    assert_eq!(dispatch.agent_id, "b");
    assert!(dispatch.prompt.contains("Test unicode empty input"));
    assert_eq!(state.agents.followup_workspaces[MID], dir);
    let (tx, rx) = crossbeam_channel::unbounded();
    report_provider_followup_input(&tx, "b", Some(MID), &dispatch.prompt);
    runtime.handle_event(&mut state, &rx.try_recv().unwrap());
    runtime.handle_event(&mut state, &provider_failure("b"));
    let failure = receipt(&dir);
    assert_eq!(failure.status, Status::Failed);
    assert_eq!(failure.text, "Test unicode empty input");
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(unix)]
#[test]
fn receipt_write_failure_retains_operator_text_and_does_not_follow_workspace_symlinks() {
    let (mut runtime, state, dir) = fixture();
    let outside = dir.join("outside");
    fs::create_dir(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, dir.join(".nit")).unwrap();
    assert!(runtime
        .queue_operator_followup(&state, MID, Some("task-00"), "Retain draft", None)
        .is_err());
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
    assert!(runtime.followups[MID].entries.is_empty());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn cancellation_and_restart_do_not_implicitly_reassign_an_operator_note() {
    let (mut rt, mut st, dir) = fixture();
    rt.queue_operator_followup(&st, MID, Some("task-00"), "Keep this note", None)
        .unwrap();
    rt.abort_mission(&mut st, MID);
    let saved = receipt(&dir);
    assert_eq!(saved.status, Status::Failed);
    assert_eq!(saved.text, "Keep this note");
    let mut fresh = test_runtime_with_running_tasks(MID, &[("a", "review")]);
    fresh.set_test_workspace(MID, &dir);
    assert!(fresh
        .handle_event(&mut st, &completed("a"))
        .iter()
        .all(|d| !d.prompt.contains(&saved.text)));
    assert_eq!(receipt(&dir), saved);
    fs::remove_dir_all(dir).unwrap();
}
#[test]
fn exact_active_write_owns_a_file_but_history_and_ambiguous_sources_need_selection() {
    let (mut rt, mut st, dir) = fixture();
    let source = Source {
        path: "src/lib.rs".into(),
        ..Default::default()
    };
    rt.runs.get_mut(MID).unwrap().tasks[0].writes = true;
    st.genome_turn_modified
        .entry("a".into())
        .or_default()
        .insert(dir.join(&source.path));
    assert_eq!(
        rt.operator_followup_task_for_path(&st, MID, Path::new(&source.path))
            .unwrap(),
        "task-00"
    );
    assert!(rt
        .queue_operator_followup(
            &st,
            MID,
            None,
            "clarify",
            Some(&Source {
                revision: Some("abc".into()),
                ..source.clone()
            })
        )
        .is_err());
    rt.runs.get_mut(MID).unwrap().tasks[1].writes = true;
    st.genome_turn_modified
        .entry("b".into())
        .or_default()
        .insert(dir.join(&source.path));
    assert!(rt
        .queue_operator_followup(&st, MID, None, "clarify", Some(&source))
        .is_err());
    rt.queue_operator_followup(&st, MID, Some("task-01"), "clarify", Some(&source))
        .unwrap();
    assert_eq!(receipt(&dir).source, Some(source));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn sibling_tasks_on_one_lane_keep_separate_turns_and_receipts() {
    let (mut rt, mut state, dir) = fixture();
    let tasks = &mut rt.runs.get_mut(MID).unwrap().tasks;
    tasks[1].agent_id = "a".into();
    tasks[1].state = SwarmTaskState::Ready;
    assert!(rt.operator_followup_task_for_agent(MID, "a").is_err());
    assert!(
        crate::swarm::graph_exec::dispatch_ready_tasks(rt.runs.get_mut(MID).unwrap()).is_empty()
    );
    rt.queue_operator_followup(&state, MID, Some("task-01"), "Only for second task", None)
        .unwrap();
    let dispatch = rt.handle_event(&mut state, &completed("a")).pop().unwrap();
    assert_eq!(dispatch.task_role.as_deref(), Some("test"));
    assert!(dispatch.prompt.contains("Only for second task"));
    assert_eq!(receipt(&dir).task_id, "task-01");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn finished_writer_followup_waits_for_existing_work_then_gets_independent_review() {
    finished_writer_followup("Fix the zero-item invoice", "integrate", false);
    finished_writer_followup("Check the zero-item invoice", "review", true);
    finished_writer_followup("No edits. Explain the invoice.", "review", true);
}

fn finished_writer_followup(request: &str, role: &str, read_only: bool) {
    let (mut rt, mut state, dir) = fixture();
    {
        let original = &mut rt.runs.get_mut(MID).unwrap().tasks[0];
        original.role = Some("integrate".into());
        original.writes = true;
    }
    let source = Source {
        path: "src/fees.rs".into(),
        ..Default::default()
    };
    rt.handle_event(
        &mut state,
        &AgentBusEvent::FileWrite {
            agent_id: "a".into(),
            mission_id: Some(MID.into()),
            path: dir.join(&source.path),
        },
    );
    rt.handle_event(&mut state, &completed("a"));
    let original_output = rt.runs[MID].tasks[0].output.clone();
    assert_eq!(rt.runs[MID].tasks[0].state, SwarmTaskState::Done);
    let queued = rt
        .queue_operator_followup(&state, MID, None, request, Some(&source))
        .unwrap();
    assert!(queued.contains("followup-01") && queued.contains("b reviews"));
    assert_eq!(rt.runs[MID].tasks[1].state, SwarmTaskState::Running);
    assert_eq!(rt.runs[MID].tasks[2].state, SwarmTaskState::Pending);
    assert_eq!(rt.runs[MID].tasks[3].deps, ["followup-01"]);
    let dispatch = rt.handle_event(&mut state, &completed("b"));
    assert_eq!(dispatch.len(), 1);
    assert_eq!(dispatch[0].agent_id, "a");
    assert_eq!(dispatch[0].task_role.as_deref(), Some(role));
    assert_eq!(dispatch[0].read_only, read_only);
    assert!(dispatch[0].prompt.contains(request));
    assert_eq!(rt.runs[MID].tasks[0].output, original_output);
    let (tx, rx) = crossbeam_channel::unbounded();
    report_provider_followup_input(&tx, "a", Some(MID), &dispatch[0].prompt);
    rt.handle_event(&mut state, &rx.recv().unwrap());
    let checked = rt.handle_event(&mut state, &completed("a"));
    assert_eq!(receipt(&dir).status, Status::Delivered);
    assert_eq!(checked.len(), 1);
    assert_eq!(checked[0].agent_id, "b");
    assert_eq!(checked[0].task_role.as_deref(), Some("review"));
    assert!(checked[0].prompt.contains(request));
    assert_eq!(rt.runs[MID].stage, SwarmStage::Executing);
    rt.handle_event(&mut state, &completed("b"));
    assert!(!rt
        .runs
        .get(MID)
        .is_some_and(|r| r.stage == SwarmStage::Executing));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn followup_does_not_reopen_verification_or_create_an_unreviewable_write() {
    let (mut rt, state, dir) = fixture();
    {
        let run = rt.runs.get_mut(MID).unwrap();
        run.tasks[0].state = SwarmTaskState::Done;
        run.tasks[0].writes = true;
        run.tasks[1].role = Some("propose".into());
    }
    let before = rt.runs[MID].tasks.len();
    assert!(rt
        .queue_operator_followup(&state, MID, Some("task-00"), "More", None)
        .unwrap_err()
        .contains("reviewer"));
    rt.runs.get_mut(MID).unwrap().stage = SwarmStage::Verifying;
    assert!(rt
        .queue_operator_followup(&state, MID, Some("task-00"), "More", None)
        .is_err());
    assert_eq!(rt.runs[MID].tasks.len(), before);
    assert!(!directory(&dir, MID).exists());
    fs::remove_dir_all(dir).unwrap();
}

fn queued_after_integrator(note: &str) -> (SwarmRuntime, AppState, PathBuf) {
    let (mut rt, state, dir) = fixture();
    let run = rt.runs.get_mut(MID).unwrap();
    run.integrator_agent_id = Some("a".into());
    run.tasks[0].writes = true;
    run.tasks[0].state = SwarmTaskState::Done;
    run.tasks[0].role = Some("integrate".into());
    rt.queue_operator_followup(&state, MID, Some("task-00"), note, None)
        .unwrap();
    (rt, state, dir)
}

fn start_followup(note: &str, read_only: bool) -> (SwarmRuntime, AppState, PathBuf) {
    let (mut rt, mut state, dir) = queued_after_integrator(note);
    let answer = rt.handle_event(&mut state, &completed("b"));
    assert_eq!(answer.len(), 1);
    assert_eq!(answer[0].read_only, read_only);
    let (tx, rx) = crossbeam_channel::unbounded();
    report_provider_followup_input(&tx, "a", Some(MID), &answer[0].prompt);
    rt.handle_event(&mut state, &rx.try_recv().unwrap());
    (rt, state, dir)
}

fn provider_failure(agent: &str) -> AgentBusEvent {
    AgentBusEvent::TurnFailed {
        agent_id: agent.into(),
        mission_id: Some(MID.into()),
        thread_id: None,
        token_count: None,
        message: "Provider unavailable".into(),
    }
}

#[test]
fn failed_followup_neither_restarts_the_original_write_nor_sends_a_review() {
    for (note, read_only) in [
        ("Fix the zero-item invoice", false),
        ("No edits. Explain the invoice.", true),
    ] {
        let (mut rt, mut state, dir) = start_followup(note, read_only);
        assert!(rt
            .handle_event(&mut state, &provider_failure("a"))
            .is_empty());
        let run = &rt.completed_runs[MID];
        assert_eq!(run.tasks[2].state, SwarmTaskState::Failed);
        assert_eq!(run.tasks[2].retries, 0);
        assert_eq!(run.tasks[3].state, SwarmTaskState::Skipped);
        assert_eq!(run.report_status.as_deref(), Some("FAILED"));
        assert!(run.report_output.as_deref().unwrap().contains("/followups"));
        let saved = receipt(&dir);
        assert_eq!(saved.status, Status::Failed);
        assert_eq!(saved.text, note);
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn stopping_a_worker_skips_checks_on_both_active_and_queued_work() {
    use crate::swarm::SwarmTask;
    for reason in [
        nit_core::OPERATOR_CANCEL_TURN_MESSAGE,
        crate::codex_runner::MCP_STOP_CONNECTION_LOST,
    ] {
        let (mut rt, mut state, dir) = fixture();
        let run = rt.runs.get_mut(MID).unwrap();
        run.agent_ids.push("c".into());
        let mut next = SwarmTask::pending(
            "later".into(),
            "a".into(),
            Some("integrate".into()),
            vec![],
            true,
        );
        next.state = SwarmTaskState::Ready;
        run.tasks.push(next);
        for id in ["task-00", "later", "review-later"] {
            run.tasks.push(SwarmTask::pending(
                format!("review-{id}"),
                "c".into(),
                Some("review".into()),
                vec![id.into()],
                false,
            ));
        }
        rt.queue_operator_followup(&state, MID, Some("later"), "Correct the date", None)
            .unwrap();
        let mut stop = provider_failure("a");
        if let AgentBusEvent::TurnFailed { message, .. } = &mut stop {
            *message = reason.into();
        }
        assert!(rt.handle_event(&mut state, &stop).is_empty());
        let run = &rt.runs[MID];
        assert_eq!(run.tasks[0].state, SwarmTaskState::Failed);
        assert_eq!(run.tasks[1].state, SwarmTaskState::Running);
        assert!(run.tasks[2..]
            .iter()
            .all(|task| task.state == SwarmTaskState::Skipped));
        assert_eq!(receipt(&dir).status, Status::Failed);
        fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn unsent_note_rides_an_ordinary_writer_retry() {
    let (mut rt, mut state, dir) = fixture();
    let writer = &mut rt.runs.get_mut(MID).unwrap().tasks[0];
    writer.role = Some("integrate".into());
    writer.writes = true;
    let note = "Keep the old dates";
    rt.queue_operator_followup(&state, MID, Some("task-00"), note, None)
        .unwrap();
    let retry = rt.handle_event(&mut state, &provider_failure("a"));
    assert_eq!(retry.len(), 1);
    assert_eq!(retry[0].agent_id, "a");
    assert_eq!(retry[0].prompt.matches(note).count(), 1);
    assert_eq!(receipt(&dir).status, Status::Submitted);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn queued_correction_preserves_earlier_guidance_without_resubmitting_it() {
    let (mut rt, mut state, dir) = fixture();
    let source = Source {
        path: "tickets.md".into(),
        hunk: Some("+Northbound".into()),
        ..Default::default()
    };
    let first = "Keep the blue ticket";
    let second = "Move departure to seven";
    rt.queue_operator_followup(&state, MID, Some("task-00"), first, Some(&source))
        .unwrap();
    let turn = rt.handle_event(&mut state, &completed("a"));
    let (tx, rx) = crossbeam_channel::unbounded();
    report_provider_followup_input(&tx, "a", Some(MID), &turn[0].prompt);
    rt.handle_event(&mut state, &rx.try_recv().unwrap());

    rt.queue_operator_followup(&state, MID, Some("task-00"), second, None)
        .unwrap();
    let next = rt.handle_event(&mut state, &completed("a"));
    assert_eq!(next.len(), 1);
    assert_eq!(next[0].agent_id, "a");
    assert_eq!(rt.runs[MID].tasks[0].retries, 0);
    let prompt = &next[0].prompt;
    assert!(prompt.find(first).unwrap() < prompt.find(second).unwrap());
    assert!(prompt.contains("tickets.md\n+Northbound"));
    let notes = &rt.followups[MID].entries;
    assert_eq!(notes.len(), 2);
    assert_eq!(notes[0].status, Status::Delivered);
    assert_eq!(notes[1].status, Status::Submitted);
    assert_eq!(prompt.matches("[nit-followup ").count(), 1);
    assert!(prompt.contains(&format!("[nit-followup {}]", notes[1].id)));

    report_provider_followup_input(&tx, "a", Some(MID), prompt);
    rt.handle_event(&mut state, &rx.try_recv().unwrap());
    assert!(rt.handle_event(&mut state, &completed("a")).is_empty());
    assert!(rt.followups[MID]
        .entries
        .iter()
        .all(|r| r.status == Status::Delivered));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn unsigned_followup_keeps_the_note_and_source_without_another_receipt() {
    let (mut rt, mut state, dir) = fixture();
    let source = Source {
        path: "fees.rs".into(),
        revision: Some("abc123".into()),
        hunk: Some("+invoice.total".into()),
        ..Default::default()
    };
    let note = "Explain the rounding rule";
    rt.queue_operator_followup(&state, MID, Some("task-00"), note, Some(&source))
        .unwrap();
    let turn = rt.handle_event(&mut state, &completed("a"));
    let (tx, rx) = crossbeam_channel::unbounded();
    report_provider_followup_input(&tx, "a", Some(MID), &turn[0].prompt);
    rt.handle_event(&mut state, &rx.try_recv().unwrap());
    let mut partial = completed("a");
    if let AgentBusEvent::TurnCompleted { message, .. } = &mut partial {
        *message = "Partial reply".into();
    }
    for _ in 0..2 {
        let retry = rt.handle_event(&mut state, &partial);
        assert_eq!(retry.len(), 1);
        assert_eq!(retry[0].agent_id, "a");
        assert!(retry[0].prompt.contains(note));
        assert!(retry[0]
            .prompt
            .contains("fees.rs at abc123\n+invoice.total"));
        assert!(!retry[0].prompt.contains("[nit-followup "));
        assert_eq!(rt.followups[MID].entries.len(), 1);
        assert_eq!(receipt(&dir).status, Status::Delivered);
    }
    rt.handle_event(&mut state, &completed("a"));
    assert_eq!(rt.runs[MID].tasks[0].state, SwarmTaskState::Done);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn read_only_answer_and_check_preserve_findings_without_spending_repair_budget() {
    let (mut rt, mut state, dir) = start_followup("No edits. Explain the invoice.", true);
    let budget = rt.runs[MID].verifier_retry_budget;
    assert!(budget > 0);
    for (agent, task_id) in [("a", "followup-01"), ("b", "review-followup-01")] {
        let next = rt.handle_event(&mut state, &completed_with_finding(agent, task_id));
        assert_eq!(next.len(), 1);
        assert!(next[0].read_only);
        let run = &rt.runs[MID];
        let task = run.tasks.iter().find(|task| task.id == task_id).unwrap();
        assert_eq!(task.parsed_artifacts.as_ref().unwrap().findings.len(), 1);
        assert_eq!(run.verifier_retry_budget, budget);
        assert_eq!(run.tasks.len(), 4);
    }
    assert_eq!(rt.runs[MID].stage, SwarmStage::Synthesizing);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn writable_followup_review_can_still_dispatch_a_repair() {
    let (mut rt, mut state, dir) = start_followup("Fix the zero-item invoice", false);
    rt.handle_event(&mut state, &completed("a"));
    let repair = rt.handle_event(
        &mut state,
        &completed_with_finding("b", "review-followup-01"),
    );
    assert_eq!(repair.len(), 1);
    assert!(!repair[0].read_only);
    assert_eq!(repair[0].agent_id, "a");
    assert!(repair[0].prompt.contains("Missing test"));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn deferred_writer_waits_for_repair_added_by_earlier_reviewer() {
    let note = "Check the boundary invoice";
    let (mut rt, mut state, dir) = queued_after_integrator(note);
    let repair = rt.handle_event(&mut state, &completed_with_finding("b", "task-01"));
    assert_eq!(repair.len(), 1);
    assert!(!repair[0].read_only);
    assert!(!repair[0].prompt.contains(note));
    assert!(rt.runs[MID].tasks[2]
        .deps
        .iter()
        .any(|id| id == "verifier-retry-task-01"));
    assert_eq!(receipt(&dir).status, Status::Pending);
    let next = rt.handle_event(&mut state, &completed("a"));
    assert_eq!(next.len(), 1);
    assert!(next[0].prompt.contains(note));
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(unix)]
#[test]
fn writer_ownership_resolves_workspace_aliases_and_excludes_external_symlinks() {
    use std::os::unix::fs::symlink;
    let (mut rt, mut state, dir) = fixture();
    let real = dir.join("repo");
    let alias = dir.join("linked-repo");
    fs::create_dir(&real).unwrap();
    symlink(&real, &alias).unwrap();
    fs::write(real.join("fees.rs"), "result").unwrap();
    rt.set_test_workspace(MID, &real);
    state.workspace_root = alias.clone();
    rt.runs.get_mut(MID).unwrap().tasks[0].writes = true;
    symlink(&dir, alias.join("outside")).unwrap();
    for path in [alias.join("fees.rs"), alias.join("outside/ghost/fees.rs")] {
        rt.handle_event(
            &mut state,
            &AgentBusEvent::FileWrite {
                agent_id: "a".into(),
                mission_id: Some(MID.into()),
                path,
            },
        );
    }
    rt.handle_event(&mut state, &completed("a"));
    assert_eq!(
        rt.operator_followup_task_for_path(&state, MID, Path::new("fees.rs"))
            .unwrap(),
        "task-00"
    );
    assert!(rt
        .operator_followup_task_for_path(&state, MID, Path::new("outside/ghost/fees.rs"))
        .is_err());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn explicit_queue_and_task_survive_the_shared_chat_submit_path() {
    let (mut rt, mut state, dir) = fixture();
    state.agents.selected_mission = Some(MID.into());
    state.agents.chat_input = "@queue @task task-00 Retain the queued order".into();
    assert!(crate::app::submit_chat_input_and_dispatch(
        &mut state,
        &mut crate::vitals::VitalsState::default(),
        None,
        None,
        &mut rt,
        &mut crate::shadow::ShadowRuntime::default()
    ));
    let r = receipt(&dir);
    assert_eq!(r.status, Status::Pending);
    assert_eq!(r.task_id, "task-00");
    assert_eq!(r.text, "Retain the queued order");
    assert!(state.agents.chat_input.is_empty());
    let notices = state
        .agents
        .messages
        .iter()
        .enumerate()
        .filter(|(_, message)| message.kind.as_deref() == Some("followup-history"))
        .collect::<Vec<_>>();
    assert_eq!(notices.len(), 1);
    let (idx, notice) = notices[0];
    assert_eq!(notice.mission_id.as_deref(), Some(MID));
    assert_eq!(notice.prompt_msg_idx, Some(idx - 1));
    assert_eq!(state.agents.messages[idx - 1].text, r.text);
    assert!(notice.text.starts_with("Queued for task-00"));
    assert!(state
        .agents
        .messages
        .iter()
        .all(|m| !m.text.contains(&r.id)));
    assert!(!state.status.as_deref().unwrap_or_default().contains(&r.id));
    rt.abort_mission(&mut state, MID);
    assert_eq!(
        state.agents.messages[idx].text,
        "Failed on task-00 · /followups"
    );
    assert_eq!(receipt(&dir).status, Status::Failed);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn resuming_a_mission_keeps_task_instructions_and_local_history_out_of_the_plan() {
    use crate::swarm::test_fixtures::{push_mission_message, seed_n_mission_messages};

    let (mut rt, mut state, dir) = fixture();
    state.agents.selected_mission = Some(MID.into());
    seed_n_mission_messages(&mut state, MID, "shared", 20);
    let note = "Only the northbound notice needs a blue ticket.";
    state.agents.chat_input = format!("@queue @task task-00 {note}");
    assert!(crate::app::submit_chat_input_and_dispatch(
        &mut state,
        &mut crate::vitals::VitalsState::default(),
        None,
        None,
        &mut rt,
        &mut crate::shadow::ShadowRuntime::default()
    ));
    let dispatch = rt.handle_event(&mut state, &completed("a")).pop().unwrap();
    assert!(dispatch.prompt.contains(note));
    let (tx, rx) = crossbeam_channel::unbounded();
    report_provider_followup_input(&tx, "a", Some(MID), &dispatch.prompt);
    rt.handle_event(&mut state, &rx.try_recv().unwrap());
    rt.handle_event(&mut state, &completed("a"));
    rt.handle_event(&mut state, &completed("b"));
    rt.handle_event(&mut state, &completed("a"));
    assert!(rt.mission_is_complete(MID));
    assert_eq!(receipt(&dir).status, Status::Delivered);

    // /drafts and /followups can also show other missions' messages.
    for agent in [None, Some("b")] {
        push_mission_message(&mut state, MID, agent, "Unsent private draft");
        state.agents.messages.last_mut().unwrap().kind = Some("followup-history".into());
    }
    rt.reactivate_for_followup(&mut state, MID, Some("continue"));
    let plan = rt
        .build_followup_planner_prompt(&state, MID, "continue")
        .unwrap();
    assert!(!plan.contains(note));
    assert!(!plan.contains("Unsent private draft"));
    assert!(plan.contains("shared-001") && plan.contains("shared-020"));
    assert!(state.agents.messages.iter().any(|m| m.text == note));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn revised_draft_reaches_its_checker_and_final_reply_without_forwarding_the_receipt() {
    let (mut runtime, mut state, dir) = fixture();
    let run = runtime.runs.get_mut(MID).unwrap();
    run.tasks[0].role = Some("draft".into());
    run.tasks[1].role = Some("check".into());
    run.tasks[1].deps = vec!["task-00".into()];
    run.tasks[1].state = SwarmTaskState::Pending;
    let note = "Private drafting instructions for the northbound notice";
    runtime
        .queue_operator_followup(&state, MID, Some("task-00"), note, None)
        .unwrap();
    let first = runtime
        .handle_event(&mut state, &completed("a"))
        .pop()
        .unwrap();
    assert!(first.prompt.contains(note));
    assert!(runtime.runs[MID].mail.updated_by_operator.is_empty());
    let (tx, rx) = crossbeam_channel::unbounded();
    report_provider_followup_input(&tx, "a", Some(MID), &first.prompt);
    runtime.handle_event(&mut state, &rx.try_recv().unwrap());
    let mut revised = completed("a");
    if let AgentBusEvent::TurnCompleted { message, .. } = &mut revised {
        *message = "Northbound. Bring a blue ticket.\n<SWARM_TASK_COMPLETE>".into();
    }
    let check = runtime.handle_event(&mut state, &revised).pop().unwrap();
    assert_eq!(receipt(&dir).status, Status::Delivered);
    assert_eq!(check.agent_id, "b");
    assert!(check.prompt.contains("Operator follow-up delivered here"));
    let final_reply = runtime
        .handle_event(&mut state, &completed("b"))
        .pop()
        .unwrap();
    assert!(final_reply
        .prompt
        .contains("later instructions to these tasks: task-00."));
    for prompt in [check.prompt, final_reply.prompt] {
        assert!(prompt.contains("Bring a blue ticket."));
        assert!(!prompt.contains(note));
        assert!(!prompt.contains("[nit-followup "));
    }
    fs::remove_dir_all(dir).unwrap();
}
