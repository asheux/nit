use crate::verification::{ProviderEvents, TurnProof};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use nit_core::{AgentBusEvent, AgentTokenCount, McpConnectionState, McpStatus};

mod app_server;
mod args;
pub use app_server::CodexLiveTurn;
mod evaluate_genome;
mod jsonl;

#[cfg(test)]
pub(super) use args::codex_model_slug_for_agent_id;
use args::{
    build_codex_exec_args, build_codex_mcp_tool_call, codex_exec_endpoint_label,
    prepare_codex_command, push_nit_mcp_config_args,
};
use jsonl::{
    extract_context_window, extract_thread_id_from_jsonl, extract_token_count_from_jsonl,
    extract_total_tokens, token_count_from_value,
};

pub use evaluate_genome::handle_evaluate_genome_request;

/// Publish public commentary when deltas are missing or need correction.
fn publish_commentary(
    events: &crossbeam_channel::Sender<AgentBusEvent>,
    agent: &str,
    mission: Option<&str>,
    item: &serde_json::Value,
    message_type: &str,
) {
    if item["type"] != message_type || item["phase"] != "commentary" {
        return;
    }
    if let Some(text) = item["text"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let _ = events.send(AgentBusEvent::TurnProgress {
            agent_id: agent.to_owned(),
            mission_id: mission.map(str::to_owned),
            message: nit_core::agent_bus::bounded_progress(text).into_owned(),
        });
    }
}

// Keep commands, paths, queries, tool names and outputs out of the feed.
fn started_item_stage(item: &serde_json::Value) -> Option<&'static str> {
    match item["type"].as_str()? {
        "commandExecution" | "command_execution" => {
            let action =
                item["commandActions"]
                    .as_array()
                    .and_then(|actions| match actions.as_slice() {
                        [action] => action["type"].as_str(),
                        _ => None,
                    });
            Some(match action {
                Some("read") => "Reading a file",
                Some("listFiles") => "Listing files",
                Some("search") => "Searching files",
                _ => "Running a command",
            })
        }
        "fileChange" | "file_change" => Some("Editing files"),
        "mcpToolCall" | "mcp_tool_call" | "dynamicToolCall" => Some("Using a tool"),
        "webSearch" | "web_search" => Some("Searching the web"),
        "collabAgentToolCall" | "collab_tool_call" => Some("Coordinating agents"),
        _ => None,
    }
}

// A turn can run several tools concurrently. Show the newest active tool,
// restoring the previous one when it finishes, regardless of exit status.
#[derive(Default)]
struct ToolStages {
    seen_activity: bool,
    active: Vec<(String, &'static str)>,
}

impl ToolStages {
    fn observe(&mut self, method: &str, item: &serde_json::Value) -> Option<&'static str> {
        let started = match method {
            "turn.started" | "turn/started" if !self.seen_activity => {
                self.seen_activity = true;
                return Some("Turn started");
            }
            "item/started" | "item.started" => true,
            "item/completed" | "item.completed" => false,
            _ => return None,
        };
        self.seen_activity = true;
        let label = started_item_stage(item)?;
        // Older streams can omit the ID. Keep one entry per kind in that case.
        let key = item["id"].as_str().unwrap_or(item["type"].as_str()?);
        let previous = self.active.last().map(|(_, stage)| *stage);
        self.active.retain(|(id, _)| id != key);
        if started {
            self.active.push((key.to_owned(), label));
        }
        let current = self.active.last().map(|(_, stage)| *stage);
        (previous != current).then_some(current.unwrap_or("Working"))
    }
}

#[derive(Clone, Debug)]
pub struct CodexRunnerConfig {
    /// Absolute launcher selected at startup, before any pane changes directory.
    pub executable: Option<PathBuf>,
    // Run generated fixtures as interpreter input. Concurrent cold launches
    // of new executables on macOS can exceed the real protocol deadlines.
    #[cfg(test)]
    pub fixture_script: Option<PathBuf>,
    pub sandbox: Option<String>,
    pub approval_policy: Option<String>,
    /// Interactive, turn-bound requests from the Codex app-server only.
    pub approvals: Option<nit_core::approval::ApprovalQueue>,
    /// Maximum number of Codex turns to run concurrently.
    ///
    /// - Exec runtime: caps executing turns, with the same extra budget for CLI cleanup.
    /// - MCP runtime: caps in-flight `tools/call` requests multiplexed over the persistent server.
    pub max_parallel_turns: usize,
    /// When set, Codex is launched with `-c mcp_servers.nit=...` so the model
    /// can invoke the nit substrate tools (emit_signal / assert_claim /
    /// assert_assumption) served by `nit-mcp-server`.  The string is the UDS
    /// socket path the back-channel listener bound in nit-tui.
    pub mcp_backchannel_socket: Option<String>,
}

impl CodexRunnerConfig {
    // Resolve access once per dispatch. Explicit settings take precedence
    // over workspace grants, and advisory lanes always stay read-only.
    fn for_turn(&self, read_only: bool, workspace_edits: bool, auto: bool) -> Self {
        let mut config = self.clone();
        let explicit = self
            .sandbox
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let sandbox = if read_only {
            config.approval_policy = Some("never".into());
            config.approvals = None;
            Some("read-only")
        } else if explicit.is_some() {
            explicit
        } else if auto {
            config.approval_policy = Some("never".into());
            config.approvals = None;
            Some("danger-full-access")
        } else {
            workspace_edits.then_some("workspace-write")
        };
        config.sandbox = sandbox.map(str::to_owned);
        config
    }

    fn command(&self) -> std::process::Command {
        // Use the selected launcher without extending PATH for the agent's own tools.
        let program = self
            .executable
            .as_deref()
            .unwrap_or_else(|| std::path::Path::new("codex"));
        #[cfg(test)]
        if let Some(script) = &self.fixture_script {
            let mut command = std::process::Command::new(program);
            command.arg(script);
            return command;
        }
        std::process::Command::new(program)
    }
}

