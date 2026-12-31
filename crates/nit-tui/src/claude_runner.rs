use crate::runner_output::direct_chat;
use crate::verification::{ProviderEvents, TurnProof};
mod approvals;
mod live;
mod partial;
use crossbeam_channel::{Receiver, Sender};
pub use live::ClaudeLiveTurn;
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use nit_core::{AgentBusEvent, AgentTokenCount, McpConnectionState, McpStatus};

use crate::claude_pool::{
    build_stream_json_envelope, pool_enabled_from_env, pool_size_from_env, ClaudePool, PoolWorker,
    RecycleReason, SpawnedChild, WorkerKey, WorkerSpawn,
};
use crate::swarm::is_provider_quota_exhausted_in_result;

#[derive(Clone, Debug)]
pub struct ClaudeRunnerConfig {
    /// Absolute path found during discovery, including installations outside PATH.
    pub executable: Option<PathBuf>,
    // Run generated fixtures as interpreter input. Concurrent cold launches
    // of new executables on macOS can exceed the real protocol deadlines.
    #[cfg(test)]
    pub fixture_script: Option<PathBuf>,
    /// Use the same interpreter search path that succeeded during discovery.
    pub search_path: Option<std::ffi::OsString>,
    pub max_parallel_turns: usize,
    /// Explicit Claude CLI `--permission-mode`, if configured.
    pub permission_mode: Option<String>,
    /// Foreground Nit session available to answer one-time tool requests.
    pub approvals: Option<nit_core::approval::ApprovalQueue>,
}

impl Default for ClaudeRunnerConfig {
    fn default() -> Self {
        Self {
            executable: None,
            #[cfg(test)]
            fixture_script: None,
            search_path: None,
            max_parallel_turns: usize::MAX,
            permission_mode: None,
            approvals: None,
        }
    }
}

impl ClaudeRunnerConfig {
    fn for_turn(&self, read_only: bool, workspace_edits: bool, auto: bool) -> Self {
        let mut config = self.clone();
        if read_only || auto || config.permission_mode.is_some() {
            config.approvals = None;
        }
        if !read_only && config.permission_mode.is_none() {
            if auto {
                config.permission_mode = Some("auto".into());
            } else if workspace_edits {
                config.permission_mode = Some("acceptEdits".into());
            }
        }
        config
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(
            self.executable
                .as_deref()
                .unwrap_or_else(|| Path::new("claude")),
        );
        #[cfg(test)]
        cmd.args(&self.fixture_script);
        if let Some(path) = &self.search_path {
            cmd.env("PATH", path);
        }
        cmd
    }
}

#[derive(Clone, Debug)]
pub enum ClaudeCommand {
    RunTurn {
        model: String,
        cwd: PathBuf,
        mission_id: Option<String>,
        /// Resume an existing Claude session id when present.
        resume_session_id: Option<String>,
        /// When false, run the turn with `--no-session-persistence`.
        /// When true, persist the session so future turns can resume it.
        persist_session: bool,
        effort: Option<String>,
        prompt: String,
        /// Restrict the turn to read-only tools (no Write/Edit/Bash). Used for
        /// shadow advisory agents that must not modify the workspace.
        read_only: bool,
        workspace_edits: bool,
        auto: Option<nit_core::state::AutoGrant>,
        /// Override for `--max-turns`. When `None` the runner uses
        /// `DEFAULT_MAX_TURNS`. Integrator tasks run real verify loops
        /// (clippy → test → fmt → fix → re-check) and routinely need more
        /// than the default budget.
        max_turns: Option<u32>,
    },
    Shutdown,
    /// Cancel any in-flight turn for `agent_id` (kills the subprocess via
    /// the per-turn `cancel` AtomicBool) and drop matching queued turns.
    /// Idempotent — no-op if the agent has no in-flight or queued work.
    CancelTurn {
        agent_id: String,
    },
    /// Cancel every in-flight turn and drop the entire queue.
    CancelAll,
}

pub const DEFAULT_MAX_TURNS: u32 = 50;
/// Budget for swarm support roles (proposer, judge, review, test, research).
/// These roles are read-only but perform deep recon — reading many files,
/// greping for symbols, collecting evidence — before producing a substantial
/// proposal/critique. The plain-chat default of 50 gets exhausted quickly on
/// non-trivial scopes (e.g. proposing a refactor plan for a 13k-line module
/// routinely needs 100+ read/grep turns).
pub const SWARM_SUPPORT_MAX_TURNS: u32 = 200;
/// Budget for the integrator — the single writer. Runs verify loops
/// (clippy → test → fmt → fix → re-check) on top of the actual edits, so the
/// envelope has to be large enough for the whole write/verify cycle.
pub const INTEGRATOR_MAX_TURNS: u32 = 500;

