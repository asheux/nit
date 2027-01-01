use super::*;
use crate::swarm::{SwarmGateDashboardRow, SwarmTaskDashboardRow};
use nit_core::{Buffer, MissionPhase, MissionRecord};

#[test]
fn mission_rows_keep_status_visible_and_map_each_agent_to_its_mission() {
    let theme = Theme::default();
    let mut state = AppState::new(
        std::env::temp_dir(),
        Buffer::empty("x", None),
        Buffer::empty("n", None),
    );
    state.agents.dock_tab = AgentOpsTab::Missions;
    state.agents.missions = (1..=2)
        .map(|idx| MissionRecord {
            id: format!("mis-{idx:03}"),
            title: "Review 統合 and evidence\tfor the team".into(),
            phase: MissionPhase::Execute,
            status: "FAILED".into(),
            swarm: true,
            updated_at: String::new(),
            assigned_agents: if idx == 1 {
                vec!["作業者".into(), "tester".into()]
            } else {
                Vec::new()
            },
        })
        .collect();
    state.agents.mission_selected = 1;
    position_mission(&mut state, 1);
    for width in 18..=96 {
        let rows = mission_lines(&state, width);
        assert!(rows[0].contains("2 missions"));
        assert!(rows[1].is_empty());
        assert!(rows[state.agents.ops_scroll].contains("mis-002"));
        assert!(rows[2..6].iter().all(|row| row.starts_with(' ')));
        assert!(rows[6..].iter().all(|row| row.starts_with(['▌', '|'])));
        assert!(rows[2].contains("mis-001") && rows[2].ends_with("FAILED"));
        assert!(rows[4].contains("作業者") && rows[5].contains("tester"));
        if width >= 72 {
            assert!(rows[2].contains("Review 統合"));
            assert!(rows[0].contains("2 failed"));
            let heading = mission_styled_line(&state, 0, &rows[0], width, &theme);
            assert_eq!(heading.spans.last().unwrap().style.fg, Some(theme.error));
        }
        for (idx, row) in rows.iter().enumerate() {
            assert!(row.width() <= width, "{width}: {row:?}");
            if idx >= 2 {
                let painted = mission_styled_line(&state, idx, row, width, &theme);
                assert_eq!(painted.to_string(), *row);
                assert_eq!(
                    mission_index_for_body_line(&state, idx - 2),
                    Some(usize::from(idx >= 6))
                );
            }
        }
    }
}

#[test]
fn dag_preserves_task_titles_status_and_commands_across_pane_widths() {
    let dashboard = SwarmDashboardView {
        mission_id: "mis-001".into(),
        template: "parallel".into(),
        phase: "EXEC".into(),
        done: 0,
        failed: 0,
        skipped: 0,
        running: 1,
        queued: 0,
        pending: 0,
        tasks: vec![SwarmTaskDashboardRow {
            id: "t1".into(),
            title: "Check 統合 and verify the final character!".into(),
            role: Some("review".into()),
            agent_id: "worker".into(),
            state: "Running".into(),
            deps: vec!["plan".into()],
            blocked_on: vec!["plan".into()],
            writes: false,
            done_when: None,
            output_present: false,
        }],
        gate_bundle: Some("rust-ci".into()),
        gates: vec![SwarmGateDashboardRow {
            name: "verification".into(),
            command: "cargo fmt --all -- --check".into(),
            status: "ERROR".into(),
            notes: Some("command unavailable".into()),
        }],
    };
    let theme = Theme::default();
    for width in 18..=96 {
        let rows = dag_lines_for_dashboard(&dashboard, width);
        assert!(rows[0].ends_with("RUNNING") && rows[0].contains("mis-001"));
        assert!(rows.iter().any(|r| r.contains("0/1 done")));
        assert!(rows.iter().any(|r| r.contains("1 running")));
        assert!(rows.iter().any(|r| r.contains("Needs  plan")));
        assert!(rows.iter().any(|r| r.ends_with("Running")));
        if width >= 48 {
            assert!(rows[1].contains("──────────") || rows[1].contains("----------"));
            assert!(rows.iter().any(|r| r.contains("Blocked by  plan")));
        }
        assert!(rows.iter().any(|r| r.contains('!')));
        assert!(rows.iter().any(|r| r.contains("--check")));
        for (idx, row) in rows.iter().enumerate() {
            assert!(row.width() <= width, "{width}: {row:?}");
            let painted = dag_styled_line(idx, row, width, &theme);
            assert_eq!(painted.to_string(), *row);
            if row.starts_with("    Blocked by") {
                assert_eq!(painted.spans[0].style.fg, Some(theme.warning));
            }
            if row.ends_with("ERROR") {
                assert_eq!(painted.spans.last().unwrap().style.fg, Some(theme.error));
            }
        }
    }
}
