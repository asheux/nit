//! Tests for the agent ops view: DAG dashboard lines, artifacts history,
//! roster styling, and saved-run metadata. Tests use `SwarmDashboardView`/
//! `SwarmPersistenceView` fixtures wired up through `AppState` and assert
//! against the rendered lines and spans emitted by the ops view helpers.

use super::{
    append_swarm_artifact_lines, arrow_glyph, artifacts_history_entries,
    artifacts_history_visible_entries, current_lines_for_width, cursor_glyph,
    dag_lines_for_dashboard, diagnostics_lines, format_saved_run_relative_label_from_micros,
    mission_visible_agent_lines, ops_styled_line, parse_roster_truncation_disabled,
    roster_backend_total_counts, roster_body_offset, roster_column_widths,
    roster_grouped_agent_indices, roster_inventory_backend_accent, roster_lane_backend_accent,
    roster_multiway_button_hit, roster_multiway_buttons_line_idx, roster_multiway_mode_hit,
    roster_multiway_mode_line_idx, roster_multiway_mood_hit, roster_multiway_mood_line_idx,
    roster_running_priority, roster_styled_line, roster_swarm_mission_line_idx,
    roster_swarm_template_line_idx, saved_run_detail_label, swarm_clone_display_label,
    table_role_label, tree_closed_glyph, tree_open_glyph, BackendInventoryBackend,
    RosterMultiwayButton, MISSION_VISIBLE_AGENTS_MAX, ROSTER_VISIBLE_AGENTS_PER_BACKEND,
};
use crate::swarm::{
    GateReport, GateReportGate, SwarmDashboardView, SwarmGateDashboardRow, SwarmPersistenceView,
    SwarmTaskDashboardRow, SwarmTaskPersistenceView,
};
use crate::theme::Theme;
use nit_core::{
    AgentAlertSeverity, AgentChannel, AgentLane, AgentLaneKind, AgentMessage, AgentOpsTab,
    AgentStatus, AppState, Buffer, MissionPhase, MissionRecord, MultiwaySearchMood, PatchProposal,
    PatchStatus, SavedRunHistoryFilter,
};
use ratatui::style::Modifier;
use std::{
    fs,
    time::{SystemTime, UNIX_EPOCH},
};

/// Baseline `AgentLane` for roster-rendering tests: idle, zeroed counters,
/// no mission. All idle-roster assertions are insensitive to those fields —
/// only id/role/lane/kind vary between rows.
fn idle_lane(id: &str, lane: &str, kind: AgentLaneKind) -> AgentLane {
    AgentLane {
        id: id.into(),
        role: id.into(),
        lane: lane.into(),
        kind,
        status: AgentStatus::Idle,
        heartbeat_age_secs: 0,
        queue_len: 0,
        current_mission: None,
        shadow: false,
        last_message: String::new(),
    }
}

