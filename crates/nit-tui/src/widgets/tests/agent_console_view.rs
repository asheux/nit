//! Tests for the agent console view (thread rendering, chat input metrics,
//! breather rows, styled spans). Each test constructs a minimal `AppState`
//! fixture and asserts against the row stream produced by `thread_rows` or
//! `format_message_rows`.

use super::{
    artifact_message_index_for_line, build_pane_thread_rows_with_breathers,
    chat_input_scroll_metrics, chat_input_text_area, chat_tab_at_column, ecg_indicator,
    format_message_rows, map_chat_input_point_to_cursor, swarm_exec_label, thread_lines,
    thread_rows, user_prompt_bg, wrap_input_with_cursor, wrap_visual_line, ChatPaneTab, ThreadRow,
    ThreadRowKind,
};
use crate::swarm::{test_runtime_with_running_tasks, SwarmRuntime, SwarmSize};
use crate::theme::Theme;
use nit_core::{
    AgentBusEvent, AgentChannel, AgentLane, AgentLaneKind, AgentMessage, AgentStatus, AppState,
    Buffer, MissionPhase, MissionRecord, QueuedCodexTurn,
};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier};
use std::path::PathBuf;
use std::time::Instant;
use unicode_width::UnicodeWidthStr;

fn test_state() -> AppState {
    AppState::new(
        PathBuf::new(),
        Buffer::empty("editor", None),
        Buffer::empty("notes", None),
    )
}

/// Baseline `AgentLane` with zeroed counters and empty strings. Tests layer
/// test-specific values on top via `..make_lane(...)` so only the fields the
/// assertion cares about stay at the call site.
fn make_lane(
    id: &str,
    role: &str,
    lane: &str,
    kind: AgentLaneKind,
    status: AgentStatus,
) -> AgentLane {
    AgentLane {
        id: id.into(),
        role: role.into(),
        lane: lane.into(),
        kind,
        status,
        heartbeat_age_secs: 0,
        queue_len: 0,
        current_mission: None,
        shadow: false,
        last_message: String::new(),
    }
}

#[test]
fn composer_fits_complete_mission_and_queue_badges_in_terminal_cells() {
    use ratatui::text::{Line, Span};
    let theme = Theme::default();
    let prefix = "To 海";
    let full = "To 海   Template lab    Mission auto    Queued 2 ";
    for width in prefix.width()..=full.width() + 1 {
        let mut spans = vec![Span::raw(prefix)];
        super::composer_badges(&mut spans, width as u16, "", "lab", "auto", 2, &theme);
        let line = Line::from(spans);
        assert!(line.width() <= width);
        let text = line.to_string();
        assert_eq!(text.contains("Queued 2"), width >= prefix.width() + 12);
        assert_eq!(text.contains("Mission auto"), width >= prefix.width() + 28);
        assert_eq!(text.contains("Template lab"), width >= full.width());
        if width >= full.width() {
            assert_eq!(text, full);
        }
    }
}

#[test]
fn multipane_uses_the_panes_own_template_and_mission_labels() {
    use ratatui::{backend::TestBackend, Terminal};
    let mut state = test_state();
    let pane = nit_core::PaneSession {
        agent_id: "test".into(),
        swarm_template: "parallel".into(),
        swarm_mission: "research".into(),
        ..Default::default()
    };
    let mut term = Terminal::new(TestBackend::new(80, 18)).unwrap();
    term.draw(|frame| {
        super::render_pane(
            frame,
            frame.size(),
            &mut state,
            None,
            &Theme::default(),
            &pane,
            true,
        );
    })
    .unwrap();
    let text = term
        .backend()
        .buffer()
        .content()
        .iter()
        .map(|c| c.symbol())
        .collect::<String>();
    assert!(
        text.contains("Template parallel") && text.contains("Mission research"),
        "{text}"
    );
}

#[test]
fn chat_composer_repaints_after_paste_send_and_resize_during_a_mission() {
    use ratatui::{backend::TestBackend, Terminal};

    let mut state = test_state();
    state.focus = nit_core::PaneId::Notes;
    state.center_tab = Some(nit_core::StationCenterTab::Chat);
    state.agents.selected_mission = Some("mis-001".into());
    let swarm = test_runtime_with_running_tasks("mis-001", &[("worker", "research")]);
    let theme = Theme::default();
    let mut term = Terminal::new(TestBackend::new(80, 22)).unwrap();
    let area = Rect::new(3, 2, 64, 18);
    for draft in [
        "answer briefly",
        "first\r\n\tcheck this carefully\r\n  only",
    ] {
        assert!(crate::app::insert_chat_input_text(&mut state, draft));
        let text = draft.replace("\r\n", "\n");
        for width in [area.width, 16, area.width] {
            let resized = Rect { width, ..area };
            term.draw(|frame| {
                let caret = super::render(frame, resized, &mut state, &swarm, &theme).unwrap();
                assert_eq!(
                    map_chat_input_point_to_cursor(resized, &state, caret.x, caret.y, false),
                    Some(text.chars().count())
                );
            })
            .unwrap();
        }
        state.agents.chat_input_scroll = 0;
        state.agents.chat_input_selection_anchor = Some(0);
        state.agents.chat_prompt_history_draft = Some("previous draft".into());
        assert_eq!(crate::app::push_chat_message(&mut state).unwrap().1, text);
        assert!(state.agents.chat_input.is_empty());
        assert_eq!(state.agents.chat_input_cursor, 0);
        assert_eq!(state.agents.chat_input_scroll, usize::MAX);
        assert!(state.agents.chat_input_selection_anchor.is_none());
        assert!(state.agents.chat_prompt_history_draft.is_none());
        let input = chat_input_text_area(area, &state).unwrap();
        assert_eq!(input.height, 1);
        term.draw(|frame| {
            let caret = super::render(frame, area, &mut state, &swarm, &theme).unwrap();
            assert_eq!((caret.x, caret.y), (input.x, input.y));
        })
        .unwrap();
        let row = (input.x..input.right())
            .map(|x| term.backend().buffer().get(x, input.y).symbol())
            .collect::<String>();
        assert_eq!(row.trim_end(), " @ agents, files & actions   / commands");
    }
}

#[test]
fn chat_composer_clears_a_wider_terminal_glyphs_tail_after_send() {
    use ratatui::{
        backend::{Backend, CrosstermBackend, TestBackend},
        buffer::Buffer,
        Terminal,
    };

    let mut state = test_state();
    state.focus = nit_core::PaneId::Notes;
    let area = Rect::new(0, 0, 82, 18);
    let theme = Theme::default();
    let swarm = SwarmRuntime::default();
    let mut term = Terminal::new(TestBackend::new(area.width, area.height)).unwrap();
    let mut vt = vt100::Parser::new(area.height, area.width, 0);
    let mut previous = Buffer::empty(area);
    let mut draw = |state: &mut AppState| {
        let input = chat_input_text_area(area, state).unwrap();
        let frame = term
            .draw(|frame| {
                assert!(super::render(frame, area, state, &swarm, &theme).is_some());
            })
            .unwrap();
        let mut bytes = Vec::new();
        CrosstermBackend::new(&mut bytes)
            .draw(previous.diff(frame.buffer).into_iter())
            .unwrap();
        previous.clone_from(frame.buffer);
        vt.process(&bytes);
        vt.screen()
            .rows(input.x, input.width)
            .nth(usize::from(input.y))
            .unwrap()
    };
    let placeholder = draw(&mut state);
    assert!(placeholder.contains("@ agents"));
    // vt100 advances two cells per lightning bolt even with a text
    // variation selector. This pushes the suffix past the placeholder.
    let draft = format!("{}⚡\u{fe0e}⚡\u{fe0e}only", "b".repeat(34));
    assert!(crate::app::insert_chat_input_text(&mut state, &draft));
    assert!(draw(&mut state).contains("only"));
    assert_eq!(crate::app::push_chat_message(&mut state).unwrap().1, draft);
    state.metrics.frame_count = 6; // ECG off, focused caret stays visible.
    assert_eq!(draw(&mut state), placeholder);
    assert!(crate::app::insert_chat_input_text(&mut state, "ok"));
    assert_eq!(draw(&mut state).trim_end(), "ok");
}

#[test]
fn chat_composer_clears_underlying_cells_but_preserves_text_right_of_the_cursor() {
    use ratatui::{backend::TestBackend, widgets::Paragraph, Terminal};

    let mut state = test_state();
    state.focus = nit_core::PaneId::Notes;
    let swarm = SwarmRuntime::default();
    let theme = Theme::default();
    let area = Rect::new(0, 0, 52, 18);
    let mut term = Terminal::new(TestBackend::new(area.width, area.height)).unwrap();
    for (draft, expected) in [("ok", "ok"), ("  ly", "  ly"), ("\n", "")] {
        state.agents.chat_input = draft.into();
        state.agents.chat_input_cursor = 0;
        let input = chat_input_text_area(area, &state).unwrap();
        term.draw(|frame| {
            frame.render_widget(Paragraph::new("only\nonly"), input);
            let caret = super::render(frame, area, &mut state, &swarm, &theme).unwrap();
            assert_eq!((caret.x, caret.y), (input.x, input.y));
        })
        .unwrap();
        for y in input.y..input.bottom() {
            let row = (input.x..input.right())
                .map(|x| term.backend().buffer().get(x, y).symbol())
                .collect::<String>();
            assert_eq!(row.trim_end(), expected);
        }
        assert_eq!(state.agents.chat_input, draft);
    }
}

#[test]
fn chat_composer_caret_has_a_cell_after_an_exact_width_paste() {
    for draft in ["123456", "1234海", "1234e\u{301}f", "1\t56"] {
        let end = draft.chars().count();
        let (lines, line, col) = wrap_input_with_cursor("", draft, end, 6);
        assert_eq!((line, col), (1, 0), "{draft:?}");
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[1], "");
        assert_eq!(
            super::chat_input_char_index_for_display_pos(draft, 6, line, col),
            end
        );
        let with_break = format!("{draft}\n");
        assert_eq!(wrap_input_with_cursor("", &with_break, end + 1, 6).0, lines);
        assert_eq!(wrap_input_with_cursor("", draft, end, 7).0.len(), 1);
    }
}

#[test]
fn wrapped_tab_uses_the_new_rows_tab_stop_for_caret_selection_and_click() {
    let input = "12345\tX";
    let (lines, row, col) = wrap_input_with_cursor("", input, 6, 6);
    assert_eq!(lines, ["12345", "    X"]);
    assert_eq!((row, col), (1, 4));
    assert_eq!(
        super::chat_input_display_pos_for_char_idx(input, 6, 6),
        (1, 4)
    );
    assert_eq!(
        super::chat_input_char_index_for_display_pos(input, 6, 1, 4),
        6
    );
}

#[test]
fn wrap_input_with_cursor_expands_tabs_and_keeps_markdown_lines() {
    let markdown = "# Plan\n- item\tone\n```rust\n\tlet x = 1;\n```";
    let (lines, _, _) = wrap_input_with_cursor("", markdown, markdown.chars().count(), 80);
    assert_eq!(lines.len(), 5);
    assert_eq!(lines[0], "# Plan");
    assert_eq!(lines[1], "- item  one");
    assert_eq!(lines[2], "```rust");
    assert_eq!(lines[3], "    let x = 1;");
    assert_eq!(lines[4], "```");
}

#[test]
fn wrap_visual_line_handles_carriage_return_and_tabs() {
    let lines = wrap_visual_line("alpha\rbeta\tgamma", 80);
    assert_eq!(
        lines,
        vec!["alpha".to_string(), "beta    gamma".to_string()]
    );
}

#[test]
fn user_message_renders_right_aligned_bubble() {
    let state = test_state();
    let msg = AgentMessage {
        at: "10:00:00".into(),
        channel: AgentChannel::Agent,
        agent_id: None,
        mission_id: None,
        text: "line one\nline two".into(),
        prompt_msg_idx: None,
        turn: None,
        kind: None,
    };
    let rows = format_message_rows(&state, None, &msg, 48);
    assert!(rows.len() >= 5);
    assert!(matches!(rows[0].kind, ThreadRowKind::User));
    // Top padding row + label row.
    assert!(rows[0].text.trim().is_empty());
    assert_eq!(rows[1].text.trim(), "You");
    assert!(rows[2].text.trim_start().starts_with("line one"));
    assert!(rows[3].text.trim_start().starts_with("line two"));
    // Bottom padding row.
    assert!(rows[4].text.trim().is_empty());
}

#[test]
fn ecg_indicator_freezes_when_agent_not_running() {
    let a = ecg_indicator(10, Some("coder"), true, false);
    let b = ecg_indicator(100, Some("coder"), false, false);
    assert_eq!(a, "▁▁▁▁▁▁");
    assert_eq!(b, "▁▁▁▁▁▁");
}

#[test]
fn agent_messages_use_stable_badge_header() {
    let mut state = test_state();
    state.agents.agents.push(AgentLane {
        heartbeat_age_secs: 1,
        queue_len: 1,
        last_message: "active".into(),
        ..make_lane(
            "coder",
            "Coder",
            "Lane B",
            AgentLaneKind::Mock,
            AgentStatus::Running,
        )
    });
    let msg = AgentMessage {
        at: "10:00:00".into(),
        channel: AgentChannel::Agent,
        agent_id: Some("coder".into()),
        mission_id: None,
        text: "working".into(),
        prompt_msg_idx: None,
        turn: None,
        kind: None,
    };
    state.agents.messages.push(msg.clone());
    state.metrics.frame_count = 3;
    let first_rows = format_message_rows(
        &state,
        None,
        state.agents.messages.last().expect("reply"),
        80,
    );
    state.metrics.frame_count = 30;
    let second_rows = format_message_rows(
        &state,
        None,
        state.agents.messages.last().expect("reply"),
        80,
    );
    // Combined callout row with badge inline (no separate header).
    assert!(first_rows[0].text.contains("[Coder]"));
    assert!(second_rows[0].text.contains("[Coder]"));
    assert!(first_rows[0].text.contains("done (see ARTIFACTS)"));
    assert!(second_rows[0].text.contains("done (see ARTIFACTS)"));
    assert_eq!(UnicodeWidthStr::width(first_rows[0].text.as_str()), 80);
    assert_eq!(UnicodeWidthStr::width(second_rows[0].text.as_str()), 80);
    assert!(matches!(first_rows[0].kind, ThreadRowKind::ArtifactLink));
    assert!(matches!(second_rows[0].kind, ThreadRowKind::ArtifactLink));
}

#[test]
fn clone_identity_badge_uses_compact_label() {
    let mut state = test_state();
    state.agents.agents.push(AgentLane {
        queue_len: 1,
        current_mission: Some("mis-001".into()),
        ..make_lane(
            "planner#swarm-mis-001-clone-01",
            "Planner (clone 01)",
            "Lane A",
            AgentLaneKind::Mock,
            AgentStatus::Running,
        )
    });

    let id = "planner#swarm-mis-001-clone-01";
    let name = crate::swarm::clone_callsign(id).unwrap();
    assert_eq!(
        super::agent_identity_badge(&state, id),
        format!("{name} · planner")
    );
}

#[test]
fn clone_roster_label_shows_the_same_name_and_model_after_the_lane_is_removed() {
    let agent = AgentLane {
        current_mission: Some("mis-001".into()),
        ..make_lane(
            "planner#mp-pane-01#swarm-mis-001-clone-89",
            "Planner (clone 01)",
            "Lane A",
            AgentLaneKind::Mock,
            AgentStatus::Idle,
        )
    };

    let name = crate::swarm::clone_callsign(&agent.id).unwrap();
    let badge = format!("{name} · planner");
    assert_eq!(super::agent_roster_label(&agent), badge);
    let state = active_chat_swarm();
    let mut reply = chat_reply("Results");
    reply.agent_id = Some(agent.id.clone());
    reply.mission_id = agent.current_mission.clone();
    reply.turn.as_mut().unwrap().team_update = Some("Checking progress".into());
    let rows = super::finished::rows(&state, &reply, 80, Some(0));
    assert!(rows[0].text.contains(&badge));
    assert!(rows.iter().any(|row| matches!(&row.kind, ThreadRowKind::Progress { speaker, .. } if speaker.as_ref() == badge)));
    reply.kind = Some("synth".into());
    let rows = super::finished::rows(&state, &reply, 80, Some(0));
    assert!(rows[0].text.contains(&format!("Team summary · {badge}")));
    assert_eq!(reply.agent_id.as_deref(), Some(agent.id.as_str()));
}

#[test]
fn breather_rows_show_clone_source_model_name() {
    let mut state = test_state();
    state.agents.messages.clear();
    state.agents.missions.clear();
    state.agents.agents.clear();
    state.agents.active_turns.clear();

    let clone_id = "gpt-5.4#swarm-mis-001-clone-01";
    state.agents.missions.push(MissionRecord {
        id: "mis-001".into(),
        title: "Swarm: clone demo".into(),
        phase: MissionPhase::Execute,
        swarm: true,
        assigned_agents: vec![clone_id.into()],
        status: "EXEC".into(),
        updated_at: "t+0".into(),
    });
    state.agents.selected_mission = Some("mis-001".into());
    state.agents.mission_selected = 0;
    state.agents.selected_agent = Some(clone_id.into());

    state.agents.agents.push(AgentLane {
        queue_len: 1,
        current_mission: Some("mis-001".into()),
        last_message: "active".into(),
        ..make_lane(
            clone_id,
            "GPT-5.4 (clone 01)",
            "Codex",
            AgentLaneKind::Codex,
            AgentStatus::Running,
        )
    });

    let now = Instant::now();
    state.agents.active_turns.insert(
        clone_id.into(),
        nit_core::state::AgentTurnState {
            progress: None,
            started_at: now,
            last_heartbeat_at: now,
            last_output_at: now,
            stage: Some("starting".into()),
        },
    );

    state.agents.messages.push(AgentMessage {
        at: "10:00:01".into(),
        channel: AgentChannel::Agent,
        agent_id: None,
        mission_id: Some("mis-001".into()),
        text: "do the work".into(),
        prompt_msg_idx: None,
        turn: None,
        kind: None,
    });

    let rows = thread_rows(&state, None, 120, true);
    let name = crate::swarm::clone_callsign(clone_id).unwrap();
    assert!(rows
        .iter()
        .any(|row| row.text.contains(&format!("{name} · gpt-5.4"))));
    assert!(!rows
        .iter()
        .any(|row| row.text.contains("gpt-5.4#swarm-mis-001-clone-01")));
}

