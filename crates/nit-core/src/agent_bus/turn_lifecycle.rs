use std::time::Instant;

use crate::state::{
    AgentAlertSeverity, AgentDiagnosticEvent, AgentStatus, AgentTurnProgress, AgentTurnState,
    AppState,
};

use super::helpers::{backend_source_for_agent, timestamp_label};

pub(super) fn handle_turn_started(
    state: &mut AppState,
    agent_id: &str,
    mission_id: &Option<String>,
) {
    super::turn_error::clear_turn_failure_banner(state, agent_id, mission_id.as_deref());
    let now = Instant::now();
    state.agents.active_turns.insert(
        agent_id.to_string(),
        AgentTurnState {
            progress: None,
            started_at: now,
            last_heartbeat_at: now,
            last_output_at: now,
            stage: None,
        },
    );
    let at = timestamp_label(state);
    if let Some(agent) = state.agents.agents_get_mut(agent_id) {
        agent.status = AgentStatus::Running;
        agent.queue_len = agent.queue_len.max(1);
        agent.heartbeat_age_secs = 0;
        agent.current_mission = mission_id.clone();
    }

    if let Some(mid) = mission_id.as_deref() {
        // A start already in the event queue can arrive after an operator abort.
        let mission_match = state
            .agents
            .missions
            .iter_mut()
            .find(|mission| mission.id == mid && mission.status != "ABORTED");
        if let Some(mission) = mission_match {
            mission.status = "RUNNING".into();
            mission.updated_at = at;
        }
    }

    state.genome_eval_batches.remove(agent_id);
    state
        .genome_turn_modified
        .entry(agent_id.to_string())
        .or_default()
        .clear();
    state.genome_turn_active.insert(agent_id.to_string());
}

pub(super) fn handle_turn_heartbeat(
    state: &mut AppState,
    agent_id: &str,
    mission_id: &Option<String>,
) {
    // Only TurnStarted establishes ownership. Late telemetry must never
    // move a shared lane to a different mission or invalidate an abort.
    if state
        .agents
        .agents_get(agent_id)
        .and_then(|agent| agent.current_mission.as_deref())
        != mission_id.as_deref()
    {
        return;
    }
    if let Some(turn) = state.agents.active_turns.get_mut(agent_id) {
        turn.last_heartbeat_at = Instant::now();
        if let Some(agent) = state.agents.agents_get_mut(agent_id) {
            agent.heartbeat_age_secs = 0;
        }
    }
}

pub(super) fn handle_turn_stage(
    state: &mut AppState,
    agent_id: &str,
    mission_id: &Option<String>,
    stage: &str,
) {
    // Completion is applied by the typed terminal event. An informational
    // protocol marker can arrive while another turn on the same lane is active.
    if matches!(stage, "turn.completed" | "turn_completed")
        || state
            .agents
            .agents_get(agent_id)
            .and_then(|agent| agent.current_mission.as_deref())
            != mission_id.as_deref()
    {
        return;
    }
    if let Some(turn) = state.agents.active_turns.get_mut(agent_id) {
        turn.last_output_at = Instant::now();
        turn.stage = Some(stage.to_string());
    }
}

pub(super) fn handle_progress(
    state: &mut AppState,
    id: &str,
    mission: Option<&str>,
    message: &str,
) {
    let Some(agent) = state.agents.agents_get(id) else {
        return;
    };
    if agent.current_mission.as_deref() != mission {
        return;
    }
    let Some(turn) = state.agents.active_turns.get_mut(id) else {
        return;
    };
    if turn.stage.as_deref() == Some("queued") {
        return;
    }
    // Preserve paragraphs, but never interpret terminal or bidi controls.
    let mut text = String::new();
    let mut separator = None;
    for ch in super::bounded_progress(message).chars() {
        match ch {
            '\n' => separator = Some('\n'),
            '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => (),
            c if c.is_whitespace() || c.is_control() => {
                separator.get_or_insert(' ');
            }
            _ => {
                if let Some(space) = separator.take() {
                    if !text.is_empty() {
                        text.push(space);
                    }
                }
                text.push(ch);
            }
        }
    }
    if !text.is_empty() && turn.progress_for(mission) != Some(text.as_str()) {
        turn.progress = Some(AgentTurnProgress {
            mission_id: mission.map(str::to_owned),
            text,
        });
        if matches!(
            turn.stage.as_deref(),
            None | Some("starting" | "Starting" | "Turn started")
        ) {
            turn.stage = Some("Working".into());
        }
        turn.last_output_at = Instant::now();
    }
}

