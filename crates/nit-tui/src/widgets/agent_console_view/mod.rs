use nit_core::state::{AgentConsoleRowsCache, ConsoleAction};
use nit_core::{
    AgentConsoleRow as ThreadRow, AgentConsoleRowKind as ThreadRowKind, AgentConsoleRowsCacheKey,
    AgentLane, AgentLaneKind, AgentMessage, AppState, PaneId, PaneSelection, PaneSession,
    UiSelectionPane, CONSOLE_SCROLL_BOTTOM,
};
use ratatui::{
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, Paragraph},
    Frame,
};
use std::time::Duration;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::swarm::{chat_clone_base_id, SwarmRuntime, SWARM_CLONE_INFIX};
use crate::theme::Theme;
use crate::widgets::agent_ops_view;

mod breather;
mod finished;
pub(crate) mod mentions;
mod progress;
mod rendering;
mod reply;
pub(crate) mod task_picker;
mod updates;
mod workspace_access;

pub use breather::{
    build_pane_thread_rows_with_breathers, build_pane_thread_rows_with_breathers_for_pane,
};
pub use rendering::render_pane;
pub use workspace_access::{auto_toggle_hit, workspace_choice_hit, workspace_choice_visible};

pub struct ChatCursor {
    pub x: u16,
    pub y: u16,
}

pub struct ChatInputScrollMetrics {
    pub area: Rect,
    pub window_start: usize,
    pub visible_height: usize,
    pub max_scroll: usize,
    pub total_lines: usize,
}

const TAB_STOP: usize = 4;
const CHAT_INPUT_MAX_INNER_LINES: usize = 12;
const CHAT_INPUT_MAX_INNER_LINES_COMPACT: usize = 8;
const CHAT_INPUT_SCROLL_AUTO: usize = usize::MAX;
const AGENT_BADGE_MAX_CHARS: usize = 24;
const USER_PROMPT_BG_BACKGROUND_PCT: u8 = 80;

/// Title-bar tab labels for the chat pane. Kept as constants so the
/// renderer and the mouse hit-tester (`chat_tab_at_column`) can never
/// disagree on the label widths.
pub(crate) const CHAT_TAB_AGENT_LABEL: &str = " AGENT CHAT ";
pub(crate) const CHAT_TAB_TERMINAL_LABEL: &str = " TERMINAL ";
/// Single-space gap between the two pill buttons.
const CHAT_TAB_SEP_WIDTH: u16 = 1;

/// Which tab a click on the chat-pane title row maps to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChatPaneTab {
    /// Default chat console (popup hidden).
    AgentChat,
    /// Modal terminal popup (toggles `state.terminal_popup`).
    Terminal,
}

/// Returns the tab a click at `col_in_rect` hits, or `None` for
/// non-tab columns. `col_in_rect` is the column relative to the
/// chat pane rect's left edge (i.e. `mouse.column - layout.notes.x`).
///
/// `col_in_rect == 0` is the border corner — never a tab hit.
pub fn chat_tab_at_column(col_in_rect: u16) -> Option<ChatPaneTab> {
    if col_in_rect == 0 {
        return None;
    }
    // Title text starts one cell in from the left border corner.
    let col = col_in_rect - 1;
    let agent_end = CHAT_TAB_AGENT_LABEL.len() as u16;
    let terminal_start = agent_end + CHAT_TAB_SEP_WIDTH;
    let terminal_end = terminal_start + CHAT_TAB_TERMINAL_LABEL.len() as u16;
    if col < agent_end {
        Some(ChatPaneTab::AgentChat)
    } else if (terminal_start..terminal_end).contains(&col) {
        Some(ChatPaneTab::Terminal)
    } else {
        None
    }
}

/// Build the chat-pane title line with the AGENT CHAT / TERMINAL tab
/// pair. Shared between the chat console renderer (`render`, which
/// passes `ChatPaneTab::AgentChat`) and the inline terminal pane
/// (`draw.rs`, which passes `ChatPaneTab::Terminal`) so the column
/// math used by `chat_tab_at_column` always matches what the operator
/// sees on screen.
///
/// The active tab is
/// a solid pill (`bg = title_color`, `fg = background`, BOLD), the
/// inactive tab keeps the same outline but uses muted text
/// so it reads as a clickable button while staying secondary. `focused`
/// shifts the title accent color between `title_focused` and `title`.
pub fn chat_pane_title_line(selected: ChatPaneTab, focused: bool, theme: &Theme) -> Line<'static> {
    let title_color = if focused {
        theme.title_focused
    } else {
        theme.title
    };
    let active_btn_style = Style::default()
        .fg(theme.background)
        .bg(title_color)
        .add_modifier(Modifier::BOLD);
    let inactive_btn_style = theme.status_idle_style().add_modifier(Modifier::BOLD);
    let sep_style = Style::default().fg(title_color);
    let agent_style = if matches!(selected, ChatPaneTab::AgentChat) {
        active_btn_style
    } else {
        inactive_btn_style
    };
    let terminal_style = if matches!(selected, ChatPaneTab::Terminal) {
        active_btn_style
    } else {
        inactive_btn_style
    };
    let hint_style = theme.status_idle_style();
    let hint_text = match selected {
        ChatPaneTab::AgentChat => "   [Enter] send ",
        // The inline terminal absorbs typed keys; the only escape is
        // either clicking AGENT CHAT or Ctrl+\, which the operator may
        // not remember. Spell the chord out next to the tabs so this
        // surface stays self-documenting.
        ChatPaneTab::Terminal => "   [Ctrl+\\] exit ",
    };
    Line::from(vec![
        Span::styled(CHAT_TAB_AGENT_LABEL, agent_style),
        Span::styled(" ", sep_style),
        Span::styled(CHAT_TAB_TERMINAL_LABEL, terminal_style),
        Span::styled(hint_text, hint_style),
    ])
}

/// Computed layout for the console UI within a pane: thread area, input box,
/// context hints, and cursor tracking.
pub(super) struct ConsoleLayout {
    /// Rect for the scrollable agent message/thread display area.
    pub(super) thread_area: Rect,
    /// Empty rect when the pane is too short; hint is dropped rather than crowding the thread area.
    pub(super) hint_chunk: Rect,
    /// Rect for the input container (with border).
    pub(super) input_chunk: Rect,
    /// Rect for the input text area (inside the container).
    pub(super) input_area: Rect,
    /// Whether the input box is drawn with a border.
    pub(super) input_boxed: bool,
    /// All input lines (may be scrolled).
    pub(super) input_lines_all: Vec<String>,
    /// Cursor line index across all input lines.
    pub(super) cursor_line_all: usize,
    /// Cursor column index within the line.
    pub(super) cursor_col_all: usize,
    /// Maximum displayable input lines (height of input_area).
    pub(super) input_inner_height: usize,
    /// Starting line index for the visible window (for scroll).
    pub(super) input_window_start: usize,
}

fn lane_kind_for(state: &AppState, agent_id: &str) -> Option<AgentLaneKind> {
    state
        .agents
        .agents
        .iter()
        .find(|lane| lane.id == agent_id)
        .map(|lane| lane.kind)
}

fn resolve_agent_metric<T>(
    state: &AppState,
    agent_id: &str,
    mission: Option<&str>,
    codex_mission_map: &std::collections::HashMap<String, std::collections::HashMap<String, T>>,
    codex_agent_map: &std::collections::HashMap<String, T>,
    claude_mission_map: &std::collections::HashMap<String, std::collections::HashMap<String, T>>,
    claude_agent_map: &std::collections::HashMap<String, T>,
) -> Option<T>
where
    T: Copy,
{
    match lane_kind_for(state, agent_id)? {
        AgentLaneKind::Codex => match mission {
            Some(m) => codex_mission_map
                .get(m)
                .and_then(|map| map.get(agent_id))
                .copied(),
            None => codex_agent_map.get(agent_id).copied(),
        },
        AgentLaneKind::Claude => match mission {
            Some(m) => claude_mission_map
                .get(m)
                .and_then(|map| map.get(agent_id))
                .copied(),
            None => claude_agent_map.get(agent_id).copied(),
        },
        _ => None,
    }
}

pub(super) fn resolve_context_pct(
    state: &AppState,
    agent_id: &str,
    mission: Option<&str>,
) -> Option<u32> {
    resolve_agent_metric(
        state,
        agent_id,
        mission,
        &state.agents.codex_mission_context_remaining_pct,
        &state.agents.codex_context_remaining_pct,
        &state.agents.claude_mission_context_remaining_pct,
        &state.agents.claude_context_remaining_pct,
    )
    .or(Some(100))
    .map(u32::from)
}

pub(super) fn format_context_text(pct: Option<u32>, used: Option<u32>, max: Option<u32>) -> String {
    let short = format_token_count_short;
    match (pct, used, max) {
        (Some(p), Some(u), Some(m)) => format!("{p}% {}/{}", short(u), short(m)),
        (Some(p), _, Some(m)) => format!("{p}%/{}", short(m)),
        (Some(p), _, None) => format!("{p}%"),
        (None, Some(u), Some(m)) => format!("{}/{}", short(u), short(m)),
        (None, _, Some(m)) => short(m),
        (None, _, None) => "--".to_string(),
    }
}

pub(super) fn resolve_context_used(
    state: &AppState,
    agent_id: &str,
    mission: Option<&str>,
) -> Option<u32> {
    resolve_agent_metric(
        state,
        agent_id,
        mission,
        &state.agents.codex_mission_used_tokens,
        &state.agents.codex_used_tokens,
        &state.agents.claude_mission_used_tokens,
        &state.agents.claude_used_tokens,
    )
}

fn composer_title(
    swarm: Option<&SwarmRuntime>,
    target: Option<&nit_core::SwarmDraftTarget>,
    mission: Option<&str>,
    agent: Option<&str>,
    draft: &str,
    direct_chat: bool,
) -> String {
    if mission.is_some() && crate::app::is_single_command(draft) {
        return "Choose a separate agent chat".into();
    }
    if target.is_some_and(|t| t.needs_choice) {
        return "Choose live task · Alt+→".into();
    }
    let mut words = draft.split_whitespace();
    let mut command = words.next();
    if direct_chat && mission.is_none() && command == Some("@agent") {
        return words.next().map_or_else(
            || "Choose an agent".into(),
            |id| format!("To {}", crate::swarm::compact_agent_display_id(id)),
        );
    }
    if matches!(command, Some("@queue" | "@q")) {
        command = words.next();
    }
    let typed = match command {
        Some("@task" | "@agent") => words.next(),
        Some("@all") => return "CHAT BOX → all".into(),
        Some("@swarm" | "@shadow" | "@multiway" | "@new") => return "CHAT BOX".into(),
        _ => None,
    };
    if let Some(mid) = mission {
        let task = typed
            .or_else(|| {
                target.and_then(|target| {
                    target
                        .task_id
                        .as_deref()
                        .or(target.agent_id.as_deref())
                        .or(target.suggested_task.as_deref())
                })
            })
            .or_else(|| {
                if target.is_some_and(|target| target.source.is_some()) {
                    return None;
                }
                swarm.and_then(|swarm| swarm.only_operator_followup_task(mid))
            });
        return match task {
            Some(id)
                if command == Some("@agent")
                    || target.and_then(|t| t.agent_id.as_deref()) == Some(id) =>
            {
                format!("To {} · {mid}", crate::swarm::compact_agent_display_id(id))
            }
            Some(task) => format!("To {task} · {mid}"),
            None => format!("To swarm {mid}"),
        };
    }
    agent.map_or_else(
        || "CHAT BOX".into(),
        |id| format!("To {}", crate::swarm::compact_agent_display_id(id)),
    )
}

/// Keep the mission setting distinct from the Auto permissions switch.
/// Reserve space for the queue and only draw complete badges.
fn composer_badges(
    spans: &mut Vec<Span<'_>>,
    width: u16,
    draft: &str,
    template: &str,
    mission: &str,
    queued: usize,
    theme: &Theme,
) {
    let available = usize::from(width).saturating_sub(spans.iter().map(Span::width).sum());
    let queue = match queued {
        0 => String::new(),
        1 => "Queued".into(),
        n => format!("Queued {n}"),
    };
    // Two cells before a badge, one on either side inside it.
    let cost = |text: &str| if text.is_empty() { 0 } else { text.width() + 4 };
    let mut badge = |prefix: &str, label: &str, color| {
        spans.push(Span::raw("  "));
        spans.push(Span::styled(
            format!(" {prefix}{label} "),
            Style::default()
                .fg(theme.background)
                .bg(color)
                .add_modifier(Modifier::BOLD),
        ));
    };
    let room = available.saturating_sub(cost(&queue));
    let single = crate::app::is_single_command(draft);
    let mission_width = cost(mission) + "Mission ".len();
    let show_mission = !single && !mission.is_empty() && mission_width <= room;
    let remaining = if show_mission {
        room - mission_width
    } else {
        room
    };
    if single {
        if cost("Single") <= remaining {
            badge("", "Single", theme.accent);
        }
    } else if !template.is_empty() && cost(template) <= remaining {
        let prefix = if "Template ".len() + cost(template) <= remaining {
            "Template "
        } else {
            ""
        };
        badge(prefix, template, theme.accent);
    }
    if show_mission {
        badge("Mission ", mission, theme.hl.operator);
    }
    if !queue.is_empty() && cost(&queue) <= available {
        badge("", &queue, theme.accent_2);
    }
}

/// An accepted chat prompt remains in its provider's FIFO until dispatch.
fn queued_prompt_receipt(state: &AppState, width: usize) -> Option<String> {
    let id = crate::app::chat_recipient(state)?;
    let mission = state.agents.selected_context_mission();
    let codex = state
        .agents
        .queued_codex_turns
        .iter()
        .map(|q| (&q.agent_id, q.mission_id.as_deref(), q.prompt_msg_idx));
    let claude = state
        .agents
        .queued_claude_turns
        .iter()
        .map(|q| (&q.agent_id, q.mission_id.as_deref(), q.prompt_msg_idx));
    let mut count = 0;
    let mut latest = None;
    for (_, _, idx) in codex
        .chain(claude)
        .filter(|(agent, mid, _)| agent.as_str() == id && *mid == mission)
    {
        let Some(msg) = idx.and_then(|idx| state.agents.messages.get(idx)) else {
            continue;
        };
        if msg.agent_id.is_none() && msg.channel == nit_core::AgentChannel::Agent {
            count += 1;
            latest = Some(msg);
        }
    }
    let message = latest?;
    let mut label = format!("Queued for {id}");
    if count > 1 {
        label.push_str(&format!(" · {count} waiting"));
    }
    let available = width.saturating_sub(label.width() + 3);
    if available >= 4 {
        // Only read as many characters from a potentially large paste as can be displayed.
        let preview: String = message
            .text
            .trim_start()
            .chars()
            .take_while(|ch| !ch.is_control())
            .take(available)
            .collect();
        if !preview.is_empty() {
            label.push_str(" · ");
            label.push_str(&preview);
        }
    }
    Some(label)
}

// Direct addresses are meaningful in fresh chats and synthetic pane chats.
// Existing mission threads have their own routing rules.
fn direct_chat(mission: Option<&str>) -> bool {
    mission.is_none_or(crate::multipane::agent_id::is_pane_chat_mission_id)
}

/// Composer border action, using the same label and available cells for painting and hit-testing.
fn recipient_action(
    state: &AppState,
    swarm: &SwarmRuntime,
    width: u16,
) -> Option<(&'static str, &'static str)> {
    if state.terminal_pane_active
        || !state.station_chat_center()
        || crate::app::followup_mission(state, swarm).is_some()
        || crate::app::chat_recipient(state).is_some()
        || (direct_chat(state.agents.selected_context_mission())
            && state.agents.chat_input.split_whitespace().next() == Some("@agent"))
        || matches!(
            state.agents.chat_input.split_whitespace().next(),
            Some(
                "@all"
                    | "@swarm"
                    | "@new"
                    | "@multiway"
                    | "@shadow"
                    | "@abort"
                    | "/abort"
                    | "@queue"
                    | "@q"
            )
        )
    {
        return None;
    }
    let model_available = state
        .agents
        .agents
        .iter()
        .any(|lane| crate::app::chat_lane_runnable(state, lane));
    let action = if model_available {
        "[Select agent]"
    } else {
        "[Agent Ops]"
    };
    let hint = if model_available {
        " · Enter to choose"
    } else {
        " · No chat models"
    };
    Some(if width >= (action.len() + hint.chars().count()) as u16 {
        (action, hint)
    } else if width >= action.len() as u16 {
        (action, "")
    } else if width >= 5 {
        ("[Ops]", "")
    } else {
        return None;
    })
}