#[test]
fn agent_badge_shown_when_single_agent_context_selected() {
    let mut state = test_state();
    state.agents.selected_mission = None;
    state.agents.selected_agent = Some("coder".into());
    state.agents.agents.push(AgentLane {
        heartbeat_age_secs: 1,
        last_message: "idle".into(),
        ..make_lane(
            "coder",
            "Coder",
            "Lane B",
            AgentLaneKind::Mock,
            AgentStatus::Idle,
        )
    });
    let msg = AgentMessage {
        at: "10:00:00".into(),
        channel: AgentChannel::Agent,
        agent_id: Some("coder".into()),
        mission_id: None,
        text: "hello".into(),
        prompt_msg_idx: None,
        turn: None,
        kind: None,
    };
    state.agents.messages.push(msg.clone());
    let rows = format_message_rows(
        &state,
        None,
        state.agents.messages.last().expect("reply"),
        120,
    );
    // Combined callout with badge and status.
    assert!(rows[0].text.contains("[Coder]"));
    assert!(rows[0].text.contains("done (see ARTIFACTS)"));
    assert_eq!(UnicodeWidthStr::width(rows[0].text.as_str()), 120);
    assert!(matches!(rows[0].kind, ThreadRowKind::ArtifactLink));
    assert!(!rows.iter().any(|row| row.text.contains("hello")));
}

#[test]
fn artifact_message_index_for_line_maps_transcript_artifact_row() {
    let mut state = test_state();
    state.agents.selected_agent = Some("coder".into());
    state.agents.agents.push(make_lane(
        "coder",
        "Coder",
        "Lane B",
        AgentLaneKind::Mock,
        AgentStatus::Idle,
    ));
    state.agents.messages.push(AgentMessage {
        at: "10:00:00".into(),
        channel: AgentChannel::Agent,
        agent_id: Some("coder".into()),
        mission_id: None,
        text: "hello".into(),
        prompt_msg_idx: None,
        turn: None,
        kind: None,
    });

    // ArtifactLink is now the first row (combined callout).
    assert_eq!(artifact_message_index_for_line(&state, 120, 0), Some(0));
    assert_eq!(artifact_message_index_for_line(&state, 120, 1), None);
}

#[test]
fn swarm_planning_message_stays_plain_done_when_no_artifact_exists() {
    let workspace = tempfile::tempdir().unwrap();
    let mut state = AppState::new(
        workspace.path().to_path_buf(),
        Buffer::empty("editor", None),
        Buffer::empty("notes", None),
    );
    state.agents.messages.clear();
    state.agents.missions.clear();
    state.agents.agents.clear();
    state.agents.agents.push(make_lane(
        "planner",
        "Planner",
        "Codex",
        AgentLaneKind::Codex,
        AgentStatus::Idle,
    ));

    let mut swarm = SwarmRuntime::default();
    let (mission_id, _dispatches) = swarm
        .start(
            &mut state,
            "planner".into(),
            vec!["planner".into()],
            SwarmSize::Count(2),
            Some("parallel".into()),
            None,
            "root".into(),
        )
        .expect("swarm start");
    let clone_id = format!("planner#swarm-{mission_id}-clone-01");
    let planner_message = format!(
        r#"
```json
{{
  "version": 2,
  "template": "parallel",
  "tasks": [
{{ "id": "t1", "agent_id": "{clone_id}", "title": "T1", "prompt": "DONE t1" }}
  ]
}}
```
"#
    );
    let planner_event = AgentBusEvent::TurnCompleted {
        agent_id: "planner".into(),
        mission_id: Some(mission_id.clone()),
        thread_id: None,
        token_count: None,
        message: planner_message,
    };
    planner_event.apply(&mut state);
    let _ = swarm.handle_event_outcome(&mut state, &planner_event);
    let planner_message = state
        .agents
        .messages
        .iter()
        .find(|message| message.agent_id.as_deref() == Some("planner"))
        .expect("planner message");
    let rows = format_message_rows(&state, Some(&swarm), planner_message, 120);

    // Planner messages now also show the artifact link.
    assert!(rows[0].text.contains("done (see ARTIFACTS)"));
    assert!(matches!(rows[0].kind, ThreadRowKind::ArtifactLink));
}

#[test]
fn swarm_report_message_renders_artifact_link() {
    let workspace = tempfile::tempdir().unwrap();
    let mut state = AppState::new(
        workspace.path().to_path_buf(),
        Buffer::empty("editor", None),
        Buffer::empty("notes", None),
    );
    state.agents.messages.clear();
    state.agents.missions.clear();
    state.agents.agents.clear();
    state.agents.agents.push(make_lane(
        "planner",
        "Planner",
        "Codex",
        AgentLaneKind::Codex,
        AgentStatus::Idle,
    ));

    let mut swarm = SwarmRuntime::default();
    let (mission_id, _dispatches) = swarm
        .start(
            &mut state,
            "planner".into(),
            vec!["planner".into()],
            SwarmSize::Count(2),
            Some("parallel".into()),
            None,
            "root".into(),
        )
        .expect("swarm start");
    let clone_id = format!("planner#swarm-{mission_id}-clone-01");
    let planner_message = format!(
        r#"
```json
{{
  "version": 2,
  "template": "parallel",
  "tasks": [
{{ "id": "t1", "agent_id": "{clone_id}", "title": "T1", "prompt": "DONE t1" }}
  ]
}}
```
"#
    );
    let planner_event = AgentBusEvent::TurnCompleted {
        agent_id: "planner".into(),
        mission_id: Some(mission_id.clone()),
        thread_id: None,
        token_count: None,
        message: planner_message,
    };
    planner_event.apply(&mut state);
    let _ = swarm.handle_event_outcome(&mut state, &planner_event);

    let clone_event = AgentBusEvent::TurnCompleted {
        agent_id: clone_id.clone(),
        mission_id: Some(mission_id.clone()),
        thread_id: Some("thr-clone".into()),
        token_count: None,
        message: "clone output".into(),
    };
    clone_event.apply(&mut state);
    let _ = swarm.handle_event_outcome(&mut state, &clone_event);

    let verify_event = AgentBusEvent::TurnCompleted {
        agent_id: clone_id,
        mission_id: Some(mission_id.clone()),
        thread_id: Some("thr-verify".into()),
        token_count: None,
        message: "verify output".into(),
    };
    verify_event.apply(&mut state);
    let _ = swarm.handle_event_outcome(&mut state, &verify_event);

    let report_event = AgentBusEvent::TurnCompleted {
        agent_id: "planner".into(),
        mission_id: Some(mission_id),
        thread_id: None,
        token_count: None,
        message: "# Final Report\n\nShip it.\n".into(),
    };
    report_event.apply(&mut state);
    let _ = swarm.handle_event_outcome(&mut state, &report_event);
    let rows = format_message_rows(
        &state,
        Some(&swarm),
        state.agents.messages.last().expect("report message"),
        120,
    );

    // Combined callout: "↳ [Planner] done (see ARTIFACTS)"
    assert!(rows[0].text.contains("done (see ARTIFACTS)"));
    assert_eq!(UnicodeWidthStr::width(rows[0].text.as_str()), 120);
    assert!(matches!(rows[0].kind, ThreadRowKind::ArtifactLink));
}

#[test]
fn agent_header_includes_truncated_role_badge() {
    let mut state = test_state();
    state.agents.selected_agent = Some("planner".into());
    state.agents.agents.push(AgentLane {
        heartbeat_age_secs: 1,
        last_message: "active".into(),
        ..make_lane(
            "reviewer",
            "UltraLongReviewerRoleName",
            "Lane C",
            AgentLaneKind::Mock,
            AgentStatus::Running,
        )
    });
    let msg = AgentMessage {
        at: "10:00:00".into(),
        channel: AgentChannel::Agent,
        agent_id: Some("reviewer".into()),
        mission_id: None,
        text: "ok".into(),
        prompt_msg_idx: None,
        turn: None,
        kind: None,
    };
    let row = format_message_rows(&state, None, &msg, 120)
        .into_iter()
        .find(|row| !row.text.trim().is_empty())
        .expect("row");
    assert!(row.text.contains("[UltraLongRe…/reviewer]"));
}

#[test]
fn agent_ecg_renders_in_accent_color_and_text_is_cyan_theme() {
    let theme = Theme::default();
    let rows = [ThreadRow {
        text: "▁▁▁▁▁▁ hello".to_string(),
        kind: ThreadRowKind::Agent,
    }];
    let lines = thread_lines(rows.iter(), &theme);
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].spans[0].style.fg, Some(theme.accent));
    assert_eq!(lines[0].spans[1].style.fg, Some(theme.title));
}

#[test]
fn agent_badge_renders_in_warning_color() {
    let theme = Theme::default();
    let rows = [ThreadRow {
        text: "[Coder] hello".to_string(),
        kind: ThreadRowKind::Agent,
    }];
    let lines = thread_lines(rows.iter(), &theme);
    let badge_span = lines[0]
        .spans
        .iter()
        .find(|span| span.content.as_ref() == "[Coder]")
        .expect("badge span");
    assert_eq!(badge_span.style.fg, Some(theme.warning));
    assert!(badge_span.style.add_modifier.contains(Modifier::BOLD));
}

#[test]
fn inline_command_style_is_light_gray_not_accent() {
    let theme = Theme::default();
    let rows = [ThreadRow {
        text: "  try `git status`".to_string(),
        kind: ThreadRowKind::Agent,
    }];
    let lines = thread_lines(rows.iter(), &theme);
    let code_span = lines[0]
        .spans
        .iter()
        .find(|span| span.content.as_ref() == "git status")
        .expect("expected inline code span");
    assert_eq!(code_span.style.fg, Some(theme.hl.operator));
    assert_ne!(code_span.style.fg, Some(theme.accent));
}

#[test]
fn inline_number_style_uses_accent() {
    let theme = Theme::default();
    let rows = [ThreadRow {
        text: "  ctx=`600`".to_string(),
        kind: ThreadRowKind::Agent,
    }];
    let lines = thread_lines(rows.iter(), &theme);
    let num_span = lines[0]
        .spans
        .iter()
        .find(|span| span.content.as_ref() == "600")
        .expect("expected numeric inline code span");
    assert_eq!(num_span.style.fg, Some(theme.accent));
}

#[test]
fn plain_text_paths_commands_and_numbers_are_highlighted() {
    let theme = Theme::default();
    let rows = [ThreadRow {
        text: "  see crates/nit-tui/src/widgets/agent_ops_view.rs:906; run cargo; wait 600s"
            .to_string(),
        kind: ThreadRowKind::Agent,
    }];
    let lines = thread_lines(rows.iter(), &theme);
    let line = &lines[0];

    let path_span = line
        .spans
        .iter()
        .find(|span| {
            span.content
                .as_ref()
                .contains("crates/nit-tui/src/widgets/agent_ops_view.rs:906")
        })
        .expect("expected path span");
    assert_eq!(path_span.style.fg, Some(theme.hl.link));
    assert!(path_span.style.add_modifier.contains(Modifier::UNDERLINED));

    let cargo_span = line
        .spans
        .iter()
        .find(|span| span.content.as_ref() == "cargo")
        .expect("expected command span");
    assert_eq!(cargo_span.style.fg, Some(theme.hl.operator));

    let num_span = line
        .spans
        .iter()
        .find(|span| span.content.as_ref() == "600s")
        .expect("expected number span");
    assert_eq!(num_span.style.fg, Some(theme.accent));
}

#[test]
fn verify_result_outcome_is_color_coded() {
    let theme = Theme::default();
    let rows = [
        ThreadRow {
            text: "  VERIFY result: FAIL".to_string(),
            kind: ThreadRowKind::Agent,
        },
        ThreadRow {
            text: "  VERIFY result: SUCCESS".to_string(),
            kind: ThreadRowKind::Agent,
        },
        ThreadRow {
            text: "  VERIFY result: ERROR".to_string(),
            kind: ThreadRowKind::Agent,
        },
    ];
    let lines = thread_lines(rows.iter(), &theme);
    assert_eq!(lines.len(), 3);

    let fail_span = lines[0]
        .spans
        .iter()
        .find(|span| span.content.as_ref() == "FAIL")
        .expect("expected FAIL span");
    assert_eq!(fail_span.style.fg, Some(theme.error));

    let success_span = lines[1]
        .spans
        .iter()
        .find(|span| span.content.as_ref() == "SUCCESS")
        .expect("expected SUCCESS span");
    assert_eq!(success_span.style.fg, Some(theme.success));

    let other_span = lines[2]
        .spans
        .iter()
        .find(|span| span.content.as_ref() == "ERROR")
        .expect("expected ERROR span");
    assert_eq!(other_span.style.fg, Some(theme.warning));
}

