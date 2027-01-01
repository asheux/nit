//! Completion only edits the draft. The dispatcher rechecks live recipients,
//! mission membership and workspace access when the user sends it.
use super::{Choice, Kind, Scope};
use crate::{app::chat_lane_runnable, multipane::agent_id, swarm};
use nit_core::{state::WorkspaceAccess, AppState};

pub(super) fn collect(state: &AppState, scope: &Scope<'_>, out: &mut Vec<Choice>) {
    match scope.kind {
        Kind::Slash => return commands(state, scope, out),
        Kind::Inline => return,
        _ => {}
    }
    let pinned = match scope.pane {
        Some(pane) => pane.swarm_draft_target.as_ref(),
        None => state.agents.swarm_draft_target.as_ref(),
    };
    let active = scope
        .swarm
        .zip(scope.mission)
        .filter(|(runtime, mid)| runtime.is_active_mission(mid));
    let followup = pinned.is_some() || active.is_some();
    if let Some((runtime, mid)) = active {
        if !pinned.is_some_and(|target| target.needs_choice) {
            tasks(runtime, mid, scope.kind, out);
        }
    } else if !followup
        && !matches!(scope.kind, Kind::Task)
        && scope.mission.is_none_or(agent_id::is_pane_chat_mission_id)
    {
        models(state, scope, out);
    }
    if matches!(scope.kind, Kind::At) {
        modes(state, scope, followup, out);
    }
}

// Addresses are single tokens. In particular, a planner-supplied ID cannot
// introduce text into the message body.
fn token(id: &str) -> bool {
    !id.is_empty() && !id.chars().any(|c| c.is_whitespace() || c.is_control())
}

fn models(state: &AppState, scope: &Scope<'_>, out: &mut Vec<Choice>) {
    use nit_core::AgentStatus;
    let mission = scope.mission.or_else(|| {
        scope
            .pane
            .map(|pane| pane.chat_mission_id.as_str())
            .filter(|id| !id.is_empty())
    });
    let agents = &state.agents;
    #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    enum Activity {
        Running,
        Queued,
        Elsewhere,
    }
    use Activity::*;
    // The parent may still record a previous mission while its shadows
    // work. Index each turn under its visible recipient using the actual
    // worker's mission and stage. A running sibling beats a queued one.
    let mut activity = std::collections::HashMap::new();
    let mut record = |id, rank: Activity| {
        let parent = crate::shadow::parse_shadow_lane_id(id).map_or(id, |(base, _, _)| base);
        let current = activity.entry(parent).or_insert(rank);
        *current = (*current).min(rank);
    };
    for worker in &agents.agents {
        let turn = agents.active_turns.get(&worker.id);
        if turn.is_none() && worker.status != AgentStatus::Running {
            continue;
        }
        let rank = if worker.current_mission.as_deref() != mission {
            Elsewhere
        } else if turn.and_then(|t| t.stage.as_deref()) == Some("queued") {
            Queued
        } else {
            Running
        };
        record(worker.id.as_str(), rank);
    }
    for (id, mid) in agents
        .queued_codex_turns
        .iter()
        .map(|turn| (turn.agent_id.as_str(), turn.mission_id.as_deref()))
        .chain(
            agents
                .queued_claude_turns
                .iter()
                .map(|turn| (turn.agent_id.as_str(), turn.mission_id.as_deref())),
        )
    {
        if mid == mission {
            record(id, Queued);
        }
    }
    let mut lanes: Vec<_> = agents
        .agents
        .iter()
        .filter_map(|lane| {
            let id = lane.id.as_str();
            let work = activity.get(id).copied();
            if !crate::app::direct_recipient_eligible(state, lane, scope.pane, mission, |_| {
                matches!(work, Some(Running | Queued))
            }) {
                return None;
            }
            let (priority, badge) = match work {
                Some(Running) => (0, "Running"),
                Some(Queued) => (1, "Queued"),
                _ if lane.status == AgentStatus::Waiting
                    && lane.current_mission.as_deref() == mission =>
                {
                    (2, "Waiting")
                }
                Some(Elsewhere) => (4, "Busy elsewhere"),
                None if lane.status == AgentStatus::Waiting => (4, "Busy elsewhere"),
                None if lane.status == AgentStatus::Error => (5, "Error"),
                None => (3, "Idle"),
            };
            let selected = !agents.chat_needs_recipient && scope.agent == Some(id);
            Some(((priority, !selected), lane, badge))
        })
        .collect();
    lanes.sort_by_key(|(key, _, _)| *key);
    for (_, lane, badge) in lanes {
        let id = lane.id.as_str();
        let label = match agent_id::parse_pane_agent_id(id) {
            Some((base, _)) => {
                let suffix = swarm::chat_clone_base_id(id).map_or("", |parent| &id[parent.len()..]);
                format!("{base}{suffix}")
            }
            None => id.to_owned(),
        };
        let provider = if lane.is_codex() { "Codex" } else { "Claude" };
        let role = state
            .agents
            .swarm_role_by_agent_id
            .get(id)
            .unwrap_or(&lane.role);
        let detail = if role.is_empty() || role == id || role.eq_ignore_ascii_case(provider) {
            provider.to_owned()
        } else {
            format!("{provider} · {role}")
        };
        out.push(
            Choice::new("Agent", label, detail, format!("@agent {id} "))
                .ids(id)
                .aliases(format!("agent model {provider} {role}"))
                .badge(badge),
        );
    }
}

