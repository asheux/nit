use std::path::Path;

use nit_core::{AppState, StationCenterTab};
use nit_tui::claude_runner::ClaudeRunnerConfig;
use nit_tui::codex_runner::{CodexRunnerConfig, CodexRuntimeMode};
use nit_tui::swarm::effective_max_swarm_size;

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

fn enabled_providers(selection: AgentsArg, codex: bool, claude: bool) -> (bool, bool) {
    (
        codex && matches!(selection, AgentsArg::All | AgentsArg::Codex),
        claude && matches!(selection, AgentsArg::All | AgentsArg::Claude),
    )
}

// Both runners draw on the same process descriptor table. Apply the
// estimate once, before the station and multipane launch paths diverge.
// Each enabled runner needs at least one slot to make progress.
fn turns_per_provider(requested: usize, capacity: usize, providers: usize) -> usize {
    requested.min((capacity / providers.max(1)).max(1))
}

pub(crate) fn build_runner_configs(
    cli: &Cli,
) -> (CodexRuntimeMode, CodexRunnerConfig, ClaudeRunnerConfig) {
    let runtime_mode = CodexRuntimeMode::from(cli.codex_runtime);
    let codex_path = agents::provider_executable("codex");
    let claude_path = agents::provider_executable("claude");
    let selected = cli.agents.unwrap_or(AgentsArg::All);
    let (codex_enabled, claude_enabled) =
        enabled_providers(selected, codex_path.is_some(), claude_path.is_some());
    let providers = usize::from(codex_enabled) + usize::from(claude_enabled);
    let requested = cli.codex_max_parallel_turns.get();
    let max_turns = turns_per_provider(requested, effective_max_swarm_size(), providers);
    if providers > 0 && max_turns < requested {
        eprintln!("nit: the host can support an estimated {max_turns} concurrent turns per provider. Extra turns will queue.");
    }
    let codex = CodexRunnerConfig {
        executable: codex_path,
        sandbox: cli.codex_sandbox.map(|s| s.as_str().to_string()),
        // Resolve the default only after the worker has probed its transport.
        approval_policy: cli.codex_approval_policy.map(|p| p.as_str().to_string()),
        approvals: None,
        max_parallel_turns: max_turns,
        mcp_backchannel_socket: None,
    };
    let claude = ClaudeRunnerConfig {
        search_path: claude_path
            .as_deref()
            .and_then(agents::preferred_path_for_executable),
        executable: claude_path,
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
    (roster.codex_cli_available, roster.claude_cli_available) = enabled_providers(
        selection,
        roster.codex_cli_available,
        roster.claude_cli_available,
    );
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
            "Saved a copy of your notes in {}. Continue editing in Scratchpad.",
            snapshot_path
                .strip_prefix(&state.workspace_root)
                .unwrap_or(&snapshot_path)
                .display()
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_migration_announces_only_a_new_copy_and_preserves_the_first_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = AppState::new(
            dir.path().to_owned(),
            nit_core::Buffer::empty("editor", None),
            nit_core::Buffer::from_str("notes", "First draft", None),
        );
        migrate_legacy_notes(&mut state);
        let notice = state.agents.pending_legacy_notes_alert.take().unwrap();
        assert!(notice.contains("legacy_notes.md"));
        assert!(!notice.contains(&*dir.path().to_string_lossy()));
        *state.notes_buffer_mut() = nit_core::Buffer::from_str("notes", "Revised draft", None);
        migrate_legacy_notes(&mut state);
        assert!(state.agents.pending_legacy_notes_alert.is_none());
        assert_eq!(
            std::fs::read_to_string(dir.path().join(".nit/legacy_notes.md")).unwrap(),
            "First draft"
        );
    }

    #[test]
    fn concurrent_turns_accept_positive_native_counts_and_keep_the_alias() {
        use clap::Parser;
        let defaults = Cli::try_parse_from(["nit"]).unwrap();
        assert_eq!(defaults.codex_max_parallel_turns.get(), 8);
        for flag in ["--codex-max-parallel-turns", "--codex-parallel"] {
            for n in [1, 17, 256, 4096, usize::MAX] {
                let cli = Cli::try_parse_from(["nit", flag, &n.to_string()]).unwrap();
                assert_eq!(cli.codex_max_parallel_turns.get(), n);
            }
            for invalid in ["0", "-1", "1.5", "many", &format!("{}0", usize::MAX)] {
                assert!(Cli::try_parse_from(["nit", flag, invalid]).is_err());
            }
        }
    }

    #[test]
    fn provider_turns_share_the_hosts_open_file_allowance() {
        assert_eq!(
            enabled_providers(AgentsArg::All, true, false),
            (true, false)
        );
        assert_eq!(
            enabled_providers(AgentsArg::Claude, true, false),
            (false, false)
        );
        assert_eq!(turns_per_provider(8, 56, 2), 8);
        assert_eq!(turns_per_provider(2048, 5000, 2), 2048);
        assert_eq!(turns_per_provider(usize::MAX, 57, 2), 28);
        assert_eq!(turns_per_provider(usize::MAX, 57, 1), 57);
        assert_eq!(
            turns_per_provider(usize::MAX, usize::MAX, 2),
            usize::MAX / 2
        );
        assert_eq!(turns_per_provider(8, 1, 2), 1);
        assert_eq!(turns_per_provider(8, 56, 0), 8);
    }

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
