//! Check only the active writer's own handoff. Proposals, plans and review
//! notes are suggestions and may name files that should never be created.
use super::{SwarmRun, SwarmTask, SwarmTaskArtifacts, SwarmTaskState};
use std::collections::HashSet;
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
    let mut unavailable = HashSet::from([failed.to_owned()]);
    loop {
        let before = unavailable.len();
        for task in &mut run.tasks {
            if unavailable.contains(&task.id)
                || !task.deps.iter().any(|dep| unavailable.contains(dep))
            {
                continue;
            }
            // A cancelled lane may already have skipped an intermediate
            // dependency. Propagate through it to tasks on other lanes.
            if task.state == SwarmTaskState::Skipped {
                unavailable.insert(task.id.clone());
            } else if matches!(task.state, SwarmTaskState::Pending | SwarmTaskState::Ready) {
                task.state = SwarmTaskState::Skipped;
                task.failed = true;
                task.output = Some("Skipped because a required task failed its handoff.".into());
                unavailable.insert(task.id.clone());
            }
        }
        if unavailable.len() == before {
            break;
        }
    }
}

#[cfg(test)]
#[path = "../tests/swarm_delivery.rs"]
mod tests;