pub struct ClaudeRunner {
    pub(crate) proof: TurnProof,
    live: live::Registry,
    cmd_tx: Sender<ClaudeCommand>,
    pub events: Receiver<AgentBusEvent>,
    shutdown: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl ClaudeRunner {
    /// No worker, provider discovery or live command receiver. Sends fail
    /// immediately even if a stale pane attempts to use this provider.
    pub(crate) fn disabled() -> Self {
        Self::channel_pair().0
    }

    #[cfg(test)]
    pub(crate) fn test_channel() -> (Self, Receiver<ClaudeCommand>) {
        Self::channel_pair()
    }

    fn channel_pair() -> (Self, Receiver<ClaudeCommand>) {
        let (cmd_tx, commands) = crossbeam_channel::unbounded();
        let (_, events) = crossbeam_channel::unbounded();
        (
            Self {
                proof: Default::default(),
                live: Default::default(),
                cmd_tx,
                events,
                shutdown: Arc::new(AtomicBool::new(false)),
                handle: None,
            },
            commands,
        )
    }

    pub fn spawn(config: ClaudeRunnerConfig) -> Self {
        let pool = if pool_enabled_from_env() {
            let cap = pool_size_from_env();
            let spawner: Box<dyn WorkerSpawn> = Box::new(ClaudeCliSpawner::new(config.clone()));
            Some(ClaudePool::new(cap, spawner))
        } else {
            None
        };
        Self::spawn_with_pool(config, pool)
    }

    pub(crate) fn spawn_with_pool(
        config: ClaudeRunnerConfig,
        pool: Option<Arc<ClaudePool>>,
    ) -> Self {
        let (cmd_tx, cmd_rx) = crossbeam_channel::unbounded();
        let (event_tx, event_rx) = crossbeam_channel::unbounded();
        let proof = TurnProof::default();
        let event_tx = proof.events(event_tx);
        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_worker = Arc::clone(&shutdown);
        let live = live::Registry::default();
        let sessions = live.clone();
        let handle = thread::Builder::new()
            .name("nit-claude".into())
            .spawn(move || runner_loop(config, shutdown_worker, cmd_rx, event_tx, pool, sessions))
            .expect("spawn claude runner");
        Self {
            proof,
            live,
            cmd_tx,
            events: event_rx,
            shutdown,
            handle: Some(handle),
        }
    }

    pub fn live_turn(
        &self,
        agent_id: &str,
        mission_id: Option<&str>,
        cwd: &Path,
    ) -> Option<ClaudeLiveTurn> {
        self.live.lookup(agent_id, mission_id, cwd)
    }
    pub fn steer(
        &self,
        target: ClaudeLiveTurn,
        id: String,
        text: String,
    ) -> mpsc::Receiver<crate::steering::SteerOutcome> {
        self.live.steer(target, id, text)
    }
    // Returns `false` when the runner channel is disconnected (shut down or crashed).
    pub fn send(&self, command: ClaudeCommand) -> bool {
        self.cmd_tx.send(command).is_ok()
    }

    pub fn shutdown(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
        let _ = self.cmd_tx.send(ClaudeCommand::Shutdown);
        let Some(handle) = self.handle.take() else {
            return;
        };

        let (done_tx, done_rx) = mpsc::channel();
        let _ = thread::Builder::new()
            .name("nit-claude-join".into())
            .spawn(move || {
                let _ = handle.join();
                let _ = done_tx.send(());
            });
        let _ = done_rx.recv_timeout(Duration::from_millis(400));
    }
}

impl Drop for ClaudeRunner {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn cancel_queued_turns(
    queue: &mut VecDeque<ClaudeCommand>,
    event_tx: &Sender<AgentBusEvent>,
    agent: Option<&str>,
) {
    queue.retain(|command| {
        let ClaudeCommand::RunTurn {
            model, mission_id, ..
        } = command
        else {
            return true;
        };
        if agent.is_some_and(|id| id != model) {
            return true;
        }
        let _ = event_tx.send(AgentBusEvent::TurnFailed {
            agent_id: model.clone(),
            mission_id: mission_id.clone(),
            thread_id: None,
            token_count: None,
            message: nit_core::OPERATOR_CANCEL_TURN_MESSAGE.into(),
        });
        false
    });
}

fn runner_loop(
    config: ClaudeRunnerConfig,
    _shutdown: Arc<AtomicBool>,
    cmd_rx: Receiver<ClaudeCommand>,
    event_tx: ProviderEvents,
    pool: Option<Arc<ClaudePool>>,
    live: live::Registry,
) {
    let mut seq = 0u64;
    let mut queue: VecDeque<ClaudeCommand> = VecDeque::new();
    let mut active: HashMap<String, ActiveTurn> = HashMap::new();
    let (done_tx, done_rx) = crossbeam_channel::unbounded::<String>();
    let max_parallel = config.max_parallel_turns.max(1);

    loop {
        // The command channel includes operator cancellations, so service
        // pending commands before a completion unlocks another queued turn.
        let cmd = crossbeam_channel::select_biased! {
            recv(cmd_rx) -> cmd => Some(cmd.unwrap_or(ClaudeCommand::Shutdown)),
            recv(done_rx) -> agent => {
                if let Ok(agent) = agent {
                    if let Some(turn) = active.remove(&agent) {
                        let _ = turn.handle.join();
                    }
                }
                None
            }
        };
        match cmd {
            Some(cmd @ ClaudeCommand::RunTurn { .. }) => queue.push_back(cmd),
            Some(ClaudeCommand::Shutdown) => break,
            Some(ClaudeCommand::CancelTurn { agent_id }) => {
                if let Some(turn) = active.get(&agent_id) {
                    turn.cancel.store(true, Ordering::Release);
                }
                cancel_queued_turns(&mut queue, event_tx.unobserved(), Some(&agent_id));
            }
            Some(ClaudeCommand::CancelAll) => {
                cancel_queued_turns(&mut queue, event_tx.unobserved(), None);
                for turn in active.values() {
                    turn.cancel.store(true, Ordering::Release);
                }
            }
            None => {}
        }
        while active.len() < max_parallel {
            let idx = queue.iter().position(|cmd| match cmd {
                ClaudeCommand::RunTurn { model, .. } => !active.contains_key(model),
                _ => false,
            });
            let Some(idx) = idx else {
                break;
            };
            let Some(cmd) = queue.remove(idx) else {
                break;
            };
            let ClaudeCommand::RunTurn {
                model,
                cwd,
                mission_id,
                resume_session_id,
                persist_session,
                effort,
                prompt,
                read_only,
                workspace_edits,
                auto,
                max_turns,
            } = cmd
            else {
                continue;
            };
            let auto = auto.is_some_and(|grant| grant.active());
            let turn_config = config.for_turn(read_only, workspace_edits, auto);
            // The foreground permission channel belongs to a single child.
            let use_pool = turn_config.approvals.is_none()
                && config.permission_mode == turn_config.permission_mode;
            // A cold resume updates the saved session outside the parked
            // worker. Retire its stale context before changing permissions.
            if !use_pool {
                if let (Some(pool), Some(id)) = (&pool, &resume_session_id) {
                    pool.retire_session(id);
                }
            }
            let _ = event_tx.send(AgentBusEvent::McpStatus {
                status: McpStatus {
                    state: McpConnectionState::Connecting,
                    endpoint: claude_endpoint_label(&model, resume_session_id.as_deref()),
                    latency_ms: None,
                    last_error: None,
                },
            });
            let _ = event_tx.send(AgentBusEvent::TurnStarted {
                agent_id: model.clone(),
                mission_id: mission_id.clone(),
                resume_thread_id: resume_session_id.clone(),
            });
            seq = seq.wrapping_add(1);
            let agent = model.clone();
            let Some(turn) = spawn_turn_worker(
                &event_tx,
                done_tx.clone(),
                seq,
                model,
                cwd,
                mission_id,
                resume_session_id,
                persist_session,
                effort,
                prompt,
                read_only,
                max_turns,
                turn_config,
                if use_pool { pool.clone() } else { None },
                live.clone(),
            ) else {
                continue;
            };
            active.insert(agent, turn);
        }
    }

    for turn in active.values() {
        turn.cancel.store(true, Ordering::Release);
    }
    let deadline = Instant::now() + Duration::from_millis(400);
    while !active.is_empty() {
        let Ok(agent) = done_rx.recv_deadline(deadline) else {
            break;
        };
        if let Some(turn) = active.remove(&agent) {
            let _ = turn.handle.join();
        }
    }
    if let Some(pool) = pool {
        pool.shutdown();
    }
}

struct ActiveTurn {
    cancel: Arc<AtomicBool>,
    handle: JoinHandle<()>,
}

// A panic must release the lane too. The runner joins the worker before
// dispatching a successor so no checkout overlaps its own session.
struct TurnFinished(Sender<String>, String);
impl Drop for TurnFinished {
    fn drop(&mut self) {
        let _ = self.0.send(std::mem::take(&mut self.1));
    }
}

/// See `codex_runner::STDOUT_TAIL_CAP_BYTES` — same rationale. 100 MB tail
/// window, drop from front at newline boundary on overflow.
const STDOUT_TAIL_CAP_BYTES: usize = 100 * 1024 * 1024;
const JSON_ERRORS_CAP: usize = 256;

fn append_stdout_line_capped(buf: &mut Vec<u8>, line: &[u8]) {
    buf.extend_from_slice(line);
    if buf.len() <= STDOUT_TAIL_CAP_BYTES {
        return;
    }
    let want_drop = buf.len() - STDOUT_TAIL_CAP_BYTES * 3 / 4;
    let drop_to = buf[want_drop..]
        .iter()
        .position(|&b| b == b'\n')
        .map(|i| want_drop + i + 1)
        .unwrap_or(buf.len());
    buf.drain(0..drop_to);
}

fn push_json_error_capped(errors: &mut Vec<String>, msg: String) {
    if errors.len() >= JSON_ERRORS_CAP {
        errors.drain(0..JSON_ERRORS_CAP / 2);
    }
    errors.push(msg);
}

/// Decide whether a `tool_use` block represents productive write-like work
/// for the idle-reaper writer-exemption. Recognises the four built-in
/// editors, write-like Bash commands (redirection, mv/cp/tee, common
/// build/test runners), and `mcp__<server>__<verb>` tools whose verb
/// signals creation/update/upload/edit. Conservative on Bash — false
/// positives keep an unproductive turn alive past the timeout, but
/// false negatives kill genuinely productive work mid-run.
fn tool_invokes_writes(name: Option<&str>, input: Option<&serde_json::Value>) -> bool {
    let Some(name) = name else { return false };
    if matches!(name, "Write" | "Edit" | "MultiEdit" | "NotebookEdit") {
        return true;
    }
    if name == "Bash" {
        let cmd = input
            .and_then(|v| v.get("command"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        return bash_command_writes(cmd);
    }
    if let Some(rest) = name.strip_prefix("mcp__") {
        if let Some((_, action)) = rest.rsplit_once("__") {
            let head = action.split('_').next().unwrap_or(action);
            return matches!(
                head,
                "create" | "update" | "write" | "upload" | "edit" | "put"
            );
        }
    }
    false
}

fn bash_command_writes(cmd: &str) -> bool {
    if cmd.contains('>') {
        return true;
    }
    cmd.split([';', '|', '&']).any(|segment| {
        let mut tokens = segment.split_whitespace();
        match tokens.next() {
            Some("tee" | "mv" | "cp" | "rm" | "mkdir" | "touch") => true,
            Some("cargo") => matches!(
                tokens.next(),
                Some("build" | "test" | "fix" | "fmt" | "clippy" | "check")
            ),
            _ => false,
        }
    })
}

#[allow(clippy::too_many_arguments)]
fn spawn_turn_worker(
    event_tx: &ProviderEvents,
    done_tx: Sender<String>,
    seq: u64,
    model: String,
    cwd: PathBuf,
    mission_id: Option<String>,
    resume_session_id: Option<String>,
    persist_session: bool,
    effort: Option<String>,
    prompt: String,
    read_only: bool,
    max_turns: Option<u32>,
    config: ClaudeRunnerConfig,
    pool: Option<Arc<ClaudePool>>,
    live: live::Registry,
) -> Option<ActiveTurn> {
    let agent_id = model.clone();
    let cancel = Arc::new(AtomicBool::new(false));
    let events = event_tx.clone();
    let mission = mission_id.clone();
    let session = resume_session_id.clone();
    let cancel_worker = Arc::clone(&cancel);
    let handle = thread::Builder::new()
        .name(format!("nit-claude-turn-{seq}"))
        .spawn(move || {
            let _completion = TurnFinished(done_tx, model.clone());
            crate::swarm::report_provider_followup_input(
                events.unobserved(),
                &model,
                mission_id.as_deref(),
                &prompt,
            );
            dispatch_turn(
                &events,
                seq,
                model,
                cwd,
                mission_id,
                resume_session_id,
                persist_session,
                effort,
                prompt,
                read_only,
                max_turns,
                config,
                pool,
                live,
                cancel_worker,
            );
        });
    let handle = match handle {
        Ok(handle) => handle,
        Err(err) => {
            let message = format!("Failed to start Claude turn worker: {err}");
            let _ = event_tx.send(AgentBusEvent::McpStatus {
                status: McpStatus {
                    state: McpConnectionState::Error,
                    endpoint: claude_endpoint_label(&agent_id, session.as_deref()),
                    latency_ms: None,
                    last_error: Some(message.clone()),
                },
            });
            let _ = event_tx.send(AgentBusEvent::TurnFailed {
                agent_id,
                mission_id: mission,
                thread_id: session,
                token_count: None,
                message,
            });
            return None;
        }
    };
    Some(ActiveTurn { cancel, handle })
}

#[allow(clippy::too_many_arguments)]
fn dispatch_turn(
    event_tx: &ProviderEvents,
    seq: u64,
    model: String,
    cwd: PathBuf,
    mission_id: Option<String>,
    resume_session_id: Option<String>,
    persist_session: bool,
    effort: Option<String>,
    prompt: String,
    read_only: bool,
    max_turns: Option<u32>,
    config: ClaudeRunnerConfig,
    pool: Option<Arc<ClaudePool>>,
    live: live::Registry,
    cancel: Arc<AtomicBool>,
) {
    if let Some(pool) = pool.as_ref() {
        let direct = direct_chat(&model, mission_id.as_deref());
        if turn_supports_pool(&resume_session_id, persist_session, &effort, max_turns)
            || (direct && persist_session)
        {
            let mut key = WorkerKey::new(
                claude_model_slug_for_agent_id(&model).to_string(),
                cwd.clone(),
                read_only,
            );
            if direct {
                if let Some(session) = resume_session_id.clone().or_else(live::uuid) {
                    key.session = Some(crate::claude_pool::DirectSession {
                        id: session,
                        resume: resume_session_id.is_some(),
                        agent: model.clone(),
                        mission: mission_id.clone(),
                        effort: effort.clone(),
                        max_turns,
                    });
                }
            }
            // A previous turn on this lane has already checked in. Waiting
            // for unrelated busy sessions only delays a cold fallback.
            let worker = (!direct || key.session.is_some())
                .then(|| pool.checkout(&key, model.as_str(), Duration::ZERO))
                .flatten();
            if let Some(worker) = worker {
                run_turn_pooled(
                    event_tx,
                    worker,
                    seq,
                    model,
                    cwd,
                    mission_id,
                    resume_session_id,
                    prompt,
                    live,
                    cancel,
                );
                return;
            }
        }
    }
    run_turn(
        event_tx,
        seq,
        model,
        cwd,
        mission_id,
        resume_session_id,
        persist_session,
        effort,
        prompt,
        read_only,
        max_turns,
        config,
        cancel,
    );
}

fn turn_supports_pool(
    resume_session_id: &Option<String>,
    persist_session: bool,
    effort: &Option<String>,
    max_turns: Option<u32>,
) -> bool {
    resume_session_id.is_none() && persist_session && effort.is_none() && max_turns.is_none()
}

#[allow(clippy::too_many_arguments)]
fn run_turn(
    event_tx: &ProviderEvents,
    seq: u64,
    model: String,
    cwd: PathBuf,
    mission_id: Option<String>,
    resume_session_id: Option<String>,
    persist_session: bool,
    effort: Option<String>,
    prompt: String,
    read_only: bool,
    max_turns: Option<u32>,
    config: ClaudeRunnerConfig,
    cancel: Arc<AtomicBool>,
) {
    let mut cmd = prepare_claude_command(
        model.as_str(),
        cwd.as_path(),
        persist_session,
        effort.as_deref(),
        resume_session_id.as_deref(),
        read_only,
        max_turns,
        &config,
    );
    if direct_chat(&model, mission_id.as_deref()) {
        cmd.arg("--include-partial-messages");
    }
    run_cold_process(
        cmd,
        event_tx,
        seq,
        model,
        cwd,
        mission_id,
        resume_session_id,
        prompt,
        config.approvals,
        cancel,
    );
}

#[allow(clippy::too_many_arguments)]
fn run_cold_process(
    mut cmd: Command,
    event_tx: &ProviderEvents,
    seq: u64,
    model: String,
    cwd: PathBuf,
    mission_id: Option<String>,
    resume_session_id: Option<String>,
    prompt: String,
    approvals: Option<nit_core::approval::ApprovalQueue>,
    cancel: Arc<AtomicBool>,
) {
    let started_at = Instant::now();
    // Independent file positions make input EOF a property of this process's
    // current output, even when a descendant inherited its standard streams.
    let spawned = (|| -> std::io::Result<_> {
        let (stdout, out_writer) = crate::runner_output::private_output_stream()?;
        let (stderr, err_writer) = crate::runner_output::private_output_stream()?;
        let stdin = if approvals.is_some() {
            Stdio::piped()
        } else {
            Stdio::from(crate::runner_output::prompt_input(&prompt)?)
        };
        let mut child = cmd
            .stdin(stdin)
            .stdout(out_writer)
            .stderr(err_writer)
            .spawn()?;
        let host = match approvals {
            Some(queue) => match approvals::Host::start(&mut child, queue, &prompt, cancel.clone())
            {
                Ok(host) => Some(host),
                Err(err) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(err);
                }
            },
            None => None,
        };
        Ok((child, stdout, stderr, host))
    })();
    let (mut child, mut output, stderr_file, host) = match spawned {
        Ok(pair) => pair,
        Err(err) => {
            let _ = event_tx.send(AgentBusEvent::McpStatus {
                status: McpStatus {
                    state: McpConnectionState::Error,
                    endpoint: claude_endpoint_label(&model, resume_session_id.as_deref()),
                    latency_ms: None,
                    last_error: Some(format!("Failed to spawn claude: {err}")),
                },
            });
            let _ = event_tx.send(AgentBusEvent::TurnFailed {
                agent_id: model,
                mission_id,
                thread_id: resume_session_id.clone(),
                token_count: None,
                message: format!("Failed to spawn claude: {err}"),
            });
            return;
        }
    };

    // Mark as connected immediately so the vitals system doesn't flag CRIT
    // while the turn is in progress.
    let _ = event_tx.send(AgentBusEvent::McpStatus {
        status: McpStatus {
            state: McpConnectionState::Connected,
            endpoint: claude_endpoint_label(&model, resume_session_id.as_deref()),
            latency_ms: None,
            last_error: None,
        },
    });

    let interactive = host.is_some();
    let mut stream = TurnStream {
        host,
        primary_session: resume_session_id.clone(),
        ..TurnStream::new()
    };
    let mut pending = Vec::new();
    let mut buf = [0u8; 32 * 1024];
    let mut position = 0u64;
    let mut last_stdout_at = Instant::now();
    let mut last_heartbeat_at = Instant::now();
    let idle_timeout = claude_turn_idle_timeout();
    let mut kill_reason = None;
    let mut exited = None;
    // A private regular file doesn't signal readability when a new record
    // arrives. Poll promptly after launch and bursts, then back off at idle.
    let mut delay_ms = 1;
    let status = loop {
        if cancel.load(Ordering::Acquire) {
            kill_reason = Some(TurnKillReason::OperatorCancel);
        } else if stream.protocol_failed {
            drop(stream.host.take());
            let _ = child.kill();
            let _ = child.wait();
            let _ = event_tx.send(AgentBusEvent::TurnFailed {
                agent_id: model,
                mission_id,
                thread_id: resume_session_id,
                token_count: None,
                message: "Claude permission channel failed. No further tools approved.".into(),
            });
            return;
        } else if stream.result_seen {
            kill_reason = Some(TurnKillReason::ResultSeen);
        } else if !stream.has_write_activity()
            && !stream.host.as_ref().is_some_and(approvals::Host::waiting)
            && idle_timeout.is_some_and(|t| last_stdout_at.elapsed() >= t)
        {
            kill_reason = Some(TurnKillReason::IdleTimeout);
        }

        if exited.is_none() {
            if kill_reason.is_some() {
                let _ = child.kill();
            }
            let status = if kill_reason.is_some() {
                child.wait().map(Some)
            } else {
                child.try_wait()
            };
            match status {
                Ok(Some(status)) => {
                    // Ignore further writes from descendants of a finished CLI.
                    exited = Some((status, output.metadata().map_or(position, |m| m.len())));
                }
                Ok(None) => {}
                Err(err) => {
                    let _ = event_tx.send(AgentBusEvent::TurnFailed {
                        agent_id: model,
                        mission_id,
                        thread_id: resume_session_id,
                        token_count: None,
                        message: format!("Claude wait failed: {err}"),
                    });
                    return;
                }
            }
        }
        if let Some((status, end)) = exited {
            if kill_reason.is_some() || position >= end {
                if !pending.is_empty() && kill_reason.is_none() {
                    stream.observe(
                        &String::from_utf8_lossy(&pending),
                        event_tx.unobserved(),
                        &model,
                        &mission_id,
                        &cwd,
                    );
                }
                break status;
            }
        }
        if last_heartbeat_at.elapsed() >= Duration::from_secs(2) {
            let _ = event_tx.send(AgentBusEvent::TurnHeartbeat {
                agent_id: model.clone(),
                mission_id: mission_id.clone(),
            });
            last_heartbeat_at = Instant::now();
        }
        let limit = exited.map_or(buf.len(), |(_, end)| {
            (end - position).min(buf.len() as u64) as usize
        });
        let n = match output.read(&mut buf[..limit]) {
            Ok(n) => n,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = event_tx.send(AgentBusEvent::TurnFailed {
                    agent_id: model,
                    mission_id,
                    thread_id: resume_session_id,
                    token_count: None,
                    message: format!("Claude output read failed: {err}"),
                });
                return;
            }
        };
        if n == 0 {
            stream.publish_preview(event_tx.unobserved(), &model, &mission_id, false);
            if let Some(host) = &mut stream.host {
                if host.waiting() {
                    last_stdout_at = Instant::now();
                }
                stream.protocol_failed = host.poll().is_err();
            }
            thread::sleep(Duration::from_millis(delay_ms));
            delay_ms = (delay_ms * 2).min(15);
            continue;
        }
        last_stdout_at = Instant::now();
        delay_ms = 1;
        position += n as u64;
        for part in buf[..n].split_inclusive(|b| *b == b'\n') {
            pending.extend_from_slice(part);
            if part.ends_with(b"\n") {
                let line = String::from_utf8_lossy(&pending);
                // Never authorize a request using replacement characters in
                // place of bytes the operator could not review.
                if interactive && matches!(line, std::borrow::Cow::Owned(_)) {
                    stream.protocol_failed = true;
                    break;
                }
                stream.observe(&line, event_tx.unobserved(), &model, &mission_id, &cwd);
                pending.clear();
                if stream.result_seen || stream.protocol_failed {
                    break;
                }
            }
        }
    };
    drop(stream.host.take());
    let stdout = stream.stdout_buf;
    let json_errors = stream.json_errors;
    let mut stderr = Vec::new();
    let len = stderr_file.metadata().map_or(0, |meta| meta.len());
    if !interactive {
        let _ = stderr_file
            .take(len.min(1024 * 1024))
            .read_to_end(&mut stderr);
    }

    if kill_reason == Some(TurnKillReason::OperatorCancel) {
        // Emit a TurnFailed so AppState releases this active turn. The
        // bus handler detects the OPERATOR_CANCEL_TURN_MESSAGE sentinel
        // and routes this down a "soft" path (Idle status, Info diag)
        // instead of the Error path used by genuine subprocess failures.
        let _ = event_tx.send(AgentBusEvent::TurnFailed {
            agent_id: model,
            mission_id,
            thread_id: resume_session_id.clone(),
            token_count: None,
            message: nit_core::OPERATOR_CANCEL_TURN_MESSAGE.into(),
        });
        return;
    }

    // Diagnostic for runner-driven kills so the operator can see why a
    // turn ended early in the agent ops log.
    if let Some(reason) = kill_reason {
        let elapsed_secs = started_at.elapsed().as_secs();
        let msg = match reason {
            TurnKillReason::ResultSeen => format!(
                "Claude turn closed after `result` event (Claude CLI was still alive after {elapsed_secs}s; killed to release the swarm)"
            ),
            TurnKillReason::IdleTimeout => format!(
                "Claude turn killed by idle timeout after {}s of stream silence without a result",
                idle_timeout.map(|d| d.as_secs()).unwrap_or_default(),
            ),
            TurnKillReason::OperatorCancel => unreachable!(),
        };
        let _ = event_tx.send(AgentBusEvent::TurnLog {
            agent_id: model.clone(),
            message: msg,
        });
    }

    let stderr_text = String::from_utf8_lossy(&stderr);
    for line in stderr_text.lines() {
        let line = line.trim();
        if !line.is_empty() {
            let _ = event_tx.send(AgentBusEvent::TurnLog {
                agent_id: model.clone(),
                message: line.to_string(),
            });
        }
    }

    if report_terminal_error(
        &stdout,
        event_tx,
        &model,
        &mission_id,
        resume_session_id.as_deref(),
        started_at,
    ) {
        return;
    }

    // Skip the subprocess-error path when WE killed the child — the
    // non-zero status is from our `child.kill()`, not from Claude
    // genuinely crashing. Check the terminal event separately below.
    if !stream.result_seen && kill_reason.is_none() && !status.success() {
        // Persist raw stdout + stderr to a debug log so the failure can be
        // inspected even when the subprocess dies without emitting any JSON
        // error events or stderr text (e.g. fast-exit rate limit / resource
        // failures). Include the log path in the TurnFailed message.
        let log_path = std::env::temp_dir().join(format!(
            "nit-claude-crash-{}-{seq}.log",
            mission_id.as_deref().unwrap_or("no-mission")
        ));
        // Interactive stderr and assistant blocks can repeat private tool input.
        let log_written = !interactive && {
            let header = format!(
                "exit: {status}\nagent: {model}\nmission: {}\nelapsed_ms: {}\n--- stdout ---\n",
                mission_id.as_deref().unwrap_or("(none)"),
                started_at.elapsed().as_millis(),
            );
            let mut body = header.into_bytes();
            body.extend_from_slice(&stdout);
            body.extend_from_slice(b"\n--- stderr ---\n");
            body.extend_from_slice(&stderr);
            std::fs::write(&log_path, &body).is_ok()
        };
        let log_suffix = if log_written {
            format!(" (log: {})", log_path.display())
        } else {
            String::new()
        };
        let base = if interactive {
            format!("Claude exited with {status}. Check that Claude Code supports stream-json and stdio permission prompts.")
        } else if !json_errors.is_empty() {
            json_errors.join(" | ")
        } else if !stderr_text.trim().is_empty() {
            stderr_text.trim().to_string()
        } else {
            format!("Claude exited with {status}")
        };
        let message = format!("{base}{log_suffix}");
        let latency_ms = started_at.elapsed().as_millis().min(u64::MAX as u128) as u64;
        let _ = event_tx.send(AgentBusEvent::McpStatus {
            status: McpStatus {
                state: McpConnectionState::Error,
                endpoint: claude_endpoint_label(&model, resume_session_id.as_deref()),
                latency_ms: Some(latency_ms),
                last_error: Some(message.clone()),
            },
        });
        let session_id = extract_session_id_from_jsonl(&stdout);
        let token_count = extract_token_count_from_jsonl(&stdout);
        let _ = event_tx.send(AgentBusEvent::TurnFailed {
            agent_id: model,
            mission_id,
            thread_id: session_id,
            token_count,
            message,
        });
        return;
    }

    let message = extract_result_text_from_jsonl(&stdout).unwrap_or_default();

    if message.is_empty() {
        let session_id = extract_session_id_from_jsonl(&stdout);
        let token_count = extract_token_count_from_jsonl(&stdout);
        let failure_message = match kill_reason {
            Some(TurnKillReason::IdleTimeout) => format!(
                "Claude turn killed by idle timeout after {}s of stream silence; no extractable result.",
                idle_timeout.map(|d| d.as_secs()).unwrap_or_default(),
            ),
            _ if !stream.result_seen => {
                "Claude stream ended before a result. Check session history before retrying.".into()
            }
            _ => "Claude finished but produced an empty last message.".into(),
        };
        let _ = event_tx.send(AgentBusEvent::TurnFailed {
            agent_id: model,
            mission_id,
            thread_id: session_id,
            token_count,
            message: failure_message,
        });
        return;
    }

    let session_id = extract_session_id_from_jsonl(&stdout);
    let token_count = extract_token_count_from_jsonl(&stdout);
    let latency_ms = started_at.elapsed().as_millis().min(u64::MAX as u128) as u64;
    let endpoint = claude_endpoint_label(&model, resume_session_id.as_deref());

    // Claude CLI exits 0 even when the account hit its quota — the limit
    // banner ("You've hit your limit · resets ...") gets glued onto the
    // result text instead of surfacing as a subprocess error. Treating that
    // as a successful turn poisoned the swarm: it triggered genome retries
    // against a dead quota, and silently completed `Synthesizing` with the
    // banner as the report. Detect the banner and route to TurnFailed so
    // the existing rate-limit-aware handlers fire.
    if is_provider_quota_exhausted_in_result(&message) {
        let _ = event_tx.send(AgentBusEvent::McpStatus {
            status: McpStatus {
                state: McpConnectionState::Error,
                endpoint,
                latency_ms: Some(latency_ms),
                last_error: Some(message.clone()),
            },
        });
        let _ = event_tx.send(AgentBusEvent::TurnFailed {
            agent_id: model,
            mission_id,
            thread_id: session_id,
            token_count,
            message,
        });
        return;
    }

    let _ = event_tx.send(AgentBusEvent::McpStatus {
        status: McpStatus {
            state: McpConnectionState::Connected,
            endpoint,
            latency_ms: Some(latency_ms),
            last_error: None,
        },
    });
    let _ = event_tx.send(AgentBusEvent::TurnCompleted {
        agent_id: model,
        mission_id,
        thread_id: session_id,
        token_count,
        message,
    });
}

fn claude_endpoint_label(agent_id: &str, resume_session_id: Option<&str>) -> String {
    let mut label = match resume_session_id {
        Some(id) => format!("claude -p resume {}", shorten_id(id)),
        None => "claude -p".to_string(),
    };
    if let Some(model) = explicit_claude_model(agent_id) {
        label.push_str(" --model ");
        label.push_str(model);
    }
    if claude_model_slug_for_agent_id(agent_id) != agent_id {
        label.push_str(&format!(" (agent {agent_id})"));
    }
    label
}

pub fn claude_model_slug_for_agent_id(agent_id: &str) -> &str {
    // Same approach as `codex_runner::codex_model_slug_for_agent_id`:
    // every clone/lane suffix (`#swarm-…`, `#chat-clone-…`, `#shadow-…`,
    // `#mp-pane-…`) starts with `#`, and base model slugs never contain
    // one. Splitting on the FIRST `#` handles nested suffixes like
    // `claude-opus-4-7#mp-pane-01#swarm-mis-001-clone-01` correctly —
    // the multipane layer prepends its suffix and swarm later appends
    // its own.
    match agent_id.split_once('#') {
        Some((base, _)) if !base.trim().is_empty() => base,
        _ => agent_id,
    }
}

// The generic lane keeps its identity for routing and pool reuse. Omit the
// model override so Claude can use the operator's configured default.
fn explicit_claude_model(agent_id: &str) -> Option<&str> {
    let slug = claude_model_slug_for_agent_id(agent_id);
    (slug != "claude").then_some(slug)
}

/// Build the `claude` subprocess `Command` with both the argv list AND the
/// per-pane working directory bound. `--add-dir` only mutates Claude's
/// allow-list — without `current_dir(cwd)` the child inherits nit's parent
/// cwd, so multipane prompts always ran in the workspace root regardless of
/// which directory the operator picked. This helper exists so the spawn-site
/// invariant (`cmd.get_current_dir() == Some(cwd)`) is testable.
#[allow(clippy::too_many_arguments)]
fn prepare_claude_command(
    agent_id: &str,
    cwd: &Path,
    persist_session: bool,
    effort: Option<&str>,
    resume_session_id: Option<&str>,
    read_only: bool,
    max_turns: Option<u32>,
    config: &ClaudeRunnerConfig,
) -> Command {
    let mut cmd = config.command();
    cmd.current_dir(cwd).args(build_claude_args(
        agent_id,
        cwd,
        persist_session,
        effort,
        resume_session_id,
        read_only,
        max_turns,
        config,
    ));
    cmd
}

fn add_skill_directory(args: &mut Vec<String>, config: &ClaudeRunnerConfig) {
    // Read-only workers can open playbooks without a shell or MCP server.
    // --add-dir would also allow automatic edits to the shared skills cache.
    if config.approvals.is_none()
        && config.permission_mode.as_deref().map(str::trim) != Some("acceptEdits")
    {
        if let Some(dir) = nit_core::skills::reference_dir() {
            args.extend(["--add-dir".into(), dir.display().to_string()]);
        }
    }
}

fn add_tool_permissions(args: &mut Vec<String>, read_only: bool, config: &ClaudeRunnerConfig) {
    if read_only {
        args.extend([
            "--tools".into(),
            "Read,Glob,Grep".into(),
            "--allowedTools".into(),
            "Read,Glob,Grep".into(),
            "--strict-mcp-config".into(),
        ]);
    } else if config.approvals.is_some() {
        // --allowedTools would preapprove the very operations the host reviews.
        args.extend([
            "--input-format".into(),
            "stream-json".into(),
            "--permission-prompt-tool".into(),
            "stdio".into(),
            "--permission-mode".into(),
            config
                .permission_mode
                .clone()
                .unwrap_or_else(|| "default".into()),
        ]);
    } else if let Some(mode) = config
        .permission_mode
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        args.push("--permission-mode".into());
        args.push(mode.to_string());
    } else {
        args.push("--allowedTools".into());
        args.push("Read,Edit,Write,Bash,Glob,Grep,WebSearch,WebFetch".into());
    }
}

#[allow(clippy::too_many_arguments)]
fn build_claude_args(
    agent_id: &str,
    cwd: &Path,
    persist_session: bool,
    effort: Option<&str>,
    resume_session_id: Option<&str>,
    read_only: bool,
    max_turns: Option<u32>,
    config: &ClaudeRunnerConfig,
) -> Vec<String> {
    let mut args = vec![
        "-p".into(),
        "--verbose".into(),
        "--output-format".into(),
        "stream-json".into(),
    ];
    if let Some(model) = explicit_claude_model(agent_id) {
        args.extend(["--model".into(), model.into()]);
    }

    add_skill_directory(&mut args, config);

    // Effort level.
    if let Some(effort) = effort.map(str::trim).filter(|s| !s.is_empty()) {
        args.push("--effort".into());
        args.push(effort.to_string());
    }

    // Working directory. Claude CLI uses --add-dir for additional directories, but the primary
    // CWD is set via the child process working directory. We pass it explicitly for clarity.
    args.push("--add-dir".into());
    args.push(cwd.to_string_lossy().to_string());

    // Session management.
    if let Some(session_id) = resume_session_id {
        args.push("--resume".into());
        args.push(session_id.to_string());
    }
    if !persist_session {
        args.push("--no-session-persistence".into());
    }

    add_tool_permissions(&mut args, read_only, config);

    // Max turns to prevent runaway sessions. Role-aware: integrators
    // routinely need more budget because they run real verify loops
    // (clippy → test → fmt → fix → re-check) and the default 50 is too
    // tight for those (observed: task completed but hit --max-turns during
    // cosmetic `cargo fmt` cleanup).
    args.push("--max-turns".into());
    args.push(max_turns.unwrap_or(DEFAULT_MAX_TURNS).to_string());

    if config.approvals.is_none() || read_only {
        args.push("-".into());
    }

    args
}

fn shorten_id(id: &str) -> String {
    let id = id.trim();
    const MAX_CHARS: usize = 8;
    let Some((idx, _)) = id.char_indices().nth(MAX_CHARS) else {
        return id.to_string();
    };
    format!("{}…", &id[..idx])
}

// Claude emits `{"type":"system","subtype":"init","session_id":"..."}` at the
// start of each turn. Any event carrying a non-empty `session_id` works as a
// fallback in case the init line was dropped by a truncated stream.
fn extract_session_id_from_jsonl(stdout: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(stdout);
    for raw in text.lines() {
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) else {
            continue;
        };
        // Look for session_id in any event (prefer "system" / "init" events).
        if let Some(session_id) = value.get("session_id").and_then(|v| v.as_str()) {
            if !session_id.trim().is_empty() {
                return Some(session_id.to_string());
            }
        }
    }
    None
}

