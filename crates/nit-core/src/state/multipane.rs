use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::state::{AgentLaneKind, RosterTreeSelection};

use super::defaults::{chat_thread_scroll_default, default_swarm_mission, default_swarm_template};

/// Per-pane chat session anchored at its own working directory.
/// `selected_agent_id` drives mode: `Some` ⇒ chat for that lane, `None` ⇒
/// roster picker. `agent_id` retains the legacy `--backend <specific-id>`
/// pre-picked lane and stays empty otherwise until the operator commits.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PaneSession {
    pub pane_id: usize,
    pub agent_id: String,
    pub cwd: PathBuf,
    pub chat_input: String,
    #[serde(default)]
    pub swarm_draft_target: Option<super::SwarmDraftTarget>,
    pub chat_input_cursor: usize,
    pub chat_input_selection_anchor: Option<usize>,
    pub chat_input_scroll: usize,
    pub chat_prompt_history: Vec<String>,
    pub chat_prompt_history_pos: Option<usize>,
    /// In-flight draft preserved while walking history with Up/Down.
    /// Lens-B aliases it to/from `AgentsState::chat_prompt_history_draft`
    /// per keystroke so per-pane history nav matches single-pane semantics.
    #[serde(default)]
    pub chat_prompt_history_draft: Option<String>,
    pub dir_search: Option<DirSearchState>,
    pub mission_id: Option<String>,
    /// Synthetic chat mission id scoped to this pane and directory visit.
    #[serde(default, skip_serializing)]
    pub chat_mission_id: String,
    /// Old chats stay in the transcript and retain their dispatch workspace.
    #[serde(skip)]
    pub previous_chats: BTreeMap<String, PathBuf>,
    /// Swarm mission ids bound to this pane this session — used by
    /// `/abort all` to scope cancellation without scanning all missions.
    #[serde(default)]
    pub mission_ids: Vec<String>,
    #[serde(default)]
    pub roster_cursor: usize,
    /// Top visible row of the per-pane roster viewport. Lets the operator
    /// scroll a tall roster (Backend → Agent → Size leaves) inside a small
    /// pane. Clamped each render to `total_rows.saturating_sub(height)`.
    #[serde(default)]
    pub roster_scroll: usize,
    /// Allow inspecting other rows with the wheel until the next cursor move.
    #[serde(skip)]
    pub roster_manual_scroll: bool,
    /// Per-pane fold set for Size/Role tree branches. Pane-local so panes
    /// can show different folds without bleeding into Agent OPS.
    #[serde(skip)]
    pub roster_collapsed_agent_ids: HashSet<String>,
    /// Selected leaf inside the focused agent's Size/Role tree. `None`
    /// while the cursor is on a Backend or Agent row.
    #[serde(skip)]
    pub roster_tree_selected: Option<RosterTreeSelection>,
    /// Defaults to the `CONSOLE_SCROLL_BOTTOM` sentinel — wheel / PgUp /
    /// PgDn handlers MUST resolve it to `max_scroll` before applying a
    /// delta, otherwise scrolling up from bottom jumps to row 0.
    #[serde(default = "chat_thread_scroll_default")]
    pub chat_thread_scroll: usize,
    /// Renderer-cached `max_scroll` for this pane's chat thread, written every
    /// frame by `agent_console_view::render_pane`. Wheel / PgUp / PgDn handlers
    /// read this instead of re-deriving the layout, so their clamp bound matches
    /// the renderer's exactly. Re-deriving it drifted from the real thread area
    /// (chrome + dir-search overlay + dynamic input height) and made scrolling
    /// snap to an extreme. Transient (not persisted).
    #[serde(skip)]
    pub chat_thread_last_max_scroll: usize,
    /// Lane id chosen for this pane. `None` ⇒ render roster picker; `Some`
    /// ⇒ render chat (lane materialises lazily as `<base>#mp-pane-NN` on
    /// commit). Pre-populated by `--backend <specific-id>`.
    #[serde(default)]
    pub selected_agent_id: Option<String>,
    /// Backend kind auto-expanded by the cursor's current position.
    /// Cleared and re-set on every cursor move so only one group is
    /// ever auto-expanded at a time.
    #[serde(skip)]
    pub auto_expanded_backend: Option<AgentLaneKind>,
    /// Agent id whose Size leaves are auto-expanded by the cursor's
    /// current position. Cleared when the cursor leaves the agent row.
    #[serde(skip)]
    pub auto_expanded_agent: Option<String>,
    #[serde(default = "default_swarm_template")]
    pub swarm_template: String,
    #[serde(default = "default_swarm_mission")]
    pub swarm_mission: String,
    /// Watermark flipped to `true` the first time this pane successfully
    /// dispatches a prompt. Gates the artifact-callout decoration so a
    /// freshly-selected agent doesn't show `(see ARTIFACTS)` before any
    /// mission has run.
    #[serde(default)]
    pub has_run_mission: bool,
    /// Per-pane reasoning-effort overrides keyed by base agent id, read
    /// before falling back to `AgentsState` defaults. Roster click writes
    /// here only — global maps stay untouched until dispatch.
    #[serde(default)]
    pub selected_effort: BTreeMap<String, String>,
    #[serde(skip)]
    pub selection: Option<PaneSelection>,
    /// Per-pane `Ctrl+\` flag: when set this pane renders an OS-shell terminal
    /// instead of chat. Session-local — a relaunched pane starts in chat mode
    /// (the prior shell is already gone). The event loop owns the PtySession.
    #[serde(skip)]
    pub terminal_active: bool,
    /// Optional command spawned directly in this pane's PTY. Transient because
    /// commands must be supplied explicitly on every launch.
    #[serde(skip)]
    pub terminal_command: Option<String>,
}

