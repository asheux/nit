//! Completed turns return an exclusive connection to the runner. Keeping
//! ownership here (never in the UI or a global pool) makes shutdown and
//! per-runner launcher/MCP configuration boundaries explicit.
use super::{ExecStop, LiveRoutes, Rpc, Task, CLOSE_GRACE};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

const IDLE: Duration = Duration::from_secs(30);

// A worktree can be replaced at the same path while the child still has
// its original process working directory.
#[cfg(unix)]
pub(super) type Workspace = (u64, u64);
#[cfg(unix)]
pub(super) fn workspace(path: &Path) -> Option<Workspace> {
    use std::os::unix::fs::MetadataExt;
    let metadata = path.metadata().ok()?;
    Some((metadata.dev(), metadata.ino()))
}

#[cfg(not(unix))]
pub(super) type Workspace = PathBuf;
#[cfg(not(unix))]
pub(super) fn workspace(path: &Path) -> Option<Workspace> {
    path.canonicalize().ok()
}

pub(in crate::codex_runner) struct Parked {
    rpc: Rpc,
    agent: String,
    cwd: PathBuf,
    sandbox: Option<String>,
    policy: Option<String>,
    interactive: bool,
    thread: String,
    since: Instant,
}

impl Parked {
    pub(super) fn new(rpc: Rpc, task: &Task<'_>, thread: String) -> Self {
        rpc.parked.store(true, Ordering::Release);
        Self {
            rpc,
            agent: task.agent.to_owned(),
            cwd: task.cwd.to_owned(),
            sandbox: task.config.sandbox.clone(),
            policy: task.config.approval_policy.clone(),
            interactive: task.config.approvals.is_some(),
            thread,
            since: Instant::now(),
        }
    }

    fn matches(&self, task: &Task<'_>) -> bool {
        self.agent == task.agent
            && self.cwd == task.cwd
            && self.sandbox == task.config.sandbox
            && self.policy == task.config.approval_policy
            && self.interactive == task.config.approvals.is_some()
            && self.since.elapsed() < IDLE
            && self.rpc.workspace.is_some()
            && self.rpc.workspace == workspace(task.cwd)
    }
}

pub(in crate::codex_runner) struct Connection {
    pub(super) routes: LiveRoutes,
    parked: Option<Parked>,
}

impl Connection {
    pub(super) fn checkout(&mut self, task: &Task<'_>, stop: &ExecStop) -> Option<Rpc> {
        let mut server = self.parked.take()?;
        if !server.matches(task) || !server.rpc.alive() {
            return None;
        }
        // Leave the old thread before starting independent work. Only an
        // explicit resume may carry a conversation into the next turn.
        let rpc = &mut server.rpc;
        rpc.unpark();
        rpc.early.clear();
        rpc.last_heartbeat = Instant::now();
        if task.resume != Some(server.thread.as_str()) {
            let ack = rpc
                .request(
                    "thread/unsubscribe",
                    serde_json::json!({"threadId":server.thread}),
                    stop,
                    task,
                )
                .ok()?;
            if !ack.is_object() || ack.get("status").is_some_and(|s| s != "unsubscribed") {
                return None;
            }
        }
        Some(server.rpc)
    }
}

#[derive(Default)]
pub(in crate::codex_runner) struct Idle {
    lanes: VecDeque<Parked>,
    checked: Option<Instant>,
}

impl Idle {
    pub(in crate::codex_runner) fn put(&mut self, server: Parked) {
        self.lanes.push_back(server);
    }

    pub(in crate::codex_runner) fn is_empty(&self) -> bool {
        self.lanes.is_empty()
    }

    pub(in crate::codex_runner) fn take(
        &mut self,
        routes: LiveRoutes,
        agent: &str,
        resume: Option<&str>,
    ) -> Connection {
        // A changed lane or configuration must release the previous server
        // before the new one starts. Do that work on the turn worker.
        // Evict the oldest unused server on a miss. Sequential work across
        // thousands of agents must not keep a process for every agent.
        // Only a resume needs to wait for a closing process to finish
        // flushing the same thread. Other turns can dispatch immediately.
        let index = resume
            .and_then(|thread| self.lanes.iter().position(|s| thread == s.thread))
            .or_else(|| {
                self.lanes
                    .iter()
                    .position(|s| s.agent == agent && s.rpc.closing.is_none())
            })
            .or_else(|| self.lanes.iter().position(|s| s.rpc.closing.is_none()));
        Connection {
            routes,
            parked: index.and_then(|i| self.lanes.remove(i)),
        }
    }

    pub(in crate::codex_runner) fn reap(&mut self) {
        if self.lanes.is_empty()
            || self
                .checked
                .is_some_and(|at| at.elapsed() < Duration::from_secs(1))
        {
            return;
        }
        self.checked = Some(Instant::now());
        self.lanes.retain_mut(|server| {
            let rpc = &mut server.rpc;
            if !matches!(rpc.child.try_wait(), Ok(None)) {
                return false;
            }
            // Send EOF now, then let Drop reap on a later pass without
            // sleeping on the runner's command and cancellation path.
            if rpc.closing.is_none()
                && (server.since.elapsed() >= IDLE || rpc.retire.load(Ordering::Acquire))
            {
                rpc.close();
            }
            rpc.closing.is_none_or(|at| at.elapsed() < CLOSE_GRACE)
        });
    }
}

impl Drop for Idle {
    fn drop(&mut self) {
        // Send EOF to every idle process together so shutdown pays at most
        // one grace period even when multiple lanes were active.
        for server in &mut self.lanes {
            server.rpc.close();
        }
    }
}

#[cfg(all(test, unix))]
#[path = "../../tests/codex_runner/reuse.rs"]
mod tests;
