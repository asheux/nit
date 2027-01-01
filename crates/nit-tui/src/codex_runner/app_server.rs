//! Interactive app-server transport. Each running lane owns its stdio connection,
//! working directory, tool configuration and acknowledged provider turn ID.
mod approvals;
pub(super) mod reuse;
use reuse::{Connection, Parked};

use super::{args, CodexRunnerConfig, ExecOutput, ExecStop, ToolStages};
use crate::steering::SteerOutcome;
use nit_core::{AgentBusEvent, AgentTokenCount};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender, SyncSender},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodexLiveTurn {
    pub thread_id: String,
    pub turn_id: String,
    pub agent_id: String,
    pub mission_id: Option<String>,
    pub cwd: PathBuf,
    origin: Arc<str>,
}
impl CodexLiveTurn {
    pub fn matches_task_turn(&self, nonce: &str) -> bool {
        !nonce.is_empty()
            && nonce.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
            && self.origin.lines().rev().find_map(|line| {
                line.strip_prefix("[nit-task-turn ")
                    .and_then(|s| s.strip_suffix(']'))
                    .filter(|s| {
                        !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
                    })
            }) == Some(nonce)
    }
    pub fn matches_chat_prompt(&self, text: &str) -> bool {
        crate::steering::matches_chat_prompt(&self.origin, text, str::eq)
    }
}
struct Request {
    id: String,
    text: String,
    reply: Sender<SteerOutcome>,
}
type Route = (CodexLiveTurn, SyncSender<Request>);
#[derive(Clone, Default)]
pub(super) struct LiveRoutes(Arc<Mutex<HashMap<String, Route>>>);
impl LiveRoutes {
    pub(super) fn get(
        &self,
        agent: &str,
        mission: Option<&str>,
        cwd: &Path,
    ) -> Option<CodexLiveTurn> {
        let map = self.0.lock().ok()?;
        let (token, _) = map.get(agent)?;
        (token.mission_id.as_deref() == mission && token.cwd == cwd).then(|| token.clone())
    }
    pub(super) fn steer(
        &self,
        target: CodexLiveTurn,
        id: String,
        text: String,
    ) -> Receiver<SteerOutcome> {
        let (tx, rx) = mpsc::channel();
        let result = if id.is_empty() || id.len() > 128 || text.trim().is_empty() {
            Some(SteerOutcome::Unavailable(
                "Missing message or valid receipt ID".into(),
            ))
        } else {
            let map = self.0.lock().expect("Codex routes");
            match map.get(&target.agent_id) {
                Some((current, route)) if *current == target => route
                    .try_send(Request {
                        id,
                        text,
                        reply: tx.clone(),
                    })
                    .err()
                    .map(|e| match e {
                        mpsc::TrySendError::Disconnected(_) => SteerOutcome::Stale,
                        mpsc::TrySendError::Full(_) => {
                            SteerOutcome::Unavailable("Steering queue is full".into())
                        }
                    }),
                _ => Some(SteerOutcome::Stale),
            }
        };
        if let Some(result) = result {
            let _ = tx.send(result);
        }
        rx
    }
}