pub(super) fn handle_turn_log(state: &mut AppState, agent_id: &str, message: &str) {
    let source = backend_source_for_agent(state, agent_id);
    if let Some(turn) = state.agents.active_turns.get_mut(agent_id) {
        turn.last_output_at = Instant::now();
    }
    let lowered = message.to_ascii_lowercase();
    let severity = if lowered.contains("error") || lowered.contains("failed") {
        AgentAlertSeverity::Warn
    } else {
        AgentAlertSeverity::Info
    };
    state.agents.diag_events.push(AgentDiagnosticEvent {
        severity,
        source: source.into(),
        message: format!("[{agent_id}] {message}"),
        at: timestamp_label(state),
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_progress_advances_startup_without_replacing_tool_activity() {
        let mut state = crate::test_helpers::test_state();
        let lane = "codex-test";
        crate::test_helpers::add_codex_agent(&mut state, lane);
        handle_turn_started(&mut state, lane, &None);
        handle_progress(&mut state, lane, None, " \n\t");
        assert_eq!(state.agents.active_turns[lane].stage, None);
        handle_progress(&mut state, lane, None, "Checking the build.");
        assert_eq!(
            state.agents.active_turns[lane].stage.as_deref(),
            Some("Working")
        );
        handle_turn_stage(&mut state, lane, &None, "Running a command");
        handle_progress(&mut state, lane, None, "Testing the fix.");
        let turn = &state.agents.active_turns[lane];
        assert_eq!(turn.stage.as_deref(), Some("Running a command"));
        assert_eq!(turn.progress_for(None), Some("Testing the fix."));

        handle_turn_started(&mut state, lane, &None);
        handle_turn_stage(&mut state, lane, &None, "queued");
        handle_progress(&mut state, lane, None, "Late update");
        assert!(state.agents.active_turns[lane].progress.is_none());
    }

    #[test]
    fn progress_stays_with_its_mission_when_the_lane_moves() {
        let mut state = crate::test_helpers::test_state();
        let lane = "codex-test";
        crate::test_helpers::add_codex_agent(&mut state, lane);
        handle_turn_started(&mut state, lane, &Some("alpha".into()));
        handle_turn_stage(&mut state, lane, &Some("alpha".into()), "Turn started");
        handle_progress(&mut state, lane, Some("alpha"), "Checking files.");
        handle_turn_heartbeat(&mut state, lane, &Some("beta".into()));
        let turn = &state.agents.active_turns[lane];
        assert_eq!(turn.stage.as_deref(), Some("Working"));
        assert!(turn.progress_for(Some("beta")).is_none());
        assert_eq!(turn.progress_for(Some("alpha")), Some("Checking files."));
        handle_turn_started(&mut state, lane, &Some("beta".into()));
        assert!(state.agents.active_turns[lane].progress.is_none());
    }

    #[test]
    fn previous_completion_marker_does_not_replace_the_new_turn_activity() {
        let mut state = crate::test_helpers::test_state();
        let lane = "codex-test";
        handle_turn_started(&mut state, lane, &None);
        handle_turn_stage(&mut state, lane, &None, "item.started(command)");
        handle_turn_started(&mut state, lane, &None);
        handle_turn_stage(&mut state, lane, &None, "turn.completed");
        assert_eq!(state.agents.active_turns[lane].stage, None);
        handle_turn_stage(&mut state, lane, &None, "item_completed(command)");
        handle_turn_stage(&mut state, lane, &None, "turn_completed");
        assert_eq!(
            state.agents.active_turns[lane].stage.as_deref(),
            Some("item_completed(command)")
        );
    }
}
