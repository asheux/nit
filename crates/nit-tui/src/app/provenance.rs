use std::collections::BTreeSet;
use std::fs;
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::swarm::{
    chat_clone_base_id, GateReport, SwarmGateDashboardRow, SwarmPersistenceView, SwarmRuntime,
    SwarmTaskPersistenceView,
};
use nit_core::followups::ensure_directory;
use nit_core::{io as core_io, AgentChannel, AppState, MissionRecord};
use serde::{ser::SerializeStruct, Serialize, Serializer};

use super::chat_cursor::timestamp_label;

// Verifier output is excerpted into the markdown provenance file at this
// budget; long stdout/stderr blobs are truncated so the file stays human-
// readable in `gh` diff views without forcing readers to scroll past a wall
// of gate output. Full output remains on disk in the per-task artifacts.
pub(super) const VERIFY_OUTPUT_MD_MAX_CHARS: usize = 4_000;

pub(super) fn save_notes_on_exit(state: &AppState) -> core_io::Result<()> {
    let buffer = state.notes_buffer();
    // No path means the notes buffer was never attached to a file, so there
    // is nothing to save. Dirty-flag check avoids redundant disk writes when
    // the user exits without making any edits.
    if buffer.path().is_none() || !buffer.is_dirty() {
        return Ok(());
    }
    core_io::save_buffer(buffer)
}

pub(super) fn flush_agent_run_provenance(
    state: &mut AppState,
    swarm: &mut SwarmRuntime,
) -> io::Result<()> {
    let mut result = flush_mission_snapshots(state, swarm, write_agent_run_provenance);
    let pending_agents = std::mem::take(&mut state.agents.pending_provenance_agent_ids);
    if !pending_agents.is_empty() {
        let unique = pending_agents.into_iter().collect::<BTreeSet<_>>();
        for agent_id in unique {
            // Each archive is independent. A broken path must not discard
            // other terminal receipts already drained from the queue.
            if let Err(err) = write_ad_hoc_run_provenance(state, &agent_id) {
                result = Err(err);
            }
        }
    }
    result
}

/// Drain once per event batch. A full save already publishes run.json
/// after writing the evidence, so it supersedes a pending start.
pub(crate) fn flush_mission_snapshots(
    state: &mut AppState,
    swarm: &mut SwarmRuntime,
    save: impl Fn(&AppState, &SwarmRuntime, &str) -> io::Result<()>,
) -> io::Result<()> {
    let mut pending = std::mem::take(&mut state.agents.pending_provenance_mission_ids)
        .into_iter()
        .collect::<BTreeSet<_>>();
    let mut starts = std::mem::take(&mut swarm.pending_task_starts);
    // Retry a failed save only on this mission's next update. Until it
    // succeeds, run.json must not claim that unsaved outputs are present.
    pending.extend(starts.intersection(&swarm.failed_full_saves).cloned());
    let mut result = Ok(());
    for mid in pending {
        starts.remove(&mid);
        if let Err(err) = save(state, swarm, &mid) {
            swarm.failed_full_saves.insert(mid);
            result = Err(err);
        } else {
            swarm.failed_full_saves.remove(&mid);
        }
    }
    for mid in starts {
        let Some(mission) = state
            .agents
            .missions
            .iter()
            .find(|m| m.id == mid && m.swarm)
        else {
            continue;
        };
        let Some(view) = swarm.task_start_snapshot(&mid) else {
            continue;
        };
        let publish = || {
            let dir = ensure_directory(&view.workspace, &[".nit", "swarm", &mid])?;
            write_swarm_snapshot(&dir, mission, swarm, &view, None)
        };
        if let Err(err) = publish() {
            result = Err(err);
        }
    }
    result
}

