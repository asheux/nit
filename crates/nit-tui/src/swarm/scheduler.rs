//! Workers offer context through task mail. The runtime is the single commit
//! point: no provider sees a prompt until the whole wave has been matched.
mod matching;

use std::cell::{Cell, OnceCell};
use std::cmp::Reverse;
use std::collections::{hash_map::Entry, HashMap, HashSet, VecDeque};
use std::path::Path;
use std::rc::Rc;

use nit_core::{AgentStatus, AppState};

use super::mission::{agent_workloads, resolve_base_agent_id};
use super::plan_parser::direct_role_hint_for_agent;
use super::types::ScheduleDecision;
use super::{normalize_role_label, SwarmRun, SwarmTask, SwarmTaskState as State, SwarmTemplate};

#[derive(Default)]
pub(super) struct Schedule {
    /// Decide once after preflight. Only the trigger is stable. The actual
    /// commands still use the latest write set, including any repair wave.
    pub(super) auto_gates: Option<AutoGates>,
    /// Only runtime-built analysis groups may summarize their direct inputs.
    pub(super) groups: HashSet<String>,
    /// Pinned task id to reserved bytes of operator guidance.
    pinned: HashMap<String, usize>,
    decisions: HashMap<String, Vec<ScheduleDecision>>,
    /// Distinct non-planner lanes across committed waves of this task graph.
    /// A fresh schedule on a follow-up starts a new count.
    dispatched_workers: HashSet<String>,
    // Role -> base worker -> (complete deliveries, attempts). No prompt or
    // output crosses missions. This is reliability, never a correctness vote.
    delivery: HashMap<String, HashMap<String, (usize, usize)>>,
}

pub(super) struct AutoGates {
    pub tasks: usize,
    pub skip: bool,
}

impl Schedule {
    pub(super) fn dispatched_worker_count(&self) -> usize {
        self.dispatched_workers.len()
    }

    pub(super) fn pin(&mut self, id: &str) {
        self.pinned.entry(id.into()).or_default();
    }

    pub(super) fn reserve_guidance(&mut self, id: &str, bytes: usize) {
        *self.pinned.entry(id.into()).or_default() += bytes;
    }

    pub(super) fn guidance_bytes(&self, id: &str) -> usize {
        self.pinned.get(id).copied().unwrap_or(0)
    }