// When Claude uses tools during a turn, the stream contains multiple
// `assistant` events (text before tool use, text after). We collect every one
// so intermediate output (e.g. test results) isn't lost, and replace the last
// assistant chunk with the authoritative `result` event when both are present
// — the two normally duplicate each other.
fn extract_result_text_from_jsonl(stdout: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(stdout);
    let mut assistant_texts: Vec<String> = Vec::new();
    let mut result_text: Option<String> = None;
    for raw in text.lines() {
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) else {
            continue;
        };
        let kind = value.get("type").and_then(|v| v.as_str());
        if kind == Some("result") {
            if let Some(text) = value.get("result").and_then(|v| v.as_str()) {
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    result_text = Some(trimmed.to_string());
                }
            }
        }
        // Capture assistant text messages — there may be multiple when
        // Claude interleaves text with tool use.
        if kind == Some("assistant") {
            if let Some(message) = value.get("message").and_then(|v| {
                // The message may be a content block array or a plain string.
                if let Some(s) = v.as_str() {
                    Some(s.to_string())
                } else if let Some(content) = v.get("content").and_then(|c| c.as_array()) {
                    let texts: Vec<&str> = content
                        .iter()
                        .filter_map(|block| {
                            if block.get("type").and_then(|t| t.as_str()) == Some("text") {
                                block.get("text").and_then(|t| t.as_str())
                            } else {
                                None
                            }
                        })
                        .collect();
                    if texts.is_empty() {
                        None
                    } else {
                        Some(texts.join("\n"))
                    }
                } else {
                    None
                }
            }) {
                if !message.trim().is_empty() {
                    assistant_texts.push(message);
                }
            }
        }
    }

    // The result event typically duplicates the last assistant text.
    // Replace it so we don't double-up, then join all parts.
    // An assistant record alone may be progress before a crash or timeout.
    let result = result_text?;
    if let Some(last) = assistant_texts.last_mut() {
        *last = result;
        Some(assistant_texts.join("\n\n"))
    } else {
        Some(result)
    }
}