pub(crate) fn select_agent_button_at(
    state: &AppState,
    swarm: &SwarmRuntime,
    area: Rect,
    column: u16,
    row: u16,
) -> bool {
    if !area.contains((column, row).into()) {
        return false;
    }
    let Some(layout) = compute_console_layout(area, state) else {
        return false;
    };
    if !layout.input_boxed || row != layout.input_chunk.y {
        return false;
    }
    let Some((label, _)) =
        recipient_action(state, swarm, layout.input_chunk.width.saturating_sub(2))
    else {
        return false;
    };
    let x = layout.input_chunk.x + 1;
    (x..x + label.len() as u16).contains(&column)
}

pub fn render(
    frame: &mut Frame,
    area: Rect,
    state: &mut AppState,
    swarm: &SwarmRuntime,
    theme: &Theme,
) -> Option<ChatCursor> {
    let focused = state.focus == PaneId::Notes;
    let border_style = if focused {
        Style::default().fg(theme.border_focused)
    } else {
        Style::default().fg(theme.border)
    };
    // AGENT CHAT is the active tab on
    // this surface because the chat console is only rendered when the
    // inline terminal pane is inactive (`draw.rs` swaps to a TERMINAL-
    // active title when `terminal_pane_active`). Both labels are
    // clickable — see chat_tab_at_column + app/mouse.rs.
    let title_line = if state.station_chat_center() {
        Line::default()
    } else {
        chat_pane_title_line(ChatPaneTab::AgentChat, focused, theme)
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .title(title_line)
        .border_style(border_style)
        .style(Style::default().bg(theme.background));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    state.agents.console_rows_cache.clear_buttons();
    let Some(layout) = compute_console_layout(area, state) else {
        workspace_access::render_resize(frame, inner, state, theme);
        return None;
    };
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(layout.input_chunk.height),
        ])
        .split(inner);

    let mission = state.agents.selected_context_mission();
    let agent = state.agents.selected_context_agent();
    let codex_ctx_pct = agent.and_then(|id| resolve_context_pct(state, id, mission));
    let codex_ctx_used = agent.and_then(|id| resolve_context_used(state, id, mission));
    let codex_ctx_max = agent.and_then(|agent_id| {
        state
            .agents
            .codex_effective_context_window_tokens
            .get(agent_id)
            .or_else(|| {
                state
                    .agents
                    .claude_effective_context_window_tokens
                    .get(agent_id)
            })
            .copied()
    });
    let label_style = theme.status_idle_style();
    let mission_style = if mission.is_some() {
        Style::default()
            .fg(theme.title_focused)
            .add_modifier(Modifier::BOLD)
    } else {
        label_style
    };
    let ctx_text = format_context_text(codex_ctx_pct, codex_ctx_used, codex_ctx_max);
    let ctx_any = codex_ctx_pct.is_some() || codex_ctx_used.is_some() || codex_ctx_max.is_some();
    let ctx_style = if ctx_any {
        Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD)
    } else {
        label_style
    };
    let context_line = Line::from(vec![
        Span::styled("mission=", label_style),
        Span::styled(mission.unwrap_or("--"), mission_style),
        Span::styled("     ", label_style),
        Span::styled("ctx=", label_style),
        Span::styled(ctx_text, ctx_style),
    ]);
    let context_width = context_line.width();
    frame.render_widget(Paragraph::new(context_line), chunks[0]);

    // Keep shortcuts separate from the empty draft's @ and / prompts.
    if layout.hint_chunk.height > 0
        && layout.hint_chunk.width >= 4
        && !workspace_access::render_notice(frame, layout.hint_chunk, state, theme)
    {
        let any_mission_active = !state.agents.missions.is_empty()
            && state
                .agents
                .missions
                .iter()
                .any(|m| !matches!(m.status.as_str(), "DONE" | "ABORTED" | "FAILED" | ""));
        let hint_text = if crate::app::followup_mission(state, swarm).is_some() {
            if cfg!(target_os = "macos") {
                "Enter follow up · Option+←/→ choose task · @queue next turn · /followups"
            } else {
                "Enter follow up · Alt+←/→ choose task · @queue next turn · /followups"
            }
        } else if agent.is_some_and(|id| crate::swarm::is_agent_busy(state, id)) {
            "Enter follow up · @queue next turn · /followups · /abort"
        } else if any_mission_active {
            "Enter send · /abort · Ctrl+C · Esc Esc"
        } else if state.agents.chat_input.is_empty() {
            "Enter send · Shift+Enter new line"
        } else {
            "Enter send · Shift+Enter new line · @swarm start a team"
        };
        let hint_style = theme.status_idle_style().add_modifier(Modifier::ITALIC);
        let max_width = layout.hint_chunk.width as usize;
        let truncated = mentions::fit(hint_text, max_width);
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(truncated, hint_style))),
            layout.hint_chunk,
        );
    }

    let pulse_on = pulse_on(state);
    let thread_width = layout.thread_area.width.max(1) as usize;
    let hold_scroll = state.agents.console_rows_cache.hold_scroll_on_refresh;
    let thread_height = layout.thread_area.height.max(1) as usize;
    if state.agents.console_page_height != thread_height
        && state.agents.console_rows_cache.expanded_updates.is_some()
    {
        state.agents.console_rows_cache.key = None;
    }
    state.agents.console_page_height = thread_height;
    refresh_thread_rows_cache(state, Some(swarm), thread_width);

    let history = &state.agents.console_rows_cache;
    let inserts = live_rows(state, Some(swarm), thread_width, pulse_on, history);
    let following = state.station_chat_center()
        && state.agents.console_scroll == state.agents.console_max_scroll;
    let total_rows = history.rows.len() + inserts.iter().map(|(_, rows)| rows.len()).sum::<usize>();
    let max_scroll = total_rows.saturating_sub(thread_height);
    state.agents.console_max_scroll = max_scroll;
    state.agents.console_scroll = if following && hold_scroll {
        // During a run keep the newest worker visible. After completion
        // reveal as much of the opened group as fits below its heading.
        if inserts.iter().any(|(pos, rows)| {
            *pos == history.rows.len()
                && rows.iter().any(|row| {
                    matches!(
                        row.kind,
                        ThreadRowKind::LiveTurn { .. } | ThreadRowKind::StatusRow
                    )
                })
        }) {
            max_scroll
        } else {
            expanded_heading(history, &inserts)
                .unwrap_or(max_scroll)
                .min(max_scroll)
        }
    } else if following || state.agents.console_scroll == CONSOLE_SCROLL_BOTTOM {
        max_scroll
    } else {
        state.agents.console_scroll.min(max_scroll)
    };
    let scroll_usize = state.agents.console_scroll;
    if state.station_chat_center() && scroll_usize < max_scroll {
        let below = max_scroll - scroll_usize;
        let free = (chunks[0].width as usize).saturating_sub(context_width + 1);
        let hint = format!("↓ {below} below · Ctrl+PgDn");
        let text = if hint.width() <= free {
            hint
        } else {
            format!("↓ {below}")
        };
        if text.width() <= free {
            frame.render_widget(
                Paragraph::new(Span::styled(text, Style::default().fg(theme.accent)))
                    .right_aligned(),
                chunks[0],
            );
        }
    }
    let visible_rows = if state.station_chat_center() {
        window(&history.rows, &inserts, scroll_usize, thread_height)
    } else {
        legacy_rows(history, &inserts)
            .into_iter()
            .skip(scroll_usize)
            .take(thread_height)
            .collect()
    };
    // Long updates can scroll the speaker's row out of view. Reuse the
    // free end of the context strip without consuming a transcript line.
    if state.station_chat_center() && scroll_usize == max_scroll {
        let leading = match visible_rows.as_slice() {
            [row, next, ..] if matches!(row.kind, ThreadRowKind::ProgressDetail { .. }) => {
                Some(&next.kind)
            }
            _ => visible_rows.first().map(|r| &r.kind),
        };
        if let Some(ThreadRowKind::Progress { speaker, .. }) = leading {
            let free = (chunks[0].width as usize).saturating_sub(context_width + 1);
            if let Some(label) = progress::speaker_label(speaker, free) {
                frame.render_widget(
                    Paragraph::new(Span::styled(label, Style::default().fg(theme.accent)))
                        .right_aligned(),
                    chunks[0],
                );
            }
        }
    }
    if state.station_chat_center() {
        for (offset, row) in visible_rows.iter().enumerate() {
            finished::remember(
                state,
                row,
                scroll_usize + offset,
                layout.thread_area,
                layout.thread_area.y + offset as u16,
            );
        }
    }
    let selection = state
        .ui_selection
        .as_ref()
        .filter(|sel| sel.pane == UiSelectionPane::AgentConsole)
        .map(|sel| PaneSelection {
            anchor_line: sel.start_line,
            anchor_col: sel.start_col,
            end_line: sel.end_line,
            end_col: sel.end_col,
        });
    let visible = visible_thread_lines(&visible_rows, theme, scroll_usize, selection.as_ref());
    frame.render_widget(
        Paragraph::new(visible).style(Style::default().bg(theme.background)),
        layout.thread_area,
    );
    super::scroll_indicator::draw_border(
        frame,
        layout.thread_area,
        scroll_usize,
        max_scroll,
        theme,
    );

    let input_visible = layout
        .input_lines_all
        .iter()
        .skip(layout.input_window_start)
        .take(layout.input_inner_height)
        .cloned()
        .collect::<Vec<_>>();
    let input_len_chars = state.agents.chat_input.chars().count();
    let input_cursor = state.agents.chat_input_cursor.min(input_len_chars);
    let selection_range = state
        .agents
        .chat_input_selection_anchor
        .map(|anchor| anchor.min(input_len_chars))
        .and_then(|anchor| {
            if anchor == input_cursor {
                None
            } else {
                Some((anchor.min(input_cursor), anchor.max(input_cursor)))
            }
        });
    let (sel_start_line, sel_start_col, sel_end_line, sel_end_col) = selection_range
        .map(|(start, end)| {
            let wrap_width = layout.input_area.width.max(1) as usize;
            let (start_line, start_col) =
                chat_input_display_pos_for_char_idx(&state.agents.chat_input, wrap_width, start);
            let (end_line, end_col) =
                chat_input_display_pos_for_char_idx(&state.agents.chat_input, wrap_width, end);
            (start_line, start_col, end_line, end_col)
        })
        .unwrap_or((0, 0, 0, 0));
    let input_visible = input_visible
        .into_iter()
        .enumerate()
        .map(|(idx, text)| {
            if selection_range.is_none() {
                return Line::from(text);
            }
            let line_idx = layout.input_window_start.saturating_add(idx);
            if line_idx < sel_start_line || line_idx > sel_end_line {
                return Line::from(text);
            }
            let line_len = text.chars().count();
            let (sel_start, sel_end) = if sel_start_line == sel_end_line {
                (sel_start_col, sel_end_col)
            } else if line_idx == sel_start_line {
                (sel_start_col, line_len)
            } else if line_idx == sel_end_line {
                (0, sel_end_col)
            } else {
                (0, line_len)
            };
            let sel_start = sel_start.min(line_len);
            let sel_end = sel_end.min(line_len);
            highlight_plain_line(&text, sel_start, sel_end, theme.selection_bg)
        })
        .collect::<Vec<_>>();
    let input_max_row = layout.input_inner_height.saturating_sub(1);
    if layout.input_boxed {
        let switch = workspace_access::switch_rect(layout.input_chunk, state);
        let footer_width = layout
            .input_chunk
            .width
            .saturating_sub(2 + switch.map_or(0, |area| area.width));
        let queued_count = state
            .agents
            .selected_context_agent()
            .and_then(|agent_id| state.agents.agents_get(agent_id))
            .map(|agent| {
                let running = state.agents.active_turns.contains_key(&agent.id);
                agent.queue_len.saturating_sub(usize::from(running))
            })
            .unwrap_or(0);
        let queued_receipt = if queued_count > 0
            && state.station_chat_center()
            && crate::app::followup_mission(state, swarm).is_none()
        {
            queued_prompt_receipt(state, usize::from(footer_width))
        } else {
            None
        };
        let mut title_spans = Vec::new();
        let recipient = recipient_action(state, swarm, layout.input_chunk.width.saturating_sub(2));
        if let Some((label, hint)) = recipient {
            title_spans.push(Span::styled(
                label,
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
            ));
            title_spans.push(Span::styled(hint, Style::default().fg(theme.muted)));
        } else {
            title_spans.push(Span::styled(
                composer_title(
                    Some(swarm),
                    state.agents.swarm_draft_target.as_ref(),
                    crate::app::followup_mission(state, swarm),
                    if state.station_chat_center() {
                        crate::app::chat_recipient(state)
                    } else {
                        state.agents.selected_context_agent()
                    },
                    &state.agents.chat_input,
                    direct_chat(state.agents.selected_context_mission()),
                ),
                Style::default()
                    .fg(if focused {
                        theme.title_focused
                    } else {
                        theme.muted
                    })
                    .add_modifier(Modifier::BOLD),
            ));
        }
        let (swarm_template, swarm_mission) = crate::app::followup_mission(state, swarm)
            .or_else(|| state.agents.selected_context_mission())
            .and_then(|mid| swarm.conversation_labels(mid))
            .unwrap_or_else(|| {
                (
                    state.agents.swarm_default_template.trim(),
                    state.agents.swarm_default_mission.trim(),
                )
            });
        composer_badges(
            &mut title_spans,
            layout.input_chunk.width.saturating_sub(2),
            &state.agents.chat_input,
            swarm_template,
            swarm_mission,
            if queued_receipt.is_some() {
                0
            } else {
                queued_count
            },
            theme,
        );
        let input_block = Block::default()
            .borders(Borders::ALL)
            .title(Line::from(title_spans))
            .border_style(if focused {
                Style::default().fg(theme.border_focused)
            } else {
                Style::default().fg(theme.border)
            })
            .border_type(if focused {
                BorderType::Rounded
            } else {
                BorderType::Plain
            })
            .style(Style::default().bg(theme.background));
        let input_block = if recipient.is_some()
            && !state
                .agents
                .agents
                .iter()
                .any(|lane| crate::app::chat_lane_runnable(state, lane))
        {
            let setup = if footer_width >= 51 {
                " Set up Codex or Claude CLI · nit --agents all ."
            } else if footer_width >= 24 {
                " nit --agents codex . "
            } else {
                " Set up CLI "
            };
            input_block.title_bottom(Line::styled(setup, Style::default().fg(theme.muted)))
        } else if let Some(receipt) = queued_receipt {
            input_block.title_bottom(Line::styled(receipt, Style::default().fg(theme.accent)))
        } else if state.workspace_access.allows_edits(&state.workspace_root) && footer_width >= 17 {
            input_block.title_bottom(Line::styled(
                " Workspace edits ",
                Style::default().fg(theme.accent),
            ))
        } else {
            input_block
        };
        frame.render_widget(input_block, layout.input_chunk);
        super::scroll_indicator::draw_border(
            frame,
            layout.input_area,
            layout.input_window_start,
            layout
                .input_lines_all
                .len()
                .saturating_sub(layout.input_inner_height),
            theme,
        );
        if let Some(area) = switch {
            workspace_access::render_switch(frame, area, state, theme);
        }
    }
    render_input_text(
        frame,
        layout.input_area,
        input_visible,
        focused,
        state.agents.chat_input.is_empty(),
        theme,
    );

    if workspace_access::render(frame, inner, layout.input_chunk, state, theme) {
        return None;
    }
    if task_picker::render(
        frame,
        &layout,
        state.agents.swarm_draft_target.as_ref(),
        theme,
    ) {
        return None;
    }
    let menu = focused
        .then(|| crate::composer::menu(state, None, Some(swarm)))
        .flatten();
    if let Some(menu) = &menu {
        mentions::render(frame, &layout, menu, theme);
    }
    if focused {
        let cursor_visible_in_window = layout.cursor_line_all >= layout.input_window_start
            && layout.cursor_line_all
                < layout
                    .input_window_start
                    .saturating_add(layout.input_inner_height);
        if cursor_visible_in_window {
            let cursor_line_visible = layout
                .cursor_line_all
                .saturating_sub(layout.input_window_start);
            let max_col = layout.input_area.width.saturating_sub(1) as usize;
            let col = layout.cursor_col_all.min(max_col) as u16;
            let row = cursor_line_visible.min(input_max_row) as u16;
            return Some(ChatCursor {
                x: layout.input_area.x + col,
                y: layout.input_area.y + row,
            });
        }
    }
    None
}

