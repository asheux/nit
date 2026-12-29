#![forbid(unsafe_code)]

mod agents;
mod bootstrap;
mod cli;
mod logging;
mod multipane_setup;
mod proof_profile;
mod quality;
mod update;
mod verify;
mod workspace;

use std::path::Path;
use std::sync::mpsc;

use clap::Parser;
use nit_core::{AppState, SubstrateState};
use nit_tui::{run_with_proof, Theme};

use crate::cli::{AgentsArg, Cli, Command};
use crate::logging::{init_tracing, install_panic_hook, log_path_for_workspace};
use crate::workspace::{find_theme, load_notes, open_target};

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();

    if cli.license {
        use std::io::Write;
        let mut out = std::io::stdout().lock();
        writeln!(out, "{}", include_str!("../../../NOTICE"))?;
        write!(out, "{}", include_str!("../../../LICENSE"))?;
        return Ok(());
    }

    if cli.forget_proof {
        anyhow::ensure!(
            cli.command.is_none(),
            "--forget-proof expects only a workspace"
        );
        let (root, _) = open_target(cli.path.as_deref())?;
        println!(
            "{}",
            if proof_profile::forget(&root)? {
                "Removed the remembered proof for this workspace."
            } else {
                "This workspace has no remembered proof."
            }
        );
        return Ok(());
    }

    let proof = if let Some(harness) = cli.require_proof.as_deref() {
        anyhow::ensure!(
            cli.command.is_none(),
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
    if let Some(Command::Quality(args)) = &cli.command {
        return args.run(cli.path.as_deref());
    }

    if let Some(Command::Verify(args)) = &cli.command {
        std::process::exit(args.run(cli.path.as_deref())?);
    }

    if let Some(Command::Followups { id }) = &cli.command {
        let (workspace, _) = open_target(cli.path.as_deref())?;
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
    let access = bootstrap::workspace_access(&cli);
    if let Some(Command::Multipane(args)) = cli.command {
        return multipane_setup::run_multipane(
            args,
            access,
            cli.path,
            cli.agents.unwrap_or(AgentsArg::All),
            runtime_mode,
            codex_runner_config,
            claude_runner_config,
        );
    }

    let (mut app_state, theme, log_receiver) = prepare_app_state(
        cli.path.as_deref(),
        cli.agents,
        &codex_runner_config,
        &claude_runner_config,
    )?;
    let root = &app_state.workspace_root;
    app_state.workspace_access = access.for_root(root);
    app_state.verification_status = Some("Verification ready".into());
    app_state.verification.enabled = true;
    let proof = if let Some(plan) = proof {
        anyhow::ensure!(plan.within(root), "proof inputs must be in this workspace");
        if cli.remember_proof {
            plan.input_fingerprint()?;
            proof_profile::remember(root, &plan)?;
        }
        Some(plan)
    } else {
        use anyhow::Context;
        let saved = proof_profile::load(root).context(
            "Cannot use the saved proof. Review the harness and use --require-proof with \
             --remember-proof again, or run nit --forget-proof in this workspace",
        )?;
        saved.or_else(|| {
            if std::env::var_os("NIT_BUILTIN_KANI").as_deref() == Some(std::ffi::OsStr::new("0")) {
                return None;
            }
            let plan = nit_verify::Plan::discover_builtin(root)
                .filter(nit_verify::Plan::builtin_available)?;
            app_state.verification.builtin = true;
            Some(plan)
        })
    };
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

fn prepare_app_state(
    target_path: Option<&Path>,
    agents: Option<AgentsArg>,
    codex: &nit_tui::codex_runner::CodexRunnerConfig,
    claude: &nit_tui::claude_runner::ClaudeRunnerConfig,
) -> anyhow::Result<(AppState, Theme, mpsc::Receiver<String>)> {
    let (workspace_root, editor_buffer) = open_target(target_path)?;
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
    bootstrap::configure_app_state(&mut state, agents, target_path, codex, claude);

    Ok((state, theme, log_receiver))
}

#[cfg(test)]
#[path = "tests/main.rs"]
mod tests;
