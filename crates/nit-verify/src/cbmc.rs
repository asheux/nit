use crate::{process::Runner, Check, Report, Verdict};
use anyhow::{bail, ensure, Context, Result};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

#[cfg(test)]
mod tests;

// Deserialize verdict-bearing fields directly. A Value map would silently
// overwrite an earlier result, diagnostic, or status with a duplicate key.
#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields, rename_all_fields = "camelCase")]
enum Message {
    Version {
        program: String,
    },
    Diagnostic {
        message_type: String,
        message_text: String,
    },
    Properties {
        result: Vec<Property>,
    },
    Status {
        c_prover_status: String,
    },
    Coverage(Coverage),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Coverage {
    goals: Vec<Goal>,
    total_goals: usize,
    goals_covered: usize,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Goal {
    goal: String,
    status: String,
    description: String,
    source_location: Location,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Property {
    property: String,
    status: String,
    description: String,
    source_location: Location,
    #[serde(default)]
    trace: Vec<Value>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Location {
    file: String,
    line: String,
    function: String,
    property_class: Option<String>,
    property_id: Option<String>,
}

// Keep structured locations for coverage. A formatted report location is
// display text, not a lossless encoding of a CBMC source site.
type ProofSite = (Location, String);
type Site<'a> = (&'a str, &'a str, &'a str, &'a str);

impl Location {
    fn key<'a>(&'a self, description: &'a str) -> Site<'a> {
        (&self.file, &self.function, &self.line, description)
    }

    fn consistent_id(&self) -> bool {
        let (Some(id), Some(class)) = (&self.property_id, &self.property_class) else {
            return false;
        };
        let Some((prefix, n)) = id.rsplit_once('.') else {
            return false;
        };
        class.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')
            && prefix == format!("{}.{class}", self.function)
            && n.parse::<u32>().is_ok_and(|i| i > 0 && i.to_string() == n)
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            !self.file.is_empty() && !self.function.is_empty() && self.line.parse::<u32>()? > 0,
            "incomplete CBMC source location"
        );
        Ok(())
    }
}

fn cpp_file(name: &str) -> bool {
    matches!(name.rsplit_once('.'), Some((_, "cpp" | "cc" | "cxx")))
}

fn simple_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

// CBMC 6 can qualify a helper only in --cover. Accept the observed scalar
// signature grammar, never strip an arbitrary suffix or select an overload
// by matching line numbers. Exact comparisons do not need this fallback.
fn cpp_names<'a>(
    report: &Report,
    proof: &[ProofSite],
    goals: &'a [Goal],
) -> Option<HashMap<(&'a str, &'a str), &'a str>> {
    if !cpp_file(&report.harness)
        || !proof
            .iter()
            .all(|(loc, _)| simple_name(&loc.function) && loc.consistent_id())
    {
        return None;
    }
    let mut names = HashMap::new();
    for goal in goals {
        let loc = &goal.source_location;
        let function = loc.function.as_str();
        let file = loc.file.as_str();
        let bare = if let Some((name, args)) = function.split_once('(') {
            if !cpp_file(file)
                || !report.inputs_blake3.contains_key(file)
                || !args
                    .strip_suffix(')')?
                    .split(',')
                    .all(|ty| matches!(ty, "signed_int" | "unsigned_int" | "bool"))
            {
                return None;
            }
            name
        } else {
            function
        };
        if !simple_name(bare)
            || names
                .insert((file, bare), function)
                .is_some_and(|prev| prev != function)
        {
            return None;
        }
    }
    Some(names)
}

// CBMC 6 creates these properties during unwinding. They have no
// corresponding assertion site in --cover output. Match the suffix
// exactly: earlier parts of an ID can include the user's function name.
pub(super) fn bound_check(id: &str) -> bool {
    id.ends_with(".recursion")
        || id
            .rsplit_once(".unwind.")
            .is_some_and(|(_, index)| index.parse::<u32>().is_ok())
}

fn witness(trace: &[Value]) -> Vec<String> {
    const LIMIT: usize = 16;
    let assignments = trace
        .iter()
        .filter(|s| s["stepType"] == "assignment" && s["hidden"] == false && s["internal"] == false)
        .filter_map(|s| {
            let name = s["lhs"].as_str()?;
            let data = s["value"]["data"].as_str()?;
            // The harness normally binds its inputs directly in main, possibly
            // after many global initializers, helper calls or aggregate copies.
            let local = s["sourceLocation"]["function"] == "main"
                && s["assignmentType"] == "variable"
                && simple_name(name);
            Some((local, name, data))
        });

    // Reserve space for those bindings, then fill any spare slots from the
    // original trace. Two bounded selections keep the result chronological.
    let reserved = assignments.clone().filter(|a| a.0).take(LIMIT).count();
    let mut spare = LIMIT - reserved;
    assignments
        .filter(|(local, _, _)| {
            if *local {
                return true;
            }
            if spare == 0 {
                return false;
            }
            spare -= 1;
            true
        })
        .take(LIMIT)
        .map(|(_, name, data)| format!("{name}={data}"))
        .collect()
}

#[cfg(test)]
mod witness_tests {
    use super::*;
    use serde_json::json;

