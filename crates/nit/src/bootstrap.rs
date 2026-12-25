use std::path::Path;

use nit_core::{AppState, StationCenterTab};
use nit_tui::claude_runner::ClaudeRunnerConfig;
use nit_tui::codex_runner::{CodexRunnerConfig, CodexRuntimeMode};

use crate::agents;
use crate::cli::{AgentsArg, Cli};
use crate::workspace::export_legacy_notes_snapshot;

pub(crate) fn build_runner_configs(
    cli: &Cli,
) -> (CodexRuntimeMode, CodexRunnerConfig, ClaudeRunnerConfig) {
    let runtime_mode = CodexRuntimeMode::from(cli.codex_runtime);
    let max_turns = cli.codex_max_parallel_turns as usize;
    let codex = CodexRunnerConfig {
        sandbox: cli.codex_sandbox.map(|s| s.as_str().to_string()),
        approval_policy: Some(cli.codex_approval_policy.as_str().to_string()),
        max_parallel_turns: max_turns,
        mcp_backchannel_socket: None,
    };
    let executable = agents::claude_executable();
    let claude = ClaudeRunnerConfig {
        search_path: executable
            .as_deref()
            .and_then(agents::preferred_path_for_executable),
        executable,
        max_parallel_turns: max_turns,
        permission_mode: None,
    };
    (runtime_mode, codex, claude)
}

pub(crate) fn configure_app_state(
    state: &mut AppState,
    agent_selection: Option<AgentsArg>,
    target_path: Option<&Path>,
) {
    let selection = agent_selection.unwrap_or(AgentsArg::All);
    state.agents = agents::init_agents(selection);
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
