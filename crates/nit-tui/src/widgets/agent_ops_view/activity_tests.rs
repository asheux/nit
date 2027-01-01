use super::*;
use nit_core::{AgentAlert, AgentDiagnosticEvent, Buffer};

fn activity_state() -> AppState {
    AppState::new(
        std::env::temp_dir(),
        Buffer::empty("editor", None),
        Buffer::empty("notes", None),
    )
}

fn check_rows(state: &AppState, width: usize) -> Vec<String> {
    let rows = current_lines_for_width(state, width);
    let theme = Theme::default();
    for (index, line) in rows.iter().enumerate() {
        let painted = ops_styled_line(state, index, line, width, &theme);
        assert_eq!(painted.to_string(), *line);
        assert!(painted.width() <= width, "{width}: {line:?}");
    }
    rows
}

#[test]
fn wrapped_alerts_preserve_mouse_targets_and_follow_keyboard_selection() {
    let mut state = activity_state();
    state.agents.dock_tab = AgentOpsTab::Alerts;
    state.agents.alerts = vec![
        AgentAlert {
            severity: AgentAlertSeverity::Warn,
            at: "t+1".into(),
            source: "agent-runtime".into(),
            message: "A long message with a wider 漢字 name and a second line\nmore detail".into(),
        },
        AgentAlert {
            severity: AgentAlertSeverity::Error,
            at: "t+2".into(),
            source: "mcp".into(),
            message: "Connection lost".into(),
        },
    ];
    state.agents.alert_selected = 1;
    state.agents.ops_viewport_height = 3;
    for width in [18, 28, 45, 48, 55, 72] {
        let rows = check_rows(&state, width);
        let selected = rows
            .iter()
            .position(|s| s.starts_with(cursor_glyph()))
            .unwrap();
        for idx in 2..rows.len() {
            assert_eq!(
                alert_index_for_body_line(&state, width, idx - 2),
                Some(usize::from(idx >= selected))
            );
        }
        state.agents.ops_viewport_width = width;
        state.agents.ops_scroll = 0;
        position_alert(&mut state);
        assert!(state.agents.ops_scroll <= selected);
        assert!(state.agents.ops_scroll + 3 >= rows.len());
    }
}

#[test]
fn diagnostics_show_latest_issues_once_and_bound_recent_logs() {
    let mut state = activity_state();
    state.agents.dock_tab = AgentOpsTab::Diagnostics;
    for index in 0..25 {
        state.agents.diag_events.push(AgentDiagnosticEvent {
            severity: AgentAlertSeverity::Error,
            source: "codex".into(),
            at: format!("t+{index}"),
            message: format!("Failure {index}"),
        });
        state.logs.push(format!("Log {index}"));
    }
    state.logs.push("界".to_owned());
    let text = check_rows(&state, 72).join("\n");
    assert!(text.contains("25 error"));
    assert_eq!(text.matches("Failure ").count(), 12);
    assert_eq!(text.matches("Failure 24").count(), 1);
    assert!(text.find("Failure 24").unwrap() < text.find("Failure 23").unwrap());
    assert!(!text.contains("Log 12"));
    check_rows(&state, 18);
}

#[test]
fn mcp_wraps_endpoints_and_labels_multiline_errors_once() {
    let mut state = activity_state();
    state.agents.dock_tab = AgentOpsTab::Mcp;
    state.agents.mcp.state = McpConnectionState::Error;
    state.agents.mcp.endpoint = "stdio://接続先-long-endpoint-name".into();
    state.agents.mcp.last_error = Some(r#"{"reason":"failed","detail":"provider offline"}"#.into());
    for width in 18..=55 {
        let text = check_rows(&state, width).join("\n");
        assert!(text.contains("接続先"));
        assert_eq!(text.matches("Last error").count(), 1);
        assert!(text.contains("offline"));
    }
}