fn unique_test_workspace(label: &str) -> std::path::PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let path = std::env::temp_dir().join(format!(
        "nit-artifacts-{label}-{}-{nanos}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path).expect("create workspace");
    path
}

#[test]
fn dag_lines_include_tasks_and_gates() {
    let dashboard = SwarmDashboardView {
        mission_id: "mis-009".into(),
        template: "plan-v2".into(),
        phase: "EXEC".into(),
        done: 1,
        failed: 0,
        skipped: 0,
        running: 1,
        queued: 0,
        pending: 0,
        tasks: vec![SwarmTaskDashboardRow {
            id: "t1".into(),
            title: "Integrate dashboard changes".into(),
            role: Some("integrator".into()),
            agent_id: "agent-1".into(),
            state: "Running".into(),
            deps: vec!["t0".into()],
            blocked_on: Vec::new(),
            writes: true,
            done_when: Some("UI matches spec".into()),
            output_present: false,
        }],
        gate_bundle: Some("rust-ci".into()),
        gates: vec![SwarmGateDashboardRow {
            name: "fmt".into(),
            command: "cargo fmt --all -- --check".into(),
            status: "PENDING".into(),
            notes: None,
        }],
    };

    let lines = dag_lines_for_dashboard(&dashboard, 80);
    assert!(lines.iter().any(|line| line.contains("Status:")));
    assert!(lines.iter().any(|line| line.contains("t1")));
    assert!(lines.iter().any(|line| line.contains("writer: yes")));
    assert!(lines.iter().any(|line| line.contains("fmt")));
}

#[test]
fn dag_lines_wrap_instead_of_ellipsis() {
    let dashboard = SwarmDashboardView {
        mission_id: "mis-010".into(),
        template: "plan-v2".into(),
        phase: "EXEC".into(),
        done: 0,
        failed: 0,
        skipped: 0,
        running: 1,
        queued: 0,
        pending: 0,
        tasks: vec![SwarmTaskDashboardRow {
            id: "t1".into(),
            title: "This is a very long title that should wrap across multiple lines".into(),
            role: Some("integrator".into()),
            agent_id: "agent-1".into(),
            state: "Running".into(),
            deps: vec!["t0".into(), "t2".into(), "t3".into(), "t4".into()],
            blocked_on: vec!["gate-fmt".into(), "gate-clippy".into()],
            writes: true,
            done_when: Some(
                "Ensure the DAG view never truncates with ellipsis; wrap instead.".into(),
            ),
            output_present: false,
        }],
        gate_bundle: Some(
            "bundle-with-a-very-long-name-that-must-wrap-instead-of-truncating".into(),
        ),
        gates: vec![SwarmGateDashboardRow {
            name: "fmt".into(),
            command: "cargo fmt --all -- --check && echo \"hello world\" && echo \"more\"".into(),
            status: "PENDING".into(),
            notes: None,
        }],
    };

    let lines = dag_lines_for_dashboard(&dashboard, 48);
    assert!(
        !lines.iter().any(|line| line.contains('…')),
        "expected DAG output to wrap without ellipsis"
    );
    assert!(
        lines.iter().any(|line| line.trim_end().ends_with('\\')),
        "expected wrapped commands to use backslash continuation"
    );
}

#[test]
fn artifact_lines_include_task_and_verify_paths() {
    let view = SwarmPersistenceView {
        evidence: Vec::new(),
        proof: None,
        workspace: ".".into(),
        mission_id: "mis-011".into(),
        template: "bulk".into(),
        phase: "REPORT".into(),
        gate_bundle: Some("rust-ci".into()),
        gate_selection: "auto".into(),
        gate_report: Some(GateReport {
            overall_ok: false,
            gates: vec![GateReportGate {
                name: "fmt".into(),
                command: "cargo fmt --all -- --check".into(),
                ok: false,
                status: Some("fail".into()),
                notes: Some("formatting drift".into()),
            }],
        }),
        gate_output: Some("fmt failed".into()),
        report_status: Some("DONE".into()),
        report_agent_id: Some("planner".into()),
        report_output: Some("# Final Report\n\nShip it.\n".into()),
        tasks: vec![
            SwarmTaskPersistenceView {
                schedule: vec![],
                handoffs: Vec::new(),
                id: "integrate".into(),
                title: "Integrate artifacts tab".into(),
                role: Some("integrate".into()),
                agent_id: "agent-1".into(),
                state: "DONE".into(),
                deps: vec!["judge".into()],
                blocked_on: Vec::new(),
                writes: true,
                done_when: Some("Artifacts visible in Agent Ops".into()),
                expected_artifacts: vec!["files".into(), "commands".into()],
                expected_artifacts_missing: false,
                output_present: true,
                output: Some("done".into()),
                artifacts: Some(crate::swarm::SwarmTaskArtifacts {
                    summary: Some("Surfaced mission artifacts in the TUI".into()),
                    files: vec![crate::swarm::SwarmArtifactFile {
                        path: "crates/nit-tui/src/widgets/agent_ops_view.rs".into(),
                        notes: Some("new Artifacts tab".into()),
                    }],
                    diffs: Vec::new(),
                    commands: vec![crate::swarm::SwarmArtifactCommand {
                        cmd: "cargo test -p nit-tui agent_ops_view::tests".into(),
                        purpose: Some("validate rendering".into()),
                    }],
                    risks: Vec::new(),
                    notes: vec!["needs follow-up for artifact comments".into()],
                    findings: Vec::new(),
                }),
            },
            SwarmTaskPersistenceView {
                schedule: vec![],
                handoffs: Vec::new(),
                id: "review".into(),
                title: "Review artifacts output".into(),
                role: Some("review".into()),
                agent_id: "agent-2".into(),
                state: "DONE".into(),
                deps: vec!["integrate".into()],
                blocked_on: Vec::new(),
                writes: false,
                done_when: None,
                expected_artifacts: vec!["risks".into()],
                expected_artifacts_missing: true,
                output_present: false,
                output: None,
                artifacts: None,
            },
        ],
    };

    let mut lines = vec![" ARTIFACTS".into(), "─".repeat(80)];
    append_swarm_artifact_lines(&mut lines, &view, 80);

    assert!(lines
        .iter()
        .any(|line| line.contains(".nit/swarm/mis-011/tasks/integrate/artifacts.json")));
    assert!(lines
        .iter()
        .any(|line| line.contains(".nit/swarm/mis-011/gates/verify.md")));
    assert!(lines
        .iter()
        .any(|line| line.contains(".nit/swarm/mis-011/report/final.md")));
    assert!(lines
        .iter()
        .any(|line| line.contains("no parseable swarm_artifacts JSON block")));
    assert!(lines.iter().any(|line| line.contains("fmt [FAIL]")));
}

#[test]
fn artifacts_tab_shows_non_swarm_mission_provenance() {
    let mut state = AppState::new(
        std::env::temp_dir(),
        Buffer::empty("x", None),
        Buffer::empty("n", None),
    );
    state.agents.dock_tab = AgentOpsTab::Evidence;
    state.agents.missions = vec![MissionRecord {
        id: "mis-201".into(),
        title: "Repo review".into(),
        phase: MissionPhase::Report,
        swarm: false,
        assigned_agents: vec!["gpt-5.4".into()],
        status: "DONE".into(),
        updated_at: "now".into(),
    }];
    state.agents.mission_selected = 0;
    state.agents.selected_mission = Some("mis-201".into());
    state.agents.messages = vec![
        AgentMessage {
            at: "10:00".into(),
            channel: AgentChannel::Agent,
            agent_id: None,
            mission_id: Some("mis-201".into()),
            text: "Review the repo carefully.".into(),
            prompt_msg_idx: None,
            turn: None,
            kind: None,
        },
        AgentMessage {
            at: "10:01".into(),
            channel: AgentChannel::Agent,
            agent_id: Some("gpt-5.4".into()),
            mission_id: Some("mis-201".into()),
            text: "Bulk orchestration looks mostly correct; docs need follow-up.".into(),
            prompt_msg_idx: None,
            turn: None,
            kind: None,
        },
    ];
    state.agents.patches = vec![PatchProposal {
        id: "patch-201".into(),
        mission_id: Some("mis-201".into()),
        agent_id: "gpt-5.4".into(),
        title: "Review notes".into(),
        summary: "No code changes; notes only.".into(),
        diff: "diff --git a/docs/SWARM.md b/docs/SWARM.md".into(),
        status: PatchStatus::Reviewed,
    }];

    let lines = current_lines_for_width(&state, 96);
    assert!(lines
        .iter()
        .any(|line| line.contains(".nit/agents/runs/mis-201/thread.md")));
    assert!(lines
        .iter()
        .any(|line| line.contains(".nit/agents/runs/mis-201/run.json")));
    assert!(lines.iter().any(|line| line.contains("single-agent")));
    assert!(lines
        .iter()
        .any(|line| line.contains("Bulk orchestration looks mostly correct")));
    assert!(lines
        .iter()
        .any(|line| line.contains("PATCH") && line.contains("Review notes")));
}

#[test]
fn artifacts_tab_shows_ad_hoc_selected_agent_output_without_mission() {
    let mut state = AppState::new(
        std::env::temp_dir(),
        Buffer::empty("x", None),
        Buffer::empty("n", None),
    );
    state.agents.dock_tab = AgentOpsTab::Evidence;
    state.agents.missions.clear();
    state.agents.selected_mission = None;
    state.agents.selected_agent = Some("gpt-5.4".into());
    state.agents.messages = vec![
        AgentMessage {
            at: "11:00".into(),
            channel: AgentChannel::Agent,
            agent_id: None,
            mission_id: None,
            text: "Review the repo and report only.".into(),
            prompt_msg_idx: None,
            turn: None,
            kind: None,
        },
        AgentMessage {
            at: "11:01".into(),
            channel: AgentChannel::Agent,
            agent_id: Some("gpt-5.4".into()),
            mission_id: None,
            text: "I checked the repo health; no flickering issue was reproduced.".into(),
            prompt_msg_idx: None,
            turn: None,
            kind: None,
        },
    ];
    state
        .agents
        .codex_thread_ids
        .insert("gpt-5.4".into(), "thread-123".into());

    let lines = current_lines_for_width(&state, 96);
    assert!(lines.iter().any(|line| line.contains("Context: ad-hoc")));
    assert!(lines.iter().any(|line| line.contains("thread-123")));
    assert!(lines
        .iter()
        .any(|line| line.contains("no flickering issue was reproduced")));
}

#[test]
fn artifacts_tab_falls_back_to_saved_mission_run_when_live_context_is_empty() {
    let workspace = unique_test_workspace("mission");
    let run_dir = workspace.join(".nit/agents/runs/mis-301");
    fs::create_dir_all(&run_dir).expect("create run dir");
    fs::write(
        run_dir.join("run.json"),
        serde_json::to_vec_pretty(&serde_json::json!({
            "messages": [
                {
                    "at": "12:00",
                    "channel": "Agent",
                    "agent_id": null,
                    "mission_id": "mis-301",
                    "text": "Review this subsystem."
                },
                {
                    "at": "12:01",
                    "channel": "Agent",
                    "agent_id": "gpt-5.4",
                    "mission_id": "mis-301",
                    "text": "Saved mission reply from disk."
                }
            ],
            "patches": [
                {
                    "id": "patch-301",
                    "mission_id": "mis-301",
                    "agent_id": "gpt-5.4",
                    "title": "Persisted patch",
                    "summary": "loaded from disk",
                    "diff": "diff --git a/a b/a",
                    "status": "Reviewed"
                }
            ],
            "evidence": [
                {
                    "id": "evidence-301",
                    "mission_id": "mis-301",
                    "agent_id": "gpt-5.4",
                    "title": "Persisted evidence",
                    "detail": "saved detail",
                    "link": null
                }
            ],
            "codex_thread_ids": {
                "gpt-5.4": "thread-301"
            }
        }))
        .expect("serialize run"),
    )
    .expect("write run");

    let mut state = AppState::new(
        workspace,
        Buffer::empty("x", None),
        Buffer::empty("n", None),
    );
    state.agents.dock_tab = AgentOpsTab::Evidence;
    state.agents.missions = vec![MissionRecord {
        id: "mis-301".into(),
        title: "Saved mission".into(),
        phase: MissionPhase::Report,
        swarm: false,
        assigned_agents: vec!["gpt-5.4".into()],
        status: "DONE".into(),
        updated_at: "now".into(),
    }];
    state.agents.mission_selected = 0;
    state.agents.selected_mission = Some("mis-301".into());
    state.agents.selected_agent = Some("gpt-5.4".into());
    state.agents.messages.clear();
    state.agents.patches.clear();
    state.agents.evidence.clear();

    let lines = current_lines_for_width(&state, 96);
    assert!(lines.iter().any(|line| line.contains("thread-301")));
    assert!(lines
        .iter()
        .any(|line| line.contains("Saved mission reply from disk")));
    assert!(lines
        .iter()
        .any(|line| line.contains("PATCH") && line.contains("Persisted patch")));
}

#[test]
fn artifacts_tab_falls_back_to_saved_ad_hoc_run_when_live_context_is_empty() {
    let workspace = unique_test_workspace("adhoc");
    let run_dir = workspace.join(".nit/agents/ad-hoc/gpt-5_4");
    fs::create_dir_all(&run_dir).expect("create ad-hoc dir");
    fs::write(
        run_dir.join("run.json"),
        serde_json::to_vec_pretty(&serde_json::json!({
            "agent_id": "gpt-5.4",
            "codex_thread_id": "thread-adhoc",
            "messages": [
                {
                    "at": "13:00",
                    "channel": "Agent",
                    "agent_id": null,
                    "mission_id": null,
                    "text": "Explain the failure."
                },
                {
                    "at": "13:01",
                    "channel": "Agent",
                    "agent_id": "gpt-5.4",
                    "mission_id": null,
                    "text": "Saved ad-hoc reply from disk."
                }
            ],
            "patches": [],
            "evidence": []
        }))
        .expect("serialize ad-hoc run"),
    )
    .expect("write ad-hoc run");

    let mut state = AppState::new(
        workspace,
        Buffer::empty("x", None),
        Buffer::empty("n", None),
    );
    state.agents.dock_tab = AgentOpsTab::Evidence;
    state.agents.selected_mission = None;
    state.agents.selected_agent = Some("gpt-5.4".into());
    state.agents.messages.clear();
    state.agents.patches.clear();
    state.agents.evidence.clear();

    let lines = current_lines_for_width(&state, 96);
    assert!(lines.iter().any(|line| line.contains("thread-adhoc")));
    assert!(lines
        .iter()
        .any(|line| line.contains("Saved ad-hoc reply from disk")));
    assert!(lines
        .iter()
        .any(|line| line.contains(".nit/agents/ad-hoc/gpt-5_4/run.json")));
}

#[test]
fn role_label_canonicalizes_computational_research_display_only() {
    assert_eq!(
        table_role_label("computational research"),
        "computational-research"
    );
    assert_eq!(
        table_role_label("Computational Research"),
        "computational-research"
    );
    assert_eq!(
        table_role_label("computational-research"),
        "computational-research"
    );
    assert_eq!(table_role_label("Planner"), "Planner");
}

#[test]
fn swarm_clone_callsign_matches_roster_dag_and_artifact_without_changing_the_owner() {
    let id = "codex-00#swarm-mis-001-clone-117";
    let name = crate::swarm::clone_callsign(id).unwrap();
    let label = swarm_clone_display_label(id, Some("propose")).unwrap();
    assert_eq!(label, format!("{name} [propose]"));
    assert_eq!(swarm_clone_display_label(id, None).unwrap(), name);
    assert_eq!(
        swarm_clone_display_label("codex-00#chat-clone-01", None),
        None
    );

    let mut state = make_state_with_codex_lanes(1);
    state
        .agents
        .agents
        .push(idle_lane(id, "codex", AgentLaneKind::Codex));
    state.agents.rebuild_agents_index();
    state
        .agents
        .roster_expanded_backend_kinds
        .insert(AgentLaneKind::Codex);
    state.agents.dock_tab = AgentOpsTab::Roster;
    let runtime = crate::swarm::test_runtime_with_running_tasks("mis-001", &[(id, "propose")]);
    let lines = super::current_lines_for_width_with_swarm(&state, Some(&runtime), 96);
    assert!(lines.iter().any(|line| line.contains(&label)), "{lines:?}");
    let dashboard = runtime.swarm_dashboard(&state, "mis-001").unwrap();
    let dag = dag_lines_for_dashboard(&dashboard, 96);
    assert!(dag
        .iter()
        .any(|line| line.contains(&format!("agent: {name}"))));
    assert_eq!(dashboard.tasks[0].agent_id, id);

    let card = super::ArtifactCard {
        kind: "TASK",
        at: "RUNNING".into(),
        owner: id.into(),
        preview: "Task".into(),
        reference: super::ArtifactRef::SwarmTask {
            mission_id: "mis-001".into(),
            task_id: "task-00".into(),
        },
    };
    let mut widths = super::artifact_list_widths(96);
    super::fit_artifact_callsigns(&mut widths, std::slice::from_ref(&card));
    let row = super::artifact_card_row(&card, &widths, true, true);
    assert!(row.contains(&name) && !row.contains("#swarm-"));
    assert_eq!(card.owner, id);
    let (owner, search, _) = super::build_search_fields("REPLY", id, "mis-001", "Answer");
    assert_eq!(owner, name);
    assert!(search.contains(&name.to_ascii_lowercase()) && search.contains(id));
}

#[test]
fn roster_header_uses_compact_template_and_backend_labels() {
    let mut state = AppState::new(
        std::env::temp_dir(),
        Buffer::empty("x", None),
        Buffer::empty("n", None),
    );
    state.agents.dock_tab = AgentOpsTab::Roster;

    let lines = current_lines_for_width(&state, 72);
    assert_eq!(lines[1], "  Codex    not found  idle");
    assert_eq!(lines[2], "  Claude   not found  idle");
    assert_eq!(lines[3], "  Gemini   not found  idle");
    assert_eq!(lines[4], "  Local    built-in  idle");
    assert!(lines[roster_swarm_template_line_idx(&state)].starts_with(" Template:"));
    assert!(lines[roster_swarm_mission_line_idx(&state)].starts_with(" Mission:"));
}

#[test]
fn roster_header_distinguishes_discovery_from_running_lanes() {
    let mut state = AppState::new(
        std::env::temp_dir(),
        Buffer::empty("x", None),
        Buffer::empty("n", None),
    );
    state.agents.dock_tab = AgentOpsTab::Roster;
    state.agents.codex_cli_available = true;
    state.agents.claude_cli_available = true;
    state.agents.gemini_cli_available = true;

    let lines = current_lines_for_width(&state, 72);
    assert_eq!(lines[1], "  Codex    available  idle");
    assert_eq!(lines[2], "  Claude   available  idle");
    assert_eq!(lines[3], "  Gemini   available  view only");
    assert_eq!(
        current_lines_for_width(&state, 25)[3],
        " Gemini found  view"
    );

    state.agents.agents.push(AgentLane {
        status: AgentStatus::Running,
        ..idle_lane("codex", "Codex", AgentLaneKind::Codex)
    });
    let lines = current_lines_for_width(&state, 72);
    assert_eq!(lines[1], "  Codex    available  active");
    assert_eq!(lines[2], "  Claude   available  idle");
}

#[test]
fn claude_discovery_failure_labels_the_group_without_adding_rows() {
    let mut state = AppState::new(
        std::env::temp_dir(),
        Buffer::empty("x", None),
        Buffer::empty("n", None),
    );
    state.agents.dock_tab = AgentOpsTab::Roster;
    state.agents.claude_cli_available = true;
    state
        .agents
        .agents
        .push(idle_lane("claude", "Claude", AgentLaneKind::Claude));
    let group = roster_body_offset(&state);
    for (width, note) in [(24, "Claude · default"), (36, "Claude · CLI default only")] {
        state.agents.claude_models_error = None;
        let before = current_lines_for_width(&state, width);
        assert!(!before[group].contains("default"));
        state.agents.claude_models_error = Some("private diagnostics".into());
        let rows = current_lines_for_width(&state, width);
        assert_eq!(rows.len(), before.len());
        assert_eq!(rows[2], before[2]);
        assert!(!rows.iter().any(|row| row.contains("private")));
        let styled = roster_styled_line(&state, group, &rows[group], width, &Theme::default());
        assert!(styled.to_string().contains(note), "{styled}");
        assert!(styled.width() <= width);
        state
            .agents
            .roster_expanded_backend_kinds
            .insert(AgentLaneKind::Claude);
    }
    state.agents.claude_models_loading = true;
    assert!(current_lines_for_width(&state, 72)[group].contains("loading models"));
    state.agents.claude_models_loading = false;
    state.agents.claude_models.push("claude-sonnet-5".into());
    assert!(!current_lines_for_width(&state, 72)[group].contains("default"));
}

#[test]
fn roster_backend_group_rows_render_plain_backend_labels() {
    let mut state = AppState::new(
        std::env::temp_dir(),
        Buffer::empty("x", None),
        Buffer::empty("n", None),
    );
    state.agents.dock_tab = AgentOpsTab::Roster;
    state.agents.codex_cli_available = true;
    state
        .agents
        .agents
        .push(idle_lane("gpt-5.4", "Codex", AgentLaneKind::Codex));

    let lines = current_lines_for_width(&state, 96);

    assert!(lines
        .iter()
        .any(|line| line.contains(&format!("{} Codex", tree_closed_glyph()))));
    assert!(!lines
        .iter()
        .any(|line| line.contains(&format!("{} Codex", arrow_glyph()))));
    assert!(!lines.iter().any(|line| line.contains("gpt-5.4")));
}

#[test]
fn roster_backend_rows_expand_and_collapse_model_lists() {
    let mut state = AppState::new(
        std::env::temp_dir(),
        Buffer::empty("x", None),
        Buffer::empty("n", None),
    );
    state.agents.dock_tab = AgentOpsTab::Roster;
    state
        .agents
        .agents
        .push(idle_lane("gpt-5.4", "Codex", AgentLaneKind::Codex));

    let collapsed = current_lines_for_width(&state, 96);
    assert!(collapsed
        .iter()
        .any(|line| line.contains(&format!("{} Codex", tree_closed_glyph()))));
    assert!(!collapsed.iter().any(|line| line.contains("gpt-5.4")));

    state
        .agents
        .roster_expanded_backend_kinds
        .insert(nit_core::AgentLaneKind::Codex);

    let expanded = current_lines_for_width(&state, 96);
    assert!(expanded
        .iter()
        .any(|line| line.contains(&format!("{} Codex", tree_open_glyph()))));
    assert!(expanded.iter().any(|line| line.contains("gpt-5.4")));
}

#[test]
fn roster_selected_backend_row_shows_cursor_marker() {
    let mut state = AppState::new(
        std::env::temp_dir(),
        Buffer::empty("x", None),
        Buffer::empty("n", None),
    );
    state.agents.dock_tab = AgentOpsTab::Roster;
    state
        .agents
        .agents
        .push(idle_lane("gpt-5.4", "Codex", AgentLaneKind::Codex));

    let lines = current_lines_for_width(&state, 96);

    assert!(lines.iter().any(|line| line.contains(&format!(
        "{}{} Codex",
        cursor_glyph(),
        tree_closed_glyph()
    ))));
}

#[test]
fn roster_lists_discovered_claude_and_gemini_models_as_rows() {
    let mut state = AppState::new(
        std::env::temp_dir(),
        Buffer::empty("x", None),
        Buffer::empty("n", None),
    );
    state.agents.dock_tab = AgentOpsTab::Roster;
    state.agents.claude_cli_available = true;
    state.agents.gemini_cli_available = true;
    state
        .agents
        .roster_expanded_backend_kinds
        .insert(nit_core::AgentLaneKind::Claude);
    state
        .agents
        .roster_expanded_backend_kinds
        .insert(nit_core::AgentLaneKind::Gemini);
    state.agents.agents.push(idle_lane(
        "claude-sonnet-4",
        "Claude",
        AgentLaneKind::Claude,
    ));
    state
        .agents
        .agents
        .push(idle_lane("gemini-2.5-pro", "Gemini", AgentLaneKind::Gemini));

    let lines = current_lines_for_width(&state, 96);

    assert!(lines
        .iter()
        .any(|line| line.contains("  Claude   available  idle")));
    assert!(lines
        .iter()
        .any(|line| line.contains("  Gemini   available  view only")));
    assert!(lines.iter().any(|line| line.contains("claude-sonnet-4")));
    assert!(lines.iter().any(|line| line.contains("gemini-2.5-pro")));
}

#[test]
fn roster_shows_priority_checkbox_for_supported_backend_models() {
    let mut state = AppState::new(
        std::env::temp_dir(),
        Buffer::empty("x", None),
        Buffer::empty("n", None),
    );
    state.agents.dock_tab = AgentOpsTab::Roster;
    state.agents.codex_cli_available = true;
    state.agents.claude_cli_available = true;
    state.agents.gemini_cli_available = true;
    state
        .agents
        .roster_expanded_backend_kinds
        .insert(nit_core::AgentLaneKind::Codex);
    state
        .agents
        .roster_expanded_backend_kinds
        .insert(nit_core::AgentLaneKind::Claude);
    state
        .agents
        .roster_expanded_backend_kinds
        .insert(nit_core::AgentLaneKind::Gemini);
    state
        .agents
        .agents
        .push(idle_lane("gpt-5.4", "Codex", AgentLaneKind::Codex));
    state.agents.agents.push(idle_lane(
        "claude-sonnet-4",
        "Claude",
        AgentLaneKind::Claude,
    ));
    state
        .agents
        .agents
        .push(idle_lane("gemini-2.5-pro", "Gemini", AgentLaneKind::Gemini));

    let lines = current_lines_for_width(&state, 120);

    assert!(lines.iter().any(|line| line.contains("[ ] gpt-5.4")));
    assert!(lines
        .iter()
        .any(|line| line.contains("[ ] claude-sonnet-4")));
    assert!(lines.iter().any(|line| line.contains("[ ] gemini-2.5-pro")));
}

#[test]
fn roster_header_uses_bold_primary_color_for_active_codex_backend() {
    let mut state = AppState::new(
        std::env::temp_dir(),
        Buffer::empty("x", None),
        Buffer::empty("n", None),
    );
    state.agents.dock_tab = AgentOpsTab::Roster;
    state.agents.agents.push(AgentLane {
        status: AgentStatus::Running,
        ..idle_lane("codex", "Codex", AgentLaneKind::Codex)
    });

    let theme = Theme::default();
    let lines = current_lines_for_width(&state, 72);
    let styled = roster_styled_line(&state, 1, &lines[1], 72, &theme);

    assert_eq!(styled.spans[1].style.fg, Some(theme.title));
    assert!(styled.spans[1].style.add_modifier.contains(Modifier::BOLD));
    assert_eq!(styled.spans[5].style.fg, Some(theme.title));
    assert!(styled.spans[5].style.add_modifier.contains(Modifier::BOLD));
}

#[test]
fn roster_header_line_1_is_not_misstyled_as_a_divider_by_ops_styled_line() {
    let mut state = AppState::new(
        std::env::temp_dir(),
        Buffer::empty("x", None),
        Buffer::empty("n", None),
    );
    state.agents.dock_tab = AgentOpsTab::Roster;
    state.agents.codex_cli_available = true;

    let theme = Theme::default();
    let lines = current_lines_for_width(&state, 72);
    let styled = ops_styled_line(&state, 1, &lines[1], 72, &theme);

    // A divider row would be a single span with dim border styling. The roster backend row is
    // a multi-span line with an accented backend name.
    assert!(styled.spans.len() > 1);
    assert_eq!(styled.spans[1].style.fg, Some(theme.title));
    assert!(styled.spans[1].style.add_modifier.contains(Modifier::BOLD));
}

#[test]
fn roster_backend_palette_stays_on_primary_theme_colors() {
    let theme = Theme::default();

    assert_eq!(
        roster_inventory_backend_accent(BackendInventoryBackend::Codex, &theme),
        theme.title
    );
    assert_eq!(
        roster_lane_backend_accent(nit_core::AgentLaneKind::Codex, &theme),
        theme.title
    );
    assert_eq!(
        roster_inventory_backend_accent(BackendInventoryBackend::Gemini, &theme),
        theme.accent
    );
    assert_eq!(
        roster_inventory_backend_accent(BackendInventoryBackend::Local, &theme),
        theme.border
    );
    assert_eq!(
        roster_lane_backend_accent(nit_core::AgentLaneKind::Gemini, &theme),
        theme.accent
    );
    assert_eq!(
        roster_lane_backend_accent(nit_core::AgentLaneKind::Mock, &theme),
        theme.border
    );
    assert_ne!(
        roster_inventory_backend_accent(BackendInventoryBackend::Codex, &theme),
        theme.title_focused
    );
    assert_ne!(
        roster_inventory_backend_accent(BackendInventoryBackend::Gemini, &theme),
        theme.success
    );
    assert_ne!(
        roster_inventory_backend_accent(BackendInventoryBackend::Local, &theme),
        theme.accent_2
    );
}

#[test]
fn diagnostics_view_summarizes_state_and_dedupes_runtime_info_noise() {
    let mut state = AppState::new(
        std::env::temp_dir(),
        Buffer::empty("x", None),
        Buffer::empty("n", None),
    );
    state
        .agents
        .diag_events
        .push(nit_core::AgentDiagnosticEvent {
            severity: AgentAlertSeverity::Info,
            source: "runtime".into(),
            message: "nit: Log file: /tmp/nit.log".into(),
            at: "t+0".into(),
        });
    state
        .agents
        .diag_events
        .push(nit_core::AgentDiagnosticEvent {
            severity: AgentAlertSeverity::Warn,
            source: "codex".into(),
            message: "[planner] cleared invalid thread context".into(),
            at: "t+1".into(),
        });
    state
        .logs
        .push("2026-03-09T18:26:35.337654Z INFO nit: Log file: /tmp/nit.log");

    let lines = diagnostics_lines(&state, 96);

    assert!(lines.iter().any(|line| line.contains(" Summary")));
    assert!(lines.iter().any(|line| line.contains("1 warn")));
    assert!(lines.iter().any(|line| line.contains(" Recent issues")));
    assert!(lines
        .iter()
        .any(|line| line.contains("WARN  t+1") && line.contains("codex")));
    assert!(!lines
        .iter()
        .any(|line| line.contains("t+0") && line.contains("runtime")));
    assert!(lines
        .iter()
        .any(|line| line.contains("18:26:35 INFO nit Log file: /tmp/nit.log")));
}

#[test]
fn roster_choices_fit_and_click_the_same_cells_at_each_width() {
    use super::RosterChoice;
    let mut state = roster_state(false);
    for width in [25, 40, 65] {
        for (kind, values) in [
            (RosterChoice::Template, &["lab", "parallel", "bulk"][..]),
            (
                RosterChoice::Mission,
                &["auto", "general", "research", "computational-research"][..],
            ),
        ] {
            for &selected in values {
                match kind {
                    RosterChoice::Template => state.agents.swarm_default_template = selected.into(),
                    RosterChoice::Mission => state.agents.swarm_default_mission = selected.into(),
                }
                let row = kind.styled(&state, width, &Theme::default());
                assert_eq!(row.to_string(), kind.plain(&state, width));
                assert!(row.width() <= width);
                let mut x = 0;
                let mut targets = Vec::new();
                for span in row.spans {
                    if span.width() == 0 {
                        continue;
                    }
                    if let Some(hit) = kind.hit(&state, x, width) {
                        assert_eq!(kind.hit(&state, x + span.width() - 1, width), Some(hit));
                        assert_eq!(
                            span.style.add_modifier.contains(Modifier::BOLD),
                            hit == selected
                        );
                        targets.push(hit);
                    }
                    x += span.width();
                }
                assert_eq!(targets, values);
            }
        }
        let footer = super::footer_line(&state, width, &Theme::default());
        assert!(footer.width() <= width);
        assert!(footer.to_string().split("  ").all(|hint| matches!(
            hint,
            "Tab tabs" | "j/k move" | "h/l size" | "Space set" | "c reset" | "Enter chat"
        )));
        let row = super::roster_backend_line("Claude", "available", "active", width);
        assert!(row.len() <= width);
        if width == 25 {
            assert!(row.ends_with("ready  on"));
        } else {
            assert!(row.ends_with("available  active"));
        }
    }
}

// --- Phase 9 multiway roster rows + buttons ---------------------------------
//
// Everything below is gated behind `state.agents.multiway_enabled`. With the
// flag off the roster renders byte-identical to its pre-Phase-9 layout; with it
// on, a Mood row, a Mode row, and a Live view / Graph button row slot in after
// Mission, and the column hit-tests map to the option drawn under the cursor.

fn roster_state(multiway_enabled: bool) -> AppState {
    let mut state = AppState::new(
        std::env::temp_dir(),
        Buffer::empty("x", None),
        Buffer::empty("n", None),
    );
    state.agents.dock_tab = AgentOpsTab::Roster;
    state.agents.multiway_enabled = multiway_enabled;
    state
}

fn fake_multiway_view() -> nit_core::MultiwayView {
    nit_core::MultiwayView {
        header: nit_core::MultiwayHeader {
            mood: "balanced".into(),
            k: 3,
            turns: 1,
            max_turns: 10,
            nodes: 1,
            max_nodes: 10,
            frontier: 0,
            stop_reason: None,
        },
        nodes: Vec::new(),
        kept_path: Vec::new(),
        in_flight: None,
    }
}

#[test]
fn roster_multiway_rows_absent_when_flag_off() {
    let state = roster_state(false);
    assert!(roster_multiway_mood_line_idx(&state).is_none());
    assert!(roster_multiway_mode_line_idx(&state).is_none());
    assert!(roster_multiway_buttons_line_idx(&state).is_none());

    let lines = current_lines_for_width(&state, 96);
    assert!(!lines.iter().any(|l| l.contains("Mood:")));
    assert!(!lines.iter().any(|l| l.contains("Mode:")));
    assert!(!lines.iter().any(|l| l.contains("Live view")));
    // The row directly after Mission is still the pre-table blank: nothing shifted.
    assert!(lines[roster_swarm_mission_line_idx(&state) + 1].is_empty());
}

#[test]
fn roster_multiway_rows_present_and_ordered_when_flag_on() {
    let state = roster_state(true);
    let mission = roster_swarm_mission_line_idx(&state);
    let mood = roster_multiway_mood_line_idx(&state).expect("mood line");
    let mode = roster_multiway_mode_line_idx(&state).expect("mode line");
    let buttons = roster_multiway_buttons_line_idx(&state).expect("buttons line");
    assert_eq!(mood, mission + 1);
    assert_eq!(mode, mission + 2);
    assert_eq!(buttons, mission + 3);

    let lines = current_lines_for_width(&state, 96);
    assert!(lines[mood].contains("Mood:") && lines[mood].contains("explore"));
    assert!(lines[mode].contains("Mode:") && lines[mode].contains("multiway"));
    assert!(lines[buttons].contains("Live view") && lines[buttons].contains("Graph"));
}

#[test]
fn roster_multiway_enabled_shifts_body_down_by_three() {
    let off = roster_state(false);
    let on = roster_state(true);
    assert_eq!(roster_body_offset(&on), roster_body_offset(&off) + 3);
    // Template / Mission keep their indices: the new rows go strictly below them.
    assert_eq!(
        roster_swarm_template_line_idx(&on),
        roster_swarm_template_line_idx(&off)
    );
    assert_eq!(
        roster_swarm_mission_line_idx(&on),
        roster_swarm_mission_line_idx(&off)
    );
}

#[test]
fn roster_multiway_styled_rows_match_their_hit_test_constants() {
    // The hit-tests scan the `ROSTER_MULTIWAY_*_LINE` constants; the renderer
    // builds spans independently. They must agree char-for-char or a click lands
    // on the wrong option.
    let state = roster_state(true);
    let theme = Theme::default();
    let lines = current_lines_for_width(&state, 96);

    for (idx, expected) in [
        (
            roster_multiway_mood_line_idx(&state).unwrap(),
            super::ROSTER_MULTIWAY_MOOD_LINE,
        ),
        (
            roster_multiway_mode_line_idx(&state).unwrap(),
            super::ROSTER_MULTIWAY_MODE_LINE,
        ),
        (
            roster_multiway_buttons_line_idx(&state).unwrap(),
            super::ROSTER_MULTIWAY_BUTTONS_LINE,
        ),
    ] {
        let styled = roster_styled_line(&state, idx, &lines[idx], 96, &theme);
        let rendered: String = styled.spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(
            rendered, expected,
            "styled row {idx} must equal its hit-test constant"
        );
    }
}

#[test]
fn roster_multiway_mood_hit_maps_each_option() {
    for (label, value) in [
        ("explore", MultiwaySearchMood::Explore),
        ("balanced", MultiwaySearchMood::Balanced),
        ("exploit", MultiwaySearchMood::Exploit),
    ] {
        let needle = format!(" {label} ");
        let start = super::ROSTER_MULTIWAY_MOOD_LINE
            .find(needle.as_str())
            .expect("mood option");
        assert_eq!(roster_multiway_mood_hit(start), Some(value));
        assert_eq!(
            roster_multiway_mood_hit(start + needle.len().saturating_sub(1)),
            Some(value)
        );
    }
    assert_eq!(roster_multiway_mood_hit(0), None);
}

#[test]
fn roster_multiway_mode_hit_maps_linear_and_multiway() {
    for (label, value) in [("linear", false), ("multiway", true)] {
        let needle = format!(" {label} ");
        let start = super::ROSTER_MULTIWAY_MODE_LINE
            .find(needle.as_str())
            .expect("mode option");
        assert_eq!(roster_multiway_mode_hit(start), Some(value));
    }
    assert_eq!(roster_multiway_mode_hit(0), None);
}

#[test]
fn roster_multiway_button_hit_maps_live_view_and_graph() {
    let live = super::ROSTER_MULTIWAY_BUTTONS_LINE
        .find(" Live view ")
        .expect("live view button");
    let graph = super::ROSTER_MULTIWAY_BUTTONS_LINE
        .find(" Graph ")
        .expect("graph button");
    assert_eq!(
        roster_multiway_button_hit(live),
        Some(RosterMultiwayButton::LiveView)
    );
    assert_eq!(
        roster_multiway_button_hit(graph),
        Some(RosterMultiwayButton::Graph)
    );
    assert_eq!(roster_multiway_button_hit(0), None);
}

#[test]
fn roster_multiway_mood_row_highlights_active_selection() {
    let mut state = roster_state(true);
    state.agents.multiway_default_mood = MultiwaySearchMood::Exploit;
    let theme = Theme::default();
    let lines = current_lines_for_width(&state, 96);
    let idx = roster_multiway_mood_line_idx(&state).unwrap();
    let styled = roster_styled_line(&state, idx, &lines[idx], 96, &theme);

    let bold = |needle: &str| {
        styled
            .spans
            .iter()
            .find(|s| s.content.contains(needle))
            .unwrap_or_else(|| panic!("span for {needle}"))
            .style
            .add_modifier
            .contains(Modifier::BOLD)
    };
    assert!(bold("exploit"));
    assert!(!bold("explore"));
    assert!(!bold("balanced"));
}

#[test]
fn roster_multiway_mode_row_highlights_active_selection() {
    let mut state = roster_state(true);
    state.agents.multiway_default_mode_on = true;
    let theme = Theme::default();
    let lines = current_lines_for_width(&state, 96);
    let idx = roster_multiway_mode_line_idx(&state).unwrap();
    let styled = roster_styled_line(&state, idx, &lines[idx], 96, &theme);

    let bold = |needle: &str| {
        styled
            .spans
            .iter()
            .find(|s| s.content.contains(needle))
            .unwrap_or_else(|| panic!("span for {needle}"))
            .style
            .add_modifier
            .contains(Modifier::BOLD)
    };
    assert!(bold("multiway"));
    assert!(!bold("linear"));
}

#[test]
fn roster_multiway_graph_button_greyed_until_a_dag_exists() {
    let mut state = roster_state(true);
    let theme = Theme::default();
    let idx = roster_multiway_buttons_line_idx(&state).unwrap();

    let graph_style = |state: &AppState| {
        let lines = current_lines_for_width(state, 96);
        let styled = roster_styled_line(state, idx, &lines[idx], 96, &theme);
        styled
            .spans
            .iter()
            .find(|s| s.content.contains("Graph"))
            .unwrap()
            .style
    };

    assert_eq!(graph_style(&state), theme.status_idle_style());
    state.agents.multiway_view = Some(fake_multiway_view());
    assert_eq!(graph_style(&state).bg, Some(theme.accent));
}

#[test]
fn roster_column_widths_prioritize_pri_role_with_stable_total_width() {
    let widths = roster_column_widths(80);
    assert_eq!(widths.len(), 5);
    assert_eq!(widths.iter().sum::<usize>() + 4, 79);
    assert_eq!(widths[4], 10);
    assert!(widths[0] > widths[4]);
}

#[test]
fn artifacts_history_entries_list_archived_runs_newest_first() {
    let workspace = unique_test_workspace("artifacts-history-list");
    let mut state = AppState::new(
        workspace.clone(),
        Buffer::empty("x", None),
        Buffer::empty("n", None),
    );
    state.agents.selected_mission = Some("mis-501".into());
    state.agents.missions.push(MissionRecord {
        id: "mis-501".into(),
        title: "Archive history".into(),
        phase: MissionPhase::Execute,
        swarm: false,
        assigned_agents: vec!["codex".into()],
        status: "DONE".into(),
        updated_at: "t+9".into(),
    });

    for (dir_name, updated_at) in [
        ("00000000000000000002", "t+2"),
        ("00000000000000000001", "t+1"),
    ] {
        let run_dir = workspace
            .join(".nit/agents/runs/mis-501/history")
            .join(dir_name);
        fs::create_dir_all(&run_dir).expect("history dir");
        fs::write(
            run_dir.join("run.json"),
            serde_json::json!({
                "id": "mis-501",
                "updated_at": updated_at,
                "messages": [{"at":"t+1","channel":"Agent","agent_id":"codex","mission_id":"mis-501","text":"saved"}],
                "patches": [],
                "evidence": []
            })
            .to_string(),
        )
        .expect("write run json");
    }

    let entries = artifacts_history_entries(&state);
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[1].archive_micros, Some(2));
    assert_eq!(entries[2].archive_micros, Some(1));
    assert!(entries[1].label.starts_with("saved "));
    assert!(entries[2].label.starts_with("saved "));
}

