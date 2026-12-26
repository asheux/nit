//! Separate the scope of each scan from the outcome of a specific proof.
use super::*;
use nit_core::verification::WorkspaceCoverage;
use std::borrow::Cow;
use unicode_width::UnicodeWidthChar;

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

fn scope_name(scope: &ScanScope) -> Cow<'_, str> {
    match scope {
        ScanScope::Watching => "Ready".into(),
        ScanScope::Agent(name) => format!("Reported by {name}").into(),
        ScanScope::Workspace => "Workspace".into(),
    }
}

// A report may stay visible across later turns with no eligible edits. Name
// its scope, including any unlisted paths, without claiming who wrote them.
pub(super) fn agent_path(c: &WorkspaceCoverage, width: usize, short_proof: bool) -> Option<String> {
    if !matches!(c.scope, ScanScope::Agent(_)) || c.unavailable || c.running_since.is_some() {
        return None;
    }
    // The full layout names a failing path in its warning. The compact
    // proof layout instead counts warnings, so prefer that path here.
    let failure = c
        .models
        .iter()
        .find(|m| m.verdict != VerificationVerdict::Verified);
    if !short_proof && failure.is_some() {
        return None;
    }
    let path = failure
        .or_else(|| c.models.first())
        .map(|m| &m.path)
        .or_else(|| c.paths.first())?;
    let more = match c.visited.saturating_sub(1) {
        0 => String::new(),
        n => format!(" +{n}"),
    };
    let file = path.rsplit(['/', '\\']).next().unwrap_or(path);
    for prefix in ["Last scan · ", "Last · ", ""] {
        let room = width.saturating_sub(prefix.width() + more.width());
        if path.width() <= room {
            return Some(format!("{prefix}{path}{more}"));
        }
    }
    for prefix in ["Last scan · ", "Last · ", ""] {
        let room = width.saturating_sub(prefix.width() + more.width());
        if file != path && file.width() + 2 <= room {
            return Some(format!("{prefix}…/{file}{more}"));
        }
    }
    // Even a long basename should reveal its distinguishing beginning.
    // Leave room for both the ellipsis and the omitted count on narrow panes.
    let prefix = if file == path { "" } else { "…/" };
    let room = width.saturating_sub(prefix.width() + more.width() + 1);
    if room < 4 {
        return None;
    }
    let mut left = room;
    let name: String = file
        .chars()
        .take_while(|ch| {
            let Some(rest) = left.checked_sub(ch.width().unwrap_or(0)) else {
                return false;
            };
            left = rest;
            true
        })
        .collect();
    Some(format!("{prefix}{name}…{more}"))
}

fn coverage(c: &WorkspaceCoverage, theme: &Theme) -> Vec<(String, Style)> {
    let body = Style::default().fg(theme.foreground);
    let muted = body.fg(theme.muted);
    let title = body.add_modifier(Modifier::BOLD);
    let warn = body.fg(theme.warning);
    let scope = scope_name(&c.scope);
    if c.unavailable {
        return vec![
            (scope.into_owned(), title),
            ("Scan unavailable".into(), warn),
        ];
    }
    if c.scope == ScanScope::Watching {
        return vec![
            ("Agents · automatic".into(), title),
            ("Workspace · on demand".into(), muted),
        ];
    }
    let files = count(c.visited, "file", "files");
    if c.running_since.is_some() {
        return vec![
            (scope.into_owned(), title),
            (format!("Scanning · {files}"), muted),
        ];
    }
    let mut lines = vec![
        (scope.into_owned(), title),
        (format!("{files} scanned"), body),
    ];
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
    if c.text_only > 0 || c.text_warnings > 0 {
        lines.push((
            format!(
                "{} text only · {} text warnings",
                c.text_only, c.text_warnings
            ),
            if c.text_warnings > 0 { warn } else { muted },
        ));
    }
    if !c.models.is_empty() {
        let problems = c.model_problems();
        let summary = (
            format!(
                "{} · {} passed",
                count(c.models.len(), "model", "models"),
                c.models.len() - problems
            ),
            if problems > 0 {
                warn
            } else {
                body.fg(theme.accent)
            },
        );
        if let Some(model) = c
            .models
            .iter()
            .find(|m| m.verdict != VerificationVerdict::Verified)
        {
            // Keep the reporter and model count visible in a two-line body.
            lines.insert(1, summary);
            lines.push((model.path.clone(), warn));
        } else {
            lines.push(summary);
        }
        lines.push(("Model only · no code comparison".into(), muted));
    }
    if c.guards > 0 {
        let guards = count(c.guards, "condition", "conditions");
        let files = count(c.guard_files, "file", "files");
        lines.push((format!("{guards} in {files}"), muted));
        if c.constant > 0 {
            lines.push((format!("{} constant in the model", c.constant), warn));
        } else {
            lines.push(("Both outcomes in the model".into(), body.fg(theme.accent)));
        }
    } else if c.parsed > 0 {
        lines.push((format!("{} parsed · syntax only", c.parsed), muted));
    }
    if c.unmodeled_conditions > 0 {
        lines.push((
            format!("{} unmodeled · w for locations", c.unmodeled_conditions),
            muted,
        ));
    }
    lines
}