#[test]
fn thread_rows_keep_chronological_order() {
    let mut state = test_state();
    state.agents.selected_mission = None;
    state.agents.selected_agent = None;
    state.agents.messages.clear();
    state.agents.messages.push(AgentMessage {
        at: "10:00:00".into(),
        channel: AgentChannel::Agent,
        agent_id: Some("planner".into()),
        mission_id: None,
        text: "older message".into(),
        prompt_msg_idx: None,
        turn: None,
        kind: None,
    });
    state.agents.messages.push(AgentMessage {
        at: "10:00:01".into(),
        channel: AgentChannel::Agent,
        agent_id: Some("coder".into()),
        mission_id: None,
        text: "newest message".into(),
        prompt_msg_idx: None,
        turn: None,
        kind: None,
    });

    let rows = thread_rows(&state, None, 100, true);
    assert!(!rows.is_empty());
    let flattened = rows
        .iter()
        .map(|row| row.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let newer_pos = flattened.find("[coder]").expect("newer badge present");
    let older_pos = flattened.find("[planner]").expect("older badge present");
    assert!(newer_pos > older_pos);
}

#[test]
fn breather_row_renders_below_user_prompt_when_agent_running() {
    let mut state = test_state();
    state.agents.selected_mission = None;
    state.agents.selected_agent = Some("planner".into());
    state.agents.messages.clear();
    state.agents.agents.clear();
    state.agents.agents.push(AgentLane {
        queue_len: 1,
        last_message: "active".into(),
        ..make_lane(
            "planner",
            "Planner",
            "Lane A",
            AgentLaneKind::Mock,
            AgentStatus::Running,
        )
    });
    let now = Instant::now();
    state.agents.active_turns.insert(
        "planner".into(),
        nit_core::state::AgentTurnState {
            progress: None,
            started_at: now,
            last_heartbeat_at: now,
            last_output_at: now,
            stage: Some("starting".into()),
        },
    );
    state.agents.messages.push(AgentMessage {
        at: "10:00:02".into(),
        channel: AgentChannel::Agent,
        agent_id: None,
        mission_id: None,
        text: "please plan".into(),
        prompt_msg_idx: None,
        turn: None,
        kind: None,
    });

    let rows = thread_rows(&state, None, 100, true);
    let breather_idx = rows
        .iter()
        .position(|row| matches!(row.kind, ThreadRowKind::Breather))
        .expect("breather row");
    let breather = rows.get(breather_idx).expect("breather row");
    assert!(matches!(breather.kind, ThreadRowKind::Breather));
    assert!(breather.text.contains("Working ..."));
    assert!(!breather.text.contains("Planner"));
}

#[test]
fn breather_row_hidden_when_latest_message_is_agent() {
    let mut state = test_state();
    state.agents.selected_mission = None;
    state.agents.selected_agent = Some("planner".into());
    state.agents.messages.clear();
    state.agents.agents.clear();
    state.agents.agents.push(AgentLane {
        queue_len: 1,
        last_message: "active".into(),
        ..make_lane(
            "planner",
            "Planner",
            "Lane A",
            AgentLaneKind::Mock,
            AgentStatus::Idle,
        )
    });
    state.agents.messages.push(AgentMessage {
        at: "10:00:01".into(),
        channel: AgentChannel::Agent,
        agent_id: None,
        mission_id: None,
        text: "please plan".into(),
        prompt_msg_idx: None,
        turn: None,
        kind: None,
    });
    state.agents.messages.push(AgentMessage {
        at: "10:00:02".into(),
        channel: AgentChannel::Agent,
        agent_id: Some("planner".into()),
        mission_id: None,
        text: "on it".into(),
        prompt_msg_idx: None,
        turn: None,
        kind: None,
    });

    let rows = thread_rows(&state, None, 100, true);
    assert!(!rows
        .iter()
        .any(|row| matches!(row.kind, ThreadRowKind::Breather)));
}

#[test]
fn breather_rows_include_multiple_running_agents() {
    let mut state = test_state();
    state.agents.selected_mission = None;
    state.agents.selected_agent = Some("planner".into());
    state.agents.messages.clear();
    state.agents.agents.clear();
    state.agents.agents.push(AgentLane {
        queue_len: 1,
        last_message: "active".into(),
        ..make_lane(
            "planner",
            "Planner",
            "Lane A",
            AgentLaneKind::Mock,
            AgentStatus::Running,
        )
    });
    state.agents.agents.push(AgentLane {
        queue_len: 1,
        last_message: "active".into(),
        ..make_lane(
            "coder",
            "Coder",
            "Lane B",
            AgentLaneKind::Mock,
            AgentStatus::Running,
        )
    });

    let now = Instant::now();
    state.agents.active_turns.insert(
        "planner".into(),
        nit_core::state::AgentTurnState {
            progress: None,
            started_at: now,
            last_heartbeat_at: now,
            last_output_at: now,
            stage: Some("starting".into()),
        },
    );
    state.agents.active_turns.insert(
        "coder".into(),
        nit_core::state::AgentTurnState {
            progress: None,
            started_at: now,
            last_heartbeat_at: now,
            last_output_at: now,
            stage: Some("tools/call(codex)".into()),
        },
    );

    state.agents.messages.push(AgentMessage {
        at: "10:00:02".into(),
        channel: AgentChannel::Agent,
        agent_id: None,
        mission_id: None,
        text: "do the work".into(),
        prompt_msg_idx: None,
        turn: None,
        kind: None,
    });

    let rows = thread_rows(&state, None, 120, true);
    let flattened = rows.iter().map(|row| row.text.as_str()).collect::<Vec<_>>();
    assert!(flattened.iter().any(|line| line.contains("Working ...")));
    assert!(flattened.iter().any(|line| line.contains("Planner")));
    assert!(flattened.iter().any(|line| line.contains("Coder")));
    assert!(flattened
        .iter()
        .any(|line| line.contains("Starting session")));
}

#[test]
fn breather_rows_hide_stage_column_and_show_stage_subrow() {
    let mut state = test_state();
    state.debug = true;
    state.agents.selected_mission = None;
    state.agents.selected_agent = Some("planner".into());
    state.agents.messages.clear();
    state.agents.agents.clear();
    state.agents.agents.push(AgentLane {
        queue_len: 1,
        last_message: "active".into(),
        ..make_lane(
            "planner",
            "Planner",
            "Lane A",
            AgentLaneKind::Codex,
            AgentStatus::Running,
        )
    });

    let now = Instant::now();
    state.agents.active_turns.insert(
        "planner".into(),
        nit_core::state::AgentTurnState {
            progress: None,
            started_at: now,
            last_heartbeat_at: now,
            last_output_at: now,
            stage: Some("starting".into()),
        },
    );
    state
        .agents
        .codex_default_reasoning_effort
        .insert("planner".into(), "high".into());

    state.agents.messages.push(AgentMessage {
        at: "10:00:02".into(),
        channel: AgentChannel::Agent,
        agent_id: None,
        mission_id: None,
        text: "do the work".into(),
        prompt_msg_idx: None,
        turn: None,
        kind: None,
    });

    let rows = thread_rows(&state, None, 120, true);
    let flattened = rows.iter().map(|row| row.text.as_str()).collect::<Vec<_>>();
    assert!(flattened
        .iter()
        .any(|line| line.contains("AGENT") && line.contains("ELAP")));
    assert!(!flattened.iter().any(|line| line.contains("STAGE")));
    assert!(!flattened.iter().any(|line| line.contains("SIZE")));
    assert!(flattened.iter().any(|line| line.contains("↳ starting")));
}

#[test]
fn breather_rows_show_when_prompt_queued_but_not_yet_started() {
    let mut state = test_state();
    state.agents.selected_mission = None;
    state.agents.selected_agent = Some("planner".into());
    state.agents.messages.clear();
    state.agents.agents.clear();
    state.agents.agents.push(AgentLane {
        queue_len: 1,
        last_message: "queued".into(),
        ..make_lane(
            "planner",
            "Planner",
            "Lane A",
            AgentLaneKind::Mock,
            AgentStatus::Waiting,
        )
    });
    state.agents.queued_codex_turns.push_back(QueuedCodexTurn {
        session: Default::default(),
        auto: None,
        operator_workspace: None,
        agent_id: "planner".into(),
        mission_id: None,
        prompt: "do the thing".into(),
        prompt_msg_idx: None,
    });
    state.agents.messages.push(AgentMessage {
        at: "10:00:01".into(),
        channel: AgentChannel::Agent,
        agent_id: Some("planner".into()),
        mission_id: None,
        text: "finished previous turn".into(),
        prompt_msg_idx: None,
        turn: None,
        kind: None,
    });

    let rows = thread_rows(&state, None, 120, true);
    let flattened = rows.iter().map(|row| row.text.as_str()).collect::<Vec<_>>();
    assert!(flattened.iter().any(|line| line.contains("Queued ...")));
    assert!(flattened.iter().any(|line| line.contains("Queued")));
}

#[test]
fn breather_rows_suppress_turn_metrics_when_queued_in_wide_layout() {
    let mut state = test_state();
    state.debug = true;
    state.agents.selected_mission = None;
    state.agents.selected_agent = Some("planner".into());
    state.agents.messages.clear();
    state.agents.agents.clear();
    state.agents.agents.push(AgentLane {
        queue_len: 1,
        last_message: "queued".into(),
        ..make_lane(
            "planner",
            "Planner",
            "Lane A",
            AgentLaneKind::Mock,
            AgentStatus::Waiting,
        )
    });
    let now = Instant::now();
    state.agents.active_turns.insert(
        "planner".into(),
        nit_core::state::AgentTurnState {
            progress: None,
            started_at: now,
            last_heartbeat_at: now,
            last_output_at: now,
            stage: Some("queued".into()),
        },
    );

    let rows = thread_rows(&state, None, 120, true);
    let flattened = rows.iter().map(|row| row.text.as_str()).collect::<Vec<_>>();
    assert!(flattened.iter().any(|line| line.contains("Queued")));
    let roster_line = flattened
        .iter()
        .find(|line| line.contains("Planner"))
        .expect("missing queued roster row");
    assert_eq!(roster_line.matches("--").count(), 3);
}

#[test]
fn breather_rows_suppress_turn_metrics_when_queued_in_narrow_layout() {
    let mut state = test_state();
    state.debug = true;
    state.agents.selected_mission = None;
    state.agents.selected_agent = Some("a".into());
    state.agents.messages.clear();
    state.agents.agents.clear();
    state.agents.agents.push(AgentLane {
        queue_len: 1,
        last_message: "queued".into(),
        ..make_lane("a", "", "Lane A", AgentLaneKind::Mock, AgentStatus::Waiting)
    });
    state.agents.queued_codex_turns.push_back(QueuedCodexTurn {
        session: Default::default(),
        auto: None,
        operator_workspace: None,
        agent_id: "a".into(),
        mission_id: None,
        prompt: "do the thing".into(),
        prompt_msg_idx: None,
    });
    let now = Instant::now();
    state.agents.active_turns.insert(
        "a".into(),
        nit_core::state::AgentTurnState {
            progress: None,
            started_at: now,
            last_heartbeat_at: now,
            last_output_at: now,
            stage: Some("queued".into()),
        },
    );
    state.agents.messages.push(AgentMessage {
        at: "10:00:01".into(),
        channel: AgentChannel::Agent,
        agent_id: Some("a".into()),
        mission_id: None,
        text: "finished previous turn".into(),
        prompt_msg_idx: None,
        turn: None,
        kind: None,
    });

    let rows = thread_rows(&state, None, 23, true);
    let flattened = rows.iter().map(|row| row.text.as_str()).collect::<Vec<_>>();
    let roster_line = flattened
        .iter()
        .find(|line| line.trim_end().starts_with("a "))
        .expect("missing queued roster row");
    assert_eq!(
        roster_line.split_whitespace().collect::<Vec<_>>(),
        ["a", "--", "--"]
    );
}

#[test]
fn live_update_is_bounded_scoped_and_replaced_without_changing_history() {
    let mut state = test_state();
    state.agents.agents = vec![make_lane(
        "a",
        "",
        "A",
        AgentLaneKind::Codex,
        AgentStatus::Idle,
    )];
    let start = AgentBusEvent::TurnStarted {
        agent_id: "a".into(),
        mission_id: None,
        resume_thread_id: None,
    };
    let progress = |mission_id, message: &str| AgentBusEvent::TurnProgress {
        agent_id: "a".into(),
        mission_id,
        message: message.into(),
    };
    let updates = |state: &AppState, width| {
        super::breather::inline_breather_rows(state, &["a".into()], false, width, None)
            .into_iter()
            .filter(|r| matches!(r.kind, ThreadRowKind::Progress { .. }))
            .map(|r| r.text)
            .collect::<Vec<_>>()
    };
    start.apply(&mut state);
    let messages = state.agents.messages.len();
    progress(Some("other".into()), "other task").apply(&mut state);
    assert!(updates(&state, 80).is_empty());
    progress(None, "Checking\ncarriers\u{202e} now.").apply(&mut state);
    assert_eq!(updates(&state, 80), ["  │  Checking", "  ╰─ carriers now."]);
    let panel = super::breather::inline_breather_rows(&state, &["a".into()], false, 80, None);
    assert!(panel
        .iter()
        .any(|row| matches!(row.kind, ThreadRowKind::LiveTurn { .. }) && row.text.contains("●")));
    let note = format!("{}Refund the exact fuel.", "風 ".repeat(700));
    progress(None, &note).apply(&mut state);
    assert_eq!(
        state.agents.active_turns["a"].progress_for(None),
        Some(note.as_str())
    );
    for width in 15..95 {
        let lines = updates(&state, width);
        assert!(lines.len() > 2);
        let (stem, end) = if width >= 18 {
            ("  │  ", "  ╰─ ")
        } else {
            ("│ ", "╰ ")
        };
        assert!(lines.iter().all(|line| line.width() <= width));
        let body = lines
            .iter()
            .enumerate()
            .map(|(i, line)| {
                line.strip_prefix(if i + 1 == lines.len() { end } else { stem })
                    .unwrap()
            })
            .collect::<Vec<_>>()
            .join(" ");
        assert_eq!(body, note);
    }
    assert_eq!(messages, state.agents.messages.len());
    AgentBusEvent::TurnHeartbeat {
        agent_id: "a".into(),
        mission_id: Some("mp-pane-01-chat".into()),
    }
    .apply(&mut state);
    let pane_rows = |state: &AppState| {
        super::breather::inline_breather_rows(
            state,
            &["a".into()],
            false,
            80,
            Some("mp-pane-01-chat"),
        )
    };
    assert!(pane_rows(&state).iter().all(|row| !row.text.contains('風')));
    // A heartbeat from a different pane cannot take over this turn.
    assert!(!updates(&state, 80).is_empty());
    AgentBusEvent::TurnStarted {
        agent_id: "a".into(),
        mission_id: Some("mp-pane-01-chat".into()),
        resume_thread_id: None,
    }
    .apply(&mut state);
    assert!(updates(&state, 80).is_empty());
    progress(Some("mp-pane-01-chat".into()), "Checking this pane.").apply(&mut state);
    assert!(updates(&state, 80).is_empty());
    assert!(pane_rows(&state)
        .iter()
        .any(|r| r.text.contains("Checking this pane.")));
    state.agents.agents[0].current_mission = None;
    assert!(updates(&state, 80).is_empty());
    start.apply(&mut state);
    assert!(updates(&state, 80).is_empty());
}

#[test]
fn direct_activity_separates_watcher_and_turn_reports_without_moving_the_roster() {
    let mut state = test_state();
    state.debug = true;
    state.agents.agents = vec![make_lane(
        "a",
        "",
        "A",
        AgentLaneKind::Codex,
        AgentStatus::Idle,
    )];
    let render = |state: &AppState, width| {
        super::breather::inline_breather_rows(state, &["a".into()], false, width, None)
    };
    let start = AgentBusEvent::TurnStarted {
        agent_id: "a".into(),
        mission_id: None,
        resume_thread_id: None,
    };
    state.last_source_change_seen = Some(Instant::now() - std::time::Duration::from_secs(10));
    assert!(!render(&state, 80)
        .iter()
        .any(|r| r.text.contains("reported")));
    start.apply(&mut state);
    let before = render(&state, 80);
    assert!(before[1].text.contains("Watching workspace sources"));
    assert!(before[1].text.contains("No edits reported"));

    state.last_source_change_seen = Some(Instant::now());
    let seen = render(&state, 80);
    assert!(seen[1].text.contains("Workspace source change seen"));
    assert!(seen[1].text.contains("Agent reported 0 files"));
    let bottom = super::breather::breather_rows_for_user_prompt(
        &state,
        None,
        false,
        80,
        false,
        &Default::default(),
    );
    assert!(bottom[1].text.contains("Workspace source change seen"));
    assert_eq!(seen.len(), before.len());
    state
        .genome_turn_modified
        .get_mut("a")
        .unwrap()
        .insert("foo.rs".into());
    let updated = render(&state, 80);
    assert!(updated[1].text.contains("Agent edits reported in 1 file"));
    assert_eq!(updated.len(), before.len());
    assert_eq!(
        render(&state, 25)[1].text.trim_end(),
        "Disk change · 1 reported"
    );
    for width in 15..80 {
        let rows = render(&state, width);
        assert!(rows[1].text.width() <= width);
        assert_eq!(rows.len(), before.len());
    }
    state.agents.agents[0].current_mission = Some("elsewhere".into());
    state
        .agents
        .followup_workspaces
        .insert("elsewhere".into(), "other".into());
    assert!(!render(&state, 80)[1].text.contains("Workspace"));
    state.agents.active_turns.clear();
    assert!(!render(&state, 80)
        .iter()
        .any(|r| r.text.contains("reported")));
}

#[test]
fn writer_activity_counts_only_this_missions_reported_edits() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("Cargo.toml"), "[workspace]").unwrap();
    let mut state = test_state();
    state.debug = true;
    state.workspace_root = dir.path().into();
    state.agents.agents = vec![make_lane(
        "planner",
        "Planner",
        "Codex",
        AgentLaneKind::Codex,
        AgentStatus::Idle,
    )];
    let mut swarm = SwarmRuntime::default();
    let (mid, _) = swarm
        .start(
            &mut state,
            "planner".into(),
            vec!["planner".into()],
            SwarmSize::Count(2),
            Some("parallel".into()),
            None,
            "Implement the feature".into(),
        )
        .unwrap();
    state.agents.selected_mission = Some(mid.clone());
    let writer = format!("planner#swarm-{mid}-clone-01");
    let plan = AgentBusEvent::TurnCompleted {
        agent_id: "planner".into(),
        mission_id: Some(mid.clone()),
        thread_id: None,
        token_count: None,
        message: serde_json::json!({
            "version": 2, "template": "parallel",
            "tasks": [{ "id": "integrate", "agent_id": writer, "role": "integrate",
                "title": "Implement", "prompt": "Implement", "writes": true }]
        })
        .to_string(),
    };
    swarm.handle_event(&mut state, &plan);
    swarm.set_scope_files_for_test(&mid, vec!["planned.rs".into()]);
    let render = |state: &AppState, swarm: &SwarmRuntime, width| {
        super::breather::breather_rows_for_user_prompt(
            state,
            Some(swarm),
            false,
            width,
            false,
            &Default::default(),
        )
        .into_iter()
        .map(|row| row.text)
        .collect::<Vec<_>>()
        .join("\n")
    };
    assert!(!render(&state, &swarm, 80).contains("edits reported"));
    let start = AgentBusEvent::TurnStarted {
        agent_id: writer.clone(),
        mission_id: Some(mid.clone()),
        resume_thread_id: None,
    };
    start.apply(&mut state);
    swarm.handle_event(&mut state, &start);
    AgentBusEvent::TurnHeartbeat {
        agent_id: writer.clone(),
        mission_id: Some(mid.clone()),
    }
    .apply(&mut state);
    state
        .genome_mission_modified
        .entry("another".into())
        .or_default()
        .insert("other.rs".into());
    let initial = render(&state, &swarm, 80);
    assert!(initial.contains("No edits reported"), "{initial}");
    assert!(initial.contains("Gates: rust-ci"), "{initial}");
    state.debug = false;
    assert!(!render(&state, &swarm, 80).contains("rust-ci"));
    state.debug = true;
    for _ in 0..2 {
        AgentBusEvent::FileWrite {
            agent_id: writer.clone(),
            mission_id: Some(mid.clone()),
            path: dir.path().join("file.rs"),
        }
        .apply(&mut state);
    }
    let updated = render(&state, &swarm, 80);
    assert!(
        updated.contains("Mission edits reported in 1 file"),
        "{updated}"
    );
    assert_eq!(initial.lines().count(), updated.lines().count());
    assert!(render(&state, &swarm, 25).contains("Edit reports · 1 file"));
    state.last_source_change_seen = Some(Instant::now());
    let observed = render(&state, &swarm, 80);
    assert!(observed.contains("Workspace source change seen"));
    assert!(observed.contains("Mission edits reported in 1 file"));
    assert_eq!(observed.lines().count(), initial.lines().count());
    assert!(render(&state, &swarm, 25).contains("Disk change · 1 reported"));
}

