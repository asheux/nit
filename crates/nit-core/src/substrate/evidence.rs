//! Task-scoped reports are advisory. A pass here is an agent's observation,
//! never a proof verdict, a permission, or a reason to skip a required gate.
//! Merge on the identity of a check rather than counting delivery paths.
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

pub type Revisions = BTreeMap<String, String>;

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize)]
pub struct Topic {
    pub file: String,
    pub claim: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize)]
pub struct Observation {
    pub source: String,
    pub method: String,
    pub case: String,
    pub pass: bool,
    /// None when the source changed while this task was running.
    pub revision: Option<String>,
}

/// One directed report. Forwarding preserves the original observations.
/// Sharing this slice avoids copying the full history into each recipient.
#[derive(Clone, Debug)]
pub struct Report {
    pub topic: Topic,
    roots: Arc<[Arc<Observation>]>,
    forwarded: bool,
}

impl Report {
    pub fn check(topic: Topic, observation: Observation) -> Self {
        Self {
            topic,
            roots: Arc::new([Arc::new(observation)]),
            forwarded: false,
        }
    }

    /// Call with only the reports included in the sender's latest prompt.
    /// An arbitrary source ID supplied by an agent cannot mint a reference.
    pub fn forward<'a>(topic: Topic, inbox: impl Iterator<Item = &'a Self>) -> Option<Self> {
        let mut batches = inbox
            .filter(|report| report.topic == topic)
            .map(|report| &report.roots);
        let first = batches.next()?;
        // A wide fan-out often converges on precisely the same set. Preserve
        // its Arc across each hop. Visit each other shared batch at most once.
        let mut seen = HashSet::new();
        let mut others = batches.filter(|roots| {
            !Arc::ptr_eq(first, roots) && (roots.len() == 1 || seen.insert(roots.as_ptr()))
        });
        let roots = if let Some(second) = others.next() {
            [first, second]
                .into_iter()
                .chain(others)
                .flat_map(|roots| roots.iter().cloned())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect()
        } else {
            Arc::clone(first)
        };
        Some(Self {
            topic,
            roots,
            forwarded: true,
        })
    }

    pub fn original(&self) -> Option<&Observation> {
        (!self.forwarded).then(|| self.roots[0].as_ref())
    }

    /// Limit a recipient's copy to the checks included in its prompt.
    /// When none fit, return false and leave the report unchanged. Such a
    /// receipt must not participate in forwarding. Keep complete sets shared.
    pub fn retain_checks(&mut self, mut keep: impl FnMut(&Observation) -> bool) -> bool {
        let Some(first_omitted) = self.roots.iter().position(|obs| !keep(obs)) else {
            return true;
        };
        let mut retained = self.roots[..first_omitted].to_vec();
        retained.extend(
            self.roots[first_omitted + 1..]
                .iter()
                .filter(|obs| keep(obs))
                .cloned(),
        );
        if retained.is_empty() {
            return false;
        }
        self.roots = retained.into();
        true
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Contested,
    Refuted,
    Unresolved,
    Supported,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Check {
    pub method: String,
    pub case: String,
    pub pass: bool,
    /// None when the source changed while this task was running.
    pub revision: Option<String>,
    pub sources: BTreeSet<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Summary {
    pub current_revision: Option<String>,
    pub checks: Vec<Check>,
    #[serde(flatten)]
    pub topic: Topic,
    pub state: State,
    pub support: usize,
    pub against: usize,
    pub stale: usize,
    /// Multiple distinct passing checks from different original tasks
    /// on the current revision, with no outstanding current failure.
    pub corroborated: bool,
    pub forwards: usize,
    pub sources: BTreeSet<String>,
    pub methods: BTreeSet<String>,
    pub example_failure: Option<String>,
}

impl Summary {
    /// Spend scarce context on conflict and rechecks first. A single
    /// unchallenged check needs more attention than several distinct ones.
    pub fn priority(&self) -> (State, bool, bool) {
        (self.state, self.corroborated, self.support >= 2)
    }

    pub fn action(&self) -> &'static str {
        match self.state {
            State::Contested => "reproduce conflicting results",
            State::Refuted => "investigate failure",
            State::Unresolved => "recheck changed file",
            State::Supported if !self.corroborated => "tentative",
            State::Supported => "corroborated",
        }
    }
}

type CheckKey<'a> = (&'a str, &'a str, bool, Option<&'a str>);

