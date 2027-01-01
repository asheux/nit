//! Local protocol fixtures for both interactive Auto and explicit AppServer.
use super::*;
use crate::codex_runner::app_server::{AgentBusEvent, CodexRunnerConfig, Value};
use crate::codex_runner::{CodexCommand, CodexRunner, CodexRuntimeMode};
use std::{fs, process::Command, thread};

struct Fixture {
    runner: CodexRunner,
    root: tempfile::TempDir,
}

impl Fixture {
    fn new(mode: CodexRuntimeMode) -> Self {
        let root = tempfile::tempdir().unwrap();
        let script = root.path().join("provider.py");
        fs::write(&script, r#"
import json, os, pathlib, sys
if '--help' in sys.argv or 'help' in sys.argv:
    print('app-server --listen stdio://')
    sys.exit()
log = pathlib.Path(__file__).with_suffix('.jsonl')
def record(method, **params):
    with log.open('a') as f:
        print(json.dumps(dict(pid=os.getpid(),method=method,**params)),file=f)
def send(**fields):
    print(json.dumps(fields),flush=True)
def done(thread, turn, text):
    msg = dict(type='agentMessage',phase='final_answer',text=text)
    result = dict(id=turn,status='completed',items=[msg])
    send(method='turn/completed',params=dict(threadId=thread,turn=result))
last, previous, prompt, fresh = None, None, None, 0
seq = 0
for line in sys.stdin:
    req = json.loads(line)
    method, p, ident = req.get('method'), req.get('params', {}), req.get('id')
    record(method, id=ident, params=p)
    if method == 'initialized':
        continue
    if not method:
        assert req['result']['decision'] == 'decline'
        continue
    assert ident > seq
    seq = ident
    if method == 'initialize':
        send(id=ident, result={})
    elif method == 'thread/unsubscribe':
        if prompt == 'reject unsubscribe':
            send(id=ident, error=dict(code=-32601, message='unknown method'))
        elif prompt == 'ignore unsubscribe':
            continue
        else:
            send(id=ident, result=dict(status='unsubscribed'))
    elif method in ['thread/start','thread/resume']:
        if prompt == 'disconnect before':
            sys.exit()
        if method == 'thread/start':
            fresh += 1
            if prompt != 'repeat thread':
                thread = f'{os.getpid()}-{fresh}'
        else:
            thread = p['threadId']
        sandbox = 'readOnly' if p.get('sandbox') == 'read-only' else 'workspaceWrite'
        send(id=ident, result=dict(thread=dict(id=thread),approvalPolicy=p['approvalPolicy'],
             sandbox=dict(type=sandbox)))
    elif method == 'turn/start':
        prompt = p['input'][0]['text']
        assert p['threadId'] == thread
        if prompt == 'disconnect after':
            sys.exit()
        turn = last if prompt == 'repeat turn' else str(ident)
        if prompt == 'early burst':
            for _ in range(160):
                done(previous, last, 'old turn')
                send(method='thread/status/changed', params=dict(threadId=thread))
                send(method='item/agentMessage/delta',
                     params=dict(threadId='other',turnId=turn,itemId='old',delta='wrong thread'))
            done(thread, turn, prompt)
            send(id=ident, result=dict(turn=dict(id=turn)))
            previous, last = thread, turn
            continue
        send(id=ident, result=dict(turn=dict(id=turn)))
        if last:
            done(previous, last, 'stale reply')
            send(id=867,method='item/commandExecution/requestApproval',
                 params=dict(threadId=previous,turnId=last,itemId='old',cwd=os.getcwd(),command='echo old'))
        if prompt in ('partial snapshot', 'tool after reply', 'corrected snapshot'):
            interim = dict(type='agentMessage', id='interim', text='Starting my inspection')
            tool = dict(type='commandExecution', id='cmd', status='completed')
            reply = dict(type='agentMessage', id='reply', text=prompt)
            items = [interim, tool]
            tail = [interim]
            if prompt == 'partial snapshot':
                items.append(reply)
            elif prompt == 'corrected snapshot':
                items.append(dict(reply, text='uncorrected'))
                tail.append(reply)
            for item in items:
                send(method='item/completed', params=dict(threadId=thread,turnId=turn,item=item))
            result = dict(id=turn,status='completed',items=tail)
            send(method='turn/completed',params=dict(threadId=thread,turn=result))
        elif prompt != 'wait':
            done(thread, turn, prompt)
        previous, last = thread, turn
    elif method == 'turn/interrupt':
        assert p['turnId'] == last and p['threadId'] == previous
    else:
        raise AssertionError(method)
record('eof')
"#).unwrap();
        let config = CodexRunnerConfig {
            executable: Some("python3".into()),
            fixture_script: Some(script),
            approvals: Some(Default::default()),
            approval_policy: Some("on-request".into()),
            max_parallel_turns: 1,
            ..Default::default()
        };
        let runner = CodexRunner::spawn(mode, config, None);
        Self { runner, root }
    }
    fn submit(&self, prompt: &str, resume: Option<&str>, agent: &str, cwd: &Path, read_only: bool) {
        assert!(self.runner.send(CodexCommand::RunTurn {
            model: agent.into(),
            cwd: cwd.to_owned(),
            mission_id: Some(prompt.into()),
            resume_thread_id: resume.map(str::to_owned),
            persist_session: true,
            reasoning_effort: None,
            prompt: prompt.into(),
            read_only,
            workspace_edits: !read_only,
            auto: None,
        }));
    }
    fn start(&self, prompt: &str, resume: Option<&str>) {
        self.submit(prompt, resume, "writer", self.root.path(), false);
    }
    fn outcome(&self, prompt: &str) -> Result<String, String> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match self.runner.events.recv_deadline(deadline).unwrap() {
                AgentBusEvent::TurnCompleted {
                    mission_id,
                    thread_id,
                    message,
                    ..
                } => {
                    assert_eq!(mission_id.as_deref(), Some(prompt));
                    assert_eq!(message, prompt);
                    return Ok(thread_id.unwrap());
                }
                AgentBusEvent::TurnFailed {
                    mission_id,
                    message,
                    ..
                } => {
                    assert_eq!(mission_id.as_deref(), Some(prompt));
                    return Err(message);
                }
                _ => {}
            }
        }
    }
    fn run(&self, prompt: &str, resume: Option<&str>) -> String {
        self.start(prompt, resume);
        self.outcome(prompt).unwrap()
    }
    fn records(&self, method: &str) -> Vec<Value> {
        fs::read_to_string(self.root.path().join("provider.jsonl"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .filter(|r: &Value| r["method"] == method)
            .collect()
    }
}

#[test]
fn partial_snapshot_cannot_reinstate_a_superseded_unphased_reply() {
    let fixture = Fixture::new(CodexRuntimeMode::AppServer);
    let thread = fixture.run("seed", None);
    assert_eq!(fixture.run("partial snapshot", Some(&thread)), thread);
    assert_eq!(fixture.run("corrected snapshot", Some(&thread)), thread);
    fixture.start("tool after reply", Some(&thread));
    assert!(fixture
        .outcome("tool after reply")
        .unwrap_err()
        .contains("without a final"));
}

#[test]
fn interactive_auto_reuses_process_not_conversation_or_notifications() {
    let mut fixture = Fixture::new(CodexRuntimeMode::Auto);
    let thread = fixture.run("first", None);
    fixture.start("follow-up", Some(&thread));
    fixture.start("independent", None);
    assert_eq!(fixture.outcome("follow-up").unwrap(), thread);
    assert_ne!(fixture.outcome("independent").unwrap(), thread);
    fixture.runner.shutdown();
    assert_eq!(fixture.records("initialize").len(), 1);
    assert_eq!(fixture.records("thread/resume").len(), 1);
    assert_eq!(fixture.records("thread/start").len(), 2);
    assert_eq!(
        fixture.records("thread/unsubscribe")[0]["params"]["threadId"],
        thread
    );
    assert_eq!(fixture.records("turn/start").len(), 3);
    assert_eq!(fixture.records("eof").len(), 1);
}

#[test]
fn independent_turn_requires_unsubscribe_ack_or_a_fresh_process() {
    for prompt in ["reject unsubscribe", "ignore unsubscribe"] {
        let mut fixture = Fixture::new(CodexRuntimeMode::AppServer);
        fixture.run(prompt, None);
        fixture.run("independent", None);
        fixture.runner.shutdown();
        let starts = fixture.records("thread/start");
        assert_eq!(starts.len(), 2);
        assert_ne!(starts[0]["pid"], starts[1]["pid"]);
        assert_eq!(fixture.records("thread/unsubscribe").len(), 1);
        assert_eq!(fixture.records("turn/start").len(), 2);
    }
}

#[test]
fn late_events_do_not_displace_the_new_turn_before_its_ack() {
    let fixture = Fixture::new(CodexRuntimeMode::AppServer);
    let thread = fixture.run("first", None);
    assert_eq!(fixture.run("early burst", Some(&thread)), thread);
    assert_eq!(fixture.records("initialize").len(), 1);
    assert!(fixture.records("thread/unsubscribe").is_empty());
}

#[test]
fn working_directory_lane_and_access_changes_each_retire_the_process() {
    let mut fixture = Fixture::new(CodexRuntimeMode::AppServer);
    fixture.run("first", None);
    let cwd = fixture.root.path().join("other");
    fs::create_dir(&cwd).unwrap();
    for (prompt, agent, read_only) in [
        ("cwd", "writer", false),
        ("lane", "other", false),
        ("access", "other", true),
    ] {
        fixture.submit(prompt, None, agent, &cwd, read_only);
        fixture.outcome(prompt).unwrap();
    }
    fixture.runner.shutdown();
    assert_eq!(fixture.records("initialize").len(), 4);
    assert_eq!(fixture.records("eof").len(), 4);
}

#[test]
fn reconnect_only_before_turn_submission() {
    let fixture = Fixture::new(CodexRuntimeMode::AppServer);
    let thread = fixture.run("disconnect before", None);
    assert_eq!(fixture.run("retry setup", Some(&thread)), thread);
    assert_eq!(fixture.records("initialize").len(), 2);
    fixture.start("disconnect after", Some(&thread));
    assert!(fixture
        .outcome("disconnect after")
        .unwrap_err()
        .contains("turn/start"));
    fixture.run("independent", None);
    assert_eq!(fixture.records("initialize").len(), 3);
    assert_eq!(fixture.records("turn/start").len(), 4);
}

#[test]
fn duplicate_thread_or_turn_cannot_deliver_old_messages() {
    let fixture = Fixture::new(CodexRuntimeMode::AppServer);
    fixture.run("repeat thread", None);
    fixture.start("independent", None);
    assert!(fixture
        .outcome("independent")
        .unwrap_err()
        .contains("previous thread"));
    assert_eq!(fixture.records("turn/start").len(), 1);
    let thread = fixture.run("fresh", None);
    fixture.start("repeat turn", Some(&thread));
    assert!(fixture
        .outcome("repeat turn")
        .unwrap_err()
        .contains("previous turn"));
    assert_eq!(fixture.records("turn/start").len(), 3);
}

#[test]
fn cancellation_interrupts_only_live_turn_and_reaps_its_server() {
    let fixture = Fixture::new(CodexRuntimeMode::AppServer);
    let thread = fixture.run("warm", None);
    fixture.start("wait", Some(&thread));
    let deadline = Instant::now() + Duration::from_secs(8);
    while fixture
        .runner
        .live_turn("writer", Some("wait"), fixture.root.path())
        .is_none()
    {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(10));
    }
    assert!(fixture.runner.send(CodexCommand::CancelAll));
    assert_eq!(
        fixture.outcome("wait").unwrap_err(),
        nit_core::OPERATOR_CANCEL_TURN_MESSAGE
    );
    fixture.run("after", None);
    assert_eq!(fixture.records("turn/interrupt").len(), 1);
    assert_eq!(fixture.records("initialize").len(), 2);
    assert_eq!(fixture.records("eof").len(), 1);
}

