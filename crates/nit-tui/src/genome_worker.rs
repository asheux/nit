//! Runs source analysis off the UI thread.

use nit_core::genome_report::{compute_source_report, GenomeReport};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};

pub struct GenomeEvalResult {
    pub(crate) submission_epoch: u64,
    pub path: PathBuf,
    /// `None` when the file read failed (e.g. deleted before the worker ran).
    /// The main loop must still decrement pending counters in that case.
    pub report: Option<GenomeReport>,
    pub save_eval: bool,
    pub editor_open: bool,
    /// Launch / file-watcher triggered background scan: populates
    /// `genome_reports` for every source file in the workspace without being
    /// tied to an agent or turn. Set by `evaluate_from_disk_workspace_scan`.
    pub workspace_scan: bool,
    /// Routes authoritative results back to the correct in-flight batch so
    /// parallel swarm turns finalize independently. `None` for save/
    /// editor-opened evals.
    pub agent_id: Option<String>,
    /// The originating turn's mission, even if the lane has since moved on.
    pub mission_id: Option<String>,
}

enum DiskEval {
    Save,
    Workspace,
    Turn(String, Option<String>),
}

pub struct GenomeWorker {
    tx: Sender<GenomeEvalResult>,
    pub rx: Receiver<GenomeEvalResult>,
    pub(crate) cancellations: crate::app::RetryCancellations,
}

// Use a smaller stack for tree-sitter. The 8 MB default wastes address
// space when many evals are in flight at once.
const EVAL_STACK_SIZE: usize = 2 * 1024 * 1024;
const THREAD_NAME: &str = "genome-eval";

impl Default for GenomeWorker {
    fn default() -> Self {
        Self::new()
    }
}

impl GenomeWorker {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            tx,
            rx,
            cancellations: Default::default(),
        }
    }

    #[cfg(test)]
    pub(crate) fn deliver(&self, result: GenomeEvalResult) {
        self.tx.send(result).unwrap();
    }

    pub fn evaluate_editor(&self, path: PathBuf, text: String) -> bool {
        let tx = self.tx.clone();
        eval_thread()
            .spawn(move || {
                let report = compute_source_report(&text, &path);
                let _ = tx.send(GenomeEvalResult {
                    submission_epoch: 0,
                    path,
                    report: Some(report),
                    save_eval: false,
                    editor_open: true,
                    workspace_scan: false,
                    agent_id: None,
                    mission_id: None,
                });
            })
            .is_ok()
    }

    pub fn evaluate_saved_file(&self, path: PathBuf) -> bool {
        self.evaluate_from_disk_inner(path, DiskEval::Save)
    }

    /// Authoritative turn-completion eval: the worker reads the file itself so
    /// the caller does not have to buffer the contents. Returns `false` when
    /// the thread could not be spawned; the caller must then decrement
    /// pending counters manually.
    pub fn evaluate_from_disk(&self, path: PathBuf, agent_id: String) -> bool {
        self.evaluate_turn_from_disk(path, agent_id, None)
    }

    pub(crate) fn evaluate_turn_from_disk(
        &self,
        path: PathBuf,
        agent_id: String,
        mission_id: Option<String>,
    ) -> bool {
        self.evaluate_from_disk_inner(path, DiskEval::Turn(agent_id, mission_id))
    }

    /// Background workspace-scan eval: inserts into `state.genome_reports`
    /// without any batch/agent bookkeeping. Used by the launch scan
    /// and the file-watcher invalidation path so every source file has a
    /// report ready the moment an agent needs the landscape.
    pub fn evaluate_from_disk_workspace_scan(&self, path: PathBuf) -> bool {
        self.evaluate_from_disk_inner(path, DiskEval::Workspace)
    }

    fn evaluate_from_disk_inner(&self, path: PathBuf, kind: DiskEval) -> bool {
        let tx = self.tx.clone();
        let submission_epoch = self.cancellations.epoch();
        eval_thread()
            .spawn(move || {
                let report = nit_core::io::load_to_string(&path)
                    .ok()
                    .map(|text| compute_source_report(&text, &path));
                let _ = tx.send(GenomeEvalResult {
                    submission_epoch,
                    path,
                    report,
                    editor_open: false,
                    save_eval: matches!(kind, DiskEval::Save),
                    workspace_scan: matches!(kind, DiskEval::Workspace),
                    mission_id: match &kind {
                        DiskEval::Turn(_, mid) => mid.clone(),
                        _ => None,
                    },
                    agent_id: match kind {
                        DiskEval::Turn(id, _) => Some(id),
                        _ => None,
                    },
                });
            })
            .is_ok()
    }
}

fn eval_thread() -> std::thread::Builder {
    std::thread::Builder::new()
        .name(THREAD_NAME.into())
        .stack_size(EVAL_STACK_SIZE)
}
