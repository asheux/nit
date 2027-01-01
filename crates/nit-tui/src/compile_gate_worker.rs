//! Background `cargo check` runner that fires after writer turns finish.
//!
//! One `CompileCheckResult` is returned per check. The main loop routes
//! diagnostics to the writer using per-turn attribution and file claims.
//! Repair attempts are capped by `COMPILE_GATE_RETRY_LIMIT`.
//!
//! A check passes only on a successful exit. Failures without source
//! locations are surfaced to the operator instead of guessing a writer.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug)]
pub struct CompileError {
    /// Workspace-relative path of the file the compiler annotated, e.g.
    /// `crates/nit-tui/src/app/fuzzy_runtime.rs`. Falls back to the
    /// absolute path when stripping the workspace root fails.
    pub rel_path: String,
    pub line: u32,
    pub col: u32,
    /// First line of the diagnostic (the `error[Exxxx]: ...` portion).
    /// Multi-line context is dropped — enough for the retry prompt to
    /// point the agent at the right code.
    pub message: String,
}

#[derive(Debug)]
pub struct CompileCheckResult {
    pub(crate) retry_epoch: u64,
    /// Packages checked together by Cargo.
    pub crates: Vec<String>,
    pub outcome: CompileOutcome,
    /// Agent whose `TurnCompleted` triggered this check. Used as the
    /// fallback retry target when no file-owner can be resolved.
    pub triggering_agent_id: String,
    pub mission_id: Option<String>,
}

#[derive(Debug)]
pub enum CompileOutcome {
    Passed,
    Diagnostics(Vec<CompileError>),
    /// Cargo could not start, or failed without a usable source span.
    CheckFailed(String),
}

#[derive(Debug, PartialEq, Eq)]
struct Check {
    agent: String,
    mission: Option<String>,
    retry_epoch: u64,
    crates: Vec<String>,
}

// The entry reserves the workspace. Only waiting requests can coalesce:
// a running process may already have read the previous version of a file.
#[derive(Default)]
struct Pending(HashMap<PathBuf, VecDeque<Check>>);

impl Pending {
    fn submit(&mut self, workspace: &Path, check: Check) -> Option<Check> {
        if let Some(queue) = self.0.get_mut(workspace) {
            if !queue.contains(&check) {
                queue.push_back(check);
            }
            return None;
        }
        self.0.insert(workspace.to_owned(), VecDeque::new());
        Some(check)
    }

    fn finish(
        &mut self,
        workspace: &Path,
        current: Check,
        outcome: CompileOutcome,
        results: &Sender<CompileCheckResult>,
    ) -> Option<Check> {
        let queue = self.0.get_mut(workspace)?;
        // Publish and pick the next check under the same lock as submit.
        // A newer edit supersedes even a failure: it may already fix it.
        if !queue.contains(&current) {
            let _ = results.send(CompileCheckResult {
                crates: current.crates,
                triggering_agent_id: current.agent,
                mission_id: current.mission,
                retry_epoch: current.retry_epoch,
                outcome,
            });
        }
        let next = queue.pop_front();
        if next.is_none() {
            self.0.remove(workspace);
        }
        next
    }
}

pub struct CompileGateWorker {
    pending: Arc<Mutex<Pending>>,
    tx: Sender<CompileCheckResult>,
    pub rx: Receiver<CompileCheckResult>,
    pub(crate) cancellations: crate::app::RetryCancellations,
}

impl Default for CompileGateWorker {
    fn default() -> Self {
        Self::new()
    }
}

