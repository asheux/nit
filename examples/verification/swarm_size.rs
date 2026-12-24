// Check Nit's production scheduling arithmetic at the host's usize width.
mod capacity;

#[kani::proof]
fn respects_fd_budget() {
    let limit: usize = kani::any();
    let lanes = capacity::compute_effective_max_swarm_size(limit);
    assert!((1..=256).contains(&lanes));
    if limit < 36 {
        assert!(lanes == 1);
    } else {
        assert!(32 + lanes * 4 <= limit);
        assert!(lanes == 256 || 32 + (lanes + 1) * 4 > limit);
    }
}
