use crate::{
    actions::Action,
    buffer::{Buffer, JumpEntry, JumpList},
    config::Settings,
    mode::Mode,
    pane::{PaneId, StationCenterTab},
    prompt::Prompt,
    search::{FuzzySearchState, SearchMode},
    viewport::Viewport,
};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::time::Instant;

mod action_apply;
mod agent_types;
mod agents_state;
mod cmd_line;
mod defaults;
pub mod file_tree;
pub mod jumplist;
pub mod multipane;
mod multiway_view;
mod text_input;
pub use action_apply::apply_action;
pub use agent_types::{
    AgentAlert, AgentAlertSeverity, AgentChannel, AgentConsoleRow, AgentConsoleRowKind,
    AgentConsoleRowsCache, AgentConsoleRowsCacheKey, AgentConsoleTab, AgentDiagnosticEvent,
    AgentLane, AgentLaneKind, AgentMessage, AgentOpsTab, AgentStatus, AgentTurnProgress,
    AgentTurnReceipt, AgentTurnState, ConsoleAction, EvidenceItem, GenomeEvalBatch,
    GlobalArchiveEntry, GlobalArchiveSourceKind, McpConnectionState, McpStatus, MissionPhase,
    MissionRecord, PatchProposal, PatchStatus, QueuedClaudeTurn, QueuedCodexTurn, ReplyTone,
    RosterTreeBranch, RosterTreeSelection, SavedRunHistoryFilter, SavedRunHistoryPendingAction,
    TurnOutcome, TurnSession, UpdatePage,
};
pub use agents_state::{AgentsState, ComposerSelection, SwarmDraftTarget};
pub use file_tree::{DirEntryModel, FileTreeKind, FileTreeRow, FileTreeState};
pub use multipane::{DirSearchState, MultipaneState, PaneSelection, PaneSession};
pub use multiway_view::{
    MultiwayHeader, MultiwayNodeStatus, MultiwayNodeView, MultiwaySearchMood, MultiwaySource,
    MultiwayView, PendingMultiway,
};
pub use text_input::{smart_case_insensitive, CommandLine, EditorSearch, SearchPrompt};
mod change_review;
pub use change_review::{ChangeReview, ChangedFile, ReviewCommit};

use cmd_line::handle_command_line;
use defaults::{
    artifacts_popup_last_max_scroll_default, chat_input_scroll_default,
    claude_max_parallel_turns_default, codex_max_parallel_turns_default,
    gate_monitor_max_scroll_default, swarm_default_mission_default, swarm_default_template_default,
};

const DEFAULT_LOG_CAPACITY: usize = 512;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum UiSelectionPane {
    ChangesPatch,
    JobOutput,
    AgentConsole,
    GateMonitor,
    HelpPopup,
    ArtifactsPopup,
    ArtifactsHistoryPopup,
    /// Embedded terminal grid (agent-chat inline pane or multipane pane).
    /// Inline and multipane terminals are mutually exclusive at runtime, so
    /// they share one variant.
    Terminal,
    /// Modal terminal popup (`Ctrl+Shift+T`). Distinct from `Terminal` so the
    /// overlay's selection wins over an inline terminal behind it.
    TerminalPopup,
}

/// Per-frame snapshot of an on-screen terminal grid, captured during render so
/// mouse handlers can hit-test and extract selectable text without reaching the
/// `PtySession` (which lives in the TUI event loop, not in `AppState`). The
/// embedded terminal has no scrollback, so `lines` is exactly the visible grid
/// and selection rows map 1:1 to screen rows. Rebuilt every frame; never
/// serialized.
#[derive(Clone, Debug)]
pub struct TerminalSelectRegion {
    pub pane: UiSelectionPane,
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
    pub lines: Vec<String>,
}

#[derive(Copy, Clone, Debug)]
pub struct UiSelection {
    pub pane: UiSelectionPane,
    pub start_line: usize,
    pub start_col: usize,
    pub end_line: usize,
    pub end_col: usize,
}

/// Sentinel value for `AgentsState::console_scroll` meaning "auto-scroll to bottom".
pub const CONSOLE_SCROLL_BOTTOM: usize = usize::MAX;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct LogBuffer {
    lines: VecDeque<String>,
    capacity: usize,
}