pub(super) fn render_input_text(
    frame: &mut Frame,
    area: Rect,
    mut lines: Vec<Line<'static>>,
    focused: bool,
    show_placeholder: bool,
    theme: &Theme,
) {
    let dim = if focused { 75 } else { 85 };
    let mut bg = dim_bg_towards(theme.cursor_line_bg, theme.background, dim);
    if focused && bg == theme.selection_bg {
        bg = theme.cursor_line_bg;
    }
    if bg == theme.selection_bg {
        bg = theme.background;
    }
    if focused && show_placeholder {
        lines = vec![mentions::placeholder(area.width, theme)];
    }
    // Some terminals advance by the scalar widths of a joined emoji or
    // variation sequence. Ratatui sees a narrower grapheme and would skip
    // those extra cells on the next diff. Mark only the at-risk padding
    // with a different (invisible) foreground so it is erased on shrink.
    for line in &mut lines {
        if line.spans.iter().all(|span| span.content.is_ascii()) {
            continue;
        }
        let scalar_width = line
            .spans
            .iter()
            .flat_map(|span| span.content.chars())
            .filter_map(UnicodeWidthChar::width_cjk)
            .sum::<usize>();
        let extra = scalar_width
            .min(usize::from(area.width))
            .saturating_sub(line.width());
        if extra > 0 {
            let padding = if theme.foreground == Color::Reset {
                Color::Black
            } else {
                Color::Reset
            };
            line.push_span(Span::styled(
                " ".repeat(extra),
                Style::default().fg(padding),
            ));
        }
    }
    // Paragraph applies the background but leaves uncovered symbols intact.
    // Paint only the rows already measured for the caret and selection.
    frame.render_widget(Clear, area);
    frame.render_widget(
        Paragraph::new(lines).style(Style::default().fg(theme.foreground).bg(bg)),
        area,
    );
}

pub(super) fn compute_pane_layout(
    area: Rect,
    chat_input: &str,
    cursor_char_idx: usize,
) -> Option<ConsoleLayout> {
    if area.width < 4 || area.height < 3 {
        return None;
    }
    let inner = area;
    let input_boxed = inner.height >= 5 && inner.width >= 8;
    let input_wrap_width = if input_boxed {
        inner.width.saturating_sub(2) as usize
    } else {
        inner.width as usize
    };
    let cursor_char_idx = cursor_char_idx.min(chat_input.chars().count());
    let (input_lines_all, cursor_line_all, cursor_col_all) =
        wrap_input_with_cursor("", chat_input, cursor_char_idx, input_wrap_width);
    let input_inner_height = input_inner_height_for(inner, input_boxed, input_lines_all.len());
    let input_height = if input_boxed {
        input_inner_height + 2
    } else {
        input_inner_height
    };
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(input_height as u16),
        ])
        .split(inner);
    let input_chunk = chunks[2];
    let input_area = if input_boxed {
        Block::default().borders(Borders::ALL).inner(input_chunk)
    } else {
        input_chunk
    };
    let input_window_start = chat_input_window_start(
        CHAT_INPUT_SCROLL_AUTO,
        input_lines_all.len(),
        input_inner_height,
        cursor_line_all,
    );
    let thread_area = chunks[1];
    let hint_chunk = Rect::new(
        thread_area.x,
        thread_area.y + thread_area.height,
        thread_area.width,
        0,
    );
    Some(ConsoleLayout {
        thread_area,
        hint_chunk,
        input_chunk,
        input_area,
        input_boxed,
        input_lines_all,
        cursor_line_all,
        cursor_col_all,
        input_inner_height,
        input_window_start,
    })
}

/// Build a pane's chat-thread rows. When `suppress_artifacts` is true,
/// any `(see ARTIFACTS)` callouts are demoted to plain Agent rows with
/// the suffix stripped — used by multipane while the pane has not yet
/// dispatched a mission so a freshly-selected agent doesn't display a
/// dangling artifact link.
pub fn build_pane_thread_rows(
    state: &AppState,
    swarm: Option<&SwarmRuntime>,
    agent: Option<&str>,
    mission: Option<&str>,
    width: usize,
    suppress_artifacts: bool,
) -> Vec<ThreadRow> {
    build_pane_thread_rows_for_pane(
        state,
        swarm,
        None,
        agent,
        mission,
        width,
        suppress_artifacts,
    )
}

/// Pane-aware variant of [`build_pane_thread_rows`] used by multipane.
/// `pane_idx = Some(n)` enables defense-in-depth filtering on the
/// `Broadcast` channel and on agent_id ownership so messages destined
/// for another pane never render here, even if some upstream code path
/// forgets to scope them.
pub fn build_pane_thread_rows_for_pane(
    state: &AppState,
    swarm: Option<&SwarmRuntime>,
    pane_idx: Option<usize>,
    agent: Option<&str>,
    mission: Option<&str>,
    width: usize,
    suppress_artifacts: bool,
) -> Vec<ThreadRow> {
    let ordered = visible_messages_grouped_for_pane(state, pane_idx, mission, agent);
    let mut rows = Vec::new();
    for (idx, msg) in ordered.messages {
        rows.extend(format_indexed_message_rows(
            state,
            swarm,
            msg,
            width,
            (!suppress_artifacts).then_some(idx),
        ));
    }
    if suppress_artifacts {
        for row in &mut rows {
            if matches!(row.kind, ThreadRowKind::ArtifactLink) {
                row.text = row.text.replace(" (see ARTIFACTS)", "");
                row.kind = ThreadRowKind::Agent;
            }
        }
    }
    rows
}

/// Same as [`build_pane_thread_rows`] but interleaves the inline-breather
/// "Working..." status table after each user prompt and appends the
/// global swarm roster table when relevant. Mirrors what the standard
/// chat console does in [`render`] but bypasses `console_rows_cache`
/// (the cache key is `selected_context_agent`, shared across panes —
/// reading it would bleed one pane's rows into another).
///
/// Pane-scoping comes from the caller setting
/// `state.agents.selected_agent` / `selected_mission` to this pane's
/// values before invoking. `inline_breather_rows` and
/// `breather_rows_for_user_prompt` read those via `selected_context_*`,
/// so the resulting rows only contain pending lanes for this pane.
pub fn thread_text_area(area: Rect, state: &AppState) -> Option<Rect> {
    compute_console_layout(area, state).map(|layout| layout.thread_area)
}

/// Multipane analog of [`thread_text_area`]. Mirrors the pane-render
/// layout used by [`render_pane`] so a click handler can map a screen
/// coordinate back to a thread row index without duplicating the layout
/// arithmetic.
pub fn pane_thread_text_area(area: Rect, pane: &PaneSession) -> Option<Rect> {
    compute_pane_layout(area, &pane.chat_input, pane.chat_input_cursor)
        .map(|layout| layout.thread_area)
}

/// Multipane analog of [`chat_input_text_area`]. The returned rect is
/// the inner edit region of the pane's chat input (border-stripped when
/// the pane is wide/tall enough to show a boxed input).
pub fn pane_chat_input_text_area(area: Rect, pane: &PaneSession) -> Option<Rect> {
    compute_pane_layout(area, &pane.chat_input, pane.chat_input_cursor)
        .map(|layout| layout.input_area)
}

/// Multipane analog of [`map_chat_input_point_to_cursor`] — given a
/// click `(column, row)` inside the pane's chrome-stripped area, return
/// the character index into `pane.chat_input` the click corresponds to.
pub fn map_pane_chat_input_point_to_cursor(
    area: Rect,
    pane: &PaneSession,
    column: u16,
    row: u16,
    clamp: bool,
) -> Option<usize> {
    let layout = compute_pane_layout(area, &pane.chat_input, pane.chat_input_cursor)?;
    if !point_in_rect(column, row, layout.input_area) && !clamp {
        return None;
    }
    let total_lines = layout.input_lines_all.len();
    if total_lines == 0 {
        return Some(0);
    }
    let rel_row = if clamp {
        row.saturating_sub(layout.input_area.y)
            .min(layout.input_area.height.saturating_sub(1))
    } else {
        row.saturating_sub(layout.input_area.y)
    } as usize;
    let line_idx = layout
        .input_window_start
        .saturating_add(rel_row)
        .min(total_lines.saturating_sub(1));
    let rel_col = if clamp {
        column
            .saturating_sub(layout.input_area.x)
            .min(layout.input_area.width.saturating_sub(1))
    } else {
        column.saturating_sub(layout.input_area.x)
    } as usize;
    let max_col = UnicodeWidthStr::width(layout.input_lines_all[line_idx].as_str());
    let visual_col = rel_col.min(max_col);
    Some(chat_input_char_index_for_display_pos(
        &pane.chat_input,
        layout.input_area.width as usize,
        line_idx,
        visual_col,
    ))
}

pub fn chat_input_text_area(area: Rect, state: &AppState) -> Option<Rect> {
    compute_console_layout(area, state).map(|layout| layout.input_area)
}

pub fn chat_input_scroll_metrics(area: Rect, state: &AppState) -> Option<ChatInputScrollMetrics> {
    scroll_areas(area, state).map(|(_, input)| input)
}

/// Measure a potentially long multiline draft just once per wheel event.
pub(crate) fn scroll_areas(area: Rect, state: &AppState) -> Option<(Rect, ChatInputScrollMetrics)> {
    let layout = compute_console_layout(area, state)?;
    let total_lines = layout.input_lines_all.len();
    let max_scroll = total_lines.saturating_sub(layout.input_inner_height);
    Some((
        layout.thread_area,
        ChatInputScrollMetrics {
            area: layout.input_area,
            window_start: layout.input_window_start.min(max_scroll),
            visible_height: layout.input_inner_height,
            max_scroll,
            total_lines,
        },
    ))
}

pub fn map_chat_input_point_to_cursor(
    area: Rect,
    state: &AppState,
    column: u16,
    row: u16,
    clamp: bool,
) -> Option<usize> {
    let layout = compute_console_layout(area, state)?;
    if !point_in_rect(column, row, layout.input_area) && !clamp {
        return None;
    }
    let total_lines = layout.input_lines_all.len();
    if total_lines == 0 {
        return Some(0);
    }
    let rel_row = if clamp {
        row.saturating_sub(layout.input_area.y)
            .min(layout.input_area.height.saturating_sub(1))
    } else {
        row.saturating_sub(layout.input_area.y)
    } as usize;
    let line_idx = layout
        .input_window_start
        .saturating_add(rel_row)
        .min(total_lines.saturating_sub(1));
    let rel_col = if clamp {
        column
            .saturating_sub(layout.input_area.x)
            .min(layout.input_area.width.saturating_sub(1))
    } else {
        column.saturating_sub(layout.input_area.x)
    } as usize;
    let max_col = UnicodeWidthStr::width(layout.input_lines_all[line_idx].as_str());
    let visual_col = rel_col.min(max_col);
    Some(chat_input_char_index_for_display_pos(
        &state.agents.chat_input,
        layout.input_area.width as usize,
        line_idx,
        visual_col,
    ))
}

pub fn thread_lines_for_selection(state: &AppState, width: usize) -> Vec<String> {
    thread_rows(state, None, width.max(1), pulse_on(state))
        .into_iter()
        .map(|row| row.text)
        .collect()
}

pub fn thread_lines_for_selection_with_swarm(
    state: &AppState,
    swarm: &SwarmRuntime,
    width: usize,
) -> Vec<String> {
    thread_rows(state, Some(swarm), width.max(1), pulse_on(state))
        .into_iter()
        .map(|row| row.text)
        .collect()
}

pub(crate) fn toggle_updates(state: &mut AppState, first: usize) {
    let cache = &mut state.agents.console_rows_cache;
    cache.expanded_updates = (cache.expanded_updates != Some(first)).then_some(first);
    page_updates(state, None);
}

pub(crate) fn page_updates(state: &mut AppState, page: Option<nit_core::state::UpdatePage>) {
    let cache = &mut state.agents.console_rows_cache;
    cache.update_page = page;
    cache.key = None;
    cache.hold_scroll_on_refresh = true;
    cache.clear_buttons();
    state.ui_selection = None;
}

pub(crate) fn console_action_at(state: &AppState, column: u16, row: u16) -> Option<ConsoleAction> {
    if !state.station_chat_center()
        || state.station_center_tab() != nit_core::StationCenterTab::Chat
    {
        return None;
    }
    state.agents.console_rows_cache.button_at(column, row)
}

pub fn artifact_message_index_for_line(
    state: &AppState,
    width: usize,
    line_idx: usize,
) -> Option<usize> {
    artifact_message_index_for_line_with_swarm(state, None, width, line_idx)
}

pub fn artifact_message_index_for_line_with_swarm(
    state: &AppState,
    swarm: Option<&SwarmRuntime>,
    width: usize,
    line_idx: usize,
) -> Option<usize> {
    artifact_message_index_for_line_with_pane(state, swarm, None, width, line_idx)
}

/// Pane-aware variant of [`artifact_message_index_for_line_with_swarm`].
/// In multipane mode the renderer drops messages whose author belongs to
/// a different pane (`message_matches_pane`) — without the same filter
/// here, the resolver iterates extra messages and `row_cursor` drifts
/// off by the count of those extras. Symptom: clicking the
/// `(see ARTIFACTS)` link does nothing once an inline breather (e.g.
/// active shadow run) shifts subsequent rows. Pass `Some(pane_idx)` to
/// keep the resolver and renderer in lockstep; `None` is the legacy
/// single-pane behaviour.
pub fn artifact_message_index_for_line_with_pane(
    state: &AppState,
    swarm: Option<&SwarmRuntime>,
    pane_idx: Option<usize>,
    width: usize,
    line_idx: usize,
) -> Option<usize> {
    if state.station_chat_center() && pane_idx.is_none() {
        return state.agents.console_rows_cache.button_on_line(line_idx);
    }

    let width = width.max(1);
    let mission = state.agents.selected_context_mission();
    let agent = state.agents.selected_context_agent();

    // Must iterate messages in the same grouped order as the renderer so
    // that `line_idx` (which comes from the rendered output) lines up
    // with our row count.
    let ordered = visible_messages_grouped_for_pane(state, pane_idx, mission, agent);

    let pending = pending_by_message(state, swarm, &ordered.anchors);

    let mut row_cursor = 0usize;
    for (msg_idx, msg) in ordered.messages {
        let rows = format_indexed_message_rows(state, swarm, msg, width, Some(msg_idx));
        if let Some(row) = line_idx
            .checked_sub(row_cursor)
            .and_then(|offset| rows.get(offset))
        {
            return match row.kind {
                ThreadRowKind::FinishedBand { artifact, .. } => artifact,
                ThreadRowKind::ArtifactLink => Some(msg_idx),
                _ => None,
            };
        }
        row_cursor = row_cursor.saturating_add(rows.len());

        if let Some(agent_ids) = pending.get(&msg_idx) {
            let breather = breather::inline_breather_rows(
                state,
                agent_ids,
                false,
                width,
                msg.mission_id.as_deref(),
            );
            row_cursor = row_cursor.saturating_add(breather.len());
        }
    }
    None
}

type SteerAnchors = std::collections::HashMap<usize, std::collections::HashMap<String, usize>>;

/// Share placement across cached chat, individual panes and artifact hit testing.
fn pending_by_message(
    state: &AppState,
    swarm: Option<&SwarmRuntime>,
    anchors: &SteerAnchors,
) -> std::collections::HashMap<usize, Vec<String>> {
    let mut pending: std::collections::HashMap<usize, Vec<String>> =
        std::collections::HashMap::new();
    // Build the index once, and only when a prompt lacks a running turn.
    let mut queued = None;
    for (agent_id, &prompt_idx) in state
        .agents
        .codex_turn_prompt_idx
        .iter()
        .chain(state.agents.claude_turn_prompt_idx.iter())
    {
        // Keep follow-up planning and worker turns together in the live
        // mission roster, even when they have an individual prompt anchor.
        if state
            .agents
            .messages
            .get(prompt_idx)
            .and_then(|msg| msg.mission_id.as_deref())
            .is_some_and(|mid| swarm.is_some_and(|runtime| runtime.is_active_mission(mid)))
        {
            continue;
        }
        let is_active = state.agents.active_turns.contains_key(agent_id)
            || queued
                .get_or_insert_with(|| {
                    breather::queued_turns(state)
                        .map(|(id, _)| id)
                        .collect::<std::collections::HashSet<_>>()
                })
                .contains(agent_id.as_str());
        if is_active {
            let anchor = anchors
                .get(&prompt_idx)
                .and_then(|lanes| lanes.get(agent_id))
                .copied()
                .unwrap_or(prompt_idx);
            pending.entry(anchor).or_default().push(agent_id.clone());
        }
    }

    pending
}