#[test]
fn idle_lane_expires_without_blocking_dispatch_or_another_request() {
    let dir = tempfile::tempdir().unwrap();
    let (events, _) = crossbeam_channel::unbounded();
    let task = Task {
        events: &events,
        agent: "writer",
        mission: &None,
        cwd: dir.path(),
        resume: None,
        persist: true,
        effort: None,
        prompt: "test",
        config: &CodexRunnerConfig::default(),
    };
    let mut cmd = Command::new("sh");
    cmd.current_dir(dir.path())
        .args(["-c", "read -r line || echo eof > finished; exec sleep 30"]);
    let mut parked = Parked::new(Rpc::connect(cmd).unwrap(), &task, "thread".into());
    parked.since -= IDLE;
    let mut idle = Idle::default();
    idle.put(parked);
    idle.reap();
    // The runner can dispatch another turn while EOF is still in flight.
    assert!(idle
        .take(LiveRoutes::default(), "writer", None)
        .parked
        .is_none());
    let closing = idle.lanes[0].rpc.closing.as_mut().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let finished = dir.path().join("finished");
    while fs::read_to_string(&finished).ok().as_deref() != Some("eof\n") {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(10));
    }
    *closing -= CLOSE_GRACE;
    idle.checked = None;
    idle.reap();
    assert!(idle.is_empty());
}

#[test]
fn replaced_worktree_at_the_same_path_uses_a_new_server() {
    let fixture = Fixture::new(CodexRuntimeMode::AppServer);
    let cwd = fixture.root.path().join("worktree");
    fs::create_dir(&cwd).unwrap();
    fixture.submit("before", None, "writer", &cwd, false);
    fixture.outcome("before").unwrap();
    fs::rename(&cwd, fixture.root.path().join("old")).unwrap();
    fs::create_dir(&cwd).unwrap();
    fixture.submit("after", None, "writer", &cwd, false);
    fixture.outcome("after").unwrap();
    assert_eq!(fixture.records("initialize").len(), 2);
}
