use std::collections::HashSet;

use super::{
    task_directory, SwarmArtifactCommand, SwarmArtifactDiff, SwarmArtifactFile,
    SwarmArtifactFinding, SwarmArtifactRisk, SwarmRun, SwarmTask, SwarmTaskArtifacts,
};

pub(super) fn dependency_payload_text(
    run: &SwarmRun,
    task: &SwarmTask,
    full: bool,
) -> (String, super::types::HandoffMode) {
    use super::types::HandoffMode;
    if !full {
        if let Some(summary) = task_artifacts_summary_for_prompt(task, &run.mission_id) {
            return (summary, HandoffMode::Summary);
        }
    }
    match &task.output {
        Some(output) => (
            super::task_mail::ordinary(output).into_owned(),
            HandoffMode::Full,
        ),
        None => ("(no output)".into(), HandoffMode::Omitted),
    }
}

pub(super) fn task_artifacts_summary_for_prompt(
    task: &SwarmTask,
    mission_id: &str,
) -> Option<String> {
    let artifacts = task.parsed_artifacts.as_ref()?;
    if artifacts.is_empty() {
        return None;
    }

    let mut lines = Vec::new();
    if let Some(summary) = artifacts
        .summary
        .as_deref()
        .map(str::trim)
        .filter(|summary| !summary.is_empty())
    {
        lines.push(format!("summary: {summary}"));
    }
    if !artifacts.files.is_empty() {
        let files = artifacts
            .files
            .iter()
            .map(|entry| match entry.notes.as_deref().map(str::trim) {
                Some(notes) if !notes.is_empty() => format!("{} ({notes})", entry.path),
                _ => entry.path.clone(),
            })
            .collect::<Vec<_>>()
            .join("; ");
        lines.push(format!("files: {files}"));
    }
    if !artifacts.diffs.is_empty() {
        let diffs = artifacts
            .diffs
            .iter()
            .map(|entry| match entry.path.as_deref().map(str::trim) {
                Some(path) if !path.is_empty() => format!("{path}: {}", entry.summary),
                _ => entry.summary.clone(),
            })
            .collect::<Vec<_>>()
            .join("; ");
        lines.push(format!("diffs: {diffs}"));
    }
    if !artifacts.commands.is_empty() {
        let commands = artifacts
            .commands
            .iter()
            .map(|entry| match entry.purpose.as_deref().map(str::trim) {
                Some(purpose) if !purpose.is_empty() => format!("{} ({purpose})", entry.cmd),
                _ => entry.cmd.clone(),
            })
            .collect::<Vec<_>>()
            .join("; ");
        lines.push(format!("commands: {commands}"));
    }
    if !artifacts.risks.is_empty() {
        let risks = artifacts
            .risks
            .iter()
            .map(|entry| {
                let prefix = entry
                    .level
                    .as_deref()
                    .map(str::trim)
                    .filter(|level| !level.is_empty())
                    .map(|level| format!("{level}: "))
                    .unwrap_or_default();
                let mitigation = entry
                    .mitigation
                    .as_deref()
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                    .map(|text| format!(" (mitigation: {text})"))
                    .unwrap_or_default();
                format!("{prefix}{}{}", entry.item, mitigation)
            })
            .collect::<Vec<_>>()
            .join("; ");
        lines.push(format!("risks: {risks}"));
    }
    if !artifacts.notes.is_empty() {
        lines.push(format!("notes: {}", artifacts.notes.join("; ")));
    }
    lines.push(format!(
        "artifact_path: .nit/swarm/{mission_id}/tasks/{}/artifacts.json",
        task_directory(&task.id)
    ));
    Some(lines.join("\n"))
}

pub(super) fn parse_task_artifacts(task_id: &str, message: &str) -> Option<SwarmTaskArtifacts> {
    parse_report(task_id, message).0
}

/// Rechecks require evidence and an explicit empty findings list in the
/// same signed task report. Ordinary handoffs can still use legacy formats.
pub(super) fn parse_report(task_id: &str, message: &str) -> (Option<SwarmTaskArtifacts>, bool) {
    let mut confirmed = false;
    let mut unresolved = false;
    let mut merged = SwarmTaskArtifacts::default();
    let ordinary = super::task_mail::ordinary(message);
    let mut rest = ordinary.as_ref();
    while let Some(start) = rest.find('{') {
        // Decode one whole object, including quoted braces and nested fields.
        // A reply may mix fenced and plain handoffs with ordinary prose.
        let candidate = &rest[start..];
        let mut values =
            serde_json::Deserializer::from_str(candidate).into_iter::<serde_json::Value>();
        let Some(Ok(value)) = values.next() else {
            rest = &candidate[1..];
            continue;
        };
        let prefix = &rest[..start];
        rest = &candidate[values.byte_offset()..];
        if let Some(parsed) = parse_task_artifacts_value(task_id, &value, prefix) {
            if let Some(items) = value.get("artifacts").unwrap_or(&value).get("findings") {
                let empty = items.as_array().is_some_and(Vec::is_empty);
                // A command describes what to run, and the prompt itself
                // includes a sample summary. Neither records what happened.
                unresolved |= !empty;
                confirmed |= empty
                    && !parsed.notes.is_empty()
                    && typed_artifacts(&value)
                    && value["version"].as_u64() == Some(1)
                    && value["task_id"].as_str() == Some(task_id)
                    && value["artifacts"].is_object();
            }
            merge_task_artifacts(&mut merged, parsed);
        }
    }
    (
        (!merged.is_empty()).then_some(merged),
        confirmed && !unresolved,
    )
}

