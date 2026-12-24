use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

mod agents;
mod codex;
mod games;
mod labs;

pub(crate) use agents::AgentsArg;
pub(crate) use codex::{CodexApprovalPolicyArg, CodexRuntimeArg, CodexSandboxArg};
pub(crate) use games::{
    EnumerateCommand, GamesCommand, GraphArgs, InspectArgs, OutputFormat, RunArgs, SweepArgs,
};
pub(crate) use labs::LabArg;

#[derive(Parser, Debug)]
#[command(
    name = "nit",
    version,
    about = "Neural Interface Terminal",
    subcommand_precedence_over_arg = true
)]
pub(crate) struct Cli {
    /// File or directory to open
    pub path: Option<PathBuf>,

    /// Start in the specified lab (gol or games)
    #[arg(long, value_enum)]
    pub lab: Option<LabArg>,

    /// Agent station backend selection (defaults to all available backends)
    #[arg(long, value_enum)]
    pub agents: Option<AgentsArg>,

    /// Codex runtime. Auto uses MCP when supported, otherwise exec. App-server enables live steering.
    #[arg(long, value_enum, default_value_t = CodexRuntimeArg::Auto)]
    pub codex_runtime: CodexRuntimeArg,

    /// Codex sandbox mode (forwarded to Codex runs; default is Codex's own config)
    #[arg(long, value_enum)]
    pub codex_sandbox: Option<CodexSandboxArg>,

    /// Codex approval policy — defaults to `never` because nit drives Codex non-interactively.
    #[arg(long, value_enum, default_value_t = CodexApprovalPolicyArg::Never)]
    pub codex_approval_policy: CodexApprovalPolicyArg,

    /// Max concurrent in-flight agent turns across both Codex (MCP / Exec)
    /// and Claude runners — they share this cap. Each runner holds at most
    /// this many turns in its `active` set at once; turns beyond the cap
    /// queue. Default 8 fits parallel-template swarms (6 to 7 proposers,
    /// plus judge and integrate fan-out) without saturating typical FD
    /// limits or provider rate caps. Lower if you're hitting 429s or OS
    /// resource limits, raise toward 16 for large swarms on machines with
    /// `ulimit -n` ≥ 4096.
    #[arg(
        long,
        alias = "codex-parallel",
        default_value_t = 8u8,
        value_parser = clap::value_parser!(u8).range(1..=16)
    )]
    pub codex_max_parallel_turns: u8,

    /// Require a local C/C++ or Rust proof harness before a single-pane swarm can finish
    #[arg(long, requires = "proof_source", value_name = "HARNESS")]
    pub require_proof: Option<PathBuf>,

    /// Implementation file for the swarm proof, repeat for each source
    #[arg(long, requires = "require_proof", value_name = "FILE")]
    pub proof_source: Vec<PathBuf>,

    /// Unwind bound for the swarm proof (default 16)
    #[arg(long, requires = "require_proof")]
    pub proof_unwind: Option<u32>,

    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Subcommand, Debug)]
#[allow(clippy::large_enum_variant)]
pub(crate) enum Command {
    /// Check a trusted proof harness with CBMC or Kani without starting the editor
    Verify(crate::verify::Verify),
    /// List saved swarm follow-ups in this workspace, or read one by receipt ID
    Followups { id: Option<String> },
    /// Browse built-in NitSkills or read one by name
    Skills { name: Option<String> },
    /// Open the GoL visualizer
    Gol {
        /// File or directory to open
        path: Option<PathBuf>,
    },
    /// Games mode (games between programs)
    Games {
        /// File or directory to open
        path: Option<PathBuf>,
        #[command(subcommand)]
        command: Option<GamesCommand>,
    },
    /// Multipane mode: a grid of independent chat panes, one cwd each.
    Multipane(MultipaneArgs),
    /// Check for a newer release and install it (Homebrew if installed
    /// that way, the install-script one-liner otherwise; Windows
    /// prints the PowerShell snippet). Honors `NIT_NO_VERSION_CHECK=1`.
    #[command(alias = "upgrade")]
    Update,
}

#[derive(Args, Debug)]
pub(crate) struct MultipaneArgs {
    /// Backend model id (specific lane like `claude-haiku-4-5`) or family
    /// alias (`codex` / `claude` / `gemini` / `local`). Optional — when
    /// omitted, every pane opens in roster mode showing every available
    /// backend; the operator picks per pane via Up/Down + Enter.
    #[arg(long)]
    pub backend: Option<String>,

    /// Number of panes to open. Clamped to [1, 32]. Grid is roughly
    /// square: ceil(sqrt(N)) columns × ceil(N / cols) rows.
    #[arg(long, default_value_t = 8u8, value_parser = clap::value_parser!(u8).range(1..=32))]
    pub panes: u8,

    /// Starting directory for every pane. Defaults to the current
    /// working directory.
    #[arg(long)]
    pub cwd: Option<PathBuf>,

    /// Command to run directly in a pane terminal. Repeat once per pane.
    /// When omitted, panes start in their normal chat/roster view.
    #[arg(long = "terminal-command", value_name = "COMMAND")]
    pub terminal_commands: Vec<String>,
}

// Fuse `--lab <value>` into `--lab=<value>` so clap's subcommand_precedence_over_arg
// doesn't swallow the lab value as a subcommand when it matches a known name.
pub(crate) fn normalize_lab_args<I>(argv: I) -> Vec<String>
where
    I: IntoIterator<Item = String>,
{
    let mut input = argv.into_iter();
    let mut output: Vec<String> = Vec::new();
    if let Some(binary_name) = input.next() {
        output.push(binary_name);
    }
    while let Some(flag) = input.next() {
        emit_normalized(&mut output, flag, &mut input);
    }
    output
}

fn emit_normalized<I>(out: &mut Vec<String>, flag: String, rest: &mut I)
where
    I: Iterator<Item = String>,
{
    if flag != "--lab" {
        out.push(flag);
        return;
    }
    let Some(operand) = rest.next() else {
        out.push(flag);
        return;
    };
    if is_lab_name(&operand) {
        out.push(format!("--lab={operand}"));
        return;
    }
    out.push(flag);
    out.push(operand);
}

fn is_lab_name(value: &str) -> bool {
    value.eq_ignore_ascii_case("gol") || value.eq_ignore_ascii_case("games")
}
