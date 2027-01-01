use nit_core::{
    AgentAlertSeverity, AgentLaneKind, AgentMessage, AgentOpsTab, AgentStatus, AppState,
    EvidenceItem, GlobalArchiveEntry, GlobalArchiveSourceKind, McpConnectionState, PaneId,
    RosterTreeBranch, RosterTreeSelection, SavedRunHistoryFilter, UiSelectionPane,
};
use ratatui::{
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph},
    Frame,
};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use time::OffsetDateTime;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::app::SWARM_ROLE_OPTIONS as ROSTER_ROLE_OPTIONS;
use crate::swarm::{
    chat_clone_base_id, clone_callsign, compact_agent_display_id, is_any_clone_agent_id,
    is_chat_clone_agent_id, normalize_role_label, SwarmDashboardView, SwarmPersistenceView,
    SwarmRuntime, SwarmTaskArtifacts, SWARM_CLONE_INFIX,
};
use crate::theme::{dim_bg_towards, Theme};
use crate::widgets::text_selection::apply_ui_selection;

pub fn mission_index_for_body_line(state: &AppState, body_line: usize) -> Option<usize> {
    mission_body_meta(state, body_line).map(|meta| meta.mission_idx)
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum RosterBodyNode {
    Backend {
        backend: AgentLaneKind,
    },
    BackendNotice,
    Agent,
    Branch {
        branch: RosterTreeBranch,
    },
    Leaf {
        branch: RosterTreeBranch,
        leaf_idx: usize,
    },
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum RosterSelectableRow {
    Backend { backend: AgentLaneKind },
    Agent { agent_idx: usize },
}

pub struct RosterBodyMeta {
    pub agent_idx: Option<usize>,
    pub node: RosterBodyNode,
}

pub fn roster_meta_for_body_line(state: &AppState, body_line: usize) -> Option<RosterBodyMeta> {
    roster_body_meta(state, body_line)
}

pub fn roster_body_offset(state: &AppState) -> usize {
    roster_header_offsets(state).body_offset
}

pub fn roster_selection_rows(state: &AppState) -> Vec<RosterSelectableRow> {
    let mut out = Vec::with_capacity(state.agents.agents.len().saturating_add(5));
    for (backend, agent_indices) in roster_grouped_agent_indices(state) {
        out.push(RosterSelectableRow::Backend { backend });
        if !roster_backend_is_expanded(state, backend) {
            continue;
        }
        out.extend(
            agent_indices
                .into_iter()
                .map(|agent_idx| RosterSelectableRow::Agent { agent_idx }),
        );
    }
    out
}

pub fn roster_selected_row(state: &AppState) -> Option<RosterSelectableRow> {
    let grouped = roster_grouped_agent_indices(state);
    if let Some(backend) = state.agents.roster_selected_backend {
        if grouped.iter().any(|(kind, _)| *kind == backend) {
            return Some(RosterSelectableRow::Backend { backend });
        }
    }

    if roster_agent_display_order(state).contains(&state.agents.roster_selected) {
        return Some(RosterSelectableRow::Agent {
            agent_idx: state.agents.roster_selected,
        });
    }

    if let Some(agent) = state.agents.agents.get(state.agents.roster_selected) {
        let backend = roster_backend_group_for_agent(agent);
        if grouped.iter().any(|(kind, _)| *kind == backend) {
            return Some(RosterSelectableRow::Backend { backend });
        }
    }

    grouped
        .into_iter()
        .next()
        .map(|(backend, _)| RosterSelectableRow::Backend { backend })
}

pub fn roster_swarm_template_line_idx(state: &AppState) -> usize {
    roster_header_offsets(state).template_line
}

pub fn roster_swarm_mission_line_idx(state: &AppState) -> usize {
    roster_header_offsets(state).mission_line
}

pub fn roster_multiway_mood_line_idx(state: &AppState) -> Option<usize> {
    roster_header_offsets(state).mood_line
}

pub fn roster_multiway_mode_line_idx(state: &AppState) -> Option<usize> {
    roster_header_offsets(state).mode_line
}

pub fn roster_multiway_buttons_line_idx(state: &AppState) -> Option<usize> {
    roster_header_offsets(state).buttons_line
}

mod roster_header;
pub(crate) use roster_header::RosterChoice;

// Phase 9 multiway selector rows + action buttons, rendered only under
// `multiway_enabled`. Each constant is byte-for-byte the styled line emitted by
// `roster_multiway_selector_line` / `roster_multiway_buttons_line`, so the
// column hit-tests below — which scan these constants for ` token ` spans — map
// to the exact columns the operator sees.
const ROSTER_MULTIWAY_MOOD_LINE: &str = " Mood:      explore   balanced   exploit ";
const ROSTER_MULTIWAY_MODE_LINE: &str = " Mode:      linear   multiway ";
const ROSTER_MULTIWAY_BUTTONS_LINE: &str = " [ Live view ]   [ Graph ] ";

fn roster_line_word_hit<T: Copy>(
    line: &'static str,
    col: usize,
    words: &[(&'static str, T)],
) -> Option<T> {
    for &(label, value) in words {
        let needle = format!(" {label} ");
        let Some(start) = line.find(needle.as_str()) else {
            continue;
        };
        let end = start.saturating_add(needle.len());
        if col >= start && col < end {
            return Some(value);
        }
    }
    None
}

/// One of the two clickable action buttons on the Phase 9 multiway roster row.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum RosterMultiwayButton {
    LiveView,
    Graph,
}

pub fn roster_multiway_mood_hit(col: usize) -> Option<nit_core::MultiwaySearchMood> {
    use nit_core::MultiwaySearchMood::{Balanced, Exploit, Explore};
    roster_line_word_hit(
        ROSTER_MULTIWAY_MOOD_LINE,
        col,
        &[
            ("explore", Explore),
            ("balanced", Balanced),
            ("exploit", Exploit),
        ],
    )
}

pub fn roster_multiway_mode_hit(col: usize) -> Option<bool> {
    roster_line_word_hit(
        ROSTER_MULTIWAY_MODE_LINE,
        col,
        &[("linear", false), ("multiway", true)],
    )
}

pub fn roster_multiway_button_hit(col: usize) -> Option<RosterMultiwayButton> {
    use RosterMultiwayButton::{Graph, LiveView};
    roster_line_word_hit(
        ROSTER_MULTIWAY_BUTTONS_LINE,
        col,
        &[("Live view", LiveView), ("Graph", Graph)],
    )
}

pub fn roster_role_cell_hit(col: usize, width: usize) -> bool {
    let widths = roster_column_widths(width);
    let start = 1usize; // selection marker prefix
    let end = start.saturating_add(widths.first().copied().unwrap_or(0));
    col >= start && col < end
}

const ARROW_PRIMARY: char = '↳';
// Keep unselected rows distinct from the cursor in ASCII terminals too.
const ARROW_FALLBACK: char = '-';
const CURSOR_PRIMARY: char = '➜';
const CURSOR_FALLBACK: char = '>';
const TREE_CLOSED_PRIMARY: char = '▸';
const TREE_CLOSED_FALLBACK: char = '>';
const TREE_OPEN_PRIMARY: char = '▾';
const TREE_OPEN_FALLBACK: char = 'v';

fn roster_lane_backend_accent(backend: AgentLaneKind, theme: &Theme) -> Color {
    match backend {
        AgentLaneKind::Codex => theme.title,
        AgentLaneKind::Claude => theme.accent,
        AgentLaneKind::Gemini => theme.accent,
        AgentLaneKind::Mock => theme.border,
        AgentLaneKind::Unknown => theme.title,
    }
}

struct RosterHeaderOffsets {
    template_line: usize,
    mission_line: usize,
    /// Phase 9 rows, `Some` only under `multiway_enabled`; `None` keeps the
    /// off-path layout byte-identical (no rows pushed, nothing below shifts).
    mood_line: Option<usize>,
    mode_line: Option<usize>,
    buttons_line: Option<usize>,
    blank_after_mission: usize,
    table_header: usize,
    table_separator: usize,
    body_offset: usize,
}

fn roster_header_offsets(state: &AppState) -> RosterHeaderOffsets {
    // One column heading and one rule. Offsets never depend on lane count.
    let template_line = roster_header::BACKEND_COUNT + 2;
    let mission_line = template_line.saturating_add(1);

    // Phase 9: under `multiway_enabled` a Mood row, a Mode row, and a
    // Live view / Graph button row slot in directly after Mission, pushing every
    // following offset down by three. Off, the rows are absent and nothing
    // shifts, so the legacy layout stays byte-identical.
    let multiway = state.agents.multiway_enabled;
    let mood_line = multiway.then(|| mission_line.saturating_add(1));
    let mode_line = multiway.then(|| mission_line.saturating_add(2));
    let buttons_line = multiway.then(|| mission_line.saturating_add(3));
    let multiway_rows = if multiway { 3 } else { 0 };

    let blank_after_mission = mission_line.saturating_add(1).saturating_add(multiway_rows);
    let table_header = blank_after_mission.saturating_add(1);
    let table_separator = table_header.saturating_add(1);
    let body_offset = table_separator.saturating_add(1);

    RosterHeaderOffsets {
        template_line,
        mission_line,
        mood_line,
        mode_line,
        buttons_line,
        blank_after_mission,
        table_header,
        table_separator,
        body_offset,
    }
}

fn arrow_glyph() -> char {
    // Allow users/CI to opt into ASCII-safe markers if the font lacks the arrow glyph.
    if std::env::var("NIT_ASCII_FALLBACK").is_ok() {
        ARROW_FALLBACK
    } else {
        ARROW_PRIMARY
    }
}

fn cursor_glyph() -> char {
    // Keep this in lock-step with `arrow_glyph()` so users can flip one env var to avoid Unicode.
    if std::env::var("NIT_ASCII_FALLBACK").is_ok() {
        CURSOR_FALLBACK
    } else {
        CURSOR_PRIMARY
    }
}

fn tree_closed_glyph() -> char {
    if std::env::var("NIT_ASCII_FALLBACK").is_ok() {
        TREE_CLOSED_FALLBACK
    } else {
        TREE_CLOSED_PRIMARY
    }
}

fn tree_open_glyph() -> char {
    if std::env::var("NIT_ASCII_FALLBACK").is_ok() {
        TREE_OPEN_FALLBACK
    } else {
        TREE_OPEN_PRIMARY
    }
}

fn is_swarm_clone_agent_id(agent_id: &str) -> bool {
    agent_id.split_once(SWARM_CLONE_INFIX).is_some()
}

fn swarm_clone_label_parts(agent_id: &str) -> Option<(&str, &str)> {
    let (_base, rest) = agent_id.split_once(SWARM_CLONE_INFIX)?;
    let rest = rest.trim();
    if rest.is_empty() {
        return None;
    }

    let (mission_id, suffix) = rest.split_at(rest.rfind("-clone-")?);
    let mission_id = mission_id.trim();
    let suffix = suffix.trim_start_matches('-').trim();
    if mission_id.is_empty() || suffix.is_empty() {
        return None;
    }
    Some((mission_id, suffix))
}

fn compact_swarm_clone_suffix(suffix: &str) -> String {
    let parts = suffix
        .split('-')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>();
    if parts.is_empty() {
        suffix.trim().to_string()
    } else {
        parts.join(" ")
    }
}

fn swarm_assigned_roles_for_agent(
    dashboard: &SwarmDashboardView,
    agent_id: &str,
) -> Option<String> {
    let mut roles: Vec<String> = Vec::new();
    for task in dashboard
        .tasks
        .iter()
        .filter(|task| task.agent_id == agent_id)
    {
        let Some(role) = task
            .role
            .as_deref()
            .and_then(normalize_role_label)
            .filter(|role| !role.is_empty())
        else {
            continue;
        };
        if roles.iter().any(|existing| existing == &role) {
            continue;
        }
        roles.push(role);
    }
    if roles.is_empty() {
        None
    } else {
        Some(roles.join("+"))
    }
}

fn swarm_clone_display_label(agent_id: &str, role: Option<&str>) -> Option<String> {
    let (_base, rest) = agent_id.split_once(SWARM_CLONE_INFIX)?;
    let rest = rest.trim();
    if rest.is_empty() {
        return None;
    }

    let role = role
        .map(str::trim)
        .filter(|role| !role.is_empty())
        .map(normalize_roster_role_hint);

    let label = clone_callsign(agent_id).unwrap_or_else(|| {
        let suffix = swarm_clone_label_parts(agent_id).map_or(rest, |(_, suffix)| suffix);
        compact_swarm_clone_suffix(suffix)
    });
    Some(match role {
        Some(role) => format!("{label} [{role}]"),
        None => label,
    })
}

fn normalize_roster_role_hint(raw: &str) -> String {
    let role = raw.trim();
    if role.eq_ignore_ascii_case("all") {
        return "all".into();
    }
    normalize_role_label(role).unwrap_or_else(|| role.to_ascii_lowercase())
}

fn table_role_label(role: &str) -> String {
    let role = role.trim();
    if role.is_empty() {
        return String::new();
    }

    // Keep existing role casing/labels, but force a single canonical display spelling for this
    // legacy role variant.
    if normalize_role_label(role).as_deref() == Some("computational-research") {
        return "computational-research".into();
    }

    role.to_string()
}

pub fn alert_index_for_body_line(
    state: &AppState,
    width: usize,
    mut body_line: usize,
) -> Option<usize> {
    for (index, alert) in state.agents.alerts.iter().enumerate() {
        let count = alert_rows(alert, width.max(18)).len();
        if body_line < count {
            return Some(index);
        }
        body_line -= count;
    }
    None
}

fn roster_shows_backend_notice(state: &AppState, backend: AgentLaneKind) -> bool {
    backend == AgentLaneKind::Gemini && !state.agents.gemini_models_loading
}

fn roster_body_meta(state: &AppState, body_line: usize) -> Option<RosterBodyMeta> {
    let show_roles = matches!(
        state
            .agents
            .swarm_default_template
            .to_ascii_lowercase()
            .as_str(),
        "bulk" | "parallel"
    );
    let mut cursor = 0usize;
    for (backend, agent_indices) in roster_grouped_agent_indices(state) {
        if body_line == cursor {
            return Some(RosterBodyMeta {
                agent_idx: None,
                node: RosterBodyNode::Backend { backend },
            });
        }
        cursor = cursor.saturating_add(1);
        if !roster_backend_is_expanded(state, backend) {
            continue;
        }
        if roster_shows_backend_notice(state, backend) {
            if body_line == cursor {
                return Some(RosterBodyMeta {
                    agent_idx: None,
                    node: RosterBodyNode::BackendNotice,
                });
            }
            cursor += 1;
        }

        for agent_idx in agent_indices {
            let Some(agent) = state.agents.agents.get(agent_idx) else {
                continue;
            };

            if body_line == cursor {
                return Some(RosterBodyMeta {
                    agent_idx: Some(agent_idx),
                    node: RosterBodyNode::Agent,
                });
            }
            cursor = cursor.saturating_add(1);

            if agent_idx == state.agents.roster_selected
                && !is_any_clone_agent_id(&agent.id)
                && !state
                    .agents
                    .roster_tree_collapsed_agent_ids
                    .contains(&agent.id)
            {
                let efforts = state
                    .agents
                    .codex_supported_reasoning_efforts
                    .get(&agent.id)
                    .or_else(|| state.agents.claude_supported_efforts.get(&agent.id))
                    .map(|v| v.as_slice())
                    .unwrap_or(&[]);
                let has_size = !efforts.is_empty();
                let has_roles = show_roles && (agent.is_codex() || agent.is_claude());

                for branch in [RosterTreeBranch::Size, RosterTreeBranch::Role] {
                    if matches!(branch, RosterTreeBranch::Size) && !has_size {
                        continue;
                    }
                    if matches!(branch, RosterTreeBranch::Role) && !has_roles {
                        continue;
                    }

                    if body_line == cursor {
                        return Some(RosterBodyMeta {
                            agent_idx: Some(agent_idx),
                            node: RosterBodyNode::Branch { branch },
                        });
                    }
                    cursor = cursor.saturating_add(1);

                    let leaf_len = match branch {
                        RosterTreeBranch::Size => efforts.len(),
                        RosterTreeBranch::Role => ROSTER_ROLE_OPTIONS.len(),
                    };
                    if body_line < cursor.saturating_add(leaf_len) {
                        return Some(RosterBodyMeta {
                            agent_idx: Some(agent_idx),
                            node: RosterBodyNode::Leaf {
                                branch,
                                leaf_idx: body_line.saturating_sub(cursor),
                            },
                        });
                    }
                    cursor = cursor.saturating_add(leaf_len);
                }
            }
        }
    }
    None
}

struct MissionBodyMeta {
    mission_idx: usize,
    row: usize,
}

/// Cap on how many `assigned_agents` rows a single mission renders. Beyond
/// this we render one "(+N more)" row so a 256-agent mission doesn't blow
/// up the missions tab. Both `mission_body_meta` and `mission_lines`
/// must agree on this; use `mission_visible_agent_lines` everywhere.
const MISSION_VISIBLE_AGENTS_MAX: usize = 8;

fn mission_visible_agent_lines(mission: &nit_core::MissionRecord) -> usize {
    let n = mission.assigned_agents.len();
    if n <= MISSION_VISIBLE_AGENTS_MAX || roster_truncation_disabled() {
        n.max(1)
    } else {
        // First MISSION_VISIBLE_AGENTS_MAX agents + 1 "(+N more)" row.
        MISSION_VISIBLE_AGENTS_MAX + 1
    }
}

fn mission_body_meta(state: &AppState, body_line: usize) -> Option<MissionBodyMeta> {
    let mut cursor = 0usize;
    for (mission_idx, mission) in state.agents.missions.iter().enumerate() {
        let agent_lines = mission_visible_agent_lines(mission);
        let block_height = agent_lines + 2; // summary + phase and team size
        if body_line < cursor + block_height {
            return Some(MissionBodyMeta {
                mission_idx,
                row: body_line - cursor,
            });
        }
        cursor += block_height;
    }
    None
}

/// Follow keyboard selection only. Wheel scrolling can still inspect other rows.
pub(crate) fn position_alert(state: &mut AppState) {
    let agents = &mut state.agents;
    let Some(selected) = agents.alerts.get(agents.alert_selected) else {
        return;
    };
    let width = agents.ops_viewport_width.max(18);
    let height = agents.ops_viewport_height.max(1);
    let top = 2 + agents
        .alerts
        .iter()
        .take(agents.alert_selected)
        .map(|alert| alert_rows(alert, width).len())
        .sum::<usize>();
    let visible = alert_rows(selected, width).len().min(height);
    agents.ops_scroll = agents
        .ops_scroll
        .clamp((top + visible).saturating_sub(height), top);
}

pub(crate) fn position_mission(state: &mut AppState, height: usize) {
    let agents = &mut state.agents;
    if agents.dock_tab != AgentOpsTab::Missions
        || height == 0
        || agents.mission_selected >= agents.missions.len()
    {
        agents.mission_scroll_anchor = None;
        return;
    }
    // Each mission starts with its ID, below the two table header rows.
    let row = 2 + agents.missions[..agents.mission_selected]
        .iter()
        .map(|m| mission_visible_agent_lines(m) + 2)
        .sum::<usize>();
    let anchor = (height, row);
    if agents.mission_scroll_anchor.replace(anchor) != Some(anchor) {
        agents.ops_scroll = agents
            .ops_scroll
            .clamp((row + height.min(2)).saturating_sub(height), row);
    }
}

fn position_compact_roster(state: &mut AppState, rows: &[String], height: usize) {
    if state.agents.dock_tab != AgentOpsTab::Roster || height == 0 {
        state.agents.compact_roster_anchor = None;
        return;
    }
    let max_scroll = rows.len().saturating_sub(height);
    state.agents.ops_scroll = state.agents.ops_scroll.min(max_scroll);
    if max_scroll == 0 {
        state.agents.compact_roster_anchor = None;
        return;
    }
    let first = roster_body_offset(state);
    let cursor = cursor_glyph();
    let selected = rows
        .iter()
        .enumerate()
        .skip(first)
        .find(|(_, line)| line.starts_with(cursor))
        .map_or(first, |(idx, _)| idx);
    let anchor = (height, selected);
    let previous = state.agents.compact_roster_anchor.replace(anchor);
    if previous == Some(anchor) {
        return;
    }
    // Short panes need space for models below a group. Larger panes can
    // show setup again on resize, but still need to follow deep selections.
    let compact = height < first + 2;
    if !compact && previous.is_some_and(|(h, _)| h < first + 2) {
        state.agents.ops_scroll = 0;
    }
    let context = if compact { height.min(4) } else { 1 };
    let start = (selected + context).saturating_sub(height);
    state.agents.ops_scroll = state
        .agents
        .ops_scroll
        .clamp(start, selected)
        .min(max_scroll);
}

mod navigation;
use navigation::footer_line;
pub(crate) use navigation::{areas, tab_at};
pub use navigation::{render_tab_bar, tab_at_column};

pub(crate) fn render_frame(
    frame: &mut Frame,
    area: Rect,
    state: &mut AppState,
    theme: &Theme,
) -> Rect {
    let focused = state.focus == PaneId::JobOutput;
    let border_style = if focused {
        Style::default().fg(theme.border_focused)
    } else {
        Style::default().fg(theme.border)
    };
    let title_color = if focused {
        theme.title_focused
    } else {
        theme.title
    };

    let block = Block::default()
        .borders(Borders::ALL)
        .title(Span::styled(
            "AGENT OPS",
            Style::default()
                .fg(title_color)
                .add_modifier(Modifier::BOLD),
        ))
        .border_style(border_style)
        .style(Style::default().bg(theme.background));
    frame.render_widget(block, area);
    let panels = areas(area);
    state.agents.ops_viewport_width = usize::from(panels.body.width);
    state.agents.ops_viewport_height = usize::from(panels.body.height);
    state.agents.ops_scroll_limit = None;
    render_tab_bar(frame, panels.tabs, state, theme);
    if !panels.footer.is_empty() {
        let footer = footer_line(state, panels.footer.width.into(), theme);
        frame.render_widget(Paragraph::new(footer), panels.footer);
    }
    panels.body
}

/// Key repeats and wheel events scroll the document the user can see. Only
/// reconstruct it before the first frame or if the tab or viewport changed.
pub(crate) fn scroll_limit(
    state: &AppState,
    swarm: &SwarmRuntime,
    width: usize,
    height: usize,
) -> usize {
    let agents = &state.agents;
    if let Some((tab, max)) = agents.ops_scroll_limit {
        if tab == agents.dock_tab
            && width == agents.ops_viewport_width
            && height == agents.ops_viewport_height
        {
            return max;
        }
    }
    current_lines_for_width_with_swarm(state, Some(swarm), width)
        .len()
        .saturating_sub(height)
}

pub fn render(
    frame: &mut Frame,
    area: Rect,
    state: &mut AppState,
    swarm: &SwarmRuntime,
    theme: &Theme,
) {
    let body = render_frame(frame, area, state, theme);
    if body.is_empty() {
        return;
    }
    // Compose the setup rows once. Do not rescan all lanes per visible row.
    let width = body.width as usize;
    let mut setup = Vec::new();
    let rows = if state.agents.dock_tab == AgentOpsTab::Roster {
        setup = roster_header::setup(state, width, theme);
        roster_lines(state, Some(swarm), width, &setup)
    } else {
        current_lines_for_width_with_swarm(state, Some(swarm), width)
    };
    let height = body.height as usize;
    position_compact_roster(state, &rows, height);
    position_mission(state, height);
    let max_scroll = rows.len().saturating_sub(height);
    let scroll = state.agents.ops_scroll.min(max_scroll);
    state.agents.ops_scroll_limit = Some((state.agents.dock_tab, max_scroll));
    state.agents.ops_scroll = scroll;
    let visible = rows
        .iter()
        .enumerate()
        .skip(scroll)
        .take(height)
        .map(|(idx, line)| match setup.get_mut(idx) {
            Some(header) => std::mem::take(header),
            None => ops_styled_line(state, idx, line, width, theme),
        })
        .collect::<Vec<_>>();
    let visible = apply_ui_selection(
        visible,
        state.ui_selection.as_ref(),
        UiSelectionPane::JobOutput,
        theme.selection_bg,
        scroll,
    );
    let visible: Vec<Line<'static>> = visible
        .into_iter()
        .map(crate::widgets::tab_expand::expand_tabs_in_line)
        .collect();
    frame.render_widget(
        Paragraph::new(visible).style(Style::default().bg(ops_table_bg(theme))),
        body,
    );
    super::scroll_indicator::draw_border(frame, body, scroll, max_scroll, theme);
}

pub fn current_lines(state: &AppState) -> Vec<String> {
    current_lines_for_width_with_swarm(state, None, 240)
}

pub fn current_lines_for_width(state: &AppState, width: usize) -> Vec<String> {
    current_lines_for_width_with_swarm(state, None, width)
}

pub fn current_lines_for_width_with_swarm(
    state: &AppState,
    swarm: Option<&SwarmRuntime>,
    width: usize,
) -> Vec<String> {
    let usable = width.max(18);
    match state.agents.dock_tab {
        AgentOpsTab::Roster => {
            let setup = roster_header::setup(state, width, &Theme::default());
            roster_lines(state, swarm, width, &setup)
        }
        AgentOpsTab::Missions => mission_lines(state, usable),
        AgentOpsTab::Dag => dag_lines(state, swarm, usable),
        AgentOpsTab::Evidence => artifacts_lines(state, swarm, usable),
        AgentOpsTab::Mcp => mcp_lines(state, usable),
        AgentOpsTab::Alerts => alert_lines(state, usable),
        // Patch is hidden from the UI; treat it as Diagnostics for legacy state.
        AgentOpsTab::Patch => diagnostics_lines(state, usable),
        AgentOpsTab::Diagnostics => diagnostics_lines(state, usable),
        AgentOpsTab::Scratchpad => scratchpad_lines(state, usable),
    }
}

pub fn roster_agent_display_order(state: &AppState) -> Vec<usize> {
    let mut out: Vec<usize> = Vec::with_capacity(state.agents.agents.len());
    for (backend, agent_indices) in roster_grouped_agent_indices(state) {
        if !roster_backend_is_expanded(state, backend) {
            continue;
        }
        out.extend(agent_indices);
    }
    out
}

pub fn roster_first_agent_idx_for_backend(
    state: &AppState,
    backend: AgentLaneKind,
) -> Option<usize> {
    roster_grouped_agent_indices(state)
        .into_iter()
        .find(|(kind, _)| *kind == backend)
        .and_then(|(_, agent_indices)| agent_indices.into_iter().next())
}

fn roster_backend_group_for_agent(agent: &nit_core::AgentLane) -> AgentLaneKind {
    if agent.is_codex() {
        AgentLaneKind::Codex
    } else if matches!(agent.kind, AgentLaneKind::Claude) {
        AgentLaneKind::Claude
    } else if matches!(agent.kind, AgentLaneKind::Gemini) {
        AgentLaneKind::Gemini
    } else if matches!(agent.kind, AgentLaneKind::Mock) {
        AgentLaneKind::Mock
    } else {
        AgentLaneKind::Unknown
    }
}

fn roster_backend_group_label(kind: AgentLaneKind) -> &'static str {
    match kind {
        AgentLaneKind::Codex => "Codex",
        AgentLaneKind::Claude => "Claude",
        AgentLaneKind::Gemini => "Gemini",
        AgentLaneKind::Mock => "Local",
        AgentLaneKind::Unknown => "Other",
    }
}

/// Cap on how many agent rows we render per backend group. With many
/// clones, the roster would otherwise grow to
/// hundreds of rows in a single backend. The selected agent is always kept
/// visible (replacing the last shown slot when needed) so keyboard
/// navigation never lands on a hidden lane. Total count is surfaced in the
/// backend header label.
const ROSTER_VISIBLE_AGENTS_PER_BACKEND: usize = 12;

/// Set `NIT_ROSTER_NO_TRUNCATE=1` to disable per-backend, per-mission, and
/// chat-pane breather row truncation. Useful when diagnosing a specific
/// hidden clone or auditing a large swarm — caller accepts the
/// taller-than-screen UI as the trade-off.
pub(crate) fn roster_truncation_disabled() -> bool {
    parse_roster_truncation_disabled(std::env::var("NIT_ROSTER_NO_TRUNCATE").ok().as_deref())
}

/// Pure parser split out so the env-var policy is unit-testable without
/// mutating process state. Treats blank, `0`, and `false` (any case) as
/// "truncation enabled" — anything else opts out.
fn parse_roster_truncation_disabled(value: Option<&str>) -> bool {
    match value {
        Some(v) => {
            let v = v.trim();
            !v.is_empty() && v != "0" && !v.eq_ignore_ascii_case("false")
        }
        None => false,
    }
}

/// Compound sort key used by the roster truncation cap. See the comment
/// in `roster_grouped_agent_indices::cap_visible` for the rationale.
///
/// Returned tuple: `(parent_priority, parent_idx, is_clone, secondary)`.
fn roster_group_sort_key(state: &AppState, agent_idx: usize) -> (u8, usize, u8, u8, usize) {
    let Some(agent) = state.agents.agents.get(agent_idx) else {
        return (4, usize::MAX, 0, 4, agent_idx);
    };

    // Clones anchor on their parent lane so they sort right after it
    // regardless of when they were inserted relative to other base lanes.
    // Both swarm clones (`#swarm-…-clone-NN`) and chat clones
    // (`#chat-clone-…`) carry their base id in the prefix; either form
    // counts as a child here.
    let base_id = swarm_clone_base_id_inline(agent.id.as_str())
        .or_else(|| chat_clone_base_id(agent.id.as_str()));

    if let Some(base_id) = base_id {
        let parent_idx = state
            .agents
            .agents
            .iter()
            .position(|lane| lane.id == base_id)
            .unwrap_or(agent_idx);
        let parent_priority = roster_running_priority(state, parent_idx);
        // is_clone = 1 sorts after the parent's own row (is_clone = 0).
        // own_priority surfaces RUNNING clones at the top of the parent's
        // clone block — without it, an idle clone-01 would render before a
        // running clone-02 just because it has a lower agent_idx.
        let own_priority = roster_running_priority(state, agent_idx);
        (parent_priority, parent_idx, 1, own_priority, agent_idx)
    } else {
        // Base lane: its own priority + index. is_clone = 0 ensures it
        // sorts ahead of its own clones in the same group. The 4th slot
        // mirrors own_priority so the tuple shape matches the clone branch.
        let own = roster_running_priority(state, agent_idx);
        (own, agent_idx, 0, own, agent_idx)
    }
}

fn swarm_clone_base_id_inline(agent_id: &str) -> Option<&str> {
    agent_id.split_once(SWARM_CLONE_INFIX).map(|(base, _)| base)
}

/// Sort key for roster truncation: smaller = higher priority = front of
/// list. Running agents (active turn) come first so the visible window
/// always shows what's live; queued agents next; then idle; errored last.
/// Stable sort preserves original roster order among ties.
fn roster_running_priority(state: &AppState, agent_idx: usize) -> u8 {
    let Some(agent) = state.agents.agents.get(agent_idx) else {
        return 4;
    };
    if state.agents.active_turns.contains_key(&agent.id) {
        0
    } else if state
        .agents
        .queued_codex_turns
        .iter()
        .any(|turn| turn.agent_id == agent.id)
        || state
            .agents
            .queued_claude_turns
            .iter()
            .any(|turn| turn.agent_id == agent.id)
    {
        1
    } else {
        match agent.status {
            AgentStatus::Running | AgentStatus::Waiting => 2,
            AgentStatus::Idle => 3,
            AgentStatus::Error => 4,
        }
    }
}

fn roster_grouped_agent_indices(state: &AppState) -> Vec<(AgentLaneKind, Vec<usize>)> {
    let mut codex: Vec<usize> = Vec::new();
    let mut claude: Vec<usize> = Vec::new();
    let mut gemini: Vec<usize> = Vec::new();
    let mut local: Vec<usize> = Vec::new();
    let mut other: Vec<usize> = Vec::new();

    for (idx, agent) in state.agents.agents.iter().enumerate() {
        if agent.shadow {
            continue;
        }
        match roster_backend_group_for_agent(agent) {
            AgentLaneKind::Codex => codex.push(idx),
            AgentLaneKind::Claude => claude.push(idx),
            AgentLaneKind::Gemini => gemini.push(idx),
            AgentLaneKind::Mock => local.push(idx),
            AgentLaneKind::Unknown => other.push(idx),
        }
    }

    let selected = state.agents.roster_selected;
    let truncate = !roster_truncation_disabled();
    let cap_visible = |mut v: Vec<usize>| -> Vec<usize> {
        // Promote running agents to the front so the visible window always
        // reflects the live work, BUT keep clones adjacent to their parent
        // lane. Applied unconditionally — even when the group fits within
        // the visible cap, RUNNING clones should sit above IDLE siblings.
        // The compound key sorts by:
        //   1. parent's running priority — a parent with a running turn
        //      drags its (otherwise-idle) clones to the front with it,
        //      and an idle parent keeps its clones together at its rank;
        //   2. parent's position in `state.agents.agents` — preserves
        //      insertion order between sibling groups (no reshuffling
        //      idle base lanes);
        //   3. is-clone flag — base lane sorts before its own clones in
        //      the same group;
        //   4. clone's OWN running priority — bubbles RUNNING clones to
        //      the top of their parent's clone block, ahead of IDLE
        //      siblings with a lower agent_idx;
        //   5. agent_idx — keeps clone-01 before clone-02 among ties.
        // Without (1)+(2), an idle base lane could land between a running
        // parent and its clones (the bug fixed earlier: clones rendered
        // with `↳ ↳` glyph immediately under a sibling base lane look like
        // children of that sibling).
        v.sort_by_key(|idx| roster_group_sort_key(state, *idx));
        if !truncate || v.len() <= ROSTER_VISIBLE_AGENTS_PER_BACKEND {
            return v;
        }
        // Preserve selection visibility: if the selected agent is in this
        // group but past the cap, swap it into the last visible slot before
        // truncating.
        if let Some(sel_pos) = v.iter().position(|i| *i == selected) {
            if sel_pos >= ROSTER_VISIBLE_AGENTS_PER_BACKEND {
                let last = ROSTER_VISIBLE_AGENTS_PER_BACKEND - 1;
                v.swap(last, sel_pos);
            }
        }
        v.truncate(ROSTER_VISIBLE_AGENTS_PER_BACKEND);
        v
    };

    let mut out: Vec<(AgentLaneKind, Vec<usize>)> = Vec::with_capacity(5);
    if !codex.is_empty() {
        out.push((AgentLaneKind::Codex, cap_visible(codex)));
    }
    // Include Claude / Gemini even with zero lanes when their async probe
    // is in flight, so the "⟳ loading models…" placeholder has a backend
    // group to render under. Without this, the entire backend disappears
    // from the roster until the probe completes.
    if !claude.is_empty() || state.agents.claude_models_loading {
        out.push((AgentLaneKind::Claude, cap_visible(claude)));
    }
    if !gemini.is_empty() || state.agents.gemini_models_loading {
        out.push((AgentLaneKind::Gemini, cap_visible(gemini)));
    }
    if !local.is_empty() {
        out.push((AgentLaneKind::Mock, cap_visible(local)));
    }
    if !other.is_empty() {
        out.push((AgentLaneKind::Unknown, cap_visible(other)));
    }
    out
}

/// Roster entries before the per-backend display cap. These include
/// idle models and workers from other missions.
fn roster_backend_total_counts(state: &AppState) -> Vec<(AgentLaneKind, usize)> {
    let mut codex = 0usize;
    let mut claude = 0usize;
    let mut gemini = 0usize;
    let mut local = 0usize;
    let mut other = 0usize;
    for agent in state.agents.agents.iter() {
        if agent.shadow {
            continue;
        }
        match roster_backend_group_for_agent(agent) {
            AgentLaneKind::Codex => codex += 1,
            AgentLaneKind::Claude => claude += 1,
            AgentLaneKind::Gemini => gemini += 1,
            AgentLaneKind::Mock => local += 1,
            AgentLaneKind::Unknown => other += 1,
        }
    }
    let mut out = Vec::with_capacity(5);
    if codex > 0 {
        out.push((AgentLaneKind::Codex, codex));
    }
    if claude > 0 {
        out.push((AgentLaneKind::Claude, claude));
    }
    if gemini > 0 {
        out.push((AgentLaneKind::Gemini, gemini));
    }
    if local > 0 {
        out.push((AgentLaneKind::Mock, local));
    }
    if other > 0 {
        out.push((AgentLaneKind::Unknown, other));
    }
    out
}

fn roster_backend_is_expanded(state: &AppState, backend: AgentLaneKind) -> bool {
    state
        .agents
        .roster_expanded_backend_kinds
        .contains(&backend)
}

fn claude_default_only(state: &AppState, backend: AgentLaneKind) -> bool {
    backend == AgentLaneKind::Claude
        && !state.agents.claude_models_loading
        && state.agents.claude_models.is_empty()
        && state.agents.claude_models_error.is_some()
}

fn roster_lines(
    state: &AppState,
    swarm: Option<&SwarmRuntime>,
    width: usize,
    setup: &[Line<'_>],
) -> Vec<String> {
    let widths = roster_column_widths(width);
    let compact = widths[2] == 0;
    let selected_row = roster_selected_row(state);
    let mut out = setup.iter().map(ToString::to_string).collect::<Vec<_>>();
    if state.agents.multiway_enabled {
        out.push(ROSTER_MULTIWAY_MOOD_LINE.into());
        out.push(ROSTER_MULTIWAY_MODE_LINE.into());
        out.push(ROSTER_MULTIWAY_BUTTONS_LINE.into());
    }
    out.push(String::new());
    out.push(format!(
        " {} {} {} {} {}",
        fit_left(if compact { "Model" } else { "Model / role" }, widths[0]),
        fit_left(if compact { "Stat" } else { "Status" }, widths[1]),
        fit_right("HB", widths[2]),
        fit_right("Q", widths[3]),
        fit_left("Mission", widths[4]),
    ));
    out.push(work_divider(width.min(240)));

    let show_roles = matches!(
        state
            .agents
            .swarm_default_template
            .to_ascii_lowercase()
            .as_str(),
        "bulk" | "parallel"
    );
    if state.agents.agents.is_empty() {
        out.push(" No agents available.".into());
        out.push(work_divider(width.min(240)));
        return out;
    }

    let mut swarm_dash_by_mission_id: std::collections::HashMap<
        String,
        Option<SwarmDashboardView>,
    > = std::collections::HashMap::new();
    let backend_totals: std::collections::HashMap<AgentLaneKind, usize> =
        roster_backend_total_counts(state).into_iter().collect();
    for (backend, agent_indices) in roster_grouped_agent_indices(state) {
        let backend_selected = selected_row == Some(RosterSelectableRow::Backend { backend });
        let total = backend_totals.get(&backend).copied().unwrap_or(0);
        let expanded = roster_backend_is_expanded(state, backend);
        // Async-probe state for the loader indicator. Claude + Gemini are
        // the only backends whose model list is fetched via subprocess; the
        // flag stays `true` from `init_agents` until `BackendModelsLoaded`
        // lands on the bus.
        let loading_for_backend = match backend {
            AgentLaneKind::Claude => state.agents.claude_models_loading,
            AgentLaneKind::Gemini => state.agents.gemini_models_loading,
            _ => false,
        };
        // Keep discovery status visible in both collapsed and expanded groups.
        let default_only = claude_default_only(state, backend);
        let status_suffix = if loading_for_backend {
            " · ⟳ loading models…"
        } else if default_only {
            if width >= 28 {
                " · CLI default only"
            } else {
                " · default"
            }
        } else {
            ""
        };
        let tree = if expanded {
            tree_open_glyph()
        } else {
            tree_closed_glyph()
        };
        let mut label = format!("{tree} {}", roster_backend_group_label(backend));
        let shown = agent_indices.len();
        let room = width.saturating_sub(1 + label.chars().count() + status_suffix.chars().count());
        if expanded && total > shown {
            let options = [
                format!(" · {shown} of {total} roster entries shown"),
                format!(" · {shown} of {total} shown"),
                format!(" {shown}/{total} shown"),
                format!(" {shown} shown"),
            ];
            if let Some(count) = options.iter().find(|s| s.chars().count() <= room) {
                label.push_str(count);
            }
        } else if total > 1 {
            let count = format!(" · {total} roster entries");
            let short = format!(" {total} entries");
            if count.chars().count() <= room {
                label.push_str(&count);
            } else if short.len() <= room {
                label.push_str(&short);
            }
        }
        label.push_str(status_suffix);
        let marker = if backend_selected {
            cursor_glyph()
        } else {
            ' '
        };
        // Backend headings have no status columns. Use the whole row.
        out.push(format!(
            "{marker}{}",
            fit_left(&label, width.saturating_sub(1))
        ));
        if !expanded {
            continue;
        }

        // Display-only backends are probed for model detection but have no
        // runtime runner wired yet (Gemini today). Surface that explicitly
        // so the operator doesn't try to dispatch to a lane and get a
        // silent no-op. Show only after probe completes (otherwise the
        // header's loading suffix carries the message). Kept short enough
        // to fit `widths[0]`; styled in warning color downstream.
        if roster_shows_backend_notice(state, backend) {
            out.push(format!(
                "{}{} {} {} {} {}",
                ' ',
                fit_left("  ⓘ No Gemini runner", widths[0]),
                fit_left("", widths[1]),
                fit_right("", widths[2]),
                fit_right("", widths[3]),
                fit_left("", widths[4]),
            ));
        }

        for agent_idx in agent_indices {
            let Some(agent) = state.agents.agents.get(agent_idx) else {
                continue;
            };

            let is_clone = is_any_clone_agent_id(&agent.id);
            let agent_selected = selected_row == Some(RosterSelectableRow::Agent { agent_idx });
            let priority_prefix = if agent.supports_swarm_priority() && !is_clone {
                if state.agents.swarm_priority_agent_ids.contains(&agent.id) {
                    "[x] "
                } else {
                    "[ ] "
                }
            } else {
                "    "
            };
            let marker = if agent_selected && state.agents.roster_tree_selected.is_none() {
                cursor_glyph()
            } else {
                arrow_glyph()
            };
            let role_label = if is_swarm_clone_agent_id(agent.id.as_str()) {
                let assigned_role = (|| {
                    let swarm = swarm?;
                    let (mission_id, _suffix) = swarm_clone_label_parts(agent.id.as_str())?;
                    let dashboard = swarm_dash_by_mission_id
                        .entry(mission_id.to_string())
                        .or_insert_with(|| swarm.swarm_dashboard(state, mission_id));
                    let dashboard = dashboard.as_ref()?;
                    swarm_assigned_roles_for_agent(dashboard, agent.id.as_str())
                })();
                let label = swarm_clone_display_label(agent.id.as_str(), assigned_role.as_deref())
                    .unwrap_or_else(|| "swarm clone".into());
                format!("    {} {label}", arrow_glyph())
            } else if is_chat_clone_agent_id(agent.id.as_str()) {
                let label = table_role_label(agent.role.as_str());
                format!("    {} {label}", arrow_glyph())
            } else {
                format!("{priority_prefix}{}", table_role_label(agent.role.as_str()))
            };
            let status = match (compact, agent.status) {
                (true, AgentStatus::Running) => "RUN",
                (true, AgentStatus::Waiting) => "WAIT",
                (true, AgentStatus::Error) => "ERR",
                _ => agent.status.label(),
            };
            out.push(format!(
                "{marker}{} {} {} {} {}",
                fit_left(&role_label, widths[0]),
                fit_left(status, widths[1]),
                fit_right(&format!("{}s", agent.heartbeat_age_secs), widths[2]),
                fit_right(&agent.queue_len.to_string(), widths[3]),
                fit_left(agent.current_mission.as_deref().unwrap_or("--"), widths[4]),
            ));

            // Expand the selected model into a small tree: Size (Codex reasoning effort levels) and
            // Role (swarm planning hints).
            if agent_idx == state.agents.roster_selected
                && !is_clone
                && !state
                    .agents
                    .roster_tree_collapsed_agent_ids
                    .contains(&agent.id)
            {
                let efforts = state
                    .agents
                    .codex_supported_reasoning_efforts
                    .get(&agent.id)
                    .or_else(|| state.agents.claude_supported_efforts.get(&agent.id))
                    .map(|v| v.as_slice())
                    .unwrap_or(&[]);
                let has_size = !efforts.is_empty();
                let has_roles = show_roles && (agent.is_codex() || agent.is_claude());
                if !has_size && !has_roles {
                    continue;
                }

                if has_size {
                    let label = format!("    {} Size", arrow_glyph());
                    out.push(format!(
                        " {} {} {} {} {}",
                        fit_left(&label, widths[0]),
                        fit_left("", widths[1]),
                        fit_right("", widths[2]),
                        fit_right("", widths[3]),
                        fit_left("", widths[4]),
                    ));

                    let chosen = state
                        .agents
                        .codex_selected_reasoning_effort
                        .get(&agent.id)
                        .or_else(|| state.agents.codex_default_reasoning_effort.get(&agent.id))
                        .or_else(|| state.agents.claude_selected_effort.get(&agent.id))
                        .or_else(|| state.agents.claude_default_effort.get(&agent.id))
                        .map(|s| s.as_str());
                    for (effort_idx, effort) in efforts.iter().enumerate() {
                        let marker = if state.agents.roster_tree_selected
                            == Some(RosterTreeSelection {
                                branch: RosterTreeBranch::Size,
                                leaf_idx: effort_idx,
                            }) {
                            cursor_glyph()
                        } else {
                            ' '
                        };
                        let checked = if chosen == Some(effort.as_str()) {
                            "x"
                        } else {
                            " "
                        };
                        let label = format!("      {} [{checked}] {effort}", arrow_glyph());
                        out.push(format!(
                            "{marker}{} {} {} {} {}",
                            fit_left(&label, widths[0]),
                            fit_left("", widths[1]),
                            fit_right("", widths[2]),
                            fit_right("", widths[3]),
                            fit_left("", widths[4]),
                        ));
                    }
                }

                if has_roles {
                    let label = format!("    {} Role", arrow_glyph());
                    out.push(format!(
                        " {} {} {} {} {}",
                        fit_left(&label, widths[0]),
                        fit_left("", widths[1]),
                        fit_right("", widths[2]),
                        fit_right("", widths[3]),
                        fit_left("", widths[4]),
                    ));

                    let chosen = state
                        .agents
                        .swarm_role_by_agent_id
                        .get(&agent.id)
                        .map(|s| s.trim().to_ascii_lowercase())
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| "all".into());
                    let chosen = normalize_roster_role_hint(chosen.as_str());
                    for (role_idx, role) in ROSTER_ROLE_OPTIONS.iter().enumerate() {
                        let marker = if state.agents.roster_tree_selected
                            == Some(RosterTreeSelection {
                                branch: RosterTreeBranch::Role,
                                leaf_idx: role_idx,
                            }) {
                            cursor_glyph()
                        } else {
                            ' '
                        };
                        let checked = if chosen == normalize_roster_role_hint(role) {
                            "x"
                        } else {
                            " "
                        };
                        let display = if *role == "all" { "All" } else { role };
                        let label = format!("      {} [{checked}] {display}", arrow_glyph());
                        out.push(format!(
                            "{marker}{} {} {} {} {}",
                            fit_left(&label, widths[0]),
                            fit_left("", widths[1]),
                            fit_right("", widths[2]),
                            fit_right("", widths[3]),
                            fit_left("", widths[4]),
                        ));
                    }
                }
            }
        }
    }
    out.push(work_divider(width.min(240)));
    out
}

#[cfg(test)]
#[path = "agent_ops_view/work_tests.rs"]
mod work_tests;

fn mission_status_width(mission: &nit_core::MissionRecord, width: usize) -> usize {
    mission.status.width().max(6).min(width.saturating_sub(10))
}

fn mission_lines(state: &AppState, width: usize) -> Vec<String> {
    let mut out = vec![
        format!("  {} Status", fit_left("Mission", width.saturating_sub(9))),
        work_divider(width),
    ];
    if state.agents.missions.is_empty() {
        work_wrapped(
            &mut out,
            " ",
            "No missions yet. Press n to create one.",
            width,
        );
        return out;
    }
    let cursor = cursor_glyph();
    let branch = arrow_glyph();
    let sep = if branch == ARROW_PRIMARY {
        " · "
    } else {
        " / "
    };
    for (idx, mission) in state.agents.missions.iter().enumerate() {
        let marker = if idx == state.agents.mission_selected {
            cursor
        } else {
            ' '
        };
        // Reserve status before fitting the title, so a long prompt cannot hide a failure.
        let status_w = mission_status_width(mission, width);
        let left_w = width.saturating_sub(status_w + 3);
        let id_w = mission.id.width().min(left_w);
        let title_w = left_w - id_w;
        let title = if title_w >= 6 {
            fit_left(
                &format!(
                    "  {}",
                    mission
                        .title
                        .lines()
                        .next()
                        .unwrap_or_default()
                        .replace('\t', " ")
                ),
                title_w,
            )
        } else {
            " ".repeat(title_w)
        };
        out.push(format!(
            "{marker} {}{title} {}",
            fit_left(&mission.id, id_w),
            fit_right(&mission.status, status_w)
        ));
        let total = mission.assigned_agents.len();
        let kind = if mission.swarm { "Swarm" } else { "Single" };
        let mut detail = format!("  {}{sep}{kind}", mission.phase.label());
        if total > 0 {
            let count = format!("{sep}{total} agent{}", if total == 1 { "" } else { "s" });
            if detail.width() + count.width() <= width {
                detail.push_str(&count);
            }
        }
        out.push(detail);

        let visible = mission_visible_agent_lines(mission);
        let overflow = total > MISSION_VISIBLE_AGENTS_MAX && !roster_truncation_disabled();
        for row in 0..visible {
            let owner = if overflow && row == MISSION_VISIBLE_AGENTS_MAX {
                format!("+{} more", total - MISSION_VISIBLE_AGENTS_MAX)
            } else if let Some(agent) = mission.assigned_agents.get(row) {
                compact_agent_display_id(agent)
            } else {
                "Unassigned".into()
            };
            out.push(format!(
                "  {branch} {}",
                fit_left(&owner, width.saturating_sub(4)).trim_end()
            ));
        }
    }
    out
}

fn work_divider(width: usize) -> String {
    if std::env::var_os("NIT_ASCII_FALLBACK").is_some() {
        "-"
    } else {
        "─"
    }
    .repeat(width)
}

#[cfg(test)]
mod activity_tests;

fn mcp_lines(state: &AppState, width: usize) -> Vec<String> {
    let mcp = &state.agents.mcp;
    let mut out = vec![" MCP connection".into(), work_divider(width)];
    let ascii = std::env::var_os("NIT_ASCII_FALLBACK").is_some();
    let (symbol, status) = match mcp.state {
        McpConnectionState::Connected => ("●", "Connected"),
        McpConnectionState::Connecting => ("◌", "Connecting"),
        McpConnectionState::Disconnected => ("○", "Disconnected"),
        McpConnectionState::Error => ("!", "Error"),
    };
    let symbol = if ascii && symbol != "!" { "*" } else { symbol };
    out.push(format!(" {symbol} {status}"));
    let latency = mcp.latency_ms.map(|ms| format!("{ms} ms"));
    for (label, value) in [
        ("Endpoint", mcp.endpoint.as_str()),
        (
            "Latency",
            latency.as_deref().unwrap_or(if ascii { "-" } else { "—" }),
        ),
    ] {
        let value = if value.is_empty() { "Unknown" } else { value };
        // In narrow panes, let paths use the whole line below their label.
        if width < 28 {
            out.push(format!(" {label}"));
            push_activity_text(&mut out, "   ", value, width);
        } else {
            push_activity_text(&mut out, &format!(" {label:<10}"), value, width);
        }
    }
    if let Some(err) = mcp.last_error.as_deref().filter(|e| !e.trim().is_empty()) {
        out.push(String::new());
        out.push(" Last error".into());
        let prefix = if ascii { " | " } else { " │ " };
        for row in activity_wrap(&format_mcp_error_for_display(err), width.saturating_sub(3)) {
            out.push(format!("{prefix}{row}"));
        }
    }
    out
}

fn format_mcp_error_for_display(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Ok(json) = serde_json::from_str::<serde_json::Value>(trimmed) {
        if let Ok(pretty) = serde_json::to_string_pretty(&json) {
            return pretty;
        }
    }
    trimmed.to_string()
}

fn alert_rows(alert: &nit_core::AgentAlert, width: usize) -> Vec<String> {
    event_rows(
        alert.severity,
        &alert.at,
        &alert.source,
        &alert.message,
        width,
    )
}

// One marker cell is reserved for every event. Stack long metadata above
// the message instead of truncating a source or squeezing text to one column.
fn event_rows(
    severity: AgentAlertSeverity,
    at: &str,
    source: &str,
    message: &str,
    width: usize,
) -> Vec<String> {
    let mut out = Vec::new();
    let heading = format!(" {:<5} {at:<8} {source:<10} ", severity.label());
    if heading.width() + 20 <= width && !heading.contains(['\t', '\n', '\r']) {
        push_activity_text(&mut out, &heading, message, width);
    } else {
        let meta = format!("{:<5} {at}  {source}", severity.label());
        push_activity_text(&mut out, " ", &meta, width);
        push_activity_text(&mut out, "   ", message, width);
    }
    out
}

fn alert_lines(state: &AppState, width: usize) -> Vec<String> {
    let alerts = &state.agents.alerts;
    let mut out = vec![format!(" Alerts ({})", alerts.len()), work_divider(width)];
    if alerts.is_empty() {
        out.push(" No alerts.".into());
        return out;
    }
    let cursor = cursor_glyph();
    let arrow = arrow_glyph();
    let rail = if cursor == CURSOR_FALLBACK {
        '|'
    } else {
        '│'
    };
    for (idx, alert) in alerts.iter().enumerate() {
        let selected = idx == state.agents.alert_selected;
        for (row, mut text) in alert_rows(alert, width).into_iter().enumerate() {
            let marker = match (row == 0, selected) {
                (true, true) => cursor,
                (true, false) => arrow,
                (false, true) => rail,
                (false, false) => ' ',
            };
            text.replace_range(..1, marker.encode_utf8(&mut [0; 4]));
            out.push(text);
        }
    }
    out
}

fn dag_lines(state: &AppState, swarm: Option<&SwarmRuntime>, width: usize) -> Vec<String> {
    let empty = |message: &str| {
        let mut out = vec![" Task dependencies".into(), work_divider(width)];
        work_wrapped(&mut out, " ", message, width);
        out
    };
    let Some(mission_id) = state.agents.selected_context_mission() else {
        return empty("Select a swarm in Missions to see its tasks.");
    };
    if state
        .agents
        .missions
        .iter()
        .any(|m| m.id == mission_id && !m.swarm)
    {
        return empty(&format!("Mission {mission_id} runs without a swarm."));
    }
    let Some(swarm) = swarm else {
        return empty("Swarm runtime unavailable.");
    };
    let Some(dashboard) = swarm.swarm_dashboard(state, mission_id) else {
        return empty("No tasks for this mission yet.");
    };
    dag_lines_for_dashboard(&dashboard, width)
}

// This format is shared with Artifacts. Pack complete fields first, then reflow
// long values without clipping or dropping a field in a narrow pane.
fn dag_kv_block_lines(pairs: &[(&str, String)], width: usize) -> Vec<String> {
    let width = width.max(18);
    let mut out = Vec::new();
    let mut row = String::new();
    let mut used = 0;
    for (label, value) in pairs {
        let field = format!("{}: {}", label.trim(), value.trim());
        let cells = field.width();
        if !row.is_empty() && used + 3 + cells > width {
            out.push(std::mem::take(&mut row));
            used = 0;
        }
        if cells >= width {
            work_wrapped(&mut out, " ", &field, width);
            continue;
        }
        let prefix = if row.is_empty() { " " } else { " | " };
        row.push_str(prefix);
        row.push_str(&field);
        used += prefix.len() + cells;
    }
    if !row.is_empty() {
        out.push(row);
    }
    out
}

fn work_wrapped(out: &mut Vec<String>, indent: &str, value: &str, width: usize) {
    out.extend(
        wrap_cell_text(value, width.saturating_sub(indent.len()))
            .into_iter()
            .map(|chunk| format!("{indent}{chunk}")),
    );
}

// Right-align status on the first row. Continuations and details can reclaim
// the entire pane instead of repeating empty ID and state columns.
fn dag_entry(out: &mut Vec<String>, label: &str, status: &str, width: usize, marker: char) {
    let content = width.saturating_sub(10);
    let mut chunks = wrap_cell_text(label, content).into_iter();
    let first = chunks.next().unwrap_or_default();
    out.push(format!(
        "{marker} {} {}",
        fit_left(&first, content),
        fit_right(status, 7)
    ));
    out.extend(chunks.map(|chunk| format!("  {chunk}")));
}

fn dag_lines_for_dashboard(dashboard: &SwarmDashboardView, width: usize) -> Vec<String> {
    let width = width.max(18);
    let total = dashboard.tasks.len();
    let status_word = match dashboard.phase.as_str() {
        "PLAN" | "VERIFY" | "SYNTH" | "PROOF" => dashboard.phase.as_str(),
        _ if total == 0 => "EMPTY",
        _ if dashboard.failed > 0 => "FAILED",
        _ if dashboard.running > 0 => "RUNNING",
        _ if dashboard.queued > 0 => "QUEUED",
        _ if dashboard.pending > 0 => "PENDING",
        _ if dashboard.done + dashboard.skipped == total => "DONE",
        _ => "IDLE",
    };
    let mut out = vec![" Task dependencies".into(), work_divider(width)];
    let mut fields = vec![
        ("Status", status_word.to_string()),
        ("Mission", dashboard.mission_id.clone()),
        ("Template", dashboard.template.clone()),
    ];
    if dashboard.phase != status_word {
        fields.push(("Phase", dashboard.phase.clone()));
    }
    out.extend(dag_kv_block_lines(&fields, width));

    let mut counts = vec![("Done", format!("{}/{}", dashboard.done, total))];
    for (key, value) in [
        ("Failed", dashboard.failed),
        ("Running", dashboard.running),
        ("Queued", dashboard.queued),
        ("Pending", dashboard.pending),
        ("Skipped", dashboard.skipped),
    ] {
        if value > 0 {
            counts.push((key, value.to_string()));
        }
    }
    out.extend(dag_kv_block_lines(&counts, width));
    if let Some(bundle) = dashboard.gate_bundle.as_deref() {
        out.extend(dag_kv_block_lines(&[("Gate", bundle.to_string())], width));
    }
    out.push(work_divider(width));
    if dashboard.tasks.is_empty() {
        let message = if dashboard.phase == "PLAN" {
            "Waiting for the planner to assign tasks."
        } else {
            "No tasks."
        };
        work_wrapped(&mut out, " ", message, width);
    }

    let marker = arrow_glyph();
    let sep = if marker == ARROW_PRIMARY {
        " · "
    } else {
        " / "
    };
    for task in &dashboard.tasks {
        // Stack the title if the ID and status would leave only a sliver for it.
        if task.id.width() + sep.width() + 10 + 12 > width {
            dag_entry(&mut out, &task.id, &task.state, width, marker);
            work_wrapped(&mut out, "  ", &task.title, width);
        } else {
            let label = format!("{}{sep}{}", task.id, task.title);
            dag_entry(&mut out, &label, &task.state, width, marker);
        }
        let mut details = format!("agent: {}", compact_agent_display_id(&task.agent_id));
        if let Some(role) = task.role.as_deref() {
            details.push_str(&format!("{sep}role: {}", table_role_label(role)));
        }
        work_wrapped(&mut out, "    ", &details, width);
        if !task.deps.is_empty() {
            work_wrapped(
                &mut out,
                "    ",
                &format!("deps: {}", task.deps.join(", ")),
                width,
            );
        }
        if !task.blocked_on.is_empty() {
            work_wrapped(
                &mut out,
                "    ",
                &format!("blocked by: {}", task.blocked_on.join(", ")),
                width,
            );
        }
        let writer = if task.writes { "yes" } else { "no" };
        let output = if task.output_present { "yes" } else { "no" };
        work_wrapped(
            &mut out,
            "    ",
            &format!("writer: {writer}{sep}output: {output}"),
            width,
        );
        if let Some(done) = task
            .done_when
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            work_wrapped(&mut out, "    ", &format!("done when: {done}"), width);
        }
    }
    if !dashboard.gates.is_empty() {
        out.push(work_divider(width));
        out.push(" Checks".into());
        for gate in &dashboard.gates {
            dag_entry(&mut out, &gate.name, &gate.status, width, marker);
            // Keep the raw command before notes and reserve space for a continuation.
            let mut chunks = wrap_cell_text(&gate.command, width - 4)
                .into_iter()
                .peekable();
            while let Some(chunk) = chunks.next() {
                let continuation = if chunks.peek().is_some() { " \\" } else { "" };
                out.push(format!("  {chunk}{continuation}"));
            }
            if let Some(notes) = gate
                .notes
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                work_wrapped(&mut out, "    ", notes, width);
            }
        }
    }
    out
}

