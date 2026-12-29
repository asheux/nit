//! Workers offer context through task mail. The runtime is the single commit
//! point: no provider sees a prompt until the whole wave has been matched.
mod matching;

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;

use nit_core::{AgentStatus, AppState};

use super::mission::{agent_workloads, resolve_base_agent_id};
use super::plan_parser::direct_role_hint_for_agent;
use super::types::ScheduleDecision;
use super::{normalize_role_label, SwarmRun, SwarmTask, SwarmTaskState as State, SwarmTemplate};

#[derive(Default)]
pub(super) struct Schedule {
    pinned: HashSet<String>,
    decisions: HashMap<String, Vec<ScheduleDecision>>,
    // Role -> base worker -> (complete deliveries, attempts). No prompt or
    // output crosses missions. This is reliability, never a correctness vote.
    delivery: HashMap<String, HashMap<String, (usize, usize)>>,
}

impl Schedule {
    pub(super) fn pin(&mut self, id: &str) {
        self.pinned.insert(id.into());
    }

    pub(super) fn history(&self, id: &str) -> Vec<ScheduleDecision> {
        self.decisions.get(id).cloned().unwrap_or_default()
    }

    pub(super) fn learn<'a>(cwd: &Path, prior: impl Iterator<Item = &'a SwarmRun>) -> Self {
        let mut schedule = Self::default();
        for run in
            prior.filter(|r| r.spawn_cwd == cwd && r.report_status.as_deref() != Some("ABORTED"))
        {
            for task in &run.tasks {
                if !matches!(task.state, State::Done | State::Failed) || !transferable(task) {
                    continue;
                }
                let Some(role) = task.role.as_deref().and_then(normalize_role_label) else {
                    continue;
                };
                let base = resolve_base_agent_id(&task.agent_id);
                let counts = schedule
                    .delivery
                    .entry(role)
                    .or_default()
                    .entry(base.to_owned())
                    .or_default();
                counts.1 += 1;
                if task.state == State::Done && !task.failed && !task.expected_artifacts_missing {
                    counts.0 += 1;
                }
            }
        }
        schedule
    }

    fn reliability(&self, role: &str, worker: &str) -> usize {
        let &(ok, total) = self
            .delivery
            .get(role)
            .and_then(|stats| stats.get(resolve_base_agent_id(worker)))
            .unwrap_or(&(0, 0));
        // A new worker starts neutral. One delivery is weak evidence.
        (ok + 1) * 1000 / (total + 2)
    }
}

// Ownership carries authority for writers and independence for checks.
// Unknown roles stay local: they may represent a project-specific contract.
fn transferable(task: &SwarmTask) -> bool {
    !task.writes
        && matches!(
            task.role
                .as_deref()
                .and_then(normalize_role_label)
                .as_deref(),
            Some(
                "analyze"
                    | "draft"
                    | "check"
                    | "propose"
                    | "research"
                    | super::COMPUTATIONAL_RESEARCH_ROLE
            )
        )
}

pub(super) fn can_offer(task: &SwarmTask) -> bool {
    // A producer cannot volunteer to check its own result.
    transferable(task)
        && !task
            .role
            .as_deref()
            .is_some_and(|r| r.trim().eq_ignore_ascii_case("check"))
}

// Longest remaining chain in tasks, including the task itself. Plans may
// arrive out of order. Unresolved cycles remain the deadlock handler's job.
fn depths(tasks: &[SwarmTask], ids: &HashMap<&str, usize>) -> Vec<usize> {
    let mut depth = vec![1; tasks.len()];
    let mut successors = vec![0; tasks.len()];
    for t in tasks.iter().filter(|t| !t.state.is_terminal()) {
        for dep in &t.deps {
            if let Some(&index) = ids.get(dep.as_str()) {
                successors[index] += 1;
            }
        }
    }
    let mut leaves: VecDeque<_> = (0..tasks.len())
        .filter(|&i| successors[i] == 0 && !tasks[i].state.is_terminal())
        .collect();
    while let Some(i) = leaves.pop_front() {
        for dep in &tasks[i].deps {
            if let Some(&j) = ids.get(dep.as_str()) {
                depth[j] = depth[j].max(depth[i] + 1);
                successors[j] -= 1;
                if successors[j] == 0 && !tasks[j].state.is_terminal() {
                    leaves.push_back(j);
                }
            }
        }
    }
    depth
}

struct Worker {
    id: String,
    role: Option<String>,
    idle: bool,
    spare: bool,
    reserved: bool,
    checking: HashSet<usize>,
}

