//! Session access is granted only from the foreground Agent Chat composer.
//! Never treat accepting the prompt as permission to submit a different draft.
use super::{auto_swarm, clear_chat_esc_state, reset_chat_input_and_history_nav, SwarmRuntime};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use nit_core::state::{AutoNotice, WorkspaceAccess};
use nit_core::{AgentStatus, AppState};
use std::time::Instant;

fn busy(state: &AppState, swarm: &SwarmRuntime) -> bool {
    let agents = &state.agents;
    !agents.active_turns.is_empty()
        || !agents.queued_codex_turns.is_empty()
        || !agents.queued_claude_turns.is_empty()
        || swarm.has_active_missions()
        || agents.pending_multiway.is_some()
        || agents
            .multiway_view
            .as_ref()
            .is_some_and(|view| view.header.stop_reason.is_none())
        || agents
            .agents
            .iter()
            .any(|lane| lane.status == AgentStatus::Running)
}

fn requests_edits(prompt: &str) -> bool {
    // Include simple file operations that don't merit automatic team selection.
    let mut words = prompt.split_whitespace().map(str::to_ascii_lowercase);
    let first = words.find(|word| !matches!(word.as_str(), "please" | "just"));
    let lead = first.as_deref().unwrap_or_default();
    if matches!(lead, "explain" | "describe" | "show") && words.next().as_deref() == Some("how") {
        return false;
    }
    (matches!(lead, "write" | "save" | "delete" | "modify")
        || auto_swarm::may_request_edits(prompt))
        && !crate::swarm::intent::read_only_request(prompt)
}

pub(super) fn ask(state: &mut AppState, swarm: &SwarmRuntime, prompt: &str) -> bool {
    if state.workspace_access != WorkspaceAccess::Ask
        || state.multipane.is_some()
        || state.agents.artifacts_popup_open
        || prompt.trim_start().starts_with('/')
        || !requests_edits(prompt)
    {
        return false;
    }
    if busy(state, swarm) {
        state.status =
            Some("Draft kept. Wait for active work to finish before granting edit access.".into());
        return true;
    }
    clear_chat_esc_state();
    // A new permission decision supersedes the last toggle receipt.
    state.auto_notice = None;
    state.workspace_access = WorkspaceAccess::Pending {
        recipient: state.agents.selected_agent.clone(),
        mission: state.agents.selected_mission.clone(),
        root: state.workspace_root.clone(),
        draft: state.agents.chat_input.clone(),
    };
    true
}

pub(super) fn command(state: &mut AppState, swarm: &SwarmRuntime, raw: &str) -> Option<bool> {
    let mut words = raw.split_whitespace();
    if words.next()? != "/auto" {
        return None;
    }
    let enable = match (words.next(), words.next()) {
        (None, None) => !state.workspace_access.unattended(&state.workspace_root),
        (Some("on"), None) => true,
        (Some("off"), None) => false,
        _ => {
            state.status = Some("Use /auto, /auto on or /auto off.".into());
            return Some(false);
        }
    };
    Some(set_auto(state, swarm, enable, true))
}

pub(in crate::app) fn toggle(state: &mut AppState, swarm: &SwarmRuntime) -> bool {
    let enable = !state.workspace_access.unattended(&state.workspace_root);
    set_auto(state, swarm, enable, false);
    true
}

fn set_auto(state: &mut AppState, swarm: &SwarmRuntime, enable: bool, from_command: bool) -> bool {
    if state.multipane.is_some() || state.agents.artifacts_popup_open {
        state.status = Some("Use /auto in Agent Chat.".into());
        return false;
    }
    match state.workspace_access {
        WorkspaceAccess::Pending { .. } | WorkspaceAccess::ConfirmAuto { .. } => return false,
        WorkspaceAccess::Configured => {
            state.status = Some(
                "Access is set at launch. Restart without explicit access flags to use /auto."
                    .into(),
            );
            return false;
        }
        _ => {}
    }
    if !enable {
        if let WorkspaceAccess::Unattended(_, grant) = &state.workspace_access {
            grant.revoke();
        }
        state.workspace_access = WorkspaceAccess::Ask;
        let notice = if busy(state, swarm) {
            AutoNotice::DisabledDuringTurn
        } else {
            AutoNotice::Disabled
        };
        state.auto_notice = Some((Instant::now(), notice));
    } else if state.workspace_access.unattended(&state.workspace_root) {
        state.auto_notice = Some((Instant::now(), AutoNotice::Enabled));
    } else {
        clear_chat_esc_state();
        state.auto_notice = None;
        state.workspace_access = WorkspaceAccess::ConfirmAuto {
            root: state.workspace_root.clone(),
            draft: state.agents.chat_input.clone(),
            from_command,
            previous: Box::new(std::mem::take(&mut state.workspace_access)),
        };
        return false;
    }
    if from_command {
        reset_chat_input_and_history_nav(state);
    }
    true
}

