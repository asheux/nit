mod cache;
mod claude;
mod codex;
mod discover;
mod gemini;

pub(crate) use discover::preferred_path_for_executable;

#[cfg(test)]
pub(crate) use claude::{
    parse_claude_models_from_binary, parse_effort_choices_from_help, select_current_claude_models,
};
#[cfg(test)]
pub(crate) use gemini::{parse_gemini_models_from_source, select_current_gemini_models};

use nit_core::{
    AgentAlert, AgentAlertSeverity, AgentLane, AgentLaneKind, AgentStatus, AgentsState, BackendKind,
};

use crate::cli::AgentsArg;

const LOCAL_LANE_ID: &str = "local";

pub(crate) fn claude_executable() -> Option<std::path::PathBuf> {
    // A relative PATH entry must still resolve against the launch directory
    // when a Claude turn runs in a different pane or worktree.
    std::path::absolute(discover::find_executable_in_path("claude")?).ok()
}

pub(crate) fn init_agents(backend_selection: AgentsArg) -> AgentsState {
    // CLI availability is cheap (a few `which`-style PATH walks). Keep it
    // synchronous so the rest of init has accurate booleans to branch on.
    let codex_path = discover::find_executable_in_path("codex");
    let claude_path = claude_executable();
    let gemini_path = discover::find_executable_in_path("gemini");
    let codex_detected = codex_path.is_some();
    let claude_detected = claude_path.is_some();
    let gemini_detected = gemini_path.is_some();

    let mut roster = load_roster_for(backend_selection, codex_detected, claude_detected);
    roster.codex_cli_available = codex_detected;
    roster.claude_cli_available = claude_detected;
    roster.gemini_cli_available = gemini_detected;

    if matches!(backend_selection, AgentsArg::All | AgentsArg::Claude) {
        if let Some(path) = claude_path {
            if let Some((models, metadata)) = cache::load(BackendKind::Claude, &path) {
                roster.claude_models = models;
                if let Some(metadata) = metadata {
                    claude::populate_claude_model_metadata(&mut roster, metadata);
                }
            } else {
                roster.claude_models_loading = true;
                spawn_background_probe(BackendKind::Claude, path);
            }
        }
    }
    if matches!(backend_selection, AgentsArg::All) {
        if let Some(path) = gemini_path {
            roster.gemini_models_loading = true;
            spawn_background_probe(BackendKind::Gemini, path);
        }
    }
    sync_backend_model_lanes(&mut roster, backend_selection);
    roster
}

/// Publish each backend independently. A slow CLI must never delay another
/// provider's roster, or force discovery when only one cache has expired.
fn spawn_background_probe(backend: BackendKind, path: std::path::PathBuf) {
    let failed = move || nit_core::AgentBusEvent::BackendModelsLoaded {
        backend,
        models: Vec::new(),
        error: Some(format!("{backend:?} model discovery unavailable")),
        metadata: None,
    };
    let result = std::thread::Builder::new()
        .name(format!("nit-probe-{backend:?}"))
        .spawn(move || {
            let event = std::panic::catch_unwind(|| {
                // Gemini's catalog can change independently of its launcher.
                // Cache by the actual metadata file and ignore old CLI responses.
                let path = match backend {
                    BackendKind::Claude => path,
                    BackendKind::Gemini => {
                        let Some(catalog) = gemini::catalog_path(&path) else {
                            return failed();
                        };
                        if let Some((models, _)) = cache::load(backend, &catalog) {
                            return nit_core::AgentBusEvent::BackendModelsLoaded {
                                backend,
                                models,
                                error: None,
                                metadata: None,
                            };
                        }
                        catalog
                    }
                };
                let before = cache::Binary::inspect(&path);
                let (models, metadata, cacheable) = match backend {
                    BackendKind::Claude => {
                        let catalog = claude::probe_claude_models(&path);
                        (
                            catalog.models,
                            Some(catalog.metadata),
                            catalog.authoritative,
                        )
                    }
                    BackendKind::Gemini => (gemini::read_catalog(&path), None, true),
                };
                if models.is_empty() || before != cache::Binary::inspect(&path) {
                    return failed();
                }
                if cacheable && before.is_some() {
                    cache::save(backend, &path, &models, metadata.as_ref());
                }
                nit_core::AgentBusEvent::BackendModelsLoaded {
                    backend,
                    models,
                    error: None,
                    metadata,
                }
            })
            .unwrap_or_else(|_| failed());
            nit_core::agent_bus::async_queue::push(event);
        });
    if result.is_err() {
        nit_core::agent_bus::async_queue::push(failed());
    }
}

