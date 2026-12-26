//! Prompt references only. Never load files, artifact bodies or provider output
//! while building completions on the input/render path.
use std::{
    collections::HashSet,
    path::{Component, Path},
};

use nit_core::{AppState, FileTreeKind, VerificationVerdict};

use super::{Choice, Kind, Scope};

pub(super) fn collect(state: &AppState, scope: &Scope<'_>, out: &mut Vec<Choice>) {
    if !matches!(scope.kind, Kind::At | Kind::Inline) {
        return;
    }
    // A pane may have switched to an entirely different repository. Session
    // diagnostics and verification results have no pane identity.
    if scope.root == state.workspace_root {
        files(state, scope, out);
        if scope.pane.is_none() {
            findings(state, out);
        }
    }
    artifacts(state, scope, out);
    tools(state, out);
}

fn relative<'a>(path: &'a Path, root: &Path) -> Option<&'a str> {
    // A Windows path can be rooted on the current drive without a drive
    // prefix. Strip only the matching workspace root in either form.
    let path = if path.has_root() {
        path.strip_prefix(root).ok()?
    } else {
        path
    };
    let name = path.to_str()?;
    (!name.is_empty()
        && name.len() <= 512
        && !name.contains(['`', '\u{2028}', '\u{2029}'])
        && !name.chars().any(char::is_control)
        && path
            .components()
            .all(|part| matches!(part, Component::Normal(_))))
    .then_some(name)
}

fn files(state: &AppState, scope: &Scope<'_>, out: &mut Vec<Choice>) {
    let review = &state.change_review;
    let changed = !review.files.is_empty()
        && (review.root.as_os_str().is_empty() || review.root == scope.root);
    if changed {
        out.push(
            Choice::new(
                "Git",
                "Changes",
                format!("{} files in review", review.files.len()),
                "the current Git changes (staged and unstaged) ",
            )
            .aliases("git diff status review changes"),
        );
    }
    // Prefer open buffers over duplicate tree rows. Bound work per source
    // even if a large tree contains many duplicates or invalid paths.
    let mut seen = HashSet::new();
    let mut add = |path: &Path, detail: &str, aliases: &str| {
        let Some(name) = relative(path, scope.root) else {
            return;
        };
        if seen.insert(name.to_owned()) {
            out.push(Choice::new("File", name, detail, format!("`{name}` ")).aliases(aliases));
        }
    };
    for id in std::iter::once(state.active_editor_buffer_id).chain(0..state.buffers.len().min(64)) {
        if id == state.notes_buffer_id {
            continue;
        }
        let Some(buffer) = state.buffers.get(id) else {
            continue;
        };
        if let Some(path) = buffer.path() {
            let detail = if buffer.is_dirty() {
                "Open buffer · unsaved edits excluded"
            } else if id == state.active_editor_buffer_id {
                "Active editor"
            } else {
                "Open buffer"
            };
            add(path, detail, "file buffer editor open");
        }
    }
    if changed {
        for file in review.files.iter().take(128) {
            add(&file.path, "Git change", "file git diff changed");
        }
    }
    for row in state.file_tree.rows.iter().take(256) {
        if row.kind == FileTreeKind::File {
            add(&row.path, "Workspace tree", "file tree");
        }
    }
    for result in state.fuzzy_search.file_results.iter().take(128) {
        add(&result.abs_path, "File search", "file search");
    }
    for path in state.verification.coverage.paths.iter().take(128) {
        add(Path::new(path), "Verification scan", "file scan");
    }
}

// IDs and source tags only. Titles, links, messages and command output can
// contain arbitrary provider text, credentials or terminal control sequences.
fn tag(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 96
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.:#".contains(&c))
}

