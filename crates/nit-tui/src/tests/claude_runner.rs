use super::*;

#[path = "claude_runner/approvals.rs"]
mod approvals;

fn has_arg(args: &[String], expected: &str) -> bool {
    args.iter().any(|a| a == expected)
}

fn line_with_terminator(prefix: u8, body_len: usize) -> Vec<u8> {
    let mut v = vec![prefix; body_len];
    v.push(b'\n');
    v
}

fn fill_buffer_to_cap(line: &[u8]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(STDOUT_TAIL_CAP_BYTES + 4096);
    while buf.len() + line.len() <= STDOUT_TAIL_CAP_BYTES {
        buf.extend_from_slice(line);
    }
    buf
}

fn lane_with_queue(
    id: &str,
    kind: nit_core::state::AgentLaneKind,
    queue_len: usize,
) -> nit_core::state::AgentLane {
    use nit_core::state::{AgentLane, AgentStatus};
    AgentLane {
        id: id.into(),
        role: id.into(),
        lane: match kind {
            nit_core::state::AgentLaneKind::Claude => "Claude".into(),
            nit_core::state::AgentLaneKind::Codex => "Codex".into(),
            _ => "Lane".into(),
        },
        kind,
        status: AgentStatus::Running,
        heartbeat_age_secs: 0,
        queue_len,
        current_mission: None,
        last_message: String::new(),
        shadow: false,
    }
}

#[test]
fn queue_len_returns_to_zero_after_cancel_all_with_queued_turns() {
    use nit_core::state::{AgentLaneKind, AppState};
    use nit_core::{AgentBusEvent, OPERATOR_CANCEL_TURN_MESSAGE};

    let editor = nit_core::Buffer::from_str("editor", "", None);
    let notes = nit_core::Buffer::from_str("notes", "", None);
    let mut state = AppState::new(std::path::PathBuf::from("."), editor, notes);
    // 3 queue increments from dispatch: 1 active + 2 in the runner-internal
    // queue (assuming max_parallel_turns = 1).
    state
        .agents
        .agents
        .push(lane_with_queue("claude-opus", AgentLaneKind::Claude, 3));
    state.agents.rebuild_agents_index();

    let pending = |lane: &str, mission: &str| super::ClaudeCommand::RunTurn {
        auto: None,
        workspace_edits: false,
        model: lane.into(),
        cwd: ".".into(),
        mission_id: Some(mission.into()),
        resume_session_id: None,
        persist_session: false,
        effort: None,
        prompt: "queued".into(),
        read_only: true,
        max_turns: None,
    };
    let mut queue = std::collections::VecDeque::from([
        pending("claude-opus", "first"),
        pending("other", "unrelated"),
        pending("claude-opus", "second"),
    ]);
    let (tx, rx) = crossbeam_channel::unbounded();
    super::cancel_queued_turns(&mut queue, &tx, Some("other"));
    assert!(
        matches!(rx.try_recv().unwrap(), AgentBusEvent::TurnFailed { agent_id, .. } if agent_id == "other")
    );
    assert_eq!(queue.len(), 2);

    super::cancel_queued_turns(&mut queue, &tx, None);
    super::cancel_queued_turns(&mut queue, &tx, None);
    assert!(queue.is_empty());
    for expected in ["first", "second"] {
        let event = rx.try_recv().unwrap();
        assert!(
            matches!(&event, AgentBusEvent::TurnFailed { agent_id, mission_id: Some(mission), message, .. } if agent_id == "claude-opus" && mission == expected && message == OPERATOR_CANCEL_TURN_MESSAGE)
        );
        event.apply(&mut state);
    }
    assert!(rx.try_recv().is_err());
    assert_eq!(state.agents.agents_get("claude-opus").unwrap().queue_len, 1);
    // The active worker reports its own cancellation when it exits.
    AgentBusEvent::TurnFailed {
        agent_id: "claude-opus".into(),
        mission_id: None,
        thread_id: None,
        token_count: None,
        message: OPERATOR_CANCEL_TURN_MESSAGE.into(),
    }
    .apply(&mut state);

    let agent = state.agents.agents_get("claude-opus").unwrap();
    assert_eq!(agent.queue_len, 0);
}

#[test]
fn test_claude_model_slug_for_agent_id() {
    let cases = [
        ("claude-opus-4-6", "claude-opus-4-6"),
        ("claude-opus-4-6#swarm-mis-001-clone-01", "claude-opus-4-6"),
        ("claude-sonnet-4-6#chat-clone-02", "claude-sonnet-4-6"),
        ("claude-opus-4-6#shadow-01-propose-a", "claude-opus-4-6"),
        ("claude-sonnet-4-6#shadow-07-judge", "claude-sonnet-4-6"),
        // Regression: the original suffix table missed `#mp-pane-` so multipane
        // turns went out with the full id and Claude rejected them. The slug
        // stripper now splits on the FIRST `#`.
        ("claude-haiku-4-5#mp-pane-00", "claude-haiku-4-5"),
        ("claude-opus-4-7#mp-pane-12", "claude-opus-4-7"),
        // Nested multipane → swarm: pane prefix + swarm suffix both peel.
        (
            "claude-opus-4-7#mp-pane-01#swarm-mis-001-clone-01",
            "claude-opus-4-7",
        ),
        (
            "claude-haiku-4-5#mp-pane-03#shadow-07-judge",
            "claude-haiku-4-5",
        ),
    ];
    for (input, expected) in cases {
        assert_eq!(claude_model_slug_for_agent_id(input), expected);
    }
}

#[test]
fn test_extract_session_id() {
    let jsonl =
        br#"{"type":"system","subtype":"init","session_id":"abc-123-def","tools":[],"model":"opus"}
{"type":"assistant","message":"Hello"}
"#;
    assert_eq!(
        extract_session_id_from_jsonl(jsonl),
        Some("abc-123-def".to_string())
    );
}

#[test]
fn test_extract_result_text() {
    let jsonl = br#"{"type":"system","subtype":"init","session_id":"abc"}
{"type":"assistant","message":"working on it..."}
{"type":"result","result":"Here is the answer","usage":{"input_tokens":100,"output_tokens":50}}
"#;
    assert_eq!(
        extract_result_text_from_jsonl(jsonl),
        Some("Here is the answer".to_string())
    );
}

#[test]
fn test_token_count_from_result_event() {
    let value: serde_json::Value = serde_json::json!({
        "type": "result",
        "result": "done",
        "usage": {
            "input_tokens": 100,
            "output_tokens": 50,
            "cache_creation_input_tokens": 9000,
            "cache_read_input_tokens": 6000
        },
        "modelUsage": {
            "claude-opus-4-6": {"contextWindow": 200000, "inputTokens": 100, "outputTokens": 50}
        }
    });
    let count = claude_token_count_from_value(&value).unwrap();
    assert_eq!(count.total_tokens, 100 + 50 + 9000 + 6000);
    assert_eq!(count.context_window, 200000);
}

#[test]
fn test_token_count_from_assistant_event() {
    let value: serde_json::Value = serde_json::json!({
        "type": "assistant",
        "message": {
            "usage": {"input_tokens": 500, "output_tokens": 200}
        }
    });
    let count = claude_token_count_from_value(&value).unwrap();
    assert_eq!(count.total_tokens, 700);
    assert_eq!(count.context_window, 0);
}