/// Parent indices on live messages refer to the entire station transcript.
fn archived_messages(
    state: &AppState,
    keep: impl Fn(&nit_core::AgentMessage) -> bool,
) -> Vec<nit_core::AgentMessage> {
    let mut prompts = std::collections::HashMap::new();
    let mut messages = Vec::new();
    for (global, msg) in state
        .agents
        .messages
        .iter()
        .enumerate()
        .filter(|(_, msg)| keep(msg))
    {
        if msg.agent_id.is_none() {
            prompts.insert(global, messages.len());
        }
        let mut copy = msg.clone();
        copy.prompt_msg_idx = msg
            .prompt_msg_idx
            .and_then(|parent| prompts.get(&parent).copied());
        messages.push(copy);
    }
    messages
}

pub(super) fn write_agent_run_provenance(
    state: &AppState,
    swarm: &SwarmRuntime,
    mission_id: &str,
) -> io::Result<()> {
    let Some(mission) = state
        .agents
        .missions
        .iter()
        .find(|mission| mission.id == mission_id)
    else {
        return Ok(());
    };
    let run_dir = state
        .workspace_root
        .join(".nit")
        .join("agents")
        .join("runs")
        .join(mission_id);
    let patches_dir = run_dir.join("patches");
    fs::create_dir_all(&patches_dir)?;

    let messages = archived_messages(state, |msg| msg.mission_id.as_deref() == Some(mission_id));
    let patches = state
        .agents
        .patches
        .iter()
        .filter(|patch| patch.mission_id.as_deref() == Some(mission_id))
        .cloned()
        .collect::<Vec<_>>();
    let evidence = state
        .agents
        .evidence
        .iter()
        .filter(|item| item.mission_id.as_deref() == Some(mission_id))
        .cloned()
        .collect::<Vec<_>>();
    let run_payload = serde_json::json!({
            "id": mission.id,
            "title": mission.title,
            "phase": mission.phase.label(),
        "status": mission.status,
        "swarm": mission.swarm,
            "assigned_agents": mission.assigned_agents,
            "updated_at": mission.updated_at,
            "selected_agent": state.agents.selected_context_agent(),
            "codex_thread_id": state
                .agents
                .selected_context_agent()
                .and_then(|agent| state.agents.codex_mission_thread_ids.get(mission_id)?.get(agent)),
            "codex_thread_ids": state.agents.codex_mission_thread_ids.get(mission_id),
            "mcp": {
                "state": state.agents.mcp.state.label(),
                "endpoint": state.agents.mcp.endpoint,
                "latency_ms": state.agents.mcp.latency_ms,
            "last_error": state.agents.mcp.last_error,
        },
        "prompt_indices_local":true,
        "messages": messages,
        "patches": patches.clone(),
        "evidence": evidence,
    });
    let run_json = serde_json::to_string_pretty(&run_payload)
        .map_err(|err| io::Error::other(format!("serde run.json: {err}")))?;
    write_file_atomic(&run_dir.join("run.json"), run_json.as_bytes())?;

    let mut thread_md = String::new();
    thread_md.push_str(&format!("# Mission {}\n\n", mission.id));
    thread_md.push_str(&format!("Title: {}\n\n", mission.title));
    thread_md.push_str("## Thread\n\n");
    for msg in messages.iter() {
        let channel = match msg.channel {
            AgentChannel::Agent => "",
            AgentChannel::Broadcast => "@all ",
        };
        let src = msg.agent_id.as_deref().unwrap_or("user");
        thread_md.push_str(&format!(
            "- [{}] {}{}: {}\n",
            msg.at, channel, src, msg.text
        ));
    }
    fs::write(run_dir.join("thread.md"), thread_md)?;

    for patch in patches.iter() {
        let filename = format!("{}.diff", sanitize_for_filename(&patch.id));
        fs::write(patches_dir.join(filename), &patch.diff)?;
    }
    write_swarm_run_provenance(state, swarm, mission_id)?;
    Ok(())
}

