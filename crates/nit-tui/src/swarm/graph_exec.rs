use std::collections::HashSet;

use nit_core::AppState;

use super::budgets::{Dependency, DependencyContext};
use super::types::{HandoffMode, SwarmHandoff};
use super::{
    dependency_payload_text, find_swarm_cycle_path, merge_task_artifacts, normalize_role_label,
    parse_task_artifacts, partition_files_for_shard, wrap_task_prompt, FilePreState, SwarmDispatch,
    SwarmRun, SwarmStage, SwarmTask, SwarmTaskState, SwarmTemplate, SWARM_DEP_OUTPUT_MAX_CHARS,
    SWARM_DEP_OUTPUT_MAX_CHARS_FULL, SWARM_DEP_OUTPUT_TOTAL_MAX_CHARS_FULL,
};
use std::collections::HashMap;

pub(super) fn initialize_task_graph(run: &mut SwarmRun) {
    let ids = run
        .tasks
        .iter()
        .map(|task| task.id.clone())
        .collect::<HashSet<_>>();
    for task in run.tasks.iter_mut() {
        let mut seen = HashSet::new();
        task.deps.retain(|dep| {
            if dep == &task.id {
                return false;
            }
            if !ids.contains(dep) {
                return false;
            }
            seen.insert(dep.clone())
        });
        if task.state.is_terminal() {
            continue;
        }
        task.state = if task.deps.is_empty() {
            SwarmTaskState::Ready
        } else {
            SwarmTaskState::Pending
        };
    }
}

pub(super) fn tasks_terminal_count(tasks: &[SwarmTask]) -> usize {
    tasks.iter().filter(|task| task.state.is_terminal()).count()
}

pub(super) fn mark_task_running(run: &mut SwarmRun, agent_id: &str) -> bool {
    if !matches!(run.stage, SwarmStage::Executing) {
        return false;
    }
    let Some(task) = run
        .tasks
        .iter_mut()
        .find(|task| task.agent_id == agent_id && matches!(task.state, SwarmTaskState::Dispatched))
    else {
        return false;
    };
    task.state = SwarmTaskState::Running;
    true
}

pub(super) struct TaskCompletion {
    pub(super) delivery_failure: Option<String>,
    pub(super) incomplete_signoff: Option<&'static str>,
    pub(super) task_id: String,
    pub(super) expected_artifacts_missing: bool,
    pub(super) writes_expected: bool,
    pub(super) writes_detected: bool,
}

// Walks the integrator's proposer/judge dependencies, collects declared file
// paths from their parsed artifacts, and returns any that the integrator did
// not actually touch (not on disk, or not in `genome_mission_modified`).
// Empty return means the integrator honored the declared file outputs.
//
// Shard-aware: when the task has a `shard_index`, the declared file set is
// partitioned via `partition_files_for_shard` (deterministic sort + chunk),
// and only the shard's slice is checked. Same partition function is used at
// dispatch time so the prompt and the compliance check agree on which files
// the shard owns.
//
// Deferred for planner-emitted multi-integrator plans: when this task has no
// shard_index AND peer integrate tasks are still pending, return empty — the
// peers' writes will land into `mission_writes` shortly. Without this, the
// first integrator to finish would be flagged for files its peers will
// write momentarily.
pub(super) fn structural_compliance_missing_files(
    run: &SwarmRun,
    integrator_task_id: &str,
    state: &AppState,
) -> Vec<String> {
    let Some(task) = run.tasks.iter().find(|t| t.id == integrator_task_id) else {
        return Vec::new();
    };
    if !task.writes {
        return Vec::new();
    }
    let Some(scope) = compute_integrator_scope(run, task, integrator_task_id) else {
        return Vec::new();
    };
    if scope.is_empty() {
        return Vec::new();
    }
    let mission_writes: Option<&HashSet<std::path::PathBuf>> =
        state.genome_mission_modified.get(&run.mission_id);
    let workspace = state.workspace_root.as_path();

    let mut missing: Vec<String> = Vec::new();
    for rel in scope.iter() {
        let abs = abs_path(rel, workspace);
        let touched = mission_writes
            .map(|set| set.contains(&abs))
            .unwrap_or(false);
        // A file may be in mission_writes (was written this session) but
        // since deleted by the same agent — for example, the agent created
        // a temp scratch file then removed it, or accidentally deleted a
        // file it had just edited. The integrator's contract is "every
        // declared file must end up modified AND on disk", so verify both.
        if !touched || !abs.exists() {
            missing.push(rel.clone());
        }
    }
    missing
}