impl CompileGateWorker {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            pending: Default::default(),
            tx,
            rx,
            cancellations: Default::default(),
        }
    }

    pub(crate) fn cancel(&self, agent: &str) {
        self.cancellations.cancel(agent);
        // An active check can still return diagnostics, but its old epoch
        // prevents retries. Do not launch any pending checks for that turn.
        for queue in self.pending.lock().unwrap().0.values_mut() {
            queue.retain(|check| check.agent != agent);
        }
    }

    /// Run one Cargo process per busy workspace. No polling or debounce
    /// timer: the worker drains the queue as soon as each process exits.
    pub fn check(
        &self,
        workspace_root: PathBuf,
        mut crates: Vec<String>,
        triggering_agent_id: String,
        mission_id: Option<String>,
    ) -> bool {
        crates.sort_unstable();
        crates.dedup();
        let check = Check {
            crates,
            agent: triggering_agent_id,
            mission: mission_id,
            retry_epoch: self.cancellations.epoch(),
        };
        let Some(mut current) = self.pending.lock().unwrap().submit(&workspace_root, check) else {
            return true;
        };
        let tx = self.tx.clone();
        let pending = Arc::downgrade(&self.pending);
        let root = workspace_root.clone();
        let spawned = std::thread::Builder::new()
            .name("compile-gate".into())
            .spawn(move || loop {
                let outcome = run_cargo_check(&root, &current.crates);
                let Some(pending) = pending.upgrade() else {
                    break;
                };
                let Some(next) = pending.lock().unwrap().finish(&root, current, outcome, &tx)
                else {
                    break;
                };
                current = next;
            });
        if spawned.is_err() {
            self.pending.lock().unwrap().0.remove(&workspace_root);
            return false;
        }
        true
    }
}

fn run_cargo_check(workspace_root: &Path, crates: &[String]) -> CompileOutcome {
    let mut cmd = Command::new("cargo");
    cmd.current_dir(workspace_root);
    cmd.arg("check");
    cmd.arg("--quiet");
    cmd.arg("--message-format=short");
    for c in crates {
        cmd.arg("-p");
        cmd.arg(c);
    }
    // Inherit cwd-resolved cargo + offline-friendly flags from the
    // user's env. Don't set CARGO_TARGET_DIR here — we want to reuse
    // the workspace's warm cache so the check completes in seconds,
    // not minutes.
    match cmd.output() {
        Ok(output) if output.status.success() => CompileOutcome::Passed,
        Ok(output) => failed_check(
            workspace_root,
            output.status,
            &String::from_utf8_lossy(&output.stderr),
        ),
        Err(e) => CompileOutcome::CheckFailed(format!("could not start cargo check: {e}")),
    }
}

fn failed_check(
    workspace: &Path,
    status: std::process::ExitStatus,
    stderr: &str,
) -> CompileOutcome {
    let errors = parse_cargo_short_errors(stderr, workspace);
    if !errors.is_empty() {
        return CompileOutcome::Diagnostics(errors);
    }
    let detail: String = stderr
        .lines()
        .find(|line| line.starts_with("error"))
        .or_else(|| stderr.lines().find(|line| !line.trim().is_empty()))
        .unwrap_or("no diagnostic")
        .chars()
        .take(240)
        .filter(|c| !c.is_control())
        .collect();
    CompileOutcome::CheckFailed(format!("cargo check failed ({status}): {detail}"))
}

