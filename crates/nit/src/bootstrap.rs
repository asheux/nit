use std::path::Path;

use nit_core::{AppState, StationCenterTab};
use nit_tui::claude_runner::ClaudeRunnerConfig;
use nit_tui::codex_runner::{CodexRunnerConfig, CodexRuntimeMode};

use crate::agents;
use crate::cli::{AgentsArg, Cli};
use crate::workspace::export_legacy_notes_snapshot;

pub(crate) fn workspace_access(cli: &Cli) -> nit_core::state::WorkspaceAccess {
    use nit_core::state::WorkspaceAccess;
    if cli.auto {
        WorkspaceAccess::enable_auto(Default::default())
    } else if cli.codex_sandbox.is_some() || cli.codex_approval_policy.is_some() {
        WorkspaceAccess::Configured
    } else if cli.inherit_permissions {
        WorkspaceAccess::Inherit
    } else {
        WorkspaceAccess::Ask
    }
}

pub(crate) fn build_runner_configs(
    cli: &Cli,
) -> (CodexRuntimeMode, CodexRunnerConfig, ClaudeRunnerConfig) {
    let runtime_mode = CodexRuntimeMode::from(cli.codex_runtime);
    let max_turns = cli.codex_max_parallel_turns as usize;
    let codex = CodexRunnerConfig {
        executable: agents::provider_executable("codex"),
        sandbox: cli.codex_sandbox.map(|s| s.as_str().to_string()),
        // Resolve the default only after the worker has probed its transport.
        approval_policy: cli.codex_approval_policy.map(|p| p.as_str().to_string()),
        approvals: None,
        max_parallel_turns: max_turns,
        mcp_backchannel_socket: None,
    };
    let executable = agents::provider_executable("claude");
    let claude = ClaudeRunnerConfig {
        search_path: executable
            .as_deref()
            .and_then(agents::preferred_path_for_executable),
        executable,
        max_parallel_turns: max_turns,
        permission_mode: None,
        approvals: None,
    };
    (runtime_mode, codex, claude)
}

/// Discovery describes what is installed. Only enable turns for providers
/// the operator selected, including when a previous session is restored.
pub(crate) fn selected_agents(
    selection: AgentsArg,
    codex: &CodexRunnerConfig,
    claude: &ClaudeRunnerConfig,
) -> nit_core::AgentsState {
    let mut roster = agents::init_agents(
        selection,
        codex.executable.is_some(),
        claude.executable.clone(),
    );
    restrict_providers(&mut roster, selection);
    roster
}

fn restrict_providers(roster: &mut nit_core::AgentsState, selection: AgentsArg) {
    roster.codex_cli_available &= matches!(selection, AgentsArg::All | AgentsArg::Codex);
    roster.claude_cli_available &= matches!(selection, AgentsArg::All | AgentsArg::Claude);
    roster.gemini_cli_available &= matches!(selection, AgentsArg::All);
}

pub(crate) fn configure_app_state(
    state: &mut AppState,
    agent_selection: Option<AgentsArg>,
    target_path: Option<&Path>,
    codex: &CodexRunnerConfig,
    claude: &ClaudeRunnerConfig,
) {
    let selection = agent_selection.unwrap_or(AgentsArg::All);
    state.agents = selected_agents(selection, codex, claude);
    if matches!(selection, AgentsArg::All | AgentsArg::Codex) {
        state
            .agents
            .roster_expanded_backend_kinds
            .insert(nit_core::AgentLaneKind::Codex);
        state.agents.roster_selected_backend = Some(nit_core::AgentLaneKind::Codex);
    }
    migrate_legacy_notes(state);

    // Record launch mode for the `:wq` dispatcher. File-launch → `:wq` quits;
    // directory-launch → `:wq` closes the active buffer in place.
    state.launched_with_file_path = target_path.is_some_and(|p| p.is_file());

    let tab = if state.launched_with_file_path {
        StationCenterTab::Editor
    } else {
        StationCenterTab::Chat
    };
    state.center_tab = Some(tab);
    state.file_tree.open = true;
    state.select_station_center(tab);
}

fn migrate_legacy_notes(state: &mut AppState) {
    if let Some(snapshot_path) =
        export_legacy_notes_snapshot(&state.workspace_root, state.notes_buffer())
    {
        state.agents.pending_legacy_notes_alert = Some(format!(
            "Legacy Notes were preserved in {} and are available in Agent Ops > Scratchpad.",
            snapshot_path.display()
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unattended_is_explicit_and_bound_to_the_launch_root() {
        use clap::Parser;
        use nit_core::state::WorkspaceAccess;
        let access = |args: &[&str]| workspace_access(&Cli::try_parse_from(args).unwrap());
        let root = Path::new("project");
        assert_eq!(access(&["nit"]), WorkspaceAccess::Ask);
        assert_eq!(
            access(&["nit", "--inherit-permissions"]),
            WorkspaceAccess::Inherit
        );
        assert_eq!(
            access(&["nit", "--codex-sandbox", "read-only"]),
            WorkspaceAccess::Configured
        );
        assert!(Cli::try_parse_from(["nit", "--auto", "--codex-sandbox", "read-only"]).is_err());
        assert!(
            Cli::try_parse_from(["nit", "--auto", "--codex-approval-policy", "on-request"])
                .is_err()
        );
        let auto = access(&["nit", "--auto"]).for_root(root);
        assert!(auto.unattended(root));
        assert!(!auto.unattended(Path::new("another-project")));
        assert!(!WorkspaceAccess::Auto(root.into()).unattended(root));
    }

    #[test]
    fn multipane_and_station_disable_installed_but_excluded_providers() {
        for (selection, expected) in [
            (AgentsArg::Local, (false, false, false)),
            (AgentsArg::Codex, (true, false, false)),
            (AgentsArg::Claude, (false, true, false)),
            (AgentsArg::All, (true, true, true)),
        ] {
            let mut roster = nit_core::AgentsState {
                codex_cli_available: true,
                claude_cli_available: true,
                gemini_cli_available: true,
                ..Default::default()
            };
            restrict_providers(&mut roster, selection);
            assert_eq!(
                (
                    roster.codex_cli_available,
                    roster.claude_cli_available,
                    roster.gemini_cli_available
                ),
                expected
            );
        }
    }
}
