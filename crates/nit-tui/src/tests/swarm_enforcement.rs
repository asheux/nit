use super::*;

const MID: &str = "mis-test";
const DONE: &str = "Finished.\n<SWARM_TASK_COMPLETE>";

fn completed(agent: &str, message: &str) -> AgentBusEvent {
    AgentBusEvent::TurnCompleted {
        mission_id: Some(MID.into()),
        agent_id: agent.into(),
        message: message.into(),
        token_count: None,
        thread_id: None,
    }
}

fn planning(prompt: &str, legacy_planner: bool) -> SwarmRuntime {
    let mut run = make_run_with_tasks(SwarmTemplate::Parallel, vec![]);
    run.stage = SwarmStage::Planning;
    run.root_prompt = prompt.into();
    run.integrator_agent_id = Some("integ".into());
    run.agent_ids = ["planner", "integ", "s1", "verify"]
        .map(String::from)
        .into();
    let mut runtime = SwarmRuntime {
        legacy_planner,
        ..Default::default()
    };
    runtime.runs.insert(MID.into(), run);
    runtime
}

#[test]
fn advisory_writes_are_rejected_after_repeated_invalid_plans_and_in_legacy_mode() {
    let plan = completed(
        "planner",
        r#"```json
{"version":2,"template":"parallel","integrator_agent_id":"integ","tasks":[
  {"id":"survey","agent_id":"s1","role":"propose","title":"Survey","prompt":"Survey the code","writes":true},
  {"id":"main","agent_id":"integ","role":"integrate","title":"Main","prompt":"Edit parser","writes":true,"deps":["survey"]},
  {"id":"review","agent_id":"verify","role":"Review","title":"Review","prompt":"Review the code","writes":true,"deps":["main"]}
]}
```"#,
    );
    for legacy in [false, true] {
        let mut state = make_state_for_retry();
        let mut runtime = planning("Implement a parser fix", legacy);
        if !legacy {
            let repair = runtime.handle_event(&mut state, &plan);
            assert!(repair[0].read_only && repair[0].prompt.contains("INV-06"));
        }
        let survey = runtime.handle_event(&mut state, &plan);
        assert_eq!(survey[0].agent_id, "s1");
        assert!(survey[0].read_only);
        let writer = runtime.handle_event(&mut state, &completed("s1", DONE));
        assert_eq!(writer[0].agent_id, "integ");
        assert!(!writer[0].read_only);
        let review = runtime.handle_event(&mut state, &completed("integ", DONE));
        assert_eq!(review[0].agent_id, "verify");
        assert!(review[0].read_only);
        assert_eq!(
            runtime.runs[MID].tasks.iter().filter(|t| t.writes).count(),
            1
        );
    }
}

#[test]
fn only_integrators_and_authorized_parallel_researchers_can_write() {
    use validator::role_can_write;
    use SwarmMissionKind::*;
    use SwarmTemplate::*;
    for template in [Parallel, Lab, Bulk] {
        for kind in [General, Research, ComputationalResearch] {
            for role in [
                None,
                Some("review"),
                Some("test"),
                Some("judge"),
                Some("propose"),
                Some("custom"),
            ] {
                assert!(!role_can_write(template, kind, role));
            }
            assert!(role_can_write(template, kind, Some("integrate")));
            assert_eq!(
                role_can_write(template, kind, Some("research")),
                template == Parallel && kind != General
            );
            assert_eq!(
                role_can_write(template, kind, Some("computational-research")),
                template == Parallel && kind == ComputationalResearch
            );
        }
    }
}

#[test]
fn planner_and_repair_name_only_authorized_research_writers() {
    use validator::{
        planner_invariants_for_prompt, role_can_write, validate_plan, ValidationContext,
    };
    use SwarmMissionKind::*;
    use SwarmTemplate::*;
    let tasks = [make_writer_task("check", "a", Some("review"), true)];
    for template in [Parallel, Lab, Bulk] {
        for mission_kind in [Research, ComputationalResearch, General] {
            let rules = planner_invariants_for_prompt(template, mission_kind).join(" ");
            let repair = validate_plan(&ValidationContext {
                template,
                mission_kind,
                tasks: &tasks,
                available_agents: &["a".into()],
                integrator_agent_id: None,
                role_hints: &HashMap::new(),
                root_prompt: "Save findings to report.md",
                intent: Default::default(),
            })
            .into_iter()
            .find(|v| v.id.starts_with("INV-06"))
            .unwrap();
            for role in ["research", "computational-research"] {
                let allowed = role_can_write(template, mission_kind, Some(role));
                for text in [&rules, &repair.hint] {
                    let named = text.split([' ', '`']).any(|word| word == role);
                    assert_eq!(named, allowed, "{template:?} {mission_kind:?}: {text}");
                }
            }
        }
    }
}