type Inserts = Vec<(usize, Vec<ThreadRow>)>;

fn expanded_heading(history: &AgentConsoleRowsCache, inserts: &Inserts) -> Option<usize> {
    let group = history.expanded_updates?;
    let index = history.rows.iter().rposition(
        |row| matches!(row.kind, ThreadRowKind::TeamUpdates { first, .. } if first == group),
    )?;
    let above: usize = inserts
        .iter()
        .take_while(|(pos, _)| *pos <= index)
        .map(|(_, rows)| rows.len())
        .sum();
    Some(index + above)
}

fn live_rows(
    state: &AppState,
    swarm: Option<&SwarmRuntime>,
    thread_width: usize,
    pulse_on: bool,
    history: &AgentConsoleRowsCache,
) -> Inserts {
    let mut inserts = Vec::new();
    let pending = pending_by_message(state, swarm, &history.steer_anchors);
    let mut inline_shown = std::collections::HashSet::<&str>::new();
    if !pending.is_empty() {
        for &(pos, msg_idx) in &history.breather_slots {
            if let Some(ids) = pending.get(&msg_idx) {
                inserts.push((
                    pos,
                    breather::inline_breather_rows(
                        state,
                        ids,
                        pulse_on,
                        thread_width,
                        state.agents.messages[msg_idx].mission_id.as_deref(),
                    ),
                ));
                inline_shown.extend(ids.iter().map(String::as_str));
            }
        }
    }
    // Global breather for agents not shown inline (swarm, legacy, etc.).
    let any_remaining = state
        .agents
        .active_turns
        .keys()
        .chain(state.agents.queued_codex_turns.iter().map(|t| &t.agent_id))
        .chain(state.agents.queued_claude_turns.iter().map(|t| &t.agent_id))
        .any(|id| !inline_shown.contains(id.as_str()));
    let mission_ctx = state.agents.selected_context_mission();
    let has_swarm_context =
        mission_ctx.is_some_and(|mid| state.agents.missions.iter().any(|m| m.id == mid && m.swarm));
    if any_remaining || (has_swarm_context && inline_shown.is_empty()) {
        inserts.push((
            history.rows.len(),
            breather::breather_rows_for_user_prompt(
                state,
                swarm,
                pulse_on,
                thread_width,
                false,
                &inline_shown,
            ),
        ));
    }

    // Workspace-wide genome scan indicator. Renders one row at the bottom of
    // the console whenever the background scan has evaluations in flight
    // (pending or dispatched). Total=0 is treated as idle so the indicator
    // never flickers on workspaces with no source files.
    if let Some((done, total)) = state.agents.workspace_scan_progress {
        if total > 0 {
            inserts.push((
                history.rows.len(),
                vec![ThreadRow {
                    text: format!("Evaluating genome: {done}/{total} files"),
                    kind: ThreadRowKind::Breather,
                }],
            ));
        }
    }

    inserts
}

// An animation tick should cost one screen of text, even after a long session.
// Slots are in history order, and multiple live blocks can share one slot.
fn window(
    history: &[ThreadRow],
    inserts: &Inserts,
    mut skip: usize,
    height: usize,
) -> Vec<ThreadRow> {
    let mut visible = Vec::new();
    let mut append = |rows: &[ThreadRow]| {
        let take = height.saturating_sub(visible.len());
        visible.extend(rows.iter().skip(skip).take(take).cloned());
        skip = skip.saturating_sub(rows.len());
    };
    let mut previous = 0;
    for (pos, rows) in inserts {
        append(&history[previous..*pos]);
        append(rows);
        previous = *pos;
    }
    append(&history[previous..]);
    visible
}

pub(crate) fn history_is_current(state: &AppState, width: usize) -> bool {
    let width = width.max(1);
    let mission_ref = state.agents.selected_context_mission();
    let agent_ref = if mission_ref.is_some() {
        None
    } else {
        state.agents.selected_context_agent()
    };
    let messages_len = state.agents.messages.len();

    state
        .agents
        .console_rows_cache
        .key
        .as_ref()
        .is_some_and(|key| {
            key.width == width
                && key.messages_len == messages_len
                && key.mission.as_deref() == mission_ref
                && key.agent.as_deref() == agent_ref
        })
}

fn refresh_thread_rows_cache(state: &mut AppState, swarm: Option<&SwarmRuntime>, width: usize) {
    if !history_is_current(state, width) {
        state.agents.console_rows_cache = build_history(state, swarm, width);
    }
}

fn build_history(
    state: &AppState,
    swarm: Option<&SwarmRuntime>,
    width: usize,
) -> AgentConsoleRowsCache {
    let width = width.max(1);
    let mission_ref = state.agents.selected_context_mission();
    let agent_ref = if mission_ref.is_some() {
        None
    } else {
        state.agents.selected_context_agent()
    };
    let messages_len = state.agents.messages.len();

    let mut history = AgentConsoleRowsCache::default();
    let ordered = visible_messages_grouped_for_pane(state, None, mission_ref, agent_ref);
    history.steer_anchors = ordered.anchors;
    let mut messages = ordered.messages.as_slice();
    while let Some(&(msg_idx, msg)) = messages.first() {
        // Space belongs between turns. A final spacer can consume an
        // entire one-line viewport and hide the actual answer.
        if state.station_chat_center()
            && history.rows.last().is_some_and(|r| {
                matches!(
                    r.kind,
                    ThreadRowKind::Reply { .. } | ThreadRowKind::StatusSubRow
                )
            })
        {
            history.rows.push(ThreadRow {
                text: String::new(),
                kind: ThreadRowKind::Agent,
            });
        }
        history.last_message_was_user = msg.agent_id.is_none();
        if finished::work_kind(state, msg).is_some() {
            // Never fold across a prompt, a failure, or a mission boundary.
            let count = 1 + messages[1..]
                .iter()
                .take_while(|(_, other)| {
                    other.mission_id == msg.mission_id
                        && other.prompt_msg_idx == msg.prompt_msg_idx
                        && finished::work_kind(state, other).is_some()
                })
                .count();
            updates::append(&mut history, state, &messages[..count], width);
            messages = &messages[count..];
            continue;
        }
        messages = &messages[1..];
        history.rows.extend(format_indexed_message_rows(
            state,
            swarm,
            msg,
            width,
            Some(msg_idx),
        ));
        if msg.agent_id.is_none() || msg.kind.as_deref() == Some("followup-history") {
            history.breather_slots.push((history.rows.len(), msg_idx));
        }
    }
    let key = AgentConsoleRowsCacheKey {
        width,
        mission: mission_ref.map(str::to_string),
        agent: agent_ref.map(str::to_string),
        messages_len,
        event_epoch: state.agents.event_epoch,
    };
    history.key = Some(key);
    history
}

fn compute_console_layout(area: Rect, state: &AppState) -> Option<ConsoleLayout> {
    let inner = Block::default().borders(Borders::ALL).inner(area);
    if inner.width < 4 || inner.height < 3 {
        return None;
    }
    let input_boxed = inner.height >= 5 && inner.width >= 8;
    let input_wrap_width = if input_boxed {
        inner.width.saturating_sub(2) as usize
    } else {
        inner.width as usize
    };
    let cursor_char_idx = state
        .agents
        .chat_input_cursor
        .min(state.agents.chat_input.chars().count());
    let (input_lines_all, cursor_line_all, cursor_col_all) = wrap_input_with_cursor(
        "",
        &state.agents.chat_input,
        cursor_char_idx,
        input_wrap_width,
    );
    let desired_rows = if state.station_chat_center() {
        let cap = usize::from(inner.height / 3).clamp(1, 8);
        input_lines_all.len().min(cap)
    } else {
        input_lines_all.len()
    };
    let input_inner_height = input_inner_height_for(inner, input_boxed, desired_rows);
    let input_height = if input_boxed {
        input_inner_height + 2
    } else {
        input_inner_height
    };
    // Reserve one row above the input for the hint strip when the
    // pane has at least a few rows of thread area to spare. Below that
    // threshold (very short windows, popups), drop the hint so the
    // thread itself stays visible.
    let want_hint = inner.height as usize >= input_height + 4;
    let hint_height = if want_hint { 1u16 } else { 0u16 };
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(hint_height),
            Constraint::Length(input_height as u16),
        ])
        .split(inner);
    let input_area = if input_boxed {
        Block::default().borders(Borders::ALL).inner(chunks[3])
    } else {
        chunks[3]
    };
    let input_window_start = chat_input_window_start(
        state.agents.chat_input_scroll,
        input_lines_all.len(),
        input_inner_height,
        cursor_line_all,
    );
    Some(ConsoleLayout {
        thread_area: chunks[1],
        hint_chunk: chunks[2],
        input_chunk: chunks[3],
        input_area,
        input_boxed,
        input_lines_all,
        cursor_line_all,
        cursor_col_all,
        input_inner_height,
        input_window_start,
    })
}

fn input_inner_height_for(inner: Rect, input_boxed: bool, input_lines_len: usize) -> usize {
    let input_lines_len = input_lines_len.max(1);
    if input_boxed {
        // Reserve one line for context and at least one for transcript.
        let max_inner_by_layout = inner.height.saturating_sub(4).max(1) as usize;
        let cap = CHAT_INPUT_MAX_INNER_LINES.min(max_inner_by_layout);
        input_lines_len.min(cap).max(1)
    } else {
        let max_inner_by_layout = inner.height.saturating_sub(2).max(1) as usize;
        let cap = CHAT_INPUT_MAX_INNER_LINES_COMPACT.min(max_inner_by_layout);
        input_lines_len.min(cap).max(1)
    }
}

pub(crate) fn chat_input_window_start(
    scroll: usize,
    total_lines: usize,
    visible_height: usize,
    cursor_line: usize,
) -> usize {
    let max_scroll = total_lines.saturating_sub(visible_height.max(1));
    if scroll == CHAT_INPUT_SCROLL_AUTO {
        cursor_line
            .saturating_sub(visible_height.saturating_sub(1))
            .min(max_scroll)
    } else {
        scroll.min(max_scroll)
    }
}

fn point_in_rect(x: u16, y: u16, rect: Rect) -> bool {
    x >= rect.x
        && x < rect.x.saturating_add(rect.width)
        && y >= rect.y
        && y < rect.y.saturating_add(rect.height)
}

/// A grapheme starts at a terminal cell and spans one or more source
/// characters. The highlight code counts characters after expanding tabs.
#[derive(Default, Clone, Copy)]
struct InputPosition {
    line: usize,
    cell: usize,
    source: usize,
    displayed: usize,
}

fn input_positions(input: &str, width: usize) -> impl Iterator<Item = (InputPosition, &str)> {
    let width = width.max(1);
    let mut pos = InputPosition::default();
    input
        .graphemes(true)
        .chain(std::iter::once(""))
        .map(move |g| {
            let newline = matches!(g, "\r" | "\n" | "\r\n");
            let tab = g == "\t";
            let mut cells = if tab {
                next_tab_width(pos.cell, width)
            } else {
                g.width()
            };
            // The end marker needs a cell for the caret even on a full row.
            // A hard newline already advances the row on its own.
            let required = if g.is_empty() { 1 } else { cells };
            if !newline && pos.cell > 0 && pos.cell + required > width {
                pos.line += 1;
                pos.cell = 0;
                pos.displayed = 0;
                if tab {
                    cells = next_tab_width(0, width);
                }
            }
            let start = pos;
            let chars = g.chars().count();
            pos.source += chars;
            if newline {
                pos.line += 1;
                pos.cell = 0;
                pos.displayed = 0;
            } else {
                pos.cell += cells;
                pos.displayed += if tab { cells } else { chars };
            }
            (start, g)
        })
}

pub fn chat_input_char_index_for_display_pos(
    input: &str,
    width: usize,
    target_line: usize,
    target_col: usize,
) -> usize {
    input_positions(input, width)
        .find(|(pos, _)| (pos.line, pos.cell) >= (target_line, target_col))
        .map_or_else(|| input.chars().count(), |(pos, _)| pos.source)
}

pub(crate) fn chat_input_display_pos_for_char_idx(
    input: &str,
    width: usize,
    target_char_idx: usize,
) -> (usize, usize) {
    let mut last = (0, 0);
    for (pos, _) in input_positions(input, width) {
        last = (pos.line, pos.displayed);
        if pos.source >= target_char_idx {
            break;
        }
    }
    last
}

/// Clamp selection to the copyable text in both chat layouts.
fn visible_thread_lines(
    rows: &[ThreadRow],
    theme: &Theme,
    scroll: usize,
    selection: Option<&PaneSelection>,
) -> Vec<Line<'static>> {
    let visible = thread_lines(rows, theme);
    let Some(sel) = selection else {
        return visible;
    };
    let (start_line, start_col, end_line, end_col) =
        if (sel.anchor_line, sel.anchor_col) <= (sel.end_line, sel.end_col) {
            (sel.anchor_line, sel.anchor_col, sel.end_line, sel.end_col)
        } else {
            (sel.end_line, sel.end_col, sel.anchor_line, sel.anchor_col)
        };
    visible
        .into_iter()
        .zip(rows)
        .enumerate()
        .map(|(visible_idx, (styled_line, row))| {
            let line_idx = scroll.saturating_add(visible_idx);
            if line_idx < start_line || line_idx > end_line {
                return styled_line;
            }
            let line_len = row.text.chars().count();
            let (sel_start, sel_end) = if start_line == end_line {
                (start_col, end_col)
            } else if line_idx == start_line {
                (start_col, line_len)
            } else if line_idx == end_line {
                (0, end_col)
            } else {
                (0, line_len)
            };
            let sel_start = sel_start.min(line_len);
            let sel_end = sel_end.min(line_len);
            if sel_start >= sel_end {
                return styled_line;
            }
            super::text_selection::highlight_line(
                styled_line,
                sel_start,
                sel_end,
                theme.selection_bg,
            )
        })
        .collect()
}

pub(crate) fn highlight_plain_line(
    text: &str,
    sel_start: usize,
    sel_end: usize,
    selection_bg: Color,
) -> Line<'static> {
    if sel_start >= sel_end {
        return Line::from(text.to_string());
    }
    let (left, rest) = split_at_char(text, sel_start);
    let (mid, right) = split_at_char(&rest, sel_end.saturating_sub(sel_start));
    let mut spans = Vec::new();
    if !left.is_empty() {
        spans.push(Span::raw(left));
    }
    if !mid.is_empty() {
        spans.push(Span::styled(mid, Style::default().bg(selection_bg)));
    }
    if !right.is_empty() {
        spans.push(Span::raw(right));
    }
    Line::from(spans)
}

fn split_at_char(input: &str, idx: usize) -> (String, String) {
    if idx == 0 {
        return ("".into(), input.to_string());
    }
    for (count, (byte_idx, _)) in input.char_indices().enumerate() {
        if count == idx {
            return (input[..byte_idx].to_string(), input[byte_idx..].to_string());
        }
    }
    (input.to_string(), "".into())
}

pub(crate) fn wrap_input_with_cursor(
    prefix: &str,
    input: &str,
    cursor_char_idx: usize,
    width: usize,
) -> (Vec<String>, usize, usize) {
    let cursor = prefix.chars().count().saturating_add(cursor_char_idx);
    let joined;
    let text = if prefix.is_empty() {
        input
    } else {
        joined = format!("{prefix}{input}");
        &joined
    };
    let mut lines = vec![String::new()];
    let mut caret = None;
    let mut end = (0, 0);
    for (pos, g) in input_positions(text, width) {
        if lines.len() <= pos.line {
            lines.push(String::new());
        }
        end = (pos.line, pos.cell);
        if caret.is_none() && pos.source >= cursor {
            caret = Some(end);
        }
        match g {
            "\n" | "\r" | "\r\n" => {}
            "\t" => lines[pos.line].push_str(&" ".repeat(next_tab_width(pos.cell, width))),
            _ => lines[pos.line].push_str(g),
        }
    }
    let (line, col) = caret.unwrap_or(end);
    (lines, line, col)
}