// In a short pane a separate proof, its scan scope and the outcome must
// fit above the timeline. The report retains paths and individual issues.
pub(super) fn compact(
    panel: &VerificationPanel,
    theme: &Theme,
    strong: Style,
) -> Vec<(String, Style)> {
    let c = &panel.coverage;
    let muted = Style::default().fg(theme.muted);
    let mut rows = Vec::new();
    if let Some(harness) = &panel.harness {
        let subject = if panel.builtin { "Swarm size" } else { harness };
        rows.push((format!("Proof · {subject}"), strong));
    }
    if c.unavailable || c.running_since.is_some() || c.scope == ScanScope::Watching {
        rows.extend(coverage(c, theme));
        if panel.proof_waiting && c.scope == ScanScope::Watching {
            rows.rotate_left(1);
        }
        return rows;
    }
    let scope = scope_name(&c.scope);
    let files = count(c.visited, "file", "files");
    let mut parts = Vec::new();
    if matches!(c.scope, ScanScope::Agent(_)) {
        rows.push((scope.into_owned(), muted));
        parts.push(files);
    } else {
        rows.push((format!("{scope} · {files}"), muted));
    }
    if c.truncated {
        parts.push("Partial".into());
    }
    if c.constant > 0 {
        parts.push(format!("{} constant", c.constant));
    }
    let warnings = c.errors + c.skipped + c.text_warnings + c.model_problems();
    if !c.models.is_empty() {
        parts.push(count(c.models.len(), "model", "models"));
    }
    if warnings > 0 {
        parts.push(count(warnings, "warning", "warnings"));
    } else if c.constant == 0 && (c.models.is_empty() || c.guards > 0) {
        parts.push(if c.guards > 0 {
            count(c.guards, "condition", "conditions")
        } else if c.parsed > 0 {
            "Syntax only".into()
        } else if c.text_only > 0 {
            "Text only".into()
        } else {
            "No files checked".into()
        });
    }
    let tone = if c.truncated || warnings > 0 || c.constant > 0 {
        muted.fg(theme.warning)
    } else {
        muted
    };
    rows.push((parts.join(" · "), tone));
    rows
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
        if panel.observed_change && !panel.agent_only && panel.workspace_snapshot.is_none() {
            lines.push(("Inputs changed · author unknown".into(), muted));
        }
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
            lines.push(("Program reachability unchecked".into(), muted));
            if let Some(first) = r.properties.first() {
                lines.push((first.location.clone(), heading));
                if first.status == "FAILURE" || historical {
                    lines.push((first.description.clone(), strong));
                }
                for example in &first.witness {
                    lines.push((example.clone(), muted));
                }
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
                VerificationVerdict::Verified => "Harness passed",
            };
            lines.push((
                format!("{engine} · unwind {} · {subject}", r.unwind),
                strong,
            ));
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
    } else if let Some(harness) = panel.harness.as_ref().filter(|_| !panel.agent_only) {
        let subject = if panel.builtin { "swarm size" } else { harness };
        if panel.running_since.is_some() || panel.mission_since.is_some() {
            lines.push((format!("Checking {subject}"), strong));
            lines.push((format!("{} · saved code", panel.checker), muted));
        } else if panel.proof_waiting {
            lines.push((format!("Proof ready · {subject}"), strong));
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
    } else if panel.coverage.running_since.is_none()
        && !panel.coverage.unavailable
        && panel.coverage.parsed > 0
        && panel.coverage.models.is_empty()
        && panel.coverage.earlier_models.is_none()
    {
        let hint = if matches!(panel.coverage.scope, ScanScope::Agent(_)) {
            "No property in this scan"
        } else {
            "No matching property"
        };
        lines.push((hint.into(), muted));
    }
    lines
}