fn task_artifacts_present(artifacts: &SwarmTaskArtifacts) -> bool {
    artifacts
        .summary
        .as_deref()
        .is_some_and(|summary| !summary.trim().is_empty())
        || !artifacts.files.is_empty()
        || !artifacts.diffs.is_empty()
        || !artifacts.commands.is_empty()
        || !artifacts.risks.is_empty()
        || !artifacts.notes.is_empty()
}

fn sanitize_artifact_path_segment(input: &str) -> String {
    input
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .collect()
}

fn summarize_items(items: Vec<String>, limit: usize) -> String {
    let total = items.len();
    let shown = items.into_iter().take(limit).collect::<Vec<_>>();
    if shown.is_empty() {
        return String::new();
    }
    if total > shown.len() {
        format!("{}; +{} more", shown.join("; "), total - shown.len())
    } else {
        shown.join("; ")
    }
}

fn push_wrapped_detail(out: &mut Vec<String>, label: &str, value: &str, width: usize) {
    let value = value.trim();
    if value.is_empty() {
        return;
    }
    let prefix = format!(" {}: ", label.trim());
    let available = width.saturating_sub(prefix.chars().count()).max(8);
    for chunk in wrap_cell_text(value, available) {
        out.push(format!("{prefix}{chunk}"));
    }
}

