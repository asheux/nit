use super::*;
use crate::swarm::graph_exec::dispatch_task_prompt;
use crate::swarm::types::HandoffMode;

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

#[test]
fn signed_examples_inside_markdown_fences_remain_in_shared_text() {
    for (open, close) in [("```text", "```"), ("  ~~~", "~~~~ "), ("````", "````")] {
        let example = format!(
            "Example:\n{open}\r\n@check note: example only\r\n<SWARM_TASK_COMPLETE>\r\n{close}\n"
        );
        let output = format!("{example}@check note: real note\n<SWARM_TASK_COMPLETE>");
        assert_eq!(
            task_mail::ordinary(&output),
            format!("{example}<SWARM_TASK_COMPLETE>")
        );
    }
}

#[test]
fn mail_tail_stops_at_prose_examples_and_unrelated_json() {
    for example in [
        "Here is the sample output.",
        r#"{"artifacts":{"notes":["plain untyped example"]}}"#,
        "```\n{\"artifacts\":{}}\n```",
        "~~~json\n{\"type\":\"swarm_artifacts\"}\n```",
        "````\n{\"type\":\"swarm_artifacts\"}\n```",
        "```json\n{\"example\":true}\n```",
        "```json\n{\"artifacts\":{}}\n```\nMore explanation.",
        "{ malformed }",
    ] {
        let shared = format!("@check note: example only\n{example}\n");
        let response = format!("{shared}@check risk: real note\n<SWARM_TASK_COMPLETE>");
        assert_eq!(
            task_mail::ordinary(&response),
            format!("{shared}<SWARM_TASK_COMPLETE>")
        );
    }
}

#[test]
fn rejected_artifact_metadata_does_not_publish_private_notes() {
    for field in [
        r#""version":2"#,
        r#""task_id":"other""#,
        r#""artifacts":null"#,
        r#""artifacts":[]"#,
    ] {
        let json = format!(r#"{{"type":"swarm_artifacts",{field},"notes":["wrong"]}}"#);
        let response = format!("@check note: private\n{json}\n<SWARM_TASK_COMPLETE>");
        assert!(parse_task_artifacts("part0", &response).is_none());
        assert_eq!(
            task_mail::ordinary(&response),
            format!("{json}\n<SWARM_TASK_COMPLETE>")
        );
    }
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
    complete(&format!("gpt-fixture-{index}"), body)
}

fn complete(agent: &str, body: &str) -> AgentBusEvent {
    AgentBusEvent::TurnCompleted {
        agent_id: agent.into(),
        mission_id: Some(MID.into()),
        message: body.into(),
        thread_id: None,
        token_count: None,
    }
}

fn dispatch_sources(run: &mut SwarmRun, count: usize) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("relay.py"), "COOLDOWN = 1\n").unwrap();
    run.spawn_cwd = dir.path().into();
    run.scope_files = vec!["relay.py".into()];
    for task in &mut run.tasks[..count] {
        task.state = SwarmTaskState::Ready;
    }
    assert_eq!(graph_exec::dispatch_ready_tasks(run).len(), count);
    dir
}

#[test]
fn checker_gets_both_original_and_revised_drafts_even_with_artifact_summaries() {
    let (mut state, mut runtime) = fan_in(2);
    let run = runtime.runs.get_mut(MID).unwrap();
    run.tasks[0].role = Some("draft".into());
    run.tasks[1].role = Some("draft".into());
    run.tasks[2].role = Some("check".into());
    run.mail.updated_by_operator.insert("part1".into());
    let notes = [
        "North Quay at 09:15.",
        "South Point at 09:45. Show your orange pass.",
    ];
    let mut turns = Vec::new();
    for (i, note) in notes.iter().enumerate() {
        let output = format!(
            "{note}\n{{\"type\":\"swarm_artifacts\",\"summary\":\"Draft complete.\"}}\n\
             @check risk: inspect route {i}\n<SWARM_TASK_COMPLETE>"
        );
        turns.extend(runtime.handle_event(&mut state, &finish(i, &output)));
    }
    let run = &runtime.runs[MID];
    assert!(run.tasks[..2].iter().all(|t| t.parsed_artifacts.is_some()));
    let receipts = &run.handoffs["check"];
    assert_eq!(receipts.len(), 2);
    assert!(receipts.iter().all(|r| r.mode == HandoffMode::Full));
    assert_eq!(turns.len(), 1);
    let prompt = &turns[0].prompt;
    let synthesis = build_synthesis_prompt(&state, run);
    for (i, note) in notes.iter().enumerate() {
        assert_eq!(prompt.matches(note).count(), 1);
        assert_eq!(prompt.matches(&format!("inspect route {i}")).count(), 1);
        assert!(synthesis.contains(note));
    }
    assert!(!synthesis.contains("inspect route"));
    assert_eq!(
        prompt.matches("Operator follow-up delivered here").count(),
        1
    );
}

