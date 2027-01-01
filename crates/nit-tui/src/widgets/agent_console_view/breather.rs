//! Breather row construction split out of `agent_console_view`.
//!
//! Two surface concerns live here: the inline breather (under a
//! single user prompt that triggered an active turn) and the bottom
//! "Working ..." block (when something is still running and there's
//! no inline anchor). Both share the same agent table layout but
//! diverge on label, scope filtering, and shadow-pipeline awareness.
//!
//! Queued turns are scoped by their own mission, even if the same
//! agent is currently running for a different pane.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use nit_core::{AgentConsoleRow as ThreadRow, AgentConsoleRowKind as ThreadRowKind, AppState};
use unicode_width::UnicodeWidthStr;

use super::{
    agent_roster_label, append_swarm_meta_footer_rows, ecg_indicator, fit_right,
    format_agent_stage_label, format_duration_compact, format_indexed_message_rows, pad_to_width,
    pulse_on, swarm_exec_label, visible_messages_grouped_for_pane,
};
use crate::swarm::{chat_clone_base_id, SwarmRuntime};

pub fn build_pane_thread_rows_with_breathers(
    state: &AppState,
    swarm: Option<&SwarmRuntime>,
    agent: Option<&str>,
    mission: Option<&str>,
    width: usize,
    suppress_artifacts: bool,
) -> Vec<ThreadRow> {
    build_pane_thread_rows_with_breathers_for_pane(
        state,
        swarm,
        None,
        agent,
        mission,
        width,
        suppress_artifacts,
    )
}

pub(super) fn queued_turns(state: &AppState) -> impl Iterator<Item = (&str, Option<&str>)> {
    state
        .agents
        .queued_codex_turns
        .iter()
        .map(|t| (t.agent_id.as_str(), t.mission_id.as_deref()))
        .chain(
            state
                .agents
                .queued_claude_turns
                .iter()
                .map(|t| (t.agent_id.as_str(), t.mission_id.as_deref())),
        )
}

/// Pane-aware variant of [`build_pane_thread_rows_with_breathers`].
/// `pane_idx = Some(n)` activates the defense-in-depth filter so any
/// `Broadcast` (or stray Agent reply) from another pane is dropped at
/// the renderer.
pub fn build_pane_thread_rows_with_breathers_for_pane(
    state: &AppState,
    swarm: Option<&SwarmRuntime>,
    pane_idx: Option<usize>,
    agent: Option<&str>,
    mission: Option<&str>,
    width: usize,
    suppress_artifacts: bool,
) -> Vec<ThreadRow> {
    let ordered = visible_messages_grouped_for_pane(state, pane_idx, mission, agent);
    let pulse_on = pulse_on(state);

    let pending = super::pending_by_message(state, swarm, &ordered.anchors);
    let mut inline_shown = HashSet::<&str>::new();
    let mut combined: Vec<ThreadRow> = Vec::new();
    for (msg_idx, msg) in ordered.messages {
        let msg_rows = format_indexed_message_rows(
            state,
            swarm,
            msg,
            width,
            (!suppress_artifacts).then_some(msg_idx),
        );
        combined.extend(msg_rows);
        let Some(agent_ids) = pending.get(&msg_idx) else {
            continue;
        };
        combined.extend(inline_breather_rows(
            state,
            agent_ids,
            pulse_on,
            width,
            msg.mission_id.as_deref(),
        ));
        for id in agent_ids {
            inline_shown.insert(id.as_str());
        }
    }

    // Pane mode (`pane_idx = Some(_)`): the trigger must match the
    // bottom-block content filter. Otherwise sibling-pane activity fires
    // `any_remaining = true` here and `breather_rows_for_user_prompt`
    // re-emits this pane's own lane that `inline_breather_rows` already
    // showed — the doubled breather the operator hit when pane 4
    // dispatched while pane 0 was active.
    let in_scope = |id: &str, mid: Option<&str>| {
        !inline_shown.contains(id)
            && (pane_idx.is_none()
                || match mission {
                    Some(wanted) => mid == Some(wanted),
                    None => agent.is_none_or(|wanted| id == wanted),
                })
    };
    let any_remaining = state.agents.active_turns.keys().any(|id| {
        state
            .agents
            .agents_get(id)
            .is_some_and(|a| in_scope(id, a.current_mission.as_deref()))
    }) || queued_turns(state).any(|(id, mid)| in_scope(id, mid));
    let has_swarm_context =
        mission.is_some_and(|mid| state.agents.missions.iter().any(|m| m.id == mid && m.swarm));
    if any_remaining || (has_swarm_context && inline_shown.is_empty()) {
        combined.extend(breather_rows_for_user_prompt(
            state,
            swarm,
            pulse_on,
            width,
            true,
            &inline_shown,
        ));
    }

    if suppress_artifacts {
        for row in &mut combined {
            if matches!(row.kind, ThreadRowKind::ArtifactLink) {
                row.text = row.text.replace(" (see ARTIFACTS)", "");
                row.kind = ThreadRowKind::Agent;
            }
        }
    }
    combined
}