#[derive(Default)]
struct Group<'a> {
    // A shared, immutable batch always excludes the same recipient. Count
    // every forwarding path, but visit the batch's observations just once.
    forwarded_batches: HashMap<*const Arc<Observation>, usize>,
    // Arc clones keep the same observation alive for this pass. Skip
    // repeated paths cheaply before comparing the contents of each check.
    seen: HashSet<*const Observation>,
    // Keep opposite reports for the same case. No majority can cancel a failure.
    checks: BTreeMap<CheckKey<'a>, BTreeSet<String>>,
    sources: BTreeSet<String>,
    methods: BTreeSet<String>,
    forwards: usize,
}

/// Use once per receiving task, never a mission-wide broadcast. With no
/// recipient, returns the operator's view across the entire run.
pub fn summarize<'a>(
    reports: impl Iterator<Item = &'a Report>,
    current: &Revisions,
    recipient: Option<&str>,
) -> Vec<Summary> {
    let mut groups = BTreeMap::<&Topic, Group>::new();
    for report in reports {
        let group = groups.entry(&report.topic).or_default();
        let shared = report.forwarded && report.roots.len() > 1;
        if shared {
            if let Some(count) = group.forwarded_batches.get(&report.roots.as_ptr()) {
                group.forwards += count;
                continue;
            }
        }
        let before = group.forwards;
        for obs in report.roots.iter() {
            if Some(obs.source.as_str()) == recipient {
                continue;
            }
            group.forwards += usize::from(report.forwarded);
            if !group.seen.insert(Arc::as_ptr(obs)) {
                continue;
            }
            group.sources.insert(obs.source.clone());
            group.methods.insert(obs.method.clone());
            group
                .checks
                .entry((&obs.method, &obs.case, obs.pass, obs.revision.as_deref()))
                .or_default()
                .insert(obs.source.clone());
        }
        if shared {
            group
                .forwarded_batches
                .insert(report.roots.as_ptr(), group.forwards - before);
        }
    }
    let mut results = Vec::with_capacity(groups.len());
    for (topic, group) in groups {
        if group.checks.is_empty() {
            continue; // All checks came from the recipient.
        }
        let mut support = 0;
        let mut against = 0;
        let mut stale = 0;
        let mut example_failure = None;
        let mut first_source = None;
        let mut multiple_sources = false;
        let revision = current.get(&topic.file).map(String::as_str);
        let mut checks = Vec::with_capacity(group.checks.len());
        for ((method, case, pass, checked), sources) in group.checks {
            if checked.is_some() && checked == revision && pass && !multiple_sources {
                for source in &sources {
                    if first_source.get_or_insert_with(|| source.clone()) != source {
                        multiple_sources = true;
                        break;
                    }
                }
            }
            checks.push(Check {
                method: method.into(),
                case: case.into(),
                pass,
                revision: checked.map(str::to_owned),
                sources,
            });
            if checked.is_none() || checked != revision {
                stale += 1;
            } else if pass {
                support += 1;
            } else {
                against += 1;
                example_failure.get_or_insert_with(|| format!("{method}/{case}"));
            }
        }
        let state = match (support > 0, against > 0) {
            (true, true) => State::Contested,
            (false, true) => State::Refuted,
            (false, false) => State::Unresolved,
            (true, false) => State::Supported,
        };
        results.push(Summary {
            current_revision: revision.map(str::to_owned),
            checks,
            topic: topic.clone(),
            state,
            support,
            against,
            corroborated: multiple_sources && support >= 2 && against == 0,
            stale,
            forwards: group.forwards,
            sources: group.sources,
            methods: group.methods,
            example_failure,
        });
    }
    results.sort_by_key(Summary::priority);
    results
}

#[cfg(test)]
#[path = "../tests/substrate_evidence.rs"]
mod tests;