#[test]
fn reply_only_results_reach_the_next_task_with_limits_and_addresses_intact() {
    for (source, recipient) in [
        ("analyze", "draft"),
        ("draft", "analyze"),
        ("check", "draft"),
        ("integrate", "check"),
    ] {
        let (mut state, mut runtime) = fan_in(1);
        let run = runtime.runs.get_mut(MID).unwrap();
        run.tasks[0].role = Some(source.into());
        run.tasks[1].role = Some(recipient.into());
        run.tasks
            .push(make_task("peer", RECEIVER, Some(recipient), vec!["part0"]));
        let output = format!(
            "Exhibit Δ {}\n{{\"type\":\"swarm_artifacts\",\"summary\":\"Done.\"}}\n\
             @check note: address only\n<SWARM_TASK_COMPLETE>",
            "文".repeat(9000)
        );
        runtime.handle_event(&mut state, &finish(0, &output));
        let run = runtime.runs.get_mut(MID).unwrap();
        let original = dispatch_task_prompt(run, 1);
        assert!(original.contains("Exhibit Δ") && original.contains("address only"));
        assert_eq!(original.matches('文').count(), 9000);
        run.prompt_budgets.insert(recipient.into(), 8192);
        let peer = dispatch_task_prompt(run, 2);
        assert!(peer.len() <= 8192 && peer.contains("Exhibit Δ"));
        assert!(!peer.contains("address only"));
        assert_eq!(
            run.handoffs["peer"].last().unwrap().mode,
            HandoffMode::Truncated
        );
    }
}

#[test]
fn context_offers_follow_only_the_signed_dependency_edge() {
    let (mut state, mut runtime) = fan_in(2);
    let run = runtime.runs.get_mut(MID).unwrap();
    assert!(!task_mail::hint(run, &run.tasks[0]).contains("offer:"));
    run.tasks[2].role = Some("propose".into());
    assert!(task_mail::hint(run, &run.tasks[0]).contains("@ID offer: context"));
    let first =
        "Checked.\r\n@check offer: context\r\n@check offer: context\r\n<SWARM_TASK_COMPLETE>";
    assert!(runtime
        .handle_event(&mut state, &finish(0, first))
        .is_empty());
    let run = &runtime.runs[MID];
    assert!(run.mail.offered("part0", "check"));
    assert!(!run.mail.offered("check", "part0"));
    assert!(!run.mail.offered("part0", "part1"));
    assert_eq!(run.tasks[2].state, SwarmTaskState::Pending);

    let second = "@check offer: gpt-fixture-0\n@check offer: context @part0\n\
                  @check offer:  context\n@check offer: Context\n@check note: context\n\
                  <SWARM_TASK_COMPLETE>";
    let turns = runtime.handle_event(&mut state, &finish(1, second));
    assert_eq!(turns.len(), 1);
    assert!(turns[0].read_only);
    let prompt = &turns[0].prompt;
    assert_eq!(prompt.matches("@part0 offer: context").count(), 1);
    assert!(prompt.contains("@part1 note: context"));
    assert!(!prompt.contains("@part1 offer:") && !prompt.contains("@check offer:"));
    let run = &runtime.runs[MID];
    assert_eq!(run.tasks.len(), 3);
    assert!(!run.mail.offered("part1", "check"));
    let notes = serde_json::to_value(&run.handoffs["check"][0].mail).unwrap();
    assert_eq!(
        notes,
        serde_json::json!([{
            "kind": "offer", "bytes": 7, "offset": "Checked.\r\n".len()
        }])
    );
}

#[test]
fn offers_require_delivery_to_a_fresh_read_only_successor() {
    let (mut state, mut runtime) = fan_in(1);
    let run = runtime.runs.get_mut(MID).unwrap();
    let source = &mut run.tasks[0];
    source.state = SwarmTaskState::Done;
    source.output = Some("@check offer: context\n<SWARM_TASK_COMPLETE>".into());
    let eligible = make_task("check", RECEIVER, Some("propose"), vec!["part0"]);
    let mut rejected = vec![
        make_task("check", "unknown", Some("propose"), vec!["part0"]),
        make_task("check", RECEIVER, Some("propose"), vec![]),
    ];
    for role in [
        "review",
        "Reviewer",
        "judge",
        "integrate",
        "test",
        "verify",
        "custom",
    ] {
        rejected.push(make_task("check", RECEIVER, Some(role), vec!["part0"]));
    }
    rejected.extend([
        SwarmTask {
            writes: true,
            ..eligible.clone()
        },
        SwarmTask {
            state: SwarmTaskState::Running,
            ..eligible.clone()
        },
        SwarmTask {
            retries: 1,
            ..eligible.clone()
        },
        SwarmTask {
            output: Some("prior".into()),
            ..eligible.clone()
        },
    ]);
    for target in rejected {
        run.tasks[1] = target;
        task_mail::capture(run, &mut state.substrate, "part0");
        assert!(!run.mail.offered("part0", "check"));
        assert!(run.mail.addressed("part0", "check").is_empty());
    }
    run.tasks[1] = eligible;
    task_mail::capture(run, &mut state.substrate, "part0");
    assert!(run.mail.offered("part0", "check"));
    run.tasks[0].output = Some("@check offer: context".into());
    task_mail::capture(run, &mut state.substrate, "part0");
    assert!(!run.mail.offered("part0", "check"));
    assert!(run.mail.addressed("part0", "check").is_empty());
}