fn next_tab_width(col: usize, width: usize) -> usize {
    let width = width.max(1);
    let to_stop = TAB_STOP - (col % TAB_STOP);
    to_stop.max(1).min(width)
}

pub(super) fn thread_lines<'a>(
    rows: impl IntoIterator<Item = &'a ThreadRow>,
    theme: &Theme,
) -> Vec<Line<'static>> {
    rows.into_iter()
        .map(|row| match row.kind {
            ThreadRowKind::User => user_line_with_prompt_bg(&row.text, theme),
            ThreadRowKind::Agent => agent_line_with_accent_ecg(&row.text, theme),
            ThreadRowKind::FinishedBand {
                artifact,
                label_end,
            } => finished::line(&row.text, label_end, artifact.is_some(), theme),
            ThreadRowKind::TeamUpdates { .. } => updates::line(row, theme),
            ThreadRowKind::LiveDetail => Line::styled(row.text.clone(), theme.status_idle_style()),
            ThreadRowKind::Reply { ref spans } => finished::body_line(&row.text, spans, theme),
            ThreadRowKind::Progress {
                body_start,
                frame_width,
                ..
            } => progress::line(&row.text, body_start, frame_width, false, theme),
            ThreadRowKind::ProgressDetail {
                body_start,
                frame_width,
            } => progress::line(&row.text, body_start, frame_width, true, theme),
            ThreadRowKind::ProgressBottom { width } => Line::styled(
                format!("╰{}╯", "─".repeat(usize::from(width) - 2)),
                progress::edge(theme),
            ),
            ThreadRowKind::ArtifactLink => artifact_link_line(&row.text, theme),
            ThreadRowKind::Breather => breather_line(&row.text, theme),
            ThreadRowKind::LiveTurn {
                marker_end,
                title_end,
                warning,
                frame_clock,
            } => {
                let color = if warning { theme.warning } else { theme.accent };
                let status = if warning {
                    theme.status_warn_style()
                } else {
                    theme.status_idle_style()
                };
                if let Some(clock) = frame_clock {
                    let (label, elapsed) = row.text.split_at(clock.get());
                    let task = label[title_end..].trim_end_matches(' ');
                    let gap = label.len() - title_end - task.len();
                    let edge = progress::edge(theme);
                    return Line::from(vec![
                        Span::styled("╭─", edge),
                        Span::styled(
                            row.text[2..marker_end].to_owned(),
                            Style::default().fg(color),
                        ),
                        Span::styled(
                            row.text[marker_end..title_end].to_owned(),
                            Style::default().fg(theme.foreground),
                        ),
                        Span::styled(task.to_owned(), status),
                        Span::styled(format!(" {} ", "─".repeat(gap.saturating_sub(2))), edge),
                        Span::styled(elapsed.to_owned(), status),
                        Span::styled("  ─╮", edge),
                    ]);
                }
                Line::from(vec![
                    Span::styled(
                        row.text[..marker_end].to_owned(),
                        Style::default().fg(color),
                    ),
                    Span::styled(
                        row.text[marker_end..title_end].to_owned(),
                        Style::default().fg(theme.foreground),
                    ),
                    Span::styled(row.text[title_end..].to_owned(), status),
                ])
            }
            ThreadRowKind::StatusHeader | ThreadRowKind::StatusSubRow => {
                muted_status_line(&row.text, theme)
            }
            ThreadRowKind::StatusRow => status_row_line(&row.text, theme),
        })
        .collect()
}

fn breather_line(text: &str, theme: &Theme) -> Line<'static> {
    let indent = text.len() - text.trim_start().len();
    let end = text[indent..].find(' ').map_or(text.len(), |i| indent + i);
    let (pulse, rest) = text.split_at(end);
    let bar = rest.find(['━', '─']).unwrap_or(rest.len());
    let (title, track) = rest.split_at(bar);
    let filled = track.len() - track.trim_start_matches('━').len();
    Line::from(vec![
        Span::styled(pulse.to_owned(), Style::default().fg(theme.accent)),
        Span::styled(
            title.to_owned(),
            Style::default()
                .fg(theme.foreground)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            track[..filled].to_owned(),
            Style::default().fg(theme.accent),
        ),
        Span::styled(track[filled..].to_owned(), theme.status_idle_style()),
    ])
}

fn agent_line_with_accent_ecg(text: &str, theme: &Theme) -> Line<'static> {
    let mut spans = Vec::new();
    // Keep agent output distinct from user bubbles, but don't over-dim (hard to read in many
    // terminals). Use a brighter cyan tone from the theme.
    let agent_style = Style::default().fg(theme.title);
    let badge_style = Style::default()
        .fg(theme.warning)
        .add_modifier(Modifier::BOLD);

    let leading_spaces = text.bytes().take_while(|b| *b == b' ').count();
    if leading_spaces > 0 {
        spans.push(Span::styled(" ".repeat(leading_spaces), agent_style));
    }
    let body = text[leading_spaces..].to_string();
    let mut parts = body.splitn(2, ' ');
    let first = parts.next().unwrap_or_default();
    let rest = parts.next().unwrap_or_default();
    if looks_like_ecg(first) {
        spans.push(Span::styled(
            first.to_string(),
            Style::default()
                .fg(theme.accent)
                .add_modifier(Modifier::BOLD),
        ));
        if rest.is_empty() {
            return Line::from(spans);
        }

        // Highlight the agent/model badge (e.g. "[gpt-5.3-codex]") in orange so it's easy to
        // spot who spoke. Keep the surrounding text cyan so headers remain scannable.
        let rest = format!(" {rest}");
        let badge_start = rest.find('[');
        let badge_end =
            badge_start.and_then(|start| rest[start..].find(']').map(|rel| start + rel + 1));
        if let (Some(start), Some(end)) = (badge_start, badge_end) {
            let pre = rest[..start].to_string();
            let badge = rest[start..end].to_string();
            let post = rest[end..].to_string();
            if !pre.is_empty() {
                push_agent_text_with_inline_highlights(&mut spans, &pre, agent_style, theme);
            }
            spans.push(Span::styled(badge, badge_style));
            if !post.is_empty() {
                push_agent_text_with_inline_highlights(&mut spans, &post, agent_style, theme);
            }
        } else {
            push_agent_text_with_inline_highlights(&mut spans, &rest, agent_style, theme);
        }
    } else if first.starts_with('[') && first.ends_with(']') {
        spans.push(Span::styled(first.to_string(), badge_style));
        if rest.is_empty() {
            return Line::from(spans);
        }
        let rest = format!(" {rest}");
        push_agent_text_with_inline_highlights(&mut spans, &rest, agent_style, theme);
    } else {
        push_agent_text_with_inline_highlights(&mut spans, &body, agent_style, theme);
    }
    Line::from(spans)
}

fn artifact_link_line(text: &str, theme: &Theme) -> Line<'static> {
    let leading_spaces = text.bytes().take_while(|b| *b == b' ').count();
    let body = &text[leading_spaces..];
    let prompt_bg = user_prompt_bg(theme);
    let body_style = Style::default()
        .fg(theme.foreground)
        .bg(prompt_bg)
        .add_modifier(Modifier::BOLD);
    let accent_style = Style::default()
        .fg(theme.background)
        .bg(theme.title_focused)
        .add_modifier(Modifier::BOLD);

    let mut spans = Vec::new();
    if leading_spaces > 0 {
        spans.push(Span::styled(" ".repeat(leading_spaces), body_style));
    }
    if let Some(start) = body.find("ARTIFACTS") {
        let end = start + "ARTIFACTS".len();
        if start > 0 {
            spans.push(Span::styled(body[..start].to_string(), body_style));
        }
        spans.push(Span::styled(body[start..end].to_string(), accent_style));
        if end < body.len() {
            spans.push(Span::styled(body[end..].to_string(), body_style));
        }
    } else {
        spans.push(Span::styled(body.to_string(), body_style));
    }

    Line::from(spans)
}

fn push_agent_text_with_inline_highlights(
    spans: &mut Vec<Span<'static>>,
    text: &str,
    base: Style,
    theme: &Theme,
) {
    if text.is_empty() {
        return;
    }
    // Avoid confusing the inline-code highlighter with fenced code blocks.
    if text.trim_start().starts_with("```") {
        spans.push(Span::styled(text.to_string(), theme.status_idle_style()));
        return;
    }
    if !text.contains('`') {
        push_agent_plain_text_with_token_highlights(spans, text, base, theme);
        return;
    }

    let tick_style = theme.status_idle_style();
    let mut remaining = text;
    while let Some(start) = remaining.find('`') {
        let (before, after_tick) = remaining.split_at(start);
        if !before.is_empty() {
            push_agent_plain_text_with_token_highlights(spans, before, base, theme);
        }

        // `after_tick` begins with '`'
        let after_tick = &after_tick[1..];
        let Some(end) = after_tick.find('`') else {
            spans.push(Span::styled("`".to_string(), tick_style));
            push_agent_plain_text_with_token_highlights(spans, after_tick, base, theme);
            return;
        };

        let code = &after_tick[..end];
        let after = &after_tick[end + 1..];
        spans.push(Span::styled("`".to_string(), tick_style));
        spans.push(Span::styled(
            code.to_string(),
            inline_code_style(code, theme),
        ));
        spans.push(Span::styled("`".to_string(), tick_style));
        remaining = after;
    }
    if !remaining.is_empty() {
        push_agent_plain_text_with_token_highlights(spans, remaining, base, theme);
    }
}

fn push_agent_plain_text_with_token_highlights(
    spans: &mut Vec<Span<'static>>,
    text: &str,
    base: Style,
    theme: &Theme,
) {
    if text.is_empty() {
        return;
    }
    if push_verify_result_with_token_highlights(spans, text, base, theme) {
        return;
    }
    push_agent_plain_text_with_token_highlights_inner(spans, text, base, theme);
}

fn push_verify_result_with_token_highlights(
    spans: &mut Vec<Span<'static>>,
    text: &str,
    base: Style,
    theme: &Theme,
) -> bool {
    const VERIFY_PREFIX: &str = "VERIFY result:";
    let Some(prefix_pos) = text.find(VERIFY_PREFIX) else {
        return false;
    };

    let after_prefix = &text[prefix_pos + VERIFY_PREFIX.len()..];
    let Some((rel_start, _)) = after_prefix
        .char_indices()
        .find(|(_, ch)| !ch.is_whitespace())
    else {
        return false;
    };
    let outcome_start = prefix_pos + VERIFY_PREFIX.len() + rel_start;

    let mut outcome_end = outcome_start;
    for (idx, ch) in text[outcome_start..].char_indices() {
        if !ch.is_ascii_alphabetic() {
            break;
        }
        outcome_end = outcome_start + idx + ch.len_utf8();
    }
    if outcome_end == outcome_start {
        return false;
    }

    let before = &text[..outcome_start];
    let outcome = &text[outcome_start..outcome_end];
    let after = &text[outcome_end..];

    push_agent_plain_text_with_token_highlights_inner(spans, before, base, theme);
    spans.push(Span::styled(
        outcome.to_string(),
        verify_outcome_style(outcome, theme),
    ));
    push_agent_plain_text_with_token_highlights_inner(spans, after, base, theme);
    true
}

fn verify_outcome_style(outcome: &str, theme: &Theme) -> Style {
    let upper = outcome.trim().to_ascii_uppercase();
    let color = if matches!(upper.as_str(), "PASS" | "SUCCESS") {
        theme.success
    } else if matches!(upper.as_str(), "FAIL" | "FAILED") {
        theme.error
    } else {
        theme.warning
    };
    Style::default().fg(color).add_modifier(Modifier::BOLD)
}

fn push_agent_plain_text_with_token_highlights_inner(
    spans: &mut Vec<Span<'static>>,
    text: &str,
    base: Style,
    theme: &Theme,
) {
    if text.is_empty() {
        return;
    }
    let mut idx = 0usize;
    while idx < text.len() {
        let ch = text[idx..].chars().next().unwrap_or(' ');
        let is_token = ch.is_ascii_alphanumeric()
            || matches!(ch, '_' | '-' | '.' | '/' | '\\' | ':' | '#' | '%');
        let start = idx;
        if is_token {
            while idx < text.len() {
                let ch = text[idx..].chars().next().unwrap_or(' ');
                let keep = ch.is_ascii_alphanumeric()
                    || matches!(ch, '_' | '-' | '.' | '/' | '\\' | ':' | '#' | '%');
                if !keep {
                    break;
                }
                idx += ch.len_utf8();
            }
            let token = &text[start..idx];
            let style = if looks_like_link_or_path_ref(token) {
                Style::default()
                    .fg(theme.hl.link)
                    .add_modifier(Modifier::UNDERLINED)
            } else if looks_like_numberish(token) {
                Style::default()
                    .fg(theme.accent)
                    .add_modifier(Modifier::BOLD)
            } else if looks_like_command(token) {
                Style::default().fg(theme.hl.operator)
            } else {
                base
            };
            spans.push(Span::styled(token.to_string(), style));
        } else {
            while idx < text.len() {
                let ch = text[idx..].chars().next().unwrap_or(' ');
                let is_token = ch.is_ascii_alphanumeric()
                    || matches!(ch, '_' | '-' | '.' | '/' | '\\' | ':' | '#' | '%');
                if is_token {
                    break;
                }
                idx += ch.len_utf8();
            }
            let sep = &text[start..idx];
            spans.push(Span::styled(sep.to_string(), base));
        }
    }
}

fn inline_code_style(code: &str, theme: &Theme) -> Style {
    let code = code.trim();
    if looks_like_link_or_path_ref(code) {
        Style::default()
            .fg(theme.hl.link)
            .add_modifier(Modifier::UNDERLINED)
    } else if looks_like_numberish(code) {
        Style::default()
            .fg(theme.accent)
            .add_modifier(Modifier::BOLD)
    } else if looks_like_command(code) {
        Style::default().fg(theme.hl.operator)
    } else {
        Style::default().fg(theme.foreground)
    }
}

fn looks_like_numberish(text: &str) -> bool {
    let text = text.trim();
    if text.is_empty() {
        return false;
    }
    let text = text.trim_matches(|c: char| matches!(c, ',' | '.' | ')' | ']' | '}'));
    if text.is_empty() {
        return false;
    }

    let mut saw_digit = false;
    for ch in text.chars() {
        if ch.is_ascii_digit() {
            saw_digit = true;
            continue;
        }
        if matches!(ch, '.' | ',' | '%' | '+' | '-') {
            continue;
        }
        if saw_digit && ch.is_ascii_alphabetic() {
            continue;
        }
        return false;
    }
    saw_digit
}

fn looks_like_link_or_path_ref(text: &str) -> bool {
    let text = text.trim();
    if text.is_empty() {
        return false;
    }
    if text.starts_with("http://") || text.starts_with("https://") {
        return true;
    }
    if let Some(pos) = text.find("#L") {
        if text[pos + 2..]
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_digit())
        {
            return true;
        }
    }

    if contains_colon_number(text)
        && (text.contains('/') || text.contains('\\') || text.contains('.'))
    {
        return true;
    }

    let has_path_sep = text.contains('/') || text.contains('\\');
    has_path_sep && looks_like_file_path(text)
}

fn contains_colon_number(text: &str) -> bool {
    for (idx, ch) in text.char_indices() {
        if ch != ':' {
            continue;
        }
        // Skip Windows drive letter colon (e.g. C:\foo\bar.txt:12).
        if idx == 1 && text.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) {
            continue;
        }
        let after = &text[idx + 1..];
        let mut digits = 0usize;
        for ch in after.chars() {
            if ch.is_ascii_digit() {
                digits += 1;
            } else {
                break;
            }
        }
        if digits > 0 {
            return true;
        }
    }
    false
}

fn looks_like_file_path(text: &str) -> bool {
    let Some(sep) = text.rfind(['/', '\\']) else {
        return false;
    };
    let tail = &text[sep + 1..];
    tail.contains('.')
}

fn looks_like_command(text: &str) -> bool {
    let text = text.trim();
    if text.is_empty() {
        return false;
    }
    if text.contains('\n') || text.contains('\r') {
        return true;
    }
    if text.contains(' ') || text.contains('\t') {
        return true;
    }
    matches!(
        text.to_ascii_lowercase().as_str(),
        "cargo"
            | "git"
            | "rg"
            | "sed"
            | "npm"
            | "yarn"
            | "pnpm"
            | "python"
            | "python3"
            | "node"
            | "go"
            | "make"
            | "docker"
            | "kubectl"
            | "codex"
            | "nit"
            | "curl"
            | "wget"
            | "bash"
            | "zsh"
    )
}