    pub(super) fn pinned(&self, id: &str) -> bool {
        self.pinned.contains_key(id)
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
fn depths(tasks: &[SwarmTask], ids: &HashMap<String, usize>) -> Vec<usize> {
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
}

// Ready checks need past authors. Future checks need the reverse mapping:
// which ready inputs must each worker avoid? Walk once per set of inputs
// and stop at the completed part of the plan.
#[derive(Default)]
struct Independence {
    authors: HashMap<usize, Rc<Exclusions>>,
    checking: HashMap<usize, Rc<Exclusions>>,
}

fn check_inputs(
    run: &SwarmRun,
    ids: &HashMap<String, usize>,
    roster: &Roster<'_>,
    slots: &HashMap<&str, usize>,
    reserve_flexible: bool,
) -> Independence {
    let mut by_deps = HashMap::new();
    let tasks = &run.tasks;
    let mut inputs = Independence::default();
    let mut future = HashMap::<usize, Vec<usize>>::new();
    let mut seen = vec![usize::MAX; tasks.len()];
    let mut stack = Vec::new();
    for (index, task) in tasks.iter().enumerate() {
        if !matches!(task.state, State::Ready | State::Pending)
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
        if task.state == State::Pending {
            let owner = ownership(run, task, roster);
            if owner == Ownership::Pinned || (reserve_flexible && owner == Ownership::Flexible) {
                if let Some(&slot) = slots.get(task.agent_id.as_str()) {
                    future
                        .entry(slot)
                        .or_default()
                        .extend(task.deps.iter().filter_map(|dep| ids.get(dep).copied()));
                }
            }
            continue;
        }
        let group = (task.role.as_deref(), task.deps.as_slice());
        if let Some(shared) = by_deps.get(&group) {
            inputs.authors.insert(index, Rc::clone(shared));
            continue;
        }
        seen[index] = index;
        stack.push(index);
        let mut authors = HashSet::new();
        while let Some(i) = stack.pop() {
            for dep in &tasks[i].deps {
                if let Some(&j) = ids.get(dep.as_str()) {
                    if seen[j] != index {
                        seen[j] = index;
                        if let Some(&slot) = slots.get(tasks[j].agent_id.as_str()) {
                            authors.insert(slot);
                        }
                        stack.push(j);
                    }
                }
            }
        }
        let authors = Rc::new(Exclusions {
            slots: authors,
            ..Exclusions::default()
        });
        by_deps.insert(group, Rc::clone(&authors));
        inputs.authors.insert(index, authors);
    }
    // Many reviewers can depend on the same summary of thousands of drafts.
    // Store that checker set once, instead of one copy per draft.
    let mut groups = HashMap::<Vec<usize>, Vec<usize>>::new();
    for (worker, mut pending) in future {
        pending.sort_unstable();
        pending.dedup();
        groups.entry(pending).or_default().push(worker);
    }
    seen.fill(usize::MAX);
    for (stamp, (mut pending, checkers)) in groups.into_iter().enumerate() {
        // Exclusions cache positions in a role-specific worker ranking.
        let mut by_role = HashMap::new();
        while let Some(i) = pending.pop() {
            if seen[i] == stamp {
                continue;
            }
            seen[i] = stamp;
            if tasks[i].state == State::Ready {
                match inputs.checking.entry(i) {
                    Entry::Vacant(entry) => {
                        let shared = by_role.entry(tasks[i].role.as_deref()).or_insert_with(|| {
                            Rc::new(Exclusions {
                                slots: checkers.iter().copied().collect(),
                                ..Exclusions::default()
                            })
                        });
                        entry.insert(Rc::clone(shared));
                    }
                    Entry::Occupied(mut entry) => {
                        Rc::make_mut(entry.get_mut()).slots.extend(&checkers);
                    }
                }
            } else if tasks[i].state == State::Pending {
                pending.extend(
                    tasks[i]
                        .deps
                        .iter()
                        .filter_map(|dep| ids.get(dep.as_str()).copied()),
                );
            }
        }
    }
    inputs
}

#[derive(PartialEq, Eq)]
enum Ownership {
    Pinned,
    Flexible,
    RoleConflict,
}

type Roster<'a> = HashMap<&'a str, Option<String>>;

// Resolve role constraints once per wave, for both planned owners and
// substitutes. A suggested writer is flexible on a reply-only plan.
fn roster<'a>(state: Option<&AppState>, run: &'a SwarmRun) -> Roster<'a> {
    let writer = run
        .integrator_agent_id
        .as_deref()
        .filter(|_| run.tasks.iter().any(|t| t.writes));
    run.agent_ids
        .iter()
        .map(|id| {
            let role = state
                .and_then(|s| direct_role_hint_for_agent(&s.agents.swarm_role_by_agent_id, id))
                .filter(|hint| run.mission_kind.allows_role(hint))
                .filter(|hint| hint != "integrate" || writer == Some(id.as_str()));
            (id.as_str(), role)
        })
        .collect()
}

fn ownership(run: &SwarmRun, task: &SwarmTask, roster: &Roster<'_>) -> Ownership {
    if !transferable(task)
        || task.retries > 0
        || task.output.is_some()
        || run.schedule.pinned(&task.id)
        || run.schedule.decisions.contains_key(&task.id)
        || !roster.contains_key(task.agent_id.as_str())
        || task.failed
        || run.handoffs.contains_key(&task.id)
    {
        return Ownership::Pinned;
    }
    let Some(hint) = roster[task.agent_id.as_str()].as_deref() else {
        return Ownership::Flexible;
    };
    if task
        .role
        .as_deref()
        .and_then(normalize_role_label)
        .as_deref()
        == Some(hint)
    {
        Ownership::Pinned
    } else {
        Ownership::RoleConflict
    }
}

