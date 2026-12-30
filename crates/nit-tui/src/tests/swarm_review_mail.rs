use super::*;
use crate::swarm::types::HandoffMode;
use nit_core::substrate::{SignalKind, SignalTarget};
use serde_json::json;

const MID: &str = "mis-mail";
const WRITER: &str = "claude-sonnet-5-6";

fn reviewer(n: usize) -> String {
    let model = if n.is_multiple_of(2) {
        "gpt-6.3-astra"
    } else {
        "claude-opus-5-6"
    };
    format!("{model}#swarm-{MID}-clone-{n:03}")
}

fn reviewing(count: usize) -> (AppState, SwarmRuntime) {
    let mut state = make_state_for_retry();
    let mut run = test_run(MID, state.workspace_root.clone());
    run.root_prompt = "Fix the port game and test both replays.".into();
    run.integrator_agent_id = Some(WRITER.into());
    run.agent_ids = vec![run.planner_agent_id.clone(), WRITER.into()];
    let mut writer = make_writer_task("build", WRITER, Some("integrate"), true);
    writer.state = SwarmTaskState::Done;
    run.tasks.push(writer);
    for n in 0..count {
        let agent = reviewer(n);
        let role = if n % 2 == 0 { "review" } else { "test" };
        let mut task = make_task(&format!("r{n}"), &agent, Some(role), vec!["build"]);
        task.state = if n % 3 == 0 {
            SwarmTaskState::Running
        } else {
            SwarmTaskState::Dispatched
        };
        run.agent_ids.push(agent);
        run.tasks.push(task);
    }
    state.agents.agents = run
        .agent_ids
        .iter()
        .map(|id| {
            let kind = if id.starts_with("claude-") {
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

fn review(n: usize, findings: serde_json::Value, failed: bool) -> AgentBusEvent {
    let block = json!({
        "type": "swarm_artifacts", "version": 1, "task_id": format!("r{n}"),
        "artifacts": {"findings": findings}
    });
    let message = format!("{block}\n<SWARM_TASK_COMPLETE>");
    if failed {
        AgentBusEvent::TurnFailed {
            agent_id: reviewer(n),
            mission_id: Some(MID.into()),
            message,
            thread_id: None,
            token_count: None,
        }
    } else {
        AgentBusEvent::TurnCompleted {
            agent_id: reviewer(n),
            mission_id: Some(MID.into()),
            message,
            thread_id: None,
            token_count: None,
        }
    }
}

#[test]
fn mixed_review_wave_releases_one_writer_after_the_last_terminal_event() {
    const N: usize = 160;
    for (stride, offset) in [(1, 0), (159, 159), (37, 43)] {
        let (mut state, mut runtime) = reviewing(N);
        let mut dispatched = Vec::new();
        for pos in 0..N {
            // These strides are coprime to N. The three permutations
            // include both test and review as the first and last lane.
            let n = (pos * stride + offset) % N;
            let issue = format!("port-defect-{:02}", n % 8);
            let findings = json!([{"file":"engine.c","line":7,"issue":issue}]);
            dispatched.extend(runtime.handle_event(&mut state, &review(n, findings, false)));
            let run = &runtime.runs[MID];
            assert_eq!(run.tasks.len(), N + 2);
            if pos + 1 < N {
                assert!(dispatched.is_empty(), "released after {} reports", pos + 1);
                assert_eq!(run.tasks.last().unwrap().state, SwarmTaskState::Pending);
            }
        }
        let [repair] = dispatched.as_slice() else {
            panic!("expected exactly one repair, got {}", dispatched.len());
        };
        assert!(!repair.read_only);
        assert_eq!(repair.agent_id, WRITER);
        assert_eq!(repair.task_role.as_deref(), Some("integrate"));
        let run = &runtime.runs[MID];
        assert_eq!(run.verifier_retry_budget, 0);
        let task = run.tasks.last().unwrap();
        assert_eq!(task.state, SwarmTaskState::Dispatched);
        let handoffs = &run.handoffs[&task.id];
        assert_eq!(handoffs.len(), N);
        // Plan order owns each duplicate, even when the wave finishes in reverse.
        for (n, handoff) in handoffs.iter().enumerate() {
            assert_eq!(handoff.from_task, format!("r{n}"));
            if n < 8 {
                assert_eq!(handoff.mode, HandoffMode::Findings);
                assert!(handoff.bytes > 0);
            } else {
                assert_eq!(handoff.mode, HandoffMode::Duplicate);
                assert_eq!(handoff.bytes, 0);
            }
        }
        for k in 0..8 {
            assert_eq!(
                repair
                    .prompt
                    .matches(&format!("port-defect-{k:02}"))
                    .count(),
                1
            );
        }
        let target = SignalTarget::Agent {
            agent_id: WRITER.into(),
        };
        let mut requests = BTreeSet::new();
        for (signal, _) in state.substrate.signals_by_target(&target) {
            assert_eq!(signal.kind, SignalKind::HelpNeeded);
            let board = &signal.payload["board"];
            assert_eq!(board["mission"], MID);
            assert_eq!(board["post"]["kind"], "request");
            assert!(!board.to_string().contains("port-defect-"));
            assert!(requests.insert((
                signal.posted_by.clone(),
                board["key"].as_str().unwrap().to_owned()
            )));
        }
        assert_eq!(
            requests,
            (0..N).map(|n| (reviewer(n), format!("r{n}"))).collect()
        );
    }
}

#[test]
fn repair_waits_for_ready_and_just_unblocked_checks_on_this_revision() {
    let (mut state, mut runtime) = reviewing(5);
    let run = runtime.runs.get_mut(MID).unwrap();
    // r1 queued behind r0 on one lane. r2 becomes runnable when r0 finishes,
    // before the scheduler has changed its state from Pending to Ready.
    run.tasks[2].agent_id = reviewer(0);
    run.tasks[2].state = SwarmTaskState::Ready;
    run.tasks[3].deps.push("r0".into());
    run.tasks[3].state = SwarmTaskState::Pending;
    // Independent work and a future check of that work must not hold up the fix.
    run.tasks[4].role = Some("research".into());
    run.tasks[5].deps.push("r3".into());
    run.tasks[5].state = SwarmTaskState::Pending;

    let finding = |n| {
        review(
            n,
            json!([{"file":"engine.c","issue":format!("issue-{n}")}]),
            false,
        )
    };
    let checks = runtime.handle_event(&mut state, &finding(0));
    assert_eq!(checks.len(), 2);
    assert!(checks.iter().all(|d| d.read_only));
    assert_eq!(
        runtime.runs[MID].tasks.last().unwrap().state,
        SwarmTaskState::Pending
    );
    assert!(runtime.handle_event(&mut state, &finding(2)).is_empty());
    let mut queued = finding(1);
    if let AgentBusEvent::TurnCompleted { agent_id, .. } = &mut queued {
        *agent_id = reviewer(0);
    }
    let dispatches = runtime.handle_event(&mut state, &queued);
    assert_eq!(dispatches.len(), 1);
    let repair = &dispatches[0];
    assert_eq!(repair.agent_id, WRITER);
    for i in 0..3 {
        assert_eq!(repair.prompt.matches(&format!("issue-{i}")).count(), 1);
    }
    let run = &runtime.runs[MID];
    assert_eq!(run.verifier_retry_budget, 0);
    assert_eq!(run.handoffs[&run.tasks.last().unwrap().id].len(), 3);
}

#[test]
fn repair_keeps_large_findings_and_suggestions_by_default() {
    let (mut state, mut runtime) = reviewing(1);
    let issue = "港".repeat(12_000);
    let suggestion = "Use the previous timer value.".repeat(100);
    let event = review(
        0,
        json!([{"file":"engine.c","issue":issue,"suggestion":suggestion}]),
        false,
    );
    let dispatches = runtime.handle_event(&mut state, &event);
    assert_eq!(dispatches.len(), 1);
    let prompt = &dispatches[0].prompt;
    assert!(prompt.contains(&issue));
    assert!(prompt.contains(&suggestion));
    let run = &runtime.runs[MID];
    let receipt = &run.handoffs[&run.tasks.last().unwrap().id][0];
    assert_eq!(receipt.mode, HandoffMode::Findings);
    assert!(receipt.bytes >= issue.len() + suggestion.len());
}

#[test]
fn repair_limits_utf8_bytes_and_keeps_whole_records() {
    const N: usize = 48;
    const LIMIT: usize = 33 * 1024;
    let (mut state, mut runtime) = reviewing(N);
    runtime
        .runs
        .get_mut(MID)
        .unwrap()
        .prompt_budgets
        .insert("integrate".into(), LIMIT);
    let issues: Vec<_> = (0..N)
        .map(|n| format!("start-{n:02}{}-end-{n:02}", "港".repeat(320)))
        .collect();
    let mut dispatches = Vec::new();
    for (n, issue) in issues.iter().enumerate().rev() {
        let event = review(n, json!([{"file":"engine.c","issue":issue}]), false);
        dispatches.extend(runtime.handle_event(&mut state, &event));
    }
    assert_eq!(dispatches.len(), 1);
    let prompt = &dispatches[0].prompt;
    let run = &runtime.runs[MID];
    let mail = &run.handoffs[&run.tasks.last().unwrap().id];
    assert_eq!(mail.len(), N);
    let bytes = mail.iter().map(|h| h.bytes).sum::<usize>();
    assert!(prompt.len() <= LIMIT);
    assert!((31 * 1024..=LIMIT).contains(&bytes), "{bytes}");
    let mut included = 0;
    for (n, receipt) in mail.iter().enumerate() {
        assert_eq!(receipt.from_task, format!("r{n}"));
        if receipt.mode == HandoffMode::Findings {
            assert_eq!(prompt.matches(&issues[n]).count(), 1);
            included += 1;
        } else {
            assert_eq!(receipt.mode, HandoffMode::Omitted);
            assert_eq!(receipt.bytes, 0);
        }
    }
    assert!(included > 0 && included < N);
    assert_eq!(prompt.matches("start-").count(), included);
    assert_eq!(prompt.matches("-end-").count(), included);
}

#[test]
fn partial_duplicates_preserve_different_file_line_and_issue() {
    let (mut state, mut runtime) = reviewing(2);
    let first = review(
        0,
        json!([{"file":"engine.c","line":7,"issue":"double credit"}]),
        false,
    );
    assert!(runtime.handle_event(&mut state, &first).is_empty());
    let last = review(
        1,
        json!([
            {"file":"engine.c","line":7,"issue":"double credit","severity":"warning"},
            {"file":"engine.c","line":8,"issue":"double credit"},
            {"file":"cli.c","line":7,"issue":"double credit"},
            {"file":"engine.c","line":7,"issue":"stale status"}
        ]),
        false,
    );
    let dispatches = runtime.handle_event(&mut state, &last);
    assert_eq!(dispatches.len(), 1);
    assert_eq!(dispatches[0].prompt.matches("double credit").count(), 3);
    assert_eq!(dispatches[0].prompt.matches("stale status").count(), 1);
}

#[test]
fn failed_last_reviewer_unblocks_repair_without_forwarding_its_findings() {
    let (mut state, mut runtime) = reviewing(2);
    let first = review(
        0,
        json!([{"file":"engine.c","issue":"missing escort"}]),
        false,
    );
    assert!(runtime.handle_event(&mut state, &first).is_empty());
    let failed = review(
        1,
        json!([{"file":"cli.c","issue":"untrusted failure"}]),
        true,
    );
    let dispatches = runtime.handle_event(&mut state, &failed);
    assert_eq!(dispatches.len(), 1);
    let repair = &dispatches[0];
    assert_eq!(repair.agent_id, WRITER);
    assert!(repair.prompt.contains("missing escort"));
    assert!(!repair.prompt.contains("untrusted failure"));
    let run = &runtime.runs[MID];
    let mail = &run.handoffs[&run.tasks.last().unwrap().id];
    assert_eq!(mail.len(), 1);
    assert_eq!(mail[0].from_task, "r0");
}

#[test]
fn ineligible_findings_never_request_a_writer() {
    for (writable, budget, failed) in [(false, 1, false), (true, 0, false), (true, 1, true)] {
        let (mut state, mut runtime) = reviewing(1);
        let run = runtime.runs.get_mut(MID).unwrap();
        run.tasks[0].writes = writable;
        run.verifier_retry_budget = budget;
        let event = review(0, json!([{"file":"cli.c","issue":"bad status"}]), failed);
        let dispatches = runtime.handle_event(&mut state, &event);
        assert!(dispatches
            .iter()
            .all(|d| d.read_only && d.agent_id != WRITER));
        let run = &runtime.runs[MID];
        assert_eq!(run.tasks.len(), 2);
        assert_eq!(run.verifier_retry_budget, budget);
        assert!(run.handoffs.is_empty());
    }
}

fn writer_reply(agent: &str, message: &str) -> AgentBusEvent {
    AgentBusEvent::TurnCompleted {
        agent_id: agent.into(),
        mission_id: Some(MID.into()),
        message: message.into(),
        thread_id: None,
        token_count: None,
    }
}

#[test]
fn late_failure_cannot_replace_a_signed_finding_waiting_for_a_peer() {
    let (mut state, mut runtime) = reviewing(2);
    let signed = review(
        0,
        json!([{"file":"engine.c","issue":"signed finding"}]),
        false,
    );
    let late = review(
        0,
        json!([{"file":"engine.c","issue":"late failed finding"}]),
        true,
    );
    assert!(runtime.handle_event(&mut state, &signed).is_empty());
    assert!(runtime.handle_event(&mut state, &late).is_empty());
    let dispatches = runtime.handle_event(&mut state, &review(1, json!([]), false));
    assert_eq!(dispatches.len(), 1);
    let repair = &dispatches[0];
    assert_eq!(repair.agent_id, WRITER);
    assert!(!repair.prompt.contains("late failed finding"));
    assert_eq!(repair.prompt.matches("signed finding").count(), 1);
}

#[test]
fn unsigned_repair_continues_with_its_latest_draft_and_the_findings() {
    let (mut state, mut runtime) = reviewing(1);
    let signed = review(
        0,
        json!([{"file":"engine.c","issue":"escort unavailable"}]),
        false,
    );
    let dispatches = runtime.handle_event(&mut state, &signed);
    assert_eq!(dispatches.len(), 1);
    assert_eq!(dispatches[0].agent_id, WRITER);
    for (attempt, draft) in [
        (2, "Changed the escort label."),
        (3, "Added the replay check."),
    ] {
        let dispatches = runtime.handle_event(&mut state, &writer_reply(WRITER, draft));
        assert_eq!(dispatches.len(), 1);
        let continuation = &dispatches[0];
        assert_eq!(continuation.agent_id, WRITER);
        assert!(continuation
            .prompt
            .contains(&format!("CONTINUATION (attempt {attempt})")));
        assert!(continuation.prompt.contains(draft));
        assert!(continuation.prompt.contains("escort unavailable"));
        assert!(continuation.prompt.contains("<SWARM_TASK_COMPLETE>"));
        let run = &runtime.runs[MID];
        assert_eq!(run.tasks.len(), 3);
        assert_eq!(run.verifier_retry_budget, 0);
    }
}

#[test]
fn blocked_independent_parallel_writer_cancels_pending_repair() {
    let (mut state, mut runtime) = reviewing(2);
    let peer = "gpt-6.3-astra";
    let run = runtime.runs.get_mut(MID).unwrap();
    run.template = SwarmTemplate::Parallel;
    run.agent_ids.push(peer.into());
    state
        .agents
        .agents
        .push(make_lane_for_intended_size(peer, AgentLaneKind::Codex));
    let mut independent = make_writer_task("docs", peer, Some("integrate"), true);
    independent.state = SwarmTaskState::Running;
    run.tasks.push(independent);

    let signed = review(
        0,
        json!([{"file":"engine.c","issue":"missing escort"}]),
        false,
    );
    assert!(runtime.handle_event(&mut state, &signed).is_empty());
    let repair = &runtime.runs[MID].tasks[4];
    assert_eq!(repair.agent_id, WRITER);
    assert_eq!(repair.state, SwarmTaskState::Pending);
    let blocked = writer_reply(peer, "Write denied.\n<SWARM_WRITE_BLOCKED>");
    assert!(runtime.handle_event(&mut state, &blocked).is_empty());
    let last = review(1, json!([]), false);
    assert!(runtime.handle_event(&mut state, &last).is_empty());
    let run = &runtime.completed_runs[MID];
    assert_eq!(run.report_status.as_deref(), Some("FAILED"));
    assert_eq!(run.tasks[3].state, SwarmTaskState::Failed);
    assert_eq!(run.tasks[4].state, SwarmTaskState::Skipped);
    assert!(!run.handoffs.contains_key(&run.tasks[4].id));
}

#[test]
fn failed_repair_after_parallel_writer_block_finishes_without_retrying() {
    let (mut state, mut runtime) = reviewing(1);
    let peer = "gpt-6.3-astra";
    let run = runtime.runs.get_mut(MID).unwrap();
    run.template = SwarmTemplate::Parallel;
    run.agent_ids.push(peer.into());
    state
        .agents
        .agents
        .push(make_lane_for_intended_size(peer, AgentLaneKind::Codex));
    let mut independent = make_writer_task("docs", peer, Some("integrate"), true);
    // The same report releases both writers, so the repair is already
    // in flight when the independent writer reports a blocked handoff.
    independent.deps.push("r0".into());
    run.tasks.push(independent);
    let signed = review(
        0,
        json!([{"file":"engine.c","issue":"missing escort"}]),
        false,
    );
    let dispatches = runtime.handle_event(&mut state, &signed);
    assert_eq!(dispatches.len(), 2);
    assert!(dispatches.iter().any(|d| d.agent_id == peer));
    assert!(dispatches.iter().any(|d| d.agent_id == WRITER));

    let blocked = writer_reply(peer, "Write denied.\n<SWARM_WRITE_BLOCKED>");
    assert!(runtime.handle_event(&mut state, &blocked).is_empty());
    assert_eq!(runtime.runs[MID].tasks[2].state, SwarmTaskState::Failed);
    let failure = AgentBusEvent::TurnFailed {
        agent_id: WRITER.into(),
        mission_id: Some(MID.into()),
        message: "transient provider error".into(),
        thread_id: None,
        token_count: None,
    };
    assert!(runtime.handle_event(&mut state, &failure).is_empty());
    assert!(!runtime.runs.contains_key(MID), "stuck with no live tasks");
    let run = &runtime.completed_runs[MID];
    assert_eq!(run.report_status.as_deref(), Some("FAILED"));
    assert!(run.tasks[3].state.is_terminal());
}

#[test]
fn later_writer_failure_cancels_reserved_repair_outside_its_dependencies() {
    let (mut state, mut runtime) = reviewing(2);
    let peer = "gpt-6.3-astra";
    let run = runtime.runs.get_mut(MID).unwrap();
    run.template = SwarmTemplate::Parallel;
    run.agent_ids.push(peer.into());
    state
        .agents
        .agents
        .push(make_lane_for_intended_size(peer, AgentLaneKind::Codex));
    // r0 reserves a repair waiting on r1. It also releases a writer
    // that was still pending when the repair's inputs were collected.
    let mut docs = make_writer_task("docs", peer, Some("integrate"), true);
    docs.deps.push("r0".into());
    run.tasks.push(docs);
    let signed = review(
        0,
        json!([{"file":"engine.c","issue":"missing escort"}]),
        false,
    );
    let wave = runtime.handle_event(&mut state, &signed);
    assert_eq!(wave.len(), 1);
    assert_eq!(wave[0].agent_id, peer);
    let repair = &runtime.runs[MID].tasks[4];
    assert_eq!(repair.state, SwarmTaskState::Pending);
    assert!(!repair.deps.iter().any(|dep| dep == "docs"));

    let failure = AgentBusEvent::TurnFailed {
        agent_id: peer.into(),
        mission_id: Some(MID.into()),
        message: "provider offline".into(),
        thread_id: None,
        token_count: None,
    };
    let retry = runtime.handle_event(&mut state, &failure);
    assert_eq!(retry.len(), 1);
    assert_eq!(retry[0].agent_id, peer);
    assert_eq!(runtime.runs[MID].tasks[4].state, SwarmTaskState::Pending);
    assert!(runtime.handle_event(&mut state, &failure).is_empty());
    let run = &runtime.runs[MID];
    assert_eq!(run.tasks[3].state, SwarmTaskState::Failed);
    assert_eq!(run.tasks[4].state, SwarmTaskState::Skipped);
    assert!(!run.handoffs.contains_key(&run.tasks[4].id));
    let wave = runtime.handle_event(&mut state, &review(1, json!([]), false));
    assert_eq!(wave.len(), 1);
    assert!(wave[0].read_only);
    assert_eq!(wave[0].agent_id, runtime.runs[MID].planner_agent_id);
}