fn artifacts(state: &AppState, scope: &Scope<'_>, out: &mut Vec<Choice>) {
    let mut add = |kind: &str, id: &str, mission: Option<&str>, owner: Option<&str>| {
        let relevant = if let Some(selected) = scope.mission {
            mission == Some(selected)
        } else if let Some(pane) = scope.pane {
            mission == Some(&pane.chat_mission_id)
                || mission.is_some_and(|m| pane.mission_ids.iter().rev().take(64).any(|id| id == m))
        } else {
            scope.agent.is_none() || owner == scope.agent
        };
        if relevant && tag(id) {
            let label = format!("{kind} {id}");
            out.push(
                Choice::new(
                    "Artifact",
                    &label,
                    owner.filter(|id| tag(id)).unwrap_or("Session artifact"),
                    format!("{kind} `{id}` "),
                )
                .aliases("artifact review"),
            );
        }
    };
    for patch in state.agents.patches.iter().rev().take(32) {
        add(
            "Patch",
            &patch.id,
            patch.mission_id.as_deref(),
            Some(&patch.agent_id),
        );
    }
    for item in state.agents.evidence.iter().rev().take(32) {
        add(
            "Evidence",
            &item.id,
            item.mission_id.as_deref(),
            item.agent_id.as_deref(),
        );
    }
}

fn findings(state: &AppState, out: &mut Vec<Choice>) {
    let panel = &state.verification;
    if let Some(record) = panel.history.get(panel.index()) {
        let label = format!("Verification #{} · {:?}", record.id, record.verdict);
        out.push(
            Choice::new(
                "Verify",
                &label,
                "Recorded checker result",
                format!("verification record #{} ({:?}) ", record.id, record.verdict),
            )
            .aliases("verify proof history"),
        );
    }
    for model in panel
        .coverage
        .models
        .iter()
        .take(128)
        .filter(|m| m.verdict != VerificationVerdict::Verified)
        .take(16)
    {
        let Some(path) = relative(Path::new(&model.path), &state.workspace_root) else {
            continue;
        };
        out.push(
            Choice::new(
                "Verify",
                path,
                format!("{:?}", model.verdict),
                format!("the {:?} verification result for `{path}` ", model.verdict),
            )
            .aliases("verify finding model"),
        );
    }
    let mut seen = HashSet::new();
    for event in state.agents.diag_events.iter().rev().take(32) {
        let severity = event.severity.label();
        if tag(&event.source) && seen.insert((&event.source, severity)) {
            out.push(
                Choice::new(
                    "Diagnostic",
                    &event.source,
                    severity,
                    format!("the latest {severity} diagnostic from `{}` ", event.source),
                )
                .aliases("diagnostics logs"),
            );
        }
    }
}

fn tools(state: &AppState, out: &mut Vec<Choice>) {
    for skill in nit_core::skills::definitions() {
        out.push(
            Choice::new(
                "Skill",
                skill.name,
                skill.title,
                format!("the `{}` NitSkill ", skill.name),
            )
            .aliases(format!("skill skills {} {}", skill.group, skill.summary)),
        );
    }
    // Use the server's actual catalog. A bus connection alone cannot tell us
    // whether the selected backend has a given MCP tool enabled.
    for (name, description, _) in catalog() {
        out.push(
            Choice::new(
                "MCP",
                name,
                description,
                format!("the `{name}` MCP tool if available "),
            )
            .aliases("tools mcp")
            .badge(format!("Bus {}", state.agents.mcp.state.label())),
        );
    }
}

fn catalog() -> impl Iterator<Item = (&'static str, &'static str, &'static serde_json::Value)> {
    nit_mcp::tool_catalog().iter().filter_map(|tool| {
        Some((
            tool["name"].as_str()?,
            tool["description"].as_str()?,
            &tool["inputSchema"],
        ))
    })
}

pub(super) fn tool_commands(out: &mut Vec<Choice>) {
    for (name, description, _) in catalog() {
        out.push(Choice::new("MCP", name, description, format!("/tools {name} ")).badge("Local"));
    }
}