/// Parse `cargo check --message-format=short` output.
///
/// Format observed in practice (rustc emits these annotations to
/// stderr; cargo passes them through verbatim under `--message-format=short`):
///
///   `crates/nit-tui/src/app/fuzzy_runtime.rs:238:22: error[E0061]: this method takes 5 arguments but 6 arguments were supplied`
///
/// Workspace-level errors without a file annotation
/// (`error: could not compile ...`) are dropped — they're aggregations
/// of the per-file errors below them and adding them to the retry
/// prompt is noise. The first 16 file-annotated errors survive; rustc
/// rarely emits more before stopping, and capping prevents a single
/// runaway turn from spamming every agent with the full diagnostic
/// stream.
fn parse_cargo_short_errors(stderr: &str, workspace_root: &std::path::Path) -> Vec<CompileError> {
    const MAX_ERRORS: usize = 16;
    let mut out = Vec::new();
    for line in stderr.lines() {
        if out.len() >= MAX_ERRORS {
            break;
        }
        // Look for `<path>:<line>:<col>: error: <msg>` or
        // `<path>:<line>:<col>: error[Exxxx]: <msg>`. Skip warnings
        // and notes — only errors block the retry.
        // Split at the severity, then parse the numeric fields from the
        // right so drive letters and colons in paths remain intact.
        let Some((annotated, rest)) = line.split_once(": error") else {
            continue;
        };
        if !rest.starts_with([':', '[']) {
            continue;
        }
        let Some((path_str, line_col)) = annotated.rsplit_once(':') else {
            continue;
        };
        let Some((path_str, line_str)) = path_str.rsplit_once(':') else {
            continue;
        };
        let Ok(line_num) = line_str.parse::<u32>() else {
            continue;
        };
        let Ok(col_num) = line_col.parse::<u32>() else {
            continue;
        };
        let rel = strip_workspace_prefix(path_str, workspace_root);
        out.push(CompileError {
            rel_path: rel,
            line: line_num,
            col: col_num,
            message: format!("error{rest}"),
        });
    }
    out
}