#[test]
fn saved_run_relative_label_prefers_human_readable_units() {
    let now_micros = 10 * 24 * 60 * 60 * 1_000_000u128;
    assert_eq!(
        format_saved_run_relative_label_from_micros(Some(now_micros), now_micros),
        "saved just now"
    );
    assert_eq!(
        format_saved_run_relative_label_from_micros(
            Some(now_micros.saturating_sub(20 * 60 * 1_000_000)),
            now_micros
        ),
        "saved 20m ago"
    );
    assert_eq!(
        format_saved_run_relative_label_from_micros(
            Some(now_micros.saturating_sub(3 * 60 * 60 * 1_000_000)),
            now_micros
        ),
        "saved 3h ago"
    );
    assert_eq!(
        format_saved_run_relative_label_from_micros(
            Some(now_micros.saturating_sub(5 * 24 * 60 * 60 * 1_000_000)),
            now_micros
        ),
        "saved 5d ago"
    );
}

#[test]
fn saved_run_detail_label_includes_absolute_and_run_timestamp() {
    let detail = saved_run_detail_label(
        Some(1_741_608_000_000_000),
        "2026-03-09T18:26:35Z",
        "3 msgs · 1 patches · 0 evidence",
    );
    assert!(detail.contains("UTC"));
    assert!(detail.contains("run 2026-03-09T18:26:35Z"));
    assert!(detail.contains("3 msgs · 1 patches · 0 evidence"));
}

