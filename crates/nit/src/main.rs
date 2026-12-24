#![forbid(unsafe_code)]

mod agents;
mod bootstrap;
mod cli;
mod games;
mod graph;
mod logging;
mod multipane_setup;
mod update;
mod verify;
mod workspace;

use std::path::Path;
use std::sync::mpsc;

use clap::Parser;
use nit_core::{AppKind, AppState, SubstrateState};
use nit_tui::{run_with_proof, Theme};

use crate::cli::{AgentsArg, Cli, Command};
use crate::logging::{init_tracing, install_panic_hook, log_path_for_workspace};
use crate::workspace::{find_theme, load_notes, open_target_games, open_target_gol};

fn main() -> anyhow::Result<()> {
    let mut cli = Cli::parse_from(cli::normalize_lab_args(std::env::args()));

    let proof = if let Some(harness) = cli.require_proof.as_deref() {
        anyhow::ensure!(
            cli.command.is_none() && cli.lab.is_none(),
            "--require-proof is only available in the single-pane editor"
        );
        Some(nit_verify::Plan::new(
            harness,
            &cli.proof_source,
            cli.proof_unwind.unwrap_or(16),
            60,
        )?)
    } else {
        None
    };
    if let Some(Command::Verify(args)) = &cli.command {
        std::process::exit(args.run(cli.path.as_deref())?);
    }

    if let Some(Command::Followups { id }) = &cli.command {
        let workspace = std::env::current_dir()?;
        let output = match id {
            Some(id) => nit_core::followups::describe(&nit_core::followups::find(&workspace, id)?),
            None => nit_core::followups::list(&workspace, None)?,
        };
        let visible = output.replace(|c: char| c.is_control() && c != '\n' && c != '\t', "�");
        println!("{visible}");
        return Ok(());
    }

    if let Some(Command::Skills { name }) = &cli.command {
        let reference = nit_core::skills::lookup(name.as_deref()).map_err(anyhow::Error::msg)?;
        println!("{reference}");
        return Ok(());
    }

    if let Some(Command::Update) = cli.command {
        return update::run_update();
    }

    if let Some(result) = try_dispatch_games(&mut cli.command) {
        return result;
    }

    // Interactive update prompt before the TUI takes over. The
    // operator picks Install (run the upgrade and exit, they
    // re-launch fresh), Skip (continue to TUI), or Mute (silence
    // the banner for this specific tag, resurfaces when a newer
    // release lands). Honors NIT_NO_VERSION_CHECK and falls back
    // to a passive one-liner on non-TTY stdin. Silent on any
    // network/cache failure — a missed prompt never blocks startup.
    match update::check_and_prompt_for_update() {
        Some(update::UpdateAction::Install) => {
            return update::run_update();
        }
        Some(update::UpdateAction::Mute) => {
            update::mute_currently_cached_tag();
        }
        Some(update::UpdateAction::Skip) | None => {}
    }

    let (runtime_mode, codex_runner_config, claude_runner_config) =
        bootstrap::build_runner_configs(&cli);
    let backend_selection = cli.agents;

    let resolved = match cli.command {
        Some(Command::Multipane(args)) => {
            return multipane_setup::run_multipane(
                args,
                runtime_mode,
                codex_runner_config,
                claude_runner_config,
            );
        }
        other => other,
    };

    let review_on_launch = resolved.is_none() && cli.lab.is_none();
    let (app_kind, target_path) =
        bootstrap::resolve_app_target(resolved, cli.lab.unwrap_or(cli::LabArg::Gol), cli.path);
    let (app_state, theme, log_receiver) = prepare_app_state(
        app_kind,
        target_path.as_deref(),
        backend_selection,
        review_on_launch,
    )?;

    run_with_proof(
        app_state,
        theme,
        log_receiver,
        runtime_mode,
        codex_runner_config,
        claude_runner_config,
        proof,
    )?;
    Ok(())
}

// take()/restore: if the games subcommand isn't present we put the value
// back so the multipane / lab dispatcher downstream still sees it.
fn try_dispatch_games(command: &mut Option<Command>) -> Option<anyhow::Result<()>> {
    match command.take() {
        Some(Command::Games {
            command: Some(games_cmd),
            ..
        }) => Some(games::dispatch_subcommand(games_cmd)),
        other => {
            *command = other;
            None
        }
    }
}

fn prepare_app_state(
    app_kind: AppKind,
    target_path: Option<&Path>,
    agents: Option<AgentsArg>,
    review_on_launch: bool,
) -> anyhow::Result<(AppState, Theme, mpsc::Receiver<String>)> {
    let (workspace_root, editor_buffer) = match app_kind {
        AppKind::Gol => open_target_gol(target_path)?,
        AppKind::Games => open_target_games(target_path)?,
    };

    let theme = Theme::load(find_theme().as_deref());

    // Tracing must be wired before any subprocess spawn or panic so the
    // log channel captures startup diagnostics; install_panic_hook then
    // routes panics through the same writer.
    let (log_sender, log_receiver) = mpsc::channel::<String>();
    init_tracing(log_sender, log_path_for_workspace(&workspace_root))?;
    install_panic_hook();

    let notes_buffer = load_notes(&workspace_root);
    let mut state = AppState::new(workspace_root, editor_buffer, notes_buffer);
    state.substrate = SubstrateState::load(&state.workspace_root);
    bootstrap::configure_app_state(&mut state, agents, app_kind, target_path, review_on_launch);

    if app_kind == AppKind::Gol {
        bootstrap::init_gol_rules(&mut state);
    }

    Ok((state, theme, log_receiver))
}

#[cfg(test)]
#[path = "tests/main.rs"]
mod tests;
