use super::*;
use crate::swarm::types::HandoffMode;
use nit_core::substrate::{SignalKind, SignalTarget};
use serde_json::json;

const MID: &str = "mis-mail";
const WRITER: &str = "claude-sonnet-5-6";
const PEER: &str = "gpt-6.3-astra";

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
fn repair_reserves_every_issue_before_spending_context_on_suggestions() {
    let (mut state, mut runtime) = reviewing(2);
    state
        .agents
        .claude_effective_context_window_tokens
        .insert(WRITER.into(), 4096);
    let suggestion = "optional".repeat(350);
    let first = review(
        0,
        json!([{"file":"engine.c","issue":"timer drift","suggestion":suggestion}]),
        false,
    );
    let later = "港".repeat(500);
    let second = review(1, json!([{"file":"menu.c","issue":later,"line":24}]), false);
    assert!(runtime.handle_event(&mut state, &first).is_empty());
    let work = runtime.handle_event(&mut state, &second);
    assert_eq!(work.len(), 1);
    let prompt = &work[0].prompt;
    assert!(prompt.len() <= super::super::input::room(Some(&state), WRITER));
    assert!(prompt.contains("timer drift") && prompt.contains(&later));
    assert!(!prompt.contains(&suggestion));
    let run = &runtime.runs[MID];
    let receipts = &run.handoffs[&run.tasks.last().unwrap().id];
    assert_eq!(receipts[0].mode, HandoffMode::Truncated);
    assert_eq!(receipts[1].mode, HandoffMode::Findings);
}

#[test]
fn oversized_review_never_starts_a_blind_repair_or_certifies_a_subset() {
    for repair in [true, false] {
        let (mut state, mut runtime) = reviewing(1);
        if repair {
            state
                .agents
                .claude_effective_context_window_tokens
                .insert(WRITER.into(), 4096);
        } else {
            state
                .agents
                .codex_effective_context_window_tokens
                .insert(reviewer(0), 4096);
        }
        let report = review(
            0,
            json!([{"file":"engine.c","issue":"港".repeat(2000)}]),
            false,
        );
        let work = runtime.handle_event(&mut state, &report);
        let warning = if repair {
            assert!(work.is_empty());
            "No repairs started"
        } else {
            assert_eq!(work.len(), 1);
            let reply = writer_reply(WRITER, "Updated timer.\n<SWARM_TASK_COMPLETE>");
            assert!(runtime.handle_event(&mut state, &reply).is_empty());
            "Repairs remain unverified"
        };
        let run = &runtime.completed_runs[MID];
        assert_eq!(run.report_status.as_deref(), Some("FAILED"));
        assert!(run.report_output.as_deref().unwrap().contains(warning));
    }
}