fn user_line_with_prompt_bg(text: &str, theme: &Theme) -> Line<'static> {
    if text.is_empty() {
        return Line::from(Span::styled(String::new(), Style::default()));
    }

    let prompt_bg = user_prompt_bg(theme);

    // User prompts are rendered as a padded block with a subtle background instead of ASCII
    // borders. Pad spaces are included in the string so the background fills the whole row.
    let base = Style::default().fg(Color::Gray).bg(prompt_bg);
    let label_style = base.add_modifier(Modifier::BOLD);

    let trimmed = text.trim();
    if trimmed != "You" {
        return Line::from(Span::styled(text.to_string(), base));
    }

    // Highlight just the "You" label, while keeping the rest of the row padded/backgrounded.
    let indent = text.bytes().take_while(|b| *b == b' ').count();
    let mut spans = Vec::new();
    if indent > 0 {
        spans.push(Span::styled(" ".repeat(indent), base));
    }
    spans.push(Span::styled("You".to_string(), label_style));
    let rest_len = text
        .chars()
        .count()
        .saturating_sub(indent)
        .saturating_sub(3);
    if rest_len > 0 {
        spans.push(Span::styled(" ".repeat(rest_len), base));
    }
    Line::from(spans)
}

fn user_prompt_bg(theme: &Theme) -> Color {
    dim_bg_towards(
        theme.cursor_line_bg,
        theme.background,
        USER_PROMPT_BG_BACKGROUND_PCT,
    )
}

fn muted_status_line(text: &str, theme: &Theme) -> Line<'static> {
    Line::from(Span::styled(
        text.to_string(),
        theme.status_idle_style().bg(theme.list_background()),
    ))
}

fn status_row_line(text: &str, theme: &Theme) -> Line<'static> {
    if text.trim().is_empty() {
        let bg = theme.list_background();
        return Line::from(Span::styled(text.to_string(), Style::default().bg(bg)));
    }
    let bg = theme.list_background();
    Line::from(Span::styled(
        text.to_string(),
        Style::default().fg(theme.foreground).bg(bg),
    ))
}

fn looks_like_ecg(token: &str) -> bool {
    let mut count = 0usize;
    for ch in token.chars() {
        count += 1;
        if !matches!(ch, '▁' | '▂' | '▃' | '▄' | '▅' | '▆' | '▇' | '█') {
            return false;
        }
    }
    count == 6
}

pub(crate) fn dim_bg_towards(color: Color, background: Color, background_pct: u8) -> Color {
    let pct = background_pct.min(100) as u16;
    match (color, background) {
        (Color::Rgb(r1, g1, b1), Color::Rgb(r0, g0, b0)) => {
            let inv = 100u16.saturating_sub(pct);
            let mix = |top: u8, base: u8| -> u8 {
                let top = top as u16;
                let base = base as u16;
                ((top.saturating_mul(inv) + base.saturating_mul(pct) + 50) / 100) as u8
            };
            Color::Rgb(mix(r1, r0), mix(g1, g0), mix(b1, b0))
        }
        _ => color,
    }
}

fn thread_rows(
    state: &AppState,
    swarm: Option<&SwarmRuntime>,
    width: usize,
    pulse_on: bool,
) -> Vec<ThreadRow> {
    let cold;
    let history = if history_is_current(state, width) {
        &state.agents.console_rows_cache
    } else {
        cold = build_history(state, swarm, width);
        &cold
    };
    let inserts = live_rows(state, swarm, width, pulse_on, history);
    if state.station_chat_center() {
        window(&history.rows, &inserts, 0, usize::MAX)
    } else {
        legacy_rows(history, &inserts)
    }
}

fn legacy_rows(history: &AgentConsoleRowsCache, inserts: &Inserts) -> Vec<ThreadRow> {
    let mut rows = window(&history.rows, inserts, 0, usize::MAX);
    // Ensure artifact/done callouts never appear after the last breather.
    // This can happen when a turn completes and a queued prompt dequeues
    // simultaneously — the "done" reply gets pushed after the new prompt.
    hoist_stale_callouts_above_breather(&mut rows);

    rows
}

// Callouts that land after the last breather visually orphan the block; hoist them above it.
fn hoist_stale_callouts_above_breather(rows: &mut Vec<ThreadRow>) {
    // Find the start of the last breather block (StatusHeader row).
    let breather_start = rows
        .iter()
        .rposition(|r| matches!(r.kind, ThreadRowKind::StatusHeader));
    let Some(breather_idx) = breather_start else {
        return;
    };
    // Collect indices of callout rows that appear after the breather.
    let stale: Vec<usize> = (breather_idx + 1..rows.len())
        .filter(|&i| {
            matches!(
                rows[i].kind,
                ThreadRowKind::ArtifactLink | ThreadRowKind::Agent
            )
        })
        .collect();
    if stale.is_empty() {
        return;
    }
    // Extract stale rows (reverse order to preserve indices).
    let mut hoisted: Vec<ThreadRow> = Vec::with_capacity(stale.len());
    for &idx in stale.iter().rev() {
        hoisted.push(rows.remove(idx));
    }
    hoisted.reverse();
    // Insert before the breather.
    let insert_at = rows
        .iter()
        .rposition(|r| matches!(r.kind, ThreadRowKind::StatusHeader))
        .unwrap_or(rows.len());
    for (offset, row) in hoisted.into_iter().enumerate() {
        rows.insert(insert_at + offset, row);
    }
}

struct GroupedThread<'a> {
    messages: Vec<(usize, &'a AgentMessage)>,
    anchors: SteerAnchors,
}

// Group responses under their prompt. Orphaned replies keep their place.
fn visible_messages_grouped_for_pane<'a>(
    state: &'a AppState,
    pane_idx: Option<usize>,
    mission: Option<&str>,
    agent: Option<&str>,
) -> GroupedThread<'a> {
    let multipane_active = state.multipane.is_some();
    let previous_chats = pane_idx
        .and_then(|idx| state.multipane.as_ref()?.panes.get(idx))
        .filter(|pane| mission == Some(pane.chat_mission_id.as_str()))
        .map(|pane| &pane.previous_chats);
    let visible: Vec<(usize, &AgentMessage)> = state
        .agents
        .messages
        .iter()
        .enumerate()
        .filter(|(_, msg)| {
            // Shadow agent messages stay hidden from the chat thread —
            // they're support work for the main agent, not user-facing
            // turns. Match by id pattern (`#shadow-`) instead of looking
            // up the lane in `state.agents.agents`: after a shadow run
            // ends (normal completion or `/abort`), `cleanup_shadow_lanes`
            // drops the lane bookkeeping but the messages it pushed are
            // still in `state.agents.messages`. A lane-existence check
            // would let those propose-a/propose-b/judge/review rows leak
            // into the chat (visible as `[claude-...] done (see ARTIFACTS)`
            // ghosts).
            if let Some(id) = msg.agent_id.as_deref() {
                if crate::shadow::parse_shadow_lane_id(id).is_some() {
                    return false;
                }
            }
            let historical = previous_chats.is_some_and(|chats| {
                msg.mission_id
                    .as_ref()
                    .is_some_and(|mid| chats.contains_key(mid))
            });
            (historical || message_matches_context(msg, mission, agent, multipane_active))
                && message_matches_pane(msg, pane_idx)
        })
        .collect();

    let visible_prompt_indices: std::collections::HashSet<usize> = visible
        .iter()
        .filter(|(_, msg)| msg.agent_id.is_none())
        .map(|(idx, _)| *idx)
        .collect();

    // A receipt points to the instruction. Only an accepted instruction
    // points back to the original user prompt. Resolve in visible order so
    // the latest receipt wins even if the turn finished before its ack.
    let mut anchors = SteerAnchors::new();
    for &(idx, msg) in &visible {
        if msg.kind.as_deref() != Some("followup-history") {
            continue;
        }
        let (Some(agent), Some(prompt)) = (msg.agent_id.as_ref(), msg.prompt_msg_idx) else {
            continue;
        };
        if !visible_prompt_indices.contains(&prompt) || prompt >= idx {
            continue;
        }
        let instruction = &state.agents.messages[prompt];
        if let Some(parent) = instruction.prompt_msg_idx {
            if parent < prompt
                && visible_prompt_indices.contains(&parent)
                && instruction.mission_id == msg.mission_id
                && state.agents.messages[parent].mission_id == msg.mission_id
            {
                anchors
                    .entry(parent)
                    .or_default()
                    .insert(agent.clone(), idx);
            }
        }
    }

    let mut responses_by_prompt: std::collections::HashMap<usize, Vec<(usize, &AgentMessage)>> =
        std::collections::HashMap::new();
    let mut grouped_indices: std::collections::HashSet<usize> = std::collections::HashSet::new();
    for &(msg_idx, msg) in &visible {
        if let (Some(agent), Some(parent)) = (msg.agent_id.as_ref(), msg.prompt_msg_idx) {
            let parent_idx = anchors
                .get(&parent)
                .filter(|_| msg.turn.is_some())
                .and_then(|lanes| lanes.get(agent))
                .filter(|&&receipt| state.agents.messages[receipt].mission_id == msg.mission_id)
                .and_then(|&receipt| state.agents.messages[receipt].prompt_msg_idx)
                .unwrap_or(parent);
            if visible_prompt_indices.contains(&parent_idx) {
                responses_by_prompt
                    .entry(parent_idx)
                    .or_default()
                    .push((msg_idx, msg));
                grouped_indices.insert(msg_idx);
            }
        }
    }

    let mut result = Vec::with_capacity(visible.len());
    for &(msg_idx, msg) in &visible {
        if grouped_indices.contains(&msg_idx) {
            continue;
        }
        result.push((msg_idx, msg));
        if msg.agent_id.is_none() {
            if let Some(responses) = responses_by_prompt.get(&msg_idx) {
                result.extend(responses.iter().copied());
            }
        }
    }
    GroupedThread {
        messages: result,
        anchors,
    }
}

fn message_matches_context(
    msg: &AgentMessage,
    mission: Option<&str>,
    agent: Option<&str>,
    multipane_active: bool,
) -> bool {
    // In multipane mode the Broadcast channel does NOT bypass the mission
    // / agent filter — every multipane message carries either a real
    // swarm mission_id or the synthetic `mp-pane-NN-chat` so pane scope
    // is fully encoded. The unconditional Broadcast escape is preserved
    // for single-pane parity (where mission_id may be missing on swarm
    // broadcasts that should still surface in the chat thread).
    let broadcast_bypasses = !multipane_active;
    if let Some(mission_id) = mission {
        return msg.mission_id.as_deref() == Some(mission_id)
            || (broadcast_bypasses && matches!(msg.channel, nit_core::AgentChannel::Broadcast));
    }
    if let Some(agent_id) = agent {
        return msg.agent_id.as_deref() == Some(agent_id)
            || msg
                .agent_id
                .as_deref()
                .is_some_and(|id| chat_clone_base_id(id) == Some(agent_id))
            || (msg.agent_id.is_none() && msg.mission_id.is_none())
            // @all has one shared prompt. Show every addressed agent's
            // answer in this chat, without crossing a mission or pane.
            || (broadcast_bypasses && msg.mission_id.is_none()
                && msg.kind.as_deref() == Some("broadcast-reply"))
            || (broadcast_bypasses && matches!(msg.channel, nit_core::AgentChannel::Broadcast));
    }
    true
}

/// Defense-in-depth pane scope: drop messages whose author / sender
/// resolves to a different pane. Keeps the renderer correct even if a
/// dispatch-side caller forgets to pane-scope (e.g. an `@all` fallback). When
/// `pane_idx` is `None` (single-pane), every message passes.
fn message_matches_pane(msg: &AgentMessage, pane_idx: Option<usize>) -> bool {
    let Some(pane) = pane_idx else {
        return true;
    };
    if let Some(id) = msg.agent_id.as_deref() {
        if let Some((_, owner)) = crate::multipane::agent_id::parse_pane_agent_id(id) {
            return owner == pane;
        }
    }
    true
}

#[cfg(test)]
pub(super) fn format_message_rows(
    state: &AppState,
    swarm: Option<&SwarmRuntime>,
    msg: &AgentMessage,
    width: usize,
) -> Vec<ThreadRow> {
    let message_idx = state
        .agents
        .messages
        .iter()
        .position(|candidate| std::ptr::eq(candidate, msg));
    format_indexed_message_rows(state, swarm, msg, width, message_idx)
}

fn format_indexed_message_rows(
    state: &AppState,
    swarm: Option<&SwarmRuntime>,
    msg: &AgentMessage,
    width: usize,
    message_idx: Option<usize>,
) -> Vec<ThreadRow> {
    let width = width.max(1);
    if msg.kind.as_deref() == Some("followup-history") {
        return msg
            .text
            .split('\n')
            .flat_map(|line| wrap_visual_line(line, width))
            .map(|text| ThreadRow {
                text,
                kind: ThreadRowKind::StatusSubRow,
            })
            .collect();
    }
    if msg.agent_id.is_none() {
        let bubble = format_user_bubble_rows(msg, &msg.text.split('\n').collect::<Vec<_>>(), width);
        return bubble
            .into_iter()
            .map(|text| ThreadRow {
                text,
                kind: ThreadRowKind::User,
            })
            .collect::<Vec<_>>();
    }

    // Operator-facing system alerts (clamp warnings, ulimit advisories)
    // always render their full text inline, separate from team updates.
    if msg.kind.as_deref() == Some(crate::swarm::SYSTEM_ALERT_KIND) {
        let prefix = match width {
            0..=8 => "",
            9..=29 => "↳ ",
            _ => "↳ [swarm] ",
        };
        let indent = " ".repeat(prefix.width());
        let mut out = Vec::new();
        for line in wrap_visual_line(&msg.text, width.saturating_sub(indent.len())) {
            let lead = if out.is_empty() { prefix } else { &indent };
            out.push(ThreadRow {
                text: pad_to_width(&format!("{lead}{line}"), width),
                kind: ThreadRowKind::StatusSubRow,
            });
        }
        out.push(ThreadRow {
            text: String::new(),
            kind: ThreadRowKind::Agent,
        });
        return out;
    }

    // Swarm broadcast messages are redundant when individual agent callouts
    // already cover each clone's completion. (System alerts above already
    // returned, so this filter only affects routine swarm broadcasts.)
    if msg.agent_id.as_deref() == Some("swarm")
        && (msg.text.starts_with("Swarm ")
            || matches!(msg.channel, nit_core::AgentChannel::Broadcast))
    {
        return Vec::new();
    }

    // Multipane system messages (e.g. "selected agent → ...") carry an
    // agent_id but reflect roster-side actions, not agent turns. Render
    // them inline as plain status rows so the chat doesn't show a
    // phantom "↳ [agent] done" header before any mission has run.
    if msg.kind.as_deref() == Some("multipane-system") {
        return msg
            .text
            .lines()
            .map(|line| ThreadRow {
                text: pad_line_right(line, width),
                kind: ThreadRowKind::StatusSubRow,
            })
            .collect();
    }

    // Every remaining agent message has an original Artifacts entry. Keep
    // its index here and resolve the full record only on demand.
    if state.station_chat_center() || (state.multipane.is_some() && msg.turn.is_some()) {
        return finished::rows(state, msg, width, message_idx);
    }

    let src = msg.agent_id.as_deref().unwrap_or("agent");
    let agent_badge = agent_identity_badge(state, src);
    let mut header = format!("[{agent_badge}]");
    if matches!(msg.channel, nit_core::AgentChannel::Broadcast) {
        header.push_str(" @all");
    }

    let indent_str = "";

    let mut out = Vec::new();
    let artifact_target = message_idx
        .and_then(|idx| agent_ops_view::artifacts_popup_ref_for_message(state, swarm, width, idx));
    let legacy_status = match msg.turn.as_ref().map(|turn| turn.outcome) {
        Some(nit_core::state::TurnOutcome::Failed) => "failed",
        Some(nit_core::state::TurnOutcome::Aborted) => "aborted",
        _ => "done",
    };
    if artifact_target.is_some() {
        let callout = format!("{indent_str}\u{21b3} {header} {legacy_status} (see ARTIFACTS)");
        out.push(ThreadRow {
            text: pad_line_right(&callout, width),
            kind: ThreadRowKind::ArtifactLink,
        });
    } else {
        let callout = format!("{indent_str}\u{21b3} {header} {legacy_status}");
        out.push(ThreadRow {
            text: callout,
            kind: ThreadRowKind::Agent,
        });
    }
    // Spacer after agent reply to separate chat turns.
    out.push(ThreadRow {
        text: String::new(),
        kind: ThreadRowKind::Agent,
    });
    out
}

