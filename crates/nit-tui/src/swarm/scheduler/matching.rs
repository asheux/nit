//! One dispatch wave. Rows are in task priority order and contain distinct,
//! eligible worker indices in preference order.

pub(super) trait Row {
    fn candidates(&self) -> impl Iterator<Item = usize>;
    fn first_free(&self, owner: &[Option<usize>]) -> Option<usize> {
        self.candidates().find(|&w| owner[w].is_none())
    }
}

#[cfg(test)]
impl Row for Vec<usize> {
    fn candidates(&self) -> impl Iterator<Item = usize> {
        self.iter().copied()
    }
}

/// Maximize the number of assignments. An earlier task can change workers
/// to make room for a later one, but it never loses its slot.
pub(super) fn assign(choices: &[impl Row], workers: usize) -> Vec<Option<usize>> {
    let mut assigned = vec![None; choices.len()];
    fill(choices, workers, &mut assigned, 0..choices.len());
    assigned
}

/// Extend a tentative matching. Each root is an unassigned job. The other
/// jobs keep their slots unless an alternating path finds a replacement.
pub(super) fn fill(
    choices: &[impl Row],
    workers: usize,
    assigned: &mut [Option<usize>],
    roots: impl IntoIterator<Item = usize>,
) {
    let mut owner = vec![None; workers];
    let mut free = workers;
    let mut endpoints = Vec::with_capacity(workers.min(choices.len()));
    let mut vacancy: Option<usize> = None;
    for (job, &slot) in assigned.iter().enumerate() {
        if let Some(worker) = slot {
            owner[worker] = Some(job);
            endpoints.push(job);
            free -= 1;
        }
    }
    // The root doubles as a search stamp. No full clear between collisions.
    let mut via = vec![(usize::MAX, 0); workers];
    let mut queue = Vec::new();
    // A failed search found a set of occupied slots whose owners cannot
    // reach any free worker. Later jobs add no options for these owners.
    let mut closed = vec![false; workers];
    for root in roots {
        if free == 0 {
            break;
        }
        if let Some(worker) = choices[root].first_free(&owner) {
            assigned[root] = Some(worker);
            owner[worker] = Some(root);
            endpoints.push(root);
            free -= 1;
            continue;
        }

        // A reserved worker can leave free > 0 after all usable slots fill.
        // An alternating path must end at an incumbent with a free choice.
        // Occupied slots never become vacant during fill, so discard each
        // exhausted endpoint once and reuse a witness until its slot fills.
        if vacancy.is_none_or(|w| owner[w].is_some()) {
            vacancy = None;
            while let Some(&job) = endpoints.last() {
                vacancy = choices[job].first_free(&owner);
                if vacancy.is_some() {
                    break;
                }
                endpoints.pop();
            }
            if vacancy.is_none() {
                continue;
            }
        }

        // Breadth first moves the fewest incumbents. Visiting each worker
        // once also visits its unique owner at most once in this search.
        queue.clear();
        queue.push(root);
        let mut head = 0;
        'search: while let Some(&job) = queue.get(head) {
            head += 1;
            for worker in choices[job].candidates() {
                if closed[worker] || via[worker].0 == root {
                    continue;
                }
                via[worker] = (root, job);
                if let Some(next) = owner[worker] {
                    queue.push(next);
                    continue;
                }

                // Only commit after reaching a free worker. Follow displaced
                // assignments back to the root, whose old worker is None.
                let mut slot = Some(worker);
                while let Some(w) = slot {
                    let previous = via[w].1;
                    owner[w] = Some(previous);
                    slot = assigned[previous].replace(w);
                }
                endpoints.push(root);
                free -= 1;
                break 'search;
            }
        }
        if assigned[root].is_none() {
            for &job in queue.iter().skip(1) {
                if let Some(slot) = assigned[job] {
                    closed[slot] = true;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{assign, Row};
    use std::cell::Cell;

    #[test]
    fn a_long_queue_does_not_rescan_a_full_pool_for_a_reserved_worker() {
        // All drafts share the same ranking and first-free cursor. The
        // planner is in the roster but cannot take any of these drafts.
        const PEERS: usize = 256;
        #[derive(Clone, Copy)]
        struct Draft<'a> {
            cursor: &'a Cell<usize>,
            visits: &'a Cell<usize>,
        }
        impl Row for Draft<'_> {
            fn candidates(&self) -> impl Iterator<Item = usize> {
                (0..PEERS).inspect(|_| self.visits.set(self.visits.get() + 1))
            }
            fn first_free(&self, owner: &[Option<usize>]) -> Option<usize> {
                let slot = (self.cursor.get()..PEERS).find(|&w| owner[w].is_none());
                self.cursor.set(slot.unwrap_or(PEERS));
                slot
            }
        }
        let cursor = Cell::new(0);
        let visits = Cell::new(0);
        let rows = vec![
            Draft {
                cursor: &cursor,
                visits: &visits
            };
            4 * PEERS
        ];
        let assigned = assign(&rows, PEERS + 1);
        assert!(assigned
            .iter()
            .enumerate()
            .all(|(i, &w)| w == (i < PEERS).then_some(i)));
        assert!(
            visits.get() <= rows.len(),
            "{} candidate visits",
            visits.get()
        );
    }

    #[test]
    fn a_later_assignment_can_reopen_a_path_after_saturation() {
        let choices = [vec![0], vec![0], vec![1, 2], vec![1]];
        assert_eq!(assign(&choices, 3), [Some(0), None, Some(2), Some(1)]);
    }

    #[test]
    fn reroute_a_flexible_task_to_avoid_stranding_a_peer() {
        let choices = [vec![0, 1], vec![0, 2], vec![0, 2]];
        assert_eq!(assign(&choices, 3), [Some(1), Some(2), Some(0)]);
    }

    #[test]
    fn take_free_workers_first_and_keep_earlier_jobs_on_a_shortage() {
        let choices = [vec![2, 1], vec![2, 0], vec![0, 2], vec![1], vec![]];
        assert_eq!(assign(&choices, 3), [Some(1), Some(0), Some(2), None, None]);
        assert_eq!(assign(&choices[..2], 3), [Some(2), Some(0)]);
        assert_eq!(assign(&[vec![]], 0), [None]);
    }

    #[test]
    fn alternating_path_spans_more_than_a_machine_word() {
        let mut choices: Vec<_> = (0..256).map(|i| vec![i, i + 1]).collect();
        choices.push(vec![0]);
        let expected: Vec<_> = (1..=256).chain([0]).map(Some).collect();
        assert_eq!(assign(&choices, 257), expected);
    }

    // Enumerate all legal partial assignments of four jobs independently.
    // Compare cardinality first, then the matched-job bits in priority order.
    fn oracle(edges: u16, jobs: u8, busy: u16) -> (u8, u8) {
        if jobs == 0 {
            return (0, 0);
        }
        let mut best = oracle(edges >> 4, jobs - 1, busy);
        for worker in 0..4 {
            let bit = 1 << worker;
            if edges & bit != 0 && busy & bit == 0 {
                let (count, selected) = oracle(edges >> 4, jobs - 1, busy | bit);
                best = best.max((count + 1, selected | (1 << (jobs - 1))));
            }
        }
        best
    }

    #[test]
    fn exhaustive_four_by_four_gray_code() {
        let mut choices = vec![Vec::new(); 4];
        for i in 0..=u16::MAX {
            let edges = i ^ (i >> 1);
            if i != 0 {
                let flip = i.trailing_zeros() as usize;
                let row = &mut choices[flip / 4];
                let worker = flip % 4;
                if edges & (1 << flip) != 0 {
                    row.push(worker);
                } else {
                    row.retain(|&w| w != worker);
                }
            }
            let mut busy = 0u16;
            let mut selected = 0u8;
            for (job, worker) in assign(&choices, 4).into_iter().enumerate() {
                if let Some(w) = worker {
                    assert_ne!(edges & (1 << (4 * job + w)), 0);
                    assert_eq!(busy & (1 << w), 0);
                    busy |= 1 << w;
                    selected |= 1 << (3 - job);
                }
            }
            let score = (selected.count_ones() as u8, selected);
            assert_eq!(score, oracle(edges, 4, 0), "edges={edges:016b}");
        }
    }
}
