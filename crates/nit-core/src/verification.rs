//! Session-local evidence. Only a freshly revalidated watch result can be
//! current. A selected historical record never authorizes a mission.

use std::{collections::VecDeque, sync::Arc, time::Instant};

pub const HISTORY_LIMIT: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

/// File counts describe the whole workspace pass. Guard counts describe
/// only the independent integer conditions that received a model.
#[derive(Clone, Debug, Default)]
pub struct WorkspaceCoverage {
    pub running_since: Option<Instant>,
    pub visited: usize,
    pub issues: Vec<String>,
    pub parsed: usize,
    pub skipped: usize,
    pub errors: usize,
    pub guards: usize,
    pub constant: usize,
    pub guard_files: usize,
    pub truncated: bool,
    pub unavailable: bool,
}

#[derive(Clone, Debug, Default)]
pub struct VerificationPanel {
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
    pub notice: Option<String>,
}

impl VerificationPanel {
    /// A report opened mid-scan waits for that scan, then stays pinned while
    /// the operator is reading or exporting it.
    pub fn finish_pending_scan_view(&mut self) {
        if self
            .workspace_snapshot
            .as_ref()
            .is_some_and(|c| c.running_since.is_some())
        {
            self.workspace_snapshot = Some(self.coverage.clone());
            self.workspace_pin.clone_from(&self.source_record);
            self.scroll = 0;
        }
    }

    pub fn push(&mut self, mut record: VerificationRecord) {
        record.id = self.history.front().map_or(1, |r| r.id + 1);
        if record.mission.is_none() {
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

    pub fn index(&self) -> usize {
        self.selected
            .or(self.current)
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
        let i = if self.selected.is_none() && self.current.is_none() {
            0
        } else {
            self.index()
                .saturating_add_signed(delta)
                .min(self.history.len().saturating_sub(1))
        };
        self.select(self.history.get(i).map(|r| r.id));
    }
}
