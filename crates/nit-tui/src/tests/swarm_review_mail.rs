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
fn repair_limits_utf8_bytes_and_keeps_whole_records() {
    const N: usize = 48;
    let (mut state, mut runtime) = reviewing(N);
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
    assert!((31 * 1024..=32 * 1024).contains(&bytes), "{bytes}");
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