fn agent_identity_badge(state: &AppState, agent_id: &str) -> String {
    let id_full = agent_id.trim();
    if let Some(label) = swarm_clone_label(id_full) {
        return truncate_label(&label, AGENT_BADGE_MAX_CHARS);
    }
    if let Some(base_id) = chat_clone_base_id(id_full) {
        return agent_identity_badge(state, base_id);
    }
    let id = truncate_label(id_full, 10);
    let Some(agent) = state
        .agents
        .agents
        .iter()
        .find(|agent| agent.id == agent_id)
    else {
        return id;
    };
    let role_full = agent.role.trim();
    if role_full.is_empty() {
        return id;
    }
    if role_full.eq_ignore_ascii_case(id_full) {
        return truncate_label(role_full, AGENT_BADGE_MAX_CHARS);
    }
    let role = truncate_label(role_full, 12);
    if role.is_empty() {
        return id;
    }
    truncate_label(&format!("{role}/{id}"), AGENT_BADGE_MAX_CHARS)
}

/// Saved replies may outlive their worker lanes. Derive both parts from
/// the original routing ID so a worker keeps its name throughout the chat.
fn swarm_clone_label(agent_id: &str) -> Option<String> {
    let name = crate::swarm::clone_callsign(agent_id)?;
    let base = crate::swarm::resolve_base_agent_id(agent_id);
    let model =
        crate::multipane::agent_id::parse_pane_agent_id(base).map_or(base, |(model, _)| model);
    Some(format!("{name} · {model}"))
}

// Extract the mission_id from a swarm clone agent ID. Mirrors
// `agent_ops_view::swarm_clone_label_parts` so the breather and the roster
// panel resolve roles via the same lookup path.
fn swarm_clone_mission_id(agent_id: &str) -> Option<&str> {
    let (_base, rest) = agent_id.split_once(SWARM_CLONE_INFIX)?;
    let rest = rest.trim();
    if rest.is_empty() {
        return None;
    }
    let first_dash = rest.find('-')?;
    let second_dash_rel = rest[first_dash.saturating_add(1)..].find('-')?;
    let second_dash = first_dash.saturating_add(1).saturating_add(second_dash_rel);
    let mission_id = rest[..second_dash].trim();
    if mission_id.is_empty() {
        None
    } else {
        Some(mission_id)
    }
}

pub(super) fn agent_roster_label(agent: &AgentLane) -> String {
    let id_full = agent.id.trim();
    if let Some(label) = swarm_clone_label(id_full) {
        return label;
    }
    if chat_clone_base_id(id_full).is_some() {
        let role_full = agent.role.trim();
        if !role_full.is_empty() {
            return role_full.to_string();
        }
    }
    if crate::shadow::parse_shadow_lane_id(id_full).is_some() {
        let role_full = agent.role.trim();
        if !role_full.is_empty() {
            return role_full.to_string();
        }
    }
    let role_full = agent.role.trim();
    if role_full.is_empty() {
        return id_full.to_string();
    }
    if role_full.eq_ignore_ascii_case(id_full) {
        return role_full.to_string();
    }
    format!("{role_full}/{id_full}")
}

pub(super) fn append_swarm_meta_footer_rows(
    rows: &mut Vec<ThreadRow>,
    state: &AppState,
    mission_id: &str,
    width: usize,
    swarm: Option<&SwarmRuntime>,
) {
    // Keep diagnostics out of the live roster. In particular, a configured
    // check says nothing about whether a worker is currently running it.
    if !state.debug {
        return;
    }
    // Launch metadata is provisional. Only consult the transcript for saved runs.
    let meta = if let Some(runtime) = swarm {
        let Some((template, mission)) = runtime.conversation_labels(mission_id) else {
            return;
        };
        SwarmFooterMeta {
            template: Some(template.into()),
            mission: Some(mission.into()),
            gates: runtime.active_checks(mission_id),
        }
    } else if let Some(meta) = collect_swarm_footer_meta(state, mission_id) {
        meta
    } else {
        return;
    };
    let mut line = "Swarm".to_owned();
    for label in [meta.template, meta.mission].into_iter().flatten() {
        line.push_str(" · ");
        line.push_str(&label);
    }
    if let Some(gates) = meta.gates {
        let summary = format!("Gates: {gates}");
        if line.width() + 3 + summary.width() <= width {
            line.push_str(" · ");
            line.push_str(&summary);
        } else {
            line = summary;
        }
    }
    rows.push(ThreadRow {
        text: pad_to_width(&line, width),
        kind: ThreadRowKind::StatusHeader,
    });
}

#[derive(Default)]
struct SwarmFooterMeta {
    template: Option<String>,
    mission: Option<String>,
    gates: Option<String>,
}

impl SwarmFooterMeta {
    fn is_empty(&self) -> bool {
        self.template.is_none() && self.mission.is_none() && self.gates.is_none()
    }
}

fn collect_swarm_footer_meta(state: &AppState, mission_id: &str) -> Option<SwarmFooterMeta> {
    let mut meta = SwarmFooterMeta::default();
    for msg in state.agents.messages.iter().rev() {
        if msg.mission_id.as_deref() != Some(mission_id) {
            continue;
        }
        if msg.agent_id.as_deref() != Some("swarm") {
            continue;
        }
        let text = msg.text.trim();
        if let Some(template_line) = parse_swarm_template_meta(text) {
            if meta.template.is_none() {
                meta.template = Some(template_line.template);
            }
            if meta.mission.is_none() {
                meta.mission = template_line.mission;
            }
            if meta.gates.is_none() {
                meta.gates = template_line.gates;
            }
            continue;
        }
        if meta.gates.is_none() {
            if let Some(gates) = parse_swarm_gates_line(text) {
                meta.gates = Some(gates);
                continue;
            }
        }
    }

    if meta.is_empty() {
        None
    } else {
        Some(meta)
    }
}

struct SwarmTemplateMeta {
    template: String,
    mission: Option<String>,
    gates: Option<String>,
}

fn parse_swarm_template_meta(text: &str) -> Option<SwarmTemplateMeta> {
    let rest = text.trim().strip_prefix("Swarm template:")?.trim();
    let mut parts = rest.split(" | ");
    let template = parts.next().unwrap_or_default().trim();
    if template.is_empty() {
        return None;
    }

    let mut mission: Option<String> = None;
    let mut gates: Option<String> = None;
    for part in parts {
        let part = part.trim();
        if let Some(value) = part.strip_prefix("mission:") {
            mission = Some(normalize_swarm_meta_value(value));
            continue;
        }
        // integrator: and verifier: are intentionally dropped from the footer
        // meta — the clone agents that play those roles are already listed in
        // the breather rows at the top of this pane, so showing them again
        // here just adds clutter without new information.
        if let Some(value) = part.strip_prefix("gates:") {
            gates = Some(normalize_swarm_meta_value(short_gate_bundle_label(value)));
        }
    }

    Some(SwarmTemplateMeta {
        template: normalize_swarm_meta_value(template),
        mission,
        gates,
    })
}

fn parse_swarm_gates_line(text: &str) -> Option<String> {
    let rest = text.trim().strip_prefix("Swarm gates:")?.trim();
    if rest.is_empty() {
        return None;
    }
    Some(normalize_swarm_meta_value(short_gate_bundle_label(rest)))
}

fn normalize_swarm_meta_value(value: &str) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("(none)") {
        return "—".to_string();
    }
    if trimmed.eq_ignore_ascii_case("none") {
        return "none".to_string();
    }
    if trimmed.eq_ignore_ascii_case("none (config)") {
        return "none".to_string();
    }
    if trimmed.starts_with("(none)") {
        return "none".to_string();
    }
    trimmed.to_string()
}

fn short_gate_bundle_label(value: &str) -> &str {
    value
        .trim()
        .split_once(" (")
        .map(|(label, _)| label.trim())
        .unwrap_or_else(|| value.trim())
}

pub(super) fn format_agent_stage_label(state: &AppState, agent: &AgentLane, stage: &str) -> String {
    if state.debug {
        return stage.to_string();
    }
    if stage == "token_count" {
        return format_token_count_stage(state, agent);
    }

    let base = if let Some((prefix, inner_raw)) = split_stage_with_parens(stage) {
        match prefix {
            "item_started" | "item.started" => {
                format!("Starting {}", humanize_stage_atom(inner_raw))
            }
            "item_completed" | "item.completed" => {
                format!("Finished {}", humanize_stage_atom(inner_raw))
            }
            "tools/call" => match inner_raw {
                "codex" => "Starting session".into(),
                "codex-reply" => "Continuing session".into(),
                _ => format!("Calling {}", humanize_stage_atom(inner_raw)),
            },
            "assistant" => {
                format!("Assistant({})", humanize_stage_atom(inner_raw))
            }
            "tool_use" => {
                format!("Tool: {}", humanize_stage_atom(inner_raw))
            }
            "tool_result" => {
                format!("Result: {}", humanize_stage_atom(inner_raw))
            }
            "content" => {
                format!("Writing {}", humanize_stage_atom(inner_raw))
            }
            _ => sentence_case(&humanize_stage_atom(stage)),
        }
    } else {
        match stage {
            "starting" => "Starting".into(),
            "queued" => "Queued".into(),
            "warning" => "Warning".into(),
            "error" => "Error".into(),
            "stream_error" | "stream.error" => "Stream error".into(),
            _ => sentence_case(&humanize_stage_atom(stage)),
        }
    };

    // For Claude agents, append token usage to every stage label so the
    // user always sees context consumption alongside activity.
    if agent.is_claude() {
        if let Some(suffix) = format_token_count_suffix(state, agent) {
            return format!("{base} \u{2022} {suffix}");
        }
    }

    base
}

fn format_token_count_stage(state: &AppState, agent: &AgentLane) -> String {
    if !agent.is_codex() && !agent.is_claude() {
        return "Updating token usage".into();
    }

    let agent_id = agent.id.as_str();
    let mission_id = agent
        .current_mission
        .as_deref()
        .or_else(|| state.agents.selected_context_mission());

    let is_claude = agent.is_claude();
    let pct = if let Some(mission_id) = mission_id {
        if is_claude {
            state
                .agents
                .claude_mission_context_remaining_pct
                .get(mission_id)
                .and_then(|m| m.get(agent_id))
                .copied()
        } else {
            state
                .agents
                .codex_mission_context_remaining_pct
                .get(mission_id)
                .and_then(|m| m.get(agent_id))
                .copied()
        }
    } else if is_claude {
        state
            .agents
            .claude_context_remaining_pct
            .get(agent_id)
            .copied()
    } else {
        state
            .agents
            .codex_context_remaining_pct
            .get(agent_id)
            .copied()
    };
    let used = if let Some(mission_id) = mission_id {
        if is_claude {
            state
                .agents
                .claude_mission_used_tokens
                .get(mission_id)
                .and_then(|m| m.get(agent_id))
                .copied()
        } else {
            state
                .agents
                .codex_mission_used_tokens
                .get(mission_id)
                .and_then(|m| m.get(agent_id))
                .copied()
        }
    } else if is_claude {
        state.agents.claude_used_tokens.get(agent_id).copied()
    } else {
        state.agents.codex_used_tokens.get(agent_id).copied()
    };
    let max = state
        .agents
        .codex_effective_context_window_tokens
        .get(agent_id)
        .or_else(|| {
            state
                .agents
                .claude_effective_context_window_tokens
                .get(agent_id)
        })
        .copied();

    match (pct, used, max) {
        (Some(pct), Some(used), Some(max)) => format!(
            "Context: {pct}% left {}/{}",
            format_token_count_short(used),
            format_token_count_short(max)
        ),
        (None, Some(used), Some(max)) => format!(
            "Context: {}/{}",
            format_token_count_short(used),
            format_token_count_short(max)
        ),
        (Some(pct), None, _) => format!("Context: {pct}% left"),
        (None, Some(used), None) => format!("Tokens: {}", format_token_count_short(used)),
        _ => "Updating context usage".into(),
    }
}

fn format_token_count_suffix(state: &AppState, agent: &AgentLane) -> Option<String> {
    let agent_id = agent.id.as_str();
    let mission_id = agent
        .current_mission
        .as_deref()
        .or_else(|| state.agents.selected_context_mission());

    let used = if let Some(mid) = mission_id {
        state
            .agents
            .claude_mission_used_tokens
            .get(mid)
            .and_then(|m| m.get(agent_id))
            .copied()
    } else {
        state.agents.claude_used_tokens.get(agent_id).copied()
    };
    let pct = if let Some(mid) = mission_id {
        state
            .agents
            .claude_mission_context_remaining_pct
            .get(mid)
            .and_then(|m| m.get(agent_id))
            .copied()
    } else {
        state
            .agents
            .claude_context_remaining_pct
            .get(agent_id)
            .copied()
    };

    match (pct, used) {
        (Some(pct), Some(used)) => Some(format!("{} ({pct}%)", format_token_count_short(used))),
        (Some(pct), None) => Some(format!("{pct}% left")),
        (None, Some(used)) => Some(format_token_count_short(used)),
        _ => None,
    }
}

fn split_stage_with_parens(stage: &str) -> Option<(&str, &str)> {
    if !stage.ends_with(')') {
        return None;
    }
    let open = stage.find('(')?;
    if open + 1 >= stage.len() {
        return None;
    }
    Some((&stage[..open], &stage[open + 1..stage.len() - 1]))
}

fn humanize_stage_atom(text: &str) -> String {
    let mut out = String::new();
    let mut last_was_space = true;
    for ch in text.chars() {
        let mapped = match ch {
            '_' | '.' | '/' | '-' => ' ',
            _ => ch,
        };
        if mapped == ' ' {
            if !last_was_space {
                out.push(' ');
                last_was_space = true;
            }
            continue;
        }
        out.push(mapped);
        last_was_space = false;
    }
    out.trim().to_string()
}

fn sentence_case(text: &str) -> String {
    let trimmed = text.trim();
    let mut chars = trimmed.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut out = String::new();
    out.extend(first.to_uppercase());
    out.push_str(chars.as_str());
    out
}

fn truncate_label(input: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut out = String::new();
    let mut chars = input.chars();
    out.extend(chars.by_ref().take(max_chars));
    if chars.next().is_some() {
        if max_chars == 1 {
            return "…".to_string();
        }
        out.pop();
        out.push('…');
    }
    out
}

pub(super) fn fit_right(text: &str, width: usize) -> String {
    fit_cell(text, width, true)
}

fn fit_cell(text: &str, width: usize, right_align: bool) -> String {
    if width == 0 {
        return String::new();
    }
    let len = text.chars().count();
    if len == width {
        return text.to_string();
    }
    if len > width {
        if width == 1 {
            return "…".into();
        }
        let mut out = text.chars().take(width - 1).collect::<String>();
        out.push('…');
        return out;
    }
    let pad = " ".repeat(width - len);
    if right_align {
        format!("{pad}{text}")
    } else {
        format!("{text}{pad}")
    }
}

pub(super) fn format_duration_compact(duration: Duration) -> String {
    let secs = duration.as_secs();
    let minutes = secs / 60;
    let seconds = secs % 60;
    let hours = minutes / 60;
    let minutes = minutes % 60;
    if hours > 0 {
        format!("{hours}h{minutes:02}m")
    } else if minutes > 0 {
        format!("{minutes}m{seconds:02}s")
    } else {
        format!("{seconds}s")
    }
}

fn format_token_count_short(tokens: u32) -> String {
    if tokens >= 1_000_000 {
        let whole = tokens / 1_000_000;
        let frac = (tokens % 1_000_000) / 100_000;
        if whole < 10 && frac > 0 {
            format!("{whole}.{frac}M")
        } else {
            format!("{whole}M")
        }
    } else if tokens >= 1_000 {
        let whole = tokens / 1_000;
        let frac = (tokens % 1_000) / 100;
        if whole < 100 && frac > 0 {
            format!("{whole}.{frac}K")
        } else {
            format!("{whole}K")
        }
    } else {
        tokens.to_string()
    }
}

fn pad_line_right(text: &str, width: usize) -> String {
    let text_width = UnicodeWidthStr::width(text);
    if text_width >= width {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len() + (width - text_width));
    out.push_str(text);
    out.push_str(&" ".repeat(width - text_width));
    out
}