pub(super) fn write_ad_hoc_run_provenance(state: &AppState, agent_id: &str) -> io::Result<()> {
    let run_dir = state
        .workspace_root
        .join(".nit")
        .join("agents")
        .join("ad-hoc")
        .join(sanitize_for_filename(agent_id));
    let patches_dir = run_dir.join("patches");
    fs::create_dir_all(&patches_dir)?;

    let is_own_or_clone = |id: Option<&str>| -> bool {
        id == Some(agent_id) || id.is_some_and(|id| chat_clone_base_id(id) == Some(agent_id))
    };
    let messages = archived_messages(state, |message| {
        message.mission_id.is_none()
            && (message.agent_id.is_none() || is_own_or_clone(message.agent_id.as_deref()))
    });
    let patches = state
        .agents
        .patches
        .iter()
        .filter(|patch| {
            patch.mission_id.is_none()
                && (patch.agent_id == agent_id
                    || chat_clone_base_id(&patch.agent_id) == Some(agent_id))
        })
        .cloned()
        .collect::<Vec<_>>();
    let evidence = state
        .agents
        .evidence
        .iter()
        .filter(|item| item.mission_id.is_none() && is_own_or_clone(item.agent_id.as_deref()))
        .cloned()
        .collect::<Vec<_>>();

    let run_payload = serde_json::json!({
        "agent_id": agent_id,
        "context": "ad-hoc",
        "updated_at": timestamp_label(state),
        "codex_thread_id": state.agents.codex_thread_ids.get(agent_id),
        "prompt_indices_local":true,
        "messages": messages,
        "patches": patches.clone(),
        "evidence": evidence,
    });
    let run_json = serde_json::to_vec_pretty(&run_payload)
        .map_err(|err| io::Error::other(format!("serde ad-hoc run.json: {err}")))?;
    write_file_atomic(&run_dir.join("run.json"), &run_json)?;

    let mut thread_md = String::new();
    thread_md.push_str(&format!("# Ad-hoc thread for {agent_id}\n\n"));
    thread_md.push_str("## Thread\n\n");
    for msg in messages.iter() {
        let channel = match msg.channel {
            AgentChannel::Agent => "",
            AgentChannel::Broadcast => "@all ",
        };
        let src = msg.agent_id.as_deref().unwrap_or("user");
        thread_md.push_str(&format!(
            "- [{}] {}{}: {}\n",
            msg.at, channel, src, msg.text
        ));
    }
    write_file_atomic(&run_dir.join("thread.md"), thread_md.as_bytes())?;

    for patch in patches.iter() {
        let filename = format!("{}.diff", sanitize_for_filename(&patch.id));
        write_file_atomic(&patches_dir.join(filename), patch.diff.as_bytes())?;
    }

    Ok(())
}