impl Default for CodexRunnerConfig {
    fn default() -> Self {
        Self {
            executable: None,
            #[cfg(test)]
            fixture_script: None,
            sandbox: None,
            approval_policy: Some("never".into()),
            approvals: None,
            max_parallel_turns: usize::MAX,
            mcp_backchannel_socket: None,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum CodexRuntimeMode {
    /// Try live approvals in the interactive editor, then MCP or exec.
    Auto,
    /// Spawn a fresh `codex exec` child process per turn.
    Exec,
    /// Keep a persistent `codex mcp-server` process and multiplex turns as `tools/call` requests.
    Mcp,
    /// Use a local stdio app-server with turn-scoped live steering.
    AppServer,
}

#[derive(Clone, Debug)]
pub enum CodexCommand {
    RunTurn {
        model: String,
        cwd: PathBuf,
        mission_id: Option<String>,
        /// Resume an existing Codex session/thread id when present.
        resume_thread_id: Option<String>,
        /// When false, run the turn as `--ephemeral` (no on-disk Codex session state).
        /// When true, persist the session so future turns can resume it.
        persist_session: bool,
        reasoning_effort: Option<String>,
        prompt: String,
        /// Restrict advisory turns to the read-only sandbox.
        read_only: bool,
        /// Operator approved workspace edits when there is no explicit sandbox.
        workspace_edits: bool,
        /// Revocable until the runner dequeues this turn for execution.
        auto: Option<nit_core::state::AutoGrant>,
    },
    McpStart,
    McpStop,
    McpReconnect,
    Shutdown,
    /// Cancel any in-flight turn for `agent_id` (kills the subprocess via the
    /// per-turn `cancel` AtomicBool) and drop matching queued turns from this
    /// runner's pending queue. Idempotent — no-op if the agent has no
    /// in-flight or queued work.
    CancelTurn {
        agent_id: String,
    },
    /// One pane or mission stop. Keep the complete scope together even if
    /// the shared MCP pipe breaks on the first notification.
    CancelTurns {
        agent_ids: HashSet<String>,
    },
    /// Cancel every in-flight turn and drop the entire queue. Used by the
    /// global `/abort all` path. Cheaper than enumerating agents when the
    /// caller wants to clear the runner wholesale.
    CancelAll,
}

pub struct CodexRunner {
    pub(crate) proof: TurnProof,
    live: app_server::LiveRoutes,
    cmd_tx: Sender<CodexCommand>,
    pub events: crossbeam_channel::Receiver<AgentBusEvent>,
    shutdown: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl CodexRunner {
    /// No worker, provider discovery or live command receiver. Sends fail
    /// immediately even if a stale pane attempts to use this provider.
    pub(crate) fn disabled() -> Self {
        Self::channel_pair().0
    }

    #[cfg(test)]
    pub(crate) fn test_channel() -> (Self, Receiver<CodexCommand>) {
        Self::channel_pair()
    }

    fn channel_pair() -> (Self, Receiver<CodexCommand>) {
        let (cmd_tx, commands) = mpsc::channel();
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

    pub fn spawn(
        mode: CodexRuntimeMode,
        config: CodexRunnerConfig,
        mcp_backchannel_socket: Option<String>,
    ) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (event_tx, event_rx) = crossbeam_channel::unbounded();
        let proof = TurnProof::default();
        let event_tx = proof.events(event_tx);
        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_worker = Arc::clone(&shutdown);
        let config = CodexRunnerConfig {
            mcp_backchannel_socket,
            ..config
        };
        let live = app_server::LiveRoutes::default();
        let routes = live.clone();
        let handle = thread::Builder::new()
            .name("nit-codex".into())
            .spawn(move || {
                let interactive = config.approvals.is_some();
                let live = mode == CodexRuntimeMode::AppServer
                    || (mode == CodexRuntimeMode::Auto
                        && interactive
                        && config.approval_policy.as_deref() != Some("on-failure")
                        && supports_live_approvals(&config, &shutdown_worker));
                if shutdown_worker.load(Ordering::Relaxed) {
                    return;
                }
                let mut config = config;
                if interactive && config.approval_policy.is_none() {
                    config.approval_policy = Some(if live { "on-request" } else { "never" }.into());
                }
                if live {
                    runner_loop_process(cmd_rx, event_tx, config, Some(routes))
                } else {
                    runner_loop(mode, config, shutdown_worker, cmd_rx, event_tx)
                }
            })
            .expect("spawn codex runner");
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
        cwd: &std::path::Path,
    ) -> Option<CodexLiveTurn> {
        self.live.get(agent_id, mission_id, cwd)
    }
    pub fn steer(
        &self,
        target: CodexLiveTurn,
        client_message_id: String,
        text: String,
    ) -> Receiver<crate::steering::SteerOutcome> {
        self.live.steer(target, client_message_id, text)
    }

    /// Returns `true` if the command was accepted, `false` if the runner's
    /// channel is disconnected (runner shut down or crashed).
    pub fn send(&self, command: CodexCommand) -> bool {
        let sent = self.cmd_tx.send(command).is_ok();
        if let Some(handle) = &self.handle {
            handle.thread().unpark();
        }
        sent
    }

    pub fn shutdown(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
        let _ = self.send(CodexCommand::Shutdown);
        let Some(handle) = self.handle.take() else {
            return;
        };

        // Ensure quitting the TUI can't hang indefinitely if Codex is stuck. The
        // runner loop applies a short shutdown deadline; join in a helper thread
        // with a matching timeout.
        let (done_tx, done_rx) = mpsc::channel();
        let _ = thread::Builder::new()
            .name("nit-codex-join".into())
            .spawn(move || {
                let _ = handle.join();
                let _ = done_tx.send(());
            });
        let _ = done_rx.recv_timeout(Duration::from_millis(400));
    }
}

impl Drop for CodexRunner {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl CodexCommand {
    fn cancels(&self, agent: &str) -> bool {
        match self {
            Self::CancelTurn { agent_id } => agent_id == agent,
            Self::CancelTurns { agent_ids } => agent_ids.contains(agent),
            Self::CancelAll => true,
            _ => false,
        }
    }
}

fn cancel_queued_turns(
    queue: &mut VecDeque<CodexCommand>,
    event_tx: &crossbeam_channel::Sender<AgentBusEvent>,
    cancel: &CodexCommand,
) {
    queue.retain(|command| {
        let CodexCommand::RunTurn {
            model, mission_id, ..
        } = command
        else {
            return true;
        };
        if !cancel.cancels(model) {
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
    mode: CodexRuntimeMode,
    config: CodexRunnerConfig,
    shutdown: Arc<AtomicBool>,
    cmd_rx: Receiver<CodexCommand>,
    event_tx: ProviderEvents,
) {
    if mode == CodexRuntimeMode::Exec {
        runner_loop_process(cmd_rx, event_tx, config, None);
        return;
    }
    let reason = mcp_unavailable_reason(&config, &shutdown);
    if shutdown.load(Ordering::Relaxed) {
        return;
    }
    let Some(reason) = reason else {
        runner_loop_mcp(cmd_rx, event_tx, config, shutdown);
        return;
    };
    if mode == CodexRuntimeMode::Auto {
        let _ = event_tx.send(AgentBusEvent::DiagnosticAppend {
            event: nit_core::AgentDiagnosticEvent {
                severity: nit_core::AgentAlertSeverity::Info,
                source: "codex".into(),
                message: format!("Using codex exec. {reason}"),
                at: "t+0".into(),
            },
        });
        let _ = event_tx.send(AgentBusEvent::McpStatus {
            status: McpStatus {
                state: McpConnectionState::Disconnected,
                endpoint: format!("codex exec ({reason})"),
                latency_ms: None,
                last_error: None,
            },
        });
        runner_loop_process(cmd_rx, event_tx, config, None);
        return;
    }

    let message = format!("{reason} Restart with --codex-runtime auto or exec.");
    let _ = event_tx.send(AgentBusEvent::McpStatus {
        status: McpStatus {
            state: McpConnectionState::Error,
            endpoint: "codex mcp-server".into(),
            latency_ms: None,
            last_error: Some(message.clone()),
        },
    });
    while let Ok(command) = cmd_rx.recv() {
        match command {
            CodexCommand::RunTurn {
                model,
                mission_id,
                resume_thread_id,
                ..
            } => {
                let _ = event_tx.send(AgentBusEvent::TurnFailed {
                    agent_id: model,
                    mission_id,
                    thread_id: resume_thread_id,
                    token_count: None,
                    message: message.clone(),
                });
            }
            CodexCommand::Shutdown => break,
            _ => {}
        }
    }
}

// A cold launch can take several seconds under load. The probe runs once
// on the worker and has no access to the prompt. Poll shutdown so quitting
// during discovery cannot launch a waiting turn on a fallback transport.
const HELP_TIMEOUT: Duration = Duration::from_secs(5);

fn probe_help(
    config: &CodexRunnerConfig,
    topic: &str,
    output: Stdio,
    shutdown: &AtomicBool,
    timeout: Duration,
) -> Result<std::process::ExitStatus, &'static str> {
    let mut child = config
        .command()
        .args(["help", topic])
        .stdin(Stdio::null())
        .stdout(output)
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "could not start")?;
    let deadline = Instant::now() + timeout;
    let failure = loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Err(_) => break "could not be checked",
            Ok(None) if shutdown.load(Ordering::Relaxed) => break "was cancelled",
            Ok(None) if Instant::now() >= deadline => break "timed out",
            Ok(None) => thread::sleep(Duration::from_millis(20)),
        }
    };
    let _ = child.kill();
    let _ = child.wait();
    Err(failure)
}

// Old CLIs and wrappers can print generic help and exit successfully.
fn supports_live_approvals(config: &CodexRunnerConfig, shutdown: &AtomicBool) -> bool {
    use std::io::Seek;
    let Ok(mut help) = tempfile::tempfile() else {
        return false;
    };
    let Ok(output) = help.try_clone() else {
        return false;
    };
    if !probe_help(config, "app-server", output.into(), shutdown, HELP_TIMEOUT)
        .is_ok_and(|status| status.success())
    {
        return false;
    }
    let mut text = String::new();
    help.rewind().is_ok()
        && Read::take(help, 32_768).read_to_string(&mut text).is_ok()
        && text.contains("app-server")
        && text.contains("--listen")
        && text.contains("stdio://")
}

// `codex mcp-server --help` can print root help and exit successfully
// when mcp-server is absent. Clap's help subcommand validates its target.
// Only a successful probe selects MCP. Auto can fall back to exec before
// dispatch, while explicitly requested MCP reports the failure.
fn mcp_unavailable_reason(config: &CodexRunnerConfig, shutdown: &AtomicBool) -> Option<String> {
    match probe_help(config, "mcp-server", Stdio::null(), shutdown, HELP_TIMEOUT) {
        Ok(status) if status.success() => None,
        Ok(status) if status.code() == Some(2) => {
            Some("The installed Codex CLI has no mcp-server subcommand.".into())
        }
        Ok(status) => Some(format!("Codex mcp-server check failed ({status}).")),
        Err(reason) => Some(format!("Codex mcp-server check {reason}.")),
    }
}

#[cfg(test)]
fn runner_loop_exec(
    cmd_rx: Receiver<CodexCommand>,
    event_tx: crossbeam_channel::Sender<AgentBusEvent>,
    config: CodexRunnerConfig,
) {
    runner_loop_process(cmd_rx, TurnProof::default().events(event_tx), config, None);
}
fn runner_loop_process(
    cmd_rx: Receiver<CodexCommand>,
    event_tx: ProviderEvents,
    config: CodexRunnerConfig,
    live: Option<app_server::LiveRoutes>,
) {
    let mut seq = 0u64;
    let mut queue: VecDeque<CodexCommand> = VecDeque::new();
    let mut active: Vec<ActiveTurn> = Vec::new();
    let mut idle = app_server::reuse::Idle::default();
    // exec resume inherits the previous sandbox when -s is absent. Only
    // resume unqualified threads we saw complete with default access here.
    let (default_tx, default_rx) = mpsc::channel::<(String, PathBuf)>();
    let mut default_threads = HashMap::new();
    let mut shutting_down = false;
    let mut shutdown_deadline: Option<Instant> = None;
    let max_parallel = config.max_parallel_turns.max(1);

    loop {
        idle.reap();
        // Commands and worker completions both unpark this runner. Retain
        // a timeout for unexpected worker exits and CLI cleanup in progress.
        let cmd = if active.is_empty() && queue.is_empty() && !shutting_down && idle.is_empty() {
            let Ok(cmd) = cmd_rx.recv() else { break };
            Some(cmd)
        } else {
            thread::park_timeout(if active.is_empty() && queue.is_empty() {
                Duration::from_secs(1)
            } else {
                Duration::from_millis(50)
            });
            match cmd_rx.try_recv() {
                Ok(cmd) => Some(cmd),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => {
                    shutting_down = true;
                    shutdown_deadline
                        .get_or_insert_with(|| Instant::now() + Duration::from_millis(400));
                    None
                }
            }
        };

        // A slow capability probe can leave both the request and its abort
        // waiting here. Apply them in order before starting any process.
        for cmd in cmd.into_iter().chain(cmd_rx.try_iter()) {
            match cmd {
                CodexCommand::RunTurn { .. } if !shutting_down => queue.push_back(cmd),
                CodexCommand::RunTurn { .. } => {}
                CodexCommand::McpStart | CodexCommand::McpStop | CodexCommand::McpReconnect => {}
                CodexCommand::Shutdown => {
                    shutting_down = true;
                    shutdown_deadline = Some(Instant::now() + Duration::from_millis(400));
                    queue.clear();
                    for turn in active.iter() {
                        turn.cancel.cancelled.store(true, Ordering::Relaxed);
                    }
                }
                CodexCommand::CancelTurn { .. }
                | CodexCommand::CancelTurns { .. }
                | CodexCommand::CancelAll => {
                    for turn in active.iter() {
                        if cmd.cancels(&turn.agent_id) {
                            turn.cancel.cancelled.store(true, Ordering::Release);
                            turn.handle.thread().unpark();
                        }
                    }
                    cancel_queued_turns(&mut queue, event_tx.unobserved(), &cmd);
                }
            }
        }

        let mut idx = 0usize;
        while idx < active.len() {
            let done = match active[idx].done_rx.try_recv() {
                Ok(server) => {
                    if let Some(server) = server {
                        idle.put(server);
                    }
                    true
                }
                Err(mpsc::TryRecvError::Disconnected) => true,
                Err(mpsc::TryRecvError::Empty) => false,
            };
            if done {
                let turn = active.remove(idx);
                let _ = turn.handle.join();
            } else {
                idx += 1;
            }
        }

        if !shutting_down {
            // A completed CLI can still be flushing its log. Reserve a bounded pool
            // of cleanup slots so an immediately resumed turn can execute.
            while active.len() < max_parallel.saturating_mul(2)
                && active
                    .iter()
                    .filter(|turn| !turn.cancel.draining.load(Ordering::Acquire))
                    .count()
                    < max_parallel
            {
                let idx = queue.iter().position(|cmd| match cmd {
                    CodexCommand::RunTurn {
                        model,
                        resume_thread_id,
                        ..
                    } => !active.iter().any(|turn| {
                        let same_session = resume_thread_id.is_some()
                            && *resume_thread_id == turn.resume_thread_id;
                        (turn.agent_id == *model || same_session)
                            && !turn.cancel.draining.load(Ordering::Acquire)
                    }),
                    _ => false,
                });
                let Some(idx) = idx else {
                    break;
                };
                let Some(cmd) = queue.remove(idx) else {
                    break;
                };
                let CodexCommand::RunTurn {
                    model,
                    cwd,
                    mission_id,
                    resume_thread_id,
                    persist_session,
                    reasoning_effort,
                    prompt,
                    read_only,
                    workspace_edits,
                    auto,
                } = cmd
                else {
                    continue;
                };
                let auto = auto.is_some_and(|grant| grant.active());
                let config = config.for_turn(read_only, workspace_edits, auto);
                default_threads.extend(default_rx.try_iter());
                let resume_thread_id = resume_thread_id.filter(|id| {
                    if config.sandbox.is_some() {
                        // Even an interrupted override may have changed the session.
                        default_threads.remove(id);
                        true
                    } else {
                        default_threads.get(id) == Some(&cwd)
                    }
                });
                let _ = event_tx.send(AgentBusEvent::McpStatus {
                    status: McpStatus {
                        state: McpConnectionState::Connecting,
                        endpoint: if live.is_some() {
                            "codex app-server (stdio)".into()
                        } else {
                            codex_exec_endpoint_label(&model, resume_thread_id.as_deref())
                        },
                        latency_ms: None,
                        last_error: None,
                    },
                });
                let _ = event_tx.send(AgentBusEvent::TurnStarted {
                    agent_id: model.clone(),
                    mission_id: mission_id.clone(),
                    resume_thread_id: resume_thread_id.clone(),
                });
                seq = seq.wrapping_add(1);
                let connection = live
                    .as_ref()
                    .map(|routes| idle.take(routes.clone(), &model, resume_thread_id.as_deref()));
                let Some(turn) = spawn_turn_worker(
                    &event_tx,
                    seq,
                    model,
                    cwd,
                    mission_id,
                    resume_thread_id,
                    persist_session,
                    reasoning_effort,
                    prompt,
                    config.sandbox.is_none().then(|| default_tx.clone()),
                    config,
                    connection,
                ) else {
                    // Reap finished workers before attempting the next queued turn.
                    break;
                };
                active.push(turn);
            }
        }

        if shutting_down {
            for turn in active.iter() {
                turn.cancel.shutdown.store(true, Ordering::Release);
                turn.cancel.cancelled.store(true, Ordering::Release);
                turn.handle.thread().unpark();
            }
            if active.is_empty() {
                break;
            }
            if let Some(deadline) = shutdown_deadline {
                if Instant::now() >= deadline {
                    break;
                }
            }
        }
    }
}

#[derive(Debug)]
enum McpIncoming {
    Json(serde_json::Value),
    StderrLine(String),
}

struct McpServer {
    child: std::process::Child,
    stdin: std::process::ChildStdin,
    rx: crossbeam_channel::Receiver<McpIncoming>,
    _stdout_handle: JoinHandle<()>,
    _stderr_handle: JoinHandle<()>,
    next_id: u64,
    // codex-reply cannot set a sandbox or cwd. Only reuse a thread with
    // matching settings observed during this server's lifetime.
    threads: HashMap<String, (PathBuf, Option<String>)>,
    endpoint: String,
    shutdown: Arc<AtomicBool>,
}

impl McpServer {
    fn start(shutdown: Arc<AtomicBool>, config: &CodexRunnerConfig) -> Result<Self, String> {
        let mut cmd = config.command();
        // nit-mcp override: if the back-channel is live, tell `codex mcp-server`
        // about the `nit` tool server so the model can discover our tools.
        // Re-uses the same helper as per-turn `codex exec` for consistency.
        let mut mcp_args: Vec<String> = Vec::new();
        push_nit_mcp_config_args(&mut mcp_args, config, "codex-mcp-session");
        for arg in &mcp_args {
            cmd.arg(arg);
        }
        let mut child = cmd
            .arg("mcp-server")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|err| format!("Failed to spawn `codex mcp-server`: {err}"))?;

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "Failed to open stdin for `codex mcp-server`".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "Failed to open stdout for `codex mcp-server`".to_string())?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| "Failed to open stderr for `codex mcp-server`".to_string())?;

        let (tx, rx) = crossbeam_channel::unbounded();
        let runner = thread::current();
        let stdout_handle = thread::Builder::new()
            .name("nit-codex-mcp-stdout".into())
            .spawn({
                let tx = tx.clone();
                let runner = runner.clone();
                move || read_mcp_output(stdout, tx, runner, true)
            })
            .map_err(|err| format!("Failed to spawn MCP stdout reader: {err}"))?;
        let stderr_handle = thread::Builder::new()
            .name("nit-codex-mcp-stderr".into())
            .spawn(move || read_mcp_output(stderr, tx, runner, false))
            .map_err(|err| format!("Failed to spawn MCP stderr reader: {err}"))?;

        Ok(Self {
            child,
            stdin,
            rx,
            _stdout_handle: stdout_handle,
            _stderr_handle: stderr_handle,
            next_id: 0,
            threads: HashMap::new(),
            endpoint: "stdio://codex-mcp-server".into(),
            shutdown,
        })
    }

    fn initialize(&mut self) -> Result<(), String> {
        let init_params = serde_json::json!({
            "protocolVersion": "2024-11-05",
            "capabilities": {},
            "clientInfo": { "name": "nit", "version": env!("CARGO_PKG_VERSION") },
        });
        let init = self.rpc_request("initialize", init_params)?;
        if let Some(endpoint) = mcp_endpoint_from_initialize_response(&init) {
            self.endpoint = endpoint;
        }
        self.rpc_notify("initialized", serde_json::json!({}))?;

        let tools = self.rpc_request("tools/list", serde_json::json!({}))?;
        ensure_codex_tools_present(&tools)?;
        Ok(())
    }

    fn rpc_notify(&mut self, method: &str, params: serde_json::Value) -> Result<(), String> {
        let value = serde_json::json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        });
        self.send_json_line(&value)
    }

    fn rpc_request(
        &mut self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        self.next_id = self.next_id.wrapping_add(1).max(1);
        let id = self.next_id;
        let value = serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        self.send_json_line(&value)?;
        self.wait_response(id, Duration::from_secs(4))
    }

    fn send_json_line(&mut self, value: &serde_json::Value) -> Result<(), String> {
        let text =
            serde_json::to_string(value).map_err(|err| format!("JSON encode failed: {err}"))?;
        self.stdin
            .write_all(text.as_bytes())
            .and_then(|_| self.stdin.write_all(b"\n"))
            .map_err(|err| format!("Failed to write to MCP stdin: {err}"))
    }

    fn wait_response(&mut self, id: u64, timeout: Duration) -> Result<serde_json::Value, String> {
        let deadline = Instant::now() + timeout;
        let mut last_stderr: Option<String> = None;
        loop {
            if self.shutdown.load(Ordering::Relaxed) {
                return Err("MCP request cancelled (shutdown)".into());
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                let suffix = last_stderr
                    .as_deref()
                    .map(|s| format!(" (last stderr: {s})"))
                    .unwrap_or_default();
                return Err(format!("MCP request timed out waiting for id={id}{suffix}"));
            }
            match self
                .rx
                .recv_timeout(remaining.min(Duration::from_millis(200)))
            {
                Ok(McpIncoming::Json(value)) => {
                    if value.get("id").and_then(|v| v.as_u64()) != Some(id) {
                        continue;
                    }
                    if let Some(err) = value.get("error") {
                        return Err(format!("MCP error: {err}"));
                    }
                    return Ok(value);
                }
                Ok(McpIncoming::StderrLine(line)) => {
                    last_stderr = Some(line);
                }
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => {
                    return Err("MCP server disconnected".into());
                }
            }
        }
    }

    fn stop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for McpServer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn read_mcp_output(
    stream: impl Read,
    tx: crossbeam_channel::Sender<McpIncoming>,
    runner: thread::Thread,
    stdout: bool,
) {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    loop {
        line.clear();
        if !matches!(reader.read_line(&mut line), Ok(n) if n > 0) {
            break;
        }
        let raw = line.trim();
        if raw.is_empty() {
            continue;
        }
        let incoming = if stdout {
            match serde_json::from_str(raw) {
                Ok(value) => McpIncoming::Json(value),
                Err(err) => McpIncoming::StderrLine(format!(
                    "MCP stdout JSON parse error: {err} (raw={raw})"
                )),
            }
        } else {
            McpIncoming::StderrLine(raw.to_owned())
        };
        if tx.send(incoming).is_err() {
            return;
        }
        runner.unpark();
    }
    drop(tx);
    runner.unpark();
}