#[test]
fn artifacts_history_visible_entries_apply_date_filter() {
    let workspace = unique_test_workspace("artifacts-history-filter");
    let mut state = AppState::new(
        workspace.clone(),
        Buffer::empty("x", None),
        Buffer::empty("n", None),
    );
    state.agents.selected_mission = Some("mis-502".into());
    state.agents.missions.push(MissionRecord {
        id: "mis-502".into(),
        title: "Archive filter".into(),
        phase: MissionPhase::Execute,
        swarm: false,
        assigned_agents: vec!["codex".into()],
        status: "DONE".into(),
        updated_at: "t+9".into(),
    });

    let now_micros = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_micros();
    let recent = now_micros.saturating_sub(6 * 60 * 60 * 1_000_000);
    let older = now_micros.saturating_sub(3 * 24 * 60 * 60 * 1_000_000);
    for archive_micros in [older, recent] {
        let run_dir = workspace
            .join(".nit/agents/runs/mis-502/history")
            .join(format!("{archive_micros:020}"));
        fs::create_dir_all(&run_dir).expect("history dir");
        fs::write(
            run_dir.join("run.json"),
            serde_json::json!({
                "id": "mis-502",
                "updated_at": "t+2",
                "messages": [{"at":"t+1","channel":"Agent","agent_id":"codex","mission_id":"mis-502","text":"saved"}],
                "patches": [],
                "evidence": []
            })
            .to_string(),
        )
        .expect("write run json");
    }

    state.agents.artifacts_history_filter = SavedRunHistoryFilter::LastDay;
    let entries = artifacts_history_visible_entries(&state);
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].label, "current / latest saved run");
    assert_eq!(entries[1].archive_micros, Some(recent));
    assert!(entries[1].label.starts_with("saved "));
}

