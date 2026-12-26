use std::path::PathBuf;

use nit_core::{AppState, MultipaneState, PaneSession};

use super::agent_id::{pane_agent_id, pane_chat_mission_id};
use super::grid::compute_grid_shape;
use crate::swarm::{copy_claude_runtime_metadata, copy_codex_runtime_metadata};

/// Family aliases recognised by `--backend`. Anything else is treated as a
/// specific lane id (and validated against the rostered set in
/// `main::run_multipane`). Closed set so a future model literally named
/// `claude` cannot collide with the family alias.
pub const BACKEND_FAMILIES: &[&str] = &["codex", "claude", "gemini", "local"];

/// True when `value` matches one of `BACKEND_FAMILIES` (case-insensitive).
pub fn is_backend_family(value: &str) -> bool {
    BACKEND_FAMILIES
        .iter()
        .any(|fam| value.eq_ignore_ascii_case(fam))
}

/// Install multipane state on `state`. Three modes routed by `backend`:
///
/// - `Some(specific-id)` — pre-pick path: every pane is born with
///   `selected_agent_id = Some("<id>#mp-pane-NN")`, the lane is cloned
///   into `state.agents.agents` and runtime metadata is copied so each
///   pane inherits the base context-window / effort settings. Mirrors the
///   pre-existing `install` behaviour.
/// - `Some(family)` — filter path: panes start in roster mode showing
///   only that family's lanes. `state.agents.agents` is left intact.
/// - `None` — full roster path: panes start in roster mode showing every
///   available backend. `state.agents.agents` is left intact.
///
/// Returns an error string only on pre-pick when the specific id is not
/// in the roster. Family / full-roster modes always succeed because the
/// empty-state row is rendered at draw time.
pub fn install_filtered(
    state: &mut AppState,
    backend: Option<&str>,
    panes: usize,
    cwd: PathBuf,
) -> Result<(), String> {
    let panes = panes.max(1);
    let pre_pick_lane = match backend {
        Some(value) if !is_backend_family(value) => {
            let base = state
                .agents
                .agents
                .iter()
                .find(|l| l.id == value)
                .cloned()
                .ok_or_else(|| format!("backend '{value}' not in roster"))?;
            Some(base)
        }
        _ => None,
    };

    let seed_template = state.agents.swarm_default_template.clone();
    let seed_mission = state.agents.swarm_default_mission.clone();
    let mut pane_sessions = Vec::with_capacity(panes);
    if let Some(base_lane) = pre_pick_lane {
        let mut pane_lanes = Vec::with_capacity(panes);
        for k in 0..panes {
            let agent_id = pane_agent_id(&base_lane.id, k);
            let mut lane = base_lane.clone();
            lane.id = agent_id.clone();
            lane.role = agent_id.clone();
            pane_lanes.push(lane);
            pane_sessions.push(PaneSession {
                pane_id: k,
                agent_id: agent_id.clone(),
                cwd: cwd.clone(),
                selected_agent_id: Some(agent_id),
                swarm_template: seed_template.clone(),
                swarm_mission: seed_mission.clone(),
                chat_mission_id: pane_chat_mission_id(k),
                ..PaneSession::default()
            });
        }
        state.agents.agents.extend(pane_lanes);
        state.agents.rebuild_agents_index();
        state.agents.selected_agent = pane_sessions.first().map(|p| p.agent_id.clone());
        for pane in &pane_sessions {
            copy_codex_runtime_metadata(state, &base_lane.id, &pane.agent_id);
            copy_claude_runtime_metadata(state, &base_lane.id, &pane.agent_id);
        }
    } else {
        let initial = super::roster_view::compute_rows(state, &PaneSession::default(), backend);
        let first = super::roster_view::row_at_cursor(&initial, 0);
        for k in 0..panes {
            let mut pane = PaneSession {
                pane_id: k,
                cwd: cwd.clone(),
                swarm_template: seed_template.clone(),
                swarm_mission: seed_mission.clone(),
                chat_mission_id: pane_chat_mission_id(k),
                ..PaneSession::default()
            };
            super::roster_view::sync_auto_expansion(&mut pane, first);
            pane_sessions.push(pane);
        }
    }

    let backend_filter = backend.map(|s| s.to_string());
    let backend_agent_id = backend_filter.clone().unwrap_or_default();
    let (grid_cols, grid_rows) = compute_grid_shape(panes);
    state.multipane = Some(MultipaneState {
        backend_agent_id,
        panes: pane_sessions,
        focused: 0,
        grid_cols,
        grid_rows,
        backend_filter,
        help_open: false,
    });

    Ok(())
}

