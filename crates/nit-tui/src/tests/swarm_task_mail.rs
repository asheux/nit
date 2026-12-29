use super::*;
use crate::swarm::graph_exec::dispatch_task_prompt;

const MID: &str = "mis-4178";
const RECEIVER: &str = "claude-review";

#[test]
fn task_mail_preserves_documentation_and_cannot_declare_artifacts() {
    let example = "Example:\n```\n@check note: example only\n```\n";
    let json = r#"{"type":"swarm_artifacts","version":1,"task_id":"part0","artifacts":{"notes":["unexpected"]}}"#;
    let response = format!("{example}@check note: {json}\r\n<SWARM_TASK_COMPLETE>");
    assert!(parse_task_artifacts("part0", json).is_some());
    assert!(parse_task_artifacts("part0", &response).is_none());
    assert_eq!(
        task_mail::ordinary(&response),
        format!("{example}<SWARM_TASK_COMPLETE>")
    );
}

fn fan_in(n: usize) -> (AppState, SwarmRuntime) {
    let mut state = make_state_for_retry();
    let mut run = test_run(MID, state.workspace_root.clone());
    let mut receiver = make_task("check", RECEIVER, Some("review"), vec![]);
    for i in 0..n {
        let id = format!("part{i}");
        let agent = format!("gpt-fixture-{i}");
        let mut source = make_task(&id, &agent, Some("propose"), vec![]);
        source.state = SwarmTaskState::Running;
        run.tasks.push(source);
        run.agent_ids.push(agent);
        receiver.deps.push(id);
    }
    run.tasks.push(receiver);
    run.agent_ids.push(RECEIVER.into());
    state.agents.agents = run
        .agent_ids
        .iter()
        .map(|id| {
            let kind = if id == RECEIVER {
                AgentLaneKind::Claude
            } else {
                AgentLaneKind::Codex
            };
            make_lane_for_intended_size(id, kind)
        })
        .collect();
    let mut runtime = SwarmRuntime::default();
    runtime.runs.insert(MID.into(), run);
    (state, runtime)
}

fn finish(index: usize, body: &str) -> AgentBusEvent {
    AgentBusEvent::TurnCompleted {
        agent_id: format!("gpt-fixture-{index}"),
        mission_id: Some(MID.into()),
        message: body.into(),
        thread_id: None,
        token_count: None,
    }
}

#[test]
fn task_mail_crosses_backends_in_plan_order_without_duplicating_or_waking_receivers() {
    const N: usize = 160;
    for stride in [1, 37, 159] {
        let (mut state, mut runtime) = fan_in(N);
        let mut turns = Vec::new();
        for i in 0..N {
            let slot = (i * stride + 7) % N;
            let result = format!("Check {slot} complete.\n@check evidence: Δ{slot} ≤ 1.\n@check evidence: Δ{slot} ≤ 1.\n<SWARM_TASK_COMPLETE>");
            turns.extend(runtime.handle_event(&mut state, &finish(slot, &result)));
            if i + 1 < N {
                assert!(turns.is_empty());
            }
        }
        assert_eq!(turns.len(), 1);
        assert!(turns[0].read_only);
        assert_eq!(turns[0].agent_id, RECEIVER);
        let prompt = &turns[0].prompt;
        let mut last = 0;
        for n in 0..N {
            let line = format!("@part{n} evidence: Δ{n} ≤ 1.");
            assert_eq!(prompt.matches(&line).count(), 1);
            let pos = prompt.find(&line).unwrap();
            assert!(pos > last);
            last = pos;
        }
        assert_eq!(state.substrate.pressure_in_window(256), 0);
        let receipts = &runtime.runs[MID].handoffs["check"];
        let json = serde_json::to_value(receipts).unwrap();
        assert_eq!(receipts.len(), N);
        assert_eq!(json[0]["mail"][0]["bytes"], "Δ0 ≤ 1.".len());
        assert_eq!(json[0]["mail"][0]["offset"], "Check 0 complete.\n".len());
        assert!(!json.to_string().contains('Δ'));
        assert!(!serde_json::to_string(&state.substrate)
            .unwrap()
            .contains('Δ'));
    }
}

#[test]
fn task_mail_isolated_by_task_even_on_one_worker_and_omitted_on_tight_budgets() {
    let (mut state, mut runtime) = fan_in(1);
    let run = runtime.runs.get_mut(MID).unwrap();
    run.tasks
        .push(make_task("other", RECEIVER, Some("review"), vec!["part0"]));
    let preview = graph_exec::build_task_prompt(run, &run.tasks[0]);
    assert!(preview.contains("Optional mail to @check @other"));
    let body = "Normal answer.\r\n@check question: Do we retry?\r\n \r\n@other note: Redraw the timer.\n@ghost note: Lost.\n<SWARM_TASK_COMPLETE>";
    let turns = runtime.handle_event(&mut state, &finish(0, body));
    assert_eq!(turns.len(), 1);
    let run = runtime.runs.get_mut(MID).unwrap();
    for (idx, own, peer) in [
        (1, "Do we retry?", "Redraw the timer."),
        (2, "Redraw the timer.", "Do we retry?"),
    ] {
        let text = dispatch_task_prompt(run, idx);
        assert!(text.contains(own));
        assert!(!text.contains(peer) && !text.contains("Lost."));
        assert!(text.contains("Normal answer."));
    }
    run.prompt_budgets.insert("review".into(), 1);
    assert!(!dispatch_task_prompt(run, 1).contains("Do we retry?"));
    let json = serde_json::to_value(run.handoffs["check"].last().unwrap()).unwrap();
    assert_eq!(json["mail"][0]["bytes"], 0);
    assert_eq!(json["dispatch"], 3);
}

#[test]
fn task_mail_ignores_drafts_late_replies_and_invalid_addresses() {
    let (mut state, mut runtime) = fan_in(2);
    let draft = runtime.handle_event(&mut state, &finish(0, "Draft\n@check risk: stale"));
    assert_eq!(draft.len(), 1);
    assert!(runtime
        .handle_event(
            &mut state,
            &finish(
                0,
                &format!(
                    "Signed\n@check risk: {}\n@check note: safe\n<SWARM_TASK_COMPLETE>",
                    "港".repeat(171)
                )
            )
        )
        .is_empty());
    assert!(runtime
        .handle_event(
            &mut state,
            &finish(0, "Late\n@check risk: obsolete\n<SWARM_TASK_COMPLETE>")
        )
        .is_empty());
    let turns = runtime.handle_event(
        &mut state,
        &finish(1, "@part0 note: no reverse route\n<SWARM_TASK_COMPLETE>"),
    );
    let prompt = &turns[0].prompt;
    assert!(prompt.contains("@part0 note: safe"));
    for excluded in ["stale", "obsolete", "港", "no reverse route"] {
        assert!(!prompt.contains(excluded), "{excluded}");
    }
    assert_eq!(runtime.runs[MID].handoffs["check"][0].mail.len(), 1);
}
