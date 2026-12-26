//! Compact evidence for the selected run. Counts come from the checker,
//! since one Kani row can represent a whole harness.
use nit_core::{VerificationPanel, VerificationRecord, VerificationVerdict};
use ratatui::{
    style::{Modifier, Style},
    text::{Line, Span},
};
use time::OffsetDateTime;

use crate::{theme::Theme, widgets::artifacts_popup::wrap_visual_line};

/// Keep the labels aligned on a wide terminal. Stack them in narrow panes
/// so long paths and counterexamples still have the full width.
struct Evidence {
    rows: Vec<Line<'static>>,
    width: usize,
    label: Style,
}

impl Evidence {
    fn push(&mut self, text: &str, style: Style) {
        self.rows.extend(
            wrap_visual_line(text, self.width)
                .into_iter()
                .map(|part| Line::styled(part, style)),
        );
    }

    fn field(&mut self, label: &str, value: &str, style: Style) {
        if self.width < 36 {
            self.push(label, self.label);
            self.push(value, style);
            return;
        }
        for (i, part) in wrap_visual_line(value, self.width - 13)
            .into_iter()
            .enumerate()
        {
            let tag = if i == 0 { label } else { "" };
            self.rows.push(Line::from(vec![
                Span::styled(format!("{tag:<13}"), self.label),
                Span::styled(part, style),
            ]));
        }
    }

    fn gap(&mut self) {
        if !self.rows.is_empty() {
            self.rows.push(Line::raw(""));
        }
    }
}

pub(super) fn scope(panel: &VerificationPanel, width: usize, theme: &Theme) -> Vec<Line<'static>> {
    let body = Style::default().fg(theme.foreground);
    let mut view = Evidence {
        rows: Vec::new(),
        width,
        label: body.fg(theme.accent).add_modifier(Modifier::BOLD),
    };
    view.field("Agent edits", "Auto · reported files on disk", body);
    view.field("Your saves", "Clear affected results · no rerun", body);
    view.field("Workspace", "On demand · press v", body);
    view.gap();
    view.field("Scan limits", "4,096 files · 512 conditions", body);
    view.field("No match", "Syntax only", body);
    if let Some(harness) = &panel.harness {
        view.gap();
        view.field(
            "Checker",
            &format!(
                "{} · unwind {} · {} s limit",
                panel.checker, panel.unwind, panel.timeout_secs
            ),
            body,
        );
        view.field("Harness", harness, body);
        for source in &panel.inputs {
            view.field("Source", source, body);
        }
    }
    view.rows
}