#[test]
fn interleaved_fanout_preserves_order_and_local_evidence_per_edge() {
    let (mut state, mut runtime) = fan_in(2);
    let run = runtime.runs.get_mut(MID).unwrap();
    run.tasks[2].role = Some("propose".into());
    run.tasks.push(make_task(
        "peer",
        RECEIVER,
        Some("propose"),
        vec!["part0", "part1"],
    ));
    let _dir = dispatch_sources(run, 2);
    let first = "@check note: first\n@peer offer: context\n\
                 @check evidence: check relay.py cooldown pass python zero\n\
                 @peer evidence: check relay.py cooldown fail python zero\n\
                 @board evidence: check relay.py speed pass python two\n\
                 @check question: last\n@peer risk: last\n<SWARM_TASK_COMPLETE>";
    let second = "@check evidence: check relay.py cooldown pass python one\n<SWARM_TASK_COMPLETE>";
    for (index, output) in [first, second].into_iter().enumerate() {
        run.tasks[index].state = SwarmTaskState::Done;
        run.tasks[index].output = Some(output.into());
        task_mail::capture(run, &mut state.substrate, &format!("part{index}"));
    }
    for id in ["check", "peer"] {
        let notes = serde_json::to_value(run.mail.addressed("part0", id)).unwrap();
        let offsets = first
            .match_indices(&format!("@{id} "))
            .map(|(i, _)| i)
            .collect::<Vec<_>>();
        assert_eq!(notes.as_array().unwrap().len(), offsets.len());
        for (i, offset) in offsets.into_iter().enumerate() {
            assert_eq!(notes[i]["offset"], offset);
        }
    }
    assert!(run.mail.offered("part0", "peer"));
    assert!(!run.mail.offered("part0", "check"));
    assert!(run.mail.addressed("part1", "peer").is_empty());
    assert_eq!(run.mail.urgency(&run.tasks[2]), 0);
    assert_eq!(run.mail.urgency(&run.tasks[3]), 2);
    let public = run.mail.board_checks();
    assert_eq!(public.len(), 1);
    assert_eq!(public[0].topic.claim, "speed");
    let all = run.mail.summaries();
    assert_eq!(all.len(), 2);
    assert_eq!((all[0].support, all[0].against), (2, 1));
}

#[test]
fn checks_around_an_artifact_reach_only_their_addressed_task() {
    let (mut state, mut runtime) = fan_in(1);
    let run = runtime.runs.get_mut(MID).unwrap();
    // Both judges see the original prose and artifact, but only one gets the checks.
    run.tasks[1].role = Some("judge".into());
    run.tasks.push(make_task(
        "peer",
        "gpt-fixture-0",
        Some("judge"),
        vec!["part0"],
    ));
    let _dir = dispatch_sources(run, 1);
    let output = r#"Shared analysis Δ
@check evidence: check ./relay.py cooldown fail python tick([1],1,[0,0])
```json
{"type":"swarm_artifacts","version":1,"task_id":"part0","artifacts":{"notes":["Shared artifact"]}}
```
@check evidence: check relay.py cooldown pass python tick([2], 1, [0, 0])
<SWARM_TASK_COMPLETE>"#;
    let turns = runtime.handle_event(&mut state, &finish(0, output));
    assert_eq!(turns.len(), 2);
    for turn in turns {
        let prompt = &turn.prompt;
        assert!(prompt.contains("Shared analysis Δ") && prompt.contains("Shared artifact"));
        assert!(!prompt.contains("@check evidence:"));
        if turn.agent_id == RECEIVER {
            assert!(prompt.contains("relay.py cooldown Contested pass=1 fail=1"));
            assert_eq!(prompt.matches("tick([1],1,[0,0])").count(), 1);
            assert_eq!(prompt.matches("tick([2], 1, [0, 0])").count(), 1);
        } else {
            assert!(!prompt.contains("tick([") && !prompt.contains("cooldown"));
        }
    }
    let notes = &runtime.runs[MID].handoffs["check"][0].mail;
    assert_eq!(notes.len(), 2);
    let saved = serde_json::to_value(notes).unwrap();
    for (index, (offset, _)) in output.match_indices("@check").enumerate() {
        assert_eq!(saved[index]["offset"], offset);
        assert_eq!(saved[index]["aggregated"], true);
    }
}

