use std::collections::{BTreeSet, HashMap};

use nit_core::AppState;
#[cfg(test)]
use nit_core::{AgentBusEvent, AgentStatus, MissionPhase};

/// The runner did not accept this command, so no terminal event will arrive.
pub(crate) const RUNNER_DISCONNECTED: &str =
    "The agent runner disconnected before accepting this task. No work started on this turn.";
// UTF-8 bytes conservatively bound the provider's character count. Leave
// one character for the newline added by the exec transport.
pub(crate) const CODEX_INPUT_BYTES: usize = 1_048_576 - 1;
pub(crate) use nit_core::agent_bus::INPUT_TOO_LARGE;

mod artifacts;
mod budgets;
mod bulk_plan;
mod callsign;
mod capacity;
mod clones;
mod command;
mod config;
mod constants;
mod dag;
mod dashboard;
mod delivery;
mod evidence;
mod evidence_files;
mod fallback;
mod finished_followup;
mod followup_route;
mod gate_retry;
mod graph_exec;
mod input;
pub mod intent;
mod json;
pub(crate) mod limits;
mod live_followups;
mod mission;
mod multiway;
mod operator_followups;
mod plan_parser;
mod prompts;
mod proof;
pub(crate) use operator_followups::report_provider_followup_input;
pub(crate) const TASK_FOLLOWUP_KIND: &str = "task-followup";
mod repair;
mod runtime;
mod runtime_events;
mod scheduler;
mod scope;
mod signals;
mod task_mail;
mod types;
pub mod validator;
mod verifier_retry;
mod work_groups;

pub(crate) const RETIRED_GENOME_GATE: &str =
    "The Genome gate has been retired. Configure real tests in .nit/config.toml using a supported swarm.gates.default or swarm.gates.custom commands.";

#[cfg(test)]
mod test_fixtures;

#[cfg(test)]
#[path = "tests/swarm.rs"]
mod tests;

#[cfg(test)]
#[path = "tests/prompts_leak_test.rs"]
mod prompts_leak_test;

#[cfg(test)]
#[path = "tests/swarm_budgets.rs"]
mod swarm_budgets_tests;

#[cfg(test)]
#[path = "tests/followup_context.rs"]
mod followup_context_tests;

impl SwarmRuntime {
    pub(crate) fn with_proof(proof: Option<nit_verify::Plan>) -> Self {
        Self {
            proof,
            ..Self::default()
        }
    }

    pub(crate) fn requires_proof(&self) -> bool {
        self.proof.is_some()
    }
}

pub struct SwarmRuntime {
    pub(crate) proof: Option<nit_verify::Plan>,
    proofs_pending: HashMap<String, proof::Pending>,
    pub(crate) proof_reports: HashMap<String, nit_verify::Report>,
    pub(crate) chat_steers: crate::app::live_followup::PendingSteers,
    live_followups: live_followups::LiveFollowups,
    followups: HashMap<String, operator_followups::Inbox>,
    task_writes: HashMap<String, finished_followup::TaskWrites>,
    /// Coalesce actual task starts until the next provenance flush.
    pub(crate) pending_task_starts: BTreeSet<String>,
    /// A task start cannot publish metadata ahead of unsaved evidence.
    pub(crate) failed_full_saves: BTreeSet<String>,
    runs: HashMap<String, SwarmRun>,
    completed_runs: HashMap<String, SwarmRun>,
    /// Resolved once at construction from `NIT_PLANNER_LEGACY`. When `true`,
    /// the planner stage bypasses the validator + repair loop entirely and
    /// stays byte-identical to the pre-G implementation. Cached on the
    /// runtime rather than re-read per turn so a mid-mission env change
    /// can't flip behaviour halfway through a planning round.
    pub(super) legacy_planner: bool,
    /// Resolved once at construction from `NIT_PROMPT_TIERS` and the
    /// per-role `NIT_PROMPT_BUDGET_*` envs. Each new `SwarmRun` snapshots
    /// these defaults at `start()` so a mid-mission env flip cannot widen
    /// or shrink budgets between dispatches.
    pub(super) prompt_budgets: budgets::PromptBudgets,
}

impl Default for SwarmRuntime {
    fn default() -> Self {
        Self {
            proof: None,
            proofs_pending: HashMap::new(),
            proof_reports: HashMap::new(),
            chat_steers: Default::default(),
            live_followups: Default::default(),
            followups: HashMap::new(),
            task_writes: HashMap::new(),
            pending_task_starts: BTreeSet::new(),
            failed_full_saves: BTreeSet::new(),
            runs: HashMap::new(),
            completed_runs: HashMap::new(),
            legacy_planner: read_legacy_planner_env(),
            prompt_budgets: budgets::PromptBudgets::from_env(),
        }
    }
}