// The current file, any warnings and proof details have priority on small terminals.
pub(super) fn append_earlier_models(
    lines: &mut Vec<(String, Style)>,
    earlier: &nit_core::verification::EarlierAgentModels,
    width: usize,
    theme: &Theme,
) {
    let body = Style::default().fg(theme.foreground);
    let muted = body.fg(theme.muted);
    let heading = body.add_modifier(Modifier::BOLD);
    use VerificationVerdict::{Counterexample, Inconclusive, Verified};
    // Keep a failure visible even if another model in the same batch passed.
    if let Some(m) = earlier.models.iter().min_by_key(|m| match m.verdict {
        Counterexample => 0,
        Inconclusive => 1,
        Verified => 2,
    }) {
        let (result, color) = match m.verdict {
            Counterexample => ("Counterexample", theme.error),
            Inconclusive => ("Inconclusive", theme.warning),
            Verified => ("Passed", theme.accent),
        };
        let path = m.path.rsplit(['/', '\\']).next().unwrap_or(&m.path);
        let more = match earlier.models.len() {
            1 => String::new(),
            n => format!(" +{}", n - 1),
        };
        lines.push((format!("Earlier model · {result}"), heading.fg(color)));
        lines.push((format!("{path}{more}"), body));
        // Never truncate a bound or a counterexample in the middle of a value.
        if m.detail.width() <= width {
            lines.push((m.detail.clone(), body));
        }
        lines.push(("Saved definition only · w for details".into(), muted));
    }
}

fn model_rows(
    models: &[nit_core::verification::ModelEvidence],
    workspace: bool,
    mut add: impl FnMut(&str, Style),
    theme: &Theme,
) {
    let body = Style::default().fg(theme.foreground);
    use VerificationVerdict::{Counterexample, Inconclusive, Verified};
    // Bound per-frame wrapping while preserving the entire scan for JSON.
    const DISPLAY_LIMIT: usize = 32;
    let total = models.len();
    let problems = models.iter().filter(|m| m.verdict != Verified).count();
    let failures = models
        .iter()
        .filter(|m| m.verdict == Counterexample)
        .count();
    add(
        &format!(
            "{} · {} passed · {} · {} inconclusive",
            count(total, "model", "models"),
            total - problems,
            count(failures, "counterexample", "counterexamples"),
            problems - failures
        ),
        if problems > 0 {
            body.fg(theme.warning)
        } else {
            body
        },
    );
    if total > DISPLAY_LIMIT {
        let muted = body.fg(theme.muted);
        add(
            &format!(
                "Showing {DISPLAY_LIMIT} · {} omitted from view",
                total - DISPLAY_LIMIT
            ),
            muted,
        );
        if workspace {
            add(
                "List all results from a new scan with nit verify --workspace --json",
                muted,
            );
        }
    }
    let shown = [Counterexample, Inconclusive, Verified]
        .into_iter()
        .flat_map(|verdict| models.iter().filter(move |m| m.verdict == verdict))
        .take(DISPLAY_LIMIT);
    for m in shown {
        let style = if m.verdict == Verified {
            body
        } else {
            body.fg(theme.warning)
        };
        add(&m.path, style);
        add(&m.detail, style);
        for detail in &m.additional_details {
            add(detail, style);
        }
    }
}