fn summarize_text_preview(text: &str, max_chars: usize) -> String {
    // Keyboard navigation only needs references, not the reply bodies.
    if max_chars == 0 {
        return String::new();
    }
    // A card needs only the visible prefix, even when a reply spans many pages.
    let mut preview = String::new();
    let mut remaining = max_chars;
    for line in text.lines().map(str::trim).filter(|s| !s.is_empty()) {
        let separator = if preview.is_empty() { "" } else { " / " };
        for ch in separator.chars().chain(line.chars()) {
            if remaining == 0 {
                preview.push_str("...");
                return preview;
            }
            preview.push(ch);
            remaining -= 1;
        }
    }
    preview
}

#[derive(Clone, Debug)]
enum ArtifactRef {
    Message {
        idx: usize,
    },
    Patch {
        idx: usize,
    },
    Evidence {
        idx: usize,
    },
    PersistedMessage {
        message: AgentMessage,
    },
    PersistedPatch {
        patch: PersistedPatchRecord,
        path: Option<String>,
    },
    PersistedEvidence {
        item: EvidenceItem,
    },
    SwarmTask {
        mission_id: String,
        task_id: String,
    },
    SwarmReport {
        mission_id: String,
    },
    SwarmVerify {
        mission_id: String,
    },
}

#[derive(Clone, Debug)]
pub struct ArtifactCard {
    pub kind: &'static str,
    pub at: String,
    pub owner: String,
    pub preview: String,
    reference: ArtifactRef,
}

const ARTIFACT_CARD_LIMIT_REPLIES: usize = 48;
const ARTIFACT_CARD_LIMIT_PATCHES: usize = 24;
const ARTIFACT_CARD_LIMIT_EVIDENCE: usize = 24;

#[derive(Clone, Debug, Default, serde::Deserialize)]
pub struct PersistedPatchRecord {
    pub id: String,
    #[serde(default)]
    pub mission_id: Option<String>,
    #[serde(default)]
    pub agent_id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub diff: String,
    #[serde(default)]
    pub status: String,
}

#[derive(Clone, Debug, Default, serde::Deserialize)]
struct PersistedArtifactsRun {
    #[serde(default)]
    prompt_indices_local: bool,
    #[serde(default)]
    updated_at: Option<String>,
    #[serde(default)]
    messages: Vec<AgentMessage>,
    #[serde(default)]
    patches: Vec<PersistedPatchRecord>,
    #[serde(default)]
    evidence: Vec<EvidenceItem>,
    #[serde(default)]
    codex_thread_id: Option<String>,
    #[serde(default)]
    codex_thread_ids: Option<BTreeMap<String, String>>,
    #[serde(default)]
    swarm: bool,
    #[serde(default)]
    assigned_agents: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SavedArtifactsRunKind {
    Current,
    Archived,
}

#[derive(Clone, Debug)]
pub struct SavedArtifactsRunEntry {
    pub kind: SavedArtifactsRunKind,
    pub label: String,
    pub detail: String,
    pub run_path: Option<String>,
    pub archive_micros: Option<u128>,
}

fn persisted_mission_run_path(state: &AppState, mission_id: &str) -> PathBuf {
    state
        .workspace_root
        .join(".nit")
        .join("agents")
        .join("runs")
        .join(mission_id)
        .join("run.json")
}

fn persisted_mission_history_root(state: &AppState, mission_id: &str) -> PathBuf {
    state
        .workspace_root
        .join(".nit")
        .join("agents")
        .join("runs")
        .join(mission_id)
        .join("history")
}

fn persisted_ad_hoc_run_path(state: &AppState, agent_id: &str) -> PathBuf {
    state
        .workspace_root
        .join(".nit")
        .join("agents")
        .join("ad-hoc")
        .join(sanitize_artifact_path_segment(agent_id))
        .join("run.json")
}

fn persisted_ad_hoc_history_root(state: &AppState, agent_id: &str) -> PathBuf {
    state
        .workspace_root
        .join(".nit")
        .join("agents")
        .join("ad-hoc")
        .join(sanitize_artifact_path_segment(agent_id))
        .join("history")
}

fn load_persisted_artifacts_run(path: PathBuf) -> Option<PersistedArtifactsRun> {
    let text = fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn load_persisted_mission_run(state: &AppState, mission_id: &str) -> Option<PersistedArtifactsRun> {
    load_persisted_artifacts_run(persisted_mission_run_path(state, mission_id))
}

fn load_persisted_ad_hoc_run(state: &AppState, agent_id: &str) -> Option<PersistedArtifactsRun> {
    load_persisted_artifacts_run(persisted_ad_hoc_run_path(state, agent_id))
}

fn persisted_ad_hoc_root(agent_id: &str) -> String {
    format!(
        ".nit/agents/ad-hoc/{}/",
        sanitize_artifact_path_segment(agent_id)
    )
}

fn persisted_run_updated_label(run: &PersistedArtifactsRun) -> String {
    run.updated_at
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("--")
        .to_string()
}

fn persisted_history_archive_micros(path: &Path) -> Option<u128> {
    let file_name = path.file_name()?.to_string_lossy();
    let prefix = file_name
        .split_once('-')
        .map(|(prefix, _)| prefix)
        .unwrap_or(file_name.as_ref());
    Some(prefix)
        .filter(|value| !value.is_empty() && value.chars().all(|ch| ch.is_ascii_digit()))
        .and_then(|value| value.parse::<u128>().ok())
}

fn format_saved_run_relative_label_from_micros(
    archive_micros: Option<u128>,
    now_micros: u128,
) -> String {
    let Some(archive_micros) = archive_micros else {
        return "saved run".into();
    };
    let elapsed = now_micros.saturating_sub(archive_micros) / 1_000_000;
    if elapsed < 30 {
        return "saved just now".into();
    }
    if elapsed < 60 * 60 {
        return format!("saved {}m ago", elapsed / 60);
    }
    if elapsed < 24 * 60 * 60 {
        return format!("saved {}h ago", elapsed / (60 * 60));
    }
    if elapsed < 30 * 24 * 60 * 60 {
        return format!("saved {}d ago", elapsed / (24 * 60 * 60));
    }
    if elapsed < 365 * 24 * 60 * 60 {
        return format!("saved {}mo ago", elapsed / (30 * 24 * 60 * 60));
    }
    format!("saved {}y ago", elapsed / (365 * 24 * 60 * 60))
}

fn format_saved_run_absolute_label_from_micros(archive_micros: Option<u128>) -> Option<String> {
    let nanos = archive_micros?.checked_mul(1_000)?;
    let nanos = i128::try_from(nanos).ok()?;
    let datetime = OffsetDateTime::from_unix_timestamp_nanos(nanos).ok()?;
    Some(format!(
        "{:04}-{:02}-{:02} {:02}:{:02} UTC",
        datetime.year(),
        datetime.month() as u8,
        datetime.day(),
        datetime.hour(),
        datetime.minute()
    ))
}

fn saved_run_detail_label(archive_micros: Option<u128>, run_updated: &str, counts: &str) -> String {
    let absolute = format_saved_run_absolute_label_from_micros(archive_micros);
    match (
        absolute.as_deref().filter(|value| !value.is_empty()),
        run_updated.trim(),
    ) {
        (Some(absolute), run_updated) if !run_updated.is_empty() && run_updated != "--" => {
            format!("{absolute} · run {run_updated} · {counts}")
        }
        (Some(absolute), _) => format!("{absolute} · {counts}"),
        (None, run_updated) if !run_updated.is_empty() && run_updated != "--" => {
            format!("{run_updated} · {counts}")
        }
        (None, _) => counts.to_string(),
    }
}

pub fn saved_run_history_filter_label(filter: SavedRunHistoryFilter) -> &'static str {
    match filter {
        SavedRunHistoryFilter::All => "all",
        SavedRunHistoryFilter::LastDay => "24h",
        SavedRunHistoryFilter::LastWeek => "7d",
        SavedRunHistoryFilter::LastMonth => "30d",
    }
}

fn saved_run_history_filter_window_micros(filter: SavedRunHistoryFilter) -> Option<u128> {
    const DAY_MICROS: u128 = 24 * 60 * 60 * 1_000_000;
    match filter {
        SavedRunHistoryFilter::All => None,
        SavedRunHistoryFilter::LastDay => Some(DAY_MICROS),
        SavedRunHistoryFilter::LastWeek => Some(7 * DAY_MICROS),
        SavedRunHistoryFilter::LastMonth => Some(30 * DAY_MICROS),
    }
}

fn saved_run_entry_matches_filter(
    entry: &SavedArtifactsRunEntry,
    filter: SavedRunHistoryFilter,
    now_micros: u128,
) -> bool {
    if matches!(entry.kind, SavedArtifactsRunKind::Current) {
        return true;
    }
    let Some(window_micros) = saved_run_history_filter_window_micros(filter) else {
        return true;
    };
    let Some(archive_micros) = entry.archive_micros else {
        return true;
    };
    now_micros.saturating_sub(archive_micros) <= window_micros
}

fn history_entries_for_root<F>(history_root: PathBuf, make_detail: F) -> Vec<SavedArtifactsRunEntry>
where
    F: Fn(&PersistedArtifactsRun) -> String,
{
    let mut entries = Vec::new();
    let now_micros = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros();
    let read_dir = match fs::read_dir(&history_root) {
        Ok(read_dir) => read_dir,
        Err(_) => return entries,
    };

    let mut archive_dirs = read_dir
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| {
            let path = entry.path();
            path.is_dir().then_some(path)
        })
        .collect::<Vec<_>>();
    archive_dirs.sort_by(|left, right| right.cmp(left));

    for archive_dir in archive_dirs {
        let run_path = archive_dir.join("run.json");
        let Some(run) = load_persisted_artifacts_run(run_path.clone()) else {
            continue;
        };
        let archive_micros = persisted_history_archive_micros(&archive_dir);
        let updated = persisted_run_updated_label(&run);
        let counts = make_detail(&run);
        entries.push(SavedArtifactsRunEntry {
            kind: SavedArtifactsRunKind::Archived,
            label: format_saved_run_relative_label_from_micros(archive_micros, now_micros),
            detail: saved_run_detail_label(archive_micros, &updated, &counts),
            run_path: Some(run_path.to_string_lossy().to_string()),
            archive_micros,
        });
    }

    entries
}

// Surface the live run.json when no archived snapshots exist so the history popup isn't empty.
fn current_run_as_history_entry<F>(
    run_path: &Path,
    make_detail: F,
) -> Option<SavedArtifactsRunEntry>
where
    F: FnOnce(&PersistedArtifactsRun) -> String,
{
    let run = load_persisted_artifacts_run(run_path.to_path_buf())?;
    let updated = persisted_run_updated_label(&run);
    let counts = make_detail(&run);
    let modified_micros = fs::metadata(run_path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_micros());
    let now_micros = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros();
    Some(SavedArtifactsRunEntry {
        kind: SavedArtifactsRunKind::Archived,
        label: format_saved_run_relative_label_from_micros(modified_micros, now_micros),
        detail: saved_run_detail_label(modified_micros, &updated, &counts),
        run_path: Some(run_path.to_string_lossy().to_string()),
        archive_micros: modified_micros,
    })
}

fn mission_run_counts(run: &PersistedArtifactsRun, mission_id: &str) -> (usize, usize, usize) {
    let messages = run
        .messages
        .iter()
        .filter(|message| message.mission_id.as_deref() == Some(mission_id))
        .count();
    let patches = run
        .patches
        .iter()
        .filter(|patch| patch.mission_id.as_deref() == Some(mission_id))
        .count();
    let evidence = run
        .evidence
        .iter()
        .filter(|item| item.mission_id.as_deref() == Some(mission_id))
        .count();
    (messages, patches, evidence)
}

fn ad_hoc_run_counts(run: &PersistedArtifactsRun, agent_id: &str) -> (usize, usize, usize) {
    let messages = run
        .messages
        .iter()
        .filter(|message| {
            message.mission_id.is_none()
                && (message.agent_id.is_none() || message.agent_id.as_deref() == Some(agent_id))
        })
        .count();
    let patches = run
        .patches
        .iter()
        .filter(|patch| patch.mission_id.is_none() && patch.agent_id == agent_id)
        .count();
    let evidence = run
        .evidence
        .iter()
        .filter(|item| item.mission_id.is_none() && item.agent_id.as_deref() == Some(agent_id))
        .count();
    (messages, patches, evidence)
}

pub fn artifacts_history_entries(state: &AppState) -> Vec<SavedArtifactsRunEntry> {
    let mut entries = vec![SavedArtifactsRunEntry {
        kind: SavedArtifactsRunKind::Current,
        label: "current / latest saved run".into(),
        detail: "Use the live thread when available, otherwise the latest saved run.".into(),
        run_path: None,
        archive_micros: None,
    }];

    if let Some(mission_id) = state.agents.selected_context_mission() {
        let archived =
            history_entries_for_root(persisted_mission_history_root(state, mission_id), |run| {
                let (messages, patches, evidence) = mission_run_counts(run, mission_id);
                format!("{messages} msgs · {patches} patches · {evidence} evidence")
            });
        if archived.is_empty() {
            // No archived snapshots yet — surface the current run.json so the
            // user sees their data before they've ever reset context.
            let run_path = persisted_mission_run_path(state, mission_id);
            if let Some(entry) = current_run_as_history_entry(&run_path, |run| {
                let (messages, patches, evidence) = mission_run_counts(run, mission_id);
                format!("{messages} msgs · {patches} patches · {evidence} evidence")
            }) {
                entries.push(entry);
            }
        } else {
            entries.extend(archived);
        }
    } else if let Some(agent_id) = state.agents.selected_context_agent() {
        let archived =
            history_entries_for_root(persisted_ad_hoc_history_root(state, agent_id), |run| {
                let (messages, patches, evidence) = ad_hoc_run_counts(run, agent_id);
                format!("{messages} msgs · {patches} patches · {evidence} evidence")
            });
        if archived.is_empty() {
            let run_path = persisted_ad_hoc_run_path(state, agent_id);
            if let Some(entry) = current_run_as_history_entry(&run_path, |run| {
                let (messages, patches, evidence) = ad_hoc_run_counts(run, agent_id);
                format!("{messages} msgs · {patches} patches · {evidence} evidence")
            }) {
                entries.push(entry);
            }
        } else {
            entries.extend(archived);
        }
    }

    entries
}

pub fn artifacts_history_visible_entries(state: &AppState) -> Vec<SavedArtifactsRunEntry> {
    let entries = artifacts_history_entries(state);
    let filter = state.agents.artifacts_history_filter;
    let Some(_) = saved_run_history_filter_window_micros(filter) else {
        return entries;
    };
    let selected_path = state.agents.artifacts_selected_saved_run_path.as_deref();
    let now_micros = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros();
    entries
        .into_iter()
        .filter(|entry| {
            entry.run_path.as_deref() == selected_path
                || saved_run_entry_matches_filter(entry, filter, now_micros)
        })
        .collect()
}

pub fn artifacts_history_prunable_entries(state: &AppState) -> Vec<SavedArtifactsRunEntry> {
    let filter = state.agents.artifacts_history_filter;
    let now_micros = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros();
    artifacts_history_entries(state)
        .into_iter()
        .filter(|entry| matches!(entry.kind, SavedArtifactsRunKind::Archived))
        .filter(|entry| saved_run_entry_matches_filter(entry, filter, now_micros))
        .collect()
}

fn artifacts_history_entry_index_for_path(
    entries: &[SavedArtifactsRunEntry],
    selected_path: Option<&str>,
) -> usize {
    entries
        .iter()
        .position(|entry| entry.run_path.as_deref() == selected_path)
        .unwrap_or(0)
        .min(entries.len().saturating_sub(1))
}

fn selected_archived_run_for_current_context(
    state: &AppState,
) -> Option<(SavedArtifactsRunEntry, PersistedArtifactsRun)> {
    let selected_path = state.agents.artifacts_selected_saved_run_path.as_deref()?;
    let entry = artifacts_history_entries(state)
        .into_iter()
        .find(|entry| entry.run_path.as_deref() == Some(selected_path))?;
    let run = load_persisted_artifacts_run(PathBuf::from(selected_path))?;
    Some((entry, run))
}

pub fn artifacts_selected_history_entry(state: &AppState) -> usize {
    let entries = artifacts_history_entries(state);
    artifacts_history_entry_index_for_path(
        &entries,
        state.agents.artifacts_selected_saved_run_path.as_deref(),
    )
}

pub fn artifacts_selected_visible_history_entry(state: &AppState) -> usize {
    let entries = artifacts_history_visible_entries(state);
    artifacts_history_entry_index_for_path(
        &entries,
        state.agents.artifacts_selected_saved_run_path.as_deref(),
    )
}

pub fn artifacts_history_summary_label(state: &AppState) -> String {
    if let Some((entry, _)) = selected_archived_run_for_current_context(state) {
        entry.label
    } else {
        "current / latest saved run".into()
    }
}

// ---------------------------------------------------------------------------
// Global Artifact Archive
// ---------------------------------------------------------------------------

const GLOBAL_ARCHIVE_PREVIEW_CHARS: usize = 120;
// BM25 chunk size; RAG best practice is 200-1000 tokens (~2000 chars at English avg length).
const GLOBAL_ARCHIVE_FULLTEXT_CHARS: usize = 2000;

struct ArchiveSourceCtx<'a> {
    source: &'a str,
    source_id: &'a str,
    source_kind: GlobalArchiveSourceKind,
}

fn tokenize_for_bm25(text: &str) -> Vec<String> {
    text.split(|ch: char| !ch.is_alphanumeric() && ch != '_' && ch != '-')
        .filter(|w| w.len() >= 2)
        .map(|w| w.to_ascii_lowercase())
        .collect()
}

fn build_search_fields(
    kind: &str,
    agent_id: &str,
    source: &str,
    full_text: &str,
) -> (String, String, Vec<String>) {
    let owner = compact_agent_display_id(agent_id);
    let mut hay = format!(
        "{kind} {owner} {source} {}",
        summarize_text_preview(full_text, GLOBAL_ARCHIVE_FULLTEXT_CHARS)
    );
    // The model and exact lane are still searchable after a mission closes.
    if owner != agent_id {
        hay.push(' ');
        hay.push_str(agent_id);
    }
    hay.make_ascii_lowercase();
    let tokens = tokenize_for_bm25(&hay);
    (owner, hay, tokens)
}

fn legacy_planner_reply(msg: &AgentMessage) -> bool {
    msg.channel != nit_core::AgentChannel::Broadcast
        && msg.kind.is_none()
        && msg
            .turn
            .as_ref()
            .is_none_or(|r| r.outcome == nit_core::state::TurnOutcome::Completed)
}