/// Shared fixed-width telemetry columns for a running turn and its final receipt.
pub(super) fn panel_row(
    width: usize,
    agent: &str,
    elapsed: &str,
    hb: &str,
    output: &str,
    kind: ThreadRowKind,
) -> ThreadRow {
    let metrics = [(elapsed, 6usize), (hb, 4), (output, 4)];
    let count = match width {
        0..=12 => 0,
        13..=19 => 1,
        20..=25 => 2,
        _ => 3,
    };
    let used: usize = metrics[..count].iter().map(|(_, n)| n + 1).sum();
    let agent_width = width.saturating_sub(used + 1).max(1);
    let mut text = pad_to_width(agent, agent_width);
    for (value, n) in &metrics[..count] {
        text.push(' ');
        text.push_str(&fit_right(value, *n));
    }
    ThreadRow {
        text: pad_to_width(&text, width),
        kind,
    }
}

// A watcher observation is workspace-wide and can come from another editor.
// File counts come only from provider reports. Neither is a runner heartbeat.
fn activity_row(
    state: &AppState,
    ids: &[String],
    mission: Option<&str>,
    width: usize,
    now: Instant,
) -> Option<ThreadRow> {
    if width < 15 {
        return None;
    }
    let mut active = ids.iter().filter_map(|id| {
        let turn = state.agents.active_turns.get(id)?;
        if turn.stage.as_deref() == Some("queued") {
            return None;
        }
        let lane = state.agents.agents_get(id)?;
        if mission.is_some() && lane.current_mission.as_deref() != mission {
            return None;
        }
        Some((lane, turn.started_at))
    });
    let (lane, mut start) = active.next()?;
    let (scope, reported) = if let Some(mid) = mission {
        for (_, other) in active {
            start = start.min(other);
        }
        ("Mission", state.genome_mission_modified.get(mid))
    } else {
        // A shared header cannot assign one lane's reports to a whole group.
        if active.next().is_some() {
            return None;
        }
        ("Agent", state.genome_turn_modified.get(&lane.id))
    };
    // Pane working directories may have no relation to the watched root.
    let watched = state.multipane.is_none()
        && lane
            .current_mission
            .as_ref()
            .and_then(|mid| state.agents.followup_workspaces.get(mid))
            .is_none_or(|root| root == &state.workspace_root);
    let seen = state
        .last_source_change_seen
        .filter(|at| watched && *at >= start);
    let files = reported.map_or(0, |paths| paths.len());
    if files == 0 && seen.is_none() && !state.debug {
        return None;
    }
    let noun = if files == 1 { "file" } else { "files" };
    let report = match files {
        0 if seen.is_none() => "No edits reported".to_owned(),
        0 => format!("{scope} reported 0 files"),
        n => format!("{scope} edits reported in {n} {noun}"),
    };
    // Keep exactly one row even when the age or the count gains digits.
    let text = if let Some(at) = seen {
        let age = format_duration_compact(now.saturating_duration_since(at));
        let full = format!("Workspace source change seen {age} ago · {report}");
        if full.width() <= width {
            full
        } else {
            let short = format!("Disk change · {files} reported");
            if short.width() <= width {
                short
            } else {
                "Disk change".into()
            }
        }
    } else if watched && width >= "Watching workspace sources · ".width() + report.width() {
        format!("Watching workspace sources · {report}")
    } else if report.width() <= width {
        report
    } else {
        let compact = format!("Edit reports · {files} {noun}");
        if compact.width() <= width {
            compact
        } else {
            format!("{files} reported")
        }
    };
    Some(if state.debug {
        ThreadRow {
            text: pad_to_width(&text, width),
            kind: ThreadRowKind::StatusSubRow,
        }
    } else {
        live_detail(&text, width)
    })
}