impl LogBuffer {
    pub fn new(capacity: usize) -> Self {
        Self {
            lines: VecDeque::with_capacity(capacity),
            capacity,
        }
    }

    pub fn push(&mut self, line: impl Into<String>) {
        if self.lines.len() == self.capacity {
            self.lines.pop_front();
        }
        self.lines.push_back(line.into());
    }

    pub fn clear(&mut self) {
        self.lines.clear();
    }

    pub fn iter(&self) -> std::collections::vec_deque::Iter<'_, String> {
        self.lines.iter()
    }

    pub fn len(&self) -> usize {
        self.lines.len()
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }
}

#[derive(Copy, Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct JobState {
    pub paused: bool,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Metrics {
    pub last_render_ms: u128,
    pub frame_count: u64,
    pub last_action: Option<Action>,
}

#[derive(Clone, Debug, Default)]
pub struct SyntaxDebugInfo {
    pub buffer_version: u64,
    pub snapshot_version: Option<u64>,
    pub engine_state: String,
    pub last_job_ms: Option<u128>,
}

/// Queued claim-violation retry request. Populated by `agent_bus` when a
/// FileWrite auto-claim conflicts; drained by the TUI event loop which turns
/// each request into a corrective follow-up prompt for the violating agent.
#[derive(Clone, Debug)]
pub struct ClaimRetryRequest {
    pub agent_id: String,
    pub path: std::path::PathBuf,
    pub conflicting_holder: String,
    /// Rendered form of `ClaimKind` for the prompt (e.g. "ExclusiveWrite").
    pub conflicting_kind: String,
    pub conflicting_rationale: String,
}

/// Queued arbiter intervention. Produced by `arbiters::apply_interventions`
/// at tick boundaries (TurnCompleted, metabolism) and drained by the TUI
/// after `pending_claim_retries` — claims-first so an already-retrying
/// agent isn't doubly escalated. Shares `genome_retry_count` as its budget.
#[derive(Clone, Debug)]
pub struct Intervention {
    pub arbiter_name: &'static str,
    pub kind: crate::arbiters::InterventionKind,
    pub target: crate::arbiters::InterventionTarget,
    pub rationale: String,
    pub payload: serde_json::Value,
    pub decided_at_gen: u64,
}

/// Shared only with turns submitted while Auto is on. Disabling it
/// revokes queued work, even if a new session enables Auto again.
#[derive(Clone, Debug, Default)]
pub struct AutoGrant(std::sync::Arc<std::sync::atomic::AtomicBool>);

impl AutoGrant {
    pub fn new() -> Self {
        Self(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
            true,
        )))
    }

    pub fn active(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::Acquire)
    }

    pub fn revoke(&self) {
        self.0.store(false, std::sync::atomic::Ordering::Release);
    }
}

impl PartialEq for AutoGrant {
    fn eq(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for AutoGrant {}

/// Interactive grants belong to this editor process. Do not serialize a
/// decision (or a draft awaiting one) into workspace or session files.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum WorkspaceAccess {
    #[default]
    Inherit,
    Ask,
    Pending {
        root: PathBuf,
        draft: String,
        recipient: Option<String>,
        mission: Option<String>,
    },
    /// Session consent for the selected workspace, never unrestricted access.
    Auto(PathBuf),
    /// Explicit operator opt-in for the lifetime of this grant.
    Unattended(PathBuf, AutoGrant),
    /// A CLI override is more specific than an interactive preset.
    Configured,
    ConfirmAuto {
        root: PathBuf,
        draft: String,
        from_command: bool,
        previous: Box<WorkspaceAccess>,
    },
}

impl WorkspaceAccess {
    pub fn allows_edits(&self, cwd: &Path) -> bool {
        match self {
            Self::Auto(root) => root == cwd,
            Self::ConfirmAuto { previous, .. } => previous.allows_edits(cwd),
            _ => false,
        }
    }

    pub fn unattended(&self, cwd: &Path) -> bool {
        self.grant_for(cwd).is_some()
    }

    pub fn enable_auto(root: PathBuf) -> Self {
        Self::Unattended(root, AutoGrant::new())
    }

    pub fn grant_for(&self, cwd: &Path) -> Option<&AutoGrant> {
        match self {
            Self::Unattended(root, grant) if root == cwd && grant.active() => Some(grant),
            _ => None,
        }
    }