// `to_vec_pretty` is intentional for the human-readable evidence files:
// `.nit/swarm/<id>/` trees are inspected with cat/jq/grep/git-diff and the
// artifact paths are embedded in downstream LLM prompts. Do not swap to
// `to_vec` for byte savings — see docs/SWARM.md "Serialization format".
pub(crate) fn write_swarm_run_provenance(
    state: &AppState,
    swarm: &SwarmRuntime,
    mission_id: &str,
) -> io::Result<()> {
    let Some(mission) = state
        .agents
        .missions
        .iter()
        .find(|mission| mission.id == mission_id)
    else {
        return Ok(());
    };
    if !mission.swarm {
        return Ok(());
    }
    let Some(view) = swarm.swarm_persistence(mission_id) else {
        return Ok(());
    };

    let run_dir = ensure_directory(&view.workspace, &[".nit", "swarm", mission_id])?;
    let tasks_dir = ensure_directory(&run_dir, &["tasks"])?;
    let gates_dir = ensure_directory(&run_dir, &["gates"])?;
    let report_dir = ensure_directory(&run_dir, &["report"])?;
    let final_report = view.report_output.as_deref().filter(|_| {
        matches!(
            view.report_status.as_deref(),
            Some("DONE" | "FAILED" | "ERROR")
        )
    });
    let proof = swarm.proof_reports.get(mission_id);
    let verify_present = view.has_verification();
    // Each retry and follow-up shares its predecessor's directory. Remove
    // obsolete conclusions before writing or indexing the current attempt.
    for (path, present) in [
        (report_dir.join("final.md"), final_report.is_some()),
        (gates_dir.join("proof.json"), proof.is_some()),
        (gates_dir.join("report.json"), view.gate_report.is_some()),
        (gates_dir.join("output.txt"), view.gate_output.is_some()),
        (gates_dir.join("verify.md"), verify_present),
    ] {
        if !present {
            remove_if_present(&path)?;
        }
    }

    // A follow-up can reuse task IDs. Clear obsolete evidence before publishing.
    let mut dirs = Vec::with_capacity(view.tasks.len());
    for task in &view.tasks {
        let dir = ensure_directory(&tasks_dir, &[&crate::swarm::task_directory(&task.id)])?;
        if task.artifacts.is_none() {
            remove_if_present(&dir.join("artifacts.json"))?;
        }
        if task.output.is_none() {
            remove_if_present(&dir.join("output.md"))?;
        }
        dirs.push(dir);
    }
    let mut summary_entries = Vec::new();
    for (task, task_dir) in view.tasks.iter().zip(dirs) {
        if let Some(artifacts) = task.artifacts.as_ref() {
            let artifacts_json = serde_json::to_vec_pretty(artifacts)
                .map_err(|err| io::Error::other(format!("serde artifacts.json: {err}")))?;
            save_task_evidence(&task_dir.join("artifacts.json"), &artifacts_json)?;
            if let Some(summary) = artifacts.summary.as_deref().map(str::trim) {
                if !summary.is_empty() {
                    summary_entries.push(serde_json::json!({
                        "task_id": task.id,
                        "summary": summary
                    }));
                }
            }
        }

        if let Some(output) = task.output.as_deref() {
            save_task_evidence(&task_dir.join("output.md"), output.as_bytes())?;
        }
    }

    if !summary_entries.is_empty() {
        let summary_json = serde_json::to_vec_pretty(&serde_json::json!({
            "mission_id": mission_id,
            "summaries": summary_entries
        }))
        .map_err(|err| io::Error::other(format!("serde summary.json: {err}")))?;
        write_file_atomic(&run_dir.join("summary.json"), &summary_json)?;
    } else {
        remove_if_present(&run_dir.join("summary.json"))?;
    }

    if let Some(proof) = proof {
        let json = serde_json::to_vec_pretty(proof).map_err(io::Error::other)?;
        write_file_atomic(&gates_dir.join("proof.json"), &json)?;
    }
    if let Some(report) = view.gate_report.as_ref() {
        let report_json = serde_json::to_vec_pretty(report)
            .map_err(|err| io::Error::other(format!("serde gate report: {err}")))?;
        write_file_atomic(&gates_dir.join("report.json"), &report_json)?;
    }
    if let Some(output) = view.gate_output.as_deref() {
        write_file_atomic(&gates_dir.join("output.txt"), output.as_bytes())?;
    }
    if verify_present {
        let verify_md = render_verify_markdown(
            mission_id,
            view.gate_bundle.as_deref(),
            view.gate_selection.as_str(),
            view.gate_report.as_ref(),
            view.gate_output.as_deref(),
            view.proof.as_ref(),
            proof.is_some(),
        );
        write_file_atomic(&gates_dir.join("verify.md"), verify_md.as_bytes())?;
    }
    if let Some(report_output) = final_report {
        write_file_atomic(&report_dir.join("final.md"), report_output.as_bytes())?;
    }

    // Publish the status only after its evidence, then refresh the index.
    write_swarm_snapshot(&run_dir, mission, swarm, &view, final_report)?;
    let _ = nit_core::mission_memory::upsert_mission(&view.workspace, mission_id);
    Ok(())
}