#[test]
fn artifacts_view_uses_selected_archived_run_over_live_context() {
    let workspace = unique_test_workspace("artifacts-history-selected");
    let mut state = AppState::new(
        workspace.clone(),
        Buffer::empty("x", None),
        Buffer::empty("n", None),
    );
    state.agents.dock_tab = AgentOpsTab::Evidence;
    state.agents.selected_mission = Some("mis-601".into());
    state.agents.missions.push(MissionRecord {
        id: "mis-601".into(),
        title: "Selected archive".into(),
        phase: MissionPhase::Execute,
        swarm: false,
        assigned_agents: vec!["codex".into()],
        status: "DONE".into(),
        updated_at: "t+9".into(),
    });
    state.agents.messages.push(AgentMessage {
        at: "t+3".into(),
        channel: AgentChannel::Agent,
        agent_id: Some("codex".into()),
        mission_id: Some("mis-601".into()),
        text: "live reply".into(),
        prompt_msg_idx: None,
        turn: None,
        kind: None,
    });

    let run_dir = workspace
        .join(".nit")
        .join("agents")
        .join("runs")
        .join("mis-601")
        .join("history")
        .join("00000000000000000003");
    fs::create_dir_all(&run_dir).expect("history dir");
    let archived_run = serde_json::json!({
        "id": "mis-601",
        "updated_at": "t+7",
        "messages": [
            {"at":"t+1","channel":"Agent","agent_id":null,"mission_id":"mis-601","text":"prompt"},
            {"at":"t+2","channel":"Agent","agent_id":"codex","mission_id":"mis-601","text":"archived reply"}
        ],
        "patches": [],
        "evidence": []
    });
    let run_path = run_dir.join("run.json");
    fs::write(&run_path, archived_run.to_string()).expect("write run");
    state.agents.artifacts_selected_saved_run_path = Some(run_path.to_string_lossy().to_string());

    let lines = current_lines_for_width(&state, 96);
    assert!(lines.iter().any(|line| line.contains("saved ")));
    assert!(lines.iter().any(|line| line.contains("archived reply")));
    assert!(!lines.iter().any(|line| line.contains("live reply")));
}