struct Rpc {
    early: std::collections::VecDeque<Value>,
    child: Child,
    workspace: Option<reuse::Workspace>,
    writer: Option<SyncSender<Value>>,
    exited: Arc<AtomicBool>,
    parked: Arc<AtomicBool>,
    reader: Option<thread::Thread>,
    retire: Arc<AtomicBool>,
    closing: Option<Instant>,
    sequence: u64,
    turns: HashMap<String, HashSet<String>>,
    retryable: bool,
    input: Receiver<Value>,
    last_heartbeat: Instant,
}
const CLOSE_GRACE: Duration = Duration::from_millis(300);
impl Rpc {
    fn spawn(cwd: &Path, agent: &str, config: &CodexRunnerConfig) -> Result<Self, String> {
        let mut args = Vec::new();
        args::push_nit_mcp_config_args(&mut args, config, agent);
        let mut command = config.command();
        command
            .current_dir(cwd)
            .args(args)
            .args(["app-server", "--listen", "stdio://"]);
        Self::connect(command)
    }
    fn connect(mut command: Command) -> Result<Self, String> {
        let (reader, writer) =
            crate::runner_output::private_output_stream().map_err(|e| e.to_string())?;
        let exited = Arc::new(AtomicBool::new(false));
        let parked = Arc::new(AtomicBool::new(false));
        let retire = Arc::new(AtomicBool::new(false));
        let stdout = ExecOutput {
            file: reader,
            parked: Some(parked.clone()),
            exited: exited.clone(),
            position: 0,
            end: None,
        };
        let workspace = command.get_current_dir().and_then(reuse::workspace);
        let child = command
            .stdin(Stdio::piped())
            .stdout(writer)
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Codex app-server failed to start: {e}"))?;
        let (write, queue) = mpsc::sync_channel::<Value>(32);
        let (output, input) = mpsc::sync_channel(64);
        // Own the child before either thread starts. On partial startup,
        // Drop closes the writer queue and reaps the server before returning.
        let mut rpc = Self {
            exited,
            parked,
            reader: None,
            retire: retire.clone(),
            closing: None,
            sequence: 0,
            turns: HashMap::new(),
            retryable: false,
            early: Default::default(),
            child,
            workspace,
            writer: Some(write),
            input,
            last_heartbeat: Instant::now(),
        };
        let mut stdin = rpc
            .child
            .stdin
            .take()
            .ok_or("Codex app-server input unavailable")?;
        thread::Builder::new()
            .name("nit-codex-rpc-writer".into())
            .spawn(move || {
                for message in queue {
                    if serde_json::to_writer(&mut stdin, &message).is_err()
                        || stdin.write_all(b"\n").and_then(|_| stdin.flush()).is_err()
                    {
                        break;
                    }
                }
            })
            .map_err(|e| format!("Failed to start Codex app-server writer: {e}"))?;
        let reader = thread::Builder::new()
            .name("nit-codex-rpc-reader".into())
            .spawn(move || {
                // The private output file is append-only. Rotate between turns
                // rather than retaining an ever-growing file for a busy lane.
                let mut bytes = 0usize;
                for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                    bytes = bytes.saturating_add(line.len() + 1);
                    if bytes >= super::STDOUT_TAIL_CAP_BYTES {
                        retire.store(true, Ordering::Release);
                    }
                    if let Ok(msg) = serde_json::from_str(&line) {
                        if output.send(msg).is_err() {
                            break;
                        }
                    }
                }
            })
            .map_err(|e| format!("Failed to start Codex app-server reader: {e}"))?;
        rpc.reader = Some(reader.thread().clone());
        Ok(rpc)
    }
    fn unpark(&self) {
        self.parked.store(false, Ordering::Release);
        if let Some(reader) = &self.reader {
            reader.unpark();
        }
    }
    fn close(&mut self) {
        self.writer.take();
        self.unpark();
        self.closing.get_or_insert_with(Instant::now);
    }
    fn alive(&mut self) -> bool {
        self.closing.is_none()
            && !self.retire.load(Ordering::Acquire)
            && matches!(self.child.try_wait(), Ok(None))
    }
    fn next_id(&mut self) -> u64 {
        self.sequence += 1;
        self.sequence
    }
    fn receive(&mut self, timeout: Duration) -> Result<Value, mpsc::RecvTimeoutError> {
        if self.child.try_wait().ok().flatten().is_some() {
            self.exited.store(true, Ordering::Release);
        }
        self.input.recv_timeout(timeout)
    }
    fn send(&self, value: Value) -> Result<(), String> {
        self.writer
            .as_ref()
            .ok_or("Codex connection closed")?
            .try_send(value)
            .map_err(|_| "Codex app-server write queue unavailable".into())
    }
    fn reject_server_request(&self, msg: &Value) -> Result<(), String> {
        if msg.get("id").is_none() || msg.get("method").is_none() {
            return Ok(());
        }
        // A headless client cannot authorize an interactive permission escalation.
        let id = &msg["id"];
        let result=match msg["method"].as_str(){
            Some("item/commandExecution/requestApproval"|"item/fileChange/requestApproval")=>json!({"decision":"decline"}),
            Some("item/permissions/requestApproval")=>json!({"permissions":{},"scope":"turn"}),
            _=>return self.send(json!({"id":id,"error":{"code":-32601,"message":"Interactive client request unavailable in Nit"}}))
        };
        self.send(json!({"id":id,"result":result}))
    }
    // Keep a single heartbeat cadence across all
    // startup requests and the handoff to the running session.
    fn heartbeat(
        &mut self,
        events: &crossbeam_channel::Sender<AgentBusEvent>,
        agent: &str,
        mission: Option<&str>,
    ) {
        if self.last_heartbeat.elapsed() >= Duration::from_secs(2) {
            let _ = events.send(AgentBusEvent::TurnHeartbeat {
                agent_id: agent.to_owned(),
                mission_id: mission.map(str::to_owned),
            });
            self.last_heartbeat = Instant::now();
        }
    }
    fn request(
        &mut self,
        method: &str,
        params: Value,
        stop: &ExecStop,
        task: &Task<'_>,
    ) -> Result<Value, String> {
        if stop.cancelled.load(Ordering::Acquire) {
            return Err(nit_core::OPERATOR_CANCEL_TURN_MESSAGE.into());
        }
        let id = self.next_id();
        let setup = matches!(method, "thread/start" | "thread/resume");
        // A slow unsubscribe is a cache miss. Start fresh rather than
        // delaying independent work for the full startup timeout.
        let timeout = if method == "thread/unsubscribe" {
            Duration::from_millis(500)
        } else {
            Duration::from_secs(30)
        };
        if let Err(error) = self.send(json!({"id":id,"method":method,"params":params})) {
            self.retryable = setup;
            return Err(error);
        }
        let start = Instant::now();
        loop {
            if stop.cancelled.load(Ordering::Acquire) {
                return Err(nit_core::OPERATOR_CANCEL_TURN_MESSAGE.into());
            }
            if start.elapsed() > timeout {
                return Err(format!("Codex {method} timed out"));
            }
            self.heartbeat(task.events, task.agent, task.mission.as_deref());
            match self.receive(Duration::from_millis(25)) {
                Ok(v) if v["id"].as_u64() == Some(id) && v.get("method").is_none() => {
                    return v.get("result").cloned().ok_or_else(|| rpc_error(&v))
                }
                Ok(v) if method == "turn/start" && v.get("id").is_none() => {
                    // The new turn ID isn't known until the ack, but a late
                    // event for an old turn mustn't fill its startup queue.
                    let p = &v["params"];
                    let Some(thread) = p["threadId"].as_str() else {
                        continue;
                    };
                    let turn = p["turnId"]
                        .as_str()
                        .or_else(|| p.pointer("/turn/id").and_then(Value::as_str));
                    if params["threadId"] != thread
                        || (turn.is_none() && v["method"] != "serverRequest/resolved")
                        || turn.is_some_and(|id| {
                            self.turns.get(thread).is_some_and(|past| past.contains(id))
                        })
                    {
                        continue;
                    }
                    if self.early.len() >= 128 {
                        return Err(
                            "Too many notifications before turn/start acknowledgement".into()
                        );
                    }
                    self.early.push_back(v);
                }
                Ok(v) => self.reject_server_request(&v)?,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(_) => {
                    self.retryable = setup;
                    return Err(format!("Codex app-server disconnected during {method}. Check codex app-server --help and your provider settings, or relaunch Nit with --codex-runtime auto."));
                }
            }
        }
    }
}
impl Drop for Rpc {
    fn drop(&mut self) {
        self.close();
        // EOF lets the server flush the rollout before a subsequent resume.
        let deadline = self.closing.unwrap() + CLOSE_GRACE;
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => {
                    self.exited.store(true, Ordering::Release);
                    return;
                }
                Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
                _ => break,
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.exited.store(true, Ordering::Release);
    }
}
fn rpc_error(value: &Value) -> String {
    super::codex_error_message(value)
        .unwrap_or("Invalid Codex app-server response")
        .to_owned()
}
fn text_input(text: &str) -> Value {
    json!([{"type":"text","text":text,"text_elements":[]}])
}
fn provider_failure(message: String) -> String {
    if let Some(label) = nit_core::agent_bus::provider_failure(&message) {
        return label.to_owned();
    }
    if message.contains("not supported when using Codex with a ChatGPT account") {
        return super::failure_label("model_not_supported")
            .unwrap()
            .to_owned();
    }
    message
}