// A summary or handoff between an author and a check does not make the
// author independent. Follow only this task's own inputs, once per wave.
fn check_inputs(tasks: &[SwarmTask], ids: &HashMap<&str, usize>) -> HashMap<usize, HashSet<usize>> {
    let mut inputs = HashMap::new();
    let mut stack = Vec::new();
    for (index, task) in tasks.iter().enumerate() {
        if task.state.is_terminal()
            || !matches!(
                task.role
                    .as_deref()
                    .and_then(normalize_role_label)
                    .as_deref(),
                Some("check" | "test" | "review" | "tester" | "reviewer" | "verify" | "verifier")
            )
        {
            continue;
        }
        let mut seen = HashSet::new();
        stack.push(index);
        while let Some(i) = stack.pop() {
            for dep in &tasks[i].deps {
                if let Some(&upstream) = ids.get(dep.as_str()) {
                    if upstream != index && seen.insert(upstream) {
                        stack.push(upstream);
                    }
                }
            }
        }
        inputs.insert(index, seen);
    }
    inputs
}

#[derive(PartialEq, Eq)]
enum Ownership {
    Pinned,
    Flexible,
    RoleConflict,
}

fn ownership(
    state: Option<&AppState>,
    run: &SwarmRun,
    task: &SwarmTask,
    roster: &HashSet<&str>,
) -> Ownership {
    if !transferable(task)
        || task.retries > 0
        || task.output.is_some()
        || run.schedule.pinned.contains(&task.id)
        || run.schedule.decisions.contains_key(&task.id)
        || !roster.contains(task.agent_id.as_str())
        || task.failed
        || run.handoffs.contains_key(&task.id)
    {
        return Ownership::Pinned;
    }
    let Some(hint) = state
        .and_then(|s| direct_role_hint_for_agent(&s.agents.swarm_role_by_agent_id, &task.agent_id))
        .filter(|hint| run.mission_kind.allows_role(hint))
        .filter(|hint| {
            hint != "integrate"
                || run.integrator_agent_id.as_deref() == Some(&task.agent_id)
                    && run.tasks.iter().any(|t| t.writes)
        })
    else {
        return Ownership::Flexible;
    };
    if task.role.as_deref().and_then(normalize_role_label) == Some(hint) {
        Ownership::Pinned
    } else {
        Ownership::RoleConflict
    }
}

fn workers(
    state: Option<&AppState>,
    run: &SwarmRun,
    ready: &[usize],
    occupied: &HashSet<&str>,
    roster: &HashSet<&str>,
    inputs: &HashMap<usize, HashSet<usize>>,
) -> Vec<Worker> {
    let lanes: HashMap<_, _> = state
        .into_iter()
        .flat_map(|s| &s.agents.agents)
        .map(|lane| (lane.id.as_str(), lane))
        .collect();
    let loads = state.map(agent_workloads);
    let planned: HashSet<_> = ready
        .iter()
        .map(|&i| run.tasks[i].agent_id.as_str())
        .collect();
    // A writer suggested before planning may be the only independent
    // checker available when the plan turns out to need no file edits.
    let reserve_writer = run.has_fixed_integrator() || run.tasks.iter().any(|t| t.writes);
    let reserved: HashSet<_> = run
        .tasks
        .iter()
        .filter(|t| {
            t.writes
                || t.state == State::Failed
                || matches!(
                    t.role.as_deref().and_then(normalize_role_label).as_deref(),
                    Some(
                        "judge"
                            | "integrate"
                            | "review"
                            | "reviewer"
                            | "test"
                            | "tester"
                            | "verify"
                            | "verifier"
                    )
                )
        })
        .map(|t| t.agent_id.as_str())
        .chain(
            run.integrator_agent_id
                .as_deref()
                .filter(|_| reserve_writer),
        )
        .chain(run.verifier_agent_id.as_deref())
        .chain(std::iter::once(run.planner_agent_id.as_str()))
        .collect();
    // A future checker can still help with unrelated work. Keep it from
    // taking exactly the inputs that it is supposed to check.
    let mut checks = HashMap::<&str, HashSet<usize>>::new();
    for (&index, sources) in inputs {
        // If the checker must move, its planned owner can draft the input.
        // The actual checker will be chosen against the updated authors.
        if ownership(state, run, &run.tasks[index], roster) == Ownership::RoleConflict {
            continue;
        }
        checks
            .entry(run.tasks[index].agent_id.as_str())
            .or_default()
            .extend(sources);
    }
    let mut seen = HashSet::new();
    // Existing owners can still use nit's normal per-worker queue. Only
    // roster members idle in the same workspace may take *someone else's* work.
    run.agent_ids
        .iter()
        .chain(ready.iter().map(|&i| &run.tasks[i].agent_id))
        .map(String::as_str)
        .filter(|id| !occupied.contains(id) && seen.insert(*id))
        .map(|id| {
            let idle = state.is_some_and(|s| {
                lanes.get(id).is_some_and(|lane| {
                    !lane.shadow
                        && (lane.is_codex() || lane.is_claude())
                        && lane.status == AgentStatus::Idle
                }) && !loads.as_ref().is_some_and(|load| load(id).0)
                    && crate::app::resolve_dispatch_cwd(s, id) == run.spawn_cwd
            });
            let role = state
                .and_then(|s| direct_role_hint_for_agent(&s.agents.swarm_role_by_agent_id, id));
            Worker {
                id: id.to_owned(),
                role,
                idle,
                spare: !planned.contains(id),
                reserved: reserved.contains(id),
                checking: checks.remove(id).unwrap_or_default(),
            }
        })
        .collect()
}