/// Pane-local text selection. Coordinates are pane-thread row indices
/// (pre-`chat_thread_scroll`) so the highlight survives scroll changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaneSelection {
    pub anchor_line: usize,
    pub anchor_col: usize,
    pub end_line: usize,
    pub end_col: usize,
}

impl PaneSession {
    /// Construct a default `PaneSession` bound to the given pane id. The
    /// caller wires `cwd`, `selected_agent_id`, etc. afterwards as needed.
    pub fn for_pane(pane_id: usize) -> Self {
        Self {
            pane_id,
            ..Self::default()
        }
    }
}

impl Default for PaneSession {
    fn default() -> Self {
        Self {
            pane_id: 0,
            agent_id: String::new(),
            cwd: PathBuf::new(),
            chat_input: String::new(),
            swarm_draft_target: None,
            chat_input_cursor: 0,
            chat_input_selection_anchor: None,
            chat_input_scroll: 0,
            chat_prompt_history: Vec::new(),
            chat_prompt_history_pos: None,
            chat_prompt_history_draft: None,
            dir_search: None,
            mission_id: None,
            chat_mission_id: String::new(),
            previous_chats: BTreeMap::new(),
            mission_ids: Vec::new(),
            roster_cursor: 0,
            roster_scroll: 0,
            roster_manual_scroll: false,
            roster_collapsed_agent_ids: HashSet::new(),
            roster_tree_selected: None,
            chat_thread_scroll: chat_thread_scroll_default(),
            chat_thread_last_max_scroll: 0,
            selected_agent_id: None,
            auto_expanded_backend: None,
            auto_expanded_agent: None,
            swarm_template: default_swarm_template(),
            swarm_mission: default_swarm_mission(),
            has_run_mission: false,
            selected_effort: BTreeMap::new(),
            selection: None,
            terminal_active: false,
            terminal_command: None,
        }
    }
}

/// Directory-search overlay carried by an active pane. The runner matches
/// `generation` on inbound results so a stale walk can never overwrite a
/// newer query.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DirSearchState {
    pub query: String,
    pub query_cursor: usize,
    pub results: Vec<PathBuf>,
    pub selected: usize,
    pub base: PathBuf,
    #[serde(default)]
    pub generation: u64,
    /// Toggled by `f` in the search bar.
    #[serde(default)]
    pub show_hidden: bool,
    /// Index of the first row rendered in the dropdown viewport.
    /// `selected - view_offset` is the visual row of the highlight.
    #[serde(default)]
    pub view_offset: usize,
    /// Last rendered visible row count, cached so move helpers can clamp
    /// the viewport without access to the layout rect.
    #[serde(skip)]
    pub last_visible: u16,
    /// Bookmark set of paths the operator has expanded in browse mode
    /// (empty needle). The walker inlines one level of children for each
    /// path here so the renderer can show an in-place tree.
    #[serde(skip)]
    pub expanded: HashSet<PathBuf>,
}

/// Top-level state for the multipane launch mode. When `AppState.multipane`
/// is `Some`, the standard single-pane `app::runner::run_loop` is never
/// entered — the multipane event loop owns rendering and input.
///
/// `backend_agent_id` is the operator's `--backend` argument verbatim
/// (empty when `--backend` was omitted). `backend_filter` is the parsed
/// scope: `None` ⇒ full roster, `Some(family)` ⇒ filter to family lanes,
/// `Some(specific-id)` ⇒ pre-pick every pane.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MultipaneState {
    pub backend_agent_id: String,
    pub panes: Vec<PaneSession>,
    pub focused: usize,
    pub grid_cols: usize,
    pub grid_rows: usize,
    #[serde(default)]
    pub backend_filter: Option<String>,
    /// Toggled by F1 / `?` in chat mode with empty input. Skipped from
    /// serde because UI overlay state should not survive a relaunch.
    #[serde(skip)]
    pub help_open: bool,
}

#[cfg(test)]
#[path = "../tests/multipane.rs"]
mod tests;