fn extract_token_count_from_jsonl(stdout: &[u8]) -> Option<AgentTokenCount> {
    let text = String::from_utf8_lossy(stdout);
    let mut last: Option<AgentTokenCount> = None;
    for raw in text.lines() {
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) else {
            continue;
        };
        if let Some(token_count) = claude_token_count_from_value(&value) {
            last = Some(token_count);
        }
    }
    last
}

// Token usage lives in different places depending on event kind:
// - `assistant` events → `value.message.usage`
// - `result` events    → `value.usage`, plus `value.modelUsage.<model>.contextWindow`
fn claude_token_count_from_value(value: &serde_json::Value) -> Option<AgentTokenCount> {
    let kind = value.get("type").and_then(|v| v.as_str());

    // Try multiple locations for usage data:
    // - "result" events: top-level "usage"
    // - "assistant" events: nested under "message.usage"
    let usage = value
        .get("usage")
        .or_else(|| value.get("message").and_then(|m| m.get("usage")))?;

    let input = usage
        .get("input_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let output = usage
        .get("output_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    // Cache tokens count towards context usage.
    let cache_creation = usage
        .get("cache_creation_input_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let cache_read = usage
        .get("cache_read_input_tokens")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);

    let total = input
        .saturating_add(output)
        .saturating_add(cache_creation)
        .saturating_add(cache_read);
    if total == 0 || total > u32::MAX as u64 {
        return None;
    }

    // Extract context window from modelUsage in "result" events:
    // {"modelUsage":{"claude-opus-4-6":{"contextWindow":200000}}}
    let mut context_window = 0u64;
    if kind == Some("result") {
        if let Some(model_usage) = value.get("modelUsage").and_then(|v| v.as_object()) {
            for (_model, info) in model_usage {
                if let Some(cw) = info.get("contextWindow").and_then(|v| v.as_u64()) {
                    context_window = cw;
                    break;
                }
            }
        }
    }

    Some(AgentTokenCount {
        total_tokens: total as u32,
        context_window: context_window as u32,
    })
}

/// Why the runner killed the Claude subprocess before it exited on its own.
/// Drives post-loop dispatch: operator cancel goes down the soft-cancel path,
/// while runner-driven kills (`ResultSeen` / `IdleTimeout`) try to recover the
/// final message from the buffered stream-json so the swarm can still proceed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TurnKillReason {
    OperatorCancel,
    ResultSeen,
    IdleTimeout,
}

/// Idle-output reaper for stuck Claude turns. Mirrors `mcp_turn_idle_timeout`
/// in `codex_runner.rs` but defaults to **on** at 15 minutes — Claude CLI can
/// linger indefinitely waiting on backgrounded tool subshells even after the
/// model has emitted its final `result` event, and there is no upstream
/// reaper to catch that.
///
/// The reaper only fires on read-only / verifier-style turns: any turn that
/// invokes a write-capable tool (Write/Edit/MultiEdit/NotebookEdit) is
/// flagged as a writer and exempted, on the assumption that writers are
/// productive even during long stream silences. Operators retain `/abort`
/// for the rare case where a writer turn genuinely wedges.
///
/// - Unset env var → `Some(900s)` (default-on safety net).
/// - Empty / unparseable value → `Some(900s)`.
/// - `"0"` → `None` (explicit disable).
/// - Positive integer → `Some(N seconds)`.
fn claude_turn_idle_timeout() -> Option<Duration> {
    const DEFAULT_IDLE_TIMEOUT_SECS: u64 = 15 * 60;
    let default = Duration::from_secs(DEFAULT_IDLE_TIMEOUT_SECS);
    match std::env::var("NIT_CLAUDE_TURN_IDLE_TIMEOUT_SECS") {
        Ok(raw) => {
            let raw = raw.trim();
            if raw.is_empty() {
                return Some(default);
            }
            match raw.parse::<u64>() {
                Ok(0) => None,
                Ok(secs) => Some(Duration::from_secs(secs)),
                Err(_) => Some(default),
            }
        }
        Err(_) => Some(default),
    }
}

fn is_primary_event(value: &serde_json::Value) -> bool {
    value["isReplay"] != true && value["parent_tool_use_id"].is_null()
}

fn is_stream_result_event(value: &serde_json::Value) -> bool {
    value["type"] == "result" && is_primary_event(value)
}

/// Production [`WorkerSpawn`] that boots a real `claude` CLI process with the
/// long-lived `--input-format stream-json --output-format stream-json` pair.
///
/// Direct chats bind a process to a persisted session and its tool/effort
/// settings. Other eligible checkouts use the existing one-turn protocol.
pub(crate) struct ClaudeCliSpawner {
    config: ClaudeRunnerConfig,
    replay_supported: std::sync::OnceLock<bool>,
}

impl ClaudeCliSpawner {
    pub(crate) fn new(mut config: ClaudeRunnerConfig) -> Self {
        // Only a foreground cold process has a host for control requests.
        config.approvals = None;
        Self {
            config,
            replay_supported: Default::default(),
        }
    }

    fn worker_command(&self, key: &WorkerKey) -> Command {
        let mut cmd = self.config.command();
        cmd.current_dir(&key.cwd)
            .args(build_pool_worker_args(key, &self.config))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        cmd
    }
}

impl WorkerSpawn for ClaudeCliSpawner {
    fn spawn(&self, key: &WorkerKey, _agent_id: &str) -> std::io::Result<SpawnedChild> {
        if key.session.is_some()
            && !self.replay_supported.get_or_init(|| {
                self.config
                    .command()
                    .arg("--help")
                    .stdin(Stdio::null())
                    .output()
                    .is_ok_and(|out| {
                        out.status.success()
                            && String::from_utf8_lossy(&out.stdout)
                                .contains("--replay-user-messages")
                    })
            })
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "Claude lacks stream-json replay",
            ));
        }
        let mut child = self.worker_command(key).spawn()?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| std::io::Error::other("pool: missing stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| std::io::Error::other("pool: missing stdout"))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| std::io::Error::other("pool: missing stderr"))?;
        Ok(SpawnedChild {
            child,
            stdin,
            stdout,
            stderr,
        })
    }
}