fn format_user_bubble_rows(_msg: &AgentMessage, text_lines: &[&str], width: usize) -> Vec<String> {
    // Render user prompts as a background-tinted block (no ASCII borders).
    // We pad every line out to the full thread width so the background is continuous.
    let width = width.max(1);
    let indent = 2usize.min(width.saturating_sub(1));
    // Leave at least 1 trailing space so clipboard trimming and mouse drag snapping can reliably
    // detect these "prompt block" rows.
    let max_inner = width.saturating_sub(indent + 1).max(1);

    let mut out = Vec::new();
    // Add top/bottom padding so prompt blocks breathe vertically.
    out.push(pad_to_width(&" ".repeat(indent), width));
    out.extend(
        wrap_visual_line("You", max_inner)
            .into_iter()
            .map(|line| pad_to_width(&format!("{}{}", " ".repeat(indent), line), width)),
    );
    for line in text_lines {
        for seg in wrap_visual_line(line, max_inner) {
            out.push(pad_to_width(
                &format!("{}{}", " ".repeat(indent), seg),
                width,
            ));
        }
    }
    out.push(pad_to_width(&" ".repeat(indent), width));
    out
}

pub(super) fn pad_to_width(input: &str, width: usize) -> String {
    let width = width.max(1);
    let current = UnicodeWidthStr::width(input);
    if current >= width {
        // The input is already wrapped to width; truncate by display width as a safety net.
        let mut out = String::new();
        let mut used = 0usize;
        for ch in input.chars() {
            let ch_width = UnicodeWidthChar::width(ch).unwrap_or(1).max(1);
            if used + ch_width > width {
                break;
            }
            out.push(ch);
            used += ch_width;
        }
        return out;
    }
    let mut out = String::with_capacity(input.len() + (width - current));
    out.push_str(input);
    out.push_str(&" ".repeat(width - current));
    out
}

// EXEC-phase label is derived from live signals on the active agent turns,
// in priority order:
//
//   1. Agent-reported turn `stage` (filled by the `TurnStage` bus event —
//      Claude/Codex runners surface whatever phase the model says it is
//      in). Freshest, most specific.
//   2. Swarm-task role from the DAG (recon / design / propose / review /
//      integrate / …) — algorithmically converted to a gerund so new
//      planner-emitted roles work without code changes.
//   3. Mission-kind fallback ("Researching ..." for Research / Computational-
//      Research missions, "Executing ..." otherwise).
//
// No hard-coded role→label table — `to_gerund_phrase` derives the display
// form from the role string itself, so an unfamiliar planner-emitted role
// like `audit` or `validate` still labels as "Auditing ..." / "Validating
// ..." instead of falling through to the generic phase.
pub(super) fn swarm_exec_label(
    state: &nit_core::AppState,
    ordered_ids: &[String],
    swarm: Option<&SwarmRuntime>,
) -> String {
    // (1) Active-turn stage: the agent's own self-reported phase. If
    // every active turn reports the same stage string (case-
    // insensitive), surface it verbatim. Mixed stages mean different
    // clones are at different phases — fall through to the role pass.
    if let Some(label) = uniform_turn_stage_label(state, ordered_ids) {
        return label;
    }

    // (2) Pre-compute the mission-kind aware fallback in case the role
    // pass below ends up empty or mixed. We do this up-front so the
    // fallback decision stays a one-pass scan over `ordered_ids`.
    let fallback_label = mission_kind_fallback_label(state, ordered_ids, swarm);

    // (3) Collect roles from the swarm DAG for clones with a Running
    // task. Swarm-clone lanes carry a placeholder "(clone NN)" in
    // `agent.role`; the meaningful role lives on the DAG task. Don't
    // include Queued / Pending / Done tasks — a proposer with a
    // downstream queued `test` task would otherwise inject "test" into
    // the role list and poison the uniformity check.
    // Visit each task list once without cloning a full dashboard per lane.
    let mut roles = Vec::new();
    if let Some(swarm) = swarm {
        let mut active = std::collections::HashSet::new();
        let mut missions = std::collections::BTreeSet::new();
        for id in ordered_ids {
            if state.agents.active_turns.contains_key(id) {
                if let Some(mid) = swarm_clone_mission_id(id)
                    .or_else(|| state.agents.agents_get(id)?.current_mission.as_deref())
                {
                    active.insert((mid, id.as_str()));
                    missions.insert(mid);
                }
            }
        }
        for mid in missions {
            for task in swarm.running_tasks(mid) {
                if active.contains(&(mid, task.agent_id.as_str())) {
                    if let Some(role) = task
                        .role
                        .as_deref()
                        .map(str::trim)
                        .filter(|r| !r.is_empty())
                    {
                        roles.push(role.to_owned());
                    }
                }
            }
        }
    }
    if let Some(label) = uniform_role_gerund_label(&roles) {
        return label;
    }
    // (3a) Mixed roles running — uniformity check failed. The mission-kind
    // fallback would give "Executing ..." for General missions, which is
    // uninformative when concrete DAG roles are in flight. Promote the
    // role furthest along the swarm pipeline (test → review → integrate
    // → propose → research) so the breather surfaces the current frontier.
    // Research / ComputationalResearch missions short-circuit this —
    // their fallback is already "Researching ...", which is the right
    // headline for the whole run regardless of which DAG sub-role is
    // currently active.
    if fallback_label == "Executing ..." {
        if let Some(label) = dominant_role_gerund_label(&roles) {
            return label;
        }
    }
    fallback_label
}

/// (3a) When `active_turns` carry more than one distinct DAG role, pick
/// the role furthest along the swarm pipeline (test → review → integrate
/// → judge → propose → research/recon/design). Operators want the
/// breather to tell them which *stage* the swarm is in — when a review
/// clone is running, the right answer is "Reviewing ..." even if some
/// integrators haven't finished their turn yet. Unknown / planner-emitted
/// roles fall to the back of the precedence; if every role is unknown
/// the function returns `None` and the caller hits the mission-kind
/// fallback as before.
fn dominant_role_gerund_label(roles: &[String]) -> Option<String> {
    let mut best: Option<(u8, &str)> = None;
    for raw in roles {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let rank = role_pipeline_rank(trimmed);
        match best {
            Some((br, _)) if rank >= br => {}
            _ => best = Some((rank, trimmed)),
        }
    }
    let (_, role) = best?;
    Some(format!("{} ...", to_gerund_phrase(role)))
}

/// Pipeline position for breather precedence. Lower = later in the
/// pipeline = preferred for the headline label. Compound roles
/// (`computational-research`, `genome-reviewer`) take the rank of their
/// last whitespace/`-`/`_` token, mirroring `to_gerund_phrase`. Unknown
/// roles get the highest number so they yield to any known role.
fn role_pipeline_rank(role: &str) -> u8 {
    let lower = role.to_ascii_lowercase();
    let key = match lower.rfind([' ', '-', '_']) {
        Some(idx) => &lower[idx + 1..],
        None => lower.as_str(),
    };
    match key {
        "test" | "verify" | "verifier" => 0,
        "review" | "reviewer" => 1,
        "integrate" | "integrator" | "integration" => 2,
        "check" | "judge" => 3,
        "draft" | "propose" | "proposer" => 4,
        "design" => 5,
        "analyze" | "research" => 6,
        "recon" => 7,
        _ => u8::MAX,
    }
}

/// (1) If every active turn surfaces the *same* semantic-intent stage,
/// return it as `"Stage ..."`. Protocol-shaped values like
/// `"tool_use(read)"`, `"assistant(text)"`, `"tools/call(grep)"`,
/// `"content_block_start"`, or generic placeholders like `"starting"`
/// / `"running"` / `"system"` are filtered out — they're plumbing
/// noise, not what an operator wants in the breather. If the runners
/// ever emit a clean intent label like `"Synthesizing"`, this path
/// uses it; otherwise the function returns `None` and the caller
/// falls through to the role-based pass.
fn uniform_turn_stage_label(state: &nit_core::AppState, ordered_ids: &[String]) -> Option<String> {
    let mut stages: Vec<String> = Vec::new();
    for id in ordered_ids {
        // Idle clones (no active turn) don't disqualify the rest — the
        // breather should label what the *active* clones are doing.
        let Some(turn) = state.agents.active_turns.get(id.as_str()) else {
            continue;
        };
        let Some(stage) = turn
            .stage
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .filter(|s| is_semantic_stage_label(s))
        else {
            // One active clone has no semantic stage → the whole
            // uniformity claim is unsafe; fall through to role pass.
            return None;
        };
        stages.push(stage.to_string());
    }
    let first = stages.first()?.clone();
    if !stages.iter().all(|s| s.eq_ignore_ascii_case(&first)) {
        return None;
    }
    Some(format!("{} ...", capitalize_first(&first)))
}

/// Reject stage values that came from the runner's raw-event stream
/// (protocol shapes like `assistant(text)`, `tool_use(...)`,
/// `tools/call(...)`, `content_block_start`) or generic placeholders
/// (`starting`, `running`, …). What survives is the rare case where a
/// runner explicitly emits an operator-readable phase string.
fn is_semantic_stage_label(stage: &str) -> bool {
    if stage.contains(['(', ')', '/', '.']) {
        return false;
    }
    let lower = stage.to_ascii_lowercase();
    !matches!(
        lower.as_str(),
        "starting"
            | "turn started"
            | "running"
            | "working"
            | "system"
            | "assistant"
            | "user"
            | "result"
            | "error"
            | "tool_use"
            | "tool_result"
            | "content_block_start"
            | "content_block_stop"
            | "message_start"
            | "message_stop"
            | "message_delta"
    )
}

/// (2) Algorithmic gerund: `"research"` → `"Researching ..."`, `"integrate"`
/// → `"Integrating ..."`, `"propose"` → `"Proposing ..."`, etc. Handles
/// multi-token roles by gerunding the *last* token only
/// (`"computational-research"` → `"Computational Researching ..."` →
/// rendered as `"Researching ..."` keeps reading natural; for hyphenated
/// inputs we preserve hyphens). Roles already in gerund form
/// (`"reviewing"`) pass through unchanged.
fn uniform_role_gerund_label(roles: &[String]) -> Option<String> {
    if roles.is_empty() {
        return None;
    }
    let first = roles[0].trim().to_ascii_lowercase();
    if !roles.iter().all(|r| r.trim().eq_ignore_ascii_case(&first)) {
        return None;
    }
    Some(format!("{} ...", to_gerund_phrase(&first)))
}

/// Lowercase role string → display-cased gerund phrase. No `...` suffix
/// (caller appends it). For compound role names (`computational-
/// research`, `genome-reviewer`, …) the *last* whitespace/`-`/`_`-
/// separated token is the activity verb — the leading qualifier is
/// dropped so the gerund reads naturally (`computational-research` →
/// `Researching`, not `Computational-researching`). Trade-off: the
/// qualifier is lost from the breather text; operators who want the
/// raw role inspect the agent-ops DAG instead. Single-word roles pass
/// through unchanged.
fn to_gerund_phrase(role: &str) -> String {
    let role = role.trim();
    if role.is_empty() {
        return String::new();
    }
    let last = match role.rfind([' ', '-', '_']) {
        Some(idx) => &role[idx + 1..],
        None => role,
    };
    capitalize_first(&to_gerund_word(last))
}

/// English -ing rule, narrow scope: drops a trailing silent `e` (but not
/// `ee` / `oe` / `ye` / `ie`) before appending `ing`; otherwise just
/// appends. Already-gerund words (`"reviewing"`) pass through.
fn to_gerund_word(word: &str) -> String {
    let word = word.to_ascii_lowercase();
    if word.ends_with("ing") {
        return word;
    }
    if word.len() > 1
        && word.ends_with('e')
        && !word.ends_with("ee")
        && !word.ends_with("oe")
        && !word.ends_with("ye")
        && !word.ends_with("ie")
    {
        let mut s = word;
        s.pop();
        s.push_str("ing");
        return s;
    }
    format!("{word}ing")
}

fn capitalize_first(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// (3) Mission-kind aware fallback for the empty-roles / mixed-roles
/// case. Research-style missions show "Researching ..." since whatever
/// the clones are doing collectively is research work; General missions
/// fall back to the generic "Executing ...".
fn mission_kind_fallback_label(
    state: &nit_core::AppState,
    ordered_ids: &[String],
    swarm: Option<&SwarmRuntime>,
) -> String {
    let mut kinds: Vec<crate::swarm::SwarmMissionKind> = Vec::new();
    for id in ordered_ids {
        if !state.agents.active_turns.contains_key(id.as_str()) {
            continue;
        }
        if let (Some(swarm), Some(mid)) = (swarm, swarm_clone_mission_id(id)) {
            if let Some(kind) = swarm.mission_kind(mid) {
                kinds.push(kind);
            }
        }
    }
    if !kinds.is_empty()
        && kinds.iter().all(|k| {
            matches!(
                k,
                crate::swarm::SwarmMissionKind::Research
                    | crate::swarm::SwarmMissionKind::ComputationalResearch,
            )
        })
    {
        "Researching ...".to_string()
    } else {
        "Executing ...".to_string()
    }
}

pub(super) fn ecg_indicator(
    frame_count: u64,
    agent_id: Option<&str>,
    pulse_on: bool,
    working: bool,
) -> &'static str {
    if !working {
        return "▁▁▁▁▁▁";
    }
    const ECG: [&str; 9] = [
        "▁▂▁▃▂▁",
        "▁▃▅▂▁▂",
        "▁▄▇▃▁▂",
        "▁▅█▄▂▁",
        "▁▄▆▃▁▂",
        "▁▃▅▂▁▃",
        "▁▂▄▂▁▂",
        "▁▃▆▃▁▂",
        "▁▂▅▂▁▂",
    ];
    let seed = agent_seed(agent_id.unwrap_or("agent"));
    let phase = (frame_count / 3).wrapping_add(seed.rotate_left(7));
    let mut x = phase ^ 0x9E37_79B9_7F4A_7C15_u64;
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    if !pulse_on {
        x ^= 0xA24B_AED4_9C77_1E3D;
    }
    ECG[(x as usize) % ECG.len()]
}

fn agent_seed(agent_id: &str) -> u64 {
    let mut hash = 1469598103934665603_u64;
    for byte in agent_id.bytes() {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(1099511628211);
    }
    hash
}

pub(super) fn pulse_on(state: &AppState) -> bool {
    (state.metrics.frame_count / 6).is_multiple_of(2)
}

fn wrap_visual_line(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    if text.is_empty() {
        return vec![String::new()];
    }

    let mut lines = Vec::new();
    let mut current = String::new();
    let mut current_width = 0usize;
    let mut last_break: Option<(usize, usize)> = None; // (byte idx, width at break)

    let flush_line = |lines: &mut Vec<String>,
                      current: &mut String,
                      current_width: &mut usize,
                      last_break: &mut Option<(usize, usize)>| {
        lines.push(std::mem::take(current));
        *current_width = 0;
        *last_break = None;
    };

    let push_char = |lines: &mut Vec<String>,
                     current: &mut String,
                     current_width: &mut usize,
                     last_break: &mut Option<(usize, usize)>,
                     ch: char| {
        let ch_width = UnicodeWidthChar::width(ch).unwrap_or(1).max(1);
        if *current_width + ch_width > width && !current.is_empty() {
            if let Some((break_byte, break_width)) = last_break.take() {
                let after = current[break_byte..].to_string();
                let before = current[..break_byte].to_string();
                lines.push(before);
                *current = after;
                *current_width = (*current_width).saturating_sub(break_width);
            } else {
                flush_line(lines, current, current_width, last_break);
            }
        }
        current.push(ch);
        *current_width += ch_width;
        if ch == ' ' {
            *last_break = Some((current.len(), *current_width));
        }
    };

    for ch in text.chars() {
        match ch {
            '\n' | '\r' => {
                flush_line(
                    &mut lines,
                    &mut current,
                    &mut current_width,
                    &mut last_break,
                );
            }
            '\t' => {
                let tab_width = next_tab_width(current_width, width);
                for _ in 0..tab_width {
                    push_char(
                        &mut lines,
                        &mut current,
                        &mut current_width,
                        &mut last_break,
                        ' ',
                    );
                }
            }
            _ => push_char(
                &mut lines,
                &mut current,
                &mut current_width,
                &mut last_break,
                ch,
            ),
        }
    }
    lines.push(current);
    if lines.is_empty() {
        vec![String::new()]
    } else {
        lines
    }
}

#[cfg(test)]
#[path = "../tests/agent_console_view.rs"]
mod tests;
