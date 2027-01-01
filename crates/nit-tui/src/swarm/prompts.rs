use std::path::Path;

use nit_core::AppState;

use super::types::FollowupTaskSnapshot;
use super::{
    dashboard_gate_rows, is_cargo_workspace, normalize_role_label, run_gates_label,
    task_artifacts_summary_for_prompt, truncate_chars, FollowupContext, FollowupMessage,
    GateReport, SwarmMissionKind, SwarmRun, SwarmTask, SwarmTaskState, SwarmTemplate,
    COMPUTATIONAL_RESEARCH_ROLE, FINDINGS_RETRY_CLAUSE, NO_PADDING_CLAUSE, SWARM_VERIFY_MAX_CHARS,
    TEST_DISCIPLINE_CLAUSE,
};

/// Machine-checked sign-off sentinel. Swarm agents must emit this line exactly
/// once at the very end of a successfully completed task (after the structured
/// artifacts JSON block). Missing sentinel means the orchestrator treats the
/// output as incomplete and re-dispatches a continuation.
pub(super) const TASK_COMPLETE_SENTINEL: &str = "<SWARM_TASK_COMPLETE>";

/// Shared LENS definitions used by Lab and Parallel templates to make
/// multiple proposers diverge on a real optimisation axis. Each lens names
/// the axis it optimises for in one line so the judge / integrator can
/// weigh tradeoffs explicitly. Without distinct lenses, proposers produce
/// correlated output and the judge has nothing to choose between.
const PROPOSER_LENS_TABLE: &str = "\
LENS A: minimal-diff; LENS B: architectural coherence; LENS C: fit for the audience; \
LENS D: measured performance and structural signals; LENS E: invariants and edge cases.\n";

/// Returns `Some(reason)` when an agent's output looks like an early exit /
/// human-style "should I proceed?" stop rather than a real task completion.
/// Returns `None` when the output passes the sign-off check. Reasons are
/// short tags used in continuation prompts + system messages.
pub(super) fn detect_incomplete_signoff(message: &str) -> Option<&'static str> {
    let trimmed = message.trim();
    if trimmed.is_empty() {
        return Some("empty output");
    }
    if !super::runtime_events::has_final_signoff(trimmed) {
        // Fallback heuristic: catch pre-sentinel deployments + agents that
        // strip it. Look for interrogatives in the tail of the output.
        let tail = tail_without_json_block(trimmed);
        if tail_contains_interactive_prose(tail) {
            return Some("asking for approval / offering options");
        }
        return Some("missing TASK_COMPLETE sentinel");
    }
    None
}

fn tail_without_json_block(text: &str) -> &str {
    if let Some(idx) = text.rfind("```") {
        if let Some(prev_fence) = text[..idx].rfind("```") {
            return text[..prev_fence].trim_end();
        }
    }
    text
}

fn tail_contains_interactive_prose(tail: &str) -> bool {
    // Only scan the last ~15 non-empty lines; early-exit prose lives at the
    // end, never at the start. Matching anywhere in a long output produces
    // false positives (proposers legitimately discuss "should we X" in prose).
    let tail_lines: Vec<&str> = tail
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let window_start = tail_lines.len().saturating_sub(15);
    let window = &tail_lines[window_start..];
    const NEEDLES: &[&str] = &[
        "shall i",
        "should i proceed",
        "should i continue",
        "want me to",
        "would you like me",
        "let me know",
        "pause here",
        "if you want me",
        "awaiting your",
        "awaiting approval",
        "ready for your review",
        "ready for review — shall",
    ];
    for line in window {
        let lower = line.to_ascii_lowercase();
        for needle in NEEDLES {
            if lower.contains(needle) {
                return true;
            }
        }
        // Trailing question mark on the very last non-empty line is a strong
        // signal (integrators don't ask rhetorical questions).
        if Some(*line) == window.last().copied() && line.ends_with('?') {
            return true;
        }
    }
    false
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(super) fn build_planner_prompt(
    root_prompt: &str,
    template: SwarmTemplate,
    mission_kind: SwarmMissionKind,
    planner_agent_id: &str,
    agent_ids: &[String],
    integrator_agent_id: Option<&str>,
    role_hints: &[(String, String)],
    priority_agent_ids: &[String],
    workspace_root: &Path,
    memory_hits: &[nit_core::MissionHit],
    prior_context: Option<&FollowupContext>,
    recent_messages: &[FollowupMessage],
) -> String {
    build_scoped_planner_prompt(
        root_prompt,
        template,
        mission_kind,
        planner_agent_id,
        agent_ids,
        integrator_agent_id,
        role_hints,
        priority_agent_ids,
        workspace_root,
        memory_hits,
        prior_context,
        recent_messages,
        &super::enumerate_scope_files(workspace_root, root_prompt),
    )
}

/// Compress only the contiguous, canonical pool created for this mission.
/// Named workers, gaps and arbitrary model names must survive verbatim.
pub(super) fn worker_labels(ids: &[String]) -> Vec<std::borrow::Cow<'_, str>> {
    let mut labels = Vec::new();
    let mut rest = ids;
    while let Some((first, tail)) = rest.split_first() {
        rest = tail;
        let Some(prefix) = first
            .strip_suffix("-clone-01")
            .filter(|s| s.contains(super::SWARM_CLONE_INFIX))
        else {
            labels.push(first.as_str().into());
            continue;
        };
        let count = tail
            .iter()
            .enumerate()
            .take_while(|(i, next)| {
                let Some(suffix) = next
                    .strip_prefix(prefix)
                    .and_then(|s| s.strip_prefix("-clone-"))
                else {
                    return false;
                };
                let n = i + 2;
                suffix.len() == (n.ilog10() as usize + 1).max(2)
                    && suffix.as_bytes()[0].is_ascii_digit()
                    && suffix.parse::<usize>() == Ok(n)
            })
            .count();
        if count >= 8 {
            labels.push(format!("{first} through {} (inclusive)", tail[count - 1]).into());
            rest = &tail[count..];
        } else {
            labels.push(first.as_str().into());
        }
    }
    labels
}