fn extract_run_entries(
    run: &PersistedArtifactsRun,
    run_path: &Path,
    ctx: &ArchiveSourceCtx<'_>,
    archive_micros: Option<u128>,
    now_micros: u128,
    out: &mut Vec<GlobalArchiveEntry>,
) {
    let run_path_str = run_path.to_string_lossy().to_string();
    let time_label = format_saved_run_relative_label_from_micros(archive_micros, now_micros);

    // For swarm missions without explicit kind tags, infer special messages:
    // - first reply from the planner (assigned_agents[0]) is the plan
    // - last reply from the planner is the synthesis report
    let (plan_msg_idx, synth_msg_idx) = if run.swarm {
        let planner = run.assigned_agents.first().map(String::as_str);
        let plan = planner.and_then(|pid| {
            run.messages
                .iter()
                .enumerate()
                .find(|(_, m)| m.agent_id.as_deref() == Some(pid) && legacy_planner_reply(m))
                .map(|(i, _)| i)
        });
        let synth = planner.and_then(|pid| {
            run.messages
                .iter()
                .enumerate()
                .rev()
                .find(|(_, m)| m.agent_id.as_deref() == Some(pid) && legacy_planner_reply(m))
                .map(|(i, _)| i)
        });
        // If plan and synth point to the same message, it's just a synth (single planner reply).
        if plan == synth {
            (None, synth)
        } else {
            (plan, synth)
        }
    } else {
        (None, None)
    };

    for (idx, msg) in run.messages.iter().enumerate() {
        if msg.agent_id.as_deref() == Some("swarm")
            || msg.kind.as_deref() == Some("followup-history")
        {
            continue;
        }
        let kind: &'static str = if msg.agent_id.is_none() {
            "PROMPT"
        } else if msg.kind.as_deref() == Some("synth") || synth_msg_idx == Some(idx) {
            "SYNTH"
        } else if msg.kind.as_deref() == Some("plan") || plan_msg_idx == Some(idx) {
            "PLAN"
        } else {
            "REPLY"
        };
        let agent = msg.agent_id.as_deref().unwrap_or("You");
        let preview = summarize_text_preview(&msg.text, GLOBAL_ARCHIVE_PREVIEW_CHARS);
        let (owner, search_hay, search_tokens) =
            build_search_fields(kind, agent, ctx.source, &msg.text);
        out.push(GlobalArchiveEntry {
            kind,
            owner,
            preview,
            source: ctx.source.to_string(),
            source_id: ctx.source_id.to_string(),
            source_kind: ctx.source_kind.clone(),
            time_label: time_label.clone(),
            archive_micros,
            run_path: run_path_str.clone(),
            artifact_index: idx,
            search_hay,
            search_tokens,
        });
    }

    for (idx, patch) in run.patches.iter().enumerate() {
        let agent = if patch.agent_id.is_empty() {
            "system"
        } else {
            patch.agent_id.as_str()
        };
        let preview = if !patch.title.is_empty() {
            summarize_text_preview(&patch.title, GLOBAL_ARCHIVE_PREVIEW_CHARS)
        } else {
            summarize_text_preview(&patch.summary, GLOBAL_ARCHIVE_PREVIEW_CHARS)
        };
        let full_text = if !patch.title.is_empty() {
            &patch.title
        } else {
            &patch.summary
        };
        let (owner, search_hay, search_tokens) =
            build_search_fields("PATCH", agent, ctx.source, full_text);
        out.push(GlobalArchiveEntry {
            kind: "PATCH",
            owner,
            preview,
            source: ctx.source.to_string(),
            source_id: ctx.source_id.to_string(),
            source_kind: ctx.source_kind.clone(),
            time_label: time_label.clone(),
            archive_micros,
            run_path: run_path_str.clone(),
            artifact_index: idx,
            search_hay,
            search_tokens,
        });
    }

    for (idx, item) in run.evidence.iter().enumerate() {
        let agent = item.agent_id.as_deref().unwrap_or("system");
        let preview = summarize_text_preview(&item.title, GLOBAL_ARCHIVE_PREVIEW_CHARS);
        let (owner, search_hay, search_tokens) =
            build_search_fields("EVIDENCE", agent, ctx.source, &item.title);
        out.push(GlobalArchiveEntry {
            kind: "EVIDENCE",
            owner,
            preview,
            source: ctx.source.to_string(),
            source_id: ctx.source_id.to_string(),
            source_kind: ctx.source_kind.clone(),
            time_label: time_label.clone(),
            archive_micros,
            run_path: run_path_str.clone(),
            artifact_index: idx,
            search_hay,
            search_tokens,
        });
    }
}

fn file_mtime_micros(path: &Path) -> Option<u128> {
    fs::metadata(path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_micros())
}

fn discover_run_files(agents_root: &Path) -> Vec<(PathBuf, Option<u128>)> {
    let mut files = Vec::new();

    // Mission runs.
    let runs_root = agents_root.join("runs");
    if let Ok(read_dir) = fs::read_dir(&runs_root) {
        for entry in read_dir.filter_map(|e| e.ok()) {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            // Current run.json.
            let run_path = path.join("run.json");
            if run_path.exists() {
                let mtime = file_mtime_micros(&run_path);
                files.push((run_path, mtime));
            }
            // History subdirectories.
            let history = path.join("history");
            if let Ok(hist_dir) = fs::read_dir(&history) {
                for hentry in hist_dir.filter_map(|e| e.ok()) {
                    let hp = hentry.path();
                    if hp.is_dir() {
                        let rp = hp.join("run.json");
                        if rp.exists() {
                            let mtime = file_mtime_micros(&rp);
                            files.push((rp, mtime));
                        }
                    }
                }
            }
        }
    }

    // Ad-hoc runs.
    let adhoc_root = agents_root.join("ad-hoc");
    if let Ok(read_dir) = fs::read_dir(&adhoc_root) {
        for entry in read_dir.filter_map(|e| e.ok()) {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let run_path = path.join("run.json");
            if run_path.exists() {
                let mtime = file_mtime_micros(&run_path);
                files.push((run_path, mtime));
            }
            let history = path.join("history");
            if let Ok(hist_dir) = fs::read_dir(&history) {
                for hentry in hist_dir.filter_map(|e| e.ok()) {
                    let hp = hentry.path();
                    if hp.is_dir() {
                        let rp = hp.join("run.json");
                        if rp.exists() {
                            let mtime = file_mtime_micros(&rp);
                            files.push((rp, mtime));
                        }
                    }
                }
            }
        }
    }

    files
}

// Incremental: cached entries from unchanged run.json files (same path+mtime) are
// reused without re-parsing. Only new/modified files trigger JSON deserialization.
pub fn build_global_archive_index(state: &AppState) -> Vec<GlobalArchiveEntry> {
    let now_micros = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros();
    let agents_root = state.workspace_root.join(".nit").join("agents");

    // Discover all run.json files and their mtimes.
    let run_files = discover_run_files(&agents_root);

    // Build a lookup of cached entries keyed by (run_path, mtime) from the
    // previous index so unchanged files can be carried forward.
    let prev = &state.agents.global_archive_index;
    let mut cache: std::collections::HashMap<(&str, Option<u128>), Vec<usize>> =
        std::collections::HashMap::new();
    for (idx, entry) in prev.iter().enumerate() {
        cache
            .entry((entry.run_path.as_str(), entry.archive_micros))
            .or_default()
            .push(idx);
    }

    let mut entries = Vec::new();

    for (run_path, mtime) in &run_files {
        let run_path_str = run_path.to_string_lossy().to_string();

        // Incremental: if this file was in the previous index with the same
        // mtime, carry forward cached entries (skip JSON parsing).
        if let Some(cached_indices) = cache.get(&(run_path_str.as_str(), *mtime)) {
            if !cached_indices.is_empty() {
                for &idx in cached_indices {
                    if let Some(entry) = prev.get(idx) {
                        // Update the time label to reflect current time, clone the rest.
                        let mut refreshed = entry.clone();
                        refreshed.time_label = format_saved_run_relative_label_from_micros(
                            entry.archive_micros,
                            now_micros,
                        );
                        entries.push(refreshed);
                    }
                }
                continue;
            }
        }

        // New or modified file: parse and extract.
        let Some(run) = load_persisted_artifacts_run(run_path.clone()) else {
            continue;
        };

        // Determine source context from the path.
        let (source, source_id, source_kind) = resolve_run_source(state, run_path, &agents_root);
        let archive_micros = run_path
            .parent()
            .and_then(persisted_history_archive_micros)
            .or(*mtime);
        let ctx = ArchiveSourceCtx {
            source: &source,
            source_id: &source_id,
            source_kind,
        };
        extract_run_entries(
            &run,
            run_path,
            &ctx,
            archive_micros,
            now_micros,
            &mut entries,
        );
    }

    entries.sort_by(|a, b| b.archive_micros.cmp(&a.archive_micros));
    entries
}

fn resolve_run_source(
    state: &AppState,
    run_path: &Path,
    agents_root: &Path,
) -> (String, String, GlobalArchiveSourceKind) {
    let rel = run_path.strip_prefix(agents_root).unwrap_or(run_path);
    let components: Vec<&str> = rel
        .components()
        .filter_map(|c| c.as_os_str().to_str())
        .collect();

    // Pattern: runs/{mission_id}/[history/{ts}/]run.json
    if components.first() == Some(&"runs") {
        if let Some(&mission_id) = components.get(1) {
            let source = state
                .agents
                .missions
                .iter()
                .find(|m| m.id == mission_id)
                .map(|m| {
                    if m.title.is_empty() {
                        format!("mission: {mission_id}")
                    } else {
                        format!("mission: {}", m.title)
                    }
                })
                .unwrap_or_else(|| format!("mission: {mission_id}"));
            return (
                source,
                mission_id.to_string(),
                GlobalArchiveSourceKind::Mission,
            );
        }
    }
    // Pattern: ad-hoc/{agent_id}/[history/{ts}/]run.json
    if components.first() == Some(&"ad-hoc") {
        if let Some(&agent_id) = components.get(1) {
            let source = format!("ad-hoc: {agent_id}");
            return (source, agent_id.to_string(), GlobalArchiveSourceKind::AdHoc);
        }
    }
    // Fallback.
    let name = run_path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .unwrap_or("unknown");
    (
        name.to_string(),
        name.to_string(),
        GlobalArchiveSourceKind::AdHoc,
    )
}

// BM25 with standard defaults: K1=1.2 (term-frequency saturation), B=0.75 (doc-length normalization).
fn bm25_score(
    doc_tokens: &[String],
    query_terms: &[String],
    _doc_count: usize,
    avg_doc_len: f64,
    idf_map: &std::collections::HashMap<String, f64>,
) -> f64 {
    const K1: f64 = 1.2;
    const B: f64 = 0.75;
    let dl = doc_tokens.len() as f64;
    let mut score = 0.0;

    for term in query_terms {
        let idf = idf_map.get(term.as_str()).copied().unwrap_or(0.0);
        if idf <= 0.0 {
            continue;
        }
        // Term frequency in this document.
        let tf = doc_tokens
            .iter()
            .filter(|t| t.as_str() == term.as_str())
            .count() as f64;
        if tf == 0.0 {
            continue;
        }
        // BM25 TF component with length normalization.
        let numerator = tf * (K1 + 1.0);
        let denominator = tf + K1 * (1.0 - B + B * dl / avg_doc_len.max(1.0));
        score += idf * numerator / denominator;
    }

    // BM25+ delta: ensure matching terms always contribute a minimum.
    if score > 0.0 {
        let delta = 0.5
            * query_terms
                .iter()
                .filter(|t| doc_tokens.contains(t))
                .count() as f64;
        score += delta;
    }

    score
}

fn build_idf_map(
    index: &[GlobalArchiveEntry],
    query_terms: &[String],
    time_filtered: &[usize],
) -> std::collections::HashMap<String, f64> {
    let n = time_filtered.len().max(1) as f64;
    let mut idf_map = std::collections::HashMap::new();
    for term in query_terms {
        let df = time_filtered
            .iter()
            .filter(|&&idx| {
                index
                    .get(idx)
                    .is_some_and(|e| e.search_tokens.contains(term))
            })
            .count() as f64;
        // IDF formula: ln((N - df + 0.5) / (df + 0.5) + 1)
        let idf = ((n - df + 0.5) / (df + 0.5) + 1.0).ln();
        idf_map.insert(term.clone(), idf);
    }
    idf_map
}

pub fn filter_global_archive(
    index: &[GlobalArchiveEntry],
    query: &str,
    filter: SavedRunHistoryFilter,
) -> Vec<(i64, usize)> {
    let now_micros = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros();
    let window = saved_run_history_filter_window_micros(filter);

    // Step 1: Time-window filter.
    let time_filtered: Vec<usize> = index
        .iter()
        .enumerate()
        .filter(|(_, entry)| {
            if let Some(window_micros) = window {
                if let Some(archive) = entry.archive_micros {
                    now_micros.saturating_sub(archive) <= window_micros
                } else {
                    true
                }
            } else {
                true
            }
        })
        .map(|(idx, _)| idx)
        .collect();

    // No query: return all time-filtered entries sorted by recency (index order).
    let needle = query.to_ascii_lowercase();
    if needle.is_empty() {
        return time_filtered.into_iter().map(|idx| (0i64, idx)).collect();
    }

    // Step 2: Tokenize query and build BM25 corpus statistics.
    let query_terms = tokenize_for_bm25(&needle);
    let needle_bytes = needle.as_bytes();

    let avg_doc_len = if time_filtered.is_empty() {
        1.0
    } else {
        time_filtered
            .iter()
            .filter_map(|&idx| index.get(idx))
            .map(|e| e.search_tokens.len() as f64)
            .sum::<f64>()
            / time_filtered.len() as f64
    };
    let idf_map = build_idf_map(index, &query_terms, &time_filtered);
    let doc_count = time_filtered.len();

    // Step 3: Hybrid scoring — BM25 (relevance) + fuzzy (typo tolerance) + recency.
    let mut results: Vec<(i64, usize)> = time_filtered
        .iter()
        .filter_map(|&idx| {
            let entry = index.get(idx)?;

            // BM25 score (token-level relevance).
            let bm25 = bm25_score(
                &entry.search_tokens,
                &query_terms,
                doc_count,
                avg_doc_len,
                &idf_map,
            );

            // Fuzzy score (character-level typo tolerance).
            let fuzzy = crate::fuzzy_search_runner::fuzzy_score_bytes(
                entry.search_hay.as_bytes(),
                needle_bytes,
            )
            .map(|(s, _)| s)
            .unwrap_or(0);

            // A literal substring can miss whole tokens and score below zero on position.
            if bm25 <= 0.0 && fuzzy <= 0 && !entry.search_hay.contains(needle.as_str()) {
                return None;
            }

            // Recency boost: newer artifacts get a small bonus.
            let recency_boost = entry
                .archive_micros
                .map(|micros| {
                    let age_hours = now_micros.saturating_sub(micros) / (3_600 * 1_000_000);
                    // Decay: 10 points for recent, tapering to 0 over ~30 days.
                    10.0 / (1.0 + age_hours as f64 / 168.0)
                })
                .unwrap_or(0.0);

            // Combined score: BM25 * 100 (dominant) + fuzzy + recency.
            let combined = (bm25 * 100.0) as i64 + fuzzy + recency_boost as i64;
            Some((combined, idx))
        })
        .collect();

    results.sort_by(|a, b| b.0.cmp(&a.0));
    results
}

fn persisted_patch_diff_excerpt(patch: &PersistedPatchRecord, path: Option<&str>) -> String {
    if !patch.diff.trim().is_empty() {
        return patch.diff.clone();
    }
    let Some(path) = path else {
        return String::new();
    };
    fs::read_to_string(path).unwrap_or_default()
}

pub fn artifact_list_widths(width: usize) -> Vec<usize> {
    // Reserve the selector, tree marker and separator. Drop metadata
    // columns before sacrificing the preview in a compact pane.
    let space = width.saturating_sub(3);
    match space {
        34.. => allocate_columns(space, &[8, 6, 8, 9], &[8, 8, 10, 50], 3),
        22.. => vec![6, 0, 7, space - 15],
        _ => vec![6, 0, 0, space.saturating_sub(7)],
    }
}

fn fit_artifact_callsigns(widths: &mut [usize], cards: &[ArtifactCard]) {
    // Keep the columns aligned. Only borrow space from previews when a
    // multiword owner is present, and preserve the minimum preview width.
    let longest = cards
        .iter()
        .filter_map(|card| clone_callsign(&card.owner))
        .map(|name| name.len())
        .max()
        .unwrap_or(0);
    let extra = longest
        .saturating_sub(widths[2])
        .min(widths[3].saturating_sub(12));
    widths[2] += extra;
    widths[3] -= extra;
}

fn artifact_columns(values: [&str; 4], widths: &[usize]) -> String {
    let mut row = String::new();
    for (value, &width) in values.into_iter().zip(widths) {
        if width > 0 {
            if !row.is_empty() {
                row.push(' ');
            }
            row.push_str(&fit_left(value, width));
        }
    }
    row
}

fn artifact_card_row(
    card: &ArtifactCard,
    widths: &[usize],
    selected: bool,
    collapsed: bool,
) -> String {
    let marker = if selected { cursor_glyph() } else { ' ' };
    let glyph = match card.kind {
        "PROMPT" if collapsed => tree_closed_glyph(),
        "PROMPT" => tree_open_glyph(),
        "PLAN" | "TASK" | "REPLY" | "SYNTH" => arrow_glyph(),
        _ if std::env::var_os("NIT_ASCII_FALLBACK").is_some() => '*',
        _ => '◆',
    };
    let owner = compact_agent_display_id(&card.owner);
    let cells = artifact_columns([card.kind, &card.at, &owner, &card.preview], widths);
    format!("{marker}{glyph} {cells}")
}

fn persisted_message_groups(
    run: &PersistedArtifactsRun,
    keep: impl Fn(&AgentMessage) -> bool,
) -> Vec<(Option<usize>, Vec<usize>)> {
    let mut prompts = Vec::new();
    let mut replies = Vec::new();
    let mut hints = Vec::new();
    for (idx, msg) in run.messages.iter().enumerate() {
        if !keep(msg) || msg.kind.as_deref() == Some("followup-history") {
            continue;
        }
        if msg.agent_id.is_none() {
            prompts.push(idx);
        } else {
            replies.push(idx);
            // Older snapshots stored station-wide indices even after filtering.
            hints.push(if run.prompt_indices_local {
                msg.prompt_msg_idx
            } else {
                None
            });
        }
    }
    group_replies_under_prompts_with_hints(&prompts, &replies, &hints)
}

// `parent_hints` is parallel to `reply_indices`; `None` entries fall back to positional grouping.
fn group_replies_under_prompts_with_hints(
    prompt_indices: &[usize],
    reply_indices: &[usize],
    parent_hints: &[Option<usize>],
) -> Vec<(Option<usize>, Vec<usize>)> {
    if prompt_indices.is_empty() {
        if reply_indices.is_empty() {
            return Vec::new();
        }
        return vec![(None, reply_indices.to_vec())];
    }

    // Build one group per prompt (in order).
    let mut groups: Vec<(Option<usize>, Vec<usize>)> = prompt_indices
        .iter()
        .map(|&idx| (Some(idx), Vec::new()))
        .collect();

    // Build a quick lookup: prompt_msg_idx → position in groups vec.
    let prompt_pos: std::collections::HashMap<usize, usize> = prompt_indices
        .iter()
        .enumerate()
        .map(|(pos, &idx)| (idx, pos))
        .collect();

    for (i, &reply_idx) in reply_indices.iter().enumerate() {
        // 1) Try explicit parent hint first.
        let hint = parent_hints.get(i).copied().flatten();
        if let Some(parent_idx) = hint.filter(|parent| *parent < reply_idx) {
            if let Some(&slot) = prompt_pos.get(&parent_idx) {
                let offset = if groups.first().is_some_and(|g| g.0.is_none()) {
                    1
                } else {
                    0
                };
                groups[slot + offset].1.push(reply_idx);
                continue;
            }
        }

        // 2) Fallback: binary search for the rightmost prompt_idx <= reply_idx.
        let slot = match prompt_indices.binary_search(&reply_idx) {
            Ok(pos) => pos,
            Err(pos) => {
                if pos == 0 {
                    usize::MAX // sentinel for "orphan"
                } else {
                    pos - 1
                }
            }
        };
        if slot == usize::MAX {
            if groups.first().is_some_and(|g| g.0.is_none()) {
                groups[0].1.push(reply_idx);
            } else {
                groups.insert(0, (None, vec![reply_idx]));
            }
        } else {
            let offset = if groups.first().is_some_and(|g| g.0.is_none()) {
                1
            } else {
                0
            };
            groups[slot + offset].1.push(reply_idx);
        }
    }

    groups
}

fn build_mission_cards(
    state: &AppState,
    mission_id: &str,
    preview_chars: usize,
) -> Vec<ArtifactCard> {
    // Two-pass grouping: collect prompts first, then assign each reply to the prompt
    // whose message index is the highest that is still <= the reply's index.
    // This correctly handles out-of-order replies (e.g. reply to prompt 1 arriving
    // after prompt 2 was already answered).
    let mut prompt_indices: Vec<usize> = Vec::new();
    let mut reply_indices: Vec<usize> = Vec::new();
    let mut parent_hints: Vec<Option<usize>> = Vec::new();
    for (idx, message) in state.agents.messages.iter().enumerate() {
        if message.mission_id.as_deref() != Some(mission_id) {
            continue;
        }
        // Skip swarm meta messages — they're internal bookkeeping,
        // not real agent replies.
        if message.agent_id.as_deref() == Some("swarm")
            || message.kind.as_deref() == Some("followup-history")
        {
            continue;
        }
        if matches!(message.channel, nit_core::AgentChannel::Broadcast)
            && message.agent_id.is_some()
        {
            continue;
        }
        if message.agent_id.is_none() {
            prompt_indices.push(idx);
        } else {
            reply_indices.push(idx);
            parent_hints.push(message.prompt_msg_idx);
        }
    }
    let groups =
        group_replies_under_prompts_with_hints(&prompt_indices, &reply_indices, &parent_hints);

    let mut patch_indices = state
        .agents
        .patches
        .iter()
        .enumerate()
        .filter_map(|(idx, patch)| (patch.mission_id.as_deref() == Some(mission_id)).then_some(idx))
        .collect::<Vec<_>>();
    let mut evidence_indices = state
        .agents
        .evidence
        .iter()
        .enumerate()
        .filter_map(|(idx, item)| (item.mission_id.as_deref() == Some(mission_id)).then_some(idx))
        .collect::<Vec<_>>();

    if patch_indices.len() > ARTIFACT_CARD_LIMIT_PATCHES {
        patch_indices = patch_indices.split_off(patch_indices.len() - ARTIFACT_CARD_LIMIT_PATCHES);
    }
    if evidence_indices.len() > ARTIFACT_CARD_LIMIT_EVIDENCE {
        evidence_indices =
            evidence_indices.split_off(evidence_indices.len() - ARTIFACT_CARD_LIMIT_EVIDENCE);
    }

    let mut cards = Vec::new();
    for (prompt_idx, mut reply_indices) in groups {
        if let Some(idx) = prompt_idx {
            if let Some(message) = state.agents.messages.get(idx) {
                cards.push(ArtifactCard {
                    kind: "PROMPT",
                    at: message.at.clone(),
                    owner: "You".into(),
                    preview: summarize_text_preview(message.text.as_str(), preview_chars),
                    reference: ArtifactRef::Message { idx },
                });
            }
        }
        if reply_indices.len() > ARTIFACT_CARD_LIMIT_REPLIES {
            reply_indices =
                reply_indices.split_off(reply_indices.len() - ARTIFACT_CARD_LIMIT_REPLIES);
        }
        for idx in reply_indices {
            if let Some(message) = state.agents.messages.get(idx) {
                let owner = message.agent_id.as_deref().unwrap_or("agent");
                let kind = if message.kind.as_deref() == Some("synth") {
                    "SYNTH"
                } else {
                    "REPLY"
                };
                cards.push(ArtifactCard {
                    kind,
                    at: message.at.clone(),
                    owner: owner.into(),
                    preview: summarize_text_preview(message.text.as_str(), preview_chars),
                    reference: ArtifactRef::Message { idx },
                });
            }
        }
    }
    // Patches and evidence are appended after the message tree.
    for idx in patch_indices.into_iter().rev() {
        if let Some(patch) = state.agents.patches.get(idx) {
            cards.push(ArtifactCard {
                kind: "PATCH",
                at: patch.status.label().into(),
                owner: patch.agent_id.clone(),
                preview: patch.title.clone(),
                reference: ArtifactRef::Patch { idx },
            });
        }
    }
    for idx in evidence_indices.into_iter().rev() {
        if let Some(item) = state.agents.evidence.get(idx) {
            let owner = item.agent_id.as_deref().unwrap_or("system");
            cards.push(ArtifactCard {
                kind: "EVIDENCE",
                at: String::new(),
                owner: owner.into(),
                preview: item.title.clone(),
                reference: ArtifactRef::Evidence { idx },
            });
        }
    }
    cards
}

fn build_ad_hoc_cards(state: &AppState, agent_id: &str, preview_chars: usize) -> Vec<ArtifactCard> {
    let is_own_or_clone = |id: Option<&str>| -> bool {
        id == Some(agent_id) || id.is_some_and(|id| chat_clone_base_id(id) == Some(agent_id))
    };
    // Two-pass grouping: assign each reply to the prompt whose message index
    // is the highest that is still <= the reply's index.
    let mut prompt_indices: Vec<usize> = Vec::new();
    let mut reply_indices_vec: Vec<usize> = Vec::new();
    let mut parent_hints: Vec<Option<usize>> = Vec::new();
    for (idx, message) in state.agents.messages.iter().enumerate() {
        if message.mission_id.is_some() || message.kind.as_deref() == Some("followup-history") {
            continue;
        }
        if message.agent_id.is_none() {
            prompt_indices.push(idx);
        } else if is_own_or_clone(message.agent_id.as_deref()) {
            reply_indices_vec.push(idx);
            parent_hints.push(message.prompt_msg_idx);
        }
    }
    let groups =
        group_replies_under_prompts_with_hints(&prompt_indices, &reply_indices_vec, &parent_hints);

    let mut patch_indices = state
        .agents
        .patches
        .iter()
        .enumerate()
        .filter_map(|(idx, patch)| {
            (patch.mission_id.is_none()
                && (patch.agent_id == agent_id
                    || chat_clone_base_id(&patch.agent_id) == Some(agent_id)))
            .then_some(idx)
        })
        .collect::<Vec<_>>();

    if patch_indices.len() > ARTIFACT_CARD_LIMIT_PATCHES {
        patch_indices = patch_indices.split_off(patch_indices.len() - ARTIFACT_CARD_LIMIT_PATCHES);
    }

    let mut cards = Vec::new();
    for (prompt_idx, mut reply_indices) in groups {
        if let Some(idx) = prompt_idx {
            if let Some(message) = state.agents.messages.get(idx) {
                cards.push(ArtifactCard {
                    kind: "PROMPT",
                    at: message.at.clone(),
                    owner: "You".into(),
                    preview: summarize_text_preview(message.text.as_str(), preview_chars),
                    reference: ArtifactRef::Message { idx },
                });
            }
        }
        if reply_indices.len() > ARTIFACT_CARD_LIMIT_REPLIES {
            reply_indices =
                reply_indices.split_off(reply_indices.len() - ARTIFACT_CARD_LIMIT_REPLIES);
        }
        for idx in reply_indices {
            if let Some(message) = state.agents.messages.get(idx) {
                let kind = if message.kind.as_deref() == Some("synth") {
                    "SYNTH"
                } else {
                    "REPLY"
                };
                cards.push(ArtifactCard {
                    kind,
                    at: message.at.clone(),
                    owner: agent_id.into(),
                    preview: summarize_text_preview(message.text.as_str(), preview_chars),
                    reference: ArtifactRef::Message { idx },
                });
            }
        }
    }
    for idx in patch_indices.into_iter().rev() {
        if let Some(patch) = state.agents.patches.get(idx) {
            cards.push(ArtifactCard {
                kind: "PATCH",
                at: patch.status.label().into(),
                owner: patch.agent_id.clone(),
                preview: patch.title.clone(),
                reference: ArtifactRef::Patch { idx },
            });
        }
    }
    cards
}