// Detects performative compliance: declared files were "touched" so
// `structural_compliance_missing_files` is silent, but the actual structural
// work didn't happen. Two patterns:
//   1. STUB — a new file is empty or a comment-only source shell.
//      A working program or a replay can legitimately be a single line.
//   2. INCOMPLETE_SPLIT — a declared "huge" source file (>HUGE_FILE_THRESHOLD
//      lines pre-edit) didn't shrink by ≥SHRINK_RATIO_REQUIRED, AND new
//      same-stem-directory siblings were created. Classic split-into-
//      submodule pattern gone wrong: stubs created, content not moved.
//
// Returns annotated descriptors (path + reason) so the retry continuation
// preamble can show the agent the exact failure mode per file.
pub(super) fn structural_split_gaps(
    run: &SwarmRun,
    integrator_task_id: &str,
    state: &AppState,
) -> Vec<String> {
    // This runs during event handling. Bound parser work even for minified files.
    const MAX_SHELL_BYTES: usize = 8 * 1024;
    const HUGE_FILE_THRESHOLD: usize = 1500;
    const SHRINK_RATIO_REQUIRED: f64 = 0.30;

    let Some(task) = run.tasks.iter().find(|t| t.id == integrator_task_id) else {
        return Vec::new();
    };
    if !task.writes {
        return Vec::new();
    }
    let Some(scope) = compute_integrator_scope(run, task, integrator_task_id) else {
        return Vec::new();
    };
    if scope.is_empty() {
        return Vec::new();
    }
    let workspace = state.workspace_root.as_path();

    // Inspect new files during the existing read. A short file alone is
    // never evidence of a stub. Keep all new paths for split detection.
    let mut current = HashMap::new();
    let mut new_files = Vec::new();
    let mut gaps = Vec::new();
    for rel in &scope {
        let abs = abs_path(rel, workspace);
        let Ok(content) = std::fs::read_to_string(&abs) else {
            continue;
        };
        current.insert(rel.clone(), content.lines().count());
        if task
            .pre_dispatch_file_state
            .get(rel)
            .is_some_and(|pre| pre.existed)
        {
            continue;
        }
        new_files.push(rel);
        if content.trim().is_empty() {
            gaps.push(format!("{rel} (stub: empty file)"));
        } else if content.len() <= MAX_SHELL_BYTES
            && nit_core::is_comment_only_source(&content, &abs)
        {
            gaps.push(format!("{rel} (stub: source contains only comments)"));
        }
    }

    // Check large reductions independently of the new-file check.
    for rel in &scope {
        let Some(pre) = task.pre_dispatch_file_state.get(rel).filter(|p| p.existed) else {
            continue;
        };
        let Some(&post_lines) = current.get(rel) else {
            continue;
        };
        let pre_lines = pre.line_count;
        if post_lines < THIN_SHELL_LINES && pre_lines >= THIN_SHELL_LINES {
            // Pre file was substantive, post is tiny. Two possibilities:
            //   (a) legitimate split: content moved into new same-stem-dir
            //       siblings, the original is now a thin re-export shell.
            //   (b) gaming attempt: content removed without being moved.
            // If new same-stem-dir siblings exist, accept (a) and skip the
            // flag — the incomplete-split detector below will independently
            // verify the siblings have substantive content.
            if has_substantive_split_siblings(rel, &new_files, &current) {
                continue;
            }
            gaps.push(format!(
                "{rel} (suspicious shrink: {pre_lines} → {post_lines} lines; content removed without an obvious destination)"
            ));
        }
    }

    // (2) Incomplete-split detection — declared huge sources that didn't
    // shrink commensurate with their newly-created same-stem-dir siblings.

    if !new_files.is_empty() {
        for rel in scope.iter() {
            let Some(pre) = task.pre_dispatch_file_state.get(rel) else {
                continue;
            };
            if !pre.existed || pre.line_count <= HUGE_FILE_THRESHOLD {
                continue;
            }
            let Some(&post_lines) = current.get(rel) else {
                continue;
            };
            let pre_lines = pre.line_count;
            #[allow(clippy::cast_precision_loss)]
            let max_ok_post = (pre_lines as f64 * (1.0 - SHRINK_RATIO_REQUIRED)) as usize;
            if post_lines <= max_ok_post {
                continue;
            }
            // Check for new sibling files in <parent>/<stem>/...
            let p = std::path::Path::new(rel);
            let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let parent = p
                .parent()
                .and_then(|pp| pp.to_str())
                .filter(|s| !s.is_empty());
            let split_dir = match parent {
                Some(parent) => format!("{parent}/{stem}/"),
                None => format!("{stem}/"),
            };
            let siblings: Vec<&str> = new_files
                .iter()
                .filter(|nf| nf.starts_with(&split_dir))
                .map(|s| s.as_str())
                .collect();
            if siblings.is_empty() {
                continue;
            }
            let pct_kept = (post_lines * 100) / pre_lines.max(1);
            let preview: Vec<&str> = siblings.iter().take(3).copied().collect();
            let more = if siblings.len() > preview.len() {
                format!(" (+{} more)", siblings.len() - preview.len())
            } else {
                String::new()
            };
            gaps.push(format!(
                "{rel} (incomplete split: {post_lines}/{pre_lines} lines retained = {pct_kept}%; new siblings under {split_dir}: {}{more})",
                preview.join(", ")
            ));
        }
    }

    gaps
}

// Only used when evaluating a previously substantive source that shrank.
const THIN_SHELL_LINES: usize = 20;