pub(super) fn report(c: &WorkspaceCoverage, width: usize, theme: &Theme) -> Vec<Line<'static>> {
    let mut rows = Vec::new();
    let title = Style::default()
        .fg(theme.accent)
        .add_modifier(Modifier::BOLD);
    let body = Style::default().fg(theme.foreground);
    let mut add = |text: &str, style: Style| {
        rows.extend(
            crate::widgets::artifacts_popup::wrap_visual_line(text, width.max(1))
                .into_iter()
                .map(|s| Line::styled(s, style)),
        );
    };
    let scope = scope_name(&c.scope);
    if c.unavailable {
        add(&scope, title);
        add("Scan unavailable.", body.fg(theme.warning));
        return rows;
    }
    if c.running_since.is_some() {
        add(&scope, title);
        add("Checking saved files…", body);
        return rows;
    }
    add(&format!("{scope} · saved snapshot"), title);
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
            "{} · {}",
            count(c.errors, "parser warning", "parser warnings"),
            count(c.skipped, "skipped file", "skipped files")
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
            "Partial scan · a file, byte, condition or time limit was reached.",
            body.fg(theme.warning),
        );
    }
    if !c.models.is_empty() {
        add("State models · saved definitions only", title);
        model_rows(&c.models, c.scope == ScanScope::Workspace, &mut add, theme);
    }
    if !c.languages.is_empty() {
        add(
            "Language · files parsed · conditions · constant · unmodeled",
            title,
        );
        for (name, info) in &c.languages {
            let tone = if info.constant > 0 {
                body.fg(theme.warning)
            } else {
                body
            };
            add(
                &format!(
                    "{name} · {} · {} · {} · {}",
                    info.parsed, info.conditions, info.constant, info.unmodeled_conditions
                ),
                tone,
            );
        }
    }
    if c.text_only + c.text_warnings > 0 {
        add(
            &format!(
                "{} text only · {} text warnings",
                c.text_only, c.text_warnings
            ),
            title,
        );
        add(
            "Text checks flag conflict markers and Unicode direction controls.",
            body.fg(theme.muted),
        );
    }
    if matches!(c.scope, ScanScope::Agent(_)) && !c.paths.is_empty() {
        add("Reported paths", title);
        for path in &c.paths {
            add(path, body);
        }
        let more = c.visited.saturating_sub(c.paths.len());
        if more > 0 {
            add(&format!("{more} more paths omitted"), body.fg(theme.muted));
        }
    }
    if c.unmodeled_conditions > 0 {
        add(
            &format!(
                "Unmodeled conditions · showing {} of {}",
                c.unmodeled_locations.len(),
                c.unmodeled_conditions
            ),
            title,
        );
        add(
            "These conditions received no result. Their files parsed successfully.",
            body.fg(theme.muted),
        );
        for location in &c.unmodeled_locations {
            add(location, body);
        }
    } else if c.parsed > 0 && c.guards == 0 {
        add("No supported conditions found.", body);
    }
    if matches!(c.scope, ScanScope::Agent(_)) {
        add(
            "This scan covers reported files. See chat or the terminal for separate CLI checks.",
            body.fg(theme.muted),
        );
    } else {
        add("Parsing checks syntax. Nit checks each listed condition separately. A proof covers its named property.", body.fg(theme.muted));
    }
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
        let more = (c.errors + c.skipped + c.text_warnings).saturating_sub(c.issues.len());
        if more > 0 {
            add(&format!("{more} more files omitted"), body.fg(theme.muted));
        }
    }
    if let Some(earlier) = &c.earlier_models {
        add("", body);
        add("Earlier model check · saved definitions only", title);
        add(
            &format!("Reported by {} · not rechecked in this scan", earlier.agent),
            body.fg(theme.muted),
        );
        model_rows(&earlier.models, false, &mut add, theme);
    }
    add("", body);
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use nit_core::verification::ModelEvidence;
    use VerificationVerdict::{Counterexample, Inconclusive, Verified};

    fn sample(n: usize) -> WorkspaceCoverage {
        WorkspaceCoverage {
            scope: ScanScope::Workspace,
            visited: n,
            models: (0..n)
                .map(|i| ModelEvidence {
                    path: format!("case-{i}.nit-model.json"),
                    digest: String::new(),
                    verdict: Verified,
                    detail: format!("detail-{i}"),
                    additional_details: Vec::new(),
                    failed_properties: Vec::new(),
                    progress_bound: None,
                })
                .collect(),
            ..Default::default()
        }
    }

    fn text(c: &WorkspaceCoverage) -> String {
        report(c, 100, &Theme::default())
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn report_separates_unmodeled_conditions_from_file_skips() {
        let mut c = sample(0);
        c.visited = 2;
        c.parsed = 1;
        c.skipped = 1;
        c.guards = 1;
        c.guard_files = 1;
        c.unmodeled_conditions = 40;
        c.unmodeled_locations = (1..=32).map(|i| format!("route.c:{i}")).collect();
        for scope in [ScanScope::Workspace, ScanScope::Agent("Rowan".into())] {
            c.scope = scope;
            let rows = text(&c);
            assert!(rows.contains("1 skipped file"));
            assert!(rows.contains("1 condition in 1 file"));
            assert!(rows.contains("Unmodeled conditions · showing 32 of 40"));
            assert!(rows.contains("route.c:32"));
            assert!(!rows.contains("Partial scan"));
        }
    }

    #[test]
    fn agent_path_fits_narrow_columns_and_counts_unlisted_paths() {
        let mut c = sample(0);
        c.scope = ScanScope::Agent("Codex".into());
        assert_eq!(agent_path(&c, 60, false), None);
        c.visited = 35;
        c.paths = vec!["very/deep/tree/海図.rs".into(), "notes.py".into()];
        assert_eq!(
            agent_path(&c, 50, false).unwrap(),
            "Last scan · very/deep/tree/海図.rs +34"
        );
        assert_eq!(agent_path(&c, 13, false).unwrap(), "…/海図.rs +34");
        for width in 0..60 {
            if let Some(label) = agent_path(&c, width, false) {
                assert!(label.width() <= width, "{width} {label}");
                assert!(label.ends_with(" +34"));
            }
        }
        c.running_since = Some(std::time::Instant::now());
        assert_eq!(agent_path(&c, 60, false), None);
        c.running_since = None;
        c.unavailable = true;
        assert_eq!(agent_path(&c, 60, false), None);
        c.unavailable = false;
        c.scope = ScanScope::Workspace;
        assert_eq!(agent_path(&c, 60, false), None);
    }

    #[test]
    fn model_preview_preserves_distinct_spaces_and_wide_suffixes() {
        use unicode_width::UnicodeWidthStr;
        let mut c = sample(1);
        let m = &mut c.models[0];
        m.verdict = Counterexample;
        m.detail = r#"Public outputs differ · initial state · "room  A" vs "room A""#.into();
        m.additional_details = vec![format!(" {}界A vs {}界B", "a".repeat(31), "界".repeat(20))];
        let expected = format!("{}{}{}", m.path, m.detail, m.additional_details[0]);
        for width in [2, 7, 16, 32, 64, 120] {
            let rows: Vec<_> = report(&c, width, &Theme::default())
                .iter()
                .map(ToString::to_string)
                .collect();
            assert!(
                rows.iter().all(|line| line.width() <= width),
                "{width}: {rows:?}"
            );
            assert!(rows.concat().contains(&expected), "{width}: {rows:?}");
        }
    }

    #[test]
    fn model_display_limit_preserves_totals_and_prioritizes_late_findings() {
        let mut c = sample(4096);
        c.models[4094].verdict = Inconclusive;
        c.models[4095].verdict = Counterexample;
        let rows = text(&c);
        assert!(rows.contains("4096 models · 4094 passed · 1 counterexample · 1 inconclusive"));
        assert!(rows.contains("Showing 32 · 4064 omitted from view"));
        assert!(rows.contains("nit verify --workspace --json"));
        assert!(!rows.contains("Partial scan"));
        assert_eq!(rows.matches(".nit-model.json").count(), 32);
        assert_eq!(rows.matches("detail-").count(), 32);
        assert!(rows.contains(concat!(
            "case-4095.nit-model.json\ndetail-4095\n",
            "case-4094.nit-model.json\ndetail-4094\n",
            "case-0.nit-model.json"
        )));
        assert_eq!(c.models.len(), 4096);
        assert_eq!(c.models[0].verdict, Verified);
    }

    #[test]
    fn scan_and_display_limits_are_independent_and_agent_scope_has_no_workspace_hint() {
        let mut c = sample(32);
        let rows = text(&c);
        assert_eq!(rows.matches(".nit-model.json").count(), 32);
        assert!(!rows.contains("omitted"));
        assert!(!rows.contains("--workspace"));
        c = sample(33);
        c.scope = ScanScope::Agent("Codex".into());
        c.truncated = true;
        for m in &mut c.models {
            m.verdict = Inconclusive;
        }
        c.models[32].verdict = Counterexample;
        let rows = text(&c);
        assert!(rows.contains("Partial scan"));
        assert!(rows.contains("Showing 32 · 1 omitted from view"));
        assert!(rows.contains("case-32.nit-model.json"));
        assert!(!rows.contains("case-31.nit-model.json"));
        assert!(!rows.contains("--workspace"));
    }
}
