use super::*;
use crate::swarm::{test_runtime_with_running_tasks, SwarmArtifactFile};
use nit_core::{AgentBusEvent, AppState, Buffer};
use std::fs;

const MID: &str = "mis-delivery";

fn completed(agent: &str, message: &str) -> AgentBusEvent {
    AgentBusEvent::TurnCompleted {
        agent_id: agent.into(),
        mission_id: Some(MID.into()),
        message: message.into(),
        thread_id: None,
        token_count: None,
    }
}

fn claim(path: &str) -> SwarmTaskArtifacts {
    SwarmTaskArtifacts {
        files: vec![SwarmArtifactFile {
            path: path.into(),
            notes: None,
        }],
        ..Default::default()
    }
}

#[test]
fn only_writers_must_deliver_their_own_local_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("src/new.rs"), "fn main() {}").unwrap();
    let mut runtime = test_runtime_with_running_tasks(MID, &[("writer", "integrate")]);
    let task = &mut runtime.runs.get_mut(MID).unwrap().tasks[0];
    assert!(failure(root, task, BLOCKED, Some(&claim("proposal.rs"))).is_none());
    task.writes = true;
    assert!(failure(root, task, "No changes", None).is_none());
    assert!(failure(
        root,
        task,
        "Removed old.rs",
        Some(&SwarmTaskArtifacts::default())
    )
    .is_none());
    assert!(failure(root, task, "", Some(&claim("./src/new.rs"))).is_none());
    assert!(failure(root, task, BLOCKED, Some(&claim("src/new.rs"))).is_some());
    for invalid in [
        "src",
        "src/../src/new.rs",
        "missing",
        "https://example.invalid/file",
        "bad\nname",
    ] {
        assert!(failure(root, task, "", Some(&claim(invalid))).is_some());
    }
    let mut too_many = claim("src/new.rs");
    too_many
        .files
        .resize(MAX_PATHS + 1, too_many.files[0].clone());
    assert!(failure(root, task, "", Some(&too_many)).is_some());
}

#[cfg(unix)]
#[test]
fn symlink_must_resolve_inside_the_mission_workspace() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("workspace");
    fs::create_dir(&root).unwrap();
    fs::write(dir.path().join("external"), "outside").unwrap();
    std::os::unix::fs::symlink(dir.path(), root.join("link")).unwrap();
    let mut runtime = test_runtime_with_running_tasks(MID, &[("writer", "integrate")]);
    let task = &mut runtime.runs.get_mut(MID).unwrap().tasks[0];
    task.writes = true;
    assert!(failure(&root, task, "", Some(&claim("link/external"))).is_some());
}

#[test]
fn stopping_many_tasks_skips_one_shared_chain_and_preserves_finished_work() {
    let mut runtime = test_runtime_with_running_tasks(MID, &[("worker", "draft")]);
    let run = runtime.runs.get_mut(MID).unwrap();
    let stopped: Vec<_> = (0..128).map(|i| format!("draft-{i}")).collect();
    let task = |id: String, deps: Vec<String>, state| {
        let mut task = SwarmTask::pending(id, "worker".into(), Some("check".into()), deps, false);
        task.state = state;
        task
    };
    use SwarmTaskState::{Done, Pending, Ready, Running, Skipped};
    run.tasks = stopped
        .iter()
        .map(|id| task(id.clone(), vec![], Skipped))
        .collect();
    // One check needs every draft. Store the rest in reverse dependency order.
    for i in (0..128).rev() {
        let deps = if i == 0 {
            stopped.clone()
        } else {
            vec![format!("check-{}", i - 1)]
        };
        run.tasks.push(task(format!("check-{i}"), deps, Pending));
    }
    run.tasks.extend([
        task("finished".into(), vec!["draft-0".into()], Done),
        task("separate".into(), vec!["finished".into()], Ready),
        task("busy".into(), vec!["draft-1".into()], Running),
        task("queued".into(), vec!["busy".into()], Pending),
    ]);
    skip_dependents_of(run, stopped.iter().map(String::as_str));
    assert!(run.tasks[..128].iter().all(|t| t.output.is_none()));
    assert!(run.tasks[128..256]
        .iter()
        .all(|t| t.state == Skipped && t.failed));
    assert_eq!(
        run.tasks[256..].iter().map(|t| t.state).collect::<Vec<_>>(),
        [Done, Ready, Running, Pending]
    );
}