pub(super) fn inline_breather_rows(
    state: &AppState,
    agent_ids: &[String],
    pulse_on: bool,
    width: usize,
    mission: Option<&str>,
) -> Vec<ThreadRow> {
    let now = Instant::now();
    let width = width.max(1);
    let seed_id = agent_ids.first().map(String::as_str);
    let ecg = ecg_indicator(state.metrics.frame_count, seed_id, pulse_on, true);

    let mut rows = Vec::new();
    rows.push(heading(ecg, "Working ...", width, None));
    rows.extend(activity_row(state, agent_ids, mission, width, now));
    append_turns(&mut rows, state, agent_ids, width, mission, &HashMap::new());
    rows
}

/// The owner, task and public progress share the same left margin.
pub(super) const WIDE_TURN: usize = 18;

fn live_detail(text: &str, width: usize) -> ThreadRow {
    ThreadRow {
        text: super::finished::fit(text, width),
        kind: ThreadRowKind::LiveDetail,
    }
}

/// One line when the task and its owner both fit. On smaller panes the
/// task moves under the owner and the worker name takes priority over the model.
fn live_turn(
    rows: &mut Vec<ThreadRow>,
    width: usize,
    badge: &str,
    activity: &str,
    turn: Option<&nit_core::state::AgentTurnState>,
    now: Instant,
    update: Option<&str>,
) {
    let update = update.filter(|text| super::progress::visible(text, width));
    let frame = update.and_then(|_| super::progress::frame_width(width));
    let header_width = frame.map_or(width, |w| usize::from(w) - 3);
    let queued = turn.is_none_or(|t| t.stage.as_deref() == Some("queued"));
    let late = turn
        .filter(|_| !queued)
        .map(|t| now.saturating_duration_since(t.last_heartbeat_at))
        .filter(|age| age.as_secs() >= 5);
    let marker = match (late.is_some(), queued) {
        (true, _) => "!",
        (_, true) => "○",
        _ => "●",
    };
    let mut text = if width >= WIDE_TURN {
        format!("  {marker}  ")
    } else if width >= 3 {
        format!("{marker} ")
    } else {
        String::new()
    };
    let marker_end = text.len();
    let room = header_width.saturating_sub(text.width() + 1);
    let age = match (turn, late) {
        (_, Some(age)) => {
            let elapsed = format_duration_compact(age);
            if room < 26 || room < "No heartbeat · ".width() + elapsed.width() + 6 {
                format!("Late {elapsed}")
            } else {
                format!("No heartbeat · {elapsed}")
            }
        }
        (Some(t), _) if !queued => {
            format_duration_compact(now.saturating_duration_since(t.started_at))
        }
        _ => "Queued".to_owned(),
    };
    let callsign = badge.split_once(" · ").map(|(name, _)| name);
    let show_age =
        frame.is_some() || room >= age.width() + 2 + callsign.map_or(4, UnicodeWidthStr::width);
    let available = room.saturating_sub(if show_age { age.width() + 2 } else { 0 });
    let owner = if badge.width() > available {
        callsign.unwrap_or(badge)
    } else {
        badge
    };
    let owner_width = owner.width();
    if owner_width > available && available > 0 {
        text.push_str(&super::finished::fit(owner, available - 1));
        text.push('…');
    } else {
        text.push_str(&super::finished::fit(owner, available));
    }
    let title_end = text.len();
    let mut below = None;
    if !activity.is_empty() && !queued {
        let len = activity.width();
        if owner_width + 3 + len <= available {
            text.push_str(" · ");
            text.push_str(activity);
        } else if len > room && room > 1 {
            let short = super::finished::fit(activity, room - 1);
            let prefix = short
                .rsplit_once(' ')
                .map(|(whole, _)| whole)
                .filter(|whole| whole.width() + 10 >= room)
                .unwrap_or(&short);
            below = Some(format!("{}…", prefix.trim_end()));
        } else {
            below = Some(super::finished::fit(activity, room));
        }
    }
    let mut frame_clock = None;
    if show_age {
        text.push_str(&" ".repeat(header_width.saturating_sub(text.width() + age.width() + 1)));
        frame_clock = frame.and_then(|_| std::num::NonZeroUsize::new(text.len()));
        text.push_str(&age);
    }
    rows.push(ThreadRow {
        text,
        kind: ThreadRowKind::LiveTurn {
            marker_end,
            title_end,
            warning: late.is_some(),
            frame_clock,
        },
    });
    // A long task must never push a missing-heartbeat warning off the edge.
    let note = if late.is_some() && !show_age {
        match below {
            Some(s) if room > age.width() + 3 => Some(format!("{age} · {s}")),
            _ => Some(age),
        }
    } else {
        below
    };
    if let Some(note) = note.filter(|s| !s.is_empty()) {
        if update.is_some() {
            rows.push(super::progress::detail(&note, width));
        } else {
            let indent = if width >= WIDE_TURN { "     " } else { "  " };
            rows.push(live_detail(&format!("{indent}{note}"), width));
        }
    }
    if let Some(text) = update {
        super::progress::append(rows, badge, text, width);
    }
}