#[test]
fn claude_commands_use_discovered_executable_independently_of_pane_directory() {
    let cwd = std::env::temp_dir().join("different pane");
    let discovered = std::env::temp_dir().join("custom tools").join("claude");
    for executable in [Some(discovered), None] {
        let config = ClaudeRunnerConfig {
            search_path: executable
                .as_ref()
                .and_then(|exe| exe.parent())
                .map(|p| p.as_os_str().to_owned()),
            executable,
            ..ClaudeRunnerConfig::default()
        };
        let expected = config.executable.as_deref().unwrap_or(Path::new("claude"));
        let cold = prepare_claude_command("opus", &cwd, true, None, None, false, None, &config);
        let spawner = ClaudeCliSpawner::new(config.clone());
        let pooled = spawner.worker_command(&WorkerKey::new("opus", &cwd, false));
        assert_eq!(spawner.config.command().get_program(), expected.as_os_str());
        for cmd in [cold, pooled] {
            assert_eq!(cmd.get_program(), expected.as_os_str());
            let child_path = cmd
                .get_envs()
                .find(|(key, _)| *key == "PATH")
                .and_then(|(_, v)| v);
            assert_eq!(child_path, config.search_path.as_deref());
            assert_eq!(cmd.get_current_dir(), Some(cwd.as_path()));
        }
    }
}

// Pin the Lens-E spawn-site invariant: prepare_claude_command must bind
// current_dir to the per-pane cwd. Without it, --add-dir updates only the
// allow-list and the subprocess inherits nit's parent cwd.
#[test]
fn prepare_claude_command_binds_cwd_to_subprocess_working_directory() {
    let config = ClaudeRunnerConfig::default();
    let cwd = Path::new("/tmp/pane0-cwd");
    let cmd = super::prepare_claude_command(
        "claude-opus-4-6",
        cwd,
        true,
        None,
        None,
        false,
        None,
        &config,
    );
    assert_eq!(cmd.get_current_dir(), Some(cwd));
}

// Resume turns must spawn with the SAME cwd as fresh turns. Pre-fix the
// resume branch dropped `-C`, leaving resumed sessions at the workspace root.
#[test]
fn prepare_claude_command_binds_cwd_for_resume_turns() {
    let config = ClaudeRunnerConfig::default();
    let cwd = Path::new("/tmp/pane3-after-dir-change");
    let cmd = super::prepare_claude_command(
        "claude-haiku-4-5",
        cwd,
        true,
        None,
        Some("session-abc-123"),
        false,
        None,
        &config,
    );
    assert_eq!(cmd.get_current_dir(), Some(cwd));
}

#[test]
fn test_build_claude_args_basic() {
    let config = ClaudeRunnerConfig::default();
    let args = build_claude_args(
        "claude-opus-4-6",
        Path::new("/tmp/project"),
        true,
        Some("high"),
        None,
        false,
        None,
        &config,
    );
    assert!(!has_arg(&args, "--strict-mcp-config"));
    assert!(!has_arg(&args, "--tools"));
    assert!(args.windows(2).any(|args| args
        == [
            "--allowedTools",
            "Read,Edit,Write,Bash,Glob,Grep,WebSearch,WebFetch",
        ]));
    assert!(has_arg(&args, "-p"));
    assert!(has_arg(&args, "stream-json"));
    assert!(has_arg(&args, "claude-opus-4-6"));
    assert!(has_arg(&args, "high"));
    assert!(!has_arg(&args, "--no-session-persistence"));
    assert!(has_arg(
        &args,
        "Read,Edit,Write,Bash,Glob,Grep,WebSearch,WebFetch"
    ));
}

#[test]
fn default_lane_and_aliases_use_the_same_model_selection_in_both_runners() {
    let config = ClaudeRunnerConfig::default();
    let cwd = Path::new("/tmp/project");
    for base in [
        "claude",
        "opus",
        "fable",
        "sonnet",
        "haiku",
        "claude-opus-4-7",
    ] {
        for suffix in ["", "#mp-pane-01#swarm-mis-001-clone-01"] {
            let agent = format!("{base}{suffix}");
            let cold = build_claude_args(&agent, cwd, true, None, None, false, None, &config);
            let key = WorkerKey::new(claude_model_slug_for_agent_id(&agent), cwd, false);
            let pooled = build_pool_worker_args(&key, &config);
            for args in [cold, pooled] {
                if base == "claude" {
                    assert!(!has_arg(&args, "--model"), "{agent}");
                    assert!(!has_arg(&args, base), "{agent}");
                } else {
                    assert!(
                        args.windows(2).any(|pair| pair == ["--model", base]),
                        "{agent}"
                    );
                }
            }
        }
    }
}

#[test]
fn endpoint_label_matches_default_and_explicit_model_selection() {
    assert_eq!(claude_endpoint_label("claude", None), "claude -p");
    assert_eq!(
        claude_endpoint_label("claude#chat-clone-02", Some("session")),
        "claude -p resume session (agent claude#chat-clone-02)"
    );
    assert_eq!(
        claude_endpoint_label("opus#mp-pane-01", None),
        "claude -p --model opus (agent opus#mp-pane-01)"
    );
}

#[test]
fn test_build_claude_args_resume() {
    let config = ClaudeRunnerConfig::default();
    let args = build_claude_args(
        "claude-sonnet-4-6",
        Path::new("/tmp/project"),
        false,
        None,
        Some("session-abc-123"),
        false,
        None,
        &config,
    );
    assert!(has_arg(&args, "--resume"));
    assert!(has_arg(&args, "session-abc-123"));
    assert!(has_arg(&args, "--no-session-persistence"));
    assert!(!has_arg(&args, "--include-partial-messages"));
}

#[test]
fn test_build_claude_args_read_only_for_shadow_turns() {
    let config = ClaudeRunnerConfig::default();
    let args = build_claude_args(
        "claude-opus-4-6#shadow-01-propose-a",
        Path::new("/tmp/project"),
        false,
        Some("medium"),
        None,
        true,
        None,
        &config,
    );
    assert!(args.windows(5).any(|args| args
        == [
            "--tools",
            "Read,Glob,Grep",
            "--allowedTools",
            "Read,Glob,Grep",
            "--strict-mcp-config",
        ]));
    if let Some(dir) = nit_core::skills::reference_dir() {
        assert!(args
            .windows(2)
            .any(|args| args == ["--add-dir", &dir.display().to_string()]));
    }
    assert!(!args
        .iter()
        .any(|a| a.contains("Write") || a.contains("Edit") || a.contains("Bash")));
}

#[test]
fn test_shorten_id() {
    assert_eq!(shorten_id("abcdefghij"), "abcdefgh…");
    assert_eq!(shorten_id("short"), "short");
}

// --- append_stdout_line_capped --------------------------------------------
//
// Mirrors codex_runner cap tests; runs in spawn_turn_worker stdout reader.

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
    let line = line_with_terminator(b'x', 1023);
    let mut buf = fill_buffer_to_cap(&line);
    append_stdout_line_capped(&mut buf, &line);
    assert!(buf.len() <= STDOUT_TAIL_CAP_BYTES);
    assert_eq!(buf.last().copied(), Some(b'\n'));
    assert!(buf.iter().all(|&b| b == b'x' || b == b'\n'));
}

#[test]
fn cap_truncates_single_mega_line_with_no_newline() {
    let mut buf = Vec::with_capacity(STDOUT_TAIL_CAP_BYTES + 1);
    let huge: Vec<u8> = vec![b'A'; STDOUT_TAIL_CAP_BYTES + 1];
    append_stdout_line_capped(&mut buf, &huge);
    assert!(buf.is_empty());
}

#[test]
fn cap_stays_bounded_under_repeated_overflow() {
    let line = line_with_terminator(b'y', 4095);
    let mut buf = Vec::with_capacity(STDOUT_TAIL_CAP_BYTES + 4096);
    let target = STDOUT_TAIL_CAP_BYTES * 4;
    let mut written = 0usize;
    while written < target {
        append_stdout_line_capped(&mut buf, &line);
        written += line.len();
        assert!(buf.len() <= STDOUT_TAIL_CAP_BYTES);
    }
    assert_eq!(buf.last().copied(), Some(b'\n'));
}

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

// --- idle-output reaper helpers -------------------------------------------

#[test]
fn is_stream_result_event_matches_only_result_type() {
    let result = serde_json::json!({"type": "result", "result": "ok"});
    let assistant = serde_json::json!({"type": "assistant", "message": {}});
    let untyped = serde_json::json!({"foo": "bar"});
    let wrong_kind = serde_json::json!({"type": 7});
    assert!(is_stream_result_event(&result));
    assert!(!is_stream_result_event(&assistant));
    assert!(!is_stream_result_event(&untyped));
    assert!(!is_stream_result_event(&wrong_kind));
}