/// A task ID and an unchanged file size do not establish content equality.
/// Compare at most the expected payload plus one byte, using fixed scratch
/// space. Fall back to atomic replacement on missing, symlinked or unreadable files.
fn save_task_evidence(path: &Path, contents: &[u8]) -> io::Result<()> {
    let matches = || -> io::Result<bool> {
        let mut file = crate::file_watcher::open_regular(path)?;
        if file.metadata()?.len() != contents.len() as u64 {
            return Ok(false);
        }
        let mut buffer = [0; 8192];
        for chunk in contents.chunks(buffer.len()) {
            let part = &mut buffer[..chunk.len()];
            file.read_exact(part)?;
            if part != chunk {
                return Ok(false);
            }
        }
        Ok(file.read(&mut buffer[..1])? == 0)
    };
    if matches().unwrap_or(false) {
        return Ok(());
    }
    write_file_atomic(path, contents)
}

// The board needs the task graph and handoff receipts, never the output,
// completion instructions or artifacts. Keep an explicit field allowlist
// here so new persistence fields stay out of run.json by default.
struct TaskMetadata<'a>(&'a SwarmTaskPersistenceView);

impl Serialize for TaskMetadata<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let task = self.0;
        let directory = crate::swarm::task_directory(&task.id);
        let encoded = directory != task.id;
        let callsign = crate::swarm::clone_callsign(&task.agent_id);
        let mut row = serializer.serialize_struct(
            "TaskMetadata",
            13 + usize::from(encoded) + usize::from(callsign.is_some()),
        )?;
        if encoded {
            row.serialize_field("evidence_dir", directory.as_ref())?;
        }
        row.serialize_field("id", &task.id)?;
        row.serialize_field("agent_id", &task.agent_id)?;
        // The board can match a visible worker without duplicating the
        // naming algorithm. Routing and approval still use the exact ID.
        if let Some(name) = callsign {
            row.serialize_field("callsign", &name)?;
        }
        row.serialize_field("role", &task.role)?;
        row.serialize_field("title", &task.title)?;
        row.serialize_field("state", &task.state)?;
        row.serialize_field("deps", &task.deps)?;
        row.serialize_field("handoffs", &task.handoffs)?;
        row.serialize_field("schedule", &task.schedule)?;
        row.serialize_field("blocked_on", &task.blocked_on)?;
        row.serialize_field("writes", &task.writes)?;
        row.serialize_field("expected_artifacts", &task.expected_artifacts)?;
        row.serialize_field(
            "expected_artifacts_missing",
            &task.expected_artifacts_missing,
        )?;
        row.serialize_field("output_present", &task.output_present)?;
        row.end()
    }
}

struct TaskList<'a>(&'a [SwarmTaskPersistenceView]);

impl Serialize for TaskList<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.iter().map(TaskMetadata))
    }
}

// Stream the compact index to the temporary file. A wide graph can contain
// many more handoffs than tasks, so avoid both a second tree and a full
// in-memory JSON buffer. Flush successfully before the atomic rename.
fn write_swarm_snapshot(
    dir: &Path,
    mission: &MissionRecord,
    swarm: &SwarmRuntime,
    view: &SwarmPersistenceView,
    final_report: Option<&str>,
) -> io::Result<()> {
    write_file_atomic_with(&dir.join("run.json"), |file| {
        let mut writer = BufWriter::new(file);
        let mut serializer = serde_json::Serializer::new(&mut writer);
        let mut run = serializer.serialize_struct("SwarmSnapshot", 17)?;
        run.serialize_field("id", &mission.id)?;
        run.serialize_field("title", &mission.title)?;
        run.serialize_field("phase", mission.phase.label())?;
        run.serialize_field("status", &mission.status)?;
        run.serialize_field("template", &view.template)?;
        run.serialize_field("swarm", &mission.swarm)?;
        run.serialize_field("updated_at", &mission.updated_at)?;
        run.serialize_field("gate_bundle", &view.gate_bundle)?;
        run.serialize_field("gate_selection", &view.gate_selection)?;
        run.serialize_field("proof_required", &swarm.requires_proof())?;
        run.serialize_field(
            "proof_verdict",
            &swarm.proof_reports.get(&mission.id).map(|r| r.verdict),
        )?;
        run.serialize_field("report_status", &view.report_status)?;
        run.serialize_field(
            "report_agent_id",
            &final_report.and(view.report_agent_id.as_ref()),
        )?;
        run.serialize_field("report_present", &final_report.is_some())?;
        run.serialize_field("evidence", &view.evidence)?;
        run.serialize_field("task_count", &view.tasks.len())?;
        run.serialize_field("tasks", &TaskList(&view.tasks))?;
        run.end()?;
        writer.flush()
    })
}

