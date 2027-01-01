use std::collections::HashMap;

use nit_core::{AgentBusEvent, AppState, MissionPhase};

use super::repair::{build_repair_prompt, evaluate_repair_round};
use super::validator::{must_fix, validate_plan, Severity, ValidationContext, Violation};
use super::{
    abort_swarm_plan_preflight, analyze_swarm_dag, apply_role_dependency_ordering,
    build_synthesis_prompt, build_verify_prompt, cleanup_swarm_clones_for_mission,
    dispatch_ready_tasks_in, emit_parallel_deps_auto_repair_signals, emit_unresolved_dep_signals,
    ensure_deps_resolve, ensure_integrate_task, ensure_judge_task_for_multi_proposer,
    fallback_tasks, gate_bundle_label, initialize_task_graph, is_chat_clone_agent_id,
    is_provider_rate_limit_failure, mark_task_finished, mark_task_running, maybe_resolve_deadlock,
    parse_gate_report, parse_plan_from_planner, push_system_message_to_mission,
    read_workspace_dag_validation_mode, refresh_task_readiness, repair_swarm_dag, run_gates_label,
    shard_integrate_for_large_scope, structural_compliance_missing_files, structural_split_gaps,
    tag_last_agent_message_kind, tasks_terminal_count, try_dispatch_gate_retry,
    update_mission_final, update_mission_phase, update_mission_status, ParsedSwarmPlan,
    SwarmArtifactFocus, SwarmDagValidationMode, SwarmDispatch, SwarmEventOutcome, SwarmRun,
    SwarmRuntime, SwarmStage, SwarmTaskState, DEFAULT_DAG_VALIDATION_MODE, REPAIR_RETRY_LIMIT,
};

// An unsigned reply gets bounded continuation attempts, then fails.
const MAX_CONTINUATION_RETRIES: u8 = 2;

/// Accept the marker exactly once, alone on the final nonblank line.
pub(super) fn has_final_signoff(message: &str) -> bool {
    let Some((before, after)) = message.split_once(super::prompts::TASK_COMPLETE_SENTINEL) else {
        return false;
    };
    after.trim().is_empty()
        && before
            .rsplit('\n')
            .next()
            .is_some_and(|s| s.trim().is_empty())
}

impl SwarmRuntime {
    pub fn handle_event(
        &mut self,
        state: &mut AppState,
        event: &AgentBusEvent,
    ) -> Vec<SwarmDispatch> {
        self.handle_event_outcome(state, event).dispatches
    }

    pub(crate) fn handle_event_outcome(
        &mut self,
        state: &mut AppState,
        event: &AgentBusEvent,
    ) -> SwarmEventOutcome {
        let mut outcome = SwarmEventOutcome::default();

        // Chat clones are ad-hoc; they must never interact with swarm runs.
        if event_agent_id(event).is_some_and(is_chat_clone_agent_id) {
            return outcome;
        }

        match event {
            AgentBusEvent::FileWrite {
                agent_id,
                mission_id: Some(mid),
                path,
            } => self.record_task_write(mid, agent_id, path),
            AgentBusEvent::OperatorFollowupInput {
                agent_id,
                mission_id,
                receipt_ids,
            } => self.provider_input(mission_id, agent_id, receipt_ids),
            AgentBusEvent::TurnStarted {
                agent_id,
                mission_id: Some(mid),
                ..
            } => {
                self.handle_turn_started(state, mid, agent_id);
            }
            AgentBusEvent::TurnCompleted {
                agent_id,
                mission_id: Some(mid),
                message,
                ..
            } => {
                if self.awaiting_provider_input(mid, agent_id) {
                    return outcome;
                }
                if let Some(dispatch) =
                    self.finish_followup_turn(state, mid, agent_id, true, message)
                {
                    outcome.dispatches.push(dispatch);
                } else {
                    self.handle_turn_completed(state, &mut outcome, mid, agent_id, message);
                }
                self.close_undelivered(state, mid);
            }
            AgentBusEvent::TurnFailed {
                agent_id,
                mission_id: Some(mid),
                message,
                ..
            } => {
                self.finish_followup_turn(state, mid, agent_id, false, message);
                self.handle_turn_failed(state, &mut outcome, mid, agent_id, message);
                self.close_undelivered(state, mid);
            }
            _ => {}
        }

        // Each event belongs to one mission. Wait for the scheduler to
        // commit its choices, including substitutions and review repairs.
        // Verification also dispatches here, outside the task graph.
        if let Some(run) = outcome
            .dispatches
            .first()
            .and_then(|d| self.runs.get(&d.mission_id))
        {
            super::clones::materialize_clones(
                state,
                run,
                outcome.dispatches.iter().map(|d| d.agent_id.as_str()),
            );
        }
        for dispatch in &mut outcome.dispatches {
            self.attach_followups(state, dispatch);
        }
        outcome
    }

    fn handle_turn_started(&mut self, state: &mut AppState, mid: &str, agent_id: &str) {
        if let Some(run) = self.runs.get_mut(mid) {
            if mark_task_running(run, agent_id) {
                self.pending_task_starts.insert(mid.to_owned());
            }
            update_mission_status(state, run, None);
        }
    }

    fn handle_turn_completed(
        &mut self,
        state: &mut AppState,
        outcome: &mut SwarmEventOutcome,
        mid: &str,
        agent_id: &str,
        message: &str,
    ) {
        let Some(mut run) = self.runs.remove(mid) else {
            return;
        };
        let fate = match run.stage {
            SwarmStage::Planning if agent_id == run.planner_agent_id => handle_completed_planning(
                state,
                outcome,
                &mut run,
                agent_id,
                message,
                self.legacy_planner,
            ),
            SwarmStage::Executing => handle_completed_executing(
                state,
                outcome,
                &mut run,
                agent_id,
                message,
                self.followups.get(mid),
                self.task_writes.get(mid),
            ),
            SwarmStage::Verifying => {
                handle_completed_verifying(state, outcome, &mut run, agent_id, message)
            }
            SwarmStage::Synthesizing if agent_id == run.planner_agent_id => {
                handle_completed_synthesizing(self, state, outcome, &mut run, agent_id, message)
            }
            _ => RunFate::Active,
        };
        self.commit_fate(mid, run, fate);
    }

    fn handle_turn_failed(
        &mut self,
        state: &mut AppState,
        outcome: &mut SwarmEventOutcome,
        mid: &str,
        agent_id: &str,
        message: &str,
    ) {
        let Some(mut run) = self.runs.remove(mid) else {
            return;
        };
        let fate = match run.stage {
            SwarmStage::Planning if agent_id == run.planner_agent_id => {
                handle_failed_planning(state, outcome, &mut run, agent_id, message)
            }
            SwarmStage::Executing => handle_failed_executing(
                state,
                outcome,
                &mut run,
                agent_id,
                message,
                self.followups.get(mid),
                self.task_writes.get(mid),
            ),
            SwarmStage::Verifying => {
                handle_failed_verifying(state, outcome, &mut run, agent_id, message)
            }
            SwarmStage::Synthesizing if agent_id == run.planner_agent_id => {
                handle_failed_synthesizing(state, outcome, &mut run, agent_id, message)
            }
            _ => RunFate::Active,
        };
        self.commit_fate(mid, run, fate);
    }

