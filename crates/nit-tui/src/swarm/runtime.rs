use nit_core::{AgentMessage, AppState, MissionPhase, MissionRecord};

use super::mission::agent_workloads;
use super::types::{FollowupContext, FollowupMessage, FollowupTaskSnapshot, SwarmTask};
use super::{
    blocked_on, classify_swarm_mission_kind, dashboard_gate_rows, deduplicate_inherited_role_hints,
    direct_role_hint_for_agent, enumerate_scope_files, explicit_swarm_mission_kind_from_prompt,
    gate_bundle_label, is_priority_agent, next_mission_id, planner_role_hint_for_agent,
    push_system_message_to_mission, read_workspace_custom_gates, run_gates_label, stage_label,
    swarm_mission_title, task_state_dashboard_label, timestamp_label, Gate, GateBundle,
    SwarmDashboardView, SwarmDispatch, SwarmMissionKind, SwarmPersistenceView, SwarmRun,
    SwarmRuntime, SwarmSessionConfig, SwarmSize, SwarmStage, SwarmTaskDashboardRow,
    SwarmTaskPersistenceView, SwarmTaskState, SwarmTemplate, SYSTEM_ALERT_KIND,
};
use super::{SwarmCommand, SwarmLaunch};

impl SwarmRuntime {
    /// Used by the dispatch layer to inject role-specific context (e.g.
    /// the genome landscape appended to propose-role prompts) without
    /// threading scope through every dispatch.
    pub fn scope_files_for_mission(&self, mission_id: &str) -> Option<&[String]> {
        self.runs
            .get(mission_id)
            .map(|run| run.scope_files.as_slice())
    }

    #[cfg(test)]
    pub(crate) fn set_scope_files_for_test(&mut self, mission_id: &str, scope: Vec<String>) {
        if let Some(run) = self.runs.get_mut(mission_id) {
            run.scope_files = scope;
        }
    }

    pub fn is_active_mission(&self, mission_id: &str) -> bool {
        self.runs.contains_key(mission_id)
    }

    pub(crate) fn has_active_missions(&self) -> bool {
        !self.runs.is_empty()
    }

    /// Mission ids of every still-running swarm, in insertion order. Used
    /// by the abort orchestrator to find a fallback target when the
    /// operator's "current" mission has already terminated.
    pub fn active_mission_ids(&self) -> Vec<String> {
        self.runs.keys().cloned().collect()
    }

    /// Source of truth for "is the swarm done" — per-agent message scans
    /// can miss clones whose tasks were skipped or never dispatched.
    pub fn mission_is_complete(&self, mission_id: &str) -> bool {
        self.completed_runs.contains_key(mission_id)
    }

    /// True when terminated by an explicit operator abort rather than
    /// finishing naturally. Lets the breather show "Aborted" vs "Done".
    pub fn mission_was_aborted(&self, mission_id: &str) -> bool {
        self.completed_runs
            .get(mission_id)
            .is_some_and(|run| run.report_status.as_deref() == Some("ABORTED"))
    }