    pub fn for_root(self, root: &Path) -> Self {
        if let Self::Unattended(_, grant) = self {
            Self::Unattended(root.to_path_buf(), grant)
        } else {
            self
        }
    }
}

/// Short-lived feedback for the chat composer. This never grants access.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AutoNotice {
    Enabled,
    EnabledDuringTurn,
    Disabled,
    DisabledDuringTurn,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct AppState {
    /// Active center tab when using the station layout.
    #[serde(skip)]
    pub center_tab: Option<StationCenterTab>,
    pub workspace_root: PathBuf,
    #[serde(skip)]
    pub workspace_access: WorkspaceAccess,
    #[serde(skip)]
    pub auto_notice: Option<(Instant, AutoNotice)>,
    /// `true` when nit was launched with a file path (`nit foo.rs`), `false`
    /// when launched with a directory or no argument (`nit`, `nit src/`).
    /// Controls `:wq` semantics: file-launch → quit the app on save, dir-launch
    /// → close just the current buffer (don't jump to NITTree or another
    /// buffer). Set once during bootstrap and never mutated afterwards.
    #[serde(default)]
    pub launched_with_file_path: bool,
    /// Vim-style numeric prefix buffered between digit key-presses in Normal
    /// mode. `5` then `j` runs MoveDown 5 times; `56G` jumps to line 56.
    /// Cleared as soon as any non-digit action fires. Capped at 99_999 so
    /// a stuck-down digit can't produce billion-iteration loops.
    #[serde(skip)]
    pub pending_count: Option<u32>,
    /// Directory names from `.gitignore` that should be excluded from file tracking and display.
    #[serde(skip)]
    pub gitignored_dirs: Vec<String>,
    pub buffers: Vec<Buffer>,
    pub active_editor_buffer_id: usize,
    pub notes_buffer_id: usize,
    pub agents: AgentsState,
    pub mode: Mode,
    pub focus: PaneId,
    pub logs: LogBuffer,
    pub job: JobState,
    #[serde(skip)]
    pub change_review: ChangeReview,
    pub metrics: Metrics,
    pub prompt: Option<Prompt>,
    pub show_help: bool,
    pub status: Option<String>,
    /// Single-pane launch checks. Never restore a verdict from a saved session.
    #[serde(skip)]
    pub verification_status: Option<String>,
    #[serde(skip)]
    pub verification: crate::VerificationPanel,
    pub settings: Settings,
    pub debug: bool,
    pub file_tree: FileTreeState,
    pub fuzzy_search: FuzzySearchState,
    /// Vim-style in-editor search (set by `*` / `#`, navigated by `n` / `N`).
    #[serde(skip)]
    pub editor_search: EditorSearch,
    /// Active `/` search prompt; `Some` while the user is typing a term.
    #[serde(skip)]
    pub search_prompt: Option<SearchPrompt>,
    #[serde(skip)]
    pub yank: Option<String>,
    #[serde(skip)]
    pub yank_kind: YankKind,
    /// Vim-style jumplist — `Ctrl-O` walks back through saved cursor
    /// positions, `Ctrl-I` walks forward. Populated by `/` / `n` / `N` /
    /// `gg` / `G` and friends. Single ring across all buffers (single-pane
    /// model); per-window scope is a follow-up when multipane gets real
    /// editor surfaces.
    #[serde(skip)]
    pub jumplist: JumpList,
    #[serde(skip)]
    pub command_line: Option<CommandLine>,
    #[serde(skip)]
    pub ui_selection: Option<UiSelection>,
    /// Active `gd` goto-definition popup; `Some` while the same-file
    /// definition view is open. Transient UI — never serialized.
    #[serde(skip)]
    pub definition_popup: Option<DefinitionView>,
    #[serde(skip)]
    pub help_scroll: usize,
    #[serde(skip)]
    pub logs_scroll: usize,
    #[serde(skip)]
    pub syntax_status: String,
    #[serde(skip)]
    pub syntax_debug: Option<SyntaxDebugInfo>,
    /// In-memory hot tier of the genome report cache, hydrated at launch from
    /// the file-per-report disk tier under `.nit/genome/v1/<shard>/`. Read by
    /// the agent ops UI, dispatch landscape builder, and source review.
    #[serde(skip)]
    pub genome_reports: crate::GenomeReportMap,
    /// Last source analysis summary for the current session.
    #[serde(skip)]
    pub last_genome_diff: Option<String>,
    /// When the watcher last signalled a workspace source change. It cannot identify a writer.
    #[serde(skip)]
    pub last_source_change_seen: Option<Instant>,
    /// Files modified during each agent's current turn.
    #[serde(skip)]
    pub genome_turn_modified: HashMap<String, HashSet<PathBuf>>,
    /// Per-mission accumulator (NOT cleared between turns) so that a
    /// swarm-end summary can see files modified across the whole mission,
    /// not just the final turn. Populated by the `FileWrite` handler when
    /// the writer has a `current_mission`; cleared on swarm start and
    /// follow-up reactivation.
    #[serde(skip)]
    pub genome_mission_modified: HashMap<String, HashSet<PathBuf>>,
    /// Agents currently in an active turn. File attribution rides on the
    /// runners' `FileWrite` events — not on filesystem polling.
    #[serde(skip)]
    pub genome_turn_active: HashSet<String>,
    /// `true` when a genome computation has been requested but not finished.
    #[serde(skip)]
    pub genome_computing: bool,
    /// Consecutive retry attempts for the current agent turn. Reset to 0
    /// when quality improves or stays the same. Kept as a scalar for
    /// display and non-agent-scoped paths (manual saves, shadow evals);
    /// parallel swarm code uses `genome_retry_counts` (per-agent) so a
    /// single noisy agent can't starve another's budget.
    #[serde(skip)]
    pub genome_retry_count: u8,
    /// Per-agent retry counters. Missing entry treated as 0.
    #[serde(skip)]
    pub genome_retry_counts: HashMap<String, u8>,
    /// Per-agent compile-gate retry counters. Bumped by the
    /// `compile_gate` drain in `app::runner` when a `cargo check`
    /// fired after a writer turn reports an error in a file the
    /// agent wrote. Capped by `COMPILE_GATE_RETRY_LIMIT` so a
    /// genuinely-broken integrator can't loop forever. Separate from
    /// `genome_retry_counts` because compile failure is a structural
    /// gate (must-fix) while genome retry is a quality signal
    /// (advisory).
    #[serde(skip)]
    pub compile_retry_counts: HashMap<String, u8>,
    /// Claim-violation retry requests queued by `agent_bus` when a
    /// FileWrite auto-claim conflicts. Drained by the TUI event loop after
    /// each event-apply cycle; shares `genome_retry_count` as its budget.
    #[serde(skip)]
    pub pending_claim_retries: Vec<ClaimRetryRequest>,
    /// Arbiter interventions produced at tick boundaries. Drained after
    /// `pending_claim_retries`; shares `genome_retry_count` as budget.
    #[serde(skip)]
    pub pending_interventions: Vec<Intervention>,
    /// Per-agent evaluation batches close when the last result arrives.
    #[serde(skip)]
    pub genome_eval_batches: HashMap<String, GenomeEvalBatch>,
    /// Set by `Action::Save` to request a background genome evaluation.
    /// The TUI layer drains this and dispatches to `GenomeWorker`.
    #[serde(skip)]
    pub genome_save_eval_pending: Option<PathBuf>,
    /// Scroll offset for the gate monitor / structural quality pane.
    #[serde(skip)]
    pub gate_monitor_scroll: usize,
    /// Cached max_scroll for the gate monitor pane, updated per render by
    /// `gate_monitor_view::render`. Scroll handlers read this instead of
    /// rebuilding the full genome report on every wheel tick. `usize::MAX`
    /// is the "no render yet" sentinel.
    #[serde(skip, default = "gate_monitor_max_scroll_default")]
    pub gate_monitor_last_max_scroll: usize,
    #[serde(skip)]
    pub selected_skill: usize,
    #[serde(skip)]
    pub skill_reader_open: bool,
    #[serde(skip)]
    pub skill_filter: String,
    #[serde(skip)]
    pub skill_filter_editing: bool,
    /// Active tab in the structural quality pane.
    #[serde(skip)]
    pub gate_monitor_sub_view: GateMonitorSubView,
    /// Whether the substrate inspector popup overlay is open.
    #[serde(skip)]
    pub show_substrate_overlay: bool,
    /// Active sub-tab inside the substrate overlay popup.
    #[serde(skip)]
    pub substrate_overlay_tab: SubstrateOverlayTab,
    /// Shared scroll offset for the substrate overlay body (all three sub-tabs).
    #[serde(skip)]
    pub substrate_overlay_scroll: usize,
    /// Cached max_scroll for the substrate overlay body, updated per render.
    /// Mirrors `gate_monitor_last_max_scroll`'s "no render yet" sentinel semantics.
    #[serde(skip, default = "gate_monitor_max_scroll_default")]
    pub substrate_overlay_last_max_scroll: usize,
    #[serde(default)]
    pub substrate: crate::substrate::SubstrateState,
    /// Single-pane `Ctrl+\` flag: when set the chat pane renders an OS-shell
    /// terminal instead. The TUI runner owns the `PtySession` (nit-core spawns
    /// no subprocess) and reconciles spawn/kill against this flag.
    #[serde(skip)]
    pub terminal_pane_active: bool,
    /// Multipane launch mode state. When `Some`, the standard single-pane
    /// run loop is never entered — the multipane event loop owns rendering
    /// and input. Per-launch only; not persisted.
    #[serde(skip)]
    pub multipane: Option<MultipaneState>,
    /// Modal terminal popup (`Ctrl+Shift+T`). Pure UI intent: `visible` drives
    /// the overlay, `cwd` is pinned at open, `toggle_requested` is the
    /// nit-core→TUI handoff — the persistent `PtySession` lives in the event
    /// loop, unreachable from `apply_action`.
    #[serde(skip)]
    pub terminal_popup: TerminalPopupState,
    /// On-screen terminal grids captured during the last render so mouse
    /// handlers can hit-test + copy selected terminal text. Cleared and
    /// rebuilt every frame; never persisted.
    #[serde(skip)]
    pub terminal_select_regions: Vec<TerminalSelectRegion>,
}

/// Modal terminal-popup intent shared between `apply_action` and the TUI event
/// loop. The loop owns the `PtySession`; this carries only what nit-core can
/// decide without touching a subprocess.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TerminalPopupState {
    pub visible: bool,
    pub cwd: Option<PathBuf>,
    pub toggle_requested: bool,
}