fn heading(
    ecg: &str,
    label: &str,
    width: usize,
    progress: Option<(usize, usize, usize)>,
) -> ThreadRow {
    let mut text = format!("  {ecg}  {label}");
    if let Some((done, total, failed)) = progress {
        let mut count = format!("Tasks {done}/{total}");
        let failures = if failed > 0 {
            format!(" · {failed} failed")
        } else {
            String::new()
        };
        if count.width() + failures.width() + " done".len() <= width {
            count.push_str(" done");
        }
        if count.width() + failures.width() <= width {
            count.push_str(&failures);
        } else if failed > 0 {
            count = format!("Tasks failed {failed}");
        } else {
            // Don't turn a clipped denominator into a smaller task count.
            count = "Tasks".into();
        }
        let title = label.trim_end_matches(" ...");
        text = format!("  {ecg}  {title}");
        if text.width() + count.width() + 3 > width {
            text = title.to_owned();
        }
        let gap = width.saturating_sub(text.width() + count.width() + 1);
        if gap >= 14 {
            let filled = done.saturating_mul(10) / total;
            text.push_str(&" ".repeat(gap - 12));
            text.push_str(&"━".repeat(filled));
            text.push_str(&"─".repeat(10 - filled));
            text.push_str("  ");
        } else if gap >= 2 {
            text.push_str(&" ".repeat(gap));
        } else {
            text.clear();
        }
        text.push_str(&count);
    }
    ThreadRow {
        text: super::finished::fit(&text, width),
        kind: ThreadRowKind::Breather,
    }
}

// Only the team limit includes the planner. Worker usage spans the current
// task graph, while active workers and queued turns are live counts.
fn append_team_summary(
    rows: &mut Vec<ThreadRow>,
    width: usize,
    limit: usize,
    used: usize,
    active: usize,
    queued: usize,
) {
    let capacity = format!("Up to {limit} agents incl. planner");
    // Keep complete labels and numbers together, even in split panes.
    let indent = if width >= WIDE_TURN { "  " } else { "" };
    let room = width - indent.len();
    let usage = format!("{used} worker{} used", if used == 1 { "" } else { "s" });
    let usage = if usage.len() <= room {
        usage
    } else {
        format!("Used {used}")
    };
    let waiting = (queued > 0).then(|| {
        let label = format!("{queued} queued turn{}", if queued == 1 { "" } else { "s" });
        if label.len() <= room {
            label
        } else {
            format!("{queued} queued")
        }
    });
    let mut line = if capacity.len() <= room {
        capacity
    } else {
        format!("Team max {limit}")
    };
    for part in [usage, format!("{active} active")]
        .into_iter()
        .chain(waiting)
    {
        if line.width() + 3 + part.len() <= room {
            line.push_str(" · ");
            line.push_str(&part);
        } else {
            if line.width() <= room {
                rows.push(live_detail(&format!("{indent}{line}"), width));
            }
            line = part;
        }
    }
    if line.width() <= room {
        rows.push(live_detail(&format!("{indent}{line}"), width));
    }
}

