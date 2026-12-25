use std::path::PathBuf;
use std::sync::mpsc;

use nit_core::{AgentsState, AppState, Buffer, Mode, PaneId, SubstrateState};
use nit_tui::claude_runner::ClaudeRunnerConfig;
use nit_tui::codex_runner::{CodexRunnerConfig, CodexRuntimeMode};
use nit_tui::multipane;
use nit_tui::swarm::effective_max_swarm_size;
use nit_tui::{run, Theme};

use crate::bootstrap;
use crate::cli::{AgentsArg, MultipaneArgs};
use crate::logging::{init_tracing, install_panic_hook, log_path_for_workspace};
use crate::workspace::{find_theme, load_notes};

pub(crate) fn run_multipane(
    args: MultipaneArgs,
    access: nit_core::state::WorkspaceAccess,
    path: Option<PathBuf>,
    selection: AgentsArg,
    runtime_mode: CodexRuntimeMode,
    codex_config: CodexRunnerConfig,
    claude_config: ClaudeRunnerConfig,
) -> anyhow::Result<()> {
    let cwd = launch_directory(path, args.cwd)?;
    validate_family(selection, args.backend.as_deref())?;
    let roster = bootstrap::selected_agents(selection, &codex_config, &claude_config);
    validate_backend(&roster, args.backend.as_deref());

    let pane_count = usize::from(args.panes);

    let (mut state, theme, log_receiver) = bootstrap_state(
        args.backend.as_deref(),
        cwd,
        roster,
        pane_count,
        &args.terminal_commands,
    )?;

    state.workspace_access = access.for_root(&state.workspace_root);
    let (codex_config, claude_config) = clamp_runner_concurrency(codex_config, claude_config);

    run(
        state,
        theme,
        log_receiver,
        runtime_mode,
        codex_config,
        claude_config,
    )?;
    Ok(())
}

fn launch_directory(path: Option<PathBuf>, cwd: Option<PathBuf>) -> anyhow::Result<PathBuf> {
    let dir = match (path, cwd) {
        (Some(_), Some(_)) => anyhow::bail!("use either PATH before multipane or --cwd, not both"),
        (Some(dir), None) | (None, Some(dir)) => dir,
        (None, None) => std::env::current_dir()?,
    };
    anyhow::ensure!(
        dir.is_dir(),
        "multipane requires an existing directory: {}",
        dir.display()
    );
    Ok(dir.canonicalize()?)
}

fn validate_family(selection: AgentsArg, backend: Option<&str>) -> anyhow::Result<()> {
    let Some(family) = backend.filter(|name| multipane::setup::is_backend_family(name)) else {
        return Ok(());
    };
    let allowed = match selection {
        AgentsArg::All => return Ok(()),
        AgentsArg::Codex => "codex",
        AgentsArg::Claude => "claude",
        AgentsArg::Local => "local",
    };
    anyhow::ensure!(
        family.eq_ignore_ascii_case(allowed),
        "--backend {family} is excluded by --agents {allowed}"
    );
    Ok(())
}

// Unknown-backend rejection must fire before any state construction so
// the operator gets a fast actionable error and the process doesn't half-
// initialize the workspace.
fn validate_backend(roster: &AgentsState, backend: Option<&str>) {
    let known: Vec<String> = sorted_backend_ids(roster);
    let unknown = backend.filter(|value| {
        !multipane::setup::is_backend_family(value) && !known.iter().any(|id| id == *value)
    });
    if let Some(value) = unknown {
        report_unknown_backend(value, &known);
        std::process::exit(2);
    }
}

fn bootstrap_state(
    backend: Option<&str>,
    cwd: PathBuf,
    roster: AgentsState,
    pane_count: usize,
    terminal_commands: &[String],
) -> anyhow::Result<(AppState, Theme, mpsc::Receiver<String>)> {
    let editor_buffer = Buffer::empty("untitled", None);
    let theme = Theme::load(find_theme().as_deref());

    let (log_sender, log_receiver) = mpsc::channel::<String>();
    init_tracing(log_sender, log_path_for_workspace(&cwd))?;
    install_panic_hook();
    let notes_buffer = load_notes(&cwd);

    let mut state = AppState::new(cwd.clone(), editor_buffer, notes_buffer);
    state.substrate = SubstrateState::load(&state.workspace_root);
    state.agents = roster;
    state.mode = Mode::Normal;
    state.focus = PaneId::Editor;

    multipane::setup::install_filtered(&mut state, backend, pane_count, cwd)
        .map_err(|err| anyhow::anyhow!(err))?;
    multipane::setup::install_terminal_commands(&mut state, terminal_commands)
        .map_err(|err| anyhow::anyhow!(err))?;

    Ok((state, theme, log_receiver))
}