fn mcp_endpoint_from_initialize_response(resp: &serde_json::Value) -> Option<String> {
    let info = resp.get("result")?.get("serverInfo")?;
    let name = info.get("name").and_then(|v| v.as_str()).unwrap_or("mcp");
    let version = info.get("version").and_then(|v| v.as_str());
    Some(match version {
        Some(version) if !version.trim().is_empty() => {
            format!("stdio://{name} ({version})")
        }
        _ => format!("stdio://{name}"),
    })
}

fn ensure_codex_tools_present(tools_list_resp: &serde_json::Value) -> Result<(), String> {
    let tools = tools_list_resp
        .get("result")
        .and_then(|r| r.get("tools"))
        .and_then(|v| v.as_array())
        .ok_or_else(|| "MCP tools/list response missing result.tools".to_string())?;

    let mut has_codex = false;
    let mut has_reply = false;
    for tool in tools {
        let Some(name) = tool.get("name").and_then(|v| v.as_str()) else {
            continue;
        };
        match name {
            "codex" => has_codex = true,
            "codex-reply" => has_reply = true,
            _ => {}
        }
    }
    if has_codex && has_reply {
        return Ok(());
    }
    Err("MCP server missing required tools: expected `codex` and `codex-reply`".into())
}

struct InFlightMcpTurn {
    agent_id: String,
    mission_id: Option<String>,
    resume_thread_id: Option<String>,
    sandbox: Option<String>,
    cwd: PathBuf,
    started_at: Instant,
    last_activity_at: Instant,
    last_heartbeat_sent_at: Instant,
    last_stage: Option<String>,
    last_stage_sent_at: Instant,
    last_token_count: Option<AgentTokenCount>,
}

pub(crate) const MCP_STOP_CONNECTION_LOST: &str =
    "MCP connection lost while stopping another turn. Remote work may continue.";

const MCP_STOP_UNDELIVERED: &str = "Could not send stop request to MCP. Remote work may continue.";

/// Multiplexed calls share a server. Ask it to stop each targeted RPC
/// before retiring the local request. MCP cancellation is best effort and
/// servers need not reply, so late results are ignored by request ID.
fn cancel_mcp_turns(
    server: &mut Option<McpServer>,
    active: &mut HashMap<u64, InFlightMcpTurn>,
    by_agent: &mut HashMap<String, u64>,
    events: &ProviderEvents,
    cancel: &CodexCommand,
) -> bool {
    let mut lost = false;
    active.retain(|id, turn| {
        if !cancel.cancels(&turn.agent_id) {
            return true;
        }
        let sent = server.as_mut().is_some_and(|server| {
            server.rpc_notify(
                "notifications/cancelled",
                serde_json::json!({"requestId": id, "reason": nit_core::OPERATOR_CANCEL_TURN_MESSAGE}),
            ).is_ok()
        });
        if !sent {
            // Retire the pipe before releasing any affected slot. Keep the
            // operator cancellation sentinel for every requested turn, and
            // make the delivery failure visible even after reconnection.
            if !lost {
                lost = true;
                let endpoint = server.take().map(|srv| srv.endpoint.clone())
                    .unwrap_or_else(|| "codex mcp-server".into());
                let _ = events.send(AgentBusEvent::McpStatus {
                    status: McpStatus {
                        state: McpConnectionState::Error,
                        endpoint,
                        latency_ms: None,
                        last_error: Some(MCP_STOP_UNDELIVERED.into()),
                    },
                });
            }
            // Chat hides shadow traffic even after lane cleanup. Attach the
            // warning to its visible owner, retaining the pane and mission.
            let owner = crate::shadow::parse_shadow_lane_id(&turn.agent_id)
                .map_or(turn.agent_id.as_str(), |(base, _, _)| base);
            let _ = events.send(AgentBusEvent::MessageAppend {
                message: nit_core::AgentMessage {
                    at: "t+0".into(),
                    channel: nit_core::AgentChannel::Broadcast,
                    agent_id: Some(owner.to_owned()),
                    mission_id: turn.mission_id.clone(),
                    text: format!("{} · {MCP_STOP_UNDELIVERED}", turn.agent_id),
                    prompt_msg_idx: None,
                    turn: None,
                    kind: Some(crate::swarm::SYSTEM_ALERT_KIND.into()),
                },
            });
        }
        by_agent.remove(&turn.agent_id);
        let _ = events.send(AgentBusEvent::TurnFailed {
            agent_id: turn.agent_id.clone(),
            mission_id: turn.mission_id.take(),
            thread_id: turn.resume_thread_id.take(),
            token_count: turn.last_token_count.take(),
            message: nit_core::OPERATOR_CANCEL_TURN_MESSAGE.into(),
        });
        false
    });
    if lost {
        fail_in_flight_mcp_turns(active, by_agent, events, MCP_STOP_CONNECTION_LOST);
    }
    lost
}

/// Retire both indexes together when the shared transport is lost. A new
/// server may reuse request IDs and cannot answer calls on the old pipe.
fn fail_in_flight_mcp_turns(
    active: &mut HashMap<u64, InFlightMcpTurn>,
    by_agent: &mut HashMap<String, u64>,
    events: &ProviderEvents,
    error: &str,
) {
    by_agent.clear();
    for (_, turn) in active.drain() {
        let _ = events.send(AgentBusEvent::TurnFailed {
            agent_id: turn.agent_id,
            mission_id: turn.mission_id,
            thread_id: turn.resume_thread_id,
            token_count: turn.last_token_count,
            message: error.into(),
        });
    }
}

fn fail_queued_mcp_turns(
    queue: &mut VecDeque<CodexCommand>,
    event_tx: &crossbeam_channel::Sender<AgentBusEvent>,
    error: &str,
    preserve_thread: bool,
) {
    for command in queue.drain(..) {
        if let CodexCommand::RunTurn {
            model,
            mission_id,
            resume_thread_id,
            ..
        } = command
        {
            let _ = event_tx.send(AgentBusEvent::TurnFailed {
                agent_id: model,
                mission_id,
                thread_id: if preserve_thread {
                    resume_thread_id
                } else {
                    None
                },
                token_count: None,
                message: error.into(),
            });
        }
    }
}