// True when at least one new declared file lives under <parent>/<stem>/ and
// has substantive content. Used to suppress the
// "suspicious shrink" flag on legitimate split-into-shell patterns where
// the source file becomes a thin re-export wrapper and the actual content
// moves into newly-created submodule files.
fn has_substantive_split_siblings(
    source_rel: &str,
    new_files: &[&String],
    current: &HashMap<String, usize>,
) -> bool {
    let p = std::path::Path::new(source_rel);
    let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else {
        return false;
    };
    let parent = p
        .parent()
        .and_then(|pp| pp.to_str())
        .filter(|s| !s.is_empty());
    let split_dir = match parent {
        Some(parent) => format!("{parent}/{stem}/"),
        None => format!("{stem}/"),
    };
    new_files.iter().any(|nf| {
        if !nf.starts_with(&split_dir) {
            return false;
        }
        current
            .get(nf.as_str())
            .is_some_and(|&lines| lines >= THIN_SHELL_LINES)
    })
}

// Walks the integrator's propose/judge dep artifacts and returns the
// scoped declared file list (shard-partitioned when applicable, full set
// otherwise). Returns None when the check should be deferred (peer
// integrators still pending in a planner-emitted multi-integrator plan).
fn compute_integrator_scope(
    run: &SwarmRun,
    task: &SwarmTask,
    integrator_task_id: &str,
) -> Option<Vec<String>> {
    let mut declared = aggregate_judge_or_proposer_files(run, task);
    if declared.is_empty() {
        return Some(Vec::new());
    }
    if let Some((shard_idx, shard_total)) = task.shard_index {
        return Some(partition_files_for_shard(&declared, shard_idx, shard_total));
    }
    if has_pending_integrate_peers(run, integrator_task_id) {
        return None;
    }
    declared.sort();
    declared.dedup();
    Some(declared)
}

// Judge-authoritative file aggregation. When a judge dep has published a
// non-empty `swarm_artifacts.files` array, that array is the integrator's
// canonical scope — proposer file arrays become advisory inputs to the
// judge, not co-authors of the integrator's contract.
//
// Operator-observed failure mode that drove this change: when one
// proposer's split-plan paths get rejected in the judge's prose verdict
// but stay in the proposer's `files` array, the prior union semantics
// pulled the rejected paths into the integrator's FILE CHECKLIST. The
// integrator was re-dispatched twice for "missing" files the judge had
// explicitly told it not to create, then capitulated on attempt 3 and
// executed the rejected refactor just to clear the dispatch loop. The
// judge's prose visibility (v0.2.9) was honor-system; the compliance
// check reads filenames. Making the judge's `files` array authoritative
// closes that gap — the judge's selection is now what the integrator
// must satisfy.
//
// Falls back to the proposer+judge union when:
//   * no judge dep exists (lab plans without a judge, parallel small-
//     fanout plans), OR
//   * the judge dep has not produced `parsed_artifacts` yet, OR
//   * the judge's `files` array is empty (judge passively delegated
//     to the proposers — usually a planner bug, but preserves
//     backward compatibility with plans relying on the old shape).
//
// Multiple judge deps (shouldn't happen — `INV-16 singleton_judge`
// prevents it — but defensive) union among themselves before
// overriding the proposers.
fn aggregate_judge_or_proposer_files(run: &SwarmRun, task: &SwarmTask) -> Vec<String> {
    let mut judge_files: Vec<String> = Vec::new();
    let mut proposer_files: Vec<String> = Vec::new();
    for dep_id in task.deps.iter() {
        let Some(dep) = run.tasks.iter().find(|t| &t.id == dep_id) else {
            continue;
        };
        let role = dep.role.as_deref().and_then(normalize_role_label);
        let Some(artifacts) = dep.parsed_artifacts.as_ref() else {
            continue;
        };
        let bucket: &mut Vec<String> = match role.as_deref() {
            Some("judge") => &mut judge_files,
            Some("propose") => &mut proposer_files,
            _ => continue,
        };
        for entry in artifacts.files.iter() {
            let rel = entry.path.trim();
            if !rel.is_empty() {
                bucket.push(rel.to_string());
            }
        }
    }
    if !judge_files.is_empty() {
        return judge_files;
    }
    proposer_files
}

fn abs_path(rel: &str, workspace: &std::path::Path) -> std::path::PathBuf {
    if std::path::Path::new(rel).is_absolute() {
        std::path::PathBuf::from(rel)
    } else {
        workspace.join(rel)
    }
}

// True when at least one OTHER integrate task in the run is not yet terminal.
// Used to defer the compliance check for non-shard integrators in
// planner-emitted multi-integrator plans — see
// `structural_compliance_missing_files` for context.
fn has_pending_integrate_peers(run: &SwarmRun, current_task_id: &str) -> bool {
    run.tasks.iter().any(|t| {
        t.id != current_task_id
            && t.writes
            && t.role.as_deref().and_then(normalize_role_label).as_deref() == Some("integrate")
            && !t.state.is_terminal()
    })
}