#[test]
fn invalid_legacy_artifacts_leave_adjacent_mail_addressed_only_to_the_recipient() {
    for body in ["null", "[]"] {
        let (mut state, mut runtime) = fan_in(1);
        let run = runtime.runs.get_mut(MID).unwrap();
        run.tasks.push(make_task(
            "peer",
            "gpt-fixture-0",
            Some("judge"),
            vec!["part0"],
        ));
        let reply = format!(
            "Public result\n@check note: private\n```json\n{{\"artifacts\":{body}}}\n```\n<SWARM_TASK_COMPLETE>"
        );
        let turns = runtime.handle_event(&mut state, &finish(0, &reply));
        let run = &runtime.runs[MID];
        assert!(run.tasks[0].parsed_artifacts.is_none());
        assert_eq!(turns.len(), 2);
        for turn in &turns {
            assert!(turn.prompt.contains("Public result"));
            assert_eq!(turn.prompt.contains("private"), turn.agent_id == RECEIVER);
        }
        assert!(!build_synthesis_prompt(&state, run).contains("private"));
    }
}

#[test]
fn mail_and_offers_stay_private_across_plain_legacy_and_mixed_handoffs() {
    let plain = r#"{"type":"swarm_artifacts","version":1,"artifacts":{"notes":["public result"]}}"#;
    let legacy = "```JSON\r\n{\"artifacts\":{\"notes\":[\"public result\"]}}\r\n  ```";
    let mixed = format!("{plain}\n{legacy}");
    let bare = format!("```\n{plain}\n```");
    let labeled = format!("``` Json\n{plain}\n```");
    let tilde = format!("~~~json\n{plain}\n~~~~");
    for artifact in [
        plain,
        legacy,
        mixed.as_str(),
        bare.as_str(),
        labeled.as_str(),
        tilde.as_str(),
        r#"{
            "type":"SWARM_ARTIFACTS",
            "task_id":"part0",
            "notes":["public result with } and \"{\""]
        }"#,
    ] {
        let (mut state, mut runtime) = fan_in(1);
        let run = runtime.runs.get_mut(MID).unwrap();
        run.tasks[1].role = Some("propose".into());
        run.tasks.push(make_task(
            "peer",
            "gpt-fixture-0",
            Some("judge"),
            vec!["part0"],
        ));
        let output = format!(
            "Shared Δ\r\n@check note: private first\r\n@check offer: context\r\n\r\n\
             {artifact}\r\n@check risk: private last\r\n<SWARM_TASK_COMPLETE>"
        );
        let turns = runtime.handle_event(&mut state, &finish(0, &output));
        assert_eq!(turns.len(), 2);
        let run = &runtime.runs[MID];
        assert!(run.tasks[0].parsed_artifacts.is_some());
        assert!(run.mail.offered("part0", "check"));
        assert!(!run.mail.offered("part0", "peer"));
        let received = turns.iter().find(|d| d.agent_id == RECEIVER).unwrap();
        for note in [
            "note: private first",
            "offer: context",
            "risk: private last",
        ] {
            assert_eq!(
                received.prompt.matches(&format!("@part0 {note}")).count(),
                1
            );
        }
        let peer = turns.iter().find(|d| d.agent_id != RECEIVER).unwrap();
        let synthesis = build_synthesis_prompt(&state, run);
        for shared in [&peer.prompt, &synthesis] {
            assert!(shared.contains("public result"));
            assert!(!shared.contains("private") && !shared.contains("@check offer:"));
        }
        let mail = serde_json::to_value(&run.handoffs["check"][0].mail).unwrap();
        for (i, (offset, _)) in output.match_indices("@check").enumerate() {
            assert_eq!(mail[i]["offset"], offset);
        }
    }
}

#[test]
fn forwarding_requires_a_check_delivered_to_the_relay() {
    let (mut state, mut runtime) = fan_in(1);
    let run = runtime.runs.get_mut(MID).unwrap();
    run.tasks.push(make_task(
        "audit",
        "gpt-fixture-0",
        Some("judge"),
        vec!["check"],
    ));
    run.prompt_budgets.insert("review".into(), 8192);
    let _dir = dispatch_sources(run, 1);
    let output = format!(
        "@check evidence: check relay.py cooldown fail python timer-0\n\
         @check evidence: check relay.py omitted pass python {}\n\
         <SWARM_TASK_COMPLETE>",
        "x".repeat(9000)
    );
    let relay = runtime.handle_event(&mut state, &finish(0, &output));
    assert_eq!(relay.len(), 1);
    assert!(relay[0].prompt.contains("fail python/timer-0"));
    assert!(!relay[0].prompt.contains("relay.py omitted"));
    let response = "@audit evidence: forward relay.py cooldown\n\
                    @audit evidence: forward  ./relay.py   cooldown\n\
                    @audit evidence: forward relay.py omitted\n\
                    @audit evidence: forward relay.py invented\n\
                    <SWARM_TASK_COMPLETE>";
    let turns = runtime.handle_event(&mut state, &complete(RECEIVER, response));
    assert_eq!(turns.len(), 1);
    let prompt = &turns[0].prompt;
    assert_eq!(prompt.matches("fail python/timer-0").count(), 1);
    assert!(!prompt.contains("relay.py omitted") && !prompt.contains("invented"));
    let run = &runtime.runs[MID];
    assert_eq!(run.handoffs["audit"][0].mail.len(), 1);
    let claims = run.mail.summaries();
    assert_eq!(claims.len(), 2);
    let omitted = claims.iter().find(|c| c.topic.claim == "omitted").unwrap();
    assert_eq!((omitted.support, omitted.forwards), (1, 0));
    let claim = claims.iter().find(|c| c.topic.claim == "cooldown").unwrap();
    assert_eq!((claim.against, claim.forwards), (1, 1));
    assert_eq!(claim.sources, ["part0".to_string()].into());
}

