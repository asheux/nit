//! Exhaustive safety checking for a deterministic finite transition table.
//! Observations are supplied data. Their provenance, the choice of abstraction
//! and its correspondence to any program are outside this check.
use crate::Verdict;
use anyhow::{ensure, Context, Result};
use serde::de::{value::MapAccessDeserializer, Error, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeMap;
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
    pub states: usize,
    pub events: usize,
    pub forbidden_states: usize,
    pub reachable_states: usize,
    pub transitions: usize,
    pub compared_rows: usize,
    pub initial: Option<String>,
    pub witness: Option<Witness>,
    pub mismatch: Option<Mismatch>,
    pub error: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Witness {
    /// A shortest event sequence from the initial state, possibly empty.
    pub events: Vec<String>,
    pub forbidden: String,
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

impl Report {
    pub fn summary(&self) -> String {
        let mut out = format!("{:?} · finite-state safety\n{}", self.verdict, self.scope);
        if let Some(error) = &self.error {
            out.push_str(&format!("\n{error}"));
        }
        if self.model_verdict != Verdict::Inconclusive {
            out.push_str(&format!(
                "\nModel {:?} · {}/{} states reachable · {} events · {} transitions",
                self.model_verdict,
                self.reachable_states,
                self.states,
                self.events,
                self.transitions
            ));
        }
        if let Some(w) = &self.witness {
            let n = w.events.len();
            out.push_str(&format!(
                "\nForbidden state {:?} after {n} events",
                w.forbidden
            ));
            if n > 0 {
                out.push_str(&format!(" · {:?}", &w.events[..n.min(5)]));
                if n > 5 {
                    out.push_str(" …");
                }
            }
        }
        match &self.mismatch {
            Some(m) => {
                let location = match &m.model_prefix {
                    Some(prefix) => format!("reachable in {} events", prefix.len()),
                    None => "unreachable in the model".into(),
                };
                out.push_str(&format!(
                    "\nObservations differ at {:?} ({location}) on {:?}. Expected {:?}, got {:?}.",
                    m.from, m.event, m.expected, m.actual
                ));
            }
            None if self.observations_verdict == Some(Verdict::Verified) => {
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
        crate::visible(&out, 3000)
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
    #[serde(deserialize_with = "limited::<_, _, MAX_ROWS>")]
    transitions: Vec<Object<Row>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Observations {
    version: u8,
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

fn index<'a>(labels: &'a [String], field: &str) -> Result<Index<'a>> {
    let mut ids = Index::new();
    for (id, name) in labels.iter().enumerate() {
        ensure!(
            !name.trim().is_empty()
                && name.len() <= MAX_LABEL
                && !name.chars().any(char::is_control),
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

fn evaluate(report: &mut Report, bytes: &[u8], observations: Option<&[u8]>) -> Result<()> {
    let Object(model) = serde_json::from_slice::<Object<Model>>(bytes)?;
    ensure!(model.version == 1, "expected version 1");
    let states = index(&model.states, "state")?;
    let events = index(&model.events, "event")?;
    let &start = states
        .get(model.initial.as_str())
        .context("unknown initial state")?;
    let forbidden = index(&model.forbidden, "forbidden")?;
    ensure!(
        forbidden.keys().all(|key| states.contains_key(key)),
        "unknown forbidden state"
    );
    let next = table(&states, &events, &model.transitions)?;

    // A FIFO traversal visits each reachable state exactly once. Event order
    // in the model breaks shortest-path ties, including ties between violations.
    let width = events.len();
    let mut order = vec![start];
    let mut parent = vec![None; states.len()];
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
    let trace = |mut state: usize| {
        let mut path = Vec::new();
        while let Some((prev, event)) = parent[state] {
            path.push(model.events[event].clone());
            state = prev;
        }
        path.reverse();
        path
    };
    report.states = states.len();
    report.events = width;
    report.transitions = next.len();
    report.initial = Some(model.initial);
    report.reachable_states = order.len();
    report.forbidden_states = forbidden.len();
    if let Some(&bad) = order
        .iter()
        .find(|&&s| forbidden.contains_key(model.states[s].as_str()))
    {
        report.witness = Some(Witness {
            events: trace(bad),
            forbidden: model.states[bad].clone(),
        });
        report.model_verdict = Verdict::Counterexample;
    } else {
        report.model_verdict = Verdict::Verified;
    }

    if let Some(data) = observations {
        let Object(obs) = serde_json::from_slice::<Object<Observations>>(data)?;
        ensure!(obs.version == 1, "expected version 1");
        let actual = table(&states, &events, &obs.transitions)?;
        // Prefer a shortest reachable disagreement. Also compare unreachable
        // rows, without presenting those as traces from the initial state.
        let unreachable = (0..states.len()).filter(|&s| s != start && parent[s].is_none());
        for from in order.iter().copied().chain(unreachable) {
            for event in 0..width {
                let i = from * width + event;
                report.compared_rows += 1;
                if next[i] != actual[i] && report.mismatch.is_none() {
                    report.mismatch = Some(Mismatch {
                        from: model.states[from].clone(),
                        event: model.events[event].clone(),
                        expected: model.states[next[i]].clone(),
                        actual: model.states[actual[i]].clone(),
                        model_prefix: (from == start || parent[from].is_some())
                            .then(|| trace(from)),
                    });
                }
            }
        }
        report.observations_verdict = Some(if report.mismatch.is_some() {
            Verdict::Counterexample
        } else {
            Verdict::Verified
        });
    }
    report.verdict = if report.mismatch.is_some() {
        Verdict::Counterexample
    } else {
        report.model_verdict
    };
    Ok(())
}

/// Check safety over all finite event sequences and optionally compare one
/// externally supplied result for every possible input pair. Invalid documents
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
        states: 0,
        events: 0,
        forbidden_states: 0,
        reachable_states: 0,
        transitions: 0,
        compared_rows: 0,
        initial: None,
        witness: None,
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
    fn every_three_state_two_event_table_matches_direct_word_enumeration() {
        // A shortest path cannot repeat a state, so two events suffice here.
        let mut m = model();
        let words = [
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
            let expected = words
                .iter()
                .find(|word| word.iter().fold(0, |state, &event| next[state * 2 + event]) == 2);
            let report = run(&m, None);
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
        }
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
        assert!(report.mismatch.unwrap().model_prefix.is_none());

        obs["transitions"][2]["to"] = json!("breach");
        let report = run(&m, Some(&obs));
        assert_eq!(report.compared_rows, 6);
        let mismatch = report.mismatch.unwrap();
        assert_eq!(mismatch.from, "open");
        assert_eq!(mismatch.event, "try");
        assert_eq!(mismatch.expected, "locked");
        assert_eq!(mismatch.actual, "breach");
        assert_eq!(mismatch.model_prefix.unwrap(), ["unlock"]);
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