struct Job {
    index: usize,
    urgency: u8,
    pinned: bool,
    choices: Vec<usize>,
    offers: HashSet<usize>,
    owner_is_author: bool,
    role_conflict: bool,
}

fn rank(
    worker: &Worker,
    task: &SwarmTask,
    role: &str,
    offered: bool,
    schedule: &Schedule,
) -> impl Ord {
    Reverse((
        worker.idle,
        worker.id == task.agent_id,
        worker.spare,
        offered,
        worker.role.as_deref() == Some(role),
        schedule.reliability(role, &worker.id),
    ))
}

fn job(
    state: Option<&AppState>,
    run: &SwarmRun,
    index: usize,
    workers: &[Worker],
    ids: &HashMap<&str, usize>,
    roster: &HashSet<&str>,
    sources: Option<&HashSet<usize>>,
) -> Job {
    let task = &run.tasks[index];
    let role = task
        .role
        .as_deref()
        .and_then(normalize_role_label)
        .unwrap_or_default();
    let owner = ownership(state, run, task, roster);
    let pinned = owner == Ownership::Pinned;
    let role_conflict = owner == Ownership::RoleConflict;
    let inputs: HashSet<_> = sources
        .into_iter()
        .flatten()
        .map(|&i| run.tasks[i].agent_id.as_str())
        .collect();
    let offered_by: HashSet<_> = task
        .deps
        .iter()
        .filter(|dep| run.mail.offered(dep, &task.id))
        .filter_map(|dep| ids.get(dep.as_str()))
        .map(|&i| run.tasks[i].agent_id.as_str())
        .collect();
    let mut choices = Vec::new();
    let mut offers = HashSet::new();
    for (slot, worker) in workers.iter().enumerate() {
        if task.agent_id == worker.id {
            if !role_conflict {
                choices.push(slot);
            }
        } else if !pinned
            && !worker.reserved
            && !worker.checking.contains(&index)
            && !inputs.contains(worker.id.as_str())
            && worker.idle
            && roster.contains(worker.id.as_str())
            && worker.role.as_ref().is_none_or(|r| r == &role)
        {
            choices.push(slot);
            if offered_by.contains(worker.id.as_str()) {
                offers.insert(slot);
            }
        }
    }
    let owner_is_author = inputs.contains(task.agent_id.as_str());
    // Don't count a self-check as independent. If no other eligible worker
    // is available (e.g. a one-worker run), keep the task and label it.
    if owner_is_author && choices.len() > 1 {
        choices.retain(|&slot| workers[slot].id != task.agent_id);
    }
    choices.sort_by_cached_key(|&slot| {
        rank(
            &workers[slot],
            task,
            &role,
            offers.contains(&slot),
            &run.schedule,
        )
    });
    Job {
        index,
        urgency: 0,
        owner_is_author,
        role_conflict,
        pinned,
        choices,
        offers,
    }
}

fn reason(
    run: &SwarmRun,
    task: &SwarmTask,
    job: &Job,
    workers: &[Worker],
    slot: usize,
    depth: usize,
) -> &'static str {
    let worker = &workers[slot];
    if job.owner_is_author {
        return if worker.id == task.agent_id {
            "Self-check"
        } else {
            "Independent check"
        };
    }
    if worker.id != task.agent_id {
        if job.role_conflict {
            return "Role correction";
        }
        if job.offers.contains(&slot) {
            return "Agent request";
        }
        if worker.role.is_some() {
            return "Role match";
        }
        if let Some(role) = task.role.as_deref().and_then(normalize_role_label) {
            if run.schedule.reliability(&role, &worker.id) > 500 {
                return "Previous success";
            }
        }
        return "Idle worker";
    }
    if task.writes {
        return "Writer ownership";
    }
    if task.retries > 0 || run.schedule.pinned.contains(&task.id) {
        return "Retain context";
    }
    match job.urgency {
        3 => "Conflicting checks",
        2 => "Failed check",
        1 => "Recheck changed file",
        _ if matches!(task.role.as_deref(), Some("review" | "test")) => "Independent review",
        _ if job.pinned => "Reserved role",
        _ if depth > 1 => "Critical path",
        _ => "Planned owner",
    }
}

