//! Kani 0.69's export format is experimental. Require a known, complete
//! report in a fresh scratch directory, including every matched harness.
use crate::{
    process::{contents, Runner},
    Check, Report, Verdict,
};
use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashSet;
use std::fs::File;

// Deserialize the evidence directly from bytes. Going through Value first
// would let duplicate fields such as two different totals mask one another.
#[derive(Deserialize)]
struct Export {
    schema_version: String,
    run_state: String,
    outcome: Outcome,
    tools: Tools,
    configuration: Configuration,
    harness_selection: Selection,
    summary: Summary,
    harnesses: Vec<Harness>,
}

#[derive(Deserialize)]
struct Outcome {
    kind: String,
    verdict: Option<String>,
}

#[derive(Deserialize)]
struct Tools {
    kani: String,
}

#[derive(Deserialize)]
struct Selection {
    matched_count: usize,
    requested_filters: Vec<String>,
    unmatched_filters: Vec<String>,
}

#[derive(Deserialize)]
struct Configuration {
    checks: Options,
    cbmc_args: Vec<String>,
}

#[derive(Deserialize)]
struct Options {
    memory_safety: bool,
    overflow: bool,
    unwinding: bool,
    undefined_function: bool,
    assertion_reach_checks: bool,
    assert_contracts: bool,
    ignore_global_asm: bool,
    prove_safety_only: bool,
}

#[derive(Default, Deserialize, PartialEq)]
struct Summary {
    total: usize,
    successful: usize,
    failed: usize,
    checks_total: usize,
    checks_success: usize,
    covers_total: usize,
    covers_satisfied: usize,
}

#[derive(Deserialize)]
struct Harness {
    name: String,
    file: String,
    line: usize,
    outcome: Outcome,
    attributes: Attributes,
    resolved_unwind: u32,
    n_properties: usize,
    checks: Counts,
    covers: Covers,
    n_failed: usize,
    failed_properties: Vec<Failure>,
    unsupported_constructs: Vec<Value>,
    has_refcount_caveat: bool,
    warnings: Vec<Value>,
    warnings_truncated: usize,
}

