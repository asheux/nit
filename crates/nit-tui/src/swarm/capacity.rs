// Estimate active turns from open files. This never determines roster size.
// An exec turn uses three pipes and a temporary output file. A shared
// backend connection may use fewer descriptors.
pub(super) const FDS_PER_AGENT: usize = 4;

// Reserve room for the terminal, logs, IPC and file watchers.
pub(super) const NIT_BASELINE_FDS: usize = 32;

// Always allow one attempt, even on a host with too little headroom.
// Under those conditions the OS may reject the launch.
pub(crate) fn compute_effective_max_swarm_size(fd_limit: usize) -> usize {
    let available = fd_limit.saturating_sub(NIT_BASELINE_FDS);
    (available / FDS_PER_AGENT).max(1)
}