#[test]
fn recheck_uses_an_independent_peer_when_the_reporter_cannot_fit_the_findings() {
    let (mut state, mut runtime) = reviewing(2);
    state
        .agents
        .codex_effective_context_window_tokens
        .insert(reviewer(0), 4096);
    let issue = "港".repeat(2000);
    let report = review(0, json!([{"file":"engine.c","issue":issue}]), false);
    assert!(runtime.handle_event(&mut state, &report).is_empty());
    let repair = runtime.handle_event(&mut state, &review(1, json!([]), false));
    assert_eq!(repair.len(), 1);
    let reply = writer_reply(WRITER, "Updated timer.\n<SWARM_TASK_COMPLETE>");
    let check = runtime.handle_event(&mut state, &reply);
    assert_eq!(check.len(), 1);
    assert!(check[0].read_only);
    assert_eq!(check[0].agent_id, reviewer(1));
    assert!(check[0].prompt.contains(&issue));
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

fn record_write(state: &mut AppState, runtime: &mut SwarmRuntime, agent: &str, file: &str) {
    let event = AgentBusEvent::FileWrite {
        agent_id: agent.into(),
        mission_id: Some(MID.into()),
        path: file.into(),
    };
    assert!(runtime.handle_event(state, &event).is_empty());
}

fn parallel_review(writers: [&str; 2]) -> (AppState, SwarmRuntime) {
    let (mut state, mut runtime) = reviewing(2);
    let run = runtime.runs.get_mut(MID).unwrap();
    run.template = SwarmTemplate::Parallel;
    run.agent_ids.push(PEER.into());
    state
        .agents
        .agents
        .push(make_lane_for_intended_size(PEER, AgentLaneKind::Codex));
    run.tasks[0].state = SwarmTaskState::Running;
    for task in &mut run.tasks[1..] {
        task.deps.push("menu".into());
        task.state = SwarmTaskState::Pending;
    }
    let mut menu = make_writer_task("menu", PEER, Some("integrate"), true);
    menu.state = SwarmTaskState::Running;
    run.tasks.push(menu);
    for writer in writers {
        let file = if writer == WRITER {
            "engine.c"
        } else {
            "menu.c"
        };
        record_write(&mut state, &mut runtime, writer, file);
        record_write(&mut state, &mut runtime, writer, "shared.c");
    }
    for (n, writer) in writers.into_iter().enumerate() {
        let event = writer_reply(writer, "Implemented.\n<SWARM_TASK_COMPLETE>");
        let reviews = runtime.handle_event(&mut state, &event);
        assert_eq!(reviews.len(), 2 * n);
        assert!(reviews.iter().all(|d| d.read_only));
    }
    (state, runtime)
}

#[test]
fn parallel_reviews_send_each_finding_only_to_its_writer_and_recheck_once() {
    for writers in [[WRITER, PEER], [PEER, WRITER]] {
        for reviewers in [[0, 1], [1, 0]] {
            let (mut state, mut runtime) = parallel_review(writers);
            let reports = [
                json!([
                    {"file":"menu.c","line":22,"issue":"missing menu label"},
                    {"file":"engine.c","line":7,"issue":"wrong frame count"},
                ]),
                json!([
                    {"file":"menu.c","line":22,"issue":"missing menu label"},
                    {"file":"shared.c","line":12,"issue":"broken shared timer"},
                    {"file":"unknown.c","line":4,"issue":"unknown input"},
                ]),
            ];
            let [first, last] = reviewers.map(|n| review(n, reports[n].clone(), false));
            assert!(runtime.handle_event(&mut state, &first).is_empty());
            let repairs = runtime.handle_event(&mut state, &last);
            assert_eq!(
                repairs.len(),
                2,
                "writers={writers:?} reviewers={reviewers:?}"
            );
            let issues = [
                (PEER, "missing menu label"),
                (WRITER, "wrong frame count"),
                (WRITER, "broken shared timer"),
                (WRITER, "unknown input"),
            ];
            for writer in writers {
                let repair = repairs.iter().find(|d| d.agent_id == writer).unwrap();
                assert!(!repair.read_only);
                let target = SignalTarget::Agent {
                    agent_id: writer.into(),
                };
                assert_eq!(
                    state
                        .substrate
                        .signals_by_target(&target)
                        .filter(|(s, _)| s.kind == SignalKind::HelpNeeded)
                        .count(),
                    2
                );
                for (owner, issue) in issues {
                    assert_eq!(
                        repair.prompt.matches(issue).count(),
                        usize::from(owner == writer)
                    );
                }
            }
            let [first, last] = writers.map(|writer| {
                let changed = if writer == PEER {
                    "Updated menu labels."
                } else {
                    "Fixed timer and frames."
                };
                writer_reply(writer, &format!("{changed}\n<SWARM_TASK_COMPLETE>"))
            });
            assert!(runtime.handle_event(&mut state, &first).is_empty());
            let wave = runtime.handle_event(&mut state, &last);
            assert_eq!(wave.len(), 1);
            let check = &wave[0];
            assert!(check.read_only);
            assert_eq!(check.agent_id, reviewer(0));
            for (_, issue) in issues {
                assert!(check.prompt.contains(issue), "missing {issue}");
            }
            assert!(check.prompt.contains("Updated menu labels."));
            assert!(check.prompt.contains("Fixed timer and frames."));
        }
    }
}

#[test]
fn duplicate_menu_findings_reserve_only_the_peer_and_one_recheck() {
    let (mut state, mut runtime) = parallel_review([WRITER, PEER]);
    let finding = json!([{"file":"./menu.c","line":22,"issue":"missing menu label"}]);
    let first = review(1, finding.clone(), false);
    assert!(runtime.handle_event(&mut state, &first).is_empty());
    let wave = runtime.handle_event(&mut state, &review(0, finding, false));
    assert_eq!(wave.len(), 1);
    assert_eq!(wave[0].agent_id, PEER);
    assert!(!wave[0].read_only);
    assert_eq!(wave[0].prompt.matches("missing menu label").count(), 1);
    let repair = writer_reply(PEER, "Restored label.\n<SWARM_TASK_COMPLETE>");
    let wave = runtime.handle_event(&mut state, &repair);
    assert_eq!(wave.len(), 1);
    assert_eq!(wave[0].agent_id, reviewer(0));
    assert!(wave[0].read_only);
    assert_eq!(wave[0].prompt.matches("missing menu label").count(), 1);
}

fn recheck_result(artifacts: serde_json::Value) -> SwarmTaskState {
    let (mut state, mut runtime) = reviewing(1);
    let report = review(
        0,
        json!([{"file":"engine.c","line":7,"issue":"broken timer"}]),
        false,
    );
    let repairs = runtime.handle_event(&mut state, &report);
    assert_eq!(repairs.len(), 1);
    assert_eq!(repairs[0].agent_id, WRITER);
    let repair = writer_reply(WRITER, "Fixed the timer.\n<SWARM_TASK_COMPLETE>");
    let wave = runtime.handle_event(&mut state, &repair);
    assert_eq!(wave.len(), 1);
    assert!(wave[0].read_only);
    assert_eq!(wave[0].agent_id, reviewer(0));
    let task_id = runtime.runs[MID].tasks.last().unwrap().id.clone();
    let block = json!({
        "type": "swarm_artifacts", "version": 1, "task_id": task_id,
        "artifacts": artifacts
    });
    let result = writer_reply(&reviewer(0), &format!("{block}\n<SWARM_TASK_COMPLETE>"));
    let dispatches = runtime.handle_event(&mut state, &result);
    assert!(dispatches
        .iter()
        .all(|d| d.read_only && d.agent_id == "planner"));
    let run = runtime
        .runs
        .get(MID)
        .or_else(|| runtime.completed_runs.get(MID))
        .unwrap();
    assert_eq!(run.tasks.len(), 4, "only one repair and one recheck");
    assert_eq!(run.verifier_retry_budget, 0);
    run.tasks.iter().find(|t| t.id == task_id).unwrap().state
}

#[test]
fn outstanding_finding_fails_the_recheck_without_restarting_a_writer() {
    let unresolved = json!({
        "findings":[{"file":"engine.c","line":7,"issue":"broken timer"}],
        "notes":["Replayed frame 7. The timer still diverges from the recording."]
    });
    assert_eq!(recheck_result(unresolved), SwarmTaskState::Failed);
}

#[test]
fn recheck_requires_both_evidence_and_an_explicit_clean_findings_list() {
    for partial in [
        json!({"findings":[]}),
        json!({"notes":["Frame 7 matches."]}),
    ] {
        assert_eq!(recheck_result(partial), SwarmTaskState::Failed);
    }
}

#[test]
fn signed_clean_recheck_with_evidence_accepts_the_repair() {
    let clean = json!({
        "findings":[],
        "notes":["Replayed frame 7. The timer matches the recording."]
    });
    assert_eq!(recheck_result(clean), SwarmTaskState::Done);
}

#[test]
fn one_report_routes_to_many_writers_then_joins_one_recheck() {
    const N: usize = 160;
    let (mut state, mut runtime) = reviewing(1);
    let run = runtime.runs.get_mut(MID).unwrap();
    run.template = SwarmTemplate::Parallel;
    run.tasks[0].state = SwarmTaskState::Running;
    run.tasks[1].state = SwarmTaskState::Pending;
    let mut writers = vec![WRITER.to_owned()];
    for n in 1..N {
        let agent = format!("{PEER}#swarm-{MID}-clone-{:03}", n + 1);
        let mut task = make_writer_task(&format!("part{n}"), &agent, Some("integrate"), true);
        task.state = SwarmTaskState::Running;
        run.tasks[1].deps.push(task.id.clone());
        run.tasks.push(task);
        state
            .agents
            .agents
            .push(make_lane_for_intended_size(&agent, AgentLaneKind::Codex));
        run.agent_ids.push(agent.clone());
        writers.push(agent);
    }
    let mut findings = Vec::new();
    for (n, writer) in writers.iter().enumerate() {
        let file = format!("part{n}.c");
        record_write(&mut state, &mut runtime, writer, &file);
        findings.push(json!({"file":file,"issue":format!("port-defect-{n:03}")}));
        let event = writer_reply(writer, "Built.\n<SWARM_TASK_COMPLETE>");
        let wave = runtime.handle_event(&mut state, &event);
        assert_eq!(wave.len(), usize::from(n + 1 == N));
    }
    let report = review(0, json!(findings), false);
    let repairs = runtime.handle_event(&mut state, &report);
    assert_eq!(repairs.len(), N);
    let by_owner: std::collections::HashMap<_, _> =
        repairs.iter().map(|d| (&d.agent_id, d)).collect();
    for (n, writer) in writers.iter().enumerate().rev() {
        let repair = by_owner[writer];
        assert!(!repair.read_only);
        assert_eq!(repair.prompt.matches("port-defect-").count(), 1);
        assert!(repair.prompt.contains(&format!("port-defect-{n:03}")));
        let event = writer_reply(writer, "Fixed.\n<SWARM_TASK_COMPLETE>");
        let wave = runtime.handle_event(&mut state, &event);
        if n == 0 {
            assert_eq!(wave.len(), 1);
            assert!(wave[0].read_only);
            assert_eq!(wave[0].agent_id, reviewer(0));
            assert_eq!(wave[0].prompt.matches("port-defect-").count(), N);
        } else {
            assert!(wave.is_empty());
        }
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

#[test]
fn stopped_peer_does_not_reopen_for_a_file_it_previously_wrote() {
    let (mut state, mut runtime) = parallel_review([WRITER, PEER]);
    let mut independent = make_task("inspect", PEER, Some("analyze"), vec!["menu"]);
    independent.state = SwarmTaskState::Running;
    runtime.runs.get_mut(MID).unwrap().tasks.push(independent);
    let stopped = AgentBusEvent::TurnFailed {
        agent_id: PEER.into(),
        mission_id: Some(MID.into()),
        message: nit_core::OPERATOR_CANCEL_TURN_MESSAGE.into(),
        thread_id: None,
        token_count: None,
    };
    assert!(runtime.handle_event(&mut state, &stopped).is_empty());
    assert_eq!(
        runtime.runs[MID].tasks.last().unwrap().state,
        SwarmTaskState::Failed
    );
    let report = review(
        0,
        json!([{"file":"menu.c", "issue":"hidden menu label"}]),
        false,
    );
    assert!(runtime.handle_event(&mut state, &report).is_empty());
    let repairs = runtime.handle_event(&mut state, &review(1, json!([]), false));
    assert_eq!(repairs.len(), 1);
    assert_eq!(repairs[0].agent_id, WRITER);
    assert!(!repairs[0].read_only);
    assert!(repairs[0].prompt.contains("hidden menu label"));
}

#[test]
fn later_review_reaches_the_final_recheck_without_another_repair() {
    let (mut state, mut runtime) = reviewing(2);
    let run = runtime.runs.get_mut(MID).unwrap();
    run.template = SwarmTemplate::Parallel;
    run.agent_ids.push(PEER.into());
    state
        .agents
        .agents
        .push(make_lane_for_intended_size(PEER, AgentLaneKind::Codex));
    let mut docs = make_writer_task("docs", PEER, Some("integrate"), true);
    docs.deps.push("r0".into());
    run.tasks.push(docs);
    run.tasks[2].state = SwarmTaskState::Pending;
    run.tasks[2].deps.push("docs".into());

    let first = review(
        0,
        json!([{"file":"engine.c","issue":"broken timer"}]),
        false,
    );
    let writers = runtime.handle_event(&mut state, &first);
    assert_eq!(writers.len(), 2);
    assert!(writers.iter().all(|d| !d.read_only));
    let repair = writer_reply(WRITER, "Fixed the timer.\n<SWARM_TASK_COMPLETE>");
    assert!(runtime.handle_event(&mut state, &repair).is_empty());
    let docs = writer_reply(PEER, "Updated manual.\n<SWARM_TASK_COMPLETE>");
    let reviewers = runtime.handle_event(&mut state, &docs);
    assert_eq!(reviewers.len(), 1);
    assert!(reviewers[0].read_only);
    assert_eq!(reviewers[0].agent_id, reviewer(1));
    let late = review(
        1,
        json!([{"file":"manual.md","issue":"wrong game speed"}]),
        false,
    );
    let checks = runtime.handle_event(&mut state, &late);
    assert_eq!(checks.len(), 1);
    assert!(checks[0].read_only);
    assert!(checks[0].prompt.contains("broken timer"));
    assert!(checks[0].prompt.contains("wrong game speed"));
    assert_eq!(runtime.runs[MID].verifier_retry_budget, 0);
}

#[test]
fn repair_without_an_independent_reviewer_fails_before_synthesis() {
    let (mut state, mut runtime) = reviewing(1);
    let run = runtime.runs.get_mut(MID).unwrap();
    run.tasks[1].agent_id = WRITER.into();
    run.agent_ids.retain(|id| id != &reviewer(0));
    let mut self_review = review(
        0,
        json!([{"file":"engine.c","issue":"broken timer"}]),
        false,
    );
    let AgentBusEvent::TurnCompleted { agent_id, .. } = &mut self_review else {
        unreachable!()
    };
    *agent_id = WRITER.into();
    let repairs = runtime.handle_event(&mut state, &self_review);
    assert_eq!(repairs.len(), 1);
    assert_eq!(repairs[0].agent_id, WRITER);
    assert!(!repairs[0].read_only);
    let repair = writer_reply(WRITER, "Fixed the timer.\n<SWARM_TASK_COMPLETE>");
    assert!(runtime.handle_event(&mut state, &repair).is_empty());
    assert_eq!(
        runtime.completed_runs[MID].report_status.as_deref(),
        Some("FAILED")
    );
}

#[test]
fn clean_recheck_cannot_hide_a_malformed_finding_in_a_second_report() {
    let (mut state, mut runtime) = reviewing(1);
    let report = review(
        0,
        json!([{"file":"engine.c","issue":"broken timer"}]),
        false,
    );
    let repairs = runtime.handle_event(&mut state, &report);
    assert_eq!(repairs.len(), 1);
    let repair = writer_reply(WRITER, "Fixed the timer.\n<SWARM_TASK_COMPLETE>");
    let wave = runtime.handle_event(&mut state, &repair);
    assert_eq!(wave.len(), 1);
    assert!(wave[0].read_only);
    let id = &runtime.runs[MID].tasks.last().unwrap().id;
    let clean = json!({
        "type":"swarm_artifacts","version":1,"task_id":id,
        "artifacts":{"findings":[],"notes":["Frame 7 matches."]}
    });
    let malformed = json!({
        "type":"swarm_artifacts","version":1,"task_id":id,
        "artifacts":{"findings":["Timer still wrong at frame 8."]}
    });
    let signoff = writer_reply(
        &wave[0].agent_id,
        &format!("{clean}\n{malformed}\n<SWARM_TASK_COMPLETE>"),
    );
    assert!(runtime.handle_event(&mut state, &signoff).is_empty());
    let run = &runtime.completed_runs[MID];
    assert_eq!(run.tasks.last().unwrap().state, SwarmTaskState::Failed);
    assert_eq!(run.report_status.as_deref(), Some("FAILED"));
}

#[test]
fn pending_operator_receipt_keeps_the_repair_on_its_original_lane() {
    let (mut state, mut runtime) = parallel_review([WRITER, PEER]);
    let report = review(0, json!([{"file":"menu.c","issue":"hidden label"}]), false);
    assert!(runtime.handle_event(&mut state, &report).is_empty());
    let run = runtime.runs.get_mut(MID).unwrap();
    let repair = run.tasks.last().unwrap();
    assert_eq!(repair.state, SwarmTaskState::Pending);
    run.schedule.pin(&repair.id);
    let repairs = runtime.handle_event(&mut state, &review(1, json!([]), false));
    assert_eq!(repairs.len(), 1);
    assert_eq!(repairs[0].agent_id, WRITER);
    assert!(repairs[0].prompt.contains("hidden label"));
}

#[test]
fn repeated_reports_cost_one_writer_turn_and_one_recheck() {
    const N: usize = 160;
    let (mut state, mut runtime) = reviewing(N);
    let mut repairs = Vec::new();
    for n in (0..N).rev() {
        let path = if n % 2 == 0 { "./engine.c" } else { "engine.c" };
        let issue = json!([{"file":path, "line":7, "issue":"timer goes negative"}]);
        repairs.extend(runtime.handle_event(&mut state, &review(n, issue, false)));
    }
    assert_eq!(repairs.len(), 1);
    assert_eq!(repairs[0].agent_id, WRITER);
    assert_eq!(repairs[0].prompt.matches("timer goes negative").count(), 1);
    let fixed = writer_reply(WRITER, "Clamped at zero.\n<SWARM_TASK_COMPLETE>");
    let checks = runtime.handle_event(&mut state, &fixed);
    assert_eq!(checks.len(), 1);
    assert!(checks[0].read_only);
    assert_eq!(checks[0].agent_id, reviewer(0));
    assert_eq!(checks[0].prompt.matches("timer goes negative").count(), 1);
}

fn signed_check(id: &str) -> String {
    let msg = json!({"type":"swarm_artifacts","version":1,"task_id":id,
        "artifacts":{"findings":[],"notes":["Frame 7 now matches the replay."]}});
    format!("{msg}\n<SWARM_TASK_COMPLETE>")
}

fn checking_timer() -> (AppState, SwarmRuntime) {
    let (mut state, mut rt) = reviewing(1);
    let findings = json!([{"file":"engine.c","line":7,"issue":"broken timer"}]);
    let repairs = rt.handle_event(&mut state, &review(0, findings, false));
    assert_eq!(repairs.len(), 1);
    let wave = rt.handle_event(
        &mut state,
        &writer_reply(WRITER, "Fixed.\n<SWARM_TASK_COMPLETE>"),
    );
    assert_eq!(wave.len(), 1);
    assert_eq!(wave[0].agent_id, reviewer(0));
    (state, rt)
}

#[test]
fn new_request_in_same_mission_can_repair_a_different_bug() {
    let (mut state, mut rt) = checking_timer();
    let clean = signed_check("review-repairs");
    let synth = rt.handle_event(&mut state, &writer_reply(&reviewer(0), &clean));
    assert_eq!(synth.len(), 1);
    rt.handle_event(
        &mut state,
        &writer_reply(&synth[0].agent_id, "Timer fixed."),
    );
    assert!(rt.reactivate_for_followup(&mut state, MID, Some("Fix the menu.")));
    // Simulate a new accepted plan that reuses the previous task IDs.
    let (_, mut next) = reviewing(1);
    let run = rt.runs.get_mut(MID).unwrap();
    run.tasks = next.runs.remove(MID).unwrap().tasks;
    run.stage = SwarmStage::Executing;
    let bug = json!([{"file":"menu.c","line":3,"issue":"missing label"}]);
    let work = rt.handle_event(&mut state, &review(0, bug, false));
    assert_eq!(work.len(), 1);
    assert_eq!(work[0].agent_id, WRITER);
    assert!(!work[0].read_only);
    assert!(work[0].prompt.contains("missing label"));
    assert!(!work[0].prompt.contains("broken timer"));
}

#[test]
fn gate_retry_after_recheck_must_check_the_new_revision() {
    let (mut state, mut rt) = checking_timer();
    let clean = signed_check("review-repairs");
    let synth = rt.handle_event(&mut state, &writer_reply(&reviewer(0), &clean));
    assert_eq!(synth.len(), 1);
    let run = rt.runs.get_mut(MID).unwrap();
    super::super::gate_retry::enqueue_retry_task(
        run,
        WRITER.into(),
        "proof-retry-1".into(),
        "Fix the timer overflow.".into(),
        1,
        1,
    );
    let wave = rt.handle_event(
        &mut state,
        &writer_reply(WRITER, "Fixed overflow.\n<SWARM_TASK_COMPLETE>"),
    );
    assert_eq!(wave.len(), 1);
    assert!(wave[0].read_only);
    assert_eq!(wave[0].agent_id, reviewer(0));
    assert!(wave[0].prompt.contains("broken timer"));
    assert!(wave[0].prompt.contains("Fixed overflow."));
    let check = rt.runs[MID].tasks.last().unwrap().id.clone();
    assert_ne!(check, "review-repairs");
    let next = rt.handle_event(
        &mut state,
        &writer_reply(&reviewer(0), &signed_check(&check)),
    );
    assert_eq!(next.len(), 1);
    assert_eq!(next[0].agent_id, "planner");
}

#[test]
fn failed_final_reviewer_cannot_produce_a_success_summary() {
    let (mut state, mut rt) = checking_timer();
    let failure = AgentBusEvent::TurnFailed {
        agent_id: reviewer(0),
        mission_id: Some(MID.into()),
        message: "review process exited".into(),
        thread_id: None,
        token_count: None,
    };
    let work = rt.handle_event(&mut state, &failure);
    assert!(
        work.is_empty(),
        "an unconfirmed repair must stop before synthesis"
    );
    assert_eq!(
        rt.completed_runs[MID].report_status.as_deref(),
        Some("FAILED")
    );
    assert!(rt.completed_runs[MID]
        .report_output
        .as_deref()
        .unwrap()
        .contains("recheck"));
}

#[test]
fn recheck_cannot_use_a_template_or_command_name_as_evidence() {
    for artifacts in [
        json!({"findings": [], "notes": []}),
        json!({"findings": [], "commands": ["cargo test"]}),
    ] {
        let (mut state, mut rt) = checking_timer();
        let block = json!({
            "type": "swarm_artifacts", "version": 1, "task_id": "review-repairs",
            "summary": "<result>", "artifacts": artifacts
        });
        let reply = writer_reply(&reviewer(0), &format!("{block}\n<SWARM_TASK_COMPLETE>"));
        assert!(rt.handle_event(&mut state, &reply).is_empty());
        assert_eq!(
            rt.completed_runs[MID].report_status.as_deref(),
            Some("FAILED")
        );
    }
}

#[test]
fn recheck_evidence_must_belong_to_the_signed_task() {
    for (key, invalid) in [
        ("version", json!("1")),
        ("version", json!(2)),
        ("task_id", json!(42)),
        ("task_id", json!("")),
        ("task_id", json!("r0")),
        ("type", json!("example")),
    ] {
        let (mut state, mut rt) = checking_timer();
        let mut block = json!({
            "type":"swarm_artifacts", "version":1, "task_id":"review-repairs",
            "artifacts":{"findings":[], "notes":["Timer replay now matches."]}
        });
        block[key] = invalid;
        let text = format!("```json\n{block}\n```\n<SWARM_TASK_COMPLETE>");
        let reply = writer_reply(&reviewer(0), &text);
        assert!(rt.handle_event(&mut state, &reply).is_empty(), "{block}");
        assert_eq!(
            rt.completed_runs[MID].report_status.as_deref(),
            Some("FAILED")
        );
    }
}

#[test]
fn findings_on_paths_differing_only_in_case_reach_repair_and_recheck() {
    let (mut state, mut rt) = reviewing(1);
    let reports = json!([
        {"file":"src/A.rs","line":7,"issue":"wrong frame"},
        {"file":"src/a.rs","line":7,"issue":"wrong frame"},
        {"file":"src/A.rs","line":7,"issue":"wrong frame"}
    ]);
    let repairs = rt.handle_event(&mut state, &review(0, reports, false));
    let fixed = writer_reply(WRITER, "Fixed both.\n<SWARM_TASK_COMPLETE>");
    let checks = rt.handle_event(&mut state, &fixed);
    for wave in [repairs, checks] {
        assert_eq!(wave.len(), 1);
        for path in ["src/A.rs", "src/a.rs"] {
            assert_eq!(wave[0].prompt.matches(path).count(), 1, "{path}");
        }
    }
}

#[test]
fn malformed_review_metadata_cannot_start_a_writer() {
    for (key, invalid) in [
        ("version", json!("1")),
        ("version", json!(false)),
        ("task_id", json!(0)),
        ("task_id", json!("")),
        ("type", json!("example")),
    ] {
        let (mut state, mut rt) = reviewing(1);
        let mut block = json!({
            "type":"swarm_artifacts","task_id":"r0","version":1,
            "artifacts":{"findings":[{"file":"engine.c","issue":"broken timer"}]}
        });
        block[key] = invalid;
        let text = format!("```json\n{block}\n```\n<SWARM_TASK_COMPLETE>");
        let reply = writer_reply(&reviewer(0), &text);
        let wave = rt.handle_event(&mut state, &reply);
        assert!(wave.iter().all(|d| d.read_only), "{block}");
        assert_eq!(rt.runs[MID].tasks.len(), 2);
    }
}

fn rechecking_local_file() -> (tempfile::TempDir, AppState, SwarmRuntime) {
    rechecking_path("./engine.c")
}

fn rechecking_path(reported: &str) -> (tempfile::TempDir, AppState, SwarmRuntime) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::create_dir(root.join("src")).unwrap();
    let file = root.join("engine.c");
    std::fs::write(&file, "int frame = 8;").unwrap();
    let (mut state, mut rt) = reviewing(1);
    state.workspace_root = root.clone();
    rt.runs.get_mut(MID).unwrap().spawn_cwd = root;
    let issue = json!([{"file":reported,"line":1,"issue":"broken timer"}]);
    let work = rt.handle_event(&mut state, &review(0, issue, false));
    assert_eq!(work[0].agent_id, WRITER);
    std::fs::write(file, "int frame = 7;").unwrap();
    let fixed = writer_reply(WRITER, "Fixed.\n<SWARM_TASK_COMPLETE>");
    let checks = rt.handle_event(&mut state, &fixed);
    assert_eq!(checks[0].agent_id, reviewer(0));
    (dir, state, rt)
}

#[test]
fn recheck_is_scoped_to_the_files_named_by_the_review() {
    for change in ["unrelated", "edit", "delete"] {
        let (dir, mut state, mut rt) = rechecking_local_file();
        let path = dir.path().join("engine.c");
        match change {
            "unrelated" => std::fs::write(dir.path().join("other.c"), "new").unwrap(),
            "edit" => std::fs::write(path, "int frame = 9;").unwrap(),
            _ => std::fs::remove_file(path).unwrap(),
        }
        let reply = writer_reply(&reviewer(0), &signed_check("review-repairs"));
        let work = rt.handle_event(&mut state, &reply);
        if change == "unrelated" {
            assert_eq!(work.len(), 1);
            assert_eq!(work[0].agent_id, "planner");
        } else {
            assert!(work.is_empty(), "stale recheck accepted after {change}");
            let run = &rt.completed_runs[MID];
            assert_eq!(run.report_status.as_deref(), Some("FAILED"));
            assert_eq!(run.tasks.last().unwrap().state, SwarmTaskState::Failed);
            assert!(run.report_output.as_deref().unwrap().contains("engine.c"));
        }
    }
}

#[test]
fn edits_during_synthesis_cannot_reuse_a_clean_recheck() {
    let (dir, mut state, mut rt) = rechecking_local_file();
    let reply = writer_reply(&reviewer(0), &signed_check("review-repairs"));
    let work = rt.handle_event(&mut state, &reply);
    assert_eq!(work[0].agent_id, "planner");
    std::fs::write(dir.path().join("engine.c"), "int frame = 0;").unwrap();
    let summary = writer_reply("planner", "Timer fixed.");
    assert!(rt.handle_event(&mut state, &summary).is_empty());
    let run = &rt.completed_runs[MID];
    assert_eq!(run.report_status.as_deref(), Some("FAILED"));
    assert!(run.report_output.as_deref().unwrap().contains("engine.c"));
}

#[test]
fn local_proof_result_cannot_certify_a_changed_reviewed_file() {
    let (dir, mut state, mut rt) = rechecking_local_file();
    let reply = writer_reply(&reviewer(0), &signed_check("review-repairs"));
    let work = rt.handle_event(&mut state, &reply);
    assert_eq!(work[0].agent_id, "planner");
    let run = rt.runs.get_mut(MID).unwrap();
    run.stage = SwarmStage::Proving;
    run.report_output = Some("Timer fixed.".into());
    rt.proofs_pending.insert(
        MID.into(),
        proof::Pending::completed(nit_verify::Report {
            verdict: nit_verify::Verdict::Verified,
            checker: "fixture".into(),
            harness: "timer".into(),
            unwind: 1,
            inputs_blake3: Default::default(),
            checks: Vec::new(),
            reason: String::new(),
        }),
    );
    std::fs::write(dir.path().join("engine.c"), "int frame = 3;").unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while rt.poll_proofs(&mut state).is_empty() {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let run = &rt.completed_runs[MID];
    assert_eq!(run.report_status.as_deref(), Some("FAILED"));
    assert!(run.report_output.as_deref().unwrap().contains("engine.c"));
}

#[cfg(unix)]
#[test]
fn dropping_a_reviewed_alias_is_visible_even_if_its_target_remains() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(root.join("engine.c"), "int frame = 7;").unwrap();
    std::os::unix::fs::symlink("engine.c", root.join("alias.c")).unwrap();
    let paths = vec!["engine.c".into(), "alias.c".into()];
    let mut tracker = super::super::evidence::Tracker::default();
    let before = tracker.review_snapshot(root, &paths).unwrap();
    assert_eq!(before.len(), 2);
    std::fs::remove_file(root.join("alias.c")).unwrap();
    let after = tracker.review_snapshot(root, &paths).unwrap();
    assert!(!after.contains_key("alias.c"));
    assert_eq!(before["engine.c"], after["engine.c"]);
}

#[test]
fn untracked_review_targets_cannot_pass_as_unchanged() {
    for name in ["src/../engine.c", "src"] {
        let (dir, mut state, mut rt) = rechecking_path(name);
        std::fs::write(dir.path().join("engine.c"), "int frame = 9;").unwrap();
        let reply = writer_reply(&reviewer(0), &signed_check("review-repairs"));
        let work = rt.handle_event(&mut state, &reply);
        assert!(work.is_empty(), "accepted an unverifiable target {name}");
        let run = &rt.completed_runs[MID];
        assert_eq!(run.report_status.as_deref(), Some("FAILED"));
        assert!(run.report_output.as_deref().unwrap().contains(name));
    }
}