#[test]
fn turn_supports_pool_only_when_all_vanilla_inputs() {
    assert!(super::turn_supports_pool(&None, true, &None, None));
    // Any non-default knob disqualifies the pool path.
    assert!(!super::turn_supports_pool(
        &Some("session-abc".into()),
        true,
        &None,
        None
    ));
    assert!(!super::turn_supports_pool(&None, false, &None, None));
    assert!(!super::turn_supports_pool(
        &None,
        true,
        &Some("high".into()),
        None
    ));
    assert!(!super::turn_supports_pool(&None, true, &None, Some(500)));
}

#[test]
fn cold_spawn_args_unchanged_by_pool_addition() {
    // Pin propose-judge requirement: `NIT_CLAUDE_POOL=0` keeps the cold-spawn
    // argv list byte-identical. The pool-specific flag `--input-format
    // stream-json` MUST NOT leak into the cold path.
    let config = ClaudeRunnerConfig::default();
    let args = build_claude_args(
        "claude-opus-4-7",
        Path::new("/tmp/project"),
        true,
        None,
        None,
        false,
        None,
        &config,
    );
    assert!(!has_arg(&args, "--input-format"));
    assert!(has_arg(&args, "stream-json"));
    assert_eq!(
        args.iter().filter(|a| a.as_str() == "stream-json").count(),
        1,
        "cold path only carries `--output-format stream-json`"
    );
}

#[test]
fn pool_worker_args_carry_stream_json_input_format() {
    let config = ClaudeRunnerConfig::default();
    let key = crate::claude_pool::WorkerKey::new(
        "claude-opus-4-7",
        std::path::PathBuf::from("/tmp/work"),
        false,
    );
    let args = super::build_pool_worker_args(&key, &config);
    assert!(!has_arg(&args, "--strict-mcp-config"));
    assert!(!has_arg(&args, "--tools"));
    assert!(args.windows(2).any(|args| args
        == [
            "--allowedTools",
            "Read,Edit,Write,Bash,Glob,Grep,WebSearch,WebFetch",
        ]));
    assert!(has_arg(&args, "--input-format"));
    assert_eq!(
        args.iter().filter(|a| a.as_str() == "stream-json").count(),
        2,
        "pool worker carries both --input-format and --output-format stream-json"
    );
    assert!(has_arg(&args, "--no-session-persistence"));
}

#[test]
fn pool_worker_args_honour_read_only_tool_allowlist() {
    let config = ClaudeRunnerConfig::default();
    let key = crate::claude_pool::WorkerKey::new(
        "claude-opus-4-7",
        std::path::PathBuf::from("/tmp/work"),
        true,
    );
    let args = super::build_pool_worker_args(&key, &config);
    assert!(args.windows(5).any(|args| args
        == [
            "--tools",
            "Read,Glob,Grep",
            "--allowedTools",
            "Read,Glob,Grep",
            "--strict-mcp-config",
        ]));
    if let Some(dir) = nit_core::skills::reference_dir() {
        assert!(args
            .windows(2)
            .any(|args| args == ["--add-dir", &dir.display().to_string()]));
    }
    assert!(!args
        .iter()
        .any(|a| a.contains("Write") || a.contains("Edit") || a.contains("Bash")));
}

// `claude_turn_idle_timeout` reads a process-wide env var, so this test
// must serialize against any other test that touches the same var. The
// LOCK mutex pairs with Drop-restore at the bottom.
#[test]
fn claude_turn_idle_timeout_env_parsing() {
    use std::sync::Mutex;
    static LOCK: Mutex<()> = Mutex::new(());
    let _guard = LOCK.lock().unwrap();
    const VAR: &str = "NIT_CLAUDE_TURN_IDLE_TIMEOUT_SECS";

    let prior = std::env::var(VAR).ok();

    // Unset / empty → default-on at 15 min.
    std::env::remove_var(VAR);
    assert_eq!(
        claude_turn_idle_timeout(),
        Some(std::time::Duration::from_secs(15 * 60))
    );

    std::env::set_var(VAR, "   ");
    assert_eq!(
        claude_turn_idle_timeout(),
        Some(std::time::Duration::from_secs(15 * 60))
    );

    // "0" → explicit disable.
    std::env::set_var(VAR, "0");
    assert_eq!(claude_turn_idle_timeout(), None);

    // Positive integer → that many seconds.
    std::env::set_var(VAR, "300");
    assert_eq!(
        claude_turn_idle_timeout(),
        Some(std::time::Duration::from_secs(300))
    );

    // Garbage → fall back to default rather than disabling.
    std::env::set_var(VAR, "not-a-number");
    assert_eq!(
        claude_turn_idle_timeout(),
        Some(std::time::Duration::from_secs(15 * 60))
    );

    match prior {
        Some(value) => std::env::set_var(VAR, value),
        None => std::env::remove_var(VAR),
    }
}

#[test]
fn provider_error_result_never_completes_the_turn() {
    let (tx, rx) = crossbeam_channel::unbounded();
    let stream = br#"{"type":"assistant","message":"Starting"}
{"type":"result","subtype":"success","is_error":true,"session_id":"abc","result":"Subscription access disabled"}"#;
    assert!(report_terminal_error(
        stream,
        &crate::verification::TurnProof::default().events(tx.clone()),
        "claude",
        &None,
        None,
        Instant::now()
    ));
    assert!(matches!(
        rx.recv().unwrap(),
        AgentBusEvent::McpStatus { .. }
    ));
    assert!(
        matches!(rx.recv().unwrap(), AgentBusEvent::TurnFailed { message, .. } if message == "Subscription access disabled")
    );
    assert_eq!(
        terminal_result_error(
            br#"{"type":"result","subtype":"error_during_execution","errors":["bad argument"]}"#
        )
        .as_deref(),
        Some("bad argument")
    );
    assert_eq!(
        terminal_result_error(
            br#"{"type":"result","api_error_status":503,"result":"provider unavailable"}"#
        )
        .as_deref(),
        Some("provider unavailable")
    );
    assert!(terminal_result_error(
        br#"{"type":"result","subtype":"success","is_error":false,"result":"ok"}"#
    )
    .is_none());
}