#[test]
fn planning_lists_only_the_active_planner() {
    let mut state = test_state();
    state.agents.messages.clear();
    state.agents.missions.clear();
    state.agents.agents.clear();
    state.agents.active_turns.clear();

    state.agents.missions.push(MissionRecord {
        id: "mis-001".into(),
        title: "Swarm: demo".into(),
        phase: MissionPhase::Plan,
        swarm: true,
        assigned_agents: vec!["planner".into(), "coder".into()],
        status: "PLAN".into(),
        updated_at: "t+0".into(),
    });
    state.agents.selected_mission = Some("mis-001".into());
    state.agents.mission_selected = 0;
    state.agents.selected_agent = Some("planner".into());

    state.agents.agents.push(AgentLane {
        queue_len: 1,
        current_mission: Some("mis-001".into()),
        last_message: "active".into(),
        ..make_lane(
            "planner",
            "Planner",
            "Lane A",
            AgentLaneKind::Mock,
            AgentStatus::Running,
        )
    });
    state.agents.agents.push(AgentLane {
        current_mission: Some("mis-001".into()),
        last_message: "idle".into(),
        ..make_lane(
            "coder",
            "Coder",
            "Lane B",
            AgentLaneKind::Mock,
            AgentStatus::Idle,
        )
    });

    let now = Instant::now();
    state.agents.active_turns.insert(
        "planner".into(),
        nit_core::state::AgentTurnState {
            progress: None,
            started_at: now,
            last_heartbeat_at: now,
            last_output_at: now,
            stage: Some("starting".into()),
        },
    );

    state.agents.messages.push(AgentMessage {
        at: "10:00:02".into(),
        channel: AgentChannel::Agent,
        agent_id: None,
        mission_id: Some("mis-001".into()),
        text: "do the work".into(),
        prompt_msg_idx: None,
        turn: None,
        kind: None,
    });
    state.agents.messages.push(AgentMessage {
        at: "10:00:03".into(),
        channel: AgentChannel::Broadcast,
        agent_id: Some("swarm".into()),
        mission_id: Some("mis-001".into()),
        text: "Swarm template: lab | integrator: planner | verifier: coder | gates: rust-ci".into(),
        prompt_msg_idx: None,
        turn: None,
        kind: None,
    });

    let rows = thread_rows(&state, None, 120, true);
    let flattened = rows.iter().map(|row| row.text.as_str()).collect::<Vec<_>>();
    assert!(flattened.iter().any(|line| line.contains("Executing ...")));
    assert!(flattened.iter().any(|line| line.contains("Planner")));
    assert!(!flattened.iter().any(|line| line.contains("Coder")));
    assert!(!flattened.iter().any(|line| line.contains("Swarm pending")));
    assert!(!rows
        .iter()
        .any(|row| row.text.contains("rust-ci") || row.text.contains("Swarm · lab")));
    // Check configuration remains available in the debug view.
    state.debug = true;
    let rows = thread_rows(&state, None, 120, true);
    assert!(!rows.iter().any(|row| row.text.contains("Template:")));
    assert!(!rows.iter().any(|row| row.text.contains("Mission:")));
    assert!(!rows.iter().any(|row| row.text.contains("Integrator:")));
    assert!(!rows.iter().any(|row| row.text.contains("Verifier:")));
    assert!(!rows.iter().any(|row| row.text.contains("Status:")));
    assert!(!rows.iter().any(|row| row.text.contains("Notes:")));
    // Bullet markers (`• `) used by the old footer must not appear anywhere.
    assert!(!rows.iter().any(|row| row.text.contains("• ")));
    // Header and gates line are both present in the compact form. The
    // fixture's launch message has no explicit "mission:" field, so the
    // header collapses to "Swarm · <template>".
    assert!(rows.iter().any(|row| row.text.contains("Swarm · lab")));
    assert!(rows.iter().any(|row| row.text.contains("Gates: rust-ci")));
}

#[test]
fn breather_rows_show_done_when_swarm_idle_and_all_assigned_reported() {
    let mut state = test_state();
    state.agents.messages.clear();
    state.agents.missions.clear();
    state.agents.agents.clear();
    state.agents.active_turns.clear();
    state.agents.queued_codex_turns.clear();

    state.agents.missions.push(MissionRecord {
        id: "mis-001".into(),
        title: "Swarm: demo".into(),
        phase: MissionPhase::Plan,
        swarm: true,
        assigned_agents: vec!["planner".into(), "coder".into()],
        status: "PLAN".into(),
        updated_at: "t+0".into(),
    });
    state.agents.selected_mission = Some("mis-001".into());
    state.agents.mission_selected = 0;
    state.agents.selected_agent = Some("planner".into());

    state.agents.agents.push(AgentLane {
        current_mission: Some("mis-001".into()),
        last_message: "done".into(),
        ..make_lane(
            "planner",
            "Planner",
            "Lane A",
            AgentLaneKind::Mock,
            AgentStatus::Idle,
        )
    });
    state.agents.agents.push(AgentLane {
        current_mission: Some("mis-001".into()),
        last_message: "done".into(),
        ..make_lane(
            "coder",
            "Coder",
            "Lane B",
            AgentLaneKind::Mock,
            AgentStatus::Idle,
        )
    });

    state.agents.messages.push(AgentMessage {
        at: "10:00:01".into(),
        channel: AgentChannel::Agent,
        agent_id: Some("planner".into()),
        mission_id: Some("mis-001".into()),
        text: "planner output".into(),
        prompt_msg_idx: None,
        turn: None,
        kind: None,
    });
    state.agents.messages.push(AgentMessage {
        at: "10:00:02".into(),
        channel: AgentChannel::Agent,
        agent_id: Some("coder".into()),
        mission_id: Some("mis-001".into()),
        text: "coder output".into(),
        prompt_msg_idx: None,
        turn: None,
        kind: None,
    });
    state.agents.messages.push(AgentMessage {
        at: "10:00:03".into(),
        channel: AgentChannel::Broadcast,
        agent_id: Some("swarm".into()),
        mission_id: Some("mis-001".into()),
        text: "Swarm template: lab | integrator: planner | verifier: coder | gates: rust-ci".into(),
        prompt_msg_idx: None,
        turn: None,
        kind: None,
    });

    let rows = thread_rows(&state, None, 120, true);
    assert!(rows.iter().any(|row| {
        matches!(row.kind, ThreadRowKind::Breather) && row.text.contains("▁▁▁▁▁▁  Done")
    }));
    assert!(!rows.iter().any(|row| row.text.contains("Working ...")));
}

#[test]
fn cancelled_mission_never_lists_unused_workers_as_skipped() {
    let workspace = tempfile::tempdir().unwrap();
    let mut state = AppState::new(
        workspace.path().to_path_buf(),
        Buffer::empty("editor", None),
        Buffer::empty("notes", None),
    );
    state.agents.messages.clear();
    state.agents.missions.clear();
    state.agents.agents.clear();
    state.agents.agents.push(make_lane(
        "planner",
        "Planner",
        "Codex",
        AgentLaneKind::Codex,
        AgentStatus::Idle,
    ));

    let mut swarm = SwarmRuntime::default();
    let (mission_id, _dispatches) = swarm
        .start(
            &mut state,
            "planner".into(),
            vec!["planner".into()],
            SwarmSize::Count(3),
            Some("parallel".into()),
            None,
            "root".into(),
        )
        .expect("swarm start");

    // Only clone-01 emits a message. clone-02 was never dispatched.
    let clone_one = format!("planner#swarm-{mission_id}-clone-01");
    state.agents.messages.push(AgentMessage {
        at: "10:00:01".into(),
        channel: AgentChannel::Agent,
        agent_id: Some(clone_one.clone()),
        mission_id: Some(mission_id.clone()),
        text: "clone-01 output".into(),
        prompt_msg_idx: None,
        turn: None,
        kind: None,
    });

    // Move the run into `completed_runs` so `mission_is_complete` flips on.
    // Using abort here — the production "synth" path also lands in
    // `completed_runs`; the per-clone label logic doesn't care which.
    let _ = swarm.abort_mission(&mut state, &mission_id);

    state.agents.selected_mission = Some(mission_id.clone());
    state.agents.selected_agent = Some("planner".into());

    let rows = thread_rows(&state, Some(&swarm), 120, true);
    let flat = rows
        .iter()
        .map(|r| r.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        flat.contains("Aborted") && !flat.contains("Swarm skipped") && !flat.contains("clone-02"),
        "only the cancellation should be reported:\n{flat}"
    );
    assert!(
        !flat.contains("Swarm pending"),
        "no clone should still be 'Swarm pending' once the mission is in completed_runs:\n{flat}"
    );
}

#[test]
fn pane_breather_does_not_leak_active_turn_from_other_pane() {
    // Regression: in multipane, a running agent in pane A used to bleed
    // into pane B's chat-thread breather because
    // `breather_rows_for_user_prompt` always merged the
    // out-of-context "secondary" agents into the breather table.
    // `build_pane_thread_rows_with_breathers` now passes
    // `pane_isolate=true`, which drops secondary_ids — so pane B
    // (idle) should render no breather rows even though pane A is
    // mid-turn.
    let mut state = AppState::new(
        PathBuf::new(),
        Buffer::empty("editor", None),
        Buffer::empty("notes", None),
    );
    state.agents.messages.clear();
    state.agents.missions.clear();
    state.agents.agents.clear();

    let pane_a = "claude-opus-4-7#mp-pane-01";
    let pane_b = "claude-opus-4-7#mp-pane-02";
    state.agents.agents.push(make_lane(
        pane_a,
        "Claude (pane A)",
        "Claude",
        AgentLaneKind::Claude,
        AgentStatus::Running,
    ));
    state.agents.agents.push(make_lane(
        pane_b,
        "Claude (pane B)",
        "Claude",
        AgentLaneKind::Claude,
        AgentStatus::Idle,
    ));

    let now = Instant::now();
    state.agents.active_turns.insert(
        pane_a.into(),
        nit_core::state::AgentTurnState {
            progress: None,
            started_at: now,
            last_heartbeat_at: now,
            last_output_at: now,
            stage: Some("starting".into()),
        },
    );

    // Render pane B's chat thread (mimic the multipane render flow:
    // selected_agent / selected_mission aliased to pane B's values).
    state.agents.selected_agent = Some(pane_b.into());
    state.agents.selected_mission = None;

    let rows = build_pane_thread_rows_with_breathers(&state, None, Some(pane_b), None, 120, false);
    let flat = rows
        .iter()
        .map(|r| r.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !flat.contains(pane_a),
        "pane B must not show pane A's agent id in its breather table:\n{flat}"
    );
    assert!(
        !flat.contains("Working ..."),
        "pane B is idle — no 'Working ...' breather should render even when pane A is busy:\n{flat}"
    );
}

#[test]
fn chat_input_height_grows_with_text_but_stays_capped() {
    let mut state = test_state();
    state.agents.chat_input = (0..48).map(|i| format!("line-{i}\n")).collect::<String>();
    state.agents.chat_input_cursor = state.agents.chat_input.chars().count();
    let area = Rect {
        x: 0,
        y: 0,
        width: 90,
        height: 28,
    };
    let metrics = chat_input_scroll_metrics(area, &state).expect("chat metrics");
    assert!(metrics.visible_height >= 4);
    assert!(metrics.visible_height <= 12);
    assert!(metrics.visible_height < area.height as usize);
    assert!(metrics.max_scroll > 0);
}

#[test]
fn map_chat_input_click_to_cursor_index() {
    let mut state = test_state();
    state.agents.chat_input = "hello\nworld".into();
    state.agents.chat_input_cursor = 0;
    let area = Rect {
        x: 0,
        y: 0,
        width: 60,
        height: 16,
    };
    let input_area = chat_input_text_area(area, &state).expect("input area");

    let top = map_chat_input_point_to_cursor(
        area,
        &state,
        input_area.x.saturating_add(4),
        input_area.y,
        false,
    )
    .expect("cursor from top row");
    assert_eq!(top, 4);

    let second = map_chat_input_point_to_cursor(
        area,
        &state,
        input_area.x.saturating_add(2),
        input_area.y.saturating_add(1),
        false,
    )
    .expect("cursor from second row");
    assert_eq!(second, 8);
}

#[test]
fn user_bubble_rows_use_dim_prompt_bg_and_highlight_you_label() {
    let theme = Theme::default();
    let prompt_bg = user_prompt_bg(&theme);
    let rows = [
        ThreadRow {
            text: "  You      ".to_string(),
            kind: ThreadRowKind::User,
        },
        ThreadRow {
            text: "  hello    ".to_string(),
            kind: ThreadRowKind::User,
        },
    ];
    let lines = thread_lines(rows.iter(), &theme);

    assert!(lines[0]
        .spans
        .iter()
        .all(|span| span.style.bg == Some(prompt_bg)));
    assert!(lines[1]
        .spans
        .iter()
        .all(|span| span.style.bg == Some(prompt_bg)));
    assert!(
        lines[0]
            .spans
            .iter()
            .any(|span| span.content.as_ref().contains("You")
                && span.style.fg == Some(Color::Gray)
                && span.style.add_modifier.contains(Modifier::BOLD)),
        "expected 'You' label span to use gray + bold style"
    );
    assert!(
        lines[1]
            .spans
            .iter()
            .any(|span| span.content.as_ref().contains("hello")
                && span.style.fg == Some(Color::Gray)),
        "expected user prompt text to use gray foreground"
    );
}

#[test]
fn artifact_link_rows_use_user_prompt_bg() {
    let theme = Theme::default();
    let prompt_bg = user_prompt_bg(&theme);
    let rows = [ThreadRow {
        text: "done (see ARTIFACTS)    ".to_string(),
        kind: ThreadRowKind::ArtifactLink,
    }];
    let lines = thread_lines(rows.iter(), &theme);

    assert!(
        lines[0]
            .spans
            .iter()
            .filter(|span| span.content.as_ref() != "ARTIFACTS")
            .all(|span| span.style.bg == Some(prompt_bg)),
        "expected artifact link stripe to reuse the user prompt background"
    );
    assert!(
        lines[0]
            .spans
            .iter()
            .any(|span| span.content.as_ref() == "ARTIFACTS"
                && span.style.bg == Some(theme.title_focused)),
        "expected ARTIFACTS badge to keep its focused accent background"
    );
}

fn state_with_active_clones(clone_ids: &[&str]) -> AppState {
    state_with_active_clones_inner(clone_ids, None)
}

/// Same as `state_with_active_clones` but lets callers seed each clone's
/// `AgentTurnState.stage` so tests can exercise the turn-stage path of
/// `swarm_exec_label` (the agent's self-reported phase wins over the
/// swarm-task role).
#[allow(dead_code)]
fn state_with_active_clones_at_stage(clone_ids: &[&str], stage: &str) -> AppState {
    state_with_active_clones_inner(clone_ids, Some(stage.to_string()))
}

fn state_with_active_clones_inner(clone_ids: &[&str], stage: Option<String>) -> AppState {
    let mut state = test_state();
    state.agents.agents.clear();
    state.agents.active_turns.clear();
    let now = Instant::now();
    for id in clone_ids {
        state.agents.agents.push(make_lane(
            id,
            "(clone 02)",
            "swarm clone",
            AgentLaneKind::Mock,
            AgentStatus::Running,
        ));
        state.agents.active_turns.insert(
            (*id).into(),
            nit_core::state::AgentTurnState {
                progress: None,
                started_at: now,
                last_heartbeat_at: now,
                last_output_at: now,
                stage: stage.clone(),
            },
        );
    }
    state
}

#[test]
fn swarm_chat_separates_capacity_active_workers_queued_turns_and_tasks() {
    let dir = tempfile::tempdir().unwrap();
    let mut state = test_state();
    state.workspace_root = dir.path().into();
    state.center_tab = Some(nit_core::StationCenterTab::Chat);
    state.agents.agents = vec![make_lane(
        "planner",
        "Planner",
        "Codex",
        AgentLaneKind::Codex,
        AgentStatus::Idle,
    )];
    let mut runtime = SwarmRuntime::default();
    let (mid, _) = runtime
        .start(
            &mut state,
            "planner".into(),
            vec!["planner".into()],
            SwarmSize::Count(100),
            Some("parallel".into()),
            Some(crate::swarm::SwarmMissionKind::Research),
            "Compare eleven alternatives".into(),
        )
        .unwrap();
    let start = |id: &str| AgentBusEvent::TurnStarted {
        agent_id: id.into(),
        mission_id: Some(mid.clone()),
        resume_thread_id: None,
    };
    start("planner").apply(&mut state);
    // A follow-up can attach the planner turn directly to the user prompt.
    let index = state.agents.messages.len();
    state.agents.messages.push(AgentMessage {
        agent_id: None,
        mission_id: Some(mid.clone()),
        turn: None,
        ..chat_reply("Compare eleven alternatives")
    });
    state
        .agents
        .codex_turn_prompt_idx
        .insert("planner".into(), index);
    let planning = thread_rows(&state, Some(&runtime), 80, false);
    assert!(planning.iter().any(|r| r.text.contains("Planning")));
    assert!(planning.iter().any(|r| r
        .text
        .contains("Up to 100 agents incl. planner · 0 workers used · 0 active")));
    assert!(!planning.iter().any(|r| r.text.contains("Tasks")));

    let mut tasks = (1..=10)
        .map(|n| {
            serde_json::json!({
                "id": format!("study-{n}"), "role": "research",
                "agent_id": format!("planner#swarm-{mid}-clone-{n:02}"),
                "title": format!("Study {n}"), "prompt": format!("Study alternative {n}"),
                "writes": false
            })
        })
        .collect::<Vec<_>>();
    tasks.push(serde_json::json!({
        "id": "judge", "role": "judge", "agent_id": format!("planner#swarm-{mid}-clone-11"),
        "title": "Compare", "prompt": "Compare the results", "writes": false,
        "deps": (1..=10).map(|n| format!("study-{n}")).collect::<Vec<_>>(),
    }));
    let plan = AgentBusEvent::TurnCompleted {
        agent_id: "planner".into(),
        mission_id: Some(mid.clone()),
        thread_id: None,
        token_count: None,
        message: serde_json::json!({
            "version": 2, "template": "parallel", "tasks": tasks,
        })
        .to_string(),
    };
    plan.apply(&mut state);
    let dispatches = runtime.handle_event(&mut state, &plan);
    // The judge has an owner in the plan, but must wait for all ten studies.
    assert_eq!(dispatches.len(), 10);
    assert_eq!(runtime.dispatched_worker_count(&mid), 10);
    for dispatch in dispatches.iter().take(8) {
        let event = start(&dispatch.agent_id);
        event.apply(&mut state);
        runtime.handle_event(&mut state, &event);
    }
    // One lane has a provider slot pending, another waits in the app queue.
    state
        .agents
        .active_turns
        .get_mut(&dispatches[7].agent_id)
        .unwrap()
        .stage = Some("queued".into());
    for mission in [&mid[..], "other"] {
        state.agents.queued_codex_turns.push_back(QueuedCodexTurn {
            agent_id: dispatches[8].agent_id.clone(),
            mission_id: Some(mission.into()),
            session: Default::default(),
            auto: None,
            operator_workspace: None,
            prompt: "research".into(),
            prompt_msg_idx: None,
        });
    }
    for width in 1..=120 {
        let rows = super::breather::breather_rows_for_user_prompt(
            &state,
            Some(&runtime),
            false,
            width,
            false,
            &Default::default(),
        );
        let flat = rows
            .iter()
            .map(|r| r.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            rows.iter().all(|r| r.text.width() <= width),
            "{width}: {flat}"
        );
        if width >= 20 {
            for label in [
                "100",
                "10 workers used",
                "7 active",
                "2 queued turns",
                "Tasks 0/11 done",
            ] {
                assert!(flat.contains(label), "{width}: {flat}");
            }
        }
        if width >= 80 {
            assert!(
                flat.contains(
                    "Up to 100 agents incl. planner · 10 workers used · 7 active · 2 queued turns"
                ),
                "{flat}"
            );
        }
    }
    let partial = AgentBusEvent::TurnCompleted {
        agent_id: dispatches[0].agent_id.clone(),
        mission_id: Some(mid.clone()),
        thread_id: None,
        token_count: None,
        message: "Partial result without sign-off".into(),
    };
    partial.apply(&mut state);
    let retry = runtime.handle_event(&mut state, &partial);
    assert_eq!(retry[0].agent_id, dispatches[0].agent_id);
    assert_eq!(runtime.dispatched_worker_count(&mid), 10);
}