fn workers(
    state: Option<&AppState>,
    lanes: &HashMap<&str, bool>,
    run: &SwarmRun,
    ready: &[usize],
    occupied: &HashSet<&str>,
    roster: &Roster<'_>,
) -> Vec<Worker> {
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
    let mut seen = HashSet::new();
    // Existing owners can still use nit's normal per-worker queue. Only
    // roster members idle in the same workspace may take *someone else's* work.
    run.agent_ids
        .iter()
        .chain(ready.iter().map(|&i| &run.tasks[i].agent_id))
        .map(String::as_str)
        .filter(|id| !occupied.contains(id) && seen.insert(*id))
        .filter_map(|id| {
            let idle = if let Some(s) = state {
                *lanes.get(id)?
                    && !loads.as_ref().is_some_and(|load| load(id).0)
                    && crate::app::resolve_dispatch_cwd(s, id) == run.spawn_cwd
            } else {
                false
            };
            Some(Worker {
                id: id.to_owned(),
                role: roster.get(id).cloned().flatten(),
                idle,
                spare: !planned.contains(id),
                reserved: reserved.contains(id) || !roster.contains_key(id),
            })
        })
        .collect()
}

struct Job {
    index: usize,
    urgency: u8,
    pinned: bool,
    choices: Choices,
    offers: HashSet<usize>,
    owner_is_author: bool,
    role_conflict: bool,
}

// Rank idle workers once per role. Store only differences for each task:
// copying a full worker list per owner makes even disjoint jobs quadratic.
#[derive(Default)]
struct Ranking {
    order: Vec<usize>,
    positions: Vec<usize>,
    spare_count: usize,
    // A match can move, but an occupied worker never becomes free during
    // one wave. Alternating paths still search the entire ranking.
    occupied_prefix: Cell<usize>,
}

// Checks of the same inputs share their authors and a cursor past the
// workers that are either excluded or already assigned in this wave.
#[derive(Clone, Default)]
struct Exclusions {
    slots: HashSet<usize>,
    count: OnceCell<usize>,
    prefix: Cell<usize>,
}

#[derive(Default)]
struct Choices {
    first: Option<usize>,
    last: Option<usize>,
    ranked: Rc<Ranking>,
    promoted: Vec<usize>,
    excluded: Rc<Exclusions>,
    len: usize,
}

impl Choices {
    fn only(first: Option<usize>) -> Self {
        Self {
            first,
            len: first.is_some() as usize,
            ..Self::default()
        }
    }

    fn candidates_from(&self, start: usize) -> impl Iterator<Item = usize> + '_ {
        // Offers can move a worker ahead of peers with the same workload.
        // Only the offered positions need to be stored per task.
        let group = move |lo: usize, hi: usize| {
            let lo = lo.max(start).min(hi);
            let promoted = &self.promoted[self.promoted.partition_point(|&p| p < lo)
                ..self.promoted.partition_point(|&p| p < hi)];
            promoted
                .iter()
                .copied()
                .chain((lo..hi).filter(move |p| promoted.binary_search(p).is_err()))
        };
        let split = self.ranked.spare_count;
        let peers = group(0, split)
            .chain(group(split, self.ranked.order.len()))
            .map(|p| self.ranked.order[p])
            .filter(|&w| {
                self.first != Some(w) && self.last != Some(w) && !self.excluded.slots.contains(&w)
            });
        self.first.into_iter().chain(peers).chain(self.last)
    }
}

impl matching::Row for Choices {
    fn candidates(&self) -> impl Iterator<Item = usize> {
        self.candidates_from(0)
    }