#[cfg(unix)]
#[test]
fn cold_result_and_same_lane_successor_finish_while_descendants_hold_streams() {
    let dir = tempfile::tempdir().unwrap();
    let (tx, rx) = crossbeam_channel::unbounded();
    let worker = tx.clone();
    let work = dir.path().to_owned();
    let join = thread::spawn(move || {
        for seq in [1, 2] {
            let mut cmd = Command::new("/bin/sh");
            cmd.arg("-c").arg(r#"sleep 5 & printf '%s\n' '{"type":"result","subtype":"success","result":"answer","session_id":"session-fixture","usage":{"input_tokens":9,"output_tokens":2}}'"#);
            run_cold_process(
                cmd,
                &crate::verification::TurnProof::default().events(worker.clone()),
                seq,
                "model".into(),
                work.clone(),
                None,
                None,
                "hello".into(),
                None,
                Arc::new(AtomicBool::new(false)),
            );
        }
    });
    drop(tx);
    let end = Instant::now() + Duration::from_secs(3);
    let mut replies = 0;
    while replies < 2 {
        let event = rx
            .recv_timeout(end.saturating_duration_since(Instant::now()))
            .expect("successor waited on inherited output streams");
        match event {
            AgentBusEvent::TurnCompleted {
                message,
                thread_id,
                token_count,
                ..
            } => {
                assert_eq!(message, "answer");
                assert_eq!(thread_id.as_deref(), Some("session-fixture"));
                assert!(token_count.is_some());
                replies += 1;
            }
            AgentBusEvent::TurnFailed { message, .. } => panic!("{message}"),
            _ => {}
        }
    }
    join.join().unwrap();
    assert!(!rx.try_iter().any(|e| matches!(
        e,
        AgentBusEvent::TurnCompleted { .. } | AgentBusEvent::TurnFailed { .. }
    )));
}

#[cfg(unix)]
#[test]
fn cold_turn_ignores_foreign_session_writes_and_results() {
    let dir = tempfile::tempdir().unwrap();
    for resume in [None, Some("saved".to_owned())] {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut cmd = Command::new("/bin/sh");
        let init = if resume.is_some() { "foreign" } else { "saved" };
        cmd.arg("-c")
            .arg(r#"printf '%s\n' "$1"
cat <<'EOF'
{"type":"assistant","session_id":"foreign","message":{"content":[{"type":"tool_use","id":"tool","name":"Write","input":{"file_path":"foreign.rs"}}]}}
{"type":"user","session_id":"foreign","message":{"content":[{"type":"tool_result","tool_use_id":"tool","content":"done"}]}}
{"type":"result","session_id":"foreign","result":"wrong"}
{"type":"result","session_id":"saved","result":"right"}
EOF"#)
            .arg("fixture")
            .arg(format!(r#"{{"type":"system","subtype":"init","session_id":"{init}"}}"#));
        run_cold_process(
            cmd,
            &crate::verification::TurnProof::default().events(tx),
            17,
            "model".into(),
            dir.path().into(),
            None,
            resume,
            "hi".into(),
            None,
            Arc::new(AtomicBool::new(false)),
        );
        let mut replies = 0;
        for event in rx.try_iter() {
            match event {
                AgentBusEvent::TurnCompleted {
                    message, thread_id, ..
                } => {
                    assert_eq!(message, "right");
                    assert_eq!(thread_id.as_deref(), Some("saved"));
                    replies += 1;
                }
                AgentBusEvent::FileWrite { .. } => panic!("foreign write attributed to the turn"),
                AgentBusEvent::TurnFailed { message, .. } => panic!("{message}"),
                _ => {}
            }
        }
        assert_eq!(replies, 1);
    }
}

#[cfg(unix)]
#[test]
fn cold_error_malformed_and_cancel_emit_one_failure_while_streams_are_inherited() {
    let dir = tempfile::tempdir().unwrap();
    for (result, cancelled, expected) in [
        (
            r#"{"type":"result","subtype":"error_during_execution","errors":["provider error"]}"#,
            false,
            "provider error",
        ),
        (r#"{"type":"result"}"#, false, "incomplete result"),
        (
            r#"{"type":"assistant","message":"I am still working"}"#,
            false,
            "before a result",
        ),
        (
            r#"{"type":"result","result":"late answer"}"#,
            true,
            nit_core::OPERATOR_CANCEL_TURN_MESSAGE,
        ),
    ] {
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut cmd = Command::new("/bin/sh");
        cmd.arg("-c")
            .arg("sleep 5 & printf '%s\\n' \"$1\"")
            .arg("fixture")
            .arg(result);
        let before = Instant::now();
        run_cold_process(
            cmd,
            &crate::verification::TurnProof::default().events(tx.clone()),
            17,
            "model".into(),
            dir.path().into(),
            None,
            None,
            "hi".into(),
            None,
            Arc::new(AtomicBool::new(cancelled)),
        );
        assert!(before.elapsed() < Duration::from_secs(3));
        let results: Vec<_> = rx
            .try_iter()
            .filter_map(|e| match e {
                AgentBusEvent::TurnCompleted { .. } => panic!("unexpected success for {result}"),
                AgentBusEvent::TurnFailed { message, .. } => Some(message),
                _ => None,
            })
            .collect();
        assert_eq!(results.len(), 1);
        assert!(results[0].contains(expected), "{results:?}");
    }
}

#[cfg(unix)]
#[test]
fn live_followup_keeps_both_uuid_correlated_results_in_their_original_session() {
    use crate::steering::SteerOutcome;
    use std::sync::atomic::AtomicUsize;
    struct Scripted {
        spawns: Arc<AtomicUsize>,
    }
    impl WorkerSpawn for Scripted {
        fn spawn(&self, key: &WorkerKey, _: &str) -> std::io::Result<SpawnedChild> {
            self.spawns.fetch_add(1, Ordering::Relaxed);
            let args = super::build_pool_worker_args(key, &ClaudeRunnerConfig::default());
            assert!(args.windows(2).any(|a| a == ["--effort", "high"]));
            assert!(args.windows(2).any(|a| a == ["--tools", "Read,Glob,Grep"]));
            assert!(args.iter().any(|a| a == "--replay-user-messages"));
            assert!(args.iter().any(|a| a == "--include-partial-messages"));
            assert!(!args.iter().any(|a| a == "--no-session-persistence"));
            let code = r#"
import json, sys
def get(): return json.loads(sys.stdin.readline())
def emit(kind, **fields):
    print(json.dumps(dict(type=kind, session_id=session, **fields)), flush=True)
a=get(); session=a['session_id']; aid=a['uuid']
emit('system',subtype='init',user_message_uuids=[aid])
emit('stream_event',event=dict(type='content_block_start',index=0,content_block=dict(type='text',text='')))
emit('stream_event',event=dict(type='content_block_delta',index=0,delta=dict(type='text_delta',text='First words')))
emit('user',uuid=aid,isReplay=True)
b=get(); bid=b['uuid']; assert b['session_id']==session
assert b['message']['content']=='please check the limit'
emit('result',subtype='success',result='original answer',user_message_uuid=aid,is_error=False)
emit('user',uuid=bid,isReplay=True)
emit('result',subtype='success',result='follow-up answer',user_message_uuid=bid,is_error=False)
c=get()
assert c['session_id']==session and c['message']['content']=='resume here'
emit('result',subtype='success',result='resumed answer',user_message_uuid=c['uuid'],is_error=False)
sys.stdin.read()
"#;
            let mut child = Command::new("python3")
                .args(["-u", "-c", code])
                .current_dir(&key.cwd)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()?;
            Ok(SpawnedChild {
                stdin: child.stdin.take().unwrap(),
                stdout: child.stdout.take().unwrap(),
                stderr: child.stderr.take().unwrap(),
                child,
            })
        }
    }
    let spawns = Arc::new(AtomicUsize::new(0));
    let pool = ClaudePool::new(
        1,
        Box::new(Scripted {
            spawns: spawns.clone(),
        }),
    );
    // A failed checkout must never fall back to the operator's installed CLI.
    let config = ClaudeRunnerConfig {
        executable: Some("/bin/false".into()),
        ..ClaudeRunnerConfig::default()
    };
    let mut runner = ClaudeRunner::spawn_with_pool(config, Some(pool));
    let cwd = tempfile::tempdir().unwrap();
    let send = |prompt: &str, session| ClaudeCommand::RunTurn {
        auto: None,
        workspace_edits: false,
        model: "sonnet".into(),
        cwd: cwd.path().into(),
        mission_id: None,
        resume_session_id: session,
        persist_session: true,
        effort: Some("high".into()),
        prompt: prompt.into(),
        read_only: true,
        max_turns: None,
    };
    runner.send(send("first question", None));
    let deadline = Instant::now() + Duration::from_secs(8);
    let target = loop {
        if let Some(t) = runner.live_turn("sonnet", None, cwd.path()) {
            break t;
        }
        assert!(
            Instant::now() < deadline,
            "worker failed to advertise a correlated stream"
        );
        thread::sleep(Duration::from_millis(10));
    };
    assert!(target.matches_chat_prompt("first question"));
    assert!(runner.events.try_iter().any(|event| matches!(
        event, AgentBusEvent::TurnProgress { message, .. } if message == "First words"
    )));
    assert!(runner
        .live_turn("sonnet", Some("different-mission"), cwd.path())
        .is_none());
    assert!(runner
        .live_turn("sonnet", None, &cwd.path().join("other"))
        .is_none());
    let outcome = runner.steer(
        target.clone(),
        live::uuid().unwrap(),
        "please check the limit".into(),
    );
    let get_answer = || loop {
        if let AgentBusEvent::TurnCompleted {
            message, thread_id, ..
        } = runner.events.recv_timeout(Duration::from_secs(5)).unwrap()
        {
            break (message, thread_id.unwrap());
        }
    };
    let (answer, sid) = get_answer();
    assert_eq!(answer, "original answer");
    runner.send(send("resume here", Some(sid.clone())));
    assert_eq!(
        outcome.recv_timeout(Duration::from_secs(5)).unwrap(),
        SteerOutcome::Received
    );
    assert_eq!(
        outcome.recv_timeout(Duration::from_secs(5)).unwrap(),
        SteerOutcome::Completed {
            message: "follow-up answer".into(),
            failed: false
        }
    );
    assert_eq!(get_answer(), ("resumed answer".into(), sid));
    assert_eq!(
        runner
            .steer(target, live::uuid().unwrap(), "stale".into())
            .recv()
            .unwrap(),
        SteerOutcome::Stale
    );
    assert_eq!(spawns.load(Ordering::Relaxed), 1);
    runner.shutdown();
}

#[test]
fn claude_stage_ignores_replays_children_and_custom_metadata() {
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let (tx, rx) = crossbeam_channel::unbounded();
    let mut stream = TurnStream::new();
    for item in [
        json!({"type":"assistant","isReplay":true,"subtype":"old"}),
        json!({"type":"assistant","parent_tool_use_id":"inner","subtype":"nested"}),
        json!({"type":"assistant","message":{"content":[{"type":"tool_use","name":"Read"}]}}),
        json!({"type":"tool_use","tool":"private_tool_name"}),
    ] {
        stream.observe(&item.to_string(), &tx, "sonnet", &None, dir.path());
    }
    let stages: Vec<_> = rx
        .try_iter()
        .filter_map(|event| match event {
            AgentBusEvent::TurnStage { stage, .. } => Some(stage),
            _ => None,
        })
        .collect();
    assert_eq!(stages, ["Reading a file", "Using a tool"]);
}

#[test]
fn claude_stage_restores_other_active_tools_then_returns_to_working() {
    use serde_json::json;
    let (tx, rx) = crossbeam_channel::unbounded();
    let mut stream = TurnStream::new();
    for item in [
        json!({"type":"system","subtype":"init"}),
        json!({"type":"assistant","message":{"content":[{"type":"tool_use","name":"Read","id":"a"}]}}),
        json!({"type":"assistant","message":{"content":[
            {"type":"tool_use","name":"Bash","id":"b"},
            {"type":"tool_use","name":"Edit","id":"c"}
        ]}}),
        json!({"type":"system","subtype":"status"}),
        json!({"type":"user","isReplay":true,"message":{"content":[{"type":"tool_result","tool_use_id":"c"}]}}),
        json!({"type":"user","parent_tool_use_id":"nested","message":{"content":[{"type":"tool_result","tool_use_id":"c"}]}}),
        json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"unknown"}]}}),
        json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"c","is_error":true}]}}),
        json!({"type":"user","message":{"content":[
            {"type":"tool_result","tool_use_id":"a"},
            {"type":"tool_result","tool_use_id":"b","is_error":false}
        ]}}),
        json!({"type":"system","subtype":"task_notification"}),
    ] {
        stream.observe(&item.to_string(), &tx, "sonnet", &None, Path::new("."));
        if item["isReplay"] == true || !item["parent_tool_use_id"].is_null() {
            assert_eq!(stream.last_stage, Some("Editing a file"));
        }
    }
    let stages: Vec<_> = rx
        .try_iter()
        .filter_map(|event| match event {
            AgentBusEvent::TurnStage { stage, .. } => Some(stage),
            _ => None,
        })
        .collect();
    assert_eq!(
        stages,
        [
            "Starting",
            "Reading a file",
            "Editing a file",
            "Running a command",
            "Working"
        ]
    );
}

