//! Check only the active writer's own handoff. Proposals, plans and review
//! notes are suggestions and may name files that should never be created.
use super::{SwarmRun, SwarmTask, SwarmTaskArtifacts, SwarmTaskState};
use std::collections::HashMap;
use std::path::{Component, Path};

pub(super) const BLOCKED: &str = "<SWARM_WRITE_BLOCKED>";
const MAX_PATHS: usize = 1024;

pub(super) fn blocked_instruction() -> String {
    format!("If workspace writes are blocked, stop, explain the blocker, and replace the completion line with {BLOCKED} on its own final line. Never bypass restrictions.\n")
}

pub(super) fn failure(
    root: &Path,
    task: &SwarmTask,
    message: &str,
    artifacts: Option<&SwarmTaskArtifacts>,
) -> Option<String> {
    if !task.writes {
        return None;
    }
    if message
        .trim_end()
        .lines()
        .next_back()
        .is_some_and(|line| line.trim() == BLOCKED)
    {
        return Some("The writer reported that workspace writes were blocked. Check provider permissions before retrying.".into());
    }
    let files = &artifacts?.files;
    if files.len() > MAX_PATHS {
        return Some(format!(
            "The writer listed more than {MAX_PATHS} files. Split the handoff into smaller tasks."
        ));
    }
    if files.is_empty() {
        return None;
    }
    let Ok(root) = root.canonicalize() else {
        return Some("Cannot access the mission workspace to confirm the reported files.".into());
    };
    let mut missing = 0;
    let mut first = None;
    for file in files {
        let raw = file.path.trim();
        let path = Path::new(raw);
        // Resolve within this mission, including symlink parents. Never
        // count a directory, an external archive or an unsafe path as a file.
        let local = !raw.is_empty()
            && raw.len() <= 4096
            && !raw.chars().any(char::is_control)
            && path
                .components()
                .all(|item| matches!(item, Component::Normal(_) | Component::CurDir));
        // A previous snapshot cannot distinguish an intentional deletion
        // from a lost output. Writers report deletions in notes instead.
        if local
            && root
                .join(path)
                .canonicalize()
                .is_ok_and(|file| file.starts_with(&root) && file.is_file())
        {
            continue;
        }
        missing += 1;
        first.get_or_insert_with(|| {
            if local {
                raw.chars().take(100).collect::<String>()
            } else {
                "invalid workspace path".into()
            }
        });
    }
    first.map(|example| format!("Could not confirm {missing} of {} reported files in this workspace ({example}). Check the files and provider permissions before retrying.", files.len()))
}

/// A failed dependency normally counts as terminal. An undelivered change
/// or unsigned draft must not unblock downstream work. Allow
/// independent branches and already-running siblings to finish.
pub(super) fn skip_dependents(run: &mut SwarmRun, failed: &str) {
    skip_dependents_of(run, [failed]);
}

/// Walk each dependency edge at most once for the entire stopped queue.
/// Follow an already skipped step, but stop at finished or in-flight work.
pub(super) fn skip_dependents_of<'a>(
    run: &mut SwarmRun,
    failed: impl IntoIterator<Item = &'a str>,
) {
    use SwarmTaskState::{Pending, Ready, Skipped};
    let mut dependents = HashMap::<&str, Vec<usize>>::new();
    for (i, task) in run.tasks.iter().enumerate() {
        if matches!(task.state, Pending | Ready | Skipped) {
            for dep in &task.deps {
                dependents.entry(dep).or_default().push(i);
            }
        }
    }
    let mut skip = vec![false; run.tasks.len()];
    let mut stack = Vec::new();
    for id in failed {
        if let Some(children) = dependents.remove(id) {
            stack.extend(children);
        }
    }
    while let Some(i) = stack.pop() {
        if skip[i] {
            continue;
        }
        skip[i] = true;
        if let Some(children) = dependents.remove(run.tasks[i].id.as_str()) {
            stack.extend(children);
        }
    }
    for (task, blocked) in run.tasks.iter_mut().zip(skip) {
        if blocked && task.state != Skipped {
            task.state = Skipped;
            task.failed = true;
            task.output = Some("Skipped because a required task failed its handoff.".into());
        }
    }
}

#[cfg(test)]
#[path = "../tests/swarm_delivery.rs"]
mod tests;
