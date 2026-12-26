use super::*;

#[test]
fn unsupported_or_ambiguous_requests_are_never_queued() {
    let target = CodexLiveTurn {
        thread_id: "thread".into(),
        turn_id: "turn".into(),
        agent_id: "writer".into(),
        mission_id: None,
        cwd: "/work".into(),
        origin: "question".into(),
    };
    let queue = ApprovalQueue::default();
    let config = CodexRunnerConfig {
        approval_policy: Some("on-request".into()),
        approvals: Some(queue.clone()),
        ..Default::default()
    };
    let approvals = Approvals::new(&target, &config);
    let command = json!({"id":0,"method":COMMAND,"params":{
        "threadId":"thread","turnId":"turn","itemId":"cmd","cwd":"/work","command":"echo example"
    }});
    for (name, value) in [
        ("command", json!(null)),
        ("cwd", json!("relative")),
        ("threadId", json!("another")),
        ("turnId", json!("another")),
        ("itemId", json!("")),
        ("kind", json!("writeStdin")),
        ("environmentId", json!("remote")),
        ("availableDecisions", json!(["acceptForSession", "cancel"])),
        ("additionalPermissions", json!({"unknown":{"enabled":true}})),
        ("command", json!("x".repeat(MAX_DETAILS))),
    ] {
        let mut invalid = command.clone();
        invalid["params"][name] = value;
        assert!(approvals.prepare(&invalid).is_none(), "{name}");
    }
    for turn in [
        config.for_turn(true, true, false),
        config.for_turn(false, false, true),
        CodexRunnerConfig {
            approval_policy: Some("never".into()),
            ..config.clone()
        },
        CodexRunnerConfig {
            sandbox: Some("read-only".into()),
            ..config.clone()
        },
        CodexRunnerConfig {
            approvals: None,
            ..config.clone()
        },
    ] {
        assert!(Approvals::new(&target, &turn).prepare(&command).is_none());
    }
    for permissions in [
        json!({}),
        json!({"network":{"enabled":"yes"}}),
        json!({"network":{"enabled":true},"extra":true}),
        json!({"fileSystem":{"write":["relative"]}}),
        json!({"fileSystem":{"entries":[{"access":"write","path":{"type":"special"}}]}}),
    ] {
        assert!(describe_permissions(&permissions).is_none());
    }
    assert!(queue.pending().is_none());
}

#[cfg(unix)]
mod wire {
    use super::*;
    use crate::codex_runner::{CodexCommand, CodexRunner, CodexRuntimeMode};
    use nit_core::{approval::PendingApproval, AgentBusEvent};
    use std::{
        fs, thread,
        time::{Duration, Instant},
    };

    struct Fixture {
        runner: CodexRunner,
        queue: ApprovalQueue,
        dir: tempfile::TempDir,
        deadline: Instant,
    }