fn tasks(runtime: &swarm::SwarmRuntime, mid: &str, kind: Kind, out: &mut Vec<Choice>) {
    let mut candidates: Vec<_> = runtime.followup_candidates(mid).collect();
    // @agent resolves only when that owner has exactly one live task.
    // Count before filtering IDs, including tasks that cannot be typed.
    let mut owners = std::collections::HashMap::new();
    for (task, _, live) in &candidates {
        if *live {
            *owners.entry(task.agent_id.as_str()).or_insert(0usize) += 1;
        }
    }
    candidates.sort_by_key(|(_, status, _)| match *status {
        "Running" => 0,
        "Queued" => 1,
        "Pending" => 2,
        _ => 3,
    });
    for (task, status, live) in candidates {
        let id = &task.id;
        let owner = &task.agent_id;
        let role = task.role.as_deref().unwrap_or_default();
        let synonyms = match role {
            "review" => "reviewer audit",
            "test" => "tester tests testing",
            "integrate" => "integrator writer implementer",
            "propose" => "proposer",
            _ => "",
        };
        let name = swarm::compact_agent_display_id(owner);
        let title: String = task
            .title
            .chars()
            .filter(|c| !c.is_control())
            .take(120)
            .collect();
        let mut aliases = format!("{role} {synonyms} {title} {mid}");
        // A shared owner's name is only visible in the detail column.
        // Mentions are one token, even for a multiword callsign.
        if &name != owner {
            aliases.push(' ');
            aliases.push_str(&name.replace(' ', ""));
            if name.contains(' ') {
                aliases.push(' ');
                aliases.push_str(&name.replace(' ', "-"));
            }
        }
        let unique = live && token(owner) && owners.get(owner.as_str()) == Some(&1);
        // One row per task. In the general picker show its owner first,
        // but bind to the task so a reassignment cannot redirect the note.
        // Explicit @agent keeps its owner semantics when unambiguous.
        let task_label = format!("{id} · {title}");
        let owner_label = if role.is_empty() {
            name
        } else {
            format!("{role} · {name}")
        };
        let choice = if unique && kind != Kind::Task && (kind == Kind::Agent || !token(id)) {
            Choice::new("Agent", owner_label, task_label, format!("@agent {owner} "))
        } else if token(id) {
            let insert = format!("@task {id} ");
            if unique && kind == Kind::At {
                Choice::new("Agent", owner_label, task_label, insert)
            } else {
                Choice::new("Task", task_label, owner_label, insert)
            }
        } else {
            continue;
        };
        // An owner ID can also be another worker's task ID. Exact matches
        // in a scoped query must honor the requested namespace.
        let (ids, secondary) = match kind {
            Kind::Task => (id.to_owned(), owner.as_str()),
            Kind::Agent => (owner.to_owned(), id.as_str()),
            _ => (format!("{id} {owner}"), ""),
        };
        out.push(
            choice
                .ids(ids)
                .aliases(format!("task agent {aliases} {secondary}"))
                .badge(status),
        );
    }
}

