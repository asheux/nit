use std::collections::{HashMap, HashSet};

use super::{normalize_role_label, SwarmTask, SwarmTemplate, COMPUTATIONAL_RESEARCH_ROLE};

#[derive(Clone, Debug, Default)]
pub(super) struct SwarmDagIssues {
    pub(super) unknown_deps: Vec<(String, String)>,
    pub(super) cycle: Option<Vec<String>>,
}

impl SwarmDagIssues {
    pub(super) fn is_empty(&self) -> bool {
        self.unknown_deps.is_empty() && self.cycle.is_none()
    }

    pub(super) fn summary(&self) -> String {
        let mut parts = Vec::new();
        if !self.unknown_deps.is_empty() {
            parts.push(self.format_unknown_deps());
        }
        if let Some(cycle) = self.cycle.as_ref() {
            parts.push(format_cycle(cycle));
        }
        if parts.is_empty() {
            "ok".into()
        } else {
            parts.join("; ")
        }
    }

    fn format_unknown_deps(&self) -> String {
        let mut examples = self
            .unknown_deps
            .iter()
            .take(6)
            .map(|(task, dep)| format!("{task}->{dep}"))
            .collect::<Vec<_>>();
        if self.unknown_deps.len() > examples.len() {
            examples.push("…".into());
        }
        format!(
            "unknown deps: {} ({} total)",
            examples.join(", "),
            self.unknown_deps.len()
        )
    }
}

fn format_cycle(cycle: &[String]) -> String {
    let mut items = cycle.to_vec();
    if items.len() > 12 {
        items.truncate(12);
        items.push("…".into());
    }
    format!("cycle: {}", items.join(" -> "))
}

pub(super) fn analyze_swarm_dag(tasks: &[SwarmTask]) -> SwarmDagIssues {
    let mut issues = SwarmDagIssues::default();
    if tasks.is_empty() {
        return issues;
    }

    let ids = tasks
        .iter()
        .map(|task| task.id.as_str())
        .collect::<HashSet<_>>();
    for task in tasks.iter() {
        for dep in task.deps.iter() {
            if !ids.contains(dep.as_str()) {
                issues.unknown_deps.push((task.id.clone(), dep.clone()));
            }
        }
    }

    issues.cycle = find_swarm_cycle_path(tasks);
    issues
}

// Three-color DFS shared by every cycle inspection in this module.
// White = unvisited, Gray = on the current DFS path, Black = fully explored.
// A back edge to a Gray vertex is a cycle; the slice of the path stack from
// that vertex to the top of the stack is the cycle in DFS-discovery order.
#[derive(Clone, Copy, PartialEq)]
enum Color {
    White,
    Gray,
    Black,
}

pub(super) fn find_swarm_cycle_path(tasks: &[SwarmTask]) -> Option<Vec<String>> {
    let mut cycle = None;
    walk_back_edges(tasks, |path, _, neighbor| {
        let start = path.iter().position(|&(i, _)| i == neighbor).unwrap_or(0);
        let mut ids: Vec<_> = path[start..]
            .iter()
            .map(|&(i, _)| tasks[i].id.clone())
            .collect();
        ids.push(tasks[neighbor].id.clone());
        cycle = Some(ids);
        true
    });
    cycle
}

// The stack stores the vertex and the next dependency to inspect. Keeping
// frames on the heap lets a long plan arrive in reverse dependency order.
// A visitor can stop on the first cycle or collect every back edge for repair.
fn walk_back_edges(
    tasks: &[SwarmTask],
    mut visit: impl FnMut(&[(usize, usize)], usize, usize) -> bool,
) {
    let ids: HashMap<_, _> = tasks
        .iter()
        .enumerate()
        .map(|(i, task)| (task.id.as_str(), i))
        .collect();
    let mut color = vec![Color::White; tasks.len()];
    let mut stack = Vec::new();
    for root in 0..tasks.len() {
        if color[root] != Color::White {
            continue;
        }
        color[root] = Color::Gray;
        stack.push((root, 0));
        while let Some(&mut (vertex, ref mut next)) = stack.last_mut() {
            let edge = *next;
            let Some(dep) = tasks[vertex].deps.get(edge) else {
                color[vertex] = Color::Black;
                stack.pop();
                continue;
            };
            *next += 1;
            let Some(&neighbor) = ids.get(dep.as_str()) else {
                continue;
            };
            match color[neighbor] {
                Color::White => {
                    color[neighbor] = Color::Gray;
                    stack.push((neighbor, 0));
                }
                Color::Gray if visit(&stack, edge, neighbor) => return,
                _ => {}
            }
        }
    }
}