    fn first_free(&self, owner: &[Option<usize>]) -> Option<usize> {
        let mut start = self.ranked.occupied_prefix.get();
        while start < self.ranked.order.len() && owner[self.ranked.order[start]].is_some() {
            start += 1;
        }
        self.ranked.occupied_prefix.set(start);
        start = start.max(self.excluded.prefix.get());
        while let Some(&w) = self.ranked.order.get(start) {
            if owner[w].is_none() && !self.excluded.slots.contains(&w) {
                break;
            }
            start += 1;
        }
        self.excluded.prefix.set(start);
        self.candidates_from(start).find(|&w| owner[w].is_none())
    }
}

struct Candidates<'a> {
    workers: &'a [Worker],
    slots: HashMap<&'a str, usize>,
    by_role: HashMap<String, Rc<Ranking>>,
}

impl<'a> Candidates<'a> {
    fn new(workers: &'a [Worker]) -> Self {
        Self {
            workers,
            slots: workers
                .iter()
                .enumerate()
                .map(|(i, w)| (w.id.as_str(), i))
                .collect(),
            by_role: HashMap::new(),
        }
    }

    fn choices(
        &mut self,
        role: String,
        slot: Option<usize>,
        excluded: Rc<Exclusions>,
        offers: &HashSet<usize>,
        schedule: &Schedule,
    ) -> Choices {
        let workers = self.workers;
        let ranked = self.by_role.entry(role.clone()).or_insert_with(|| {
            let mut order: Vec<_> = workers
                .iter()
                .enumerate()
                .filter(|(_, w)| {
                    w.idle && !w.reserved && w.role.as_ref().is_none_or(|r| *r == role)
                })
                .map(|(i, _)| i)
                .collect();
            order.sort_by_cached_key(|&slot| {
                let w = &workers[slot];
                Reverse((
                    w.spare,
                    w.role.is_some(),
                    schedule.reliability(&role, &w.id),
                ))
            });
            let mut positions = vec![usize::MAX; workers.len()];
            for (pos, &worker) in order.iter().enumerate() {
                positions[worker] = pos;
            }
            Rc::new(Ranking {
                spare_count: order.partition_point(|&worker| workers[worker].spare),
                order,
                positions,
                ..Ranking::default()
            })
        });
        let mut len = ranked.order.len()
            - *excluded.count.get_or_init(|| {
                excluded
                    .slots
                    .iter()
                    .filter(|&&w| ranked.positions[w] != usize::MAX)
                    .count()
            });
        // Keep a future reviewer independent where another worker can
        // take the draft. A lone owner may still do a labelled self-check.
        let owner = slot.filter(|s| len == 0 || !excluded.slots.contains(s));
        if owner.is_some_and(|s| ranked.positions[s] == usize::MAX || excluded.slots.contains(&s)) {
            len += 1;
        }
        let mut promoted: Vec<_> = offers
            .iter()
            .map(|&w| ranked.positions[w])
            .filter(|&pos| pos != usize::MAX)
            .collect();
        promoted.sort_unstable();
        Choices {
            first: owner.filter(|&s| workers[s].idle),
            last: owner.filter(|&s| !workers[s].idle),
            ranked: Rc::clone(ranked),
            promoted,
            excluded,
            len,
        }
    }
}