fn runner_loop_mcp(
    cmd_rx: Receiver<CodexCommand>,
    event_tx: ProviderEvents,
    config: CodexRunnerConfig,
    shutdown: Arc<AtomicBool>,
) {
    let mut queue: VecDeque<CodexCommand> = VecDeque::new();
    let mut deferred_control = None;
    let mut shutting_down = false;
    let mut mcp_enabled = true;
    let mut next_connect_attempt_at = Instant::now();
    let mut server: Option<McpServer> = None;
    let mut in_flight: HashMap<u64, InFlightMcpTurn> = HashMap::new();
    let mut in_flight_by_agent: HashMap<String, u64> = HashMap::new();
    let max_parallel = config.max_parallel_turns.max(1);
    let timeout = mcp_turn_timeout();
    let idle_timeout = mcp_turn_idle_timeout();

    // Global stderr throttling; stderr is not request-id tagged so we avoid spamming all lanes.
    let mut last_stderr_sent: Option<String> = None;
    let mut last_stderr_sent_at = Instant::now();

    loop {
        if shutdown.load(Ordering::Relaxed) {
            shutting_down = true;
            queue.clear();
        }
        if shutting_down {
            if let Some(server) = server.as_mut() {
                server.stop();
            }
            in_flight.clear();
            in_flight_by_agent.clear();
            let _ = event_tx.send(AgentBusEvent::McpStatus {
                status: McpStatus {
                    state: McpConnectionState::Disconnected,
                    endpoint: server
                        .as_ref()
                        .map(|s| s.endpoint.clone())
                        .unwrap_or_else(|| "codex mcp-server".into()),
                    latency_ms: None,
                    last_error: None,
                },
            });
            break;
        }

        // Both CodexRunner::send and the two server readers wake this
        // thread. Check the queues first since wakeups can coalesce, e.g.
        // when a burst spans multiple 50-message drain passes.
        let command = if let Some(cmd) = deferred_control.take() {
            Ok(cmd)
        } else if let Some(srv) = &server {
            let pending = cmd_rx.try_recv();
            if matches!(pending, Err(mpsc::TryRecvError::Empty)) && srv.rx.is_empty() {
                // Keep checking child exit and per-turn deadlines in silence.
                thread::park_timeout(if in_flight.is_empty() {
                    Duration::from_millis(200)
                } else {
                    Duration::from_millis(30)
                });
                cmd_rx.try_recv()
            } else {
                pending
            }
        } else if mcp_enabled {
            cmd_rx
                .recv_timeout(next_connect_attempt_at.saturating_duration_since(Instant::now()))
                .map_err(|err| match err {
                    mpsc::RecvTimeoutError::Timeout => mpsc::TryRecvError::Empty,
                    mpsc::RecvTimeoutError::Disconnected => mpsc::TryRecvError::Disconnected,
                })
        } else {
            cmd_rx.recv().map_err(|_| mpsc::TryRecvError::Disconnected)
        };
        match command {
            Ok(cmd) => match cmd {
                CodexCommand::RunTurn { .. } => queue.push_back(cmd),
                CodexCommand::McpStart | CodexCommand::McpStop | CodexCommand::McpReconnect => {
                    queue.push_front(cmd)
                }
                CodexCommand::Shutdown => {
                    shutting_down = true;
                    queue.clear();
                }
                CodexCommand::CancelTurn { .. }
                | CodexCommand::CancelTurns { .. }
                | CodexCommand::CancelAll => {
                    if cancel_mcp_turns(
                        &mut server,
                        &mut in_flight,
                        &mut in_flight_by_agent,
                        &event_tx,
                        &cmd,
                    ) {
                        next_connect_attempt_at = Instant::now() + Duration::from_secs(2);
                    }
                    cancel_queued_turns(&mut queue, event_tx.unobserved(), &cmd);
                }
            },
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => {
                shutting_down = true;
                queue.clear();
            }
        }

        // Detect unexpected server exit.
        let mut server_exited: Option<(String, String)> = None;
        if let Some(srv) = server.as_mut() {
            let exited = match srv.child.try_wait() {
                Ok(Some(status)) => Some(format!("codex mcp-server exited: {status}")),
                Ok(None) => None,
                Err(err) => Some(format!("codex mcp-server wait failed: {err}")),
            };
            if let Some(err) = exited {
                server_exited = Some((srv.endpoint.clone(), err));
            }
        }
        if let Some((endpoint, err)) = server_exited.take() {
            server = None;
            fail_in_flight_mcp_turns(
                &mut in_flight,
                &mut in_flight_by_agent,
                &event_tx,
                "MCP server exited",
            );
            let _ = event_tx.send(AgentBusEvent::McpStatus {
                status: McpStatus {
                    state: McpConnectionState::Error,
                    endpoint,
                    latency_ms: None,
                    last_error: Some(err),
                },
            });
            next_connect_attempt_at = Instant::now() + Duration::from_secs(2);
        }

        // Drain front-of-queue control commands (start/stop/reconnect/shutdown).
        loop {
            let Some(cmd) = queue.pop_front() else {
                break;
            };
            match cmd {
                CodexCommand::McpStart => {
                    mcp_enabled = true;
                    next_connect_attempt_at = Instant::now();
                }
                CodexCommand::McpStop => {
                    mcp_enabled = false;
                    if let Some(server) = server.as_mut() {
                        server.stop();
                    }
                    server = None;
                    // Cancel in-flight turns and any turns already queued in this runner.
                    for (_id, turn) in in_flight.drain() {
                        let _ = event_tx.send(AgentBusEvent::TurnFailed {
                            agent_id: turn.agent_id,
                            mission_id: turn.mission_id,
                            thread_id: None,
                            token_count: turn.last_token_count,
                            message: "Cancelled (MCP stop)".into(),
                        });
                    }
                    in_flight_by_agent.clear();
                    fail_queued_mcp_turns(
                        &mut queue,
                        event_tx.unobserved(),
                        "Cancelled (MCP stop)",
                        false,
                    );
                    let _ = event_tx.send(AgentBusEvent::McpStatus {
                        status: McpStatus {
                            state: McpConnectionState::Disconnected,
                            endpoint: "codex mcp-server".into(),
                            latency_ms: None,
                            last_error: None,
                        },
                    });
                }
                CodexCommand::McpReconnect => {
                    mcp_enabled = true;
                    if let Some(server) = server.as_mut() {
                        server.stop();
                    }
                    server = None;
                    // Match previous behavior: reconnect cancels in-flight turns but keeps queued turns.
                    for (_id, turn) in in_flight.drain() {
                        let _ = event_tx.send(AgentBusEvent::TurnFailed {
                            agent_id: turn.agent_id,
                            mission_id: turn.mission_id,
                            thread_id: None,
                            token_count: turn.last_token_count,
                            message: "Cancelled (MCP reconnect)".into(),
                        });
                    }
                    in_flight_by_agent.clear();
                    next_connect_attempt_at = Instant::now();
                    let _ = event_tx.send(AgentBusEvent::McpStatus {
                        status: McpStatus {
                            state: McpConnectionState::Connecting,
                            endpoint: "codex mcp-server".into(),
                            latency_ms: None,
                            last_error: None,
                        },
                    });
                }
                CodexCommand::Shutdown => {
                    shutting_down = true;
                    queue.clear();
                }
                other => {
                    queue.push_front(other);
                    break;
                }
            }
        }

        if shutting_down || shutdown.load(Ordering::Relaxed) {
            continue;
        }
        if !mcp_enabled {
            fail_queued_mcp_turns(
                &mut queue,
                event_tx.unobserved(),
                "Codex MCP is stopped. Start it and resubmit the request.",
                false,
            );
            continue;
        }
        if server.is_none() && Instant::now() >= next_connect_attempt_at {
            let connect_started_at = Instant::now();
            let _ = event_tx.send(AgentBusEvent::McpStatus {
                status: McpStatus {
                    state: McpConnectionState::Connecting,
                    endpoint: "codex mcp-server".into(),
                    latency_ms: None,
                    last_error: None,
                },
            });
            // A provider error can contain arbitrary response data and stderr.
            // Only report which startup step failed to the UI and turn history.
            let connection = McpServer::start(Arc::clone(&shutdown), &config)
                .map_err(|_| "Could not start Codex MCP. Check the Codex installation and retry.")
                .and_then(|mut server| {
                    server.initialize().map_err(|_| {
                        "Codex MCP initialization failed. Check the CLI configuration and retry."
                    })?;
                    Ok(server)
                });
            // The handshake blocks this loop. Process waiting cancellations
            // before dispatch or failure. Preserve ordering at a control request.
            for command in cmd_rx.try_iter() {
                match command {
                    CodexCommand::RunTurn { .. } => queue.push_back(command),
                    CodexCommand::CancelTurn { .. }
                    | CodexCommand::CancelTurns { .. }
                    | CodexCommand::CancelAll => {
                        cancel_queued_turns(&mut queue, event_tx.unobserved(), &command);
                    }
                    control => {
                        deferred_control = Some(control);
                        break;
                    }
                }
            }

            if shutdown.load(Ordering::Relaxed)
                || matches!(
                    deferred_control,
                    Some(CodexCommand::McpStop | CodexCommand::Shutdown)
                )
            {
                continue;
            }
            match connection {
                Ok(s) => {
                    let endpoint = s.endpoint.clone();
                    let latency_ms = connect_started_at
                        .elapsed()
                        .as_millis()
                        .min(u64::MAX as u128) as u64;
                    server = Some(s);
                    let _ = event_tx.send(AgentBusEvent::McpStatus {
                        status: McpStatus {
                            state: McpConnectionState::Connected,
                            endpoint,
                            latency_ms: Some(latency_ms),
                            last_error: None,
                        },
                    });
                }
                Err(err) => {
                    fail_queued_mcp_turns(&mut queue, event_tx.unobserved(), err, true);
                    let _ = event_tx.send(AgentBusEvent::McpStatus {
                        status: McpStatus {
                            state: McpConnectionState::Error,
                            endpoint: "codex mcp-server".into(),
                            latency_ms: None,
                            last_error: Some(err.into()),
                        },
                    });
                    next_connect_attempt_at = Instant::now() + Duration::from_secs(2);
                }
            }
            if deferred_control.is_some() {
                continue;
            }
        }

        // Per-turn timeouts: if any turn exceeds the timeout, restart the server and fail all turns.
        if let Some(timeout) = timeout {
            let now = Instant::now();
            let timed_out = in_flight
                .values()
                .any(|turn| now.duration_since(turn.started_at) >= timeout);
            if timed_out {
                let msg = format!("MCP tool call timed out after {}s", timeout.as_secs());
                if let Some(mut srv) = server.take() {
                    srv.stop();
                }
                fail_in_flight_mcp_turns(&mut in_flight, &mut in_flight_by_agent, &event_tx, &msg);
                let _ = event_tx.send(AgentBusEvent::McpStatus {
                    status: McpStatus {
                        state: McpConnectionState::Error,
                        endpoint: "codex mcp-server".into(),
                        latency_ms: None,
                        last_error: Some(msg),
                    },
                });
                next_connect_attempt_at = Instant::now() + Duration::from_secs(2);
                continue;
            }
        }

        // Per-turn idle timeouts: a single tool call that stops producing
        // events is a model-side stall, not a server-side failure. Fail only
        // the stalled turn(s) and keep the multiplexed server alive for the
        // other in-flight turns.
        if let Some(idle_timeout) = idle_timeout {
            let now = Instant::now();
            let stalled_ids: Vec<u64> = in_flight
                .iter()
                .filter(|(_, turn)| now.duration_since(turn.last_activity_at) >= idle_timeout)
                .map(|(id, _)| *id)
                .collect();
            if !stalled_ids.is_empty() {
                let msg = format!(
                    "MCP tool call stalled after {}s without events",
                    idle_timeout.as_secs()
                );
                for id in stalled_ids {
                    if let Some(turn) = in_flight.remove(&id) {
                        in_flight_by_agent.remove(&turn.agent_id);
                        let _ = event_tx.send(AgentBusEvent::TurnFailed {
                            agent_id: turn.agent_id,
                            mission_id: turn.mission_id,
                            thread_id: turn.resume_thread_id,
                            token_count: turn.last_token_count,
                            message: msg.clone(),
                        });
                    }
                }
            }
        }

        // Heartbeats for all in-flight turns.
        let now = Instant::now();
        for turn in in_flight.values_mut() {
            if now.duration_since(turn.last_heartbeat_sent_at) >= Duration::from_secs(2) {
                let _ = event_tx.send(AgentBusEvent::TurnHeartbeat {
                    agent_id: turn.agent_id.clone(),
                    mission_id: turn.mission_id.clone(),
                });
                turn.last_heartbeat_sent_at = now;
            }
        }

        // Consume any pending MCP messages (notifications + responses).
        let mut drop_server_due_to_disconnect = false;
        if let Some(srv) = server.as_mut() {
            for _ in 0..50 {
                match srv.rx.try_recv() {
                    Ok(McpIncoming::Json(value)) => {
                        if let Some(id) = value.get("id").and_then(|v| v.as_u64()) {
                            let Some(turn) = in_flight.remove(&id) else {
                                continue;
                            };
                            in_flight_by_agent.remove(&turn.agent_id);

                            if let Some(msg) = mcp_tool_failure(&value) {
                                let _ = event_tx.send(AgentBusEvent::McpStatus {
                                    status: McpStatus {
                                        state: McpConnectionState::Error,
                                        endpoint: srv.endpoint.clone(),
                                        latency_ms: None,
                                        last_error: Some(msg.clone()),
                                    },
                                });
                                let _ = event_tx.send(AgentBusEvent::TurnFailed {
                                    agent_id: turn.agent_id,
                                    mission_id: turn.mission_id,
                                    thread_id: turn.resume_thread_id,
                                    token_count: turn.last_token_count,
                                    message: msg,
                                });
                                continue;
                            }

                            let Some(result) = value.get("result") else {
                                let _ = event_tx.send(AgentBusEvent::TurnFailed {
                                    agent_id: turn.agent_id,
                                    mission_id: turn.mission_id,
                                    thread_id: turn.resume_thread_id,
                                    token_count: turn.last_token_count,
                                    message: "MCP tool call response missing result".into(),
                                });
                                continue;
                            };

                            match extract_codex_mcp_output(result) {
                                Some((thread_id, _))
                                    if turn
                                        .resume_thread_id
                                        .as_ref()
                                        .is_some_and(|expected| *expected != thread_id) =>
                                {
                                    // A matching RPC id alone cannot rebind a resumed
                                    // conversation or overwrite another thread's context.
                                    let _ = event_tx.send(AgentBusEvent::TurnFailed {
                                        agent_id: turn.agent_id,
                                        mission_id: turn.mission_id,
                                        thread_id: turn.resume_thread_id,
                                        token_count: turn.last_token_count,
                                        message: "MCP reply belongs to a different Codex thread"
                                            .into(),
                                    });
                                }
                                Some((thread_id, content)) => {
                                    srv.threads
                                        .insert(thread_id.clone(), (turn.cwd, turn.sandbox));
                                    let latency_ms =
                                        turn.started_at.elapsed().as_millis().min(u64::MAX as u128)
                                            as u64;
                                    let _ = event_tx.send(AgentBusEvent::McpStatus {
                                        status: McpStatus {
                                            state: McpConnectionState::Connected,
                                            endpoint: srv.endpoint.clone(),
                                            latency_ms: Some(latency_ms),
                                            last_error: None,
                                        },
                                    });
                                    let _ = event_tx.send(AgentBusEvent::TurnCompleted {
                                        agent_id: turn.agent_id,
                                        mission_id: turn.mission_id,
                                        thread_id: Some(thread_id),
                                        token_count: turn.last_token_count,
                                        message: content.trim_end().to_string(),
                                    });
                                }
                                None => {
                                    let _ = event_tx.send(AgentBusEvent::TurnFailed {
                                        agent_id: turn.agent_id,
                                        mission_id: turn.mission_id,
                                        thread_id: turn.resume_thread_id,
                                        token_count: turn.last_token_count,
                                        message: "Unexpected MCP tool result shape".into(),
                                    });
                                }
                            }
                            continue;
                        }

                        // Our requests use numeric IDs. Only a missing ID can
                        // fall back to the single remaining turn.
                        let request_id = match value.pointer("/params/_meta/requestId") {
                            Some(id) => id.as_u64(),
                            None if in_flight.len() == 1 => in_flight.keys().next().copied(),
                            None => None,
                        };
                        if let Some(request_id) = request_id {
                            if let Some(turn) = in_flight.get_mut(&request_id) {
                                turn.last_activity_at = Instant::now();
                                let _ = handle_codex_mcp_notification(
                                    event_tx.unobserved(),
                                    &turn.agent_id,
                                    turn.mission_id.as_deref(),
                                    request_id,
                                    &turn.cwd,
                                    &value,
                                    &mut turn.last_stage,
                                    &mut turn.last_stage_sent_at,
                                    &mut turn.last_token_count,
                                );
                            }
                        }
                    }
                    Ok(McpIncoming::StderrLine(line)) => {
                        let lowered = line.to_ascii_lowercase();
                        let important = lowered.contains("error")
                            || lowered.contains("failed")
                            || lowered.contains("bad gateway")
                            || lowered.contains("unauthorized")
                            || lowered.contains("forbidden")
                            || lowered.contains("timeout")
                            || lowered.contains("dns")
                            || lowered.contains("connection");
                        if important
                            && (last_stderr_sent.as_deref() != Some(line.as_str())
                                || last_stderr_sent_at.elapsed() >= Duration::from_secs(1))
                        {
                            last_stderr_sent = Some(line.clone());
                            last_stderr_sent_at = Instant::now();
                            for turn in in_flight.values() {
                                let _ = event_tx.send(AgentBusEvent::TurnLog {
                                    agent_id: turn.agent_id.clone(),
                                    message: line.clone(),
                                });
                            }
                        }
                    }
                    Err(crossbeam_channel::TryRecvError::Empty) => break,
                    Err(crossbeam_channel::TryRecvError::Disconnected) => {
                        let msg = "MCP server disconnected".to_string();
                        let _ = event_tx.send(AgentBusEvent::McpStatus {
                            status: McpStatus {
                                state: McpConnectionState::Error,
                                endpoint: srv.endpoint.clone(),
                                latency_ms: None,
                                last_error: Some(msg.clone()),
                            },
                        });
                        fail_in_flight_mcp_turns(
                            &mut in_flight,
                            &mut in_flight_by_agent,
                            &event_tx,
                            &msg,
                        );
                        drop_server_due_to_disconnect = true;
                        break;
                    }
                }
            }
        }
        if drop_server_due_to_disconnect {
            server = None;
            next_connect_attempt_at = Instant::now() + Duration::from_secs(2);
        }

        // Dispatch queued turns while under the parallel cap (one in-flight turn per agent id).
        if mcp_enabled && server.is_some() && in_flight.len() < max_parallel {
            let mut drop_server = false;
            while in_flight.len() < max_parallel {
                let idx = queue.iter().position(|cmd| match cmd {
                    CodexCommand::RunTurn { model, .. } => !in_flight_by_agent.contains_key(model),
                    _ => false,
                });
                let Some(idx) = idx else {
                    break;
                };
                let Some(cmd) = queue.remove(idx) else {
                    break;
                };
                let CodexCommand::RunTurn {
                    model,
                    cwd,
                    mission_id,
                    resume_thread_id,
                    persist_session: _persist_session,
                    reasoning_effort,
                    prompt,
                    read_only,
                    workspace_edits,
                    auto,
                } = cmd
                else {
                    continue;
                };

                let Some(srv) = server.as_mut() else {
                    break;
                };

                let auto = auto.is_some_and(|grant| grant.active());
                let config = config.for_turn(read_only, workspace_edits, auto);
                let resume_thread_id = resume_thread_id.filter(|id| {
                    !read_only
                        && srv
                            .threads
                            .get(id)
                            .is_some_and(|(dir, sandbox)| *dir == cwd && *sandbox == config.sandbox)
                });
                let _ = event_tx.send(AgentBusEvent::TurnStarted {
                    agent_id: model.clone(),
                    mission_id: mission_id.clone(),
                    resume_thread_id: resume_thread_id.clone(),
                });
                crate::swarm::report_provider_followup_input(
                    event_tx.unobserved(),
                    &model,
                    mission_id.as_deref(),
                    &prompt,
                );
                let _ = event_tx.send(AgentBusEvent::McpStatus {
                    status: McpStatus {
                        state: McpConnectionState::Connected,
                        endpoint: srv.endpoint.clone(),
                        latency_ms: None,
                        last_error: None,
                    },
                });

                let (tool_name, arguments) = build_codex_mcp_tool_call(
                    model.as_str(),
                    prompt.as_str(),
                    cwd.as_path(),
                    reasoning_effort.as_deref(),
                    &config,
                    resume_thread_id.as_deref(),
                );

                let stage = format!("tools/call({tool_name})");
                let _ = event_tx.send(AgentBusEvent::TurnStage {
                    agent_id: model.clone(),
                    mission_id: mission_id.clone(),
                    stage,
                });

                srv.next_id = srv.next_id.wrapping_add(1).max(1);
                let id = srv.next_id;
                let req = serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "method": "tools/call",
                    "params": { "name": tool_name, "arguments": arguments },
                });
                if let Err(err) = srv.send_json_line(&req) {
                    let _ = event_tx.send(AgentBusEvent::McpStatus {
                        status: McpStatus {
                            state: McpConnectionState::Error,
                            endpoint: srv.endpoint.clone(),
                            latency_ms: None,
                            last_error: Some(err.clone()),
                        },
                    });
                    let _ = event_tx.send(AgentBusEvent::TurnFailed {
                        agent_id: model,
                        mission_id,
                        thread_id: resume_thread_id,
                        token_count: None,
                        message: err,
                    });
                    // The failed write has no entry yet. Retire the other calls
                    // on this connection without replaying possibly delivered work.
                    fail_in_flight_mcp_turns(
                        &mut in_flight,
                        &mut in_flight_by_agent,
                        &event_tx,
                        "MCP connection lost while sending another request",
                    );
                    drop_server = true;
                    break;
                }

                let now = Instant::now();
                in_flight.insert(
                    id,
                    InFlightMcpTurn {
                        agent_id: model.clone(),
                        mission_id,
                        resume_thread_id,
                        sandbox: config.sandbox,
                        cwd,
                        started_at: now,
                        last_activity_at: now,
                        last_heartbeat_sent_at: now,
                        last_stage: None,
                        last_stage_sent_at: now,
                        last_token_count: None,
                    },
                );
                in_flight_by_agent.insert(model, id);
            }

            if drop_server {
                if let Some(server) = server.as_mut() {
                    server.stop();
                }
                server = None;
                next_connect_attempt_at = Instant::now() + Duration::from_secs(2);
            }
        }
    }
}