fn build_pool_worker_args(key: &WorkerKey, config: &ClaudeRunnerConfig) -> Vec<String> {
    let mut args = vec![
        "-p".into(),
        "--verbose".into(),
        "--input-format".into(),
        "stream-json".into(),
        "--output-format".into(),
        "stream-json".into(),
    ];
    if let Some(model) = explicit_claude_model(&key.model_slug) {
        args.extend(["--model".into(), model.into()]);
    }
    args.extend(["--add-dir".into(), key.cwd.to_string_lossy().to_string()]);
    if let Some(session) = &key.session {
        args.push("--include-partial-messages".into());
        if let Some(effort) = session.effort.as_deref().filter(|s| !s.trim().is_empty()) {
            args.extend(["--effort".into(), effort.into()]);
        }
        args.extend([
            "--replay-user-messages".into(),
            if session.resume {
                "--resume"
            } else {
                "--session-id"
            }
            .into(),
            session.id.clone(),
        ]);
    } else {
        args.push("--no-session-persistence".into());
    }
    add_skill_directory(&mut args, config);
    add_tool_permissions(&mut args, key.read_only, config);
    args.push("--max-turns".into());
    args.push(
        key.session
            .as_ref()
            .and_then(|s| s.max_turns)
            .unwrap_or(DEFAULT_MAX_TURNS)
            .to_string(),
    );
    args
}