#[test]
fn large_relay_delivers_each_topic_once_per_successor() {
    use std::fmt::Write;
    let (mut state, mut runtime) = fan_in(1);
    let run = runtime.runs.get_mut(MID).unwrap();
    for id in ["audit", "build"] {
        run.tasks
            .push(make_task(id, RECEIVER, Some("judge"), vec!["check"]));
    }
    let _dir = dispatch_sources(run, 1);
    let mut checks = String::new();
    let mut forwards = String::new();
    for i in 0..1024 {
        writeln!(
            checks,
            "@check evidence: check relay.py rule-{i} pass test case-{i}"
        )
        .unwrap();
        writeln!(forwards, "@build evidence: forward relay.py rule-{i}").unwrap();
        writeln!(forwards, "@audit evidence: forward ./relay.py rule-{i}").unwrap();
        writeln!(forwards, "@audit evidence: forward relay.py rule-{i}").unwrap();
    }
    checks.push_str("<SWARM_TASK_COMPLETE>");
    forwards.push_str("<SWARM_TASK_COMPLETE>");
    run.tasks[0].state = SwarmTaskState::Done;
    run.tasks[0].output = Some(checks);
    task_mail::capture(run, &mut state.substrate, "part0");
    dispatch_task_prompt(run, 1);
    run.tasks[1].state = SwarmTaskState::Done;
    run.tasks[1].output = Some(forwards);
    task_mail::capture(run, &mut state.substrate, "check");
    for id in ["audit", "build"] {
        assert_eq!(run.mail.addressed("check", id).len(), 1024);
    }
    let summaries = run.mail.summaries();
    assert_eq!(summaries.len(), 1024);
    assert!(summaries.iter().all(|s| s.support == 1 && s.forwards == 2));
}

#[test]
fn contested_checks_go_first_on_a_shared_read_only_lane() {
    for first in [0, 1] {
        let (mut state, mut runtime) = fan_in(2);
        let run = runtime.runs.get_mut(MID).unwrap();
        run.tasks.push(make_task(
            "dispute",
            RECEIVER,
            Some("review"),
            vec!["part0", "part1"],
        ));
        let _dir = dispatch_sources(run, 2);
        let outputs = [
            "@check evidence: check relay.py score fail python empty\n\
             @dispute evidence: check relay.py cooldown pass python timer-1\n\
             <SWARM_TASK_COMPLETE>",
            "@dispute evidence: check relay.py cooldown fail python timer-0\n\
             <SWARM_TASK_COMPLETE>",
        ];
        assert!(runtime
            .handle_event(&mut state, &finish(first, outputs[first]))
            .is_empty());
        let last = 1 - first;
        let turns = runtime.handle_event(&mut state, &finish(last, outputs[last]));
        assert_eq!(turns.len(), 1);
        assert!(turns[0].read_only && turns[0].prompt.contains("cooldown Contested"));
        assert!(!turns[0].prompt.contains("score Refuted"));
        let next = runtime.handle_event(
            &mut state,
            &complete(RECEIVER, "Reviewed.\n<SWARM_TASK_COMPLETE>"),
        );
        assert_eq!(next.len(), 1);
        assert!(next[0].read_only && next[0].prompt.contains("score Refuted"));
        assert!(!next[0].prompt.contains("cooldown Contested"));
    }
}

