use std::time::{Duration, Instant};

use crate::swarm::SWARM_CLONE_INFIX;
use crate::vitals::{AgentVitalsState, DiagSeverity, LabVitalsSnapshot, VitalsState};
use nit_core::{
    AgentAlertSeverity, AgentBusEvent, AgentDiagnosticEvent, AgentStatus, AppState,
    McpConnectionState, OPERATOR_CANCEL_TURN_MESSAGE,
};

use super::chat_cursor::timestamp_label;

pub(super) fn record_log_line_vitals(vitals: &mut VitalsState, now: Instant, line: &str) {
    let (level, fatal) = log_diagnostic(line);
    if let Some(severity) = level {
        vitals.record_diag_event(now, severity);
    }
    if fatal {
        vitals.mark_fatal(now);
    }
}

pub(super) fn append_log_to_agent_diagnostics(state: &mut AppState, line: &str) {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return;
    }
    let severity = match log_diagnostic(trimmed).0 {
        Some(DiagSeverity::Error) => AgentAlertSeverity::Error,
        Some(DiagSeverity::Warn) => AgentAlertSeverity::Warn,
        None => AgentAlertSeverity::Info,
    };
    state.agents.diag_events.push(AgentDiagnosticEvent {
        severity,
        source: "runtime".into(),
        message: trimmed.to_string(),
        at: timestamp_label(state),
    });
    let len = state.agents.diag_events.len();
    if len > 512 {
        state.agents.diag_events.drain(0..len - 512);
    }
}

pub(super) fn record_agent_bus_vitals(vitals: &mut VitalsState, event: &AgentBusEvent) {
    let now = Instant::now();
    match event {
        // Match the bus's soft-cancel path for operator and transport stops.
        AgentBusEvent::TurnFailed { message, .. }
            if message == OPERATOR_CANCEL_TURN_MESSAGE
                || nit_core::agent_bus::is_runner_internal_cancel(message) => {}
        AgentBusEvent::TurnFailed { .. } => vitals.record_diag_event(now, DiagSeverity::Error),
        AgentBusEvent::TurnLog { message, .. } => {
            let lowered = message.to_ascii_lowercase();
            if lowered.contains("error") || lowered.contains("failed") {
                vitals.record_diag_event(now, DiagSeverity::Warn);
            }
        }
        AgentBusEvent::AlertAppend { alert } => match alert.severity {
            AgentAlertSeverity::Error => vitals.record_diag_event(now, DiagSeverity::Error),
            AgentAlertSeverity::Warn => vitals.record_diag_event(now, DiagSeverity::Warn),
            AgentAlertSeverity::Info => {}
        },
        AgentBusEvent::DiagnosticAppend { event: diag } => match diag.severity {
            AgentAlertSeverity::Error => vitals.record_diag_event(now, DiagSeverity::Error),
            AgentAlertSeverity::Warn => vitals.record_diag_event(now, DiagSeverity::Warn),
            AgentAlertSeverity::Info => {}
        },
        _ => {}
    }
}

// Strip the `#swarm-<mission>-` segment so log output reads as
// `claude-opus-4-7#clone-01` instead of
// `claude-opus-4-7#swarm-mis-001-clone-01`. Mirrors the compaction used in
// the signals/claims overlay.
pub(super) fn compact_agent_id_for_log(id: &str) -> String {
    let Some((base, rest)) = id.split_once(SWARM_CLONE_INFIX) else {
        return id.to_string();
    };
    let Some(first_dash) = rest.find('-') else {
        return id.to_string();
    };
    let after_first = &rest[first_dash + 1..];
    let Some(second_dash_rel) = after_first.find('-') else {
        return id.to_string();
    };
    let suffix = &after_first[second_dash_rel + 1..];
    if suffix.is_empty() {
        id.to_string()
    } else {
        format!("{base}#{suffix}")
    }
}

pub(super) fn tick_agent_turn_liveness(state: &mut AppState) {
    // Backends can emit periodic `TurnHeartbeat` events. Use those to keep the roster "HB"
    // column honest and to surface stalls when heartbeats stop.
    if state.agents.active_turns.is_empty() {
        return;
    }
    let now = Instant::now();
    let (agents, active_turns) = {
        let agents_state = &mut state.agents;
        (&mut agents_state.agents, &agents_state.active_turns)
    };
    for agent in agents.iter_mut() {
        if !matches!(agent.status, AgentStatus::Running) {
            continue;
        }
        let Some(turn) = active_turns.get(&agent.id) else {
            continue;
        };
        let age = now
            .checked_duration_since(turn.last_heartbeat_at)
            .or_else(|| now.checked_duration_since(turn.started_at))
            .map(|d| d.as_secs())
            .unwrap_or(0);
        agent.heartbeat_age_secs = age;
    }
}

pub(super) fn status_looks_busy(status_text: &str) -> bool {
    let lower = status_text.to_ascii_lowercase();
    lower.contains("queued")
        || lower.contains("running")
        || lower.contains("loading")
        || lower.contains("pending")
        || lower.contains("preparing")
        || lower.contains("started")
        || lower.contains("busy")
}

pub(super) fn sample_agent_vitals(
    state: &AppState,
    vitals: &mut VitalsState,
    now: Instant,
    dt: Duration,
) -> LabVitalsSnapshot {
    // A queued placeholder has no runner yet. Sample only live turns, using
    // the oldest pulse so a healthy sibling can't mask a stalled runner.
    let agents = &state.agents;
    let mut running_agents = 0;
    let hb_age = agents
        .active_turns
        .iter()
        .filter(|(id, _)| {
            agents
                .agents_get(id)
                .is_some_and(|lane| lane.status == AgentStatus::Running)
        })
        .map(|(_, turn)| {
            running_agents += 1;
            turn.last_heartbeat_at
        })
        .min()
        .map(|pulse| now.saturating_duration_since(pulse));
    let agent = AgentVitalsState {
        enabled: !agents.agents.is_empty(),
        connected: agents.mcp.state == McpConnectionState::Connected,
        connection_error: agents.mcp.state == McpConnectionState::Error,
        active_tasks: hb_age.is_some(),
    };
    let mut snapshot = vitals.sample(now, dt, agent.active_tasks, hb_age, agent);
    snapshot.running_agents = running_agents;
    snapshot
}

// The non-ANSI tracing formatter emits "[timestamp] LEVEL target: message".
// Only Nit’s panic hook emits these error records. Paths and arbitrary
// payloads (including source code) must never latch the critical badge.
fn log_diagnostic(line: &str) -> (Option<DiagSeverity>, bool) {
    let mut fields = line.split_ascii_whitespace();
    let first = fields.next().unwrap_or_default();
    let level = if first.starts_with(|ch: char| ch.is_ascii_digit()) {
        fields.next().unwrap_or_default()
    } else {
        first
    };
    match level {
        "ERROR" => {
            let target = fields.next().unwrap_or_default();
            let fatal =
                target == "nit::logging:" && matches!(fields.next(), Some("PANIC:" | "BACKTRACE:"));
            (Some(DiagSeverity::Error), fatal)
        }
        "WARN" => (Some(DiagSeverity::Warn), false),
        _ => (None, false),
    }
}