#[allow(clippy::too_many_arguments)]
pub(super) fn build_scoped_planner_prompt(
    root_prompt: &str,
    template: SwarmTemplate,
    mission_kind: SwarmMissionKind,
    planner_agent_id: &str,
    agent_ids: &[String],
    integrator_agent_id: Option<&str>,
    role_hints: &[(String, String)],
    priority_agent_ids: &[String],
    workspace_root: &Path,
    memory_hits: &[nit_core::MissionHit],
    prior_context: Option<&FollowupContext>,
    recent_messages: &[FollowupMessage],
    scope_files: &[String],
) -> String {
    let read_only = super::intent::read_only_request(root_prompt);
    let mut out = String::with_capacity(2048 + root_prompt.len());
    out.push_str(&format!(
        "You are the SWARM PLANNER inside nit. NitSkill swarm-plan\nTemplate: `{}`\nMission focus: `{}`\n",
        template.label(),
        mission_kind.label()
    ));
    if !read_only {
        if let Some(id) = integrator_agent_id {
            let label = match (template, mission_kind) {
                (SwarmTemplate::Parallel, SwarmMissionKind::General) => "Primary integrator",
                (SwarmTemplate::Parallel, _) => "Index integrator",
                _ => "Single-writer integrator",
            };
            out.push_str(&format!("{label}: `{id}`\n"));
        }
    }
    out.push_str("- Only assign tasks to these agent ids:\n");
    let workers = agent_ids
        .iter()
        .filter(|id| id.as_str() != planner_agent_id)
        .count();
    for id in worker_labels(agent_ids) {
        if id == planner_agent_id {
            continue;
        }
        out.push_str("  - ");
        out.push_str(&id);
        out.push('\n');
    }
    let mut assigned_roles = role_hints
        .iter()
        .filter(|(_, role)| role != "all" && !(read_only && role == "integrate"))
        .peekable();
    if assigned_roles.peek().is_some() {
        out.push_str("- Give these workers only matching tasks. Other workers are flexible.\n");
        for (id, role) in assigned_roles {
            out.push_str(&format!("  - {id}: {role}\n"));
        }
    }
    if template != SwarmTemplate::Lab && !priority_agent_ids.is_empty() {
        out.push_str("- Priority agents: ");
        out.push_str(&worker_labels(priority_agent_ids).join(", "));
        out.push('\n');
    }
    out.push_str("- Use unique task ids and acyclic deps on existing ids. Give inputs and success criteria.\n");
    out.push_str(&format!("- {workers} workers available. Split independent outputs and batch related cases. Leave spare workers idle. Use only as much parallel work as the evidence warrants.\n"));
    if read_only && workers > 1 {
        out.push_str("- For independent questions sharing one method, an analyze task with no deps can add \"parts\":[\"distinct question A\",\"distinct question B\"] and one common prompt. nit distributes these and combines the findings under the original task id. Use this for distinct sources, cases or claims. Never duplicate work to fill slots.\n");
        out.push_str("- For open questions, separate assumptions, evidence and counterexamples. Give reviewers the relevant inputs. Preserve disagreement and unresolved gaps. Never infer correctness from votes.\n");
    }
    out.push_str("- Read-only roles: analyze facts or data, draft content in a reply, check against criteria. Use propose for alternatives, judge to choose, integrate to save files, review for critique and test for executable checks. Only use needed stages.\n");
    if read_only {
        out.push_str(
            "This turn is read-only. Set writes=false on every task. For content, use draft followed by check. Return the requested result in the answer.\n",
        );
    } else {
        let intent = super::intent::writer_intent(root_prompt);
        append_template_specific_constraints(
            &mut out,
            template,
            mission_kind,
            &intent,
            workers.max(1),
        );
        for line in super::validator::planner_invariants_for_prompt(template, mission_kind) {
            out.push_str("- ");
            out.push_str(line);
            out.push('\n');
        }
    }
    append_planner_output_format(&mut out, template);
    if !scope_files.is_empty() {
        out.push_str(&format!(
            "\nScope — files in the referenced module/directory ({} files):\n",
            scope_files.len()
        ));
        for path in scope_files {
            out.push_str("  - ");
            out.push_str(path);
            out.push('\n');
        }
        out.push_str("For related checks give all tasks the same short claim label and file. Have workers send structured evidence to direct dependents and forward received checks when relevant.\n");
        out.push_str("Cover the requested scope. Treat the list as context, not a mandate to change every file.\n");
    }
    append_planner_memory_hits(&mut out, memory_hits, workspace_root);
    append_followup_context_prelude(&mut out, prior_context, recent_messages);
    out.push_str("\nOperator request:\n");
    out.push_str(root_prompt.trim());
    out.push('\n');
    out
}

fn append_template_specific_constraints(
    out: &mut String,
    template: SwarmTemplate,
    mission_kind: SwarmMissionKind,
    intent: &super::intent::OperatorIntent,
    writer_budget: usize,
) {
    let producer = match mission_kind {
        SwarmMissionKind::General => {
            out.push_str("Use analyze for codebase recon, research for external sources and computational-research for reproducible experiments.\n");
            "propose"
        }
        SwarmMissionKind::Research => "research",
        SwarmMissionKind::ComputationalResearch => COMPUTATIONAL_RESEARCH_ROLE,
    };
    if mission_kind.allows_research_roles() {
        out.push_str("Rank strategies by evidence. Persist findings in the requested format or follow project conventions.\n");
    }
    if template != SwarmTemplate::Parallel {
        if template == SwarmTemplate::Lab && mission_kind == SwarmMissionKind::General {
            out.push_str("For alternatives only, run `role=propose` tasks concurrently with empty `deps` and a distinct lens in each prompt. A judge compares alternatives, then one integrate task implements requested edits (writes=true).\n");
        } else {
            out.push_str(&format!("Run independent read-only `role={producer}` tasks concurrently with empty `deps`. Assign a distinct lens in each prompt. One judge depends on all producers, then one integrate task implements the verdict (writes=true).\n"));
        }
        out.push_str(PROPOSER_LENS_TABLE);
    } else if mission_kind.allows_research_roles() {
        out.push_str(&format!(
            "RESEARCH PIPELINE (parallel), each stage depends on the preceding stage:\n\
             Separate read-only `role={producer}` tasks by question -> judge-A maps topics to files -> `role={producer}` writers (one per file, writes=true) -> judge-B reconciles coverage -> integrate writes only the master index -> review checks links, syntax and duplication.\n"
        ));
        out.push_str(PROPOSER_LENS_TABLE);
    } else {
        let floor = super::validator::parallel_integrate_floor(intent, writer_budget);
        if let Some(n) = intent.ticket_count {
            out.push_str(&format!("OPERATOR INTENT: {n} distinct tickets. "));
            if super::validator::parallel_intent_exceeds_capacity(intent, writer_budget) {
                out.push_str(&format!("BUNDLE MODE: group related tickets into {floor} disjoint bundles. Cover every ticket.\n"));
            } else {
                out.push_str("One ticket per integrator.\n");
            }
        }
        if intent.ticket_count.is_some() {
            out.push_str(&format!("Cover the explicit tickets with at least {floor} `role=integrate` tasks when their files are disjoint.\n"));
        }
        out.push_str("PARALLEL FANOUT: independent writers may use writes=true, each owning distinct files. Keep coupled changes with one writer. Review and test after the relevant edits.\n");
    }
}

