use super::append_stdout_line_capped;
use super::build_codex_exec_args;
use super::build_codex_mcp_tool_call;
use super::codex_model_slug_for_agent_id;
use super::extract_thread_id_from_jsonl;
use super::extract_token_count_from_jsonl;
use super::handle_codex_mcp_notification;
use super::push_json_error_capped;
use super::CodexRunnerConfig;
use super::JSON_ERRORS_CAP;
use super::STDOUT_TAIL_CAP_BYTES;
use nit_core::AgentBusEvent;
use nit_core::AgentTokenCount;
use serde_json::json;
use std::path::Path;
use std::sync::mpsc;
use std::time::Instant;

#[path = "codex_runner/access.rs"]
mod access;

/// `CodexRunnerConfig` with an explicit sandbox + approval policy — the
/// shape every swarm/shadow test uses to exercise arg-building code paths.
fn custom_config() -> CodexRunnerConfig {
    CodexRunnerConfig {
        sandbox: Some("workspace-write".into()),
        approval_policy: Some("never".into()),
        max_parallel_turns: 2,
        ..Default::default()
    }
}

#[test]
fn send_preserves_fresh_and_resumed_prompts_verbatim() {
    use super::{CodexCommand, CodexRunner};
    let (runner, commands) = CodexRunner::test_channel();
    for (text, resume) in [
        ("Review this diff", None),
        (
            "Follow up\nRead NitSkill swarm-review with `nit skills swarm-review`.\n",
            Some("thread"),
        ),
    ] {
        assert!(runner.send(CodexCommand::RunTurn {
            model: "codex".into(),
            cwd: ".".into(),
            mission_id: None,
            resume_thread_id: resume.map(str::to_owned),
            persist_session: true,
            reasoning_effort: None,
            prompt: text.into(),
            read_only: true,
            workspace_edits: false,
            auto: None,
        }));
        let CodexCommand::RunTurn { prompt, .. } = commands.try_recv().unwrap() else {
            panic!("expected a turn");
        };
        assert_eq!(prompt, text);
    }
}

// Every Codex turn must spawn with current_dir bound to the per-pane cwd.
#[test]
fn prepare_codex_command_binds_current_dir_with_empty_args() {
    let cwd = Path::new("/tmp/pane0-cwd");
    let cmd = super::prepare_codex_command(&custom_config(), cwd, Vec::new());
    assert_eq!(cmd.get_current_dir(), Some(cwd));
}

#[test]
fn prepare_codex_command_binds_current_dir_when_args_present() {
    let cwd = Path::new("/tmp/pane2-after-dir-change");
    let argv = vec![
        "exec".into(),
        "-C".into(),
        cwd.to_string_lossy().into_owned(),
        "--model".into(),
        "gpt-5".into(),
    ];
    let launcher = Path::new("/opt/nit tools/bin/codex");
    let mut config = custom_config();
    config.executable = Some(launcher.to_owned());
    let cmd = super::prepare_codex_command(&config, cwd, argv);
    assert_eq!(cmd.get_program(), launcher.as_os_str());
    assert_eq!(cmd.get_current_dir(), Some(cwd));
}

#[test]
fn extracts_thread_id_from_event_stream() {
    let jsonl = br#"{"type":"thread.started","thread_id":"019ca7c5-536f-7f81-82a7-7a38fa483cb2"}
{"type":"turn.started"}
{"type":"turn.completed"}"#;
    assert_eq!(
        extract_thread_id_from_jsonl(jsonl).as_deref(),
        Some("019ca7c5-536f-7f81-82a7-7a38fa483cb2")
    );
}

#[test]
fn ignores_empty_thread_id() {
    let jsonl = br#"{"type":"thread.started","thread_id":"  "}
{"type":"turn.started"}"#;
    assert!(extract_thread_id_from_jsonl(jsonl).is_none());
}

#[test]
fn swarm_clone_agent_ids_resolve_to_base_model_slug() {
    assert_eq!(
        codex_model_slug_for_agent_id("gpt-5.2#swarm-mis-001-clone-01"),
        "gpt-5.2"
    );
    assert_eq!(codex_model_slug_for_agent_id("gpt-5.2"), "gpt-5.2");
}

#[test]
fn chat_clone_agent_ids_resolve_to_base_model_slug() {
    assert_eq!(
        codex_model_slug_for_agent_id("gpt-5.4#chat-clone-01"),
        "gpt-5.4"
    );
    assert_eq!(
        codex_model_slug_for_agent_id("gpt-5.4#chat-clone-12"),
        "gpt-5.4"
    );
}

#[test]
fn shadow_clone_agent_ids_resolve_to_base_model_slug() {
    assert_eq!(
        codex_model_slug_for_agent_id("gpt-5.2#shadow-01-propose-a"),
        "gpt-5.2"
    );
    assert_eq!(
        codex_model_slug_for_agent_id("gpt-5.4#shadow-07-judge"),
        "gpt-5.4"
    );
}

// Regression: original suffix table omitted `#mp-pane-`, so multipane-spawned
// turns went out with the full id and Codex/Claude rejected with "selected
// model (… #mp-pane-NN) does not exist". Strips on the FIRST `#`.
#[test]
fn multipane_pane_agent_ids_resolve_to_base_model_slug() {
    assert_eq!(codex_model_slug_for_agent_id("gpt-5#mp-pane-00"), "gpt-5");
    assert_eq!(
        codex_model_slug_for_agent_id("gpt-5.4#mp-pane-12"),
        "gpt-5.4"
    );
}

// Multipane lane spawns a swarm: pane suffix prepended + swarm suffix appended.
// `<base>#mp-pane-NN#swarm-…`. Slug stripper splits on the FIRST `#`.
#[test]
fn nested_multipane_swarm_clone_agent_ids_resolve_to_base_model_slug() {
    assert_eq!(
        codex_model_slug_for_agent_id("gpt-5#mp-pane-01#swarm-mis-001-clone-01"),
        "gpt-5"
    );
    assert_eq!(
        codex_model_slug_for_agent_id("gpt-5#mp-pane-01#chat-clone-02"),
        "gpt-5"
    );
}

#[test]
fn mcp_new_session_uses_base_model_slug_for_swarm_clone() {
    let config = custom_config();

    let (tool_name, arguments) = build_codex_mcp_tool_call(
        "gpt-5.2#swarm-mis-001-clone-01",
        "solve it",
        Path::new("/tmp/work"),
        Some("high"),
        &config,
        None,
    );

    assert_eq!(tool_name, "codex");
    assert_eq!(
        arguments,
        json!({
            "prompt": "solve it",
            "model": "gpt-5.2",
            "cwd": "/tmp/work",
            "config": { "model_reasoning_effort": "high" },
            "sandbox": "workspace-write",
            "approval-policy": "never"
        })
    );
}

#[test]
fn mcp_resume_uses_codex_reply_without_model_lookup() {
    let config = CodexRunnerConfig::default();

    let (tool_name, arguments) = build_codex_mcp_tool_call(
        "gpt-5.2#swarm-mis-001-clone-01",
        "continue",
        Path::new("/tmp/work"),
        Some("high"),
        &config,
        Some("thread-123"),
    );

    assert_eq!(tool_name, "codex-reply");
    assert_eq!(
        arguments,
        json!({
            "threadId": "thread-123",
            "prompt": "continue"
        })
    );
}

#[test]
fn exec_args_use_base_model_slug_for_swarm_clone() {
    let config = custom_config();

    let args = build_codex_exec_args(
        "gpt-5.2#swarm-mis-001-clone-01",
        Path::new("/tmp/work"),
        false,
        Some("high"),
        Path::new("/tmp/out.txt"),
        None,
        &config,
    );

    assert_eq!(
        args,
        vec![
            "exec",
            "-s",
            "workspace-write",
            "-c",
            r#"approval_policy="never""#,
            "-C",
            "/tmp/work",
            "--json",
            "--color",
            "never",
            "--ephemeral",
            "-m",
            "gpt-5.2",
            "-c",
            "model_reasoning_effort=\"high\"",
            "-o",
            "/tmp/out.txt",
            "-",
        ]
    );
}

#[test]
fn exec_resume_args_use_base_model_slug_for_swarm_clone() {
    let config = CodexRunnerConfig::default();

    let args = build_codex_exec_args(
        "gpt-5.2#swarm-mis-001-clone-01",
        Path::new("/tmp/work"),
        true,
        Some("medium"),
        Path::new("/tmp/out.txt"),
        Some("thread-123"),
        &config,
    );

    assert_eq!(
        args,
        vec![
            "exec",
            "-c",
            r#"approval_policy="never""#,
            "-C",
            "/tmp/work",
            "resume",
            "--json",
            "-m",
            "gpt-5.2",
            "-c",
            "model_reasoning_effort=\"medium\"",
            "-o",
            "/tmp/out.txt",
            "thread-123",
            "-",
        ]
    );
}

#[test]
fn read_only_shadow_turn_forces_read_only_sandbox_in_mcp_args() {
    let config = custom_config();

    let (_, arguments) = build_codex_mcp_tool_call(
        "gpt-5.2#shadow-01-propose-a",
        "propose something",
        Path::new("/tmp/work"),
        Some("medium"),
        &config.for_turn(true, true, false),
        None,
    );
    assert_eq!(
        arguments.get("sandbox"),
        Some(&json!("read-only")),
        "shadow turn must override sandbox to read-only regardless of config"
    );
}