fn modes(state: &AppState, scope: &Scope<'_>, followup: bool, out: &mut Vec<Choice>) {
    let proof = scope.swarm.is_some_and(swarm::SwarmRuntime::requires_proof);
    let mut add = |mode: &'static str, detail: &'static str, aliases: &'static str| {
        out.push(Choice::new("Mode", mode, detail, format!("{mode} ")).aliases(aliases));
    };
    if !followup {
        add("@single", "Ask the selected model directly", "direct solo");
    }
    add("@swarm", "Start a team mission", "team planner");
    if !followup || !proof {
        add("@shadow", "Run with shadow agents", "review");
        add(
            "@all",
            "Broadcast to available agents",
            "broadcast everyone",
        );
        add("@new", "Start a fresh chat if busy", "clone");
    }
    add(
        "@queue",
        if followup {
            "Queue a task follow-up"
        } else {
            "Queue for the selected model"
        },
        "q pending",
    );
    if state.agents.multiway_enabled {
        if !proof && state.agents.claude_cli_available {
            add("@multiway", "Explore alternatives with Claude", "search");
        }
        // During a mission only the exact @multiway token escapes the
        // follow-up parser. Other spellings become ordinary prompt text.
        if !followup {
            add("@multiway-graph", "Render the search graph", "dag");
            add("@multiway-popup", "Toggle the live search view", "dag");
        }
    }
    add("@abort", "Stop current work", "cancel");

    if !state.agents.chat_needs_recipient
        && scope
            .agent
            .and_then(|id| state.agents.agents_get(id))
            .is_some_and(|lane| chat_lane_runnable(state, lane))
    {
        use swarm::SwarmTemplate::*;
        for (template, detail) in [
            (Lab, "Review proposals with one writer"),
            (Bulk, "Judge competing proposals"),
            (Parallel, "Split independent tasks"),
        ] {
            let preset = template.label();
            let size = swarm::DEFAULT_SWARM_SIZE;
            out.push(
                Choice::new(
                    "Mode",
                    format!("{preset} · {size} agents"),
                    detail,
                    format!("@swarm {size} t={preset} "),
                )
                .aliases(format!("swarm template {preset}")),
            );
        }
    }
}

fn commands(state: &AppState, scope: &Scope<'_>, out: &mut Vec<Choice>) {
    let mut add = |name: &'static str, detail: &'static str| {
        out.push(Choice::new("Command", name, detail, format!("{name} ")));
    };
    add("/skills", "Browse built-in skills");
    add("/tools", "Inspect local MCP tools and parameters");
    if scope.pane.is_none() || scope.agent.is_some() {
        add("/followups", "Inspect follow-up receipts");
        add("/drafts", "List saved follow-up drafts");
    }
    if scope.pane.is_none()
        && !state.agents.artifacts_popup_open
        && !matches!(
            state.workspace_access,
            WorkspaceAccess::Configured
                | WorkspaceAccess::Pending { .. }
                | WorkspaceAccess::ConfirmAuto { .. }
        )
    {
        add("/auto", "Toggle unattended workspace access");
    }
    add("/abort", "Stop current work");
}

#[cfg(test)]
mod tests {
    use super::*;
    use nit_core::{AgentLane, AgentLaneKind, AgentStatus, Buffer, PaneSession};

    fn fixture() -> AppState {
        AppState::new(
            "/work".into(),
            Buffer::empty("main", None),
            Buffer::empty("notes", None),
        )
    }

    fn scope<'a>(kind: Kind) -> Scope<'a> {
        Scope {
            kind,
            root: std::path::Path::new("/work"),
            mission: None,
            pane: None,
            query: "",
            agent: None,
            swarm: None,
        }
    }

    fn lane(id: &str) -> AgentLane {
        AgentLane {
            id: id.into(),
            role: "review".into(),
            lane: "codex".into(),
            kind: AgentLaneKind::Codex,
            status: AgentStatus::Idle,
            heartbeat_age_secs: 0,
            queue_len: 0,
            current_mission: None,
            last_message: String::new(),
            shadow: false,
        }
    }

