use super::*;
use nit_core::approval::ApprovalQueue;

#[test]
fn host_review_only_applies_to_interactive_writers() {
    let config = ClaudeRunnerConfig {
        approvals: Some(ApprovalQueue::default()),
        ..Default::default()
    };
    for (scoped, mode) in [(true, "acceptEdits"), (false, "default")] {
        let writer = config.for_turn(false, scoped, false);
        assert!(writer.approvals.is_some());
        let args = build_claude_args(
            "sonnet",
            Path::new("/work"),
            true,
            None,
            None,
            false,
            None,
            &writer,
        );
        for pair in [
            ["--input-format", "stream-json"],
            ["--output-format", "stream-json"],
            ["--permission-prompt-tool", "stdio"],
            ["--permission-mode", mode],
        ] {
            assert!(args.windows(2).any(|a| a == pair));
        }
        assert!(!has_arg(&args, "--allowedTools"));
        assert!(!has_arg(&args, "-"));
    }
    for (read_only, auto) in [(true, false), (false, true)] {
        let turn = config.for_turn(read_only, false, auto);
        assert!(turn.approvals.is_none());
        let args = build_claude_args(
            "sonnet",
            Path::new("/work"),
            true,
            None,
            None,
            read_only,
            None,
            &turn,
        );
        assert!(!has_arg(&args, "--permission-prompt-tool"));
        assert!(has_arg(&args, if auto { "auto" } else { "Read,Glob,Grep" }));
    }
    let explicit = ClaudeRunnerConfig {
        permission_mode: Some("plan".into()),
        ..config
    };
    assert!(explicit.for_turn(false, false, false).approvals.is_none());
}

#[cfg(unix)]
fn launch(dir: &Path, prompt: &str) -> (ClaudeRunner, ApprovalQueue) {
    use std::{fs, os::unix::fs::PermissionsExt};
    let cli = dir.join("claude");
    fs::write(
        &cli,
        r#"#!/usr/bin/env python3
import json, sys
def send(kind, **fields):
    print(json.dumps(dict(type=kind, **fields)), flush=True)
def receive():
    return json.loads(sys.stdin.readline())
def request(key, name, data):
    send("control_request", request_id=key, request=dict(
        subtype="can_use_tool", tool_name=name, tool_use_id="toolu_"+key, input=data,
        description="private-marker", blocked_path="/outside/project",
        permission_suggestions=[dict(type="addRules", destination="localSettings", rules=[])]))
def reply(key, allow=False):
    answer = receive()
    assert answer["type"] == "control_response"
    control = answer["response"]
    assert control["subtype"] == "success" and control["request_id"] == key
    result = control["response"]
    if allow:
        assert result == dict(behavior="allow", updatedInput=command)
    else:
        assert result["behavior"] == "deny" and "updatedPermissions" not in result
assert "--permission-prompt-tool" in sys.argv and "--allowedTools" not in sys.argv
assert sys.argv[sys.argv.index("--resume")+1] == "original"
envelope = receive()
assert envelope["type"] == "user" and envelope["message"]["role"] == "user"
prompt = envelope["message"]["content"]
command = dict(command="printf 'a b' > local.txt", description="two words")
send("system", subtype="init", session_id="original")
if prompt == "abort":
    request("waiting", "Bash", command)
    receive()
    sys.exit(1)
if prompt == "duplicate":
    request("repeated", "Bash", command)
    request("repeated", "Bash", dict(command="different"))
    receive()
    sys.exit(1)
assert prompt == "first line\nsecond line"
request("invalid", "Bash", {})
reply("invalid")
request("unknown", "Unrecognized", command)
reply("unknown")
request("oversized", "Write", dict(file_path="big", content="x"*65536))
reply("oversized")
request("gone", "Read", dict(file_path="expired"))
send("control_cancel_request", request_id="gone")
request("first", "Bash", command)
request("second", "Write", dict(file_path="src/main.rs", content="let token = 7;"))
reply("first", True)
reply("second")
print("private-marker", file=sys.stderr)
send("result", subtype="success", result="checked", is_error=False, session_id="original")
sys.stdin.read()
"#,
    )
    .unwrap();
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
    let queue = ApprovalQueue::default();
    let config = ClaudeRunnerConfig {
        executable: Some(cli),
        approvals: Some(queue.clone()),
        ..Default::default()
    };
    let pool = ClaudePool::new(1, Box::new(ClaudeCliSpawner::new(config.clone())));
    let runner = ClaudeRunner::spawn_with_pool(config, Some(pool));
    assert!(runner.send(ClaudeCommand::RunTurn {
        model: "sonnet".into(),
        cwd: dir.to_owned(),
        mission_id: None,
        resume_session_id: Some("original".into()),
        persist_session: true,
        effort: None,
        prompt: prompt.into(),
        read_only: false,
        workspace_edits: false,
        auto: None,
        max_turns: None,
    }));
    (runner, queue)
}

#[cfg(unix)]
fn pending(queue: &ApprovalQueue, count: usize) -> nit_core::approval::PendingApproval {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(p) = queue.pending().filter(|p| p.count == count) {
            return p;
        }
        assert!(Instant::now() < deadline, "missing permission request");
        thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(unix)]
fn terminal_event(runner: &ClaudeRunner) -> AgentBusEvent {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let event = runner
            .events
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap();
        assert!(!format!("{event:?}").contains("private-marker"));
        if matches!(
            event,
            AgentBusEvent::TurnFailed { .. } | AgentBusEvent::TurnCompleted { .. }
        ) {
            return event;
        }
    }
}

#[cfg(unix)]
#[test]
fn native_approvals_are_correlated_temporary_and_closed_to_unknown_actions() {
    let dir = tempfile::tempdir().unwrap();
    let (runner, queue) = launch(dir.path(), "first line\nsecond line");
    let first = pending(&queue, 2);
    assert_eq!(first.request.provider, "Claude");
    assert_eq!(first.request.agent, "sonnet");
    assert_eq!(first.request.cwd, dir.path());
    assert!(first.request.action.contains("Bash"));
    assert!(first.request.details.contains("/outside/project"));
    assert!(first.request.details.contains("printf 'a b' > local.txt"));
    assert!(!first.request.details.contains("private-marker"));
    assert!(!first.request.details.contains("localSettings"));
    assert!(queue.resolve(first.id, true));
    let second = pending(&queue, 1);
    assert!(second.request.details.contains("let token = 7;"));
    assert!(!queue.resolve(first.id, true));
    assert!(queue.resolve(second.id, false));
    assert!(
        matches!(terminal_event(&runner), AgentBusEvent::TurnCompleted { message, .. } if message == "checked")
    );
    assert!(queue.pending().is_none());
}

#[cfg(unix)]
#[test]
fn abort_and_duplicate_request_ids_withdraw_outstanding_tickets() {
    for mode in ["abort", "duplicate"] {
        let dir = tempfile::tempdir().unwrap();
        let (runner, queue) = launch(dir.path(), mode);
        let abort = mode == "abort";
        if abort {
            let _ticket = pending(&queue, 1);
            assert!(runner.send(ClaudeCommand::CancelTurn {
                agent_id: "sonnet".into()
            }));
        }
        let AgentBusEvent::TurnFailed { message, .. } = terminal_event(&runner) else {
            panic!("expected failed or cancelled turn")
        };
        assert_eq!(message == nit_core::OPERATOR_CANCEL_TURN_MESSAGE, abort);
        assert!(queue.pending().is_none());
    }
}