impl TerminalPopupState {
    /// Service one toggle: hide when shown, else show — pinning `cwd` to
    /// `context_cwd` only on first open or after the prior shell exited. A
    /// re-open never silently follows a newly-focused pane's directory while
    /// the old session is still alive.
    pub fn apply_toggle(&mut self, context_cwd: &Path, prior_shell_exited: bool) {
        if self.visible {
            self.visible = false;
        } else {
            if self.cwd.is_none() || prior_shell_exited {
                self.cwd = Some(context_cwd.to_path_buf());
            }
            self.visible = true;
        }
    }
}

/// Verification is the default. `:skills` and `:quality` open secondary views.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum GateMonitorSubView {
    #[default]
    Verification,
    Skills,
    Stats,
    /// Persisted reports from `.nit/genome/` — the whole workspace.
    FileScores,
    /// Files the workspace-wide scan is currently evaluating or has
    /// queued after a file-watcher invalidation. Session-local, shrinks
    /// to empty as the scan drains.
    Live,
}

/// Sub-tab inside the substrate inspector popup overlay.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum SubstrateOverlayTab {
    #[default]
    Signals,
    Claims,
    Assumptions,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub enum YankKind {
    #[default]
    Char,
    Line,
}

/// Tagged form of nit's unnamed yank register. `LineWise` content is pasted
/// on a new line (`p` below / `P` above); `CharWise` content is pasted inline.
/// The flat (`state.yank` + `state.yank_kind`) storage is preserved for now —
/// `AppState::yank_register` / `set_yank_register` translate between the two.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum YankRegister {
    CharWise(String),
    LineWise(String),
}