fn job(
    run: &SwarmRun,
    index: usize,
    pool: &mut Candidates<'_>,
    ids: &HashMap<String, usize>,
    roster: &Roster<'_>,
    inputs: &mut Independence,
) -> Job {
    let task = &run.tasks[index];
    let owner = ownership(run, task, roster);
    let pinned = owner == Ownership::Pinned;
    let role_conflict = owner == Ownership::RoleConflict;
    let slot = pool
        .slots
        .get(task.agent_id.as_str())
        .copied()
        .filter(|_| !role_conflict);
    let mut excluded = inputs.authors.remove(&index).unwrap_or_default();
    let owner_is_author = slot.is_some_and(|s| excluded.slots.contains(&s));
    let mut offers = HashSet::new();
    let choices = if pinned {
        Choices::only(slot)
    } else {
        for dep in &task.deps {
            if run.mail.offered(dep, &task.id) {
                if let Some(&worker) = ids
                    .get(dep.as_str())
                    .and_then(|&i| pool.slots.get(run.tasks[i].agent_id.as_str()))
                {
                    offers.insert(worker);
                }
            }
        }
        if let Some(extra) = inputs.checking.remove(&index) {
            if excluded.slots.is_empty() {
                excluded = extra;
            } else {
                // Merging author and checker sets needs a fresh ranking cursor.
                let mut slots = Rc::try_unwrap(excluded)
                    .map_or_else(|shared| shared.slots.clone(), |set| set.slots);
                slots.extend(&extra.slots);
                excluded = Rc::new(Exclusions {
                    slots,
                    ..Exclusions::default()
                });
            }
        }
        let role = task
            .role
            .as_deref()
            .and_then(normalize_role_label)
            .unwrap_or_default();
        pool.choices(role, slot, excluded, &offers, &run.schedule)
    };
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
    if task.retries > 0 || run.schedule.pinned(&task.id) {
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

// A busy owner's queue is a fallback. The first match can use it before
// discovering that moving another job would free an idle worker. Keep the
// selected jobs and try to place the queued ones without using any queue.
fn assign_wave(mut choices: Vec<Choices>, workers: &[Worker]) -> Vec<Option<usize>> {
    let mut assigned = matching::assign(&choices, workers.len());
    let queued: Vec<_> = assigned
        .iter()
        .enumerate()
        .filter_map(|(i, &slot)| {
            let worker = slot?;
            (slot == choices[i].last && choices[i].len > 1).then_some((i, worker))
        })
        .collect();
    if queued.is_empty() {
        return assigned;
    }
    let available = |w: &Worker| w.idle && !w.reserved;
    if assigned
        .iter()
        .flatten()
        .filter(|&&w| available(&workers[w]))
        .count()
        == workers.iter().filter(|w| available(w)).count()
    {
        return assigned;
    }
    for row in &mut choices {
        row.last = None;
    }
    for &(i, _) in &queued {
        assigned[i] = None;
    }
    matching::fill(
        &choices,
        workers.len(),
        &mut assigned,
        queued.iter().map(|&(i, _)| i),
    );
    for (i, owner) in queued {
        assigned[i].get_or_insert(owner);
    }
    assigned
}

pub(super) fn select(state: Option<&AppState>, run: &mut SwarmRun) -> Vec<usize> {
    // A burst of completions can leave just one join waiting for the
    // last result. Don't rebuild the set of busy agents for each reply.
    let mut ready: Vec<_> = run
        .tasks
        .iter()
        .enumerate()
        .filter_map(|(i, t)| (t.state == State::Ready).then_some(i))
        .collect();
    let mut occupied = HashSet::new();
    let mut lanes = HashMap::new();
    if !ready.is_empty() {
        // A busy owner has a queue. A removed or unsupported lane cannot
        // accept a turn at all and would never send a completion event.
        if let Some(state) = state {
            let supported =
                |lane: &nit_core::AgentLane| !lane.shadow && (lane.is_codex() || lane.is_claude());
            // Reserve only workers we can actually start. Concrete lanes
            // always take precedence, including busy and disabled ones.
            if state
                .agents
                .agents_get(&run.planner_agent_id)
                .is_some_and(supported)
            {
                lanes.extend(
                    run.agent_ids
                        .iter()
                        .filter(|id| super::clones::is_deferred_clone(run, id))
                        .map(|id| (id.as_str(), true)),
                );
            }
            for lane in &state.agents.agents {
                if supported(lane) {
                    lanes.insert(lane.id.as_str(), lane.status == AgentStatus::Idle);
                } else {
                    lanes.remove(lane.id.as_str());
                }
            }
        }
        let parallel = run.template == SwarmTemplate::Parallel;
        let mut writer_taken = false;
        for task in &run.tasks {
            if matches!(task.state, State::Dispatched | State::Running) {
                occupied.insert(task.agent_id.as_str());
                writer_taken |= task.writes;
            }
        }
        // Preserve plan order and admit at most one writer outside Parallel.
        ready.retain(|&i| {
            let task = &run.tasks[i];
            if !task.writes {
                return true;
            }
            // A missing writer must fail its own handoff without taking
            // the one available writing slot from an independent task.
            if state.is_some() && !lanes.contains_key(task.agent_id.as_str()) {
                return true;
            }
            if (!parallel && writer_taken) || occupied.contains(task.agent_id.as_str()) {
                return false;
            }
            writer_taken = true;
            true
        });
    }
    if ready.is_empty() {
        if run.mail.writer_finished || run.tasks.iter().all(|t| t.state.is_terminal()) {
            run.mail.writer_finished = false;
            super::evidence::refresh(run);
        }
        return vec![];
    }
    run.mail.index_tasks(&run.tasks);
    let ids = &run.mail.task_ids;
    let roster = roster(state, run);
    let workers = workers(state, &lanes, run, &ready, &occupied, &roster);
    let mut pool = Candidates::new(&workers);
    let depth = depths(&run.tasks, ids);
    let mut candidates = |reserve_flexible| {
        let mut inputs = check_inputs(run, ids, &roster, &pool.slots, reserve_flexible);
        ready
            .iter()
            .map(|&i| job(run, i, &mut pool, ids, &roster, &mut inputs))
            .collect::<Vec<_>>()
    };
    let mut jobs = candidates(true);
    // A checker can be the only worker eligible to draft. Before declaring
    // a role conflict, let its unopened check move to a peer next wave.
    // Keep pinned checks and all actual authors excluded.
    if occupied.is_empty() && jobs.iter().all(|j| j.choices.len == 0) {
        jobs = candidates(false);
    }
    // A flexible job can wait for a peer to finish before we report a
    // missing owner or incompatible role. A pinned job can only wait if
    // its own worker is still occupied.
    let blocked = occupied.is_empty() && jobs.iter().all(|j| j.choices.len == 0);
    let unavailable: Vec<_> = jobs
        .iter()
        .filter(|j| {
            j.choices.len == 0
                && (blocked
                    || (j.pinned && !occupied.contains(run.tasks[j.index].agent_id.as_str())))
        })
        .collect();
    if !unavailable.is_empty() {
        let mut failed = Vec::new();
        for job in unavailable {
            let task = &mut run.tasks[job.index];
            let id = task.id.clone();
            let message = if job.role_conflict {
                format!(
                    "No eligible worker for task '{id}' ({}). Check the roster roles or select a flexible worker.",
                    task.role.as_deref().unwrap_or("unassigned")
                )
            } else {
                format!("Worker '{}' is unavailable for task '{id}'. Check the team roster before retrying.", task.agent_id)
            };
            task.state = State::Failed;
            task.failed = true;
            task.output = Some(message.clone());
            run.report_output.get_or_insert(message);
            failed.push(id);
        }
        super::delivery::skip_dependents_of(run, failed.iter().map(String::as_str));
    }
    jobs.retain(|j| j.choices.len != 0 && run.tasks[j.index].state == State::Ready);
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
            j.choices.len,
        )
    });
    let choices: Vec<_> = jobs
        .iter_mut()
        .map(|j| std::mem::take(&mut j.choices))
        .collect();
    let assignments = assign_wave(choices, &workers);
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
        if task.agent_id != run.planner_agent_id {
            run.schedule
                .dispatched_workers
                .insert(task.agent_id.clone());
        }
        run.schedule
            .decisions
            .entry(task.id.clone())
            .or_default()
            .push(decision);
        indices.push(index);
    }
    indices
}

