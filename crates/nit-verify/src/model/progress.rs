//! Universal first arrival. A self-loop is a real event, even when the state
//! does not change. There is no fairness assumption about the event stream.
use super::Model;
use anyhow::{ensure, Result};
use serde::Serialize;
use std::collections::VecDeque;

#[derive(Debug, Serialize)]
pub struct Progress {
    pub goal: String,
    /// Tight worst-case number of events to first visit the goal.
    pub max_steps: Option<usize>,
    /// A trace attaining the bound, empty if the initial state is the goal.
    pub longest: Option<Vec<String>>,
    pub witness: Option<Avoidance>,
}

#[derive(Debug, Serialize)]
pub struct Avoidance {
    /// Follow the prefix once to this state, then repeat the cycle forever.
    pub state: String,
    pub prefix: Vec<String>,
    pub cycle: Vec<String>,
}

pub(super) fn check(model: &Model, next: &[usize], start: usize, goal: usize) -> Result<Progress> {
    let width = model.events.len();
    let n = model.states.len();
    let mut incoming = vec![Vec::new(); n];
    for (i, &to) in next.iter().enumerate() {
        let from = i / width;
        if from != goal {
            incoming[to].push(from);
        }
    }

    // Remove the target, then repeatedly remove states whose every successor
    // has gone. Count edges, not distinct destinations. Multiple events may
    // share a destination. A state left over always has a successor left over.
    let mut pending = vec![width; n];
    let mut rank = vec![0; n];
    let mut queue = VecDeque::from([goal]);
    pending[goal] = 0;
    while let Some(to) = queue.pop_front() {
        for &from in &incoming[to] {
            rank[from] = rank[from].max(rank[to] + 1);
            pending[from] -= 1;
            if pending[from] == 0 {
                queue.push_back(from);
            }
        }
    }
    let successors = |s: usize| &next[s * width..(s + 1) * width];
    let mut result = Progress {
        goal: model.states[goal].clone(),
        max_steps: None,
        longest: None,
        witness: None,
    };
    let mut s = start;
    let mut path = Vec::new();
    if pending[start] == 0 {
        // Validate the certificate before reporting success. Every event
        // decreases a positive rank, and at least one attains its maximum.
        for from in 0..n {
            if from != goal && pending[from] == 0 {
                let row = successors(from);
                ensure!(
                    row.iter().all(|&t| pending[t] == 0 && rank[t] < rank[from])
                        && row.iter().any(|&t| rank[t] + 1 == rank[from]),
                    "invalid progress rank"
                );
            }
        }
        while s != goal {
            let Some(e) = successors(s).iter().position(|&t| rank[t] + 1 == rank[s]) else {
                anyhow::bail!("missing longest progress edge");
            };
            path.push(model.events[e].clone());
            s = successors(s)[e];
        }
        result.max_steps = Some(rank[start]);
        result.longest = Some(path);
    } else {
        let mut seen = vec![None; n];
        loop {
            if let Some(offset) = seen[s] {
                let cycle = path.split_off(offset);
                result.witness = Some(Avoidance {
                    state: model.states[s].clone(),
                    prefix: path,
                    cycle,
                });
                break;
            }
            seen[s] = Some(path.len());
            let Some(e) = successors(s).iter().position(|&t| pending[t] != 0) else {
                anyhow::bail!("missing progress cycle edge");
            };
            path.push(model.events[e].clone());
            s = successors(s)[e];
        }
    }
    Ok(result)
}