fn typed_artifacts(value: &serde_json::Value) -> bool {
    value
        .get("type")
        .and_then(|value| value.as_str())
        .is_some_and(|value| value.eq_ignore_ascii_case("swarm_artifacts"))
}

// Mail must recognize the same envelope before validating its contents.
// A wrong owner, version or body cannot turn a private note into shared prose.
pub(super) fn artifact_envelope<'a>(
    value: &'a serde_json::Value,
    prefix: &str,
) -> Option<&'a serde_json::Map<String, serde_json::Value>> {
    let object = value.as_object()?;
    // Only JSON fences support legacy handoffs without a type. Inline
    // examples with an unrelated "artifacts" field are not file claims.
    if !typed_artifacts(value) {
        let opener = prefix.trim_end().lines().next_back()?;
        if !super::json::opens_json_fence(opener) || !object.contains_key("artifacts") {
            return None;
        }
    }
    Some(object)
}

fn parse_task_artifacts_value(
    task_id: &str,
    value: &serde_json::Value,
    prefix: &str,
) -> Option<SwarmTaskArtifacts> {
    let object = artifact_envelope(value, prefix)?;
    let source_obj = object.get("artifacts").unwrap_or(value).as_object()?;
    // Legacy handoffs can omit metadata. Explicit values must still
    // identify this task and protocol before their findings can trigger edits.
    if (object.contains_key("type") && !typed_artifacts(value))
        || object.get("version").is_some_and(|v| v.as_u64() != Some(1))
        || object
            .get("task_id")
            .is_some_and(|id| id.as_str().map(str::trim) != Some(task_id))
    {
        return None;
    }

    let mut parsed = SwarmTaskArtifacts {
        summary: object
            .get("summary")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|summary| !summary.is_empty())
            .map(ToString::to_string),
        ..SwarmTaskArtifacts::default()
    };

    parsed.files = parse_artifact_files(source_obj.get("files"));
    parsed.diffs = parse_artifact_diffs(source_obj.get("diffs"));
    parsed.commands = parse_artifact_commands(source_obj.get("commands"));
    parsed.risks = parse_artifact_risks(source_obj.get("risks"));
    parsed.notes = parse_artifact_notes(source_obj.get("notes"));
    parsed.findings = parse_artifact_findings(source_obj.get("findings"));

    // Even a malformed findings list counts against a clean recheck.
    // The merged report still discards empty artifacts for ordinary tasks.
    Some(parsed)
}

fn parse_artifact_files(value: Option<&serde_json::Value>) -> Vec<SwarmArtifactFile> {
    let Some(items) = value.and_then(|value| value.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items.iter() {
        if let Some(path) = item.as_str().map(str::trim).filter(|path| !path.is_empty()) {
            out.push(SwarmArtifactFile {
                path: path.to_string(),
                notes: None,
            });
            continue;
        }
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(path) = obj
            .get("path")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|path| !path.is_empty())
        else {
            continue;
        };
        let notes = obj
            .get("notes")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|notes| !notes.is_empty())
            .map(ToString::to_string);
        out.push(SwarmArtifactFile {
            path: path.to_string(),
            notes,
        });
    }
    out
}

fn parse_artifact_diffs(value: Option<&serde_json::Value>) -> Vec<SwarmArtifactDiff> {
    let Some(items) = value.and_then(|value| value.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items.iter() {
        if let Some(summary) = item
            .as_str()
            .map(str::trim)
            .filter(|summary| !summary.is_empty())
        {
            out.push(SwarmArtifactDiff {
                path: None,
                summary: summary.to_string(),
            });
            continue;
        }
        let Some(obj) = item.as_object() else {
            continue;
        };
        let summary = obj
            .get("summary")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|summary| !summary.is_empty());
        let path = obj
            .get("path")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|path| !path.is_empty())
            .map(ToString::to_string);
        let summary = summary.map(ToString::to_string).or_else(|| path.clone());
        let Some(summary) = summary else {
            continue;
        };
        out.push(SwarmArtifactDiff { path, summary });
    }
    out
}

fn parse_artifact_commands(value: Option<&serde_json::Value>) -> Vec<SwarmArtifactCommand> {
    let Some(items) = value.and_then(|value| value.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items.iter() {
        if let Some(cmd) = item.as_str().map(str::trim).filter(|cmd| !cmd.is_empty()) {
            out.push(SwarmArtifactCommand {
                cmd: cmd.to_string(),
                purpose: None,
            });
            continue;
        }
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(cmd) = obj
            .get("cmd")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|cmd| !cmd.is_empty())
        else {
            continue;
        };
        let purpose = obj
            .get("purpose")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|purpose| !purpose.is_empty())
            .map(ToString::to_string);
        out.push(SwarmArtifactCommand {
            cmd: cmd.to_string(),
            purpose,
        });
    }
    out
}

