//! Run the same requirement against an operator-supplied known-bad implementation.
//! Only a failure of the selected harness assertion can satisfy the control.
use crate::{Plan, Report, Verdict};
use anyhow::{ensure, Context, Result};
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

#[derive(Debug, Serialize)]
pub struct ControlReport {
    pub verdict: Verdict,
    pub reason: String,
    pub property: String,
    pub candidate: Report,
    /// Only a passing candidate needs a negative control.
    pub control: Option<Report>,
}

impl Plan {
    /// Replace one C/C++ translation unit in the scratch copy. Both passes
    /// share the original harness digest, bound, logical filenames and deadline.
    pub fn verify_with_control(
        &self,
        reject: &Path,
        property: &str,
        cancel: &AtomicBool,
    ) -> Result<ControlReport> {
        let deadline = Instant::now() + self.timeout;
        // The other declared inputs may be shared headers, in any order.
        let mut units = self.files.iter().enumerate().skip(1).filter(|(_, f)| {
            matches!(
                f.requested.extension().and_then(|e| e.to_str()),
                Some("c" | "cpp" | "cc" | "cxx")
            )
        });
        let (index, source) = units
            .next()
            .filter(|_| !self.rust && units.next().is_none())
            .context("a control requires a C/C++ harness and exactly one implementation")?;
        ensure!(
            !property.trim().is_empty()
                && property.len() <= 512
                && !property.chars().any(char::is_control),
            "invalid assertion ID"
        );
        ensure!(
            reject.extension() == source.requested.extension(),
            "candidate and control must have the same C/C++ source extension"
        );
        let mut sources: Vec<_> = self.files[1..]
            .iter()
            .map(|f| f.requested.clone())
            .collect();
        sources[index - 1] = reject.to_owned();
        let mut other = Self::new(
            &self.files[0].requested,
            &sources,
            self.unwind,
            self.timeout.as_secs(),
        )?;
        ensure!(
            self.pinned == other.pinned && self.files[0].resolved == other.files[0].resolved,
            "harness changed before control check"
        );
        other.files[index].name.clone_from(&source.name);
        let before = self.snapshot(None)?;
        let rejected = other.snapshot(None)?;
        check_inputs(&source.name, &before, &rejected)?;

        let mut candidate = self.verify_until(cancel, deadline, None);
        let mut control = (candidate.verdict == Verdict::Verified
            && candidate.inputs_blake3 == before)
            .then(|| other.verify_until(cancel, deadline, None));
        self.revalidate(&mut candidate);
        if let Some(check) = control.as_mut() {
            other.revalidate(check);
        }
        let mut report = ControlReport {
            verdict: Verdict::Inconclusive,
            reason: String::new(),
            property: property.to_owned(),
            candidate,
            control,
        };
        if cancel.load(Ordering::Acquire) || Instant::now() >= deadline {
            report.reason = "Control check cancelled or timed out.".into();
        } else if report.candidate.inputs_blake3 != before
            || report
                .control
                .as_ref()
                .is_some_and(|c| c.inputs_blake3 != rejected)
        {
            report.reason = "An input changed or could not be read during the paired check.".into();
        } else {
            match report.evaluate() {
                Ok((verdict, message)) => {
                    report.verdict = verdict;
                    report.reason = message.into();
                }
                Err(err) => report.reason = err.to_string(),
            }
        }
        Ok(report)
    }
}

// Hash each pass independently so a change between snapshots can never
// count as a successful challenge to the selected implementation.
fn check_inputs(
    implementation: &str,
    candidate: &BTreeMap<String, String>,
    control: &BTreeMap<String, String>,
) -> Result<()> {
    ensure!(
        candidate.keys().eq(control.keys())
            && candidate.iter().all(|(name, digest)| {
                name == implementation || control.get(name) == Some(digest)
            }),
        "a shared input changed before the control check"
    );
    ensure!(
        candidate.get(implementation) != control.get(implementation),
        "the control must differ from the candidate"
    );
    Ok(())
}

impl ControlReport {
    fn evaluate(&self) -> Result<(Verdict, &'static str)> {
        if self.candidate.verdict == Verdict::Counterexample {
            return Ok((Verdict::Counterexample, "The candidate failed a property."));
        }
        ensure!(
            self.candidate.verdict == Verdict::Verified,
            "Candidate check inconclusive."
        );
        let control = self.control.as_ref().context("Missing control run.")?;
        ensure!(
            control.verdict == Verdict::Counterexample,
            "The control did not produce a counterexample."
        );
        ensure!(
            self.candidate.checker == control.checker,
            "Checker changed between runs."
        );
        let expected = self
            .candidate
            .checks
            .iter()
            .find(|c| c.harness_assertion && c.property == self.property && c.status == "SUCCESS")
            .context("Requested harness assertion missing from candidate.")?;
        let mut failures = control.checks.iter().filter(|c| c.status == "FAILURE");
        let failed = failures
            .next()
            .context("No failed property in the control.")?;
        ensure!(
            failures.next().is_none()
                && failed.harness_assertion
                && failed.property == self.property
                && failed.location == expected.location
                && failed.description == expected.description,
            "The control must fail only the selected harness assertion at the same location."
        );
        Ok((
            Verdict::Verified,
            "The candidate passed and the control failed the selected assertion.",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_paired_snapshot_can_only_replace_the_implementation() {
        let good = BTreeMap::from([
            ("proof.c".into(), "harness".into()),
            ("route.c".into(), "intact".into()),
            ("route.h".into(), "definitions".into()),
        ]);
        let mut control = good.clone();
        assert!(check_inputs("route.c", &good, &control).is_err());
        control.insert("route.c".into(), "broken".into());
        check_inputs("route.c", &good, &control).unwrap();
        control.insert("route.h".into(), "changed".into());
        assert!(check_inputs("route.c", &good, &control).is_err());
        control.remove("route.h");
        assert!(check_inputs("route.c", &good, &control).is_err());
    }
}