#[allow(clippy::too_many_arguments)]
fn run_turn_pooled(
    event_tx: &ProviderEvents,
    mut worker: PoolWorker,
    _seq: u64,
    model: String,
    cwd: PathBuf,
    mission_id: Option<String>,
    resume_session_id: Option<String>,
    prompt: String,
    registry: live::Registry,
    cancel: Arc<AtomicBool>,
) {
    let started_at = Instant::now();
    let endpoint = claude_endpoint_label(&model, resume_session_id.as_deref());
    let direct = worker
        .key()
        .session
        .as_ref()
        .and_then(|scope| Some((scope.id.clone(), live::uuid()?)));
    let envelope = direct
        .as_ref()
        .map(|(sid, input)| live::envelope(input, sid, &prompt))
        .unwrap_or_else(|| build_stream_json_envelope(&prompt));
    let mut stream = direct.map(|(sid, input)| {
        live::LiveInput::new(
            registry,
            &model,
            mission_id.clone(),
            &cwd,
            &sid,
            input,
            &prompt,
        )
    });

    let idle_timeout = claude_turn_idle_timeout();
    worker.set_write_limits(Arc::clone(&cancel), idle_timeout);
    if let Err(err) = worker.write_owned_envelope(envelope.into_bytes()) {
        if cancel.load(Ordering::Acquire) {
            worker.recycle(RecycleReason::Cancel);
            let _ = event_tx.send(AgentBusEvent::TurnFailed {
                agent_id: model,
                mission_id,
                thread_id: resume_session_id,
                token_count: None,
                message: nit_core::OPERATOR_CANCEL_TURN_MESSAGE.into(),
            });
            return;
        }
        worker.recycle(RecycleReason::BrokenPipe);
        let _ = event_tx.send(AgentBusEvent::McpStatus {
            status: McpStatus {
                state: McpConnectionState::Error,
                endpoint,
                latency_ms: None,
                last_error: Some(format!("pool envelope write failed: {err}")),
            },
        });
        let _ = event_tx.send(AgentBusEvent::TurnFailed {
            agent_id: model,
            mission_id,
            thread_id: resume_session_id,
            token_count: None,
            message: format!("Claude pool: envelope write failed: {err}"),
        });
        return;
    }

    let _ = event_tx.send(AgentBusEvent::McpStatus {
        status: McpStatus {
            state: McpConnectionState::Connected,
            endpoint: endpoint.clone(),
            latency_ms: None,
            last_error: None,
        },
    });

    let mut state = TurnStream::new();
    let mut kill_reason: Option<TurnKillReason> = None;
    let mut last_heartbeat_at = Instant::now();
    let mut last_stdout_at = Instant::now();

    loop {
        if kill_reason.is_none() && last_heartbeat_at.elapsed() >= Duration::from_secs(2) {
            let _ = event_tx.send(AgentBusEvent::TurnHeartbeat {
                agent_id: model.clone(),
                mission_id: mission_id.clone(),
            });
            last_heartbeat_at = Instant::now();
        }

        if kill_reason.is_none() {
            if cancel.load(Ordering::Relaxed) {
                worker.kill_child();
                kill_reason = Some(TurnKillReason::OperatorCancel);
            } else if state.result_seen {
                break;
            } else if let Some(timeout) = idle_timeout {
                if !state.has_write_activity() && last_stdout_at.elapsed() >= timeout {
                    worker.kill_child();
                    kill_reason = Some(TurnKillReason::IdleTimeout);
                }
            }
        }

        if kill_reason.is_some() {
            break;
        }

        let timeout = Duration::from_millis(50);
        let next = if let Some(s) = stream.as_mut() {
            let line = s.receive(&mut worker, timeout);
            if s.uncertain {
                worker.kill_child();
                if cancel.load(Ordering::Acquire) {
                    kill_reason = Some(TurnKillReason::OperatorCancel);
                }
                break;
            }
            line
        } else {
            worker.recv_timeout(timeout)
        };
        let Some(line) = next else {
            state.publish_preview(event_tx.unobserved(), &model, &mission_id, false);
            // Read buffered terminal events before acting on EOF from a fast-exiting child.
            if worker.is_dead() && !worker.has_output() {
                break;
            }
            continue;
        };
        last_stdout_at = Instant::now();
        state.observe_scoped(
            &line.raw,
            event_tx.unobserved(),
            &model,
            &mission_id,
            &cwd,
            stream.as_mut(),
        );
        if stream.as_ref().is_some_and(|s| s.uncertain) {
            state.stdout_buf = br#"{"type":"result","is_error":true,"result":"Claude returned a result without its input ID. Check session history before retrying."}"#.to_vec();
            state.result_seen = true;
            break;
        }
    }

    let stderr = worker.stderr_snapshot();

    if let Some(s) = stream.as_mut() {
        s.close();
    }
    finish_pooled_primary(
        event_tx,
        model,
        mission_id,
        resume_session_id,
        endpoint,
        started_at,
        kill_reason,
        idle_timeout,
        state,
        stderr,
    );
    if let Some(s) = stream.as_mut() {
        s.drain(&mut worker, &cancel);
    }
    if matches!(
        kill_reason,
        Some(TurnKillReason::IdleTimeout | TurnKillReason::OperatorCancel)
    ) || worker.is_dead()
        || stream.is_some_and(|s| s.uncertain)
    {
        worker.recycle(RecycleReason::StreamError);
    } else {
        worker.mark_session_resumable();
        worker.check_in();
    }
}

