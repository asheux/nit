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
        push("AUTOMATIC · SAVED FILES", heading);
        push("Nit samples up to 32 files and checks supported integer conditions for both true and false outcomes.", body);
        push(
            "For example, x > 0 && x < 1 is always false for an integer.",
            body,
        );
        push(
            "Without a match, only syntax counts are available. They cannot establish behavior.",
            muted,
        );
        push("", body);
        push("v  Check saved files again", heading);
        return rows;
    };

    let reason_style = match run.verdict {
        VerificationVerdict::Verified => body,
        VerificationVerdict::Counterexample => body.fg(theme.error),
        VerificationVerdict::Inconclusive => body.fg(theme.warning),
    };
    if !run.reason.is_empty() {
        push(&run.reason, reason_style);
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
    let guards = run.checker == nit_verify::certificate::GUARD_CHECKER;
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
            "Unsigned local evidence for the listed integer conditions only."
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