impl YankRegister {
    /// Keep complete rows separate when copying across buffers or the clipboard.
    pub fn from_selection(text: String) -> Self {
        if text.contains(['\r', '\n']) {
            Self::LineWise(text)
        } else {
            Self::CharWise(text)
        }
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::CharWise(s) | Self::LineWise(s) => s.as_str(),
        }
    }

    pub fn into_string(self) -> String {
        match self {
            Self::CharWise(s) | Self::LineWise(s) => s,
        }
    }

    pub fn is_line_wise(&self) -> bool {
        matches!(self, Self::LineWise(_))
    }
}

/// Backing data for the `gd` goto-definition popup: a resolved same-file
/// definition rendered as a scrollable snippet. Pure data — tree-sitter
/// highlighting is applied at render time in the TUI layer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DefinitionView {
    pub title: String,
    pub path: String,
    /// 1-based buffer line of the definition (the first snippet line).
    pub start_line: usize,
    pub lines: Vec<String>,
    pub scroll: usize,
}

/// Definition-introducing keywords shared across the languages nit edits.
/// v1 `gd` is a same-file lexical scan — a tree-sitter resolver backed by a
/// project index is deferred to a follow-up ticket.
const DEFINITION_KEYWORDS: &[&str] = &[
    "fn",
    "func",
    "function",
    "def",
    "class",
    "struct",
    "enum",
    "trait",
    "interface",
    "type",
    "const",
    "let",
    "var",
    "static",
    "mod",
    "namespace",
    "impl",
    "package",
    "macro_rules",
];