pub(super) fn mark_task_finished(
    run: &mut SwarmRun,
    agent_id: &str,
    message: String,
    failed: bool,
    agent_has_file_writes: bool,
) -> Option<TaskCompletion> {
    let pos_active = find_active_task_pos(run, agent_id);
    let pos = pos_active.or_else(|| find_finished_task_pos(run, agent_id))?;
    let already_finished = pos_active.is_none();

    let task = &run.tasks[pos];
    // A failed continuation replaces the saved draft in finalize_task.
    // Check the draft first. Other failures retain the usual retry policy.
    let incomplete_signoff = if failed {
        task.output
            .as_deref()
            .filter(|_| task.retries > 0)
            .and_then(super::detect_incomplete_signoff)
    } else {
        super::detect_incomplete_signoff(&message)
    };
    // Only a signed response can claim files. The explicit write-blocked
    // marker is still checked below, independently of the artifacts.
    let parsed_artifacts = if incomplete_signoff.is_none() {
        parse_task_artifacts(&task.id, &message)
    } else {
        None
    };
    let delivery_failure = if failed || already_finished {
        None
    } else {
        super::delivery::failure(
            &run.spawn_cwd,
            &run.tasks[pos],
            &message,
            parsed_artifacts.as_ref(),
        )
    };
    let failed = failed || delivery_failure.is_some();
    // A writer need not emit metadata for a no-op. Once it declares
    // local outputs, its own files must be present before review.
    let expected_artifacts_missing = delivery_failure.is_some()
        || (incomplete_signoff.is_none()
            && !run.tasks[pos].artifacts.is_empty()
            && parsed_artifacts.is_none()
            && !run.tasks[pos].writes);

    if already_finished {
        // Keep late prose visible but never alter signed structured evidence
        // that has already been addressed to the repair mailbox.
        append_late_task_output(&mut run.tasks[pos], message);
        return None;
    }
    finalize_task(
        &mut run.tasks[pos],
        message,
        failed,
        agent_has_file_writes,
        expected_artifacts_missing,
    );

    let task = &mut run.tasks[pos];
    match (task.parsed_artifacts.as_mut(), parsed_artifacts) {
        (Some(existing), Some(new)) => merge_task_artifacts(existing, new),
        (None, new @ Some(_)) => task.parsed_artifacts = new,
        _ => {}
    }

    Some(TaskCompletion {
        delivery_failure,
        incomplete_signoff,
        task_id: task.id.clone(),
        expected_artifacts_missing,
        writes_expected: task.writes,
        writes_detected: agent_has_file_writes,
    })
}

fn find_active_task_pos(run: &SwarmRun, agent_id: &str) -> Option<usize> {
    run.tasks
        .iter()
        .position(|task| task.agent_id == agent_id && matches!(task.state, SwarmTaskState::Running))
        .or_else(|| {
            run.tasks.iter().position(|task| {
                task.agent_id == agent_id && matches!(task.state, SwarmTaskState::Dispatched)
            })
        })
}

fn find_finished_task_pos(run: &SwarmRun, agent_id: &str) -> Option<usize> {
    run.tasks.iter().position(|task| {
        task.agent_id == agent_id
            && matches!(task.state, SwarmTaskState::Done | SwarmTaskState::Failed)
    })
}

fn append_late_task_output(task: &mut SwarmTask, message: String) {
    if let Some(existing) = task.output.as_mut() {
        existing.push_str("\n\n---\n\n");
        existing.push_str(&message);
    } else {
        task.output = Some(message);
    }
}

// A write can be partial. Preserve the file evidence for inspection
// without promoting a failed turn to a successful task.
fn finalize_task(
    task: &mut SwarmTask,
    message: String,
    failed: bool,
    agent_has_file_writes: bool,
    expected_artifacts_missing: bool,
) {
    task.output = Some(if failed && task.writes && agent_has_file_writes {
        format!("Writer failed after modifying files. Inspect the partial edits.\n\n{message}")
    } else {
        message
    });
    task.failed = failed;
    task.state = if failed {
        SwarmTaskState::Failed
    } else {
        SwarmTaskState::Done
    };
    task.expected_artifacts_missing = expected_artifacts_missing;
}