fn strip_workspace_prefix(path: &str, workspace_root: &std::path::Path) -> String {
    let p = std::path::Path::new(path);
    if let Ok(rel) = p.strip_prefix(workspace_root) {
        return rel.to_string_lossy().into_owned();
    }
    path.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn check(agent: &str, mission: &str) -> Check {
        Check {
            crates: vec!["a".into(), "b".into()],
            agent: agent.into(),
            mission: Some(mission.into()),
            retry_epoch: 0,
        }
    }

    #[test]
    fn only_waiting_checks_with_identical_attribution_and_packages_coalesce() {
        let gate = CompileGateWorker::new();
        let workspace = Path::new("one");
        // Hold one check active without invoking Cargo. Edits arriving now
        // need another check, even when the active invocation looks identical.
        let submit = |root| {
            gate.pending
                .lock()
                .unwrap()
                .submit(root, check("writer", "m"))
        };
        assert!(submit(workspace).is_some());
        assert!(submit(Path::new("two")).is_some());
        for packages in [vec!["b", "a", "a"], vec!["a", "b"], vec!["b"]] {
            assert!(gate.check(
                workspace.into(),
                packages.into_iter().map(String::from).collect(),
                "writer".into(),
                Some("m".into()),
            ));
        }
        let mut pending = gate.pending.lock().unwrap();
        assert!(pending.submit(workspace, check("peer", "m")).is_none());
        assert!(pending
            .submit(workspace, check("writer", "other"))
            .is_none());
        let newer = pending
            .finish(
                workspace,
                check("writer", "m"),
                CompileOutcome::CheckFailed("stale".into()),
                &gate.tx,
            )
            .unwrap();
        assert_eq!(newer, check("writer", "m"));
        assert!(gate.rx.try_recv().is_err());
        let mut finish =
            |current| pending.finish(workspace, current, CompileOutcome::Passed, &gate.tx);
        let single = finish(newer).unwrap();
        assert_eq!(single.crates, ["b"]);
        let peer = finish(single).unwrap();
        assert_eq!(peer, check("peer", "m"));
        let other = finish(peer).unwrap();
        assert_eq!(other, check("writer", "other"));
        assert!(finish(other).is_none());
        assert_eq!(gate.rx.try_iter().count(), 4);
        assert!(pending.submit(workspace, check("writer", "m")).is_some());
    }

    #[test]
    fn cancelling_a_writer_preserves_other_checks_and_separates_retry_epochs() {
        let gate = CompileGateWorker::new();
        let root = Path::new("one");
        {
            let mut pending = gate.pending.lock().unwrap();
            assert!(pending.submit(root, check("writer", "m")).is_some());
            assert!(pending.submit(root, check("writer", "m")).is_none());
            assert!(pending.submit(root, check("peer", "m")).is_none());
        }
        gate.cancel("writer");
        assert!(gate.cancellations.cancelled_since("writer", 0));
        assert!(!gate.cancellations.cancelled_since("peer", 0));
        let mut pending = gate.pending.lock().unwrap();
        let mut followup = check("peer", "m");
        followup.retry_epoch = gate.cancellations.epoch();
        assert!(pending.submit(root, followup).is_none());
        let mut finish = |current| pending.finish(root, current, CompileOutcome::Passed, &gate.tx);
        let peer = finish(check("writer", "m")).unwrap();
        assert_eq!(peer, check("peer", "m"));
        let after = finish(peer).unwrap();
        assert_eq!(after.retry_epoch, gate.cancellations.epoch());
        assert!(finish(after).is_none());
        assert_eq!(gate.rx.try_iter().count(), 3);
    }

    #[test]
    fn malformed_manifest_is_a_failed_check_without_source_spans() {
        let workspace = tempfile::tempdir().unwrap();
        std::fs::write(workspace.path().join("Cargo.toml"), "[package").unwrap();
        let outcome = run_cargo_check(workspace.path(), &["fixture".into()]);
        let CompileOutcome::CheckFailed(detail) = outcome else {
            panic!("expected a workspace-level failure, got {outcome:?}");
        };
        assert!(detail.starts_with("cargo check failed ("), "{detail}");
        assert!(detail.contains("error"), "{detail}");
    }

    #[test]
    fn drive_letter_and_message_colons_survive_parsing() {
        let errors = parse_cargo_short_errors(
            r"C:\repo\lib.rs:12:34: error[E0308]: expected: usize",
            Path::new("/other"),
        );
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].rel_path, r"C:\repo\lib.rs");
        assert_eq!((errors[0].line, errors[0].col), (12, 34));
        assert_eq!(errors[0].message, "error[E0308]: expected: usize");
    }

    #[test]
    fn parses_file_line_col_from_short_format() {
        let workspace = PathBuf::from("/Users/op/nit");
        let stderr = "\
/Users/op/nit/crates/nit-tui/src/app/fuzzy_runtime.rs:238:22: error[E0061]: this method takes 5 arguments but 6 arguments were supplied
error: could not compile `nit-tui` (lib) due to 1 previous error
";
        let errors = parse_cargo_short_errors(stderr, &workspace);
        assert_eq!(errors.len(), 1, "workspace-level error must be dropped");
        let e = &errors[0];
        assert_eq!(e.rel_path, "crates/nit-tui/src/app/fuzzy_runtime.rs");
        assert_eq!(e.line, 238);
        assert_eq!(e.col, 22);
        assert!(
            e.message.contains("E0061"),
            "first-line message preserved: {}",
            e.message
        );
    }

    #[test]
    fn drops_warnings_and_notes() {
        let workspace = PathBuf::from("/tmp/w");
        let stderr = "\
/tmp/w/a.rs:1:1: warning: unused import
/tmp/w/b.rs:2:3: note: in module
/tmp/w/c.rs:5:7: error: undeclared identifier
";
        let errors = parse_cargo_short_errors(stderr, &workspace);
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].rel_path, "c.rs");
    }

    #[test]
    fn caps_at_max_errors_per_check() {
        let workspace = PathBuf::from("/tmp/w");
        let mut lines = String::new();
        for i in 1..=32 {
            lines.push_str(&format!("/tmp/w/f{i}.rs:1:1: error: bad\n"));
        }
        let errors = parse_cargo_short_errors(&lines, &workspace);
        assert_eq!(errors.len(), 16, "MAX_ERRORS = 16 cap");
    }

    #[test]
    fn keeps_absolute_path_when_not_under_workspace() {
        let workspace = PathBuf::from("/tmp/w");
        let stderr = "/elsewhere/x.rs:1:1: error: bad\n";
        let errors = parse_cargo_short_errors(stderr, &workspace);
        assert_eq!(errors[0].rel_path, "/elsewhere/x.rs");
    }
}