fn remove_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

pub(super) const MAX_SAVED_RUN_HISTORY_PER_CONTEXT: usize = 200;

pub(super) fn prune_saved_run_history(history_root: &Path, keep_latest: usize) -> io::Result<()> {
    let read_dir = match fs::read_dir(history_root) {
        Ok(read_dir) => read_dir,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    };
    let mut archive_dirs = read_dir
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect::<Vec<_>>();
    archive_dirs.sort_by(|left, right| right.cmp(left));
    for archive_dir in archive_dirs.into_iter().skip(keep_latest) {
        fs::remove_dir_all(archive_dir)?;
    }
    Ok(())
}

pub(super) fn archive_saved_run_snapshot(run_dir: &Path) -> io::Result<Option<PathBuf>> {
    let run_json = run_dir.join("run.json");
    if !run_json.exists() {
        return Ok(None);
    }

    let archive_id_base = format!(
        "{:020}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_micros()
    );
    let history_root = run_dir.join("history");
    fs::create_dir_all(&history_root)?;

    let mut archive_dir = history_root.join(&archive_id_base);
    let mut suffix = 1usize;
    while archive_dir.exists() {
        archive_dir = history_root.join(format!("{archive_id_base}-{suffix}"));
        suffix = suffix.saturating_add(1);
    }
    fs::create_dir_all(archive_dir.join("patches"))?;

    for file_name in ["run.json", "thread.md"] {
        let src = run_dir.join(file_name);
        if !src.is_file() {
            continue;
        }
        let contents = fs::read(&src)?;
        write_file_atomic(&archive_dir.join(file_name), &contents)?;
    }

    let patches_src = run_dir.join("patches");
    if patches_src.is_dir() {
        for entry in fs::read_dir(&patches_src)? {
            let entry = match entry {
                Ok(entry) => entry,
                Err(_) => continue,
            };
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let Some(file_name) = path.file_name() else {
                continue;
            };
            let contents = fs::read(&path)?;
            write_file_atomic(&archive_dir.join("patches").join(file_name), &contents)?;
        }
    }

    prune_saved_run_history(&history_root, MAX_SAVED_RUN_HISTORY_PER_CONTEXT)?;

    Ok(Some(archive_dir))
}

pub(super) fn truncate_for_markdown(text: &str, max_chars: usize) -> String {
    let total = text.chars().count();
    if total <= max_chars {
        return text.to_string();
    }
    let truncated = text.chars().take(max_chars).collect::<String>();
    format!("{truncated}\n\n... [truncated {} chars]", total - max_chars)
}

// Checker and agent output may contain Markdown headings or closing
// fences. Keep it literal so it cannot introduce another proof section.
fn append_diagnostic(out: &mut String, text: &str) {
    for line in text.lines() {
        out.push_str(&format!("    {line}\n"));
    }
    out.push('\n');
}

fn inline_code(text: &str) -> String {
    let text = text.replace(['\r', '\n'], " ");
    if !text.contains('`') {
        return format!("`{text}`");
    }
    let fence = "`".repeat(text.matches('`').count() + 1);
    format!("{fence} {text} {fence}")
}