pub(super) fn refresh_task_readiness(run: &mut SwarmRun) {
    if run.handoff_failed() {
        if let Some(mail) = &run.review_mail {
            if let Some(repair) = run.tasks.iter_mut().find(|t| {
                t.id == mail.repair_id
                    && matches!(t.state, SwarmTaskState::Pending | SwarmTaskState::Ready)
            }) {
                repair.state = SwarmTaskState::Skipped;
                repair.failed = true;
                let id = repair.id.clone();
                super::delivery::skip_dependents(run, &id);
            }
        }
    }
    let all_ids = run
        .tasks
        .iter()
        .map(|task| task.id.clone())
        .collect::<HashSet<_>>();
    let terminal_ids = run
        .tasks
        .iter()
        .filter(|task| task.state.is_terminal())
        .map(|task| task.id.clone())
        .collect::<HashSet<_>>();
    for task in run.tasks.iter_mut() {
        if !matches!(task.state, SwarmTaskState::Pending) {
            continue;
        }
        let ready = task.deps.iter().all(|dep| {
            // Unknown deps shouldn't survive sanitize; treat as satisfied so
            // a stale id doesn't deadlock the run.
            terminal_ids.contains(dep) || !all_ids.contains(dep)
        });
        if ready {
            task.state = SwarmTaskState::Ready;
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SwarmDeadlock {
    pub(super) skipped: Vec<String>,
    pub(super) message: String,
}

pub(super) fn maybe_resolve_deadlock(run: &mut SwarmRun) -> Option<SwarmDeadlock> {
    let has_active_or_ready = run.tasks.iter().any(|task| {
        matches!(
            task.state,
            SwarmTaskState::Ready | SwarmTaskState::Dispatched | SwarmTaskState::Running
        )
    });
    if has_active_or_ready {
        return None;
    }

    let pending = run
        .tasks
        .iter()
        .filter(|task| matches!(task.state, SwarmTaskState::Pending))
        .map(|task| task.id.clone())
        .collect::<Vec<_>>();
    if pending.is_empty() {
        return None;
    }

    let pending_tasks = run
        .tasks
        .iter()
        .filter(|task| matches!(task.state, SwarmTaskState::Pending))
        .cloned()
        .collect::<Vec<_>>();
    let message = build_deadlock_message(&pending, &pending_tasks);

    for task in run.tasks.iter_mut() {
        if matches!(task.state, SwarmTaskState::Pending) {
            task.state = SwarmTaskState::Skipped;
            task.failed = true;
            if task.output.is_none() {
                task.output = Some("SKIPPED (unresolvable deps)".into());
            }
        }
    }

    Some(SwarmDeadlock {
        skipped: pending,
        message,
    })
}

fn build_deadlock_message(pending: &[String], pending_tasks: &[SwarmTask]) -> String {
    let pending_ids = pending.iter().map(|id| id.as_str()).collect::<HashSet<_>>();
    let mut message = format!(
        "Swarm deadlock: skipping tasks with unresolvable deps: {}",
        pending.join(", ")
    );

    if let Some(cycle) = find_swarm_cycle_path(pending_tasks) {
        let mut cycle = cycle;
        if cycle.len() > 12 {
            cycle.truncate(12);
            cycle.push("…".into());
        }
        message.push_str(&format!("\nCycle detected: {}", cycle.join(" -> ")));
    }

    message.push_str("\nBlocked on:");
    for task in pending_tasks.iter().take(12) {
        let deps = task
            .deps
            .iter()
            .filter(|dep| pending_ids.contains(dep.as_str()))
            .cloned()
            .collect::<Vec<_>>();
        if deps.is_empty() {
            message.push_str(&format!("\n- {} waits on: (none)", task.id));
        } else {
            message.push_str(&format!("\n- {} waits on: {}", task.id, deps.join(", ")));
        }
    }
    message
}

pub(super) fn dispatch_ready_tasks(run: &mut SwarmRun) -> Vec<SwarmDispatch> {
    let mut indices = select_dispatchable_ready_task_indices(run);
    // Sample once per wave. A ready but occupied lane isn't a dispatch.
    if !indices.is_empty()
        || run.mail.writer_finished
        || run.tasks.iter().all(|t| t.state.is_terminal())
    {
        run.mail.writer_finished = false;
        super::evidence::refresh(run);
    }
    if !indices.is_empty() {
        let mut slots = HashMap::new();
        for idx in &mut indices {
            let task = &run.tasks[*idx];
            if !task.writes {
                slots.insert(task.agent_id.as_str(), (idx, None));
            }
        }
        for (idx, task) in run.tasks.iter().enumerate() {
            if task.state == SwarmTaskState::Ready && !task.writes {
                if let Some((slot, best)) = slots.get_mut(task.agent_id.as_str()) {
                    if **slot == idx {
                        continue;
                    }
                    let score = best.get_or_insert_with(|| run.mail.urgency(&run.tasks[**slot]));
                    let candidate = run.mail.urgency(task);
                    if candidate > *score {
                        **slot = idx;
                        *score = candidate;
                    }
                }
            }
        }
    }
    let mut dispatches = Vec::new();
    for idx in indices {
        let prompt = dispatch_task_prompt(run, idx);
        let task = &run.tasks[idx];
        let agent_id = task.agent_id.clone();
        let task_role = task.role.clone();
        // Snapshot pre-edit file state for write-role tasks the FIRST time
        // they're dispatched. Retries reuse the original snapshot so the
        // post-turn check always compares against the workspace as it was
        // before the agent started touching anything.
        if run.tasks[idx].writes && run.tasks[idx].pre_dispatch_file_state.is_empty() {
            let snapshot = capture_pre_dispatch_file_state(run, &run.tasks[idx]);
            run.tasks[idx].pre_dispatch_file_state = snapshot;
        }
        run.tasks[idx].state = SwarmTaskState::Dispatched;
        dispatches.push(SwarmDispatch {
            read_only: !run.tasks[idx].writes,
            agent_id,
            mission_id: run.mission_id.clone(),
            prompt,
            task_role,
        });
    }
    dispatches
}

// Snapshots existence + line count for every file declared by the task's
// propose/judge dependencies. Called once per write-role task at first
// dispatch. The post-turn check compares current state against this baseline
// to detect (a) stub-only file creations and (b) declared "huge" sources
// that didn't shrink after the agent claimed to split them.
fn capture_pre_dispatch_file_state(
    run: &SwarmRun,
    task: &SwarmTask,
) -> HashMap<String, FilePreState> {
    let mut out = HashMap::new();
    for dep_id in task.deps.iter() {
        let Some(dep) = run.tasks.iter().find(|t| &t.id == dep_id) else {
            continue;
        };
        let role = dep.role.as_deref().and_then(normalize_role_label);
        if !matches!(role.as_deref(), Some("propose") | Some("judge")) {
            continue;
        }
        let Some(artifacts) = dep.parsed_artifacts.as_ref() else {
            continue;
        };
        for entry in artifacts.files.iter() {
            let rel = entry.path.trim();
            if rel.is_empty() || out.contains_key(rel) {
                continue;
            }
            let abs = abs_path(rel, run.spawn_cwd.as_path());
            let (existed, line_count) = match std::fs::read_to_string(&abs) {
                Ok(content) => (true, content.lines().count()),
                Err(_) => (false, 0),
            };
            out.insert(
                rel.to_string(),
                FilePreState {
                    existed,
                    line_count,
                },
            );
        }
    }
    out
}

#[cfg(test)]
pub(super) fn build_task_prompt_for_test(run: &SwarmRun, task: &SwarmTask) -> String {
    build_task_prompt(run, task)
}

#[cfg(test)]
pub(super) fn build_task_prompt(run: &SwarmRun, task: &SwarmTask) -> String {
    render_task_prompt(run, task, 1).0
}

/// Record only local dispatches. Previewing a prompt must not mint a receipt.
pub(super) fn dispatch_task_prompt(run: &mut SwarmRun, index: usize) -> String {
    super::evidence::start(run, index);
    let task = &run.tasks[index];
    let dispatch = run
        .handoffs
        .get(&task.id)
        .and_then(|h| h.last())
        .map_or(1, |h| h.dispatch + 1);
    let (prompt, receipts) = render_task_prompt(run, task, dispatch);
    if !receipts.is_empty() {
        run.handoffs
            .entry(task.id.clone())
            .or_default()
            .extend(receipts);
    }
    prompt
}

fn render_task_prompt(
    run: &SwarmRun,
    task: &SwarmTask,
    dispatch: usize,
) -> (String, Vec<SwarmHandoff>) {
    if let Some(mail) = run
        .review_mail
        .as_ref()
        .filter(|mail| mail.repair_id == task.id)
    {
        return mail.render(run, task, dispatch);
    }
    let mut handoffs = Vec::with_capacity(task.deps.len());
    let (entries, judges) = collect_dependency_payload(run, task, dispatch, &mut handoffs);
    let hint = super::task_mail::hint(run, task);
    let payload = (!entries.is_empty() || handoffs.iter().any(|h| !h.mail.is_empty())).then(|| {
        DependencyContext {
            claims: run
                .mail
                .evidence
                .summaries(handoffs.iter().flat_map(|r| &r.mail), Some(&task.id)),
            handoffs: &mut handoffs,
            entries,
            budget: run
                .prompt_budget_defaults
                .effective_budget(task.role.as_deref(), task.writes, &run.prompt_budgets)
                .saturating_sub(hint.len()),
        }
    });
    let shard_files = collect_shard_files(run, task);
    let shard_slice: Option<&[String]> = shard_files.as_deref();
    // For integrate tasks, prefer the propose/judge declared file list as
    // the FILE CHECKLIST source — that's what the runtime's structural-
    // compliance check actually enforces. For judge tasks, surface the
    // upstream proposer union so the judge can SEE what the integrator's
    // checklist will look like and either accept it (default) or
    // explicitly reject paths in its verdict prose. Operator-prompt
    // scope_files only applies for the other non-writer roles or as a
    // fallback when no propose/judge artifacts are available yet.
    let role_kind = task.role.as_deref().and_then(normalize_role_label);
    let effective_scope = match role_kind.as_deref() {
        Some("integrate") if shard_slice.is_some() => Vec::new(),
        Some("integrate") => {
            collect_integrate_scope(run, task).unwrap_or_else(|| run.scope_files.clone())
        }
        Some("judge") => collect_proposer_scope(run, task).unwrap_or_default(),
        _ => run.scope_files.clone(),
    };
    let proposers_skipped = integrate_proposers_skipped(run, task);
    let mut prompt = wrap_task_prompt(
        &run.root_prompt,
        run.mission_kind,
        task,
        payload,
        &effective_scope,
        run.spawn_cwd.as_path(),
        shard_slice,
        proposers_skipped,
    );
    if !hint.is_empty() {
        prompt.push_str(&hint);
    }
    if proposers_skipped {
        confirm_judge_handoffs(run, &judges, &mut handoffs);
    }
    (prompt, handoffs)
}

// A skipped proposal only has an indirect route if both prompts retained
// payload bytes. Match each surviving judge to its own latest dispatch,
// never to another judge's inputs or an earlier attempt.
fn confirm_judge_handoffs(run: &SwarmRun, judges: &[usize], handoffs: &mut [SwarmHandoff]) {
    let mut routed = HashSet::new();
    for &index in judges {
        let judge = &handoffs[index];
        if judge.bytes == 0 {
            continue;
        }
        let Some(history) = run.handoffs.get(&judge.from_task) else {
            continue;
        };
        let Some(latest) = history.last() else {
            continue;
        };
        for input in history
            .iter()
            .rev()
            .take_while(|h| h.dispatch == latest.dispatch)
        {
            if input.bytes > 0 {
                routed.insert(input.from_task.as_str());
            }
        }
    }
    for receipt in handoffs {
        if receipt.mode == HandoffMode::SummarizedViaJudge
            && !routed.contains(receipt.from_task.as_str())
        {
            receipt.mode = HandoffMode::Omitted;
        }
    }
}

pub(super) fn effective_dep_count_for_payload(run: &SwarmRun, task: &SwarmTask) -> usize {
    let needs_full_output = task_uses_full_output_budget(task.role.as_deref(), task.writes);
    let skip_proposers = needs_full_output && judge_with_artifacts_in_deps(run, task);
    if !skip_proposers {
        return task.deps.len();
    }
    task.deps
        .iter()
        .filter(|dep_id| {
            run.tasks
                .iter()
                .find(|t| &t.id == *dep_id)
                .map(|dep| {
                    dep.role
                        .as_deref()
                        .and_then(normalize_role_label)
                        .as_deref()
                        != Some("propose")
                })
                .unwrap_or(true)
        })
        .count()
}

// Returns the propose/judge-declared files for an integrate task's FILE
// CHECKLIST. Walks the task's deps' artifacts and gathers declared paths;
// returns None when no propose/judge artifacts have produced files yet (the
// caller falls back to operator scope). Sorted + deduped so the prompt is
// stable across re-dispatches.
pub(super) fn collect_integrate_scope(run: &SwarmRun, task: &SwarmTask) -> Option<Vec<String>> {
    let mut declared = aggregate_judge_or_proposer_files(run, task);
    if declared.is_empty() {
        return None;
    }
    declared.sort();
    declared.dedup();
    Some(declared)
}

// Proposer-only file aggregation for a judge task. Surfaces the union
// the integrator will (also) inherit, so the judge can see — at decision
// time — exactly what list its downstream integrator will be required
// to modify. The judge's own `swarm_artifacts.files` array will be
// unioned in alongside; this helper returns just the upstream proposer
// contributions so the judge's prompt block can label the source
// honestly ("what the proposers declared, before your additions").
fn collect_proposer_scope(run: &SwarmRun, task: &SwarmTask) -> Option<Vec<String>> {
    let mut declared: Vec<String> = Vec::new();
    for dep_id in task.deps.iter() {
        let Some(dep) = run.tasks.iter().find(|t| &t.id == dep_id) else {
            continue;
        };
        let role = dep.role.as_deref().and_then(normalize_role_label);
        if role.as_deref() != Some("propose") {
            continue;
        }
        let Some(artifacts) = dep.parsed_artifacts.as_ref() else {
            continue;
        };
        for entry in artifacts.files.iter() {
            let rel = entry.path.trim();
            if !rel.is_empty() {
                declared.push(rel.to_string());
            }
        }
    }
    if declared.is_empty() {
        return None;
    }
    declared.sort();
    declared.dedup();
    Some(declared)
}

// Computes the file slice this shard is responsible for. Pulls declared
// files from the task's propose/judge dep artifacts (the integrator's
// canonical scope), falling back to `run.scope_files` if those haven't
// been published yet. Same partition function as the compliance check so
// the prompt and the post-turn check agree on which files the shard owns.
pub(super) fn collect_shard_files(run: &SwarmRun, task: &SwarmTask) -> Option<Vec<String>> {
    let (idx, total) = task.shard_index?;
    let declared = aggregate_judge_or_proposer_files(run, task);
    let source = if declared.is_empty() {
        &run.scope_files
    } else {
        &declared
    };
    Some(partition_files_for_shard(source, idx, total))
}

// Lab and Bulk templates rely on a global single-writer invariant — only
// one task with writes=true can be Dispatched/Running at a time, with
// other writers queued behind it. Parallel allows write fan-out: multiple
// integrate tasks can execute concurrently (their work regions are expected
// to be disjoint per the planner prompt; conflicts surface via the
// substrate's claim lattice → ClaimViolation signals + auto-retries).
fn select_dispatchable_ready_task_indices(run: &SwarmRun) -> Vec<usize> {
    let enforce_single_writer = !matches!(run.template, SwarmTemplate::Parallel);
    let mut writer_taken = enforce_single_writer
        && run.tasks.iter().any(|task| {
            task.writes
                && matches!(
                    task.state,
                    SwarmTaskState::Dispatched | SwarmTaskState::Running
                )
        });

    // Provider completion events identify a mission and lane. Keep just one
    // outstanding task for each lane so a continuation retains its task.
    let mut occupied: HashSet<&str> = run
        .tasks
        .iter()
        .filter(|t| {
            matches!(
                t.state,
                SwarmTaskState::Running | SwarmTaskState::Dispatched
            )
        })
        .map(|t| t.agent_id.as_str())
        .collect();
    let mut indices = Vec::new();
    for (idx, task) in run.tasks.iter().enumerate() {
        if !matches!(task.state, SwarmTaskState::Ready) || occupied.contains(task.agent_id.as_str())
        {
            continue;
        }
        if task.writes && enforce_single_writer {
            if writer_taken {
                continue;
            }
            writer_taken = true;
        }
        occupied.insert(task.agent_id.as_str());
        indices.push(idx);
    }
    indices
}

// Used only when an operator has opted into a bounded prompt.
pub(crate) fn per_dep_budget(role: Option<&str>, writes: bool, dep_count: usize) -> usize {
    let n = dep_count.max(1);
    if task_uses_full_output_budget(role, writes) {
        (SWARM_DEP_OUTPUT_TOTAL_MAX_CHARS_FULL / n).min(SWARM_DEP_OUTPUT_MAX_CHARS_FULL)
    } else {
        SWARM_DEP_OUTPUT_MAX_CHARS
    }
}

pub(crate) fn task_uses_full_output_budget(role: Option<&str>, writes: bool) -> bool {
    matches!(
        role.and_then(normalize_role_label).as_deref(),
        Some("judge" | "integrate")
    ) || writes
}

// Tasks that must ACT on dependency outputs need the full raw text — compact
// artifact summaries strip reasoning and implementation details, causing
// agents to describe changes instead of executing them. Full output applies
// to: judge (comparing proposals), integrate (implementing), and any task
// with `writes: true` (custom write-role tasks from the planner).
//
// Context-budget compaction: for integrate tasks (or any write-role task)
// when a judge dep with parsed_artifacts is present, propose-role dep
// payloads are skipped. The judge's contract is to consolidate proposers
// into a single decisive plan; reading both is redundant content that
// crowds out tool_use accumulation budget. When no judge is present (small
// swarms with direct propose→integrate handoff), proposers are kept since
// they're the only source. The skip is signalled to the agent by a
// breadcrumb in the dependency-outputs section so it knows where the
// proposer detail lives if it needs to consult the on-disk artifacts.
fn collect_dependency_payload(
    run: &SwarmRun,
    task: &SwarmTask,
    dispatch: usize,
    handoffs: &mut Vec<SwarmHandoff>,
) -> (Vec<Dependency>, Vec<usize>) {
    let needs_full_output = task_uses_full_output_budget(task.role.as_deref(), task.writes);
    let skip_proposers = needs_full_output && judge_with_artifacts_in_deps(run, task);
    let effective_dep_count = effective_dep_count_for_payload(run, task);
    let per_dep_cap = (run.prompt_budget_defaults.effective_budget(
        task.role.as_deref(),
        task.writes,
        &run.prompt_budgets,
    ) != usize::MAX)
        .then(|| per_dep_budget(task.role.as_deref(), task.writes, effective_dep_count));

    let mut out = Vec::new();
    let mut judges = Vec::new();
    for (index, dep_id) in task.deps.iter().enumerate() {
        handoffs.push(SwarmHandoff {
            mail: run.mail.addressed(dep_id, &task.id),
            from_task: dep_id.clone(),
            dispatch,
            mode: HandoffMode::Omitted,
            bytes: 0,
        });
        let receipt = &mut handoffs[index];
        let Some(dep) = run.tasks.iter().find(|t| t.id == *dep_id) else {
            continue;
        };
        let role = dep.role.as_deref().and_then(normalize_role_label);
        if skip_proposers && role.as_deref() == Some("propose") {
            receipt.mode = HandoffMode::SummarizedViaJudge;
            continue;
        }
        if skip_proposers && role.as_deref() == Some("judge") && dep.parsed_artifacts.is_some() {
            judges.push(index);
        }
        let status = match dep.state {
            SwarmTaskState::Done => "DONE",
            SwarmTaskState::Failed => "FAILED",
            SwarmTaskState::Skipped => "SKIPPED",
            _ => "PENDING",
        };
        let label = format!("{} [{}] (agent {})", dep.id, status, dep.agent_id);
        let (mut text, mode) = dependency_payload_text(run, dep, needs_full_output);
        receipt.mode = mode;
        if let Some((end, _)) = per_dep_cap.and_then(|cap| text.char_indices().nth(cap)) {
            receipt.bytes = end;
            receipt.mode = HandoffMode::Truncated;
            text.truncate(end);
            text.push_str("\n... (truncated)");
        } else if mode != HandoffMode::Omitted {
            receipt.bytes = text.len();
        }
        out.push(Dependency {
            index,
            label,
            role,
            text,
        });
    }
    (out, judges)
}

// True when at least one judge dep has parsed_artifacts populated. Used by
// `collect_dependency_payload` to decide whether to skip proposer deps for
// context-budget compaction. Requires the judge to actually have output
// (not just a judge id with no artifacts) so we never strip proposers when
// the consolidation hasn't actually happened.
fn judge_with_artifacts_in_deps(run: &SwarmRun, task: &SwarmTask) -> bool {
    task.deps.iter().any(|dep_id| {
        run.tasks
            .iter()
            .find(|t| &t.id == dep_id)
            .map(|dep| {
                let role = dep.role.as_deref().and_then(normalize_role_label);
                role.as_deref() == Some("judge") && dep.parsed_artifacts.is_some()
            })
            .unwrap_or(false)
    })
}

// True when this integrate task should expose the proposers-skipped
// breadcrumb in the dependency-outputs section. Mirrors the predicate used
// in `collect_dependency_payload` so prompt rendering and dep filtering
// agree on the same condition.
pub(super) fn integrate_proposers_skipped(run: &SwarmRun, task: &SwarmTask) -> bool {
    task_uses_full_output_budget(task.role.as_deref(), task.writes)
        && judge_with_artifacts_in_deps(run, task)
}
