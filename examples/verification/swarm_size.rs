// Check Nit's active-turn estimate at the host's usize width.
mod capacity;

#[kani::proof]
fn respects_fd_budget() {
    let limit: usize = kani::any();
    let lanes = capacity::compute_effective_max_swarm_size(limit);
    assert!(lanes >= 1);
    if limit < 36 {
        assert!(lanes == 1);
    } else {
        let used = 32 + lanes * 4;
        assert!(used <= limit);
        // Fewer than four descriptors remain. Adding a hypothetical
        // turn instead could overflow near usize::MAX.
        assert!(limit - used < 4);
    }
}
