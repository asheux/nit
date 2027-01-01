//! Expand distinct read-only questions locally. The planner names one
//! common assignment and its outputs, the scheduler chooses actual workers.
//! The original ID remains the address for downstream review and task mail.
use std::collections::HashSet;

use super::{bulk_plan::ParsedSwarmPlan, SwarmRun, SwarmTaskState};

// Keep each comparison within the same input footprint as an ordinary
// full-context review. Larger groups grow another level, never lose inputs.
const INPUTS: usize =
    super::SWARM_DEP_OUTPUT_TOTAL_MAX_CHARS_FULL / super::SWARM_DEP_OUTPUT_MAX_CHARS;
const COMBINE: &str = "\nCompare your direct reports. Account for every input, cite the source of each finding, preserve contradictions, missing evidence and uncertainty. Agreement alone proves nothing. Return a concise combined report.";

pub(super) fn expand(plan: &mut ParsedSwarmPlan, groups: &mut HashSet<String>) {
    if plan.parts.is_empty() {
        return;
    }
    // Do not capture an unresolved dependency by giving it a generated ID.
    let mut taken: HashSet<_> = plan
        .tasks
        .iter()
        .flat_map(|task| std::iter::once(&task.id).chain(&task.deps))
        .cloned()
        .collect();
    let mut seq = 0usize;
    let mut next_id = || loop {
        seq += 1;
        let id = format!("nit-part-{seq}");
        if taken.insert(id.clone()) {
            break id;
        }
    };

    let mut generated = Vec::new();
    for task in &mut plan.tasks {
        let Some(items) = plan.parts.remove(&task.id) else {
            continue;
        };
        if task.writes
            || !task.deps.is_empty()
            || !task
                .role
                .as_deref()
                .is_some_and(|role| role.eq_ignore_ascii_case("analyze"))
        {
            continue;
        }
        let mut seen = HashSet::new();
        let questions: Vec<_> = items
            .iter()
            .map(|q| q.trim())
            .filter(|q| !q.is_empty() && seen.insert(*q))
            .collect();
        if questions.len() < 2 {
            if let Some(q) = questions.first() {
                task.task_prompt.push_str("\nQuestion: ");
                task.task_prompt.push_str(q);
            }
            continue;
        }

        // Use the original worker as a preference, never as an instruction
        // to bypass role restrictions, independent reviews or queue state.
        let mut part = task.clone();
        part.artifacts.clear();
        part.done_when = None;
        let mut layer = Vec::with_capacity(questions.len());
        for question in questions {
            let mut child = part.clone();
            child.id = next_id();
            child.title = question.to_owned();
            child.task_prompt.push_str("\nYour only part: ");
            child.task_prompt.push_str(question);
            child.task_prompt.push_str("\nReport your result, supporting evidence and gaps concisely. Do not repeat the other parts.");
            layer.push(child.id.clone());
            generated.push(child);
        }

        task.task_prompt.push_str(COMBINE);
        while layer.len() > INPUTS {
            // Balance the last group too. For 31 items compare 16 and 15,
            // rather than creating a collector with just one input.
            let count = layer.len().div_ceil(INPUTS);
            let width = layer.len() / count;
            let extra = layer.len() % count;
            let mut inputs = layer.into_iter();
            layer = Vec::with_capacity(count);
            for index in 0..count {
                let mut group = part.clone();
                group.id = next_id();
                group.title = format!("{} · group {}", task.title, group.id);
                group.task_prompt.push_str(COMBINE);
                group.deps = inputs
                    .by_ref()
                    .take(width + usize::from(index < extra))
                    .collect();
                groups.insert(group.id.clone());
                layer.push(group.id.clone());
                generated.push(group);
            }
        }
        groups.insert(task.id.clone());
        task.deps = layer;
    }
    plan.tasks.extend(generated);
}

/// Synthesis needs the merged reports. Keep original reports available for
/// inspection and always surface failed, incomplete and operator-updated work.
pub(super) fn summarized(run: &SwarmRun) -> HashSet<&str> {
    if run.schedule.groups.is_empty() {
        return HashSet::new();
    }
    run.tasks
        .iter()
        .filter(|task| {
            run.schedule.groups.contains(&task.id)
                && task.state == SwarmTaskState::Done
                && !task.failed
                && !task.expected_artifacts_missing
                && task
                    .output
                    .as_deref()
                    .is_some_and(|s| !super::task_mail::ordinary(s).trim().is_empty())
        })
        .flat_map(|task| task.deps.iter().map(String::as_str))
        .collect()
}
