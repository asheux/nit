//! Exhaustive safety, recovery, progress and public trace checks on a finite table.
//! Observations are supplied data. Their provenance, the choice of abstraction
//! and its correspondence to any program are outside this check.
mod visibility;
pub use visibility::{Difference, Visibility};
mod progress;
pub use progress::{Avoidance, Progress, Recurrence};
mod snapshot;
pub use snapshot::{
    check_with_snapshot, unavailable_observations, ObservationSnapshot, SnapshotPin,
};

use crate::Verdict;
use anyhow::{ensure, Context, Result};
use serde::de::{value::MapAccessDeserializer, Error, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::marker::PhantomData;

const MAX_STATES: usize = 16_384;
const MAX_EVENTS: usize = 1_024;
const MAX_ROWS: usize = 131_072;
const MAX_LABEL: usize = 128;

#[derive(Debug, Serialize)]
pub struct Report {
    pub verdict: Verdict,
    pub model_verdict: Verdict,
    pub observations_verdict: Option<Verdict>,
    pub scope: &'static str,
    pub model_blake3: String,
    pub observations_blake3: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<ObservationSnapshot>,
    pub states: usize,
    pub events: usize,
    pub forbidden_states: usize,
    pub reachable_states: usize,
    pub transitions: usize,
    pub compared_rows: usize,
    pub mismatched_rows: usize,
    pub initial: Option<String>,
    /// Present only after validating a complete version 2 or 3 observation table.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observed_initial: Option<String>,
    /// Reachability using only validated v2/v3 rows and their own initial state.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observed_safety: Option<ObservedSafety>,
    /// The model's recovery requirement checked on validated rows from their own start.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observed_recovery: Option<Recovery>,
    /// The model's progress requirement checked on validated rows from their own start.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observed_progress: Option<Progress>,
    /// The model's recurrence requirement checked on validated rows from their own start.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observed_recurrence: Option<Recurrence>,
    /// Public traces under the two distinct starts supplied in a valid v3 table.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observed_visibility: Option<Visibility>,
    pub witness: Option<Witness>,
    pub recovery: Option<Recovery>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub progress: Option<Progress>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recurrence: Option<Recurrence>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub visibility: Option<Visibility>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_comparison: Option<OutputComparison>,
    pub mismatch: Option<Mismatch>,
    pub error: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct OutputComparison {
    pub observed_alternate: String,
    pub compared_outputs: usize,
    pub mismatched_outputs: usize,
    pub first_difference: Option<OutputMismatch>,
}

#[derive(Debug, Serialize)]
pub struct OutputMismatch {
    pub state: String,
    pub expected: String,
    pub actual: String,
}

#[derive(Debug, Serialize)]
pub struct ObservedSafety {
    pub reachable_states: usize,
    /// A shortest path through the supplied rows to a model-forbidden state.
    /// Absent when no such state is reachable from the supplied start.
    pub witness: Option<Witness>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Witness {
    /// A shortest event sequence from the initial state, possibly empty.
    pub events: Vec<String>,
    pub forbidden: String,
}

/// Recovery asks whether *some* finite sequence can reach the goal from
/// each reachable state. It does not require every execution to reach it.
#[derive(Clone, Debug, Serialize)]
pub struct Recovery {
    pub goal: String,
    pub recoverable_states: usize,
    pub witness: Option<RecoveryWitness>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub budget: Option<RecoveryBudget>,
}

/// If every reachable state can recover, the longest of their shortest
/// repairs. Otherwise the ordinary no-route witness takes priority.
#[derive(Clone, Debug, Serialize)]
pub struct RecoveryBudget {
    pub limit: u32,
    pub worst: Option<Repair>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Repair {
    pub state: String,
    pub prefix: Vec<String>,
    pub events: Vec<String>,
}

impl RecoveryBudget {
    pub fn exceeded(&self) -> bool {
        self.worst
            .as_ref()
            .is_none_or(|r| r.events.len() > self.limit as usize)
    }
}

impl Recovery {
    fn failed(&self) -> bool {
        self.witness.is_some() || self.budget.as_ref().is_some_and(RecoveryBudget::exceeded)
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct RecoveryWitness {
    /// A shortest trace from the initial state to a state with no path to the goal.
    pub events: Vec<String>,
    pub state: String,
}

#[derive(Debug, Serialize)]
pub struct Mismatch {
    pub from: String,
    pub event: String,
    pub expected: String,
    pub actual: String,
    /// Events reaching 'from' in the model. None means it is unreachable.
    pub model_prefix: Option<Vec<String>>,
}

fn preview(events: &[String]) -> String {
    // Keep labels intact, even if quoting them expands the display text.
    let mut shown = events.len().min(5);
    let mut text = format!("{:?}", &events[..shown]);
    while shown > 1 && text.len() > 240 {
        shown -= 1;
        text = format!("{:?}", &events[..shown]);
    }
    if shown < events.len() {
        text.push_str(" … (full trace in JSON)");
    }
    text
}

/// Display a model bound in the same units in CLI and editor reports.
pub fn event_count(n: usize) -> String {
    format!("{n} event{}", if n == 1 { "" } else { "s" })
}

fn summarize_service(
    out: &mut String,
    reachable: usize,
    recovery: Option<&Recovery>,
    progress: Option<&Progress>,
    recurrence: Option<&Recurrence>,
) {
    if let Some(recovery) = recovery {
        out.push_str(&format!(
                "\nRecovery · {}/{} reachable states have a finite path to {:?}. This does not guarantee eventual arrival.",
                recovery.recoverable_states, reachable, recovery.goal
            ));
        if let Some(w) = &recovery.witness {
            out.push_str(&format!(
                "\nCannot reach the goal from {:?} · shortest trace {}",
                w.state,
                preview(&w.events)
            ));
        }
        if let Some(budget) = &recovery.budget {
            out.push_str(&format!(
                "\nRecovery limit {} · {}",
                event_count(budget.limit as usize),
                if budget.exceeded() { "exceeded" } else { "met" }
            ));
            if let Some(r) = &budget.worst {
                out.push_str(&format!(
                    "\nWorst case {:?} after {} · shortest repair {} · {}",
                    r.state,
                    preview(&r.prefix),
                    event_count(r.events.len()),
                    preview(&r.events)
                ));
            }
        }
    }
    if let Some(p) = progress {
        if let Some(w) = &p.witness {
            out.push_str(&format!(
                "\nCan avoid {:?} forever · prefix {} to {:?}, repeat {}",
                p.goal,
                preview(&w.prefix),
                w.state,
                preview(&w.cycle)
            ));
        } else if let Some(n) = p.max_steps {
            out.push_str(&format!(
                "\nEvery event stream reaches {:?} within {} (tight bound).",
                p.goal,
                event_count(n)
            ));
        }
    }
    if let Some(r) = recurrence {
        if let Some(w) = &r.witness {
            out.push_str(&format!(
                "\nCan stop visiting {:?} forever · prefix {} to {:?}, repeat {}",
                r.goal,
                preview(&w.prefix),
                w.state,
                preview(&w.cycle)
            ));
        } else if let (Some(a), Some(b)) = (r.first_max_steps, r.return_max_steps) {
            out.push_str(&format!(
                    "\nEvery stream visits {:?} within {} and returns within {} after each visit (tight bounds).",
                r.goal, event_count(a), event_count(b)
                ));
        }
    }
}

impl Report {
    pub fn summary(&self) -> String {
        let mut properties = vec!["safety"];
        if self.recovery.is_some() {
            properties.push("recovery");
        }
        if self.progress.is_some() {
            properties.push("universal progress");
        }
        if self.recurrence.is_some() {
            properties.push("recurrence");
        }
        if self.visibility.is_some() {
            properties.push("public output comparison");
        }
        let mut out = format!(
            "{:?} · finite-state {}\n{}",
            self.verdict,
            properties.join(" · "),
            self.scope
        );
        // Evidence can contain long quoted labels. Keep every independent
        // finding and observation count ahead of the bounded detail text.
        let mut findings = Vec::new();
        if self.witness.is_some() {
            findings.push("safety");
        }
        if self.recovery.as_ref().is_some_and(Recovery::failed) {
            findings.push("recovery");
        }
        if self.progress.as_ref().is_some_and(|p| p.witness.is_some()) {
            findings.push("progress");
        }
        if self
            .recurrence
            .as_ref()
            .is_some_and(|r| r.witness.is_some())
        {
            findings.push("recurrence");
        }
        if self
            .visibility
            .as_ref()
            .is_some_and(|v| v.witness.is_some())
        {
            findings.push("visibility");
        }
        if self.observed_initial.is_some() && self.initial != self.observed_initial {
            findings.push("initial state");
        }
        if let Some(c) = &self.output_comparison {
            if self
                .visibility
                .as_ref()
                .is_some_and(|v| v.alternate != c.observed_alternate)
            {
                findings.push("alternate state");
            }
            if c.mismatched_outputs > 0 {
                findings.push("observed outputs");
            }
        }
        if self
            .observed_safety
            .as_ref()
            .is_some_and(|s| s.witness.is_some())
        {
            findings.push("observed safety");
        }
        if self
            .observed_visibility
            .as_ref()
            .is_some_and(|v| v.witness.is_some())
        {
            findings.push("observed visibility");
        }
        if self
            .observed_recovery
            .as_ref()
            .is_some_and(Recovery::failed)
        {
            findings.push("observed recovery");
        }
        if self
            .observed_progress
            .as_ref()
            .is_some_and(|p| p.witness.is_some())
        {
            findings.push("observed progress");
        }
        if self
            .observed_recurrence
            .as_ref()
            .is_some_and(|p| p.witness.is_some())
        {
            findings.push("observed recurrence");
        }
        if !findings.is_empty() {
            out.push_str(&format!("\nFindings · {}", findings.join(" · ")));
        }
        if self.mismatched_rows > 0 {
            out.push_str(&format!(
                "\nRows differ {}/{}",
                self.mismatched_rows, self.compared_rows
            ));
        }
        if let Some(view) = &self.observed_visibility {
            if let Some(w) = &view.witness {
                out.push_str(&format!(
                    "\nObserved public outputs differ after {} · {} · {:?} versus {:?}.",
                    event_count(w.events.len()),
                    preview(&w.events),
                    w.left_output,
                    w.right_output
                ));
            } else {
                out.push_str("\nObserved public outputs agree after every shared event sequence.");
            }
        } else if self.output_comparison.is_some() {
            out.push_str(
                "\nObserved public comparison skipped · the two supplied starts are identical.",
            );
        }
        if let Some(safety) = &self.observed_safety {
            if let Some(w) = &safety.witness {
                out.push_str(&format!(
                    "\nObserved forbidden state {:?} after {} from the supplied start · {}",
                    w.forbidden,
                    event_count(w.events.len()),
                    preview(&w.events)
                ));
            } else {
                out.push_str(&format!(
                    "\nObserved rows · {} states reachable from the supplied start · no forbidden state reached",
                    safety.reachable_states
                ));
            }
            if self.observed_recovery.is_some()
                || self.observed_progress.is_some()
                || self.observed_recurrence.is_some()
            {
                if self.initial == self.observed_initial && self.mismatched_rows == 0 {
                    out.push_str("\nObserved service results match the model below.");
                } else {
                    out.push_str("\nObserved service from the supplied start");
                    summarize_service(
                        &mut out,
                        safety.reachable_states,
                        self.observed_recovery.as_ref(),
                        self.observed_progress.as_ref(),
                        self.observed_recurrence.as_ref(),
                    );
                }
            }
        }
        if let Some(snapshot) = &self.snapshot {
            let status = if snapshot.pin_checked {
                "matched"
            } else {
                "captured"
            };
            out.push_str(&format!(
                "\nObservation snapshot {status} · {} inputs · BLAKE3 {}",
                snapshot.inputs_blake3.len(),
                snapshot.blake3
            ));
        }
        if let Some(error) = &self.error {
            out.push_str(&format!("\n{error}"));
        }
        if self.model_verdict != Verdict::Inconclusive {
            out.push_str(&format!(
                "\nModel {:?} · {}/{} states reachable · {} · {} transitions",
                self.model_verdict,
                self.reachable_states,
                self.states,
                event_count(self.events),
                self.transitions
            ));
        }
        if let Some(w) = &self.witness {
            let n = w.events.len();
            out.push_str(&format!(
                "\nForbidden state {:?} after {}",
                w.forbidden,
                event_count(n)
            ));
            if n > 0 {
                out.push_str(&format!(" · {}", preview(&w.events)));
            }
        }
        summarize_service(
            &mut out,
            self.reachable_states,
            self.recovery.as_ref(),
            self.progress.as_ref(),
            self.recurrence.as_ref(),
        );
        if let Some(v) = &self.visibility {
            if let Some(w) = &v.witness {
                out.push_str(&format!(
                    "\nDifferent public outputs after {} · shortest trace {} · {:?} versus {:?}.",
                    event_count(w.events.len()),
                    preview(&w.events),
                    w.left_output,
                    w.right_output
                ));
            } else {
                out.push_str(&format!(
                    "\nSame public outputs from the initial state and {:?} after every shared event sequence.",v.alternate
                ));
            }
            if let Some(c) = &self.output_comparison {
                if c.observed_alternate != v.alternate {
                    out.push_str(&format!(
                        "\nAlternate state differs. Expected {:?}, got {:?}.",
                        v.alternate, c.observed_alternate
                    ));
                }
                out.push_str(&format!(
                    "\n{} of {} public outputs differ.",
                    c.mismatched_outputs, c.compared_outputs
                ));
                if let Some(d) = &c.first_difference {
                    out.push_str(&format!(
                        " At {:?}, expected {:?}, got {:?}.",
                        d.state, d.expected, d.actual
                    ));
                }
            }
        }
        if let (Some(expected), Some(actual)) = (&self.initial, &self.observed_initial) {
            if expected == actual {
                out.push_str(&format!("\nInitial state agrees · {actual:?}"));
            } else {
                out.push_str(&format!(
                    "\nInitial state differs before any event. Expected {expected:?}, got {actual:?}."
                ));
            }
        } else if self.compared_rows > 0 {
            out.push_str("\nVersion 1 rows omit the observed initial state.");
        }
        match &self.mismatch {
            Some(m) => {
                let replay = match &m.model_prefix {
                    Some(prefix) => format!(
                        "Shortest model prefix {}, then {:?} from {:?}.",
                        preview(prefix),
                        m.event,
                        m.from
                    ),
                    None => format!(
                        "Event {:?} from {:?} (unreachable in the model).",
                        m.event, m.from
                    ),
                };
                out.push_str(&format!(
                    "\nObservations differ in {}/{} rows. {replay} Expected {:?}, got {:?}.",
                    self.mismatched_rows, self.compared_rows, m.expected, m.actual
                ));
            }
            None if self.compared_rows > 0 => {
                out.push_str(&format!(
                    "\nAll {} supplied rows agree.",
                    self.compared_rows
                ));
            }
            None if self.observations_verdict.is_none() => {
                out.push_str("\nNo observations supplied.")
            }
            None => out.push_str("\nObservation comparison inconclusive."),
        }
        const MAX: usize = 3000;
        const OMITTED: &str = "\nDetails omitted. Use --json for the full report.";
        if out.chars().nth(MAX).is_some() {
            let budget = MAX - OMITTED.len();
            if let Some((cut, _)) = out.char_indices().nth(budget) {
                out.truncate(out[..cut].rfind('\n').unwrap_or(cut));
            }
            out.push_str(OMITTED);
        }
        crate::visible(&out, MAX)
    }
}

// Serde's derived structs also accept positional arrays. Require JSON objects
// at the document and row boundaries without losing duplicate-key detection.
struct Object<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Map<T>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for Map<T> {
            type Value = Object<T>;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a JSON object")
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                T::deserialize(MapAccessDeserializer::new(map)).map(Object)
            }
        }
        d.deserialize_map(Map(PhantomData))
    }
}

// Stop during parsing, before even a large array of empty labels is allocated.
fn limited<'de, D: Deserializer<'de>, T: Deserialize<'de>, const N: usize>(
    d: D,
) -> Result<Vec<T>, D::Error> {
    struct Array<T, const N: usize>(PhantomData<T>);
    impl<'de, T: Deserialize<'de>, const N: usize> Visitor<'de> for Array<T, N> {
        type Value = Vec<T>;
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            write!(f, "an array of 1 to {N} entries")
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let mut values = Vec::new();
            while let Some(item) = seq.next_element()? {
                if values.len() == N {
                    return Err(A::Error::invalid_length(N + 1, &self));
                }
                values.push(item);
            }
            if values.is_empty() {
                return Err(A::Error::invalid_length(0, &self));
            }
            Ok(values)
        }
    }
    d.deserialize_seq(Array::<T, N>(PhantomData))
}