#[test]
fn default_mail_preserves_long_unicode_and_many_notes_for_a_late_recipient() {
    let (mut state, mut runtime) = fan_in(1);
    let run = runtime.runs.get_mut(MID).unwrap();
    for n in 1..=14 {
        run.tasks.push(make_task(
            &format!("peer{n}"),
            RECEIVER,
            Some("review"),
            vec!["part0"],
        ));
    }
    assert!(graph_exec::build_task_prompt(run, &run.tasks[0]).contains("@peer14"));
    let long = "港".repeat(6000);
    let mut output = format!("@peer14 note: {long}\n");
    for n in 1..=12 {
        output.push_str(&format!("@peer14 note: Step {n} ✓\n"));
    }
    output.push_str("<SWARM_TASK_COMPLETE>");
    let turns = runtime.handle_event(&mut state, &finish(0, &output));
    assert_eq!(turns.len(), 1);
    assert!(!turns[0].prompt.contains('港'));
    let run = runtime.runs.get_mut(MID).unwrap();
    let last = run.tasks.len() - 1;
    let prompt = dispatch_task_prompt(run, last);
    assert!(prompt.contains(&long));
    assert_eq!(prompt.matches("@part0 note: Step ").count(), 12);
    let notes = serde_json::to_value(&run.handoffs["peer14"][0].mail).unwrap();
    assert_eq!(notes[0]["bytes"], long.len());
    assert_eq!(notes[12]["bytes"], "Step 12 ✓".len());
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
    assert!(prompt.contains(&"港".repeat(171)));
    for excluded in ["stale", "obsolete", "no reverse route"] {
        assert!(!prompt.contains(excluded), "{excluded}");
    }
    assert_eq!(runtime.runs[MID].handoffs["check"][0].mail.len(), 2);
}

#[test]
fn aligned_mail_stays_addressed_even_when_the_last_line_has_extra_spaces() {
    let (mut state, mut runtime) = fan_in(1);
    let run = runtime.runs.get_mut(MID).unwrap();
    run.tasks.push(make_task(
        "peer",
        "gpt-fixture-0",
        Some("judge"),
        vec!["part0"],
    ));
    let body = "Public result.\r\n@check note: first detail\r\n  @check   risk:second detail\r\n<SWARM_TASK_COMPLETE>";
    let turns = runtime.handle_event(&mut state, &finish(0, body));
    assert_eq!(turns.len(), 2);
    for turn in &turns {
        assert!(turn.prompt.contains("Public result."));
        for note in ["first detail", "second detail"] {
            assert_eq!(
                turn.prompt.matches(note).count(),
                usize::from(turn.agent_id == RECEIVER)
            );
        }
    }
    let run = &runtime.runs[MID];
    let mail = serde_json::to_value(&run.handoffs["check"][0].mail).unwrap();
    assert_eq!(mail[1]["offset"], body.rfind("@check").unwrap());
    let summary = build_synthesis_prompt(&state, run);
    assert!(!summary.contains("first detail") && !summary.contains("second detail"));
    // Markdown indented code remains literal.
    let code = "Example:\n\n    @check note: program output\n";
    assert_eq!(task_mail::ordinary(code), code);
}

#[test]
fn dotted_task_ids_receive_directed_mail_and_only_their_own_checks() {
    let (mut state, mut runtime) = fan_in(1);
    let run = runtime.runs.get_mut(MID).unwrap();
    run.tasks[0].id = "inspect.engine".into();
    run.tasks[1].id = "review.engine".into();
    run.tasks[1].deps = vec!["inspect.engine".into()];
    let _dir = dispatch_sources(run, 1);
    assert!(task_mail::hint(run, &run.tasks[0]).contains("@review.engine"));
    let reply = "@review.engine note: verify the trace\n\
                 @review.engine evidence: check relay.py cooldown fail trace zero\n\
                 <SWARM_TASK_COMPLETE>";
    let turns = runtime.handle_event(&mut state, &finish(0, reply));
    assert_eq!(turns.len(), 1);
    assert!(turns[0]
        .prompt
        .contains("@inspect.engine note: verify the trace"));
    assert!(turns[0].prompt.contains("fail trace/zero"));
    assert!(!build_synthesis_prompt(&state, &runtime.runs[MID]).contains("verify the trace"));
}

#[test]
fn a_long_clone_id_cannot_drop_the_entire_teams_mail() {
    let (mut state, mut runtime) = fan_in(1);
    let run = runtime.runs.get_mut(MID).unwrap();
    let clone = format!("{}#swarm-{MID}-clone-900", "long-provider-".repeat(9));
    run.agent_ids.push(clone.clone());
    for (id, agent) in [("peer", clone.as_str()), ("absent", "not-in-roster")] {
        run.tasks
            .push(make_task(id, agent, Some("review"), vec!["part0"]));
    }
    run.tasks[0].state = SwarmTaskState::Done;
    run.tasks[0].output = Some(
        "@check note: timer\n@peer note: input\n@absent risk: unknown\n<SWARM_TASK_COMPLETE>"
            .into(),
    );
    task_mail::capture(run, &mut state.substrate, "part0");
    assert_eq!(run.mail.addressed("part0", "check").len(), 1);
    assert_eq!(run.mail.addressed("part0", "peer").len(), 1);
    assert!(run.mail.addressed("part0", "absent").is_empty());
}