fn append_planner_output_format(out: &mut String, template: SwarmTemplate) {
    out.push_str("Return a single JSON plan in a ```json block. Optional fields: integrator_agent_id and synthesis_prompt. Use this task shape:\n");
    out.push_str(&format!(
        r#"{{"version":2,"template":"{}","tasks":[{{"id":"t1","agent_id":"<listed id>","role":"<role>","title":"<title>","prompt":"<assignment>","deps":[],"writes":false,"artifacts":[],"done_when":"<criterion>"}}]}}"#,
        template.label()
    ));
    out.push('\n');
}

fn append_planner_memory_hits(
    out: &mut String,
    memory_hits: &[nit_core::MissionHit],
    workspace_root: &Path,
) {
    if memory_hits.is_empty() {
        return;
    }
    out.push_str(
        "\nPrior similar missions (read-only context — do not re-plan these, use as precedent):\n",
    );
    for hit in memory_hits.iter() {
        let m = &hit.mission;
        out.push_str(&format!(
            "- {} [{}, {}]: {}\n",
            m.mission_id, m.template, m.status, m.title
        ));
        for s in m.task_summaries.iter().take(3) {
            out.push_str(&format!("    * {}\n", truncate_chars(s, 180)));
        }
        if m.files_touched.is_empty() {
            continue;
        }
        // Filter out paths that no longer exist in the current spawn
        // workspace. Without this, a polluted `.nit/swarm` index (e.g.
        // mission memory carried over from a prior, different workspace)
        // bleeds nit-internal paths into the planner — which then echoes
        // them into integrate task_prompts. The self-reinforcing leak
        // loop the operator hit on dotbox.
        let preview: Vec<&String> = m
            .files_touched
            .iter()
            .filter(|p| workspace_root.join(p).exists())
            .take(5)
            .collect();
        if !preview.is_empty() {
            out.push_str(&format!(
                "    files: {}\n",
                preview
                    .iter()
                    .map(|s| s.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }
}

pub(super) const FOLLOWUP_RECENT_MESSAGES_CAP: usize = 20;
const FOLLOWUP_SYNTHESIS_CHARS: usize = 800;
const FOLLOWUP_SCOPE_DISPLAY_CAP: usize = 40;
const FOLLOWUP_MESSAGE_BODY_CHARS: usize = 240;

fn append_followup_context_prelude(
    out: &mut String,
    prior_context: Option<&FollowupContext>,
    recent_messages: &[FollowupMessage],
) {
    let Some(ctx) = prior_context else {
        return;
    };
    out.push_str("\n## PREVIOUS RUN (follow-up context — read before planning)\n");

    let failed = ctx.report_status.as_deref().is_some_and(|s| {
        s.eq_ignore_ascii_case("FAILED")
            || s.eq_ignore_ascii_case("ABORTED")
            || s.to_uppercase().contains("FAIL")
    });
    if failed {
        out.push_str("\n⚠ Prior run did NOT succeed (status=");
        out.push_str(ctx.report_status.as_deref().unwrap_or("unknown"));
        out.push_str("). Treat artifacts below as PROPOSED work, not landed work.\n");
    }
    if let Some(prior) = ctx.prior_mission_kind {
        out.push_str(&format!(
            "Note: follow-up switched mission kind from `{}` to `{}`.\n",
            prior.label(),
            ctx.mission_kind.label(),
        ));
    }

    out.push_str(&format!(
        "- Mission kind: `{}`\n- Template: `{}`\n- Gate selection: `{}`\n",
        ctx.mission_kind.label(),
        ctx.template.label(),
        ctx.gate_selection,
    ));
    if let Some(status) = ctx.report_status.as_deref() {
        out.push_str(&format!("- Final status: `{status}`\n"));
    }

    if let Some(gate_report) = ctx.gate_report.as_ref() {
        append_followup_gate_results(out, gate_report);
    }
    if let Some(report) = ctx.report_output.as_deref() {
        out.push_str("\n### Prior synthesis (excerpt)\n");
        out.push_str(truncate_chars(report.trim(), FOLLOWUP_SYNTHESIS_CHARS).trim());
        out.push('\n');
    }
    if !ctx.tasks.is_empty() {
        append_followup_task_artifacts(out, &ctx.tasks);
    }
    if !ctx.scope_files.is_empty() {
        append_followup_scope_files(out, &ctx.scope_files);
    }
    if !recent_messages.is_empty() {
        append_followup_messages(out, recent_messages);
    }
}

fn append_followup_gate_results(out: &mut String, gate_report: &GateReport) {
    out.push_str("\n### Prior gate results (red lines first)\n");
    let mut gates: Vec<_> = gate_report.gates.iter().collect();
    gates.sort_by_key(|g| g.ui_status() == "PASS");
    for gate in gates {
        out.push_str(&format!("- {}: {}\n", gate.name, gate.ui_status()));
    }
}

fn append_followup_task_artifacts(out: &mut String, tasks: &[FollowupTaskSnapshot]) {
    out.push_str("\n### Prior task artifacts\n");
    for task in tasks {
        let role = task.role.as_deref().unwrap_or("(no role)");
        let headline = if task.headline.is_empty() {
            "(no notes)"
        } else {
            task.headline.as_str()
        };
        out.push_str(&format!(
            "- `{}` — {} ({} / {}): {}\n",
            task.id, task.title, role, task.agent_id, headline
        ));
    }
}

fn append_followup_scope_files(out: &mut String, scope_files: &[String]) {
    out.push_str(&format!(
        "\n### Prior scope (skip re-scan — already known: {} files)\n",
        scope_files.len(),
    ));
    for path in scope_files.iter().take(FOLLOWUP_SCOPE_DISPLAY_CAP) {
        out.push_str(&format!("  - {path}\n"));
    }
    if scope_files.len() > FOLLOWUP_SCOPE_DISPLAY_CAP {
        out.push_str(&format!(
            "  - … and {} more\n",
            scope_files.len() - FOLLOWUP_SCOPE_DISPLAY_CAP
        ));
    }
}

fn append_followup_messages(out: &mut String, messages: &[FollowupMessage]) {
    out.push_str(&format!(
        "\n### Recent conversation trace (most recent {} of ≤{} messages, oldest first)\n",
        messages.len(),
        FOLLOWUP_RECENT_MESSAGES_CAP,
    ));
    for msg in messages {
        let who = msg.agent_id.as_deref().unwrap_or("operator");
        let kind = msg
            .kind
            .as_deref()
            .map(|k| format!(" [{k}]"))
            .unwrap_or_default();
        let text = truncate_chars(msg.text.trim(), FOLLOWUP_MESSAGE_BODY_CHARS);
        out.push_str(&format!("- {who}{kind}: {text}\n"));
    }
}

const REPLY_ONLY: &str = "Read-only. Inspect referenced workspace files with a file reader or read-only commands such as cat. Do not edit files, run project code or take external actions. Identify missing inputs instead of guessing.";

pub(crate) fn role_contract_lines(role: &str) -> &'static [&'static str] {
    match role {
        "analyze" => &[
            "Trace your assigned case or transform the input into the requested result. Show how the evidence leads to each conclusion. Separate observed facts from assumptions.",
            REPLY_ONLY,
        ],
        "draft" => &[
            "Write the requested content in your reply. Follow the intended audience, format and length. Mark unresolved details for the next person.",
            REPLY_ONLY,
        ],
        "check" => &[
            "Compare the result with each acceptance criterion. Read the original inputs yourself when available. Report met, unmet or unknown with supporting evidence or a concrete counterexample. This is advisory. Do not start verification or request a retry.",
            "Check the actual drafts, including task-specific updates. Give findings, not a replacement draft. Flag uncertainty about later details rather than removing them.",
            REPLY_ONLY,
        ],
        "propose" => &[
            "GENOME-AWARE PROPOSAL: propose one alternative for the intended audience. For code, check any GENOME LANDSCAPE against source and tests.",
            "RECOMMENDATION COVERAGE: Report only findings supported by the source. Give key tradeoffs and a way to check the result.",
            "Read-only. Do NOT run tests, builds, type-checkers, formatters or lints. Leave selection and implementation to others.",
        ],
        "research" => &[
            "Compare papers, docs, web resources and prior findings. Cite evidence for the best strategy candidates. Read-only survey. Do NOT run tests, builds, lints, formatters or CI.",
        ],
        COMPUTATIONAL_RESEARCH_ROLE => &[
            "Use simulations, modeling, numerical methods, optimization or other reproducible research workflows. Report commands and results. Read-only analysis. Do NOT run project tests, builds, lints or CI.",
        ],
        "judge" => &[
            "DECISION AXES: compare all proposals on correctness, scope, failure modes and simplicity. Pick one plan with acceptance criteria and verification steps.",
            "LANDSCAPE-AWARE JUDGING: weigh the evidence against the requested criteria. For code, check source and tests. Your verdict binds the writer. The files list is advisory unless NIT_STRICT_CHECKLIST enables retries.",
            "Text analysis only. Do not edit. Do NOT run tests, builds, lints, formatters or any verification.",
        ],
        "integrate" => &[
            "Combine the supplied work into the requested deliverable. Resolve inconsistencies, preserve sources and flag unsupported claims. Apply the following code guidance only to code changes.",
            "Implement the full judge verdict or proposal within your assignment. Preserve approved names and paths. Wire changes end to end. Inspect changed branches and their tests. No deferrals, comment-only source files or incomplete splits. Never pad files. Explain conflicts, audit-only paths and necessary out-of-scope edits.",
            TEST_DISCIPLINE_CLAUSE,
            NO_PADDING_CLAUSE,
        ],
        "review" => &[
            "Check the result against the request and its sources without editing. Report omissions, contradictions and unsupported claims in notes. Apply the following code guidance only to code changes.",
            "Review correctness, UX, maintainability, regressions and missing tests. Cite locations, behavior and test evidence. Report unknowns without editing.",
            TEST_DISCIPLINE_CLAUSE,
            FINDINGS_RETRY_CLAUSE,
        ],
        "test" => &[
            "Verify expected results and edge cases. Separate confirmed outcomes from unrun commands. Report failures without editing.",
            TEST_DISCIPLINE_CLAUSE,
            FINDINGS_RETRY_CLAUSE,
        ],
        _ => &["UNKNOWN ROLE: stay within scope and read-only. Do NOT edit. Do NOT run tests, builds or verification commands."],
    }
}

/// Claude CLI surfaces these as "api_error_status:429" alongside prose like
/// "You've hit your limit · resets ...". Codex uses similar wording. When
/// the quota is exhausted, retrying in-window just burns the task retry
/// budget on calls that will fail immediately — so the swarm should stop.
pub(crate) fn is_provider_rate_limit_failure(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("api_error_status\":429")
        || lower.contains("api_error_status: 429")
        || lower.contains("status: 429")
        || lower.contains("status 429")
        || lower.contains("you've hit your limit")
        || named_model_limit(&lower)
        || lower.contains("rate limit")
        || lower.contains("rate-limited")
        || lower.contains("rate_limit")
        || lower.contains("429 too many requests")
}

// Some CLI banners include the model name between "your" and "limit".
// Require the reset marker. Discussion of a model limit is ordinary work.
fn named_model_limit(lower: &str) -> bool {
    lower.lines().any(|line| {
        line.trim_start()
            .strip_prefix("you've hit your ")
            .and_then(|text| text.split_once(" limit · resets "))
            .is_some_and(|(model, reset)| !model.is_empty() && !reset.trim().is_empty())
    })
}

/// Narrower variant for matching CLI-emitted quota-exhaustion banners that
/// appear in **successful** turn output (i.e. the subprocess exited 0 and
/// the result text contains the limit notice instead of real work). The
/// looser substrings used by `is_provider_rate_limit_failure` ("rate limit",
/// "rate_limit") would false-positive on assistant prose discussing rate
/// limiting as a topic — those are safe inside a known-failure message but
/// not against arbitrary completion text. Match only the distinctive
/// CLI-emitted phrases.
pub(crate) fn is_provider_quota_exhausted_in_result(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    (lower.contains("you've hit your limit") && lower.contains("resets"))
        || named_model_limit(&lower)
        || lower.contains("api_error_status\":429")
        || lower.contains("api_error_status: 429")
        || lower.contains("429 too many requests")
}

/// Extract cargo crate names from `crates/<name>/...` paths. Returns a sorted
/// de-duplicated list. Non-crates paths are ignored. Used to scope test/review
/// agents to only the packages the swarm actually touched.
fn crate_names_from_paths(paths: &[String]) -> Vec<String> {
    use std::collections::BTreeSet;
    let mut set: BTreeSet<String> = BTreeSet::new();
    for p in paths {
        let p = p.trim();
        let p = p.strip_prefix("./").unwrap_or(p);
        let Some(rest) = p.strip_prefix("crates/") else {
            continue;
        };
        let Some(name) = rest.split('/').next() else {
            continue;
        };
        if !name.is_empty() {
            set.insert(name.to_string());
        }
    }
    set.into_iter().collect()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn wrap_task_prompt(
    root_prompt: &str,
    mission_kind: SwarmMissionKind,
    task: &SwarmTask,
    deps: Option<super::budgets::DependencyContext<'_>>,
    scope_files: &[String],
    spawn_cwd: &Path,
    shard_files: Option<&[String]>,
    proposers_skipped: bool,
) -> String {
    let mut out = String::with_capacity(root_prompt.len() + task.task_prompt.len() + 1024);
    let role = task.role.as_deref().and_then(normalize_role_label);
    let role = role.as_deref();
    // A proposal or decision can be the requested answer. Only implementation
    // handoffs need the writer's file checklist and mandatory artifacts.
    let reply_handoff = matches!(role, Some("propose" | "judge"))
        && !task.writes
        && super::intent::read_only_request(root_prompt);
    append_task_continuation_preamble(&mut out, task);
    append_task_header(&mut out, task);
    append_task_execution_mode(&mut out, task);
    append_task_mission_contract(&mut out, mission_kind);
    if reply_handoff {
        let instruction = if role == Some("judge") {
            "Compare the proposals against the requested criteria. Explain the decision and flag unsupported claims."
        } else {
            "Present one alternative. Explain the evidence, assumptions and tradeoffs."
        };
        out.push_str(&format!("ROLE CONTRACT:\n{instruction}\n{REPLY_ONLY}\n"));
    } else {
        append_task_role_contract(&mut out, task.writes, role);
    }
    append_task_done_and_artifacts(&mut out, task);

    out.push_str("\nOperator request:\n");
    out.push_str(root_prompt.trim());
    out.push('\n');

    // A shard replaces the full checklist. A read-only integrator may
    // evaluate the plan but must never be told to implement it.
    if role != Some("integrate") || task.writes {
        if task.shard_index.is_some() && task.writes {
            append_task_shard_section(&mut out, task, shard_files);
        } else {
            append_task_scope_section(&mut out, role, scope_files, spawn_cwd, reply_handoff);
        }
    }

    out.push_str("\nYour task:\n");
    out.push_str(task.task_prompt.trim());
    out.push('\n');

    let footer_start = out.len();
    append_task_structured_artifacts(&mut out, task, role, reply_handoff);
    if task.writes {
        out.push_str(&super::delivery::blocked_instruction());
    }
    out.push_str(
        "\nReport results and evidence. On completion emit this once, alone on the final line:\n",
    );
    out.push_str(TASK_COMPLETE_SENTINEL);
    out.push('\n');
    if let Some(deps) = deps {
        let footer = out.split_off(footer_start);
        append_task_dependency_header(
            &mut out,
            role,
            task.writes,
            deps.entries.len(),
            proposers_skipped,
        );
        deps.append(&mut out, task, footer.len());
        out.push_str(&footer);
    }
    out
}

pub(super) fn append_task_continuation_preamble(out: &mut String, task: &SwarmTask) {
    if task.retries == 0 {
        return;
    }
    let structural_gap = !task.compliance_missing_files.is_empty();
    if structural_gap {
        out.push_str(&format!(
            "## CONTINUATION (attempt {}) — STRUCTURAL COMPLIANCE FAILURE\n\
             Review the following missing edits or structural gaps in the declared files.\n",
            task.retries + 1
        ));
        for file in task.compliance_missing_files.iter() {
            out.push_str(&format!("- {file}\n"));
        }
        out.push_str(
            "Finish each missing edit. Explain audit-only decisions and list blockers per file.\n",
        );
    } else {
        out.push_str(&format!(
            "## CONTINUATION (attempt {})\nResume the unfinished work and complete the sign-off below.\n",
            task.retries + 1
        ));
    }
    if let Some(prior) = task.output.as_deref() {
        let prior = prior.trim();
        if !prior.is_empty() {
            out.push_str("\nYour previous partial output (for context):\n");
            out.push_str("```\n");
            out.push_str(&truncate_chars(prior, 4000));
            out.push_str("\n```\n\n");
        }
    }
}

fn append_task_header(out: &mut String, task: &SwarmTask) {
    out.push_str(&format!(
        "SWARM TASK: {} ({})\n",
        task.title.trim(),
        task.id
    ));
    if let Some(role) = task.role.as_deref() {
        if !role.trim().is_empty() {
            out.push_str(&format!("ROLE: {}\n", role.trim()));
        }
    }
}

fn append_task_execution_mode(out: &mut String, task: &SwarmTask) {
    out.push_str("EXECUTION MODE: non-interactive. Finish the assignment or report blockers.\n");
    if task.writes {
        out.push_str("MODE: writer. Check write access first. Preserve unrelated changes.\n");
    } else {
        out.push_str("MODE: read-only (do not edit the workspace)\n");
    }
}

fn append_task_mission_contract(out: &mut String, mission_kind: SwarmMissionKind) {
    if mission_kind.allows_research_roles() {
        out.push_str(&format!("MISSION FOCUS: {}\n", mission_kind.label()));
    }
}

fn append_task_role_contract(out: &mut String, writes: bool, role: Option<&str>) {
    let Some(role) = role else { return };
    out.push_str("ROLE CONTRACT:\n");
    let skill = match role {
        "propose" => "swarm-propose",
        "judge" => "swarm-judge",
        "integrate" => "swarm-integrate",
        "review" => "swarm-review",
        "test" => "swarm-test",
        "research" => "research-evidence",
        COMPUTATIONAL_RESEARCH_ROLE => "research-experiment",
        _ => "",
    };
    if !skill.is_empty() {
        out.push_str(&format!("NitSkill {skill}\n"));
    }
    match (role, writes) {
        ("research" | COMPUTATIONAL_RESEARCH_ROLE, true) => {
            out.push_str("Research WRITER: follow the judge's map. Update ONLY your assigned file with sourced findings. Leave the index to the integrator. Do NOT run project tests, builds, lints or CI.\n");
        }
        ("integrate", false) => {
            out.push_str("Combine the supplied results into the requested answer in your reply. Resolve conflicts and explain uncertainty. Do not edit files.\n")
        }
        _ => {
            for line in role_contract_lines(role) {
                out.push_str(line);
                out.push('\n');
            }
        }
    }
    if matches!(role, "research" | COMPUTATIONAL_RESEARCH_ROLE) {
        out.push_str("RESPONSE FORMAT:\nSources: cite references\nMethods: give reproducible steps\nAssumptions: note uncertainty\nRanked strategies: explain tradeoffs\n");
    }
}

fn append_task_done_and_artifacts(out: &mut String, task: &SwarmTask) {
    if let Some(done_when) = task.done_when.as_deref() {
        if !done_when.trim().is_empty() {
            out.push_str(&format!("DONE WHEN: {}\n", done_when.trim()));
        }
    }
    if !task.artifacts.is_empty() {
        out.push_str("ARTIFACTS:\n");
        for item in task.artifacts.iter() {
            let item = item.trim();
            if item.is_empty() {
                continue;
            }
            out.push_str(&format!("- {item}\n"));
        }
    }
}

fn append_task_scope_section(
    out: &mut String,
    role_kind: Option<&str>,
    scope_files: &[String],
    spawn_cwd: &Path,
    reply_handoff: bool,
) {
    if scope_files.is_empty() {
        return;
    }
    if reply_handoff || matches!(role_kind, Some("analyze" | "draft" | "check")) {
        out.push_str("\nRead-only references. Use only those relevant to your assigned item.\n");
        for path in scope_files {
            out.push_str(&format!("- {path}\n"));
        }
    } else if role_kind == Some("integrate") {
        append_task_integrate_checklist(out, scope_files);
    } else if role_kind == Some("judge") {
        append_task_judge_checklist(out, scope_files);
    } else if role_kind == Some("propose") {
        append_task_propose_scope(out, scope_files);
    } else if matches!(role_kind, Some("test") | Some("review")) && is_cargo_workspace(spawn_cwd) {
        append_task_cargo_scope(out, scope_files, role_kind == Some("test"));
    }
}

fn append_task_shard_section(out: &mut String, task: &SwarmTask, shard_files: Option<&[String]>) {
    let Some((idx, total)) = task.shard_index else {
        return;
    };
    out.push_str(&format!("\n## YOUR SHARD ({idx}/{total})\n"));
    let Some(files) = shard_files.filter(|files| !files.is_empty()) else {
        out.push_str("Empty shard. Report the missing assignment without editing.\n");
        return;
    };
    out.push_str("Modify ONLY the files in the shard list below. Account for each file.\n");
    out.push_str(&format!(
        "\nShard files ({} total in this shard):\n",
        files.len()
    ));
    for (i, path) in files.iter().enumerate() {
        out.push_str(&format!("{}. {path}\n", i + 1));
    }
}

fn append_task_integrate_checklist(out: &mut String, scope_files: &[String]) {
    out.push_str("\n## FILE CHECKLIST (informational hint)\n");
    out.push_str(
        "Inspect candidates from propose/judge `swarm_artifacts.files` against the verdict. Explain unchanged files under `audit-only`.\n",
    );
    for (i, path) in scope_files.iter().enumerate() {
        out.push_str(&format!("{}. {path}\n", i + 1));
    }
}

fn append_task_propose_scope(out: &mut String, scope_files: &[String]) {
    out.push_str("\n## SCOPE — files in the target module\n");
    out.push_str("Your proposal must cover ALL of these files (no exceptions):\n");
    for (i, path) in scope_files.iter().enumerate() {
        out.push_str(&format!("{}. {path}\n", i + 1));
    }
}

/// Judge-facing view of what the proposers nominated. Renders the
/// proposer-only union so the judge can see — at decision time — every
/// path that was suggested upstream, then explicitly choose which set
/// becomes the integrator's FILE CHECKLIST via its own
/// `swarm_artifacts.files` array.
///
/// As of v0.2.10, the judge's `files` array is **authoritative** when
/// non-empty: `aggregate_judge_or_proposer_files` returns just the
/// judge's list, dropping proposer paths the judge omitted. The block
/// describes that contract explicitly so the judge sets its array
/// deliberately — the prior visibility-only behavior left the judge
/// believing it could only ADD via prose, when the runtime semantics
/// now let it ADD, REMOVE, or REPLACE the entire scope mechanically.
///
/// Operator-observed failure that drove this: when a proposer's
/// rejected split-plan paths stayed in the proposer's `files` array,
/// the union pulled them into the integrator's checklist and the
/// integrator was forced into a no-win loop — three re-dispatches,
/// ending with the integrator executing the rejected split just to
/// clear the gate. The judge's `files` array now BEING the checklist
/// closes that gap end-to-end (prompt + compliance check both honor
/// the same authority rule).
///
/// No block is rendered when no proposer artifacts have published
/// (`scope_files.is_empty()` after aggregation) — usually means the
/// judge is dispatching before its proposer deps have completed, in
/// which case there's nothing to show yet.
fn append_task_judge_checklist(out: &mut String, scope_files: &[String]) {
    if scope_files.is_empty() {
        return;
    }
    out.push_str("\n## PROPOSER-NOMINATED FILES (your authoritative selection set)\n");
    out.push_str("Your nonempty `files` array replaces this list. Include accepted and new paths, omit rejected ones. An empty array falls back to the proposer union.\n");
    for (i, path) in scope_files.iter().enumerate() {
        out.push_str(&format!("{}. {path}\n", i + 1));
    }
}

// Inject the exact crate scope so test/review agents can't drift into
// `cargo test --all`. Only emit on actual cargo workspaces — a workspace
// can contain a `crates/` directory without being a Cargo workspace
// (vendored deps, monorepos with non-Rust subdirs, dotfiles repos that
// happen to share a token); injecting `cargo test -p <name>` into a
// non-Rust agent's prompt is the leak the operator reported on dotbox.
fn append_task_cargo_scope(out: &mut String, scope_files: &[String], is_test: bool) {
    let crates = crate_names_from_paths(scope_files);
    if crates.is_empty() {
        return;
    }
    out.push_str("\n## SCOPE — crates touched by this mission\n");
    out.push_str(
        "These are the ONLY crates you may exercise. Do NOT widen to workspace-wide (`--all` / `--workspace`) under any circumstance, even \"just to be safe\".\n",
    );
    for c in &crates {
        out.push_str(&format!("- {c}\n"));
    }
    out.push_str("\nREQUIRED COMMANDS (use exactly these; do not add `--all` or `--workspace`):\n");
    let pkg_flags: String = crates.iter().map(|c| format!(" -p {c}")).collect();
    if is_test {
        out.push_str(&format!(
            "- `cargo test{pkg_flags}` — run the scoped test suite.\n"
        ));
    } else {
        out.push_str(&format!(
            "- `cargo test{pkg_flags}` — if you need to confirm tests still pass.\n"
        ));
        out.push_str(&format!(
            "- `cargo clippy{pkg_flags} --all-targets -- -D warnings` — lint only the touched crates.\n"
        ));
    }
    out.push_str(
        "If a targeted command fails, report the failure and STOP — do not broaden the scope to diagnose.\n",
    );
}

fn append_task_dependency_header(
    out: &mut String,
    role_kind: Option<&str>,
    writes: bool,
    count: usize,
    proposers_skipped: bool,
) {
    if role_kind == Some("judge") {
        out.push_str(&format!(
            "\nDependency outputs ({count} proposals to evaluate):\n"
        ));
    } else if role_kind == Some("integrate") && writes {
        out.push_str("\n## IMPLEMENTATION PLAN (BINDING within your assigned scope)\n");
        if proposers_skipped {
            out.push_str(
                "Proposer outputs are intentionally omitted. Use the consolidated verdict. Originals: .nit/swarm/<mission>/tasks/propose-*\n",
            );
        }
    } else {
        out.push_str("\nDependency outputs:\n");
    }
}

fn append_task_structured_artifacts(
    out: &mut String,
    task: &SwarmTask,
    role: Option<&str>,
    reply_handoff: bool,
) {
    let handoff = !reply_handoff && matches!(role, Some("propose" | "judge"));
    let verifier = matches!(role, Some("test" | "review"));
    if task.artifacts.is_empty() && !handoff && !task.writes && !verifier {
        return;
    }
    out.push_str("\n## STRUCTURED ARTIFACTS (REQUIRED)\nInclude a JSON block before sign-off (NitSkill swarm-handoff). Use relevant keys only.\n```json\n");
    let id = serde_json::to_string(&task.id).expect("string id");
    let findings = if verifier { r#","findings":[]"# } else { "" };
    out.push_str(&format!(r#"{{"type":"swarm_artifacts","version":1,"task_id":{id},"summary":"<result>","artifacts":{{"files":[],"diffs":[],"commands":[],"risks":[],"notes":[]{findings}}}}}"#));
    out.push_str("\n```\n");
    if task.writes {
        out.push_str("List only created or updated workspace-relative paths in `files`. Give path and summary per diff. Put deletions, audits and no-ops in `notes`.\n");
    } else if handoff {
        out.push_str("Include EVERY file the integrator must MODIFY or CREATE in `files`. Put paths read for context and AUDIT-ONLY decisions in `notes`.\n");
    } else if reply_handoff || matches!(role, Some("analyze" | "draft" | "check")) {
        out.push_str("Keep the result in your reply. Put evidence and open questions in `notes`. Leave `files`, `diffs` and `commands` empty.\n");
    }
}

pub(super) fn build_synthesis_prompt(state: &AppState, run: &SwarmRun) -> String {
    let has_reviewer = run_has_reviewer_role(run);
    let mut out = String::new();
    append_synthesis_constraints(&mut out, has_reviewer);
    out.push_str("Operator request:\n");
    out.push_str(run.root_prompt.trim());
    out.push_str("\n\nAgent outputs:\n");
    let summarized = super::work_groups::summarized(run);
    if !summarized.is_empty() {
        out.push_str("Combined reports summarize their inputs. Treat these as reported findings and flag evidence gaps.\n");
    }
    let mut reports = Vec::new();
    for task in &run.tasks {
        if summarized.contains(task.id.as_str())
            && task.state == SwarmTaskState::Done
            && !task.failed
            && !task.expected_artifacts_missing
            && !run.mail.updated_by_operator.contains(&task.id)
        {
            continue;
        }
        reports.push(synthesis_report(run, task));
    }
    let room = super::input::room(Some(state), &run.planner_agent_id);
    let mut footer = String::new();
    append_synthesis_footer(&mut footer, state, run, room);
    let mut space = room.saturating_sub(out.len() + footer.len());
    let mut board = String::new();
    // Only checks explicitly addressed to the board may reach this
    // prompt. Direct task mail is private to its designated successor.
    if !run.tasks.iter().any(|t| t.id == "board") {
        let checks = run.mail.board_checks();
        let mut check_room = super::input::auxiliary_room(space, &reports);
        super::evidence::append(&mut board, &mut [], &checks, &mut check_room);
        space -= board.len();
    }
    super::input::append(&mut out, &reports, space);
    out.push_str(&board);
    out.push_str(&footer);
    out
}

fn append_synthesis_footer(out: &mut String, state: &AppState, run: &SwarmRun, room: usize) {
    append_synthesis_gates(out, state, run, room);
    if let Some(extra) = run.synthesis_prompt.as_deref() {
        out.push_str("\n\nSynthesis notes:\n");
        out.push_str(extra.trim());
        out.push('\n');
    }
    if !run.mail.updated_by_operator.is_empty() {
        let mut updated = run
            .tasks
            .iter()
            .filter(|t| {
                t.state == SwarmTaskState::Done && run.mail.updated_by_operator.contains(&t.id)
            })
            .peekable();
        if updated.peek().is_some() {
            out.push_str("\nThe operator gave later instructions to these tasks:");
            for task in updated {
                out.push(' ');
                out.push_str(&task.id);
            }
            out.push_str(". Preserve their updated details only in the corresponding outputs. Use the revised drafts as the source for final wording, even when a check omits a detail. Flag unresolved conflicts. A follow-up is not proof of correctness.\n");
        }
    }
    out.push_str(
        "\nReport actual results, failed gates, missing tests and open work. Text only.\n",
    );
}

fn run_has_reviewer_role(run: &SwarmRun) -> bool {
    run.tasks.iter().any(|t| {
        t.role
            .as_deref()
            .map(|r| {
                let r = r.trim();
                r.eq_ignore_ascii_case("review") || r.eq_ignore_ascii_case("test")
            })
            .unwrap_or(false)
    })
}

fn append_synthesis_constraints(out: &mut String, has_reviewer: bool) {
    out.push_str("You are the SWARM SYNTHESIZER. Answer from the reports below. No tools, commands, edits or patches. Distinguish verified outcomes from claims.\n");
    if has_reviewer {
        out.push_str("Include the review/test agent's findings and any gaps.\n");
    } else {
        out.push_str("No dedicated review/test agent. Flag missing verification.\n");
    }
}

fn synthesis_report<'a>(run: &SwarmRun, task: &'a SwarmTask) -> super::input::Report<'a> {
    let mut out = String::new();
    out.push_str(&format!(
        "\n---\nAGENT: {}\nTASK: {} ({})\n",
        task.agent_id,
        task.title.trim(),
        task.id
    ));
    if let Some(role) = task.role.as_deref() {
        if !role.trim().is_empty() {
            out.push_str(&format!("ROLE: {}\n", role.trim()));
        }
    }
    if !task.deps.is_empty() {
        out.push_str(&format!("DEPS: {}\n", task.deps.join(", ")));
    }
    out.push_str(&format!(
        "STATUS: {}\n",
        task_state_synthesis_label(task.state)
    ));
    let mut body = task
        .output
        .as_deref()
        .map(super::task_mail::ordinary)
        .unwrap_or_else(|| "(no output)".into());
    if let Some(summary) = task_artifacts_summary_for_prompt(task, &run.mission_id) {
        body = format!("ARTIFACTS:\n{}\n{}", summary.trim(), body.trim()).into();
    } else if task.expected_artifacts_missing {
        out.push_str("ARTIFACTS: expected but missing parseable swarm_artifacts JSON block\n");
    }
    super::input::Report {
        header: out,
        body,
        priority: task.state == SwarmTaskState::Failed
            || task.role.as_deref() == Some("judge")
            || run.mail.updated_by_operator.contains(&task.id),
    }
}

fn task_state_synthesis_label(state: SwarmTaskState) -> &'static str {
    match state {
        SwarmTaskState::Done => "DONE",
        SwarmTaskState::Failed => "FAILED",
        SwarmTaskState::Skipped => "SKIPPED",
        SwarmTaskState::Pending => "PENDING",
        SwarmTaskState::Ready => "READY",
        SwarmTaskState::Dispatched => "QUEUED",
        SwarmTaskState::Running => "RUNNING",
    }
}

fn append_synthesis_gates(out: &mut String, state: &AppState, run: &SwarmRun, room: usize) {
    let Some(label) = run_gates_label(run) else {
        return;
    };
    out.push_str("\n\nVerification gates:\n");
    out.push_str(&format!("Bundle: {label}\n"));
    // One copy of each command and result. Bound optional logs so a
    // verbose verifier cannot displace the judge or the source reports.
    let gates = dashboard_gate_rows(state, run);
    let log_chars = SWARM_VERIFY_MAX_CHARS.min(room / 32);
    let per_gate = log_chars / gates.len().max(1);
    for gate in &gates {
        out.push_str(&format!(
            "- {}: {} ({})\n",
            gate.name, gate.status, gate.command
        ));
        if let Some(note) = gate.notes.as_deref().filter(|s| !s.trim().is_empty()) {
            out.push_str(&truncate_chars(note.trim(), per_gate));
            out.push('\n');
        }
    }
    if let Some(report) = run.gate_report.as_ref() {
        out.push_str(&format!(
            "Overall verification passed: {}\n",
            report.overall_ok
        ));
    } else {
        out.push_str("Structured report: (missing)\n");
        if let Some(output) = run.gate_output.as_deref() {
            out.push_str("\nVerifier raw output (truncated):\n");
            out.push_str(&truncate_chars(output, log_chars));
            out.push('\n');
        }
    }
}

#[cfg(test)]
#[path = "../tests/swarm_general_roles.rs"]
mod general_roles;