fn build_persisted_mission_cards(
    run: &PersistedArtifactsRun,
    mission_id: &str,
    preview_chars: usize,
) -> Vec<ArtifactCard> {
    let groups = persisted_message_groups(run, |m| {
        m.mission_id.as_deref() == Some(mission_id)
            && m.agent_id.as_deref() != Some("swarm")
            && (m.agent_id.is_none() || m.channel != nit_core::AgentChannel::Broadcast)
    });
    let mut patches = run
        .patches
        .iter()
        .filter(|patch| patch.mission_id.as_deref() == Some(mission_id))
        .cloned()
        .collect::<Vec<_>>();
    let mut evidence = run
        .evidence
        .iter()
        .filter(|item| item.mission_id.as_deref() == Some(mission_id))
        .cloned()
        .collect::<Vec<_>>();

    if patches.len() > ARTIFACT_CARD_LIMIT_PATCHES {
        patches = patches.split_off(patches.len() - ARTIFACT_CARD_LIMIT_PATCHES);
    }
    if evidence.len() > ARTIFACT_CARD_LIMIT_EVIDENCE {
        evidence = evidence.split_off(evidence.len() - ARTIFACT_CARD_LIMIT_EVIDENCE);
    }

    // Infer plan/synthesis: first and last reply from the planner in a swarm mission.
    let (plan_pos, synth_pos) = if run.swarm {
        let planner = run.assigned_agents.first().map(String::as_str);
        let plan = planner.and_then(|pid| {
            run.messages
                .iter()
                .enumerate()
                .find(|(_, m)| {
                    m.mission_id.as_deref() == Some(mission_id)
                        && m.agent_id.as_deref() == Some(pid)
                        && legacy_planner_reply(m)
                })
                .map(|(i, _)| i)
        });
        let synth = planner.and_then(|pid| {
            run.messages
                .iter()
                .enumerate()
                .rev()
                .find(|(_, m)| {
                    m.mission_id.as_deref() == Some(mission_id)
                        && m.agent_id.as_deref() == Some(pid)
                        && legacy_planner_reply(m)
                })
                .map(|(i, _)| i)
        });
        if plan == synth {
            (None, synth)
        } else {
            (plan, synth)
        }
    } else {
        (None, None)
    };

    let mut cards = Vec::new();
    for (prompt_pos, mut child_positions) in groups {
        if let Some(pos) = prompt_pos {
            if let Some(message) = run.messages.get(pos) {
                cards.push(ArtifactCard {
                    kind: "PROMPT",
                    at: message.at.clone(),
                    owner: "You".into(),
                    preview: summarize_text_preview(message.text.as_str(), preview_chars),
                    reference: ArtifactRef::PersistedMessage {
                        message: message.clone(),
                    },
                });
            }
        }
        if child_positions.len() > ARTIFACT_CARD_LIMIT_REPLIES {
            child_positions =
                child_positions.split_off(child_positions.len() - ARTIFACT_CARD_LIMIT_REPLIES);
        }
        for pos in child_positions {
            if let Some(message) = run.messages.get(pos) {
                let owner = message.agent_id.as_deref().unwrap_or("agent").to_string();
                let kind = if message.kind.as_deref() == Some("synth") || synth_pos == Some(pos) {
                    "SYNTH"
                } else if message.kind.as_deref() == Some("plan") || plan_pos == Some(pos) {
                    "PLAN"
                } else {
                    "REPLY"
                };
                cards.push(ArtifactCard {
                    kind,
                    at: message.at.clone(),
                    owner,
                    preview: summarize_text_preview(message.text.as_str(), preview_chars),
                    reference: ArtifactRef::PersistedMessage {
                        message: message.clone(),
                    },
                });
            }
        }
    }
    for patch in patches.into_iter().rev() {
        cards.push(ArtifactCard {
            kind: "PATCH",
            at: if patch.status.trim().is_empty() {
                "--".into()
            } else {
                patch.status.clone()
            },
            owner: patch.agent_id.clone(),
            preview: patch.title.clone(),
            reference: ArtifactRef::PersistedPatch {
                path: Some(format!(
                    ".nit/agents/runs/{mission_id}/patches/{}.diff",
                    sanitize_artifact_path_segment(patch.id.as_str())
                )),
                patch,
            },
        });
    }
    for item in evidence.into_iter().rev() {
        let owner = item.agent_id.as_deref().unwrap_or("system").to_string();
        cards.push(ArtifactCard {
            kind: "EVIDENCE",
            at: String::new(),
            owner,
            preview: item.title.clone(),
            reference: ArtifactRef::PersistedEvidence { item },
        });
    }
    cards
}

fn build_persisted_ad_hoc_cards(
    run: &PersistedArtifactsRun,
    agent_id: &str,
    preview_chars: usize,
) -> Vec<ArtifactCard> {
    let groups = persisted_message_groups(run, |m| {
        m.mission_id.is_none()
            && m.agent_id
                .as_deref()
                .is_none_or(|id| id == agent_id || chat_clone_base_id(id) == Some(agent_id))
    });
    let mut patches = run
        .patches
        .iter()
        .filter(|patch| patch.mission_id.is_none() && patch.agent_id == agent_id)
        .cloned()
        .collect::<Vec<_>>();
    let mut evidence = run
        .evidence
        .iter()
        .filter(|item| item.mission_id.is_none() && item.agent_id.as_deref() == Some(agent_id))
        .cloned()
        .collect::<Vec<_>>();

    if patches.len() > ARTIFACT_CARD_LIMIT_PATCHES {
        patches = patches.split_off(patches.len() - ARTIFACT_CARD_LIMIT_PATCHES);
    }
    if evidence.len() > ARTIFACT_CARD_LIMIT_EVIDENCE {
        evidence = evidence.split_off(evidence.len() - ARTIFACT_CARD_LIMIT_EVIDENCE);
    }

    let mut cards = Vec::new();
    for (prompt_pos, mut child_positions) in groups {
        if let Some(pos) = prompt_pos {
            if let Some(message) = run.messages.get(pos) {
                cards.push(ArtifactCard {
                    kind: "PROMPT",
                    at: message.at.clone(),
                    owner: "You".into(),
                    preview: summarize_text_preview(message.text.as_str(), preview_chars),
                    reference: ArtifactRef::PersistedMessage {
                        message: message.clone(),
                    },
                });
            }
        }
        if child_positions.len() > ARTIFACT_CARD_LIMIT_REPLIES {
            child_positions =
                child_positions.split_off(child_positions.len() - ARTIFACT_CARD_LIMIT_REPLIES);
        }
        for pos in child_positions {
            if let Some(message) = run.messages.get(pos) {
                let kind = if message.kind.as_deref() == Some("synth") {
                    "SYNTH"
                } else {
                    "REPLY"
                };
                cards.push(ArtifactCard {
                    kind,
                    at: message.at.clone(),
                    owner: agent_id.into(),
                    preview: summarize_text_preview(message.text.as_str(), preview_chars),
                    reference: ArtifactRef::PersistedMessage {
                        message: message.clone(),
                    },
                });
            }
        }
    }
    for patch in patches.into_iter().rev() {
        cards.push(ArtifactCard {
            kind: "PATCH",
            at: if patch.status.trim().is_empty() {
                "--".into()
            } else {
                patch.status.clone()
            },
            owner: patch.agent_id.clone(),
            preview: patch.title.clone(),
            reference: ArtifactRef::PersistedPatch {
                path: Some(format!(
                    "{}patches/{}.diff",
                    persisted_ad_hoc_root(agent_id),
                    sanitize_artifact_path_segment(patch.id.as_str())
                )),
                patch,
            },
        });
    }
    for item in evidence.into_iter().rev() {
        let owner = item.agent_id.as_deref().unwrap_or("system").to_string();
        cards.push(ArtifactCard {
            kind: "EVIDENCE",
            at: String::new(),
            owner,
            preview: item.title.clone(),
            reference: ArtifactRef::PersistedEvidence { item },
        });
    }
    cards
}

fn swarm_verify_preview(view: &SwarmPersistenceView) -> String {
    if let Some(proof) = &view.proof {
        return format!("Local proof {} · {}", proof.status, proof.command);
    }
    match view.gate_report.as_ref() {
        Some(report) if report.overall_ok => "gate bundle passed".into(),
        Some(report) => {
            let failed = report
                .gates
                .iter()
                .filter(|gate| gate.ui_status() == "FAIL")
                .count();
            let skipped = report
                .gates
                .iter()
                .filter(|gate| gate.ui_status() == "SKIP")
                .count();
            format!("verification failed ({failed} failed, {skipped} skipped)")
        }
        None if view.gate_output.is_some() => "verification error, see output".into(),
        None => "gate bundle selected, report pending".into(),
    }
}

fn append_swarm_summary_lines(out: &mut Vec<String>, view: &SwarmPersistenceView, width: usize) {
    let (mut parsed_tasks, mut missing_tasks, mut output_tasks) = (0, 0, 0);
    let (mut total_files, mut total_commands) = (0, 0);
    for task in &view.tasks {
        missing_tasks += usize::from(task.expected_artifacts_missing);
        output_tasks += usize::from(task.output_present);
        if let Some(artifacts) = &task.artifacts {
            parsed_tasks += usize::from(task_artifacts_present(artifacts));
            total_files += artifacts.files.len();
            total_commands += artifacts.commands.len();
        }
    }
    let verify_status = view.verify_status();

    out.extend(dag_kv_block_lines(
        &[
            ("Mission", view.mission_id.clone()),
            ("Template", view.template.clone()),
            ("Phase", view.phase.clone()),
        ],
        width,
    ));
    out.extend(dag_kv_block_lines(
        &[
            ("Tasks", view.tasks.len().to_string()),
            ("Parsed", parsed_tasks.to_string()),
            ("Missing", missing_tasks.to_string()),
            ("Outputs", output_tasks.to_string()),
            ("Files", total_files.to_string()),
            ("Cmds", total_commands.to_string()),
            ("Verify", verify_status.to_string()),
        ],
        width,
    ));
    out.extend(dag_kv_block_lines(
        &[("Root", format!(".nit/swarm/{}/", view.mission_id))],
        width,
    ));
}

#[cfg(test)]
fn append_swarm_artifact_lines(out: &mut Vec<String>, view: &SwarmPersistenceView, width: usize) {
    append_swarm_summary_lines(out, view, width);
    if view.report_output.is_some() {
        out.push(String::new());
        append_swarm_report_detail_lines(out, view, width);
    }
    out.push(String::new());
    append_swarm_verify_detail_lines(out, view, width);
    for task in view.tasks.iter() {
        out.push(String::new());
        append_swarm_task_detail_lines(out, view, task, width);
    }
}

fn _build_swarm_cards(view: &SwarmPersistenceView, preview_chars: usize) -> Vec<ArtifactCard> {
    let mut cards = Vec::new();
    if let Some(report_output) = view.report_output.as_deref() {
        cards.push(ArtifactCard {
            kind: "REPORT",
            at: view.report_status.clone().unwrap_or_else(|| "FINAL".into()),
            owner: view
                .report_agent_id
                .clone()
                .unwrap_or_else(|| "planner".into()),
            preview: summarize_text_preview(report_output, preview_chars),
            reference: ArtifactRef::SwarmReport {
                mission_id: view.mission_id.clone(),
            },
        });
    }
    if view.has_verification() {
        let status = view.verify_status();
        let preview = swarm_verify_preview(view);
        cards.push(ArtifactCard {
            kind: "VERIFY",
            at: status.into(),
            owner: view.gate_bundle.clone().unwrap_or_else(|| "gates".into()),
            preview: summarize_text_preview(preview.as_str(), preview_chars),
            reference: ArtifactRef::SwarmVerify {
                mission_id: view.mission_id.clone(),
            },
        });
    }

    let task_rows = view
        .tasks
        .iter()
        .filter(|task| {
            task.artifacts.as_ref().is_some_and(task_artifacts_present)
                || task.expected_artifacts_missing
                || task.output_present
        })
        .collect::<Vec<_>>();
    for task in task_rows {
        let mut preview = format!("{}: {}", task.id, task.title);
        if task.expected_artifacts_missing {
            preview.push_str(if task.writes {
                " (delivery failed)"
            } else {
                " (missing artifacts)"
            });
        } else if let Some(artifacts) = task.artifacts.as_ref() {
            if let Some(summary) = artifacts.summary.as_deref() {
                preview = format!("{}: {}", task.id, summary);
            }
        }
        cards.push(ArtifactCard {
            kind: "TASK",
            at: task.state.clone(),
            owner: task.agent_id.clone(),
            preview: summarize_text_preview(preview.as_str(), preview_chars),
            reference: ArtifactRef::SwarmTask {
                mission_id: view.mission_id.clone(),
                task_id: task.id.clone(),
            },
        });
    }
    cards
}

fn append_swarm_report_detail_lines(
    out: &mut Vec<String>,
    view: &SwarmPersistenceView,
    width: usize,
) {
    out.extend(dag_kv_block_lines(
        &[
            (
                "Agent",
                view.report_agent_id
                    .clone()
                    .unwrap_or_else(|| "planner".into()),
            ),
            (
                "Status",
                view.report_status.clone().unwrap_or_else(|| "FINAL".into()),
            ),
            (
                "Artifact",
                format!(".nit/swarm/{}/report/final.md", view.mission_id),
            ),
        ],
        width,
    ));
    if let Some(output) = view.report_output.as_deref() {
        let max_lines = 120usize;
        let total_lines = output.lines().count();
        let excerpt = output
            .lines()
            .take(max_lines)
            .collect::<Vec<_>>()
            .join("\n");
        out.push(String::new());
        out.push(" Document (excerpt)".into());
        for line in wrap_cell_text(excerpt.as_str(), width.saturating_sub(1)) {
            out.push(format!(" {line}"));
        }
        if total_lines > max_lines {
            out.push(format!(
                " (report truncated; showing first {max_lines} lines)"
            ));
        }
    }
}

fn append_swarm_task_detail_lines(
    out: &mut Vec<String>,
    view: &SwarmPersistenceView,
    task: &crate::swarm::SwarmTaskPersistenceView,
    width: usize,
) {
    let role = task
        .role
        .as_deref()
        .map(table_role_label)
        .unwrap_or_else(|| "-".into());
    push_wrapped_detail(
        out,
        "task",
        &format!("{} [{}] {}", task.id, task.state, task.title),
        width,
    );
    push_wrapped_detail(
        out,
        "meta",
        &format!(
            "agent={} role={} writer={} output={}",
            compact_agent_display_id(&task.agent_id),
            role,
            if task.writes { "yes" } else { "no" },
            if task.output_present { "yes" } else { "no" }
        ),
        width,
    );
    if !task.deps.is_empty() {
        push_wrapped_detail(out, "deps", task.deps.join(", ").as_str(), width);
    }
    if !task.blocked_on.is_empty() {
        push_wrapped_detail(
            out,
            "blocked_on",
            task.blocked_on.join(", ").as_str(),
            width,
        );
    }
    if !task.expected_artifacts.is_empty() {
        push_wrapped_detail(
            out,
            "expected",
            task.expected_artifacts.join(", ").as_str(),
            width,
        );
    }
    if task.expected_artifacts_missing {
        push_wrapped_detail(out, "status", task.missing_artifacts_note(), width);
    }
    if let Some(done_when) = task.done_when.as_deref() {
        push_wrapped_detail(out, "done_when", done_when, width);
    }
    if let Some(artifacts) = task.artifacts.as_ref() {
        append_swarm_task_artifacts_detail_lines(out, view, task, artifacts, width);
    }
    if task.output_present {
        push_wrapped_detail(
            out,
            "output",
            &format!(
                ".nit/swarm/{}/tasks/{}/output.md",
                view.mission_id,
                crate::swarm::task_directory(&task.id)
            ),
            width,
        );
        if let Some(output) = task.output.as_deref() {
            let max_lines = 120usize;
            let total_lines = output.lines().count();
            let excerpt = output
                .lines()
                .take(max_lines)
                .collect::<Vec<_>>()
                .join("\n");
            out.push(String::new());
            out.push(" Output (excerpt)".into());
            for line in wrap_cell_text(excerpt.as_str(), width.saturating_sub(1)) {
                out.push(format!(" {line}"));
            }
            if total_lines > max_lines {
                out.push(format!(
                    " (output truncated; showing first {max_lines} lines)"
                ));
            }
        }
    }
}

fn append_swarm_task_artifacts_detail_lines(
    out: &mut Vec<String>,
    view: &SwarmPersistenceView,
    task: &crate::swarm::SwarmTaskPersistenceView,
    artifacts: &SwarmTaskArtifacts,
    width: usize,
) {
    if let Some(summary) = artifacts.summary.as_deref() {
        push_wrapped_detail(out, "summary", summary, width);
    }
    if !artifacts.files.is_empty() {
        let files = summarize_items(
            artifacts
                .files
                .iter()
                .map(|entry| match entry.notes.as_deref() {
                    Some(notes) if !notes.trim().is_empty() => {
                        format!("{} ({})", entry.path, notes.trim())
                    }
                    _ => entry.path.clone(),
                })
                .collect(),
            12,
        );
        push_wrapped_detail(out, "files", files.as_str(), width);
    }
    if !artifacts.diffs.is_empty() {
        let diffs = summarize_items(
            artifacts
                .diffs
                .iter()
                .map(|entry| match entry.path.as_deref() {
                    Some(path) if !path.trim().is_empty() => {
                        format!("{} ({})", entry.summary, path.trim())
                    }
                    _ => entry.summary.clone(),
                })
                .collect(),
            12,
        );
        push_wrapped_detail(out, "diffs", diffs.as_str(), width);
    }
    if !artifacts.commands.is_empty() {
        let commands = summarize_items(
            artifacts
                .commands
                .iter()
                .map(|entry| match entry.purpose.as_deref() {
                    Some(purpose) if !purpose.trim().is_empty() => {
                        format!("{} ({})", entry.cmd, purpose.trim())
                    }
                    _ => entry.cmd.clone(),
                })
                .collect(),
            10,
        );
        push_wrapped_detail(out, "commands", commands.as_str(), width);
    }
    if !artifacts.risks.is_empty() {
        let risks = summarize_items(
            artifacts
                .risks
                .iter()
                .map(|entry| {
                    let level = entry
                        .level
                        .as_deref()
                        .map(str::trim)
                        .filter(|level| !level.is_empty())
                        .map(|level| format!("[{level}] "))
                        .unwrap_or_default();
                    match entry.mitigation.as_deref() {
                        Some(mitigation) if !mitigation.trim().is_empty() => {
                            format!("{}{} -> {}", level, entry.item, mitigation.trim())
                        }
                        _ => format!("{}{}", level, entry.item),
                    }
                })
                .collect(),
            10,
        );
        push_wrapped_detail(out, "risks", risks.as_str(), width);
    }
    if !artifacts.notes.is_empty() {
        let notes = summarize_items(artifacts.notes.clone(), 10);
        push_wrapped_detail(out, "notes", notes.as_str(), width);
    }
    push_wrapped_detail(
        out,
        "artifact",
        &format!(
            ".nit/swarm/{}/tasks/{}/artifacts.json",
            view.mission_id,
            crate::swarm::task_directory(&task.id)
        ),
        width,
    );
}

fn append_swarm_verify_detail_lines(
    out: &mut Vec<String>,
    view: &SwarmPersistenceView,
    width: usize,
) {
    let status = view.verify_status();
    out.extend(dag_kv_block_lines(
        &[
            (
                "Bundle",
                view.gate_bundle.clone().unwrap_or_else(|| "none".into()),
            ),
            ("Status", status.to_string()),
            (
                "Artifact",
                format!(".nit/swarm/{}/gates/verify.md", view.mission_id),
            ),
        ],
        width,
    ));
    if let Some(proof) = &view.proof {
        push_wrapped_detail(
            out,
            "Local proof",
            &format!("{} [{}]", proof.command, proof.status),
            width,
        );
        if let Some(notes) = &proof.notes {
            push_wrapped_detail(out, "Result", notes, width);
        }
    }
    if let Some(report) = view.gate_report.as_ref() {
        for gate in report.gates.iter() {
            push_wrapped_detail(
                out,
                "gate",
                &format!("{} [{}] {}", gate.name, gate.ui_status(), gate.command),
                width,
            );
            if let Some(notes) = gate.notes.as_deref() {
                push_wrapped_detail(out, "notes", notes, width);
            }
        }
        push_wrapped_detail(
            out,
            "report",
            &format!(".nit/swarm/{}/gates/report.json", view.mission_id),
            width,
        );
    }
    if let Some(output) = view.gate_output.as_deref() {
        push_wrapped_detail(
            out,
            "output_path",
            &format!(".nit/swarm/{}/gates/output.txt", view.mission_id),
            width,
        );
        let max_lines = 120usize;
        let total_lines = output.lines().count();
        let excerpt = output
            .lines()
            .take(max_lines)
            .collect::<Vec<_>>()
            .join("\n");
        out.push(String::new());
        out.push(" Output (excerpt)".into());
        for line in wrap_cell_text(excerpt.as_str(), width.saturating_sub(1)) {
            out.push(format!(" {line}"));
        }
        if total_lines > max_lines {
            out.push(format!(
                " (output truncated; showing first {max_lines} lines)"
            ));
        }
    }
}