#[test]
fn live_roster_fits_pane_and_keeps_the_task_owner_and_signal_distinct() {
    let id = "読者-é#swarm-mis-001-clone-03";
    let name = crate::swarm::clone_callsign(id).unwrap();
    let idle = "unused#swarm-mis-001-clone-04";
    let mut state = state_with_active_clones_at_stage(&[id, idle], "Turn started");
    state.agents.active_turns.remove(idle);
    state.agents.messages.clear();
    state.agents.missions = vec![MissionRecord {
        id: "mis-001".into(),
        title: "Swarm: demo".into(),
        phase: MissionPhase::Plan,
        swarm: true,
        assigned_agents: vec![id.into(), idle.into()],
        status: "EXEC".into(),
        updated_at: "t+0".into(),
    }];
    state.agents.selected_mission = Some("mis-001".into());
    for lane in &mut state.agents.agents {
        lane.current_mission = Some("mis-001".into());
    }
    let runtime = test_runtime_with_running_tasks("mis-001", &[(id, "judge")]);
    let render = |state: &AppState, width| {
        super::breather::breather_rows_for_user_prompt(
            state,
            Some(&runtime),
            false,
            width,
            false,
            &Default::default(),
        )
    };
    for width in 1..=126 {
        let rows = render(&state, width);
        let flat = rows
            .iter()
            .map(|r| r.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            rows.iter().all(|r| r.text.width() <= width),
            "{width}: {flat:?}"
        );
        assert!(!flat.contains("unused") && !flat.contains("Turn started") && !flat.contains("--"));
        if width >= 20 {
            assert!(
                flat.contains("Tasks 0/1 done")
                    && flat.contains(&name)
                    && flat.contains("judge task"),
                "{width}: {flat}"
            );
        }
        if width >= 32 {
            assert!(
                flat.contains(&format!("●  {name} · 読者-é")),
                "{width}: {flat}"
            );
        }
        if width >= 50 {
            assert!(flat.contains("読者-é · judge task"), "{width}: {flat}");
        }
    }
    state
        .agents
        .active_turns
        .get_mut(id)
        .unwrap()
        .last_heartbeat_at -= std::time::Duration::from_secs(8);
    assert!(render(&state, 44).iter().any(|r| matches!(
        r.kind,
        ThreadRowKind::LiveTurn { warning: true, .. }
    ) && r.text.contains("No heartbeat")
        && r.text.contains(&name)));
    state.agents.active_turns.get_mut(id).unwrap().stage = Some("queued".into());
    assert!(render(&state, 44).iter().any(|r| r.text.contains("○")
        && r.text.contains("Queued")
        && !r.text.contains("heartbeat")));
}

#[test]
fn swarm_exec_label_uses_task_role_for_swarm_clones() {
    // Two swarm clones running propose tasks. Their lane `role` is the
    // generic "(clone NN)" placeholder, but the swarm DAG knows they're
    // proposers — the breather should reflect that.
    let clone_a = "claude-opus-4-7#swarm-mis-001-clone-02".to_string();
    let clone_b = "claude-opus-4-7#swarm-mis-001-clone-04".to_string();
    let state = state_with_active_clones(&[clone_a.as_str(), clone_b.as_str()]);
    let runtime = test_runtime_with_running_tasks(
        "mis-001",
        &[(clone_a.as_str(), "propose"), (clone_b.as_str(), "propose")],
    );

    let label = swarm_exec_label(&state, &[clone_a.clone(), clone_b.clone()], Some(&runtime));
    assert_eq!(label, "Proposing ...");
}

#[test]
fn swarm_exec_label_falls_back_to_executing_when_runtime_missing() {
    // Without a swarm runtime the lookup falls through to `agent.role` —
    // for swarm clones that's "(clone NN)" which doesn't match any keyword,
    // so the generic "Executing ..." label is correct.
    let clone_a = "claude-opus-4-7#swarm-mis-001-clone-02".to_string();
    let state = state_with_active_clones(&[clone_a.as_str()]);

    let label = swarm_exec_label(&state, &[clone_a.clone()], None);
    assert_eq!(label, "Executing ...");
}

#[test]
fn swarm_exec_label_picks_dominant_role_for_mixed_running_roles() {
    // Different running roles (e.g. propose + integrate) used to collapse
    // to the generic "Executing ..." fallback — uninformative when concrete
    // DAG roles are in flight. The dominant-role pass now picks the role
    // furthest along the swarm pipeline (integrate > propose), so the
    // breather surfaces the current frontier instead of the lowest common
    // denominator.
    let clone_a = "claude-opus-4-7#swarm-mis-001-clone-02".to_string();
    let clone_b = "claude-opus-4-7#swarm-mis-001-clone-03".to_string();
    let state = state_with_active_clones(&[clone_a.as_str(), clone_b.as_str()]);
    let runtime = test_runtime_with_running_tasks(
        "mis-001",
        &[
            (clone_a.as_str(), "propose"),
            (clone_b.as_str(), "integrate"),
        ],
    );

    let label = swarm_exec_label(&state, &[clone_a.clone(), clone_b.clone()], Some(&runtime));
    assert_eq!(label, "Integrating ...");
}

#[test]
fn swarm_exec_label_review_wins_over_integrate_when_mixed() {
    // Operator complaint that triggered this: a review clone running
    // alongside a tail of integrators showed "Executing ..." instead of
    // "Reviewing ...". The breather should surface the latest pipeline
    // stage with live work.
    let clone_a = "claude-opus-4-7#swarm-mis-001-clone-04".to_string();
    let clone_b = "claude-opus-4-7#swarm-mis-001-clone-05".to_string();
    let clone_review = "claude-opus-4-7#swarm-mis-001-clone-06".to_string();
    let state =
        state_with_active_clones(&[clone_a.as_str(), clone_b.as_str(), clone_review.as_str()]);
    let runtime = test_runtime_with_running_tasks(
        "mis-001",
        &[
            (clone_a.as_str(), "integrate"),
            (clone_b.as_str(), "integrate"),
            (clone_review.as_str(), "review"),
        ],
    );

    let label = swarm_exec_label(
        &state,
        &[clone_a.clone(), clone_b.clone(), clone_review.clone()],
        Some(&runtime),
    );
    assert_eq!(label, "Reviewing ...");
}

#[test]
fn swarm_exec_label_uses_researching_for_research_mission_with_mixed_roles() {
    // Research missions fan out across recon / design / propose / review
    // simultaneously; without the mission-kind shortcut the role-uniformity
    // test below would drop to "Executing ...". The mission_kind check makes
    // the breather say "Researching ..." for the whole run.
    use crate::swarm::{test_runtime_with_running_tasks_and_kind, SwarmMissionKind};
    let clone_recon = "claude-opus-4-7#swarm-mis-001-clone-02".to_string();
    let clone_design = "claude-opus-4-7#swarm-mis-001-clone-03".to_string();
    let state = state_with_active_clones(&[clone_recon.as_str(), clone_design.as_str()]);
    let runtime = test_runtime_with_running_tasks_and_kind(
        "mis-001",
        &[
            (clone_recon.as_str(), "recon"),
            (clone_design.as_str(), "design"),
        ],
        SwarmMissionKind::Research,
    );

    let label = swarm_exec_label(
        &state,
        &[clone_recon.clone(), clone_design.clone()],
        Some(&runtime),
    );
    assert_eq!(label, "Researching ...");
}

#[test]
fn swarm_exec_label_compound_role_uses_last_token_gerund() {
    // `computational-research` (and the legacy `computational research`
    // form) compound role names should label using only the trailing
    // activity verb — the qualifier is dropped so the breather reads
    // naturally ("Researching ..." instead of
    // "Computational-researching ..."). Operators who want the raw
    // role see it in the agent-ops DAG.
    //
    // Roles whose trailing token is an agent-noun ("genome-reviewer",
    // "*-or") would gerund to awkward strings ("Reviewering"), but
    // those roles only fire during the VERIFY phase which has its own
    // hard-coded "Verifying ..." label in `breather.rs` — they never
    // reach `swarm_exec_label`. No need to special-case them here.
    use crate::swarm::{test_runtime_with_running_tasks_and_kind, SwarmMissionKind};
    let clone_a = "claude-opus-4-7#swarm-mis-001-clone-02".to_string();
    let state = state_with_active_clones(&[clone_a.as_str()]);

    for (role, expected) in [
        ("computational-research", "Researching ..."),
        ("computational research", "Researching ..."),
        ("computational_research", "Researching ..."),
    ] {
        let runtime = test_runtime_with_running_tasks_and_kind(
            "mis-001",
            &[(clone_a.as_str(), role)],
            SwarmMissionKind::ComputationalResearch,
        );
        let label = swarm_exec_label(&state, &[clone_a.clone()], Some(&runtime));
        assert_eq!(
            label, expected,
            "role `{role}` did not produce the expected breather label"
        );
    }
}

#[test]
fn swarm_exec_label_screenshot_repro_research_with_integrator_only() {
    // End-to-end reproduction of the production screenshot: a `parallel`
    // research swarm with multiple clones registered, only clone-01
    // currently Running the `integrate` task. Other clones are idle (no
    // active turn). The breather must show "Integrating ..." — the
    // previous bug surfaced "Researching ..." because the mission-kind
    // shortcut fired before the role pass, and even after that fix the
    // turn-stage `?` was failing fast on idle clones.
    use crate::swarm::{test_runtime_with_running_tasks_and_kind, SwarmMissionKind};
    let clone_integrator = "claude-opus-4-7#swarm-mis-001-clone-01".to_string();
    let clone_idle_a = "claude-opus-4-7#swarm-mis-001-clone-02".to_string();
    let clone_idle_b = "claude-opus-4-7#swarm-mis-001-clone-03".to_string();
    let clone_idle_c = "claude-opus-4-7#swarm-mis-001-clone-04".to_string();
    // Only the integrator has an active turn.
    let state = state_with_active_clones(&[clone_integrator.as_str()]);
    let runtime = test_runtime_with_running_tasks_and_kind(
        "mis-001",
        &[(clone_integrator.as_str(), "integrate")],
        SwarmMissionKind::Research,
    );
    let ordered_ids = vec![
        clone_integrator.clone(),
        clone_idle_a,
        clone_idle_b,
        clone_idle_c,
    ];

    let label = swarm_exec_label(&state, &ordered_ids, Some(&runtime));
    assert_eq!(label, "Integrating ...");
}

#[test]
fn swarm_exec_label_uses_role_label_when_uniform_in_research_mission() {
    // When a research swarm has the integrator clone running on its own
    // (e.g. synthesizing the recon/design/propose outputs), the breather
    // must reflect the active role ("Integrating ...") rather than the
    // generic "Researching ..." — the mission-kind label only kicks in
    // as the fallback for mixed/empty roles.
    use crate::swarm::{test_runtime_with_running_tasks_and_kind, SwarmMissionKind};
    let clone_integrator = "claude-opus-4-7#swarm-mis-001-clone-01".to_string();
    let state = state_with_active_clones(&[clone_integrator.as_str()]);
    let runtime = test_runtime_with_running_tasks_and_kind(
        "mis-001",
        &[(clone_integrator.as_str(), "integrate")],
        SwarmMissionKind::Research,
    );

    let label = swarm_exec_label(&state, &[clone_integrator.clone()], Some(&runtime));
    assert_eq!(label, "Integrating ...");
}

#[test]
fn swarm_exec_label_uses_role_label_for_computational_research_mission() {
    // Same precedence rule for computational-research: an active
    // `implement` role wins over the mission-kind fallback. The label is
    // derived algorithmically from the role string, so the planner-
    // emitted role ("implement") surfaces as "Implementing ..." rather
    // than being aliased to a hard-coded "Coding ..." synonym.
    use crate::swarm::{test_runtime_with_running_tasks_and_kind, SwarmMissionKind};
    let clone_a = "claude-opus-4-7#swarm-mis-001-clone-02".to_string();
    let state = state_with_active_clones(&[clone_a.as_str()]);
    let runtime = test_runtime_with_running_tasks_and_kind(
        "mis-001",
        &[(clone_a.as_str(), "implement")],
        SwarmMissionKind::ComputationalResearch,
    );

    let label = swarm_exec_label(&state, &[clone_a.clone()], Some(&runtime));
    assert_eq!(label, "Implementing ...");
}

#[test]
fn swarm_exec_label_prefers_agent_reported_turn_stage_over_role() {
    // When every active clone surfaces the same `AgentTurnState.stage`
    // value (the freshest signal — emitted by the runner via
    // TurnStage bus events), the breather uses it verbatim instead of
    // falling back to the swarm-task role. Lets the model say what
    // it's doing without the orchestrator second-guessing it.
    use crate::swarm::test_runtime_with_running_tasks;
    let clone_a = "claude-opus-4-7#swarm-mis-001-clone-02".to_string();
    let clone_b = "claude-opus-4-7#swarm-mis-001-clone-03".to_string();
    let state =
        state_with_active_clones_at_stage(&[clone_a.as_str(), clone_b.as_str()], "Synthesizing");
    let runtime = test_runtime_with_running_tasks(
        "mis-001",
        &[(clone_a.as_str(), "propose"), (clone_b.as_str(), "propose")],
    );

    let label = swarm_exec_label(&state, &[clone_a.clone(), clone_b.clone()], Some(&runtime));
    assert_eq!(label, "Synthesizing ...");
}

#[test]
fn swarm_exec_label_ignores_protocol_shaped_turn_stages() {
    // Production stage strings from the Claude/Codex runners look like
    // `assistant(text)`, `tool_use(read)`, `tools/call(grep)`,
    // `content_block_start`, `starting` — none of which read well as a
    // breather phase. The semantic-stage filter rejects them so the
    // role-based pass takes over.
    use crate::swarm::test_runtime_with_running_tasks;
    let clone_a = "claude-opus-4-7#swarm-mis-001-clone-02".to_string();
    let clone_b = "claude-opus-4-7#swarm-mis-001-clone-03".to_string();

    for noise in [
        "assistant(text)",
        "tool_use(read)",
        "tools/call(grep)",
        "content_block_start",
        "thread.started",
        "turn.started",
        "starting",
        "Working", // TurnProgress sets this even when a more specific task role is known.
        "running",
        "system",
        "result",
    ] {
        let state = state_with_active_clones_at_stage(&[clone_a.as_str(), clone_b.as_str()], noise);
        let runtime = test_runtime_with_running_tasks(
            "mis-001",
            &[(clone_a.as_str(), "propose"), (clone_b.as_str(), "propose")],
        );
        let label = swarm_exec_label(&state, &[clone_a.clone(), clone_b.clone()], Some(&runtime));
        assert_eq!(
            label, "Proposing ...",
            "stage `{noise}` should not surface as the breather label"
        );
    }
}

#[test]
fn swarm_exec_label_falls_through_when_turn_stages_disagree() {
    // Mixed stages across clones → drop the turn-stage path and fall
    // back to the role pass (or mission-kind fallback if roles are
    // also mixed). Reproduces the "different clones at different
    // phases" case where surfacing one of them would be misleading.
    use crate::swarm::test_runtime_with_running_tasks;
    let clone_a = "claude-opus-4-7#swarm-mis-001-clone-02".to_string();
    let clone_b = "claude-opus-4-7#swarm-mis-001-clone-03".to_string();
    let mut state =
        state_with_active_clones_at_stage(&[clone_a.as_str(), clone_b.as_str()], "Reviewing");
    if let Some(turn) = state.agents.active_turns.get_mut(clone_b.as_str()) {
        turn.stage = Some("Tooling".into());
    }
    let runtime = test_runtime_with_running_tasks(
        "mis-001",
        &[(clone_a.as_str(), "propose"), (clone_b.as_str(), "propose")],
    );

    let label = swarm_exec_label(&state, &[clone_a.clone(), clone_b.clone()], Some(&runtime));
    assert_eq!(label, "Proposing ...");
}

#[test]
fn swarm_exec_label_resolves_role_via_clones_own_mission_id() {
    // Even if the caller's selected mission isn't the same as the clone's
    // mission, role resolution should still work because we extract the
    // mission_id from the clone's agent ID directly. This mirrors
    // `agent_ops_view::swarm_clone_label_parts`.
    let clone_a = "claude-opus-4-7#swarm-mis-007-clone-02".to_string();
    let state = state_with_active_clones(&[clone_a.as_str()]);
    let runtime = test_runtime_with_running_tasks("mis-007", &[(clone_a.as_str(), "propose")]);

    let label = swarm_exec_label(&state, &[clone_a.clone()], Some(&runtime));
    assert_eq!(label, "Proposing ...");
}