#[test]
fn claude_stage_bounds_tracking_and_deduplicates_streamed_calls() {
    use serde_json::json;
    let mut stream = TurnStream::new();
    for id in 0..64 {
        stream.start_tool(&json!({"name":"Read","id":id.to_string()}));
    }
    stream.start_tool(&json!({"name":"Bash","id":"63"}));
    stream.start_tool(&json!({"name":"Write","id":"x".repeat(1024)}));
    assert_eq!(stream.active_tools.len(), 32);
    stream.finish_tool(&json!({"tool_use_id":"63"}));
    assert_eq!(stream.active_tools.len(), 31);
    assert_eq!(stream.active_tools.back().unwrap().1, "Reading a file");
}

#[test]
fn nested_and_replayed_events_cannot_complete_or_pollute_a_claude_turn() {
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let (tx, rx) = crossbeam_channel::unbounded();
    let mut stream = TurnStream::new();
    for item in [
        json!({"type":"assistant","isReplay":true,"message":"previous reply"}),
        json!({"type":"assistant","parent_tool_use_id":"child","message":{"content":[
            {"type":"text","text":"nested reply"},
            {"type":"tool_use","id":"edit","name":"Edit","input":{"file_path":"child.rs"}}
        ]}}),
        json!({"type":"user","parent_tool_use_id":"child","message":{"content":[
            {"type":"tool_result","tool_use_id":"edit","content":"ok"}
        ]}}),
        json!({"type":"result","parent_tool_use_id":"child","result":"nested result"}),
        json!({"type":"result","isReplay":true,"result":"previous result"}),
        json!({"type":"assistant","message":"parent reply"}),
    ] {
        stream.observe(&format!("{item}\n"), &tx, "sonnet", &None, dir.path());
        assert!(!stream.result_seen);
    }
    assert!(rx.try_iter().any(
        |ev| matches!(ev, AgentBusEvent::FileWrite { path, .. } if path.ends_with("child.rs"))
    ));
    stream.observe(
        r#"{"type":"result","result":"parent reply"}"#,
        &tx,
        "sonnet",
        &None,
        dir.path(),
    );
    assert!(stream.result_seen);
    assert_eq!(
        extract_result_text_from_jsonl(&stream.stdout_buf).as_deref(),
        Some("parent reply")
    );
}

#[test]
fn claude_only_shares_public_text_when_followed_by_a_tool() {
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let (tx, rx) = crossbeam_channel::unbounded();
    let mut stream = TurnStream::new();
    for item in [
        json!({"type":"assistant","isReplay":true,"message":{"content":[{"type":"text","text":"old"}]}}),
        json!({"type":"assistant","parent_tool_use_id":"inner","message":{"content":[{"type":"text","text":"nested"}]}}),
        json!({"type":"assistant","message":{"content":[{"type":"thinking","thinking":"hidden"},{"type":"tool_use","name":"Read","id":"1"}]}}),
        json!({"type":"assistant","message":{"content":[{"type":"text","text":"Checking the inlet limits."}]}}),
        json!({"type":"assistant","message":{"content":[{"type":"tool_use","name":"Read","id":"2","input":{"data":"private"}}]}}),
        json!({"type":"assistant","message":{"content":[{"type":"text","text":"Final answer"}]}}),
    ] {
        stream.observe(&item.to_string(), &tx, "sonnet", &None, dir.path());
    }
    let updates: Vec<_> = rx
        .try_iter()
        .filter_map(|item| match item {
            AgentBusEvent::TurnProgress { message, .. } => Some(message),
            _ => None,
        })
        .collect();
    assert_eq!(updates, ["Checking the inlet limits."]);
}