fn read_legacy_planner_env() -> bool {
    std::env::var(constants::NIT_PLANNER_LEGACY_ENV)
        .map(|raw| {
            matches!(
                raw.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
        .unwrap_or(false)
}

// Captured at swarm start so follow-up dispatches re-launch with the same
// template, size, and planner.
pub struct SwarmSessionConfig {
    pub template: String,
    pub size: usize,
    pub planner_agent_id: String,
}

/// Recover the original planning pool from a saved session configuration.
/// The runtime already retains this pool for an in-memory follow-up.
pub fn ensure_swarm_agents_for_followup(
    state: &mut AppState,
    mission_id: &str,
    config: &SwarmSessionConfig,
) -> Vec<String> {
    let template = parse_swarm_template(Some(config.template.as_str()));
    let size = SwarmSize::Count(config.size);
    // Completion removes mission clones but retains the assigned roster.
    // Marks may have changed since launch, so never reselect base workers.
    let mut agents = state
        .agents
        .missions
        .iter()
        .find(|mission| mission.id == mission_id)
        .map(|mission| mission.assigned_agents.clone())
        .unwrap_or_default();
    agents.retain(|id| !clones::is_swarm_clone_for_mission(id, mission_id));
    if agents.is_empty() {
        agents.push(config.planner_agent_id.clone());
    }
    if !clones::reserve_clone_ids(
        state,
        mission_id,
        template,
        size,
        &config.planner_agent_id,
        &mut agents,
    ) {
        return Vec::new();
    }
    agents
}

// `pub` so the `nit` binary can scale multipane concurrency without exposing
// `limits` internals directly.
pub use limits::default_claude_pool_size;
pub use limits::effective_max_swarm_size;
pub use multiway::swarm_multiway_policy;

use artifacts::{
    dependency_payload_text, merge_task_artifacts, parse_task_artifacts,
    task_artifacts_summary_for_prompt,
};
use bulk_plan::{
    apply_lab_lenses, ensure_integrate_task, ensure_judge_task_for_multi_proposer,
    normalize_bulk_plan, normalize_lab_plan, validate_bulk_plan, ParsedSwarmPlan, SwarmPlanTaskV2,
    SwarmPlanV1, SwarmPlanV2,
};
pub(crate) use callsign::clone_callsign;
pub use clones::{
    chat_clone_base_id, cleanup_idle_chat_clone, compact_agent_display_id, create_chat_clone,
    is_any_clone_agent_id, is_chat_clone_agent_id, SWARM_CLONE_INFIX,
};
use clones::{cleanup_swarm_clones_for_mission, is_swarm_clone_agent_id, swarm_clone_base_id};
pub(crate) use clones::{
    copy_claude_runtime_metadata, copy_codex_runtime_metadata, insert_swarm_clone_lane,
};
pub(crate) use clones::{
    drain_matching_turns, drain_queued_turns_for_agent as drain_queued_turns_for_agent_pub,
    drain_queued_turns_for_agents,
};
pub(crate) use command::SwarmLaunch;
pub use command::{parse_swarm_command, SwarmCommand};
use config::{
    read_workspace_custom_gates, read_workspace_dag_validation_mode, read_workspace_gate_default,
};
use constants::{
    COMPUTATIONAL_RESEARCH_ROLE, COMPUTATIONAL_RESEARCH_ROLE_LEGACY, REPAIR_RETRY_LIMIT,
    SWARM_DEP_OUTPUT_MAX_CHARS, SWARM_DEP_OUTPUT_MAX_CHARS_FULL,
    SWARM_DEP_OUTPUT_TOTAL_MAX_CHARS_FULL, SWARM_VERIFY_MAX_CHARS,
};
pub(crate) use constants::{
    DEFAULT_SWARM_SIZE, FINDINGS_RETRY_CLAUSE, NO_PADDING_CLAUSE, NO_REVERT_CLAUSE,
    TEST_DISCIPLINE_CLAUSE,
};
use dag::{analyze_swarm_dag, ensure_deps_resolve, find_swarm_cycle_path, repair_swarm_dag};
use dashboard::{
    blocked_on, dashboard_gate_rows, gate_bundle_label, run_effective_gates, run_gates_label,
    stage_label, task_state_dashboard_label,
};
#[cfg(test)]
use dashboard::{derive_cargo_packages, effective_scope_files};
use fallback::fallback_tasks;
use gate_retry::{build_verify_prompt, parse_gate_report, truncate_chars, try_dispatch_gate_retry};
#[cfg(test)]
use graph_exec::{build_task_prompt_for_test, dispatch_ready_tasks, task_uses_full_output_budget};
use graph_exec::{
    dispatch_ready_tasks_in, initialize_task_graph, mark_task_finished, mark_task_running,
    maybe_resolve_deadlock, per_dep_budget, refresh_task_readiness,
    structural_compliance_missing_files, structural_split_gaps, tasks_terminal_count,
};
use json::{extract_json_code_block, extract_json_code_blocks};
pub(crate) use limits::{
    is_light_planner, large_swarm_warn_threshold, LIGHT_PLANNER_SWARM_THRESHOLD,
};
pub(crate) use mission::next_mission_id;
use mission::{
    abort_swarm_plan_preflight, is_priority_agent, swarm_mission_title,
    tag_last_agent_message_kind, timestamp_label, update_mission_final, update_mission_phase,
    update_mission_status,
};
pub use mission::{
    is_agent_busy, is_agent_family_busy, push_system_alert_to_mission,
    push_system_message_to_mission, resolve_base_agent_id, select_swarm_agents,
    swarm_intended_size, SYSTEM_ALERT_KIND,
};
pub(crate) use mission::{is_agent_in_flight, push_system_alert, select_runnable_swarm_agents};
#[cfg(test)]
use plan_parser::recommended_writer_count;
use plan_parser::{
    apply_role_dependency_ordering, classify_swarm_mission_kind, deduplicate_inherited_role_hints,
    direct_role_hint_for_agent, parse_plan_from_planner, partition_files_for_shard,
    planner_role_hint_for_agent, shard_integrate_for_large_scope,
};
pub(crate) use plan_parser::{detect_swarm_mission_kind_from_prompt, normalize_role_label};
#[cfg(test)]
use prompts::append_task_continuation_preamble;
#[cfg(test)]
use prompts::build_planner_prompt;
pub(crate) use prompts::role_contract_lines;
use prompts::{build_synthesis_prompt, detect_incomplete_signoff, wrap_task_prompt};
pub(crate) use prompts::{is_provider_quota_exhausted_in_result, is_provider_rate_limit_failure};
pub(crate) use scope::task_directory;
#[cfg(test)]
pub(crate) use scope::with_walk_timeout;
pub(crate) use scope::{enumerate_scope_files, intake_directory_files};
#[cfg(all(test, unix))]
use scope::{
    enumerate_scope_files_with_deadline, scope_walk_timeout, SCOPE_WALK_DEFAULT_TIMEOUT_MS,
    SCOPE_WALK_MAX_DEPTH, SCOPE_WALK_MAX_FILES,
};
#[cfg(test)]
use signals::collect_unresolved_deps;
use signals::{emit_parallel_deps_auto_repair_signals, emit_unresolved_dep_signals};
pub(crate) use types::is_cargo_workspace;
pub(crate) use types::{
    explicit_swarm_mission_kind_from_prompt, parse_swarm_mission_kind, GateBundle,
    SwarmArtifactFocus, SwarmEventOutcome,
};
use types::{
    parse_swarm_template, FilePreState, FollowupContext, FollowupMessage, Gate,
    SwarmDagValidationMode, SwarmRun, SwarmStage, SwarmTaskState, DEFAULT_DAG_VALIDATION_MODE,
};
pub use types::{
    GateReport, GateReportGate, SwarmArtifactCommand, SwarmArtifactDiff, SwarmArtifactFile,
    SwarmArtifactFinding, SwarmArtifactRisk, SwarmDashboardView, SwarmDispatch,
    SwarmGateDashboardRow, SwarmMissionKind, SwarmPersistenceView, SwarmSize, SwarmTask,
    SwarmTaskArtifacts, SwarmTaskDashboardRow, SwarmTaskPersistenceView, SwarmTemplate,
};

#[cfg(test)]
pub(crate) use test_fixtures::{
    merge_single_mission_runtime, test_runtime_with_running_and_queued_tasks,
    test_runtime_with_running_tasks, test_runtime_with_running_tasks_and_kind,
    test_runtime_with_running_tasks_and_template,
};
#[cfg(test)]
pub(crate) use types::SwarmTemplate as SwarmTemplateForTests;

#[cfg(test)]
use capacity::NIT_BASELINE_FDS;
#[cfg(test)]
use limits::{compute_effective_max_swarm_size, compute_large_swarm_warn_threshold};