pub(crate) fn sync_backend_model_lanes(roster: &mut AgentsState, selection: AgentsArg) {
    let expand_claude =
        matches!(selection, AgentsArg::All | AgentsArg::Claude) && !roster.claude_models.is_empty();
    let expand_gemini = matches!(selection, AgentsArg::All) && !roster.gemini_models.is_empty();

    if !expand_claude && !expand_gemini {
        return;
    }

    let prior_selection = roster.selected_agent.clone();

    roster.agents.retain(|lane| {
        !((expand_claude && matches!(lane.kind, AgentLaneKind::Claude))
            || (expand_gemini && matches!(lane.kind, AgentLaneKind::Gemini)))
    });

    if expand_claude {
        materialize_model_lanes(
            &mut roster.agents,
            &roster.claude_models,
            "Claude",
            AgentLaneKind::Claude,
        );
    }
    if expand_gemini {
        materialize_model_lanes(
            &mut roster.agents,
            &roster.gemini_models,
            "Gemini",
            AgentLaneKind::Gemini,
        );
    }

    roster.rebuild_agents_index();
    restore_selection_after_expansion(roster, prior_selection);
}

fn load_roster_for(backend: AgentsArg, codex_present: bool, claude_present: bool) -> AgentsState {
    match backend {
        AgentsArg::Local => assemble_local_roster(),
        AgentsArg::Codex => codex::load_only_codex_agents(),
        AgentsArg::Claude => claude::load_only_claude_agents(claude_present),
        AgentsArg::All => assemble_combined_roster(codex_present, claude_present),
    }
}

fn materialize_model_lanes(
    lanes: &mut Vec<AgentLane>,
    models: &[String],
    display_name: &str,
    kind: AgentLaneKind,
) {
    for model_id in models {
        lanes.push(AgentLane {
            id: model_id.clone(),
            role: model_id.clone(),
            lane: display_name.into(),
            kind,
            status: AgentStatus::Idle,
            heartbeat_age_secs: 0,
            queue_len: 0,
            current_mission: None,
            last_message: String::new(),
            shadow: false,
        });
    }
}

fn restore_selection_after_expansion(roster: &mut AgentsState, prior: Option<String>) {
    if let Some(ref id) = prior {
        let pos = roster.agents_index.get(id).copied().or_else(|| {
            roster.agents.iter().position(|lane| match lane.kind {
                AgentLaneKind::Claude => id.eq_ignore_ascii_case("claude"),
                AgentLaneKind::Gemini => id.eq_ignore_ascii_case("gemini"),
                _ => false,
            })
        });
        if let Some(pos) = pos {
            roster.selected_agent = Some(roster.agents[pos].id.clone());
            roster.roster_selected = pos;
            return;
        }
    }
    roster.selected_agent = roster.agents.first().map(|lane| lane.id.clone());
    roster.roster_selected = 0;
}

fn assemble_local_roster() -> AgentsState {
    let local_lane = AgentLane {
        id: LOCAL_LANE_ID.into(),
        role: "Local".into(),
        lane: "Local".into(),
        kind: AgentLaneKind::Mock,
        status: AgentStatus::Idle,
        heartbeat_age_secs: 0,
        queue_len: 0,
        current_mission: None,
        last_message: "Built-in local lane.".into(),
        shadow: false,
    };

    let mut roster = AgentsState::default();
    roster.agents.push(local_lane);
    roster.selected_agent = Some(LOCAL_LANE_ID.into());
    roster.roster_selected = 0;
    roster
}

fn assemble_combined_roster(codex_available: bool, claude_available: bool) -> AgentsState {
    let mut roster = assemble_local_roster();

    if claude_available {
        roster.agents.push(claude::claude_lane());
    }
    if codex_available {
        incorporate_codex_cache(&mut roster);
    }

    roster.selected_agent = roster.agents.first().map(|lane| lane.id.clone());
    roster.roster_selected = 0;
    roster
}

fn incorporate_codex_cache(destination: &mut AgentsState) {
    let src = match codex::load_agents_from_codex_models_cache() {
        Ok(state) => state,
        Err(err) => {
            destination.alerts.push(AgentAlert {
                severity: AgentAlertSeverity::Warn,
                source: "codex".into(),
                message: format!("Failed to load Codex models: {err}"),
                at: "t+0".into(),
            });
            return;
        }
    };

    destination.codex_default_reasoning_effort = src.codex_default_reasoning_effort;
    destination.codex_supported_reasoning_efforts = src.codex_supported_reasoning_efforts;
    destination.codex_selected_reasoning_effort = src.codex_selected_reasoning_effort;
    destination.codex_effective_context_window_tokens = src.codex_effective_context_window_tokens;
    destination.agents.extend(src.agents);
    destination.mcp = src.mcp;
}

fn prefer_shorter_model_name(challenger: &str, incumbent: &str) -> bool {
    (challenger.len(), challenger) < (incumbent.len(), incumbent)
}

#[cfg(test)]
mod roster_tests {
    use super::*;

    #[test]
    fn replacing_a_selected_cached_placeholder_keeps_its_provider_and_index() {
        let mut roster = assemble_local_roster();
        roster.agents.push(claude::claude_lane());
        roster.rebuild_agents_index();
        roster.selected_agent = Some("claude".into());
        roster.claude_models = vec!["claude-opus-5".into(), "claude-sonnet-5".into()];
        sync_backend_model_lanes(&mut roster, AgentsArg::All);
        assert_eq!(roster.selected_agent.as_deref(), Some("claude-opus-5"));
        assert_eq!(roster.roster_selected, 1);
        assert!(!roster.agents_index.contains_key("claude"));
        assert_eq!(roster.agents_index["claude-sonnet-5"], 2);
    }
}