// --- Roster + mission truncation -------------------------------------------
//
// These tests cover the truncation logic added so a 256-clone swarm doesn't
// blow out the dock: per-backend cap, total-count surfacing,
// selection-preservation, mission "(+N more)" row, the running-first
// priority sort, and the env-var escape hatch.

fn make_state_with_codex_lanes(count: usize) -> AppState {
    let mut state = AppState::new(
        std::env::temp_dir(),
        Buffer::empty("x", None),
        Buffer::empty("n", None),
    );
    state.agents.agents.clear();
    for i in 0..count {
        state.agents.agents.push(idle_lane(
            &format!("codex-{i:02}"),
            "codex",
            AgentLaneKind::Codex,
        ));
    }
    state
}

#[test]
fn roster_labels_distinguish_visible_rows_from_backend_inventory() {
    let mut state = make_state_with_codex_lanes(24);
    state.agents.dock_tab = AgentOpsTab::Roster;
    let group = roster_body_offset(&state);
    let collapsed = current_lines_for_width(&state, 72);
    assert!(collapsed[group].contains("Codex · 24 roster entries"));
    assert!(!collapsed[group].contains("shown"));
    state
        .agents
        .roster_expanded_backend_kinds
        .insert(AgentLaneKind::Codex);
    for (width, expected) in [
        (72, "Codex · 12 of 24 roster entries shown"),
        (27, "Codex · 12 of 24 shown"),
        (20, "Codex 12/24 shown"),
        (17, "Codex 12 shown"),
        (12, "Codex"),
    ] {
        let rows = current_lines_for_width(&state, width);
        let styled = roster_styled_line(&state, group, &rows[group], width, &Theme::default());
        assert!(styled.width() <= width);
        assert!(styled.to_string().contains(expected), "{width}: {styled}");
    }
}

#[test]
fn roster_grouped_agent_indices_caps_visible_per_backend() {
    let state = make_state_with_codex_lanes(20);
    let groups = roster_grouped_agent_indices(&state);
    let codex = groups
        .iter()
        .find(|(kind, _)| *kind == AgentLaneKind::Codex)
        .expect("codex group present");
    assert_eq!(codex.1.len(), ROSTER_VISIBLE_AGENTS_PER_BACKEND);
}

#[test]
fn roster_grouped_agent_indices_returns_full_list_when_under_cap() {
    let state = make_state_with_codex_lanes(5);
    let groups = roster_grouped_agent_indices(&state);
    let codex = groups
        .iter()
        .find(|(kind, _)| *kind == AgentLaneKind::Codex)
        .expect("codex group present");
    assert_eq!(codex.1.len(), 5);
}

#[test]
fn roster_backend_total_counts_returns_full_count() {
    let state = make_state_with_codex_lanes(20);
    let counts = roster_backend_total_counts(&state);
    let codex_count = counts
        .iter()
        .find_map(|(kind, n)| (*kind == AgentLaneKind::Codex).then_some(*n))
        .expect("codex total");
    assert_eq!(codex_count, 20);
}

#[test]
fn roster_grouped_agent_indices_keeps_selected_agent_visible() {
    let mut state = make_state_with_codex_lanes(20);
    // Select an agent past the cap (index 18, well beyond the 12-visible
    // window). Truncation must still produce a list that contains 18.
    state.agents.roster_selected = 18;
    let groups = roster_grouped_agent_indices(&state);
    let codex = &groups
        .iter()
        .find(|(kind, _)| *kind == AgentLaneKind::Codex)
        .expect("codex group present")
        .1;
    assert_eq!(codex.len(), ROSTER_VISIBLE_AGENTS_PER_BACKEND);
    assert!(
        codex.contains(&18),
        "selected agent index 18 must be retained when truncating; got {codex:?}"
    );
}