#[allow(clippy::too_many_arguments)]
fn finish_pooled_primary(
    event_tx: &ProviderEvents,
    model: String,
    mission_id: Option<String>,
    resume_session_id: Option<String>,
    endpoint: String,
    started_at: Instant,
    kill_reason: Option<TurnKillReason>,
    idle_timeout: Option<Duration>,
    state: TurnStream,
    stderr: Vec<u8>,
) {
    if kill_reason == Some(TurnKillReason::OperatorCancel) {
        let _ = event_tx.send(AgentBusEvent::TurnFailed {
            agent_id: model,
            mission_id,
            thread_id: resume_session_id,
            token_count: None,
            message: nit_core::OPERATOR_CANCEL_TURN_MESSAGE.into(),
        });
        return;
    }

    let TurnStream {
        stdout_buf: stdout,
        result_seen,
        json_errors,
        ..
    } = state;
    let stderr_text = String::from_utf8_lossy(&stderr);
    for line in stderr_text.lines() {
        let line = line.trim();
        if !line.is_empty() {
            let _ = event_tx.send(AgentBusEvent::TurnLog {
                agent_id: model.clone(),
                message: line.to_string(),
            });
        }
    }

    if report_terminal_error(
        &stdout,
        event_tx,
        &model,
        &mission_id,
        resume_session_id.as_deref(),
        started_at,
    ) {
        return;
    }
    // Assistant records before a crash or timeout are intermediate work,
    // never proof that the pooled request finished.
    let message = if result_seen {
        extract_result_text_from_jsonl(&stdout).unwrap_or_default()
    } else {
        String::new()
    };
    if message.is_empty() {
        let session_id = extract_session_id_from_jsonl(&stdout);
        let token_count = extract_token_count_from_jsonl(&stdout);
        let failure_message = match kill_reason {
            Some(TurnKillReason::IdleTimeout) => format!(
                "Claude pool turn killed by idle timeout after {}s of stream silence; no extractable result.",
                idle_timeout.map(|d| d.as_secs()).unwrap_or_default(),
            ),
            _ => {
                if !json_errors.is_empty() {
                    json_errors.join(" | ")
                } else if !stderr_text.trim().is_empty() {
                    stderr_text.trim().to_string()
                } else if !result_seen {
                    "Claude pool stream ended before a result. Check session history before retrying.".into()
                } else {
                    "Claude pool turn finished but produced an empty last message.".into()
                }
            }
        };
        let _ = event_tx.send(AgentBusEvent::McpStatus {
            status: McpStatus {
                state: McpConnectionState::Error,
                endpoint,
                latency_ms: Some(elapsed_ms(started_at)),
                last_error: Some(failure_message.clone()),
            },
        });
        let _ = event_tx.send(AgentBusEvent::TurnFailed {
            agent_id: model,
            mission_id,
            thread_id: session_id,
            token_count,
            message: failure_message,
        });
        return;
    }

    let session_id = extract_session_id_from_jsonl(&stdout);
    let token_count = extract_token_count_from_jsonl(&stdout);

    if is_provider_quota_exhausted_in_result(&message) {
        let _ = event_tx.send(AgentBusEvent::McpStatus {
            status: McpStatus {
                state: McpConnectionState::Error,
                endpoint,
                latency_ms: Some(elapsed_ms(started_at)),
                last_error: Some(message.clone()),
            },
        });
        let _ = event_tx.send(AgentBusEvent::TurnFailed {
            agent_id: model,
            mission_id,
            thread_id: session_id,
            token_count,
            message,
        });
        return;
    }

    let _ = event_tx.send(AgentBusEvent::McpStatus {
        status: McpStatus {
            state: McpConnectionState::Connected,
            endpoint,
            latency_ms: Some(elapsed_ms(started_at)),
            last_error: None,
        },
    });
    let _ = event_tx.send(AgentBusEvent::TurnCompleted {
        agent_id: model,
        mission_id,
        thread_id: session_id,
        token_count,
        message,
    });
}

fn terminal_result_error(stdout: &[u8]) -> Option<String> {
    let result = stdout
        .rsplit(|byte| *byte == b'\n')
        .filter_map(|line| serde_json::from_slice::<serde_json::Value>(line).ok())
        .find(is_stream_result_event)?;
    result_error(&result)
}

fn result_error(result: &serde_json::Value) -> Option<String> {
    let subtype = result["subtype"].as_str().unwrap_or_default();
    let failed = result["is_error"] == true
        || subtype.starts_with("error")
        || result["api_error_status"]
            .as_u64()
            .is_some_and(|n| n >= 400);
    if !failed {
        return if result["result"]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty())
        {
            None
        } else {
            Some("Claude emitted an incomplete result.".into())
        };
    }
    if let Some(message) = result["result"]
        .as_str()
        .filter(|msg| !msg.trim().is_empty())
    {
        return Some(message.to_string());
    }
    let errors: Vec<_> = result["errors"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|value| value.as_str())
        .collect();
    Some(if errors.is_empty() {
        format!("Claude reported an unsuccessful turn ({subtype}).")
    } else {
        errors.join(" | ")
    })
}

fn report_terminal_error(
    stdout: &[u8],
    event_tx: &ProviderEvents,
    model: &str,
    mission_id: &Option<String>,
    resume_session: Option<&str>,
    started_at: Instant,
) -> bool {
    let Some(message) = terminal_result_error(stdout) else {
        return false;
    };
    let _ = event_tx.send(AgentBusEvent::McpStatus {
        status: McpStatus {
            state: McpConnectionState::Error,
            endpoint: claude_endpoint_label(model, resume_session),
            latency_ms: Some(elapsed_ms(started_at)),
            last_error: Some(message.clone()),
        },
    });
    let _ = event_tx.send(AgentBusEvent::TurnFailed {
        agent_id: model.to_string(),
        mission_id: mission_id.clone(),
        thread_id: extract_session_id_from_jsonl(stdout),
        token_count: extract_token_count_from_jsonl(stdout),
        message,
    });
    true
}

fn elapsed_ms(started_at: Instant) -> u64 {
    started_at.elapsed().as_millis().min(u64::MAX as u128) as u64
}

struct TurnStream {
    preview: partial::Preview,
    primary_session: Option<String>,
    // Claude can emit text and the next tool in separate assistant records.
    // Only surface that text once we know it preceded a tool.
    before_tool: Option<String>,
    host: Option<approvals::Host>,
    protocol_failed: bool,
    result_seen: bool,
    turn_did_writes: bool,
    // The parent tool identifies the subagent that issued a tool call.
    // A matching result in another scope cannot confirm this write.
    pending_writes: HashMap<(Option<String>, String), Option<String>>,
    settled_writes: HashSet<(Option<String>, String)>,
    stdout_buf: Vec<u8>,
    json_errors: Vec<String>,
    active_tools: VecDeque<(String, &'static str)>,
    last_stage: Option<&'static str>,
    last_stage_sent_at: Instant,
}

impl TurnStream {
    fn new() -> Self {
        Self {
            preview: partial::Preview::default(),
            primary_session: None,
            before_tool: None,
            host: None,
            protocol_failed: false,
            result_seen: false,
            turn_did_writes: false,
            pending_writes: HashMap::new(),
            settled_writes: HashSet::new(),
            stdout_buf: Vec::new(),
            json_errors: Vec::new(),
            active_tools: VecDeque::new(),
            last_stage: None,
            last_stage_sent_at: Instant::now(),
        }
    }

    fn has_write_activity(&self) -> bool {
        self.turn_did_writes || !self.pending_writes.is_empty()
    }

