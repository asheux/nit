//! Universal first arrival and repeated visits. A self-loop is a real event, even when the state
//! does not change. There is no fairness assumption about the event stream.
use super::Model;
use anyhow::{ensure, Context, Result};
use serde::Serialize;
use std::collections::VecDeque;

#[derive(Clone, Debug, Serialize)]
pub struct Progress {
    pub goal: String,
    /// Tight worst-case number of events to first visit the goal.
    pub max_steps: Option<usize>,
    /// A trace attaining the bound, empty if the initial state is the goal.
    pub longest: Option<Vec<String>>,
    pub witness: Option<Avoidance>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Avoidance {
    /// Follow the prefix once to this state, then repeat the cycle forever.
    pub state: String,
    pub prefix: Vec<String>,
    pub cycle: Vec<String>,
}

/// Every event stream visits the goal infinitely often. A failure prefix
/// always starts at the initial state, even if the first visit succeeded.
#[derive(Clone, Debug, Serialize)]
pub struct Recurrence {
    pub goal: String,
    pub first_max_steps: Option<usize>,
    pub first_longest: Option<Vec<String>>,
    /// Positive number of events between successive visits. Absent if
    /// either the first visit or a subsequent visit can be postponed forever.
    pub return_max_steps: Option<usize>,
    pub return_longest: Option<Vec<String>>,
    pub witness: Option<Avoidance>,
}

/// A first visit and a recurring visit to the same goal have the same
/// first segment. Compute its ranks and trace once, before adding the
/// return segment. A separate goal still needs its own certificate.
pub(super) fn check(
    model: &Model,
    next: &[usize],
    start: usize,
    first_goal: Option<usize>,
    repeat_goal: Option<usize>,
) -> Result<(Option<Progress>, Option<Recurrence>)> {
    let mut progress = None;
    let mut recurrent = None;
    if let Some(goal) = repeat_goal {
        let ranks = ranks(model, next, goal)?;
        let first = trace(model, next, &ranks, start, goal)?;
        if first_goal == Some(goal) {
            progress = Some(first.clone());
        }
        recurrent = Some(recurrence(model, next, &ranks, goal, first)?);
    }
    if let Some(goal) = first_goal.filter(|_| progress.is_none()) {
        let ranks = ranks(model, next, goal)?;
        progress = Some(trace(model, next, &ranks, start, goal)?);
    }
    Ok((progress, recurrent))
}

fn recurrence(
    model: &Model,
    next: &[usize],
    ranks: &[Option<usize>],
    goal: usize,
    first: Progress,
) -> Result<Recurrence> {
    let mut result = Recurrence {
        goal: first.goal,
        first_max_steps: first.max_steps,
        first_longest: first.longest,
        return_max_steps: None,
        return_longest: None,
        witness: first.witness,
    };
    let Some(arrival) = &result.first_longest else {
        return Ok(result);
    };

    // From the goal we must consume one event before looking for it again.
    // Every visit is to the same state, so a bound on this one return
    // segment applies afresh after each visit. No fairness is required.
    let width = model.events.len();
    let row = &next[goal * width..(goal + 1) * width];
    let cost = |s: usize| ranks[s].unwrap_or(usize::MAX);
    let mut event = 0;
    for i in 1..width {
        if cost(row[i]) > cost(row[event]) {
            event = i;
        }
    }
    let segment = trace(model, next, ranks, row[event], goal)?;
    let step = model.events[event].clone();
    if let Some(mut stall) = segment.witness {
        let mut prefix = arrival.clone();
        prefix.push(step);
        prefix.append(&mut stall.prefix);
        stall.prefix = prefix;
        result.witness = Some(stall);
    } else {
        let mut path = vec![step];
        path.append(&mut segment.longest.context("missing return segment")?);
        ensure!(
            row.iter().all(|&s| cost(s) < path.len()),
            "invalid return bound"
        );
        result.return_max_steps = Some(path.len());
        result.return_longest = Some(path);
    }
    Ok(result)
}

fn ranks(model: &Model, next: &[usize], goal: usize) -> Result<Vec<Option<usize>>> {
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
    // Verify all finite ranks, including states only reachable after the
    // first visit. At least one event must attain each worst case.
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
    Ok(pending
        .into_iter()
        .zip(rank)
        .map(|(p, r)| (p == 0).then_some(r))
        .collect())
}

fn trace(
    model: &Model,
    next: &[usize],
    ranks: &[Option<usize>],
    start: usize,
    goal: usize,
) -> Result<Progress> {
    let width = model.events.len();
    let successors = |s: usize| &next[s * width..(s + 1) * width];
    let mut result = Progress {
        goal: model.states[goal].clone(),
        max_steps: None,
        longest: None,
        witness: None,
    };
    let mut s = start;
    let mut path = Vec::new();
    if let Some(bound) = ranks[start] {
        while s != goal {
            let Some(e) = successors(s)
                .iter()
                .position(|&t| ranks[t].map(|r| r + 1) == ranks[s])
            else {
                anyhow::bail!("missing longest progress edge");
            };
            path.push(model.events[e].clone());
            s = successors(s)[e];
        }
        ensure!(path.len() == bound, "invalid progress trace");
        result.max_steps = Some(bound);
        result.longest = Some(path);
    } else {
        let mut seen = vec![None; ranks.len()];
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
            let Some(e) = successors(s).iter().position(|&t| ranks[t].is_none()) else {
                anyhow::bail!("missing progress cycle edge");
            };
            path.push(model.events[e].clone());
            s = successors(s)[e];
        }
    }
    Ok(result)
}