pub(super) fn select(state: Option<&AppState>, run: &mut SwarmRun) -> Vec<usize> {
    let parallel = run.template == SwarmTemplate::Parallel;
    let mut occupied = HashSet::new();
    let mut writer_taken = false;
    for task in &run.tasks {
        if matches!(task.state, State::Dispatched | State::Running) {
            occupied.insert(task.agent_id.as_str());
            writer_taken |= task.writes;
        }
    }
    let mut ready = Vec::new();
    for (index, task) in run.tasks.iter().enumerate() {
        if task.state != State::Ready {
            continue;
        }
        if task.writes {
            // Preserve the existing single writer and plan order. Parallel
            // writers still keep their original disjoint regions.
            if (!parallel && writer_taken) || occupied.contains(task.agent_id.as_str()) {
                continue;
            }
            writer_taken = true;
        }
        ready.push(index);
    }
    if ready.is_empty() {
        if run.mail.writer_finished || run.tasks.iter().all(|t| t.state.is_terminal()) {
            run.mail.writer_finished = false;
            super::evidence::refresh(run);
        }
        return vec![];
    }
    let ids: HashMap<_, _> = run
        .tasks
        .iter()
        .enumerate()
        .map(|(i, t)| (t.id.as_str(), i))
        .collect();
    let inputs = check_inputs(&run.tasks, &ids);
    let roster = run.agent_ids.iter().map(String::as_str).collect();
    let workers = workers(state, run, &ready, &occupied, &roster, &inputs);
    let depth = depths(&run.tasks, &ids);
    let mut jobs: Vec<_> = ready
        .into_iter()
        .map(|i| job(state, run, i, &workers, &ids, &roster, inputs.get(&i)))
        .collect();
    // A legacy or exhausted plan can disagree with an explicit roster
    // role. Wait for another wave while peers are working. If nothing can
    // advance, surface the conflict instead of sending it to the wrong lane.
    if occupied.is_empty() && jobs.iter().all(|j| j.choices.is_empty()) {
        let mut failed = Vec::new();
        for job in jobs.iter().filter(|j| j.role_conflict) {
            let task = &mut run.tasks[job.index];
            let id = task.id.clone();
            let message = format!(
                "No eligible worker for task '{id}' ({}). Check the roster roles or select a flexible worker.",
                task.role.as_deref().unwrap_or("unassigned")
            );
            task.state = State::Failed;
            task.failed = true;
            task.output = Some(message.clone());
            run.report_output.get_or_insert(message);
            failed.push(id);
        }
        if !failed.is_empty() {
            super::delivery::skip_dependents_of(run, failed.iter().map(String::as_str));
        }
    }
    jobs.retain(|j| !j.choices.is_empty());
    // A ready task waiting for its owner is not a dispatch. Only read
    // the evidence files once we know there is actual work to send.
    if jobs.is_empty() && !run.mail.writer_finished {
        return vec![];
    }
    run.mail.writer_finished = false;
    super::evidence::refresh(run);
    for job in &mut jobs {
        let task = &run.tasks[job.index];
        if !task.writes {
            job.urgency = run.mail.urgency(task);
        }
    }
    // Stable ties retain planner order. An alternating path can move another
    // *tentative* match, never a task already sent to a provider.
    jobs.sort_by_key(|j| {
        (
            Reverse(run.tasks[j.index].writes),
            Reverse(j.urgency),
            Reverse(j.pinned),
            Reverse(depth[j.index]),
            j.choices.len(),
        )
    });
    let choices: Vec<_> = jobs
        .iter_mut()
        .map(|j| std::mem::take(&mut j.choices))
        .collect();
    let assignments = matching::assign(&choices, workers.len());
    let mut wave = Vec::new();
    for (job, slot) in jobs.iter().zip(assignments) {
        let Some(slot) = slot else { continue };
        let task = &run.tasks[job.index];
        let decision = ScheduleDecision {
            from_agent: task.agent_id.clone(),
            to_agent: workers[slot].id.to_owned(),
            reason: reason(run, task, job, &workers, slot, depth[job.index]),
            depth: depth[job.index],
        };
        wave.push((job.index, decision));
    }
    wave.sort_by_key(|(i, _)| *i);
    let mut indices = Vec::with_capacity(wave.len());
    for (index, decision) in wave {
        let task = &mut run.tasks[index];
        task.agent_id.clone_from(&decision.to_agent);
        run.schedule
            .decisions
            .entry(task.id.clone())
            .or_default()
            .push(decision);
        indices.push(index);
    }
    indices
}