fn mcp_turn_timeout() -> Option<Duration> {
    match std::env::var("NIT_MCP_TURN_TIMEOUT_SECS") {
        Ok(raw) => {
            let raw = raw.trim();
            if raw.is_empty() {
                return None;
            }
            let secs = raw.parse::<u64>().ok()?;
            if secs == 0 {
                None
            } else {
                Some(Duration::from_secs(secs))
            }
        }
        Err(_) => None,
    }
}

fn mcp_turn_idle_timeout() -> Option<Duration> {
    const DEFAULT_IDLE_TIMEOUT_SECS: u64 = 10 * 60;
    match std::env::var("NIT_MCP_TURN_IDLE_TIMEOUT_SECS") {
        Ok(raw) => {
            let raw = raw.trim();
            if raw.is_empty() {
                return Some(Duration::from_secs(DEFAULT_IDLE_TIMEOUT_SECS));
            }
            match raw.parse::<u64>() {
                Ok(0) => None,
                Ok(secs) => Some(Duration::from_secs(secs)),
                Err(_) => Some(Duration::from_secs(DEFAULT_IDLE_TIMEOUT_SECS)),
            }
        }
        Err(_) => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_codex_mcp_notification(
    event_tx: &crossbeam_channel::Sender<AgentBusEvent>,
    agent_id: &str,
    mission_id: Option<&str>,
    request_id: u64,
    cwd: &std::path::Path,
    value: &serde_json::Value,
    last_stage: &mut Option<String>,
    last_stage_sent_at: &mut Instant,
    last_token_count: &mut Option<AgentTokenCount>,
) -> bool {
    let Some(method) = value.get("method").and_then(|v| v.as_str()) else {
        return false;
    };
    if method != "codex/event" {
        return false;
    }

    let Some(params) = value.get("params") else {
        return true;
    };
    if let Some(id) = params.pointer("/_meta/requestId") {
        if id.as_u64() != Some(request_id) {
            return true;
        }
    }
    let Some(msg) = params.get("msg") else {
        return true;
    };
    let Some(kind) = msg.get("type").and_then(|v| v.as_str()) else {
        return true;
    };

    let stage = codex_mcp_stage_label(kind, msg);
    let is_interesting = kind.starts_with("thread_")
        || kind.starts_with("turn_")
        || kind.starts_with("task_")
        || kind.starts_with("item_")
        || kind.starts_with("tool_")
        || kind.ends_with("_error")
        || kind == "warning"
        || kind == "error"
        || kind == "token_count"
        || kind == "stream_error";
    if is_interesting
        && (last_stage.as_deref() != Some(stage.as_str())
            || last_stage_sent_at.elapsed() >= Duration::from_secs(1))
    {
        *last_stage = Some(stage.clone());
        *last_stage_sent_at = Instant::now();
        let _ = event_tx.send(AgentBusEvent::TurnStage {
            agent_id: agent_id.to_string(),
            mission_id: mission_id.map(str::to_string),
            stage,
        });
    }

    if kind == "token_count" {
        if let Some(token_count) = token_count_from_mcp_msg(msg) {
            *last_token_count = Some(token_count.clone());
            let _ = event_tx.send(AgentBusEvent::TokenCount {
                agent_id: agent_id.to_string(),
                mission_id: mission_id.map(str::to_string),
                token_count,
            });
        }
    }

    if kind == "warning" || kind == "error" || kind.ends_with("_error") || kind == "stream_error" {
        if let Some(message) = msg.get("message").and_then(|v| v.as_str()) {
            let _ = event_tx.send(AgentBusEvent::TurnLog {
                agent_id: agent_id.to_string(),
                message: message.to_string(),
            });
        }
    }

    if kind == "item_completed" || kind == "item.completed" {
        if let Some(item) = msg.get("item").or_else(|| msg.get("info")) {
            extract_file_write_paths(item, cwd)
                .into_iter()
                .for_each(|path| {
                    let _ = event_tx.send(AgentBusEvent::FileWrite {
                        agent_id: agent_id.to_string(),
                        mission_id: mission_id.map(str::to_string),
                        path,
                    });
                });
        }
    }

    true
}

// Only successful patches identify a writer. This also covers a rename's
// destination, which may not exist by the time we read a terminal snapshot.
fn confirmed_patch_paths<'a>(
    item: &'a serde_json::Value,
    cwd: &'a std::path::Path,
) -> impl Iterator<Item = PathBuf> + 'a {
    let changes = item["changes"]
        .as_array()
        .filter(|_| item["status"] == "completed" && !unsuccessful_edit(item));
    changes
        .into_iter()
        .flatten()
        .filter(|change| !unsuccessful_edit(change))
        .flat_map(|change| {
            [
                change["path"].as_str(),
                change.pointer("/kind/move_path").and_then(|v| v.as_str()),
            ]
        })
        .flatten()
        .filter_map(|raw| crate::runner_output::workspace_change(cwd, raw))
}

