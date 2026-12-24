// Sized so the worst case (every agent spawning a Codex/Claude subprocess
// concurrently, each holding ~4 fds) fits under typical OS ulimits — ~250
// agents on Linux's 1024-fd default. Beyond this, the FD ceiling is the
// real limit; nit warns at `LARGE_SWARM_WARN_THRESHOLD`.
pub(super) const MAX_SWARM_SIZE: usize = 256;

// Per-agent file-descriptor cost. Each Codex/Claude exec turn opens 4 fds
// from nit's side (stdin/stdout/stderr pipes + the tmp out_file). MCP-mode
// is cheaper (one shared connection per backend) but we budget for the
// worst case so the ceiling is safe under any backend mix.
pub(super) const FDS_PER_AGENT: usize = 4;

// Headroom reserved for nit itself: terminal IO, log file, MCP backchannel
// socket, file watcher, and miscellaneous internal channels. Sized
// generously — actual baseline is closer to ~10–15 fds.
pub(super) const NIT_BASELINE_FDS: usize = 32;

// Pure helper split out for unit testing. Saturates at `MAX_SWARM_SIZE` and
// clamps to ≥ 1 even when `fd_limit < NIT_BASELINE_FDS` so a degenerate
// limit doesn't deadlock the runtime.
pub(crate) fn compute_effective_max_swarm_size(fd_limit: usize) -> usize {
    let budget = fd_limit.saturating_sub(NIT_BASELINE_FDS) / FDS_PER_AGENT;
    budget.clamp(1, MAX_SWARM_SIZE)
}