#[test]
fn a_scoped_unicode_path_preserves_conflicts_and_stales_after_an_edit() {
    let (mut state, mut runtime) = fan_in(2);
    let run = runtime.runs.get_mut(MID).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("港.py");
    std::fs::write(&path, "value = 1\n").unwrap();
    run.spawn_cwd = dir.path().into();
    run.scope_files = vec!["港.py".into()];
    for task in &mut run.tasks[..2] {
        task.state = SwarmTaskState::Ready;
    }
    assert_eq!(graph_exec::dispatch_ready_tasks(run).len(), 2);
    for (n, verdict) in ["pass", "fail"].into_iter().enumerate() {
        let body = format!(
            "@check evidence: check 港.py timer {verdict} trace zero\n<SWARM_TASK_COMPLETE>"
        );
        run.tasks[n].state = SwarmTaskState::Done;
        run.tasks[n].output = Some(body);
        task_mail::capture(run, &mut state.substrate, &format!("part{n}"));
    }
    let prompt = dispatch_task_prompt(run, 2);
    assert!(prompt.contains("港.py timer Contested pass=1 fail=1"));
    std::fs::write(&path, "value = 2\n").unwrap();
    evidence::refresh(run);
    let claims = run.mail.summaries();
    assert_eq!(claims.len(), 1);
    assert_eq!(
        (claims[0].support, claims[0].against, claims[0].stale),
        (0, 0, 2)
    );
}

#[test]
fn a_check_across_an_edit_stays_stale_even_after_a_rollback() {
    let (mut state, mut runtime) = fan_in(1);
    let run = runtime.runs.get_mut(MID).unwrap();
    let dir = dispatch_sources(run, 1);
    let path = dir.path().join("relay.py");
    std::fs::write(&path, "COOLDOWN = 2\n").unwrap();
    let reply =
        "@check evidence: check relay.py cooldown pass trace changed\n<SWARM_TASK_COMPLETE>";
    let turns = runtime.handle_event(&mut state, &finish(0, reply));
    assert_eq!(turns.len(), 1);
    assert!(turns[0].prompt.contains("old-pass trace/changed"));
    std::fs::write(&path, "COOLDOWN = 1\n").unwrap();
    let run = runtime.runs.get_mut(MID).unwrap();
    evidence::refresh(run);
    let claims = run.mail.summaries();
    assert_eq!(claims.len(), 1);
    assert!(claims[0].checks[0].revision.is_none());
    assert_eq!((claims[0].support, claims[0].stale), (0, 1));
}

#[test]
fn synthesis_receives_public_checks_but_respects_a_task_named_board() {
    for named_task in [false, true] {
        let (mut state, mut runtime) = fan_in(1);
        let run = runtime.runs.get_mut(MID).unwrap();
        if named_task {
            run.tasks[1].id = "board".into();
        }
        let _dir = dispatch_sources(run, 1);
        let reply = "Done\n@board evidence: check relay.py cooldown fail trace expiry\n\
                     @check evidence: check relay.py cooldown pass trace private-case\n\
                     <SWARM_TASK_COMPLETE>";
        let turns = runtime.handle_event(&mut state, &finish(0, reply));
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].prompt.contains("fail trace/expiry"), named_task);
        let synthesis = build_synthesis_prompt(&state, &runtime.runs[MID]);
        assert_eq!(synthesis.contains("fail trace/expiry"), !named_task);
        assert!(!synthesis.contains("private-case") && !synthesis.contains("@board evidence:"));
    }
}

#[test]
fn repeated_capture_preserves_the_original_mail_without_reposting_and_retries_replace_it() {
    let (mut state, mut runtime) = fan_in(1);
    let run = runtime.runs.get_mut(MID).unwrap();
    let _dir = dispatch_sources(run, 1);
    run.tasks[0].state = SwarmTaskState::Done;
    run.tasks[0].output = Some(
        "@check note: first\n@check evidence: check relay.py score fail test zero\n<SWARM_TASK_COMPLETE>".into(),
    );
    task_mail::capture(run, &mut state.substrate, "part0");
    let count = state.substrate.signals.len();
    assert_eq!(run.mail.addressed("part0", "check").len(), 2);
    task_mail::capture(run, &mut state.substrate, "part0");
    assert_eq!(state.substrate.signals.len(), count);
    assert_eq!(run.mail.addressed("part0", "check").len(), 2);
    assert_eq!(run.mail.summaries()[0].against, 1);

    // Follow-ups can append a new task on the same worker mid-mission.
    run.tasks
        .push(make_task("late", RECEIVER, Some("review"), vec!["part0"]));
    run.tasks[0].retries += 1;
    run.tasks[0].output =
        Some("@check note: revised\n@late note: added\n<SWARM_TASK_COMPLETE>".into());
    task_mail::capture(run, &mut state.substrate, "part0");
    assert_eq!(run.mail.addressed("part0", "check").len(), 1);
    assert!(run.mail.summaries().is_empty());
    let prompt = dispatch_task_prompt(run, 1);
    assert!(prompt.contains("@part0 note: revised"));
    assert!(!prompt.contains("@part0 note: first"));
    assert!(!prompt.contains("@part0 note: added"));
    assert!(dispatch_task_prompt(run, 2).contains("@part0 note: added"));
}