#[test]
fn a_research_writer_cannot_become_the_repair_integrator() {
    let mut state = make_state_for_retry();
    let mut runtime = planning("Save the research findings to topic.md", false);
    let run = runtime.runs.get_mut(MID).unwrap();
    run.mission_kind = SwarmMissionKind::Research;
    run.agent_ids.retain(|id| id != "integ");
    run.integrator_agent_id = Some("s1".into());
    let plan = completed(
        "planner",
        r#"```json
{"version":2,"tasks":[
  {"id":"topic","agent_id":"s1","role":"research","title":"Topic","prompt":"Write topic.md","writes":true},
  {"id":"verify-1","agent_id":"verify","role":"review","title":"Review","prompt":"Check sources","deps":["topic"]}
]}
```"#,
    );
    let work = runtime.handle_event(&mut state, &plan);
    assert_eq!(work.len(), 1);
    assert_eq!(work[0].task_role.as_deref(), Some("research"));
    assert!(!work[0].read_only);
    let review = runtime.handle_event(&mut state, &completed("s1", DONE));
    assert_eq!(review[0].agent_id, "verify");
    let findings = format!("{FINDINGS_MESSAGE}\n{DONE}");
    let next = runtime.handle_event(&mut state, &completed("verify", &findings));
    assert_eq!(next[0].agent_id, "planner");
    assert!(next[0].read_only);
    assert!(runtime.runs[MID].retry_writer().is_none());
    assert_eq!(runtime.runs[MID].verifier_retry_budget, 1);
}

#[test]
fn a_read_only_checklist_does_not_request_writers_from_the_planner() {
    let mut state = make_state_for_retry();
    state
        .agents
        .swarm_role_by_agent_id
        .insert("integ".into(), "integrate".into());
    let mut runtime = planning(
        "Inspect these modules. No edits.\n- parser\n- printer\n- docs",
        false,
    );
    let plan = completed(
        "planner",
        r#"```json
{"version":2,"template":"parallel","integrator_agent_id":"integ","tasks":[
  {"id":"parser","agent_id":"integ","role":"review","title":"Parser","prompt":"Inspect parser"},
  {"id":"printer","agent_id":"s1","role":"review","title":"Printer","prompt":"Inspect printer"},
  {"id":"docs","agent_id":"verify","role":"review","title":"Docs","prompt":"Inspect docs"}
]}
```"#,
    );
    let dispatches = runtime.handle_event(&mut state, &plan);
    assert_eq!(runtime.runs[MID].repair_round, 0);
    assert_eq!(dispatches.len(), 3);
    assert!(dispatches
        .iter()
        .all(|d| d.read_only && d.task_role.as_deref() == Some("review")));
}

#[test]
fn signoff_must_be_unique_and_standalone_on_the_final_nonblank_line() {
    for message in [
        "I cannot emit <SWARM_TASK_COMPLETE> until we choose. Should I proceed?",
        "Example: <SWARM_TASK_COMPLETE>",
        "> <SWARM_TASK_COMPLETE>",
        "`<SWARM_TASK_COMPLETE>`",
        "<SWARM_TASK_COMPLETE>\nStill waiting.",
        "<SWARM_TASK_COMPLETE>\n<SWARM_TASK_COMPLETE>",
        "Mention <SWARM_TASK_COMPLETE>\n<SWARM_TASK_COMPLETE>",
    ] {
        assert!(detect_incomplete_signoff(message).is_some(), "{message}");
    }
    assert!(detect_incomplete_signoff("Done\r\n  <SWARM_TASK_COMPLETE> \r\n\r\n").is_none());
}

#[test]
fn unsigned_findings_cannot_schedule_a_repair_or_leak_into_a_signed_retry() {
    let mut state = make_state_for_retry();
    let mut run = make_verifier_run_with_findings(MID, "test", FINDINGS_MESSAGE);
    let mut writer = make_writer_task("main", "integ", Some("integrate"), true);
    writer.state = SwarmTaskState::Done;
    run.tasks.push(writer);
    let mut runtime = SwarmRuntime::default();
    runtime.runs.insert(MID.into(), run);

    let retry = runtime.handle_event(&mut state, &completed("verify", FINDINGS_MESSAGE));
    assert_eq!(retry.len(), 1);
    assert_eq!(retry[0].agent_id, "verify");
    assert!(retry[0].read_only);
    let signed = runtime.handle_event(&mut state, &completed("verify", DONE));
    assert_eq!(signed[0].agent_id, "planner");
    let run = &runtime.runs[MID];
    assert!(run.tasks[0].parsed_artifacts.is_none());
    assert_eq!(run.verifier_retry_budget, 1);
    assert_eq!(run.tasks.len(), 2);
}

#[test]
fn unsigned_writer_files_are_checked_only_on_the_signed_handoff() {
    let dir = tempfile::tempdir().unwrap();
    let mut state = make_state_for_retry();
    let mut runtime = test_runtime_with_running_tasks(MID, &[("integ", "integrate")]);
    let run = runtime.runs.get_mut(MID).unwrap();
    run.spawn_cwd = dir.path().into();
    run.tasks[0].writes = true;
    run.tasks.push(make_task(
        "check",
        "verify",
        Some("review"),
        vec!["task-00"],
    ));
    let draft = r#"{"type":"swarm_artifacts","artifacts":{"files":["pending.rs"]}}"#;
    let retry = runtime.handle_event(&mut state, &completed("integ", draft));
    assert_eq!(retry.len(), 1);
    assert_eq!(retry[0].agent_id, "integ");
    assert!(retry[0].prompt.contains(draft));
    let run = &runtime.runs[MID];
    assert!(run.tasks[0].parsed_artifacts.is_none());
    assert_eq!(run.tasks[1].state, SwarmTaskState::Pending);

    std::fs::write(dir.path().join("done.rs"), "fn main() {}").unwrap();
    let signed = format!("{}\n{DONE}", draft.replace("pending.rs", "done.rs"));
    let review = runtime.handle_event(&mut state, &completed("integ", &signed));
    assert_eq!(review.len(), 1);
    assert_eq!(review[0].agent_id, "verify");
    assert!(review[0].prompt.contains("done.rs"));
    assert!(!review[0].prompt.contains("pending.rs"));
}

#[test]
fn a_failed_unsigned_continuation_blocks_dependents_and_synthesis() {
    for (writes, error) in [
        (false, "provider offline"),
        (true, "provider offline"),
        (true, nit_core::OPERATOR_CANCEL_TURN_MESSAGE),
    ] {
        let mut state = make_state_for_retry();
        let role = if writes { "integrate" } else { "propose" };
        let mut runtime = test_runtime_with_running_tasks(MID, &[("integ", role)]);
        let run = runtime.runs.get_mut(MID).unwrap();
        run.tasks[0].writes = writes;
        run.tasks
            .push(make_task("next", "integ", Some("review"), vec!["task-00"]));
        run.tasks
            .push(make_task("check", "verify", Some("review"), vec!["next"]));
        let retry = runtime.handle_event(&mut state, &completed("integ", "draft"));
        assert_eq!(retry[0].agent_id, "integ");
        let failure = AgentBusEvent::TurnFailed {
            agent_id: "integ".into(),
            mission_id: Some(MID.into()),
            thread_id: None,
            token_count: None,
            message: error.into(),
        };
        assert!(runtime.handle_event(&mut state, &failure).is_empty());
        let run = &runtime.completed_runs[MID];
        assert_eq!(run.tasks[0].state, SwarmTaskState::Failed);
        assert_eq!(run.tasks[1].state, SwarmTaskState::Skipped);
        assert_eq!(run.tasks[2].state, SwarmTaskState::Skipped);
        assert_eq!(run.report_status.as_deref(), Some("FAILED"));
        assert!(run.report_output.as_deref().unwrap().contains("sign-off"));
    }
}

#[test]
fn queued_followups_cannot_bypass_signoff_or_its_retry_limit() {
    for prior_retries in [0, 2] {
        let dir = tempfile::tempdir().unwrap();
        let mut state = make_state_for_retry();
        let mut runtime = test_runtime_with_running_tasks(MID, &[("s1", "propose")]);
        runtime.set_test_workspace(MID, dir.path());
        let run = runtime.runs.get_mut(MID).unwrap();
        let mut writer = make_writer_task("main", "integ", Some("integrate"), true);
        writer.deps.push("task-00".into());
        run.tasks.push(writer);
        let draft = completed("s1", "Partial proposal");
        for _ in 0..prior_retries {
            assert_eq!(runtime.handle_event(&mut state, &draft)[0].agent_id, "s1");
        }
        let note = "Include the parser too";
        runtime
            .queue_operator_followup(&state, MID, Some("task-00"), note, None)
            .unwrap();
        let receipt = runtime.followups[MID].entries[0].id.clone();
        let next = runtime.handle_event(&mut state, &draft);
        if prior_retries == 0 {
            assert_eq!(next.len(), 1);
            assert_eq!(next[0].agent_id, "s1");
            assert!(next[0].prompt.contains(note));
            assert!(next[0].prompt.contains("Partial proposal"));
            let failure = AgentBusEvent::TurnFailed {
                agent_id: "s1".into(),
                mission_id: Some(MID.into()),
                thread_id: None,
                token_count: None,
                message: "provider offline".into(),
            };
            assert!(runtime.handle_event(&mut state, &failure).is_empty());
        } else {
            assert!(next.is_empty());
        }
        let run = &runtime.completed_runs[MID];
        assert_eq!(run.tasks[0].state, SwarmTaskState::Failed);
        assert_eq!(run.tasks[1].state, SwarmTaskState::Skipped);
        assert_eq!(run.report_status.as_deref(), Some("FAILED"));
        assert_eq!(
            nit_core::followups::find(dir.path(), &receipt)
                .unwrap()
                .status,
            nit_core::followups::Status::Failed
        );
    }
}

#[test]
fn ordinary_writer_retry_failure_keeps_the_existing_dependency_policy() {
    let mut state = make_state_for_retry();
    let mut runtime = test_runtime_with_running_tasks(MID, &[("integ", "integrate")]);
    let run = runtime.runs.get_mut(MID).unwrap();
    run.tasks[0].writes = true;
    run.tasks.push(make_task(
        "check",
        "verify",
        Some("review"),
        vec!["task-00"],
    ));
    let failure = AgentBusEvent::TurnFailed {
        agent_id: "integ".into(),
        mission_id: Some(MID.into()),
        thread_id: None,
        token_count: None,
        message: "provider offline".into(),
    };
    assert_eq!(
        runtime.handle_event(&mut state, &failure)[0].agent_id,
        "integ"
    );
    assert_eq!(
        runtime.handle_event(&mut state, &failure)[0].agent_id,
        "verify"
    );
    assert!(!runtime.runs[MID].handoff_failed());
}

#[test]
fn exhausted_signoff_skips_dependents_and_fails_after_independent_work() {
    let mut state = make_state_for_retry();
    let mut runtime =
        test_runtime_with_running_tasks(MID, &[("integ", "integrate"), ("verify", "review")]);
    let run = runtime.runs.get_mut(MID).unwrap();
    run.tasks[0].writes = true;
    run.integrator_agent_id = Some("integ".into());
    run.tasks
        .push(make_task("test", "s1", Some("test"), vec!["task-00"]));
    let draft = completed("integ", "I cannot emit <SWARM_TASK_COMPLETE> yet.");
    for _ in 0..2 {
        let retries = runtime.handle_event(&mut state, &draft);
        assert_eq!(retries.len(), 1);
        assert_eq!(retries[0].agent_id, "integ");
    }
    assert!(runtime.handle_event(&mut state, &draft).is_empty());
    let run = &runtime.runs[MID];
    assert!(run.retry_writer().is_none());
    assert_eq!(run.tasks[0].state, SwarmTaskState::Failed);
    assert_eq!(run.tasks[1].state, SwarmTaskState::Running);
    assert_eq!(run.tasks[2].state, SwarmTaskState::Skipped);
    assert!(runtime
        .handle_event(&mut state, &completed("verify", DONE))
        .is_empty());
    let run = &runtime.completed_runs[MID];
    assert_eq!(run.report_status.as_deref(), Some("FAILED"));
    assert!(run.report_output.as_deref().unwrap().contains("sign-off"));
}

#[test]
fn an_integration_label_alone_cannot_satisfy_a_request_for_edits() {
    let plan = r#"```json
{"version":2,"integrator_agent_id":"integ","tasks":[
  {"id":"survey","agent_id":"verify","role":"propose","title":"Survey","prompt":"Survey"},
  {"id":"main","agent_id":"integ","role":"integrate","title":"Main","prompt":"Edit parser","writes":false,"deps":["survey"]}
]}
```"#;
    for (request, corrected) in [
        ("Please implement a parser fix", true),
        ("Please implement a parser fix", false),
        ("Delete src/obsolete.rs", false),
        ("Rename src/a.rs to src/b.rs", false),
        ("Write the final report in docs/report.md", false),
    ] {
        let mut state = make_state_for_retry();
        let mut runtime = planning(request, false);
        let run = runtime.runs.get_mut(MID).unwrap();
        run.template = SwarmTemplate::Lab;
        run.agent_ids.retain(|id| id != "s1");
        let repair = runtime.handle_event(&mut state, &completed("planner", plan));
        assert!(repair[0].prompt.contains("INV-12"), "{request}");
        if corrected {
            let fixed = plan.replace("false", "true");
            let work = runtime.handle_event(&mut state, &completed("planner", &fixed));
            assert_eq!(work[0].agent_id, "verify");
            let writer = runtime.handle_event(&mut state, &completed("verify", DONE));
            assert!(!writer[0].read_only);
        } else {
            assert!(
                runtime
                    .handle_event(&mut state, &completed("planner", plan))
                    .is_empty(),
                "{request}"
            );
            let failed = &runtime.completed_runs[MID];
            assert_eq!(failed.report_status.as_deref(), Some("FAILED"));
            assert!(failed
                .tasks
                .iter()
                .all(|t| t.state == SwarmTaskState::Skipped));
        }
    }
}

#[test]
fn judge_continuation_replaces_discarded_draft_files() {
    let mut state = make_state_for_retry();
    let mut judge = make_task("judge", "s1", Some("judge"), vec![]);
    judge.state = SwarmTaskState::Running;
    let mut writer = make_writer_task("main", "integ", Some("integrate"), true);
    writer.deps.push("judge".into());
    let run = make_run_with_tasks(SwarmTemplate::Parallel, vec![judge, writer]);
    let mut runtime = SwarmRuntime::default();
    runtime.runs.insert(MID.into(), run);
    let draft = r#"{"type":"swarm_artifacts","artifacts":{"files":["old.rs"]}}"#;
    let retry = runtime.handle_event(&mut state, &completed("s1", draft));
    assert_eq!(retry[0].agent_id, "s1");
    let corrected = format!("{}\n{DONE}", draft.replace("old.rs", "new.rs"));
    let dispatch = runtime.handle_event(&mut state, &completed("s1", &corrected));
    assert_eq!(dispatch[0].agent_id, "integ");
    assert!(dispatch[0].prompt.contains("new.rs"));
    assert!(!dispatch[0].prompt.contains("old.rs"));
}

#[test]
fn large_lab_plans_do_not_gain_a_second_writer() {
    let mut state = make_state_for_retry();
    let mut runtime = planning("Implement the parser", true);
    let run = runtime.runs.get_mut(MID).unwrap();
    run.template = SwarmTemplate::Lab;
    run.scope_files = (0..16).map(|n| format!("file{n}.rs")).collect();
    let plan = completed(
        "planner",
        r#"```json
{"version":2,"integrator_agent_id":"integ","tasks":[
  {"id":"survey","agent_id":"s1","role":"propose","title":"Survey","prompt":"Survey"},
  {"id":"main","agent_id":"integ","role":"integrate","title":"Edit","prompt":"Edit parser","writes":true},
  {"id":"extra","agent_id":"verify","role":"integrate","title":"Extra","prompt":"Edit docs","writes":true}
]}
```"#,
    );
    runtime.handle_event(&mut state, &plan);
    let tasks = &runtime.runs[MID].tasks;
    assert!(tasks.iter().any(|t| t.id == "extra" && !t.writes));
    assert!(tasks.iter().any(|t| t.id == "main" && t.writes));
}

#[test]
fn unlabelled_writes_never_become_writers_or_loop_back_to_integration() {
    for (legacy, explicit) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut state = make_state_for_retry();
        let mut runtime = planning("Write the new parser to src/parser.rs", legacy);
        let plan = r#"```json
{"version":2,"integrator_agent_id":"integ","tasks":[
  {"id":"integrate","agent_id":"s1","title":"Parser","prompt":"Edit parser","writes":true},
  {"id":"integrate-1","agent_id":"verify","role":"test","title":"Check","prompt":"Check parser"}
]}
```"#;
        let plan = if explicit {
            plan.into()
        } else {
            plan.replace(r#""integrator_agent_id":"integ","#, "")
        };
        let plan = completed("planner", &plan);
        if !legacy {
            let repair = runtime.handle_event(&mut state, &plan);
            assert!(repair[0].read_only && repair[0].prompt.contains("INV-06"));
        }
        let work = runtime.handle_event(&mut state, &plan);
        assert_eq!(work.len(), 1);
        assert_eq!(work[0].agent_id, "integ");
        assert!(!work[0].read_only);
        assert_eq!(runtime.runs[MID].retry_writer().as_deref(), Some("integ"));
        let tasks = &runtime.runs[MID].tasks;
        assert_eq!(tasks.len(), 3);
        assert!(analyze_swarm_dag(tasks).is_empty());
        let writer = tasks.iter().find(|t| t.writes).unwrap();
        assert!(!matches!(writer.id.as_str(), "integrate" | "integrate-1"));
        assert!(tasks
            .iter()
            .filter(|t| !t.writes)
            .all(|t| t.deps.contains(&writer.id)));
        let checks = runtime.handle_event(&mut state, &completed("integ", DONE));
        assert_eq!(checks.len(), 2);
        assert!(checks.iter().all(|d| d.read_only));
    }
}

#[test]
fn read_only_bulk_keeps_requested_ids_and_dependencies_without_a_repair() {
    let mut state = make_state_for_retry();
    state
        .agents
        .swarm_role_by_agent_id
        .insert("integ".into(), "integrate".into());
    let mut runtime = planning(
        "Inspect the parser and compare the grammar. No edits.",
        false,
    );
    runtime.runs.get_mut(MID).unwrap().template = SwarmTemplate::Bulk;
    let plan = completed(
        "planner",
        r#"```json
{"version":2,"template":"bulk","tasks":[
  {"id":"scan","agent_id":"s1","role":"research","title":"Grammar","prompt":"Read the grammar"},
  {"id":"contrast","agent_id":"verify","role":"review","title":"Compare","prompt":"Compare the parser","deps":["scan"]}
]}
```"#,
    );
    let work = runtime.handle_event(&mut state, &plan);
    let run = &runtime.runs[MID];
    assert_eq!(run.repair_round, 0);
    assert_eq!(
        run.tasks.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(),
        ["scan", "contrast"]
    );
    assert!(run.tasks.iter().all(|t| !t.writes));
    assert_eq!(work.len(), 1);
    assert!(work[0].read_only && work[0].prompt.contains("Read the grammar"));
    let review = runtime.handle_event(&mut state, &completed("s1", DONE));
    assert_eq!(review.len(), 1);
    assert!(review[0].read_only && review[0].prompt.contains("Compare the parser"));
}

#[test]
fn bulk_research_surveys_feed_the_judge_without_a_fallback() {
    for (kind, role) in [
        (SwarmMissionKind::Research, "research"),
        (
            SwarmMissionKind::ComputationalResearch,
            "computational-research",
        ),
    ] {
        let mut state = make_state_for_retry();
        let mut runtime = planning("Save the research findings in a report", false);
        let run = runtime.runs.get_mut(MID).unwrap();
        run.template = SwarmTemplate::Bulk;
        run.mission_kind = kind;
        let plan=r#"```json
{"version":2,"template":"bulk","integrator_agent_id":"integ","tasks":[
  {"id":"survey-a","agent_id":"s1","role":"ROLE","title":"First","prompt":"Review methods"},
  {"id":"survey-b","agent_id":"verify","role":"ROLE","title":"Second","prompt":"Review evidence"},
  {"id":"compare","agent_id":"s1","role":"judge","title":"Compare","prompt":"Judge the findings"},
  {"id":"report","agent_id":"integ","role":"integrate","title":"Report","prompt":"Save findings","writes":true}
]}
```"#.replace("ROLE",role);
        let work = runtime.handle_event(&mut state, &completed("planner", &plan));
        let run = &runtime.runs[MID];
        assert_eq!(run.repair_round, 0);
        assert_eq!(work.len(), 2);
        assert!(work.iter().all(|d| d.read_only));
        assert_eq!(run.tasks[2].id, "compare");
        assert_eq!(run.tasks[2].deps, ["survey-a", "survey-b"]);
        assert!(run.tasks[3].deps.contains(&"compare".into()) && run.tasks[3].writes);
    }
}

#[test]
fn writing_to_a_file_and_writing_in_chat_have_different_requirements() {
    for text in [
        "Write tests for the parser",
        "Write README.md",
        "Write a short summary of src/main.rs to notes.txt",
        "Write the final report in `docs/report.md`.",
        "Write the final report in chat.md",
        "Write a new regression test for the parser",
        "Please save the result",
        "Write a poem to sonnet.txt",
        "Just write a response to a file",
    ] {
        assert!(validator::explicit_edit_request(text), "{text}");
    }
    for text in [
        "Write me a poem.",
        "Please write a response.",
        "Write an explanation",
        "Write a short summary of this function in chat",
        "Write the final report in the chat.",
        "Write an explanation of src/lib.rs",
        "Write a detailed review of the tests in src/lib.rs",
        "Write the test results in chat",
        "How do I save the file?",
    ] {
        assert!(!validator::explicit_edit_request(text), "{text}");
    }
}

#[test]
fn lab_does_not_duplicate_lens_markers_in_titles() {
    let mut tasks = [
        make_task("a", "s1", Some("propose"), vec![]),
        make_task("b", "verify", Some("propose"), vec![]),
    ];
    tasks[0].title = "Lens A (small changes)".into();
    tasks[1].title = "Lens B (broader design)".into();
    assert!(apply_lab_lenses(&mut tasks).is_empty());
    assert!(tasks.iter().all(|task| task.task_prompt == "prompt"));
}

#[test]
fn judge_repair_preserves_an_early_decision_that_guides_research() {
    let mut tasks = [
        make_task("pick", "judge", Some("judge"), vec![]),
        make_task("plan", "analyst", Some("analyze"), vec!["pick"]),
        make_task("survey", "worker", Some("research"), vec!["plan"]),
    ];
    apply_role_dependency_ordering(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")),
        &Default::default(),
        SwarmMissionKind::Research,
        None,
        &mut tasks,
        true,
    );
    assert!(tasks[0].deps.is_empty());
    assert!(ensure_deps_resolve(&mut tasks, SwarmTemplate::Parallel).is_empty());
    assert!(analyze_swarm_dag(&tasks).is_empty());
}

#[test]
fn writer_repair_only_uses_independent_inputs() {
    let mut tasks = [
        make_task("write", "w", Some("integrate"), vec!["missing"]),
        make_task("inspect", "a", Some("analyze"), vec!["write"]),
        make_task("followup", "b", Some("propose"), vec!["inspect"]),
        make_task("source", "c", Some("research"), vec![]),
    ];
    tasks[0].writes = true;
    assert_eq!(
        ensure_deps_resolve(&mut tasks, SwarmTemplate::Parallel).len(),
        1
    );
    assert_eq!(tasks[0].deps, ["source"]);
    assert!(analyze_swarm_dag(&tasks).is_empty());
}

#[test]
fn judge_repair_sees_edges_added_by_the_verifier_pass() {
    let mut tasks = [
        make_task("judge", "j", Some("judge"), vec![]),
        make_task("write", "w", Some("integrate"), vec!["judge"]),
        make_task("verify", "v", Some("review"), vec![]),
        make_task("followup", "p", Some("propose"), vec!["verify"]),
    ];
    ensure_deps_resolve(&mut tasks, SwarmTemplate::Parallel);
    assert_eq!(tasks[2].deps, ["write"]);
    assert!(tasks[0].deps.is_empty());
    assert!(analyze_swarm_dag(&tasks).is_empty());
}

#[test]
fn parallel_research_writers_become_ready_together_between_judges() {
    let mut tasks = vec![
        make_task("survey", "reader", Some("research"), vec![]),
        make_task("map", "a", Some("judge"), vec!["survey"]),
        make_task("coverage", "b", Some("judge"), vec![]),
        make_writer_task("index", "i", Some("integrate"), true),
        make_task("review", "v", Some("review"), vec!["index"]),
    ];
    tasks[3].deps.push("coverage".into());
    for n in 0..2_000 {
        let id = format!("topic-{n}");
        let role = if n % 2 == 0 {
            "research"
        } else {
            "computational-research"
        };
        let mut topic = make_writer_task(&id, &id, Some(role), true);
        topic.deps.push("map".into());
        tasks[2].deps.push(id);
        tasks.push(topic);
    }
    apply_role_dependency_ordering(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")),
        &Default::default(),
        SwarmMissionKind::ComputationalResearch,
        Some("i"),
        &mut tasks,
        true,
    );
    assert!(ensure_deps_resolve(&mut tasks, SwarmTemplate::Parallel).is_empty());
    assert!(analyze_swarm_dag(&tasks).is_empty());
    assert_eq!(tasks[1].deps, ["survey"]);
    assert!(tasks[3].deps.contains(&"coverage".into()));
    assert_eq!(tasks[4].deps, ["index"]);
    assert!(tasks[5..].iter().all(|task| task.deps == ["map"]));

    let mut run = make_run_with_tasks(SwarmTemplate::Parallel, tasks);
    run.tasks[0].state = SwarmTaskState::Done;
    run.tasks[1].state = SwarmTaskState::Done;
    refresh_task_readiness(&mut run);
    assert!(run.tasks[5..]
        .iter()
        .all(|task| task.state == SwarmTaskState::Ready));
    assert!(run.tasks[2..5]
        .iter()
        .all(|task| task.state == SwarmTaskState::Pending));
    for task in &mut run.tasks[5..] {
        task.state = SwarmTaskState::Done;
    }
    refresh_task_readiness(&mut run);
    assert_eq!(run.tasks[2].state, SwarmTaskState::Ready);
    assert_eq!(run.tasks[3].state, SwarmTaskState::Pending);
}

#[test]
fn parallel_research_writers_keep_explicit_inputs_and_respect_workspace_rules() {
    let dir = tempfile::tempdir().unwrap();
    for strict in [false, true] {
        if strict {
            std::fs::create_dir(dir.path().join(".nit")).unwrap();
            std::fs::write(
                dir.path().join(".nit/config.toml"),
                "[swarm.role_deps]\nintegrate = [\"research\"]\n",
            )
            .unwrap();
        }
        let mut tasks = [
            make_task("primary", "a", Some("research"), vec![]),
            make_task("other", "b", Some("research"), vec![]),
            make_writer_task("article", "c", Some("research"), true),
            make_writer_task("appendix", "d", Some("research"), true),
            make_writer_task("notes", "e", Some("research"), true),
        ];
        tasks[2].deps.push("primary".into());
        tasks[3].deps.push("article".into());
        apply_role_dependency_ordering(
            dir.path(),
            &Default::default(),
            SwarmMissionKind::Research,
            None,
            &mut tasks,
            true,
        );
        assert!(analyze_swarm_dag(&tasks).is_empty());
        assert!(tasks[3].deps.contains(&"article".into()));
        if strict {
            assert_eq!(tasks[2].deps, ["primary", "other", "notes"]);
        } else {
            assert_eq!(tasks[2].deps, ["primary"]);
            assert_eq!(tasks[4].deps, ["primary", "other"]);
        }
    }
}

#[test]
fn role_ordering_handles_a_large_partly_wired_judge_in_plan_order() {
    let mut tasks = vec![make_task("judge", "j", Some("judge"), vec!["r9", "r0"])];
    for index in 0..10_000 {
        let id = format!("r{index}");
        tasks.push(make_task(&id, &id, Some("research"), vec![]));
    }
    let start = std::time::Instant::now();
    apply_role_dependency_ordering(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")),
        &Default::default(),
        SwarmMissionKind::Research,
        None,
        &mut tasks,
        true,
    );
    eprintln!("10k judge inputs in {:?}", start.elapsed());
    assert_eq!(tasks[0].deps.len(), 10_000);
    assert_eq!(tasks[0].deps[..3], ["r9", "r0", "r1"]);
    assert_eq!(tasks[0].deps[10], "r10");
    assert_eq!(tasks[0].deps[9_999], "r9999");
}

#[test]
fn verifier_repair_does_not_reverse_an_existing_transitive_dependency() {
    let mut tasks = [
        make_task("early", "verify", Some("review"), vec![]),
        make_task("survey", "s1", Some("propose"), vec!["early"]),
        make_task("main", "integ", Some("integrate"), vec!["survey"]),
    ];
    assert!(ensure_deps_resolve(&mut tasks, SwarmTemplate::Parallel).is_empty());
    assert!(tasks[0].deps.is_empty());
    assert!(analyze_swarm_dag(&tasks).is_empty());
}

#[test]
fn shard_scope_drops_paths_rejected_by_the_judge() {
    let propose = propose_with_files("survey", &["a.rs", "b.rs"]);
    let judge = judge_with_files("pick", vec!["survey"], &["b.rs"]);
    let mut task = make_writer_task("edit", "integ", Some("integrate"), true);
    task.deps = vec!["survey".into(), "pick".into()];
    let run = make_run_with_tasks(SwarmTemplate::Parallel, vec![propose, judge]);
    for (idx, expected) in [(1, vec!["b.rs".to_string()]), (2, vec![])] {
        task.shard_index = Some((idx, 2));
        assert_eq!(
            super::super::graph_exec::collect_shard_files(&run, &task),
            Some(expected)
        );
    }
}

#[test]
fn read_only_answer_in_a_rust_workspace_skips_auto_ci_for_this_turn_only() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("Cargo.toml"), "[workspace]\n").unwrap();
    let mut state = make_state_for_retry();
    let mut runtime = planning(
        "No edits. A train has 20 seats, 7 adults and 5 children. How many seats are free?",
        false,
    );
    let run = runtime.runs.get_mut(MID).unwrap();
    run.template = SwarmTemplate::Lab;
    run.spawn_cwd = dir.path().to_owned();
    run.gate_bundle = Some(GateBundle::Rust);
    run.gate_selection = "auto:rust-ci(Cargo.toml)".into();
    run.verifier_agent_id = Some("verify".into());
    // Git may already have unrelated changes when the question arrives.
    run.scope_files = vec!["src/unrelated.rs".into()];
    let plan = completed(
        "planner",
        r#"```json
{"version":2,"template":"lab","tasks":[
  {"id":"sub","agent_id":"integ","role":"analyze","title":"Subtract","prompt":"Subtract each group","writes":false},
  {"id":"add","agent_id":"s1","role":"analyze","title":"Sum","prompt":"Count the passengers","writes":false},
  {"id":"choose","agent_id":"verify","role":"judge","title":"Compare","prompt":"Compare answers","writes":false,"deps":["sub","add"]}
]}
```"#,
    );
    let work = runtime.handle_event(&mut state, &plan);
    assert_eq!(work.len(), 2, "{:?}", work.first().map(|d| &d.prompt));
    assert!(runtime.runs[MID].verifier_agent_id.is_none());
    assert!(state
        .agents
        .messages
        .iter()
        .any(|msg| msg.text.contains("gates: none (read-only reply)")));
    assert!(runtime
        .handle_event(&mut state, &completed(&work[0].agent_id, DONE))
        .is_empty());
    let judge = runtime.handle_event(&mut state, &completed(&work[1].agent_id, DONE));
    let synth = runtime.handle_event(&mut state, &completed(&judge[0].agent_id, DONE));
    assert!(synth[0].prompt.contains("SWARM SYNTHESIZER"));
    runtime.handle_event(&mut state, &completed("planner", "8 free seats."));
    let view = runtime.swarm_persistence(MID).unwrap();
    assert_eq!(view.report_status.as_deref(), Some("DONE"));
    assert_eq!(view.gate_selection, "auto:skipped(read-only reply)");
    assert!(!view.has_verification());

    assert!(runtime.reactivate_for_followup(&mut state, MID, Some("No edits. Run cargo test.")));
    runtime.handle_event(&mut state, &plan);
    assert!(runtime.runs[MID].verifier_agent_id.is_some());
    let view = runtime.swarm_persistence(MID).unwrap();
    assert_eq!(view.gate_bundle.as_deref(), Some("rust-ci"));
    assert_eq!(view.gate_selection, "auto:rust-ci(Cargo.toml)");
}

#[test]
fn a_feasibility_report_timeline_is_not_a_project_implementation() {
    let report = "Design a lunar settlement. Have independent reviewers challenge each proposal. \
                  Produce a feasibility report with risks and a phased implementation timeline.";
    let mut runtime = planning(report, false);
    let run = runtime.runs.get_mut(MID).unwrap();
    run.tasks = vec![
        make_task("survey", "s1", Some("analyze"), vec![]),
        make_task("report", "integ", Some("draft"), vec!["survey"]),
        make_task("critique", "s1", Some("check"), vec!["report"]),
        make_task("judge", "verify", Some("judge"), vec!["report", "critique"]),
    ];
    run.gate_bundle = Some(GateBundle::Rust);
    run.gate_selection = "auto:rust-ci(Cargo.toml)".into();
    for request in [
        "Draft a lunar settlement project timeline. Reply in chat. No file edits.",
        "Include a mathematical proof. Reply in chat. No file edits.",
        "Draft a schedule for the launch gate. Reply in chat. No edits.",
        "Include verification steps for water quality. Reply in chat. No edits.",
        "Reply in chat. No file edits.",
        "No edits. Reply in chat.",
        "Reply in chat. Do not edit files or run tests.",
        "Reply in chat. No file edits. No project checks.",
        "Reply in chat. No file edits. Do not perform checks.",
        "Reply in chat. No edits. Please don’t run any local checks.",
    ] {
        run.root_prompt = format!("{report} {request}");
        assert!(run_gates_label(run).is_none(), "{request}");
    }
    for request in [
        "No file edits.",
        "Reply in chat.",
        "Explain the implementation. Reply in chat. No edits.",
        "Inspect src/lib.rs. Reply in chat. No edits.",
        "Reply in chat. No edits. Run cargo test.",
        "Reply in chat. No edits. No project checks. Run cargo test.",
        "Reply in chat. No edits. Do not perform checks unless required.",
        "Reply in chat. No edits. Include project checks.",
        "Perform the checks before replying. No edits. Reply in chat.",
        "Reply in chat. No edits. Include a local proof.",
    ] {
        run.root_prompt = format!("{report} {request}");
        assert!(run_gates_label(run).is_some(), "{request}");
    }
    run.root_prompt = format!("{report} Reply in chat. No file edits.");
    run.tasks[1].writes = true;
    assert!(run_gates_label(run).is_some());
    run.tasks[1].writes = false;
    run.gate_selection = "config:rust-ci".into();
    assert!(run_gates_label(run).is_some());
}

#[test]
fn chat_only_research_with_evidence_review_skips_detected_bundles() {
    let mut runtime = planning("", false);
    let run = runtime.runs.get_mut(MID).unwrap();
    run.tasks = vec![
        make_task("survey", "s1", Some("research"), vec![]),
        make_task("estimate", "integ", Some("computational-research"), vec![]),
        make_task(
            "critique",
            "verify",
            Some("review"),
            vec!["survey", "estimate"],
        ),
    ];
    for bundle in [
        GateBundle::Rust,
        GateBundle::Node,
        GateBundle::Python,
        GateBundle::Go,
    ] {
        run.gate_selection = format!("auto:{}", bundle.label());
        run.gate_bundle = Some(bundle);
        run.root_prompt = "Compare ferry schedules. Reply in chat. No edits.".into();
        assert!(run_gates_label(run).is_none());
        for instruction in ["Perform project checks.", "Review the code.", "Run tests."] {
            run.root_prompt = format!("Reply in chat. No edits. {instruction}");
            assert!(run_gates_label(run).is_some(), "{instruction}");
        }
        run.root_prompt = "Compare ferry schedules. No edits.".into();
        assert!(run_gates_label(run).is_some());
    }
}

#[test]
fn no_tests_in_a_chat_request_does_not_schedule_a_project_check() {
    let mut runtime = planning(
        "A ferry has 48 passenger seats. There are 31 passengers aboard and 15 more with \
         confirmed reservations. Can a group of 4 board together? Assign two independent \
         workers and a judge. Have one worker count remaining seats and the other compare \
         total demand with capacity. Each worker should post a brief progress update, then \
         send its calculation directly to the judge using @judge evidence: followed by the \
         calculation on one line. Have the judge reconcile both results and explain the \
         decision in chat. Do not edit files or run tests.",
        false,
    );
    let run = runtime.runs.get_mut(MID).unwrap();
    run.gate_bundle = Some(GateBundle::Rust);
    run.gate_selection = "auto:rust-ci(Cargo.toml)".into();
    for role in ["analyze", "draft", "propose"] {
        run.tasks = vec![
            make_task("free", "integ", Some(role), vec![]),
            make_task("total", "s1", Some(role), vec![]),
            make_task("judge", "verify", Some("judge"), vec!["free", "total"]),
        ];
        assert!(run_gates_label(run).is_none(), "{role}");
    }
    run.tasks[0].role = Some("review".into());
    assert!(run_gates_label(run).is_some());
    run.tasks[0].role = Some("propose".into());
    run.root_prompt = "No edits. Compare the options.".into();
    assert!(run_gates_label(run).is_some());
    for request in [
        "Please don’t run tests.",
        "Do not change any files or run the tests.",
        "Do not modify files or run any tests.",
        "No tests.",
        "Build the full timetable and verify the calculation. Do not edit files or run tests.",
        "Run the numbers and build a table. No tests.",
    ] {
        run.root_prompt = format!("No edits. Compare the options. {request}");
        assert!(run_gates_label(run).is_none(), "{request}");
    }
    run.tasks[0].writes = true;
    assert!(run_gates_label(run).is_some());
}

#[test]
fn read_only_replies_preserve_requested_checks_and_project_work() {
    let mut runtime = planning("No edits. Calculate 18 / 3.", false);
    let run = runtime.runs.get_mut(MID).unwrap();
    run.tasks = vec![make_task("answer", "s1", Some("analyze"), vec![])];
    run.gate_bundle = Some(GateBundle::Rust);
    run.gate_selection = "config:rust-ci".into();
    assert!(run_gates_label(run).is_some());
    run.gate_selection = "auto:rust-ci(Cargo.toml)".into();
    run.gate_custom = Some(GateBundle::Rust.gates());
    assert_eq!(run_gates_label(run).as_deref(), Some("custom"));
    run.gate_custom = None;
    assert!(run_gates_label(run).is_none());
    run.tasks[0].writes = true;
    assert!(run_gates_label(run).is_some());
    run.tasks[0].writes = false;
    run.tasks
        .push(make_task("test", "verify", Some("test"), vec!["answer"]));
    assert!(run_gates_label(run).is_some());
    run.tasks[1].role = Some("review".into());
    assert!(run_gates_label(run).is_some());
    run.tasks.pop();
    for prompt in [
        "No edits. Review the code.",
        "No edits. Inspect the Makefile.",
        "No edits. Explain this function.",
        "No edits. Check src/lib.rs.",
        "No edits. Run tests.",
        "No edits. Audit this repo.",
        "No edits. Run cargo clippy.",
        "Do not edit files but run tests.",
        "No edits. Do not run tests unless the project builds.",
        "Do not edit files or run tests. Run cargo clippy.",
        "No edits. Review src/lib.rs. Do not run tests.",
        "No edits. Review the code. No tests.",
        "No edits. Build a schedule and run cargo test. No tests.",
        "No edits. Build the project. Do not run tests.",
    ] {
        run.root_prompt = prompt.into();
        assert!(run_gates_label(run).is_some(), "{prompt}");
    }
}

#[test]
fn rejected_input_does_not_replay_writes_launch_checks_or_summarize_an_error() {
    for error in [
        INPUT_TOO_LARGE,
        "Input exceeds the maximum length of 1048576 characters.",
    ] {
        let mut state = make_state_for_retry();
        let mut runtime = test_runtime_with_running_tasks(MID, &[("integ", "integrate")]);
        let run = runtime.runs.get_mut(MID).unwrap();
        run.tasks[0].writes = true;
        run.tasks
            .push(make_task("next", "s1", Some("review"), vec!["task-00"]));
        run.gate_bundle = Some(GateBundle::Rust);
        run.verifier_agent_id = Some("verify".into());
        let failure = AgentBusEvent::TurnFailed {
            agent_id: "integ".into(),
            mission_id: Some(MID.into()),
            thread_id: None,
            token_count: None,
            message: error.into(),
        };
        assert!(runtime.handle_event(&mut state, &failure).is_empty());
        let run = &runtime.completed_runs[MID];
        assert_eq!(run.tasks[0].retries, 0);
        assert_eq!(run.tasks[0].state, SwarmTaskState::Failed);
        assert_eq!(run.tasks[1].state, SwarmTaskState::Skipped);
        let report = run.report_output.as_deref().unwrap();
        assert!(report.contains("1048576") && report.contains("task-00"));
    }
}