    // Shared stream-json event parser for cold and pooled turns.
    fn observe(
        &mut self,
        raw_line: &str,
        event_tx: &Sender<AgentBusEvent>,
        model: &str,
        mission_id: &Option<String>,
        cwd: &Path,
    ) {
        self.observe_scoped(raw_line, event_tx, model, mission_id, cwd, None);
    }

    fn observe_scoped(
        &mut self,
        raw_line: &str,
        event_tx: &Sender<AgentBusEvent>,
        model: &str,
        mission_id: &Option<String>,
        cwd: &Path,
        live: Option<&mut live::LiveInput>,
    ) {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            return;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(trimmed) else {
            if self.host.is_some() {
                self.protocol_failed = true;
                return;
            }
            let _ = event_tx.send(AgentBusEvent::TurnLog {
                agent_id: model.to_string(),
                message: trimmed.to_string(),
            });
            return;
        };
        // Share the parsed JSON between correlation and UI handling. Never
        // forward foreign, ambiguous or supplemental replies to the primary.
        if let Some(live) = live {
            if live.observe_value(&value) || live.uncertain {
                return;
            }
        } else if is_primary_event(&value) {
            // Cold turns resume an existing session or learn its ID at init.
            // Filter foreign records before streaming text or attributing tools.
            if let Some(id) = value["session_id"]
                .as_str()
                .filter(|id| !id.trim().is_empty())
            {
                if self.primary_session.get_or_insert_with(|| id.to_owned()) != id {
                    return;
                }
            }
        }
        if let Some(host) = &mut self.host {
            match host.handle(&value, model, mission_id.as_deref(), cwd) {
                Ok(true) => return,
                Ok(false) => {}
                Err(()) => {
                    self.protocol_failed = true;
                    return;
                }
            }
        }
        if value["type"] == "stream_event" {
            // Never treat partials as transcript, tool results or usage. In
            // particular, a partial reply alone cannot complete a turn.
            self.partial(&value, event_tx, model, mission_id);
            return;
        }
        let kind = value["type"].as_str();
        if !is_primary_event(&value) {
            // Subagents can modify the workspace, but their replies, usage
            // and results must never become part of the parent's answer.
            if value["isReplay"] != true && matches!(kind, Some("assistant" | "user")) {
                self.observe_tools(&value, event_tx, model, mission_id, cwd);
            }
            return;
        }
        append_stdout_line_capped(&mut self.stdout_buf, raw_line.as_bytes());

        if kind == Some("result") {
            self.result_seen = true;
        }

        if let Some(token_count) = claude_token_count_from_value(&value) {
            let _ = event_tx.send(AgentBusEvent::TokenCount {
                agent_id: model.to_string(),
                mission_id: mission_id.clone(),
                token_count,
            });
        }

        if let Some(kind) = kind {
            self.observe_stage(kind, &value, event_tx, model, mission_id);
        }

        if kind == Some("error") && self.host.is_none() {
            if let Some(msg) = value
                .get("error")
                .and_then(|v| v.as_str())
                .or_else(|| value.get("message").and_then(|v| v.as_str()))
            {
                push_json_error_capped(&mut self.json_errors, msg.to_string());
                let _ = event_tx.send(AgentBusEvent::TurnLog {
                    agent_id: model.to_string(),
                    message: msg.to_string(),
                });
            }
        }

        if matches!(kind, Some("assistant" | "user")) {
            self.observe_tools(&value, event_tx, model, mission_id, cwd);
        }
    }

    // Tool requests can overlap or fail. A matching user message confirms
    // execution before we attribute a write to this turn.
    fn observe_tools(
        &mut self,
        value: &serde_json::Value,
        event_tx: &Sender<AgentBusEvent>,
        model: &str,
        mission_id: &Option<String>,
        cwd: &Path,
    ) {
        let kind = value["type"].as_str();
        let Some(blocks) = value["message"]["content"].as_array() else {
            return;
        };
        if kind == Some("assistant") && value["parent_tool_use_id"].is_null() {
            for block in blocks {
                match block["type"].as_str() {
                    Some("text") => {
                        self.before_tool = block["text"]
                            .as_str()
                            .filter(|s| !s.trim().is_empty())
                            .map(|s| nit_core::agent_bus::bounded_progress(s).into_owned());
                    }
                    Some("tool_use") => {
                        if let Some(message) = self.before_tool.take() {
                            let _ = event_tx.send(AgentBusEvent::TurnProgress {
                                agent_id: model.into(),
                                mission_id: mission_id.clone(),
                                message,
                            });
                        }
                    }
                    _ => {}
                }
            }
        }
        let parent = match &value["parent_tool_use_id"] {
            serde_json::Value::Null => None,
            serde_json::Value::String(id) if !id.is_empty() => Some(id.as_str()),
            _ => return,
        };
        let write_key = |id: &str| (parent.map(str::to_owned), id.to_owned());
        for block in blocks {
            match (kind, block["type"].as_str()) {
                (Some("assistant"), Some("tool_use")) => {
                    let Some(id) = block["id"].as_str().filter(|id| !id.is_empty()) else {
                        continue;
                    };
                    let name = block["name"].as_str();
                    let input = &block["input"];
                    if !tool_invokes_writes(name, Some(input)) {
                        continue;
                    }
                    // Bash and MCP activity can extend the idle deadline, but
                    // a path passed to one of them need not be a local target.
                    let target = match name {
                        Some("Write" | "Edit" | "MultiEdit") => input["file_path"].as_str(),
                        Some("NotebookEdit") => input["notebook_path"].as_str(),
                        _ => None,
                    };
                    let key = write_key(id);
                    if !self.settled_writes.contains(&key) {
                        self.pending_writes
                            .entry(key)
                            .or_insert_with(|| target.map(str::to_owned));
                    }
                }
                (Some("user"), Some("tool_result")) if !self.pending_writes.is_empty() => {
                    let Some((key, target)) = block["tool_use_id"]
                        .as_str()
                        .and_then(|id| self.pending_writes.remove_entry(&write_key(id)))
                    else {
                        continue;
                    };
                    self.settled_writes.insert(key);
                    if block.get("is_error").is_some_and(|e| e != false) {
                        continue;
                    }
                    self.turn_did_writes = true;
                    if let Some(path) =
                        target.and_then(|raw| crate::runner_output::workspace_change(cwd, &raw))
                    {
                        let _ = event_tx.send(AgentBusEvent::FileWrite {
                            agent_id: model.to_owned(),
                            mission_id: mission_id.clone(),
                            path,
                        });
                    }
                }
                _ => {}
            }
        }
    }

    // Track only the most recent concurrent calls for display. This never
    // affects pending_writes, which has separate, stricter success checks.
    fn start_tool(&mut self, tool: &serde_json::Value) {
        let id = tool["id"].as_str().unwrap_or_default();
        if id.len() > 128 {
            return;
        }
        let label = match tool["name"].as_str().or_else(|| tool["tool"].as_str()) {
            Some("Read") => "Reading a file",
            Some("Grep" | "Glob") => "Searching files",
            Some("Edit" | "MultiEdit" | "Write" | "NotebookEdit") => "Editing a file",
            Some("Bash") => "Running a command",
            _ => "Using a tool",
        };
        // A streamed block and a later assistant record can repeat one ID.
        self.active_tools.retain(|(key, _)| key != id);
        if self.active_tools.len() == 32 {
            self.active_tools.pop_front();
        }
        self.active_tools.push_back((id.into(), label));
    }

    fn finish_tool(&mut self, result: &serde_json::Value) {
        let id = result["tool_use_id"].as_str().unwrap_or_default();
        self.active_tools.retain(|(key, _)| key != id);
    }

    fn observe_stage(
        &mut self,
        kind: &str,
        value: &serde_json::Value,
        event_tx: &Sender<AgentBusEvent>,
        model: &str,
        mission_id: &Option<String>,
    ) {
        let blocks = value["message"]["content"].as_array().into_iter().flatten();
        let before = self.active_tools.len();
        match kind {
            "assistant" => {
                for tool in blocks.filter(|b| b["type"] == "tool_use") {
                    self.start_tool(tool);
                }
            }
            "user" => {
                for result in blocks.filter(|b| b["type"] == "tool_result") {
                    self.finish_tool(result);
                }
            }
            "content_block_start" => {
                let block = &value["content_block"];
                if block["type"] == "tool_use" {
                    self.start_tool(block);
                }
            }
            "tool_use" => self.start_tool(value),
            "tool_result" => self.finish_tool(value),
            "system" if value["subtype"] == "init" && self.last_stage.is_none() => {}
            "result" | "error" => {}
            _ => return,
        }
        if matches!(kind, "user" | "tool_result") && self.active_tools.len() == before {
            return;
        }
        let stage = match kind {
            "system" => "Starting",
            "error" => "Error",
            "result" => "Finishing",
            _ => self
                .active_tools
                .back()
                .map_or("Working", |(_, label)| *label),
        };
        if self.last_stage == Some(stage)
            && self.last_stage_sent_at.elapsed() < Duration::from_secs(1)
        {
            return;
        }
        self.last_stage = Some(stage);
        self.last_stage_sent_at = Instant::now();
        let _ = event_tx.send(AgentBusEvent::TurnStage {
            agent_id: model.to_string(),
            mission_id: mission_id.clone(),
            stage: stage.into(),
        });
    }
}

#[cfg(test)]
#[path = "tests/claude_runner.rs"]
mod tests;
