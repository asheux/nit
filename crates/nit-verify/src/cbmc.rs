use crate::{process::Runner, Check, Report, Verdict};
use anyhow::{bail, ensure, Context, Result};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashSet;

#[cfg(test)]
mod tests;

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
fn bound_check(id: &str) -> bool {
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

fn one<'a>(messages: &'a [Value], key: &str) -> Result<&'a Value> {
    let mut matches = messages.iter().filter(|msg| msg.get(key).is_some());
    let first = matches
        .next()
        .with_context(|| format!("missing {key} from CBMC"))?;
    ensure!(matches.next().is_none(), "ambiguous {key} from CBMC");
    Ok(first)
}

fn check_diagnostics(messages: &[Value], coverage: bool) -> Result<()> {
    for message in messages {
        let severity = message["messageType"].as_str();
        if !matches!(severity, Some("WARNING" | "ERROR")) {
            continue;
        }
        let text = message["messageText"]
            .as_str()
            .context("missing diagnostic")?;
        if coverage && severity == Some("WARNING") && expected_coverage_warning(text) {
            continue;
        }
        bail!("CBMC diagnostic: {text}");
    }
    Ok(())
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

fn results(code: i32, messages: &[Value], report: &mut Report) -> Result<Verdict> {
    let version = one(messages, "program")?["program"]
        .as_str()
        .context("unknown program")?;
    ensure!(version.starts_with("CBMC 6."), "expected CBMC 6.x");
    report.checker = version.into();
    check_diagnostics(messages, false)?;
    ensure!(
        messages.iter().all(|row| row.get("goals").is_none()),
        "unexpected coverage results in proof pass"
    );
    let status = &one(messages, "cProverStatus")?["cProverStatus"];
    let props = Vec::<Property>::deserialize(&one(messages, "result")?["result"])?;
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
        if loc.property_class.as_deref() == Some("assertion") && loc.file == report.harness {
            assertions += 1;
        }
        let failed = p.status == "FAILURE";
        report.checks.push(Check {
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
fn coverage(messages: &[Value], report: &Report) -> Result<()> {
    check_diagnostics(messages, true)?;
    ensure!(
        one(messages, "program")?["program"] == report.checker,
        "CBMC version changed between passes"
    );
    ensure!(
        messages
            .iter()
            .all(|row| row.get("result").is_none() && row.get("cProverStatus").is_none()),
        "unexpected proof results in coverage pass"
    );
    let row = one(messages, "goals")?;
    let goals = row["goals"].as_array().context("invalid coverage report")?;
    ensure!(
        !goals.is_empty() && row["totalGoals"] == goals.len() && row["goalsCovered"] == goals.len(),
        "not all assertions are reachable. Check assumptions and dead code"
    );
    let mut covered = Vec::new();
    let mut ids = HashSet::new();
    for goal in goals {
        ensure!(goal["status"] == "satisfied", "unreachable assertion");
        let id = goal["goal"].as_str().context("missing coverage goal ID")?;
        let loc = Location::deserialize(&goal["sourceLocation"])?;
        ensure!(
            !id.is_empty()
                && ids.insert(id)
                && loc.property_class.as_deref() == Some("coverage")
                && loc.property_id.as_deref() == Some(id),
            "invalid coverage goal ID"
        );
        covered.push((
            loc.site()?,
            goal["description"]
                .as_str()
                .context("missing coverage description")?,
        ));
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

fn run(runner: &Runner<'_>, report: &Report, flags: &[&str]) -> Result<(i32, Vec<Value>)> {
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
    let (code, data) = runner.run("cbmc", &args)?;
    Ok((code, serde_json::from_slice(&data)?))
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