/// First line index (0-based) whose text declares `word`, or `None` when no
/// definition-shaped line is found.
pub fn find_definition_line(lines: &[&str], word: &str) -> Option<usize> {
    lines.iter().position(|line| line_defines(line, word))
}

/// A line "defines" `word` when it either opens with a `word =` / `word :=`
/// assignment or places `word` immediately after a definition keyword. Both
/// arms enforce whole-word boundaries so `args` never matches `argsmap`.
fn line_defines(line: &str, word: &str) -> bool {
    let trimmed = line.trim_start();
    if let Some(rest) = trimmed.strip_prefix(word) {
        let bounded = rest
            .chars()
            .next()
            .is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
        let rest = rest.trim_start();
        if bounded && (rest.starts_with(":=") || (rest.starts_with('=') && !rest.starts_with("==")))
        {
            return true;
        }
    }
    let mut prev: Option<&str> = None;
    for token in trimmed
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|t| !t.is_empty())
    {
        if token == word && prev.is_some_and(|p| DEFINITION_KEYWORDS.contains(&p)) {
            return true;
        }
        prev = Some(token);
    }
    false
}

pub struct ActionOutcome {
    pub should_exit: bool,
    pub state_changed: bool,
}

impl AppState {
    pub fn station_chat_center(&self) -> bool {
        self.center_tab.is_some() && self.multipane.is_none()
    }

    pub fn station_center_tab(&self) -> StationCenterTab {
        self.center_tab.unwrap_or_default()
    }

    pub fn select_station_center(&mut self, tab: StationCenterTab) {
        if self.station_chat_center() {
            self.center_tab = Some(tab);
        }
        self.focus = tab.pane();
        self.terminal_pane_active = tab == StationCenterTab::Terminal;
        self.mode = Mode::Normal;
    }

    pub fn terminal_pane_ended(&mut self) {
        self.terminal_pane_active = false;
        if self.station_chat_center() {
            self.center_tab = Some(StationCenterTab::Chat);
            if self.focus == PaneId::Notes {
                self.mode = Mode::Normal;
            }
        } else {
            self.focus = PaneId::Editor;
        }
    }

    pub fn focus_file_tree(&mut self) {
        self.file_tree.open = true;
        self.focus = if self.station_chat_center() {
            PaneId::FileTree
        } else {
            PaneId::Editor
        };
        self.mode = Mode::Normal;
    }

    pub fn tree_focused(&self) -> bool {
        if self.station_chat_center() {
            self.focus == PaneId::FileTree
        } else {
            self.file_tree.open && self.focus == PaneId::Editor
        }
    }

    pub fn toggle_file_tree(&mut self) {
        if self.station_chat_center() && self.tree_focused() {
            self.select_station_center(self.station_center_tab());
        } else if self.station_chat_center() || !self.file_tree.open {
            self.file_tree.root = self.workspace_root.clone();
            self.focus_file_tree();
        } else {
            self.file_tree.open = false;
        }
    }

    pub fn focus_pane(&mut self, pane: PaneId) {
        if self.station_chat_center() {
            match pane {
                PaneId::Editor => return self.select_station_center(StationCenterTab::Editor),
                PaneId::Notes => {
                    let tab = if self.terminal_pane_active {
                        StationCenterTab::Terminal
                    } else {
                        StationCenterTab::Chat
                    };
                    return self.select_station_center(tab);
                }
                PaneId::FileTree => return self.focus_file_tree(),
                _ => {}
            }
        }
        self.focus = pane;
    }