#[derive(Deserialize)]
struct Attributes {
    kind: String,
    should_panic: bool,
    stubs: Vec<Value>,
    verified_stubs: Vec<Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Counts {
    total: usize,
    success: usize,
    failure: Vec<String>,
    unreachable: Vec<String>,
    undetermined: Vec<String>,
    error: Vec<String>,
    unknown: Vec<String>,
    other: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Covers {
    total: usize,
    satisfied: Vec<String>,
    unsatisfiable: Vec<String>,
    unreachable: Vec<String>,
    undetermined: Vec<String>,
    error: Vec<String>,
    unknown: Vec<String>,
    other: Vec<String>,
}

#[derive(Deserialize)]
struct Failure {
    id: String,
    description: String,
    class: String,
    file: String,
    line: String,
    status: String,
}

impl Export {
    fn validate(&self) -> Result<()> {
        let version = &self.tools.kani;
        let patch = version
            .strip_prefix("0.69.")
            .and_then(|s| s.parse::<u32>().ok());
        ensure!(
            patch.is_some_and(|p| *version == format!("0.69.{p}"))
                && self.schema_version == "0.1.0"
                && self.run_state == "COMPLETE"
                && self.outcome.kind == "COMPLETED"
                && self.outcome.verdict.is_none(),
            "incomplete or unsupported Kani report (expected 0.69.x)"
        );
        let options = &self.configuration.checks;
        ensure!(
            options.unwinding
                && options.memory_safety
                && options.overflow
                && options.undefined_function
                && options.assertion_reach_checks
                && options.assert_contracts
                && !options.ignore_global_asm
                && !options.prove_safety_only
                && self.configuration.cbmc_args.is_empty(),
            "unsupported Kani check configuration"
        );
        ensure!(
            !self.harnesses.is_empty()
                && self.harness_selection.matched_count == self.harnesses.len()
                && self.harness_selection.requested_filters.is_empty()
                && self.harness_selection.unmatched_filters.is_empty(),
            "missing or filtered Kani harnesses"
        );
        Ok(())
    }
}

impl Harness {
    fn validate(&self, report: &Report) -> Result<()> {
        let attrs = &self.attributes;
        ensure!(
            self.file == report.harness
                && self.line > 0
                && self.outcome.kind == "COMPLETED"
                && self.resolved_unwind == report.unwind
                && self.unsupported_constructs.is_empty()
                && !self.has_refcount_caveat
                && self.warnings.is_empty()
                && self.warnings_truncated == 0
                && attrs.kind == "Proof"
                && !attrs.should_panic
                && attrs.stubs.is_empty()
                && attrs.verified_stubs.is_empty(),
            "unsupported Kani harness or bound: {}",
            self.name
        );
        let c = &self.checks;
        // Bound failures often make the remaining properties undetermined.
        // Use CBMC's structured identifiers before the generic checks below.
        // The description can contain an arbitrary user assertion message.
        ensure!(
            !self.failed_properties.iter().any(|failure| {
                failure.class.contains("unwind")
                    || failure.class == "recursion"
                    || crate::cbmc::bound_check(&failure.id)
            }),
            "insufficient loop or recursion bound"
        );
        ensure!(
            // A failing invariant can prevent later assertions from running.
            // Preserve a validated failure, but never certify a partial success.
            c.total > 0 && (c.unreachable.is_empty() || self.n_failed > 0),
            "empty or unreachable checks in {}: {:?}",
            self.name,
            c.unreachable
        );
        let verdict = if self.n_failed == 0 {
            "SUCCESS"
        } else {
            "FAILURE"
        };
        ensure!(
            c.undetermined.is_empty()
                && c.error.is_empty()
                && c.unknown.is_empty()
                && c.other.is_empty()
                && c.failure.len() == self.n_failed
                && self.n_failed == self.failed_properties.len()
                && c.success
                    .checked_add(self.n_failed)
                    .and_then(|n| n.checked_add(c.unreachable.len()))
                    == Some(c.total)
                && c.total.checked_add(self.covers.total) == Some(self.n_properties)
                && self.outcome.verdict.as_deref() == Some(verdict),
            "inconclusive Kani checks in {}",
            self.name
        );

        // IDs are local to each harness. Distinct harnesses may exercise
        // the same property in a shared function.
        let mut ids = HashSet::new();
        let cov = &self.covers;
        for id in [
            &cov.satisfied,
            &cov.unsatisfiable,
            &cov.unreachable,
            &cov.undetermined,
            &cov.error,
            &cov.unknown,
            &cov.other,
        ]
        .into_iter()
        .flatten()
        {
            ensure!(
                !id.trim().is_empty() && ids.insert(id),
                "invalid Kani cover ID"
            );
        }
        ensure!(ids.len() == cov.total, "inconsistent Kani cover totals");
        for id in &c.unreachable {
            ensure!(
                !id.trim().is_empty() && ids.insert(id),
                "invalid Kani unreachable property ID"
            );
        }
        let mut failures = HashSet::new();
        for id in &c.failure {
            ensure!(
                !id.trim().is_empty() && !ids.contains(id) && failures.insert(id),
                "invalid Kani failure ID"
            );
        }
        for failure in &self.failed_properties {
            ensure!(
                failure.status == "FAILURE"
                    && failures.remove(&failure.id)
                    && !failure.class.is_empty(),
                "incomplete Kani failure"
            );
        }
        Ok(())
    }
}

fn add(total: &mut usize, n: usize) -> Result<()> {
    *total = total
        .checked_add(n)
        .context("Kani property count overflow")?;
    Ok(())
}

fn passed_summary(checks: usize, satisfied: usize, covers: usize) -> String {
    let noun = if checks == 1 { "check" } else { "checks" };
    let mut text = format!("{checks} Kani {noun} passed");
    if covers > 0 {
        let noun = if covers == 1 { "goal" } else { "goals" };
        text.push_str(&format!(" · {satisfied}/{covers} cover {noun} satisfied"));
    }
    text
}

fn results(code: i32, data: &[u8], report: &mut Report) -> Result<Verdict> {
    let export: Export = serde_json::from_slice(data)?;
    export.validate()?;
    report.checker = format!("Kani {}", export.tools.kani);
    let mut counts = Summary::default();
    let mut unreachable = 0;
    let mut names = HashSet::new();
    for h in export.harnesses {
        ensure!(
            !h.name.trim().is_empty() && names.insert(h.name.clone()),
            "invalid Kani harness name"
        );
        h.validate(report)?;
        counts.total += 1;
        add(&mut counts.covers_total, h.covers.total)?;
        add(&mut counts.covers_satisfied, h.covers.satisfied.len())?;
        add(&mut counts.checks_total, h.checks.total)?;
        add(&mut counts.checks_success, h.checks.success)?;
        add(&mut unreachable, h.checks.unreachable.len())?;
        if h.n_failed == 0 {
            counts.successful += 1;
            report.checks.push(Check {
                harness_assertion: false,
                property: h.name,
                description: passed_summary(
                    h.checks.total,
                    h.covers.satisfied.len(),
                    h.covers.total,
                ),
                location: format!("{}:{}", h.file, h.line),
                status: "SUCCESS".into(),
                witness: vec![],
            });
        } else {
            counts.failed += 1;
            for failure in h.failed_properties {
                report.checks.push(Check {
                    harness_assertion: false,
                    property: failure.id,
                    description: failure.description,
                    location: format!("{}:{}", failure.file, failure.line),
                    status: failure.status,
                    witness: vec![],
                });
            }
        }
    }
    ensure!(export.summary == counts, "inconsistent Kani totals");
    // Missing coverage vetoes a proof, but does not negate a counterexample.
    if counts.failed > 0 {
        ensure!(code == 1, "inconsistent Kani exit status");
        let noun = if counts.failed == 1 {
            "harness"
        } else {
            "harnesses"
        };
        report.reason = format!("{} Kani {noun} failed", counts.failed);
        if unreachable != 0 {
            report
                .reason
                .push_str(&format!(" · {unreachable} unreachable"));
        }
        return Ok(Verdict::Counterexample);
    }
    ensure!(code == 0, "Kani exited {code}");
    ensure!(
        counts.covers_total == counts.covers_satisfied,
        "unsatisfied Kani cover goal"
    );
    report.reason = passed_summary(
        counts.checks_total,
        counts.covers_satisfied,
        counts.covers_total,
    );
    Ok(Verdict::Verified)
}

pub(super) fn check(runner: &Runner<'_>, report: &mut Report) -> Result<Verdict> {
    let (code, out) = runner.run(
        "kani",
        &[
            &report.harness,
            "-Z",
            "export-json",
            "--export-json",
            "results.json",
            "--default-unwind",
            &report.unwind.to_string(),
        ],
    )?;
    let file = File::open(runner.dir.join("results.json"))
        .with_context(|| format!("Kani produced no report: {}", String::from_utf8_lossy(&out)))?;
    results(code, &contents(file)?, report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn evidence() -> Value {
        json!({
            "schema_version": "0.1.0", "run_state": "COMPLETE",
            "outcome": {"kind": "COMPLETED"}, "tools": {"kani": "0.69.0"},
            "harness_selection": {"requested_filters": [], "unmatched_filters": [], "matched_count": 1},
            "configuration": {
                "cbmc_args": [], "checks": {
                    "unwinding": true, "memory_safety": true, "overflow": true,
                    "undefined_function": true, "assertion_reach_checks": true,
                    "assert_contracts": true, "ignore_global_asm": false, "prove_safety_only": false
                }
            },
            "summary": {"total": 1, "successful": 1, "failed": 0, "checks_total": 1,
                "checks_success": 1, "covers_total": 0, "covers_satisfied": 0},
            "harnesses": [{
                "name": "proof", "file": "proof.rs", "line": 1, "resolved_unwind": 16,
                "outcome": {"kind": "COMPLETED", "verdict": "SUCCESS"},
                "attributes": {"kind": "Proof", "should_panic": false, "stubs": [], "verified_stubs": []},
                "has_refcount_caveat": false, "unsupported_constructs": [],
                "warnings": [], "warnings_truncated": 0,
                "n_properties": 1, "n_failed": 0, "failed_properties": [],
                "checks": {"total": 1, "success": 1, "failure": [], "unreachable": [],
                    "undetermined": [], "error": [], "unknown": [], "other": []},
                "covers": {"total": 0, "satisfied": [], "unsatisfiable": [], "unreachable": [],
                    "undetermined": [], "error": [], "unknown": [], "other": []}
            }]
        })
    }

    fn parse(code: i32, json: &str) -> Result<Verdict> {
        results(
            code,
            json.as_bytes(),
            &mut Report {
                verdict: Verdict::Inconclusive,
                checker: String::new(),
                harness: "proof.rs".into(),
                unwind: 16,
                inputs_blake3: Default::default(),
                checks: vec![],
                reason: String::new(),
            },
        )
    }

    #[test]
    fn summary_shows_only_requested_coverage() {
        assert_eq!(passed_summary(67, 0, 0), "67 Kani checks passed");
        assert_eq!(
            passed_summary(1, 1, 1),
            "1 Kani check passed · 1/1 cover goal satisfied"
        );
        assert!(passed_summary(1, 1, 2).contains("1/2 cover goals"));
    }

    #[test]
    fn checks_can_pass_without_cover_but_unknown_or_incomplete_evidence_cannot() {
        let input = evidence();
        assert_eq!(parse(0, &input.to_string()).unwrap(), Verdict::Verified);
        assert!(parse(1, &input.to_string()).is_err());
        let mut conflicting = input.clone();
        conflicting["outcome"]["verdict"] = json!("FAILURE");
        assert!(parse(0, &conflicting.to_string()).is_err());
        let duplicate = input.to_string().replace(
            r#""checks_total":1"#,
            r#""checks_total":2,"checks_total":1"#,
        );
        assert!(parse(0, &duplicate).is_err());
        for (key, bad) in [
            ("/tools/kani", json!("0.7.0")),
            ("/tools/kani", json!("0.69.preview")),
            ("/schema_version", json!("0.2.0")),
            ("/harness_selection/requested_filters", json!(["proof"])),
            ("/configuration/checks/memory_safety", json!(false)),
            ("/harnesses/0/name", json!(" ")),
            ("/harnesses/0/warnings_truncated", json!(1)),
            ("/harnesses/0/n_properties", json!(0)),
            (
                "/harnesses/0/checks/unreachable",
                json!(["proof.unreachable"]),
            ),
            ("/harnesses/0/covers/unknown", json!(["bad"])),
            ("/summary/checks_total", json!(0)),
        ] {
            let mut data = input.clone();
            *data.pointer_mut(key).unwrap() = bad;
            assert!(parse(0, &data.to_string()).is_err(), "{key}");
        }
    }

    #[test]
    fn duplicate_harness_and_overflowing_totals_are_rejected() {
        let mut data = evidence();
        data["harnesses"] = json!([data["harnesses"][0], data["harnesses"][0]]);
        data["harness_selection"]["matched_count"] = json!(2);
        for key in ["total", "successful", "checks_total", "checks_success"] {
            data["summary"][key] = json!(2);
        }
        assert!(parse(0, &data.to_string()).is_err());
        data["harnesses"][1]["name"] = json!("another");
        assert_eq!(parse(0, &data.to_string()).unwrap(), Verdict::Verified);
        data["harnesses"][1]["checks"]["total"] = json!(usize::MAX);
        data["harnesses"][1]["checks"]["success"] = json!(usize::MAX);
        data["harnesses"][1]["n_properties"] = json!(usize::MAX);
        assert!(parse(0, &data.to_string())
            .unwrap_err()
            .to_string()
            .contains("overflow"));
    }

    #[test]
    fn unsatisfied_cover_vetoes_success_but_cannot_hide_a_counterexample() {
        let mut data = evidence();
        data["summary"]["covers_total"] = json!(1);
        let h = &mut data["harnesses"][0];
        h["n_properties"] = json!(2);
        h["covers"]["total"] = json!(1);
        h["covers"]["unsatisfiable"] = json!(["proof.cover.1"]);
        assert!(parse(0, &data.to_string()).is_err());

        data["summary"]["failed"] = json!(1);
        data["summary"]["successful"] = json!(0);
        data["summary"]["checks_success"] = json!(0);
        let h = &mut data["harnesses"][0];
        h["outcome"]["verdict"] = json!("FAILURE");
        h["n_failed"] = json!(1);
        h["checks"]["success"] = json!(0);
        h["checks"]["failure"] = json!(["proof.panic.1"]);
        h["failed_properties"] = json!([{"id":"proof.panic.1", "file":"proof.rs", "line":"2",
            "description":"assertion failed", "class":"panic", "status":"FAILURE"}]);
        assert_eq!(
            parse(1, &data.to_string()).unwrap(),
            Verdict::Counterexample
        );
        let h = &mut data["harnesses"][0];
        h["failed_properties"][0]["id"] = json!("proof.cover.1");
        assert!(parse(1, &data.to_string()).is_err());
    }

    #[test]
    fn failed_invariant_can_make_later_checks_unreachable() {
        let mut data = evidence();
        let summary = &mut data["summary"];
        summary["failed"] = json!(1);
        summary["successful"] = json!(0);
        summary["checks_total"] = json!(4);
        let h = &mut data["harnesses"][0];
        h["outcome"]["verdict"] = json!("FAILURE");
        h["n_failed"] = json!(1);
        h["n_properties"] = json!(4);
        h["checks"]["total"] = json!(4);
        h["checks"]["failure"] = json!(["proof.panic.1"]);
        h["checks"]["unreachable"] = json!(["proof.panic.2", "proof.panic.3"]);
        h["failed_properties"] = json!([{"id":"proof.panic.1", "file":"proof.rs", "line":"2",
            "description":"fuel conserved", "class":"panic", "status":"FAILURE"}]);
        assert_eq!(
            parse(1, &data.to_string()).unwrap(),
            Verdict::Counterexample
        );
        assert!(parse(0, &data.to_string()).is_err());
        for ids in [
            json!(["proof.panic.2"]),
            json!(["proof.panic.1", "proof.panic.3"]),
            json!(["proof.panic.2", "proof.panic.2"]),
            json!(["proof.panic.2", " "]),
        ] {
            data["harnesses"][0]["checks"]["unreachable"] = ids;
            assert!(parse(1, &data.to_string()).is_err());
        }
        // Even internally consistent counts cannot rescue a partial success.
        let mut data = evidence();
        data["summary"]["checks_total"] = json!(2);
        let h = &mut data["harnesses"][0];
        h["n_properties"] = json!(2);
        h["checks"]["total"] = json!(2);
        h["checks"]["unreachable"] = json!(["proof.panic.1"]);
        assert!(parse(0, &data.to_string()).is_err());
    }

    #[test]
    fn duplicate_coverage_cannot_fill_a_missing_goal() {
        let mut data = evidence();
        data["summary"]["covers_total"] = json!(2);
        data["summary"]["covers_satisfied"] = json!(2);
        data["harnesses"][0]["n_properties"] = json!(3);
        data["harnesses"][0]["covers"]["total"] = json!(2);
        data["harnesses"][0]["covers"]["satisfied"] = json!(["first", "first"]);
        assert!(parse(0, &data.to_string()).is_err());
        data["harnesses"][0]["covers"]["satisfied"] = json!(["first", "second"]);
        assert_eq!(parse(0, &data.to_string()).unwrap(), Verdict::Verified);
    }
}