#[test]
fn model_rejection_keeps_the_diagnosis_without_the_request() {
    let raw = r#"{"error":{"code":"model_not_found","message":"sensitive request"}}"#;
    assert_eq!(
        provider_failure(raw.into()),
        "Failed · model unavailable for this account"
    );
    assert_eq!(
        provider_failure("unrelated failure".into()),
        "unrelated failure"
    );
}

#[test]
fn server_errors_preserve_input_limits_and_distinguish_mid_turn_overflow() {
    let limit = "Input exceeds the maximum length of 1048576 characters.";
    for error in [
        json!({"message": limit}),
        json!({"code": "input_too_long", "message": limit}),
        json!({"code": -32602, "message": limit}),
    ] {
        assert_eq!(provider_failure(rpc_error(&json!({"error": error}))), limit);
    }
    let rejection = json!({"error":{"code":"input_too_long","message":"private details"}});
    assert_eq!(rpc_error(&rejection), "Failed · input too long");
    let overflow = json!({"error":{"codexErrorInfo":"contextWindowExceeded","message":limit}});
    let failure = provider_failure(super::codex_error_message(&overflow).unwrap().to_owned());
    assert_eq!(failure, "Failed · model context full");
    assert!(!nit_core::agent_bus::input_too_long(&failure));
}