// An omitted field is distinct from an explicit null, which is always invalid.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Model {
    version: u8,
    initial: String,
    #[serde(deserialize_with = "limited::<_, _, MAX_STATES>")]
    states: Vec<String>,
    #[serde(deserialize_with = "limited::<_, _, MAX_EVENTS>")]
    events: Vec<String>,
    #[serde(deserialize_with = "limited::<_, _, MAX_STATES>")]
    forbidden: Vec<String>,
    #[serde(default, deserialize_with = "present")]
    recover_to: Option<String>,
    #[serde(default, deserialize_with = "present")]
    recover_within: Option<u32>,
    #[serde(default, deserialize_with = "present")]
    must_reach: Option<String>,
    #[serde(default, deserialize_with = "present")]
    must_recur: Option<String>,
    #[serde(default, deserialize_with = "present")]
    visibility: Option<Object<PublicView>>,
    #[serde(deserialize_with = "limited::<_, _, MAX_ROWS>")]
    transitions: Vec<Object<Row>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PublicView {
    alternate: String,
    #[serde(deserialize_with = "limited::<_, _, MAX_STATES>")]
    outputs: Vec<Object<Output>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Output {
    state: String,
    value: String,
}

impl PublicView {
    fn indexed(&self, states: &Index) -> Result<(usize, Vec<String>)> {
        let &alternate = states
            .get(self.alternate.as_str())
            .context("unknown alternate state")?;
        ensure!(
            self.outputs.len() == states.len(),
            "expected one public output per state"
        );
        let mut outputs = vec![String::new(); states.len()];
        for Object(row) in &self.outputs {
            let &id = states
                .get(row.state.as_str())
                .context("unknown state in public outputs")?;
            ensure!(outputs[id].is_empty(), "duplicate state in public outputs");
            ensure!(valid_label(&row.value), "invalid public output");
            outputs[id].clone_from(&row.value);
        }
        Ok((alternate, outputs))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Observations {
    version: u8,
    #[serde(default, deserialize_with = "present")]
    initial: Option<String>,
    #[serde(default, deserialize_with = "present")]
    visibility: Option<Object<PublicView>>,
    #[serde(deserialize_with = "limited::<_, _, MAX_ROWS>")]
    transitions: Vec<Object<Row>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Row {
    from: String,
    event: String,
    to: String,
}

type Index<'a> = BTreeMap<&'a str, usize>;

fn valid_label(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= MAX_LABEL && !name.chars().any(char::is_control)
}

fn index<'a>(labels: &'a [String], field: &str) -> Result<Index<'a>> {
    let mut ids = Index::new();
    for (id, name) in labels.iter().enumerate() {
        ensure!(
            valid_label(name),
            "invalid {field} label at index {id}, expected 1–{MAX_LABEL} bytes of printable text"
        );
        ensure!(
            ids.insert(name.as_str(), id).is_none(),
            "duplicate {field} label {name:?}"
        );
    }
    Ok(ids)
}

/// Dense state-major layout makes validation and traversal independent of row order.
fn table(states: &Index, events: &Index, rows: &[Object<Row>]) -> Result<Vec<usize>> {
    let size = states.len() * events.len();
    ensure!(size <= MAX_ROWS, "more than {MAX_ROWS} state/event pairs");
    ensure!(
        rows.len() == size,
        "expected {size} transitions, got {}",
        rows.len()
    );
    let mut next = vec![usize::MAX; size];
    for (i, Object(row)) in rows.iter().enumerate() {
        let get = |ids: &Index, key: &str, field: &str| {
            ids.get(key)
                .copied()
                .with_context(|| format!("unknown {field} in row {i}"))
        };
        let from = get(states, &row.from, "from")?;
        let event = get(events, &row.event, "event")?;
        let slot = &mut next[from * events.len() + event];
        ensure!(*slot == usize::MAX, "duplicate state/event pair in row {i}");
        *slot = get(states, &row.to, "to")?;
    }
    // Exactly 'size' distinct, in-domain entries imply a total table.
    Ok(next)
}

/// Reverse BFS gives shortest distances to the goal in linear time. The
/// goal needs zero events and states without a path retain usize::MAX.
fn recovery_distances(next: &[usize], width: usize, goal: usize) -> Vec<usize> {
    let mut incoming = vec![Vec::new(); next.len() / width];
    for (i, &to) in next.iter().enumerate() {
        incoming[to].push(i / width);
    }
    let mut distances = vec![usize::MAX; incoming.len()];
    distances[goal] = 0;
    let mut queue = VecDeque::from([goal]);
    while let Some(to) = queue.pop_front() {
        for &from in &incoming[to] {
            if distances[from] == usize::MAX {
                distances[from] = distances[to] + 1;
                queue.push_back(from);
            }
        }
    }
    distances
}

// Check the search result using only the original transition rows. This is
// the certificate in proofs/Recovery.lean. A finite distance must descend
// to the goal. An unranked state cannot leave the unranked set.
fn valid_recovery(
    next: &[usize],
    width: usize,
    goal: usize,
    distances: &[usize],
    start: usize,
    order: &[usize],
) -> bool {
    let states = next.len() / width;
    if distances.len() != states || distances.get(goal) != Some(&0) {
        return false;
    }
    let mut inside = vec![false; states];
    for &state in order {
        if state >= states || inside[state] {
            return false;
        }
        inside[state] = true;
    }
    inside[start]
        && next.chunks_exact(width).enumerate().all(|(s, edges)| {
            if inside[s] && edges.iter().any(|&t| !inside[t]) {
                return false;
            }
            match distances[s] {
                0 => s == goal,
                usize::MAX => edges.iter().all(|&t| distances[t] == usize::MAX),
                // A descending edge proves feasibility. Checking the minimum
                // also rules out a shorter route via any other edge.
                n => n < states && edges.iter().map(|&t| distances[t]).min() == Some(n - 1),
            }
        })
}

struct Traversal {
    order: Vec<usize>,
    parent: Vec<Option<(usize, usize)>>,
}

impl Traversal {
    fn new(model: &Model, next: &[usize], start: usize) -> Self {
        // A FIFO traversal visits each reachable state exactly once. Event order
        // in the model breaks shortest-path ties, including ties between violations.
        let width = model.events.len();
        let mut order = vec![start];
        let mut parent = vec![None; model.states.len()];
        let mut cursor = 0;
        while cursor < order.len() {
            let from = order[cursor];
            cursor += 1;
            for event in 0..width {
                let to = next[from * width + event];
                if to != start && parent[to].is_none() {
                    parent[to] = Some((from, event));
                    order.push(to);
                }
            }
        }
        Self { order, parent }
    }

    fn trace(&self, model: &Model, mut state: usize) -> Vec<String> {
        let mut path = Vec::new();
        while let Some((prev, event)) = self.parent[state] {
            path.push(model.events[event].clone());
            state = prev;
        }
        path.reverse();
        path
    }

    fn recovery(
        &self,
        model: &Model,
        next: &[usize],
        goal: Option<usize>,
    ) -> Result<Option<Recovery>> {
        let Some(goal) = goal else {
            return Ok(None);
        };
        let width = model.events.len();
        let distances = recovery_distances(next, width, goal);
        ensure!(
            valid_recovery(next, width, goal, &distances, self.order[0], &self.order),
            "recovery search failed validation"
        );
        // Forward BFS order gives a shortest trace to the loss of recovery.
        let stuck = self
            .order
            .iter()
            .copied()
            .filter(|&s| distances[s] == usize::MAX);
        let witness = stuck.clone().next().map(|state| RecoveryWitness {
            state: model.states[state].clone(),
            events: self.trace(model, state),
        });
        let budget = if let Some(limit) = model.recover_within {
            // Prefer the earliest BFS prefix on ties. Only materialize one
            // repair, so even a long chain costs linear time and space.
            let worst = if witness.is_none() {
                let start = *self
                    .order
                    .iter()
                    .rev()
                    .max_by_key(|&&s| distances[s])
                    .context("empty recovery traversal")?;
                let mut s = start;
                let mut events = Vec::with_capacity(distances[s]);
                while s != goal {
                    let (event, &to) = next[s * width..(s + 1) * width]
                        .iter()
                        .enumerate()
                        .find(|&(_, &to)| distances[to] == distances[s] - 1)
                        .context("invalid recovery route")?;
                    events.push(model.events[event].clone());
                    s = to;
                }
                Some(Repair {
                    state: model.states[start].clone(),
                    prefix: self.trace(model, start),
                    events,
                })
            } else {
                None
            };
            Some(RecoveryBudget { limit, worst })
        } else {
            None
        };
        Ok(Some(Recovery {
            goal: model.states[goal].clone(),
            recoverable_states: self.order.len() - stuck.count(),
            witness,
            budget,
        }))
    }

    fn witness(&self, model: &Model, forbidden: &Index) -> Option<Witness> {
        self.order
            .iter()
            .find(|&&s| forbidden.contains_key(model.states[s].as_str()))
            .map(|&bad| Witness {
                events: self.trace(model, bad),
                forbidden: model.states[bad].clone(),
            })
    }
}

fn evaluate(report: &mut Report, bytes: &[u8], observations: Option<&[u8]>) -> Result<()> {
    let Object(model) = serde_json::from_slice::<Object<Model>>(bytes)?;
    ensure!(model.version == 1, "expected version 1");
    let states = index(&model.states, "state")?;
    let events = index(&model.events, "event")?;
    let &start = states
        .get(model.initial.as_str())
        .context("unknown initial state")?;
    // Membership also enforces the state label length and character rules.
    let recovery_goal = model
        .recover_to
        .as_deref()
        .map(|key| states.get(key).copied().context("unknown recover_to state"))
        .transpose()?;
    ensure!(
        model.recover_within.is_none() || recovery_goal.is_some(),
        "recover_within requires recover_to"
    );
    let progress_goal = model
        .must_reach
        .as_deref()
        .map(|key| states.get(key).copied().context("unknown must_reach state"))
        .transpose()?;
    let recurrent_goal = model
        .must_recur
        .as_deref()
        .map(|key| states.get(key).copied().context("unknown must_recur state"))
        .transpose()?;
    let forbidden = index(&model.forbidden, "forbidden")?;
    ensure!(
        forbidden.keys().all(|key| states.contains_key(key)),
        "unknown forbidden state"
    );
    let next = table(&states, &events, &model.transitions)?;

    let width = events.len();
    let forward = Traversal::new(&model, &next, start);
    let order = &forward.order;
    let trace = |state| forward.trace(&model, state);
    let recovery = forward.recovery(&model, &next, recovery_goal)?;
    let (progress, recurrence) =
        progress::check(&model, &next, start, progress_goal, recurrent_goal)?;
    let view = model
        .visibility
        .as_ref()
        .map(|v| v.0.indexed(&states))
        .transpose()?;
    if let Some((other, outputs)) = &view {
        ensure!(*other != start, "alternate state must differ from initial");
        report.visibility = Some(visibility::check(&model, &next, start, *other, outputs)?);
    }
    report.states = states.len();
    report.events = width;
    report.transitions = next.len();
    report.initial = Some(model.initial.clone());
    report.reachable_states = order.len();
    report.forbidden_states = forbidden.len();
    report.witness = forward.witness(&model, &forbidden);
    report.model_verdict = if report.witness.is_some() {
        Verdict::Counterexample
    } else {
        Verdict::Verified
    };
    if recovery.as_ref().is_some_and(Recovery::failed) {
        report.model_verdict = Verdict::Counterexample;
    }
    report.recovery = recovery;
    if let Some(recurrence) = recurrence {
        if recurrence.witness.is_some() {
            report.model_verdict = Verdict::Counterexample;
        }
        report.recurrence = Some(recurrence);
    }
    if let Some(progress) = progress {
        if progress.witness.is_some() {
            report.model_verdict = Verdict::Counterexample;
        }
        report.progress = Some(progress);
    }

    if report
        .visibility
        .as_ref()
        .is_some_and(|v| v.witness.is_some())
    {
        report.model_verdict = Verdict::Counterexample;
    }
    if let Some(data) = observations {
        let Object(obs) = serde_json::from_slice::<Object<Observations>>(data)?;
        ensure!(
            matches!(
                (obs.version, view.is_some(), obs.visibility.is_some()),
                (1 | 2, false, false) | (3, true, true)
            ),
            "visibility models require version 3 observations with public outputs. Other models require version 1 or 2 observations without visibility"
        );
        let observed_start = match (obs.version, obs.initial.as_deref()) {
            (1, None) => None,
            (2 | 3, Some(label)) => Some(
                *states
                    .get(label)
                    .context("unknown observed initial state")?,
            ),
            (1, Some(_)) => anyhow::bail!("version 1 observations must omit initial"),
            (2 | 3, None) => anyhow::bail!("observations require initial"),
            _ => anyhow::bail!("unsupported observation version"),
        };
        let actual = table(&states, &events, &obs.transitions)?;
        let mut output_differs = false;
        if let (Some((alternate, expected)), Some(Object(public))) = (view, obs.visibility) {
            let (observed, values) = public.indexed(&states)?;
            let differences = expected
                .iter()
                .zip(&values)
                .enumerate()
                .filter(|(_, (a, b))| a != b);
            let first_difference = differences
                .clone()
                .next()
                .map(|(id, (a, b))| OutputMismatch {
                    state: model.states[id].clone(),
                    expected: a.clone(),
                    actual: b.clone(),
                });
            let mismatched_outputs = differences.count();
            output_differs = alternate != observed || mismatched_outputs > 0;
            // Replaying a single reported start against itself would give
            // vacuous agreement. Still report its discrepancy with the model.
            if let Some(s) = observed_start.filter(|&s| s != observed) {
                report.observed_visibility = if s == start && !output_differs && next == actual {
                    report.visibility.clone()
                } else {
                    Some(visibility::check(&model, &actual, s, observed, &values)?)
                };
            }
            report.output_comparison = Some(OutputComparison {
                observed_alternate: public.alternate,
                compared_outputs: expected.len(),
                mismatched_outputs,
                first_difference,
            });
        }
        report.observed_initial = obs.initial;
        // Prefer a shortest reachable disagreement. Also compare unreachable
        // rows, without presenting those as traces from the initial state.
        let unreachable = (0..states.len()).filter(|&s| s != start && forward.parent[s].is_none());
        for from in order.iter().copied().chain(unreachable) {
            for event in 0..width {
                let i = from * width + event;
                report.compared_rows += 1;
                if next[i] == actual[i] {
                    continue;
                }
                report.mismatched_rows += 1;
                if report.mismatch.is_none() {
                    report.mismatch = Some(Mismatch {
                        from: model.states[from].clone(),
                        event: model.events[event].clone(),
                        expected: model.states[next[i]].clone(),
                        actual: model.states[actual[i]].clone(),
                        model_prefix: (from == start || forward.parent[from].is_some())
                            .then(|| trace(from)),
                    });
                }
            }
        }
        // A mismatch prefix belongs to the reference. The supplied table
        // can enter a forbidden state along an entirely different route.
        // Without an observed start (v1), do not infer one from the model.
        let start_differs = observed_start.is_some_and(|s| s != start);
        if let Some(s) = observed_start {
            // The targets come from the specification. Only the starting state
            // and transitions affect these searches, never the public readings.
            if !start_differs && report.mismatched_rows == 0 {
                report.observed_safety = Some(ObservedSafety {
                    reachable_states: report.reachable_states,
                    witness: report.witness.clone(),
                });
                report.observed_recovery = report.recovery.clone();
                report.observed_progress = report.progress.clone();
                report.observed_recurrence = report.recurrence.clone();
            } else {
                let graph = Traversal::new(&model, &actual, s);
                let recovery = graph.recovery(&model, &actual, recovery_goal)?;
                let (progress, recurrence) =
                    progress::check(&model, &actual, s, progress_goal, recurrent_goal)?;
                report.observed_safety = Some(ObservedSafety {
                    reachable_states: graph.order.len(),
                    witness: graph.witness(&model, &forbidden),
                });
                report.observed_recovery = recovery;
                report.observed_progress = progress;
                report.observed_recurrence = recurrence;
            }
        }
        report.observations_verdict = Some(
            if start_differs || output_differs || report.mismatch.is_some() {
                Verdict::Counterexample
            } else {
                Verdict::Verified
            },
        );
    }
    report.verdict = if report.observations_verdict == Some(Verdict::Counterexample) {
        Verdict::Counterexample
    } else {
        report.model_verdict
    };
    Ok(())
}

/// Check safety and optional recovery, first arrival, recurrence and public
/// output equality. Compare all supplied observation rows. Invalid documents
/// yield an inconclusive report. Oversized inputs are refused before hashing.
pub fn check(model: &[u8], observations: Option<&[u8]>) -> Result<Report> {
    ensure!(
        model.len() <= crate::MAX_BYTES as usize
            && observations.is_none_or(|data| data.len() <= crate::MAX_BYTES as usize),
        "each input must be at most 8 MiB"
    );
    let digest = |data: &[u8]| blake3::hash(data).to_string();
    let mut report = Report {
        verdict: Verdict::Inconclusive,
        model_verdict: Verdict::Inconclusive,
        observations_verdict: observations.map(|_| Verdict::Inconclusive),
        scope: "Checks the model and any supplied rows only. No software implementation was run or proved.",
        model_blake3: digest(model),
        observations_blake3: observations.map(digest),
        snapshot: None,
        states: 0,
        events: 0,
        forbidden_states: 0,
        reachable_states: 0,
        transitions: 0,
        compared_rows: 0,
        mismatched_rows: 0,
        initial: None,
        observed_initial: None,
        observed_safety: None,
        observed_recovery: None,
        observed_progress: None,
        observed_recurrence: None,
        observed_visibility: None,
        witness: None,
        recovery: None,
        progress: None,
        recurrence: None,
        visibility: None,
        output_comparison: None,
        mismatch: None,
        error: None,
    };
    if let Err(error) = evaluate(&mut report, model, observations) {
        let input = if report.model_verdict == Verdict::Inconclusive {
            "model"
        } else {
            "observations"
        };
        let reason = error
            .to_string()
            .chars()
            .take(300)
            .flat_map(char::escape_debug)
            .collect::<String>();
        report.error = Some(format!("Invalid {input}. {reason}"));
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use Verdict::{Counterexample, Inconclusive, Verified};

    fn model() -> Value {
        json!({
            "version": 1, "initial": "locked",
            "states": ["locked", "open", "breach"], "events": ["unlock", "try"],
            "forbidden": ["breach"],
            "transitions": [
                {"from":"locked", "event":"unlock", "to":"open"},
                {"from":"locked", "event":"try", "to":"locked"},
                {"from":"open", "event":"unlock", "to":"open"},
                {"from":"open", "event":"try", "to":"locked"},
                {"from":"breach", "event":"unlock", "to":"breach"},
                {"from":"breach", "event":"try", "to":"breach"}
            ]
        })
    }

    fn run(model: &Value, obs: Option<&Value>) -> Report {
        let bytes = obs.map(|o| serde_json::to_vec(o).unwrap());
        check(&serde_json::to_vec(model).unwrap(), bytes.as_deref()).unwrap()
    }

    #[test]
    fn observed_safety_matches_every_small_table_and_start() {
        let m = model();
        let mut rows = json!({"version":2, "transitions":m["transitions"]});
        // Each of the six possible inputs can land on any of three
        // states. A shortest path has no repeated state, so two events
        // suffice. Enumerate words explicitly in declared event order.
        let words: &[&[usize]] = &[&[], &[0], &[1], &[0, 0], &[0, 1], &[1, 0], &[1, 1]];
        for mut code in 0..729 {
            let mut dest = [0; 6];
            for (i, to) in dest.iter_mut().enumerate() {
                *to = code % 3;
                code /= 3;
                rows["transitions"][i]["to"] = m["states"][*to].clone();
            }
            for start in 0..3 {
                rows["initial"] = m["states"][start].clone();
                let mut reached = [false; 3];
                let mut witness = None;
                for &word in words {
                    let end = word.iter().fold(start, |s, &e| dest[2 * s + e]);
                    reached[end] = true;
                    if end == 2 && witness.is_none() {
                        witness = Some(
                            word.iter()
                                .map(|&e| ["unlock", "try"][e])
                                .collect::<Vec<_>>(),
                        );
                    }
                }
                let r = run(&m, Some(&rows));
                assert!(r.witness.is_none());
                let obs = r.observed_safety.unwrap();
                assert_eq!(obs.reachable_states, reached.iter().filter(|&&s| s).count());
                assert_eq!(
                    obs.witness.as_ref().map(|w| w
                        .events
                        .iter()
                        .map(String::as_str)
                        .collect::<Vec<_>>()),
                    witness
                );
                if let Some(w) = obs.witness {
                    assert_eq!(w.forbidden, "breach");
                    assert_eq!(r.verdict, Counterexample);
                }
            }
        }
    }

    #[test]
    fn supplied_service_results_match_short_words_on_every_three_state_table() {
        let mut m = model();
        m["recover_to"] = json!("locked");
        m["must_reach"] = json!("open");
        m["must_recur"] = json!("breach");
        let mut rows = json!({"version":2, "transitions":m["transitions"]});
        for mut code in 0..729 {
            let mut dest = [0; 6];
            for (i, to) in dest.iter_mut().enumerate() {
                *to = code % 3;
                code /= 3;
                rows["transitions"][i]["to"] = m["states"][*to].clone();
            }
            // Three events suffice to witness avoidance by repetition, even
            // for a return after leaving the goal. Try every binary word.
            let paths = |start| {
                (0..8).map(move |word| {
                    let mut path = [start; 4];
                    for i in 0..3 {
                        path[i + 1] = dest[2 * path[i] + ((word >> i) & 1)];
                    }
                    path
                })
            };
            let worst = |start, goal, skip: usize| {
                paths(start)
                    .map(|path| {
                        path[skip..]
                            .iter()
                            .position(|&s| s == goal)
                            .map(|n| n + skip)
                    })
                    .try_fold(0, |a, b| Some(a.max(b?)))
            };
            for start in 0..3 {
                rows["initial"] = m["states"][start].clone();
                let r = run(&m, Some(&rows));
                let p = r.observed_progress.unwrap();
                let renew = r.observed_recurrence.unwrap();
                let rec = r.observed_recovery.unwrap();
                let can_recover = |s| paths(s).any(|path| path.contains(&0));
                let reached = |s| paths(start).any(|path| path.contains(&s));
                let count = (0..3).filter(|&s| reached(s) && can_recover(s)).count();
                assert_eq!(rec.recoverable_states, count);
                assert_eq!(
                    rec.witness.is_some(),
                    (0..3).any(|s| reached(s) && !can_recover(s))
                );
                assert_eq!(p.max_steps, worst(start, 1, 0));
                assert_eq!(p.witness.is_some(), p.max_steps.is_none());
                let first = worst(start, 2, 0);
                assert_eq!(renew.first_max_steps, first);
                assert_eq!(renew.return_max_steps, first.and(worst(2, 2, 1)));
                assert_eq!(renew.witness.is_some(), renew.return_max_steps.is_none());
            }
        }
    }

    fn paired() -> (Value, Value) {
        let mut m = model();
        m["visibility"] = json!({"alternate":"open","outputs":[
            {"state":"breach","value":"red"},
            {"state":"locked","value":"idle"},
            {"state":"open","value":"idle"}
        ]});
        let obs = json!({"version":3,"initial":"locked","transitions":m["transitions"],
                       "visibility":m["visibility"]});
        (m, obs)
    }

    #[test]
    fn observed_public_traces_follow_the_supplied_pair_rows_and_outputs() {
        let (mut m, mut obs) = paired();
        // Keep the alternate unreachable from the primary, even after unlock.
        m["transitions"][0]["to"] = json!("locked");
        obs["transitions"] = m["transitions"].clone();
        let same = run(&m, Some(&obs));
        assert!(same.observed_visibility.unwrap().witness.is_none());
        // Only the alternate reaches red. Safety from the primary stays intact.
        obs["transitions"][3]["to"] = json!("breach");
        let r = run(&m, Some(&obs));
        assert!(r.visibility.unwrap().witness.is_none());
        assert!(r.observed_safety.unwrap().witness.is_none());
        assert_eq!(r.verdict, Counterexample);
        let d = r.observed_visibility.unwrap().witness.unwrap();
        assert_eq!(d.events, ["try"]);
        assert_eq!(d.left_state, "locked");
        assert_eq!(d.right_state, "breach");
        assert_eq!(d.right_output, "red");

        // A changed label can conceal the difference even with the faulty row.
        obs["visibility"]["outputs"][0]["value"] = json!("idle");
        let r = run(&m, Some(&obs));
        assert_eq!(r.verdict, Counterexample);
        assert!(r.observed_visibility.unwrap().witness.is_none());
        obs["visibility"]["outputs"][0]["value"] = json!("amber");
        obs["initial"] = json!("breach");
        let d = run(&m, Some(&obs))
            .observed_visibility
            .unwrap()
            .witness
            .unwrap();
        assert!(d.events.is_empty());
        assert_eq!(d.left_output, "amber");
        obs["visibility"]["alternate"] = json!("breach");
        let r = run(&m, Some(&obs));
        assert_eq!(r.verdict, Counterexample);
        assert!(r.summary().contains("two supplied starts are identical"));
        assert!(r.observed_visibility.is_none());
        assert!(r.observed_safety.unwrap().witness.is_some());
    }

    #[test]
    fn public_views_check_all_outputs_including_unreachable_states() {
        let (m, mut obs) = paired();
        obs["visibility"]["outputs"]
            .as_array_mut()
            .unwrap()
            .reverse();
        let r = run(&m, Some(&obs));
        assert_eq!(r.verdict, Verified);
        assert!(r.visibility.unwrap().witness.is_none());
        assert_eq!(r.output_comparison.unwrap().compared_outputs, 3);
        obs["visibility"]["outputs"][2]["value"] = json!("blue");
        let r = run(&m, Some(&obs));
        assert_eq!(r.verdict, Counterexample);
        assert_eq!(r.model_verdict, Verified);
        assert_eq!(r.mismatched_rows, 0);
        assert!(r.summary().contains("1 of 3 public outputs differ"));
        let c = r.output_comparison.unwrap();
        assert_eq!(c.mismatched_outputs, 1);
        assert_eq!(c.first_difference.unwrap().state, "breach");
        let (_, mut wrong) = paired();
        wrong["visibility"]["alternate"] = json!("breach");
        assert_eq!(run(&m, Some(&wrong)).verdict, Counterexample);
        wrong["initial"] = json!("open");
        wrong["transitions"][0]["to"] = json!("locked");
        let r = run(&m, Some(&wrong));
        assert_eq!(r.mismatched_rows, 1);
        assert_eq!(r.observations_verdict, Some(Counterexample));
        assert!(r.summary().contains("Alternate state differs"));
    }

    #[test]
    fn public_views_reject_incomplete_ambiguous_and_unbound_outputs() {
        let (m, obs) = paired();
        for v in [
            Value::Null,
            json!([]),
            json!([["x", "y"]]),
            json!({"alternate":"open"}),
        ] {
            let mut invalid = m.clone();
            invalid["visibility"] = v;
            assert_eq!(run(&invalid, None).verdict, Inconclusive);
        }
        let mut same = m.clone();
        same["visibility"]["alternate"] = json!("locked");
        assert_eq!(run(&same, None).verdict, Inconclusive);
        let mut rows = obs.clone();
        rows["version"] = json!(2);
        assert_eq!(run(&m, Some(&rows)).verdict, Inconclusive);
        rows.as_object_mut().unwrap().remove("visibility");
        assert_eq!(run(&m, Some(&rows)).verdict, Inconclusive);
        assert_eq!(run(&model(), Some(&obs)).verdict, Inconclusive);
        for i in 0..8 {
            let mut x = obs.clone();
            let view = &mut x["visibility"];
            match i {
                0 => {
                    view["outputs"].as_array_mut().unwrap().pop();
                }
                1 => view["outputs"][0]["state"] = json!("open"),
                2 => view["outputs"][0]["state"] = json!("undefined"),
                3 => view["outputs"][0]["value"] = json!("x".repeat(MAX_LABEL + 1)),
                4 => view["outputs"][0]["value"] = json!(""),
                5 => view["outputs"][0]["value"] = json!("a\tb"),
                6 => view["alternate"] = json!("unknown"),
                _ => view["extra"] = json!(true),
            }
            let mut bad = m.clone();
            bad["visibility"] = view.clone();
            let report = run(&bad, None);
            assert_eq!(report.verdict, Inconclusive);
            assert!(report.visibility.is_none());
            let r = run(&m, Some(&x));
            assert_eq!(r.verdict, Inconclusive);
            assert_eq!(r.model_verdict, Verified);
            assert_eq!(r.compared_rows, 0);
            assert!(r.output_comparison.is_none());
        }
    }

    #[test]
    fn recurrence_matches_all_three_state_two_event_tables_and_replays_evidence() {
        let mut m = model();
        for mut code in 0..729 {
            let mut next = [0; 6];
            for (i, t) in next.iter_mut().enumerate() {
                *t = code % 3;
                code /= 3;
                m["transitions"][i]["to"] = m["states"][*t].clone();
            }
            for start in 0..3 {
                m["initial"] = m["states"][start].clone();
                for goal in 0..3 {
                    m["must_recur"] = m["states"][goal].clone();
                    // A word of length three without a hit repeats a
                    // non-goal state, including for a positive return.
                    let bound = |s, first| {
                        (0..8).try_fold(0, |max, word: usize| {
                            let mut at = s;
                            if first && at == goal {
                                return Some(max);
                            }
                            for i in 0..3 {
                                at = next[2 * at + ((word >> i) & 1)];
                                if at == goal {
                                    return Some(max.max(i + 1));
                                }
                            }
                            None
                        })
                    };
                    let a = bound(start, true);
                    let b = a.and_then(|_| bound(goal, false));
                    let report = run(&m, None);
                    let r = report.recurrence.unwrap();
                    assert_eq!(r.first_max_steps, a);
                    assert_eq!(r.return_max_steps, b);
                    assert_eq!(
                        report.verdict == Verified,
                        report.witness.is_none() && b.is_some()
                    );
                    let step = |s: usize, event: &String| {
                        next[2 * s
                            + match event.as_str() {
                                "unlock" => 0,
                                "try" => 1,
                                _ => panic!("unknown event"),
                            }]
                    };
                    for (from, limit, path) in
                        [(start, a, r.first_longest), (goal, b, r.return_longest)]
                    {
                        assert_eq!(path.as_ref().map(Vec::len), limit);
                        if let Some(path) = path {
                            let mut at = from;
                            for (i, event) in path.iter().enumerate() {
                                at = step(at, event);
                                assert_eq!(at == goal, i + 1 == path.len());
                            }
                            assert_eq!(at, goal);
                        }
                    }
                    assert_eq!(r.witness.is_none(), b.is_some());
                    if let Some(w) = r.witness {
                        let mut at = start;
                        let mut visits = usize::from(start == goal);
                        for event in &w.prefix {
                            at = step(at, event);
                            visits += usize::from(at == goal);
                        }
                        assert_eq!(visits, usize::from(a.is_some()));
                        assert_eq!(m["states"][at], w.state);
                        assert!(!w.cycle.is_empty());
                        let head = at;
                        for event in &w.cycle {
                            assert_ne!(at, goal);
                            at = step(at, event);
                        }
                        assert_eq!(at, head);
                    }
                }
            }
        }
    }

    #[test]
    fn paired_arrival_and_return_checks_match_separate_runs() {
        // Includes different goals, first-visit failure and a missed return
        // after step zero. The latter must not change the arrival verdict.
        for mut code in 0..16 {
            let mut m = json!({"version":1, "initial":"s", "states":["s","g"],
                "events":["a","b"], "forbidden":["g"], "transitions":[]});
            for state in ["s", "g"] {
                for event in ["a", "b"] {
                    let to = ["s", "g"][code % 2];
                    code /= 2;
                    m["transitions"]
                        .as_array_mut()
                        .unwrap()
                        .push(json!({"from":state,"event":event,"to":to}));
                }
            }
            let compare = |model: &Value| serde_json::to_value(run(model, None)).unwrap();
            for first in ["s", "g"] {
                for repeat in ["s", "g"] {
                    let mut arrival = m.clone();
                    arrival["must_reach"] = json!(first);
                    let mut returns = m.clone();
                    returns["must_recur"] = json!(repeat);
                    let mut both = arrival.clone();
                    both["must_recur"] = json!(repeat);
                    let actual = compare(&both);
                    assert_eq!(actual["progress"], compare(&arrival)["progress"]);
                    assert_eq!(actual["recurrence"], compare(&returns)["recurrence"]);
                }
            }
        }
    }

    #[test]
    fn successful_first_visit_does_not_hide_a_missed_return() {
        let mut m = model();
        m["must_reach"] = json!("locked");
        m["must_recur"] = json!("locked");
        let r = run(&m, None);
        assert_eq!(r.verdict, Counterexample);
        assert!(r.witness.is_none());
        let summary = r.summary();
        let title = summary.lines().next().unwrap();
        assert!(title.contains("recurrence") && title.contains("universal progress"));
        assert!(summary.contains("Can stop visiting"));
    }

    #[test]
    fn recurrence_rejects_unknown_null_and_duplicate_goals() {
        let mut m = model();
        assert!(run(&m, None).recurrence.is_none());
        for bad in [Value::Null, json!("absent"), json!(false)] {
            m["must_recur"] = bad;
            let r = run(&m, None);
            assert_eq!(r.verdict, Inconclusive);
            assert!(r.recurrence.is_none());
        }
        let duplicate =
            model()
                .to_string()
                .replacen('{', r#"{"must_recur":"open","must_recur":"locked","#, 1);
        assert_eq!(
            check(duplicate.as_bytes(), None).unwrap().verdict,
            Inconclusive
        );
    }

    #[test]
    fn progress_matches_all_three_state_two_event_streams() {
        // If a length-three word avoids the goal, it repeats a non-goal
        // state. Its middle loop can be replayed forever.
        let mut m = model();
        let mut cases = 0;
        for mut encoding in 0..729 {
            let mut edges = [0usize; 6];
            for (i, to) in edges.iter_mut().enumerate() {
                *to = encoding % 3;
                encoding /= 3;
                m["transitions"][i]["to"] = m["states"][*to].clone();
            }
            for start in 0..3 {
                m["initial"] = m["states"][start].clone();
                for goal in 0..3 {
                    m["must_reach"] = m["states"][goal].clone();
                    let mut bound = Some(0);
                    for word in 0..8 {
                        let mut state = start;
                        let hit = (0..=3).find(|&i| {
                            if state == goal {
                                return true;
                            }
                            state = edges[state * 2 + ((word >> i) & 1)];
                            false
                        });
                        bound = bound.zip(hit).map(|(a, b)| a.max(b));
                    }
                    let report = run(&m, None);
                    let result = report.progress.unwrap();
                    assert_eq!(result.max_steps, bound);
                    assert_eq!(
                        report.verdict == Verified,
                        bound.is_some() && report.witness.is_none()
                    );
                    let replay = |mut s: usize, events: &[String]| {
                        for name in events {
                            assert_ne!(s, goal);
                            let e = match name.as_str() {
                                "unlock" => 0,
                                "try" => 1,
                                _ => panic!("unknown event"),
                            };
                            s = edges[s * 2 + e];
                        }
                        s
                    };
                    if let Some(length) = bound {
                        assert!(result.witness.is_none());
                        let trace = result.longest.unwrap();
                        assert_eq!(length, trace.len());
                        assert_eq!(replay(start, &trace), goal);
                    } else {
                        assert!(result.longest.is_none());
                        let w = result.witness.unwrap();
                        assert!(!w.cycle.is_empty());
                        let at = replay(start, &w.prefix);
                        assert_eq!(w.state, m["states"][at]);
                        assert_eq!(at, replay(at, &w.cycle));
                    }
                    cases += 1;
                }
            }
        }
        assert_eq!(cases, 6561);
    }

    #[test]
    fn recovery_does_not_imply_inevitable_progress() {
        let mut m = model();
        m["recover_to"] = json!("open");
        m["must_reach"] = json!("open");
        let report = run(&m, None);
        assert_eq!(report.verdict, Counterexample);
        assert!(report.recovery.unwrap().witness.is_none());
        assert_eq!(report.progress.unwrap().witness.unwrap().cycle, ["try"]);
        for goal in [Value::Null, json!("unknown"), json!(2)] {
            m["must_reach"] = goal;
            let report = run(&m, None);
            assert_eq!(report.verdict, Inconclusive);
            assert!(report.progress.is_none());
        }
        let dup =
            model()
                .to_string()
                .replacen('{', r#"{"must_reach":"open","must_reach":"locked","#, 1);
        assert_eq!(check(dup.as_bytes(), None).unwrap().verdict, Inconclusive);
    }

    #[test]
    fn every_three_state_two_event_table_matches_direct_word_enumeration() {
        // A shortest path cannot repeat a state, so two events suffice here.
        let mut m = model();
        let words = [
            vec![],
            vec![0],
            vec![1],
            vec![0, 0],
            vec![0, 1],
            vec![1, 0],
            vec![1, 1],
        ];
        for mut code in 0..3usize.pow(6) {
            let mut next = [0; 6];
            for (i, to) in next.iter_mut().enumerate() {
                *to = code % 3;
                code /= 3;
                m["transitions"][i]["to"] = m["states"][*to].clone();
            }
            let end = |start: usize, word: &[usize]| {
                word.iter()
                    .fold(start, |state, &event| next[state * 2 + event])
            };
            let expected = words.iter().find(|word| end(0, word) == 2);
            let report = run(&m, None);
            assert!(report.recovery.is_none());
            match expected {
                None => {
                    assert_eq!(report.verdict, Verified);
                    assert!(report.witness.is_none());
                }
                Some(word) => {
                    assert_eq!(report.verdict, Counterexample);
                    let w = report.witness.unwrap();
                    assert_eq!(w.forbidden, "breach");
                    let names = word
                        .iter()
                        .map(|&i| m["events"][i].as_str().unwrap())
                        .collect::<Vec<_>>();
                    assert_eq!(w.events, names);
                }
            }

            // Search words forward from each possible start independently
            // of the checker's reverse graph, including the empty word.
            let reachable: Vec<_> = (0..3)
                .filter(|&state| words.iter().any(|word| end(0, word) == state))
                .collect();
            for goal in 0..3 {
                let distances: [usize; 3] = std::array::from_fn(|state| {
                    words
                        .iter()
                        .find(|word| end(state, word) == goal)
                        .map_or(usize::MAX, Vec::len)
                });
                assert_eq!(recovery_distances(&next, 2, goal), distances);
                let lost = words
                    .iter()
                    .find(|word| distances[end(0, word)] == usize::MAX);
                let mut with_goal = m.clone();
                with_goal["recover_to"] = m["states"][goal].clone();
                with_goal["recover_within"] = json!(1);
                let report = run(&with_goal, None);
                let bound = reachable.iter().map(|&s| distances[s]).max().unwrap();
                let verdict = if expected.is_some() || bound > 1 {
                    Counterexample
                } else {
                    Verified
                };
                assert_eq!(report.model_verdict, verdict);
                assert_eq!(report.verdict, verdict);
                assert_eq!(report.witness.is_some(), expected.is_some());
                assert_eq!(report.reachable_states, reachable.len());
                let recovery = report.recovery.unwrap();
                assert_eq!(recovery.goal, m["states"][goal]);
                assert_eq!(
                    recovery.recoverable_states,
                    reachable
                        .iter()
                        .filter(|&&s| distances[s] != usize::MAX)
                        .count()
                );
                assert_eq!(recovery.witness.is_some(), lost.is_some());
                let budget = recovery.budget.unwrap();
                assert_eq!(budget.exceeded(), bound > 1);
                assert_eq!(budget.worst.is_none(), lost.is_some());
                if let Some(worst) = budget.worst {
                    let convert = |w: &[String]| {
                        w.iter()
                            .map(|event| {
                                m["events"]
                                    .as_array()
                                    .unwrap()
                                    .iter()
                                    .position(|x| x == event)
                                    .unwrap()
                            })
                            .collect::<Vec<_>>()
                    };
                    let prefix = words
                        .iter()
                        .find(|word| distances[end(0, word)] == bound)
                        .unwrap();
                    let state = end(0, prefix);
                    assert_eq!(&convert(&worst.prefix), prefix);
                    assert_eq!(worst.state, m["states"][state]);
                    assert_eq!(worst.events.len(), bound);
                    assert_eq!(end(state, &convert(&worst.events)), goal);
                }
                if let Some(word) = lost {
                    let w = recovery.witness.unwrap();
                    assert_eq!(w.state, m["states"][end(0, word)]);
                    let names: Vec<_> = word
                        .iter()
                        .map(|&i| m["events"][i].as_str().unwrap())
                        .collect();
                    assert_eq!(w.events, names);
                }
            }
        }
    }

    #[test]
    fn recovery_rejects_corrupted_certificates_and_incomplete_forward_searches() {
        // A plausible two-event route hides the direct edge from 0 to 2.
        assert!(!valid_recovery(
            &[1, 2, 2, 1, 2, 2],
            2,
            2,
            &[2, 1, 0],
            0,
            &[0, 1, 2]
        ));
        // start -> goal or trap. Only the trap has no path to goal.
        let next = [1, 2, 1, 1, 2, 2];
        let valid = [1, 0, usize::MAX];
        let check = |dist: &[usize], order: &[usize]| valid_recovery(&next, 2, 1, dist, 0, order);
        assert!(check(&valid, &[0, 1, 2]));
        for bad in [
            [0, 0, usize::MAX],
            [2, 0, usize::MAX],
            [1, 0, 1],
            [1, 1, 0],
            [usize::MAX, 0, usize::MAX],
        ] {
            assert!(!check(&bad, &[0, 1, 2]));
        }
        for bad in [&[0, 1][..], &[1, 2], &[0, 1, 2, 1], &[0, 1, 3]] {
            assert!(!check(&valid, bad));
        }
    }

    #[test]
    fn recovery_budget_distinguishes_delay_from_unreachable_and_checks_observations() {
        let mut m = model();
        m["recover_within"] = json!(0);
        assert_eq!(run(&m, None).verdict, Inconclusive);
        m["recover_to"] = json!("locked");
        let report = run(&m, None);
        assert_eq!(report.verdict, Counterexample);
        assert!(report.summary().contains("shortest repair 1 event"));
        let mut rows = json!({"version":2,"initial":"locked","transitions":m["transitions"]});
        rows["transitions"][0]["to"] = json!("locked");
        let report = run(&m, Some(&rows));
        let b = report.observed_recovery.unwrap().budget.unwrap();
        assert!(!b.exceeded());
        assert!(b.worst.unwrap().events.is_empty());
        m["recover_within"] = json!(1);
        rows["initial"] = json!("breach");
        let report = run(&m, Some(&rows));
        assert_eq!(report.model_verdict, Verified);
        let r = report.observed_recovery.unwrap();
        assert!(r.budget.unwrap().worst.is_none());
        assert_eq!(r.witness.unwrap().state, "breach");
        for malformed in [
            Value::Null,
            json!(-1),
            json!("1"),
            json!(true),
            json!(1.5),
            json!(4294967296_u64),
        ] {
            m["recover_within"] = malformed;
            assert_eq!(run(&m, None).verdict, Inconclusive);
        }
    }

    #[test]
    fn recovery_is_possible_despite_loops_and_fails_when_the_release_is_missing() {
        let mut m = model();
        m["recover_to"] = json!("locked");
        // Repeated unlocks may stay open forever, and unreachable breach
        // has no exit. Each reachable state can still get back to locked.
        let report = run(&m, None);
        assert_eq!(report.verdict, Verified);
        assert_eq!(report.recovery.unwrap().recoverable_states, 2);

        m["transitions"][3]["to"] = json!("open");
        let obs = json!({"version": 1, "transitions": m["transitions"]});
        let report = run(&m, Some(&obs));
        assert_eq!(report.verdict, Counterexample);
        assert_eq!(report.model_verdict, Counterexample);
        assert_eq!(report.observations_verdict, Some(Verified));
        assert!(report.witness.is_none());
        let text = report.summary();
        assert!(!text.contains("Forbidden"));
        assert!(text.contains("1/2 reachable states"));
        assert!(text.contains(r#"shortest trace ["unlock"]"#));
        let recovery = report.recovery.unwrap();
        assert_eq!(recovery.recoverable_states, 1);
        let w = recovery.witness.unwrap();
        assert_eq!(w.state, "open");
        assert_eq!(w.events, ["unlock"]);

        let report = run(&m, Some(&json!({})));
        assert_eq!(report.verdict, Inconclusive);
        assert_eq!(report.model_verdict, Counterexample);
        assert!(report.recovery.unwrap().witness.is_some());
    }

    #[test]
    fn only_a_known_non_null_recovery_goal_is_accepted() {
        let mut m = model();
        for value in [
            Value::Null,
            json!(false),
            json!(1),
            json!(["open"]),
            json!(""),
            json!(" "),
            json!("open\n"),
            json!("a".repeat(MAX_LABEL + 1)),
            json!("other"),
        ] {
            m["recover_to"] = value;
            let report = run(&m, None);
            assert_eq!(report.verdict, Inconclusive);
            assert_eq!(report.model_verdict, Inconclusive);
            assert!(report.recovery.is_none());
            assert!(report.error.unwrap().starts_with("Invalid model"));
        }
        m["recover_to"] = json!("open");
        let duplicate = m.to_string().replacen('{', r#"{"recover_to":"locked","#, 1);
        assert_eq!(
            check(duplicate.as_bytes(), None).unwrap().verdict,
            Inconclusive
        );
    }

    #[test]
    fn initial_violation_survives_agreement_and_inconclusive_observations() {
        let mut m = model();
        m["forbidden"] = json!(["open", "locked"]);
        let mut obs = json!({"version": 1, "transitions": m["transitions"]});
        let report = run(&m, Some(&obs));
        assert_eq!(report.verdict, Counterexample);
        assert_eq!(report.observations_verdict, Some(Verified));
        let w = report.witness.unwrap();
        assert_eq!(w.forbidden, "locked");
        assert!(w.events.is_empty());

        obs["transitions"].as_array_mut().unwrap().pop();
        let report = run(&m, Some(&obs));
        assert_eq!(report.verdict, Inconclusive);
        assert_eq!(report.model_verdict, Counterexample);
        assert!(report.witness.is_some());
    }

    #[test]
    fn compares_all_rows_and_prefers_a_reachable_difference() {
        let m = model();
        let mut obs = json!({"version": 1, "transitions": m["transitions"]});
        obs["transitions"].as_array_mut().unwrap().reverse();
        let report = run(&m, Some(&obs));
        assert_eq!(report.verdict, Verified);
        assert_eq!((report.reachable_states, report.compared_rows), (2, 6));
        assert_eq!(report.mismatched_rows, 0);
        assert_eq!(
            report.model_blake3,
            blake3::hash(m.to_string().as_bytes()).to_string()
        );
        let old_hash = report.observations_blake3;

        obs["transitions"][0]["to"] = json!("open");
        let report = run(&m, Some(&obs));
        assert_eq!(report.verdict, Counterexample);
        assert_eq!(report.model_verdict, Verified);
        assert_eq!(report.observations_verdict, Some(Counterexample));
        assert_ne!(report.observations_blake3, old_hash);
        assert!(report.summary().contains("unreachable"));
        assert_eq!(report.mismatched_rows, 1);
        assert!(report.mismatch.unwrap().model_prefix.is_none());

        obs["transitions"][2]["to"] = json!("breach");
        let report = run(&m, Some(&obs));
        assert_eq!(report.compared_rows, 6);
        assert_eq!(report.mismatched_rows, 2);
        assert!(report.summary().contains("2/6 rows"));
        assert!(report
            .summary()
            .contains(r#"Shortest model prefix ["unlock"], then "try" from "open""#));
        let mismatch = report.mismatch.unwrap();
        assert_eq!(mismatch.from, "open");
        assert_eq!(mismatch.event, "try");
        assert_eq!(mismatch.expected, "locked");
        assert_eq!(mismatch.actual, "breach");
        assert_eq!(mismatch.model_prefix.unwrap(), ["unlock"]);

        obs["transitions"][5]["to"] = json!("locked");
        let report = run(&m, Some(&obs));
        assert_eq!(report.mismatched_rows, 3);
        assert!(report
            .summary()
            .contains(r#"Shortest model prefix [], then "unlock" from "locked""#));
    }

    #[test]
    fn agreement_requires_matching_initial_state_even_with_identical_rows() {
        let m = model();
        for state in ["locked", "open", "breach"] {
            let obs = json!({"version":2, "initial":state, "transitions":m["transitions"]});
            let report = run(&m, Some(&obs));
            let expected = if state == "locked" {
                Verified
            } else {
                Counterexample
            };
            assert_eq!(report.verdict, expected);
            assert_eq!(report.model_verdict, Verified);
            assert_eq!(report.observations_verdict, Some(expected));
            assert_eq!(report.observed_initial.as_deref(), Some(state));
            assert_eq!((report.compared_rows, report.mismatched_rows), (6, 0));
            assert!(report.mismatch.is_none());
            assert!(report.summary().contains("All 6 supplied rows agree"));
            assert_eq!(
                report.summary().contains("before any event"),
                state != "locked"
            );
        }
        let legacy = run(
            &m,
            Some(&json!({"version":1,"transitions":m["transitions"]})),
        );
        assert_eq!(legacy.verdict, Verified);
        assert!(legacy.observed_initial.is_none());
        assert!(legacy.summary().contains("omit the observed initial state"));
    }

    #[test]
    fn row_prefix_belongs_to_the_model_when_observed_start_is_absorbing() {
        let m = model();
        let mut obs = json!({"version":2,"initial":"breach","transitions":m["transitions"]});
        // The model can unlock, but neither event can leave the observed start.
        obs["transitions"][3]["to"] = json!("breach");
        let report = run(&m, Some(&obs));
        let text = report.summary();
        assert_eq!(report.verdict, Counterexample);
        assert!(text.contains("Initial state differs before any event"));
        assert!(text.contains(r#"Shortest model prefix ["unlock"], then "try" from "open""#));
        assert_eq!(report.mismatch.unwrap().model_prefix.unwrap(), ["unlock"]);
    }

    #[test]
    fn start_failure_keeps_row_and_model_witnesses() {
        let mut m = model();
        m["initial"] = json!("breach");
        let mut obs = json!({"version":2,"initial":"open","transitions":m["transitions"]});
        obs["transitions"][0]["to"] = json!("breach");
        let report = run(&m, Some(&obs));
        assert_eq!(report.verdict, Counterexample);
        assert_eq!(report.observations_verdict, Some(Counterexample));
        assert_eq!(report.model_verdict, Counterexample);
        assert!(report.witness.unwrap().events.is_empty());
        assert_eq!(report.observed_initial.as_deref(), Some("open"));
        assert_eq!(report.mismatched_rows, 1);
        assert!(report.mismatch.is_some());
    }

    #[test]
    fn validate_start_and_whole_table_before_comparing() {
        let m = model();
        let rows = &m["transitions"];
        for obs in [
            json!({"version":1,"initial":"locked","transitions":rows}),
            json!({"version":1,"initial":null,"transitions":rows}),
            json!({"version":2,"initial":null,"transitions":rows}),
            json!({"version":2,"initial":"unknown","transitions":rows}),
            json!({"version":2,"initial":"open","transitions":[rows[0]]}),
            json!({"version":3,"initial":"open","transitions":rows}),
        ] {
            let report = run(&m, Some(&obs));
            assert_eq!(report.verdict, Inconclusive);
            assert_eq!(report.observations_verdict, Some(Inconclusive));
            assert!(report.observed_initial.is_none());
            assert_eq!(report.compared_rows, 0);
        }
        let dup =
            format!(r#"{{"version":2,"initial":"open","initial":"locked","transitions":{rows}}}"#);
        assert_eq!(
            check(m.to_string().as_bytes(), Some(dup.as_bytes()))
                .unwrap()
                .verdict,
            Inconclusive
        );
    }

    #[test]
    fn invalid_rows_never_pass_or_generate_partial_comparisons() {
        let m = model();
        for invalid in [
            json!({"from":"?","event":"try","to":"locked"}),
            json!({"from":"open","event":"?","to":"locked"}),
            json!({"from":"open","event":"try","to":"?"}),
            json!({"from":"open","event":"try","to":"locked","extra":true}),
            json!(["open", "try", "locked"]),
            json!({"from":"open","event":"try"}),
            m["transitions"][0].clone(),
        ] {
            let mut changed = m.clone();
            changed["transitions"][0]["to"] = json!("breach");
            changed["transitions"][3] = invalid;
            assert_eq!(run(&changed, None).verdict, Inconclusive);
            let obs = json!({"version": 1, "transitions": changed["transitions"]});
            let report = run(&m, Some(&obs));
            assert_eq!(report.verdict, Inconclusive);
            assert_eq!(report.model_verdict, Verified);
            assert_eq!(report.compared_rows, 0);
            assert_eq!(report.mismatched_rows, 0);
            assert!(report.mismatch.is_none());
        }
    }

    #[test]
    fn rejects_ambiguous_and_incomplete_documents() {
        let m = model();
        for (key, value) in [
            ("version", json!(2)),
            ("unknown", json!(1)),
            ("initial", json!("?")),
            ("states", json!([])),
            ("events", json!(["unlock", "unlock"])),
            ("forbidden", json!([])),
            ("forbidden", json!(["open", "open"])),
            ("forbidden", json!(["?"])),
            ("states", json!(["locked", "locked", "open"])),
            (
                "transitions",
                json!(m["transitions"].as_array().unwrap()[..5]),
            ),
        ] {
            let mut changed = m.clone();
            changed[key] = value;
            assert_eq!(run(&changed, None).verdict, Inconclusive);
        }
        let bytes = m.to_string();
        let rows = &m["transitions"];
        for invalid in [
            format!("[1,{rows}]"),
            format!(r#"{{"version":1,"version":1,"transitions":{rows}}}"#),
            format!(r#"{{"version":2,"transitions":{rows}}}"#),
            format!(r#"{{"version":1,"transitions":{rows},"extra":null}}"#),
            format!(r#"{{"version":1,"transitions":{rows}}}"#).replacen(
                r#""to":"#,
                r#""to":"locked","to":"#,
                1,
            ),
            String::new(),
        ] {
            let report = check(bytes.as_bytes(), Some(invalid.as_bytes())).unwrap();
            assert_eq!(report.verdict, Inconclusive);
            assert!(report.error.unwrap().starts_with("Invalid observations"));
        }
    }

    #[test]
    fn maximum_depth_cycle_has_a_complete_witness_and_short_summary() {
        let states: Vec<_> = (0..MAX_STATES).map(|i| i.to_string()).collect();
        let rows: Vec<_> = (0..MAX_STATES)
            .map(|i| json!({"from": states[i], "event": "→", "to": states[(i + 1) % MAX_STATES]}))
            .collect();
        let m = json!({
            "version": 1, "initial": "0", "states": states, "events": ["→"],
            "forbidden": [states.last().unwrap()], "transitions": rows
        });
        let report = run(&m, None);
        assert_eq!(report.verdict, Counterexample);
        assert_eq!(report.reachable_states, MAX_STATES);
        let json = serde_json::to_value(&report).unwrap();
        assert_eq!(
            json["witness"]["events"].as_array().unwrap().len(),
            MAX_STATES - 1
        );
        assert!(report.summary().len() < 500);

        let mut m = m;
        m["must_reach"] = json!(states.last().unwrap());
        let progress = run(&m, None).progress.unwrap();
        assert_eq!(progress.max_steps, Some(MAX_STATES - 1));
        assert_eq!(progress.longest.unwrap().len(), MAX_STATES - 1);
        m.as_object_mut().unwrap().remove("must_reach");
        m["recover_to"] = json!("0");
        let mut obs = json!({"version": 1, "transitions": rows});
        obs["transitions"][MAX_STATES - 1]["to"] = json!("1");
        let report = run(&m, Some(&obs));
        let text = report.summary();
        assert!(text.len() < 900);
        assert!(text.contains(r#"… (full trace in JSON), then "→""#));
        assert_eq!(report.recovery.unwrap().recoverable_states, MAX_STATES);
        assert_eq!(report.mismatched_rows, 1);
        assert_eq!(
            report.mismatch.unwrap().model_prefix.unwrap().len(),
            MAX_STATES - 1
        );
    }

    #[test]
    fn label_array_byte_and_domain_limits() {
        assert!(index(&["a".repeat(MAX_LABEL)], "state").is_ok());
        for bad in [" ".into(), "a\nb".into(), "a".repeat(MAX_LABEL + 1)] {
            assert!(index(&[bad], "state").is_err());
        }
        let mut m = model();
        let mut data = serde_json::to_vec(&m).unwrap();
        data.resize(crate::MAX_BYTES as usize, b' ');
        assert_eq!(check(&data, None).unwrap().verdict, Verified);
        data.push(b' ');
        assert!(check(&data, None).is_err());
        assert!(check(b"{}", Some(&data)).is_err());
        m["events"] = json!(vec!["try"; MAX_EVENTS + 1]);
        assert!(run(&m, None).error.unwrap().contains("array"));
        m["states"] = json!((0..MAX_STATES).map(|i| i.to_string()).collect::<Vec<_>>());
        m["initial"] = json!("0");
        m["forbidden"] = json!(["1"]);
        m["events"] = json!(["1", "2", "3", "4", "5", "6", "7", "8", "9"]);
        assert!(run(&m, None).error.unwrap().contains("state/event pairs"));
    }
}