#[cfg(test)]
mod tests {
    use super::*;
    use matching::Row;

    #[test]
    fn queue_fallback_keeps_selected_jobs_and_fills_all_possible_idle_slots() {
        let workers: Vec<_> = (0..4)
            .map(|i| Worker {
                id: format!("w{i}"),
                role: None,
                idle: i < 2,
                spare: false,
                reserved: false,
            })
            .collect();
        // Three jobs. Each has one of four owners and any subset of two
        // idle substitutes. Compare against a separate idle-only matching.
        for mask in 0..4096 {
            let mut pool = Candidates::new(&workers);
            let mut choices = vec![];
            for job in 0..3 {
                let bits: usize = mask >> (4 * job);
                let excluded = Exclusions {
                    slots: (0..2).filter(|&w| bits & (4 << w) != 0).collect(),
                    ..Default::default()
                };
                choices.push(pool.choices(
                    "draft".into(),
                    Some(bits & 3),
                    Rc::new(excluded),
                    &HashSet::new(),
                    &Schedule::default(),
                ));
            }
            let rows: Vec<Vec<_>> = choices.iter().map(|r| r.candidates().collect()).collect();
            let original = matching::assign(&rows, workers.len());
            let actual = assign_wave(choices, &workers);
            let mut idle_rows = vec![];
            let mut seen = HashSet::new();
            for (i, &slot) in actual.iter().enumerate() {
                assert_eq!(slot.is_some(), original[i].is_some(), "{mask:#x}");
                if let Some(w) = slot {
                    assert!(rows[i].contains(&w) && seen.insert(w), "{mask:#x}");
                    idle_rows.push(
                        rows[i]
                            .iter()
                            .copied()
                            .filter(|&w| workers[w].idle)
                            .collect::<Vec<_>>(),
                    );
                }
            }
            assert_eq!(
                actual
                    .iter()
                    .flatten()
                    .filter(|&&w| workers[w].idle)
                    .count(),
                matching::assign(&idle_rows, workers.len())
                    .iter()
                    .flatten()
                    .count(),
                "{mask:#x}"
            );
        }
    }