fn append_turns(
    rows: &mut Vec<ThreadRow>,
    state: &AppState,
    agent_ids: &[String],
    width: usize,
    mission: Option<&str>,
    running: &HashMap<&str, &crate::swarm::SwarmTask>,
) {
    if agent_ids.is_empty() {
        return;
    }
    let now = Instant::now();
    if state.debug {
        rows.push(panel_row(
            width,
            "AGENT",
            "ELAP",
            "HB",
            "OUT",
            ThreadRowKind::StatusHeader,
        ));
    }
    for id in agent_ids {
        let agent = state.agents.agents_get(id.as_str());
        let badge = agent
            .map(agent_roster_label)
            .unwrap_or_else(|| id.to_string());
        let turn = state.agents.active_turns.get(id.as_str());
        let stage_raw = if let Some(turn) = turn {
            turn.stage.as_deref().unwrap_or("starting")
        } else {
            "queued"
        };
        let stage = agent
            .map(|a| format_agent_stage_label(state, a, stage_raw))
            .unwrap_or_else(|| stage_raw.to_string());
        let stage = if let Some(task) = running.get(id.as_str()) {
            let title = task.title.trim();
            let title = if title.is_empty() { &task.id } else { title };
            let title = title
                .chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect::<String>();
            if matches!(stage_raw, "Turn started" | "starting" | "Working") {
                title
            } else {
                format!("{stage}  ·  {title}")
            }
        } else {
            stage
        };
        let progress = turn
            .filter(|_| stage_raw != "queued")
            .filter(|_| agent.is_some_and(|a| !a.shadow && a.current_mission.as_deref() == mission))
            .and_then(|turn| turn.progress_for(mission));
        if !state.debug {
            let activity = if !running.contains_key(id.as_str())
                && matches!(
                    stage_raw,
                    "Turn started" | "starting" | "Working" | "running"
                ) {
                ""
            } else {
                stage.as_str()
            };
            live_turn(rows, width, &badge, activity, turn, now, progress);
            continue;
        }
        let suppress = stage_raw == "queued";
        let (elapsed_s, hb_s, out_s) = if suppress {
            ("--".into(), "--".into(), "--".into())
        } else {
            let elapsed = turn.and_then(|t| now.checked_duration_since(t.started_at));
            let hb = turn
                .and_then(|t| now.checked_duration_since(t.last_heartbeat_at))
                .map(|d| d.as_secs());
            let out = turn
                .and_then(|t| now.checked_duration_since(t.last_output_at))
                .map(|d| d.as_secs());
            (
                elapsed
                    .map(format_duration_compact)
                    .unwrap_or_else(|| "--".into()),
                hb.map(|s| format!("{s}s")).unwrap_or_else(|| "--".into()),
                out.map(|s| format!("{s}s")).unwrap_or_else(|| "--".into()),
            )
        };
        rows.push(panel_row(
            width,
            &badge,
            &elapsed_s,
            &hb_s,
            &out_s,
            ThreadRowKind::StatusRow,
        ));
        rows.push(ThreadRow {
            text: pad_to_width(&format!("↳ {stage}"), width),
            kind: ThreadRowKind::StatusSubRow,
        });
        if let Some(text) = progress {
            super::progress::append_debug(rows, &badge, text, width);
        }
    }
}

