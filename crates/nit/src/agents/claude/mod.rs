mod binary;
mod probe;

pub(super) use probe::probe_claude_models;

#[cfg(test)]
pub(crate) use binary::{parse_claude_models_from_binary, select_current_claude_models};
#[cfg(test)]
pub(crate) use probe::parse_effort_choices_from_help;

pub(super) fn claude_lane() -> nit_core::AgentLane {
    nit_core::AgentLane {
        id: "claude".into(),
        role: "Claude".into(),
        lane: "Claude".into(),
        kind: nit_core::AgentLaneKind::Claude,
        status: nit_core::AgentStatus::Idle,
        heartbeat_age_secs: 0,
        queue_len: 0,
        current_mission: None,
        last_message: "Claude backend detected.".into(),
        shadow: false,
    }
}

pub(super) fn load_only_claude_agents(cli_available: bool) -> nit_core::AgentsState {
    let mut agents = nit_core::AgentsState::default();
    if !cli_available {
        agents.alerts.push(nit_core::AgentAlert {
            severity: nit_core::AgentAlertSeverity::Warn,
            source: "claude".into(),
            message: "Claude CLI not found in PATH.".into(),
            at: "t+0".into(),
        });
        return agents;
    }
    agents.agents.push(claude_lane());
    agents.rebuild_agents_index();
    agents.selected_agent = Some("claude".into());
    agents.roster_selected = 0;
    agents
}

pub(super) fn populate_claude_model_metadata(
    roster: &mut nit_core::AgentsState,
    metadata: nit_core::BackendModelsMetadata,
) {
    roster.claude_effective_context_window_tokens = metadata.effective_context_window_tokens;
    roster.claude_supported_efforts = metadata.supported_efforts;
    roster.claude_default_effort = metadata.default_effort;
    roster.claude_selected_effort = metadata.selected_effort;
}