#[test]
fn blocked_writer_stops_dependents_and_retains_failure_after_an_independent_turn() {
    let dir = tempfile::tempdir().unwrap();
    let mut state = AppState::new(
        dir.path().into(),
        Buffer::empty("editor", None),
        Buffer::empty("notes", None),
    );
    let mut runtime = test_runtime_with_running_tasks(
        MID,
        &[
            ("writer", "integrate"),
            ("test", "test"),
            ("reviewer", "review"),
            ("independent", "review"),
        ],
    );
    let run = runtime.runs.get_mut(MID).unwrap();
    run.spawn_cwd = dir.path().into();
    run.tasks[0].writes = true;
    run.integrator_agent_id = Some("writer".into());
    run.verifier_retry_budget = 1;
    // Reverse dependency order to exercise transitive skipping.
    run.tasks[1].deps = vec!["task-02".into()];
    run.tasks[1].state = SwarmTaskState::Pending;
    run.tasks[2].deps = vec!["task-00".into()];
    run.tasks[2].state = SwarmTaskState::Ready;
    let blocked = completed("writer", &format!("Permission denied.\n{BLOCKED}\n"));
    assert!(runtime.handle_event(&mut state, &blocked).is_empty());
    // A duplicate provider terminal must not reopen a writer for a missing sign-off.
    assert!(runtime.handle_event(&mut state, &blocked).is_empty());
    let run = &runtime.runs[MID];
    assert!(run.retry_writer().is_none());
    assert_eq!(run.tasks[0].state, SwarmTaskState::Failed);
    assert_eq!(run.tasks[0].retries, 0);
    assert_eq!(run.tasks[1].state, SwarmTaskState::Skipped);
    assert_eq!(run.tasks[2].state, SwarmTaskState::Skipped);
    assert_eq!(run.tasks[3].state, SwarmTaskState::Running);
    let done = completed(
        "independent",
        r#"{"type":"swarm_artifacts","artifacts":{"findings":[{"file":"src/main.rs","issue":"fix this"}]}}
<SWARM_TASK_COMPLETE>"#,
    );
    assert!(runtime.handle_event(&mut state, &done).is_empty());
    let run = &runtime.completed_runs[MID];
    assert_eq!(
        run.tasks[3]
            .parsed_artifacts
            .as_ref()
            .unwrap()
            .findings
            .len(),
        1
    );
    assert_eq!(run.report_status.as_deref(), Some("FAILED"));
    assert!(run.report_output.as_deref().unwrap().contains("blocked"));
}

#[test]
fn reviewer_finishing_first_defers_repair_until_the_writer_delivers() {
    for blocked in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let mut state = AppState::new(
            dir.path().into(),
            Buffer::empty("editor", None),
            Buffer::empty("notes", None),
        );
        let mut rt = test_runtime_with_running_tasks(
            MID,
            &[("writer", "integrate"), ("independent", "review")],
        );
        state.agents.agents = vec![
            crate::swarm::tests::make_lane("writer", "integrate"),
            crate::swarm::tests::make_lane("independent", "review"),
        ];
        let run = rt.runs.get_mut(MID).unwrap();
        run.spawn_cwd = dir.path().into();
        run.tasks[0].writes = true;
        run.integrator_agent_id = Some("writer".into());
        run.verifier_retry_budget = 1;
        let review = completed(
            "independent",
            r#"{"type":"swarm_artifacts","artifacts":{"findings":[{"file":"src/main.rs","issue":"fix this"}]}}
<SWARM_TASK_COMPLETE>"#,
        );
        assert!(rt.handle_event(&mut state, &review).is_empty());
        let repair = &rt.runs[MID].tasks[2];
        assert_eq!(repair.id, "verifier-retry-task-01");
        assert_eq!(repair.state, SwarmTaskState::Pending);
        assert_eq!(repair.deps, ["task-00", "task-01"]);

        if blocked {
            assert!(rt
                .handle_event(&mut state, &completed("writer", BLOCKED))
                .is_empty());
            let run = &rt.completed_runs[MID];
            assert_eq!(run.tasks[2].state, SwarmTaskState::Skipped);
            assert_eq!(run.report_status.as_deref(), Some("FAILED"));
        } else {
            let done = completed("writer", "done\n<SWARM_TASK_COMPLETE>");
            let dispatches = rt.handle_event(&mut state, &done);
            assert_eq!(dispatches.len(), 1);
            assert_eq!(dispatches[0].agent_id, "writer");
            assert!(dispatches[0].prompt.contains("fix this"));
            assert!(!dispatches[0].read_only);
        }
    }
}

#[test]
fn queued_followup_cannot_consume_a_blocked_or_incomplete_delivery() {
    for message in [
        BLOCKED,
        r#"{"type":"swarm_artifacts","artifacts":{"files":["missing.rs"]}}
<SWARM_TASK_COMPLETE>"#,
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut state = AppState::new(
            dir.path().into(),
            Buffer::empty("editor", None),
            Buffer::empty("notes", None),
        );
        let mut rt = test_runtime_with_running_tasks(MID, &[("writer", "integrate")]);
        rt.set_test_workspace(MID, dir.path());
        rt.runs.get_mut(MID).unwrap().tasks[0].writes = true;
        rt.queue_operator_followup(&state, MID, Some("task-00"), "Update the example", None)
            .unwrap();
        let id = rt.followups[MID].entries[0].id.clone();
        assert!(rt
            .handle_event(&mut state, &completed("writer", message))
            .is_empty());
        assert_eq!(
            rt.completed_runs[MID].report_status.as_deref(),
            Some("FAILED")
        );
        assert_eq!(
            nit_core::followups::find(dir.path(), &id).unwrap().status,
            nit_core::followups::Status::Failed
        );
    }
}