#[test]
fn swarm_exec_label_ignores_queued_tasks_for_active_agents() {
    // Regression: a parallel swarm with two Running proposers and a third
    // active clone whose ONLY matching task is "Queued" (Ready/Dispatched).
    // The Queued task's role must not be added to the role list, otherwise
    // the breather flips from "Proposing ..." to "Executing ..." (mixed
    // roles). Reproduces the production scenario where clone-05's queued
    // "test" task poisoned the uniformity check.
    use crate::swarm::test_runtime_with_running_and_queued_tasks;
    let clone_propose_a = "claude-opus-4-7#swarm-mis-001-clone-02".to_string();
    let clone_propose_b = "claude-opus-4-7#swarm-mis-001-clone-04".to_string();
    let clone_test = "claude-opus-4-7#swarm-mis-001-clone-05".to_string();
    let state = state_with_active_clones(&[
        clone_propose_a.as_str(),
        clone_propose_b.as_str(),
        clone_test.as_str(),
    ]);
    let runtime = test_runtime_with_running_and_queued_tasks(
        "mis-001",
        &[
            (clone_propose_a.as_str(), "propose"),
            (clone_propose_b.as_str(), "propose"),
        ],
        &[(clone_test.as_str(), "test")],
    );

    let label = swarm_exec_label(
        &state,
        &[clone_propose_a, clone_propose_b, clone_test],
        Some(&runtime),
    );
    assert_eq!(label, "Proposing ...");
}

#[test]
fn ordinary_swarm_broadcast_is_filtered_from_chat() {
    // Regression: the chat console hides agent_id="swarm" + Broadcast as
    // redundant with per-agent callouts. Routine system messages
    // ("Starting VERIFY", "Dispatching genome review", etc.) must still
    // be filtered so we don't double-up notifications.
    let state = test_state();
    let msg = AgentMessage {
        at: "10:00:00".into(),
        channel: AgentChannel::Broadcast,
        agent_id: Some("swarm".into()),
        mission_id: Some("mis-001".into()),
        text: "Dispatching genome review".into(),
        prompt_msg_idx: None,
        turn: None,
        kind: None,
    };
    let rows = format_message_rows(&state, None, &msg, 80);
    assert!(rows.is_empty(), "ordinary swarm broadcast should be hidden");
}

#[test]
fn system_alert_swarm_broadcast_is_rendered_in_chat() {
    // Regression: clamp / FD-warning messages route through
    // push_system_alert_to_mission, which tags the message with
    // SYSTEM_ALERT_KIND. Those MUST render so the operator actually sees
    // "Requested 1000 agents, started 56 ..." instead of the broadcast
    // being silently dropped by the redundancy filter.
    let state = test_state();
    let msg = AgentMessage {
        at: "10:00:00".into(),
        channel: AgentChannel::Broadcast,
        agent_id: Some("swarm".into()),
        mission_id: Some("mis-001".into()),
        text: "Requested 1000 agents, started 56 (effective ceiling 56)".into(),
        prompt_msg_idx: None,
        turn: None,
        kind: Some(crate::swarm::SYSTEM_ALERT_KIND.into()),
    };
    let rows = format_message_rows(&state, None, &msg, 80);
    assert!(
        !rows.is_empty(),
        "system-alert swarm broadcast must render — operator-facing warnings cannot be silently dropped"
    );
    assert!(
        rows.iter()
            .any(|r| r.text.contains("Requested 1000 agents")),
        "alert text must appear in rendered rows: {:?}",
        rows.iter().map(|r| r.text.as_str()).collect::<Vec<_>>()
    );
}

#[test]
fn system_alert_long_message_wraps_within_pane_width() {
    // Regression: alert text was overflowing the pane because the wrap
    // width didn't account for the "↳ [swarm] " prefix, so visible chars
    // got clipped at the right edge. The operator's screenshot showed
    // "...; `uli" / "is 256). Bump..." cut mid-word — exactly this bug.
    // Every rendered row's visible width must fit in the pane.
    let state = test_state();
    let long = "Requested 1000 agents, started 56 (effective ceiling 56; \
                `ulimit -n` is 256). Bump `ulimit -n 4096` and restart \
                nit for more headroom.";
    let msg = AgentMessage {
        at: "10:00:00".into(),
        channel: AgentChannel::Broadcast,
        agent_id: Some("swarm".into()),
        mission_id: Some("mis-001".into()),
        text: long.into(),
        prompt_msg_idx: None,
        turn: None,
        kind: Some(crate::swarm::SYSTEM_ALERT_KIND.into()),
    };
    for pane_width in 1..=100 {
        let rows = format_message_rows(&state, None, &msg, pane_width);
        assert!(rows.iter().all(|row| row.text.width() <= pane_width));
        assert!(
            rows.iter()
                .filter(|row| row.text.contains("[swarm]"))
                .count()
                <= 1
        );
    }
    let rows = format_message_rows(&state, None, &msg, 60);
    assert!(rows.iter().any(|r| r.text.contains("Requested 1000")));
    assert!(rows.iter().any(|r| r.text.contains("headroom.")));
}

#[test]
fn multipane_system_message_not_an_artifact_callout() {
    // Reproduces the screenshot bug: a `multipane-system` roster
    // acknowledgement carries an `agent_id`, which used to drag it
    // through `artifacts_popup_ref_for_message` and emit a `(see
    // ARTIFACTS)` callout before any mission had run. The kind-based
    // filter inside `format_message_rows` keeps the row plain.
    let state = test_state();
    let msg = AgentMessage {
        at: "t+1".into(),
        channel: AgentChannel::Agent,
        agent_id: Some("claude-haiku-4-5#mp-pane-00".into()),
        mission_id: None,
        text: "selected agent → claude-haiku-4-5#mp-pane-00".into(),
        prompt_msg_idx: None,
        turn: None,
        kind: Some("multipane-system".into()),
    };
    let rows = format_message_rows(&state, None, &msg, 80);
    assert!(
        rows.iter()
            .all(|row| !matches!(row.kind, ThreadRowKind::ArtifactLink)),
        "system roster ack must not produce an artifact link"
    );
    assert!(
        rows.iter().all(|row| !row.text.contains("(see ARTIFACTS)")),
        "system roster ack must not get the (see ARTIFACTS) suffix"
    );
    assert!(
        rows.iter().all(|row| !row.text.contains(" done")),
        "system roster ack must not produce a `done` callout"
    );
    assert!(
        rows.iter().all(|row| !row.text.contains('[')),
        "system roster ack must not include an agent badge in brackets"
    );
    assert!(
        rows.iter().any(|row| row.text.contains("selected agent")),
        "the rendered text should still surface the message body"
    );
    assert!(
        rows.iter()
            .all(|row| matches!(row.kind, ThreadRowKind::StatusSubRow)),
        "all rendered rows must be StatusSubRow"
    );
}

#[test]
fn chat_tab_at_column_maps_agent_chat_and_terminal_labels() {
    // Border corner at rel col 0 → None.
    assert_eq!(chat_tab_at_column(0), None);
    // First char of " AGENT CHAT " (the leading space) at rel col 1.
    assert_eq!(chat_tab_at_column(1), Some(ChatPaneTab::AgentChat));
    // Last char of " AGENT CHAT " at rel col 12 (label is 12 chars wide).
    assert_eq!(chat_tab_at_column(12), Some(ChatPaneTab::AgentChat));
    // Single-space separator falls in the gap.
    assert_eq!(chat_tab_at_column(13), None);
    // " TERMINAL " starts after the separator at rel col 14.
    assert_eq!(chat_tab_at_column(14), Some(ChatPaneTab::Terminal));
    // " TERMINAL " is 10 chars wide → last hit at rel col 23.
    assert_eq!(chat_tab_at_column(23), Some(ChatPaneTab::Terminal));
    // The trailing "[Enter] send" hint is not a tab.
    assert_eq!(chat_tab_at_column(24), None);
    assert_eq!(chat_tab_at_column(40), None);
}

#[test]
fn central_chat_composer_grows_upward_until_capped_then_scrolls_at_the_cursor() {
    let mut state = test_state();
    state.center_tab = Some(nit_core::StationCenterTab::Chat);
    for (width, height, cap) in [(30, 7, 1), (38, 14, 4), (76, 40, 8)] {
        let area = ratatui::layout::Rect::new(21, 4, width, height);
        for n in [1, 2, 4, 12] {
            state.agents.chat_input = if n == 1 {
                String::new()
            } else {
                vec!["line"; n].join("\n")
            };
            state.agents.chat_input_cursor = state.agents.chat_input.chars().count();
            let view = super::compute_console_layout(area, &state).unwrap();
            let visible = n.min(cap);
            assert_eq!(view.input_area.height as usize, visible);
            assert_eq!(view.input_chunk.bottom(), area.bottom() - 1);
            assert_eq!(view.input_window_start, n - visible);
            assert!(view.thread_area.height > 0);
            state.agents.chat_input_cursor = 0;
            assert_eq!(
                super::compute_console_layout(area, &state)
                    .unwrap()
                    .input_window_start,
                0
            );
        }
    }
    state.agents.chat_input = "a long follow up that will wrap naturally".into();
    let wide =
        super::compute_console_layout(ratatui::layout::Rect::new(0, 0, 80, 36), &state).unwrap();
    let narrow =
        super::compute_console_layout(ratatui::layout::Rect::new(0, 0, 24, 36), &state).unwrap();
    assert_eq!(wide.input_area.height, 1);
    assert!(narrow.input_area.height > 1);
    assert_eq!(wide.input_chunk.bottom(), narrow.input_chunk.bottom());
    assert!(narrow.thread_area.height < wide.thread_area.height);
}

fn chat_reply(text: &str) -> AgentMessage {
    AgentMessage {
        at: "10:00:00".into(),
        channel: AgentChannel::Agent,
        agent_id: Some("codex".into()),
        mission_id: None,
        text: text.into(),
        prompt_msg_idx: None,
        turn: Some(nit_core::state::AgentTurnReceipt {
            team_update: None,
            outcome: nit_core::state::TurnOutcome::Completed,
            elapsed_ms: Some(3200),
        }),
        kind: None,
    }
}

fn followup_thread(agent: &str) -> AppState {
    let mut state = test_state();
    state.agents.selected_agent = Some(agent.into());
    state.agents.agents = vec![make_lane(
        agent,
        "",
        "A",
        AgentLaneKind::Codex,
        AgentStatus::Idle,
    )];
    let user = |text, parent| AgentMessage {
        agent_id: None,
        turn: None,
        prompt_msg_idx: parent,
        ..chat_reply(text)
    };
    let notice = |text, prompt| AgentMessage {
        agent_id: Some(agent.into()),
        kind: Some("followup-history".into()),
        turn: None,
        prompt_msg_idx: Some(prompt),
        ..chat_reply(text)
    };
    state.agents.messages = vec![
        user("Original question", None),
        user("First instruction", Some(0)),
        notice("First accepted", 1),
        user("Second instruction", Some(0)),
        notice("Second accepted", 3),
        user("Unconfirmed instruction", None),
        notice("Sending to the active turn", 5),
        user("Queued for later", None),
    ];
    state
}

fn start_followup_turn(state: &mut AppState, agent: &str) {
    state.agents.codex_turn_prompt_idx.insert(agent.into(), 0);
    AgentBusEvent::TurnStarted {
        agent_id: agent.into(),
        mission_id: None,
        resume_thread_id: None,
    }
    .apply(state);
    AgentBusEvent::TurnProgress {
        agent_id: agent.into(),
        mission_id: None,
        message: "Checking the schedule".into(),
    }
    .apply(state);
}

#[test]
fn progress_only_appears_once_when_another_agent_has_no_prompt_anchor() {
    let mut state = followup_thread("codex");
    start_followup_turn(&mut state, "codex");
    state.agents.agents.push(make_lane(
        "codex#chat-clone-01",
        "",
        "Helper",
        AgentLaneKind::Codex,
        AgentStatus::Idle,
    ));
    AgentBusEvent::TurnStarted {
        agent_id: "codex#chat-clone-01".into(),
        mission_id: None,
        resume_thread_id: None,
    }
    .apply(&mut state);
    AgentBusEvent::TurnProgress {
        agent_id: "codex#chat-clone-01".into(),
        mission_id: None,
        message: "Counting tickets".into(),
    }
    .apply(&mut state);
    for rows in [
        thread_rows(&state, None, 90, false),
        super::breather::build_pane_thread_rows_with_breathers(&state, None, None, None, 90, false),
    ] {
        for text in ["Checking the schedule", "Counting tickets"] {
            assert_eq!(
                rows.iter().filter(|r| r.text.contains(text)).count(),
                1,
                "{text}: {rows:?}"
            );
        }
    }
}

#[test]
fn queued_turn_cannot_show_the_previous_progress() {
    let mut state = followup_thread("codex");
    start_followup_turn(&mut state, "codex");
    state.agents.active_turns.get_mut("codex").unwrap().stage = Some("queued".into());
    let rows = thread_rows(&state, None, 90, false);
    assert!(rows.iter().any(|r| r.text.contains("Queued")));
    assert!(rows
        .iter()
        .all(|r| !matches!(r.kind, ThreadRowKind::Progress { .. })));
}

#[test]
fn direct_and_team_updates_reflow_to_the_same_insets() {
    let mut state = test_state();
    let agents = ["crew-01".to_owned(), "crew-02".to_owned()];
    state.agents.agents = agents
        .iter()
        .map(|id| make_lane(id, "", id, AgentLaneKind::Codex, AgentStatus::Idle))
        .collect();
    for mission in [None, Some("mis-001")] {
        let lanes = if mission.is_some() {
            &agents[..]
        } else {
            &agents[..1]
        };
        for id in lanes {
            AgentBusEvent::TurnStarted {
                agent_id: id.clone(),
                mission_id: mission.map(String::from),
                resume_thread_id: None,
            }
            .apply(&mut state);
            AgentBusEvent::TurnProgress {
                agent_id: id.clone(),
                mission_id: mission.map(String::from),
                message: format!("{} {id}", "風".repeat(60)),
            }
            .apply(&mut state);
        }
        for width in [126, 86, 156, 7, 17, 18] {
            let inset = if width >= 18 { 5 } else { 2 };
            let rows = super::breather::inline_breather_rows(&state, lanes, false, width, mission);
            let updates = rows
                .iter()
                .filter(|r| matches!(r.kind, ThreadRowKind::Progress { .. }))
                .collect::<Vec<_>>();
            if width == 156 {
                assert_eq!(updates.len(), lanes.len());
                assert!(updates.iter().all(|r| r.text.starts_with("  ╰─ ")));
            } else {
                assert!(updates.len() > lanes.len());
                let first = &updates[0].text;
                let right = if width >= 40 { 3 } else { 1 };
                assert_eq!(first.width(), inset + ((width - right - inset) / 2) * 2);
            }
            assert!(updates.iter().all(|r| r.text.width() < width));
            let text = updates
                .iter()
                .flat_map(|r| r.text.chars().skip(inset))
                .collect::<String>();
            assert_eq!(text.matches('風').count(), 60 * lanes.len());
            for id in lanes {
                assert!(text.contains(id), "{text}");
            }
        }
    }
}

#[test]
fn progress_link_crosses_wrapped_activity_and_stops_on_the_last_message_row() {
    let mut state = followup_thread("codex");
    start_followup_turn(&mut state, "codex");
    state.agents.active_turns.get_mut("codex").unwrap().stage = Some("Searching the web".into());
    let message = "Checking the timetable and return trip.";
    AgentBusEvent::TurnProgress {
        agent_id: "codex".into(),
        mission_id: None,
        message: message.into(),
    }
    .apply(&mut state);
    for width in 7..=120 {
        let rows =
            super::breather::inline_breather_rows(&state, &["codex".into()], false, width, None);
        let owner = rows
            .iter()
            .position(|r| matches!(r.kind, ThreadRowKind::LiveTurn { .. }))
            .unwrap();
        let lines = thread_lines(&rows[owner..], &Theme::default());
        let framed = width >= 40;
        let last = lines.len() - 1 - usize::from(framed);
        let col = if width >= 18 { 2 } else { 0 };
        assert_eq!(lines[0].to_string().chars().nth(col), Some('●'));
        assert!(lines.iter().all(|line| line.width() < width));
        if framed {
            assert!(lines[0].to_string().starts_with("╭─●"));
            assert!(lines[0].to_string().ends_with("─╮"));
            assert!(lines[last + 1].to_string().ends_with("─╯"));
            assert!(lines.iter().all(|line| line.width() == width - 1));
        }
        for (i, line) in lines[1..=last].iter().enumerate() {
            let text = line.to_string();
            assert_eq!(
                text.chars().nth(col),
                Some(if i + 1 == last { '╰' } else { '│' }),
                "{text}"
            );
            if framed {
                assert!(text.starts_with('│') && text.ends_with('│'));
            }
        }
        if width == 26 {
            assert_eq!(lines[1].to_string(), "  │  Searching the web");
        }
        if width == 100 {
            assert!(lines[0].to_string().contains("Searching the web"));
            assert!(lines[1]
                .to_string()
                .starts_with("│ ╰─ Checking the timetable"));
        }
        let body: String = rows
            .iter()
            .filter_map(|r| match r.kind {
                ThreadRowKind::Progress { body_start, .. } => Some(&r.text[body_start..]),
                _ => None,
            })
            .collect();
        assert_eq!(body.replace(' ', ""), message.replace(' ', ""));
    }
}

#[test]
fn wrapped_task_only_links_to_visible_updates_and_keeps_late_warnings() {
    let mut state = followup_thread("codex");
    start_followup_turn(&mut state, "codex");
    let turn = state.agents.active_turns.get_mut("codex").unwrap();
    turn.stage = Some("Checking two approaches to dock scheduling".into());
    turn.last_heartbeat_at -= std::time::Duration::from_secs(9);
    let task = |state: &AppState, width| {
        let rows =
            super::breather::inline_breather_rows(state, &["codex".into()], false, width, None);
        thread_lines(&rows, &Theme::default())
            .into_iter()
            .map(|line| line.to_string())
            .collect::<Vec<_>>()
            .join("\n")
    };
    for width in [17, 18, 39, 40, 65] {
        let view = task(&state, width);
        assert!(
            view.contains("Late ") || view.contains("No heartbeat"),
            "{view}"
        );
        assert!(view.contains('!') && view.contains('╰'), "{view}");
        assert_eq!(view.contains("╭─!"), width >= 40, "{view}");
    }
    state.agents.active_turns.get_mut("codex").unwrap().progress = None;
    for width in [17, 18, 39, 40, 65] {
        let view = task(&state, width);
        assert!(!view.contains(['│', '╭', '╰']), "{view}");
    }
}