// More panes may queue work. They never increase the runner limit.
fn clamp_runner_concurrency(
    mut codex: CodexRunnerConfig,
    mut claude: ClaudeRunnerConfig,
) -> (CodexRunnerConfig, ClaudeRunnerConfig) {
    let ceiling = effective_max_swarm_size();
    if codex.max_parallel_turns > ceiling || claude.max_parallel_turns > ceiling {
        eprintln!("nit multipane: limiting runner concurrency to {ceiling} due to the host file descriptor limit.");
    }
    codex.max_parallel_turns = codex.max_parallel_turns.min(ceiling);
    claude.max_parallel_turns = claude.max_parallel_turns.min(ceiling);
    (codex, claude)
}

fn sorted_backend_ids(roster: &AgentsState) -> Vec<String> {
    let mut ids: Vec<String> = roster.agents.iter().map(|lane| lane.id.clone()).collect();
    ids.sort();
    ids
}

fn report_unknown_backend(backend: &str, known: &[String]) {
    eprintln!("error: unknown --backend '{backend}'");
    if known.is_empty() {
        eprintln!("no backends available — install codex / claude / gemini and retry");
        return;
    }
    eprintln!("available backends:");
    for id in known {
        eprintln!("  {id}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn multipane_requires_one_directory_and_resolves_it_for_the_grid() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let file = dir.join("afile");
        std::fs::write(&file, "ordinary file").unwrap();
        for path in [file, dir.join("missing")] {
            for result in [
                launch_directory(Some(path.clone()), None),
                launch_directory(None, Some(path.clone())),
            ] {
                assert!(result
                    .unwrap_err()
                    .to_string()
                    .contains("existing directory"));
            }
        }
        let dir = dir.to_owned();
        assert!(launch_directory(Some(dir.clone()), Some(dir.clone())).is_err());
        for selected in [
            launch_directory(Some(dir.clone()), None),
            launch_directory(None, Some(dir.clone())),
        ] {
            assert_eq!(selected.unwrap(), dir.canonicalize().unwrap());
        }
        assert_eq!(
            launch_directory(None, None).unwrap(),
            std::env::current_dir().unwrap().canonicalize().unwrap()
        );
    }

    #[test]
    fn multipane_respects_the_configured_cap_even_with_more_panes() {
        for (limit, panes) in [(1, 2), (3, 12), (8, 32)] {
            let cli = crate::cli::Cli::try_parse_from([
                "nit",
                "--codex-max-parallel-turns",
                &limit.to_string(),
                "multipane",
                "--panes",
                &panes.to_string(),
            ])
            .unwrap();
            let (_, codex, claude) = crate::bootstrap::build_runner_configs(&cli);
            let (codex, claude) = clamp_runner_concurrency(codex, claude);
            let expected = limit.min(effective_max_swarm_size());
            assert_eq!(codex.max_parallel_turns, expected);
            assert_eq!(claude.max_parallel_turns, expected);
        }
    }

    #[test]
    fn multipane_local_roster_never_offers_an_external_backend() {
        let cli = crate::cli::Cli::try_parse_from([
            "nit",
            "--agents",
            "local",
            "multipane",
            "--panes",
            "2",
        ])
        .unwrap();
        let selection = cli.agents.unwrap();
        let roster =
            bootstrap::selected_agents(selection, &Default::default(), &Default::default());
        assert_eq!(sorted_backend_ids(&roster), ["local"]);
        assert!(!roster.codex_cli_available && !roster.claude_cli_available);
        for backend in ["codex", "Claude", "GEMINI"] {
            assert!(validate_family(selection, Some(backend)).is_err());
        }
        assert!(validate_family(selection, Some("local")).is_ok());
        assert!(validate_family(AgentsArg::Codex, Some("claude")).is_err());
        assert!(validate_family(AgentsArg::Claude, Some("codex")).is_err());
        assert!(validate_family(AgentsArg::All, Some("claude")).is_ok());
    }
}