fn parse_artifact_risks(value: Option<&serde_json::Value>) -> Vec<SwarmArtifactRisk> {
    let Some(items) = value.and_then(|value| value.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items.iter() {
        if let Some(item_text) = item
            .as_str()
            .map(str::trim)
            .filter(|item_text| !item_text.is_empty())
        {
            out.push(SwarmArtifactRisk {
                level: None,
                item: item_text.to_string(),
                mitigation: None,
            });
            continue;
        }
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(item_text) = obj
            .get("item")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|item_text| !item_text.is_empty())
        else {
            continue;
        };
        let level = obj
            .get("level")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|level| !level.is_empty())
            .map(ToString::to_string);
        let mitigation = obj
            .get("mitigation")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|mitigation| !mitigation.is_empty())
            .map(ToString::to_string);
        out.push(SwarmArtifactRisk {
            level,
            item: item_text.to_string(),
            mitigation,
        });
    }
    out
}

fn parse_artifact_findings(value: Option<&serde_json::Value>) -> Vec<SwarmArtifactFinding> {
    let Some(items) = value.and_then(|value| value.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items.iter() {
        let Some(obj) = item.as_object() else {
            // Bare strings aren't useful as findings — without a file we
            // can't scope the retry. Skip silently.
            continue;
        };
        let Some(file) = obj
            .get("file")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|file| !file.is_empty())
        else {
            continue;
        };
        let Some(issue) = obj
            .get("issue")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|issue| !issue.is_empty())
        else {
            continue;
        };
        let line = obj
            .get("line")
            .and_then(|value| value.as_u64())
            .and_then(|n| u32::try_from(n).ok());
        let severity = obj
            .get("severity")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|severity| !severity.is_empty())
            .map(ToString::to_string);
        let category = obj
            .get("category")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|category| !category.is_empty())
            .map(|c| c.to_ascii_lowercase());
        let suggestion = obj
            .get("suggestion")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|suggestion| !suggestion.is_empty())
            .map(ToString::to_string);
        out.push(SwarmArtifactFinding {
            file: file.to_string(),
            line,
            severity,
            issue: issue.to_string(),
            category,
            suggestion,
        });
    }
    out
}

fn parse_artifact_notes(value: Option<&serde_json::Value>) -> Vec<String> {
    let Some(items) = value.and_then(|value| value.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items.iter() {
        if let Some(note) = item.as_str().map(str::trim).filter(|note| !note.is_empty()) {
            out.push(note.to_string());
            continue;
        }
        let Some(obj) = item.as_object() else {
            continue;
        };
        if let Some(note) = obj
            .get("note")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|note| !note.is_empty())
        {
            out.push(note.to_string());
        }
    }
    out
}

pub(super) fn merge_task_artifacts(dst: &mut SwarmTaskArtifacts, src: SwarmTaskArtifacts) {
    if let Some(summary) = src
        .summary
        .as_deref()
        .map(str::trim)
        .filter(|summary| !summary.is_empty())
    {
        dst.summary = Some(summary.to_string());
    }

    // Preserve distinct paths on case-sensitive filesystems.
    dedup_extend(&mut dst.files, src.files, |entry| entry.path.clone());

    let diff_key = |entry: &SwarmArtifactDiff| {
        format!(
            "{}|{}",
            entry
                .path
                .as_deref()
                .unwrap_or_default()
                .to_ascii_lowercase(),
            entry.summary.to_ascii_lowercase()
        )
    };
    let mut seen_diffs = dst.diffs.iter().map(diff_key).collect::<HashSet<_>>();
    for entry in src.diffs {
        let key = diff_key(&entry);
        if key == "|" || !seen_diffs.insert(key) {
            continue;
        }
        dst.diffs.push(entry);
    }

    dedup_extend(&mut dst.commands, src.commands, |entry| {
        entry.cmd.to_ascii_lowercase()
    });
    dedup_extend(&mut dst.risks, src.risks, |entry| {
        entry.item.to_ascii_lowercase()
    });
    dedup_extend(&mut dst.notes, src.notes, |note| note.to_ascii_lowercase());
    // Findings dedup on file+line+issue so two verifier blocks pointing
    // at the same site don't generate two retry tasks for one fix.
    dedup_extend(&mut dst.findings, src.findings, |finding| {
        format!(
            "{}|{}|{}",
            finding.file,
            finding.line.map(|n| n.to_string()).unwrap_or_default(),
            finding.issue.to_ascii_lowercase()
        )
    });
}

fn dedup_extend<T>(dst: &mut Vec<T>, src: Vec<T>, key: impl Fn(&T) -> String) {
    let mut seen: HashSet<String> = dst.iter().map(&key).collect();
    for item in src {
        let k = key(&item);
        if k.is_empty() || !seen.insert(k) {
            continue;
        }
        dst.push(item);
    }
}