fn unsuccessful_edit(item: &serde_json::Value) -> bool {
    item.get("status").is_some_and(|s| s != "completed")
        || item["is_error"] == true
        || item["isError"] == true
        || item["success"] == false
        || !item["error"].is_null()
}

// A path in a tool's result, a shell command, or a Read request is not
// evidence of a write. Only use the targets of a completed edit.
fn extract_file_write_paths(item: &serde_json::Value, cwd: &std::path::Path) -> Vec<PathBuf> {
    if unsuccessful_edit(item) || unsuccessful_edit(&item["result"]) {
        return Vec::new();
    }
    let mut paths = std::collections::BTreeSet::new();
    let mut add = |raw: &str| {
        if let Some(path) = crate::runner_output::workspace_change(cwd, raw) {
            paths.insert(path);
        }
    };
    match item["type"].as_str() {
        Some("file_change" | "fileChange") => paths.extend(confirmed_patch_paths(item, cwd)),
        Some("tool_use" | "tool_call") => {
            let input = item.get("input").unwrap_or(&item["arguments"]);
            let name = item["name"].as_str().unwrap_or_default();
            let writes = match name {
                "Write" | "Edit" | "MultiEdit" | "NotebookEdit" | "write_file" | "edit_file" => {
                    true
                }
                "str_replace_editor" => matches!(
                    input["command"].as_str(),
                    Some("create" | "str_replace" | "insert" | "undo_edit")
                ),
                _ => false,
            };
            if writes {
                if let Some(raw) = ["file_path", "path", "file", "notebook_path"]
                    .iter()
                    .find_map(|key| input[*key].as_str())
                {
                    add(raw);
                }
            }
        }
        _ => {}
    }
    paths.into_iter().collect()
}

fn token_count_from_mcp_msg(msg: &serde_json::Value) -> Option<AgentTokenCount> {
    let info = msg.get("info").unwrap_or(msg);
    let total_tokens = extract_total_tokens(info)?;
    if total_tokens == 0 || total_tokens > u32::MAX as u64 {
        return None;
    }
    let context_window = extract_context_window(info).unwrap_or(0);
    if context_window > u32::MAX as u64 {
        return None;
    }
    Some(AgentTokenCount {
        total_tokens: total_tokens as u32,
        context_window: context_window as u32,
    })
}

fn codex_mcp_stage_label(kind: &str, msg: &serde_json::Value) -> String {
    if matches!(kind, "item_started" | "item_completed") {
        if let Some(item_kind) = msg
            .get("item")
            .and_then(|item| item.get("type"))
            .and_then(|v| v.as_str())
        {
            return format!("{kind}({item_kind})");
        }
    }
    kind.to_string()
}

// Tool failures use an ordinary JSON-RPC response with result.isError=true.
fn mcp_tool_failure(response: &serde_json::Value) -> Option<String> {
    if let Some(error) = response.get("error") {
        return Some(format!("MCP tool call failed: {error}"));
    }
    let result = response.get("result")?;
    if result["isError"].as_bool() != Some(true) {
        return None;
    }
    let message = result["structuredContent"]["content"]
        .as_str()
        .or_else(|| result["content"].as_str())
        .or_else(|| {
            result["content"]
                .as_array()?
                .iter()
                .find_map(|item| item["text"].as_str())
        })
        .unwrap_or("MCP tool call failed.");
    let provider_message = serde_json::from_str::<serde_json::Value>(message)
        .ok()
        .and_then(|details| details["error"]["message"].as_str().map(str::to_owned));
    Some(provider_message.unwrap_or_else(|| message.to_string()))
}

fn extract_codex_mcp_output(result: &serde_json::Value) -> Option<(String, String)> {
    // Common case: structured output matches outputSchema directly.
    if let (Some(thread_id), Some(content)) = (
        result.get("threadId").and_then(|v| v.as_str()),
        result.get("content").and_then(|v| v.as_str()),
    ) {
        return Some((thread_id.to_string(), content.to_string()));
    }

    // Some MCP servers wrap structured output.
    if let Some(structured) = result.get("structuredContent") {
        if let (Some(thread_id), Some(content)) = (
            structured.get("threadId").and_then(|v| v.as_str()),
            structured.get("content").and_then(|v| v.as_str()),
        ) {
            return Some((thread_id.to_string(), content.to_string()));
        }
    }

    // Fallback: try to recover text content from `content: [{type:text,text:...}, ...]`.
    let content_array = result.get("content").and_then(|v| v.as_array())?;
    let mut text = String::new();
    for item in content_array {
        if item.get("type").and_then(|v| v.as_str()) == Some("text") {
            if let Some(chunk) = item.get("text").and_then(|v| v.as_str()) {
                text.push_str(chunk);
            }
        }
    }
    if text.trim().is_empty() {
        return None;
    }
    // If we only have text, we still need a thread id.
    let thread_id = result
        .get("threadId")
        .or_else(|| result.get("thread_id"))
        .and_then(|v| v.as_str())?;
    Some((thread_id.to_string(), text))
}

#[derive(Default)]
struct ExecStop {
    cancelled: AtomicBool,
    shutdown: AtomicBool,
    draining: AtomicBool,
    runner: Option<thread::Thread>,
    default_thread: Option<Sender<(String, PathBuf)>>,
}

impl ExecStop {
    fn remember_default_thread(&self, id: Option<&str>, cwd: Option<&std::path::Path>) {
        if let (Some(tx), Some(id), Some(cwd)) = (&self.default_thread, id, cwd) {
            let _ = tx.send((id.to_owned(), cwd.to_owned()));
        }
    }
}

struct ActiveTurn {
    agent_id: String,
    resume_thread_id: Option<String>,
    cancel: Arc<ExecStop>,
    done_rx: Receiver<Option<app_server::reuse::Parked>>,
    handle: JoinHandle<()>,
}

/// Follow complete JSONL records while the CLI runs, then drain just its final
/// file length. An inherited writer cannot keep a turn or reader thread alive.
struct ExecOutput {
    parked: Option<Arc<AtomicBool>>,
    file: std::fs::File,
    exited: Arc<AtomicBool>,
    position: u64,
    end: Option<u64>,
}
impl Read for ExecOutput {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        // The private capture file has no readiness notifications. Check
        // promptly after a burst and back off to the idle polling interval.
        let mut delay_ms = 1;
        loop {
            if self.end.is_none() && self.exited.load(Ordering::Acquire) {
                self.end = Some(self.file.metadata()?.len());
            }
            let limit = self.end.map_or(buf.len(), |end| {
                end.saturating_sub(self.position).min(buf.len() as u64) as usize
            });
            if limit == 0 {
                return Ok(0);
            }
            let n = self.file.read(&mut buf[..limit])?;
            if n > 0 || self.end.is_some() {
                self.position += n as u64;
                return Ok(n);
            }
            if self
                .parked
                .as_ref()
                .is_some_and(|p| p.load(Ordering::Acquire))
            {
                thread::park();
                // The next turn just acquired this connection. Do not
                // carry the previous turn's idle delay into its handshake.
                delay_ms = 1;
            } else {
                thread::park_timeout(Duration::from_millis(delay_ms));
                delay_ms = (delay_ms * 2).min(10);
            }
        }
    }
}

struct StdoutCapture {
    stdout: Vec<u8>,
    json_errors: Vec<String>,
    failed: bool,
}

/// Hard ceiling on the per-turn stdout buffer. The captured `Vec<u8>` feeds
/// `extract_thread_id_from_jsonl` / `extract_token_count_from_jsonl` after the
/// turn ends, and those terminal events live at the tail of the stream — so on
/// overflow we drop from the FRONT (at a newline boundary, to keep JSONL
/// parseable). 100 MB is roughly 10× a worst-case legitimate Codex turn (large
/// reasoning + many tool calls); retaining more per turn risks exhausting
/// memory when many providers run concurrently.
const STDOUT_TAIL_CAP_BYTES: usize = 100 * 1024 * 1024;
/// Max retained JSON error messages per turn. Bounded because a malformed
/// stream can spam errors line-after-line. We keep the latest by dropping the
/// oldest half on overflow (amortised O(1) per push).
const JSON_ERRORS_CAP: usize = 256;

fn append_stdout_line_capped(buf: &mut Vec<u8>, line: &[u8]) {
    buf.extend_from_slice(line);
    if buf.len() <= STDOUT_TAIL_CAP_BYTES {
        return;
    }
    // Aim to keep ~75% of the cap so we don't churn on every line near the
    // boundary. Drain from the front through the next newline to preserve
    // record alignment for downstream JSONL parsers.
    let want_drop = buf.len() - STDOUT_TAIL_CAP_BYTES * 3 / 4;
    let drop_to = buf[want_drop..]
        .iter()
        .position(|&b| b == b'\n')
        .map(|i| want_drop + i + 1)
        .unwrap_or(buf.len());
    buf.drain(0..drop_to);
}

