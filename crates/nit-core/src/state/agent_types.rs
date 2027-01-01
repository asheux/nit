use super::*;

/// Top-level dock tab in the Agent OPS surface. `Patch` is legacy/hidden —
/// `next()` / `prev()` skip past it so the visible tab strip matches the
/// renderer.
#[derive(Copy, Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum AgentOpsTab {
    Roster,
    Missions,
    Dag,
    Mcp,
    Alerts,
    Patch,
    Evidence,
    Diagnostics,
    Scratchpad,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum SavedRunHistoryFilter {
    #[default]
    All,
    LastDay,
    LastWeek,
    LastMonth,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SavedRunHistoryPendingAction {
    DeleteSelected,
    PruneFiltered,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GlobalArchiveSourceKind {
    Mission,
    AdHoc,
}

/// One row in the global archive browser. `search_hay` and `search_tokens`
/// are pre-computed at index build time so per-keystroke fuzzy and BM25
/// scoring stays O(rows) without re-tokenising the full content.
#[derive(Clone, Debug)]
pub struct GlobalArchiveEntry {
    /// `"PROMPT"` | `"REPLY"` | `"PATCH"` | `"EVIDENCE"`.
    pub kind: &'static str,
    pub owner: String,
    /// Truncated display preview (~120 chars).
    pub preview: String,
    /// Mission title or `"ad-hoc: {agent_id}"`.
    pub source: String,
    /// `mission_id` or `agent_id`, matching `source_kind`.
    pub source_id: String,
    pub source_kind: GlobalArchiveSourceKind,
    /// Relative label such as `"saved 2h ago"`.
    pub time_label: String,
    pub archive_micros: Option<u128>,
    /// Path to the `run.json` containing this artifact.
    pub run_path: String,
    /// Position inside the run's `messages` / `patches` / `evidence` array.
    pub artifact_index: usize,
    /// Lowercased haystack for fuzzy matching (kind + owner + source + full_text).
    pub search_hay: String,
    /// Lowercased word tokens for BM25 scoring.
    pub search_tokens: Vec<String>,
}

impl AgentOpsTab {
    pub fn label(self) -> &'static str {
        match self {
            AgentOpsTab::Roster => "ROSTER",
            AgentOpsTab::Missions => "MISSIONS",
            AgentOpsTab::Dag => "DAG",
            AgentOpsTab::Mcp => "MCP",
            AgentOpsTab::Alerts => "ALERTS",
            AgentOpsTab::Patch => "PATCH",
            AgentOpsTab::Evidence => "ARTIFACTS",
            AgentOpsTab::Diagnostics => "DIAG",
            AgentOpsTab::Scratchpad => "SCRATCHPAD",
        }
    }

    pub fn next(self) -> Self {
        match self {
            AgentOpsTab::Roster => AgentOpsTab::Missions,
            AgentOpsTab::Missions => AgentOpsTab::Dag,
            AgentOpsTab::Dag => AgentOpsTab::Evidence,
            AgentOpsTab::Evidence => AgentOpsTab::Mcp,
            AgentOpsTab::Mcp => AgentOpsTab::Alerts,
            AgentOpsTab::Alerts => AgentOpsTab::Diagnostics,
            AgentOpsTab::Patch => AgentOpsTab::Evidence,
            AgentOpsTab::Diagnostics => AgentOpsTab::Scratchpad,
            AgentOpsTab::Scratchpad => AgentOpsTab::Roster,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            AgentOpsTab::Roster => AgentOpsTab::Scratchpad,
            AgentOpsTab::Missions => AgentOpsTab::Roster,
            AgentOpsTab::Dag => AgentOpsTab::Missions,
            AgentOpsTab::Evidence => AgentOpsTab::Dag,
            AgentOpsTab::Mcp => AgentOpsTab::Evidence,
            AgentOpsTab::Alerts => AgentOpsTab::Mcp,
            AgentOpsTab::Patch => AgentOpsTab::Alerts,
            AgentOpsTab::Diagnostics => AgentOpsTab::Alerts,
            AgentOpsTab::Scratchpad => AgentOpsTab::Diagnostics,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum AgentConsoleTab {
    Thread,
    Patch,
    Evidence,
    Diagnostics,
    Scratchpad,
}

impl AgentConsoleTab {
    pub fn label(self) -> &'static str {
        match self {
            AgentConsoleTab::Thread => "THREAD",
            AgentConsoleTab::Patch => "PATCH",
            AgentConsoleTab::Evidence => "ARTIFACTS",
            AgentConsoleTab::Diagnostics => "DIAG",
            AgentConsoleTab::Scratchpad => "SCRATCHPAD",
        }
    }

    pub fn next(self) -> Self {
        match self {
            AgentConsoleTab::Thread => AgentConsoleTab::Patch,
            AgentConsoleTab::Patch => AgentConsoleTab::Evidence,
            AgentConsoleTab::Evidence => AgentConsoleTab::Diagnostics,
            AgentConsoleTab::Diagnostics => AgentConsoleTab::Scratchpad,
            AgentConsoleTab::Scratchpad => AgentConsoleTab::Thread,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            AgentConsoleTab::Thread => AgentConsoleTab::Scratchpad,
            AgentConsoleTab::Patch => AgentConsoleTab::Thread,
            AgentConsoleTab::Evidence => AgentConsoleTab::Patch,
            AgentConsoleTab::Diagnostics => AgentConsoleTab::Evidence,
            AgentConsoleTab::Scratchpad => AgentConsoleTab::Diagnostics,
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum AgentStatus {
    Idle,
    Running,
    Waiting,
    Error,
}

impl AgentStatus {
    pub fn label(self) -> &'static str {
        match self {
            AgentStatus::Idle => "IDLE",
            AgentStatus::Running => "RUNNING",
            AgentStatus::Waiting => "WAITING",
            AgentStatus::Error => "ERROR",
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum MissionPhase {
    Plan,
    Execute,
    Verify,
    Report,
}

impl MissionPhase {
    pub fn label(self) -> &'static str {
        match self {
            MissionPhase::Plan => "PLAN",
            MissionPhase::Execute => "EXECUTE",
            MissionPhase::Verify => "VERIFY",
            MissionPhase::Report => "REPORT",
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum McpConnectionState {
    Disconnected,
    Connecting,
    Connected,
    Error,
}

impl McpConnectionState {
    pub fn label(self) -> &'static str {
        match self {
            McpConnectionState::Disconnected => "DISCONNECTED",
            McpConnectionState::Connecting => "CONNECTING",
            McpConnectionState::Connected => "CONNECTED",
            McpConnectionState::Error => "ERROR",
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PatchStatus {
    New,
    Reviewed,
    Applied,
    Rejected,
}

impl PatchStatus {
    pub fn label(self) -> &'static str {
        match self {
            PatchStatus::New => "NEW",
            PatchStatus::Reviewed => "REVIEWED",
            PatchStatus::Applied => "APPLIED",
            PatchStatus::Rejected => "REJECTED",
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum AgentAlertSeverity {
    Info,
    Warn,
    Error,
}

impl AgentAlertSeverity {
    pub fn label(self) -> &'static str {
        match self {
            AgentAlertSeverity::Info => "INFO",
            AgentAlertSeverity::Warn => "WARN",
            AgentAlertSeverity::Error => "ERROR",
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum AgentChannel {
    Agent,
    Broadcast,
}

#[derive(
    Copy, Clone, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize, Default,
)]
#[serde(rename_all = "snake_case")]
pub enum AgentLaneKind {
    #[default]
    Unknown,
    Mock,
    Codex,
    Claude,
    Gemini,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct AgentLane {
    pub id: String,
    pub role: String,
    pub lane: String,
    #[serde(default)]
    pub kind: AgentLaneKind,
    pub status: AgentStatus,
    pub heartbeat_age_secs: u64,
    pub queue_len: usize,
    pub current_mission: Option<String>,
    pub last_message: String,
    #[serde(default)]
    pub shadow: bool,
}

impl AgentLane {
    /// `kind` is the source of truth, but older snapshots arrive with
    /// `kind == Unknown` and only the lane string filled in (the runner
    /// sets it from the CLI), so fall back to a case-insensitive match
    /// on `lane` to recognise pre-tagged rosters.
    fn lane_matches(&self, kind: AgentLaneKind, name: &str) -> bool {
        self.kind == kind
            || (self.kind == AgentLaneKind::Unknown && self.lane.eq_ignore_ascii_case(name))
    }

    pub fn is_codex(&self) -> bool {
        self.lane_matches(AgentLaneKind::Codex, "codex")
    }

    pub fn is_claude(&self) -> bool {
        self.lane_matches(AgentLaneKind::Claude, "claude")
    }

    /// True for lanes whose backend can accept priority hints from the
    /// `parallel`/`bulk` swarm planner. Excludes lanes whose role
    /// equals their lane name (i.e. unspecialised default lanes).
    pub fn supports_swarm_priority(&self) -> bool {
        let backend_ok = self.lane_matches(AgentLaneKind::Codex, "codex")
            || self.lane_matches(AgentLaneKind::Claude, "claude")
            || self.lane_matches(AgentLaneKind::Gemini, "gemini");
        backend_ok && !self.role.eq_ignore_ascii_case(&self.lane)
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct MissionRecord {
    pub id: String,
    pub title: String,
    pub phase: MissionPhase,
    pub swarm: bool,
    pub assigned_agents: Vec<String>,
    pub status: String,
    pub updated_at: String,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct McpStatus {
    pub state: McpConnectionState,
    pub endpoint: String,
    pub latency_ms: Option<u64>,
    pub last_error: Option<String>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct AgentAlert {
    pub severity: AgentAlertSeverity,
    pub source: String,
    pub message: String,
    pub at: String,
}

/// Facts captured when the provider finished a single turn.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AgentTurnReceipt {
    /// Latest public note for the expanded team view in this session.
    /// Keep it out of saved history, artifacts and downstream prompts.
    #[serde(skip)]
    pub team_update: Option<std::sync::Arc<str>>,
    pub outcome: TurnOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elapsed_ms: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnOutcome {
    Completed,
    Failed,
    Aborted,
}

impl TurnOutcome {
    pub fn label(self) -> &'static str {
        match self {
            Self::Completed => "Completed",
            Self::Failed => "Failed",
            Self::Aborted => "Aborted",
        }
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct AgentMessage {
    pub at: String,
    pub channel: AgentChannel,
    pub agent_id: Option<String>,
    pub mission_id: Option<String>,
    pub text: String,
    /// Index of the original prompt for a reply or an acknowledged same-turn
    /// instruction. New prompts and unconfirmed follow-ups have no parent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_msg_idx: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<AgentTurnReceipt>,
    /// Optional kind tag, e.g. `"synth"` for synthesis reports.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct PatchProposal {
    pub id: String,
    pub mission_id: Option<String>,
    pub agent_id: String,
    pub title: String,
    pub summary: String,
    pub diff: String,
    pub status: PatchStatus,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct EvidenceItem {
    pub id: String,
    pub mission_id: Option<String>,
    pub agent_id: Option<String>,
    pub title: String,
    pub detail: String,
    pub link: Option<String>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct AgentDiagnosticEvent {
    pub severity: AgentAlertSeverity,
    pub source: String,
    pub message: String,
    pub at: String,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ReplyTone {
    Plain,
    Strong,
    InlineCode,
    Link,
    Heading,
    Code,
    Accent,
    Muted,
}

/// Anchor paging to a message, so incoming completions do not move a reader
/// who has gone back to an earlier report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UpdatePage {
    pub message: usize,
    pub part: usize,
    pub older: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentConsoleRowKind {
    User,
    Agent,
    ArtifactLink,
    TeamUpdates {
        first: usize,
        /// Byte ranges in the rendered heading, shared by styling and hit testing.
        pages: Vec<(std::ops::Range<usize>, UpdatePage)>,
    },
    FinishedBand {
        artifact: Option<usize>,
        label_end: usize,
    },
    /// End-exclusive UTF-8 byte offsets in the visible row text.
    Reply {
        spans: Box<[(usize, ReplyTone)]>,
    },
    /// Live public text. Keep the speaker available when the roster scrolls away.
    Progress {
        speaker: std::sync::Arc<str>,
        /// Byte offset after the connector, including the left margin.
        body_start: usize,
        frame_width: Option<u16>,
    },
    /// Activity between the agent and its update shares the same connector.
    ProgressDetail {
        body_start: usize,
        frame_width: Option<u16>,
    },
    ProgressBottom {
        width: u16,
    },
    Breather,
    /// Display-only activity strip. Indices are UTF-8 boundaries in the row.
    LiveTurn {
        marker_end: usize,
        title_end: usize,
        warning: bool,
        /// Byte offset of the clock when the agent heads a framed update.
        frame_clock: Option<std::num::NonZeroUsize>,
    },
    /// Secondary activity on the normal chat background.
    LiveDetail,
    StatusHeader,
    StatusRow,
    StatusSubRow,
}

#[derive(Clone, Debug)]
pub struct AgentConsoleRow {
    pub text: String,
    pub kind: AgentConsoleRowKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentConsoleRowsCacheKey {
    pub width: usize,
    pub mission: Option<String>,
    pub agent: Option<String>,
    pub messages_len: usize,
    pub event_epoch: u64,
}

/// Cached rendered rows for the agent console. Keyed by viewport width and
/// message-list epoch so a no-op render can reuse `rows` instead of replaying
/// the wrapping/highlighting pipeline. `breather_slots` records where inline
/// "agent thinking…" breathers must be spliced in for prompts whose replies
/// are still pending.
#[derive(Clone, Debug, Default)]
pub struct AgentConsoleRowsCache {
    pub key: Option<AgentConsoleRowsCacheKey>,
    pub rows: Vec<AgentConsoleRow>,
    pub last_message_was_user: bool,
    /// Original prompt → lane → latest visible same-turn acknowledgment.
    pub steer_anchors: std::collections::HashMap<usize, std::collections::HashMap<String, usize>>,
    /// Positions `(row_index, message_index)` after prompts and follow-up receipts.
    pub breather_slots: Vec<(usize, usize)>,
    pub expanded_updates: Option<usize>,
    pub update_page: Option<UpdatePage>,
    /// Only changing disclosure should hold the reader in place on reflow.
    pub hold_scroll_on_refresh: bool,
    visible_buttons: Vec<ConsoleButton>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConsoleAction {
    Artifact(usize),
    TeamUpdates(usize),
    UpdatePage(UpdatePage),
}

#[derive(Clone, Debug)]
struct ConsoleButton {
    columns: std::ops::Range<u16>,
    y: u16,
    line: usize,
    action: ConsoleAction,
}

impl AgentConsoleRowsCache {
    pub fn clear_buttons(&mut self) {
        self.visible_buttons.clear();
    }
    pub fn remember_button(
        &mut self,
        columns: std::ops::Range<u16>,
        y: u16,
        line: usize,
        action: ConsoleAction,
    ) {
        self.visible_buttons.push(ConsoleButton {
            columns,
            y,
            line,
            action,
        });
    }
    pub fn button_at(&self, x: u16, y: u16) -> Option<ConsoleAction> {
        self.visible_buttons
            .iter()
            .find(|b| b.y == y && b.columns.contains(&x))
            .map(|b| b.action)
    }
    pub fn last_visible_updates(&self) -> Option<usize> {
        // Prefer the open group. Otherwise the last visible heading wins.
        self.visible_buttons
            .iter()
            .filter_map(|b| match b.action {
                ConsoleAction::TeamUpdates(first) => Some(first),
                _ => None,
            })
            .max_by_key(|&first| self.expanded_updates == Some(first))
    }
    pub fn visible_update_page(&self, older: bool) -> Option<UpdatePage> {
        self.visible_buttons
            .iter()
            .find_map(|button| match button.action {
                ConsoleAction::UpdatePage(page) if page.older == older => Some(page),
                _ => None,
            })
    }
    pub fn button_on_line(&self, line: usize) -> Option<usize> {
        self.visible_buttons
            .iter()
            .find(|b| b.line == line)
            .and_then(|b| match b.action {
                ConsoleAction::Artifact(idx) => Some(idx),
                _ => None,
            })
    }
}

#[derive(Clone, Debug)]
pub struct AgentTurnState {
    pub started_at: Instant,
    pub last_heartbeat_at: Instant,
    pub last_output_at: Instant,
    pub stage: Option<String>,
    /// Latest public update. Never a separate transcript entry.
    pub progress: Option<AgentTurnProgress>,
}

#[derive(Clone, Debug)]
pub struct AgentTurnProgress {
    pub(crate) mission_id: Option<String>,
    pub(crate) text: String,
}

impl AgentTurnState {
    /// A heartbeat or pane selection can reassign a lane before the next turn.
    pub fn progress_for(&self, mission: Option<&str>) -> Option<&str> {
        let update = self.progress.as_ref()?;
        (update.mission_id.as_deref() == mission).then_some(update.text.as_str())
    }
}

/// Per-agent worker counts and attribution for completed turns.
#[derive(Clone, Debug, Default)]
pub struct GenomeEvalBatch {
    pub submission_epoch: u64,
    pub pending: usize,
    pub mission_id: Option<String>,
}

/// Session policy travels with each turn, including while it is queued.
/// Swarm workers can switch permissions on the same lane between tasks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum TurnSession {
    #[default]
    Resume,
    Fresh,
    FreshReadOnly,
}

/// Codex turn queued behind an in-flight Codex turn for the same agent.
/// `prompt_msg_idx` is the index of the user message that triggered it,
/// preserved so the eventual reply can be linked back in the chat log.
#[derive(Clone, Debug)]
pub struct QueuedCodexTurn {
    /// Only this grant can authorize Auto when the runner becomes available.
    pub auto: Option<AutoGrant>,
    pub session: TurnSession,
    pub agent_id: String,
    pub mission_id: Option<String>,
    pub prompt: String,
    pub prompt_msg_idx: Option<usize>,
    /// Workspace shown to the operator when this follow-up was queued.
    pub operator_workspace: Option<PathBuf>,
}

/// Claude analogue of [`QueuedCodexTurn`] — see that struct for semantics.
#[derive(Clone, Debug)]
pub struct QueuedClaudeTurn {
    /// Only this grant can authorize Auto when the runner becomes available.
    pub auto: Option<AutoGrant>,
    pub session: TurnSession,
    pub agent_id: String,
    pub mission_id: Option<String>,
    pub prompt: String,
    pub prompt_msg_idx: Option<usize>,
    /// Workspace shown to the operator when this follow-up was queued.
    pub operator_workspace: Option<PathBuf>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum RosterTreeBranch {
    Size,
    Role,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct RosterTreeSelection {
    pub branch: RosterTreeBranch,
    pub leaf_idx: usize,
}