pub(super) fn breather_rows_for_user_prompt(
    state: &AppState,
    swarm: Option<&SwarmRuntime>,
    pulse_on: bool,
    width: usize,
    pane_isolate: bool,
    inline_shown: &HashSet<&str>,
) -> Vec<ThreadRow> {
    let mission_ctx = state.agents.selected_context_mission();
    let agent_ctx = state.agents.selected_context_agent();
    let width = width.max(1);
    let mission = mission_ctx.and_then(|mid| {
        state
            .agents
            .missions
            .iter()
            .find(|m| m.id == mid && m.swarm)
    });
    let swarm_mission_id = mission.map(|m| m.id.as_str());
    // Show actual work in stable roster order. The planning pool can be
    // much larger than the number of agents that ever receive a task.
    let mut queued = HashSet::new();
    let mut queued_turn_count = 0;
    for (agent, mid) in queued_turns(state) {
        if mission_ctx.is_none() || mid == mission_ctx || (!pane_isolate && mission.is_none()) {
            queued.insert(agent);
            queued_turn_count += 1;
        }
    }
    let mut ordered_ids = Vec::new();
    let mut waiting = Vec::new();
    let mut shadow_active = false;
    let mut shadow_queued = false;
    for agent in &state.agents.agents {
        let id = agent.id.as_str();
        // Another worker may need this block even though this one already
        // has a place under its own prompt.
        if inline_shown.contains(id) {
            continue;
        }
        let active = state.agents.active_turns.contains_key(id);
        let in_queue = queued.contains(id);
        if !active && !in_queue {
            continue;
        }
        if agent.shadow {
            if agent_ctx.is_none_or(|ctx| {
                crate::shadow::parse_shadow_lane_id(id).is_some_and(|(base, _, _)| base == ctx)
            }) && swarm_mission_id
                .is_none_or(|mid| agent.current_mission.as_deref() == Some(mid) || in_queue)
            {
                shadow_active |= active;
                shadow_queued |= in_queue;
            }
            continue;
        }
        let in_context = if mission_ctx.is_some() {
            agent.current_mission.as_deref() == mission_ctx
        } else {
            agent_ctx.is_none_or(|ctx| id == ctx || chat_clone_base_id(id) == Some(ctx))
        };
        let include_others = !pane_isolate && mission.is_none();
        if active && (in_context || include_others) {
            if state.agents.active_turns[id].stage.as_deref() == Some("queued") {
                waiting.push(agent.id.clone());
                // The provider has accepted this turn but hasn't started it.
                queued_turn_count += 1;
            } else {
                ordered_ids.push(agent.id.clone());
            }
        } else if in_queue && (mission_ctx.is_some() || in_context || include_others) && !active {
            waiting.push(agent.id.clone());
        }
    }
    let active_count = ordered_ids.len();
    let any_active = active_count > 0 || shadow_active;
    let any_queued = !waiting.is_empty() || shadow_queued;
    ordered_ids.append(&mut waiting);
    if ordered_ids.is_empty() && mission.is_none() && !any_active && !any_queued {
        return Vec::new();
    }
    let all_swarm_done = mission.is_some_and(|m| match swarm {
        Some(runtime) => runtime.mission_is_complete(&m.id),
        None => {
            let reported: HashSet<_> = state
                .agents
                .messages
                .iter()
                .filter(|msg| msg.mission_id.as_deref() == Some(&m.id))
                .filter_map(|msg| msg.agent_id.as_deref())
                .collect();
            !m.assigned_agents.is_empty()
                && m.assigned_agents
                    .iter()
                    .all(|id| reported.contains(id.as_str()))
        }
    });
    let completion = swarm_mission_id.and_then(|mid| swarm.and_then(|s| s.completion_label(mid)));
    let swarm_mission_complete = completion.is_some();
    let working = any_active || any_queued;
    let swarm_phase = swarm_mission_id.and_then(|mid| swarm.and_then(|s| s.swarm_stage_label(mid)));
    let swarm_hint = swarm_mission_id.and_then(|mid| swarm.and_then(|s| s.swarm_stage_hint(mid)));
    let is_swarm = swarm_mission_id.is_some();
    let shadow_stage = crate::shadow::shadow_stage_label_from_state(state, agent_ctx);
    // Aborted takes priority over every other stage label. After
    // `/abort`, runner CancelTurn commands take ~50 ms to kill the
    // subprocesses and emit TurnFailed; during that window the
    // active_turns / queued_*_turns vectors aren't fully drained, so
    // `any_active || any_queued` would otherwise mask the abort.
    let base_label: std::borrow::Cow<'_, str> = if let Some(done) = completion {
        done.into()
    } else if !is_swarm && shadow_stage.is_some() {
        format!("{} ...", shadow_stage.unwrap()).into()
    } else if any_active || any_queued {
        match swarm_phase {
            Some("PLAN") => "Planning ...".into(),
            Some("VERIFY" | "PROOF") => "Verifying ...".into(),
            Some("SYNTH") => "Synthesizing ...".into(),
            Some("EXEC") => swarm_exec_label(state, &ordered_ids, swarm).into(),
            _ if is_swarm && any_active => swarm_exec_label(state, &ordered_ids, swarm).into(),
            _ if any_active => "Working ...".into(),
            _ => "Queued ...".into(),
        }
    } else if is_swarm && swarm_hint.is_some() {
        match swarm_phase {
            Some("VERIFY" | "PROOF") => "Verifying ...".into(),
            Some("SYNTH") => "Synthesizing ...".into(),
            _ => "Waiting ...".into(),
        }
    } else if is_swarm && all_swarm_done {
        "Done".into()
    } else if is_swarm {
        "Waiting ...".into()
    } else {
        "Working ...".into()
    };
    let label: std::borrow::Cow<'_, str> = match swarm_hint {
        Some(hint) if base_label.ends_with("...") => {
            let trimmed = base_label.trim_end_matches("...").trim_end();
            format!("{trimmed} ({hint}) ...").into()
        }
        _ => base_label,
    };

    // A summary can arrive before verification finishes. Keep the live
    // roster until the runtime records a terminal mission outcome.
    if state.station_chat_center() && swarm_mission_complete && !working {
        return vec![live_detail(&format!("  Mission · {label}"), width)];
    }

    // Cap the breather agent table to a manageable height. With many
    // clones, this view would otherwise dominate the
    // chat pane. `NIT_ROSTER_NO_TRUNCATE=1` opts out of the cap.
    const BREATHER_VISIBLE_AGENTS: usize = 6;
    let cap = if super::super::agent_ops_view::roster_truncation_disabled() {
        ordered_ids.len()
    } else {
        BREATHER_VISIBLE_AGENTS
    };
    let visible_count = ordered_ids.len().min(cap);
    let hidden_agent_count = ordered_ids.len() - visible_count;
    let visible_ids = &ordered_ids[..visible_count];

    let seed_id = ordered_ids.first().map(String::as_str);
    let animating = !matches!(label.as_ref(), "Done" | "Aborted" | "Failed" | "Error");
    let ecg = ecg_indicator(state.metrics.frame_count, seed_id, pulse_on, animating);
    let live = swarm_mission_id.zip(swarm);
    let mut rows = vec![heading(
        ecg,
        &label,
        width,
        live.and_then(|(mid, s)| s.task_progress(mid)),
    )];
    let mut running = HashMap::new();
    let mut writing = false;
    if let Some((mid, runtime)) = live {
        for task in runtime.running_tasks(mid) {
            writing |= task.writes;
            running.insert(task.agent_id.as_str(), task);
        }
        if let Some(team) = runtime
            .session_config(mid)
            .filter(|_| !swarm_mission_complete)
        {
            // Exclude the planner even if it reviews a task. A direct
            // conversation or a gate check isn't a worker task either.
            let active = ordered_ids[..active_count]
                .iter()
                .filter(|id| **id != team.planner_agent_id && running.contains_key(id.as_str()))
                .count();
            append_team_summary(
                &mut rows,
                width,
                team.size,
                runtime.dispatched_worker_count(mid),
                active,
                queued_turn_count,
            );
        }
    }
    if mission.is_none() || writing {
        rows.extend(activity_row(
            state,
            &ordered_ids,
            swarm_mission_id,
            width,
            Instant::now(),
        ));
    }
    append_turns(&mut rows, state, visible_ids, width, mission_ctx, &running);
    if hidden_agent_count > 0 {
        rows.push(live_detail(
            &format!("  ↳ {hidden_agent_count} more"),
            width,
        ));
    }
    if let Some(mid) = swarm_mission_id {
        append_swarm_meta_footer_rows(&mut rows, state, mid, width, swarm);
    }
    rows
}