    pub fn new(workspace_root: PathBuf, editor: Buffer, notes: Buffer) -> Self {
        let file_tree = FileTreeState {
            root: workspace_root.clone(),
            ..FileTreeState::default()
        };
        let fuzzy_search = FuzzySearchState {
            root: workspace_root.clone(),
            ..FuzzySearchState::default()
        };
        Self {
            center_tab: None,
            launched_with_file_path: false,
            pending_count: None,
            gitignored_dirs: Vec::new(),
            workspace_root,
            workspace_access: WorkspaceAccess::default(),
            auto_notice: None,
            buffers: vec![editor, notes],
            active_editor_buffer_id: 0,
            notes_buffer_id: 1,
            agents: AgentsState::default(),
            mode: Mode::Normal,
            focus: PaneId::Editor,
            logs: LogBuffer::new(DEFAULT_LOG_CAPACITY),
            job: JobState { paused: false },
            change_review: ChangeReview::default(),
            metrics: Metrics {
                last_render_ms: 0,
                frame_count: 0,
                last_action: None,
            },
            prompt: None,
            show_help: false,
            status: None,
            verification_status: None,
            verification: crate::VerificationPanel::default(),
            settings: Settings::default(),
            debug: false,
            file_tree,
            fuzzy_search,
            editor_search: EditorSearch::default(),
            search_prompt: None,
            yank: None,
            yank_kind: YankKind::Char,
            jumplist: JumpList::new(),
            command_line: None,
            ui_selection: None,
            definition_popup: None,
            help_scroll: 0,
            logs_scroll: 0,
            syntax_status: String::new(),
            syntax_debug: None,
            genome_reports: HashMap::new(),
            last_genome_diff: None,
            genome_computing: false,
            last_source_change_seen: None,
            genome_turn_modified: HashMap::new(),
            genome_mission_modified: HashMap::new(),
            genome_turn_active: HashSet::new(),
            genome_retry_count: 0,
            genome_retry_counts: HashMap::new(),
            compile_retry_counts: HashMap::new(),
            pending_claim_retries: Vec::new(),
            pending_interventions: Vec::new(),
            genome_eval_batches: HashMap::new(),
            genome_save_eval_pending: None,
            gate_monitor_scroll: 0,
            selected_skill: 0,
            skill_reader_open: false,
            skill_filter: String::new(),
            skill_filter_editing: false,
            gate_monitor_last_max_scroll: usize::MAX,
            gate_monitor_sub_view: GateMonitorSubView::default(),
            show_substrate_overlay: false,
            substrate_overlay_tab: SubstrateOverlayTab::default(),
            substrate_overlay_scroll: 0,
            substrate_overlay_last_max_scroll: usize::MAX,
            substrate: crate::substrate::SubstrateState::default(),
            terminal_pane_active: false,
            terminal_select_regions: Vec::new(),
            multipane: None,
            terminal_popup: TerminalPopupState::default(),
        }
    }

    pub fn buffer_mut(&mut self, id: usize) -> Option<&mut Buffer> {
        self.buffers.get_mut(id)
    }

    pub fn buffer(&self, id: usize) -> Option<&Buffer> {
        self.buffers.get(id)
    }

    pub fn editor_buffer(&self) -> &Buffer {
        &self.buffers[self.active_editor_buffer_id]
    }

    pub fn editor_buffer_mut(&mut self) -> &mut Buffer {
        &mut self.buffers[self.active_editor_buffer_id]
    }

    pub fn notes_buffer(&self) -> &Buffer {
        &self.buffers[self.notes_buffer_id]
    }

    pub fn notes_buffer_mut(&mut self) -> &mut Buffer {
        &mut self.buffers[self.notes_buffer_id]
    }

    pub fn has_unsaved_editor_buffers(&self) -> bool {
        self.buffers
            .iter()
            .enumerate()
            .any(|(id, buf)| id != self.notes_buffer_id && buf.is_dirty())
    }