/// A saved recipient is a preference, never permission to use an excluded
/// backend. Preserve drafts while resolving saved picks against today's roster.
pub(super) fn restore_session(state: &mut AppState, prior: MultipaneState) {
    let Some(grid) = state.multipane.as_mut() else {
        return;
    };
    if !super::persistence::merge_prior(grid, prior) {
        return;
    }
    let mut picks = Vec::new();
    for (index, pane) in grid.panes.iter_mut().enumerate() {
        if !pane.agent_id.is_empty() {
            // An explicit --backend model wins over any prior selection.
            pane.selected_agent_id = Some(pane.agent_id.clone());
            continue;
        }
        let Some(saved) = pane.selected_agent_id.take() else {
            continue;
        };
        let Some((base, owner)) = super::agent_id::parse_pane_agent_id(&saved) else {
            continue;
        };
        if owner == index && saved == pane_agent_id(base, index) {
            picks.push((index, base.to_owned()));
        }
    }
    for (index, base) in picks {
        materialise_pane_lane(state, index, &base);
    }
}

/// Bind launch-time terminal commands to the installed panes.
pub fn install_terminal_commands(state: &mut AppState, commands: &[String]) -> Result<(), String> {
    if commands.is_empty() {
        return Ok(());
    }
    let multipane = state
        .multipane
        .as_mut()
        .ok_or_else(|| "multipane state is not installed".to_string())?;
    if commands.len() != multipane.panes.len() {
        return Err(format!(
            "received {} terminal commands for {} panes; provide exactly one per pane",
            commands.len(),
            multipane.panes.len()
        ));
    }
    if commands.iter().any(|command| command.trim().is_empty()) {
        return Err("terminal commands cannot be empty".to_string());
    }
    for (pane, command) in multipane.panes.iter_mut().zip(commands) {
        pane.terminal_active = true;
        pane.terminal_command = Some(command.clone());
    }
    Ok(())
}

/// Materialise the per-pane lane for `selected_base` on the focused pane,
/// copying runtime metadata so the new lane inherits context-window /
/// effort settings. Idempotent: if the lane id already exists in
/// `state.agents.agents`, no clone is added but the pane's
/// `selected_agent_id` / `agent_id` are still updated to match.
///
/// Returns the materialised pane-suffixed agent id.
pub fn materialise_pane_lane(
    state: &mut AppState,
    pane_idx: usize,
    selected_base: &str,
) -> Option<String> {
    let grid = state.multipane.as_ref()?;
    grid.panes.get(pane_idx)?;
    let pane_id_value = pane_agent_id(selected_base, pane_idx);

    let base_lane = state
        .agents
        .agents
        .iter()
        .find(|l| l.id == selected_base)
        .filter(|l| super::roster_view::selectable(l, grid.backend_filter.as_deref()))
        .cloned()?;
    let already_present = state.agents.agents_get(&pane_id_value).is_some();
    if !already_present {
        let mut lane = base_lane.clone();
        lane.id = pane_id_value.clone();
        lane.role = pane_id_value.clone();
        let new_idx = state.agents.agents.len();
        state.agents.agents.push(lane);
        state
            .agents
            .agents_index
            .insert(pane_id_value.clone(), new_idx);
        copy_codex_runtime_metadata(state, selected_base, &pane_id_value);
        copy_claude_runtime_metadata(state, selected_base, &pane_id_value);
    }

    if let Some(mp) = state.multipane.as_mut() {
        if let Some(pane) = mp.panes.get_mut(pane_idx) {
            pane.agent_id = pane_id_value.clone();
            pane.selected_agent_id = Some(pane_id_value.clone());
        }
    }

    Some(pane_id_value)
}