    pub(crate) fn completion_label(&self, mission_id: &str) -> Option<&'static str> {
        let run = self.completed_runs.get(mission_id)?;
        Some(match run.report_status.as_deref() {
            Some("ABORTED") => "Aborted",
            Some("ERROR") => "Error",
            Some("DONE") => "Done",
            _ => "Failed",
        })
    }

    pub fn swarm_stage_label(&self, mission_id: &str) -> Option<&'static str> {
        self.run_for_mission(mission_id).map(stage_label)
    }

    /// Explain a local proof that is running without a visible agent.
    pub fn swarm_stage_hint(&self, mission_id: &str) -> Option<&'static str> {
        self.proofs_pending
            .contains_key(mission_id)
            .then_some("local proof")
    }

    /// The actual route for the selected conversation, including completed
    /// missions that will reopen on the next follow-up.
    pub(crate) fn conversation_labels(&self, mid: &str) -> Option<(&'static str, &'static str)> {
        let run = self.run_for_mission(mid)?;
        Some((run.template.label(), run.mission_kind.label()))
    }

    pub fn session_config(&self, mission_id: &str) -> Option<SwarmSessionConfig> {
        let run = self.run_for_mission(mission_id)?;
        Some(SwarmSessionConfig {
            template: run.template.label().to_string(),
            size: run.agent_ids.len(),
            planner_agent_id: run.planner_agent_id.clone(),
        })
    }

    pub fn build_followup_planner_prompt(
        &mut self,
        state: &AppState,
        mission_id: &str,
        user_prompt: &str,
    ) -> Option<String> {
        let recent_messages = collect_recent_mission_messages(
            state,
            mission_id,
            super::prompts::FOLLOWUP_RECENT_MESSAGES_CAP,
        );
        let run = self.runs.get_mut(mission_id)?;
        let role_hints = role_hints_for_followup(state, run);
        let priority_agent_ids = priority_agents_for_followup(state, run);
        // Phase 8: cross-mission memory. Reuse the mission's spawn cwd so a
        // multipane followup keeps its pane's workspace. Clone the PathBuf
        // here so the subsequent `.take()` on prior_followup_snapshot can
        // mutably borrow `run` without conflicting with a shared borrow.
        let spawn_cwd = run.spawn_cwd.clone();
        let memory_hits = load_memory_hits(
            spawn_cwd.as_path(),
            user_prompt,
            &run.scope_files,
            &[mission_id],
        );
        let prior_context = run.prior_followup_snapshot.take();
        let mut prompt = super::prompts::build_scoped_planner_prompt(
            user_prompt,
            run.template,
            run.mission_kind,
            &run.planner_agent_id,
            &run.agent_ids,
            run.integrator_agent_id.as_deref(),
            &role_hints,
            &priority_agent_ids,
            spawn_cwd.as_path(),
            &memory_hits,
            prior_context.as_ref(),
            &recent_messages,
            &run.scope_files,
        );
        if let Some(plan) = &self.proof {
            prompt.push_str(&format!("\n\n{}", super::proof::guidance(plan)));
        }
        Some(prompt)
    }

    /// Re-activates a completed swarm so the planner can produce a new
    /// plan for a follow-up prompt. Clears prior tasks/outputs while
    /// keeping agent assignments and gate config intact. Snapshots the
    /// prior run's structured state onto `prior_followup_snapshot` BEFORE
    /// wiping so the next planner prompt can splice the `## PREVIOUS RUN`
    /// prelude (T22).
    pub fn reactivate_for_followup(
        &mut self,
        state: &mut AppState,
        mission_id: &str,
        user_prompt: Option<&str>,
    ) -> bool {
        let Some(mut run) = self.completed_runs.remove(mission_id) else {
            return self.runs.contains_key(mission_id);
        };

        // Mission-kind override: operator can flip Research -> General etc.
        // with the existing `mission:` token in @swarm syntax. Apply before
        // snapshotting so the prelude reflects the NEW kind, with a
        // `prior_mission_kind` breadcrumb naming the OLD one.
        let mut kind_switch = None;
        if let Some(prompt) = user_prompt {
            if let Some(new_kind) = explicit_swarm_mission_kind_from_prompt(prompt) {
                if new_kind != run.mission_kind {
                    kind_switch = Some((run.mission_kind, new_kind));
                    run.mission_kind = new_kind;
                }
            }
        }
        if let Some((from, to)) = kind_switch {
            push_system_message_to_mission(
                state,
                mission_id,
                format!("Mission kind switched: {} -> {}", from.label(), to.label()),
            );
        }

        let prior_snapshot = build_prior_followup_snapshot(&run, kind_switch.map(|(p, _)| p));

        // A completed mission retains its participants for inspection, and
        // abort also leaves the lanes in place. The new attempt reuses the
        // original logical pool, creating only its own assigned clones.
        if run.report_status.as_deref() == Some("ABORTED") {
            super::cleanup_swarm_clones_for_mission(state, mission_id);
        }
        if let Some(mission) = state
            .agents
            .missions
            .iter_mut()
            .find(|m| m.id == mission_id)
        {
            mission
                .assigned_agents
                .retain(|id| !super::clones::is_deferred_clone(&run, id));
        }

        push_system_message_to_mission(
            state,
            mission_id,
            format!(
                "Swarm template: {} | mission: {} | integrator: {} | verifier: {} | gates: {}",
                run.template.label(),
                run.mission_kind.label(),
                run.integrator_agent_id.as_deref().unwrap_or("(none)"),
                run.verifier_agent_id.as_deref().unwrap_or("(none)"),
                gate_bundle_label(run.gate_bundle.as_ref(), &run.gate_selection),
            ),
        );

        if let Some(prompt) = user_prompt {
            run.root_prompt = prompt.to_owned();
            // The prior snapshot keeps the old checklist. This attempt's
            // tasks and scoped gates must use the new request.
            run.scope_files = enumerate_scope_files(&run.spawn_cwd, prompt);
        }
        self.proof_reports.remove(mission_id);
        run.stage = SwarmStage::Planning;
        run.schedule = super::scheduler::Schedule::learn(
            &run.spawn_cwd,
            self.completed_runs.values().chain(std::iter::once(&run)),
        );
        run.tasks.clear();
        run.handoffs.clear();
        run.mail = Default::default();
        run.review_mail = None;
        run.synthesis_prompt = None;
        run.gate_output = None;
        run.gate_report = None;
        run.report_status = None;
        run.report_output = None;
        run.gate_retry_count = 0;
        run.verifier_retry_budget = super::constants::VERIFIER_RETRY_BUDGET_DEFAULT;
        run.repair_round = 0;
        run.last_plan_json = None;
        run.prior_violations.clear();
        state.genome_mission_modified.remove(mission_id);
        run.prior_followup_snapshot = Some(prior_snapshot);
        // A reopened planner may wait on a busy lane while the pane
        // changes directory. All stages must use the original project.
        state
            .agents
            .followup_workspaces
            .insert(mission_id.to_owned(), run.spawn_cwd.clone());
        self.runs.insert(mission_id.to_string(), run);
        true
    }

    pub fn swarm_dashboard(
        &self,
        state: &AppState,
        mission_id: &str,
    ) -> Option<SwarmDashboardView> {
        let run = self.run_for_mission(mission_id)?;
        let blocked = blocked_on(run);
        let tasks = run
            .tasks
            .iter()
            .map(|task| SwarmTaskDashboardRow {
                id: task.id.clone(),
                title: task.title.clone(),
                role: task.role.clone(),
                agent_id: task.agent_id.clone(),
                state: task_state_dashboard_label(task.state).into(),
                deps: task.deps.clone(),
                blocked_on: blocked(task),
                writes: task.writes,
                done_when: task.done_when.clone(),
                output_present: task.output.is_some(),
            })
            .collect::<Vec<_>>();

        let counts = TaskStateCounts::from_tasks(&run.tasks);

        let mut gates = dashboard_gate_rows(state, run);
        let mut bundle = run_gates_label(run);
        if let Some(proof) = &self.proof {
            bundle.get_or_insert_with(|| "local proof".into());
            gates.push(self.proof_row(mission_id, proof));
        }
        Some(SwarmDashboardView {
            mission_id: run.mission_id.clone(),
            template: run.template.label().into(),
            phase: stage_label(run).into(),
            done: counts.done,
            failed: counts.failed,
            skipped: counts.skipped,
            running: counts.running,
            queued: counts.queued,
            pending: counts.pending,
            tasks,
            gate_bundle: bundle,
            gates,
        })
    }

    pub fn swarm_persistence(&self, mission_id: &str) -> Option<SwarmPersistenceView> {
        self.persistence_view(mission_id, true)
    }

    /// Task starts need the DAG metadata, never the accumulated output bodies.
    pub(crate) fn task_start_snapshot(&self, mission_id: &str) -> Option<SwarmPersistenceView> {
        self.persistence_view(mission_id, false)
    }

    fn persistence_view(
        &self,
        mission_id: &str,
        include_outputs: bool,
    ) -> Option<SwarmPersistenceView> {
        let run = if include_outputs {
            self.run_for_mission(mission_id)?
        } else {
            self.runs
                .get(mission_id)
                .filter(|run| run.stage == SwarmStage::Executing)?
        };
        let blocked = blocked_on(run);
        let tasks = run
            .tasks
            .iter()
            .map(|task| SwarmTaskPersistenceView {
                schedule: run.schedule.history(&task.id),
                handoffs: run.handoffs.get(&task.id).cloned().unwrap_or_default(),
                id: task.id.clone(),
                title: task.title.clone(),
                role: task.role.clone(),
                agent_id: task.agent_id.clone(),
                state: task_state_dashboard_label(task.state).into(),
                deps: task.deps.clone(),
                blocked_on: blocked(task),
                writes: task.writes,
                done_when: task.done_when.clone(),
                expected_artifacts: task.artifacts.clone(),
                expected_artifacts_missing: task.expected_artifacts_missing,
                output_present: task.output.is_some(),
                output: if include_outputs {
                    task.output.clone()
                } else {
                    None
                },
                artifacts: if include_outputs {
                    task.parsed_artifacts.clone()
                } else {
                    None
                },
            })
            .collect::<Vec<_>>();
        let output = run
            .report_output
            .as_ref()
            .filter(|_| run.report_status.is_some());
        Some(SwarmPersistenceView {
            evidence: run.mail.summaries(),
            proof: self.proof.as_ref().map(|p| self.proof_row(mission_id, p)),
            workspace: run.spawn_cwd.clone(),
            mission_id: run.mission_id.clone(),
            template: run.template.label().into(),
            phase: stage_label(run).into(),
            gate_bundle: run_gates_label(run),
            gate_selection: run.effective_gate_selection().to_owned(),
            gate_report: run.gate_report.clone(),
            gate_output: run.gate_output.clone(),
            report_status: run.report_status.clone(),
            report_agent_id: output.map(|_| run.planner_agent_id.clone()),
            report_output: output.cloned(),
            tasks,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn start(
        &mut self,
        state: &mut AppState,
        planner_agent_id: String,
        agent_ids: Vec<String>,
        size: SwarmSize,
        template: Option<String>,
        mission_kind: Option<SwarmMissionKind>,
        root_prompt: String,
    ) -> Option<(String, Vec<SwarmDispatch>)> {
        self.start_with_budget_overrides(
            state,
            planner_agent_id,
            agent_ids,
            size,
            template,
            mission_kind,
            root_prompt,
            std::collections::HashMap::new(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn start_with_budget_overrides(
        &mut self,
        state: &mut AppState,
        planner_agent_id: String,
        agent_ids: Vec<String>,
        size: SwarmSize,
        template: Option<String>,
        mission_kind: Option<SwarmMissionKind>,
        root_prompt: String,
        prompt_budgets: std::collections::HashMap<String, usize>,
    ) -> Option<(String, Vec<SwarmDispatch>)> {
        self.start_command(
            state,
            planner_agent_id,
            agent_ids,
            SwarmCommand {
                size,
                template,
                mission_kind,
                prompt: root_prompt,
                prompt_budgets,
            },
            SwarmLaunch::Requested,
        )
    }

    pub(crate) fn start_command(
        &mut self,
        state: &mut AppState,
        planner_agent_id: String,
        agent_ids: Vec<String>,
        command: SwarmCommand,
        launch: SwarmLaunch,
    ) -> Option<(String, Vec<SwarmDispatch>)> {
        let SwarmCommand {
            size,
            template,
            mission_kind,
            prompt: root_prompt,
            prompt_budgets,
        } = command;
        let mut agents = filter_dispatchable_agents(state, &planner_agent_id, agent_ids);

        let template_kind = super::parse_swarm_template(template.as_deref());
        let mission_kind = classify_swarm_mission_kind(&root_prompt, mission_kind);
        let spawn_cwd = crate::app::resolve_dispatch_cwd(state, &planner_agent_id);
        if self.proof.as_ref().is_some_and(|p| !p.within(&spawn_cwd)) {
            state.status =
                Some("Cannot start swarm. All proof files must belong to this workspace.".into());
            return None;
        }
        // Reject an invalid gate policy before reserving a mission or cloning
        // lanes. A typo must not silently switch off a project's checks.
        let gate_setup = match launch {
            SwarmLaunch::Requested => match resolve_gates(&spawn_cwd) {
                Ok(setup) => setup,
                Err(error) => {
                    state.status = Some(format!(
                        "Cannot start swarm, invalid gate configuration. {error}"
                    ));
                    return None;
                }
            },
            SwarmLaunch::Inferred(_) => GateSetup {
                bundle: None,
                custom: None,
                selection_source: "disabled:auto-swarm".into(),
            },
        };
        let mission_id = match next_mission_id(state, &spawn_cwd) {
            Ok(id) => id,
            Err(error) => {
                state.status = Some(format!(
                    "Cannot start swarm in {}: {error}",
                    spawn_cwd.display()
                ));
                return None;
            }
        };

        let base_count = agents.len();
        if !super::clones::reserve_clone_ids(
            state,
            &mission_id,
            template_kind,
            size,
            &planner_agent_id,
            &mut agents,
        ) {
            let _ = std::fs::remove_dir(spawn_cwd.join(".nit/swarm").join(&mission_id));
            return None;
        }

        if agents.len() < 2 {
            let _ = std::fs::remove_dir(spawn_cwd.join(".nit/swarm").join(&mission_id));
            state.status = Some("A swarm needs at least two available lanes.".into());
            return None;
        }

        record_mission_in_state(
            state,
            &mission_id,
            &root_prompt,
            template_kind,
            mission_kind,
            &agents[..base_count],
            agents.len(),
        );

        let (integrator_agent_id, integrator_locked) =
            select_integrator(state, template_kind, &planner_agent_id, &agents);

        let role_hints = compute_role_hints(
            state,
            template_kind,
            &planner_agent_id,
            &agents,
            integrator_agent_id.as_deref(),
            mission_kind,
        );
        let priority_agent_ids =
            compute_priority_agent_ids(state, template_kind, &planner_agent_id, &agents);

        // Resolve the spawn cwd once per mission. Single-pane:
        // `state.workspace_root`; multipane: the dispatching pane's cwd.
        // Every prompt builder, scope walk, gate detector and mission-memory
        // load is keyed off this — never `state.workspace_root` directly —
        // so a non-Rust pane doesn't inherit Rust gates from the harness.
        let scope_files = enumerate_scope_files(spawn_cwd.as_path(), &root_prompt);
        let memory_hits = load_memory_hits(
            spawn_cwd.as_path(),
            &root_prompt,
            &scope_files,
            &[mission_id.as_str()],
        );
        let mut plan_prompt = super::prompts::build_scoped_planner_prompt(
            &root_prompt,
            template_kind,
            mission_kind,
            &planner_agent_id,
            &agents,
            integrator_agent_id.as_deref(),
            &role_hints,
            &priority_agent_ids,
            spawn_cwd.as_path(),
            &memory_hits,
            None,
            &[],
            &scope_files,
        );

        if let Some(proof) = &self.proof {
            let notice = super::proof::guidance(proof);
            super::push_system_alert_to_mission(state, &mission_id, notice.clone());
            plan_prompt.push_str(&format!(
                "\n\n{notice} Include these constraints in the writing and review tasks."
            ));
        }
        if let SwarmLaunch::Inferred(reason) = launch {
            super::push_system_alert_to_mission(
                    state,
                    &mission_id,
                    format!(
                        "Auto swarm chose {} with {} agents for {reason}. Command gates are off. Use /abort to stop.",
                        template_kind.label(), agents.len()
                    ),
                );
        }
        let verifier_agent_id = select_verifier(
            state,
            &planner_agent_id,
            integrator_agent_id.as_deref(),
            &agents,
            gate_setup.has_gates()
                && !(gate_setup.selection_source.starts_with("auto:")
                    && super::intent::read_only_request(&root_prompt)),
            &[],
        );

        push_system_message_to_mission(
            state,
            &mission_id,
            format!(
                "Swarm template: {} | mission: {} | integrator: {} | verifier: {} | gates: {}",
                template_kind.label(),
                mission_kind.label(),
                integrator_agent_id.as_deref().unwrap_or("(none)"),
                verifier_agent_id.as_deref().unwrap_or("(none)"),
                gate_bundle_label(gate_setup.bundle.as_ref(), &gate_setup.selection_source)
            ),
        );

        self.completed_runs.remove(&mission_id);
        state.genome_mission_modified.remove(&mission_id);
        state
            .agents
            .followup_workspaces
            .insert(mission_id.clone(), spawn_cwd.clone());
        self.runs.insert(
            mission_id.clone(),
            SwarmRun {
                launch,
                mission_id: mission_id.clone(),
                root_prompt,
                template: template_kind,
                mission_kind,
                schedule: super::scheduler::Schedule::learn(
                    &spawn_cwd,
                    self.completed_runs.values(),
                ),
                spawn_cwd,
                planner_agent_id: planner_agent_id.clone(),
                integrator_agent_id: integrator_agent_id.clone(),
                integrator_locked,
                verifier_agent_id,
                gate_bundle: gate_setup.bundle,
                gate_custom: gate_setup.custom,
                gate_selection: gate_setup.selection_source,
                agent_ids: agents,
                stage: SwarmStage::Planning,
                tasks: Vec::new(),
                synthesis_prompt: None,
                gate_output: None,
                gate_report: None,
                report_status: None,
                report_output: None,
                scope_files,
                gate_retry_count: 0,
                verifier_retry_budget: super::constants::VERIFIER_RETRY_BUDGET_DEFAULT,
                repair_round: 0,
                last_plan_json: None,
                prior_violations: Vec::new(),
                mail: Default::default(),
                review_mail: None,
                handoffs: Default::default(),
                prompt_budget_defaults: self.prompt_budgets.clone(),
                prompt_budgets,
                prior_followup_snapshot: None,
            },
        );

        Some((
            mission_id.clone(),
            vec![SwarmDispatch {
                read_only: true,
                agent_id: planner_agent_id,
                mission_id,
                prompt: plan_prompt,
                task_role: None,
            }],
        ))
    }

    pub(crate) fn is_inferred_mission(&self, mission_id: &str) -> bool {
        self.run_for_mission(mission_id)
            .is_some_and(|run| matches!(run.launch, SwarmLaunch::Inferred(_)))
    }

    /// Borrow just the active tasks. Chat redraws must never materialize
    /// dashboard rows, task outputs, dependencies or delivery histories.
    pub(crate) fn running_tasks(&self, mid: &str) -> impl Iterator<Item = &SwarmTask> {
        self.runs
            .get(mid)
            .into_iter()
            .flat_map(|run| &run.tasks)
            .filter(|task| task.state == SwarmTaskState::Running)
    }

    pub(crate) fn dispatched_worker_count(&self, mid: &str) -> usize {
        self.runs
            .get(mid)
            .map_or(0, |run| run.schedule.dispatched_worker_count())
    }

    pub(crate) fn task_progress(&self, mid: &str) -> Option<(usize, usize, usize)> {
        let run = self.runs.get(mid)?;
        if run.stage == SwarmStage::Planning || run.tasks.is_empty() {
            return None;
        }
        let (mut done, mut failed) = (0, 0);
        for task in &run.tasks {
            match task.state {
                SwarmTaskState::Done => done += 1,
                SwarmTaskState::Failed => failed += 1,
                _ => {}
            }
        }
        Some((done, run.tasks.len(), failed))
    }

    pub(crate) fn active_checks(&self, mid: &str) -> Option<String> {
        let run = self.runs.get(mid)?;
        if run.stage == SwarmStage::Planning && run.gate_selection.starts_with("auto:") {
            return None;
        }
        run_gates_label(run)
    }

    pub(super) fn run_for_mission(&self, mission_id: &str) -> Option<&SwarmRun> {
        self.runs
            .get(mission_id)
            .or_else(|| self.completed_runs.get(mission_id))
    }

    /// Lookup the mission kind for a swarm run. Used by the inline-breather
    /// label so a research mission whose clones span multiple roles
    /// (recon/design/propose/review) still reports as "Researching ..."
    /// instead of dropping to the role-uniformity fallback.
    pub fn mission_kind(&self, mission_id: &str) -> Option<SwarmMissionKind> {
        self.run_for_mission(mission_id).map(|run| run.mission_kind)
    }

    /// Aborts a single in-flight swarm. Marks the run cancelled (moves it
    /// from `runs` to `completed_runs` with a synthetic "ABORTED" status),
    /// drains only this mission’s queued turns, pushes a
    /// `SYSTEM_ALERT_KIND` message, and returns agent ids whose in-flight
    /// subprocess turns the caller still needs to kill via `CancelTurn`.
    ///
    /// Idempotent — empty Vec when the mission is unknown or already
    /// complete. Doesn't tear down clones; keeps them around so the
    /// operator can inspect what happened.
    pub fn abort_mission(&mut self, state: &mut AppState, mission_id: &str) -> Vec<String> {
        let Some(mut run) = self.runs.remove(mission_id) else {
            return Vec::new();
        };
        if self.proofs_pending.remove(mission_id).is_some() {
            run.report_output = None;
        }
        crate::app::mark_mission_provenance_dirty(state, mission_id);
        // A reservation never started a provider turn. Avoid issuing a
        // cancellation for every unused worker in a large planning pool.
        let mut agent_ids = state
            .agents
            .missions
            .iter()
            .find(|mission| mission.id == mission_id)
            .map_or_else(
                || run.agent_ids.clone(),
                |mission| mission.assigned_agents.clone(),
            );
        run.report_status = Some("ABORTED".into());
        for task in run.tasks.iter_mut() {
            if !task.state.is_terminal() {
                task.state = SwarmTaskState::Skipped;
            }
        }
        super::evidence::refresh(&mut run);
        self.completed_runs.insert(mission_id.to_string(), run);

        self.close_undelivered(state, mission_id);

        // A base lane can also serve direct chat and other missions. The
        // runner cancels by agent ID, so exclude unrelated active turns.
        super::clones::drain_queued_turns_for_agents(state, &agent_ids, Some(mission_id));
        agent_ids.retain(|id| {
            state.agents.agents_get(id).is_none_or(|lane| {
                lane.current_mission.as_deref() == Some(mission_id)
                    || (lane.status != nit_core::AgentStatus::Running
                        && !state.agents.active_turns.contains_key(id))
            })
        });

        // Compute the timestamp first to release the &mut state borrow
        // before grabbing the mission record.
        let now = timestamp_label(state);
        if let Some(mission) = state
            .agents
            .missions
            .iter_mut()
            .find(|m| m.id == mission_id)
        {
            mission.status = "ABORTED".into();
            mission.phase = MissionPhase::Report;
            mission.updated_at = now;
        }

        super::push_system_alert_to_mission(
            state,
            mission_id,
            "Mission aborted by operator. In-flight turns are being killed; \
             queued turns dropped."
                .into(),
        );

        agent_ids
    }

    /// Abort all missions and discard queued standalone turns before a runner
    /// completion can dispatch them. Return all affected agent IDs.
    pub fn abort_all(&mut self, state: &mut AppState) -> Vec<String> {
        let mission_ids: Vec<String> = self.runs.keys().cloned().collect();
        let mut all_agents: Vec<String> = Vec::new();
        for mid in mission_ids {
            all_agents.extend(self.abort_mission(state, &mid));
        }
        all_agents.extend(state.agents.active_turns.keys().cloned());
        all_agents.extend(
            state
                .agents
                .agents
                .iter()
                .filter(|lane| lane.status == nit_core::AgentStatus::Running)
                .map(|lane| lane.id.clone()),
        );
        all_agents.extend(
            state
                .agents
                .queued_codex_turns
                .iter()
                .map(|turn| turn.agent_id.clone()),
        );
        all_agents.extend(
            state
                .agents
                .queued_claude_turns
                .iter()
                .map(|turn| turn.agent_id.clone()),
        );
        all_agents.sort_unstable();
        all_agents.dedup();
        super::clones::drain_queued_turns_for_agents(state, &all_agents, None);
        all_agents
    }
}

#[derive(Default)]
struct TaskStateCounts {
    done: usize,
    failed: usize,
    skipped: usize,
    running: usize,
    queued: usize,
    pending: usize,
}

impl TaskStateCounts {
    fn from_tasks(tasks: &[super::SwarmTask]) -> Self {
        let mut counts = Self::default();
        for task in tasks.iter() {
            match task.state {
                SwarmTaskState::Done => counts.done += 1,
                SwarmTaskState::Failed => counts.failed += 1,
                SwarmTaskState::Skipped => counts.skipped += 1,
                SwarmTaskState::Running => counts.running += 1,
                SwarmTaskState::Ready | SwarmTaskState::Dispatched => counts.queued += 1,
                SwarmTaskState::Pending => counts.pending += 1,
            }
        }
        counts
    }
}

struct GateSetup {
    bundle: Option<GateBundle>,
    custom: Option<Vec<Gate>>,
    selection_source: String,
}

impl GateSetup {
    fn has_gates(&self) -> bool {
        self.bundle.is_some() || self.custom.is_some()
    }
}

fn filter_dispatchable_agents(
    state: &AppState,
    planner_agent_id: &str,
    agent_ids: Vec<String>,
) -> Vec<String> {
    let mut seen = std::collections::HashSet::with_capacity(agent_ids.len());
    let mut agents: Vec<_> = agent_ids
        .iter()
        .filter(|id| seen.insert(id.as_str()))
        .filter(|id| {
            state
                .agents
                .agents_get(id)
                .is_some_and(|lane| !lane.shadow && (lane.is_codex() || lane.is_claude()))
        })
        .cloned()
        .collect();
    if !agents.iter().any(|id| id == planner_agent_id) {
        agents.insert(0, planner_agent_id.to_string());
    }
    agents
}

fn record_mission_in_state(
    state: &mut AppState,
    mission_id: &str,
    root_prompt: &str,
    template: SwarmTemplate,
    mission_kind: SwarmMissionKind,
    base_agents: &[String],
    capacity: usize,
) {
    let title = swarm_mission_title(root_prompt, mission_id, template, mission_kind);
    let at = timestamp_label(state);
    state.agents.missions.push(MissionRecord {
        id: mission_id.to_string(),
        title,
        phase: MissionPhase::Plan,
        swarm: true,
        // Keep unassigned clone slots in SwarmRun only. Mission views,
        // broadcasts and saved records refer to concrete participants.
        assigned_agents: base_agents.to_vec(),
        status: "PLAN".into(),
        updated_at: at.clone(),
    });
    state.agents.mission_selected = state.agents.missions.len().saturating_sub(1);
    state.agents.selected_mission = Some(mission_id.to_string());

    state.agents.alerts.push(nit_core::AgentAlert {
        severity: nit_core::AgentAlertSeverity::Info,
        source: "swarm".into(),
        message: format!("Created swarm mission {mission_id} with room for {capacity} agents."),
        at,
    });
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum RoleFit {
    Match,
    Flexible,
    Other,
}

fn role_fit(state: &AppState, id: &str, roles: &[&str]) -> RoleFit {
    match direct_role_hint_for_agent(&state.agents.swarm_role_by_agent_id, id) {
        Some(role) if roles.contains(&role.as_str()) => RoleFit::Match,
        None => RoleFit::Flexible,
        Some(_) => RoleFit::Other,
    }
}

fn select_integrator(
    state: &AppState,
    template: SwarmTemplate,
    planner_agent_id: &str,
    agents: &[String],
) -> (Option<String>, bool) {
    let workers = agents.iter().filter(|id| id.as_str() != planner_agent_id);
    // Bulk designations apply within the operator's marked pool. Other
    // templates only suggest a writer, leaving the final plan in control.
    let bulk = template == SwarmTemplate::Bulk;
    let marked_only = bulk && workers.clone().any(|id| is_priority_agent(state, id));
    let workload = agent_workloads(state);
    let best = workers
        .filter(|id| !marked_only || is_priority_agent(state, id))
        .map(|id| (id, role_fit(state, id, &["integrate"])))
        .min_by_key(|(id, fit)| (*fit, workload(id)));
    match best {
        Some((id, fit)) => (Some(id.clone()), bulk && fit == RoleFit::Match),
        None => (None, false),
    }
}

fn compute_role_hints(
    state: &AppState,
    template: SwarmTemplate,
    planner_agent_id: &str,
    agents: &[String],
    integrator_agent_id: Option<&str>,
    mission_kind: SwarmMissionKind,
) -> Vec<(String, String)> {
    let mut role_hints: Vec<(String, String)> = agents
        .iter()
        .filter(|id| id.as_str() != planner_agent_id)
        .filter(|id| {
            template != SwarmTemplate::Lab
                || direct_role_hint_for_agent(&state.agents.swarm_role_by_agent_id, id).is_some()
        })
        .map(|id| {
            (
                id.clone(),
                planner_role_hint_for_agent(
                    &state.agents.swarm_role_by_agent_id,
                    id.as_str(),
                    integrator_agent_id,
                    mission_kind,
                ),
            )
        })
        .collect();
    deduplicate_inherited_role_hints(&mut role_hints, &state.agents.swarm_role_by_agent_id);
    role_hints
}

fn compute_priority_agent_ids(
    state: &AppState,
    template: SwarmTemplate,
    planner_agent_id: &str,
    agents: &[String],
) -> Vec<String> {
    if !matches!(template, SwarmTemplate::Parallel | SwarmTemplate::Bulk) {
        return Vec::new();
    }
    agents
        .iter()
        .filter(|id| id.as_str() != planner_agent_id)
        .filter(|id| is_priority_agent(state, id.as_str()))
        .cloned()
        .collect()
}

fn role_hints_for_followup(state: &AppState, run: &SwarmRun) -> Vec<(String, String)> {
    compute_role_hints(
        state,
        run.template,
        &run.planner_agent_id,
        &run.agent_ids,
        run.integrator_agent_id.as_deref(),
        run.mission_kind,
    )
}

fn priority_agents_for_followup(state: &AppState, run: &SwarmRun) -> Vec<String> {
    compute_priority_agent_ids(state, run.template, &run.planner_agent_id, &run.agent_ids)
}

fn load_memory_hits(
    spawn_cwd: &std::path::Path,
    prompt: &str,
    scope_files: &[String],
    exclude_mission_ids: &[&str],
) -> Vec<nit_core::MissionHit> {
    let scope_tokens = nit_core::mission_memory::path_tokens(scope_files);
    let index = nit_core::mission_memory::load_or_build(spawn_cwd);
    nit_core::mission_memory::retrieve_similar(
        &index,
        prompt,
        &scope_tokens,
        exclude_mission_ids,
        3,
    )
}

fn build_prior_followup_snapshot(
    run: &SwarmRun,
    prior_mission_kind: Option<SwarmMissionKind>,
) -> FollowupContext {
    let tasks = run
        .tasks
        .iter()
        .map(FollowupTaskSnapshot::from_task)
        .collect();
    FollowupContext {
        mission_kind: run.mission_kind,
        template: run.template,
        gate_selection: run.effective_gate_selection().to_owned(),
        gate_report: run.gate_report.clone(),
        report_status: run.report_status.clone(),
        report_output: run.report_output.clone(),
        scope_files: run.scope_files.clone(),
        tasks,
        prior_mission_kind,
    }
}

fn collect_recent_mission_messages(
    state: &AppState,
    mission_id: &str,
    cap: usize,
) -> Vec<FollowupMessage> {
    let mut picked: Vec<FollowupMessage> = state
        .agents
        .messages
        .iter()
        .rev()
        .filter(|m| m.mission_id.as_deref() == Some(mission_id))
        .filter(|m| is_substantive_followup_message(m))
        .take(cap)
        .map(|m| FollowupMessage {
            agent_id: m.agent_id.clone(),
            text: if m.agent_id.is_some() {
                super::task_mail::ordinary(&m.text).into_owned()
            } else {
                m.text.clone()
            },
            kind: m.kind.clone(),
        })
        .collect();
    picked.reverse();
    picked
}

// Task instructions belong to the original recipient. History views can
// include unsent drafts or receipts from other missions. Exclude them before
// counting the messages to carry into the next plan.
fn is_substantive_followup_message(m: &AgentMessage) -> bool {
    m.agent_id.as_deref() != Some("swarm")
        && !matches!(
            m.kind.as_deref(),
            Some(SYSTEM_ALERT_KIND | super::TASK_FOLLOWUP_KIND | "followup-history")
        )
}

fn resolve_gates(spawn_cwd: &std::path::Path) -> Result<GateSetup, String> {
    let config = super::config::gate_config(spawn_cwd)?;
    let custom = read_workspace_custom_gates(config.as_ref())?;
    let default = super::read_workspace_gate_default(config.as_ref())?;
    let gate_selection = GateBundle::detect_with_default(spawn_cwd, default.as_deref());
    if gate_selection.bundle == Some(GateBundle::Genome) {
        return Err(super::RETIRED_GENOME_GATE.into());
    }
    let selection_source = match custom.as_ref() {
        Some(gates) => format!("custom({} gates)|{}", gates.len(), gate_selection.source),
        None => gate_selection.source,
    };
    Ok(GateSetup {
        bundle: gate_selection.bundle,
        custom,
        selection_source,
    })
}

pub(super) fn select_verifier(
    state: &AppState,
    planner_agent_id: &str,
    integrator_agent_id: Option<&str>,
    agents: &[String],
    has_gates: bool,
    tasks: &[SwarmTask],
) -> Option<String> {
    if !has_gates {
        return None;
    }
    // Prefer an independent check. Once planned, actual assignments take
    // precedence over roster hints. Exact ties retain the supplied order.
    let workload = agent_workloads(state);
    let mut assignments = std::collections::HashMap::new();
    for task in tasks {
        let (writes, checks) = assignments
            .entry(task.agent_id.as_str())
            .or_insert((false, false));
        *writes |= task.writes;
        *checks |= matches!(task.role.as_deref(), Some("test" | "review"));
    }
    agents
        .iter()
        .filter(|id| id.as_str() != planner_agent_id)
        .min_by_key(|id| {
            let (writes, checks) = assignments.get(id.as_str()).copied().unwrap_or_default();
            (
                integrator_agent_id == Some(id.as_str()),
                writes,
                !checks,
                role_fit(state, id, &["test", "review"]),
                workload(id),
            )
        })
        .cloned()
}
