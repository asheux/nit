use super::*;

#[test]
fn workspace_grant_fills_only_an_unspecified_sandbox_and_keeps_the_approval_policy() {
    for (explicit, expected) in [
        (None, "workspace-write"),
        (Some("read-only"), "read-only"),
        (Some("workspace-write"), "workspace-write"),
        (Some("danger-full-access"), "danger-full-access"),
    ] {
        let config = CodexRunnerConfig {
            sandbox: explicit.map(str::to_owned),
            approval_policy: Some("on-request".into()),
            ..Default::default()
        };
        let writer = config.for_turn(false, true, false);
        assert_eq!(writer.sandbox.as_deref(), Some(expected));
        if explicit.is_some() {
            let unchanged = config.for_turn(false, true, true);
            assert_eq!(unchanged.sandbox.as_deref(), explicit);
            assert_eq!(unchanged.approval_policy, config.approval_policy);
        }
        assert_eq!(
            config.for_turn(false, false, false).sandbox.as_deref(),
            explicit
        );
        let reviewer = config.for_turn(true, true, true);
        for (turn, mode, policy) in [
            (&writer, expected, r#"approval_policy="on-request""#),
            (&reviewer, "read-only", r#"approval_policy="never""#),
        ] {
            for resume in [None, Some("saved")] {
                let args = build_codex_exec_args(
                    "model",
                    Path::new("/work"),
                    true,
                    None,
                    Path::new("/out"),
                    resume,
                    turn,
                );
                assert_eq!(&args[..5], ["exec", "-s", mode, "-c", policy]);
                assert_eq!(&args[5..7], ["-C", "/work"]);
                assert_eq!(args[7], if resume.is_some() { "resume" } else { "--json" });
            }
        }
    }
}

#[cfg(unix)]
use super::super::{CodexCommand, CodexRunner, CodexRuntimeMode};
#[cfg(unix)]
use nit_core::state::AutoGrant;
#[cfg(unix)]
use std::{fs, os::unix::fs::PermissionsExt, time::Duration};

#[cfg(unix)]
fn send_turn(runner: &CodexRunner, cwd: &Path, mode: &str, resume: bool) {
    let auto = match mode {
        "auto" | "review" => Some(AutoGrant::new()),
        "revoked" => {
            let grant = AutoGrant::new();
            grant.revoke();
            Some(grant)
        }
        _ => None,
    };
    assert!(runner.send(CodexCommand::RunTurn {
        model: "test".into(),
        cwd: cwd.to_owned(),
        mission_id: None,
        resume_thread_id: Some("thread".into()),
        persist_session: true,
        reasoning_effort: None,
        prompt: "continue".into(),
        read_only: mode == "review",
        workspace_edits: mode == "workspace",
        auto,
    }));
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match runner
            .events
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap()
        {
            AgentBusEvent::TurnStarted {
                resume_thread_id, ..
            } => assert_eq!(resume_thread_id.is_some(), resume, "{mode}"),
            AgentBusEvent::TurnCompleted { .. } => break,
            AgentBusEvent::TurnFailed { message, .. } => panic!("{message}"),
            _ => {}
        }
    }
}

#[cfg(unix)]
#[test]
fn mcp_resumes_only_known_threads_with_unchanged_workspace_and_sandbox() {
    let dir = tempfile::tempdir().unwrap();
    let executable = dir.path().join("codex");
    fs::write(
        &executable,
        r#"#!/bin/sh
set -eu
[ "$1" = help ] && exit 0
read -r init
echo '{"id":1,"result":{}}'
read -r initialized
read -r tools
echo '{"id":2,"result":{"tools":[{"name":"codex"},{"name":"codex-reply"}]}}'
for id in 3 4 5 6 7 8 9; do
    IFS= read -r line
    printf '%s\n' "$line" >> "$0.wire"
    printf '{"id":%d,"result":{"threadId":"thread","content":"done"}}\n' "$id"
done
read -r next
"#,
    )
    .unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    let config = CodexRunnerConfig {
        executable: Some(executable),
        ..Default::default()
    };
    let runner = CodexRunner::spawn(CodexRuntimeMode::Mcp, config, None);
    for (workspace, mode, resume) in [
        ("a", "default", false),
        ("a", "workspace", false),
        ("a", "workspace", true),
        ("b", "workspace", false),
        ("b", "auto", false),
        ("b", "revoked", false),
        ("b", "review", false),
    ] {
        send_turn(&runner, &dir.path().join(workspace), mode, resume);
    }
    let calls: Vec<serde_json::Value> = fs::read_to_string(dir.path().join("codex.wire"))
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    assert!(calls[0]["params"]["arguments"].get("sandbox").is_none());
    for i in [1, 3] {
        assert_eq!(calls[i]["params"]["name"], "codex");
        assert_eq!(
            calls[i]["params"]["arguments"]["sandbox"],
            "workspace-write"
        );
        assert_eq!(calls[i]["params"]["arguments"]["approval-policy"], "never");
    }
    assert_eq!(calls[2]["params"]["name"], "codex-reply");
    assert_eq!(calls[2]["params"]["arguments"]["threadId"], "thread");
    assert_eq!(
        calls[4]["params"]["arguments"]["sandbox"],
        "danger-full-access"
    );
    assert_eq!(calls[5]["params"]["name"], "codex");
    assert!(calls[5]["params"]["arguments"].get("sandbox").is_none());
    assert_eq!(calls[6]["params"]["name"], "codex");
    assert_eq!(calls[6]["params"]["arguments"]["sandbox"], "read-only");
    assert!(calls[6]["params"]["arguments"].get("threadId").is_none());
}

#[test]
fn auto_exec_applies_both_options_before_resume() {
    let config = CodexRunnerConfig {
        approval_policy: None,
        ..Default::default()
    };
    let auto = config.for_turn(false, false, true);
    for resume in [None, Some("thread")] {
        let args = build_codex_exec_args(
            "test",
            Path::new("/work"),
            true,
            None,
            Path::new("/out"),
            resume,
            &auto,
        );
        assert_eq!(
            &args[..5],
            [
                "exec",
                "-s",
                "danger-full-access",
                "-c",
                r#"approval_policy="never""#
            ]
        );
        assert_eq!(&args[5..7], ["-C", "/work"]);
        assert_eq!(args[7], if resume.is_some() { "resume" } else { "--json" });
    }
    assert_eq!(
        config.for_turn(true, true, true).sandbox.as_deref(),
        Some("read-only")
    );
}

#[cfg(unix)]
#[test]
fn exec_does_not_inherit_auto_permissions_when_switched_off() {
    let dir = tempfile::tempdir().unwrap();
    let runner = exec_fixture(dir.path());
    for (mode, resume) in [
        ("default", false),
        ("default", true),
        ("auto", true),
        ("default", false),
        ("default", true),
        ("review", true),
    ] {
        send_turn(&runner, dir.path(), mode, resume);
    }

    let wire = fs::read_to_string(dir.path().join("codex.wire")).unwrap();
    let calls: Vec<_> = wire.lines().collect();
    assert!(calls[1].contains(" resume "));
    assert!(calls[2].starts_with(r#"exec -s danger-full-access -c approval_policy="never" -C "#));
    assert!(calls[2].contains(" resume "));
    assert!(!calls[3].contains(" resume "));
    assert!(!calls[3].contains("danger-full-access"));
    assert!(calls[4].contains(" resume "));
    assert!(calls[5].starts_with(r#"exec -s read-only -c approval_policy="never" -C "#));
    assert!(calls[5].contains(" resume "));
}

#[cfg(unix)]
fn exec_fixture(dir: &Path) -> CodexRunner {
    let executable = dir.join("codex");
    fs::write(
        &executable,
        r#"#!/bin/sh
printf '%s\n' "$*" >> "$0.wire"
while [ -f "$0.hold" ]; do sleep 0.02; done
echo '{"type":"thread.started","thread_id":"thread"}'
echo '{"type":"turn.started"}'
echo '{"type":"item.completed","item":{"type":"agent_message","text":"done"}}'
echo '{"type":"turn.completed"}'
"#,
    )
    .unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    let config = CodexRunnerConfig {
        executable: Some(executable),
        ..Default::default()
    };
    CodexRunner::spawn(CodexRuntimeMode::Exec, config, None)
}

#[cfg(unix)]
#[test]
fn revoking_auto_downgrades_a_waiting_turn_while_the_running_turn_finishes() {
    let dir = tempfile::tempdir().unwrap();
    let hold = dir.path().join("codex.hold");
    fs::write(&hold, "").unwrap();
    let runner = exec_fixture(dir.path());
    let grant = AutoGrant::new();
    let turn = |resume| CodexCommand::RunTurn {
        model: "writer".into(),
        cwd: dir.path().to_owned(),
        mission_id: None,
        resume_thread_id: resume,
        persist_session: true,
        reasoning_effort: None,
        prompt: "edit".into(),
        read_only: false,
        workspace_edits: false,
        auto: Some(grant.clone()),
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    let next = || {
        runner
            .events
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap()
    };
    assert!(runner.send(turn(None)));
    while !matches!(next(), AgentBusEvent::TurnStarted { .. }) {}
    // This lane cannot start a second turn until we release the first.
    assert!(runner.send(turn(Some("thread".into()))));
    grant.revoke();
    fs::remove_file(hold).unwrap();
    let mut completed = 0;
    while completed < 2 {
        match next() {
            AgentBusEvent::TurnCompleted { .. } => completed += 1,
            AgentBusEvent::TurnFailed { message, .. } => panic!("{message}"),
            _ => {}
        }
    }
    let wire = fs::read_to_string(dir.path().join("codex.wire")).unwrap();
    let calls: Vec<_> = wire.lines().collect();
    assert_eq!(calls.len(), 2);
    assert!(calls[0].contains("danger-full-access"));
    assert!(!calls[1].contains("danger-full-access"));
    assert!(!calls[1].contains(" resume "));
}
