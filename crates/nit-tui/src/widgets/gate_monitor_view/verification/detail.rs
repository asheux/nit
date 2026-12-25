//! Details for the selected run. The checker owns the check counts. A single
//! Kani evidence row can summarize a whole harness.
use nit_core::{VerificationRecord, VerificationVerdict};
use ratatui::{
    style::{Modifier, Style},
    text::Line,
};
use time::OffsetDateTime;

use crate::{theme::Theme, widgets::artifacts_popup::wrap_visual_line};

pub(super) fn lines(
    record: Option<&VerificationRecord>,
    width: usize,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let mut rows = Vec::new();
    if width == 0 {
        return rows;
    }
    let mut push = |text: &str, style: Style| {
        rows.extend(
            wrap_visual_line(text, width)
                .into_iter()
                .map(|part| Line::styled(part, style)),
        );
    };
    let body = Style::default().fg(theme.foreground);
    let muted = body.fg(theme.muted);
    let heading = body.fg(theme.accent).add_modifier(Modifier::BOLD);
    let Some(run) = record else {
        push("What does the workspace scan check?", heading);
        push(
            "Nit scans up to 4,096 saved files and checks up to 512 supported if conditions.",
            body,
        );
        push("Can an integer make the condition true and another make it false? For example, x > 0 && x < 1 is always false for integers.", body);
        push("If no condition matches, Nit reports syntax only. Program behavior remains unverified.", muted);
        return rows;
    };

    let guards = run.checker == nit_verify::certificate::GUARD_CHECKER;
    let kani = run.checker.split_whitespace().next() == Some("Kani");
    let passed = heading.fg(theme.success);
    match run.verdict {
        VerificationVerdict::Verified
            if kani
                && run.harness == "swarm_size.rs"
                && nit_verify::is_capacity_proof(&run.inputs) =>
        {
            push("Nit sets the swarm limit to 1–256 agents.", passed);
            push("Why two files?", heading);
            push("One file sets the cap. The other asks Kani to check every possible limit on open files.", body);
            push("With 36 or more file descriptors, Nit reserves 32 and budgets 4 per agent. It picks the largest swarm that fits up to 256.", body);
            push(
                "Below 36, Nit keeps a one-agent minimum even though the budget falls short.",
                body,
            );
            push(
                "This proves the calculation only. Actual resource use can vary.",
                muted,
            );
        }
        VerificationVerdict::Verified if guards => {
            push("Each checked condition can be true or false.", passed);
        }
        VerificationVerdict::Counterexample if guards => {
            push(
                "At least one condition always gives the same result.",
                heading.fg(theme.warning),
            );
        }
        VerificationVerdict::Verified => {
            push(
                if kani {
                    "All Rust checks passed in Kani’s model."
                } else if run.checker.starts_with("CBMC") {
                    "CBMC reached every assertion and found no failures."
                } else {
                    "The modeled checks passed."
                },
                passed,
            );
            push(
                "This covers the cases allowed by the test, within its stated bounds.",
                body,
            );
        }
        VerificationVerdict::Counterexample => {
            push(
                "The checker found a case that breaks a rule.",
                heading.fg(theme.error),
            );
        }
        VerificationVerdict::Inconclusive => {
            push(
                "The checker could not confirm the result.",
                heading.fg(theme.warning),
            );
        }
    }
    if guards {
        push("Nit treats names as independent, stable integers or booleans. Types, aliasing and earlier branches can affect actual behavior.", body);
        push(
            "Only files with checked conditions appear in this record.",
            muted,
        );
    }

    push("", body);
    push("Technical evidence", heading);
    if !run.reason.is_empty() {
        push(&run.reason, body);
    }

    // Keep failures and their assignments above the potentially long lists
    // of successful harnesses and input digests.
    let mut properties: Vec<_> = run.properties.iter().collect();
    properties.sort_by_key(|p| match p.status.as_str() {
        "FAILURE" => 0,
        "SUCCESS" | "SATISFIED" => 2,
        _ => 1,
    });
    for p in properties {
        let color = match p.status.as_str() {
            "FAILURE" => theme.error,
            "SUCCESS" | "SATISFIED" => theme.success,
            _ => theme.warning,
        };
        push(&format!("{}  {}", p.status, p.property), heading.fg(color));
        if !p.location.is_empty() {
            push(&p.location, muted);
        }
        if !p.description.is_empty() && p.description != p.property {
            push(&p.description, body);
        }
        if !p.witness.is_empty() {
            push(
                &format!("Witness  {}", p.witness.join(" · ")),
                body.fg(theme.accent),
            );
        }
    }
    let omitted = run.total_properties.saturating_sub(run.properties.len());
    if omitted > 0 {
        push(
            &format!("Evidence rows omitted · {omitted}"),
            body.fg(theme.warning),
        );
    }

    match &run.mission {
        Some(id) => push(&format!("MISSION  {id}"), heading),
        None => push("WORKSPACE WATCH", heading),
    }
    if let Ok(dt) =
        OffsetDateTime::from_unix_timestamp_nanos(i128::from(run.completed_unix_ms) * 1_000_000)
    {
        push(
            &format!(
                "{} {:02}:{:02}:{:02}.{:03} UTC",
                dt.date(),
                dt.hour(),
                dt.minute(),
                dt.second(),
                dt.millisecond()
            ),
            muted,
        );
    }
    push(&run.checker, body);
    if guards {
        push(
            &format!("Saved inputs · Elapsed {}ms", run.elapsed_ms),
            body,
        );
    } else {
        push(&format!("Harness  {}", run.harness), body);
        push(
            &format!(
                "Unwind {} · Timeout {}s · Elapsed {}ms",
                run.unwind, run.timeout_secs, run.elapsed_ms
            ),
            body,
        );
    }
    push("CERTIFICATE ID · BLAKE3", heading);
    push(run.digest.as_deref().unwrap_or("Unavailable"), body);
    push(
        if guards {
            "Unsigned local evidence for the listed conditions only."
        } else {
            "Unsigned local evidence for this harness, its assumptions and bound only."
        },
        muted,
    );

    if !run.inputs.is_empty() {
        push("INPUTS · BLAKE3", heading);
        for (path, digest) in &run.inputs {
            push(path, muted);
            push(digest, body);
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use nit_verify::{Check, Report, Verdict};
    use std::time::Duration;

    fn text(run: Option<&VerificationRecord>) -> String {
        lines(run, 32, &Theme::default())
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    #[test]
    fn swarm_explanation_requires_verified_reviewed_inputs() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let plan = nit_verify::Plan::discover_builtin(&root).unwrap();
        let report = Report {
            verdict: Verdict::Verified,
            checker: "Kani 0.69.0".into(),
            harness: plan.harness().into(),
            unwind: plan.unwind(),
            inputs_blake3: plan.input_fingerprint().unwrap(),
            reason: "All checks passed.".into(),
            checks: vec![],
        };
        let mut run =
            crate::verification::summarize(&report, None, Duration::ZERO, plan.timeout_secs());
        let details = text(Some(&run));
        let (intro, raw) = details.split_once("Technical evidence").unwrap();
        for phrase in [
            "1–256 agents",
            "Why two files?",
            "reserves 32",
            "4 per agent",
            "Below 36",
        ] {
            assert!(intro.contains(phrase), "{intro}");
        }
        for (path, digest) in &run.inputs {
            assert!(!intro.contains(path));
            assert!(raw.contains(path) && raw.contains(digest));
        }
        for verdict in [
            VerificationVerdict::Inconclusive,
            VerificationVerdict::Counterexample,
        ] {
            run.verdict = verdict;
            assert!(!text(Some(&run)).contains("1–256"));
        }
        run.verdict = VerificationVerdict::Verified;
        run.inputs[0].1 = "0".repeat(64);
        let other = text(Some(&run));
        assert!(!other.contains("1–256"));
        assert!(other.contains("Rust checks"));
    }

    #[test]
    fn no_result_explains_workspace_limits_without_claiming_verification() {
        let details = text(None);
        assert!(details.contains("up to 4,096 saved files"));
        assert!(details.contains("up to 512"));
        assert!(details.contains("syntax only"));
        assert!(!details.contains("CERTIFICATE ID"));
    }

    #[test]
    fn narrow_details_keep_failures_and_both_ids_intact() {
        let check = || Check {
            property: "main.assertion.1".into(),
            description: "size within limit".into(),
            harness_assertion: true,
            location: "bound.c:7".into(),
            status: "SUCCESS".into(),
            witness: Vec::new(),
        };
        let report = Report {
            verdict: Verdict::Counterexample,
            checker: "CBMC 6.5.0".into(),
            harness: "bound.c".into(),
            unwind: 8,
            inputs_blake3: [("bound.c".into(), "abcdef01".repeat(8))].into(),
            reason: "Assertion failed.".into(),
            checks: vec![
                check(),
                Check {
                    property: "main.assertion.2".into(),
                    status: "FAILURE".into(),
                    witness: vec!["size=99".into()],
                    ..check()
                },
            ],
        };
        let mut run = crate::verification::summarize(&report, None, Duration::from_millis(28), 60);
        run.properties.reverse();
        run.total_properties += 1;
        run.completed_unix_ms = 123;
        let rows = lines(Some(&run), 13, &Theme::default());
        assert!(rows.iter().all(|row| row.width() <= 13));
        let text = rows.iter().map(ToString::to_string).collect::<String>();
        assert!(text.find("size=99").unwrap() < text.find("SUCCESS").unwrap());
        assert!(text.contains("Evidence rows omitted · 1"));
        assert!(text.contains("1970-01-01 00:00:00.123 UTC"));
        assert!(text.contains(run.digest.as_deref().unwrap()));
        assert!(text.contains(&run.inputs[0].1));
    }
}
