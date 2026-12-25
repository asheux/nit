//! Equality of public output traces for two starts under the same event stream.
//! Check the initial outputs too. A difference is witnessed at a finite prefix.
use super::Model;
use anyhow::{ensure, Result};

#[derive(Clone, Debug, serde::Serialize)]
pub struct Visibility {
    pub alternate: String,
    pub witness: Option<Difference>,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct Difference {
    /// A shortest distinguishing prefix in event declaration order.
    pub events: Vec<String>,
    pub left_state: String,
    pub right_state: String,
    pub left_output: String,
    pub right_output: String,
}

pub(super) fn check(
    model: &Model,
    next: &[usize],
    start: usize,
    alternate: usize,
    outputs: &[String],
) -> Result<Visibility> {
    ensure!(
        outputs.len() == model.states.len(),
        "expected one output per state"
    );
    let witness = search(next, model.events.len(), start, alternate, outputs)?.map(
        |(events, left, right)| Difference {
            events: events
                .into_iter()
                .map(|e| model.events[e].clone())
                .collect(),
            left_state: model.states[left].clone(),
            right_state: model.states[right].clone(),
            left_output: outputs[left].clone(),
            right_output: outputs[right].clone(),
        },
    );
    Ok(Visibility {
        alternate: model.states[alternate].clone(),
        witness,
    })
}

struct Classes {
    parent: Vec<usize>,
    size: Vec<usize>,
}

impl Classes {
    fn new(n: usize) -> Self {
        Self {
            parent: (0..n).collect(),
            size: vec![1; n],
        }
    }

    fn root(&mut self, mut x: usize) -> usize {
        while self.parent[x] != x {
            let grandparent = self.parent[self.parent[x]];
            self.parent[x] = grandparent;
            x = grandparent;
        }
        x
    }