#[test]
fn progress_uses_the_chat_background_and_keeps_selection_aligned() {
    use ratatui::widgets::{Paragraph, Widget};
    let theme = Theme::default();
    let mut state = followup_thread("codex");
    start_followup_turn(&mut state, "codex");
    AgentBusEvent::TurnProgress {
        agent_id: "codex".into(),
        mission_id: None,
        message: "Testing the 風 replay. ".repeat(24),
    }
    .apply(&mut state);
    for width in [80, 97, 98, 132, 240, 40] {
        let rows = thread_rows(&state, None, width, false);
        let updates: Vec<_> = rows
            .into_iter()
            .filter(|r| matches!(r.kind, ThreadRowKind::Progress { .. }))
            .collect();
        assert!(updates.len() > 1);
        for (i, row) in updates.iter().enumerate() {
            assert!(row.text.width() < width);
            if i + 1 < updates.len() {
                // The next word needs at most eight cells with its space.
                assert!(row.text.width() + 8 >= width - 3, "{width}: {}", row.text);
            }
            assert!(!row.text.ends_with(' '));
        }
        let area = Rect::new(0, 0, width as u16, updates.len() as u16);
        let single = nit_core::PaneSelection {
            anchor_line: 3,
            anchor_col: 5,
            end_line: 3,
            end_col: 8,
        };
        let backward = nit_core::PaneSelection {
            anchor_line: 4,
            anchor_col: 8,
            end_line: 3,
            end_col: 5,
        };
        for selection in [None, Some(&single), Some(&backward)] {
            let rows = super::visible_thread_lines(&updates, &theme, 3, selection);
            let mut buffer = ratatui::buffer::Buffer::empty(area);
            Paragraph::new(rows)
                .style(ratatui::style::Style::default().bg(theme.background))
                .render(area, &mut buffer);
            if selection.is_some() {
                assert_eq!(buffer.get(5, 0).bg, theme.selection_bg);
            } else {
                assert_eq!(buffer.get(2, 0).symbol(), "│");
                assert_eq!(buffer.get(5, 0).fg, theme.hl.heading);
            }
            assert_eq!(buffer.get(2, 0).bg, theme.background);
            for y in 0..area.height {
                assert_eq!(
                    buffer.get(area.right() - 1, y).bg,
                    theme.background,
                    "width {width}, row {y}"
                );
            }
        }
    }
}

#[test]
fn live_panel_follows_each_acknowledged_instruction_in_cached_chat() {
    let mut state = followup_thread("codex");
    state.center_tab = Some(nit_core::StationCenterTab::Chat);
    start_followup_turn(&mut state, "codex");
    state.agents.queued_codex_turns.push_back(QueuedCodexTurn {
        session: Default::default(),
        auto: None,
        operator_workspace: None,
        agent_id: "codex".into(),
        mission_id: None,
        prompt: "Queued for later".into(),
        prompt_msg_idx: Some(7),
    });
    let check = |state: &mut AppState, receipt, next| {
        super::refresh_thread_rows_cache(state, None, 80);
        let rows = thread_rows(state, None, 80, false);
        let pos = |text: &str| rows.iter().position(|r| r.text.contains(text)).unwrap();
        assert_eq!(
            rows.iter()
                .filter(|r| matches!(r.kind, ThreadRowKind::Breather))
                .count(),
            1
        );
        assert_eq!(pos("Working ..."), pos(receipt) + 1);
        assert!(pos("Working ...") < pos("Checking the schedule"));
        assert!(pos("Checking the schedule") < pos(next));
        assert!(pos(next) < pos("Queued for later"));
        assert_eq!(state.agents.codex_turn_prompt_idx["codex"], 0);
    };
    state.agents.messages[3].prompt_msg_idx = None;
    state.agents.messages[4].text = "Sending second instruction".into();
    check(&mut state, "First accepted", "Second instruction");

    // Acknowledgment changes the same history in place.
    state.agents.messages[3].prompt_msg_idx = Some(0);
    state.agents.messages[4].text = "Second accepted".into();
    state.agents.console_rows_cache.key = None;
    check(&mut state, "Second accepted", "Unconfirmed instruction");
}

#[test]
fn final_answer_stays_with_last_accepted_instruction_and_keeps_artifact_identity() {
    let mut state = followup_thread("codex");
    state.center_tab = Some(nit_core::StationCenterTab::Chat);
    let answer = state.agents.messages.len();
    state.agents.messages.push(AgentMessage {
        prompt_msg_idx: Some(0),
        ..chat_reply("Schedule confirmed")
    });
    let rows = thread_rows(&state, None, 80, false);
    let pos = |text: &str| rows.iter().position(|r| r.text.contains(text)).unwrap();
    let header = pos("[Artifacts]");
    assert!(pos("Second accepted") < header);
    assert!(
        matches!(rows[header].kind, ThreadRowKind::FinishedBand { artifact: Some(idx), .. } if idx == answer)
    );
    assert!(header < pos("Schedule confirmed"));
    assert!(pos("Schedule confirmed") < pos("Unconfirmed instruction"));
    assert_eq!(state.agents.messages[answer].prompt_msg_idx, Some(0));
}

#[test]
fn pane_artifact_hits_straddle_the_moved_followup_panel() {
    let agent = "codex#mp-pane-01";
    let mut state = followup_thread(agent);
    start_followup_turn(&mut state, agent);
    // A peer's reply to the original prompt stays above the panel. A
    // sibling pane's broadcast must contribute neither a link nor a row.
    for (author, prompt) in [
        ("peer#mp-pane-01", Some(0)),
        ("peer#mp-pane-02", Some(0)),
        ("peer#mp-pane-01", None),
    ] {
        state.agents.messages.push(AgentMessage {
            agent_id: Some(author.into()),
            channel: AgentChannel::Broadcast,
            prompt_msg_idx: prompt,
            ..chat_reply("Peer reply")
        });
    }
    let rows = super::build_pane_thread_rows_with_breathers_for_pane(
        &state,
        None,
        Some(1),
        Some(agent),
        None,
        80,
        false,
    );
    let panel = rows
        .iter()
        .position(|r| matches!(r.kind, ThreadRowKind::Breather))
        .unwrap();
    assert_eq!(rows[panel - 1].text, "Second accepted");
    let mut hits = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        let hit = super::artifact_message_index_for_line_with_pane(&state, None, Some(1), 80, i);
        assert_eq!(
            hit.is_some(),
            matches!(row.kind, ThreadRowKind::ArtifactLink)
        );
        if let Some(idx) = hit {
            hits.push((i < panel, idx));
        }
    }
    assert_eq!(hits, [(true, 8), (false, 10)]);
}

#[test]
fn live_reply_before_primary_completion_follows_only_at_the_bottom() {
    use ratatui::{backend::TestBackend, Terminal};
    for scroll_back in [false, true] {
        let workspace = tempfile::tempdir().unwrap();
        let mut state = test_state();
        state.workspace_root = workspace.path().to_path_buf();
        state.center_tab = Some(nit_core::StationCenterTab::Chat);
        let mut terminal = Terminal::new(TestBackend::new(72, 18)).unwrap();
        let mut draw = |state: &mut AppState| {
            terminal
                .draw(|frame| {
                    super::render(
                        frame,
                        frame.size(),
                        state,
                        &SwarmRuntime::default(),
                        &Theme::default(),
                    );
                })
                .unwrap();
        };
        state.agents.console_scroll = nit_core::CONSOLE_SCROLL_BOTTOM;
        state
            .agents
            .messages
            .push(chat_reply(&"previous line\n".repeat(30)));
        draw(&mut state);
        let initial = state.agents.console_max_scroll;
        assert!(initial > 4);
        if scroll_back {
            state.agents.console_scroll = initial - 4;
        }
        // A live Claude receipt changes in place and invalidates the cache.
        state
            .agents
            .messages
            .push(chat_reply("Follow-up\nsecond line\nthird line"));
        state.agents.console_rows_cache.key = None;
        draw(&mut state);
        assert!(state.agents.console_max_scroll > initial);
        assert_eq!(
            state.agents.console_scroll,
            if scroll_back {
                initial - 4
            } else {
                state.agents.console_max_scroll
            }
        );
        AgentBusEvent::TurnCompleted {
            agent_id: "codex".into(),
            mission_id: None,
            thread_id: None,
            token_count: None,
            message: "Final primary reply".into(),
        }
        .apply(&mut state);
        draw(&mut state);
        assert_eq!(
            state.agents.console_scroll,
            if scroll_back {
                initial - 4
            } else {
                state.agents.console_max_scroll
            }
        );
    }
}

#[test]
fn central_chat_shows_the_answer_and_keeps_display_and_selection_in_sync() {
    let mut state = test_state();
    state.center_tab = Some(nit_core::StationCenterTab::Chat);
    state
        .agents
        .messages
        .push(chat_reply("## Changed\nUse `brew()` with **two** cups."));
    let rows = thread_rows(&state, None, 50, false);
    assert!(rows[0].text.contains("codex") && rows[0].text.contains("3s"));
    assert!(rows[0].text.ends_with("[Artifacts]"));
    assert_eq!(rows[1].text, "  Changed");
    assert_eq!(rows.last().unwrap().text, "  Use brew() with two cups.");
    let theme = Theme::default();
    let lines = thread_lines(&rows, &theme);
    assert_eq!(lines[1].spans.last().unwrap().style.fg, Some(theme.accent));
    assert!(lines[2]
        .spans
        .iter()
        .any(|span| span.content == "two" && span.style.add_modifier.contains(Modifier::BOLD)));
    for (row, line) in rows.iter().zip(lines) {
        assert_eq!(line.to_string(), row.text);
    }
}

#[test]
fn long_answer_has_a_bounded_preview_and_a_second_link_to_the_same_original() {
    let mut state = test_state();
    state.center_tab = Some(nit_core::StationCenterTab::Chat);
    let text = "Long response. ".repeat(10_000);
    state.agents.messages.push(chat_reply(&text));
    let rows = thread_rows(&state, None, 50, false);
    assert!(rows.len() <= 131);
    assert!(rows[1].text.contains("Long response."));
    let actions: Vec<_> = rows
        .iter()
        .filter(|row| {
            matches!(
                row.kind,
                ThreadRowKind::FinishedBand {
                    artifact: Some(0),
                    ..
                }
            )
        })
        .collect();
    assert_eq!(actions.len(), 2);
    assert!(actions[1].text.contains("Full reply"));
    assert_eq!(state.agents.messages[0].text, text);
}

#[test]
fn failed_and_aborted_work_stays_visible_without_provider_payloads() {
    use nit_core::state::TurnOutcome;
    let mut state = test_state();
    state.center_tab = Some(nit_core::StationCenterTab::Chat);
    for outcome in [TurnOutcome::Failed, TurnOutcome::Aborted] {
        let mut msg = chat_reply("private payload");
        msg.turn.as_mut().unwrap().outcome = outcome;
        msg.kind = Some("plan".into());
        state.agents.messages.push(msg);
    }
    state.agents.messages.push(chat_reply(""));
    let text = super::thread_lines_for_selection(&state, 60).join("\n");
    assert!(text.contains("↳ Failed") && text.contains("↳ Aborted"));
    assert!(text.contains("open Artifacts for details"));
    assert!(text.contains("No reply text"));
    assert!(!text.contains("private payload"));
    assert!(!text.contains("team update"));
}

#[test]
fn failed_worker_and_summary_show_the_input_limit_and_keep_both_artifacts() {
    let mut state = active_chat_swarm();
    let rejection = "Input exceeds the maximum length of 1048576 characters.";
    for (agent, kind, failed) in [
        ("codex", Some("plan"), false),
        ("codex#swarm-mis-001-clone-01", None, true),
        ("codex", Some("synth"), true),
    ] {
        let mut msg = chat_reply(if failed { rejection } else { "private plan" });
        msg.mission_id = Some("mis-001".into());
        msg.agent_id = Some(agent.into());
        msg.kind = kind.map(str::to_owned);
        if failed {
            msg.turn.as_mut().unwrap().outcome = nit_core::state::TurnOutcome::Failed;
        }
        state.agents.messages.push(msg);
    }
    for width in [32, 100] {
        let rows = thread_rows(&state, None, width, false);
        let text = rows
            .iter()
            .map(|row| row.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            text.contains("1 team update") && !text.contains("private plan"),
            "{text}"
        );
        assert!(text.contains("Team summary"), "{text}");
        assert_eq!(
            text.matches("↳ Failed · input too long (provider limit 1048576 characters)")
                .count(),
            2,
            "{text}"
        );
        let actions: Vec<_> = rows
            .iter()
            .filter_map(|row| match row.kind {
                ThreadRowKind::FinishedBand { artifact, .. } => artifact,
                _ => None,
            })
            .collect();
        assert_eq!(actions, [1, 2]);
        assert_eq!(state.agents.messages[1].text, rejection);
        assert_eq!(state.agents.messages[2].text, rejection);
    }
}

fn active_chat_swarm() -> AppState {
    let mut state = test_state();
    state.center_tab = Some(nit_core::StationCenterTab::Chat);
    state.agents.missions.push(MissionRecord {
        id: "mis-001".into(),
        title: "Swarm".into(),
        phase: MissionPhase::Execute,
        swarm: true,
        assigned_agents: vec!["codex".into()],
        status: "EXEC".into(),
        updated_at: "t+0".into(),
    });
    state
}

#[test]
fn quick_workers_keep_their_last_public_update_only_in_the_expanded_session() {
    let workspace = tempfile::tempdir().unwrap();
    let mut state = active_chat_swarm();
    state.workspace_root = workspace.path().to_owned();
    let mission = Some("mis-001".to_owned());
    state.agents.selected_mission = mission.clone();
    state.agents.agents = vec![make_lane(
        "codex",
        "",
        "A",
        AgentLaneKind::Codex,
        AgentStatus::Idle,
    )];
    // Reuse the same lane and drain all events before rendering a frame.
    for update in [Some("Counting arrivals."), None, Some("Checking docks.")] {
        AgentBusEvent::TurnStarted {
            agent_id: "codex".into(),
            mission_id: mission.clone(),
            resume_thread_id: None,
        }
        .apply(&mut state);
        if let Some(note) = update {
            for message in ["Earlier fragment", note] {
                AgentBusEvent::TurnProgress {
                    agent_id: "codex".into(),
                    mission_id: mission.clone(),
                    message: message.into(),
                }
                .apply(&mut state);
            }
        }
        AgentBusEvent::TurnCompleted {
            agent_id: "codex".into(),
            mission_id: mission.clone(),
            message: "Internal task output".into(),
            token_count: None,
            thread_id: None,
        }
        .apply(&mut state);
    }
    assert_eq!(state.agents.messages.len(), 3);
    let saved = serde_json::to_string(&state.agents.messages).unwrap();
    assert!(saved.contains("Internal task output"));
    assert!(!saved.contains("Counting arrivals") && !saved.contains("Checking docks"));
    let closed = super::thread_lines_for_selection(&state, 60).join("\n");
    assert!(closed.contains("3 team updates") && !closed.contains("Counting arrivals"));
    super::toggle_updates(&mut state, 0);
    let expanded = super::thread_lines_for_selection(&state, 60).join("\n");
    for note in ["    ╰─ Counting arrivals.", "    ╰─ Checking docks."] {
        assert_eq!(expanded.matches(note).count(), 1, "{expanded}");
    }
    assert!(!expanded.contains("Earlier fragment") && !expanded.contains("Internal task output"));
    for width in [14, 17, 18, 40] {
        let rows = super::finished::rows(&state, &state.agents.messages[0], width, Some(0));
        let column = rows[0].text.chars().position(|c| c == '↳').unwrap();
        assert!(rows.len() > 1);
        assert!(rows[1..]
            .iter()
            .all(|row| matches!(row.text.chars().nth(column), Some('│' | '╰'))));
    }
}

#[test]
fn expanding_a_finished_team_keeps_the_heading_and_shows_the_notes_that_fit() {
    use ratatui::{backend::TestBackend, Terminal};
    let mut state = active_chat_swarm();
    let mission = Some("mis-001".to_owned());
    state.agents.selected_mission = mission.clone();
    state.agents.messages.push(AgentMessage {
        agent_id: None,
        mission_id: mission.clone(),
        turn: None,
        ..chat_reply(&"Long prompt. ".repeat(80))
    });
    for i in 0..8 {
        let mut msg = chat_reply("Internal task output");
        msg.mission_id = mission.clone();
        msg.prompt_msg_idx = Some(0);
        msg.turn.as_mut().unwrap().team_update = Some(format!("Update {i}").into());
        state.agents.messages.push(msg);
    }
    let mut terminal = Terminal::new(TestBackend::new(48, 18)).unwrap();
    let mut draw = |state: &mut AppState| {
        terminal
            .draw(|frame| {
                super::render(
                    frame,
                    frame.size(),
                    state,
                    &SwarmRuntime::default(),
                    &Theme::default(),
                );
            })
            .unwrap();
        terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect::<String>()
    };
    state.agents.console_scroll = nit_core::CONSOLE_SCROLL_BOTTOM;
    assert!(draw(&mut state).contains("▸ 8 team updates"));
    super::toggle_updates(&mut state, 1);
    let screen = draw(&mut state);
    assert!(
        screen.contains("▾ 8 team updates")
            && screen.contains("Update 7")
            && screen.contains("‹ Older")
            && !screen.contains("Update 6"),
        "{screen}"
    );
    assert_eq!(
        state.agents.console_rows_cache.last_visible_updates(),
        Some(1)
    );
    let older = state
        .agents
        .console_rows_cache
        .visible_update_page(true)
        .unwrap();
    super::page_updates(&mut state, Some(older));
    let screen = draw(&mut state);
    assert!(
        screen.contains("Update 6") && !screen.contains("Update 7"),
        "{screen}"
    );
    let newer = state
        .agents
        .console_rows_cache
        .visible_update_page(false)
        .unwrap();
    super::page_updates(&mut state, Some(newer));
    assert!(draw(&mut state).contains("Update 7"));
}

