//! Estimate how many turns can run at once. Extra agents can wait for
//! a free slot. The roster and task graph have no fixed size ceiling here.

pub(crate) use super::capacity::compute_effective_max_swarm_size;
use super::capacity::{FDS_PER_AGENT, NIT_BASELINE_FDS};
use super::constants::LARGE_SWARM_WARN_THRESHOLD;

// Past this swarm size, lightweight planner models start producing shallow /
// repetitive role assignments because nit doesn't do hierarchical planning —
// the whole DAG is generated in one pass. Operator advisory only.
pub(crate) const LIGHT_PLANNER_SWARM_THRESHOLD: usize = 20;

// Token-segment match against the agent id, split on `-` / `.` / `_` / `/`.
// Bare substring search misfires (e.g. "geMINI" contains "mini"), so the
// tier marker must appear as its own segment. Picks up haiku / mini / nano /
// flash-tier models across Anthropic, OpenAI, and Google. Conservative:
// false positives just produce an extra advisory line, never block the run.
pub(crate) fn is_light_planner(agent_id: &str) -> bool {
    let lower = agent_id.to_ascii_lowercase();
    // Strip the swarm/chat-clone suffix so its tokens (clone, swarm,
    // mis-NNN) can't influence detection.
    let base = lower.split('#').next().unwrap_or(lower.as_str());
    base.split(['-', '.', '_', '/'])
        .any(|tok| matches!(tok, "haiku" | "mini" | "nano" | "flash"))
}

// Pool sizing: a fraction of the active slots, so a tight
// `ulimit -n` drops pool size in lock-step.
const CLAUDE_POOL_DEFAULT_FLOOR: usize = 2;
const CLAUDE_POOL_DEFAULT_CEILING: usize = 8;
const CLAUDE_POOL_FRACTION_DIVISOR: usize = 4;

// Use the host's open-file limit where a finite one exists. Otherwise
// estimate one active turn per available CPU. Never interpret a platform's
// infinity sentinel as a request to spawn that many processes.
pub(crate) fn current_fd_soft_limit() -> usize {
    #[cfg(unix)]
    if let Ok((soft, _)) = rlimit::Resource::NOFILE.get() {
        if soft != rlimit::INFINITY {
            return usize::try_from(soft).unwrap_or(usize::MAX);
        }
    }
    std::thread::available_parallelism()
        .map_or(1, usize::from)
        .saturating_mul(FDS_PER_AGENT)
        .saturating_add(NIT_BASELINE_FDS)
}

/// File-descriptor estimate for active turns before any warm pool adjustment.
/// Callers should schedule excess work as slots become available.
pub fn effective_max_swarm_size() -> usize {
    compute_effective_max_swarm_size(current_fd_soft_limit())
}

pub fn default_claude_pool_size() -> usize {
    compute_default_claude_pool_size(effective_max_swarm_size())
}

pub(crate) fn compute_default_claude_pool_size(effective_max: usize) -> usize {
    let quarter = effective_max / CLAUDE_POOL_FRACTION_DIVISOR;
    quarter.clamp(CLAUDE_POOL_DEFAULT_FLOOR, CLAUDE_POOL_DEFAULT_CEILING)
}

// On a host with abundant fds this is the static
// `LARGE_SWARM_WARN_THRESHOLD`; on a host with a tight `ulimit -n` it drops
// to ~75% of the effective ceiling so the warning fires before subprocess
// spawning starts hitting `EMFILE`.
pub(crate) fn large_swarm_warn_threshold() -> usize {
    compute_large_swarm_warn_threshold(current_fd_soft_limit())
}

pub(crate) fn compute_large_swarm_warn_threshold(fd_limit: usize) -> usize {
    let ceiling = compute_effective_max_swarm_size(fd_limit);
    if ceiling < LARGE_SWARM_WARN_THRESHOLD {
        // FD-bound host: warn at ~75% of the ceiling so the operator has
        // headroom to back off.
        (ceiling * 3 / 4).max(1)
    } else {
        LARGE_SWARM_WARN_THRESHOLD
    }
}