    fn join(&mut self, left: usize, right: usize) -> bool {
        let (mut a, mut b) = (self.root(left), self.root(right));
        if a == b {
            return false;
        }
        if self.size[a] < self.size[b] {
            std::mem::swap(&mut a, &mut b);
        }
        self.parent[b] = a;
        self.size[a] += self.size[b];
        true
    }
}

#[derive(Clone, Copy)]
struct Pair {
    left: usize,
    right: usize,
    /// Offset of the predecessor in the FIFO, and the incoming event.
    parent: Option<(usize, usize)>,
}

fn search(
    next: &[usize],
    width: usize,
    start: usize,
    alternate: usize,
    outputs: &[String],
) -> Result<Option<(Vec<usize>, usize, usize)>> {
    let n = outputs.len();
    ensure!(start < n && alternate < n, "invalid visibility start");
    ensure!(
        n.checked_mul(width) == Some(next.len()) && next.iter().all(|&s| s < n),
        "invalid visibility transition table"
    );

    // The retained pairs form a forest. A skipped pair is connected by
    // earlier retained pairs. If a suffix distinguishes its endpoints,
    // the same suffix must distinguish two neighbors on that path.
    // Their prefixes are no longer, with ties earlier in declaration order.
    // Thus a FIFO still finds a shortest witness using at most n-1 pairs.
    let mut classes = Classes::new(n);
    let mut queue = Vec::new();
    if classes.join(start, alternate) {
        queue.push(Pair {
            left: start,
            right: alternate,
            parent: None,
        });
    }
    let mut head = 0;
    while head < queue.len() {
        let Pair { left, right, .. } = queue[head];
        if outputs[left] != outputs[right] {
            let mut events = Vec::new();
            let mut cursor = head;
            while let Some((previous, event)) = queue[cursor].parent {
                events.push(event);
                cursor = previous;
            }
            events.reverse();
            return Ok(Some((events, left, right)));
        }
        for event in 0..width {
            // Expand the concrete endpoints. Representatives may have
            // unrelated histories and cannot be used to reconstruct a trace.
            let a = next[left * width + event];
            let b = next[right * width + event];
            if classes.join(a, b) {
                queue.push(Pair {
                    left: a,
                    right: b,
                    parent: Some((head, event)),
                });
            }
        }
        head += 1;
    }

    let class: Vec<_> = (0..n).map(|s| classes.root(s)).collect();
    validate(&class, next, width, start, alternate, outputs)?;
    Ok(None)
}

/// Check the proposed partition independently of the merge history. The
/// starts agree at depth zero and every common event preserves agreement.
fn validate(
    class: &[usize],
    next: &[usize],
    width: usize,
    start: usize,
    alternate: usize,
    outputs: &[String],
) -> Result<()> {
    ensure!(
        class[start] == class[alternate],
        "visibility starts are separate"
    );
    for (s, &representative) in class.iter().enumerate() {
        ensure!(
            class.get(representative) == Some(&representative),
            "invalid visibility representative"
        );
        ensure!(
            outputs[s] == outputs[representative],
            "inconsistent visibility output"
        );
        for event in 0..width {
            let target = next[s * width + event];
            let other = next[representative * width + event];
            ensure!(
                class[target] == class[other],
                "visibility class not preserved by event"
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    /// Independent exhaustive reference. Explore ordered pairs, copying
    /// the entire prefix on each edge. Only used for tiny tables.
    fn product(
        next: &[usize],
        width: usize,
        start: usize,
        alternate: usize,
        outputs: &[String],
    ) -> Option<Vec<usize>> {
        let n = outputs.len();
        let mut seen = vec![false; n * n];
        let mut todo = VecDeque::from([(start, alternate, Vec::new())]);
        while let Some((a, b, word)) = todo.pop_front() {
            if outputs[a] != outputs[b] {
                return Some(word);
            }
            if seen[a * n + b] {
                continue;
            }
            seen[a * n + b] = true;
            for event in 0..width {
                let mut extended = word.clone();
                extended.push(event);
                todo.push_back((next[a * width + event], next[b * width + event], extended));
            }
        }
        None
    }

    #[test]
    fn exhaustive_shortest_prefix_and_replay() {
        // All total machines of each size, all binary labelings and every
        // ordered pair of starts. Include self-loops and repeated targets.
        for (n, width) in [(1usize, 2usize), (2, 3), (3, 2), (4, 1)] {
            for mut code in 0..n.pow((n * width) as u32) {
                let next: Vec<_> = (0..n * width)
                    .map(|_| {
                        let target = code % n;
                        code /= n;
                        target
                    })
                    .collect();
                for mask in 0..1usize << n {
                    let outputs: Vec<_> = (0..n).map(|s| ((mask >> s) & 1).to_string()).collect();
                    for start in 0..n {
                        for alternate in 0..n {
                            let reference = product(&next, width, start, alternate, &outputs);
                            let result = search(&next, width, start, alternate, &outputs).unwrap();
                            assert_eq!(
                                result.as_ref().map(|w| &w.0),
                                reference.as_ref(),
                                "table={next:?}, outputs={outputs:?}, starts={start},{alternate}"
                            );
                            if let Some((events, left, right)) = result {
                                let (mut a, mut b) = (start, alternate);
                                for event in events {
                                    assert_eq!(outputs[a], outputs[b]);
                                    a = next[a * width + event];
                                    b = next[b * width + event];
                                }
                                assert_eq!((a, b), (left, right));
                                assert_ne!(outputs[a], outputs[b]);
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn parallel_events_preserve_names_and_orientation() {
        let next = [1, 1, 2, 2, 3, 3, 3, 3];
        let states = ["left", "right", "middle", "end"];
        let events = ["zeta", "alpha"];
        let rows: Vec<_> = next
            .iter()
            .enumerate()
            .map(|(i, &target)| {
                serde_json::json!({
                    "from": states[i / 2], "event": events[i % 2], "to": states[target]
                })
            })
            .collect();
        let model: Model = serde_json::from_value(serde_json::json!({
            "version": 1, "initial": "left", "states": states, "events": events,
            "transitions": rows, "forbidden": ["end"]
        }))
        .unwrap();
        let labels = ["quiet", "quiet", "quiet", "bell"].map(String::from);
        let result = check(&model, &next, 0, 1, &labels).unwrap();
        assert_eq!(result.alternate, "right");
        let w = result.witness.unwrap();
        assert_eq!(w.events, ["zeta", "zeta"]);
        assert_eq!(w.left_state, "middle");
        assert_eq!(w.right_state, "end");
        assert_eq!(w.left_output, "quiet");
        assert_eq!(w.right_output, "bell");
        let initial = check(&model, &next, 0, 3, &labels)
            .unwrap()
            .witness
            .unwrap();
        assert!(initial.events.is_empty());
        assert_eq!(initial.left_state, "left");
        assert_eq!(initial.right_state, "end");
        assert!(check(&model, &next, 0, 0, &labels)
            .unwrap()
            .witness
            .is_none());
    }

    #[test]
    fn reject_bad_certificates_even_outside_the_initial_class() {
        let outputs = ["a", "a", "a", "b"].map(String::from);
        let next = [0, 1, 3, 3];
        assert!(validate(&[0, 1, 2, 3], &next, 1, 0, 1, &outputs).is_err());
        assert!(validate(&[0, 0, 2, 2], &next, 1, 0, 1, &outputs).is_err());
        assert!(validate(&[0, 0, 0, 3], &next, 1, 0, 1, &outputs).is_err());
        assert!(validate(&[0, 0, 2, 4], &next, 1, 0, 1, &outputs).is_err());
        validate(&[0, 0, 2, 3], &next, 1, 0, 1, &outputs).unwrap();
    }

    #[test]
    fn long_chain_and_coprime_cycles_are_iterative() {
        let n = 16_384;
        let mut next: Vec<_> = (1..n).chain([n - 1]).collect();
        let mut outputs = vec![String::from("quiet"); n];
        outputs[n - 1] = String::from("ring");
        let (events, a, b) = search(&next, 1, 0, 1, &outputs).unwrap().unwrap();
        assert_eq!(events, vec![0; n - 2]);
        assert_eq!((a, b), (n - 2, n - 1));

        // A naive search would visit 8191 * 8193 distinct concrete pairs.
        let split = n / 2 - 1;
        next[split - 1] = 0;
        next[n - 1] = split;
        outputs[n - 1] = String::from("quiet");
        assert!(search(&next, 1, 0, split, &outputs).unwrap().is_none());
    }
}