    fn assignment(name: &str, data: &str) -> Value {
        json!({
            "stepType": "assignment", "assignmentType": "variable",
            "hidden": false, "internal": false, "sourceLocation": {"function": "main"},
            "lhs": name, "value": {"data": data}
        })
    }

    #[test]
    fn late_bindings_survive_initializers_and_helper_calls_in_trace_order() {
        let mut global = assignment("counter", "0");
        global["sourceLocation"] = json!({"file":"data.c","line":"1"});
        let mut helper = assignment("offset", "1");
        helper["sourceLocation"]["function"] = json!("setup");
        let mut parameter = assignment("arg", "2");
        parameter["assignmentType"] = json!("actual-parameter");
        let mut trace = vec![global, assignment("length", "7")];
        trace.extend(vec![helper; 16]);
        trace.extend(vec![parameter; 16]);
        trace.extend(vec![assignment("buffer[0]", "3"); 16]);
        trace.push(assignment("capacity", "5"));
        let shown = witness(&trace);
        assert_eq!(shown.len(), 16);
        assert_eq!(&shown[..3], ["counter=0", "length=7", "offset=1"]);
        assert_eq!(shown[15], "capacity=5");
    }

    #[test]
    fn skip_hidden_internal_and_incomplete_steps_before_reserving_space() {
        let mut trace = Vec::new();
        for field in ["hidden", "internal"] {
            let mut step = assignment("temp", "0");
            step[field] = json!(true);
            trace.push(step);
        }
        let mut step = assignment("x", "1");
        step["value"] = json!({"name":"unknown"});
        trace.push(step);
        trace.push(assignment("limit", "8"));
        assert_eq!(witness(&trace), ["limit=8"]);
        trace.extend((0..24).map(|i| assignment(&format!("field{i}"), "9")));
        let shown = witness(&trace);
        assert_eq!(shown.len(), 16);
        assert_eq!(shown[15], "field14=9");
    }
}

#[derive(Default)]
struct Evidence {
    program: Option<String>,
    properties: Option<Vec<Property>>,
    status: Option<String>,
    coverage: Option<Coverage>,
}

fn parse(data: &[u8], coverage: bool) -> Result<Evidence> {
    let mut evidence = Evidence::default();
    for message in serde_json::from_slice::<Vec<Message>>(data)? {
        match message {
            Message::Version { program } if evidence.program.is_none() => {
                evidence.program = Some(program);
            }
            Message::Properties { result } if !coverage && evidence.properties.is_none() => {
                evidence.properties = Some(result);
            }
            Message::Status { c_prover_status } if !coverage && evidence.status.is_none() => {
                evidence.status = Some(c_prover_status);
            }
            Message::Coverage(goals) if coverage && evidence.coverage.is_none() => {
                evidence.coverage = Some(goals);
            }
            Message::Diagnostic {
                message_type,
                message_text,
            } => {
                if message_type == "STATUS-MESSAGE"
                    || (coverage
                        && message_type == "WARNING"
                        && expected_coverage_warning(&message_text))
                {
                    continue;
                }
                bail!("CBMC diagnostic: {message_text}");
            }
            _ => bail!("duplicate or unexpected CBMC result"),
        }
    }
    Ok(evidence)
}

// Coverage disables unwinding checks and may skip a synthetic C++
// initializer block without source lines. The proof pass must stay clean,
// and coverage must still account for every ordinary proof property.
fn expected_coverage_warning(text: &str) -> bool {
    matches!(
        text,
        "--cover is incompatible with --unwinding-assertions, so unwinding-assertions will be defaulted to false"
        | "**** WARNING: Use --unwinding-assertions to obtain sound verification results"
    ) || (text.starts_with("Ignoring block ")
        && text.contains(" #cpp_dynamic_initialization#")
        && text.ends_with(" (missing source location)"))
}

fn results(code: i32, data: &[u8], report: &mut Report) -> Result<(Verdict, Vec<ProofSite>)> {
    let evidence = parse(data, false)?;
    let version = evidence.program.context("missing CBMC version")?;
    // Official builds append a parenthesized revision to the numeric version.
    let release = version
        .strip_prefix("CBMC 6.")
        .and_then(|s| s.split_whitespace().next());
    let numeric = |part: &str| part.parse::<u32>().is_ok_and(|n| n.to_string() == part);
    ensure!(
        release
            .and_then(|s| s.split_once('.'))
            .is_some_and(|(minor, patch)| numeric(minor) && numeric(patch)),
        "expected CBMC 6.x.y"
    );
    report.checker = version;
    let status = evidence.status.context("missing CBMC status")?;
    let props = evidence.properties.context("missing CBMC result")?;
    // CBMC can report an assertion failure before the missing callee that
    // supplied its unconstrained return value. Do not present that trace as
    // evidence against an implementation the checker never received.
    for p in &props {
        if p.status == "FAILURE" && p.source_location.property_class.is_none() {
            if let Some((_, callee)) = p.property.split_once(".no-body.") {
                bail!("missing function body: {callee}");
            }
        }
    }
    let mut ids = HashSet::new();
    let mut sites = Vec::new();
    let mut assertions = 0;
    let mut failure = false;
    for p in props {
        ensure!(
            !p.property.is_empty() && ids.insert(p.property.clone()),
            "invalid property ID"
        );
        let loc = p.source_location;
        let unwind = bound_check(&p.property);
        let valid_metadata = if unwind {
            loc.property_id.is_none() && loc.property_class.is_none()
        } else {
            loc.property_id.as_ref() == Some(&p.property)
                && loc
                    .property_class
                    .as_deref()
                    .is_some_and(|s| !s.is_empty() && s != "coverage")
        };
        ensure!(valid_metadata, "missing or inconsistent property metadata");
        let harness_assertion =
            loc.property_class.as_deref() == Some("assertion") && loc.file == report.harness;
        if harness_assertion {
            assertions += 1;
        }
        let failed = p.status == "FAILURE";
        loc.validate()?;
        let location = format!("{}:{} ({})", loc.file, loc.line, loc.function);
        if !unwind {
            sites.push((loc, p.description.clone()));
        }
        report.checks.push(Check {
            harness_assertion,
            location,
            property: p.property,
            description: p.description,
            status: p.status.clone(),
            witness: witness(&p.trace),
        });
        ensure!(!failed || !unwind, "insufficient loop or recursion bound");
        ensure!(failed || p.status == "SUCCESS", "undecided property");
        failure |= failed;
    }
    if failure {
        ensure!(
            code == 10 && status == "failure",
            "inconsistent CBMC failure"
        );
        report.reason = "CBMC found a failing execution.".into();
        return Ok((Verdict::Counterexample, sites));
    }
    ensure!(code == 0 && status == "success", "inconsistent CBMC result");
    ensure!(assertions > 0, "no explicit assertions in the harness");
    Ok((Verdict::Verified, sites))
}

// Coverage alone disables unwinding assertions. It can only veto a
// successful proof, never turn an insufficient bound into success.
fn coverage(data: &[u8], report: &Report, proof: &[ProofSite]) -> Result<()> {
    let evidence = parse(data, true)?;
    ensure!(
        evidence.program.as_ref() == Some(&report.checker),
        "CBMC version changed between passes"
    );
    let coverage = evidence.coverage.context("missing CBMC coverage goals")?;
    let goals = coverage.goals;
    ensure!(
        !goals.is_empty()
            && coverage.total_goals == goals.len()
            && coverage.goals_covered == goals.len(),
        "not all assertions are reachable. Check assumptions and dead code"
    );
    let mut covered = Vec::new();
    let mut ids = HashSet::new();
    for goal in &goals {
        ensure!(goal.status == "satisfied", "unreachable assertion");
        let id = goal.goal.as_str();
        let loc = &goal.source_location;
        ensure!(
            !id.is_empty()
                && ids.insert(id)
                && loc.property_class.as_deref() == Some("coverage")
                && loc.property_id.as_deref() == Some(id)
                && loc.consistent_id(),
            "invalid coverage goal ID"
        );
        loc.validate()?;
        covered.push(loc.key(&goal.description));
    }
    let mut expected: Vec<_> = proof.iter().map(|(loc, desc)| loc.key(desc)).collect();
    expected.sort_unstable();
    covered.sort_unstable();
    // Property IDs carry a second copy of the function name. Even an
    // exact site match must not hide a contradictory C++ assertion ID.
    if cpp_file(&report.harness) {
        for (loc, _) in proof {
            if loc.property_class.as_deref() == Some("assertion") {
                ensure!(loc.consistent_id(), "invalid C++ assertion ID");
            }
        }
    }
    if expected == covered {
        return Ok(());
    }
    const MISMATCH: &str = "proof and coverage properties do not match";
    let names = cpp_names(report, proof, &goals).context(MISMATCH)?;
    for (file, function, _, _) in &mut expected {
        *function = names.get(&(*file, *function)).context(MISMATCH)?;
    }
    expected.sort_unstable();
    ensure!(covered == expected, MISMATCH);
    Ok(())
}

fn run(runner: &Runner<'_>, report: &Report, flags: &[&str]) -> Result<(i32, Vec<u8>)> {
    let bound = report.unwind.to_string();
    let mut args = vec!["--unwind", &bound, "--json-ui", report.harness.as_str()];
    for name in report.inputs_blake3.keys() {
        if name != &report.harness
            && matches!(name.rsplit('.').next(), Some("c" | "cpp" | "cc" | "cxx"))
        {
            args.push(name);
        }
    }
    args.extend_from_slice(flags);
    runner.run("cbmc", &args)
}

pub(super) fn check(runner: &Runner<'_>, report: &mut Report) -> Result<Verdict> {
    let (code, messages) = run(runner, report, &["--unwinding-assertions", "--trace"])?;
    let (verdict, sites) = results(code, &messages, report)?;
    if verdict == Verdict::Verified {
        let (code, messages) = run(runner, report, &["--cover", "assertion"])?;
        ensure!(code == 0, "CBMC coverage failed");
        coverage(&messages, report, &sites)?;
        report.reason = "All reported properties hold and all assertion sites were reached in the coverage pass.".into();
    }
    Ok(verdict)
}