pub(in crate::app) fn cancel(state: &mut AppState) {
    match &mut state.workspace_access {
        WorkspaceAccess::Pending { .. } => state.workspace_access = WorkspaceAccess::Ask,
        WorkspaceAccess::ConfirmAuto { previous, .. } => {
            state.workspace_access = std::mem::take(previous.as_mut());
        }
        _ => {}
    }
}

pub(in crate::app) enum Decision {
    Send,
    Abort,
    Handled,
}

pub(in crate::app) fn key(
    state: &mut AppState,
    swarm: &SwarmRuntime,
    key: KeyEvent,
) -> Option<Decision> {
    let (root, draft, auto_command) = match &state.workspace_access {
        WorkspaceAccess::Pending {
            root,
            draft,
            recipient,
            mission,
        } => {
            if recipient != &state.agents.selected_agent
                || mission != &state.agents.selected_mission
            {
                cancel(state);
                state.status = Some("Recipient changed. Review the draft and send again.".into());
                return Some(Decision::Handled);
            }
            (root, draft, None)
        }
        WorkspaceAccess::ConfirmAuto {
            root,
            draft,
            from_command,
            ..
        } => (root, draft, Some(*from_command)),
        _ => return None,
    };
    if key.kind != KeyEventKind::Press
        || state.terminal_pane_active
        || state.agents.artifacts_popup_open
        || state.multipane.is_some()
    {
        return Some(Decision::Handled);
    }
    let current = *root == state.workspace_root && *draft == state.agents.chat_input;
    match (key.code, key.modifiers) {
        (KeyCode::Char('c'), KeyModifiers::CONTROL)
        | (KeyCode::Char('\u{3}'), KeyModifiers::NONE) => {
            cancel(state);
            // Closing the switch must not interrupt a running mission.
            return Some(if auto_command.is_some() {
                Decision::Handled
            } else {
                Decision::Abort
            });
        }
        (KeyCode::Esc, _) => cancel(state),
        _ if !current => {
            cancel(state);
            state.status =
                Some("Workspace or draft changed. Review the draft and press Enter again.".into());
        }
        // Only the edit prompt submits a draft on confirmation. The Auto
        // switch is a session preference and can change while agents work.
        (KeyCode::Char('y' | 'n'), KeyModifiers::CONTROL)
            if auto_command.is_none() && busy(state, swarm) =>
        {
            cancel(state);
            state.status = Some("Work started. Wait for it to finish and try again.".into());
        }
        (KeyCode::Char('y'), KeyModifiers::CONTROL) => {
            if let Some(from_command) = auto_command {
                state.workspace_access = WorkspaceAccess::enable_auto(state.workspace_root.clone());
                if from_command {
                    reset_chat_input_and_history_nav(state);
                }
                let notice = if busy(state, swarm) {
                    AutoNotice::EnabledDuringTurn
                } else {
                    AutoNotice::Enabled
                };
                state.auto_notice = Some((Instant::now(), notice));
            } else {
                state.workspace_access = WorkspaceAccess::Auto(state.workspace_root.clone());
                return Some(Decision::Send);
            }
        }
        (KeyCode::Char('n'), KeyModifiers::CONTROL) if auto_command.is_none() => {
            state.workspace_access = WorkspaceAccess::Inherit;
            return Some(Decision::Send);
        }
        _ if crate::app::is_global_quit_key(&key) => return None,
        _ => {}
    }
    Some(Decision::Handled)
}