#[test]
fn nested_write_results_cannot_confirm_or_replace_another_tool_scope() {
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let (tx, rx) = crossbeam_channel::unbounded();
    let mut stream = TurnStream::new();
    let mut feed = |parent: Option<&str>, role: &str, block: serde_json::Value| {
        let item = json!({"type":role, "parent_tool_use_id":parent,"message":{"content":[block]}});
        stream.observe(&item.to_string(), &tx, "sonnet", &None, dir.path());
        rx.try_iter()
            .filter_map(|ev| match ev {
                AgentBusEvent::FileWrite { path, .. } => Some(path),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let edit = |path: &str| json!({"type":"tool_use","id":"edit","name":"Edit","input":{"file_path":path}});
    let result = |failed| json!({"type":"tool_result","tool_use_id":"edit","is_error":failed});
    feed(None, "assistant", edit("parent.rs"));
    assert!(feed(Some("unrelated"), "user", result(false)).is_empty());
    feed(Some("child"), "assistant", edit("child.rs"));
    assert!(feed(None, "user", result(true)).is_empty());
    assert_eq!(
        feed(Some("child"), "user", result(false)),
        [dir.path().canonicalize().unwrap().join("child.rs")]
    );
    // Replayed request and response records must not reopen a completed edit.
    feed(Some("child"), "assistant", edit("child.rs"));
    assert!(feed(Some("child"), "user", result(false)).is_empty());
}

#[test]
fn write_reporting_waits_for_successful_correlated_results() {
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let (tx, rx) = crossbeam_channel::unbounded();
    let mut stream = TurnStream::new();
    let mut observe = |role: &str, blocks: serde_json::Value| {
        let event = json!({"type":role, "message":{"content":blocks}});
        stream.observe(
            &event.to_string(),
            &tx,
            "sonnet",
            &Some("m1".into()),
            dir.path(),
        );
        rx.try_iter()
            .filter_map(|event| match event {
                AgentBusEvent::FileWrite {
                    agent_id,
                    mission_id,
                    path,
                } => {
                    assert_eq!(agent_id, "sonnet");
                    assert_eq!(mission_id.as_deref(), Some("m1"));
                    Some(path)
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let requests = json!([
        {"type":"tool_use","id":"a","name":"Edit","input":{"file_path":"denied.rs"}},
        {"type":"tool_use","id":"b","name":"Write","input":{"file_path":"saved.rs"}},
        {"type":"tool_use","id":"c","name":"NotebookEdit","input":{"notebook_path":"notes.ipynb"}},
        {"type":"tool_use","id":"d","name":"MultiEdit","input":{"file_path":"aborted.rs"}},
        {"type":"tool_use","id":"e","name":"Read","input":{"file_path":"read.rs"}},
        {"type":"tool_use","id":"f","name":"mcp__repo__upload_file","input":{"path":"read.rs"}},
        {"type":"tool_use","id":"g","name":"Edit","input":{"file_path":"../outside.rs"}}
    ]);
    assert!(observe("assistant", requests).is_empty());
    let results = json!([
        {"type":"tool_result","tool_use_id":"b","is_error":false,"content":"ok"},
        {"type":"tool_result","tool_use_id":"a","is_error":true,"content":"denied"},
        {"type":"tool_result","tool_use_id":"c","content":"ok"},
        {"type":"tool_result","tool_use_id":"e","content":"read"},
        {"type":"tool_result","tool_use_id":"f","content":"uploaded"},
        {"type":"tool_result","tool_use_id":"g","content":"ok"}
    ]);
    let root = dir.path().canonicalize().unwrap();
    assert_eq!(
        observe("user", results.clone()),
        [root.join("saved.rs"), root.join("notes.ipynb")]
    );
    assert!(observe("user", results).is_empty());
    assert!(observe("user", json!([{"type":"tool_result","tool_use_id":"a"}])).is_empty());
}

#[cfg(unix)]
#[test]
fn cancellation_does_not_wait_for_cold_prompt_reader() {
    for approvals in [None, Some(nit_core::approval::ApprovalQueue::default())] {
        cancel_blocked_cold_reader(approvals);
    }
}

#[cfg(unix)]
fn cancel_blocked_cold_reader(approvals: Option<nit_core::approval::ApprovalQueue>) {
    let root = tempfile::tempdir().unwrap();
    let (tx, rx) = crossbeam_channel::unbounded();
    let stop = Arc::new(AtomicBool::new(false));
    let cancel = stop.clone();
    let cwd = root.path().to_owned();
    let task = thread::spawn(move || {
        let mut cmd = Command::new("/bin/sh");
        cmd.current_dir(&cwd).args(["-c", "exec sleep 6"]);
        run_cold_process(
            cmd,
            &crate::verification::TurnProof::default().events(tx.clone()),
            1,
            "sonnet".into(),
            cwd,
            None,
            None,
            "x".repeat(2 * 1024 * 1024),
            approvals,
            cancel,
        );
    });
    assert!(matches!(
        rx.recv_timeout(Duration::from_secs(3)),
        Ok(AgentBusEvent::McpStatus { .. })
    ));
    stop.store(true, Ordering::Release);
    assert!(
        matches!(rx.recv_timeout(Duration::from_secs(3)), Ok(AgentBusEvent::TurnFailed {message, ..}) if message == nit_core::OPERATOR_CANCEL_TURN_MESSAGE)
    );
    task.join().unwrap();
}

#[cfg(unix)]
fn pooled_shell_fixture(cwd: &Path, body: &str) -> PoolWorker {
    let script = cwd.join("worker.sh");
    std::fs::write(&script, body).unwrap();
    let spawner = ClaudeCliSpawner::new(ClaudeRunnerConfig {
        executable: Some("/bin/sh".into()),
        fixture_script: Some(script),
        ..Default::default()
    });
    ClaudePool::new(1, Box::new(spawner))
        .checkout(
            &WorkerKey::new("sonnet", cwd, true),
            "sonnet",
            Duration::ZERO,
        )
        .unwrap()
}

#[cfg(unix)]
#[test]
fn pooled_eof_needs_a_terminal_result_even_after_assistant_text() {
    for (ending, success) in [
        ("exit 7", false),
        (r#"echo '{"type":"result","result":"finished"}'"#, true),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let script = format!(
            r#"read -r prompt
echo '{{"type":"assistant","message":"working"}}'
{ending}
"#
        );
        let worker = pooled_shell_fixture(dir.path(), &script);
        let (tx, rx) = crossbeam_channel::unbounded();
        run_turn_pooled(
            &crate::verification::TurnProof::default().events(tx),
            worker,
            1,
            "sonnet".into(),
            dir.path().into(),
            None,
            None,
            "hello".into(),
            Default::default(),
            Arc::new(false.into()),
        );
        let terminal: Vec<_> = rx
            .try_iter()
            .filter_map(|event| match event {
                AgentBusEvent::TurnCompleted { message, .. } => Some((true, message)),
                AgentBusEvent::TurnFailed { message, .. } => Some((false, message)),
                _ => None,
            })
            .collect();
        assert_eq!(terminal.len(), 1);
        assert_eq!(terminal[0].0, success, "{terminal:?}");
        assert!(terminal[0].1.contains(if success {
            "finished"
        } else {
            "before a result"
        }));
    }
}

#[cfg(unix)]
#[test]
fn busy_stdout_cannot_starve_steering_or_mix_followup_text_into_the_primary() {
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path();
    let mut worker = pooled_shell_fixture(
        cwd,
        r#"read -r prompt
while [ ! -f ready ]; do sleep 0.01; done
printf 'first\nsecond\nthird\n'
exec cat
"#,
    );
    worker.write_envelope(b"hello\n").unwrap();
    std::fs::write(cwd.join("ready"), "").unwrap();
    let registry = live::Registry::default();
    let mut live = live::LiveInput::new(
        registry.clone(),
        "sonnet",
        None,
        cwd,
        "session",
        "primary".into(),
        "hello",
    );
    live.observe(r#"{"type":"system","subtype":"init","session_id":"session","user_message_uuid":"primary"}"#);
    live.observe(r#"{"type":"user","isReplay":true,"session_id":"session","uuid":"primary"}"#);
    let target = registry.lookup("sonnet", None, cwd).unwrap();
    let id = live::uuid().unwrap();
    let receipt = registry.steer(target, id.clone(), "please check".into());
    let deadline = Instant::now() + Duration::from_secs(3);
    while worker.lines().len() < 3 {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        live.receive(&mut worker, Duration::ZERO).unwrap().raw,
        "first\n"
    );
    assert!(live.receive(&mut worker, Duration::ZERO).is_none());
    assert_eq!(
        live.receive(&mut worker, Duration::ZERO).unwrap().raw,
        "second\n"
    );

    let (tx, _rx) = crossbeam_channel::unbounded();
    let mut turn = TurnStream::new();
    for record in [
        json!({"type":"assistant","message":"unlabelled follow-up"}),
        json!({"type":"result","session_id":"session","user_message_uuid":id,"result":"follow-up answer"}),
        json!({"type":"assistant","message":"original answer"}),
        json!({"type":"result","session_id":"session","user_message_uuid":"primary","result":"original answer"}),
    ] {
        turn.observe_scoped(
            &format!("{record}\n"),
            &tx,
            "sonnet",
            &None,
            cwd,
            Some(&mut live),
        );
    }
    assert!(
        matches!(receipt.try_recv(), Ok(crate::steering::SteerOutcome::Completed {message, failed:false}) if message == "follow-up answer")
    );
    assert_eq!(
        extract_result_text_from_jsonl(&turn.stdout_buf).as_deref(),
        Some("original answer")
    );
}

#[cfg(unix)]
#[test]
fn pooled_cancellation_interrupts_blocked_primary_and_followup_writes() {
    struct BlockedReader;
    impl WorkerSpawn for BlockedReader {
        fn spawn(&self, key: &WorkerKey, _: &str) -> std::io::Result<SpawnedChild> {
            let script = r#"
import json, pathlib, sys, time
if sys.argv[1] == "followup":
    a = json.loads(sys.stdin.buffer.readline())
    print(json.dumps(dict(type="system", subtype="init", session_id=a["session_id"],
                          user_message_uuids=[a["uuid"]])), flush=True)
    print(json.dumps(dict(type="user", session_id=a["session_id"],
                          uuid=a["uuid"], isReplay=True)), flush=True)
assert sys.stdin.buffer.read(1) == b"{"
if sys.argv[1] == "followup":
    # A descendant holds stdout and stderr open even after the worker dies.
    import subprocess
    subprocess.Popen(["sleep", "4"], stdin=subprocess.DEVNULL)
pathlib.Path("started").touch()
time.sleep(8)
"#;
            let mut child = Command::new("python3")
                .args(["-u", "-c", script, &key.model_slug])
                .current_dir(&key.cwd)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()?;
            Ok(SpawnedChild {
                stdin: child.stdin.take().unwrap(),
                stdout: child.stdout.take().unwrap(),
                stderr: child.stderr.take().unwrap(),
                child,
            })
        }
    }
    let pool = ClaudePool::new(1, Box::new(BlockedReader));
    for stage in ["primary", "followup"] {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().to_owned();
        let mut key = WorkerKey::new(stage, &cwd, true);
        key.session = Some(crate::claude_pool::DirectSession {
            id: live::uuid().unwrap(),
            resume: false,
            agent: stage.into(),
            mission: None,
            effort: None,
            max_turns: None,
        });
        let worker = pool.checkout(&key, stage, Duration::from_secs(1)).unwrap();
        let registry = live::Registry::default();
        let sessions = registry.clone();
        let (tx, rx) = crossbeam_channel::unbounded();
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let large = || "x".repeat(2 * 1024 * 1024);
        let prompt = if stage == "primary" {
            large()
        } else {
            "hello".into()
        };
        let task = thread::spawn(move || {
            run_turn_pooled(
                &crate::verification::TurnProof::default().events(tx.clone()),
                worker,
                1,
                stage.into(),
                cwd,
                None,
                None,
                prompt,
                sessions,
                stop,
            );
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut receipt = None;
        while !dir.path().join("started").exists() {
            assert!(
                Instant::now() < deadline,
                "fake never reached {stage} input"
            );
            if stage == "followup" && receipt.is_none() {
                if let Some(target) = registry.lookup(stage, None, dir.path()) {
                    receipt = Some(registry.steer(target, live::uuid().unwrap(), large()));
                }
            }
            thread::sleep(Duration::from_millis(10));
        }
        cancel.store(true, Ordering::Release);
        let deadline = Instant::now() + Duration::from_secs(2);
        while !task.is_finished() {
            assert!(Instant::now() < deadline, "cancel blocked on {stage} stdin");
            thread::sleep(Duration::from_millis(10));
        }
        task.join().unwrap();
        let terminal: Vec<_> = rx
            .try_iter()
            .filter_map(|event| match event {
                AgentBusEvent::TurnFailed { message, .. } => Some(message),
                AgentBusEvent::TurnCompleted { .. } => panic!("cancel reported success"),
                _ => None,
            })
            .collect();
        assert_eq!(terminal, [nit_core::OPERATOR_CANCEL_TURN_MESSAGE]);
        if let Some(receipt) = receipt {
            assert!(matches!(
                receipt.try_recv(),
                Ok(crate::steering::SteerOutcome::Unknown(_))
            ));
        }
        assert_eq!(pool.snapshot_sizes(), (0, 0));
    }
    // A timed-out partial write must retire the slot even if checked in.
    let dir = tempfile::tempdir().unwrap();
    let key = WorkerKey::new("timeout", dir.path(), true);
    let mut worker = pool
        .checkout(&key, "timeout", Duration::from_secs(1))
        .unwrap();
    worker.set_write_limits(
        Arc::new(AtomicBool::new(false)),
        Some(Duration::from_millis(100)),
    );
    let envelope = build_stream_json_envelope(&"x".repeat(2 * 1024 * 1024));
    assert_eq!(
        worker
            .write_envelope(envelope.as_bytes())
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::TimedOut
    );
    worker.check_in();
    assert_eq!(pool.snapshot_sizes(), (0, 0));
    pool.shutdown();
}

#[cfg(unix)]
#[test]
fn one_shot_prompt_input_is_private_and_complete_at_first_read() {
    use std::os::unix::fs::MetadataExt;
    let prompt = "hello\n世界".repeat(64 * 1024);
    let mut file = crate::runner_output::prompt_input(&prompt).unwrap();
    let meta = file.metadata().unwrap();
    assert_eq!(meta.mode() & 0o077, 0);
    assert_eq!(meta.nlink(), 0);
    let mut received = String::new();
    file.read_to_string(&mut received).unwrap();
    assert_eq!(received.strip_suffix('\n'), Some(prompt.as_str()));
}

#[test]
fn claude_access_modes_do_not_cross_turns_or_override_advisory_tools() {
    let config = ClaudeRunnerConfig::default();
    for (scoped, auto, mode) in [(false, true, "auto"), (true, false, "acceptEdits")] {
        let mut args = Vec::new();
        add_tool_permissions(&mut args, false, &config.for_turn(false, scoped, auto));
        assert_eq!(args, ["--permission-mode", mode]);
        let mut read_args = Vec::new();
        add_tool_permissions(&mut read_args, true, &config.for_turn(true, scoped, auto));
        assert!(has_arg(&read_args, "Read,Glob,Grep"));
        assert!(!has_arg(&read_args, "--permission-mode"));
        assert!(config
            .for_turn(false, false, false)
            .permission_mode
            .is_none());
    }
    let fixed = ClaudeRunnerConfig {
        permission_mode: Some("manual".into()),
        ..config
    };
    assert_eq!(
        fixed
            .for_turn(false, false, true)
            .permission_mode
            .as_deref(),
        Some("manual")
    );
}

#[test]
fn cold_and_pooled_workers_leave_the_provider_system_prompt_unchanged() {
    let cwd = Path::new("/project");
    for (read_only, edits) in [(false, false), (false, true), (true, false)] {
        let config = ClaudeRunnerConfig::default().for_turn(read_only, edits, false);
        let key = WorkerKey::new("claude", cwd, read_only);
        for args in [
            build_claude_args("claude", cwd, true, None, None, read_only, None, &config),
            build_pool_worker_args(&key, &config),
        ] {
            assert!(!args
                .iter()
                .any(|arg| arg.starts_with("--") && arg.contains("system-prompt")));
        }
    }
}

#[test]
fn workspace_edits_never_add_the_shared_skill_cache_as_a_writable_directory() {
    let config = ClaudeRunnerConfig::default().for_turn(false, true, false);
    let cwd = Path::new("/project");
    let key = WorkerKey::new("sonnet", cwd, false);
    for args in [
        build_claude_args("sonnet", cwd, true, None, None, false, None, &config),
        build_pool_worker_args(&key, &config),
    ] {
        assert!(has_arg(&args, "acceptEdits"));
        let dirs: Vec<_> = args
            .windows(2)
            .filter(|a| a[0] == "--add-dir")
            .map(|a| a[1].as_str())
            .collect();
        assert_eq!(dirs, ["/project"]);
    }
}

#[cfg(unix)]
#[test]
fn queued_revocation_reuses_the_worker_but_a_cold_resume_retires_its_stale_session() {
    use nit_core::state::AutoGrant;
    use std::fs;
    let dir = tempfile::tempdir().unwrap();
    let cli = dir.path().join("claude");
    fs::write(&cli, r#"#!/usr/bin/env python3
import json, pathlib, sys, time
if "--help" in sys.argv:
    print("--replay-user-messages")
    sys.exit()
mode = sys.argv[sys.argv.index("--permission-mode")+1] if "--permission-mode" in sys.argv else "default"
with open("spawns", "a") as log:
    print(mode, file=log)
# A warm worker keeps an in-memory history. A fresh resume rereads the session.
path = pathlib.Path("history")
history = path.read_text() if path.exists() else ""
for line in sys.stdin:
    msg = json.loads(line) if "--input-format" in sys.argv else None
    text = msg["message"]["content"] if msg else line.strip()
    if text == "A":
        while not pathlib.Path("go").exists():
            time.sleep(.01)
    history += text
    path.write_text(history)
    print(json.dumps(dict(type="result", subtype="success", result=history, is_error=False,
        session_id="session", user_message_uuid=msg["uuid"] if msg else None)), flush=True)
"#).unwrap();
    let config = ClaudeRunnerConfig {
        executable: Some("python3".into()),
        fixture_script: Some(cli),
        max_parallel_turns: 1,
        ..Default::default()
    };
    let pool = ClaudePool::new(1, Box::new(ClaudeCliSpawner::new(config.clone())));
    let mut runner = ClaudeRunner::spawn_with_pool(config, Some(pool));
    let send = |prompt: &str, auto| {
        assert!(runner.send(ClaudeCommand::RunTurn {
            model: "sonnet".into(),
            cwd: dir.path().to_owned(),
            mission_id: None,
            resume_session_id: Some("session".into()),
            persist_session: true,
            effort: None,
            prompt: prompt.into(),
            read_only: false,
            workspace_edits: false,
            auto,
            max_turns: None,
        }))
    };
    send("A", None);
    let grant = AutoGrant::new();
    send("B", Some(grant.clone()));
    grant.revoke();
    send("C", Some(AutoGrant::new()));
    send("D", None);
    fs::write(dir.path().join("go"), "").unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    for expected in ["A", "AB", "ABC", "ABCD"] {
        loop {
            match runner
                .events
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap()
            {
                AgentBusEvent::TurnCompleted { message, .. } => {
                    assert_eq!(message, expected);
                    break;
                }
                AgentBusEvent::TurnFailed { message, .. } => panic!("{message}"),
                _ => {}
            }
        }
    }
    runner.shutdown();
    assert_eq!(
        fs::read_to_string(dir.path().join("spawns")).unwrap(),
        "default\nauto\ndefault\n"
    );
}

#[cfg(unix)]
#[test]
fn queued_same_lane_turns_preserve_order_and_public_stream_updates() {
    let dir = tempfile::tempdir().unwrap();
    let script = dir.path().join("fixture.sh");
    std::fs::write(&script, r#"
case " $* " in
    *" --include-partial-messages "*)
        echo '{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}}'
        echo '{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"Public preview"}}}'
        ;;
esac
IFS= read -r prompt
printf '{"type":"result","subtype":"success","result":"done %s"}\n' "$prompt"
"#).unwrap();
    let config = ClaudeRunnerConfig {
        executable: Some("/bin/sh".into()),
        fixture_script: Some(script),
        max_parallel_turns: 1,
        ..Default::default()
    };
    let mut runner = ClaudeRunner::spawn_with_pool(config, None);
    let start = Instant::now();
    let count = 12;
    for turn in 0..count {
        assert!(runner.send(ClaudeCommand::RunTurn {
            model: "sonnet".into(),
            cwd: dir.path().into(),
            mission_id: None,
            resume_session_id: None,
            persist_session: true,
            effort: None,
            prompt: format!("{turn}\n"),
            read_only: true,
            workspace_edits: false,
            auto: None,
            max_turns: None,
        }));
    }
    let mut updates = 0;
    let mut finished = 0;
    while finished < count {
        match runner.events.recv_timeout(Duration::from_secs(5)).unwrap() {
            AgentBusEvent::TurnProgress { message, .. } => {
                assert_eq!(message, "Public preview");
                assert_eq!(updates, finished);
                updates += 1;
            }
            AgentBusEvent::TurnCompleted { message, .. } => {
                assert_eq!(message, format!("done {finished}"));
                finished += 1;
            }
            AgentBusEvent::TurnFailed { message, .. } => panic!("{message}"),
            _ => {}
        }
    }
    eprintln!(
        "{count} same-lane turns: {:?}, {updates} previews",
        start.elapsed()
    );
    assert_eq!(updates, count);
    runner.shutdown();
}

#[test]
fn partial_updates_are_public_direct_text_only_and_do_not_complete_the_turn() {
    use serde_json::json;
    let (tx, rx) = crossbeam_channel::unbounded();
    let mut stream = TurnStream::new();
    let start =
        json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}});
    let delta = |text: &str| json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":text}});
    let mut feed = |event, mission, replay, parent: Option<&str>| {
        let frame = json!({"type":"stream_event","event":event,"isReplay":replay,"parent_tool_use_id":parent});
        stream.observe(&frame.to_string(), &tx, "sonnet", &mission, Path::new("."));
    };
    for (mission, replay, parent) in [
        (Some("mis-001".into()), false, None),
        (None, true, None),
        (None, false, Some("tool")),
    ] {
        feed(start.clone(), mission.clone(), replay, parent);
        feed(delta("private"), mission, replay, parent);
    }
    for private in ["thinking", "tool_use", "redacted_thinking"] {
        feed(
            json!({"type":"content_block_start","index":0,"content_block":{"type":private}}),
            None,
            false,
            None,
        );
        feed(delta("private"), None, false, None);
    }
    feed(start, None, false, None);
    feed(
        json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","text":"private"}}),
        None,
        false,
        None,
    );
    feed(
        json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"private"}}),
        None,
        false,
        None,
    );
    feed(delta("Hello"), None, false, None);
    feed(delta(" world"), None, false, None);
    feed(
        json!({"type":"content_block_stop","index":0}),
        None,
        false,
        None,
    );
    feed(delta("after stop"), None, false, None);
    let updates = rx
        .try_iter()
        .filter_map(|event| match event {
            AgentBusEvent::TurnProgress { message, .. } => Some(message),
            AgentBusEvent::TurnStage { .. } => None,
            unexpected => panic!("{unexpected:?}"),
        })
        .collect::<Vec<_>>();
    assert_eq!(updates, ["Hello", "Hello world"]);
    assert!(stream.stdout_buf.is_empty());
    assert!(!stream.result_seen && !stream.has_write_activity());
}