use nit_core::agent_bus::failure_label;

// Exec and app-server can send either a typed rejection or just a message.
// Keep the original numeric limit for Artifacts and Diag. A typed context
// overflow must take precedence over what may be a quoted input rejection.
fn codex_error_message(payload: &serde_json::Value) -> Option<&str> {
    let error = payload.get("error").unwrap_or(payload);
    let message = error
        .get("message")
        .and_then(|v| v.as_str())
        .or_else(|| payload.get("message")?.as_str());
    let label = ["codexErrorInfo", "code"]
        .into_iter()
        .find_map(|key| failure_label(error.get(key).or_else(|| payload.get(key))?.as_str()?));
    if label.is_some_and(nit_core::agent_bus::input_too_long)
        && message.is_some_and(nit_core::agent_bus::input_too_long)
    {
        return message;
    }
    label.or(message)
}

#[test]
fn structured_error_codes_override_provider_details() {
    use serde_json::json;
    for (error, expected) in [
        (
            json!({"error":{"code":"model_not_supported"},"message":"private"}),
            "Failed · model unavailable for this account",
        ),
        (
            json!({"code":"rate_limit_exceeded","message":"private"}),
            "Failed · provider rate limit",
        ),
        (
            json!({"error":{"code":"input_too_long","message":"Input exceeds the maximum length of 100 characters."}}),
            "Input exceeds the maximum length of 100 characters.",
        ),
        (
            json!({"error":{"code":"context_length_exceeded"}}),
            "Failed · model context full",
        ),
        (
            json!({"error":{"code":"unknown","message":"original failure"}}),
            "original failure",
        ),
    ] {
        assert_eq!(codex_error_message(&error), Some(expected));
    }
}

fn push_json_error_capped(errors: &mut Vec<String>, msg: String) {
    if errors.len() >= JSON_ERRORS_CAP {
        errors.drain(0..JSON_ERRORS_CAP / 2);
    }
    errors.push(msg);
}

#[allow(clippy::too_many_arguments)]
fn spawn_turn_worker(
    event_tx: &ProviderEvents,
    seq: u64,
    model: String,
    cwd: PathBuf,
    mission_id: Option<String>,
    resume_thread_id: Option<String>,
    persist_session: bool,
    reasoning_effort: Option<String>,
    prompt: String,
    default_thread: Option<Sender<(String, PathBuf)>>,
    config: CodexRunnerConfig,
    live: Option<app_server::reuse::Connection>,
) -> Option<ActiveTurn> {
    let agent_id = model.clone();
    let session = resume_thread_id.clone();
    let runner = thread::current();
    let cancel = Arc::new(ExecStop {
        runner: Some(runner.clone()),
        default_thread,
        ..Default::default()
    });
    let (done_tx, done_rx) = mpsc::channel();
    let events = event_tx.clone();
    let mission = mission_id.clone();
    let app_server = live.is_some();
    let cancel_worker = Arc::clone(&cancel);
    let handle = thread::Builder::new()
        .name(format!("nit-codex-turn-{seq}"))
        .spawn(move || {
            let server = if let Some(live) = live {
                app_server::run(
                    &events,
                    model,
                    cwd,
                    mission_id,
                    resume_thread_id,
                    persist_session,
                    reasoning_effort,
                    prompt,
                    config,
                    cancel_worker,
                    live,
                )
            } else {
                crate::swarm::report_provider_followup_input(
                    events.unobserved(),
                    &model,
                    mission_id.as_deref(),
                    &prompt,
                );
                run_turn(
                    &events,
                    seq,
                    model,
                    cwd,
                    mission_id,
                    resume_thread_id,
                    persist_session,
                    reasoning_effort,
                    prompt,
                    config,
                    cancel_worker,
                );
                None
            };
            let _ = done_tx.send(server);
            runner.unpark();
        });
    let handle = match handle {
        Ok(handle) => handle,
        Err(err) => {
            codex_launch_failed(
                event_tx,
                agent_id,
                mission,
                session,
                app_server,
                None,
                format!("Failed to start Codex turn worker: {err}"),
            );
            return None;
        }
    };
    Some(ActiveTurn {
        agent_id,
        resume_thread_id: session,
        cancel,
        done_rx,
        handle,
    })
}

#[allow(clippy::too_many_arguments)]
fn run_turn(
    event_tx: &ProviderEvents,
    seq: u64,
    model: String,
    cwd: PathBuf,
    mission_id: Option<String>,
    resume_thread_id: Option<String>,
    persist_session: bool,
    reasoning_effort: Option<String>,
    prompt: String,
    config: CodexRunnerConfig,
    cancel: Arc<ExecStop>,
) {
    let started_at = Instant::now();
    // Sequence numbers are local to a runner. Separate stations can both start
    // at turn 1, so give the legacy final-message fallback a private path.
    let last_message = match tempfile::NamedTempFile::new() {
        Ok(file) => file.into_temp_path(),
        Err(err) => {
            let _ = event_tx.send(AgentBusEvent::TurnFailed {
                agent_id: model,
                mission_id,
                thread_id: resume_thread_id,
                token_count: None,
                message: format!("Cannot create Codex reply file: {err}"),
            });
            return;
        }
    };
    let out_file = last_message.to_path_buf();

    let args = build_codex_exec_args(
        model.as_str(),
        cwd.as_path(),
        persist_session,
        reasoning_effort.as_deref(),
        out_file.as_path(),
        resume_thread_id.as_deref(),
        &config,
    );
    let cmd = prepare_codex_command(&config, cwd.as_path(), args);
    run_exec_command(
        cmd,
        event_tx,
        seq,
        model,
        mission_id,
        resume_thread_id,
        prompt,
        out_file,
        cancel,
        started_at,
    );
}

/// The exec protocol reports applied patches separately from shell commands.
/// Preserve verification-only batches for direct chats. A swarm must see
/// confirmed edits, including non-code files, before the task signs off.
#[derive(Default)]
struct ExecChanges {
    mission_id: Option<String>,
    paths: std::collections::BTreeSet<PathBuf>,
    truncated: bool,
}

impl ExecChanges {
    fn observe(&mut self, cwd: &std::path::Path, value: &serde_json::Value) {
        let item = &value["item"];
        if self.truncated || value["type"] != "item.completed" || item["type"] != "file_change" {
            return;
        }
        for path in confirmed_patch_paths(item, cwd) {
            if self.mission_id.is_some() {
                self.paths.insert(path);
            } else if crate::file_watcher::is_verification_file(&path) {
                self.paths.insert(path);
                if self.paths.len() > nit_core::verification::MAX_TURN_PATHS {
                    self.paths.pop_last();
                    self.truncated = true;
                    return;
                }
            }
        }
    }

    fn publish(&mut self, events: &crossbeam_channel::Sender<AgentBusEvent>, agent: &str) {
        if self.mission_id.is_some() {
            for path in std::mem::take(&mut self.paths) {
                let _ = events.send(AgentBusEvent::FileWrite {
                    agent_id: agent.to_owned(),
                    mission_id: self.mission_id.clone(),
                    path,
                });
            }
        } else if !self.paths.is_empty() {
            let _ = events.send(AgentBusEvent::VerificationHints {
                turn: nit_core::verification::VerificationTurn {
                    agent: agent.into(),
                    paths: std::mem::take(&mut self.paths).into_iter().collect(),
                    truncated: self.truncated,
                },
            });
        }
    }
}

fn codex_launch_failed(
    events: &ProviderEvents,
    agent_id: String,
    mission_id: Option<String>,
    thread_id: Option<String>,
    app_server: bool,
    child: Option<(&mut std::process::Child, &std::path::Path)>,
    message: String,
) {
    if let Some((child, out_file)) = child {
        // The CLI already owns its input. Stop and reap it before another
        // turn can resume this session or write to the same workspace.
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_file(out_file);
    }
    let _ = events.send(AgentBusEvent::McpStatus {
        status: McpStatus {
            state: McpConnectionState::Error,
            endpoint: if app_server {
                "codex app-server (stdio)".into()
            } else {
                codex_exec_endpoint_label(&agent_id, thread_id.as_deref())
            },
            latency_ms: None,
            last_error: Some(message.clone()),
        },
    });
    let _ = events.send(AgentBusEvent::TurnFailed {
        agent_id,
        mission_id,
        thread_id,
        token_count: None,
        message,
    });
}

#[cfg(unix)]
#[test]
fn reader_launch_failure_reaps_cli_and_finishes_only_its_turn() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("reply");
    std::fs::write(&out, "partial").unwrap();
    let mut child = std::process::Command::new("sleep")
        .arg("10")
        .spawn()
        .unwrap();
    let (tx, rx) = crossbeam_channel::unbounded();
    codex_launch_failed(
        &TurnProof::default().events(tx),
        "agent".into(),
        Some("mission".into()),
        Some("session".into()),
        false,
        Some((&mut child, &out)),
        "Failed to start Codex output reader".into(),
    );
    assert!(child.try_wait().unwrap().is_some());
    assert!(!out.exists());
    assert!(
        matches!(rx.recv().unwrap(), AgentBusEvent::McpStatus { status }
        if status.state == McpConnectionState::Error)
    );
    assert!(matches!(rx.recv().unwrap(), AgentBusEvent::TurnFailed {
        agent_id, mission_id: Some(mission), thread_id: Some(session), ..
    } if agent_id == "agent" && mission == "mission" && session == "session"));
    assert!(rx.recv().is_err());
}

