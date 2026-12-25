use crate::{process::Runner, Check, Report, Verdict};
use anyhow::{bail, ensure, Context, Result};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashSet;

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

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Location {
    file: String,
    line: String,
    function: String,
    property_class: Option<String>,
    property_id: Option<String>,
}

impl Location {
    fn site(&self) -> Result<String> {
        ensure!(
            !self.file.is_empty() && !self.function.is_empty() && self.line.parse::<u32>()? > 0,
            "incomplete CBMC source location"
        );
        Ok(format!("{}:{} ({})", self.file, self.line, self.function))
    }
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
    trace
        .iter()
        .filter(|s| s["stepType"] == "assignment" && s["hidden"] == false && s["internal"] == false)
        .filter_map(|s| {
            Some(format!(
                "{}={}",
                s["lhs"].as_str()?,
                s["value"]["data"].as_str()?
            ))
        })
        .take(16)
        .collect()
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

fn results(code: i32, data: &[u8], report: &mut Report) -> Result<Verdict> {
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
        report.checks.push(Check {
            harness_assertion,
            location: loc.site()?,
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
        return Ok(Verdict::Counterexample);
    }
    ensure!(code == 0 && status == "success", "inconsistent CBMC result");
    ensure!(assertions > 0, "no explicit assertions in the harness");
    Ok(Verdict::Verified)
}

// Coverage alone disables unwinding assertions. It can only veto a
// successful proof, never turn an insufficient bound into success.
fn coverage(data: &[u8], report: &Report) -> Result<()> {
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
                && loc.property_id.as_deref() == Some(id),
            "invalid coverage goal ID"
        );
        covered.push((loc.site()?, goal.description.as_str()));
    }
    let mut expected: Vec<_> = report
        .checks
        .iter()
        .filter(|c| !bound_check(&c.property))
        .map(|c| (c.location.clone(), c.description.as_str()))
        .collect();
    expected.sort_unstable();
    covered.sort_unstable();
    ensure!(
        covered == expected,
        "proof and coverage properties do not match"
    );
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
    let verdict = results(code, &messages, report)?;
    if verdict == Verdict::Verified {
        let (code, messages) = run(runner, report, &["--cover", "assertion"])?;
        ensure!(code == 0, "CBMC coverage failed");
        coverage(&messages, report)?;
        report.reason = "All reported properties hold and all assertion sites were reached in the coverage pass.".into();
    }
    Ok(verdict)
}