fn append_mission_provenance_lines(
    out: &mut Vec<String>,
    state: &AppState,
    mission_id: &str,
    width: usize,
) {
    let Some(mission) = state
        .agents
        .missions
        .iter()
        .find(|mission| mission.id == mission_id)
    else {
        out.push(format!(" Mission {mission_id} not found."));
        return;
    };

    let live_messages = state
        .agents
        .messages
        .iter()
        .filter(|message| message.mission_id.as_deref() == Some(mission_id))
        .collect::<Vec<_>>();
    let live_agent_messages = live_messages
        .iter()
        .copied()
        .filter(|message| message.agent_id.is_some())
        .collect::<Vec<_>>();
    let live_patches = state
        .agents
        .patches
        .iter()
        .filter(|patch| patch.mission_id.as_deref() == Some(mission_id))
        .collect::<Vec<_>>();
    let live_evidence = state
        .agents
        .evidence
        .iter()
        .filter(|item| item.mission_id.as_deref() == Some(mission_id))
        .collect::<Vec<_>>();
    let selected_archived =
        selected_archived_run_for_current_context(state).and_then(|(entry, run)| {
            let has_mission_data = run
                .messages
                .iter()
                .any(|message| message.mission_id.as_deref() == Some(mission_id))
                || run
                    .patches
                    .iter()
                    .any(|patch| patch.mission_id.as_deref() == Some(mission_id))
                || run
                    .evidence
                    .iter()
                    .any(|item| item.mission_id.as_deref() == Some(mission_id));
            has_mission_data.then_some((entry, run))
        });
    let archived_messages = selected_archived
        .as_ref()
        .map(|(_, run)| {
            run.messages
                .iter()
                .filter(|message| message.mission_id.as_deref() == Some(mission_id))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let archived_agent_messages = archived_messages
        .iter()
        .copied()
        .filter(|message| message.agent_id.is_some())
        .collect::<Vec<_>>();
    let archived_patches = selected_archived
        .as_ref()
        .map(|(_, run)| {
            run.patches
                .iter()
                .filter(|patch| patch.mission_id.as_deref() == Some(mission_id))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let archived_evidence = selected_archived
        .as_ref()
        .map(|(_, run)| {
            run.evidence
                .iter()
                .filter(|item| item.mission_id.as_deref() == Some(mission_id))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let persisted = load_persisted_mission_run(state, mission_id);
    let persisted_messages = persisted
        .as_ref()
        .map(|run| {
            run.messages
                .iter()
                .filter(|message| message.mission_id.as_deref() == Some(mission_id))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let persisted_agent_messages = persisted_messages
        .iter()
        .copied()
        .filter(|message| message.agent_id.is_some())
        .collect::<Vec<_>>();
    let persisted_patches = persisted
        .as_ref()
        .map(|run| {
            run.patches
                .iter()
                .filter(|patch| patch.mission_id.as_deref() == Some(mission_id))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let persisted_evidence = persisted
        .as_ref()
        .map(|run| {
            run.evidence
                .iter()
                .filter(|item| item.mission_id.as_deref() == Some(mission_id))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let using_selected_archived = selected_archived.is_some();
    let using_persisted = !using_selected_archived
        && live_messages.is_empty()
        && live_patches.is_empty()
        && live_evidence.is_empty();
    let messages = if using_selected_archived {
        archived_messages.len()
    } else if using_persisted {
        persisted_messages.len()
    } else {
        live_messages.len()
    };
    let agent_messages = if using_selected_archived {
        archived_agent_messages.len()
    } else if using_persisted {
        persisted_agent_messages.len()
    } else {
        live_agent_messages.len()
    };
    let patches = if using_selected_archived {
        archived_patches.len()
    } else if using_persisted {
        persisted_patches.len()
    } else {
        live_patches.len()
    };
    let evidence = if using_selected_archived {
        archived_evidence.len()
    } else if using_persisted {
        persisted_evidence.len()
    } else {
        live_evidence.len()
    };
    let thread_id = state
        .agents
        .selected_context_agent()
        .and_then(|agent_id| {
            state
                .agents
                .codex_mission_thread_ids
                .get(mission_id)?
                .get(agent_id)
        })
        .cloned()
        .or_else(|| {
            state
                .agents
                .codex_mission_thread_ids
                .get(mission_id)
                .and_then(|threads| threads.values().next().cloned())
        });
    let thread_id = thread_id.or_else(|| {
        let run = selected_archived
            .as_ref()
            .map(|(_, run)| run)
            .or(persisted.as_ref())?;
        state
            .agents
            .selected_context_agent()
            .and_then(|agent_id| run.codex_thread_ids.as_ref()?.get(agent_id).cloned())
            .or_else(|| {
                run.codex_thread_ids
                    .as_ref()
                    .and_then(|threads| threads.values().next().cloned())
            })
            .or_else(|| run.codex_thread_id.clone())
    });
    let saved_runs = artifacts_history_entries(state).len().saturating_sub(1);
    let source = if let Some((entry, _)) = selected_archived.as_ref() {
        entry.label.clone()
    } else {
        "current / latest saved run".into()
    };

    out.extend(dag_kv_block_lines(
        &[
            ("Mission", mission.id.clone()),
            (
                "Mode",
                if mission.swarm {
                    "swarm".into()
                } else {
                    "single-agent".into()
                },
            ),
            ("Phase", mission.phase.label().into()),
            ("Status", mission.status.clone()),
        ],
        width,
    ));
    out.extend(dag_kv_block_lines(
        &[
            ("Agents", mission.assigned_agents.len().to_string()),
            ("Msgs", messages.to_string()),
            ("Replies", agent_messages.to_string()),
            ("Patches", patches.to_string()),
            ("Evidence", evidence.to_string()),
        ],
        width,
    ));
    out.extend(dag_kv_block_lines(
        &[("SavedRuns", saved_runs.to_string()), ("Source", source)],
        width,
    ));
    push_wrapped_detail(
        out,
        "root",
        &format!(".nit/agents/runs/{mission_id}/"),
        width,
    );
    push_wrapped_detail(
        out,
        "run",
        &format!(".nit/agents/runs/{mission_id}/run.json"),
        width,
    );
    push_wrapped_detail(
        out,
        "thread",
        &format!(".nit/agents/runs/{mission_id}/thread.md"),
        width,
    );
    // Show Claude session ID for the selected agent in this mission.
    let claude_session = state
        .agents
        .selected_context_agent()
        .and_then(|agent_id| {
            state
                .agents
                .claude_mission_session_ids
                .get(mission_id)?
                .get(agent_id)
                .cloned()
        })
        .or_else(|| {
            state
                .agents
                .claude_mission_session_ids
                .get(mission_id)
                .and_then(|sessions| sessions.values().next().cloned())
        });
    if let Some(session_id) = claude_session.as_deref() {
        push_wrapped_detail(out, "claude_session", session_id, width);
    }
    if let Some(thread_id) = thread_id.as_deref() {
        push_wrapped_detail(out, "codex_thread", thread_id, width);
    }
    if !mission.assigned_agents.is_empty() {
        push_wrapped_detail(
            out,
            "assigned",
            mission.assigned_agents.join(", ").as_str(),
            width,
        );
    }
    push_wrapped_detail(
        out,
        "note",
        if using_selected_archived {
            "Showing an archived saved run from disk. Press R in ARTIFACTS to switch back to current/latest."
        } else if mission.swarm {
            "Showing mission provenance fallback because no live swarm artifact view was available."
        } else if using_persisted {
            "Showing saved single-agent mission provenance from disk because the live thread is empty."
        } else {
            "Showing single-agent mission provenance from the saved run and thread."
        },
        width,
    );
    push_wrapped_detail(out, "history", "Press R to browse saved runs.", width);
}

fn append_ad_hoc_agent_lines(
    out: &mut Vec<String>,
    state: &AppState,
    agent_id: &str,
    width: usize,
) {
    let live_messages = state
        .agents
        .messages
        .iter()
        .filter(|message| {
            message.mission_id.is_none()
                && (message.agent_id.is_none() || message.agent_id.as_deref() == Some(agent_id))
        })
        .collect::<Vec<_>>();
    let live_agent_messages = live_messages
        .iter()
        .copied()
        .filter(|message| message.agent_id.as_deref() == Some(agent_id))
        .collect::<Vec<_>>();
    let live_patches = state
        .agents
        .patches
        .iter()
        .filter(|patch| patch.mission_id.is_none() && patch.agent_id == agent_id)
        .collect::<Vec<_>>();
    let live_evidence = state
        .agents
        .evidence
        .iter()
        .filter(|item| item.mission_id.is_none() && item.agent_id.as_deref() == Some(agent_id))
        .collect::<Vec<_>>();
    let selected_archived =
        selected_archived_run_for_current_context(state).and_then(|(entry, run)| {
            let has_agent_data = run.messages.iter().any(|message| {
                message.mission_id.is_none()
                    && (message.agent_id.is_none() || message.agent_id.as_deref() == Some(agent_id))
            }) || run
                .patches
                .iter()
                .any(|patch| patch.mission_id.is_none() && patch.agent_id == agent_id)
                || run.evidence.iter().any(|item| {
                    item.mission_id.is_none() && item.agent_id.as_deref() == Some(agent_id)
                });
            has_agent_data.then_some((entry, run))
        });
    let archived_messages = selected_archived
        .as_ref()
        .map(|(_, run)| {
            run.messages
                .iter()
                .filter(|message| {
                    message.mission_id.is_none()
                        && (message.agent_id.is_none()
                            || message.agent_id.as_deref() == Some(agent_id))
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let archived_agent_messages = archived_messages
        .iter()
        .copied()
        .filter(|message| message.agent_id.as_deref() == Some(agent_id))
        .collect::<Vec<_>>();
    let archived_patches = selected_archived
        .as_ref()
        .map(|(_, run)| {
            run.patches
                .iter()
                .filter(|patch| patch.mission_id.is_none() && patch.agent_id == agent_id)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let persisted = load_persisted_ad_hoc_run(state, agent_id);
    let persisted_messages = persisted
        .as_ref()
        .map(|run| {
            run.messages
                .iter()
                .filter(|message| {
                    message.mission_id.is_none()
                        && (message.agent_id.is_none()
                            || message.agent_id.as_deref() == Some(agent_id))
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let persisted_agent_messages = persisted_messages
        .iter()
        .copied()
        .filter(|message| message.agent_id.as_deref() == Some(agent_id))
        .collect::<Vec<_>>();
    let persisted_patches = persisted
        .as_ref()
        .map(|run| {
            run.patches
                .iter()
                .filter(|patch| patch.mission_id.is_none() && patch.agent_id == agent_id)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let _persisted_evidence = persisted
        .as_ref()
        .map(|run| {
            run.evidence
                .iter()
                .filter(|item| {
                    item.mission_id.is_none() && item.agent_id.as_deref() == Some(agent_id)
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let using_selected_archived = selected_archived.is_some();
    let using_persisted = !using_selected_archived
        && live_messages.is_empty()
        && live_patches.is_empty()
        && live_evidence.is_empty();
    let messages = if using_selected_archived {
        archived_messages.len()
    } else if using_persisted {
        persisted_messages.len()
    } else {
        live_messages.len()
    };
    let agent_messages = if using_selected_archived {
        archived_agent_messages.len()
    } else if using_persisted {
        persisted_agent_messages.len()
    } else {
        live_agent_messages.len()
    };
    let patches = if using_selected_archived {
        archived_patches.len()
    } else if using_persisted {
        persisted_patches.len()
    } else {
        live_patches.len()
    };
    let thread_present = state.agents.codex_thread_ids.contains_key(agent_id)
        || state.agents.claude_session_ids.contains_key(agent_id)
        || selected_archived
            .as_ref()
            .and_then(|(_, run)| run.codex_thread_id.as_ref())
            .is_some()
        || persisted
            .as_ref()
            .and_then(|run| run.codex_thread_id.as_ref())
            .is_some();
    let saved_runs = artifacts_history_entries(state).len().saturating_sub(1);
    let source = if let Some((entry, _)) = selected_archived.as_ref() {
        entry.label.clone()
    } else {
        "current / latest saved run".into()
    };

    out.extend(dag_kv_block_lines(
        &[
            ("Agent", agent_id.to_string()),
            ("Context", "ad-hoc".into()),
        ],
        width,
    ));
    out.extend(dag_kv_block_lines(
        &[
            ("Msgs", messages.to_string()),
            ("Replies", agent_messages.to_string()),
            ("Patches", patches.to_string()),
            (
                "Thread",
                if thread_present {
                    "yes".into()
                } else {
                    "no".into()
                },
            ),
        ],
        width,
    ));
    out.extend(dag_kv_block_lines(
        &[("SavedRuns", saved_runs.to_string()), ("Source", source)],
        width,
    ));
    push_wrapped_detail(out, "root", persisted_ad_hoc_root(agent_id).as_str(), width);
    push_wrapped_detail(
        out,
        "run",
        &format!("{}run.json", persisted_ad_hoc_root(agent_id)),
        width,
    );
    push_wrapped_detail(
        out,
        "thread",
        &format!("{}thread.md", persisted_ad_hoc_root(agent_id)),
        width,
    );
    push_wrapped_detail(
        out,
        "note",
        if using_selected_archived {
            "Showing an archived ad-hoc saved run from disk. Press R in ARTIFACTS to switch back to current/latest."
        } else if using_persisted {
            "No mission is selected. Showing saved ad-hoc artifacts from disk because the live thread is empty."
        } else {
            "No mission is selected. This view is built from the live ad-hoc thread for the selected agent. Select a mission in MISSIONS to see mission artifacts."
        },
        width,
    );
    push_wrapped_detail(out, "history", "Press R to browse saved runs.", width);
    if let Some(session_id) = state.agents.claude_session_ids.get(agent_id) {
        push_wrapped_detail(out, "claude_session", session_id.as_str(), width);
    }
    if let Some(thread_id) = state
        .agents
        .codex_thread_ids
        .get(agent_id)
        .cloned()
        .or_else(|| {
            selected_archived
                .as_ref()
                .and_then(|(_, run)| run.codex_thread_id.clone())
        })
        .or_else(|| persisted.and_then(|run| run.codex_thread_id))
    {
        push_wrapped_detail(out, "codex_thread", thread_id.as_str(), width);
    }
}

pub fn artifact_cards_for_context(
    state: &AppState,
    swarm: Option<&SwarmRuntime>,
    preview_chars: usize,
) -> Vec<ArtifactCard> {
    let view = state
        .agents
        .selected_context_mission()
        .and_then(|id| swarm?.swarm_persistence(id));
    artifact_cards_for_snapshot(state, view.as_ref(), preview_chars)
}

fn artifact_cards_for_snapshot(
    state: &AppState,
    view: Option<&SwarmPersistenceView>,
    preview_chars: usize,
) -> Vec<ArtifactCard> {
    // If the user explicitly selected an archived run in the history browser, show only that.
    if let Some((_, run)) = selected_archived_run_for_current_context(state) {
        if let Some(mission_id) = state.agents.selected_context_mission() {
            return build_persisted_mission_cards(&run, mission_id, preview_chars);
        }
        if let Some(agent_id) = state.agents.selected_context_agent() {
            return build_persisted_ad_hoc_cards(&run, agent_id, preview_chars);
        }
    }

    if let Some(mission_id) = state.agents.selected_context_mission() {
        if let Some(view) = view {
            // Use the same prompt→reply tree as regular missions so the
            // graph shows root prompts with agent reply branches.
            let mut cards = build_mission_cards(state, mission_id, preview_chars);

            // Upgrade reply cards: match against swarm task outputs (→ TASK),
            // label only the very first non-task reply as PLAN (the actual
            // swarm plan), all others stay REPLY.
            {
                // Repeated replies from the same worker use the last matching
                // task in plan order, just as a reverse scan would.
                let mut outputs = std::collections::HashMap::new();
                for task in &view.tasks {
                    if let Some(output) = task.output.as_deref() {
                        outputs.insert((task.agent_id.as_str(), output), task);
                    }
                }
                let mut plan_found = false;
                for card in cards.iter_mut() {
                    if card.kind != "REPLY" {
                        continue;
                    }
                    if let ArtifactRef::Message { idx } = &card.reference {
                        if let Some(msg) = state.agents.messages.get(*idx) {
                            if let Some(agent_id) = msg.agent_id.as_deref() {
                                if let Some(task) = outputs.get(&(agent_id, msg.text.as_str())) {
                                    card.kind = "TASK";
                                    card.at =
                                        task.role.as_deref().unwrap_or(&task.state).to_string();
                                    card.reference = ArtifactRef::SwarmTask {
                                        mission_id: view.mission_id.clone(),
                                        task_id: task.id.clone(),
                                    };
                                } else if !plan_found {
                                    card.kind = "PLAN";
                                    card.at = "planner".into();
                                    plan_found = true;
                                }
                                // All other non-task replies stay as "REPLY".
                            }
                        }
                    }
                }
            }

            // Append REPORT and VERIFY as global cards (outside the tree).
            if let Some(report_output) = view.report_output.as_deref() {
                cards.push(ArtifactCard {
                    kind: "REPORT",
                    at: view.report_status.clone().unwrap_or_else(|| "FINAL".into()),
                    owner: view
                        .report_agent_id
                        .clone()
                        .unwrap_or_else(|| "planner".into()),
                    preview: summarize_text_preview(report_output, preview_chars),
                    reference: ArtifactRef::SwarmReport {
                        mission_id: view.mission_id.clone(),
                    },
                });
            }
            if view.has_verification() {
                let status = view.verify_status();
                let preview = swarm_verify_preview(view);
                cards.insert(
                    0,
                    ArtifactCard {
                        kind: "VERIFY",
                        at: status.into(),
                        owner: view.gate_bundle.clone().unwrap_or_else(|| "gates".into()),
                        preview: summarize_text_preview(preview.as_str(), preview_chars),
                        reference: ArtifactRef::SwarmVerify {
                            mission_id: view.mission_id.clone(),
                        },
                    },
                );
            }
            return cards;
        }
        // Prefer live cards (correct tree order from grouping). Fall back to persisted.
        let live = build_mission_cards(state, mission_id, preview_chars);
        if !live.is_empty() {
            return live;
        }
        if let Some(run) = load_persisted_mission_run(state, mission_id) {
            return build_persisted_mission_cards(&run, mission_id, preview_chars);
        }
        return live;
    }

    if let Some(agent_id) = state.agents.selected_context_agent() {
        let live = build_ad_hoc_cards(state, agent_id, preview_chars);
        if !live.is_empty() {
            return live;
        }
        if let Some(run) = load_persisted_ad_hoc_run(state, agent_id) {
            return build_persisted_ad_hoc_cards(&run, agent_id, preview_chars);
        }
        return live;
    }

    Vec::new()
}

#[cfg(test)]
mod report_tests;

fn artifacts_lines(state: &AppState, swarm: Option<&SwarmRuntime>, width: usize) -> Vec<String> {
    let width = width.clamp(18, 240);
    let rule = if std::env::var_os("NIT_ASCII_FALLBACK").is_some() {
        "-"
    } else {
        "─"
    };
    let mission = state.agents.selected_context_mission();
    let agent = state.agents.selected_context_agent();
    // Reuse one snapshot for both rows and summary. A persistence view
    // includes all task outputs, including the full report.
    let view = mission.and_then(|id| swarm?.swarm_persistence(id));
    let cards = artifact_cards_for_snapshot(state, view.as_ref(), width);
    let mut out = Vec::with_capacity(cards.len() + 12);
    let title = if cards.is_empty() {
        " Artifacts".into()
    } else {
        format!(" Artifacts  {}", cards.len())
    };
    out.push(title);
    out.push(rule.repeat(width));

    if cards.is_empty() {
        out.push(" No artifacts yet".into());
        let hint = if mission.is_none() && agent.is_none() {
            "Choose an agent in Roster or a mission in Missions."
        } else {
            "Press R to browse saved runs."
        };
        out.extend(
            wrap_cell_text(hint, width - 2)
                .into_iter()
                .map(|line| format!(" {line}")),
        );
        if mission.is_none()
            && !agent.is_some_and(|id| {
                state.agents.codex_thread_ids.contains_key(id)
                    || state.agents.claude_session_ids.contains_key(id)
            })
        {
            return out;
        }
    } else {
        // Keep the interactive list above the often long provenance paths.
        append_artifact_rows(&mut out, state, cards, width);
    }
    out.push(rule.repeat(width));
    if let Some(view) = &view {
        append_swarm_summary_lines(&mut out, view, width);
    } else if let Some(id) = mission {
        append_mission_provenance_lines(&mut out, state, id, width);
    } else if let Some(id) = agent {
        append_ad_hoc_agent_lines(&mut out, state, id, width);
    }
    out
}

fn append_artifact_rows(
    out: &mut Vec<String>,
    state: &AppState,
    mut cards: Vec<ArtifactCard>,
    width: usize,
) {
    // The number remains the original one-based card index across folds.
    // This lets clicks and keyboard selection address the same popup.
    let digits = cards.len().to_string().len();
    let mut widths = artifact_list_widths(width.saturating_sub(digits + 1));
    fit_artifact_callsigns(&mut widths, &cards);
    let heading = artifact_columns(["Item", "Detail", "Owner", "Preview"], &widths);
    out.push(format!("{:>digits$}    {heading}", "#"));
    let selected = state
        .agents
        .artifacts_selected
        .min(cards.len().saturating_sub(1));
    for (idx, hidden) in visible_artifacts(state, &cards) {
        if hidden > 0 {
            cards[idx].preview = format!("{hidden} hidden  {}", cards[idx].preview);
        }
        let row = artifact_card_row(&cards[idx], &widths, idx == selected, hidden > 0);
        out.push(format!("{:>digits$} {row}", idx + 1));
    }
}

// The same index drives drawing and movement. Never fold the global
// verification, patch and report rows under the final prompt.
fn visible_artifacts(state: &AppState, cards: &[ArtifactCard]) -> Vec<(usize, usize)> {
    let mut visible = Vec::with_capacity(cards.len());
    let mut idx = 0;
    while idx < cards.len() {
        let mut next = idx + 1;
        if cards[idx].kind == "PROMPT" && state.agents.artifacts_collapsed_prompts.contains(&idx) {
            while cards
                .get(next)
                .is_some_and(|c| matches!(c.kind, "PLAN" | "TASK" | "REPLY" | "SYNTH"))
            {
                next += 1;
            }
            // A direct link from chat can select a folded reply.
            if (idx + 1..next).contains(&state.agents.artifacts_selected) {
                next = idx + 1;
            }
        }
        visible.push((idx, next - idx - 1));
        idx = next;
    }
    visible
}

fn artifact_row(line: &str) -> Option<(usize, &str)> {
    let (number, row) = line.trim_start().split_once(' ')?;
    let idx = number.parse::<usize>().ok()?.checked_sub(1)?;
    let mut chars = row.chars();
    if !matches!(chars.next(), Some(CURSOR_PRIMARY | CURSOR_FALLBACK | ' '))
        || !matches!(
            chars.next(),
            Some('▸' | '▾' | '↳' | '◆' | '>' | 'v' | '-' | '*')
        )
        || chars.next() != Some(' ')
    {
        return None;
    }
    Some((idx, row))
}

pub fn artifacts_card_index_for_line(lines: &[String], line_idx: usize) -> Option<usize> {
    artifact_row(lines.get(line_idx)?).map(|(idx, _)| idx)
}

/// The disclosure glyph folds a prompt. Clicking its text still opens the original.
pub(crate) fn artifact_disclosure_hit(line: &str, col: usize) -> bool {
    let Some((_, row)) = artifact_row(line) else {
        return false;
    };
    let marker = line.len() - row.len();
    col == marker + 1
        && matches!(
            row.chars().nth(1),
            Some(
                TREE_CLOSED_PRIMARY | TREE_OPEN_PRIMARY | TREE_CLOSED_FALLBACK | TREE_OPEN_FALLBACK
            )
        )
}

pub fn artifacts_card_line_for_index(lines: &[String], card_idx: usize) -> Option<usize> {
    lines
        .iter()
        .position(|line| artifact_row(line).is_some_and(|(idx, _)| idx == card_idx))
}

pub fn artifacts_card_count(lines: &[String]) -> usize {
    lines
        .iter()
        .filter(|line| artifact_row(line).is_some())
        .count()
}

pub(crate) fn artifact_selection_step(
    state: &AppState,
    cards: &[ArtifactCard],
    delta: i32,
) -> Option<(usize, usize)> {
    let rows = visible_artifacts(state, cards);
    let last = rows.len().checked_sub(1)?;
    let current = rows
        .partition_point(|(idx, _)| *idx < state.agents.artifacts_selected)
        .min(last);
    let target = current.saturating_add_signed(delta as isize).min(last);
    // Heading, divider and column labels precede the first artifact.
    Some((rows[target].0, target + 3))
}

#[derive(Clone, Debug)]
pub enum ArtifactsPopupRef {
    Message {
        idx: usize,
    },
    Patch {
        idx: usize,
    },
    Evidence {
        idx: usize,
    },
    PersistedMessage {
        message: AgentMessage,
    },
    PersistedPatch {
        patch: PersistedPatchRecord,
        path: Option<String>,
    },
    PersistedEvidence {
        item: EvidenceItem,
    },
    SwarmTask {
        mission_id: String,
        task_id: String,
    },
    SwarmReport {
        mission_id: String,
    },
    SwarmVerify {
        mission_id: String,
    },
}

pub fn artifacts_popup_ref(
    state: &AppState,
    swarm: &SwarmRuntime,
    width: usize,
) -> Option<ArtifactsPopupRef> {
    if let Some(idx) = state.agents.artifacts_popup_reply_idx {
        return Some(ArtifactsPopupRef::Message { idx });
    }
    let width = width.max(32);
    let widths = artifact_list_widths(width);
    let preview_chars = widths
        .get(3)
        .copied()
        .unwrap_or(120)
        .saturating_sub(1)
        .max(10);

    let cards = artifact_cards_for_context(state, Some(swarm), preview_chars);

    if cards.is_empty() {
        return None;
    }
    let selected_idx = state
        .agents
        .artifacts_selected
        .min(cards.len().saturating_sub(1));
    let card = &cards[selected_idx];

    match &card.reference {
        ArtifactRef::Message { idx } => Some(ArtifactsPopupRef::Message { idx: *idx }),
        ArtifactRef::Patch { idx } => Some(ArtifactsPopupRef::Patch { idx: *idx }),
        ArtifactRef::Evidence { idx } => Some(ArtifactsPopupRef::Evidence { idx: *idx }),
        ArtifactRef::PersistedMessage { message } => Some(ArtifactsPopupRef::PersistedMessage {
            message: message.clone(),
        }),
        ArtifactRef::PersistedPatch { patch, path } => Some(ArtifactsPopupRef::PersistedPatch {
            patch: patch.clone(),
            path: path.clone(),
        }),
        ArtifactRef::PersistedEvidence { item } => {
            Some(ArtifactsPopupRef::PersistedEvidence { item: item.clone() })
        }
        ArtifactRef::SwarmTask {
            mission_id,
            task_id,
        } => Some(ArtifactsPopupRef::SwarmTask {
            mission_id: mission_id.clone(),
            task_id: task_id.clone(),
        }),
        ArtifactRef::SwarmReport { mission_id } => Some(ArtifactsPopupRef::SwarmReport {
            mission_id: mission_id.clone(),
        }),
        ArtifactRef::SwarmVerify { mission_id } => Some(ArtifactsPopupRef::SwarmVerify {
            mission_id: mission_id.clone(),
        }),
    }
}

// Drives artifacts-popup chat dispatch to the correct agent context.
pub fn selected_artifact_agent_id(
    state: &AppState,
    swarm: &SwarmRuntime,
    width: usize,
) -> Option<String> {
    if let Some(idx) = state.agents.artifacts_popup_reply_idx {
        return state.agents.messages.get(idx)?.agent_id.clone();
    }
    let width = width.max(32);
    let widths = artifact_list_widths(width);
    let preview_chars = widths
        .get(3)
        .copied()
        .unwrap_or(120)
        .saturating_sub(1)
        .max(10);
    let cards = artifact_cards_for_context(state, Some(swarm), preview_chars);
    if cards.is_empty() {
        return None;
    }
    let selected_idx = state
        .agents
        .artifacts_selected
        .min(cards.len().saturating_sub(1));
    let card = &cards[selected_idx];

    // Try to resolve agent_id from the card reference.
    match &card.reference {
        ArtifactRef::Message { idx } => state
            .agents
            .messages
            .get(*idx)
            .and_then(|msg| msg.agent_id.clone()),
        ArtifactRef::SwarmTask { mission_id, .. }
        | ArtifactRef::SwarmReport { mission_id }
        | ArtifactRef::SwarmVerify { mission_id } => {
            // For swarm artifacts, check the card owner field which contains the agent id.
            let owner = card.owner.trim();
            if !owner.is_empty() && state.agents.agents.iter().any(|a| a.id == owner) {
                Some(owner.to_string())
            } else {
                // Fall back to the planner for this mission.
                swarm
                    .session_config(mission_id)
                    .map(|c| c.planner_agent_id.clone())
            }
        }
        _ => None,
    }
}

pub fn selected_artifact_mission_id(
    state: &AppState,
    swarm: &SwarmRuntime,
    width: usize,
) -> Option<String> {
    if let Some(idx) = state.agents.artifacts_popup_reply_idx {
        return state.agents.messages.get(idx)?.mission_id.clone();
    }
    let width = width.max(32);
    let widths = artifact_list_widths(width);
    let preview_chars = widths
        .get(3)
        .copied()
        .unwrap_or(120)
        .saturating_sub(1)
        .max(10);
    let cards = artifact_cards_for_context(state, Some(swarm), preview_chars);
    if cards.is_empty() {
        return None;
    }
    let selected_idx = state
        .agents
        .artifacts_selected
        .min(cards.len().saturating_sub(1));
    let card = &cards[selected_idx];

    match &card.reference {
        ArtifactRef::Message { idx } => state
            .agents
            .messages
            .get(*idx)
            .and_then(|msg| msg.mission_id.clone()),
        ArtifactRef::SwarmTask { mission_id, .. }
        | ArtifactRef::SwarmReport { mission_id }
        | ArtifactRef::SwarmVerify { mission_id } => Some(mission_id.clone()),
        _ => None,
    }
}

pub fn is_selected_artifact_prompt(state: &AppState, swarm: &SwarmRuntime, width: usize) -> bool {
    // The archive opens its own entry without changing the underlying list.
    if let Some(entry) = &state.agents.global_archive_opened_entry {
        return entry.kind == "PROMPT";
    }
    if let Some(idx) = state.agents.artifacts_popup_reply_idx {
        return state
            .agents
            .messages
            .get(idx)
            .is_some_and(|msg| msg.agent_id.is_none());
    }
    let width = width.max(32);
    let widths = artifact_list_widths(width);
    let preview_chars = widths
        .get(3)
        .copied()
        .unwrap_or(120)
        .saturating_sub(1)
        .max(10);
    let cards = artifact_cards_for_context(state, Some(swarm), preview_chars);
    if cards.is_empty() {
        return false;
    }
    let selected_idx = state
        .agents
        .artifacts_selected
        .min(cards.len().saturating_sub(1));
    cards[selected_idx].kind == "PROMPT"
}

pub fn artifacts_popup_ref_for_message(
    state: &AppState,
    swarm: Option<&SwarmRuntime>,
    width: usize,
    message_idx: usize,
) -> Option<ArtifactsPopupRef> {
    let message = state.agents.messages.get(message_idx)?;
    if message.kind.as_deref() == Some("followup-history") {
        return None;
    }
    if let Some(swarm) = swarm {
        if let Some((mission_id, agent_id)) = message
            .mission_id
            .as_deref()
            .zip(message.agent_id.as_deref())
        {
            if let Some(view) = swarm.swarm_persistence(mission_id) {
                if view.report_output.as_deref() == Some(message.text.as_str())
                    && view
                        .report_agent_id
                        .as_deref()
                        .is_none_or(|report_agent_id| report_agent_id == agent_id)
                {
                    return Some(ArtifactsPopupRef::SwarmReport {
                        mission_id: mission_id.to_string(),
                    });
                }

                if let Some(task) = view.tasks.iter().rev().find(|task| {
                    task.agent_id == agent_id
                        && task.output.as_deref() == Some(message.text.as_str())
                }) {
                    return Some(ArtifactsPopupRef::SwarmTask {
                        mission_id: mission_id.to_string(),
                        task_id: task.id.clone(),
                    });
                }

                if view.gate_output.as_deref() == Some(message.text.as_str()) {
                    return Some(ArtifactsPopupRef::SwarmVerify {
                        mission_id: mission_id.to_string(),
                    });
                }
            }
        }
    }

    // If the message has an agent_id it is an agent reply and always viewable as an artifact,
    // even when it doesn't appear in the current artifact card list (e.g. the planner's
    // initial reply in a swarm, which build_swarm_cards doesn't include).
    if message.agent_id.is_some() {
        return Some(ArtifactsPopupRef::Message { idx: message_idx });
    }

    artifacts_card_index_for_message(state, swarm, width, message_idx)
        .map(|_| ArtifactsPopupRef::Message { idx: message_idx })
}

pub fn artifacts_card_index_for_swarm_task(
    state: &AppState,
    swarm: &SwarmRuntime,
    width: usize,
    mission_id: &str,
    task_id: &str,
) -> Option<usize> {
    let width = width.max(32);
    let widths = artifact_list_widths(width);
    let preview_chars = widths
        .get(3)
        .copied()
        .unwrap_or(120)
        .saturating_sub(1)
        .max(10);
    let cards = artifact_cards_for_context(state, Some(swarm), preview_chars);
    cards.iter().position(|card| {
        matches!(
            &card.reference,
            ArtifactRef::SwarmTask {
                mission_id: card_mission_id,
                task_id: card_task_id,
            } if card_mission_id == mission_id && card_task_id == task_id
        )
    })
}

pub fn artifacts_card_index_for_swarm_report(
    state: &AppState,
    swarm: &SwarmRuntime,
    width: usize,
    mission_id: &str,
) -> Option<usize> {
    let width = width.max(32);
    let widths = artifact_list_widths(width);
    let preview_chars = widths
        .get(3)
        .copied()
        .unwrap_or(120)
        .saturating_sub(1)
        .max(10);
    let cards = artifact_cards_for_context(state, Some(swarm), preview_chars);
    cards.iter().position(|card| {
        matches!(
            &card.reference,
            ArtifactRef::SwarmReport {
                mission_id: card_mission_id,
            } if card_mission_id == mission_id
        )
    })
}

pub fn artifacts_card_index_for_swarm_verify(
    state: &AppState,
    swarm: &SwarmRuntime,
    width: usize,
    mission_id: &str,
) -> Option<usize> {
    let width = width.max(32);
    let widths = artifact_list_widths(width);
    let preview_chars = widths
        .get(3)
        .copied()
        .unwrap_or(120)
        .saturating_sub(1)
        .max(10);
    let cards = artifact_cards_for_context(state, Some(swarm), preview_chars);
    cards.iter().position(|card| {
        matches!(
            &card.reference,
            ArtifactRef::SwarmVerify {
                mission_id: card_mission_id,
            } if card_mission_id == mission_id
        )
    })
}

pub fn artifacts_card_index_for_message(
    state: &AppState,
    swarm: Option<&SwarmRuntime>,
    width: usize,
    message_idx: usize,
) -> Option<usize> {
    let width = width.max(32);
    let widths = artifact_list_widths(width);
    let preview_chars = widths
        .get(3)
        .copied()
        .unwrap_or(120)
        .saturating_sub(1)
        .max(10);
    let cards = artifact_cards_for_context(state, swarm, preview_chars);
    cards.iter().position(
        |card| matches!(&card.reference, ArtifactRef::Message { idx } if *idx == message_idx),
    )
}

pub fn artifacts_card_index_for_popup_ref(
    state: &AppState,
    swarm: Option<&SwarmRuntime>,
    width: usize,
    popup_ref: &ArtifactsPopupRef,
) -> Option<usize> {
    match popup_ref {
        ArtifactsPopupRef::Message { idx } => {
            artifacts_card_index_for_message(state, swarm, width, *idx)
        }
        ArtifactsPopupRef::Patch { .. }
        | ArtifactsPopupRef::Evidence { .. }
        | ArtifactsPopupRef::PersistedMessage { .. }
        | ArtifactsPopupRef::PersistedPatch { .. }
        | ArtifactsPopupRef::PersistedEvidence { .. } => None,
        ArtifactsPopupRef::SwarmTask {
            mission_id,
            task_id,
        } => swarm.and_then(|swarm| {
            artifacts_card_index_for_swarm_task(state, swarm, width, mission_id, task_id)
        }),
        ArtifactsPopupRef::SwarmReport { mission_id } => swarm.and_then(|swarm| {
            artifacts_card_index_for_swarm_report(state, swarm, width, mission_id)
        }),
        ArtifactsPopupRef::SwarmVerify { mission_id } => swarm.and_then(|swarm| {
            artifacts_card_index_for_swarm_verify(state, swarm, width, mission_id)
        }),
    }
}

pub fn artifacts_popup_strings(
    state: &AppState,
    swarm: &SwarmRuntime,
    width: usize,
) -> Vec<String> {
    let width = width.max(32);
    let widths = artifact_list_widths(width);
    let preview_chars = widths
        .get(3)
        .copied()
        .unwrap_or(120)
        .saturating_sub(1)
        .max(10);

    let cards = artifact_cards_for_context(state, Some(swarm), preview_chars);

    if cards.is_empty() {
        return vec![" No artifacts captured yet.".into()];
    }
    let selected_idx = state
        .agents
        .artifacts_selected
        .min(cards.len().saturating_sub(1));
    let card = &cards[selected_idx];

    let mut out = vec![format!(
        " {}  {}  {}",
        card.kind,
        compact_agent_display_id(&card.owner),
        if card.at.trim().is_empty() {
            "--"
        } else {
            card.at.as_str()
        }
    )];
    out.push("─".repeat(width.min(240)));

    match &card.reference {
        ArtifactRef::Message { idx } => {
            let Some(message) = state.agents.messages.get(*idx) else {
                out.push(" Message not found.".into());
                return out;
            };
            push_wrapped_detail(&mut out, "at", message.at.as_str(), width);
            if let Some(agent) = message.agent_id.as_deref() {
                push_wrapped_detail(&mut out, "agent", agent, width);
            } else {
                push_wrapped_detail(&mut out, "agent", "You", width);
            }
            if let Some(mission_id) = message.mission_id.as_deref() {
                push_wrapped_detail(&mut out, "mission", mission_id, width);
            } else {
                push_wrapped_detail(&mut out, "mission", "ad-hoc", width);
            }
            out.push("─".repeat(width.min(240)));
            out.push(" Content".into());
            for line in wrap_cell_text(message.text.as_str(), width.saturating_sub(1)) {
                out.push(format!(" {line}"));
            }
        }
        ArtifactRef::PersistedMessage { message } => {
            push_wrapped_detail(&mut out, "at", message.at.as_str(), width);
            if let Some(agent) = message.agent_id.as_deref() {
                push_wrapped_detail(&mut out, "agent", agent, width);
            } else {
                push_wrapped_detail(&mut out, "agent", "You", width);
            }
            if let Some(mission_id) = message.mission_id.as_deref() {
                push_wrapped_detail(&mut out, "mission", mission_id, width);
            } else {
                push_wrapped_detail(&mut out, "mission", "ad-hoc", width);
            }
            out.push("─".repeat(width.min(240)));
            out.push(" Content".into());
            for line in wrap_cell_text(message.text.as_str(), width.saturating_sub(1)) {
                out.push(format!(" {line}"));
            }
        }
        ArtifactRef::Patch { idx } => {
            let Some(patch) = state.agents.patches.get(*idx) else {
                out.push(" Patch not found.".into());
                return out;
            };
            push_wrapped_detail(&mut out, "id", patch.id.as_str(), width);
            push_wrapped_detail(&mut out, "status", patch.status.label(), width);
            push_wrapped_detail(&mut out, "agent", patch.agent_id.as_str(), width);
            if let Some(mission_id) = patch.mission_id.as_deref() {
                push_wrapped_detail(&mut out, "mission", mission_id, width);
                push_wrapped_detail(
                    &mut out,
                    "path",
                    &format!(
                        ".nit/agents/runs/{}/patches/{}.diff",
                        mission_id,
                        sanitize_artifact_path_segment(patch.id.as_str())
                    ),
                    width,
                );
            } else {
                push_wrapped_detail(&mut out, "mission", "ad-hoc", width);
            }
            push_wrapped_detail(&mut out, "title", patch.title.as_str(), width);
            push_wrapped_detail(&mut out, "summary", patch.summary.as_str(), width);

            out.push("─".repeat(width.min(240)));
            out.push(" Diff (excerpt)".into());
            let max_lines = 180usize;
            let total_lines = patch.diff.lines().count();
            let excerpt = patch
                .diff
                .lines()
                .take(max_lines)
                .collect::<Vec<_>>()
                .join("\n");
            for line in wrap_cell_text(excerpt.as_str(), width.saturating_sub(1)) {
                out.push(format!(" {line}"));
            }
            if total_lines > max_lines {
                out.push(format!(
                    " (diff truncated; showing first {max_lines} lines)"
                ));
            }
        }
        ArtifactRef::PersistedPatch { patch, path } => {
            push_wrapped_detail(&mut out, "id", patch.id.as_str(), width);
            push_wrapped_detail(
                &mut out,
                "status",
                if patch.status.trim().is_empty() {
                    "--"
                } else {
                    patch.status.as_str()
                },
                width,
            );
            if !patch.agent_id.trim().is_empty() {
                push_wrapped_detail(&mut out, "agent", patch.agent_id.as_str(), width);
            }
            if let Some(mission_id) = patch.mission_id.as_deref() {
                push_wrapped_detail(&mut out, "mission", mission_id, width);
            } else {
                push_wrapped_detail(&mut out, "mission", "ad-hoc", width);
            }
            if let Some(path) = path.as_deref() {
                push_wrapped_detail(&mut out, "path", path, width);
            }
            if !patch.title.trim().is_empty() {
                push_wrapped_detail(&mut out, "title", patch.title.as_str(), width);
            }
            if !patch.summary.trim().is_empty() {
                push_wrapped_detail(&mut out, "summary", patch.summary.as_str(), width);
            }

            out.push("─".repeat(width.min(240)));
            out.push(" Diff (excerpt)".into());
            let diff = persisted_patch_diff_excerpt(patch, path.as_deref());
            let max_lines = 180usize;
            let total_lines = diff.lines().count();
            let excerpt = diff.lines().take(max_lines).collect::<Vec<_>>().join("\n");
            for line in wrap_cell_text(excerpt.as_str(), width.saturating_sub(1)) {
                out.push(format!(" {line}"));
            }
            if total_lines > max_lines {
                out.push(format!(
                    " (diff truncated; showing first {max_lines} lines)"
                ));
            }
        }
        ArtifactRef::Evidence { idx } => {
            let Some(item) = state.agents.evidence.get(*idx) else {
                out.push(" Evidence item not found.".into());
                return out;
            };
            push_wrapped_detail(&mut out, "id", item.id.as_str(), width);
            if let Some(agent) = item.agent_id.as_deref() {
                push_wrapped_detail(&mut out, "agent", agent, width);
            }
            if let Some(mission_id) = item.mission_id.as_deref() {
                push_wrapped_detail(&mut out, "mission", mission_id, width);
            } else {
                push_wrapped_detail(&mut out, "mission", "ad-hoc", width);
            }
            push_wrapped_detail(&mut out, "title", item.title.as_str(), width);
            push_wrapped_detail(&mut out, "detail", item.detail.as_str(), width);
            if let Some(link) = item.link.as_deref() {
                push_wrapped_detail(&mut out, "link", link, width);
            }
        }
        ArtifactRef::PersistedEvidence { item } => {
            push_wrapped_detail(&mut out, "id", item.id.as_str(), width);
            if let Some(agent) = item.agent_id.as_deref() {
                push_wrapped_detail(&mut out, "agent", agent, width);
            }
            if let Some(mission_id) = item.mission_id.as_deref() {
                push_wrapped_detail(&mut out, "mission", mission_id, width);
            } else {
                push_wrapped_detail(&mut out, "mission", "ad-hoc", width);
            }
            push_wrapped_detail(&mut out, "title", item.title.as_str(), width);
            push_wrapped_detail(&mut out, "detail", item.detail.as_str(), width);
            if let Some(link) = item.link.as_deref() {
                push_wrapped_detail(&mut out, "link", link, width);
            }
        }
        ArtifactRef::SwarmTask {
            mission_id,
            task_id,
        } => {
            let Some(view) = swarm.swarm_persistence(mission_id.as_str()) else {
                out.push(" Swarm persistence not available.".into());
                return out;
            };
            let Some(task) = view.tasks.iter().find(|task| task.id == *task_id) else {
                out.push(" Swarm task not found.".into());
                return out;
            };
            append_swarm_task_detail_lines(&mut out, &view, task, width);
        }
        ArtifactRef::SwarmReport { mission_id } => {
            let Some(view) = swarm.swarm_persistence(mission_id.as_str()) else {
                out.push(" Swarm persistence not available.".into());
                return out;
            };
            append_swarm_report_detail_lines(&mut out, &view, width);
        }
        ArtifactRef::SwarmVerify { mission_id } => {
            let Some(view) = swarm.swarm_persistence(mission_id.as_str()) else {
                out.push(" Swarm persistence not available.".into());
                return out;
            };
            append_swarm_verify_detail_lines(&mut out, &view, width);
        }
    }

    while out.last().is_some_and(|line| line.is_empty()) {
        out.pop();
    }
    out
}

fn diagnostics_lines(state: &AppState, width: usize) -> Vec<String> {
    const LIMIT: usize = 12;
    let mut out = vec![" Summary".into(), work_divider(width)];
    let mut counts = [0usize; 3];
    let mut recent = Vec::with_capacity(LIMIT);
    for event in state.agents.diag_events.iter().rev() {
        let index = match event.severity {
            AgentAlertSeverity::Error => 0,
            AgentAlertSeverity::Warn => 1,
            AgentAlertSeverity::Info => 2,
        };
        counts[index] += 1;
        if index < 2 && recent.len() < LIMIT {
            recent.push(event);
        }
    }
    let [errors, warns, infos] = counts;
    let mut counts_row = String::new();
    for label in [
        format!("{errors} error"),
        format!("{warns} warn"),
        format!("{infos} info"),
    ] {
        if !counts_row.is_empty() && counts_row.len() + 2 + label.len() > width {
            out.push(std::mem::take(&mut counts_row));
        }
        counts_row.push_str(if counts_row.is_empty() { " " } else { "  " });
        counts_row.push_str(&label);
    }
    out.push(counts_row);
    if let Some(path) = diagnostics_log_file_path(state) {
        push_activity_text(&mut out, " Log  ", path, width);
    }
    out.push(String::new());
    out.push(" Recent issues".into());
    if recent.is_empty() {
        push_activity_text(&mut out, " ", "No warnings or errors.", width);
    }
    for event in recent {
        out.extend(event_rows(
            event.severity,
            &event.at,
            &event.source,
            &event.message,
            width,
        ));
    }

    if !state.logs.is_empty() {
        out.push(String::new());
        out.push(" Runtime log".into());
        let prefix = if std::env::var_os("NIT_ASCII_FALLBACK").is_some() {
            " - "
        } else {
            " · "
        };
        for line in state.logs.iter().rev().take(LIMIT) {
            push_activity_text(&mut out, prefix, &compact_runtime_log_line(line), width);
        }
    }
    out
}

fn compact_runtime_log_line(line: &str) -> String {
    let mut parts = line.splitn(4, ' ');
    let Some(timestamp) = parts.next() else {
        return line.to_string();
    };
    let Some(level) = parts.next() else {
        return line.to_string();
    };
    let Some(target) = parts.next() else {
        return line.to_string();
    };
    let Some(message) = parts.next() else {
        return line.to_string();
    };
    let time = timestamp
        .rsplit('T')
        .next()
        .unwrap_or(timestamp)
        .trim_end_matches('Z')
        .split('.')
        .next()
        .unwrap_or(timestamp);
    let target = target.trim_end_matches(':');
    format!("{time} {level} {target} {message}")
}

fn diagnostics_log_file_path(state: &AppState) -> Option<&str> {
    state.logs.iter().rev().find_map(|line| {
        let (_, path) = line.split_once("Log file:")?;
        let path = path.trim();
        (!path.is_empty()).then_some(path)
    })
}

fn activity_wrap(text: &str, width: usize) -> Vec<String> {
    // Expand tabs before wrapping so the final render pass cannot move a
    // message or an endpoint past the edge of the pane.
    if text.contains('\t') {
        wrap_cell_text(&text.replace('\t', "    "), width)
    } else {
        wrap_cell_text(text, width)
    }
}

fn push_activity_text(out: &mut Vec<String>, prefix: &str, value: &str, width: usize) {
    let inset = prefix.width();
    let mut rows = activity_wrap(value, width.saturating_sub(inset)).into_iter();
    out.push(format!("{prefix}{}", rows.next().unwrap_or_default()));
    for row in rows {
        out.push(format!("{:inset$}{row}", ""));
    }
}

fn scratchpad_lines(state: &AppState, width: usize) -> Vec<String> {
    let mut out = vec![" Scratchpad".into(), work_divider(width)];
    let notes = state.notes_buffer();
    for index in 0..notes.lines_len() {
        let line = notes.line_as_string(index);
        out.extend(activity_wrap(line.trim_end_matches(['\n', '\r']), width));
    }
    out
}

fn ops_styled_line(
    state: &AppState,
    line_idx: usize,
    line: &str,
    width: usize,
    theme: &Theme,
) -> Line<'static> {
    // Preserve the existing scroll semantics by styling the same string lines that
    // `current_lines_for_width()` produces (so mouse selection/copy still matches).
    if line_idx == 0 {
        return Line::from(Span::styled(
            line.to_string(),
            theme.status_idle_style().add_modifier(Modifier::BOLD),
        ));
    }
    if line_idx == 1 && !line.is_empty() && line.chars().all(|c| matches!(c, '─' | '-')) {
        return Line::styled(line.to_string(), Style::default().fg(theme.border));
    }

    let usable = width.max(18);
    match state.agents.dock_tab {
        AgentOpsTab::Roster => roster_styled_line(state, line_idx, line, width, theme),
        AgentOpsTab::Missions => mission_styled_line(state, line_idx, line, usable, theme),
        AgentOpsTab::Mcp => mcp_styled_line(state, line_idx, line, usable, theme),
        AgentOpsTab::Alerts => alert_styled_line(state, line_idx, line, usable, theme),
        AgentOpsTab::Dag => dag_styled_line(line_idx, line, usable, theme),
        AgentOpsTab::Diagnostics => diagnostics_styled_line(line, theme),
        AgentOpsTab::Evidence => artifacts_styled_line(state, line_idx, line, usable, theme),
        // Patch is legacy/hidden; treat it as Diagnostics.
        AgentOpsTab::Patch => diagnostics_styled_line(line, theme),
        AgentOpsTab::Scratchpad => Line::from(Span::styled(
            line.to_string(),
            Style::default().fg(theme.foreground),
        )),
    }
}

fn artifacts_styled_line(
    _state: &AppState,
    line_idx: usize,
    line: &str,
    usable: usize,
    theme: &Theme,
) -> Line<'static> {
    if line.is_empty() {
        return Line::from("");
    }
    if line.chars().all(|ch| matches!(ch, '─' | '-')) {
        return Line::from(Span::styled(
            line.to_owned(),
            Style::default().fg(theme.border),
        ));
    }
    if line.trim_start().starts_with("#    ") || line == " No artifacts yet" {
        return Line::from(Span::styled(
            line.to_owned(),
            theme.status_idle_style().add_modifier(Modifier::BOLD),
        ));
    }
    if let Some((_, row)) = artifact_row(line) {
        let selected = row.starts_with([CURSOR_PRIMARY, CURSOR_FALLBACK]);
        let base = if selected {
            Style::default().bg(theme.selection_bg)
        } else {
            Style::default()
        };
        let mut cells = row.chars();
        cells.nth(2);
        let content = cells.as_str();
        let (kind, rest) = content.split_once(' ').unwrap_or((content, ""));
        let marker = &line[..line.len() - content.len()];
        let color = match kind {
            "PROMPT" | "REPORT" => theme.accent,
            "VERIFY" => match rest.split_whitespace().next() {
                Some("FAIL") => theme.error,
                Some("PASS") => theme.success,
                _ => theme.warning,
            },
            "PATCH" => theme.warning,
            _ => theme.hl.link,
        };
        return Line::from(vec![
            Span::styled(
                marker.to_owned(),
                base.fg(if selected { theme.accent } else { theme.muted }),
            ),
            Span::styled(kind.to_owned(), base.fg(color).add_modifier(Modifier::BOLD)),
            Span::styled(content[kind.len()..].to_owned(), base.fg(theme.foreground)),
        ]);
    }

    if line.contains(':') {
        let base = Style::default().fg(theme.foreground);
        let label_style = base.fg(theme.muted);
        let mut spans = Vec::new();
        for (idx, segment) in line.split(" | ").enumerate() {
            if idx > 0 {
                spans.push(Span::styled(" | ", label_style));
            }
            if let Some((label, value)) = segment.split_once(':') {
                spans.push(Span::styled(format!("{label}:"), label_style));
                spans.push(Span::styled(
                    value.to_owned(),
                    artifact_kv_value_style(label, value, base, usable, theme),
                ));
            } else {
                spans.push(Span::styled(segment.to_owned(), base));
            }
        }
        return Line::from(spans);
    }

    Line::from(Span::styled(
        line.to_string(),
        ops_line_style(line_idx, line, theme),
    ))
}

fn artifact_kv_value_style(
    label: &str,
    value: &str,
    base: Style,
    _usable: usize,
    theme: &Theme,
) -> Style {
    let label = label.trim().to_ascii_lowercase();
    let value = value.trim();

    match label.as_str() {
        "agent" => base.fg(theme.warning).add_modifier(Modifier::BOLD),
        "context" => base.fg(theme.accent).add_modifier(Modifier::BOLD),
        "thread" => {
            if value.eq_ignore_ascii_case("yes") {
                base.fg(theme.success).add_modifier(Modifier::BOLD)
            } else if value.eq_ignore_ascii_case("no") {
                base.fg(theme.muted)
            } else {
                base.fg(theme.hl.link).add_modifier(Modifier::UNDERLINED)
            }
        }
        "msgs" | "replies" | "patches" | "agents" | "evidence" => {
            if value.parse::<u64>().unwrap_or(0) == 0 {
                base.fg(theme.muted)
            } else {
                base.fg(theme.accent).add_modifier(Modifier::BOLD)
            }
        }
        "mission" | "mode" | "phase" | "status" => {
            base.fg(theme.accent).add_modifier(Modifier::BOLD)
        }
        "codex_thread" | "claude_session" | "root" | "run" | "path" | "log" | "link" => {
            base.fg(theme.hl.link).add_modifier(Modifier::UNDERLINED)
        }
        "note" => base.fg(theme.muted),
        _ => base,
    }
}

fn diagnostics_styled_line(line: &str, theme: &Theme) -> Line<'static> {
    if matches!(line, " Recent issues" | " Runtime log") {
        return Line::styled(
            line.to_owned(),
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        );
    }
    if let Some(path) = line.strip_prefix(" Log  ") {
        return Line::from(vec![
            Span::styled(" Log  ", theme.status_idle_style()),
            Span::styled(path.to_owned(), Style::default().fg(theme.hl.link)),
        ]);
    }
    for prefix in [" · ", " - "] {
        if let Some(rest) = line.strip_prefix(prefix) {
            return event_line(prefix, rest, true, theme);
        }
    }
    if line.starts_with(" ERROR ") || line.starts_with(" WARN ") {
        return event_line(" ", &line[1..], false, theme);
    }
    if line.as_bytes().get(1).is_some_and(u8::is_ascii_digit) {
        let mut spans = Vec::new();
        for (i, count) in line.split("  ").enumerate() {
            if i > 0 {
                spans.push(Span::raw("  "));
            }
            let color = if count.trim_start().starts_with("0 ") {
                theme.muted
            } else if count.ends_with(" error") {
                theme.error
            } else if count.ends_with(" warn") {
                theme.warning
            } else {
                theme.foreground
            };
            spans.push(Span::styled(count.to_owned(), Style::default().fg(color)));
        }
        return Line::from(spans);
    }
    Line::styled(line.to_owned(), Style::default().fg(theme.foreground))
}

// Keep the exact whitespace in the selectable line even for a partial
// timestamp, source, or unstructured log message.
fn event_line(marker: &str, mut rest: &str, runtime: bool, theme: &Theme) -> Line<'static> {
    let selected = matches!(
        marker.chars().next(),
        Some(CURSOR_PRIMARY | CURSOR_FALLBACK | '│' | '|')
    );
    let marker_style = if selected {
        Style::default().fg(theme.accent)
    } else {
        theme.status_idle_style()
    };
    let mut spans = vec![Span::styled(marker.to_owned(), marker_style)];
    if !rest.starts_with(' ') && !matches!(marker, "│" | "|") {
        // Runtime logs put time before severity. Alerts put severity first.
        for field in 0..3 {
            if rest.is_empty() {
                break;
            }
            let end = rest.find(' ').unwrap_or(rest.len());
            let next = rest[end..].trim_start_matches(' ');
            let token = &rest[..rest.len() - next.len()];
            let style = if field == 2 {
                Style::default().fg(theme.hl.link)
            } else if field == usize::from(runtime) {
                let color = match &rest[..end] {
                    "ERROR" => theme.error,
                    "WARN" => theme.warning,
                    _ => theme.accent,
                };
                Style::default().fg(color).add_modifier(Modifier::BOLD)
            } else {
                theme.status_idle_style()
            };
            spans.push(Span::styled(token.to_owned(), style));
            rest = next;
        }
    }
    spans.push(Span::styled(
        rest.to_owned(),
        Style::default().fg(theme.foreground),
    ));
    let mut row = Line::from(spans);
    if selected {
        row = row.style(Style::default().bg(theme.selection_bg));
    }
    row
}

pub(crate) fn ops_table_bg(theme: &Theme) -> Color {
    theme.list_background()
}

fn dag_state_style(state: &str, theme: &Theme) -> Style {
    let color = match state.trim() {
        "Failed" | "FAILED" | "FAIL" | "ERROR" => theme.error,
        "Done" | "DONE" | "PASS" => theme.success,
        "Pending" | "PENDING" | "Queued" | "QUEUED" => theme.warning,
        "Running" | "RUNNING" | "PLAN" | "SYNTH" | "PROOF" | "VERIFY" => theme.accent,
        _ => theme.muted,
    };
    Style::default().fg(color)
}

fn dag_styled_line(_line_idx: usize, line: &str, width: usize, theme: &Theme) -> Line<'static> {
    let muted = theme.status_idle_style();
    let ink = Style::default().fg(theme.foreground);
    let bright = Style::default()
        .fg(theme.accent)
        .add_modifier(Modifier::BOLD);
    if line.starts_with("↳ ") || line.starts_with("- ") {
        let (label, status) = split_at_cells(line, width.saturating_sub(7));
        let split = label
            .find(" · ")
            .or_else(|| label.find(" / "))
            .unwrap_or(label.len());
        let (id, title) = label.split_at(split);
        return Line::from(vec![
            Span::styled(id.to_owned(), bright),
            Span::styled(title.to_owned(), ink),
            Span::styled(status.to_owned(), dag_state_style(status, theme)),
        ]);
    }
    if line.starts_with(['─', '-']) {
        return Line::from(Span::styled(
            line.to_owned(),
            Style::default().fg(theme.border),
        ));
    }
    if line == " Checks" {
        return Line::from(Span::styled(
            line.to_owned(),
            muted.add_modifier(Modifier::BOLD),
        ));
    }
    if line.starts_with("    ") {
        let style = if line.trim_start().starts_with("blocked by:") {
            Style::default().fg(theme.warning)
        } else {
            muted
        };
        return Line::from(Span::styled(line.to_owned(), style));
    }
    if line.starts_with("  ") {
        return Line::from(Span::styled(line.to_owned(), ink));
    }

    let mut spans = Vec::new();
    for (idx, field) in line.split(" | ").enumerate() {
        if idx > 0 {
            spans.push(Span::styled(" | ", Style::default().fg(theme.border)));
        }
        let Some((key, value)) = field.split_once(": ") else {
            spans.push(Span::styled(field.to_owned(), muted));
            continue;
        };
        let style = match key.trim() {
            "Status" => dag_state_style(value, theme),
            "Done" => ink.add_modifier(Modifier::BOLD),
            "Failed" => ink.fg(theme.error),
            "Running" | "Phase" => ink.fg(theme.accent),
            _ => ink,
        };
        spans.push(Span::styled(format!("{key}: "), muted));
        spans.push(Span::styled(value.to_owned(), style));
    }
    Line::from(spans)
}

fn selected_row_style(style: Style, selected: bool, theme: &Theme) -> Style {
    if selected {
        style.bg(theme.selection_bg)
    } else {
        style
    }
}

fn striped_row_style(style: Style, selected: bool, striped: bool, theme: &Theme) -> Style {
    if selected {
        style.bg(theme.selection_bg)
    } else if striped {
        // Mission zebra stripes should read as "dim background", clearly distinct from the selected
        // row highlight. Derive the stripe bg from the theme instead of hardcoding colors.
        style.bg(dim_bg_towards(theme.cursor_line_bg, theme.background, 60))
    } else {
        style
    }
}

/// Render a Phase 9 selector row (Mood / Mode): a dim label followed by one
/// pill per option, the active one inverted. The concatenated span content
/// equals the matching `ROSTER_MULTIWAY_*_LINE` constant the hit-tests scan, so
/// a click lands on the option drawn under the cursor.
fn roster_multiway_selector_line(
    label: &str,
    options: &[(&str, bool)],
    theme: &Theme,
) -> Line<'static> {
    let label_style = theme.status_idle_style();
    let selected_style = Style::default()
        .fg(theme.background)
        .bg(theme.accent)
        .add_modifier(Modifier::BOLD);
    let unselected_style = Style::default().fg(theme.foreground).bg(dim_bg_towards(
        theme.cursor_line_bg,
        theme.background,
        45,
    ));

    let mut spans: Vec<Span<'static>> = Vec::with_capacity(options.len() * 2 + 1);
    spans.push(Span::styled(label.to_string(), label_style));
    for (idx, (display, selected)) in options.iter().enumerate() {
        let style = if *selected {
            selected_style
        } else {
            unselected_style
        };
        spans.push(Span::styled(format!(" {display} "), style));
        if idx + 1 < options.len() {
            spans.push(Span::styled(" ", label_style));
        }
    }
    Line::from(spans)
}

/// Render the Phase 9 action-button row. `[ Live view ]` toggles the live popup;
/// `[ Graph ]` is greyed while there is no DAG to render — `multiway_view` only
/// becomes `Some` once a search has streamed a snapshot.
fn roster_multiway_buttons_line(state: &AppState, theme: &Theme) -> Line<'static> {
    let gap_style = theme.status_idle_style();
    let button_style = Style::default()
        .fg(theme.background)
        .bg(theme.accent)
        .add_modifier(Modifier::BOLD);
    let graph_style = if state.agents.multiway_view.is_some() {
        button_style
    } else {
        gap_style
    };
    Line::from(vec![
        Span::styled(" ", gap_style),
        Span::styled("[ Live view ]", button_style),
        Span::styled("   ", gap_style),
        Span::styled("[ Graph ]", graph_style),
        Span::styled(" ", gap_style),
    ])
}

fn agent_status_style(status: AgentStatus, theme: &Theme) -> Style {
    match status {
        AgentStatus::Running => Style::default().fg(theme.title_focused),
        AgentStatus::Waiting => theme.status_idle_style(),
        AgentStatus::Idle => theme.status_idle_style(),
        AgentStatus::Error => Style::default().fg(theme.error),
    }
}

fn heartbeat_age_style(age_secs: u64, theme: &Theme) -> Style {
    if age_secs <= 2 {
        Style::default().fg(theme.title_focused)
    } else if age_secs <= 5 {
        Style::default().fg(theme.warning)
    } else {
        Style::default().fg(theme.error)
    }
}

fn queue_len_style(queue_len: usize, theme: &Theme) -> Style {
    if queue_len > 0 {
        Style::default().fg(theme.accent)
    } else {
        theme.status_idle_style()
    }
}

fn mcp_state_style(state: McpConnectionState, theme: &Theme) -> Style {
    match state {
        McpConnectionState::Connected => theme.status_ok_style(),
        McpConnectionState::Connecting => theme.status_warn_style(),
        McpConnectionState::Disconnected => theme.status_idle_style(),
        McpConnectionState::Error => Style::default().fg(theme.error),
    }
}

/// A table column counts terminal cells. Avoid walking the rest of a long
/// message on every wrap, including when most of its text is ASCII.
fn split_at_cells(text: &str, cells: usize) -> (&str, &str) {
    let end = cells.min(text.len());
    // Include the next byte to catch combining marks following an ASCII base.
    if text.as_bytes()[..(end + 1).min(text.len())].is_ascii() {
        return text.split_at(end);
    }
    let mut left = cells;
    for (idx, glyph) in text.grapheme_indices(true) {
        let Some(rest) = left.checked_sub(glyph.width()) else {
            return text.split_at(idx);
        };
        left = rest;
    }
    (text, "")
}

fn take_cells(text: &str, start: usize, len: usize) -> String {
    split_at_cells(split_at_cells(text, start).1, len)
        .0
        .to_string()
}

fn split_marker_and_columns(line: &str, widths: &[usize]) -> Option<(String, Vec<String>)> {
    if widths.is_empty() {
        return None;
    }
    let (marker, mut rest) = split_at_cells(line, 1);
    let mut cols = Vec::with_capacity(widths.len());
    for &width in widths {
        let (column, tail) = split_at_cells(rest, width);
        cols.push(column.to_owned());
        rest = tail.strip_prefix(' ').unwrap_or(tail);
    }
    Some((marker.to_string(), cols))
}

fn roster_styled_line(
    state: &AppState,
    line_idx: usize,
    line: &str,
    usable: usize,
    theme: &Theme,
) -> Line<'static> {
    let table_bg = ops_table_bg(theme);
    let offsets = roster_header_offsets(state);
    if offsets.mood_line == Some(line_idx) {
        let mood = state.agents.multiway_default_mood;
        return roster_multiway_selector_line(
            " Mood:     ",
            &[
                ("explore", mood == nit_core::MultiwaySearchMood::Explore),
                ("balanced", mood == nit_core::MultiwaySearchMood::Balanced),
                ("exploit", mood == nit_core::MultiwaySearchMood::Exploit),
            ],
            theme,
        );
    }
    if offsets.mode_line == Some(line_idx) {
        let on = state.agents.multiway_default_mode_on;
        return roster_multiway_selector_line(
            " Mode:     ",
            &[("linear", !on), ("multiway", on)],
            theme,
        );
    }
    if offsets.buttons_line == Some(line_idx) {
        return roster_multiway_buttons_line(state, theme);
    }
    if line_idx == offsets.blank_after_mission {
        return Line::from(Span::styled(
            line.to_string(),
            Style::default().fg(theme.foreground),
        ));
    }
    if line_idx == offsets.table_header {
        return Line::from(Span::styled(
            line.to_string(),
            theme
                .status_idle_style()
                .bg(table_bg)
                .add_modifier(Modifier::BOLD),
        ));
    }
    if line_idx == offsets.table_separator
        || (!line.is_empty() && line.chars().all(|c| matches!(c, '─' | '-')))
    {
        return Line::from(Span::styled(
            line.to_string(),
            Style::default().fg(theme.border).bg(table_bg),
        ));
    }
    let body_line = line_idx.saturating_sub(roster_body_offset(state));
    let Some(meta) = roster_body_meta(state, body_line) else {
        if state.agents.agents.is_empty() {
            return Line::from(Span::styled(line.to_string(), theme.status_idle_style()));
        }
        return Line::from(Span::styled(
            line.to_string(),
            Style::default().fg(theme.foreground),
        ));
    };

    let widths = roster_column_widths(usable);
    let Some((marker, cols)) = split_marker_and_columns(line, &widths) else {
        return Line::from(Span::styled(
            line.to_string(),
            Style::default().fg(theme.foreground),
        ));
    };
    let selected_row = roster_selected_row(state);
    match meta.node {
        RosterBodyNode::BackendNotice => Line::from(Span::styled(
            line.to_string(),
            Style::default()
                .fg(theme.warning)
                .add_modifier(Modifier::ITALIC)
                .bg(table_bg),
        )),
        RosterBodyNode::Backend { backend } => {
            let selected = selected_row == Some(RosterSelectableRow::Backend { backend });
            let marker_style = selected_row_style(
                if selected {
                    Style::default().fg(theme.accent).bg(table_bg)
                } else {
                    theme.status_idle_style().bg(table_bg)
                },
                selected,
                theme,
            );
            let backend_style = selected_row_style(
                Style::default()
                    .fg(roster_lane_backend_accent(backend, theme))
                    .add_modifier(Modifier::BOLD)
                    .bg(table_bg),
                selected,
                theme,
            );
            Line::from(vec![
                Span::styled(marker, marker_style),
                Span::styled(take_cells(line, 1, usable.saturating_sub(1)), backend_style),
            ])
        }
        RosterBodyNode::Agent => {
            let Some(agent_idx) = meta.agent_idx else {
                return Line::from(Span::styled(
                    line.to_string(),
                    Style::default().fg(theme.foreground).bg(table_bg),
                ));
            };
            let Some(agent) = state.agents.agents.get(agent_idx) else {
                return Line::from(Span::styled(
                    line.to_string(),
                    Style::default().fg(theme.foreground).bg(table_bg),
                ));
            };

            let selected = selected_row == Some(RosterSelectableRow::Agent { agent_idx })
                && state.agents.roster_tree_selected.is_none();
            let is_clone = is_any_clone_agent_id(&agent.id);

            let marker_style = if selected {
                selected_row_style(Style::default().fg(theme.accent).bg(table_bg), true, theme)
            } else {
                theme.status_idle_style().bg(table_bg)
            };

            let role_style = selected_row_style(
                if is_clone {
                    theme.status_idle_style().bg(table_bg)
                } else {
                    Style::default().fg(theme.foreground).bg(table_bg)
                },
                selected,
                theme,
            );
            let clone_dim = theme.status_idle_style().bg(table_bg);
            let clone_is_active =
                is_clone && matches!(agent.status, nit_core::AgentStatus::Running);
            let status_style = selected_row_style(
                if is_clone && !clone_is_active {
                    clone_dim
                } else {
                    agent_status_style(agent.status, theme).bg(table_bg)
                },
                selected,
                theme,
            );
            let hb_style = selected_row_style(
                if is_clone {
                    clone_dim
                } else {
                    heartbeat_age_style(agent.heartbeat_age_secs, theme).bg(table_bg)
                },
                selected,
                theme,
            );
            let q_style = selected_row_style(
                if is_clone {
                    clone_dim
                } else {
                    queue_len_style(agent.queue_len, theme).bg(table_bg)
                },
                selected,
                theme,
            );
            let mission_style = selected_row_style(
                if is_clone {
                    clone_dim
                } else if agent.current_mission.is_some() {
                    Style::default().fg(theme.title).bg(table_bg)
                } else {
                    theme.status_idle_style().bg(table_bg)
                },
                selected,
                theme,
            );
            let space_style = selected_row_style(Style::default().bg(table_bg), selected, theme);

            let mut spans = Vec::with_capacity(14);
            spans.push(Span::styled(marker, marker_style));
            let col0 = cols.first().cloned().unwrap_or_default();
            if agent.supports_swarm_priority()
                && (col0.starts_with("[x] ") || col0.starts_with("[ ] "))
            {
                let checked = state.agents.swarm_priority_agent_ids.contains(&agent.id);
                let prefix = take_cells(&col0, 0, 4);
                let rest = take_cells(&col0, 4, col0.width().saturating_sub(4));
                let base_prefix_style = if checked {
                    Style::default().fg(theme.warning).bg(table_bg)
                } else {
                    theme.status_idle_style().bg(table_bg)
                };
                let prefix_style = selected_row_style(base_prefix_style, selected, theme);
                spans.push(Span::styled(prefix, prefix_style));
                spans.push(Span::styled(rest, role_style));
            } else {
                spans.push(Span::styled(col0, role_style));
            }
            spans.push(Span::styled(" ", space_style));
            spans.push(Span::styled(
                cols.get(1).cloned().unwrap_or_default(),
                status_style,
            ));
            spans.push(Span::styled(" ", space_style));
            spans.push(Span::styled(
                cols.get(2).cloned().unwrap_or_default(),
                hb_style,
            ));
            spans.push(Span::styled(" ", space_style));
            spans.push(Span::styled(
                cols.get(3).cloned().unwrap_or_default(),
                q_style,
            ));
            spans.push(Span::styled(" ", space_style));
            spans.push(Span::styled(
                cols.get(4).cloned().unwrap_or_default(),
                mission_style,
            ));
            Line::from(spans)
        }
        RosterBodyNode::Branch { branch } => {
            let Some(agent_idx) = meta.agent_idx else {
                return Line::from(Span::styled(
                    line.to_string(),
                    Style::default().fg(theme.foreground).bg(table_bg),
                ));
            };
            let active = agent_idx == state.agents.roster_selected
                && state
                    .agents
                    .roster_tree_selected
                    .is_some_and(|sel| sel.branch == branch);

            let marker_style = theme.status_idle_style().bg(table_bg);
            let base_role_style = if active {
                Style::default().fg(theme.foreground).bg(table_bg)
            } else {
                theme.status_idle_style().bg(table_bg)
            };
            let role_style = selected_row_style(base_role_style, false, theme);
            let cell_style =
                selected_row_style(theme.status_idle_style().bg(table_bg), false, theme);

            let mut spans = Vec::with_capacity(14);
            spans.push(Span::styled(marker, marker_style));
            spans.push(Span::styled(
                cols.first().cloned().unwrap_or_default(),
                role_style,
            ));
            spans.push(Span::styled(" ", cell_style));
            spans.push(Span::styled(
                cols.get(1).cloned().unwrap_or_default(),
                cell_style,
            ));
            spans.push(Span::styled(" ", cell_style));
            spans.push(Span::styled(
                cols.get(2).cloned().unwrap_or_default(),
                cell_style,
            ));
            spans.push(Span::styled(" ", cell_style));
            spans.push(Span::styled(
                cols.get(3).cloned().unwrap_or_default(),
                cell_style,
            ));
            spans.push(Span::styled(" ", cell_style));
            spans.push(Span::styled(
                cols.get(4).cloned().unwrap_or_default(),
                cell_style,
            ));
            Line::from(spans)
        }
        RosterBodyNode::Leaf { branch, leaf_idx } => {
            let Some(agent_idx) = meta.agent_idx else {
                return Line::from(Span::styled(
                    line.to_string(),
                    Style::default().fg(theme.foreground).bg(table_bg),
                ));
            };
            let Some(agent) = state.agents.agents.get(agent_idx) else {
                return Line::from(Span::styled(
                    line.to_string(),
                    Style::default().fg(theme.foreground).bg(table_bg),
                ));
            };

            let selected = agent_idx == state.agents.roster_selected
                && state.agents.roster_tree_selected
                    == Some(RosterTreeSelection { branch, leaf_idx });

            let marker_style = if selected {
                selected_row_style(Style::default().fg(theme.accent).bg(table_bg), true, theme)
            } else {
                theme.status_idle_style().bg(table_bg)
            };

            let is_chosen = match branch {
                RosterTreeBranch::Size => {
                    let chosen = state
                        .agents
                        .codex_selected_reasoning_effort
                        .get(&agent.id)
                        .or_else(|| state.agents.codex_default_reasoning_effort.get(&agent.id))
                        .or_else(|| state.agents.claude_selected_effort.get(&agent.id))
                        .or_else(|| state.agents.claude_default_effort.get(&agent.id))
                        .map(|s| s.as_str());
                    let effort = state
                        .agents
                        .codex_supported_reasoning_efforts
                        .get(&agent.id)
                        .or_else(|| state.agents.claude_supported_efforts.get(&agent.id))
                        .and_then(|v| v.get(leaf_idx))
                        .map(|s| s.as_str());
                    effort.is_some_and(|effort| chosen == Some(effort))
                }
                RosterTreeBranch::Role => {
                    let chosen = state
                        .agents
                        .swarm_role_by_agent_id
                        .get(&agent.id)
                        .map(|s| s.trim())
                        .filter(|s| !s.is_empty())
                        .unwrap_or("all");
                    let chosen = normalize_roster_role_hint(chosen);
                    ROSTER_ROLE_OPTIONS
                        .get(leaf_idx)
                        .is_some_and(|role| chosen == normalize_roster_role_hint(role))
                }
            };

            let base_role_style = if is_chosen {
                Style::default().fg(theme.title_focused).bg(table_bg)
            } else {
                theme.status_idle_style().bg(table_bg)
            };
            let role_style = selected_row_style(base_role_style, selected, theme);
            let cell_style = selected_row_style(Style::default().bg(table_bg), selected, theme);

            let mut spans = Vec::with_capacity(14);
            spans.push(Span::styled(marker, marker_style));
            spans.push(Span::styled(
                cols.first().cloned().unwrap_or_default(),
                role_style,
            ));
            spans.push(Span::styled(" ", cell_style));
            spans.push(Span::styled(
                cols.get(1).cloned().unwrap_or_default(),
                cell_style,
            ));
            spans.push(Span::styled(" ", cell_style));
            spans.push(Span::styled(
                cols.get(2).cloned().unwrap_or_default(),
                cell_style,
            ));
            spans.push(Span::styled(" ", cell_style));
            spans.push(Span::styled(
                cols.get(3).cloned().unwrap_or_default(),
                cell_style,
            ));
            spans.push(Span::styled(" ", cell_style));
            spans.push(Span::styled(
                cols.get(4).cloned().unwrap_or_default(),
                cell_style,
            ));
            Line::from(spans)
        }
    }
}

fn mission_phase_style(phase: nit_core::MissionPhase, theme: &Theme) -> Style {
    match phase {
        nit_core::MissionPhase::Plan => Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD),
        nit_core::MissionPhase::Execute => Style::default()
            .fg(theme.title_focused)
            .add_modifier(Modifier::BOLD),
        nit_core::MissionPhase::Verify => Style::default().fg(theme.title),
        nit_core::MissionPhase::Report => theme.status_idle_style(),
    }
}

fn mission_status_style(status: &str, theme: &Theme) -> Style {
    let upper = status.to_ascii_uppercase();
    if upper.contains("ERROR") || upper.contains("FAILED") || upper.contains("ABORTED") {
        Style::default().fg(theme.error)
    } else if upper.contains("WARN") {
        Style::default().fg(theme.warning)
    } else if matches!(
        upper.as_str(),
        "APPLIED" | "DONE" | "COMPLETE" | "COMPLETED"
    ) {
        Style::default().fg(theme.success)
    } else if matches!(upper.as_str(), "RUNNING" | "ACTIVE") || upper.starts_with("EXEC ") {
        Style::default().fg(theme.title_focused)
    } else {
        Style::default().fg(theme.foreground)
    }
}

fn mission_styled_line(
    state: &AppState,
    line_idx: usize,
    line: &str,
    width: usize,
    theme: &Theme,
) -> Line<'static> {
    let Some(meta) = mission_body_meta(state, line_idx.saturating_sub(2)) else {
        return Line::from(Span::styled(line.to_owned(), theme.status_idle_style()));
    };
    let mission = &state.agents.missions[meta.mission_idx];
    let selected = meta.mission_idx == state.agents.mission_selected;
    let muted = theme.status_idle_style();
    match meta.row {
        0 => {
            let (summary, status) =
                split_at_cells(line, width - mission_status_width(mission, width));
            let (id, title) = split_at_cells(summary, 2 + mission.id.width());
            let style = |s| striped_row_style(s, selected, meta.mission_idx % 2 == 1, theme);
            Line::from(vec![
                Span::styled(
                    id.to_owned(),
                    style(
                        Style::default()
                            .fg(theme.accent)
                            .add_modifier(Modifier::BOLD),
                    ),
                ),
                Span::styled(
                    title.to_owned(),
                    style(Style::default().fg(theme.foreground)),
                ),
                Span::styled(
                    status.to_owned(),
                    style(mission_status_style(&mission.status, theme)),
                ),
            ])
        }
        1 => {
            let (phase, detail) = split_at_cells(line, 2 + mission.phase.label().len());
            Line::from(vec![
                Span::styled(phase.to_owned(), mission_phase_style(mission.phase, theme)),
                Span::styled(detail.to_owned(), muted),
            ])
        }
        _ => {
            let (branch, name) = split_at_cells(line, 4);
            let color = if mission.assigned_agents.is_empty() || name.starts_with('+') {
                theme.muted
            } else {
                theme.foreground
            };
            Line::from(vec![
                Span::styled(branch.to_owned(), Style::default().fg(theme.border)),
                Span::styled(name.to_owned(), Style::default().fg(color)),
            ])
        }
    }
}

fn mcp_styled_line(
    state: &AppState,
    line_idx: usize,
    line: &str,
    _usable: usize,
    theme: &Theme,
) -> Line<'static> {
    if line_idx == 2 {
        return Line::styled(
            line.to_owned(),
            mcp_state_style(state.agents.mcp.state, theme).add_modifier(Modifier::BOLD),
        );
    }
    if line == " Last error" {
        return Line::styled(
            line.to_owned(),
            Style::default()
                .fg(theme.error)
                .add_modifier(Modifier::BOLD),
        );
    }
    for (label, color) in [
        (" Endpoint", theme.hl.link),
        (" Latency", theme.foreground),
        (" │ ", theme.error),
        (" | ", theme.error),
    ] {
        if let Some(value) = line.strip_prefix(label) {
            let style = if label.ends_with(' ') {
                Style::default().fg(theme.error)
            } else {
                theme.status_idle_style()
            };
            return Line::from(vec![
                Span::styled(label, style),
                Span::styled(value.to_owned(), Style::default().fg(color)),
            ]);
        }
    }
    Line::styled(line.to_owned(), Style::default().fg(theme.foreground))
}

fn alert_styled_line(
    state: &AppState,
    _line_idx: usize,
    line: &str,
    _usable: usize,
    theme: &Theme,
) -> Line<'static> {
    if state.agents.alerts.is_empty() {
        return Line::styled(line.to_owned(), theme.status_idle_style());
    }
    let end = line.chars().next().map_or(0, char::len_utf8);
    let (marker, rest) = line.split_at(end);
    event_line(marker, rest, false, theme)
}

fn ops_line_style(line_idx: usize, line: &str, theme: &Theme) -> Style {
    if line_idx == 0 {
        return Style::default().fg(theme.title);
    }
    if line_idx == 1 {
        return theme.status_idle_style();
    }
    if line.chars().all(|ch| ch == '─') {
        return theme.status_idle_style();
    }
    let selected = line.starts_with('>');
    let mut style = Style::default().fg(theme.foreground);
    if line.contains("ERROR") || line.contains("REJECTED") {
        style = style.fg(theme.error);
    } else if line.contains("WARN") {
        style = style.fg(theme.warning);
    } else if line.contains("RUNNING")
        || line.contains("CONNECTED")
        || line.contains("APPLIED")
        || line.contains("REVIEWED")
        || (line.starts_with('+') && !line.starts_with("+++"))
    {
        style = style.fg(theme.title_focused);
    } else if line.starts_with('-') && !line.starts_with("---") {
        style = style.fg(theme.error);
    } else if line.contains("NEW") || line.contains("PLAN") {
        style = style.fg(theme.accent);
    } else if line.contains("IDLE") || line.contains("DISCONNECTED") {
        style = style.fg(theme.muted);
    }
    if selected {
        style = style.bg(theme.selection_bg);
    }
    style
}

fn allocate_columns(
    total: usize,
    mins: &[usize],
    prefs: &[usize],
    separators: usize,
) -> Vec<usize> {
    let mut widths = prefs.to_vec();
    let min_sum = mins.iter().sum::<usize>() + separators;
    if total <= min_sum {
        let mut compact = mins.to_vec();
        if total > separators {
            let mut overflow = min_sum.saturating_sub(total);
            for idx in (0..compact.len()).rev() {
                if overflow == 0 {
                    break;
                }
                let reducible = compact[idx].saturating_sub(1);
                let take = reducible.min(overflow);
                compact[idx] = compact[idx].saturating_sub(take);
                overflow -= take;
            }
        }
        return compact;
    }
    let mut used = widths.iter().sum::<usize>() + separators;
    if used > total {
        let mut overflow = used - total;
        for idx in (0..widths.len()).rev() {
            if overflow == 0 {
                break;
            }
            let reducible = widths[idx].saturating_sub(mins[idx]);
            let take = reducible.min(overflow);
            widths[idx] -= take;
            overflow -= take;
        }
        used = widths.iter().sum::<usize>() + separators;
    }
    if used < total {
        let extra = total - used;
        if let Some(last) = widths.last_mut() {
            *last += extra;
        }
    }
    widths
}

fn fit_left(text: &str, width: usize) -> String {
    fit(text, width, false)
}

fn fit_right(text: &str, width: usize) -> String {
    fit(text, width, true)
}

fn fit(text: &str, width: usize, right_align: bool) -> String {
    if width == 0 {
        return String::new();
    }
    let (prefix, tail) = split_at_cells(text, width);
    let (body, suffix) = if tail.is_empty() {
        (prefix, "")
    } else {
        (split_at_cells(prefix, width - 1).0, "…")
    };
    let pad = width - body.width() - suffix.width();
    let mut out = String::with_capacity(body.len() + suffix.len() + pad);
    if right_align {
        out.extend(std::iter::repeat_n(' ', pad));
    }
    out.push_str(body);
    out.push_str(suffix);
    if !right_align {
        out.extend(std::iter::repeat_n(' ', pad));
    }
    out
}

fn roster_column_widths(width: usize) -> Vec<usize> {
    // Preserve model names at compact widths. Heartbeat, queue and mission
    // columns reappear when the pane has room to distinguish the models.
    if width < 36 {
        let status = if width >= 20 { 4 } else { 0 };
        let name = width.saturating_sub(1 + usize::from(status > 0) + status);
        return vec![name, status, 0, 0, 0];
    }
    // For the roster, the ROLE column is the primary piece of information (especially when
    // listing model slugs). Keep MISSION readable, but bias extra width to ROLE instead of letting
    // it all pool in the last column.
    let cols_total = width.saturating_sub(1);
    // +2 ROLE / -2 MISSION vs prior sizing so `computational-research` fits more comfortably.
    let mut widths = allocate_columns(cols_total, &[4, 6, 2, 1, 7], &[28, 10, 4, 2, 10], 4);

    // `allocate_columns` gives any extra space to the last column (MISSION). Shift surplus back to
    // ROLE so long model slugs don't get truncated while the right side sits empty.
    let mission_cap = 10usize;
    if widths.len() == 5 && widths[4] > mission_cap {
        let extra = widths[4].saturating_sub(mission_cap);
        widths[4] = widths[4].saturating_sub(extra);
        widths[0] = widths[0].saturating_add(extra);
    }

    widths
}

fn wrap_cell_text(text: &str, width: usize) -> Vec<String> {
    if width == 0 {
        return vec![String::new()];
    }
    let mut out = Vec::new();
    for segment in text.trim_end_matches(['\n', '\r']).split('\n') {
        let mut remaining = segment.trim_end_matches('\r');
        if remaining.is_empty() {
            out.push(String::new());
        }
        while !remaining.is_empty() {
            let (prefix, tail) = split_at_cells(remaining, width);
            if tail.is_empty() {
                out.push(prefix.to_owned());
                break;
            }
            if prefix.is_empty() {
                // A wide glyph in a one-cell column cannot be split.
                let glyph = remaining.graphemes(true).next().unwrap();
                out.push("…".to_owned());
                remaining = &remaining[glyph.len()..];
                continue;
            }
            let split = if tail.starts_with(char::is_whitespace) {
                prefix.len()
            } else {
                prefix
                    .rfind(char::is_whitespace)
                    .filter(|i| *i > 0)
                    .unwrap_or(prefix.len())
            };
            let (row, rest) = remaining.split_at(split);
            out.push(row.trim_end().to_owned());
            remaining = rest.trim_start();
        }
    }
    out
}

#[cfg(test)]
#[path = "tests/agent_ops_view.rs"]
mod tests;