pub(super) fn lines(run: &VerificationRecord, width: usize, theme: &Theme) -> Vec<Line<'static>> {
    if width == 0 {
        return Vec::new();
    }
    let body = Style::default().fg(theme.foreground);
    let muted = body.fg(theme.muted);
    let heading = body.add_modifier(Modifier::BOLD);
    let mut view = Evidence {
        rows: Vec::new(),
        width,
        label: muted,
    };
    let guards = run.checker == nit_verify::certificate::GUARD_CHECKER;
    let capacity = run.verdict == VerificationVerdict::Verified
        && run.checker.split_whitespace().next() == Some("Kani")
        && run.harness == "swarm_size.rs"
        && nit_verify::is_capacity_proof(&run.inputs);
    let tone = match run.verdict {
        VerificationVerdict::Verified => theme.accent,
        VerificationVerdict::Counterexample if !guards => theme.error,
        _ => theme.warning,
    };
    if guards {
        view.push("Model examples · Each condition is checked in isolation. The program may never reach these values.", heading);
    }
    if !run.reason.is_empty() {
        view.push(&run.reason, if guards { body } else { heading.fg(tone) });
    }
    if capacity {
        view.gap();
        view.field(
            "Swarm size",
            "1–256 agents for every open-file limit",
            heading,
        );
        view.field(
            "36+ slots",
            "Reserve 32 and fit as many agents as possible at 4 slots each.",
            body,
        );
        view.field(
            "Below 36",
            "One agent, even when the budget falls short.",
            body,
        );
        view.push(
            "Covers the calculation only. Actual resource use can vary.",
            muted,
        );
    } else if !guards && run.verdict == VerificationVerdict::Verified {
        view.push(
            "This result applies within the harness assumptions and unwind bound.",
            muted,
        );
    }

    // Keep counterexamples above successful checks, including on tiny screens.
    let mut properties: Vec<_> = run.properties.iter().collect();
    properties.sort_by_key(|p| match p.status.as_str() {
        "FAILURE" => 0,
        "SUCCESS" | "SATISFIED" => 2,
        _ => 1,
    });
    if !properties.is_empty() {
        view.gap();
    }
    // A single proof often points into the harness itself. Show the line
    // number next to that filename instead of repeating the path.
    let harness_location = match properties.as_slice() {
        [p] if !guards
            && run.total_properties == 1
            && p.location
                .strip_prefix(&run.harness)
                .is_some_and(|suffix| suffix.starts_with(':')) =>
        {
            Some(p.location.as_str())
        }
        _ => None,
    };
    for p in properties {
        let (mark, color) = match p.status.as_str() {
            "FAILURE" => ("×", if guards { theme.warning } else { theme.error }),
            "SUCCESS" if guards => ("◇", theme.accent),
            "SUCCESS" => ("✓", theme.accent),
            "SATISFIED" => ("✓ Cover", theme.accent),
            status => (status, theme.warning),
        };
        if guards {
            // The raw property asks whether both outcomes are possible.
            // A failed check must not read as if both outcomes were found.
            view.push(&format!("{mark} {}", p.location), heading.fg(color));
        } else {
            let mut title = format!("{mark} {}", p.property);
            if !p.location.is_empty() && harness_location.is_none() {
                title.push_str("  ·  ");
                title.push_str(&p.location);
            }
            view.push(&title, heading.fg(color));
        }
        if !p.description.is_empty() && p.description != p.property && p.description != run.reason {
            view.push(&p.description, body);
        }
        if !p.witness.is_empty() {
            if guards {
                for example in &p.witness {
                    view.field("Example", example, body);
                }
            } else {
                view.field("Witness", &p.witness.join(" · "), body);
            }
        }
    }
    let omitted = run.total_properties.saturating_sub(run.properties.len());
    if omitted > 0 {
        view.push(
            &format!("Evidence rows omitted · {omitted}"),
            body.fg(theme.warning),
        );
    }
    view.gap();
    if let Some(id) = &run.mission {
        view.field("Mission", id, body);
    }
    if !guards {
        view.field(
            "Checker",
            &format!(
                "{} · unwind {} · {} s limit",
                run.checker, run.unwind, run.timeout_secs
            ),
            body,
        );
        view.field("Harness", harness_location.unwrap_or(&run.harness), body);
    }
    for (path, _) in &run.inputs {
        if guards || *path != run.harness {
            view.field("Source", path, body);
        }
    }
    view.gap();
    // Export retains full BLAKE3 digests for the record and each input.
    if let Some(id) = &run.digest {
        let prefix = id.chars().take(12).collect::<String>();
        view.field(
            "Certificate",
            &format!("{prefix}… · local, unsigned"),
            muted,
        );
    } else {
        view.field("Certificate", "Unavailable", body.fg(theme.warning));
    }
    if let Ok(dt) =
        OffsetDateTime::from_unix_timestamp_nanos(i128::from(run.completed_unix_ms) * 1_000_000)
    {
        view.field(
            "Recorded",
            &format!(
                "{} {:02}:{:02}:{:02} UTC",
                dt.date(),
                dt.hour(),
                dt.minute(),
                dt.second()
            ),
            muted,
        );
    }
    view.rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use nit_verify::{Check, Report, Verdict};
    use std::time::Duration;

    fn text(run: &VerificationRecord) -> String {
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
            reason: "67 Kani checks passed".into(),
            checks: vec![Check {
                property: "respects_fd_budget".into(),
                description: "67 Kani checks passed".into(),
                harness_assertion: false,
                location: "swarm_size.rs:5".into(),
                status: "SUCCESS".into(),
                witness: Vec::new(),
            }],
        };
        let mut run =
            crate::verification::summarize(&report, None, Duration::ZERO, plan.timeout_secs());
        let details = text(&run);
        for phrase in [
            "1–256 agents",
            "Reserve 32",
            "4 slots each",
            "Below 36",
            "respects_fd_budget",
            "swarm_size.rs:5",
            "local, unsigned",
        ] {
            assert!(details.contains(phrase), "{details}");
        }
        assert_eq!(details.matches("67 Kani checks passed").count(), 1);
        assert_eq!(details.matches("swarm_size.rs").count(), 1);
        for (path, digest) in &run.inputs {
            assert!(details.contains(path) && !details.contains(digest));
        }
        let wide = lines(&run, 94, &Theme::default());
        assert!(wide.len() <= 15);
        for width in [1, 12, 35, 36, 45, 94] {
            let rows = lines(&run, width, &Theme::default());
            assert!(rows.iter().all(|row| row.width() <= width));
        }
        for verdict in [
            VerificationVerdict::Inconclusive,
            VerificationVerdict::Counterexample,
        ] {
            run.verdict = verdict;
            assert!(!text(&run).contains("1–256"));
        }
        run.verdict = VerificationVerdict::Verified;
        run.inputs[0].1 = "0".repeat(64);
        let other = text(&run);
        assert!(!other.contains("1–256"));
        assert!(other.contains("67 Kani checks passed"));
    }

    #[test]
    fn narrow_details_prioritize_failures_and_keep_full_digests_in_export() {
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
        let rows = lines(&run, 13, &Theme::default());
        assert!(rows.iter().all(|row| row.width() <= 13));
        let text = rows.iter().map(ToString::to_string).collect::<String>();
        assert!(text.find("size=99").unwrap() < text.find("✓ main.assertion.1").unwrap());
        assert!(text.contains("Evidence rows omitted · 1"));
        assert!(text.contains("1970-01-01 00:00:00 UTC"));
        let id = run.digest.as_deref().unwrap();
        assert!(text.contains(&id[..12]) && !text.contains(id));
        let json = std::str::from_utf8(run.certificate.as_deref().unwrap()).unwrap();
        assert!(json.contains(id) && json.contains(&run.inputs[0].1));
        run.certificate = None;
        run.digest = None;
        let details = lines(&run, 72, &Theme::default())
            .iter()
            .map(ToString::to_string)
            .collect::<String>();
        assert!(details.contains("Unavailable") && !details.contains("local, unsigned"));
    }
}
