//! Session-local evidence. Only a freshly revalidated watch result can be
//! current. A selected historical record never authorizes a mission.

use std::{collections::VecDeque, path::PathBuf, sync::Arc, time::Instant};

pub const HISTORY_LIMIT: usize = 32;
pub const MAX_VERIFICATION_TURNS: usize = 32;
pub const MAX_TURN_PATHS: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationVerdict {
    Verified,
    Counterexample,
    Inconclusive,
}

#[derive(Clone, Debug)]
pub struct PropertyEvidence {
    pub property: String,
    pub description: String,
    pub location: String,
    pub status: String,
    pub witness: Vec<String>,
    pub harness_assertion: bool,
}

#[derive(Clone, Debug)]
pub struct VerificationRecord {
    pub id: u64,
    pub mission: Option<String>,
    pub verdict: VerificationVerdict,
    pub checker: String,
    pub harness: String,
    pub unwind: u32,
    pub timeout_secs: u64,
    pub completed_unix_ms: u64,
    pub elapsed_ms: u64,
    pub inputs: Vec<(String, String)>,
    pub reason: String,
    pub properties: Vec<PropertyEvidence>,
    pub total_properties: usize,
    pub digest: Option<String>,
    pub certificate: Option<Arc<[u8]>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ScanScope {
    #[default]
    Watching,
    /// The runner reported these paths. It cannot attest who wrote the bytes.
    Agent(String),
    Workspace,
}

#[derive(Clone, Debug)]
pub struct VerificationTurn {
    pub agent: String,
    pub paths: Vec<std::path::PathBuf>,
    pub truncated: bool,
}

#[derive(Clone, Debug)]
pub enum ExportNotice {
    Saved {
        path: std::path::PathBuf,
        reveal: bool,
    },
    Failed(String),
}

#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct LanguageCoverage {
    pub parsed: usize,
    pub conditions: usize,
    pub unmodeled_conditions: usize,
    pub constant: usize,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct ModelEvidence {
    pub path: String,
    pub digest: String,
    pub verdict: VerificationVerdict,
    pub detail: String,
    /// Further independent checks on this model. Each preview is bounded.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub additional_details: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub failed_properties: Vec<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub progress_bound: Option<usize>,
}

/// One previous agent batch for display only. Its files are no longer watched.
#[derive(Clone, Debug)]
pub struct EarlierAgentModels {
    pub agent: String,
    pub models: Vec<ModelEvidence>,
}

/// File counts describe this batch. Guard counts describe only the
/// independent conditions that received a model.
#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct WorkspaceCoverage {
    #[serde(skip)]
    pub scope: ScanScope,
    pub paths: Vec<String>,
    pub languages: std::collections::BTreeMap<&'static str, LanguageCoverage>,
    pub text_only: usize,
    pub text_warnings: usize,
    pub models: Vec<ModelEvidence>,
    /// Pinned views keep this context, but a scan export covers only this batch.
    #[serde(skip)]
    pub earlier_models: Option<Arc<EarlierAgentModels>>,
    #[serde(skip)]
    pub running_since: Option<Instant>,
    pub visited: usize,
    pub issues: Vec<String>,
    pub parsed: usize,
    pub skipped: usize,
    pub errors: usize,
    pub guards: usize,
    /// Parsed candidate conditions outside the model, separate from skipped files.
    pub unmodeled_conditions: usize,
    /// Bounded sample of workspace-relative path:line labels.
    pub unmodeled_locations: Vec<String>,
    pub constant: usize,
    pub guard_files: usize,
    pub truncated: bool,
    pub unavailable: bool,
}