fn fake_active_turn() -> nit_core::AgentTurnState {
    let now = std::time::Instant::now();
    nit_core::AgentTurnState {
        progress: None,
        started_at: now,
        last_heartbeat_at: now,
        last_output_at: now,
        stage: None,
    }
}

#[test]
fn roster_grouped_agent_indices_promotes_running_agents_first() {
    let mut state = make_state_with_codex_lanes(20);
    // Mark agent at index 15 as having an active turn. Truncation should
    // bubble it into the visible window even though it sits past the cap
    // in roster order.
    state
        .agents
        .active_turns
        .insert("codex-15".to_string(), fake_active_turn());
    let groups = roster_grouped_agent_indices(&state);
    let codex = &groups
        .iter()
        .find(|(kind, _)| *kind == AgentLaneKind::Codex)
        .expect("codex group present")
        .1;
    assert!(
        codex.contains(&15),
        "running agent (idx 15) must surface in visible window; got {codex:?}"
    );
}

#[test]
fn roster_running_priority_orders_states_correctly() {
    let mut state = make_state_with_codex_lanes(4);
    state.agents.agents[0].status = AgentStatus::Idle;
    state.agents.agents[1].status = AgentStatus::Running;
    state.agents.agents[2].status = AgentStatus::Idle;
    state.agents.agents[3].status = AgentStatus::Error;
    state
        .agents
        .active_turns
        .insert("codex-02".to_string(), fake_active_turn());
    // codex-02 has an active turn ⇒ priority 0 (highest).
    assert_eq!(roster_running_priority(&state, 2), 0);
    // codex-01 has Running status, no active turn ⇒ priority 2.
    assert_eq!(roster_running_priority(&state, 1), 2);
    // codex-00 is Idle ⇒ priority 3.
    assert_eq!(roster_running_priority(&state, 0), 3);
    // codex-03 is Error ⇒ priority 4 (lowest).
    assert_eq!(roster_running_priority(&state, 3), 4);
}

// Pins the bug where swarm clones from a non-first parent lane rendered
// directly under a sibling base lane in the truncated roster view,
// because the priority sort placed an idle sibling between the running
// parent and its idle clones. The two-arrow clone glyph (`↳ ↳`) made
// them look like children of the wrong lane.
#[test]
fn roster_groups_swarm_clones_with_their_parent_under_truncation() {
    use crate::swarm::SWARM_CLONE_INFIX;

    let mut state = AppState::new(
        std::env::temp_dir(),
        Buffer::empty("x", None),
        Buffer::empty("n", None),
    );
    state.agents.agents.clear();
    // Roster shape that reproduces the bug: an idle base lane (haiku) is
    // inserted BEFORE the planner (opus), then opus, then 10 idle clones
    // of opus, then one more base lane (sonnet). 13 total > 12 cap so
    // truncation kicks in.
    state.agents.agents.push(idle_lane(
        "claude-haiku-4-5",
        "claude",
        AgentLaneKind::Claude,
    ));
    state.agents.agents.push(idle_lane(
        "claude-opus-4-7",
        "claude",
        AgentLaneKind::Claude,
    ));
    for i in 1..=10 {
        let clone_id = format!("claude-opus-4-7{SWARM_CLONE_INFIX}mis-001-clone-{i:02}");
        state
            .agents
            .agents
            .push(idle_lane(&clone_id, "claude", AgentLaneKind::Claude));
    }
    state.agents.agents.push(idle_lane(
        "claude-sonnet-4-6",
        "claude",
        AgentLaneKind::Claude,
    ));
    // opus is the running planner.
    state
        .agents
        .active_turns
        .insert("claude-opus-4-7".to_string(), fake_active_turn());

    let groups = roster_grouped_agent_indices(&state);
    let claude = &groups
        .iter()
        .find(|(kind, _)| *kind == AgentLaneKind::Claude)
        .expect("claude group present")
        .1;
    assert_eq!(claude.len(), ROSTER_VISIBLE_AGENTS_PER_BACKEND);

    // Translate the visible-index sequence back into agent ids so the
    // assertion failure prints a readable order on regression.
    let visible_ids: Vec<&str> = claude
        .iter()
        .map(|idx| state.agents.agents[*idx].id.as_str())
        .collect();

    // Opus is the running planner, so it must be first (running priority
    // outranks any idle base lane).
    assert_eq!(
        visible_ids[0], "claude-opus-4-7",
        "running planner must lead; got {visible_ids:?}"
    );

    // The 10 clones of opus must immediately follow opus, NOT be
    // separated from it by haiku or any other base lane.
    for (i, id) in visible_ids.iter().enumerate().skip(1).take(10) {
        let expected = format!("claude-opus-4-7{SWARM_CLONE_INFIX}mis-001-clone-{i:02}");
        assert_eq!(
            *id, expected.as_str(),
            "clones must sit adjacent to their parent; row {i} = {id:?}, expected {expected:?}, full order = {visible_ids:?}"
        );
    }

    // The remaining visible row is a non-clone Claude base lane (the
    // other idle siblings) — verifies that base lanes still appear after
    // the clone group rather than getting promoted ahead of it.
    let tail = visible_ids[11];
    assert!(
        tail == "claude-haiku-4-5" || tail == "claude-sonnet-4-6",
        "tail row must be a sibling base lane; got {tail:?} in {visible_ids:?}"
    );
}

#[test]
fn mission_visible_agent_lines_caps_above_threshold() {
    let mut mission = MissionRecord {
        id: "mis-001".into(),
        title: "test".into(),
        phase: MissionPhase::Plan,
        status: "in progress".into(),
        swarm: true,
        updated_at: String::new(),
        assigned_agents: (0..20).map(|i| format!("codex-{i:02}")).collect(),
    };
    // 20 agents → 8 visible + 1 (+N more) = 9 rows.
    assert_eq!(
        mission_visible_agent_lines(&mission),
        MISSION_VISIBLE_AGENTS_MAX + 1
    );

    mission.assigned_agents.truncate(5);
    // 5 agents (under the cap) → 5 rows, no overflow indicator.
    assert_eq!(mission_visible_agent_lines(&mission), 5);

    mission.assigned_agents.clear();
    // Empty mission still reserves a row for the "--" placeholder.
    assert_eq!(mission_visible_agent_lines(&mission), 1);
}

#[test]
fn dag_does_not_infer_truncation_from_dependency_count() {
    for (role, count) in [("judge", 4), ("judge", 12), ("integrate", 50)] {
        let dashboard = SwarmDashboardView {
            mission_id: "mis-bulk-stress".into(),
            template: "bulk".into(),
            phase: "EXEC".into(),
            done: 0,
            failed: 0,
            skipped: 0,
            running: 1,
            queued: 0,
            pending: count,
            tasks: vec![SwarmTaskDashboardRow {
                id: format!("{role}-1"),
                title: "Compare proposals".into(),
                role: Some(role.into()),
                agent_id: "claude-opus-4-7".into(),
                state: "Pending".into(),
                deps: (0..count).map(|i| format!("propose-{i:02}")).collect(),
                blocked_on: Vec::new(),
                writes: role == "integrate",
                done_when: Some("Best proposal selected".into()),
                output_present: false,
            }],
            gate_bundle: None,
            gates: Vec::new(),
        };
        let lines = dag_lines_for_dashboard(&dashboard, 80);
        assert!(lines.iter().any(|line| line.contains("propose-00")));
        assert!(!lines
            .iter()
            .any(|line| line.contains("budget:") || line.contains("shallow")));
    }
}

#[test]
fn parse_roster_truncation_disabled_handles_common_inputs() {
    // Treated as "still truncate":
    assert!(!parse_roster_truncation_disabled(None));
    assert!(!parse_roster_truncation_disabled(Some("")));
    assert!(!parse_roster_truncation_disabled(Some("   ")));
    assert!(!parse_roster_truncation_disabled(Some("0")));
    assert!(!parse_roster_truncation_disabled(Some("false")));
    assert!(!parse_roster_truncation_disabled(Some("FALSE")));
    assert!(!parse_roster_truncation_disabled(Some("False")));

    // Treated as "disable truncation":
    assert!(parse_roster_truncation_disabled(Some("1")));
    assert!(parse_roster_truncation_disabled(Some("true")));
    assert!(parse_roster_truncation_disabled(Some("yes")));
    assert!(parse_roster_truncation_disabled(Some("anything-else")));
    assert!(parse_roster_truncation_disabled(Some(" 1 "))); // whitespace stripped
}