#[derive(Default)]
struct DepRepairTally {
    unknown_total: usize,
    unknown_examples: Vec<(String, String)>,
    dupe_total: usize,
}

fn dedupe_and_drop_unknown_deps(
    tasks: &mut [SwarmTask],
    known_ids: &HashSet<String>,
) -> DepRepairTally {
    let mut tally = DepRepairTally::default();
    for task in tasks.iter_mut() {
        let mut seen: HashSet<String> = HashSet::new();
        task.deps.retain(|dep| {
            if dep == &task.id {
                return false;
            }
            if !known_ids.contains(dep) {
                tally.unknown_total = tally.unknown_total.saturating_add(1);
                if tally.unknown_examples.len() < 6 {
                    tally.unknown_examples.push((task.id.clone(), dep.clone()));
                }
                return false;
            }
            if !seen.insert(dep.clone()) {
                tally.dupe_total = tally.dupe_total.saturating_add(1);
                return false;
            }
            true
        });
    }
    tally
}

fn break_dependency_cycles(tasks: &mut [SwarmTask]) -> (usize, Vec<(String, String)>) {
    // Removing a back edge does not change the DFS tree. Record them all
    // in discovery order, then compact each affected dependency list once.
    let mut remove = HashMap::<usize, Vec<usize>>::new();
    let mut examples = Vec::new();
    let mut total = 0;
    walk_back_edges(tasks, |path, edge, neighbor| {
        let vertex = path.last().expect("active DFS vertex").0;
        remove.entry(vertex).or_default().push(edge);
        if examples.len() < 6 {
            examples.push((tasks[vertex].id.clone(), tasks[neighbor].id.clone()));
        }
        total += 1;
        false
    });
    for (vertex, edges) in remove {
        let mut edges = edges.into_iter().peekable();
        let mut index = 0;
        tasks[vertex].deps.retain(|_| {
            let keep = edges.next_if_eq(&index).is_none();
            index += 1;
            keep
        });
    }
    (total, examples)
}