pub(super) fn render_verify_markdown(
    mission_id: &str,
    gate_bundle: Option<&str>,
    gate_selection: &str,
    report: Option<&GateReport>,
    output: Option<&str>,
    proof: Option<&SwarmGateDashboardRow>,
    proof_saved: bool,
) -> String {
    let mut out = String::new();
    out.push_str("# Verify\n\n");
    out.push_str(&format!("Mission: `{mission_id}`\n\n"));
    if let Some(proof) = proof {
        out.push_str("## Local proof\n\n");
        out.push_str(&format!(
            "Status: `{}`\n\nInputs: `{}`\n\n",
            proof.status, proof.command
        ));
        if proof_saved {
            out.push_str("[Local checker report](proof.json)\n\n");
        }
        if let Some(notes) = &proof.notes {
            append_diagnostic(&mut out, notes);
        }
        if gate_bundle.is_none() && report.is_none() && output.is_none() {
            return out;
        }
    }
    // Only the built-in genome bundle runs entirely locally. A custom
    // command may also be called "genome", so use the bundle label.
    let local_genome = gate_bundle == Some("genome");
    out.push_str(if local_genome {
        "## Local genome check\n\n"
    } else {
        "## Agent-reported checks\n\n"
    });
    out.push_str(&format!("Bundle: `{}`\n\n", gate_bundle.unwrap_or("none")));
    out.push_str(&format!("Selection: `{}`\n\n", gate_selection.trim()));

    let status = if let Some(report) = report {
        if report.overall_ok {
            "PASS"
        } else {
            "FAIL"
        }
    } else if output.is_some() {
        "ERROR"
    } else if gate_bundle.is_some() {
        "PENDING"
    } else {
        "NONE"
    };
    out.push_str(&format!("Status: `{status}`\n\n"));

    if let Some(report) = report {
        out.push_str("### Gates\n\n");
        for gate in report.gates.iter() {
            out.push_str(&format!(
                "- {}: `{}`\n",
                inline_code(&gate.name),
                gate.ui_status()
            ));
            out.push_str(&format!("  - Command: {}\n", inline_code(&gate.command)));
            if let Some(notes) = gate
                .notes
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                out.push_str(&format!("  - Notes: {}\n", inline_code(notes)));
            }
        }
        out.push('\n');
    }

    out.push_str("## Files\n\n");
    if report.is_some() {
        out.push_str("- `report.json`\n");
    }
    if output.is_some() {
        out.push_str("- `output.txt`\n");
    }
    if gate_bundle.is_some() || report.is_some() || output.is_some() {
        out.push_str("- `verify.md`\n");
    }
    out.push('\n');

    if let Some(output) = output.map(str::trim).filter(|s| !s.is_empty()) {
        out.push_str(if local_genome {
            "## Local genome output excerpt\n\n"
        } else {
            "## Agent output excerpt\n\n"
        });
        append_diagnostic(
            &mut out,
            &truncate_for_markdown(output, VERIFY_OUTPUT_MD_MAX_CHARS),
        );
    }

    out
}

pub(super) fn write_file_atomic(path: &Path, contents: &[u8]) -> io::Result<()> {
    write_file_atomic_with(path, |file| file.write_all(contents))
}