struct Task<'a> {
    events: &'a crossbeam_channel::Sender<AgentBusEvent>,
    agent: &'a str,
    mission: &'a Option<String>,
    cwd: &'a Path,
    resume: Option<&'a str>,
    persist: bool,
    effort: Option<&'a str>,
    prompt: &'a str,
    config: &'a CodexRunnerConfig,
}
impl Task<'_> {
    fn connect(
        &self,
        cached: Option<Rpc>,
        stop: &ExecStop,
    ) -> Result<(Rpc, CodexLiveTurn), String> {
        if let Some(mut rpc) = cached {
            match self.open(&mut rpc, stop) {
                Ok(target) => return Ok((rpc, target)),
                // A parked process can disappear between the liveness check
                // and thread setup. Never replay a submitted turn/start.
                Err(_) if rpc.retryable => drop(rpc),
                Err(error) => return Err(error),
            }
        }
        if stop.cancelled.load(Ordering::Acquire) {
            return Err(nit_core::OPERATOR_CANCEL_TURN_MESSAGE.into());
        }
        let mut rpc = Rpc::spawn(self.cwd, self.agent, self.config)?;
        let target = self.open(&mut rpc, stop)?;
        Ok((rpc, target))
    }
    fn open(&self, rpc: &mut Rpc, stop: &ExecStop) -> Result<CodexLiveTurn, String> {
        if rpc.sequence == 0 {
            rpc.request(
                "initialize",
                json!({
                    "clientInfo": {"name":"nit","title":"Nit","version":env!("CARGO_PKG_VERSION")},
                    "capabilities": {"experimentalApi":true}
                }),
                stop,
                self,
            )?;
            rpc.send(json!({"method":"initialized"}))?;
        }
        let cwd = self
            .cwd
            .to_str()
            .ok_or("Codex app-server requires a UTF-8 working directory")?;
        let mut p = json!({"cwd":cwd,"model":args::codex_model_slug_for_agent_id(self.agent)});
        let sandbox = self.config.sandbox.as_deref();
        if let Some(sandbox) = sandbox {
            p["sandbox"] = json!(sandbox);
        }
        if let Some(policy) = &self.config.approval_policy {
            if policy == "on-failure" {
                return Err("Codex app-server does not support on-failure approvals. Relaunch with --codex-runtime exec or select another approval policy.".into());
            }
            p["approvalPolicy"] = json!(policy);
        }
        let method = if let Some(thread) = self.resume {
            p["threadId"] = json!(thread);
            p["excludeTurns"] = json!(true);
            "thread/resume"
        } else {
            p["ephemeral"] = json!(!self.persist);
            "thread/start"
        };
        let result = rpc.request(method, p, stop, self)?;
        if let Some(mode) = sandbox {
            let expected = match mode {
                "read-only" => "readOnly",
                "workspace-write" => "workspaceWrite",
                "danger-full-access" => "dangerFullAccess",
                _ => return Err(format!("Unsupported Codex sandbox {mode}")),
            };
            if result.pointer("/sandbox/type").and_then(Value::as_str) != Some(expected) {
                return Err(format!(
                    "Codex did not confirm the requested {mode} sandbox; no turn started."
                ));
            }
        }
        if let Some(policy) = &self.config.approval_policy {
            if result["approvalPolicy"].as_str() != Some(policy) {
                return Err(format!("Codex did not confirm the requested {policy} approval policy; no turn started."));
            }
        }
        let thread = result
            .pointer("/thread/id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or("Missing Codex thread ID")?;
        if self.resume.is_none() && rpc.turns.contains_key(thread) {
            return Err("Codex reused a previous thread for a new conversation".into());
        }
        if self.resume.is_some_and(|prior| prior != thread) {
            return Err("Codex resumed a different thread".into());
        }
        if result
            .pointer("/thread/status/type")
            .and_then(Value::as_str)
            == Some("active")
        {
            return Err("Codex thread already has a running turn".into());
        }
        let mut p = json!({"threadId":thread,"input":text_input(self.prompt)});
        if let Some(effort) = self.effort {
            p["effort"] = json!(effort);
        }
        let result = rpc.request("turn/start", p, stop, self)?;
        let turn = result
            .pointer("/turn/id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or("Missing Codex turn ID")?;
        if !rpc
            .turns
            .entry(thread.into())
            .or_default()
            .insert(turn.into())
        {
            return Err("Codex reused a previous turn ID".into());
        }
        Ok(CodexLiveTurn {
            thread_id: thread.into(),
            turn_id: turn.into(),
            mission_id: self.mission.clone(),
            agent_id: self.agent.to_string(),
            cwd: self.cwd.to_owned(),
            origin: self.prompt.into(),
        })
    }
}

/// Requests that reached the writer have uncertain delivery until the exact
/// response arrives. Dropping this guard resolves every outstanding waiter.
#[derive(Default)]
struct Pending {
    requests: HashMap<u64, (Instant, Sender<SteerOutcome>)>,
}
impl Drop for Pending {
    fn drop(&mut self) {
        for (_, (_, tx)) in self.requests.drain() {
            let _ = tx.send(SteerOutcome::Unknown(
                "Turn ended before Codex acknowledged the message".into(),
            ));
        }
    }
}
impl Pending {
    fn expire(&mut self) {
        self.requests.retain(|_, (start, tx)| {
            if start.elapsed() < Duration::from_secs(10) {
                true
            } else {
                let _ = tx.send(SteerOutcome::Unknown(
                    "Codex acknowledgement timed out".into(),
                ));
                false
            }
        });
    }
    fn ack(&mut self, value: &Value, target: &CodexLiveTurn) -> bool {
        let Some((_, tx)) = value["id"]
            .as_u64()
            .and_then(|id| self.requests.remove(&id))
        else {
            return false;
        };
        let outcome = if value.pointer("/result/turnId").and_then(Value::as_str)
            == Some(&target.turn_id)
        {
            SteerOutcome::Accepted
        } else if value.get("error").is_some() {
            let detail = rpc_error(value);
            let lower = detail.to_ascii_lowercase();
            if lower.contains("no active turn")
                || lower.contains("active turn mismatch")
                || lower.contains("turn id mismatch")
            {
                SteerOutcome::Stale
            } else {
                SteerOutcome::Unavailable(detail)
            }
        } else {
            SteerOutcome::Unknown("Codex acknowledgement did not match the requested turn".into())
        };
        let _ = tx.send(outcome);
        true
    }
}

struct Session<'a> {
    target: &'a CodexLiveTurn,
    events: &'a crossbeam_channel::Sender<AgentBusEvent>,
    cancel: &'a ExecStop,
    incoming: Receiver<Request>,
    tokens: Option<AgentTokenCount>,
    text: Option<String>,
    written: HashSet<PathBuf>,
    final_answer_seen: bool,
}
impl Session<'_> {
    fn observe_writes(&mut self, item: &Value) {
        if item["type"] == "fileChange" {
            for path in super::confirmed_patch_paths(item, &self.target.cwd) {
                if self.written.insert(path.clone()) {
                    let _ = self.events.send(AgentBusEvent::FileWrite {
                        agent_id: self.target.agent_id.clone(),
                        mission_id: self.target.mission_id.clone(),
                        path,
                    });
                }
            }
        }
    }

    fn observe_item(&mut self, item: &Value) {
        self.observe_writes(item);
        // Older servers omit phase. Their terminal fallback must be the last
        // completed item, never an intermediate answer before a later tool.
        if !self.final_answer_seen {
            self.text = None;
        }

        // A partial turn/completed snapshot may replay older, unphased
        // messages after the explicit answer arrived via item/completed.
        let explicit_final = item["phase"] == "final_answer";
        if item["type"] == "agentMessage"
            && (explicit_final || (!self.final_answer_seen && item["phase"].is_null()))
        {
            self.final_answer_seen = explicit_final;
            self.text = item["text"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned);
        }
    }
    fn drive(&mut self, rpc: &mut Rpc, config: &CodexRunnerConfig) -> Result<String, String> {
        let mut approvals = approvals::Approvals::new(self.target, config);
        let mut stages = ToolStages::default();
        let agent = &self.target.agent_id;
        let mission = &self.target.mission_id;
        let direct = crate::runner_output::direct_chat(agent, mission.as_deref());
        let mut streaming_item: Option<String> = None;
        let mut latest_item: Option<String> = None;
        let mut superseded = HashSet::<String>::new();
        let mut live = crate::runner_output::LiveText::default();
        let mut pending = Pending::default();
        let mut sent = HashSet::new();
        rpc.sequence = rpc.sequence.max(10);
        loop {
            if self.cancel.cancelled.load(Ordering::Acquire) {
                let id = rpc.next_id();
                let _=rpc.send(json!({"id":id,"method":"turn/interrupt","params":{"threadId":self.target.thread_id,"turnId":self.target.turn_id}}));
                return Err(nit_core::OPERATOR_CANCEL_TURN_MESSAGE.into());
            }
            pending.expire();
            live.publish(self.events, agent, mission, false);
            while let Ok(req) = self.incoming.try_recv() {
                if sent.contains(&req.id) {
                    let _ = req.reply.send(SteerOutcome::Unknown(
                        "This receipt was already submitted to Codex".into(),
                    ));
                    continue;
                }
                if pending.requests.len() >= 8 || sent.len() >= 2048 {
                    let _ = req.reply.send(SteerOutcome::Unavailable(
                        "Steering capacity reached for this turn".into(),
                    ));
                    continue;
                }
                let sequence = rpc.next_id();
                let params = json!({"threadId":self.target.thread_id,"expectedTurnId":self.target.turn_id,"clientUserMessageId":req.id,"input":text_input(&req.text)});
                if let Err(e) =
                    rpc.send(json!({"id":sequence,"method":"turn/steer","params":params}))
                {
                    let _ = req.reply.send(SteerOutcome::Unavailable(e));
                    continue;
                }
                sent.insert(req.id);
                pending
                    .requests
                    .insert(sequence, (Instant::now(), req.reply));
            }
            rpc.heartbeat(
                self.events,
                &self.target.agent_id,
                self.target.mission_id.as_deref(),
            );
            let value = if let Some(v) = rpc.early.pop_front() {
                v
            } else if let Ok(v) = rpc.input.try_recv() {
                // Process pending withdrawals and patch updates before answering.
                v
            } else {
                if !rpc.exited.load(Ordering::Acquire) {
                    approvals.respond(rpc)?;
                }
                match rpc.receive(Duration::from_millis(20)) {
                    Ok(v) => v,
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(_) => return Err("Codex app-server disconnected during turn".into()),
                }
            };
            if value.get("id").is_some() {
                if value.get("method").is_some() {
                    approvals.request(rpc, &value)?;
                } else {
                    pending.ack(&value, self.target);
                }
                continue;
            }
            let p = &value["params"];
            if p["threadId"].as_str() != Some(&self.target.thread_id) {
                continue;
            }
            if value["method"] == "serverRequest/resolved" {
                if p.get("turnId").is_none_or(|id| id == &self.target.turn_id) {
                    approvals.withdraw(&p["requestId"]);
                }
                continue;
            }
            if p["turnId"]
                .as_str()
                .or_else(|| p.pointer("/turn/id").and_then(Value::as_str))
                != Some(&self.target.turn_id)
            {
                continue;
            }
            approvals.observe(rpc, &value)?;
            let method = value["method"].as_str().unwrap_or_default();
            if let Some(stage) = stages.observe(method, &p["item"]) {
                let _ = self.events.send(AgentBusEvent::TurnStage {
                    agent_id: self.target.agent_id.clone(),
                    mission_id: self.target.mission_id.clone(),
                    stage: stage.into(),
                });
            }
            match method {
                "item/started" if p["item"]["type"] == "agentMessage" => {
                    // Swarm replies can contain task mail or other structured
                    // output. Only explicit public commentary may stream there.
                    // Direct chat also accepts answers from older servers
                    // that omit the phase.
                    let item = &p["item"];
                    live = Default::default();
                    let eligible = item["phase"] == "commentary"
                        || (direct && (item["phase"].is_null() || item["phase"] == "final_answer"));
                    streaming_item = item["id"]
                        .as_str()
                        .filter(|id| eligible && !id.is_empty())
                        .map(str::to_owned);
                }
                "item/agentMessage/delta"
                    if streaming_item.is_some()
                        && p["itemId"].as_str() == streaming_item.as_deref() =>
                {
                    live.push(p["delta"].as_str());
                }
                "item/completed" => {
                    let id = p["item"]["id"].as_str().filter(|s| !s.is_empty());
                    if id.is_some_and(|id| superseded.contains(id)) {
                        self.observe_writes(&p["item"]);
                        continue;
                    }
                    if latest_item.as_deref() != id {
                        superseded.extend(latest_item.take());
                        latest_item = id.map(str::to_owned);
                    }
                    let matched = streaming_item.is_some()
                        && streaming_item.as_deref() == p["item"]["id"].as_str();
                    if matched {
                        streaming_item = None;
                        live.publish(self.events, agent, mission, true);
                    }
                    // Some servers send a correction on completion, others
                    // just repeat the deltas that are already on screen.
                    if !matched || !p["item"]["text"].as_str().is_some_and(|s| live.matches(s)) {
                        super::publish_commentary(
                            self.events,
                            agent,
                            mission.as_deref(),
                            &p["item"],
                            "agentMessage",
                        );
                    }
                    self.observe_item(&p["item"]);
                }
                "thread/tokenUsage/updated" => {
                    if let Some(usage) = p
                        .pointer("/tokenUsage/last/totalTokens")
                        .and_then(Value::as_u64)
                        .and_then(|n| u32::try_from(n).ok())
                    {
                        let tokens = AgentTokenCount {
                            total_tokens: usage,
                            context_window: p
                                .pointer("/tokenUsage/modelContextWindow")
                                .and_then(Value::as_u64)
                                .and_then(|n| u32::try_from(n).ok())
                                .unwrap_or(0),
                        };
                        let _ = self.events.send(AgentBusEvent::TokenCount {
                            agent_id: self.target.agent_id.clone(),
                            mission_id: self.target.mission_id.clone(),
                            token_count: tokens.clone(),
                        });
                        self.tokens = Some(tokens);
                    }
                }
                "turn/completed" => {
                    if approvals.pending() {
                        rpc.retire.store(true, Ordering::Release);
                    }
                    let turn = &p["turn"];
                    if let Some(items) = turn["items"].as_array() {
                        // Partial snapshots can end before the most recent
                        // completed item. They can confirm file changes, but
                        // cannot reinstate an older unphased answer.
                        let stale_tail = items
                            .last()
                            .and_then(|item| item["id"].as_str())
                            .is_some_and(|id| superseded.contains(id));
                        for item in items {
                            if stale_tail
                                && (self.final_answer_seen || item["phase"] != "final_answer")
                            {
                                self.observe_writes(item);
                            } else {
                                self.observe_item(item);
                            }
                        }
                    }
                    return match turn["status"].as_str() {
                        Some("completed") => self
                            .text
                            .take()
                            .ok_or_else(|| "Codex completed without a final agent message".into()),
                        Some("interrupted") => Err(nit_core::OPERATOR_CANCEL_TURN_MESSAGE.into()),
                        _ => Err(super::codex_error_message(turn)
                            .unwrap_or("Codex turn failed")
                            .into()),
                    };
                }
                _ => {}
            }
        }
    }
}
#[allow(clippy::too_many_arguments)]
pub(super) fn run(
    events: &crate::verification::ProviderEvents,
    agent: String,
    cwd: PathBuf,
    mission: Option<String>,
    resume: Option<String>,
    persist: bool,
    effort: Option<String>,
    prompt: String,
    config: CodexRunnerConfig,
    cancel: Arc<ExecStop>,
    mut connection: Connection,
) -> Option<Parked> {
    let mut parked = None;
    let mut connected = false;
    let mut thread_id = resume.clone();
    let mut token_count = None;
    let run = (|| {
        let task = Task {
            events: events.unobserved(),
            agent: &agent,
            mission: &mission,
            cwd: &cwd,
            resume: resume.as_deref(),
            persist,
            effort: effort.as_deref(),
            prompt: &prompt,
            config: &config,
        };
        let (mut rpc, target) = task.connect(connection.checkout(&task, &cancel), &cancel)?;
        let routes = &connection.routes;
        connected = true;
        thread_id = (persist || resume.is_some()).then(|| target.thread_id.clone());
        crate::swarm::report_provider_followup_input(
            events.unobserved(),
            &agent,
            mission.as_deref(),
            &prompt,
        );
        let (tx, rx) = mpsc::sync_channel(8);
        routes
            .0
            .lock()
            .expect("Codex routes")
            .insert(agent.clone(), (target.clone(), tx));
        let _ = events.send(AgentBusEvent::McpStatus {
            status: nit_core::McpStatus {
                state: nit_core::McpConnectionState::Connected,
                endpoint: "codex app-server (stdio)".into(),
                last_error: None,
                latency_ms: None,
            },
        });
        let mut session = Session {
            target: &target,
            events: events.unobserved(),
            cancel: &cancel,
            incoming: rx,
            tokens: None,
            text: None,
            written: Default::default(),
            final_answer_seen: false,
        };
        let result = session.drive(&mut rpc, &config);
        routes.0.lock().expect("Codex routes").remove(&agent);
        for req in session.incoming.try_iter() {
            let _ = req.reply.send(SteerOutcome::Stale);
        }
        token_count = session.tokens.take();
        if result.is_ok() && !cancel.cancelled.load(Ordering::Acquire) && rpc.alive() {
            parked = Some(Parked::new(rpc, &task, target.thread_id.clone()));
        }
        result
    })();
    if !connected {
        if let Err(message) = &run {
            let aborted = message == nit_core::OPERATOR_CANCEL_TURN_MESSAGE;
            let _ = events.send(AgentBusEvent::McpStatus {
                status: nit_core::McpStatus {
                    state: if aborted {
                        nit_core::McpConnectionState::Disconnected
                    } else {
                        nit_core::McpConnectionState::Error
                    },
                    endpoint: "codex app-server (stdio)".into(),
                    latency_ms: None,
                    last_error: (!aborted).then(|| message.to_owned()),
                },
            });
        }
    }
    if run.is_ok() {
        cancel.remember_default_thread(thread_id.as_deref(), Some(&cwd));
    }
    let event = match run {
        Ok(message) => AgentBusEvent::TurnCompleted {
            agent_id: agent,
            mission_id: mission,
            thread_id,
            token_count,
            message,
        },
        Err(message) => AgentBusEvent::TurnFailed {
            agent_id: agent,
            mission_id: mission,
            thread_id,
            token_count,
            message: provider_failure(message),
        },
    };
    let _ = events.send(event);
    parked
}

#[cfg(test)]
#[path = "../tests/codex_app_server.rs"]
mod tests;