#[test]
fn overloaded_claim_keeps_the_counterexample_and_never_forwards_unseen_cases() {
    let (mut state, mut runtime) = fan_in(1);
    let run = runtime.runs.get_mut(MID).unwrap();
    run.tasks.push(make_task(
        "audit",
        "gpt-fixture-0",
        Some("judge"),
        vec!["check"],
    ));
    run.prompt_budgets.insert("review".into(), 8192);
    let _dir = dispatch_sources(run, 1);
    let output = format!(
        "@check evidence: check relay.py score pass test {}\n\
         @check evidence: check relay.py score fail test zero\n\
         <SWARM_TASK_COMPLETE>",
        "unseen".repeat(2000)
    );
    let turns = runtime.handle_event(&mut state, &finish(0, &output));
    assert_eq!(turns.len(), 1);
    let prompt = &turns[0].prompt;
    assert!(prompt.len() <= 8192);
    assert!(prompt.contains("score Contested pass=1 fail=1") && prompt.contains("fail test/zero"));
    assert!(prompt.contains("omitted") && !prompt.contains("unseen"));
    let notes = &runtime.runs[MID].handoffs["check"][0].mail;
    assert!(!notes[0].aggregated && notes[1].aggregated);
    let reply = "@audit evidence: forward relay.py score\n<SWARM_TASK_COMPLETE>";
    let turns = runtime.handle_event(&mut state, &complete(RECEIVER, reply));
    assert_eq!(turns.len(), 1);
    let audit = &turns[0].prompt;
    assert!(audit.contains("fail test/zero"));
    assert!(!audit.contains("unseen"));
}

#[test]
fn a_forwarded_check_relay_does_not_reveal_cases_omitted_from_its_own_prompt() {
    let (mut state, mut runtime) = fan_in(1);
    let run = runtime.runs.get_mut(MID).unwrap();
    run.tasks.push(make_task(
        "audit",
        "gpt-fixture-0",
        Some("judge"),
        vec!["check"],
    ));
    run.tasks
        .push(make_task("final", RECEIVER, Some("review"), vec!["audit"]));
    run.prompt_budgets.insert("judge".into(), 8192);
    let _dir = dispatch_sources(run, 1);
    let output = format!(
        "@check evidence: check relay.py timer pass trace {}\n\
         @check evidence: check relay.py timer fail trace reset\n\
         <SWARM_TASK_COMPLETE>",
        "bound".repeat(2000)
    );
    let start = runtime.handle_event(&mut state, &finish(0, &output));
    assert!(start[0].prompt.contains("boundbound"));
    let relay = "@audit evidence: forward relay.py timer\n<SWARM_TASK_COMPLETE>";
    let audit = runtime.handle_event(&mut state, &complete(RECEIVER, relay));
    assert!(audit[0].prompt.contains("fail trace/reset"));
    assert!(!audit[0].prompt.contains("boundbound"));
    let last = "@final evidence: forward relay.py timer\n<SWARM_TASK_COMPLETE>";
    let review = runtime.handle_event(&mut state, &finish(0, last));
    assert!(review[0].prompt.contains("fail trace/reset"));
    assert!(!review[0].prompt.contains("boundbound"));
}

#[test]
fn thousands_of_signed_sources_deliver_to_one_reviewer_once_each() {
    const N: usize = 2048;
    let (mut state, mut runtime) = fan_in(N);
    let run = runtime.runs.get_mut(MID).unwrap();
    for i in (0..N).rev() {
        let id = format!("part{i}");
        run.tasks[i].state = SwarmTaskState::Done;
        run.tasks[i].output = Some(format!(
            "Checked.\n@check note: route {i}\n<SWARM_TASK_COMPLETE>"
        ));
        task_mail::capture(run, &mut state.substrate, &id);
        task_mail::capture(run, &mut state.substrate, &id);
    }
    let prompt = dispatch_task_prompt(run, N);
    let lines = prompt
        .lines()
        .filter(|line| line.starts_with("@part"))
        .collect::<Vec<_>>();
    assert_eq!(lines.len(), N);
    for (i, line) in lines.into_iter().enumerate() {
        assert_eq!(line, format!("@part{i} note: route {i}"));
    }
    assert_eq!(run.handoffs["check"].len(), N);
    assert_eq!(state.substrate.signal_counter, N as u64);
}

#[test]
fn batched_recipient_hints_match_single_dispatch_in_any_wave_order() {
    let (_, mut runtime) = fan_in(1000);
    let run = runtime.runs.get_mut(MID).unwrap();
    run.tasks.push(make_task(
        "other",
        "peer",
        Some("draft"),
        vec!["part0", "part8"],
    ));
    let wave = [999, 8, 77, 0, 1000];
    for (index, hint) in wave.into_iter().zip(task_mail::wave_hints(run, &wave)) {
        assert_eq!(hint, task_mail::hint(run, &run.tasks[index]));
    }
}