    #[test]
    fn sparse_offers_match_eager_ranking_and_reassignment() {
        let workers: Vec<_> = (0..6)
            .map(|i| Worker {
                id: format!("w{i}"),
                role: None,
                idle: true,
                spare: i % 2 == 1,
                reserved: false,
            })
            .collect();
        let mut pool = Candidates::new(&workers);
        let schedule = Schedule::default();
        for mask in 0u32..64 {
            let mut choices = vec![];
            let mut expected = vec![];
            for id in 0..8 {
                let offered: HashSet<_> = (0..6)
                    .filter(|&w| mask & (1 << ((w + id) % 6)) != 0)
                    .collect();
                let owner = id % 3;
                let mut excluded = Exclusions::default();
                excluded.slots.insert((owner + 1) % 6);
                let mut order: Vec<_> = (0..6)
                    .filter(|&i| i != owner && !excluded.slots.contains(&i))
                    .collect();
                order.sort_by_key(|&i| Reverse((workers[i].spare, offered.contains(&i))));
                order.insert(0, owner);
                let row = pool.choices(
                    "draft".into(),
                    Some(owner),
                    Rc::new(excluded),
                    &offered,
                    &schedule,
                );
                assert_eq!(row.candidates().collect::<Vec<_>>(), order);
                assert_eq!(row.len, order.len());
                choices.push(row);
                expected.push(order);
            }
            assert_eq!(
                matching::assign(&choices, 6),
                matching::assign(&expected, 6)
            );
            // Each matching pass starts with a fresh set of worker vacancies.
            pool = Candidates::new(&workers);
        }
    }
}
