use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

mod agents;
mod codex;

pub(crate) use agents::AgentsArg;
pub(crate) use codex::{CodexApprovalPolicyArg, CodexRuntimeArg, CodexSandboxArg};
#[derive(Parser, Debug)]
#[command(
    name = "nit",
    version,
    about = "Neural Interface Terminal",
    subcommand_precedence_over_arg = true
)]
pub(crate) struct Cli {
    /// Print the license and copyright notices, then exit
    #[arg(long, exclusive = true)]
    pub license: bool,

    /// File or directory to open
    pub path: Option<PathBuf>,

    /// Agent station backend selection (defaults to all available backends)
    #[arg(long, value_enum)]
    pub agents: Option<AgentsArg>,

    /// Run unattended for this session. Codex gets full access outside the workspace
    /// with no approval prompts. Claude uses its native auto permission mode.
    #[arg(long, conflicts_with_all = ["codex_sandbox", "codex_approval_policy", "inherit_permissions"])]
    pub auto: bool,

    /// Use provider defaults for writes without Nit’s first-edit question.
    #[arg(long)]
    pub inherit_permissions: bool,

    /// Codex runtime. Auto prefers app-server for live approvals, then MCP or exec.
    #[arg(long, value_enum, default_value_t = CodexRuntimeArg::Auto)]
    pub codex_runtime: CodexRuntimeArg,

    /// Codex sandbox mode (forwarded to Codex runs; default is Codex's own config)
    #[arg(long, value_enum)]
    pub codex_sandbox: Option<CodexSandboxArg>,

    /// Codex approval policy. Defaults to on-request for interactive app-server turns and never for headless transports.
    #[arg(long, value_enum)]
    pub codex_approval_policy: Option<CodexApprovalPolicyArg>,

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

    /// Check a C/C++ or Rust harness on request, on matching agent writes and before swarm completion
    #[arg(long, requires = "proof_source", value_name = "HARNESS")]
    pub require_proof: Option<PathBuf>,

    /// Implementation file for the proof, repeat for each source
    #[arg(long, requires = "require_proof", value_name = "FILE")]
    pub proof_source: Vec<PathBuf>,

    /// Unwind bound for the proof (default 16)
    #[arg(long, requires = "require_proof")]
    pub proof_unwind: Option<u32>,

    /// Remember the trusted harness for manual checks, matching agent writes and swarm gates
    #[arg(long, requires = "require_proof")]
    pub remember_proof: bool,

    /// Remove this workspace’s automatic proof configuration and exit
    #[arg(long, conflicts_with = "require_proof")]
    pub forget_proof: bool,

    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Subcommand, Debug)]
pub(crate) enum Command {
    /// Scan sources or check a model, Lean theorem, CBMC or Kani harness
    Verify(Box<crate::verify::Verify>),
    /// Prioritize functions for review in the working tree or named files
    Quality(crate::quality::Quality),
    /// List saved swarm follow-ups in this workspace, or read one by receipt ID
    Followups { id: Option<String> },
    /// Browse built-in NitSkills or read one by name
    Skills { name: Option<String> },
    /// Multipane mode: a grid of independent chat panes, one cwd each.
    Multipane(MultipaneArgs),
    /// Check for a newer release and install it using Homebrew or the bundled installer
    #[command(visible_alias = "self-update", alias = "upgrade")]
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

    /// Starting directory. Use this or the path before multipane.
    /// Defaults to the current working directory.
    #[arg(long)]
    pub cwd: Option<PathBuf>,

    /// Command to run once in a pane terminal. Repeat once per pane.
    /// When omitted, panes start in their normal chat/roster view.
    #[arg(long = "terminal-command", value_name = "COMMAND")]
    pub terminal_commands: Vec<String>,
}