    impl Fixture {
        fn start(script: &str) -> Self {
            let dir = tempfile::tempdir().unwrap();
            // Rpc starts the executable with "app-server" as its first
            // argument in this directory. Let Python read it as data. A
            // parallel fork can briefly hold a just-written executable
            // open for writing and cause ETXTBSY on Linux.
            let setup = r#"
import json, pathlib, sys, time
if '--help' in sys.argv or 'help' in sys.argv:
    sys.exit()
def send(**fields):
    print(json.dumps(fields), flush=True)
def read():
    return json.loads(input())
def expect(id, result):
    assert read() == dict(id=id, result=result)
assert read()['method'] == 'initialize'
send(id=1,result={})
assert read()['method'] == 'initialized'
assert read()['params']['approvalPolicy'] == 'on-request'
send(id=2,result=dict(thread=dict(id='thread'),approvalPolicy='on-request',sandbox=dict(type='workspaceWrite')))
assert read()['method'] == 'turn/start'
send(id=3,result=dict(turn=dict(id='turn')))
def notify(method, **fields):
    send(method=method,params=dict(threadId='thread',turnId='turn',**fields))
def ask(id, tool, item, **fields):
    notify_request = dict(threadId='thread',turnId='turn',itemId=item,startedAtMs=1)
    notify_request.update(fields)
    send(id=id,method=f'item/{tool}/requestApproval',params=notify_request)
def command(id, **fields):
    ask(id, 'commandExecution', 'cmd', cwd='/tmp/working dir', command='echo private-marker', **fields)
def finish():
    notify('turn/completed', turn=dict(id='turn',status='completed',items=[dict(type='agentMessage',text='done')]))
def wait_for(name):
    while not pathlib.Path(name).exists():
        time.sleep(.01)
"#;
            fs::write(dir.path().join("app-server"), format!("{setup}\n{script}")).unwrap();
            let queue = ApprovalQueue::default();
            let config = CodexRunnerConfig {
                executable: Some("python3".into()),
                approvals: Some(queue.clone()),
                approval_policy: Some("on-request".into()),
                ..Default::default()
            };
            let runner = CodexRunner::spawn(CodexRuntimeMode::AppServer, config, None);
            assert!(runner.send(CodexCommand::RunTurn {
                model: "writer".into(),
                cwd: dir.path().to_owned(),
                mission_id: Some("mission".into()),
                resume_thread_id: None,
                persist_session: true,
                reasoning_effort: None,
                prompt: "question".into(),
                read_only: false,
                workspace_edits: true,
                auto: None,
            }));
            Self {
                runner,
                queue,
                dir,
                deadline: Instant::now() + Duration::from_secs(8),
            }
        }

        fn pending(&self) -> PendingApproval {
            loop {
                if let Some(entry) = self.queue.pending() {
                    assert_eq!(entry.request.agent, "writer");
                    assert_eq!(entry.request.provider, "Codex");
                    assert_eq!(entry.request.mission.as_deref(), Some("mission"));
                    assert_eq!(entry.request.cwd, self.dir.path());
                    return entry;
                }
                if Instant::now() >= self.deadline {
                    for event in self.runner.events.try_iter() {
                        if let AgentBusEvent::TurnFailed { message, .. } = event {
                            assert!(!message.contains("private-marker"));
                            panic!("turn failed before approval: {message}");
                        }
                    }
                    panic!("no approval arrived before the fixture deadline");
                }
                thread::sleep(Duration::from_millis(10));
            }
        }

        fn next(&self) -> AgentBusEvent {
            let event = self
                .runner
                .events
                .recv_timeout(self.deadline.saturating_duration_since(Instant::now()))
                .unwrap();
            assert!(!format!("{event:?}").contains("private-marker"));
            event
        }

        fn finish(&self) {
            loop {
                match self.next() {
                    AgentBusEvent::TurnCompleted { message, .. } => {
                        assert_eq!(message, "done");
                        break;
                    }
                    AgentBusEvent::TurnFailed { message, .. } => panic!("{message}"),
                    _ => {}
                }
            }
            assert!(self.queue.pending().is_none());
        }
    }