impl WorkspaceCoverage {
    pub fn model_problems(&self) -> usize {
        self.models
            .iter()
            .filter(|m| m.verdict != VerificationVerdict::Verified)
            .count()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProofObservation {
    /// Absent when an input is unavailable or the reviewed harness changed.
    pub after: Option<std::collections::BTreeMap<String, String>>,
    /// True only for two readable, distinct snapshots.
    pub changed: bool,
}

/// Only the operator's command and explicit confirmation can start a session proof.
/// Never read this request from the workspace or from a provider message.
#[derive(Clone, Debug)]
pub struct ProofRequest {
    pub harness: PathBuf,
    pub sources: Vec<PathBuf>,
    pub snapshot: Option<std::collections::BTreeMap<String, String>>,
    pub shown: Option<(u16, u16, usize)>,
    pub confirmed: bool,
    pub scroll: usize,
}

#[derive(Clone, Debug, Default)]
pub struct VerificationPanel {
    pub session_request: Option<ProofRequest>,
    /// One bounded, verification-only batch per active exec lane.
    pub turn_hints: std::collections::HashMap<String, VerificationTurn>,
    pub pending_turns: VecDeque<VerificationTurn>,
    /// Only trusted runner threads may report a change in reviewed inputs.
    pub turn_observations: std::collections::HashMap<String, ProofObservation>,
    pub watched_paths: std::collections::HashSet<PathBuf>,
    pub pending_observation: Option<ProofObservation>,
    pub observed_change: bool,
    pub proof_waiting: bool,
    pub agent_proof_requested: bool,
    /// A turn unrelated to the configured proof must show its own
    /// outcome, never an old checker verdict for another input.
    pub agent_only: bool,
    pub coverage: WorkspaceCoverage,
    pub source_record: Option<Arc<VerificationRecord>>,
    pub scan_requested: bool,
    pub workspace_snapshot: Option<WorkspaceCoverage>,
    pub workspace_pin: Option<Arc<VerificationRecord>>,
    /// Only a single-pane workspace with a live checker can accept a request.
    pub enabled: bool,
    pub requested: bool,
    pub builtin: bool,
    pub mission_since: Option<Instant>,
    pub harness: Option<String>,
    pub checker: String,
    pub unwind: u32,
    pub timeout_secs: u64,
    pub inputs: Vec<String>,
    pub running_since: Option<Instant>,
    pub missions: Vec<String>,
    /// The last still-valid on-disk watch, independent of mission history.
    pub current: Option<u64>,
    pub history: VecDeque<Arc<VerificationRecord>>,
    /// No pin means follow incoming results. IDs are stable across insertions.
    pub selected: Option<u64>,
    pub scroll: usize,
    pub max_scroll: usize,
    pub expanded: bool,
    pub notice: Option<ExportNotice>,
}

impl VerificationPanel {
    pub fn request_live(&mut self) {
        self.workspace_pin = None;
        self.workspace_snapshot = None;
        self.select(None);
        self.expanded = false;
        self.requested = true;
        self.scan_requested = true;
    }

    /// A report opened mid-scan waits for that scan, then stays pinned while
    /// the operator is reading or exporting it.
    pub fn finish_pending_scan_view(&mut self) {
        if self
            .workspace_snapshot
            .as_ref()
            .is_some_and(|c| c.running_since.is_some() || c.scope == ScanScope::Watching)
        {
            self.workspace_snapshot = Some(self.coverage.clone());
            self.workspace_pin.clone_from(&self.source_record);
            self.scroll = 0;
        }
    }

    pub fn push(&mut self, record: VerificationRecord) {
        let current = record.mission.is_none();
        self.insert(record, current);
    }

    /// Preserve an agent's branch evidence on the timeline without replacing
    /// a separately configured proof as the current checker result.
    pub fn push_source(&mut self, record: VerificationRecord) {
        self.insert(record, self.harness.is_none());
        self.source_record = self.history.front().cloned();
    }

    fn insert(&mut self, mut record: VerificationRecord, current: bool) {
        record.id = self.history.front().map_or(1, |r| r.id + 1);
        if current {
            self.current = Some(record.id);
        }
        self.history.push_front(Arc::new(record));
        // A busy swarm cannot evict the unchanged result still shown as
        // current. Only an edit or a new watch may invalidate that result.
        if self.history.len() > HISTORY_LIMIT {
            let keep_last = self
                .history
                .back()
                .is_some_and(|r| self.current == Some(r.id));
            self.history.remove(HISTORY_LIMIT - usize::from(keep_last));
        }
        if self.workspace_snapshot.is_none()
            && self
                .selected
                .is_none_or(|id| !self.history.iter().any(|row| row.id == id))
        {
            self.select(None);
        }
        if self
            .current
            .is_some_and(|id| !self.history.iter().any(|row| row.id == id))
        {
            self.current = None;
        }
    }

    pub fn live_id(&self) -> Option<u64> {
        if self.agent_only {
            self.source_record.as_ref().map(|r| r.id)
        } else {
            self.current
        }
    }

    pub fn index(&self) -> usize {
        self.selected
            .or_else(|| self.live_id())
            .and_then(|id| self.history.iter().position(|r| r.id == id))
            .unwrap_or(0)
    }

    pub fn select(&mut self, id: Option<u64>) {
        self.selected = id;
        self.scroll = 0;
        self.max_scroll = 0;
        self.notice = None;
    }

    pub fn step(&mut self, delta: isize) {
        if self.workspace_snapshot.is_some() {
            return;
        }
        let i = if self.selected.is_none() && self.live_id().is_none() {
            0
        } else {
            self.index()
                .saturating_add_signed(delta)
                .min(self.history.len().saturating_sub(1))
        };
        self.select(self.history.get(i).map(|r| r.id));
    }
}