#[cfg(test)]
#[path = "../tests/multipane_setup.rs"]
mod tests;

#[cfg(test)]
mod restore_tests {
    use super::*;
    use nit_core::{AgentLane, AgentLaneKind, AgentStatus, Buffer};

    fn grid(filter: Option<&str>, local: bool) -> AppState {
        let mut state = AppState::new(
            std::env::temp_dir(),
            Buffer::empty("source", None),
            Buffer::empty("notes", None),
        );
        for (model, kind) in [
            ("local", AgentLaneKind::Mock),
            ("code-model", AgentLaneKind::Codex),
            ("other-model", AgentLaneKind::Claude),
        ] {
            if local && kind != AgentLaneKind::Mock {
                continue;
            }
            state.agents.agents.push(AgentLane {
                id: model.into(),
                kind,
                role: model.into(),
                lane: model.into(),
                status: AgentStatus::Idle,
                heartbeat_age_secs: 0,
                queue_len: 0,
                current_mission: None,
                last_message: String::new(),
                shadow: false,
            });
        }
        state.agents.rebuild_agents_index();
        install_filtered(&mut state, filter, 2, std::env::temp_dir()).unwrap();
        state
    }

    #[test]
    fn saved_provider_respects_current_roster_family_and_explicit_model() {
        let mut prior = grid(Some("code-model"), false).multipane.unwrap();
        prior.panes[0].chat_input = "private local draft".into();
        for (filter, local, expected) in [
            (None, true, None),
            (Some("claude"), false, None),
            (Some("other-model"), false, Some("other-model")),
            (None, false, Some("code-model")),
        ] {
            let mut state = grid(filter, local);
            restore_session(&mut state, prior.clone());
            let pane = &state.multipane.as_ref().unwrap().panes[0];
            assert_eq!(pane.chat_input, "private local draft");
            assert_eq!(
                pane.selected_agent_id,
                expected.map(|base| pane_agent_id(base, 0))
            );
            assert_eq!(
                pane.agent_id,
                pane.selected_agent_id.clone().unwrap_or_default()
            );
            if let Some(id) = &pane.selected_agent_id {
                assert!(state.agents.agents_get(id).is_some());
            }
        }
    }

    #[test]
    fn local_session_rejects_stale_swarm_recipient_and_preserves_draft() {
        let mut state = grid(None, true);
        let mut prior = grid(Some("code-model"), false).multipane.unwrap();
        prior.panes[0].chat_input = "@swarm 2 LOCAL-MODE-PROOF".into();
        restore_session(&mut state, prior);
        let (codex, codex_commands) = crate::codex_runner::CodexRunner::test_channel();
        let (claude, claude_commands) = crate::claude_runner::ClaudeRunner::test_channel();
        crate::multipane::dispatch_focused::submit_focused_pane_input(
            &mut state,
            &mut crate::vitals::VitalsState::default(),
            &codex,
            &claude,
            &mut crate::swarm::SwarmRuntime::default(),
            &mut crate::shadow::ShadowRuntime::default(),
        );
        assert!(codex_commands.try_recv().is_err());
        assert!(claude_commands.try_recv().is_err());
        assert!(state.agents.active_turns.is_empty());
        assert_eq!(
            state.multipane.unwrap().panes[0].chat_input,
            "@swarm 2 LOCAL-MODE-PROOF"
        );
    }
}