    #[test]
    fn exact_decisions_cover_command_patch_and_turn_permissions_while_heartbeats_continue() {
        let fixture = Fixture::start(
            r#"
command(0,turnId='wrong')
expect(0,dict(decision='decline'))
ask(1,'fileChange','missing')
expect(1,dict(decision='decline'))
notify('item/started',item=dict(type='commandExecution',id='cmd',command='echo private-marker',cwd='/tmp/working dir'))
ask('mismatch','commandExecution','cmd',cwd='/tmp/working dir',command='different command')
expect('mismatch',dict(decision='decline'))
command(2,kind='command',environmentId='local',reason='Check tools',availableDecisions=['accept','cancel'],
        additionalPermissions={'network':{'enabled':True}},proposedExecpolicyAmendment=['echo'])
expect(2,dict(decision='accept'))
patch=[dict(path='before.rs',kind=dict(type='update',move_path='after.rs'),diff='-old\n+new\n')]
notify('item/started',item=dict(type='fileChange',id='patch',changes=patch,status='inProgress'))
ask('persist','fileChange','patch',grantRoot='/')
expect('persist',dict(decision='decline'))
ask('patch-id','fileChange','patch')
expect('patch-id',dict(decision='accept'))
profile=dict(fileSystem=dict(read=['/input'],entries=[dict(access='write',path=dict(type='path',path='/output'))]),network=None)
ask(4,'permissions','access',cwd='/work',permissions=profile)
expect(4,dict(scope='turn',permissions=profile))
ask(5,'permissions','network',cwd='/work',permissions=dict(network=dict(enabled=True)))
expect(5,dict(scope='turn',permissions={}))
command(6)
expect(6,dict(decision='decline'))
finish()
"#,
        );
        let first = fixture.pending();
        for text in [
            "private-marker",
            "/tmp/working dir",
            "Check tools",
            "Network access requested",
            "outside the sandbox",
        ] {
            assert!(first.request.details.contains(text));
        }
        while !matches!(fixture.next(), AgentBusEvent::TurnHeartbeat { .. }) {}
        assert!(fixture.queue.resolve(first.id, true));
        let file = fixture.pending();
        for text in ["before.rs", "after.rs", "-old", "+new"] {
            assert!(file.request.details.contains(text));
        }
        assert!(fixture.queue.resolve(file.id, true));
        let permissions = fixture.pending();
        assert_eq!(
            permissions.request.action,
            nit_core::approval::TURN_PERMISSION
        );
        assert!(permissions.request.details.contains("/input"));
        assert!(permissions.request.details.contains("/output"));
        assert!(fixture.queue.resolve(permissions.id, true));
        assert!(fixture.queue.resolve(fixture.pending().id, false));
        assert!(fixture.queue.resolve(fixture.pending().id, false));
        fixture.finish();
    }

    #[test]
    fn withdrawals_and_patch_replacements_retire_old_decisions() {
        let fixture = Fixture::start(
            r#"
command(7)
wait_for('withdraw')
send(method='serverRequest/resolved',params=dict(threadId='thread',requestId=7))
notify('item/started',item=dict(type='fileChange',id='patch',changes=[dict(path='original',kind=dict(type='add'),diff='one')]))
ask(8,'fileChange','patch')
wait_for('update')
notify('item/fileChange/patchUpdated',itemId='patch',changes=[dict(path='replacement',kind=dict(type='add'),diff='two')])
expect(8,dict(decision='decline'))
ask(9,'fileChange','patch')
expect(9,dict(decision='decline'))
finish()
"#,
        );
        let mut prior = fixture.pending();
        for signal in ["withdraw", "update"] {
            fs::write(fixture.dir.path().join(signal), "").unwrap();
            loop {
                let next = fixture.pending();
                if next.id != prior.id {
                    assert!(!fixture.queue.resolve(prior.id, true));
                    prior = next;
                    break;
                }
                assert!(Instant::now() < fixture.deadline);
                thread::sleep(Duration::from_millis(10));
            }
        }
        assert!(prior.request.details.contains("replacement"));
        assert!(fixture.queue.resolve(prior.id, false));
        fixture.finish();
    }

    #[test]
    fn cancelling_the_turn_withdraws_the_prompt() {
        let fixture = Fixture::start("command(3)\nassert read()['method']=='turn/interrupt'");
        let before = fixture.pending();
        assert!(fixture.runner.send(CodexCommand::CancelTurn {
            agent_id: "writer".into()
        }));
        loop {
            if let AgentBusEvent::TurnFailed { message, .. } = fixture.next() {
                assert_eq!(message, nit_core::OPERATOR_CANCEL_TURN_MESSAGE);
                break;
            }
        }
        assert!(fixture.queue.pending().is_none());
        assert!(!fixture.queue.resolve(before.id, true));
    }
}