#[test]
fn tab_strip_keeps_selection_and_mouse_targets_inside_the_pane() {
    use super::{tab_at_column, tab_line, OPS_TABS};
    for active in OPS_TABS {
        for width in 0..=76 {
            let rendered = tab_line(active, width, &Theme::default());
            assert!(rendered.width() <= width);
            let mut x = 0;
            let mut selected = false;
            for span in rendered.spans {
                let target = tab_at_column(x, width, active);
                if span.style.add_modifier.contains(Modifier::UNDERLINED) {
                    selected = true;
                    assert_eq!(target, Some(active));
                    if width >= active.label().len() {
                        assert_eq!(span.content, active.label());
                    }
                }
                if let Some(tab) = OPS_TABS.iter().find(|tab| tab.label() == span.content) {
                    assert_eq!(target, Some(*tab));
                    assert_eq!(tab_at_column(x + span.width() - 1, width, active), target);
                }
                x += span.width();
            }
            assert_eq!(selected, width > 0);
            assert_eq!(tab_at_column(x, width, active), None);
        }
    }
    let width = 40;
    let first = tab_line(AgentOpsTab::Roster, width, &Theme::default());
    assert!(first.to_string().ends_with('›'));
    let next = tab_at_column(first.width() - 1, width, AgentOpsTab::Roster).unwrap();
    assert!(!first.to_string().contains(next.label()));
    let last = tab_line(AgentOpsTab::Scratchpad, width, &Theme::default());
    assert!(last.to_string().starts_with('‹'));
    let previous = tab_at_column(0, width, AgentOpsTab::Scratchpad).unwrap();
    assert!(last.to_string().contains(previous.next().label()));
}

#[test]
fn compact_roster_opens_on_models_and_keeps_setup_scrollable() {
    let mut state = make_state_with_codex_lanes(4);
    state.agents.agents[0].role = "GPT-6.2-Astra".into();
    state.agents.dock_tab = AgentOpsTab::Roster;
    state.agents.roster_selected_backend = Some(AgentLaneKind::Codex);
    state
        .agents
        .roster_expanded_backend_kinds
        .insert(AgentLaneKind::Codex);
    let pane = crate::layout::split(ratatui::layout::Rect::new(0, 0, 100, 32)).job;
    let height = usize::from(pane.height - 5);
    let width = usize::from(pane.width - 2);
    let rows = current_lines_for_width(&state, width);
    super::position_compact_roster(&mut state, &rows, height);
    let group = roster_body_offset(&state);
    let scroll = state.agents.ops_scroll;
    assert!(scroll <= group && group + 1 < scroll + height);
    assert!(rows[group].starts_with(cursor_glyph()));
    for (index, text) in [(group, "Codex"), (group + 1, "GPT-6.2-Astra")] {
        let styled =
            super::roster_styled_line(&state, index, &rows[index], width, &Theme::default());
        let visible: String = styled.to_string().chars().take(width).collect();
        assert!(visible.contains(text), "{visible:?}");
        if index > group {
            assert!(visible.contains("IDLE"), "{visible:?}");
        } else {
            assert!(
                visible.contains('4') && visible.contains("entries"),
                "{visible:?}"
            );
        }
    }
    assert!(super::current_lines(&state)
        .iter()
        .any(|line| line.contains("GPT-6.2-Astra")));
    assert_eq!(
        super::roster_meta_for_body_line(&state, 1)
            .unwrap()
            .agent_idx,
        Some(0)
    );
    state.agents.ops_scroll = 0;
    super::position_compact_roster(&mut state, &rows, height);
    assert_eq!(state.agents.ops_scroll, 0);
    assert!(roster_swarm_template_line_idx(&state) < height);
    super::position_compact_roster(&mut state, &rows, 28);
    assert_eq!(state.agents.compact_roster_anchor, None);
}

#[test]
fn roster_follows_models_and_effort_rows_across_resizes_until_scrolled() {
    let mut state = make_state_with_codex_lanes(12);
    state.agents.dock_tab = AgentOpsTab::Roster;
    state.agents.roster_selected_backend = None;
    state
        .agents
        .roster_expanded_backend_kinds
        .insert(AgentLaneKind::Codex);
    let first = roster_body_offset(&state);
    let height = first + 3;
    for model in (0..12).chain((0..12).rev()) {
        state.agents.roster_selected = model;
        let rows = current_lines_for_width(&state, 72);
        super::position_compact_roster(&mut state, &rows, height);
        let start = state.agents.ops_scroll;
        assert!((start..start + height).contains(&(first + model + 1)));
    }
    state.agents.roster_selected = 11;
    state.agents.codex_supported_reasoning_efforts.insert(
        "codex-11".into(),
        vec!["low".into(), "medium".into(), "high".into()],
    );
    state.agents.roster_tree_selected = Some(nit_core::RosterTreeSelection {
        branch: nit_core::RosterTreeBranch::Size,
        leaf_idx: 2,
    });
    let rows = current_lines_for_width(&state, 72);
    let selected = rows.iter().position(|row| row.contains("high")).unwrap();
    for height in [1, 5, first + 2, first + 6, 3] {
        super::position_compact_roster(&mut state, &rows, height);
        let start = state.agents.ops_scroll;
        assert!((start..start + height).contains(&selected));
        state.agents.ops_scroll = 0;
        super::position_compact_roster(&mut state, &rows, height);
        assert_eq!(state.agents.ops_scroll, 0);
    }
    state.agents.roster_tree_selected = None;
    let rows = current_lines_for_width(&state, 72);
    super::position_compact_roster(&mut state, &rows, 3);
    let start = state.agents.ops_scroll;
    assert!((start..start + 3).contains(&(first + 12)));
    super::position_compact_roster(&mut state, &rows, rows.len());
    assert_eq!(state.agents.ops_scroll, 0);
}

#[test]
fn archived_replies_keep_their_prompt_and_delivery_receipts_stay_out_of_artifacts() {
    for mission in [None, Some("mission")] {
        let msg = |text, owner: Option<&str>, parent: Option<usize>, kind: Option<&str>| {
            serde_json::json!({
                "at": "t", "channel": "Agent", "agent_id": owner, "mission_id": mission,
                "text": text, "prompt_msg_idx": parent, "kind": kind
            })
        };
        let mut run: super::PersistedArtifactsRun = serde_json::from_value(serde_json::json!({
            "prompt_indices_local": true,
            "messages": [
                msg("first", None, None, None),
                msg("second", None, None, None),
                msg("delivered", Some("codex"), Some(1), Some("followup-history")),
                msg("fast", Some("codex"), Some(1), None),
                msg("late", Some("codex"), Some(0), None)
            ]
        }))
        .unwrap();
        let previews = |run: &super::PersistedArtifactsRun| {
            let cards = match mission {
                Some(id) => super::build_persisted_mission_cards(run, id, 120),
                None => super::build_persisted_ad_hoc_cards(run, "codex", 120),
            };
            cards
                .into_iter()
                .map(|card| card.preview)
                .collect::<Vec<_>>()
        };
        assert_eq!(previews(&run), ["first", "late", "second", "fast"]);
        run.prompt_indices_local = false;
        assert_eq!(previews(&run), ["first", "second", "fast", "late"]);
    }
}

#[test]
fn roster_gemini_notice_preserves_model_and_local_hit_targets() {
    use super::{roster_meta_for_body_line, RosterBodyNode};
    let mut state = make_state_with_codex_lanes(0);
    state.agents.dock_tab = AgentOpsTab::Roster;
    state.agents.agents = vec![
        idle_lane("gemini-one", "gemini", AgentLaneKind::Gemini),
        idle_lane("local-one", "mock", AgentLaneKind::Mock),
    ];
    state
        .agents
        .roster_expanded_backend_kinds
        .extend([AgentLaneKind::Gemini, AgentLaneKind::Mock]);
    for loading in [true, false] {
        state.agents.gemini_models_loading = loading;
        let lines = current_lines_for_width(&state, 96);
        let body = &lines[roster_body_offset(&state)..];
        let model = 1 + usize::from(!loading);
        if !loading {
            assert!(body[1].contains("No Gemini runner"));
            let notice = roster_meta_for_body_line(&state, 1).unwrap();
            assert_eq!(notice.node, RosterBodyNode::BackendNotice);
            assert_eq!(notice.agent_idx, None);
        }
        assert!(body[model].contains("gemini-one"));
        assert!(body[model + 1].contains("Local"));
        assert_eq!(
            roster_meta_for_body_line(&state, model + 1).unwrap().node,
            RosterBodyNode::Backend {
                backend: AgentLaneKind::Mock
            }
        );
        for (row, index) in [(model, 0), (model + 2, 1)] {
            let meta = roster_meta_for_body_line(&state, row).unwrap();
            assert_eq!(meta.node, RosterBodyNode::Agent);
            assert_eq!(meta.agent_idx, Some(index));
        }
    }
}

#[test]
fn roster_selected_clone_never_inserts_hidden_role_rows() {
    for clone in ["codex-00#chat-clone-01", "codex-00#swarm-mis-001-clone-01"] {
        let mut state = make_state_with_codex_lanes(2);
        state.agents.dock_tab = AgentOpsTab::Roster;
        state.agents.swarm_default_template = "parallel".into();
        state
            .agents
            .agents
            .push(idle_lane(clone, "codex", AgentLaneKind::Codex));
        state.agents.roster_selected = 2;
        state
            .agents
            .roster_expanded_backend_kinds
            .insert(AgentLaneKind::Codex);
        let lines = current_lines_for_width(&state, 96);
        let body = &lines[roster_body_offset(&state)..];
        assert!(body[3].contains("codex-01"));
        for (row, index) in [(1, 0), (2, 2), (3, 1)] {
            let meta = super::roster_meta_for_body_line(&state, row).unwrap();
            assert_eq!(meta.node, super::RosterBodyNode::Agent);
            assert_eq!(meta.agent_idx, Some(index));
        }
    }
}