fn format_repair_examples(examples: Vec<(String, String)>) -> String {
    examples
        .into_iter()
        .map(|(task, dep)| format!("{task}->{dep}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn warning_with_examples(prefix: &str, examples: Vec<(String, String)>) -> String {
    let body = format_repair_examples(examples);
    if body.is_empty() {
        format!("{prefix}.")
    } else {
        format!("{prefix} (examples: {body}).")
    }
}

pub(super) fn repair_swarm_dag(tasks: &mut [SwarmTask]) -> Vec<String> {
    if tasks.is_empty() {
        return Vec::new();
    }

    let ids = tasks
        .iter()
        .map(|task| task.id.clone())
        .collect::<HashSet<_>>();
    let tally = dedupe_and_drop_unknown_deps(tasks, &ids);
    let (cycle_total, cycle_examples) = break_dependency_cycles(tasks);

    let mut warnings = Vec::new();
    if tally.unknown_total > 0 {
        warnings.push(warning_with_examples(
            &format!("DAG repair: removed {} unknown dep(s)", tally.unknown_total),
            tally.unknown_examples,
        ));
    }
    if tally.dupe_total > 0 {
        warnings.push(format!(
            "DAG repair: removed {} duplicate dep(s).",
            tally.dupe_total
        ));
    }
    if cycle_total > 0 {
        warnings.push(warning_with_examples(
            &format!("DAG repair: removed {cycle_total} dep(s) to break cycle(s)"),
            cycle_examples,
        ));
    }
    warnings
}

// Index the reverse edges once. When one judge collects thousands of inputs,
// a single walk from that judge finds every candidate that depends on it.
// Keep the index current so later roles and repair passes see new edges.
pub(super) struct DependencyIndex {
    by_id: HashMap<String, usize>,
    dependents: Option<Vec<Vec<usize>>>,
}

impl DependencyIndex {
    pub(super) fn new(tasks: &[SwarmTask]) -> Self {
        Self {
            by_id: tasks
                .iter()
                .enumerate()
                .map(|(i, t)| (t.id.clone(), i))
                .collect(),
            dependents: None,
        }
    }

    pub(super) fn lookup(&self, id: &str) -> Option<usize> {
        self.by_id.get(id).copied()
    }

    // Returns the number of edges skipped to preserve the planner's ordering.
    pub(super) fn add_inputs(
        &mut self,
        tasks: &mut [SwarmTask],
        consumer: usize,
        producers: &[usize],
    ) -> usize {
        let existing: HashSet<usize> = tasks[consumer]
            .deps
            .iter()
            .filter_map(|id| self.lookup(id))
            .collect();
        let mut downstream = None;
        let mut skipped = 0;
        for &producer in producers {
            if producer == consumer || existing.contains(&producer) {
                continue;
            }
            let dependents = self.dependents.get_or_insert_with(|| {
                let mut edges = vec![Vec::new(); tasks.len()];
                for (i, task) in tasks.iter().enumerate() {
                    for id in &task.deps {
                        if let Some(&dep) = self.by_id.get(id) {
                            edges[dep].push(i);
                        }
                    }
                }
                edges
            });
            // Adding inputs to this consumer cannot change its downstream set.
            if !tasks[producer].deps.is_empty()
                && !dependents[consumer].is_empty()
                && downstream
                    .get_or_insert_with(|| downstream_tasks(dependents, consumer))
                    .contains(&producer)
            {
                skipped += 1;
                continue;
            }
            let id = tasks[producer].id.clone();
            tasks[consumer].deps.push(id);
            dependents[producer].push(consumer);
        }
        skipped
    }
}

fn downstream_tasks(dependents: &[Vec<usize>], consumer: usize) -> HashSet<usize> {
    let mut seen = HashSet::new();
    let mut stack = vec![consumer];
    while let Some(i) = stack.pop() {
        for &next in &dependents[i] {
            if seen.insert(next) {
                stack.push(next);
            }
        }
    }
    seen
}

// Parallel-only auto-repair, three passes:
//   1. Writer tasks (`writes=true`) with unresolved deps AND zero resolved
//      deps → redirect deps to every propose/research task. Recovers the
//      common failure mode where the planner writes
//      `integrate.deps = ["judge"]` against a parallel template that has
//      no judge phase.
//   2. Verifier tasks (`test`/`review`) with EMPTY deps → wire deps to all
//      `integrate` tasks. Without this guard a `test` task starts in `Ready`
//      state alongside the proposers and dispatches before any writer has
//      run — the operator sees the test agent fire pre-plan and report
//      nothing-to-test.
//   3. `judge` tasks with EMPTY deps → wire deps to all propose/research
//      tasks (analogous to integrate's fan-in).
// In each pass, skip candidates that already depend on the consumer.
// Writers with any resolved dep are left alone — they surface through the
// Layer 1 warning path instead.
pub(super) fn ensure_deps_resolve(tasks: &mut [SwarmTask], template: SwarmTemplate) -> Vec<String> {
    if !matches!(template, SwarmTemplate::Parallel) {
        return Vec::new();
    }
    let mut graph = DependencyIndex::new(tasks);
    let mut proposers = Vec::new();
    let mut integrators = Vec::new();
    let mut verifiers = Vec::new();
    let mut judges = Vec::new();
    for (i, task) in tasks.iter().enumerate() {
        match task
            .role
            .as_deref()
            .and_then(normalize_role_label)
            .as_deref()
        {
            Some("propose" | "research" | COMPUTATIONAL_RESEARCH_ROLE) => proposers.push(i),
            Some("integrate") => integrators.push(i),
            Some("test" | "review") => verifiers.push(i),
            Some("judge") => judges.push(i),
            _ => {}
        }
    }

    let mut repairs = Vec::new();
    if !proposers.is_empty() {
        for i in 0..tasks.len() {
            let task = &tasks[i];
            if !task.writes
                || task.deps.is_empty()
                || task.deps.iter().any(|id| graph.lookup(id).is_some())
            {
                continue;
            }
            let original_deps = std::mem::take(&mut tasks[i].deps);
            graph.add_inputs(tasks, i, &proposers);
            let task = &mut tasks[i];
            if task.deps.is_empty() {
                // No safe alternative. Leave the unresolved input for DAG validation.
                task.deps = original_deps;
                continue;
            }
            repairs.push(format!(
                "parallel auto-repair: {} deps [{}] unresolved -> redirected to propose tasks {:?}",
                task.id,
                original_deps.join(","),
                task.deps
            ));
        }
    }

    for (consumers, producers) in [(&verifiers, &integrators), (&judges, &proposers)] {
        if producers.is_empty() {
            continue;
        }
        for &i in consumers {
            if !tasks[i].deps.is_empty() {
                continue;
            }
            graph.add_inputs(tasks, i, producers);
            let task = &tasks[i];
            if task.deps.is_empty() {
                continue;
            }
            let role = task.role.as_deref().and_then(normalize_role_label);
            if role.as_deref() == Some("judge") {
                repairs.push(format!(
                    "parallel auto-repair: judge {} had empty deps -> wired to propose tasks {:?}",
                    task.id, task.deps
                ));
            } else {
                repairs.push(format!(
                    "parallel auto-repair: verifier {} (role={}) had empty deps -> wired to integrate tasks {:?}",
                    task.id, role.as_deref().unwrap_or("?"), task.deps
                ));
            }
        }
    }
    repairs
}