fn report(note: &str) -> AgentMessage {
    let mut msg = chat_reply("Internal task output");
    msg.mission_id = Some("mis-001".into());
    msg.turn.as_mut().unwrap().team_update = Some(note.into());
    msg
}

#[test]
fn team_updates_hold_position_on_arrivals_and_use_the_actual_pane_height() {
    use ratatui::{backend::TestBackend, Terminal};
    let mut state = active_chat_swarm();
    state.agents.selected_mission = Some("mis-001".into());
    for i in 1..=15 {
        state.agents.messages.push(report(&format!("Report #{i}.")));
    }
    super::toggle_updates(&mut state, 0);
    let mut terminal = Terminal::new(TestBackend::new(92, 41)).unwrap();
    let mut draw = |state: &mut AppState| {
        terminal
            .draw(|frame| {
                super::render(
                    frame,
                    frame.size(),
                    state,
                    &SwarmRuntime::default(),
                    &Theme::default(),
                );
            })
            .unwrap();
        let rows = &state.agents.console_rows_cache.rows;
        assert!(rows.len() <= state.agents.console_page_height.div_ceil(3));
        let selection = super::thread_lines_for_selection(state, 90);
        assert!(rows
            .iter()
            .map(|row| &row.text)
            .eq(selection[..rows.len()].iter()));
        rows.iter()
            .map(|r| r.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    };
    let newest = draw(&mut state);
    assert!(newest.contains("15 team updates") && newest.contains("Report #15."));
    let older = state
        .agents
        .console_rows_cache
        .visible_update_page(true)
        .unwrap();
    super::page_updates(&mut state, Some(older));
    let page = draw(&mut state);
    assert!(!page.contains("Report #15.") && !page.contains("Internal task output"));
    state.agents.messages.push(report("Arriving now"));
    let after = draw(&mut state);
    assert!(after.contains("16 team updates"));
    assert_eq!(
        page.lines().skip(1).collect::<Vec<_>>(),
        after.lines().skip(1).collect::<Vec<_>>()
    );
    state.agents.chat_input = "A line of the draft.\n".repeat(9);
    state.agents.chat_input_cursor = state.agents.chat_input.chars().count();
    let smaller = draw(&mut state);
    assert!(smaller.lines().count() < after.lines().count());
    assert_eq!(smaller.lines().last(), after.lines().last());
    super::toggle_updates(&mut state, 0);
    assert!(!draw(&mut state).contains("Report #"));
    super::toggle_updates(&mut state, 0);
    assert!(draw(&mut state).contains("Arriving now"));
}

#[test]
fn team_updates_allow_reading_every_line_of_a_long_report_at_any_page() {
    use nit_core::state::ConsoleAction;
    let mut state = active_chat_swarm();
    state.agents.selected_mission = Some("mis-001".into());
    state.agents.console_page_height = 15;
    state
        .agents
        .messages
        .push(report(&"A long note 航行 🚢 arrives safely. ".repeat(20)));
    let expected = super::finished::rows(&state, &state.agents.messages[0], 50, Some(0));
    super::toggle_updates(&mut state, 0);
    let mut read = vec![];
    loop {
        let history = super::build_history(&state, None, 50);
        assert!(history.rows.len() <= 5);
        let heading = &history.rows[0];
        assert!(heading.text.contains("part"));
        let area = Rect::new(4, 3, 50, 20);
        for (i, row) in history.rows[..2].iter().enumerate() {
            super::finished::remember(&mut state, row, i, area, 3 + i as u16);
        }
        let cache = &state.agents.console_rows_cache;
        assert_eq!(cache.button_at(5, 3), Some(ConsoleAction::TeamUpdates(0)));
        assert_eq!(cache.button_at(53, 4), Some(ConsoleAction::Artifact(0)));
        read.extend_from_slice(&history.rows[2..]);
        assert!(read.len() < expected.len());
        let Some(next) = cache.visible_update_page(false) else {
            break;
        };
        let at = heading.text.find("Newer").unwrap();
        assert_eq!(
            cache.button_at(4 + heading.text[..at].width() as u16, 3),
            Some(ConsoleAction::UpdatePage(next))
        );
        super::page_updates(&mut state, Some(next));
    }
    assert!(read
        .iter()
        .map(|r| &r.text)
        .eq(expected[1..].iter().map(|r| &r.text)));
}

#[test]
fn team_updates_fit_narrow_headings_and_only_render_the_current_page() {
    let mut state = active_chat_swarm();
    state.agents.selected_mission = Some("mis-001".into());
    state.agents.console_page_height = 24;
    state.agents.messages = vec![report("Finished"); 2000];
    super::toggle_updates(&mut state, 0);
    super::page_updates(
        &mut state,
        Some(nit_core::state::UpdatePage {
            message: 994,
            part: 0,
            older: true,
        }),
    );
    for width in 1..=120 {
        let history = super::build_history(&state, None, width);
        assert!(history.rows.len() <= 8);
        let heading = &history.rows[0];
        assert!(heading.text.width() <= width, "{width} {}", heading.text);
        let ThreadRowKind::TeamUpdates { ref pages, .. } = heading.kind else {
            panic!()
        };
        if width >= 4 {
            assert_eq!(pages.len(), 2);
        }
        assert_eq!(
            super::updates::line(heading, &Theme::default()).to_string(),
            heading.text
        );
    }
}

#[test]
fn expanding_team_updates_keeps_live_progress_pinned_unless_scrolled_back() {
    use ratatui::{backend::TestBackend, Terminal};
    let mut state = active_chat_swarm();
    let mission = Some("mis-001".to_owned());
    state.agents.agents = vec![make_lane(
        "codex",
        "",
        "A",
        AgentLaneKind::Codex,
        AgentStatus::Idle,
    )];
    state.agents.messages.push(AgentMessage {
        agent_id: None,
        mission_id: mission.clone(),
        turn: None,
        ..chat_reply(&"Earlier instructions. ".repeat(60))
    });
    state.agents.messages.push(AgentMessage {
        kind: Some("plan".into()),
        mission_id: mission.clone(),
        ..chat_reply("Plan")
    });
    AgentBusEvent::TurnStarted {
        agent_id: "codex".into(),
        mission_id: mission.clone(),
        resume_thread_id: None,
    }
    .apply(&mut state);
    AgentBusEvent::TurnProgress {
        agent_id: "codex".into(),
        mission_id: mission,
        message: "Checking arrivals".into(),
    }
    .apply(&mut state);
    let mut terminal = Terminal::new(TestBackend::new(48, 18)).unwrap();
    let mut draw = |state: &mut AppState| {
        terminal
            .draw(|frame| {
                super::render(
                    frame,
                    frame.size(),
                    state,
                    &SwarmRuntime::default(),
                    &Theme::default(),
                );
            })
            .unwrap();
        state
            .agents
            .console_rows_cache
            .last_visible_updates()
            .unwrap()
    };
    state.agents.console_scroll = nit_core::CONSOLE_SCROLL_BOTTOM;
    let group = draw(&mut state);
    let initial = state.agents.console_max_scroll;
    assert!(initial > 2);
    super::toggle_updates(&mut state, group);
    draw(&mut state);
    assert_eq!(state.agents.console_max_scroll, initial + 1);
    assert_eq!(state.agents.console_scroll, initial + 1);
    super::toggle_updates(&mut state, group);
    draw(&mut state);
    assert_eq!(state.agents.console_scroll, initial);
    state.agents.console_scroll = initial - 2;
    super::toggle_updates(&mut state, group);
    draw(&mut state);
    assert_eq!(state.agents.console_scroll, initial - 2);
}

#[test]
fn direct_chat_and_skills_in_a_swarm_are_not_worker_output() {
    let mut state = active_chat_swarm();
    for (id, kind, text) in [
        ("codex", None, "Internal worker response"),
        ("codex#chat-clone-01", None, "Separate conversation"),
        ("nit", Some("nit-skills"), "Skills list"),
    ] {
        let mut msg = chat_reply(text);
        msg.agent_id = Some(id.into());
        msg.mission_id = Some("mis-001".into());
        msg.kind = kind.map(str::to_owned);
        state.agents.messages.push(msg);
    }
    let text = super::thread_lines_for_selection(&state, 60).join("\n");
    assert!(text.contains("Separate conversation") && text.contains("Skills list"));
    assert!(text.contains("1 team update") && !text.contains("Internal worker response"));
}

#[test]
fn swarm_chat_shows_broadcast_replies_and_folds_workers_sharing_the_prompt() {
    let mut state = active_chat_swarm();
    state.agents.messages.push(AgentMessage {
        channel: AgentChannel::Broadcast,
        mission_id: Some("mis-001".into()),
        agent_id: None,
        turn: None,
        ..chat_reply("What did you find?")
    });
    // A worker may inherit the latest prompt index without being an @all recipient.
    for (id, kind, text) in [
        ("codex", Some("broadcast-reply"), "Direct answer"),
        (
            "codex#swarm-mis-001-clone-01",
            Some("broadcast-reply"),
            "Second answer",
        ),
        ("codex", None, "Internal worker response"),
    ] {
        let mut msg = chat_reply(text);
        msg.agent_id = Some(id.into());
        msg.mission_id = Some("mis-001".into());
        msg.prompt_msg_idx = Some(0);
        msg.kind = kind.map(str::to_owned);
        state.agents.messages.push(msg);
    }
    let text = super::thread_lines_for_selection(&state, 60).join("\n");
    assert!(text.contains("Direct answer") && text.contains("Second answer"));
    assert!(text.contains("1 team update") && !text.contains("Internal worker response"));
}

#[test]
fn team_updates_stay_with_their_mission_and_do_not_hide_summary_or_error() {
    let mut state = test_state();
    state.center_tab = Some(nit_core::StationCenterTab::Chat);
    for (mission, kind) in [("a", "plan"), ("a", "plan"), ("b", "plan"), ("b", "synth")] {
        let mut msg = chat_reply(if kind == "synth" {
            "Ready to review"
        } else {
            "Internal notes"
        });
        msg.mission_id = Some(mission.into());
        msg.kind = Some(kind.into());
        state.agents.messages.push(msg);
    }
    let text = super::thread_lines_for_selection(&state, 60).join("\n");
    assert!(text.contains("2 team updates") && text.contains("1 team update"));
    assert!(text.contains("Team summary") && text.contains("Ready to review"));
    assert!(!text.contains("Internal notes"));
    super::toggle_updates(&mut state, 0);
    let open = thread_rows(&state, None, 60, false);
    let actions: Vec<_> = open
        .iter()
        .filter_map(|row| match row.kind {
            ThreadRowKind::FinishedBand { artifact, .. } => artifact,
            _ => None,
        })
        .collect();
    assert_eq!(actions, [0, 1, 3]);
}

#[test]
fn every_scroll_position_matches_the_full_transcript_with_interleaved_live_rows() {
    let rows = |s: &str| {
        s.chars()
            .map(|c| ThreadRow {
                text: c.to_string(),
                kind: ThreadRowKind::Agent,
            })
            .collect::<Vec<_>>()
    };
    let history = rows("abcde");
    let inserts = vec![
        (1, rows("12")),
        (3, rows("34")),
        (5, rows("56")),
        (5, rows("7")),
    ];
    let expected = "a12bc34de567";
    for skip in 0..=expected.len() + 1 {
        for height in 0..=expected.len() + 1 {
            let visible = super::window(&history, &inserts, skip, height);
            assert_eq!(
                visible.iter().map(|r| r.text.as_str()).collect::<String>(),
                expected.chars().skip(skip).take(height).collect::<String>()
            );
        }
    }
}

#[test]
fn composer_recipient_action_uses_the_visible_border_label_for_clicks() {
    let mut state = test_state();
    state.agents.codex_cli_available = true;
    state.center_tab = Some(nit_core::StationCenterTab::Chat);
    state.agents.agents.clear();
    state.agents.selected_agent = None;
    let swarm = SwarmRuntime::default();
    assert_eq!(
        super::recipient_action(&state, &swarm, 60),
        Some(("[Agent Ops]", " · No chat models"))
    );
    state.agents.agents.push(make_lane(
        "codex",
        "model",
        "Codex",
        AgentLaneKind::Codex,
        AgentStatus::Idle,
    ));
    for width in [14, 23, 90] {
        let area = Rect::new(7, 3, width, 16);
        let layout = super::compute_console_layout(area, &state).unwrap();
        let (label, _) =
            super::recipient_action(&state, &swarm, layout.input_chunk.width - 2).unwrap();
        let x = layout.input_chunk.x + 1;
        let y = layout.input_chunk.y;
        for column in x..x + label.len() as u16 {
            assert!(super::select_agent_button_at(
                &state, &swarm, area, column, y
            ));
        }
        assert!(!super::select_agent_button_at(
            &state,
            &swarm,
            area,
            x + label.len() as u16,
            y
        ));
        assert!(!super::select_agent_button_at(
            &state,
            &swarm,
            area,
            x,
            y + 1
        ));
    }
    state.agents.selected_agent = Some("codex".into());
    assert!(super::recipient_action(&state, &swarm, 60).is_none());
    assert_eq!(
        super::composer_title(None, None, None, Some("codex"), "", true),
        "To codex"
    );
}

#[test]
fn composer_title_respects_mentions_only_where_dispatch_can_route_them() {
    let title = |mission, draft, direct| {
        super::composer_title(None, None, mission, Some("codex"), draft, direct)
    };
    assert_eq!(title(None, "@agent claude hi", true), "To claude");
    assert_eq!(title(None, "@agent claude hi", false), "To codex");
    assert_eq!(title(None, "hello @agent claude", true), "To codex");
    assert_eq!(title(Some("m"), "@queue @task t hi", false), "To t · m");
}

#[test]
fn station_mentions_track_input_after_resize_and_keep_the_caret() {
    use super::mentions::{station_hit, Hit};
    use ratatui::{backend::TestBackend, Terminal};

    let mut state = test_state();
    state.focus = nit_core::PaneId::Notes;
    state.center_tab = Some(nit_core::StationCenterTab::Chat);
    state.agents.chat_input = "@".into();
    state.agents.chat_input_cursor = 1;
    state.metrics.frame_count = 6; // off phase of the normal blinking caret
    let swarm = SwarmRuntime::default();
    let theme = Theme::default();
    let menu = crate::composer::menu(&state, None, Some(&swarm)).unwrap();
    assert!(!menu.choices.is_empty());
    for (w, h) in [(99, 24), (32, 8), (6, 5)] {
        let area = Rect::new(8, 5, w, h);
        let mut term = Terminal::new(TestBackend::new(area.right(), area.bottom())).unwrap();
        let input = super::compute_console_layout(area, &state)
            .unwrap()
            .input_chunk;
        term.draw(|frame| {
            let caret = super::render(frame, area, &mut state, &swarm, &theme).unwrap();
            assert!(input.contains((caret.x, caret.y).into()));
        })
        .unwrap();
        let hit = |y| station_hit(area, &state, &menu, input.x, y);
        assert!(hit(input.y).is_none());
        assert!(matches!(hit(input.y - 1), Some(Hit::Item(_))));
        let y = (area.y..input.y)
            .find(|&row| matches!(hit(row), Some(Hit::Item(0))))
            .unwrap();
        assert!(matches!(hit(y - 1), Some(Hit::Header)));
        assert_eq!(
            term.backend().buffer().get(input.right() - 1, y).bg,
            theme.selection_bg
        );
    }
}

#[test]
fn chat_indicators_follow_the_visible_transcript_and_draft_separately() {
    use ratatui::{backend::TestBackend, Terminal};
    let mut terminal = Terminal::new(TestBackend::new(64, 30)).unwrap();
    let mut state = test_state();
    state.center_tab = Some(nit_core::StationCenterTab::Chat);
    let mut markers = |state: &mut AppState| {
        let mut areas = None;
        terminal
            .draw(|f| {
                super::render(
                    f,
                    f.size(),
                    state,
                    &SwarmRuntime::default(),
                    &Theme::default(),
                );
                areas = super::scroll_areas(f.size(), state);
            })
            .unwrap();
        let marker = |rect: Rect| {
            (rect.y..rect.bottom())
                .position(|y| terminal.backend().buffer().get(rect.right(), y).symbol() == "█")
        };
        let (thread, draft) = areas.unwrap();
        (marker(thread), marker(draft.area))
    };
    assert_eq!(markers(&mut state), (None, None));
    state
        .agents
        .messages
        .push(chat_reply(&"earlier\n".repeat(70)));
    state.agents.console_scroll = nit_core::CONSOLE_SCROLL_BOTTOM;
    let last = markers(&mut state);
    assert_eq!(last, (Some(state.agents.console_page_height - 1), None));
    let saved = state.agents.console_scroll - 1;
    state.agents.console_scroll = saved;
    state.agents.messages.push(chat_reply("Another answer"));
    state.agents.chat_input = "draft\n".repeat(22);
    state.agents.chat_input_scroll = 0;
    let (chat, draft) = markers(&mut state);
    assert_eq!(draft, Some(0));
    assert!(chat.unwrap() < state.agents.console_page_height - 1);
    assert_eq!(state.agents.console_scroll, saved);
    state.agents.chat_input_scroll = 4;
    let (same, draft) = markers(&mut state);
    assert_eq!(same, chat);
    assert!(draft.unwrap() > 0);
    state.agents.console_scroll = state.agents.console_max_scroll;
    state.agents.messages.push(chat_reply("Follow this"));
    assert_eq!(
        markers(&mut state).0,
        Some(state.agents.console_page_height - 1)
    );
    assert_eq!(state.agents.console_scroll, state.agents.console_max_scroll);
}