    #[test]
    fn direct_models_respect_provider_and_pane_isolation() {
        let mut state = fixture();
        state.agents.codex_cli_available = true;
        state.agents.agents = vec![
            lane("main"),
            lane("main#mp-pane-00"),
            lane("main#mp-pane-01"),
            lane("main#swarm-other-clone-01"),
            AgentLane {
                kind: AgentLaneKind::Claude,
                ..lane("disabled")
            },
            AgentLane {
                shadow: true,
                ..lane("shadow")
            },
            AgentLane {
                kind: AgentLaneKind::Mock,
                ..lane("local")
            },
        ];
        let mut rows = vec![];
        collect(&state, &scope(Kind::Agent), &mut rows);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].insert, "@agent main ");
        rows.clear();
        let pane = PaneSession {
            agent_id: "main#mp-pane-01".into(),
            ..PaneSession::for_pane(1)
        };
        collect(
            &state,
            &Scope {
                pane: Some(&pane),
                mission: Some("mp-pane-01-chat"),
                ..scope(Kind::Agent)
            },
            &mut rows,
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].insert, "@agent main#mp-pane-01 ");
        rows.clear();
        collect(
            &state,
            &Scope {
                mission: Some("closed"),
                ..scope(Kind::Agent)
            },
            &mut rows,
        );
        assert!(rows.is_empty());
    }

    #[test]
    fn repeated_owner_needs_task_address_in_selected_mission() {
        let mut runtime = swarm::test_runtime_with_running_and_queued_tasks(
            "one",
            &[("engine", "review"), ("screen", "test")],
            &[("engine", "integrate")],
        );
        swarm::merge_single_mission_runtime(
            &mut runtime,
            swarm::test_runtime_with_running_tasks("two", &[("foreign", "audit")]),
        );
        let state = fixture();
        let mut rows = vec![];
        collect(
            &state,
            &Scope {
                mission: Some("one"),
                swarm: Some(&runtime),
                ..scope(Kind::Agent)
            },
            &mut rows,
        );
        let inserts: Vec<_> = rows.iter().map(|r| r.insert.as_str()).collect();
        assert_eq!(
            inserts,
            ["@task task-00 ", "@agent screen ", "@task queued-02 "]
        );
        assert!(rows[0].aliases.contains("reviewer"));
        assert!(rows[0].label.contains("review task"));
        assert_eq!(rows[2].badge, "Queued");
        assert!(runtime
            .operator_followup_task_for_agent("one", "engine")
            .is_err());
    }

    #[test]
    fn presets_require_a_runnable_planner_and_parse_as_swarm_commands() {
        let mut state = fixture();
        state.agents.agents = vec![lane("main")];
        state.agents.chat_needs_recipient = false;
        let scope = Scope {
            agent: Some("main"),
            ..scope(Kind::At)
        };
        let mut rows = Vec::new();
        collect(&state, &scope, &mut rows);
        assert!(!rows.iter().any(|row| row.insert.contains(" t=")));
        state.agents.codex_cli_available = true;
        collect(&state, &scope, &mut rows);
        for template in ["lab", "bulk", "parallel"] {
            let row = rows
                .iter()
                .find(|row| row.insert == format!("@swarm 4 t={template} "))
                .unwrap();
            let parsed = swarm::parse_swarm_command(&format!("{}fix it", row.insert)).unwrap();
            assert_eq!(parsed.template.as_deref(), Some(template));
            assert_eq!(parsed.prompt, "fix it");
        }
    }

    #[test]
    fn commands_and_modes_obey_context() {
        let state = fixture();
        let mut rows = vec![];
        collect(&state, &scope(Kind::At), &mut rows);
        assert!(!rows.iter().any(|row| row.insert.starts_with("@multiway")));
        assert!(rows.iter().any(|row| row.insert == "@swarm "));
        rows.clear();
        let pane = PaneSession::for_pane(0);
        collect(
            &state,
            &Scope {
                pane: Some(&pane),
                ..scope(Kind::Slash)
            },
            &mut rows,
        );
        assert!(rows.iter().any(|row| row.insert == "/skills "));
        assert!(!rows.iter().any(|row| row.insert == "/auto "));
    }
    #[test]
    fn live_work_beats_idle_selection_and_unrelated_sources() {
        use nit_core::state::{AgentTurnState, QueuedClaudeTurn, QueuedCodexTurn};
        let mut s = fixture();
        let a = &mut s.agents;
        a.chat_needs_recipient = false;
        a.selected_agent = Some("idle".into());
        a.codex_cli_available = true;
        a.claude_cli_available = true;
        a.agents = vec![
            lane("idle"),
            AgentLane {
                status: AgentStatus::Running,
                current_mission: Some("other".into()),
                ..lane("foreign")
            },
            AgentLane {
                status: AgentStatus::Error,
                ..lane("errored")
            },
            AgentLane {
                status: AgentStatus::Waiting,
                ..lane("wait")
            },
            lane("queued"),
            lane("dispatched"),
            AgentLane {
                kind: AgentLaneKind::Claude,
                ..lane("claude")
            },
            AgentLane {
                status: AgentStatus::Running,
                ..lane("runner")
            },
            lane("busy"),
        ];
        let now = std::time::Instant::now();
        for (id, stage) in [("busy", "working"), ("dispatched", "queued")] {
            a.active_turns.insert(
                id.to_owned(),
                AgentTurnState {
                    started_at: now,
                    last_heartbeat_at: now,
                    last_output_at: now,
                    stage: Some(stage.into()),
                    progress: None,
                },
            );
        }
        a.queued_codex_turns.push_back(QueuedCodexTurn {
            session: Default::default(),
            agent_id: "queued".into(),
            mission_id: None,
            prompt: "".into(),
            prompt_msg_idx: None,
            auto: None,
            operator_workspace: None,
        });
        a.queued_claude_turns.push_back(QueuedClaudeTurn {
            session: Default::default(),
            agent_id: "claude".into(),
            mission_id: None,
            prompt: "".into(),
            prompt_msg_idx: None,
            auto: None,
            operator_workspace: None,
        });
        a.chat_input = "@".into();
        a.chat_input_cursor = 1;
        let menu = super::super::menu(&s, None, None).unwrap();
        let first: Vec<_> = menu
            .choices
            .iter()
            .take(6)
            .map(|c| (c.label.as_str(), c.badge.as_str()))
            .collect();
        assert_eq!(
            first,
            [
                ("runner", "Running"),
                ("busy", "Running"),
                ("queued", "Queued"),
                ("dispatched", "Queued"),
                ("claude", "Queued"),
                ("wait", "Waiting")
            ]
        );
        let choices: Vec<_> = menu
            .choices
            .iter()
            .filter(|c| c.group == "Agent")
            .map(|c| c.label.as_str())
            .collect();
        assert_eq!(&choices[6..], ["idle", "foreign", "errored"]);
        assert_eq!(s.agents.selected_agent.as_deref(), Some("idle"));
        s.agents.chat_input = "@idle".into();
        s.agents.chat_input_cursor = 5;
        assert_eq!(
            super::super::menu(&s, None, None).unwrap().choices[0].label,
            "idle"
        );
    }

    #[test]
    fn pane_clone_names_do_not_collapse_to_the_base_label() {
        let mut state = fixture();
        state.agents.codex_cli_available = true;
        let id = "writer#mp-pane-01";
        let mut pane = PaneSession::for_pane(1);
        pane.agent_id = id.into();
        pane.chat_mission_id = "mp-pane-01-chat".into();
        pane.chat_input = "@".into();
        pane.chat_input_cursor = 1;
        state.agents.agents = vec![
            lane(id),
            AgentLane {
                status: AgentStatus::Running,
                current_mission: Some(pane.chat_mission_id.clone()),
                ..lane("writer#mp-pane-01#chat-clone-02")
            },
        ];
        let menu = super::super::menu(&state, Some(&pane), None).unwrap();
        assert_eq!(menu.choices[0].label, "writer#chat-clone-02");
        assert_eq!(
            menu.choices[0].insert,
            "@agent writer#mp-pane-01#chat-clone-02 "
        );
    }

    #[test]
    fn shadows_rank_the_parent_by_worker_mission_and_stage() {
        use nit_core::state::AgentTurnState;
        let mut s = fixture();
        let a = &mut s.agents;
        a.codex_cli_available = true;
        a.agents = vec![
            lane("idle"),
            lane("foreign"),
            lane("queued"),
            AgentLane {
                current_mission: Some("previous".into()),
                ..lane("busy")
            },
        ];
        let now = std::time::Instant::now();
        for (parent, role, stage, mission) in [
            ("foreign", "judge", "working", Some("other")),
            ("busy", "propose-a", "working", None),
            ("busy", "propose-b", "queued", None),
            ("queued", "judge", "queued", None),
        ] {
            let id = crate::shadow::shadow_lane_id(parent, "01", role);
            a.agents.push(AgentLane {
                shadow: true,
                current_mission: mission.map(str::to_owned),
                ..lane(&id)
            });
            a.active_turns.insert(
                id,
                AgentTurnState {
                    started_at: now,
                    last_heartbeat_at: now,
                    last_output_at: now,
                    stage: Some(stage.into()),
                    progress: None,
                },
            );
        }
        let mut rows = vec![];
        models(&s, &scope(Kind::Agent), &mut rows);
        let rows: Vec<_> = rows
            .iter()
            .map(|r| (r.label.as_str(), r.badge.as_str()))
            .collect();
        assert_eq!(
            rows,
            [
                ("busy", "Running"),
                ("queued", "Queued"),
                ("idle", "Idle"),
                ("foreign", "Busy elsewhere")
            ]
        );
    }
}
