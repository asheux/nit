//! Separate the scope of the workspace scan from the outcome of a specific proof.
use super::*;
use nit_core::verification::WorkspaceCoverage;

pub(super) fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

pub(super) fn elapsed(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms} ms")
    } else {
        format!("{:.1} s", ms as f64 / 1000.0)
    }
}

fn coverage(c: &WorkspaceCoverage, theme: &Theme) -> Vec<(String, Style)> {
    let body = Style::default().fg(theme.foreground);
    let muted = body.fg(theme.muted);
    let title = body.add_modifier(Modifier::BOLD);
    let warn = body.fg(theme.warning);
    if c.unavailable {
        return vec![("Workspace scan unavailable".into(), warn)];
    }
    let files = count(c.visited, "file", "files");
    if c.running_since.is_some() {
        return vec![(format!("Scanning workspace · {files}"), title)];
    }
    let mut lines = vec![(format!("{files} scanned"), title)];
    if c.truncated {
        lines.push(("Partial scan · limit reached".into(), warn));
    }
    if c.errors > 0 || c.skipped > 0 {
        let errors = count(c.errors, "parser warning", "parser warnings");
        lines.push((
            format!("{errors} · {} skipped", c.skipped),
            if c.errors > 0 { warn } else { muted },
        ));
    }
    if c.guards > 0 {
        let guards = count(c.guards, "condition", "conditions");
        let files = count(c.guard_files, "file", "files");
        lines.push((format!("{guards} in {files}"), muted));
        if c.constant > 0 {
            lines.push((format!("{} always true or false", c.constant), warn));
        } else {
            lines.push(("Both outcomes possible".into(), muted));
        }
    } else if c.parsed > 0 {
        lines.push((format!("{} parsed · syntax only", c.parsed), muted));
    }
    lines
}

pub(super) fn lines(
    panel: &VerificationPanel,
    record: Option<&VerificationRecord>,
    historical: bool,
    theme: &Theme,
    tone: Color,
) -> Vec<(String, Style)> {
    let body = Style::default().fg(theme.foreground);
    let muted = body.fg(theme.muted);
    let heading = body.add_modifier(Modifier::BOLD);
    let strong = heading.fg(tone);
    let mut lines = Vec::new();
    if !historical && panel.enabled {
        lines.extend(coverage(&panel.coverage, theme));
    }
    if !panel.missions.is_empty() {
        lines.push((
            format!("Checking {} swarm runs", panel.missions.len()),
            body.fg(theme.accent),
        ));
    }
    if historical && panel.running_since.is_some() {
        lines.push(("Rechecking saved files".into(), body.fg(theme.accent)));
    }
    if let Some(r) = record {
        if r.checker == nit_verify::certificate::GUARD_CHECKER {
            if let Some(first) = r.properties.first() {
                lines.push((first.location.clone(), heading));
                if first.status == "FAILURE" || historical {
                    lines.push((first.description.clone(), strong));
                }
                lines.push((first.witness.join("  ·  "), muted));
            }
        } else if nit_verify::is_capacity_proof(&r.inputs)
            && r.harness == "swarm_size.rs"
            && r.checker.starts_with("Kani")
            && r.verdict == VerificationVerdict::Verified
        {
            lines.push(("Swarm size · Kani".into(), strong));
            lines.push(("1–256 agents by open-file limit".into(), body));
            lines.push(("32 slots reserved · 4 per agent".into(), muted));
            lines.push(("Below 36 slots, Nit uses one agent".into(), muted));
        } else {
            let engine = r.checker.split_whitespace().next().unwrap_or_default();
            let subject = match r.verdict {
                VerificationVerdict::Counterexample => "Found a failing case",
                VerificationVerdict::Inconclusive => "Could not finish the proof",
                VerificationVerdict::Verified => "All modeled checks passed",
            };
            lines.push((format!("{subject} · {engine}"), strong));
            if let Some(c) = r
                .properties
                .first()
                .filter(|c| c.harness_assertion && !c.description.is_empty())
            {
                lines.push((c.description.clone(), body));
            } else if r.verdict == VerificationVerdict::Inconclusive {
                lines.push((r.reason.clone(), muted));
            }
            lines.push((format!("Proof · {}", r.harness), muted));
            if let Some((name, _)) = r.inputs.iter().find(|(n, _)| n != &r.harness) {
                let more = if r.inputs.len() > 2 {
                    format!(" + {} more", r.inputs.len() - 2)
                } else {
                    String::new()
                };
                lines.push((format!("Code · {name}{more}"), muted));
            }
        }
    } else if let Some(harness) = &panel.harness {
        if panel.running_since.is_some() || panel.mission_since.is_some() {
            let subject = if panel.builtin { "swarm size" } else { harness };
            lines.push((format!("Checking {subject}"), strong));
            lines.push((format!("{} · saved code", panel.checker), muted));
        } else {
            lines.push(("Proof unavailable".into(), strong));
            lines.push((
                if panel.builtin {
                    "Review changed proof inputs"
                } else {
                    "Review saved inputs"
                }
                .into(),
                muted,
            ));
        }
    } else if !panel.enabled {
        lines.push(("Single-pane editor only".into(), heading));
    } else if panel.coverage.running_since.is_none() && !panel.coverage.unavailable {
        lines.push(("No matching property".into(), muted));
    }
    lines
}

pub(super) fn report(c: &WorkspaceCoverage, width: usize, theme: &Theme) -> Vec<Line<'static>> {
    let mut rows = Vec::new();
    let title = Style::default()
        .fg(theme.accent)
        .add_modifier(Modifier::BOLD);
    let body = Style::default().fg(theme.foreground);
    let mut add = |text: &str, style: Style| {
        rows.extend(
            crate::widgets::picker_utils::wrap_text(text, width.max(1))
                .into_iter()
                .map(|s| Line::styled(s, style)),
        );
    };
    if c.running_since.is_some() {
        add("Scanning saved workspace files…", title);
        return rows;
    }
    add("Workspace scan · saved snapshot", title);
    if c.unavailable {
        add("Nit could not scan the workspace.", body.fg(theme.warning));
        return rows;
    }
    add(
        &format!(
            "{} scanned · {} parsed",
            count(c.visited, "file", "files"),
            c.parsed
        ),
        body,
    );
    add(
        &format!(
            "{} · {} skipped",
            count(c.errors, "parser warning", "parser warnings"),
            c.skipped
        ),
        body,
    );
    add(
        &format!(
            "{} in {} · {} constant",
            count(c.guards, "condition", "conditions"),
            count(c.guard_files, "file", "files"),
            c.constant
        ),
        body,
    );
    if c.truncated {
        add(
            "Partial scan · a file, byte or condition limit was reached.",
            body.fg(theme.warning),
        );
    }
    if c.issues.is_empty() && c.guards == 0 {
        add("No supported conditions found.", body);
    }
    add("Parsing checks syntax. Nit checks each listed condition separately. A proof covers its named property.",body.fg(theme.muted));
    if !c.issues.is_empty() {
        add("", body);
        add("Files to review", title);
        if c.errors > 0 {
            add(
                "Tree-sitter could not parse some files. Your compiler may still accept them.",
                body.fg(theme.muted),
            );
        }
        for issue in &c.issues {
            add(issue, body);
        }
        let more = (c.errors + c.skipped).saturating_sub(c.issues.len());
        if more > 0 {
            add(&format!("{more} more files omitted"), body.fg(theme.muted));
        }
    }
    add("", body);
    rows
}