    fn find_editor_buffer_by_path(&self, path: &Path) -> Option<usize> {
        let mut editors = self
            .buffers
            .iter()
            .enumerate()
            .filter_map(|(id, buf)| (id != self.notes_buffer_id).then_some((id, buf.path()?)));
        // Exact paths also cover files that have disappeared since opening.
        if let Some((id, _)) = editors.clone().find(|(_, p)| *p == path) {
            return Some(id);
        }
        let target = path.canonicalize().ok()?;
        editors.find_map(|(id, p)| {
            (p == &target || p.canonicalize().is_ok_and(|found| found == target)).then_some(id)
        })
    }

    /// Pickers can open an alias of a file already held under a different name.
    pub fn editor_has_path(&self, path: &Path) -> bool {
        self.find_editor_buffer_by_path(path) == Some(self.active_editor_buffer_id)
    }

    fn activate_cached_editor(&mut self, id: usize) {
        self.active_editor_buffer_id = id;
        self.select_station_center(StationCenterTab::Editor);
        self.mode = Mode::Normal;
        // The watcher may not cover this path (including files outside the
        // workspace). Reuse its conflict rules before restoring the cursor.
        if self.editor_buffer_mut().reload_if_clean() == crate::buffer::ReloadOutcome::Conflict {
            self.status = Some("File changed on disk. Review the changes before saving".into());
        }
    }

    fn notes_focused(&self) -> bool {
        self.focus == PaneId::Notes
            || (self.focus == PaneId::JobOutput && self.agents.dock_tab == AgentOpsTab::Scratchpad)
    }

    pub fn focused_buffer_mut(&mut self) -> Option<&mut Buffer> {
        match self.focus {
            PaneId::Editor => Some(self.editor_buffer_mut()),
            _ if self.notes_focused() => Some(self.notes_buffer_mut()),
            _ => None,
        }
    }

    pub fn set_viewport(&mut self, pane: PaneId, viewport: Viewport) {
        match pane {
            PaneId::Editor => {
                let buf = self.editor_buffer_mut();
                buf.viewport = viewport;
            }
            PaneId::Notes => {
                let buf = self.notes_buffer_mut();
                buf.viewport = viewport;
            }
            _ => {}
        }
    }

    pub fn line_col(&self) -> (usize, usize) {
        let buf = self.editor_buffer();
        (buf.cursor.line + 1, buf.cursor.col + 1)
    }

    /// Tagged view over the underlying `yank` + `yank_kind` storage. Returns
    /// `None` when the register is empty.
    pub fn yank_register(&self) -> Option<YankRegister> {
        let text = self.yank.clone()?;
        Some(match self.yank_kind {
            YankKind::Line => YankRegister::LineWise(text),
            YankKind::Char => YankRegister::CharWise(text),
        })
    }

    /// Write into the unnamed register, splitting back into the flat storage
    /// that legacy readers (clipboard sync, mouse drag autocopy) continue to
    /// consult.
    pub fn set_yank_register(&mut self, register: YankRegister) {
        match register {
            YankRegister::LineWise(text) => {
                self.yank = Some(text);
                self.yank_kind = YankKind::Line;
            }
            YankRegister::CharWise(text) => {
                self.yank = Some(text);
                self.yank_kind = YankKind::Char;
            }
        }
    }

    pub fn clear_yank_register(&mut self) {
        self.yank = None;
        self.yank_kind = YankKind::Char;
    }

    /// JumpEntry for the currently focused editor cursor. Cheap; called on
    /// every `n`/`N`/`/` confirm so it avoids any clones.
    pub fn current_jump_entry(&self) -> JumpEntry {
        let buf = self.editor_buffer();
        JumpEntry {
            buffer_id: self.active_editor_buffer_id,
            line: buf.cursor.line,
            col: buf.cursor.col,
        }
    }

    /// Re-run the live `/` search after the prompt input changes via a
    /// non-`Action::SearchPromptInput` path — currently only bracketed
    /// paste. Keeps the cursor on the first match relative to the position
    /// the prompt opened at, matching vim's incsearch behaviour.
    pub fn recompute_incremental_search(&mut self) {
        action_apply::run_incremental_search(self);
    }

    pub fn receive_log(&mut self, line: impl Into<String>) {
        self.logs.push(line);
        if self.job.paused {
            // When paused, keep the currently visible log window stable by increasing the
            // "scroll from bottom" offset as new lines arrive.
            self.logs_scroll = self.logs_scroll.saturating_add(1);
        }
    }
}

#[cfg(test)]
#[path = "tests/state.rs"]
mod tests;