    fn commit_fate(&mut self, mid: &str, run: SwarmRun, fate: RunFate) {
        match fate {
            RunFate::Active => {
                self.runs.insert(mid.to_string(), run);
            }
            RunFate::Completed => {
                self.completed_runs.insert(mid.to_string(), run);
            }
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum RunFate {
    Active,
    Completed,
}

fn event_agent_id(event: &AgentBusEvent) -> Option<&str> {
    match event {
        AgentBusEvent::TurnStarted { agent_id, .. }
        | AgentBusEvent::TurnCompleted { agent_id, .. }
        | AgentBusEvent::TurnFailed { agent_id, .. } => Some(agent_id.as_str()),
        _ => None,
    }
}

// Only explicitly requested Parallel runs can grant multiple agents
// write access. A large file count does not change the role policy.
pub(super) fn allows_multiple_integrators(run: &SwarmRun) -> bool {
    matches!(run.launch, super::SwarmLaunch::Requested)
        && matches!(run.template, super::SwarmTemplate::Parallel)
}

fn handle_completed_planning(
    state: &mut AppState,
    outcome: &mut SwarmEventOutcome,
    run: &mut SwarmRun,
    agent_id: &str,
    message: &str,
    legacy_planner: bool,
) -> RunFate {
    tag_last_agent_message_kind(state, agent_id, &run.mission_id, "plan");
    let available = non_planner_agents(run);
    let multi_integrator = allows_multiple_integrators(run);
    let parsed = parse_plan_from_planner(
        message,
        run.template,
        run.mission_kind,
        &run.root_prompt,
        &available,
        run.integrator_agent_id.as_deref(),
        run.has_fixed_integrator(),
        multi_integrator,
    );

    if legacy_planner {
        return finalize_plan(state, outcome, run, parsed, &available, multi_integrator);
    }

    match dispatch_repair_or_finalize(state, run, message, &parsed, &available) {
        RepairDecision::Finalize => {
            finalize_plan(state, outcome, run, parsed, &available, multi_integrator)
        }
        RepairDecision::DispatchRepair(prompt) => {
            outcome.dispatches.push(SwarmDispatch {
                read_only: true,
                agent_id: run.planner_agent_id.clone(),
                mission_id: run.mission_id.clone(),
                prompt,
                task_role: None,
            });
            RunFate::Active
        }
        RepairDecision::ExhaustedFallback => {
            // The exhaustion branch already pushed a system message naming
            // the surviving violation set; finalize with whatever the
            // planner gave us so the swarm can still make progress.
            finalize_plan(state, outcome, run, parsed, &available, multi_integrator)
        }
    }
}

enum RepairDecision {
    Finalize,
    DispatchRepair(String),
    ExhaustedFallback,
}

// Stashes the raw planner JSON (when extractable) so the repair prompt can
// quote the prior plan verbatim instead of asking the planner to remember
// what it produced. Stored on the run, not in the closure, so a subsequent
// failed planner turn doesn't lose the last good draft.
fn stash_plan_json(run: &mut SwarmRun, planner_message: &str) {
    if let Some(json) = super::extract_json_code_block(planner_message) {
        run.last_plan_json = Some(json);
    }
}

/// Validate and order tasks against the same writer. An unlocked suggestion
/// can yield to an authorized implementation task, never just a planner label.
fn planned_integrator<'a>(run: &'a SwarmRun, parsed: &'a ParsedSwarmPlan) -> Option<&'a str> {
    let suggested = run.integrator_agent_id.as_deref();
    if run.has_fixed_integrator() {
        return suggested;
    }
    parsed
        .integrator_agent_id
        .as_deref()
        .filter(|id| {
            parsed
                .tasks
                .iter()
                .any(|task| task.agent_id == *id && task.is_implementation_writer())
        })
        .or(suggested)
}

fn dispatch_repair_or_finalize(
    state: &mut AppState,
    run: &mut SwarmRun,
    planner_message: &str,
    parsed: &ParsedSwarmPlan,
    available: &[String],
) -> RepairDecision {
    let integrator = planned_integrator(run, parsed);
    let role_hints = collect_role_hints(state, available, integrator);
    // Detect operator-intent (ticket count, structured-list flag) so
    // the parallel-template fanout invariant has something to check
    // against. Heuristic only — see `swarm/intent.rs`. Recomputed per
    // repair round; the prompt doesn't change so the result is stable.
    let intent = super::intent::writer_intent(run.root_prompt.as_str());
    let ctx = ValidationContext {
        tasks: parsed.tasks.as_slice(),
        available_agents: available,
        integrator_agent_id: integrator,
        role_hints: &role_hints,
        template: run.template,
        mission_kind: run.mission_kind,
        root_prompt: run.root_prompt.as_str(),
        intent,
    };
    let all_violations = validate_plan(&ctx);
    surface_advisory_violations(state, run, &all_violations);
    let blockers = must_fix(&all_violations);
    if blockers.is_empty() {
        return RepairDecision::Finalize;
    }

    if run.repair_round >= REPAIR_RETRY_LIMIT {
        announce_repair_exhausted(state, run, &blockers);
        return RepairDecision::ExhaustedFallback;
    }

    if run.repair_round > 0 {
        let outcome = evaluate_repair_round(&run.prior_violations, &blockers);
        if !outcome.strictly_improved && outcome.same_violations_persist {
            announce_repair_stuck(state, run, &blockers);
            return RepairDecision::ExhaustedFallback;
        }
    }

    stash_plan_json(run, planner_message);
    let prior_json = run.last_plan_json.clone().unwrap_or_default();
    let repair_prompt = build_repair_prompt(
        run.root_prompt.as_str(),
        prior_json.as_str(),
        &blockers,
        run.repair_round + 1,
        REPAIR_RETRY_LIMIT,
    );
    run.repair_round = run.repair_round.saturating_add(1);
    run.prior_violations = blockers.clone();
    announce_repair_round(state, run, &blockers);
    RepairDecision::DispatchRepair(repair_prompt)
}

fn collect_role_hints(
    state: &AppState,
    available: &[String],
    integrator: Option<&str>,
) -> HashMap<String, String> {
    let mut hints = HashMap::new();
    for agent_id in available {
        let Some(role) =
            super::direct_role_hint_for_agent(&state.agents.swarm_role_by_agent_id, agent_id)
        else {
            continue;
        };
        // Other integrate hints become flexible once a writer is chosen.
        // Asking for them in repair would contradict the writer assignment.
        if role == "integrate" && integrator.is_some_and(|id| id != agent_id) {
            continue;
        }
        hints.insert(agent_id.clone(), role);
    }
    hints
}

fn surface_advisory_violations(state: &mut AppState, run: &SwarmRun, all: &[Violation]) {
    let advisories: Vec<&Violation> = all
        .iter()
        .filter(|v| matches!(v.severity, Severity::Advisory))
        .collect();
    if advisories.is_empty() {
        return;
    }
    let preview: Vec<String> = advisories
        .iter()
        .take(3)
        .map(|v| format!("[{}] {}", v.id, v.human))
        .collect();
    let more = if advisories.len() > preview.len() {
        format!(" (+{} more)", advisories.len() - preview.len())
    } else {
        String::new()
    };
    push_system_message_to_mission(
        state,
        &run.mission_id,
        format!(
            "PLANNER advisories ({}): {}{more}",
            advisories.len(),
            preview.join("; "),
        ),
    );
}

fn announce_repair_round(state: &mut AppState, run: &SwarmRun, blockers: &[Violation]) {
    let preview: Vec<String> = blockers
        .iter()
        .take(3)
        .map(|v| format!("[{}] {}", v.id, v.human))
        .collect();
    let more = if blockers.len() > preview.len() {
        format!(" (+{} more)", blockers.len() - preview.len())
    } else {
        String::new()
    };
    push_system_message_to_mission(
        state,
        &run.mission_id,
        format!(
            "PLAN repair {round}/{max}: {count} violation(s); re-dispatching planner. {preview}{more}",
            round = run.repair_round,
            max = REPAIR_RETRY_LIMIT,
            count = blockers.len(),
            preview = preview.join("; "),
        ),
    );
}

fn announce_repair_exhausted(state: &mut AppState, run: &SwarmRun, blockers: &[Violation]) {
    let preview: Vec<String> = blockers
        .iter()
        .take(3)
        .map(|v| format!("[{}] {}", v.id, v.human))
        .collect();
    push_system_message_to_mission(
        state,
        &run.mission_id,
        format!(
            "PLAN repair: budget exhausted after {} round(s); accepting plan with {} residual violation(s): {}.",
            REPAIR_RETRY_LIMIT,
            blockers.len(),
            preview.join("; "),
        ),
    );
}

fn announce_repair_stuck(state: &mut AppState, run: &SwarmRun, blockers: &[Violation]) {
    let preview: Vec<String> = blockers
        .iter()
        .take(3)
        .map(|v| format!("[{}] {}", v.id, v.human))
        .collect();
    push_system_message_to_mission(
        state,
        &run.mission_id,
        format!(
            "PLAN repair: planner stopped making progress (same violations across rounds). Accepting plan with {} residual violation(s): {}.",
            blockers.len(),
            preview.join("; "),
        ),
    );
}

fn handle_failed_planning(
    state: &mut AppState,
    outcome: &mut SwarmEventOutcome,
    run: &mut SwarmRun,
    agent_id: &str,
    message: &str,
) -> RunFate {
    tag_last_agent_message_kind(state, agent_id, &run.mission_id, "plan");
    if message == super::RUNNER_DISCONNECTED || nit_core::agent_bus::input_too_long(message) {
        run.report_status = Some("ERROR".into());
        run.report_output = Some(message.into());
        let alert = nit_core::agent_bus::provider_failure_reason(message)
            .map(|why| format!("Planning · {why}. Shorten the request. No tasks started."))
            .unwrap_or_else(|| message.into());
        super::push_system_alert_to_mission(state, &run.mission_id, alert);
        update_mission_final(state, &run.mission_id, "ERROR");
        cleanup_swarm_clones_for_mission(state, &run.mission_id);
        return RunFate::Completed;
    }
    if nit_core::agent_bus::is_soft_cancel(message) {
        let notice = format!("Planning cancelled by operator on {agent_id}. No tasks started.");
        run.report_status = Some("ABORTED".into());
        run.report_output = Some(notice.clone());
        super::push_system_alert_to_mission(state, &run.mission_id, notice);
        update_mission_final(state, &run.mission_id, "ABORTED");
        cleanup_swarm_clones_for_mission(state, &run.mission_id);
        return RunFate::Completed;
    }
    let available = non_planner_agents(run);
    let multi_integrator = allows_multiple_integrators(run);
    let parsed = fallback_tasks(
        run.template,
        run.mission_kind,
        &run.root_prompt,
        &available,
        Some(message),
        run.integrator_agent_id.as_deref(),
    );
    finalize_plan(state, outcome, run, parsed, &available, multi_integrator)
}

fn finalize_plan(
    state: &mut AppState,
    outcome: &mut SwarmEventOutcome,
    run: &mut SwarmRun,
    mut parsed: ParsedSwarmPlan,
    available: &[String],
    multi_integrator: bool,
) -> RunFate {
    let read_only = super::intent::read_only_request(&run.root_prompt);
    enrich_plan_with_required_tasks(
        state,
        run,
        &mut parsed,
        available,
        multi_integrator,
        read_only,
    );
    run.schedule.groups.clear();
    if read_only {
        super::work_groups::expand(&mut parsed, &mut run.schedule.groups);
    }
    let missing_writer = !read_only
        && run.mission_kind == super::SwarmMissionKind::General
        && !super::validator::has_implementation_writer(&parsed.tasks)
        && super::validator::explicit_edit_request(&run.root_prompt);
    // Legacy planners and exhausted repairs can reach this point with
    // an unknown owner. Never route outside the reserved team.
    let roster: std::collections::HashSet<_> = available.iter().collect();
    let reason = if missing_writer {
        Some(
            "The requested edits require an integrator with write access. No tasks started."
                .to_owned(),
        )
    } else {
        parsed
            .tasks
            .iter()
            .find(|t| !roster.contains(&t.agent_id))
            .map(|task| {
                format!(
                    "Task '{}' names a worker outside this team. No tasks started.",
                    task.id
                )
            })
    };
    if let Some(reason) = reason.as_deref() {
        mark_unfinished_tasks_skipped(&mut parsed, reason);
        super::push_system_alert_to_mission(state, &run.mission_id, reason.into());
        run.report_status = Some("FAILED".into());
        run.report_output = Some(reason.into());
    }
    if reason.is_some() || validate_plan_dag(state, run, &mut parsed) == DagValidationOutcome::Abort
    {
        for warning in parsed.warnings.iter() {
            push_system_message_to_mission(
                state,
                &run.mission_id,
                format!("PLAN warning: {warning}"),
            );
        }
        abort_swarm_plan_preflight(state, run, parsed);
        cleanup_swarm_clones_for_mission(state, &run.mission_id);
        return RunFate::Completed;
    }
    for warning in parsed.warnings.iter() {
        push_system_message_to_mission(state, &run.mission_id, format!("PLAN warning: {warning}"));
    }
    apply_post_plan_integrator_and_verifier(state, run, &parsed);
    run.tasks = parsed.tasks;
    run.synthesis_prompt = parsed.synthesis_prompt;
    run.stage = SwarmStage::Executing;
    update_mission_phase(state, &run.mission_id, MissionPhase::Execute);
    initialize_task_graph(run);
    refresh_task_readiness(run);
    emit_unresolved_dep_signals(state, run);
    outcome
        .dispatches
        .extend(dispatch_ready_tasks_in(state, run));
    if let Some(deadlock) = maybe_resolve_deadlock(run) {
        push_system_message_to_mission(state, &run.mission_id, deadlock.message);
    }
    let done = tasks_terminal_count(&run.tasks);
    update_mission_status(state, run, Some(done));
    transition_after_tasks(state, outcome, run, done)
}

pub(super) fn enrich_plan_with_required_tasks(
    state: &mut AppState,
    run: &SwarmRun,
    parsed: &mut ParsedSwarmPlan,
    available: &[String],
    multi_integrator: bool,
    read_only: bool,
) {
    let integrator = planned_integrator(run, parsed).map(str::to_owned);
    // Synthesize missing writers or judges before ordering dependencies so
    // downstream roles see them as producers and get the correct deps
    // wired. If synthesis ran after role-deps, test/review would have no
    // integrate dep when the planner omitted the task and would dispatch
    // in parallel with proposers.
    if !read_only {
        // Legacy and exhausted repair paths can bypass INV-06. Reject
        // unauthorized writes before role inference can turn a writes flag
        // into an integrator assignment. Preserve the advisory task and deps.
        for task in parsed.tasks.iter_mut().filter(|task| task.writes) {
            let role = task.role.as_deref().and_then(super::normalize_role_label);
            if !super::validator::role_can_write(run.template, run.mission_kind, role.as_deref()) {
                task.writes = false;
                // Do not let ensure_integrate_task promote the rejected
                // assignment as an unlabelled legacy task.
                if role.is_none() {
                    task.role = Some("review".into());
                }
                parsed.warnings.push(format!(
                    "Task '{}' with role '{}' must run read-only. Ignoring writes=true.",
                    task.id,
                    role.as_deref().unwrap_or("<none>")
                ));
            }
        }
        // A complete reply can be the deliverable. Never invent a file
        // change just because the operator didn't say "no edits".
        let reply_plan = super::SwarmTask::reply_plan(&parsed.tasks);
        if !reply_plan || super::validator::explicit_edit_request(&run.root_prompt) {
            parsed.warnings.extend(ensure_integrate_task(
                &mut parsed.tasks,
                run.mission_kind,
                integrator.as_deref(),
            ));
        }
    }
    parsed.warnings.extend(ensure_judge_task_for_multi_proposer(
        &mut parsed.tasks,
        run.template,
        available,
        integrator.as_deref(),
        read_only,
    ));
    // Runtime invariant: large-scope Parallel runs with a single integrate
    // task get fanned into N sequential shards (one writer agent, smaller
    // per-shard scope). Decision is workload-driven — the planner is not
    // told to shard, the runtime makes the call after the plan lands.
    if !read_only {
        parsed.warnings.extend(shard_integrate_for_large_scope(
            &mut parsed.tasks,
            run.template,
            run.scope_files.len(),
        ));
    }
    parsed.warnings.extend(apply_role_dependency_ordering(
        state.workspace_root.as_path(),
        &state.agents.swarm_role_by_agent_id,
        run.mission_kind,
        integrator.as_deref(),
        parsed.tasks.as_mut_slice(),
        multi_integrator,
    ));
    let deps_repairs = ensure_deps_resolve(&mut parsed.tasks, run.template);
    if !deps_repairs.is_empty() {
        for desc in &deps_repairs {
            parsed.warnings.push(format!("Plan safety net: {desc}"));
        }
        emit_parallel_deps_auto_repair_signals(
            state,
            &run.planner_agent_id,
            &run.mission_id,
            run.template.label(),
            &deps_repairs,
        );
    }
    // All plans, including repaired, legacy and fallback plans, converge
    // here. Keep dependency IDs but remove writer instructions as well as
    // permissions. No writable task means no automatic repair writer.
    if read_only {
        for task in &mut parsed.tasks {
            if task.writes {
                task.writes = false;
                task.role = Some("review".into());
                task.title = "Review the evidence".into();
                task.task_prompt = "Answer the current request from the workspace and dependency evidence. Keep the workspace unchanged.".into();
                task.artifacts.clear();
                task.done_when = None;
            }
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum DagValidationOutcome {
    Continue,
    Abort,
}

fn validate_plan_dag(
    state: &mut AppState,
    run: &SwarmRun,
    parsed: &mut ParsedSwarmPlan,
) -> DagValidationOutcome {
    let dag_mode = match read_workspace_dag_validation_mode(state.workspace_root.as_path()) {
        Ok(Some(mode)) => mode,
        Ok(None) => DEFAULT_DAG_VALIDATION_MODE,
        Err(err) => {
            push_system_message_to_mission(
                state,
                &run.mission_id,
                format!(
                    "PLAN warning: DAG validation config error: {err}; using default mode 'strict'."
                ),
            );
            DEFAULT_DAG_VALIDATION_MODE
        }
    };

    let dag_issues = analyze_swarm_dag(parsed.tasks.as_slice());
    if dag_issues.is_empty() {
        return DagValidationOutcome::Continue;
    }
    match dag_mode {
        SwarmDagValidationMode::Strict => {
            push_system_message_to_mission(
                state,
                &run.mission_id,
                format!(
                    "PLAN error: invalid task DAG ({}). Set `[swarm] dag_validation = \"repair\"` in `.nit/config.toml` to auto-repair.",
                    dag_issues.summary()
                ),
            );
            mark_unfinished_tasks_skipped(parsed, "SKIPPED (preflight: invalid task DAG)");
            DagValidationOutcome::Abort
        }
        SwarmDagValidationMode::Repair => {
            let mut warnings = repair_swarm_dag(parsed.tasks.as_mut_slice());
            let after = analyze_swarm_dag(parsed.tasks.as_slice());
            if !after.is_empty() {
                push_system_message_to_mission(
                    state,
                    &run.mission_id,
                    format!(
                        "PLAN error: DAG auto-repair failed ({}); aborting.",
                        after.summary()
                    ),
                );
                mark_unfinished_tasks_skipped(
                    parsed,
                    "SKIPPED (preflight: DAG auto-repair failed)",
                );
                return DagValidationOutcome::Abort;
            }
            if warnings.is_empty() {
                warnings.push("DAG repair: plan had DAG issues; no changes needed.".into());
            }
            parsed.warnings.append(&mut warnings);
            DagValidationOutcome::Continue
        }
    }
}

fn mark_unfinished_tasks_skipped(parsed: &mut ParsedSwarmPlan, output: &str) {
    for task in parsed.tasks.iter_mut() {
        if task.state.is_terminal() {
            continue;
        }
        task.state = SwarmTaskState::Skipped;
        task.failed = true;
        if task.output.is_none() {
            task.output = Some(output.to_string());
        }
    }
}

fn apply_post_plan_integrator_and_verifier(
    state: &mut AppState,
    run: &mut SwarmRun,
    parsed: &ParsedSwarmPlan,
) {
    let prev_integrator = run.integrator_agent_id.clone();
    let prev_verifier = run.verifier_agent_id.clone();
    // A planner's inferred writer may have lost write access in preflight.
    // Resolve retry ownership from the actual graph. Don't route repairs
    // through a demoted worker or a research producer.
    let mut writers = parsed
        .tasks
        .iter()
        .filter(|task| task.is_implementation_writer());
    let preferred = parsed
        .integrator_agent_id
        .as_ref()
        .or(prev_integrator.as_ref());
    if let Some(first) = writers.next() {
        let writer = std::iter::once(first)
            .chain(writers)
            .find(|t| Some(&t.agent_id) == preferred)
            .unwrap_or(first);
        run.integrator_agent_id = Some(writer.agent_id.clone());
    } else if parsed.integrator_agent_id.is_some() {
        run.integrator_agent_id = parsed.integrator_agent_id.clone();
    }
    let skip = run.skip_detected_gates(&parsed.tasks);
    run.schedule.auto_gates = Some(super::scheduler::AutoGates {
        tasks: parsed.tasks.len(),
        skip,
    });
    run.verifier_agent_id = super::runtime::select_verifier(
        state,
        &run.planner_agent_id,
        run.integrator_agent_id.as_deref(),
        &run.agent_ids,
        !skip && (run.gate_bundle.is_some() || run.gate_custom.is_some()),
        &parsed.tasks,
    );
    if skip || prev_integrator != run.integrator_agent_id || prev_verifier != run.verifier_agent_id
    {
        let gates = if skip {
            "none (read-only reply)".to_owned()
        } else {
            gate_bundle_label(run.gate_bundle.as_ref(), run.gate_selection.as_str())
        };
        push_system_message_to_mission(
            state,
            &run.mission_id,
            format!(
                "Swarm template: {} | integrator: {} | verifier: {} | gates: {gates}",
                run.template.label(),
                run.integrator_agent_id.as_deref().unwrap_or("(none)"),
                run.verifier_agent_id.as_deref().unwrap_or("(none)"),
            ),
        );
    }
}

fn handle_completed_executing(
    state: &mut AppState,
    outcome: &mut SwarmEventOutcome,
    run: &mut SwarmRun,
    agent_id: &str,
    message: &str,
    inbox: Option<&super::operator_followups::Inbox>,
    writes: Option<&super::finished_followup::TaskWrites>,
) -> RunFate {
    let agent_has_writes = state
        .genome_turn_modified
        .get(agent_id)
        .is_some_and(|files| !files.is_empty());
    if let Some(completed) =
        mark_task_finished(run, agent_id, message.to_string(), false, agent_has_writes)
    {
        run.mail.writer_finished = completed.writes_expected;
        outcome.artifact_focus = Some(SwarmArtifactFocus::Task {
            mission_id: run.mission_id.clone(),
            task_id: completed.task_id.clone(),
        });
        if let Some(reason) = completed.delivery_failure {
            let report = format!("Delivery failed for {}. {reason}", completed.task_id);
            super::mission::push_system_alert_to_mission(state, &run.mission_id, report.clone());
            run.report_output = Some(report);
            super::delivery::skip_dependents(run, &completed.task_id);
            return advance_execution(state, outcome, run, writes);
        }
        if completed.expected_artifacts_missing {
            push_system_message_to_mission(
                state,
                &run.mission_id,
                format!(
                    "Swarm artifacts: task '{}' declared artifacts but no parseable swarm_artifacts JSON block was found.",
                    completed.task_id
                ),
            );
        }
        if completed.writes_expected && !completed.writes_detected {
            push_system_message_to_mission(
                state,
                &run.mission_id,
                format!(
                    "WARNING: task '{}' was expected to write files but no file modifications were detected. \
                     The agent may have described changes without executing them.",
                    completed.task_id
                ),
            );
        }
        report_structural_compliance(state, run, &completed.task_id);
        if let Some(reason) = completed.incomplete_signoff {
            handle_incomplete_signoff(state, run, &completed.task_id, reason);
            return advance_execution(state, outcome, run, writes);
        }
        if run.review_mail.as_ref().and_then(|m| m.recheck_id.as_ref()) == Some(&completed.task_id)
            && super::verifier_retry::invalidate_stale_recheck(run, state)
        {
            return advance_execution(state, outcome, run, writes);
        }
        handle_structural_compliance_gap(state, run, &completed.task_id);
        super::task_mail::capture(run, &mut state.substrate, &completed.task_id);
        super::verifier_retry::queue_findings(run, state, &completed.task_id, inbox);
    }
    advance_execution(state, outcome, run, writes)
}

fn advance_execution(
    state: &mut AppState,
    outcome: &mut SwarmEventOutcome,
    run: &mut SwarmRun,
    writes: Option<&super::finished_followup::TaskWrites>,
) -> RunFate {
    refresh_task_readiness(run);
    super::verifier_retry::route_ready(run, state, writes);
    emit_unresolved_dep_signals(state, run);
    outcome
        .dispatches
        .extend(dispatch_ready_tasks_in(state, run));
    if let Some(deadlock) = maybe_resolve_deadlock(run) {
        push_system_message_to_mission(state, &run.mission_id, deadlock.message);
    }
    let done = tasks_terminal_count(&run.tasks);
    update_mission_status(state, run, Some(done));
    transition_after_tasks(state, outcome, run, done)
}

// Emits a substrate signal for cross-mission observability when an
// integrator's coverage falls short. Chat-side messaging is owned by
// `handle_structural_compliance_gap` so the operator sees a single message
// per gap, framed by what the runtime is doing about it (retry / accept).
fn report_structural_compliance(state: &mut AppState, run: &SwarmRun, task_id: &str) {
    let missing = structural_compliance_missing_files(run, task_id, state);
    if missing.is_empty() {
        return;
    }
    // Soft mode (default): the checklist is informational — surface the
    // gap as an Info diag so the operator can see "agent didn't touch
    // every proposer-nominated file" but don't escalate. Strict mode
    // (`NIT_STRICT_CHECKLIST=1`) restores the old Warning substrate
    // signal which also feeds the re-dispatch path in
    // `handle_structural_compliance_gap`.
    let strict = std::env::var_os("NIT_STRICT_CHECKLIST").is_some();
    if !strict {
        let preview: Vec<String> = missing.iter().take(3).cloned().collect();
        let more = if missing.len() > preview.len() {
            format!(" (+{} more)", missing.len() - preview.len())
        } else {
            String::new()
        };
        state
            .agents
            .diag_events
            .push(nit_core::AgentDiagnosticEvent {
                severity: nit_core::AgentAlertSeverity::Info,
                source: "swarm".into(),
                message: format!(
                    "[{task_id}] checklist hint: {} file(s) not touched: {}{more}",
                    missing.len(),
                    preview.join(", "),
                ),
                at: super::mission::timestamp_label(state),
            });
        state.agents.note_event();
        return;
    }
    let id = state.substrate.next_signal_id(task_id);
    let posted_at_gen = state.substrate.current_generation();
    state.substrate.emit_signal(nit_core::substrate::Signal {
        id,
        kind: nit_core::substrate::SignalKind::Warning,
        posted_by: format!("swarm:compliance:{task_id}"),
        posted_at_gen,
        target: nit_core::substrate::SignalTarget::Global,
        initial_strength: nit_core::substrate::SubstrateState::DEFAULT_INITIAL_STRENGTH,
        payload: serde_json::json!({
            "reason": "structural_compliance_missing_files",
            "task_id": task_id,
            "missing_files": missing,
            "mission_id": run.mission_id,
        }),
    });
}

// Re-readies an integrate task whose previous turn left blueprint files
// untouched. Reuses the same `retries` budget as sign-off retries — sharing
// the budget caps total re-dispatches and prevents runaway loops if both
// failure modes fire on the same turn.
//
// Coordinates with `handle_incomplete_signoff`: if signoff already re-readied
// the task on this turn (state == Ready), we attach the missing files to the
// existing retry slot instead of bumping `retries` again. Without this, two
// failure modes firing on the same turn would consume two attempts for a
// single re-dispatch.
fn handle_structural_compliance_gap(state: &mut AppState, run: &mut SwarmRun, task_id: &str) {
    // The FILE CHECKLIST is now informational rather than authoritative
    // — the judge's verdict prose is what binds the integrator, not the
    // proposer/judge files arrays. So we only auto-re-dispatch on
    // signals that mean the agent's actual work product is broken:
    //   1. NEW stub files (empty files or comment-only source shells)
    //   2. INCOMPLETE splits (declared "huge" source didn't shrink
    //      ≥30% but sibling submodules were created — the move never
    //      happened)
    // The pre-relax third mode — "checklist file declared but never
    // touched" — fires an Info diag (see `report_structural_compliance`
    // upstream) but no longer triggers a re-dispatch. An operator who
    // wants the old strict behaviour can set `NIT_STRICT_CHECKLIST=1`
    // to re-enable missing-files re-dispatch alongside the structural
    // gap detection.
    let mut entries: Vec<String> = structural_split_gaps(run, task_id, state);
    if std::env::var_os("NIT_STRICT_CHECKLIST").is_some() {
        let missing = structural_compliance_missing_files(run, task_id, state);
        entries.extend(missing);
    }
    if entries.is_empty() {
        return;
    }
    let Some(task) = run.tasks.iter_mut().find(|t| t.id == task_id) else {
        return;
    };
    if !task.writes {
        return;
    }
    // Signoff just re-readied us → piggyback on its retry slot.
    if matches!(task.state, SwarmTaskState::Ready) {
        task.compliance_missing_files = entries.clone();
        let task_id_owned = task.id.clone();
        push_system_message_to_mission(
            state,
            &run.mission_id,
            format!(
                "STRUCTURAL COMPLIANCE: task '{task_id_owned}' has {} blueprint gap(s); attaching to in-flight sign-off retry.",
                entries.len(),
            ),
        );
        return;
    }
    if task.retries < MAX_CONTINUATION_RETRIES {
        task.retries = task.retries.saturating_add(1);
        task.state = SwarmTaskState::Ready;
        task.failed = false;
        task.expected_artifacts_missing = false;
        task.compliance_missing_files = entries.clone();
        let attempt = task.retries;
        let task_id_owned = task.id.clone();
        let preview: Vec<String> = entries.iter().take(5).cloned().collect();
        let more = if entries.len() > preview.len() {
            format!(" (+{} more)", entries.len() - preview.len())
        } else {
            String::new()
        };
        push_system_message_to_mission(
            state,
            &run.mission_id,
            format!(
                "STRUCTURAL COMPLIANCE: task '{task_id_owned}' has {} blueprint gap(s): {}{more}. Re-dispatching as continuation (attempt {attempt}/{MAX_CONTINUATION_RETRIES}).",
                entries.len(),
                preview.join("; "),
            ),
        );
    } else {
        task.compliance_missing_files = entries.clone();
        push_system_message_to_mission(
            state,
            &run.mission_id,
            format!(
                "STRUCTURAL COMPLIANCE: task '{task_id}' still has {} blueprint gap(s) after {MAX_CONTINUATION_RETRIES} continuation attempt(s) — accepting partial result and letting the verifier flag the gap.",
                entries.len(),
            ),
        );
    }
}

fn handle_incomplete_signoff(
    state: &mut AppState,
    run: &mut SwarmRun,
    task_id: &str,
    reason: &'static str,
) {
    let Some(task) = run.tasks.iter_mut().find(|t| t.id == task_id) else {
        return;
    };
    // Retain the raw draft for the continuation, but never publish draft
    // findings or merge them into a later signed handoff.
    task.parsed_artifacts = None;
    if task.retries < MAX_CONTINUATION_RETRIES {
        task.retries = task.retries.saturating_add(1);
        task.state = SwarmTaskState::Ready;
        task.failed = false;
        task.expected_artifacts_missing = false;
        let attempt = task.retries;
        let task_id_owned = task.id.clone();
        push_system_message_to_mission(
            state,
            &run.mission_id,
            format!(
                "SIGN-OFF: task '{task_id_owned}' output flagged as incomplete ({reason}). Re-dispatching with continuation (attempt {attempt}/{MAX_CONTINUATION_RETRIES})."
            ),
        );
        handle_structural_compliance_gap(state, run, task_id);
    } else {
        task.failed = true;
        task.state = SwarmTaskState::Failed;
        let report = format!(
            "Task '{task_id}' failed sign-off after {MAX_CONTINUATION_RETRIES} continuations ({reason})."
        );
        fail_signoff(state, run, task_id, report);
    }
}

fn fail_signoff(state: &mut AppState, run: &mut SwarmRun, task_id: &str, report: String) {
    super::push_system_alert_to_mission(state, &run.mission_id, report.clone());
    run.report_output = Some(report);
    super::delivery::skip_dependents(run, task_id);
}

fn handle_completed_verifying(
    state: &mut AppState,
    outcome: &mut SwarmEventOutcome,
    run: &mut SwarmRun,
    agent_id: &str,
    message: &str,
) -> RunFate {
    if run.verifier_agent_id.as_deref() != Some(agent_id) {
        return RunFate::Active;
    }
    let result = parse_gate_report(message)
        .ok_or_else(|| "expected a single JSON report".to_owned())
        .and_then(|report| super::gate_retry::validate_gate_report(state, run, report));
    run.gate_report = match result {
        Ok(report) => {
            run.gate_output = Some(message.to_string());
            Some(report)
        }
        Err(reason) => {
            let error = format!("VERIFY result: ERROR ({reason})");
            run.gate_output = Some(format!("{error}\n\nRejected verifier output:\n{message}"));
            super::push_system_alert_to_mission(state, &run.mission_id, error);
            None
        }
    };
    outcome.dispatches.push(advance_after_gates(state, run));
    RunFate::Active
}

fn advance_after_gates(state: &mut AppState, run: &mut SwarmRun) -> SwarmDispatch {
    if let Some(report) = run.gate_report.as_ref() {
        let label = if report.overall_ok { "PASS" } else { "FAIL" };
        push_system_message_to_mission(state, &run.mission_id, format!("VERIFY result: {label}"));
        let gate_summary = report
            .gates
            .iter()
            .map(|gate| format!("{} {}", gate.name, gate.ui_status()))
            .collect::<Vec<_>>()
            .join(" | ");
        if !gate_summary.is_empty() {
            push_system_message_to_mission(
                state,
                &run.mission_id,
                format!("Swarm gates: {gate_summary}"),
            );
        }
    }

    if let Some(retry_dispatch) = try_dispatch_gate_retry(run, state) {
        return retry_dispatch;
    }
    // Verification may have taken long enough for the workspace to
    // change since the last task. Only summarize current observations.
    super::evidence::refresh(run);
    run.stage = SwarmStage::Synthesizing;
    update_mission_phase(state, &run.mission_id, MissionPhase::Report);
    update_mission_status(state, run, Some(tasks_terminal_count(&run.tasks)));
    SwarmDispatch {
        read_only: true,
        agent_id: run.planner_agent_id.clone(),
        mission_id: run.mission_id.clone(),
        prompt: build_synthesis_prompt(state, run),
        task_role: None,
    }
}

fn handle_completed_synthesizing(
    runtime: &mut SwarmRuntime,
    state: &mut AppState,
    outcome: &mut SwarmEventOutcome,
    run: &mut SwarmRun,
    agent_id: &str,
    message: &str,
) -> RunFate {
    run.report_output = Some(message.to_string());
    tag_last_agent_message_kind(state, agent_id, &run.mission_id, "synth");
    outcome.artifact_focus = Some(SwarmArtifactFocus::Report {
        mission_id: run.mission_id.clone(),
    });
    run.stage = SwarmStage::Synthesizing;
    update_mission_phase(state, &run.mission_id, MissionPhase::Report);

    let tasks_ok = run
        .tasks
        .iter()
        .all(|task| matches!(task.state, SwarmTaskState::Done));
    let final_status = match run.gate_report.as_ref().map(|report| report.overall_ok) {
        None if run_gates_label(run).is_some() => "ERROR",
        Some(false) => "FAILED",
        _ if !tasks_ok || super::verifier_retry::invalidate_stale_recheck(run, state) => "FAILED",
        _ => "DONE",
    };
    if final_status == "DONE" && runtime.requires_proof() {
        if runtime.begin_proof(state, run) {
            return RunFate::Active;
        }
        run.report_status = Some("ERROR".into());
        update_mission_final(state, &run.mission_id, "ERROR");
    } else {
        run.report_status = Some(final_status.into());
        update_mission_final(state, &run.mission_id, final_status);
    }
    cleanup_swarm_clones_for_mission(state, &run.mission_id);
    RunFate::Completed
}

fn handle_failed_executing(
    state: &mut AppState,
    outcome: &mut SwarmEventOutcome,
    run: &mut SwarmRun,
    agent_id: &str,
    message: &str,
    inbox: Option<&super::operator_followups::Inbox>,
    writes: Option<&super::finished_followup::TaskWrites>,
) -> RunFate {
    // A rejected dispatch never reaches TurnStarted, so any paths still
    // attached to the lane belong to an earlier task.
    let oversized = nit_core::agent_bus::input_too_long(message);
    let agent_has_writes = message != super::RUNNER_DISCONNECTED
        && message != super::INPUT_TOO_LARGE
        && state
            .genome_turn_modified
            .get(agent_id)
            .is_some_and(|files| !files.is_empty());

    let active = run.tasks.iter().find(|task| {
        task.agent_id == agent_id
            && matches!(
                task.state,
                SwarmTaskState::Running | SwarmTaskState::Dispatched
            )
    });
    // A pending note rides the first retry. Once a correction was sent,
    // restarting from the original task could undo it or repeat a write.
    let mut notes = inbox
        .into_iter()
        .flat_map(|inbox| &inbox.entries)
        .filter(|r| r.agent_id == agent_id && active.is_some_and(|t| t.id == r.task_id))
        .peekable();
    let has_followup = notes.peek().is_some();
    let retry_keeps_notes = notes.all(|r| r.status == nit_core::followups::Status::Pending);
    let lost = message == crate::codex_runner::MCP_STOP_CONNECTION_LOST
        || message == super::RUNNER_DISCONNECTED;
    let stopped = lost || nit_core::agent_bus::is_soft_cancel(message);
    if stopped {
        // A sibling may still be writing remotely. As with a targeted
        // stop, don't silently reopen this lane for another task or retry.
        let Some(active) = active else {
            return RunFate::Active;
        };
        let warning = if lost {
            format!(
                "Task '{}' on {agent_id}: {message} No automatic retry.",
                active.id
            )
        } else {
            format!(
                "Task '{}' cancelled by operator on {agent_id}. No automatic retry.",
                active.id
            )
        };
        // The planner can double as a reviewer. Let independent tasks
        // finish, but never send synthesis back to a stopped planner.
        if run.planner_agent_id == agent_id {
            run.report_output.get_or_insert_with(|| warning.clone());
        }
        super::push_system_alert_to_mission(state, &run.mission_id, warning);
        // Other workers may depend on either the active task or an
        // independent queued one. Block those paths before readiness runs.
        let mut stopped = vec![active.id.clone()];
        for task in &mut run.tasks {
            if task.agent_id == agent_id
                && matches!(task.state, SwarmTaskState::Pending | SwarmTaskState::Ready)
            {
                task.state = SwarmTaskState::Skipped;
                stopped.push(task.id.clone());
            }
        }
        super::delivery::skip_dependents_of(run, stopped.iter().map(String::as_str));
        if run.integrator_agent_id.as_deref() == Some(agent_id) {
            run.integrator_agent_id = None;
        }
        if run.verifier_agent_id.as_deref() == Some(agent_id) {
            run.verifier_agent_id = None;
        }
    } else if !oversized
        && retry_keeps_notes
        && try_retry_failed_task(state, run, agent_id, message)
    {
        // Another writer may have blocked the handoff while this task was
        // running. Readiness can then skip the retry and finish the graph.
        return advance_execution(state, outcome, run, writes);
    }

    if let Some(completed) =
        mark_task_finished(run, agent_id, message.to_string(), true, agent_has_writes)
    {
        run.mail.writer_finished = completed.writes_expected;
        outcome.artifact_focus = Some(SwarmArtifactFocus::Task {
            mission_id: run.mission_id.clone(),
            task_id: completed.task_id.clone(),
        });
        if run
            .review_mail
            .as_ref()
            .and_then(|mail| mail.recheck_id.as_ref())
            == Some(&completed.task_id)
        {
            let report = format!(
                "The independent recheck '{}' failed. Inspect the reviewer's output before continuing.",
                completed.task_id
            );
            fail_signoff(state, run, &completed.task_id, report);
        } else if oversized {
            // Retrying the same input will fail again. Keep independent work
            // running and never pass a provider rejection off as a result.
            let reason = nit_core::agent_bus::provider_failure_reason(message).unwrap_or_default();
            let report = format!(
                "Task '{}' · {reason}. Dependent work stopped. See Artifacts for earlier results. Shorten the request or split the inputs.",
                completed.task_id
            );
            fail_signoff(state, run, &completed.task_id, report);
        } else if is_provider_rate_limit_failure(message) {
            // A quota banner is not a result. Finish unrelated tasks but
            // don't pass the provider error to a draft or writer as input.
            let report = format!(
                "Task '{}' could not deliver its result because the provider reached its usage limit. Dependent tasks were skipped.",
                completed.task_id
            );
            fail_signoff(state, run, &completed.task_id, report);
        } else if let Some(reason) = completed.incomplete_signoff {
            let report = format!(
                "Task '{}' failed sign-off because its continuation failed ({reason}).",
                completed.task_id
            );
            fail_signoff(state, run, &completed.task_id, report);
        } else if has_followup {
            let report = format!(
                "Task '{}' failed with an operator follow-up. Check /followups and any partial work before resending.",
                completed.task_id
            );
            fail_signoff(state, run, &completed.task_id, report);
        } else if !stopped {
            block_missing_inputs(state, run, &completed.task_id, completed.writes_expected);
        }
        if completed.expected_artifacts_missing {
            push_system_message_to_mission(
                state,
                &run.mission_id,
                format!(
                    "Swarm artifacts: task '{}' declared artifacts but no parseable swarm_artifacts JSON block was found.",
                    completed.task_id
                ),
            );
        }
        if completed.writes_expected && !completed.writes_detected {
            push_system_message_to_mission(
                state,
                &run.mission_id,
                format!(
                    "WARNING: task '{}' was expected to write files but no file modifications were detected. \
                     The agent may have described changes without executing them.",
                    completed.task_id
                ),
            );
        }
    }
    // A lane can have unrelated prompts or work for another mission.
    // Only this run's queued turns can have become stale.
    super::drain_matching_turns(state, agent_id, |id| id == Some(run.mission_id.as_str()));
    advance_execution(state, outcome, run, writes)
}

// A read-only reviewer can inspect partial edits. The findings repair
// joins reviewers without consuming failed reports. Neither exception
// supplies a missing input to an ordinary task.
fn block_missing_inputs(state: &mut AppState, run: &mut SwarmRun, id: &str, writer: bool) {
    let mut blocked = Vec::new();
    for task in &mut run.tasks {
        if !matches!(task.state, SwarmTaskState::Pending | SwarmTaskState::Ready)
            || !task.deps.iter().any(|dep| dep == id)
            || run
                .review_mail
                .as_ref()
                .is_some_and(|mail| mail.is_repair(&task.id) && !writer)
        {
            continue;
        }
        if writer
            && !task.writes
            && matches!(
                task.role
                    .as_deref()
                    .and_then(super::normalize_role_label)
                    .as_deref(),
                Some("test" | "review")
            )
        {
            continue;
        }
        task.state = SwarmTaskState::Skipped;
        task.failed = true;
        task.output = Some(format!(
            "Skipped because task '{id}' did not deliver its result."
        ));
        blocked.push(task.id.clone());
    }
    if !blocked.is_empty() {
        super::delivery::skip_dependents_of(run, blocked.iter().map(String::as_str));
        let report = format!("Task '{id}' did not deliver a result. Skipped dependent work. Inspect the failed task in Artifacts.");
        super::push_system_alert_to_mission(state, &run.mission_id, report.clone());
        run.report_output.get_or_insert(report);
    }
}

// Returns `true` when the failed task was reset to Ready for retry.
fn try_retry_failed_task(
    state: &mut AppState,
    run: &mut SwarmRun,
    agent_id: &str,
    message: &str,
) -> bool {
    let task_idx = run.tasks.iter().position(|t| {
        t.agent_id == agent_id
            && matches!(
                t.state,
                SwarmTaskState::Running | SwarmTaskState::Dispatched
            )
    });
    let Some(idx) = task_idx else {
        return false;
    };
    // Provider 429 → retrying immediately just burns the budget on an
    // exhausted quota. Skip the retry and surface a clear message.
    if is_provider_rate_limit_failure(message) {
        let task = &run.tasks[idx];
        push_system_message_to_mission(
            state,
            &run.mission_id,
            format!(
                "Task '{}' failed: provider rate-limited (429). Not retrying — wait for the quota window to reset.",
                task.id,
            ),
        );
        return false;
    }
    let task = &mut run.tasks[idx];
    if !task.writes || task.retries >= 1 {
        return false;
    }
    task.retries += 1;
    task.state = SwarmTaskState::Ready;
    task.output = None;
    push_system_message_to_mission(
        state,
        &run.mission_id,
        format!(
            "Task '{}' failed ({}); retrying (attempt {}).",
            task.id,
            message.chars().take(120).collect::<String>(),
            task.retries + 1,
        ),
    );
    true
}

fn handle_failed_verifying(
    state: &mut AppState,
    outcome: &mut SwarmEventOutcome,
    run: &mut SwarmRun,
    agent_id: &str,
    message: &str,
) -> RunFate {
    if run.verifier_agent_id.as_deref() != Some(agent_id) {
        return RunFate::Active;
    }
    run.gate_output = Some(message.to_string());
    run.gate_report = None;
    push_system_message_to_mission(
        state,
        &run.mission_id,
        format!("VERIFY result: ERROR ({message})"),
    );

    outcome.dispatches.push(advance_after_gates(state, run));
    RunFate::Active
}

fn handle_failed_synthesizing(
    state: &mut AppState,
    outcome: &mut SwarmEventOutcome,
    run: &mut SwarmRun,
    agent_id: &str,
    message: &str,
) -> RunFate {
    run.report_status = Some("ERROR".into());
    run.report_output = Some(message.to_string());
    if nit_core::agent_bus::input_too_long(message) {
        let done = run
            .tasks
            .iter()
            .filter(|t| t.state == SwarmTaskState::Done)
            .count();
        super::push_system_alert_to_mission(state, &run.mission_id, format!(
            "Team summary input too long. {done} of {} tasks finished. Open Artifacts for their reports and summarize in smaller groups.",
            run.tasks.len()
        ));
    }
    tag_last_agent_message_kind(state, agent_id, &run.mission_id, "synth");
    outcome.artifact_focus = Some(SwarmArtifactFocus::Report {
        mission_id: run.mission_id.clone(),
    });
    update_mission_final(state, &run.mission_id, "ERROR");
    cleanup_swarm_clones_for_mission(state, &run.mission_id);
    RunFate::Completed
}

fn transition_after_tasks(
    state: &mut AppState,
    outcome: &mut SwarmEventOutcome,
    run: &mut SwarmRun,
    done: usize,
) -> RunFate {
    if done != run.tasks.len() {
        return RunFate::Active;
    }
    if run.handoff_failed() {
        // A failed handoff must not trigger retries or a success summary.
        run.report_status = Some("FAILED".into());
        update_mission_final(state, &run.mission_id, "FAILED");
        cleanup_swarm_clones_for_mission(state, &run.mission_id);
        return RunFate::Completed;
    }
    let label_and_verifier = run_gates_label(run).zip(run.verifier_agent_id.clone());
    if let Some((label, verifier)) = label_and_verifier {
        run.stage = SwarmStage::Verifying;
        update_mission_phase(state, &run.mission_id, MissionPhase::Verify);
        update_mission_status(state, run, Some(done));
        push_system_message_to_mission(
            state,
            &run.mission_id,
            format!("Starting VERIFY ({label}) on agent {verifier}"),
        );
        outcome.dispatches.push(SwarmDispatch {
            read_only: super::intent::read_only_request(&run.root_prompt),
            agent_id: verifier,
            mission_id: run.mission_id.clone(),
            prompt: build_verify_prompt(state, run),
            task_role: None,
        });
    } else {
        run.stage = SwarmStage::Synthesizing;
        update_mission_phase(state, &run.mission_id, MissionPhase::Report);
        update_mission_status(state, run, Some(done));
        outcome.dispatches.push(SwarmDispatch {
            read_only: true,
            agent_id: run.planner_agent_id.clone(),
            mission_id: run.mission_id.clone(),
            prompt: build_synthesis_prompt(state, run),
            task_role: None,
        });
    }
    RunFate::Active
}

fn non_planner_agents(run: &SwarmRun) -> Vec<String> {
    run.agent_ids
        .iter()
        .filter(|id| *id != &run.planner_agent_id)
        .cloned()
        .collect()
}