/// Handle malformed lookups locally too, so a typo in a tool name never
/// turns a catalog request into a provider prompt.
pub(crate) fn tools_reply(state: &AppState, raw: &str) -> Option<String> {
    let mut words = raw.split_whitespace();
    if words.next()? != "/tools" {
        return None;
    }
    let mut lines = vec![format!(
        "Local Nit MCP catalog · Bus {} · No tools invoked",
        state.agents.mcp.state.label()
    )];
    if let Some(query) = words.next() {
        if words.next().is_some() {
            lines.push("Use /tools or /tools NAME to inspect a tool.".into());
        } else if let Some((name, description, schema)) =
            catalog().find(|(name, _, _)| *name == query)
        {
            lines.push(format!("{name} — {description}"));
            let required = schema["required"].as_array();
            for (key, param) in schema["properties"].as_object().into_iter().flatten() {
                let presence =
                    if required.is_some_and(|keys| keys.iter().any(|k| k.as_str() == Some(key))) {
                        "required"
                    } else {
                        "optional"
                    };
                let kind = param["type"].as_str().unwrap_or("JSON");
                let mut line = format!("- {key} ({presence}, {kind})");
                if let Some(detail) = param["description"].as_str() {
                    line.push_str(" — ");
                    line.push_str(detail);
                }
                if let Some(values) = param["enum"].as_array() {
                    let names = values.iter().filter_map(|v| v.as_str()).collect::<Vec<_>>();
                    line.push_str(&format!(" [{}]", names.join(", ")));
                }
                if let Some(min) = param["minimum"].as_u64() {
                    line.push_str(&format!(" ≥ {min}"));
                }
                lines.push(line);
            }
        } else {
            lines.push("Unknown tool. Use /tools to list the local catalog.".into());
        }
    } else {
        lines.extend(catalog().map(|(name, description, _)| format!("- {name} — {description}")));
        lines.push(
            "Use /tools NAME to inspect parameters. Availability depends on the selected backend."
                .into(),
        );
    }
    Some(lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use nit_core::{
        state::ChangedFile, AgentAlertSeverity, AgentDiagnosticEvent, Buffer, EvidenceItem,
    };

    fn state() -> AppState {
        AppState::new(
            "/work".into(),
            Buffer::from_str("main", "private", Some("/work/src/main file.rs".into())),
            Buffer::empty("notes", Some("/work/notes".into())),
        )
    }

    #[test]
    fn local_catalog_commands_match_the_server_and_hide_connection_details() {
        let mut state = state();
        state.agents.mcp.endpoint = "private".into();
        state.agents.mcp.last_error = Some("private".into());
        state.agents.mcp.state = nit_core::McpConnectionState::Error;
        let reply = tools_reply(&state, "  /tools  ").unwrap();
        assert!(reply.contains("Local Nit MCP catalog") && reply.contains("Bus ERROR"));
        assert!(!reply.contains("private"));
        let mut choices = vec![];
        tool_commands(&mut choices);
        assert_eq!(choices.len(), nit_mcp::tool_catalog().len());
        for choice in choices {
            assert_eq!(choice.group, "MCP");
            assert_eq!(choice.insert, format!("/tools {} ", choice.label));
            assert!(reply.contains(&choice.label));
            let detail = tools_reply(&state, &choice.insert).unwrap();
            assert!(detail.contains(&choice.detail));
        }
    }

    #[test]
    fn local_lookup_describes_parameters_and_consumes_bad_arguments() {
        let state = state();
        let signal = tools_reply(&state, "/tools emit_signal").unwrap();
        assert!(signal.contains("kind (required, string)") && signal.contains("warning"));
        assert!(signal.contains("payload (optional, JSON)"));
        assert!(signal.contains("strength (optional, number)"));
        assert!(tools_reply(&state, "/tools nit_skill")
            .unwrap()
            .contains("name (optional, string)"));
        assert!(tools_reply(&state, "/tools missing")
            .unwrap()
            .contains("Unknown tool"));
        let invalid = tools_reply(&state, "/tools assert_claim private").unwrap();
        assert!(invalid.contains("Use /tools") && !invalid.contains("private"));
        assert_eq!(tools_reply(&state, "/toolset"), None);
        assert_eq!(tools_reply(&state, "describe /tools"), None);
    }

    fn scope() -> Scope<'static> {
        Scope {
            kind: Kind::Inline,
            root: Path::new("/work"),
            pane: None,
            mission: None,
            agent: None,
            query: "",
            swarm: None,
        }
    }

    #[test]
    fn rooted_paths_must_share_the_workspace_prefix() {
        let root = Path::new("/work");
        assert_eq!(
            relative(Path::new("/work/src/main.rs"), root),
            Some("src/main.rs")
        );
        for other in ["/workspace/main.rs", "/work/../private", "/elsewhere/file"] {
            assert_eq!(relative(Path::new(other), root), None);
        }
    }

    #[test]
    fn files_are_local_unique_references_only() {
        let mut state = state();
        for path in [
            "src/main file.rs",
            "lib.rs",
            "/outside/file",
            "../outside",
            "file\n/abort",
        ] {
            state.change_review.files.push(ChangedFile {
                path: path.into(),
                index: ' ',
                worktree: 'M',
            });
        }
        let mut rows = vec![];
        collect(&state, &scope(), &mut rows);
        assert_eq!(
            rows.iter()
                .filter(|row| row.group == "File")
                .map(|row| row.insert.as_str())
                .collect::<Vec<_>>(),
            ["`src/main file.rs` ", "`lib.rs` "]
        );
        assert!(rows.iter().any(|row| row.group == "Git"));
        assert!(rows.iter().all(|row| !row.insert.contains("private")));
    }

    #[test]
    fn verification_failures_are_references_and_do_not_cross_workspaces() {
        let mut state = state();
        state
            .verification
            .coverage
            .models
            .push(nit_core::verification::ModelEvidence {
                path: "src/test.rs".into(),
                digest: "private".into(),
                verdict: VerificationVerdict::Counterexample,
                detail: "private".into(),
                additional_details: vec![],
                failed_properties: vec![],
                progress_bound: None,
            });
        let mut rows = vec![];
        collect(&state, &scope(), &mut rows);
        assert!(rows.iter().any(|row| row.group == "Verify"
            && row.insert.contains("src/test.rs")
            && !row.insert.contains("private")));
        rows.clear();
        collect(
            &state,
            &Scope {
                root: Path::new("/elsewhere"),
                ..scope()
            },
            &mut rows,
        );
        assert!(!rows
            .iter()
            .any(|row| matches!(row.group, "Verify" | "File")));
        rows.clear();
        collect(
            &state,
            &Scope {
                kind: Kind::Agent,
                ..scope()
            },
            &mut rows,
        );
        assert!(rows.is_empty());
    }

    #[test]
    fn only_matching_artifact_metadata_and_diagnostic_tags_are_used() {
        let mut state = state();
        for id in ["one", "two"] {
            state.agents.evidence.push(EvidenceItem {
                id: id.into(),
                mission_id: Some(id.into()),
                agent_id: None,
                title: "private".into(),
                detail: "private".into(),
                link: Some("private".into()),
            });
        }
        state.agents.diag_events.push(AgentDiagnosticEvent {
            severity: AgentAlertSeverity::Error,
            source: "compile-gate".into(),
            message: "private".into(),
            at: "private".into(),
        });
        state.agents.mcp.endpoint = "private".into();
        let mut rows = vec![];
        collect(
            &state,
            &Scope {
                kind: Kind::At,
                mission: Some("one"),
                ..scope()
            },
            &mut rows,
        );
        assert!(rows.iter().any(|row| row.insert == "Evidence `one` "));
        assert!(!rows.iter().any(|row| row.insert == "Evidence `two` "));
        assert!(rows.iter().any(|row| row.insert.contains("compile-gate")));
        assert!(rows.iter().any(|row| row.label == "nit_skill"));
        assert!(rows.iter().any(|row| row.group == "Skill"));
        assert!(rows.iter().all(|row| [
            &row.label,
            &row.insert,
            &row.detail,
            &row.badge,
            &row.aliases
        ]
        .iter()
        .all(|v| !v.contains("private"))));
        assert_eq!(state.agents.chat_input, "");
    }
}