#[allow(clippy::too_many_arguments)]
fn run_exec_command(
    mut cmd: std::process::Command,
    event_tx: &ProviderEvents,
    seq: u64,
    model: String,
    mission_id: Option<String>,
    resume_thread_id: Option<String>,
    prompt: String,
    out_file: PathBuf,
    cancel: Arc<ExecStop>,
    started_at: Instant,
) {
    let spawned = (|| -> std::io::Result<_> {
        let (stdout, out_writer) = crate::runner_output::private_output_stream()?;
        let (stderr, err_writer) = crate::runner_output::private_output_stream()?;
        let child = cmd
            .stdin(crate::runner_output::prompt_input(&prompt)?)
            .stdout(out_writer)
            .stderr(err_writer)
            .spawn()?;
        Ok((child, stdout, stderr))
    })();
    let (mut child, stdout, stderr) = match spawned {
        Ok(streams) => streams,
        Err(err) => {
            codex_launch_failed(
                event_tx,
                model,
                mission_id,
                resume_thread_id,
                false,
                None,
                format!("Failed to spawn codex: {err}"),
            );
            return;
        }
    };

    // For the exec transport the running child is the connection. The
    // completion event below adds latency once the answer is available.
    let _ = event_tx.send(AgentBusEvent::McpStatus {
        status: McpStatus {
            state: McpConnectionState::Connected,
            endpoint: codex_exec_endpoint_label(&model, resume_thread_id.as_deref()),
            latency_ms: None,
            last_error: None,
        },
    });

    let (reply_tx, reply_rx) = mpsc::channel();
    let worker = thread::current();
    let exited = Arc::new(AtomicBool::new(false));
    let stdout_handle = {
        let stdout = ExecOutput {
            parked: None,
            file: stdout,
            exited: exited.clone(),
            position: 0,
            end: None,
        };
        let event_tx = event_tx.clone();
        let model = model.clone();
        let mission_id = mission_id.clone();
        let resume = resume_thread_id.clone();
        let cwd = cmd.get_current_dir().map(std::path::Path::to_owned);
        thread::Builder::new()
            .name(format!("nit-codex-stdout-{seq}"))
            .spawn(move || {
                let mut terminal = false;
                let mut reply = jsonl::ExecReply::default();
                let mut changes = ExecChanges {
                    mission_id: mission_id
                        .clone()
                        .filter(|id| !crate::multipane::agent_id::is_pane_chat_mission_id(id)),
                    ..Default::default()
                };
                let mut buf = Vec::new();
                let mut json_errors = Vec::new();
                let mut failed = false;
                let mut stages = ToolStages::default();
                let mut reader = BufReader::new(stdout);
                let mut line = String::new();
                loop {
                    line.clear();
                    match reader.read_line(&mut line) {
                        Ok(0) => break,
                        Ok(_) => {
                            if terminal {
                                if let Ok(value) = serde_json::from_str::<serde_json::Value>(&line)
                                {
                                    if matches!(
                                        value.get("type").and_then(|s| s.as_str()),
                                        Some(
                                            "error"
                                                | "turn.failed"
                                                | "turn.cancelled"
                                                | "turn.aborted"
                                        )
                                    ) {
                                        failed = true;
                                        push_json_error_capped(
                                            &mut json_errors,
                                            line.trim().to_owned(),
                                        );
                                    }
                                }
                                continue;
                            }
                            append_stdout_line_capped(&mut buf, line.as_bytes());
                            let raw = line.trim();
                            if raw.is_empty() {
                                continue;
                            }
                            let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) else {
                                let _ = event_tx.send(AgentBusEvent::TurnLog {
                                    agent_id: model.clone(),
                                    message: raw.to_string(),
                                });
                                continue;
                            };

                            if let Some(completed) = reply.observe(&value, resume.as_deref()) {
                                // The worker may release this lane before CLI exit.
                                changes.publish(event_tx.unobserved(), &model);
                                let _ = reply_tx.send(completed);
                                worker.unpark();
                                terminal = true;
                                continue;
                            }
                            let payload = value.get("payload").unwrap_or(&value);
                            if reply.failure.is_some() || payload["type"] == "error" {
                                // Some versions repeat the error in turn.failed or
                                // send an empty terminal event after the real error.
                                let fallback = reply.failure.filter(|_| {
                                    json_errors.is_empty() || payload["type"] != "turn.failed"
                                });
                                if let Some(msg) =
                                    codex_error_message(payload).or(fallback).filter(|msg| {
                                        json_errors.last().map(String::as_str) != Some(*msg)
                                    })
                                {
                                    push_json_error_capped(&mut json_errors, msg.to_string());
                                    let _ = event_tx.send(AgentBusEvent::TurnLog {
                                        agent_id: model.clone(),
                                        message: msg.to_string(),
                                    });
                                }
                            }
                            if reply.failure.is_some() {
                                // Keep earlier confirmed changes, but never attribute
                                // trailing cleanup, another turn or its output file.
                                failed = true;
                                break;
                            }
                            terminal = payload["type"] == "turn.completed";
                            if let Some((kind, item)) = reply.live_item(&value) {
                                if let Some(stage) = stages.observe(kind, item) {
                                    let _ = event_tx.send(AgentBusEvent::TurnStage {
                                        agent_id: model.clone(),
                                        mission_id: mission_id.clone(),
                                        stage: stage.into(),
                                    });
                                }
                                if kind == "item.completed" {
                                    publish_commentary(
                                        event_tx.unobserved(),
                                        &model,
                                        mission_id.as_deref(),
                                        item,
                                        "agent_message",
                                    );
                                }
                            }
                            if let Some(cwd) = cwd.as_deref() {
                                changes.observe(cwd, &value);
                            }
                            if let Some(token_count) = token_count_from_value(&value) {
                                let _ = event_tx.send(AgentBusEvent::TokenCount {
                                    agent_id: model.clone(),
                                    mission_id: mission_id.clone(),
                                    token_count,
                                });
                            }
                        }
                        Err(_) => break,
                    }
                }
                // Legacy and failed turns publish after joining the reader.
                changes.publish(event_tx.unobserved(), &model);
                StdoutCapture {
                    stdout: buf,
                    json_errors,
                    failed,
                }
            })
    };
    let stdout_handle = match stdout_handle {
        Ok(handle) => handle,
        Err(err) => {
            codex_launch_failed(
                event_tx,
                model,
                mission_id,
                resume_thread_id,
                false,
                Some((&mut child, &out_file)),
                format!("Failed to start Codex output reader: {err}"),
            );
            return;
        }
    };

    let publish = |thread_id: Option<String>, message, token_count| {
        cancel.remember_default_thread(thread_id.as_deref(), cmd.get_current_dir());
        let _ = event_tx.send(AgentBusEvent::McpStatus {
            status: McpStatus {
                state: McpConnectionState::Connected,
                endpoint: codex_exec_endpoint_label(&model, resume_thread_id.as_deref()),
                latency_ms: Some(started_at.elapsed().as_millis().min(u64::MAX as u128) as u64),
                last_error: None,
            },
        });
        let _ = event_tx.send(AgentBusEvent::TurnCompleted {
            agent_id: model.clone(),
            mission_id: mission_id.clone(),
            thread_id,
            token_count,
            message,
        });
    };
    // The provider turn may finish while exec is still flushing its session.
    // Release its execution slot after publication, retaining the child in the cleanup budget.
    let publish_protocol = |(id, message, usage)| {
        publish(Some(id), message, usage);
        cancel.draining.store(true, Ordering::Release);
        if let Some(runner) = &cancel.runner {
            runner.unpark();
        }
    };
    let mut published = false;
    let mut cleanup_started = None;
    let mut killed = false;
    let mut wait_ms = 1;
    let mut last_heartbeat_at = Instant::now();
    let status = loop {
        if !killed && !published && !cancel.cancelled.load(Ordering::Acquire) {
            if let Ok(reply) = reply_rx.try_recv() {
                publish_protocol(reply);
                published = true;
                cleanup_started = Some(Instant::now());
            }
        }
        if !killed && !published && last_heartbeat_at.elapsed() >= Duration::from_secs(2) {
            let _ = event_tx.send(AgentBusEvent::TurnHeartbeat {
                agent_id: model.clone(),
                mission_id: mission_id.clone(),
            });
            last_heartbeat_at = Instant::now();
        }
        if !killed
            && cancel.cancelled.load(Ordering::Acquire)
            && (!published || cancel.shutdown.load(Ordering::Acquire))
        {
            let _ = child.kill();
            killed = true;
        }
        // Preserve normal session flushing but eventually reclaim the bounded
        // cleanup slot if the CLI itself hangs after delivering its result.
        if !killed
            && cleanup_started.is_some_and(|start| start.elapsed() >= Duration::from_secs(30))
        {
            let _ = child.kill();
            killed = true;
            let _=event_tx.send(AgentBusEvent::DiagnosticAppend{event:nit_core::AgentDiagnosticEvent{
                severity:nit_core::AgentAlertSeverity::Warn,source:"codex".into(),at:format!("+{}s",started_at.elapsed().as_secs()),
                message:format!("[{model} exec #{seq}] CLI cleanup exceeded 30s after reply; stopped the process")
            }});
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                // A terminal JSON reply wakes us immediately. Poll child exit
                // for older CLIs which only write the last-message file.
                thread::park_timeout(Duration::from_millis(wait_ms));
                wait_ms = (wait_ms * 2).min(50);
            }
            Err(err) => {
                let message = format!("Codex wait failed: {err}");
                if published {
                    let _ = event_tx.send(AgentBusEvent::DiagnosticAppend {
                        event: nit_core::AgentDiagnosticEvent {
                            source: "codex".into(),
                            at: format!("+{}s", started_at.elapsed().as_secs()),
                            severity: nit_core::AgentAlertSeverity::Warn,
                            message: format!("[{model} exec #{seq}] {message}"),
                        },
                    });
                } else {
                    let _ = event_tx.send(AgentBusEvent::TurnFailed {
                        agent_id: model,
                        mission_id,
                        thread_id: resume_thread_id,
                        token_count: None,
                        message,
                    });
                }
                let _ = child.kill();
                let _ = child.wait();
                exited.store(true, Ordering::Release);
                stdout_handle.thread().unpark();
                let _ = stdout_handle.join();
                let _ = std::fs::remove_file(&out_file);
                return;
            }
        }
    };

    // Stop tailing at the parent exit even when a descendant still has both streams.
    exited.store(true, Ordering::Release);
    stdout_handle.thread().unpark();
    if !published && !killed && !cancel.cancelled.load(Ordering::Acquire) {
        if let Ok(reply) = reply_rx.recv() {
            publish_protocol(reply);
            published = true;
        }
    }
    let (stdout, json_errors, failed) = match stdout_handle.join().ok() {
        Some(capture) => (capture.stdout, capture.json_errors, capture.failed),
        None => (Vec::new(), Vec::new(), false),
    };
    let mut stderr_bytes = Vec::new();
    let n = stderr.metadata().map_or(0, |m| m.len());
    let _ = stderr.take(n).read_to_end(&mut stderr_bytes);

    if killed {
        let _ = std::fs::remove_file(&out_file);
        if published {
            return;
        }
        // Emit a TurnFailed so AppState releases this active turn and the
        // breather/UI stop showing the agent as Running. The bus handler
        // detects the OPERATOR_CANCEL_TURN_MESSAGE sentinel and routes this
        // down a "soft" path (Idle status, Info diag) rather than the "Error"
        // path that genuine subprocess failures take.
        let _ = event_tx.send(AgentBusEvent::TurnFailed {
            agent_id: model,
            mission_id,
            thread_id: resume_thread_id.clone(),
            token_count: None,
            message: nit_core::OPERATOR_CANCEL_TURN_MESSAGE.into(),
        });
        return;
    }

    // Stderr can contain plain-text warnings even when `--json` is used.
    let stderr_text = String::from_utf8_lossy(&stderr_bytes);
    if published {
        if !status.success() || failed || !stderr_text.trim().is_empty() {
            let severity = if !status.success() || failed {
                nit_core::AgentAlertSeverity::Warn
            } else {
                nit_core::AgentAlertSeverity::Info
            };
            let _ = event_tx.send(AgentBusEvent::DiagnosticAppend {
                event: nit_core::AgentDiagnosticEvent {
                    at: format!("+{}s", started_at.elapsed().as_secs()),
                    source: "codex".into(),
                    severity,
                    message: format!(
                        "[{model} exec #{seq}] cleanup {status}: {} {}",
                        json_errors.join(" | "),
                        stderr_text.trim()
                    ),
                },
            });
        }
        let _ = std::fs::remove_file(&out_file);
        return;
    }
    for line in stderr_text.lines() {
        let line = line.trim();
        if !line.is_empty() {
            let _ = event_tx.send(AgentBusEvent::TurnLog {
                agent_id: model.clone(),
                message: line.to_string(),
            });
        }
    }

    if !status.success() || failed {
        let message = if !json_errors.is_empty() {
            json_errors.join(" | ")
        } else if !stderr_text.trim().is_empty() {
            stderr_text.trim().to_string()
        } else if failed {
            "Codex reported an unsuccessful turn".into()
        } else {
            format!("Codex exited with {status}")
        };
        let latency_ms = started_at.elapsed().as_millis().min(u64::MAX as u128) as u64;
        let _ = event_tx.send(AgentBusEvent::McpStatus {
            status: McpStatus {
                state: McpConnectionState::Error,
                endpoint: codex_exec_endpoint_label(&model, resume_thread_id.as_deref()),
                latency_ms: Some(latency_ms),
                last_error: Some(message.clone()),
            },
        });
        let thread_id = resume_thread_id.or_else(|| extract_thread_id_from_jsonl(&stdout));
        let token_count = extract_token_count_from_jsonl(&stdout);
        let _ = event_tx.send(AgentBusEvent::TurnFailed {
            agent_id: model,
            mission_id,
            thread_id,
            token_count,
            message,
        });
        let _ = std::fs::remove_file(&out_file);
        return;
    }

    let message = std::fs::read_to_string(&out_file).unwrap_or_default();
    let _ = std::fs::remove_file(&out_file);
    let message = message.trim_end().to_string();
    if message.is_empty() {
        let thread_id = extract_thread_id_from_jsonl(&stdout);
        let token_count = extract_token_count_from_jsonl(&stdout);
        let _ = event_tx.send(AgentBusEvent::TurnFailed {
            agent_id: model,
            mission_id,
            thread_id,
            token_count,
            message: "Codex finished but produced an empty last message.".into(),
        });
        return;
    }

    let thread_id = extract_thread_id_from_jsonl(&stdout);
    let token_count = extract_token_count_from_jsonl(&stdout);
    publish(thread_id, message, token_count);
}

#[cfg(test)]
#[path = "../tests/codex_runner.rs"]
mod tests;