#[test]
fn read_only_shadow_turn_forces_read_only_sandbox_in_exec_args() {
    let config = custom_config();

    let args = build_codex_exec_args(
        "gpt-5.2#shadow-01-judge",
        Path::new("/tmp/work"),
        false,
        Some("medium"),
        Path::new("/tmp/out.txt"),
        None,
        &config.for_turn(true, true, false),
    );
    let pos = args
        .iter()
        .position(|a| a == "-s")
        .expect("-s flag present");
    assert_eq!(args.get(pos + 1).map(String::as_str), Some("read-only"));
    assert!(!args.contains(&"workspace-write".to_string()));
}

#[test]
fn extracts_last_token_count_from_wrapped_events() {
    let jsonl = br#"{"timestamp":"t","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"total_tokens":100},"model_context_window":1000}}}
{"timestamp":"t","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"total_tokens":250},"model_context_window":1000}}}"#;
    assert_eq!(
        extract_token_count_from_jsonl(jsonl),
        Some(AgentTokenCount {
            total_tokens: 250,
            context_window: 1000
        })
    );
}

#[test]
fn token_count_prefers_last_token_usage_over_lifetime_totals() {
    let jsonl = br#"{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"total_tokens":999999},"last_token_usage":{"total_tokens":1234},"model_context_window":10000}}}"#;
    assert_eq!(
        extract_token_count_from_jsonl(jsonl),
        Some(AgentTokenCount {
            total_tokens: 1234,
            context_window: 10000
        })
    );
}

#[test]
fn extracts_token_count_from_turn_completed_usage() {
    let jsonl = br#"{"type":"thread.started","thread_id":"thread-123"}
{"type":"turn.started"}
{"type":"turn.completed","usage":{"input_tokens":10916,"cached_input_tokens":9984,"output_tokens":72}}"#;
    assert_eq!(
        extract_token_count_from_jsonl(jsonl),
        Some(AgentTokenCount {
            total_tokens: 10988,
            context_window: 0
        })
    );
}

#[test]
fn mcp_read_and_output_paths_never_trigger_agent_verification() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    for name in ["target.rs", "other.rs"] {
        std::fs::write(root.join(name), "fn f() {}").unwrap();
    }
    let (tx, rx) = crossbeam_channel::unbounded();
    let notify = |item| {
        let message = json!({"method":"codex/event", "params":{"msg":{
            "type":"item_completed", "item":item
        }}});
        assert!(handle_codex_mcp_notification(
            &tx,
            "writer",
            None,
            1,
            &root,
            &message,
            &mut None,
            &mut Instant::now(),
            &mut None
        ));
        rx.try_iter()
            .filter_map(|event| match event {
                AgentBusEvent::FileWrite { path, .. } => Some(path),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    for item in [
        json!({"type":"tool_use","name":"Read","input":{"file_path":"target.rs"}}),
        json!({"type":"tool_use","name":"Edit","status":"failed","input":{"path":"target.rs"}}),
        json!({"type":"tool_call","name":"Edit","input":{"path":"target.rs"},"result":{"isError":true}}),
        json!({"type":"tool_use","name":"str_replace_editor","input":{"command":"view", "path":"target.rs"}}),
        json!({"type":"command_execution","output":{"path":"target.rs"}}),
        json!({"type":"file_change","status":"failed","changes":[{"path":"target.rs"}]}),
    ] {
        assert!(notify(item).is_empty());
    }
    for item in [
        json!({"type":"tool_use","name":"Edit","input":{"file_path":"target.rs"},"result":{"path":"other.rs"}}),
        json!({"type":"file_change","status":"completed","changes":[{"path":"target.rs"}]}),
    ] {
        assert_eq!(notify(item), [root.join("target.rs")]);
    }
}

#[test]
fn mcp_explicit_foreign_request_ids_never_reach_the_only_active_turn() {
    let dir = tempfile::tempdir().unwrap();
    let (tx, rx) = crossbeam_channel::unbounded();
    for foreign in [json!(12), json!("12"), json!("previous-turn")] {
        let message = json!({"method":"codex/event", "params":{
            "_meta":{"requestId":foreign},
            "msg":{"type":"item_completed","item":{
                "type":"file_change","status":"completed","changes":[{"path":"previous.rs"}]
            }}
        }});
        assert!(handle_codex_mcp_notification(
            &tx,
            "writer",
            Some("mission"),
            13,
            dir.path(),
            &message,
            &mut None,
            &mut Instant::now(),
            &mut None
        ));
        assert!(rx.is_empty(), "received another turn's event for {foreign}");
    }
}

#[test]
fn mcp_token_count_notifications_emit_agent_bus_token_count() {
    let (tx, rx) = crossbeam_channel::unbounded::<AgentBusEvent>();
    let value = serde_json::json!({
        "jsonrpc": "2.0",
        "method": "codex/event",
        "params": {
            "_meta": { "requestId": 42 },
            "msg": {
                "type": "token_count",
                "info": {
                    "total_token_usage": { "total_tokens": 123 },
                    "model_context_window": 1000
                }
            }
        }
    });

    let mut last_stage = None;
    let mut last_stage_sent_at = Instant::now();
    let mut last_token_count = None;
    let cwd = std::path::PathBuf::from("/tmp");
    assert!(handle_codex_mcp_notification(
        &tx,
        "gpt-test",
        None,
        42,
        &cwd,
        &value,
        &mut last_stage,
        &mut last_stage_sent_at,
        &mut last_token_count,
    ));
    assert_eq!(
        last_token_count,
        Some(AgentTokenCount {
            total_tokens: 123,
            context_window: 1000
        })
    );

    let mut saw_token_count = false;
    while let Ok(event) = rx.try_recv() {
        if let AgentBusEvent::TokenCount { token_count, .. } = event {
            assert_eq!(
                token_count,
                AgentTokenCount {
                    total_tokens: 123,
                    context_window: 1000
                }
            );
            saw_token_count = true;
            break;
        }
    }
    assert!(saw_token_count);
}

// --- append_stdout_line_capped --------------------------------------------
//
// The cap path runs inside spawn_turn_worker's stdout reader thread; a bug
// here would corrupt every Codex turn — guarantee no panic / OOB / silent
// drop of the wrong bytes.

#[test]
fn cap_is_noop_when_under_threshold() {
    let mut buf = Vec::new();
    append_stdout_line_capped(&mut buf, b"hello\n");
    append_stdout_line_capped(&mut buf, b"world\n");
    assert_eq!(buf, b"hello\nworld\n");
}

#[test]
fn cap_handles_empty_input_safely() {
    let mut buf = Vec::new();
    append_stdout_line_capped(&mut buf, b"");
    assert!(buf.is_empty());
    append_stdout_line_capped(&mut buf, b"a\n");
    append_stdout_line_capped(&mut buf, b"");
    assert_eq!(buf, b"a\n");
}

#[test]
fn cap_drains_at_newline_boundary_on_overflow() {
    // Build a buffer just over the cap with frequent newlines, then push
    // one more line to trip the drain. The result must still parse as JSONL
    // (every retained line bounded by '\n').
    let line: Vec<u8> = {
        let mut v = vec![b'x'; 1023];
        v.push(b'\n');
        v
    };
    let mut buf = Vec::with_capacity(STDOUT_TAIL_CAP_BYTES + 4096);
    while buf.len() + line.len() <= STDOUT_TAIL_CAP_BYTES {
        buf.extend_from_slice(&line);
    }
    let pre_overflow_len = buf.len();
    assert!(pre_overflow_len <= STDOUT_TAIL_CAP_BYTES);
    append_stdout_line_capped(&mut buf, &line);
    // Must have shrunk to ≤75% of the cap.
    assert!(buf.len() <= STDOUT_TAIL_CAP_BYTES);
    assert!(buf.len() >= STDOUT_TAIL_CAP_BYTES * 3 / 4 - line.len());
    // First byte after the drain is the start of a complete record (the
    // previous byte was '\n'), so the trailing buffer ends in '\n' and
    // contains only complete records.
    assert_eq!(buf.last().copied(), Some(b'\n'));
    // Every byte is either '\n' or 'x' from our padding — proves no record
    // got split mid-way.
    assert!(buf.iter().all(|&b| b == b'x' || b == b'\n'));
}

// A pathological subprocess emits a single huge byte stream with no newline.
// The cap can't preserve a record boundary, so it must drain everything
// rather than leave a half-record. Critical: bounded final size, no panic.
#[test]
fn cap_truncates_single_mega_line_with_no_newline() {
    let mut buf = Vec::with_capacity(STDOUT_TAIL_CAP_BYTES + 1);
    let huge: Vec<u8> = vec![b'A'; STDOUT_TAIL_CAP_BYTES + 1];
    append_stdout_line_capped(&mut buf, &huge);
    assert!(buf.is_empty(), "no newline ⇒ drain everything");
}

// Single line bigger than the cap: only the terminating '\n' is in the
// trailing 75% slice, so drain runs through end-of-buffer.
#[test]
fn cap_truncates_single_mega_line_with_terminal_newline() {
    let mut buf = Vec::with_capacity(STDOUT_TAIL_CAP_BYTES + 1);
    let mut huge: Vec<u8> = vec![b'A'; STDOUT_TAIL_CAP_BYTES];
    huge.push(b'\n');
    append_stdout_line_capped(&mut buf, &huge);
    assert!(buf.is_empty());
}

#[test]
fn cap_stays_bounded_under_repeated_overflow() {
    // Append 4× the cap worth of data. The buffer must never exceed the cap
    // and must always end on a newline.
    let line: Vec<u8> = {
        let mut v = vec![b'y'; 4095];
        v.push(b'\n');
        v
    };
    let mut buf = Vec::with_capacity(STDOUT_TAIL_CAP_BYTES + 4096);
    let target = STDOUT_TAIL_CAP_BYTES * 4;
    let mut written = 0usize;
    while written < target {
        append_stdout_line_capped(&mut buf, &line);
        written += line.len();
        assert!(
            buf.len() <= STDOUT_TAIL_CAP_BYTES,
            "buf grew past cap: {} > {}",
            buf.len(),
            STDOUT_TAIL_CAP_BYTES
        );
    }
    assert_eq!(buf.last().copied(), Some(b'\n'));
}

// --- push_json_error_capped ----------------------------------------------

#[test]
fn json_errors_cap_keeps_size_bounded() {
    let mut errors: Vec<String> = Vec::new();
    for i in 0..(JSON_ERRORS_CAP * 4) {
        push_json_error_capped(&mut errors, format!("err{i}"));
    }
    assert!(errors.len() <= JSON_ERRORS_CAP);
    assert_eq!(
        errors.last().unwrap(),
        &format!("err{}", JSON_ERRORS_CAP * 4 - 1)
    );
}

#[test]
fn json_errors_cap_drains_oldest_half_on_overflow() {
    let mut errors: Vec<String> = (0..JSON_ERRORS_CAP).map(|i| format!("e{i}")).collect();
    push_json_error_capped(&mut errors, "new".into());
    // After the drain (oldest 128) + push (1), len = 256 - 128 + 1 = 129.
    assert_eq!(errors.len(), JSON_ERRORS_CAP / 2 + 1);
    assert_eq!(errors.last().unwrap(), "new");
    assert_eq!(
        errors.first().unwrap(),
        &format!("e{}", JSON_ERRORS_CAP / 2)
    );
}

#[test]
fn queue_len_returns_to_zero_after_cancel_all_with_queued_turns() {
    use nit_core::state::{AgentLane, AgentLaneKind, AgentStatus, AppState};
    use nit_core::OPERATOR_CANCEL_TURN_MESSAGE;

    let editor = nit_core::Buffer::from_str("editor", "", None);
    let notes = nit_core::Buffer::from_str("notes", "", None);
    let mut state = AppState::new(std::path::PathBuf::from("."), editor, notes);
    state.agents.agents.push(AgentLane {
        id: "gpt-test".into(),
        role: "gpt-test".into(),
        lane: "Codex".into(),
        kind: AgentLaneKind::Codex,
        status: AgentStatus::Running,
        heartbeat_age_secs: 0,
        // 3 dispatch increments: 1 active + 2 runner-queued.
        queue_len: 3,
        current_mission: None,
        last_message: String::new(),
        shadow: false,
    });
    state.agents.rebuild_agents_index();

    let pending = |lane: &str, mission: &str| super::CodexCommand::RunTurn {
        model: lane.into(),
        cwd: ".".into(),
        mission_id: Some(mission.into()),
        resume_thread_id: None,
        persist_session: false,
        reasoning_effort: None,
        prompt: "queued".into(),
        read_only: true,
        workspace_edits: false,
        auto: None,
    };
    let mut queue = std::collections::VecDeque::from([
        pending("gpt-test", "first"),
        pending("other", "unrelated"),
        pending("gpt-test", "second"),
    ]);
    let (tx, rx) = crossbeam_channel::unbounded();
    super::cancel_queued_turns(
        &mut queue,
        &tx,
        &super::CodexCommand::CancelTurn {
            agent_id: "other".into(),
        },
    );
    assert!(
        matches!(rx.try_recv().unwrap(), AgentBusEvent::TurnFailed { agent_id, .. } if agent_id == "other")
    );
    assert_eq!(queue.len(), 2);

    super::cancel_queued_turns(&mut queue, &tx, &super::CodexCommand::CancelAll);
    super::cancel_queued_turns(&mut queue, &tx, &super::CodexCommand::CancelAll);
    assert!(queue.is_empty());
    for expected in ["first", "second"] {
        let event = rx.try_recv().unwrap();
        assert!(
            matches!(&event, AgentBusEvent::TurnFailed { agent_id, mission_id: Some(mission), message, .. } if agent_id == "gpt-test" && mission == expected && message == OPERATOR_CANCEL_TURN_MESSAGE)
        );
        event.apply(&mut state);
    }
    assert!(rx.try_recv().is_err());
    assert_eq!(state.agents.agents_get("gpt-test").unwrap().queue_len, 1);
    // The active worker reports its own cancellation when it exits.
    AgentBusEvent::TurnFailed {
        agent_id: "gpt-test".into(),
        mission_id: None,
        thread_id: None,
        token_count: None,
        message: OPERATOR_CANCEL_TURN_MESSAGE.into(),
    }
    .apply(&mut state);

    let agent = state.agents.agents_get("gpt-test").unwrap();
    assert_eq!(agent.queue_len, 0);
}

#[test]
fn mcp_tool_error_is_distinct_from_a_model_reply() {
    let provider_error = r#"{"type":"error","status":400,"error":{"message":"Unsupported model"}}"#;
    let mut response = json!({"result": {"isError": true, "structuredContent": {"threadId":"abc", "content": provider_error}}});
    assert_eq!(
        super::mcp_tool_failure(&response).as_deref(),
        Some("Unsupported model")
    );
    response["result"]["isError"] = json!(false);
    assert!(super::mcp_tool_failure(&response).is_none());
    assert_eq!(
        super::mcp_tool_failure(
            &json!({"result":{"isError":true,"content":[{"type":"text","text":"No credentials"}]}})
        )
        .as_deref(),
        Some("No credentials")
    );
}

#[test]
fn only_a_matching_completed_final_item_can_publish_an_exec_reply() {
    use super::jsonl::ExecReply;
    let started = json!({"type":"thread.started","thread_id":"thread-a"});
    let final_item =
        json!({"type":"item.completed","item":{"type":"agent_message","text":"Answer."}});
    let complete = json!({"type":"turn.completed","usage":{"input_tokens":7,"output_tokens":3}});
    for (id, items, valid) in [
        (
            Some("thread-a"),
            vec![started.clone(), final_item.clone()],
            true,
        ),
        (
            Some("other-thread"),
            vec![started.clone(), final_item.clone()],
            false,
        ),
        (None, vec![final_item.clone()], false),
        (
            None,
            vec![
                started.clone(),
                json!({"type":"item.completed","item":{"type":"agent_message","phase":"commentary","text":"Checking..."}}),
            ],
            false,
        ),
        (
            None,
            vec![
                started.clone(),
                final_item.clone(),
                json!({"type":"item.started","item":{"type":"command_execution"}}),
            ],
            false,
        ),
        (
            None,
            vec![started, final_item, json!({"type":"turn.failed"})],
            false,
        ),
    ] {
        let mut capture = ExecReply::default();
        for item in items {
            assert!(capture.observe(&item, id).is_none());
        }
        let actual = capture.observe(&complete, id);
        assert_eq!(actual.is_some(), valid);
        if let Some((id, text, Some(tokens))) = actual {
            assert_eq!(
                (id.as_str(), text.as_str(), tokens.total_tokens),
                ("thread-a", "Answer.", 10)
            );
        }
        assert!(capture.observe(&complete, id).is_none());
    }
}

#[test]
fn exec_verification_accepts_only_completed_local_file_changes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let outside = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(outside.path(), root.join("escape")).unwrap();
    let mut seen = super::ExecChanges::default();
    for (event, item, status) in [
        ("item.started", "file_change", "completed"),
        ("item.completed", "command_execution", "completed"),
        ("item.completed", "file_change", "failed"),
        ("item.completed", "file_change", "in_progress"),
    ] {
        seen.observe(&root, &json!({
            "type": event, "item": {"type": item, "status": status, "changes": [{"path": "no.rs"}]}
        }));
    }
    let patch = json!({
        "type": "item.completed",
        "item": {"type": "file_change", "status": "completed", "changes": [
            {"path": "src/ok.rs", "kind": "update"},
            {"path": "bad\n.rs"},
            {"path": "../foreign.rs"},
            {"path": outside.path().join("foreign.rs")},
            {"path": "notes.md"}
        ]}
    });
    seen.observe(&root, &patch);
    seen.observe(&root, &patch);
    #[cfg(unix)]
    seen.observe(&root, &json!({
        "type": "item.completed",
        "item": {"type":"file_change", "status":"completed", "changes":[{"path":"escape/out.rs"}]}
    }));
    let (tx, rx) = crossbeam_channel::unbounded();
    seen.publish(&tx, "writer");
    seen.publish(&tx, "writer");
    let AgentBusEvent::VerificationHints { turn } = rx.try_recv().unwrap() else {
        panic!("expected a verification-only event");
    };
    assert_eq!(turn.agent, "writer");
    assert_eq!(turn.paths, [root.join("src/ok.rs")]);
    assert!(!turn.truncated);
    assert!(rx.try_recv().is_err());
}

#[cfg(unix)]
#[test]
fn exec_scopes_confirmed_patch_paths_to_the_mission_before_the_reply() {
    use std::{process::Command, sync::Arc};
    let root = tempfile::tempdir().unwrap();
    let mut cmd = Command::new("sh");
    cmd.current_dir(root.path()).args(["-c", r#"
echo '{"type":"thread.started","thread_id":"session"}'
echo '{"type":"item.completed","item":{"type":"file_change","status":"failed","changes":[{"path":"failed.rs"}]}}'
echo '{"type":"item.completed","item":{"type":"file_change","status":"completed","success":false,"changes":[{"path":"bad.rs"}]}}'
echo '{"type":"item.completed","item":{"type":"file_change","status":"completed","changes":[{"path":"old.md","kind":{"move_path":"new.md"}},{"path":"old.md"},{"path":"not-written.rs","status":"failed"},{"path":"../outside.rs"}]}}'
echo '{"type":"item.completed","item":{"type":"agent_message","text":"Moved the docs"}}'
echo '{"type":"turn.completed"}'
"#]);
    let (tx, rx) = crossbeam_channel::unbounded();
    super::run_exec_command(
        cmd,
        &crate::verification::TurnProof::default().events(tx),
        1,
        "codex".into(),
        Some("mission".into()),
        None,
        "move docs".into(),
        root.path().join("last-message"),
        Arc::new(super::ExecStop::default()),
        Instant::now(),
    );
    let mut writes = Vec::new();
    let mut complete = false;
    for event in rx.try_iter() {
        match event {
            AgentBusEvent::FileWrite {
                agent_id,
                mission_id,
                path,
            } => {
                assert!(!complete);
                assert_eq!(agent_id, "codex");
                assert_eq!(mission_id.as_deref(), Some("mission"));
                writes.push(path);
            }
            AgentBusEvent::TurnCompleted { .. } => complete = true,
            AgentBusEvent::TurnFailed { message, .. } => panic!("{message}"),
            _ => {}
        }
    }
    assert!(complete);
    writes.sort();
    let root = root.path().canonicalize().unwrap();
    assert_eq!(writes, [root.join("new.md"), root.join("old.md")]);
}

#[cfg(unix)]
#[test]
fn exec_publishes_before_exit_and_reaps_without_a_second_terminal_event() {
    use std::{process::Command, sync::Arc, thread, time::Duration};
    for exit in [0, 9] {
        let dir =
            std::env::temp_dir().join(format!("nit-protocol-exit-{}-{exit}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let gate = dir.join("exit-gate");
        let _ = std::fs::remove_file(&gate);
        let output = dir.join("last-message");
        let mut cmd = Command::new("sh");
        cmd.current_dir(&dir).args([
            "-c",
            r#"
cat >/dev/null
echo '{"type":"thread.started","thread_id":"session"}'
echo '{"type":"item.started","item":{"id":"a","type":"command_execution","command":"private"}}'
echo '{"type":"item.started","item":{"id":"b","type":"mcp_tool_call","tool":"private"}}'
echo '{"type":"item.completed","item":{"id":"b","type":"mcp_tool_call","result":"private"}}'
echo '{"type":"item.completed","item":{"id":"a","type":"command_execution","status":"failed"}}'
echo '{"type":"item.delta","item":{"type":"agent_message","phase":"commentary","text":"partial"}}'
echo '{"type":"item.completed","item":{"type":"reasoning","text":"private"}}'
echo '{"type":"item.completed","item":{"type":"agent_message","phase":"commentary","text":"Checking tests."}}'
echo '{"type":"item.completed","item":{"type":"file_change","status":"completed","changes":[{"path":"code.rs","kind":"add"}]}}'
echo '{"type":"item.completed","item":{"type":"agent_message","text":"Provider answer"}}'
echo '{"type":"turn.completed","usage":{"input_tokens":5,"output_tokens":3}}'
i=0
while [ ! -e exit-gate ] && [ "$i" -lt 120 ]; do sleep 0.05; i=$((i+1)); done
exit "$1"
"#,
            "shim",
            &exit.to_string(),
        ]);
        let (tx, rx) = crossbeam_channel::unbounded();
        let worker = thread::spawn(move || {
            super::run_exec_command(
                cmd,
                &crate::verification::TurnProof::default().events(tx.clone()),
                1,
                "codex".into(),
                None,
                Some("session".into()),
                "question".into(),
                output,
                Arc::new(super::ExecStop::default()),
                Instant::now(),
            )
        });
        let mut hints = Vec::new();
        let mut updates = Vec::new();
        loop {
            match rx
                .recv_timeout(Duration::from_secs(3))
                .expect("provider reply must be available before exit gate opens")
            {
                AgentBusEvent::TurnStage { stage, .. } => updates.push(stage),
                AgentBusEvent::TurnProgress { message, .. } => updates.push(message),
                AgentBusEvent::VerificationHints { turn } => hints.extend(turn.paths),
                AgentBusEvent::FileWrite { .. } => panic!("exec must not claim files"),
                AgentBusEvent::TurnCompleted {
                    message,
                    thread_id,
                    token_count,
                    ..
                } => {
                    assert_eq!(
                        updates,
                        [
                            "Running a command",
                            "Using a tool",
                            "Running a command",
                            "Working",
                            "Checking tests."
                        ]
                    );
                    assert_eq!(hints, [dir.canonicalize().unwrap().join("code.rs")]);
                    assert_eq!(message, "Provider answer");
                    assert_eq!(thread_id.as_deref(), Some("session"));
                    assert_eq!(token_count.unwrap().total_tokens, 8);
                    break;
                }
                AgentBusEvent::TurnFailed { message, .. } => panic!("{message}"),
                _ => {}
            }
        }
        assert!(!worker.is_finished());
        std::fs::write(&gate, []).unwrap();
        worker.join().unwrap();
        let after = rx.try_iter().collect::<Vec<_>>();
        assert!(!after.iter().any(|e| matches!(
            e,
            AgentBusEvent::TurnCompleted { .. } | AgentBusEvent::TurnFailed { .. }
        )));
        if exit != 0 {
            assert!(after.iter().any(|e|matches!(e,AgentBusEvent::DiagnosticAppend {event} if event.severity==nit_core::AgentAlertSeverity::Warn)));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn exec_rejects_unrelated_and_late_replies_including_the_last_message_file() {
    use std::{process::Command, sync::Arc};
    for prefix in [
        r#"{"type":"thread.started","thread_id":"wrong"}"#,
        r#"{"type":"thread.started","thread_id":"original"}
{"type":"event_msg","payload":{"type":"turn.failed","message":"provider failed"}}"#,
        r#"{"type":"thread.started","thread_id":"original"}
{"type":"turn.cancelled"}"#,
        r#"{"type":"thread.started","thread_id":"original"}
{"type":"turn.completed","status":"interrupted"}"#,
    ] {
        let root = tempfile::tempdir().unwrap();
        let mut cmd = Command::new("sh");
        cmd.current_dir(root.path()).args(["-c", r#"
printf '%s\n' "$1"
echo '{"type":"item.completed","item":{"type":"file_change","status":"completed","changes":[{"path":"late.rs"}]}}'
echo '{"type":"item.completed","item":{"type":"agent_message","text":"Unrelated answer"}}'
echo '{"type":"turn.completed"}'
echo 'Stale answer' > last-message
"#, "fixture", prefix]);
        let (tx, rx) = crossbeam_channel::unbounded();
        super::run_exec_command(
            cmd,
            &crate::verification::TurnProof::default().events(tx),
            1,
            "codex".into(),
            Some("mission".into()),
            Some("original".into()),
            "resume".into(),
            root.path().join("last-message"),
            Arc::new(super::ExecStop::default()),
            Instant::now(),
        );
        let mut failures = 0;
        for event in rx.try_iter() {
            match event {
                AgentBusEvent::FileWrite { .. } | AgentBusEvent::TurnCompleted { .. } => {
                    panic!("late event accepted after {prefix}")
                }
                AgentBusEvent::TurnFailed { thread_id, .. } => {
                    failures += 1;
                    assert_eq!(thread_id.as_deref(), Some("original"));
                }
                _ => {}
            }
        }
        assert_eq!(failures, 1, "{prefix}");
    }
}

#[cfg(unix)]
#[test]
fn exec_falls_back_to_last_message_and_honors_failures_and_cancellation() {
    use std::{process::Command, sync::Arc};
    for (case, script, expected_success) in [
        (
            "legacy",
            "cat >/dev/null; echo 'Legacy document' > last-message",
            true,
        ),
        (
            "protocol-failure",
            r#"cat >/dev/null; echo 'Partial' > last-message; echo '{"type":"turn.failed","error":{"message":"provider failed"}}'"#,
            false,
        ),
        (
            "terminal-error",
            r#"cat >/dev/null; echo 'Partial' > last-message; echo '{"type":"turn.completed","error":{"message":"provider failed"}}'"#,
            false,
        ),
        (
            "exit-failure",
            "cat >/dev/null; echo 'provider unavailable' >&2; exit 1",
            false,
        ),
        ("cancel", "cat >/dev/null; sleep 0.3", false),
    ] {
        let root = tempfile::tempdir().unwrap();
        let mut command = Command::new("sh");
        command.current_dir(root.path()).args(["-c", script]);
        let stop = Arc::new(super::ExecStop::default());
        stop.cancelled
            .store(case == "cancel", std::sync::atomic::Ordering::Release);
        let (tx, rx) = crossbeam_channel::unbounded();
        super::run_exec_command(
            command,
            &crate::verification::TurnProof::default().events(tx.clone()),
            1,
            "codex".into(),
            None,
            None,
            "prompt".into(),
            root.path().join("last-message"),
            stop,
            Instant::now(),
        );
        drop(tx);
        let terminal: Vec<_> = rx
            .into_iter()
            .filter(|e| {
                matches!(
                    e,
                    AgentBusEvent::TurnCompleted { .. } | AgentBusEvent::TurnFailed { .. }
                )
            })
            .collect();
        assert_eq!(terminal.len(), 1, "{case}");
        match &terminal[0] {
            AgentBusEvent::TurnCompleted { message, .. } => {
                assert!(expected_success);
                assert_eq!(message, "Legacy document");
            }
            AgentBusEvent::TurnFailed { message, .. } => {
                assert!(!expected_success);
                if case == "cancel" {
                    assert_eq!(message, nit_core::OPERATOR_CANCEL_TURN_MESSAGE);
                }
            }
            _ => unreachable!(),
        }
    }
}

#[cfg(unix)]
#[test]
fn exec_resumes_same_lane_while_previous_cli_is_still_draining() {
    use std::{thread, time::Duration};
    let dir = tempfile::tempdir().unwrap();
    let cli = dir.path().join("codex");
    std::fs::write(
        &cli,
        r#"#!/bin/sh
prompt=$(cat)
if [ "$prompt" = second ]; then
    case " $* " in *" resume "*" saved-session "*) ;; *) echo 'missing resume ID' >&2; exit 1;; esac
fi
echo '{"type":"thread.started","thread_id":"saved-session"}'
printf '{"type":"item.completed","item":{"type":"agent_message","text":"%s"}}\n' "$prompt"
echo '{"type":"turn.completed","usage":{"input_tokens":2}}'
if [ "$prompt" = first ]; then
    i=0
    while [ ! -e exit-gate ] && [ "$i" -lt 100 ]; do sleep 0.05; i=$((i+1)); done
    echo '{"type":"tool.started"}'
    echo '{"type":"token_count","info":{"context_window":500,"total_tokens":450}}'
    echo 'old CLI cleanup' >&2
fi
"#,
    )
    .unwrap();
    let (request, cmds) = mpsc::channel();
    let (events, rx) = crossbeam_channel::unbounded();
    let runner = thread::spawn(move || {
        super::runner_loop_exec(
            cmds,
            events,
            CodexRunnerConfig {
                executable: Some("/bin/sh".into()),
                fixture_script: Some(cli),
                max_parallel_turns: 1,
                ..custom_config()
            },
        )
    });
    for (prompt, resume) in [("first", None), ("second", Some("saved-session"))] {
        request
            .send(super::CodexCommand::RunTurn {
                model: "codex".into(),
                cwd: dir.path().to_owned(),
                mission_id: None,
                resume_thread_id: resume.map(str::to_owned),
                persist_session: true,
                reasoning_effort: None,
                prompt: prompt.into(),
                read_only: true,
                workspace_edits: false,
                auto: None,
            })
            .unwrap();
        loop {
            match rx
                .recv_timeout(Duration::from_secs(3))
                .expect("next turn must run before the old exit gate opens")
            {
                AgentBusEvent::TurnCompleted {
                    message, thread_id, ..
                } => {
                    assert_eq!(message, prompt);
                    assert_eq!(thread_id.as_deref(), Some("saved-session"));
                    break;
                }
                AgentBusEvent::TurnFailed { message, .. } => panic!("{message}"),
                _ => {}
            }
        }
    }
    std::fs::write(dir.path().join("exit-gate"), []).unwrap();
    let mut stale = false;
    while let Ok(event) = rx.recv_timeout(Duration::from_millis(400)) {
        if matches!(
            event,
            AgentBusEvent::TokenCount { .. }
                | AgentBusEvent::TurnStage { .. }
                | AgentBusEvent::TurnLog { .. }
                | AgentBusEvent::TurnFailed { .. }
                | AgentBusEvent::TurnCompleted { .. }
                | AgentBusEvent::McpStatus { .. }
        ) {
            stale = true;
        }
    }
    request.send(super::CodexCommand::Shutdown).unwrap();
    runner.join().unwrap();
    assert!(
        !stale,
        "finished worker changed the lane after the next reply"
    );
}

#[cfg(unix)]
#[test]
fn finished_or_failed_cli_releases_worker_while_descendant_holds_streams() {
    use std::{process::Command, sync::Arc, thread, time::Duration};
    for status in [0, 1] {
        let root = tempfile::tempdir().unwrap();
        let mut cmd = Command::new("sh");
        cmd.current_dir(root.path()).args([
            "-c",
            r#"
cat >/dev/null
sleep 20 &
echo "$!" > descendant
echo '{"type":"thread.started","thread_id":"session"}'
echo '{"type":"item.completed","item":{"type":"agent_message","text":"Done"}}'
if [ "$1" = 0 ]; then echo '{"type":"turn.completed"}'; fi
exit "$1"
"#,
            "shim",
            &status.to_string(),
        ]);
        let (tx, rx) = crossbeam_channel::unbounded();
        let (done, finished) = mpsc::channel();
        let file = root.path().join("last");
        let worker = thread::spawn(move || {
            super::run_exec_command(
                cmd,
                &crate::verification::TurnProof::default().events(tx.clone()),
                1,
                "codex".into(),
                None,
                None,
                String::new(),
                file,
                Arc::new(super::ExecStop::default()),
                Instant::now(),
            );
            done.send(()).unwrap();
        });
        let released = finished.recv_timeout(Duration::from_secs(2)).is_ok();
        let pid = std::fs::read_to_string(root.path().join("descendant")).unwrap();
        let _ = Command::new("kill").arg(pid.trim()).status();
        worker.join().unwrap();
        assert!(released, "inherited streams retained an execution worker");
        assert_eq!(
            rx.try_iter()
                .filter(|event| match event {
                    AgentBusEvent::TurnCompleted { .. } => status == 0,
                    AgentBusEvent::TurnFailed { .. } => status != 0,
                    _ => false,
                })
                .count(),
            1
        );
    }
}

#[cfg(unix)]
#[test]
fn cancellation_does_not_wait_for_exec_prompt_reader() {
    use std::{
        process::Command,
        sync::{atomic::Ordering, Arc},
        thread,
        time::Duration,
    };
    let root = tempfile::tempdir().unwrap();
    let (tx, rx) = crossbeam_channel::unbounded();
    let stop = Arc::new(super::ExecStop::default());
    let cancel = stop.clone();
    let cwd = root.path().to_owned();
    let task = thread::spawn(move || {
        let mut cmd = Command::new("/bin/sh");
        cmd.current_dir(&cwd)
            .args(["-c", ": > ready; exec sleep 6"]);
        super::run_exec_command(
            cmd,
            &crate::verification::TurnProof::default().events(tx.clone()),
            1,
            "codex".into(),
            None,
            None,
            "x".repeat(2 * 1024 * 1024),
            cwd.join("last-message"),
            cancel,
            Instant::now(),
        );
    });
    let until = Instant::now() + Duration::from_secs(3);
    while !root.path().join("ready").exists() {
        assert!(Instant::now() < until, "fixture did not start");
        thread::sleep(Duration::from_millis(10));
    }
    assert!(matches!(
        rx.recv_timeout(Duration::from_secs(3)).unwrap(),
        AgentBusEvent::McpStatus { status }
            if status.state == nit_core::McpConnectionState::Connected
                && status.latency_ms.is_none() && status.last_error.is_none()
    ));
    stop.cancelled.store(true, Ordering::Release);
    let terminal = rx
        .recv_timeout(Duration::from_secs(3))
        .expect("cancel blocked by stdin");
    assert!(
        matches!(terminal, AgentBusEvent::TurnFailed {message, ..} if message == nit_core::OPERATOR_CANCEL_TURN_MESSAGE)
    );
    task.join().unwrap();
}

#[cfg(unix)]
#[test]
fn mcp_cancellation_targets_live_requests_and_keeps_the_server_usable() {
    use super::{CodexCommand, CodexRunner, CodexRuntimeMode};
    use std::{fs, time::Duration};

    let dir = tempfile::tempdir().unwrap();
    let executable = dir.path().join("codex");
    fs::write(
        &executable,
        r#"#!/bin/sh
set -eu
case "$1" in
    help) exit 0 ;;
    mcp-server) ;;
    *) exit 1 ;;
esac
read -r init
echo '{"id":1,"result":{}}'
read -r initialized
read -r tools
echo '{"id":2,"result":{"tools":[{"name":"codex"},{"name":"codex-reply"}]}}'
record() {
    IFS= read -r line
    printf '%s\n' "$line" >> "$0.wire"
}
# Hold both calls until the cancellation arrives, then race a late reply.
record
record
record
echo '{"id":3,"result":{"threadId":"old","content":"late"}}'
echo '{"id":4,"result":{"threadId":"sibling","content":"done"}}'
# Hold two more calls for CancelAll and wait for a fresh request.
record
record
record
record
record
echo '{"id":7,"result":{"threadId":"fresh","content":"ready"}}'
# A delayed reply with the current RPC ID still belongs to the wrong thread.
record
echo '{"id":8,"result":{"structuredContent":{"threadId":"old","content":"unrelated"}}}'
record
echo '{"id":9,"result":{"threadId":"fresh","content":"resumed"}}'
read -r next
"#,
    )
    .unwrap();
    let config = CodexRunnerConfig {
        executable: Some("/bin/sh".into()),
        fixture_script: Some(executable),
        ..custom_config()
    };
    let runner = CodexRunner::spawn(CodexRuntimeMode::Auto, config, None);
    let deadline = Instant::now() + Duration::from_secs(5);
    let next_turn_event = || loop {
        let event = runner
            .events
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("MCP server waiting for a call or cancellation");
        match event {
            AgentBusEvent::TurnStarted { .. }
            | AgentBusEvent::TurnCompleted { .. }
            | AgentBusEvent::TurnFailed { .. } => return event,
            _ => {}
        }
    };
    let submit = |agent: &str, resume: Option<&str>| {
        assert!(runner.send(CodexCommand::RunTurn {
            model: agent.into(),
            cwd: dir.path().to_owned(),
            mission_id: Some(format!("mission-{agent}")),
            resume_thread_id: resume.map(str::to_owned),
            persist_session: true,
            reasoning_effort: None,
            prompt: agent.into(),
            read_only: false,
            workspace_edits: false,
            auto: None,
        }));
        assert!(
            matches!(next_turn_event(), AgentBusEvent::TurnStarted { agent_id, .. } if agent_id == agent)
        );
    };
    let start = |agent: &str| submit(agent, None);
    let cancelled = || match next_turn_event() {
        AgentBusEvent::TurnFailed {
            agent_id,
            mission_id,
            message,
            ..
        } => {
            assert_eq!(mission_id, Some(format!("mission-{agent_id}")));
            assert_eq!(message, nit_core::OPERATOR_CANCEL_TURN_MESSAGE);
            agent_id
        }
        event => panic!("expected cancellation, got {event:?}"),
    };

    start("target");
    start("sibling");
    assert!(runner.send(CodexCommand::CancelTurn {
        agent_id: "target".into(),
    }));
    assert_eq!(cancelled(), "target");
    assert!(
        matches!(next_turn_event(), AgentBusEvent::TurnCompleted { agent_id, message, .. }
        if agent_id == "sibling" && message == "done")
    );

    start("target");
    start("sibling");
    assert!(runner.send(CodexCommand::CancelAll));
    let mut cancelled_agents = [cancelled(), cancelled()];
    cancelled_agents.sort();
    assert_eq!(cancelled_agents, ["sibling", "target"]);
    start("fresh");
    assert!(
        matches!(next_turn_event(), AgentBusEvent::TurnCompleted { agent_id, message, .. }
        if agent_id == "fresh" && message == "ready")
    );
    submit("fresh", Some("fresh"));
    assert!(
        matches!(next_turn_event(), AgentBusEvent::TurnFailed { thread_id, message, .. }
        if thread_id.as_deref() == Some("fresh") && message.contains("thread"))
    );
    submit("fresh", Some("fresh"));
    assert!(
        matches!(next_turn_event(), AgentBusEvent::TurnCompleted { thread_id, message, .. }
        if thread_id.as_deref() == Some("fresh") && message == "resumed")
    );

    let wire: Vec<serde_json::Value> = fs::read_to_string(dir.path().join("codex.wire"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let call_id = |i: usize, agent: &str| {
        assert_eq!(wire[i]["method"], "tools/call");
        assert_eq!(wire[i]["params"]["arguments"]["model"], agent);
        wire[i]["id"].as_u64().unwrap()
    };
    let cancelled_id = |i: usize| {
        assert_eq!(wire[i]["jsonrpc"], "2.0");
        assert_eq!(wire[i]["method"], "notifications/cancelled");
        assert!(wire[i].get("id").is_none());
        wire[i]["params"]["requestId"].as_u64().unwrap()
    };
    assert_eq!(cancelled_id(2), call_id(0, "target"));
    call_id(1, "sibling");
    let mut ids = [cancelled_id(5), cancelled_id(6)];
    ids.sort();
    assert_eq!(ids, [call_id(3, "target"), call_id(4, "sibling")]);
    call_id(7, "fresh");
    for request in &wire[8..10] {
        assert_eq!(request["params"]["name"], "codex-reply");
        assert_eq!(request["params"]["arguments"]["threadId"], "fresh");
    }
}

#[cfg(unix)]
#[test]
fn mcp_write_failure_retires_all_calls_and_releases_queued_agent() {
    exercise_mcp_broken_pipe(None);
}

#[cfg(unix)]
#[test]
fn mcp_failed_stop_retires_siblings_and_only_runs_unsent_untargeted_work() {
    exercise_mcp_broken_pipe(Some(super::CodexCommand::CancelTurn {
        agent_id: "writer".into(),
    }));
}

#[cfg(unix)]
#[test]
fn mcp_failed_group_stop_keeps_entire_requested_scope() {
    exercise_mcp_broken_pipe(Some(super::CodexCommand::CancelTurns {
        agent_ids: [
            "writer".into(),
            "reviewer#mp-pane-01#shadow-01-judge".into(),
        ]
        .into(),
    }));
}

#[cfg(unix)]
#[test]
fn mcp_failed_stop_all_releases_all_slots_without_replaying_work() {
    exercise_mcp_broken_pipe(Some(super::CodexCommand::CancelAll));
}

#[cfg(unix)]
fn exercise_mcp_broken_pipe(cancel: Option<super::CodexCommand>) {
    use super::{CodexCommand, CodexRunner, CodexRuntimeMode};
    use std::{fs, time::Duration};

    let dir = tempfile::tempdir().unwrap();
    let executable = dir.path().join("codex");
    fs::write(
        &executable,
        r#"#!/bin/sh
set -eu
case "$1" in
    help) exit 0 ;;
    mcp-server) ;;
    *) exit 1 ;;
esac
read -r init
echo '{"id":1,"result":{}}'
read -r initialized
read -r tools
echo '{"id":2,"result":{"tools":[{"name":"codex"},{"name":"codex-reply"}]}}'
read -r first
if [ -f "$0.closed" ]; then
    printf '%s\n' "$first" > "$0.fresh"
    echo '{"id":3,"result":{"threadId":"new","content":"recovered"}}'
    read -r next
    exit
fi
echo '{"id":3,"result":{"threadId":"saved","content":"seeded"}}'
read -r resumed
read -r sibling
# Keep stdout, stderr and the child alive. The notification is a barrier:
# the next call must hit the broken input pipe, never an exit or EOF.
exec 0<&-
: > "$0.closed"
echo '{"method":"codex/event","params":{"_meta":{"requestId":4},"msg":{"type":"token_count","info":{"total_token_usage":{"total_tokens":123},"model_context_window":1000}}}}'
exec sleep 30
"#,
    )
    .unwrap();
    let config = CodexRunnerConfig {
        executable: Some("/bin/sh".into()),
        fixture_script: Some(executable),
        max_parallel_turns: 3,
        ..custom_config()
    };
    let runner = CodexRunner::spawn(CodexRuntimeMode::Mcp, config, None);
    let send = |agent: &str, prompt: &str| {
        assert!(runner.send(CodexCommand::RunTurn {
            model: agent.into(),
            cwd: dir.path().to_owned(),
            mission_id: Some(prompt.into()),
            resume_thread_id: (prompt == "resumed").then(|| "saved".into()),
            persist_session: true,
            reasoning_effort: None,
            prompt: prompt.into(),
            read_only: false,
            workspace_edits: false,
            auto: None,
        }));
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    let next = |phase: &str| {
        runner
            .events
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap_or_else(|err| panic!("MCP stalled waiting for {phase}: {err}"))
    };
    send("writer", "seed");
    loop {
        match next("the seed reply") {
            AgentBusEvent::TurnCompleted { message, .. } => {
                assert_eq!(message, "seeded");
                break;
            }
            AgentBusEvent::TurnFailed { message, .. } => panic!("{message}"),
            _ => {}
        }
    }
    // Group stop also targets a hidden shadow worker in a second pane.
    let (reviewer, owner) = if matches!(cancel, Some(CodexCommand::CancelTurns { .. })) {
        ("reviewer#mp-pane-01#shadow-01-judge", "reviewer#mp-pane-01")
    } else {
        ("reviewer", "reviewer")
    };
    send("writer", "resumed");
    send(reviewer, "sibling");
    loop {
        match next("the closed-pipe notification") {
            AgentBusEvent::TokenCount { agent_id, .. } if agent_id == "writer" => break,
            AgentBusEvent::TurnFailed { message, .. } => panic!("{message}"),
            _ => {}
        }
    }
    let stopping = cancel.is_some();
    let stop_reviewer = matches!(
        cancel,
        Some(CodexCommand::CancelTurns { .. } | CodexCommand::CancelAll)
    );
    if let Some(command) = cancel {
        send("writer", "drop");
        send(reviewer, if stop_reviewer { "drop_peer" } else { "fresh" });
        assert!(runner.send(command));
        if stop_reviewer {
            // A new submission after the stop must still work.
            send(reviewer, "fresh");
        }
    } else {
        send("writer", "fresh");
        send("tester", "trigger");
    }
    // Skip the reconnect delay without cancelling outstanding calls.
    assert!(runner.send(CodexCommand::McpStart));
    let mut failed = Vec::new();
    let mut warnings = Vec::new();
    let mut errors = 0;
    loop {
        match next("the replacement server reply") {
            AgentBusEvent::TurnFailed {
                agent_id,
                mission_id,
                thread_id,
                token_count,
                message,
            } => {
                let mission = mission_id.unwrap();
                match mission.as_str() {
                    "trigger" if !stopping => {
                        assert_eq!(agent_id, "tester");
                        assert!(
                            message.starts_with("Failed to write to MCP stdin"),
                            "{message}"
                        );
                    }
                    "resumed" => {
                        assert_eq!(agent_id, "writer");
                        assert_eq!(thread_id.as_deref(), Some("saved"));
                        assert_eq!(token_count.unwrap().total_tokens, 123);
                    }
                    "sibling" => {
                        assert_eq!(agent_id, reviewer);
                        if stopping && !stop_reviewer {
                            assert_eq!(message, super::MCP_STOP_CONNECTION_LOST);
                        }
                    }
                    "drop" | "drop_peer" if stopping => {
                        assert!(token_count.is_none() && thread_id.is_none());
                    }
                    _ => panic!("unexpected failure of {mission}"),
                }
                assert_eq!(
                    message == nit_core::OPERATOR_CANCEL_TURN_MESSAGE,
                    stopping && (mission != "sibling" || stop_reviewer)
                );
                failed.push(mission);
            }
            AgentBusEvent::MessageAppend { message } => {
                assert_eq!(
                    message.kind.as_deref(),
                    Some(crate::swarm::SYSTEM_ALERT_KIND)
                );
                assert!(message.text.contains("Remote work may continue"));
                if message.mission_id.as_deref() == Some("sibling") {
                    assert_eq!(message.agent_id.as_deref(), Some(owner));
                    assert!(message.text.contains(reviewer));
                }
                warnings.push(message.mission_id.unwrap());
            }
            AgentBusEvent::McpStatus { status }
                if status.state == nit_core::McpConnectionState::Error =>
            {
                errors += 1;
                if stopping {
                    assert_eq!(
                        status.last_error.as_deref(),
                        Some(super::MCP_STOP_UNDELIVERED)
                    );
                }
            }
            AgentBusEvent::McpStatus { status }
                if status.state == nit_core::McpConnectionState::Connecting =>
            {
                assert_eq!(errors, 1);
                assert_eq!(failed.len(), if stop_reviewer { 4 } else { 3 });
            }
            AgentBusEvent::TurnCompleted {
                agent_id,
                mission_id,
                message,
                ..
            } => {
                assert_eq!(agent_id, if stopping { reviewer } else { "writer" });
                assert_eq!(mission_id.as_deref(), Some("fresh"));
                assert_eq!(message, "recovered");
                break;
            }
            _ => {}
        }
    }
    assert_eq!(errors, 1);
    failed.sort();
    warnings.sort();
    if stop_reviewer {
        assert_eq!(failed, ["drop", "drop_peer", "resumed", "sibling"]);
        assert_eq!(warnings, ["resumed", "sibling"]);
    } else if stopping {
        assert_eq!(failed, ["drop", "resumed", "sibling"]);
        assert_eq!(warnings, ["resumed"]);
    } else {
        assert_eq!(failed, ["resumed", "sibling", "trigger"]);
        assert!(warnings.is_empty());
    }
    let call: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(dir.path().join("codex.fresh")).unwrap()).unwrap();
    assert_eq!(call["params"]["arguments"]["prompt"], "fresh");
}

#[cfg(unix)]
#[test]
fn mcp_startup_failure_finishes_waiters_and_reconnect_only_runs_fresh_turns() {
    use super::{CodexCommand, CodexRunner, CodexRuntimeMode};
    use std::{fs, time::Duration};

    let dir = tempfile::tempdir().unwrap();
    let executable = dir.path().join("codex");
    fs::write(
        &executable,
        r#"#!/bin/sh
set -eu
case "$1" in
    help) exit 0 ;;
    mcp-server) ;;
    *) exit 1 ;;
esac
read -r init
if [ ! -f "$0.failed" ]; then
    while [ ! -f "$0.release" ]; do sleep 0.01; done
    : > "$0.failed"
    echo '{"id":1,"error":{"message":"fixture unavailable"}}'
    exit 1
fi
while [ ! -f "$0.ready" ]; do sleep 0.01; done
echo '{"id":1,"result":{}}'
read -r initialized
read -r tools
echo '{"id":2,"result":{"tools":[{"name":"codex"},{"name":"codex-reply"}]}}'
read -r call
echo '{"id":3,"result":{"threadId":"fresh","content":"reconnected"}}'
read -r next
"#,
    )
    .unwrap();
    let config = CodexRunnerConfig {
        executable: Some("/bin/sh".into()),
        fixture_script: Some(executable),
        ..custom_config()
    };
    let runner = CodexRunner::spawn(CodexRuntimeMode::Auto, config, None);
    let turn = |agent: &str| CodexCommand::RunTurn {
        model: agent.into(),
        cwd: dir.path().to_owned(),
        mission_id: Some(format!("mission-{agent}")),
        resume_thread_id: Some(format!("thread-{agent}")),
        persist_session: true,
        reasoning_effort: None,
        prompt: "write".into(),
        read_only: false,
        workspace_edits: false,
        auto: None,
    };
    assert!(runner.send(turn("writer")));
    assert!(runner.send(turn("cancelled")));
    assert!(runner.send(CodexCommand::CancelTurn {
        agent_id: "cancelled".into(),
    }));
    assert!(runner.send(turn("waiting")));
    fs::write(dir.path().join("codex.release"), "").unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    let next_event = || {
        runner
            .events
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("MCP left a turn pending")
    };
    let mut failed = Vec::new();
    while failed.len() < 3 {
        match next_event() {
            AgentBusEvent::TurnFailed {
                agent_id,
                mission_id,
                thread_id,
                message,
                ..
            } => {
                assert_eq!(mission_id, Some(format!("mission-{agent_id}")));
                if agent_id == "cancelled" {
                    assert_eq!(message, nit_core::OPERATOR_CANCEL_TURN_MESSAGE);
                } else {
                    assert_eq!(thread_id, Some(format!("thread-{agent_id}")));
                    assert!(message.contains("initialization failed"), "{message}");
                    assert!(!message.contains("fixture unavailable"));
                }
                failed.push(agent_id);
            }
            AgentBusEvent::McpStatus { status } => {
                assert!(!status
                    .last_error
                    .unwrap_or_default()
                    .contains("fixture unavailable"));
            }
            AgentBusEvent::TurnStarted { .. } | AgentBusEvent::TurnCompleted { .. } => {
                panic!("turn dispatched despite failed MCP startup")
            }
            _ => {}
        }
    }
    failed.sort();
    assert_eq!(failed, ["cancelled", "waiting", "writer"]);
    // Stopping MCP clears thread context for both waiting and new turns.
    assert!(runner.send(turn("queued")));
    assert!(runner.send(CodexCommand::McpStop));
    assert!(runner.send(turn("stopped")));
    for expected in ["queued", "stopped"] {
        loop {
            match next_event() {
                AgentBusEvent::TurnFailed {
                    agent_id,
                    thread_id,
                    ..
                } => {
                    assert_eq!(agent_id, expected);
                    assert_eq!(thread_id, None);
                    break;
                }
                AgentBusEvent::McpStatus { .. } => {}
                event => panic!("unexpected event after stop: {event:?}"),
            }
        }
    }
    assert!(runner.send(CodexCommand::McpReconnect));
    assert!(runner.send(turn("cancel-before-start")));
    assert!(runner.send(CodexCommand::CancelTurn {
        agent_id: "cancel-before-start".into(),
    }));
    assert!(runner.send(turn("fresh")));
    fs::write(dir.path().join("codex.ready"), "").unwrap();
    let mut cancelled = false;
    loop {
        match next_event() {
            AgentBusEvent::TurnFailed {
                agent_id, message, ..
            } => {
                assert!(!cancelled);
                assert_eq!(agent_id, "cancel-before-start");
                assert_eq!(message, nit_core::OPERATOR_CANCEL_TURN_MESSAGE);
                cancelled = true;
            }
            AgentBusEvent::TurnStarted { agent_id, .. } => {
                assert!(cancelled);
                assert_eq!(agent_id, "fresh");
            }
            AgentBusEvent::TurnCompleted {
                agent_id, message, ..
            } => {
                assert_eq!(agent_id, "fresh");
                assert!(cancelled);
                assert_eq!(message, "reconnected");
                break;
            }
            _ => {}
        }
    }
}

#[test]
fn provider_progress_is_bounded_and_never_copies_tool_fields() {
    let (tx, rx) = crossbeam_channel::unbounded();
    for item in [
        json!({"type":"agent_message","phase":"commentary","text":"   "}),
        json!({"type":"agent_message","phase":null,"text":"unknown"}),
        json!({"type":"agent_message","phase":"final_answer","text":"answer"}),
        json!({"type":"reasoning","phase":"commentary","text":"private"}),
        json!({"type":"mcp_tool_call","phase":"commentary","text":"private"}),
        json!({"type":"agent_message","phase":"commentary","text":"é".repeat(600)}),
    ] {
        super::publish_commentary(&tx, "coder", None, &item, "agent_message");
    }
    assert!(matches!(
        rx.try_recv().unwrap(),
        AgentBusEvent::TurnProgress { agent_id, mission_id: None, message }
            if agent_id == "coder" && message == "é".repeat(600)
    ));
    assert!(rx.try_recv().is_err());
    let huge = json!({"type":"agent_message","phase":"commentary","text":"風".repeat(10000)});
    super::publish_commentary(&tx, "coder", None, &huge, "agent_message");
    assert!(
        matches!(rx.try_recv().unwrap(), AgentBusEvent::TurnProgress { message, .. }
        if message.len() <= 16 * 1024 && message.ends_with("[Update exceeds 16 KiB]"))
    );
    for (kind, stage) in [
        ("fileChange", Some("Editing files")),
        ("commandExecution", Some("Running a command")),
        ("mcpToolCall", Some("Using a tool")),
        ("reasoning", None),
        ("private", None),
    ] {
        let item = json!({"type":kind,"tool":"private","command":"private","title":"private"});
        assert_eq!(super::started_item_stage(&item), stage);
    }
}

#[test]
fn exec_tool_completions_do_not_clear_newer_work_or_update_a_closed_turn() {
    let mut reply = super::jsonl::ExecReply::default();
    let mut stages = super::ToolStages::default();
    let mut displayed = Vec::new();
    for value in [
        json!({"type":"thread.started","thread_id":"expected"}),
        json!({"type":"turn.started"}),
        json!({"type":"item.started","item":{"id":"a","type":"command_execution"}}),
        json!({"type":"turn.started"}),
        json!({"type":"item.started","item":{"id":"b","type":"file_change"}}),
        json!({"type":"item.completed","item":{"id":"a","type":"command_execution"}}),
        json!({"type":"item.completed","item":{"id":"b","type":"file_change"}}),
        json!({"type":"turn.failed"}),
        json!({"type":"item.started","item":{"id":"late","type":"command_execution"}}),
    ] {
        assert!(reply.observe(&value, Some("expected")).is_none());
        if let Some((kind, item)) = reply.live_item(&value) {
            displayed.extend(stages.observe(kind, item));
        }
    }
    assert_eq!(
        displayed,
        [
            "Turn started",
            "Running a command",
            "Editing files",
            "Working"
        ]
    );
}

#[cfg(unix)]
#[test]
fn a_failed_help_probe_is_never_mcp_support() {
    use std::{fs, process::Stdio, sync::atomic::AtomicBool, time::Duration};

    let dir = tempfile::tempdir().unwrap();
    let executable = dir.path().join("codex");
    let config = CodexRunnerConfig {
        executable: Some(executable.clone()),
        ..custom_config()
    };
    let stopping = AtomicBool::new(false);
    assert!(super::mcp_unavailable_reason(&config, &stopping)
        .unwrap()
        .contains("could not start"));
    // Keep the executable stable while changing the fixture between probes.
    let config = CodexRunnerConfig {
        executable: Some("/bin/sh".into()),
        fixture_script: Some(executable.clone()),
        ..config
    };
    for (script, reason) in [
        ("exit 2", Some("no mcp-server")),
        ("echo private >&2; exit 1", Some("failed")),
        ("exit 0", None),
    ] {
        fs::write(&executable, script).unwrap();
        let actual = super::mcp_unavailable_reason(&config, &stopping);
        if let Some(reason) = reason {
            let message = actual.unwrap();
            assert!(
                message.contains(reason) && !message.contains("private"),
                "{message}"
            );
        } else {
            assert!(actual.is_none());
        }
    }
    fs::write(&executable, "exec /bin/sleep 10").unwrap();
    let result = super::probe_help(
        &config,
        "mcp-server",
        Stdio::null(),
        &stopping,
        Duration::from_millis(40),
    );
    assert_eq!(result.unwrap_err(), "timed out");
    let result = super::probe_help(
        &config,
        "app-server",
        Stdio::null(),
        &AtomicBool::new(true),
        Duration::from_secs(5),
    );
    assert_eq!(result.unwrap_err(), "was cancelled");
}

#[test]
fn abort_during_discovery_prevents_dispatch_on_the_process_transport() {
    use super::CodexCommand;
    let dir = tempfile::tempdir().unwrap();
    let config = CodexRunnerConfig {
        executable: Some(dir.path().join("unused")),
        ..custom_config()
    };
    let (tx, commands) = mpsc::channel();
    let (events, rx) = crossbeam_channel::unbounded();
    // Simulate the commands already waiting when the help probe returns.
    tx.send(CodexCommand::RunTurn {
        model: "writer".into(),
        cwd: dir.path().to_owned(),
        mission_id: Some("first".into()),
        resume_thread_id: None,
        persist_session: false,
        reasoning_effort: None,
        prompt: "cancelled draft".into(),
        read_only: true,
        workspace_edits: false,
        auto: None,
    })
    .unwrap();
    tx.send(CodexCommand::CancelTurn {
        agent_id: "writer".into(),
    })
    .unwrap();
    tx.send(CodexCommand::Shutdown).unwrap();
    super::runner_loop_exec(commands, events, config);
    assert!(
        matches!(rx.try_recv().unwrap(), AgentBusEvent::TurnFailed { agent_id, message, .. }
        if agent_id == "writer" && message == nit_core::OPERATOR_CANCEL_TURN_MESSAGE)
    );
    assert!(rx.try_recv().is_err());
}

#[cfg(unix)]
#[test]
fn mcp_bursts_do_not_delay_queued_calls_between_batches() {
    use super::{CodexCommand, CodexRunner, CodexRuntimeMode};
    use std::time::Duration;
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("mcp.py");
    std::fs::write(
        &script,
        r#"
import json, sys
if 'help' in sys.argv:
    sys.exit()
for line in sys.stdin:
    req = json.loads(line)
    method = req['method']
    if method == 'initialized':
        continue
    if method == 'initialize':
        result = {}
    elif method == 'tools/list':
        result = dict(tools=[dict(name='codex'),dict(name='codex-reply')])
    else:
        if req['id'] == 3:
            # A burst spanning 200 drain batches. No more output after the
            # response until the client sends its next queued call.
            sys.stdout.write('{"method":"notice"}\n' * 10000)
        result = dict(threadId='session',content='answer-' + str(req['id']))
    print(json.dumps(dict(id=req['id'],result=result)), flush=True)
"#,
    )
    .unwrap();
    let config = CodexRunnerConfig {
        executable: Some("python3".into()),
        fixture_script: Some(script),
        max_parallel_turns: 1,
        ..custom_config()
    };
    let runner = CodexRunner::spawn(CodexRuntimeMode::Mcp, config, None);
    for prompt in ["first", "second"] {
        assert!(runner.send(CodexCommand::RunTurn {
            model: "writer".into(),
            cwd: dir.path().to_owned(),
            mission_id: Some(prompt.into()),
            resume_thread_id: None,
            persist_session: false,
            reasoning_effort: None,
            prompt: prompt.into(),
            read_only: true,
            workspace_edits: false,
            auto: None,
        }));
    }
    let started = Instant::now();
    let mut deadline = started + Duration::from_secs(10);
    let mut first = true;
    for expected in ["answer-3", "answer-4"] {
        loop {
            match runner
                .events
                .recv_deadline(deadline)
                .expect("MCP burst stalled")
            {
                AgentBusEvent::TurnStarted { .. } if first => {
                    first = false;
                    // Exclude startup. A 30 ms command wait between output
                    // batches alone would add six seconds.
                    deadline = Instant::now() + Duration::from_secs(3);
                }
                AgentBusEvent::TurnCompleted { message, .. } => {
                    assert_eq!(message, expected);
                    break;
                }
                AgentBusEvent::TurnFailed { message, .. } => panic!("{message}"),
                _ => {}
            }
        }
    }
}
