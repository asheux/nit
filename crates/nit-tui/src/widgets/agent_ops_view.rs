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
    normalize_role_label, SwarmDashboardView, SwarmPersistenceView, SwarmRuntime,
    SwarmTaskArtifacts, SWARM_CLONE_INFIX,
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

mod roster_layout;
#[cfg(test)]
mod roster_layout_tests;
#[cfg(test)]
use roster_layout::{roster_backend_total_counts, roster_running_priority};
use roster_layout::{roster_grouped_agent_indices, RosterLayout};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct RosterBodyMeta {
    pub agent_idx: Option<usize>,
    pub node: RosterBodyNode,
}

pub fn roster_meta_for_body_line(state: &AppState, body_line: usize) -> Option<RosterBodyMeta> {
    RosterLayout::new(state).body.get(body_line).copied()
}

pub fn roster_body_offset(state: &AppState) -> usize {
    roster_header_offsets(state).body_offset
}

pub fn roster_selection_rows(state: &AppState) -> Vec<RosterSelectableRow> {
    let groups = roster_grouped_agent_indices(state);
    let mut out = Vec::with_capacity(groups.iter().map(|(_, rows)| rows.len() + 1).sum());
    for (backend, agent_indices) in groups {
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
    roster_layout::selected_row(state, &roster_grouped_agent_indices(state))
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

pub fn roster_role_cell_hit(
    line: &str,
    col: usize,
    width: usize,
    agent: &nit_core::AgentLane,
) -> bool {
    // Mouse selections store character offsets. Split at the terminal cell
    // boundary first, so a wide model name cannot claim part of Mission.
    let cells = 1 + roster_table::agent_columns(width.min(240), agent)[0];
    let (model, _) = split_at_cells(line, cells);
    (1..model.chars().count()).contains(&col)
}

pub(crate) fn roster_reset_available(state: &AppState, agent_idx: usize) -> bool {
    state.agents.agents.get(agent_idx).is_some_and(|agent| {
        !is_any_clone_agent_id(&agent.id)
            && agent.current_mission.as_deref() == state.agents.selected_context_mission()
    })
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
        AgentLaneKind::Codex => theme.hl.link,
        AgentLaneKind::Claude => theme.accent,
        AgentLaneKind::Gemini => theme.accent,
        AgentLaneKind::Mock => theme.muted,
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

/// Keyboard navigation visits every row of an oversized warning before
/// moving to the next one. A wheel scroll can still inspect any row.
pub(crate) fn move_alert(state: &mut AppState, delta: i32) -> bool {
    let agents = &mut state.agents;
    let width = agents.ops_viewport_width.max(18);
    let height = agents.ops_viewport_height.max(1);
    let idx = agents.alert_selected;
    let Some(selected) = agents.alerts.get(idx) else {
        return false;
    };
    let top = 2 + agents
        .alerts
        .iter()
        .take(idx)
        .map(|a| alert_rows(a, width).len())
        .sum::<usize>();
    let bottom = top + alert_rows(selected, width).len();
    let scroll = &mut agents.ops_scroll;
    if delta > 0 {
        if *scroll + height < bottom {
            *scroll = (*scroll + 1).max(top.min(bottom - height));
        } else if let Some(next) = agents.alerts.get(idx + 1) {
            agents.alert_selected += 1;
            let show = height.min(alert_rows(next, width).len());
            *scroll = (*scroll).clamp((bottom + show).saturating_sub(height), bottom);
        } else {
            return false;
        }
    } else if delta < 0 {
        if *scroll > top {
            *scroll = (*scroll - 1).min(bottom.saturating_sub(height).max(top));
        } else if idx > 0 {
            agents.alert_selected -= 1;
            let show = height.min(alert_rows(&agents.alerts[idx - 1], width).len());
            *scroll = (*scroll).clamp(top.saturating_sub(height), top - show);
        } else if *scroll > 0 {
            *scroll -= 1;
        } else {
            return false;
        }
    } else {
        return false;
    }
    true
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

mod empty;
pub(crate) use empty::Action as EmptyAction;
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
    if !panels.footer.is_empty() && state.agents.dock_tab == AgentOpsTab::Scratchpad {
        let footer = footer_line(state, panels.footer.width.into(), theme, false, None);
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
    let width = body.width as usize;
    let Document {
        rows,
        mut styled,
        button,
        roster,
    } = document(state, Some(swarm), width, theme);
    let footer = areas(area).footer;
    if !footer.is_empty() {
        frame.render_widget(
            Paragraph::new(footer_line(
                state,
                width,
                theme,
                button.is_some(),
                roster.as_ref().and_then(|r| r.selected),
            )),
            footer,
        );
    }
    let height = body.height as usize;
    position_compact_roster(state, &rows, height);
    position_mission(state, height);
    let max_scroll = rows.len().saturating_sub(height);
    let scroll = state.agents.ops_scroll.min(max_scroll);
    state.agents.ops_scroll_limit = Some((state.agents.dock_tab, max_scroll));
    state.agents.ops_scroll = scroll;
    let mut visible = rows
        .iter()
        .enumerate()
        .skip(scroll)
        .take(height)
        .map(|(idx, line)| match styled.get_mut(idx) {
            Some(header) => std::mem::take(header),
            None => ops_styled_line(state, idx, line, width, theme, roster.as_deref()),
        })
        .collect::<Vec<_>>();
    // Close a fully visible roster with the same rule as its heading.
    // Keep the decoration out of scrolling, click targets and copied text.
    if roster.is_some() && rows.len() < height {
        let separator = roster_header_offsets(state).table_separator;
        visible.push(visible[separator].clone());
    }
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
        Paragraph::new(visible).style(Style::default().bg(match state.agents.dock_tab {
            AgentOpsTab::Roster | AgentOpsTab::Mcp => ops_table_bg(theme),
            _ => theme.background,
        })),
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
    document(state, swarm, width, &Theme::default()).rows
}

/// A single layout for painting, copy selection and mouse targets. Only the
/// roster controls and empty panels need to pre-style their first few rows.
#[derive(Default)]
pub(crate) struct Document {
    pub rows: Vec<String>,
    styled: Vec<Line<'static>>,
    button: Option<empty::Button>,
    roster: Option<Box<RosterLayout>>,
}

impl Document {
    pub fn action_at(&self, row: usize, col: usize) -> Option<EmptyAction> {
        let b = self.button.as_ref()?;
        (row == b.row && b.cols.contains(&col)).then_some(b.action)
    }
}

pub(crate) fn document(
    state: &AppState,
    swarm: Option<&SwarmRuntime>,
    width: usize,
    theme: &Theme,
) -> Document {
    let usable = width.max(18);
    let mut styled = Vec::new();
    let mut roster = None;
    let rows = match state.agents.dock_tab {
        AgentOpsTab::Roster => {
            styled = roster_header::setup(state, width, theme);
            let layout = roster.insert(Box::new(RosterLayout::new(state)));
            roster_lines(state, swarm, width, &styled, layout)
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
    };
    if rows.is_empty() {
        return empty::document(state, width, theme);
    }
    Document {
        rows,
        styled,
        button: None,
        roster,
    }
}

pub fn roster_agent_display_order(state: &AppState) -> Vec<usize> {
    let groups = roster_grouped_agent_indices(state);
    let mut out = Vec::with_capacity(groups.iter().map(|(_, rows)| rows.len()).sum());
    for (backend, agent_indices) in groups {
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

mod roster_table;
#[cfg(test)]
use roster_table::roster_column_widths;
use roster_table::roster_lines;

#[cfg(test)]
#[path = "agent_ops_view/work_tests.rs"]
mod work_tests;

fn mission_status_width(mission: &nit_core::MissionRecord, width: usize) -> usize {
    mission.status.width().max(6).min(width.saturating_sub(10))
}

fn mission_lines(state: &AppState, width: usize) -> Vec<String> {
    if state.agents.missions.is_empty() {
        return Vec::new();
    }
    let ascii = arrow_glyph() != ARROW_PRIMARY;
    let sep = if ascii { " / " } else { " · " };
    let count = state.agents.missions.len();
    let failed = state
        .agents
        .missions
        .iter()
        .filter(|m| mission_failed(&m.status.to_ascii_uppercase()))
        .count();
    let mut heading = format!("  {count} mission{}", if count == 1 { "" } else { "s" });
    if failed > 0 {
        let warning = format!("{sep}{failed} failed");
        if heading.width() + warning.width() <= width {
            heading.push_str(&warning);
        }
    }
    let mut out = vec![heading, String::new()];
    for (idx, mission) in state.agents.missions.iter().enumerate() {
        let marker = match (idx == state.agents.mission_selected, ascii) {
            (true, true) => '|',
            (true, false) => '▌',
            _ => ' ',
        };
        // Reserve status before fitting the title, so a long prompt cannot hide a failure.
        let status_w = mission_status_width(mission, width);
        let left_w = width.saturating_sub(status_w + 3);
        let id_w = mission.id.width().min(left_w);
        let title_w = left_w - id_w;
        // Swarm titles start with generated template metadata. Give the
        // prompt the whole first row and keep the template with the phase.
        let first = mission.title.lines().next().unwrap_or_default();
        let (kind, subject) = if mission.swarm {
            first
                .strip_prefix("Swarm[")
                .and_then(|s| s.split_once(": "))
                .and_then(|(prefix, subject)| {
                    let (template, kind) = prefix.split_once(']')?;
                    let detail = format!("Swarm{sep}{template}{kind}");
                    (detail.width() + mission.phase.label().len() + 2 + sep.width() <= width)
                        .then_some((detail, subject))
                })
                .unwrap_or_else(|| ("Swarm".to_owned(), first))
        } else {
            ("Single".to_owned(), first)
        };
        let title = if title_w >= 6 {
            fit_left(&format!("  {}", subject.replace('\t', " ")), title_w)
        } else {
            " ".repeat(title_w)
        };
        out.push(format!(
            "{marker} {}{title} {}",
            fit_left(&mission.id, id_w),
            fit_right(&mission.status, status_w)
        ));
        let total = mission.assigned_agents.len();
        let mut detail = format!("{marker} {}{sep}{kind}", mission.phase.label());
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
            let branch = match (ascii, row + 1 == visible) {
                (true, true) => "`-",
                (true, false) => "|-",
                (false, true) => "╰─",
                (false, false) => "├─",
            };
            out.push(format!(
                "{marker} {branch} {}",
                fit_left(&owner, width.saturating_sub(5)).trim_end()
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

fn severity_index(severity: AgentAlertSeverity) -> usize {
    match severity {
        AgentAlertSeverity::Error => 0,
        AgentAlertSeverity::Warn => 1,
        AgentAlertSeverity::Info => 2,
    }
}

// Alerts reserves exactly two rows above its clickable list. Narrow panes
// put the totals on the second row instead of hiding the last severity.
fn activity_header(title: &str, counts: [usize; 3], width: usize) -> Vec<String> {
    let labels = ["error", "warning", "info"];
    let totals = |compact: bool| {
        counts
            .iter()
            .zip(labels)
            .filter(|(n, _)| **n > 0)
            .map(|(n, label)| {
                if compact {
                    format!("{n}{}", label[..1].to_ascii_uppercase())
                } else {
                    let suffix = if *n == 1 || label == "info" { "" } else { "s" };
                    format!("{n} {label}{suffix}")
                }
            })
            .collect::<Vec<_>>()
            .join("  ")
    };
    let mut summary = totals(false);
    if summary.is_empty() {
        summary = "All clear".into();
    }
    if title.len() + summary.len() + 2 <= width {
        return vec![format!("{title}  {summary}"), String::new()];
    }
    if summary.len() + 1 > width {
        summary = totals(true);
    }
    if summary.len() + 1 > width {
        summary = format!("{} events", counts.iter().sum::<usize>());
    }
    vec![title.into(), format!(" {summary}")]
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
    let heading = format!("{:<5} {at}  {source}", severity.label());
    push_event(&mut out, "  ", &heading, message, width);
    out
}

fn push_event(out: &mut Vec<String>, prefix: &str, heading: &str, message: &str, width: usize) {
    if !heading.contains(['\t', '\n', '\r'])
        && !message.contains(['\t', '\n', '\r'])
        && prefix.width() + heading.width() + 1 + message.width() <= width
    {
        out.push(format!("{prefix}{heading} {message}"));
        return;
    }
    push_activity_text(out, prefix, heading, width);
    if !message.is_empty() {
        let body = message.replace('\t', "    ");
        for row in wrap_cells(&body, width.saturating_sub(4), true) {
            out.push(format!("    {row}"));
        }
    }
}

fn alert_lines(state: &AppState, width: usize) -> Vec<String> {
    let alerts = &state.agents.alerts;
    if alerts.is_empty() {
        return Vec::new();
    }
    let mut counts = [0; 3];
    for alert in alerts {
        counts[severity_index(alert.severity)] += 1;
    }
    let mut out = activity_header(" Alerts", counts, width);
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
    let Some(mission_id) = state.agents.selected_context_mission() else {
        return Vec::new();
    };
    if state
        .agents
        .missions
        .iter()
        .any(|m| m.id == mission_id && !m.swarm)
    {
        return Vec::new();
    }
    let Some(dashboard) = swarm.and_then(|s| s.swarm_dashboard(state, mission_id)) else {
        return Vec::new();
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
    let marker = arrow_glyph();
    let ascii = marker == ARROW_FALLBACK;
    let sep = if ascii { " / " } else { " · " };
    let mut out = Vec::new();
    let mut context = dashboard.template.clone();
    if dashboard.phase != status_word {
        context.push_str(sep);
        context.push_str(&dashboard.phase);
    }
    let heading = format!("{}{sep}{context}", dashboard.mission_id);
    if heading.width() + 10 <= width {
        dag_entry(&mut out, &heading, status_word, width, ' ');
    } else {
        dag_entry(&mut out, &dashboard.mission_id, status_word, width, ' ');
        work_wrapped(&mut out, "  ", &context, width);
    }

    if total > 0 {
        // Count only completed tasks in the fill. Failed and skipped tasks
        // stay visible as separate counts, even after a mission has ended.
        let mut progress = format!("  {}/{total} done", dashboard.done);
        const BAR: usize = 10;
        if progress.width() + BAR + 2 <= width {
            let filled = BAR * dashboard.done.min(total) / total;
            let (full, empty) = if ascii { ("#", "-") } else { ("━", "─") };
            let bar = format!("{}{}", full.repeat(filled), empty.repeat(BAR - filled));
            progress.insert_str(0, &format!("  {bar}"));
        }
        for (label, count) in [
            ("failed", dashboard.failed),
            ("running", dashboard.running),
            ("queued", dashboard.queued),
            ("pending", dashboard.pending),
            ("skipped", dashboard.skipped),
        ] {
            if count > 0 {
                let field = format!("  {count} {label}");
                if progress.width() + field.width() > width {
                    out.push(std::mem::take(&mut progress));
                }
                progress.push_str(&field);
            }
        }
        out.push(progress);
    }
    out.push(String::new());
    if dashboard.tasks.is_empty() {
        let message = if dashboard.phase == "PLAN" {
            "Waiting for the planner to assign tasks."
        } else {
            "No tasks."
        };
        work_wrapped(&mut out, " ", message, width);
    }

    for task in &dashboard.tasks {
        // Stack the title if the ID and status would leave only a sliver for it.
        if task.id.eq_ignore_ascii_case(task.title.trim()) || task.title.trim().is_empty() {
            dag_entry(&mut out, &task.id, &task.state, width, marker);
        } else if task.id.width() + sep.width() + 10 + 12 > width {
            dag_entry(&mut out, &task.id, &task.state, width, marker);
            work_wrapped(&mut out, "  ", &task.title, width);
        } else {
            let label = format!("{}{sep}{}", task.id, task.title);
            dag_entry(&mut out, &label, &task.state, width, marker);
        }
        let mut owner = if task.agent_id.trim().is_empty() {
            "Unassigned".to_owned()
        } else {
            compact_agent_display_id(&task.agent_id)
        };
        if let Some(role) = task.role.as_deref().filter(|role| !role.trim().is_empty()) {
            owner.push_str(&format!(" ({})", table_role_label(role)));
        }
        let access = if task.writes {
            "can write"
        } else {
            "read only"
        };
        let output = if task.output_present {
            "output ready"
        } else {
            "no output"
        };
        // Break between fields first, so a separator never hangs on its own.
        for field in [access, output] {
            if owner.width() + sep.width() + field.width() + 4 > width {
                work_wrapped(&mut out, "    ", &owner, width);
                owner.clear();
            } else {
                owner.push_str(sep);
            }
            owner.push_str(field);
        }
        work_wrapped(&mut out, "    ", &owner, width);
        if !task.deps.is_empty() {
            work_wrapped(
                &mut out,
                "    ",
                &format!("Needs  {}", task.deps.join(", ")),
                width,
            );
        }
        if !task.blocked_on.is_empty() {
            work_wrapped(
                &mut out,
                "    ",
                &format!("Blocked by  {}", task.blocked_on.join(", ")),
                width,
            );
        }
        if let Some(done) = task
            .done_when
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            work_wrapped(&mut out, "    ", &format!("Done when  {done}"), width);
        }
    }
    if !dashboard.gates.is_empty() || dashboard.gate_bundle.is_some() {
        out.push(String::new());
        if let Some(bundle) = dashboard.gate_bundle.as_deref() {
            work_wrapped(&mut out, "  ", &format!("Checks{sep}{bundle}"), width);
        } else {
            out.push("  Checks".into());
        }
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
        40.. => allocate_columns(space, &[8, 6, 8, 15], &[8, 8, 10, 50], 3),
        26.. => vec![6, 0, 7, space - 15],
        _ => vec![6, 0, 0, space.saturating_sub(7)],
    }
}

fn fit_artifact_callsigns(widths: &mut [usize], cards: &[ArtifactCard]) {
    if widths[2] == 0 {
        return;
    }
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
    collapsed: Option<bool>,
) -> String {
    let marker = if selected { cursor_glyph() } else { ' ' };
    let glyph = match card.kind {
        "PROMPT" if collapsed == Some(true) => tree_closed_glyph(),
        "PROMPT" if collapsed == Some(false) => tree_open_glyph(),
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

    work_wrapped(
        out,
        " ",
        &format!("Team run   {}   {}", view.template, view.phase),
        width,
    );
    let mut fields = vec![format!(
        "{}/{} tasks with output",
        output_tasks,
        view.tasks.len()
    )];
    if parsed_tasks > 0 {
        fields.push(format!("{parsed_tasks} parsed"));
    }
    if missing_tasks > 0 {
        fields.push(format!("{missing_tasks} missing artifacts"));
    }
    if total_files > 0 {
        fields.push(format!(
            "{total_files} file{}",
            if total_files == 1 { "" } else { "s" }
        ));
    }
    if total_commands > 0 {
        fields.push(format!(
            "{total_commands} command{}",
            if total_commands == 1 { "" } else { "s" }
        ));
    }
    if verify_status != "--" {
        fields.push(format!("Checks {verify_status}"));
    }
    artifact_metrics(out, width, &fields);
    artifact_detail(
        out,
        "Folder",
        &format!(".nit/swarm/{}/", view.mission_id),
        width,
    );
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

fn artifact_detail(out: &mut Vec<String>, label: &str, value: &str, width: usize) {
    // Give paths a hanging indent. On a narrow panel reclaim the label's
    // cells so even long run names can be read without repeating the label.
    let prefix = format!(" {label:<7} ");
    if width < 32 && value.width() + prefix.len() > width {
        out.push(prefix.trim_end().to_string());
        out.extend(
            wrap_cells(value, width - 3, true)
                .into_iter()
                .map(|part| format!("   {part}")),
        );
        return;
    }
    let mut parts = wrap_cells(value, width.saturating_sub(prefix.len()), true).into_iter();
    if let Some(first) = parts.next() {
        out.push(format!("{prefix}{first}"));
        out.extend(parts.map(|line| format!("         {line}")));
    }
}

fn artifact_metrics(out: &mut Vec<String>, width: usize, fields: &[String]) {
    let mut row = String::new();
    for field in fields {
        if !row.is_empty() && row.width() + 3 + field.width() > width {
            out.push(std::mem::take(&mut row));
        }
        if field.width() >= width {
            work_wrapped(out, " ", field, width);
            continue;
        }
        row.push_str(if row.is_empty() { " " } else { "   " });
        row.push_str(field);
    }
    if !row.is_empty() {
        out.push(row);
    }
}

fn append_artifact_provenance(
    out: &mut Vec<String>,
    state: &AppState,
    width: usize,
    archive: Option<&(SavedArtifactsRunEntry, PersistedArtifactsRun)>,
    latest: Option<&PersistedArtifactsRun>,
) {
    let agents = &state.agents;
    let mission_id = agents.selected_context_mission();
    let agent = agents.selected_context_agent();
    let saved = archive.map(|(_, run)| run).or(latest);
    // Count the entire run, even if replies or patches exceed the card limit.
    let in_scope = |mission: Option<&str>, owner: Option<&str>| {
        mission == mission_id
            && (mission.is_some()
                || owner.is_none_or(|id| Some(id) == agent || chat_clone_base_id(id) == agent))
    };
    let (messages, replies) = saved
        .map_or(&agents.messages, |run| &run.messages)
        .iter()
        .filter(|m| {
            in_scope(m.mission_id.as_deref(), m.agent_id.as_deref())
                && m.kind.as_deref() != Some("followup-history")
        })
        .fold((0, 0), |(total, replies), m| {
            (total + 1, replies + usize::from(m.agent_id.is_some()))
        });
    let patches = if let Some(run) = saved {
        run.patches
            .iter()
            .filter(|p| in_scope(p.mission_id.as_deref(), Some(&p.agent_id)))
            .count()
    } else {
        agents
            .patches
            .iter()
            .filter(|p| in_scope(p.mission_id.as_deref(), Some(&p.agent_id)))
            .count()
    };
    let evidence = saved
        .map_or(&agents.evidence, |run| &run.evidence)
        .iter()
        .filter(|e| in_scope(e.mission_id.as_deref(), e.agent_id.as_deref()))
        .count();

    let source = if let Some((entry, _)) = archive {
        format!("Archived run  {}", entry.label)
    } else if saved.is_some() {
        "Latest saved run".to_owned()
    } else {
        "Live session".to_owned()
    };
    if mission_id.is_none() && source.width() + 19 <= width {
        out.push(format!(" {source}   Context: ad-hoc"));
    } else {
        work_wrapped(out, " ", &source, width);
        if mission_id.is_none() {
            out.push(" Context: ad-hoc".into());
        }
    }
    let mut metrics = vec![
        format!("{messages} message{}", if messages == 1 { "" } else { "s" }),
        format!("{replies} repl{}", if replies == 1 { "y" } else { "ies" }),
        format!("{patches} patch{}", if patches == 1 { "" } else { "es" }),
    ];
    if evidence > 0 {
        metrics.push(format!("{evidence} evidence"));
    }
    // Enumerating and decoding every archive belongs in the history browser,
    // not the render path for a live conversation.
    artifact_metrics(out, width, &metrics);

    let (root, claude, codex) = if let Some(id) = mission_id {
        if let Some(mission) = agents.missions.iter().find(|m| m.id == id) {
            let mode = if mission.swarm {
                "swarm"
            } else {
                "single-agent"
            };
            artifact_detail(
                out,
                "Mission",
                &format!(
                    "{id}  {mode}  {}  {}",
                    mission.phase.label(),
                    mission.status
                ),
                width,
            );
            if !mission.assigned_agents.is_empty() {
                artifact_detail(out, "Agents", &mission.assigned_agents.join(", "), width);
            }
        }
        let claude = agents.claude_mission_session_ids.get(id).and_then(|ids| {
            agent
                .and_then(|a| ids.get(a))
                .or_else(|| ids.values().next())
        });
        let codex = agents.codex_mission_thread_ids.get(id).and_then(|ids| {
            agent
                .and_then(|a| ids.get(a))
                .or_else(|| ids.values().next())
        });
        (format!(".nit/agents/runs/{id}/"), claude, codex)
    } else if let Some(id) = agent {
        if id.width() + 18 > width {
            artifact_detail(out, "Agent", id, width);
        }
        (
            persisted_ad_hoc_root(id),
            agents.claude_session_ids.get(id),
            agents.codex_thread_ids.get(id),
        )
    } else {
        return;
    };
    let persisted_thread = saved.and_then(|run| {
        run.codex_thread_ids
            .as_ref()
            .and_then(|ids| {
                agent
                    .and_then(|a| ids.get(a))
                    .or_else(|| ids.values().next())
            })
            .or(run.codex_thread_id.as_ref())
    });
    let codex = if saved.is_some() {
        persisted_thread
    } else {
        codex
    };
    if let Some(id) = claude.filter(|_| saved.is_none()) {
        artifact_detail(out, "Claude", id, width);
    }
    if let Some(id) = codex {
        artifact_detail(out, "Codex", id, width);
    }

    // Archived runs have their own folder. Never direct a reader of an old
    // run to the active session's files.
    let root = archive
        .and_then(|(entry, _)| entry.run_path.as_deref())
        .and_then(|path| Path::new(path).parent())
        .and_then(|path| path.strip_prefix(&state.workspace_root).ok())
        .map(|path| format!("{}/", path.display()))
        .unwrap_or(root);
    out.push(String::new());
    out.push(" Run files".into());
    artifact_detail(out, "Folder", &root, width);
    artifact_detail(out, "Run", &format!("{root}run.json"), width);
    artifact_detail(out, "Thread", &format!("{root}thread.md"), width);
}

pub fn artifact_cards_for_context(
    state: &AppState,
    swarm: Option<&SwarmRuntime>,
    preview_chars: usize,
) -> Vec<ArtifactCard> {
    let archive = selected_archived_run_for_current_context(state);
    let view = state
        .agents
        .selected_context_mission()
        .filter(|_| archive.is_none())
        .and_then(|id| swarm?.swarm_persistence(id));
    artifact_cards_for_snapshot(
        state,
        view.as_ref(),
        archive.as_ref().map(|(_, run)| run),
        preview_chars,
    )
    .0
}

fn artifact_cards_for_snapshot(
    state: &AppState,
    view: Option<&SwarmPersistenceView>,
    archive: Option<&PersistedArtifactsRun>,
    preview_chars: usize,
) -> (Vec<ArtifactCard>, Option<PersistedArtifactsRun>) {
    // If the user explicitly selected an archived run in the history browser, show only that.
    if let Some(run) = archive {
        if let Some(mission_id) = state.agents.selected_context_mission() {
            return (
                build_persisted_mission_cards(run, mission_id, preview_chars),
                None,
            );
        }
        if let Some(agent_id) = state.agents.selected_context_agent() {
            return (
                build_persisted_ad_hoc_cards(run, agent_id, preview_chars),
                None,
            );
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
            return (cards, None);
        }
        // Prefer live cards (correct tree order from grouping). Fall back to persisted.
        let live = build_mission_cards(state, mission_id, preview_chars);
        if !live.is_empty() {
            return (live, None);
        }
        if let Some(run) = load_persisted_mission_run(state, mission_id) {
            return (
                build_persisted_mission_cards(&run, mission_id, preview_chars),
                Some(run),
            );
        }
        return (live, None);
    }

    if let Some(agent_id) = state.agents.selected_context_agent() {
        let live = build_ad_hoc_cards(state, agent_id, preview_chars);
        if !live.is_empty() {
            return (live, None);
        }
        if let Some(run) = load_persisted_ad_hoc_run(state, agent_id) {
            return (
                build_persisted_ad_hoc_cards(&run, agent_id, preview_chars),
                Some(run),
            );
        }
        return (live, None);
    }

    (Vec::new(), None)
}

#[cfg(test)]
mod report_tests;

fn artifacts_lines(state: &AppState, swarm: Option<&SwarmRuntime>, width: usize) -> Vec<String> {
    let width = width.clamp(18, 240);
    let mission = state.agents.selected_context_mission();
    let agent = state.agents.selected_context_agent();
    // A selected archive supersedes the live swarm, including its footer.
    let archive = selected_archived_run_for_current_context(state);
    let view = mission
        .filter(|_| archive.is_none())
        .and_then(|id| swarm?.swarm_persistence(id));
    let (cards, latest) = artifact_cards_for_snapshot(
        state,
        view.as_ref(),
        archive.as_ref().map(|(_, run)| run),
        width,
    );
    if cards.is_empty()
        && mission.is_none()
        && archive.is_none()
        && !agent.is_some_and(|id| {
            state.agents.codex_thread_ids.contains_key(id)
                || state.agents.claude_session_ids.contains_key(id)
        })
    {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(cards.len() + 12);
    let mut title = format!(" Artifacts  {}", cards.len());
    if let Some(scope) = mission.or(agent) {
        let available = width.saturating_sub(title.width() + 3);
        if available >= 4 {
            title.push_str("  ");
            title.push_str(&fit_right(scope, available));
        }
    }
    out.push(title);
    out.push(String::new());
    if cards.is_empty() {
        out.push(" No artifacts yet".into());
        work_wrapped(&mut out, " ", "Press r to browse saved runs.", width);
    } else {
        append_artifact_rows(&mut out, state, cards, width);
    }
    out.push(String::new());
    if let Some(view) = &view {
        append_swarm_summary_lines(&mut out, view, width);
    } else {
        append_artifact_provenance(&mut out, state, width, archive.as_ref(), latest.as_ref());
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
        let collapsed = artifact_can_fold(&cards, idx).then_some(hidden > 0);
        let row = artifact_card_row(&cards[idx], &widths, idx == selected, collapsed);
        out.push(format!("{:>digits$} {row}", idx + 1));
    }
}

fn artifact_is_child(card: &ArtifactCard) -> bool {
    matches!(card.kind, "PLAN" | "TASK" | "REPLY" | "SYNTH")
}

pub(crate) fn artifact_can_fold(cards: &[ArtifactCard], idx: usize) -> bool {
    cards.get(idx).is_some_and(|card| card.kind == "PROMPT")
        && cards.get(idx + 1).is_some_and(artifact_is_child)
}

// The same index drives drawing and movement. Never fold the global
// verification, patch and report rows under the final prompt.
fn visible_artifacts(state: &AppState, cards: &[ArtifactCard]) -> Vec<(usize, usize)> {
    let mut visible = Vec::with_capacity(cards.len());
    let mut idx = 0;
    while idx < cards.len() {
        let mut next = idx + 1;
        if cards[idx].kind == "PROMPT" && state.agents.artifacts_collapsed_prompts.contains(&idx) {
            while cards.get(next).is_some_and(artifact_is_child) {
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
    // Heading, spacing and column labels precede the first artifact.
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
    let mut counts = [0; 3];
    let mut recent = Vec::with_capacity(LIMIT);
    for event in state.agents.diag_events.iter().rev() {
        counts[severity_index(event.severity)] += 1;
        if event.severity != AgentAlertSeverity::Info && recent.len() < LIMIT {
            recent.push(event);
        }
    }
    let mut out = activity_header(" Summary", counts, width);
    let mut mirrored = Vec::new();
    if !recent.is_empty() {
        out.push(" Recent issues".into());
        for event in recent {
            if event.source == "runtime" {
                mirrored.push(event.message.as_str());
                if let Some(log) = runtime_fields(&event.message) {
                    out.extend(event_rows(
                        event.severity,
                        log.time,
                        log.source,
                        log.message,
                        width,
                    ));
                    continue;
                }
            }
            out.extend(event_rows(
                event.severity,
                &event.at,
                &event.source,
                &event.message,
                width,
            ));
        }
    }

    if !state.logs.is_empty() {
        let prefix = if cursor_glyph() == CURSOR_FALLBACK {
            " - "
        } else {
            " · "
        };
        let mut shown = 0;
        let mut scanned = 0;
        for line in state.logs.iter().rev() {
            scanned += 1;
            // The runner mirrors each trimmed runtime line as a diagnostic.
            // Consume one exact match per displayed issue before compacting
            // timestamps, so identical occurrences and unrelated agents survive.
            let raw = line.trim();
            if let Some(index) = mirrored.iter().position(|&issue| issue == raw) {
                mirrored.swap_remove(index);
                continue;
            }
            if shown == 0 {
                if out.last().is_some_and(|line| !line.is_empty()) {
                    out.push(String::new());
                }
                out.push(" Runtime log".into());
            }
            if let Some(log) = runtime_fields(line) {
                let heading = format!("{} {} {}", log.time, log.level, log.source);
                push_event(&mut out, prefix, &heading, log.message, width);
            } else {
                push_activity_text(&mut out, "   ", line, width);
            }
            shown += 1;
            if shown == LIMIT {
                break;
            }
        }
        // Keep the log location discoverable after its startup entry scrolls out.
        if let Some(path) = diagnostics_log_file_path(state, scanned) {
            out.push(String::new());
            push_activity_text(&mut out, " Log  ", path, width);
        }
    }
    out
}

struct RuntimeFields<'a> {
    time: &'a str,
    level: &'a str,
    source: &'a str,
    message: &'a str,
}

fn runtime_fields(line: &str) -> Option<RuntimeFields<'_>> {
    let (timestamp, rest) = line.split_once(' ')?;
    let (level, rest) = rest.trim_start().split_once(' ')?;
    let (target, message) = rest.trim_start().split_once(' ')?;
    if !matches!(level, "ERROR" | "WARN" | "INFO" | "DEBUG" | "TRACE") {
        return None;
    }
    let time = timestamp
        .rsplit('T')
        .next()?
        .trim_end_matches('Z')
        .split('.')
        .next()?;
    if time.len() != 8
        || !time
            .split(':')
            .all(|s| s.len() == 2 && s.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    let source = target.trim_end_matches(':');
    Some(RuntimeFields {
        time,
        level,
        source,
        message,
    })
}

fn diagnostics_log_file_path(state: &AppState, scanned: usize) -> Option<&str> {
    let (index, path) = state
        .logs
        .iter()
        .rev()
        .enumerate()
        .find_map(|(index, line)| {
            let (_, path) = line.split_once("Log file:")?;
            let path = path.trim();
            (!path.is_empty()).then_some((index, path))
        })?;
    (index >= scanned).then_some(path)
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
    roster: Option<&RosterLayout>,
) -> Line<'static> {
    // Preserve the existing scroll semantics by styling the same string lines that
    // `current_lines_for_width()` produces (so mouse selection/copy still matches).
    let usable = width.max(18);
    match state.agents.dock_tab {
        AgentOpsTab::Roster => match roster {
            Some(layout) => {
                roster_styled_line_for_layout(state, line_idx, line, width, theme, layout)
            }
            None => Line::from(line.to_owned()),
        },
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
    let muted = Style::default().fg(theme.muted);
    let heading = Style::default()
        .fg(theme.accent)
        .add_modifier(Modifier::BOLD);
    if let Some(rest) = line.strip_prefix(" Artifacts  ") {
        let count = rest.split(' ').next().unwrap_or_default();
        return Line::from(vec![
            Span::styled(" Artifacts  ", heading),
            Span::styled(count.to_owned(), Style::default().fg(theme.foreground)),
            Span::styled(rest[count.len()..].to_owned(), muted),
        ]);
    }
    if line == " Run files" {
        return Line::styled(line.to_owned(), heading);
    }
    if line.starts_with(" Team run")
        || line.starts_with(" Live session")
        || line.starts_with(" Latest saved run")
        || line.starts_with(" Archived run")
    {
        let (title, _) = line.split_once("   ").unwrap_or((line, ""));
        return Line::from(vec![
            Span::styled(title.to_owned(), heading),
            Span::styled(line[title.len()..].to_owned(), muted),
        ]);
    }
    let label = line.split_whitespace().next().unwrap_or_default();
    if line.starts_with(' ')
        && matches!(
            label,
            "Folder" | "Run" | "Thread" | "Mission" | "Agents" | "Agent" | "Claude" | "Codex"
        )
    {
        let (prefix, value) = split_at_cells(line, 9);
        return Line::from(vec![
            Span::styled(prefix.to_owned(), muted),
            Span::styled(value.to_owned(), Style::default().fg(theme.hl.link)),
        ]);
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

    if line
        .strip_prefix(' ')
        .is_some_and(|s| s.starts_with(|c: char| c.is_ascii_digit()))
        && label.parse::<usize>().is_ok()
    {
        let mut spans = Vec::new();
        for (idx, field) in line[1..].split("   ").enumerate() {
            let count = field.split(' ').next().unwrap_or_default();
            spans.push(Span::styled(if idx == 0 { " " } else { "   " }, muted));
            spans.push(Span::styled(
                count.to_owned(),
                Style::default().fg(theme.foreground),
            ));
            spans.push(Span::styled(field[count.len()..].to_owned(), muted));
        }
        return Line::from(spans);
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

fn activity_header_line(line: &str, theme: &Theme) -> Line<'static> {
    let mut spans = Vec::new();
    for (i, part) in line.split("  ").enumerate() {
        if i > 0 {
            spans.push(Span::raw("  "));
        }
        let style = match part.trim() {
            "Summary" | "Alerts" => Style::default()
                .fg(theme.foreground)
                .add_modifier(Modifier::BOLD),
            "All clear" => Style::default().fg(theme.success),
            value if value.contains("error") || value.ends_with('E') => {
                Style::default().fg(theme.error)
            }
            value if value.contains("warning") || value.ends_with('W') => {
                Style::default().fg(theme.warning)
            }
            _ => theme.status_idle_style(),
        };
        spans.push(Span::styled(part.to_owned(), style));
    }
    Line::from(spans)
}

fn diagnostics_styled_line(line: &str, theme: &Theme) -> Line<'static> {
    if line.starts_with(" Summary")
        || line == " All clear"
        || line.as_bytes().get(1).is_some_and(u8::is_ascii_digit)
    {
        return activity_header_line(line, theme);
    }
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
    if line.starts_with("  ERROR ") || line.starts_with("  WARN ") {
        return event_line("  ", &line[2..], false, theme);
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
    if !rest.starts_with(' ') && !marker.starts_with(['│', '|']) {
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
    Line::from(spans)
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

fn dag_styled_line(line_idx: usize, line: &str, width: usize, theme: &Theme) -> Line<'static> {
    let muted = theme.status_idle_style();
    let ink = Style::default().fg(theme.foreground);
    let bright = Style::default()
        .fg(theme.accent)
        .add_modifier(Modifier::BOLD);
    if line_idx == 0 || line.starts_with("↳ ") || line.starts_with("- ") {
        let (label, status) = split_at_cells(line, width.saturating_sub(7));
        let split = label
            .find(" · ")
            .or_else(|| label.find(" / "))
            .unwrap_or(label.len());
        let (id, title) = label.split_at(split);
        return Line::from(vec![
            Span::styled(id.to_owned(), bright),
            Span::styled(title.to_owned(), if line_idx == 0 { muted } else { ink }),
            Span::styled(status.to_owned(), dag_state_style(status, theme)),
        ]);
    }
    if line.starts_with("    ") {
        for (label, color) in [
            ("    Blocked by", theme.warning),
            ("    Needs", theme.accent),
            ("    Done when", theme.title),
        ] {
            if let Some(rest) = line.strip_prefix(label) {
                return Line::from(vec![
                    Span::styled(label, ink.fg(color)),
                    Span::styled(rest.to_owned(), muted),
                ]);
            }
        }
        return Line::styled(line.to_owned(), muted);
    }
    if line.starts_with("  Checks") {
        return Line::styled(line.to_owned(), bright);
    }
    if let Some(progress) = line.strip_prefix("  ").filter(|text| {
        matches!(
            text.rsplit_once(' '),
            Some((
                _,
                "done" | "failed" | "running" | "queued" | "pending" | "skipped"
            ))
        )
    }) {
        let mut spans = Vec::new();
        for part in progress.split("  ") {
            spans.push(Span::raw("  "));
            if part.starts_with(['━', '─', '#', '-']) {
                let track = part.trim_start_matches(['━', '#']);
                spans.push(Span::styled(
                    part[..part.len() - track.len()].to_owned(),
                    bright,
                ));
                spans.push(Span::styled(track.to_owned(), ink.fg(theme.border)));
            } else {
                let style = match part.split_once(' ').map(|(_, name)| name) {
                    Some("done") => ink.add_modifier(Modifier::BOLD),
                    Some("failed") => ink.fg(theme.error),
                    Some("running") => ink.fg(theme.accent),
                    _ => muted,
                };
                spans.push(Span::styled(part.to_owned(), style));
            }
        }
        return Line::from(spans);
    }
    Line::styled(line.to_owned(), ink)
}

fn selected_row_style(style: Style, selected: bool, theme: &Theme) -> Style {
    if selected {
        style.bg(theme.selection_bg)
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
        AgentStatus::Waiting => Style::default().fg(theme.warning),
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

fn roster_styled_line_for_layout(
    state: &AppState,
    line_idx: usize,
    line: &str,
    usable: usize,
    theme: &Theme,
    layout: &RosterLayout,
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
    let Some(meta) = layout.body.get(body_line).copied() else {
        return Line::styled(line.to_owned(), theme.status_idle_style());
    };
    roster_table::styled(state, meta, line, usable.min(240), theme)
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

#[cfg(test)]
fn roster_styled_line(
    state: &AppState,
    line_idx: usize,
    line: &str,
    width: usize,
    theme: &Theme,
) -> Line<'static> {
    roster_styled_line_for_layout(
        state,
        line_idx,
        line,
        width,
        theme,
        &RosterLayout::new(state),
    )
}

fn mission_failed(upper: &str) -> bool {
    upper.contains("ERROR") || upper.contains("FAILED") || upper.contains("ABORTED")
}

fn mission_status_style(status: &str, theme: &Theme) -> Style {
    let upper = status.to_ascii_uppercase();
    if mission_failed(&upper) {
        Style::default().fg(theme.error)
    } else if upper.contains("WARN") {
        Style::default().fg(theme.warning)
    } else if matches!(
        upper.as_str(),
        "APPLIED" | "DONE" | "COMPLETE" | "COMPLETED"
    ) {
        Style::default().fg(theme.success)
    } else if matches!(
        upper.as_str(),
        "RUNNING" | "ACTIVE" | "PLAN" | "VERIFY" | "PROOF" | "SYNTH"
    ) || upper.starts_with("EXEC ")
    {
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
    let muted = theme.status_idle_style();
    let accent = Style::default().fg(theme.accent);
    if line_idx < 2 {
        let split = line
            .find(" · ")
            .or_else(|| line.find(" / "))
            .unwrap_or(line.len());
        let (heading, failures) = line.split_at(split);
        return Line::from(vec![
            Span::styled(heading.to_owned(), muted.add_modifier(Modifier::BOLD)),
            Span::styled(failures.to_owned(), Style::default().fg(theme.error)),
        ]);
    }
    let Some(meta) = mission_body_meta(state, line_idx - 2) else {
        return Line::styled(line.to_owned(), muted);
    };
    let mission = &state.agents.missions[meta.mission_idx];
    let selected = meta.mission_idx == state.agents.mission_selected;
    let (rail, body) = split_at_cells(line, 1);
    let rail = Span::styled(rail.to_owned(), accent);
    match meta.row {
        0 => {
            let (summary, status) = split_at_cells(
                body,
                width.saturating_sub(1 + mission_status_width(mission, width)),
            );
            let (id, title) = split_at_cells(summary, 1 + mission.id.width());
            let style = |s| selected_row_style(s, selected, theme);
            Line::from(vec![
                rail,
                Span::styled(
                    id.to_owned(),
                    style(if selected {
                        accent.add_modifier(Modifier::BOLD)
                    } else {
                        muted
                    }),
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
            let (phase, detail) = split_at_cells(body, 1 + mission.phase.label().len());
            Line::from(vec![
                rail,
                Span::styled(phase.to_owned(), mission_phase_style(mission.phase, theme)),
                Span::styled(detail.to_owned(), muted),
            ])
        }
        _ => {
            let (branch, name) = split_at_cells(body, 4);
            let color = if mission.assigned_agents.is_empty() || name.starts_with('+') {
                theme.muted
            } else {
                theme.foreground
            };
            Line::from(vec![
                rail,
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
    if line_idx == 0 {
        return Line::from(Span::styled(
            line.to_string(),
            theme.status_idle_style().add_modifier(Modifier::BOLD),
        ));
    }
    if line_idx == 1 && !line.is_empty() && line.chars().all(|c| matches!(c, '─' | '-')) {
        return Line::styled(line.to_string(), Style::default().fg(theme.border));
    }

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
    _state: &AppState,
    line_idx: usize,
    line: &str,
    _usable: usize,
    theme: &Theme,
) -> Line<'static> {
    if line_idx < 2 {
        return activity_header_line(line, theme);
    }
    let end = line.char_indices().nth(2).map_or(line.len(), |(i, _)| i);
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

fn wrap_cell_text(text: &str, width: usize) -> Vec<String> {
    wrap_cells(text, width, false)
}

fn wrap_cells(text: &str, width: usize, break_paths: bool) -> Vec<String> {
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
                    .or_else(|| {
                        // Only split a path if the token itself can't fit a full row.
                        if break_paths {
                            prefix.rfind(['/', '\\']).filter(|i| *i > 0).map(|i| i + 1)
                        } else {
                            None
                        }
                    })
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