fn write_file_atomic_with(
    path: &Path,
    write: impl FnOnce(&mut fs::File) -> io::Result<()>,
) -> io::Result<()> {
    let parent = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    // Exclusive creation avoids following a pre-existing temporary symlink.
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    write(tmp.as_file_mut())?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

pub(super) fn sanitize_for_filename(input: &str) -> String {
    input
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .collect()
}

#[cfg(test)]
mod snapshot_tests {
    use super::*;

    #[test]
    fn task_directories_keep_independent_evidence_on_case_insensitive_volumes() {
        let runtime = crate::swarm::test_runtime_with_running_tasks("m", &[("agent", "review")]);
        let mut view = runtime.swarm_persistence("m").unwrap();
        let mut names = BTreeSet::new();
        let task = &mut view.tasks[0];
        let long = "a".repeat(300);
        for id in [
            "review.1",
            "review_1",
            "Review.1",
            "港",
            "..",
            "aux",
            "path/name",
            &long,
        ] {
            task.id = id.to_owned();
            let metadata = serde_json::to_value(TaskMetadata(task)).unwrap();
            let path = crate::swarm::task_directory(id);
            assert_eq!(metadata["evidence_dir"].as_str().unwrap_or(id), path);
            assert!(names.insert(path.to_ascii_lowercase()));
            assert!(path.len() <= 255 && !path.contains('/') && !path.starts_with('.'));
        }
        assert!(names.contains("review.1") && names.contains("review_1"));
    }

    #[test]
    fn clone_metadata_keeps_the_routing_id_and_the_display_name() {
        let agent = "gpt#swarm-mis-003-clone-1234";
        let swarm = crate::swarm::test_runtime_with_running_tasks("mis-003", &[(agent, "review")]);
        let view = swarm.swarm_persistence("mis-003").unwrap();
        let row = serde_json::to_value(TaskMetadata(&view.tasks[0])).unwrap();
        assert_eq!(row["agent_id"], agent);
        assert_eq!(
            row["callsign"],
            crate::swarm::clone_callsign(agent).unwrap()
        );
    }

    #[test]
    fn compact_snapshot_keeps_metadata_and_excludes_task_bodies() {
        let dir = tempfile::tempdir().unwrap();
        let swarm = crate::swarm::test_runtime_with_running_tasks("m", &[("agent", "review")]);
        let mut view = swarm.swarm_persistence("m").unwrap();
        let mission = MissionRecord {
            id: "m".into(),
            title: "Review Δ".into(),
            phase: nit_core::MissionPhase::Execute,
            swarm: true,
            assigned_agents: vec!["agent".into()],
            status: "EXEC".into(),
            updated_at: "now".into(),
        };
        view.report_agent_id = Some("agent".into());
        let task = &mut view.tasks[0];
        task.done_when = Some("private criteria".into());
        task.output = Some("private body".into());
        task.output_present = true;
        task.artifacts = Some(crate::swarm::SwarmTaskArtifacts {
            summary: Some("private summary".into()),
            ..Default::default()
        });
        let task = &view.tasks[0];
        for report in [None, Some("private report")] {
            write_swarm_snapshot(dir.path(), &mission, &swarm, &view, report).unwrap();
            let expected = serde_json::json!({
                "id": "m", "title": "Review Δ", "phase": "EXECUTE", "status": "EXEC",
                "template": view.template, "swarm": true, "updated_at": "now",
                "gate_bundle": view.gate_bundle, "gate_selection": view.gate_selection,
                "proof_required": false, "proof_verdict": null, "report_status": null,
                "report_agent_id": report.map(|_| "agent"), "report_present": report.is_some(),
                "evidence": [], "task_count": 1, "tasks": [{
                    "id": task.id, "agent_id": task.agent_id, "role": task.role,
                    "title": task.title, "state": task.state, "deps": task.deps,
                    "handoffs": task.handoffs, "schedule": task.schedule,
                    "blocked_on": task.blocked_on, "writes": task.writes,
                    "expected_artifacts": task.expected_artifacts,
                    "expected_artifacts_missing": task.expected_artifacts_missing, "output_present": true,
                }],
            });
            let saved = fs::read(dir.path().join("run.json")).unwrap();
            // serde_json may sort object keys or preserve insertion order
            // depending on which other crates are built in this workspace.
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&saved).unwrap(),
                expected
            );
            assert_eq!(saved.len(), serde_json::to_vec(&expected).unwrap().len());
        }
    }
}
