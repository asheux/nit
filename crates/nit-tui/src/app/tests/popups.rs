//! Popup-rendering and key-routing tests: fuzzy / help / artifacts /
//! global_archive / swarm_artifacts.

use super::*;

#[test]
fn fuzzy_popup_size_matches_preferred_when_tree_closed() {
    let state = state_for_test();
    let screen = ratatui::layout::Rect {
        x: 0,
        y: 0,
        width: 200,
        height: 60,
    };
    let expected = fuzzy_search_popup::preferred_size(screen);
    assert_eq!(fuzzy_popup_size(screen, &state), expected);
}

#[test]
fn fuzzy_popup_size_matches_preferred_when_tree_open() {
    let mut state = state_for_test();
    state.file_tree.open = true;
    let screen = ratatui::layout::Rect {
        x: 0,
        y: 0,
        width: 200,
        height: 60,
    };
    let expected = fuzzy_search_popup::preferred_size(screen);
    assert_eq!(fuzzy_popup_size(screen, &state), expected);
}

#[test]
fn global_archive_popup_enter_selects_archived_run() {
    let mut state = state_for_test_in_workspace("history-popup-select");
    state.agents.dock_tab = AgentOpsTab::Evidence;
    state.agents.selected_mission = Some("mis-888".into());
    state.agents.missions.push(MissionRecord {
        id: "mis-888".into(),
        title: "History popup".into(),
        phase: MissionPhase::Execute,
        swarm: false,
        assigned_agents: vec!["gpt-5.1-codex-mini".into()],
        status: "DONE".into(),
        updated_at: "t+0".into(),
    });
    let run_dir = state
        .workspace_root
        .join(".nit")
        .join("agents")
        .join("runs")
        .join("mis-888")
        .join("history")
        .join("00000000000000000009");
    fs::create_dir_all(&run_dir).expect("history dir");
    let run_path = run_dir.join("run.json");
    fs::write(
        &run_path,
        serde_json::json!({
            "id": "mis-888",
            "updated_at": "t+5",
            "messages": [{"at":"t+1","channel":"Agent","agent_id":"gpt-5.1-codex-mini","mission_id":"mis-888","text":"saved reply"}],
            "patches": [],
            "evidence": []
        })
        .to_string(),
    )
    .expect("write run");

    // Build global archive index and open popup.
    state.agents.global_archive_open = true;
    state.agents.global_archive_index = agent_ops_view::build_global_archive_index(&state);
    state.agents.global_archive_filtered = agent_ops_view::filter_global_archive(
        &state.agents.global_archive_index,
        "",
        SavedRunHistoryFilter::All,
    );
    state.agents.global_archive_selected = 0;

    let screen = ratatui::layout::Rect {
        x: 0,
        y: 0,
        width: 120,
        height: 40,
    };
    let theme = Theme::default();
    assert!(handle_global_archive_key(
        &KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        screen,
        &theme,
    ));
    // RAG popup stays open behind the artifact detail window.
    assert!(state.agents.global_archive_open);
    assert!(state.agents.artifacts_popup_open);
    // The opened entry is stored for direct run.json loading; the Evidence
    // tab context (artifacts_selected_saved_run_path) is NOT changed.
    assert!(state.agents.global_archive_opened_entry.is_some());
    assert_eq!(
        state
            .agents
            .global_archive_opened_entry
            .as_ref()
            .unwrap()
            .run_path,
        run_path.to_string_lossy().as_ref()
    );
}

#[test]
fn global_archive_popup_filter_hotkeys_update_visible_scope() {
    let mut state = state_for_test_in_workspace("history-popup-filter-hotkeys");
    state.agents.selected_mission = Some("mis-889".into());
    state.agents.missions.push(MissionRecord {
        id: "mis-889".into(),
        title: "History filter keys".into(),
        phase: MissionPhase::Execute,
        swarm: false,
        assigned_agents: vec!["gpt-5.1-codex-mini".into()],
        status: "DONE".into(),
        updated_at: "t+0".into(),
    });
    let now_micros = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_micros();
    for archive_micros in [
        now_micros.saturating_sub(3 * 24 * 60 * 60 * 1_000_000),
        now_micros.saturating_sub(60 * 60 * 1_000_000),
    ] {
        let run_dir = state
            .workspace_root
            .join(".nit/agents/runs/mis-889/history")
            .join(format!("{archive_micros:020}"));
        fs::create_dir_all(&run_dir).expect("history dir");
        fs::write(
            run_dir.join("run.json"),
            serde_json::json!({
                "id": "mis-889",
                "updated_at": "t+1",
                "messages": [],
                "patches": [],
                "evidence": []
            })
            .to_string(),
        )
        .expect("write run");
    }

    // Build global archive index and open popup.
    state.agents.global_archive_open = true;
    state.agents.global_archive_index = agent_ops_view::build_global_archive_index(&state);
    state.agents.global_archive_filtered = agent_ops_view::filter_global_archive(
        &state.agents.global_archive_index,
        "",
        SavedRunHistoryFilter::All,
    );
    let all_count = state.agents.global_archive_filtered.len();

    let screen = ratatui::layout::Rect {
        x: 0,
        y: 0,
        width: 120,
        height: 40,
    };
    let theme = Theme::default();
    // 'd' applies LastDay filter (query is empty so shortcut works).
    assert!(handle_global_archive_key(
        &KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE),
        &mut state,
        screen,
        &theme,
    ));
    assert_eq!(
        state.agents.global_archive_filter,
        SavedRunHistoryFilter::LastDay
    );
    // After filtering to LastDay, fewer entries should be visible.
    assert!(state.agents.global_archive_filtered.len() <= all_count);
}

#[test]
fn global_archive_popup_fuzzy_search_filters_entries() {
    let mut state = state_for_test_in_workspace("history-popup-search");
    state.agents.missions.push(MissionRecord {
        id: "mis-890".into(),
        title: "Fix auth bug".into(),
        phase: MissionPhase::Execute,
        swarm: false,
        assigned_agents: vec!["codex-1".into()],
        status: "DONE".into(),
        updated_at: "t+0".into(),
    });
    let run_dir = state
        .workspace_root
        .join(".nit/agents/runs/mis-890/history/00000000000000000009");
    fs::create_dir_all(&run_dir).expect("history dir");
    fs::write(
        run_dir.join("run.json"),
        serde_json::json!({
            "id": "mis-890",
            "updated_at": "t+5",
            "messages": [
                {"at":"t+1","channel":"Agent","text":"Please fix the auth bug"},
                {"at":"t+2","channel":"Agent","agent_id":"codex-1","mission_id":"mis-890","text":"Fixed the authentication issue"},
                {"at":"t+3","channel":"Agent","text":"please check 世界.txt"}
            ],
            "patches": [],
            "evidence": []
        })
        .to_string(),
    )
    .expect("write run");

    // Build index.
    state.agents.global_archive_index = agent_ops_view::build_global_archive_index(&state);
    assert!(!state.agents.global_archive_index.is_empty());

    // No query: all entries.
    let all = agent_ops_view::filter_global_archive(
        &state.agents.global_archive_index,
        "",
        SavedRunHistoryFilter::All,
    );
    assert!(all.len() >= 3); // At least the 3 messages.

    // Fuzzy query "auth": should match.
    let filtered = agent_ops_view::filter_global_archive(
        &state.agents.global_archive_index,
        "auth",
        SavedRunHistoryFilter::All,
    );
    assert!(!filtered.is_empty());
    assert!(filtered.len() <= all.len());

    // A literal part of a longer term can have no BM25 hits and a negative fuzzy score.
    let index = &state.agents.global_archive_index;
    for query in ["世", "世界"] {
        let hits = agent_ops_view::filter_global_archive(index, query, SavedRunHistoryFilter::All);
        assert_eq!(hits.len(), 1, "query: {query}");
        assert!(index[hits[0].1].preview.contains("世界.txt"));
    }

    // Fuzzy query "zzzznonexistent": should match nothing.
    let empty = agent_ops_view::filter_global_archive(
        &state.agents.global_archive_index,
        "zzzznonexistent",
        SavedRunHistoryFilter::All,
    );
    assert!(empty.is_empty());
}

#[test]
fn global_archive_popup_esc_clears_query_then_closes() {
    let mut state = state_for_test_in_workspace("history-popup-esc");
    state.agents.global_archive_open = true;
    state.agents.global_archive_query = "test".into();

    let screen = ratatui::layout::Rect {
        x: 0,
        y: 0,
        width: 120,
        height: 40,
    };
    let theme = Theme::default();
    // First Esc clears query.
    assert!(handle_global_archive_key(
        &KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        &mut state,
        screen,
        &theme,
    ));
    assert!(state.agents.global_archive_open); // Still open.
    assert!(state.agents.global_archive_query.is_empty());

    // Second Esc closes.
    assert!(handle_global_archive_key(
        &KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        &mut state,
        screen,
        &theme,
    ));
    assert!(!state.agents.global_archive_open);
}

#[test]
fn help_popup_scroll_clamps_before_moving_back_up() {
    let mut state = state_for_test();
    state.show_help = true;
    let theme = Theme::default();
    let screen = ratatui::layout::Rect {
        x: 0,
        y: 0,
        width: 120,
        height: 36,
    };
    let (max_scroll, _) = help_popup_scroll_metrics(screen, &theme);
    state.help_scroll = max_scroll.saturating_add(25);

    assert!(handle_help_popup_key(
        &KeyEvent::new(KeyCode::Up, KeyModifiers::NONE),
        &mut state,
        screen,
        &theme,
    ));
    assert_eq!(state.help_scroll, max_scroll.saturating_sub(1));
}

#[test]
fn restored_prompt_ignores_edits_and_closes_on_q_while_replies_accept_q() {
    let (_workspace, mut state) = isolated_test_state();
    state.agents.selected_agent = Some("local".into());
    state.agents.dock_tab = AgentOpsTab::Evidence;
    let run = state.workspace_root.join(".nit/agents/ad-hoc/local");
    fs::create_dir_all(&run).unwrap();
    fs::write(
        run.join("run.json"),
        serde_json::json!({
            "messages": [{"at": "t+1", "channel": "Agent", "agent_id": null,
                          "mission_id": null, "text": "Which tests cover this change?"}]
        })
        .to_string(),
    )
    .unwrap();

    let mut swarm = SwarmRuntime::default();
    let mut press = |state: &mut AppState, code| {
        assert!(handle_artifacts_popup_key(
            &KeyEvent::new(code, KeyModifiers::NONE),
            state,
            &mut swarm,
            &mut crate::shadow::ShadowRuntime::default(),
            &mut VitalsState::default(),
            None,
            None,
            &mut None,
            ratatui::layout::Rect::new(0, 0, 120, 36),
            &Theme::default(),
        ));
    };
    state.agents.artifacts_popup_open = true;
    press(&mut state, KeyCode::Char('x'));
    press(&mut state, KeyCode::Enter);
    assert!(state.agents.artifacts_popup_open);
    assert!(state.agents.artifacts_popup_chat_input.is_empty());
    press(&mut state, KeyCode::Char('q'));
    assert!(!state.agents.artifacts_popup_open);
    state.agents.artifacts_popup_open = true;
    press(&mut state, KeyCode::Esc);
    assert!(!state.agents.artifacts_popup_open);

    state.agents.messages.push(AgentMessage {
        at: "t+2".into(),
        channel: AgentChannel::Agent,
        agent_id: Some("local".into()),
        mission_id: None,
        text: "See tests.".into(),
        prompt_msg_idx: None,
        turn: None,
        kind: None,
    });
    state.agents.artifacts_popup_open = true;
    state.agents.artifacts_popup_reply_idx = Some(0);
    press(&mut state, KeyCode::Char('q'));
    assert!(state.agents.artifacts_popup_open);
    assert_eq!(state.agents.artifacts_popup_chat_input, "q");
    press(&mut state, KeyCode::Esc);
    assert!(!state.agents.artifacts_popup_open);

    // The archive can display a prompt over an unrelated live reply.
    state.agents.global_archive_open = true;
    state.agents.global_archive_opened_entry = agent_ops_view::build_global_archive_index(&state)
        .into_iter()
        .find(|entry| entry.kind == "PROMPT");
    assert!(state.agents.global_archive_opened_entry.is_some());
    state.agents.artifacts_popup_open = true;
    press(&mut state, KeyCode::Char('q'));
    assert!(!state.agents.artifacts_popup_open);
    assert!(state.agents.global_archive_opened_entry.is_none());
    assert!(state.agents.global_archive_open);
}

#[test]
fn artifact_paste_only_edits_a_visible_reply_box() {
    let mut state = state_for_test();
    let swarm = SwarmRuntime::default();
    state.agents.messages.push(AgentMessage {
        at: "t+1".into(),
        channel: AgentChannel::Agent,
        agent_id: None,
        mission_id: None,
        text: "Which test?".into(),
        prompt_msg_idx: None,
        turn: None,
        kind: None,
    });
    state.agents.artifacts_popup_open = true;
    state.agents.artifacts_popup_reply_idx = Some(0);
    state.agents.artifacts_popup_chat_input = "draft".into();
    state.agents.artifacts_popup_chat_cursor = 5;
    state.agents.artifacts_popup_chat_selection_anchor = Some(0);
    assert!(!paste_artifact_reply(&mut state, &swarm, "ignored"));
    assert_eq!(state.agents.artifacts_popup_chat_input, "draft");
    assert_eq!(state.agents.artifacts_popup_chat_selection_anchor, Some(0));

    state.agents.messages[0].agent_id = Some("local".into());
    assert!(paste_artifact_reply(&mut state, &swarm, "line 1\nline 2"));
    assert_eq!(state.agents.artifacts_popup_chat_input, "line 1\nline 2");
    assert_eq!(state.agents.artifacts_popup_chat_selection_anchor, None);
    assert_eq!(state.agents.artifacts_popup_chat_cursor, 13);
}

#[test]
fn artifacts_popup_scroll_clamps_before_moving_back_up() {
    let mut state = state_for_test();
    state.agents.artifacts_popup_open = true;
    state.agents.selected_agent = Some("planner".into());
    state.agents.agents.push(nit_core::AgentLane {
        id: "planner".into(),
        role: "Planner".into(),
        lane: "Local".into(),
        kind: nit_core::AgentLaneKind::Mock,
        status: nit_core::AgentStatus::Idle,
        heartbeat_age_secs: 0,
        queue_len: 0,
        current_mission: None,
        shadow: false,
        last_message: String::new(),
    });
    state.agents.messages.push(AgentMessage {
        at: "10:00:00".into(),
        channel: AgentChannel::Agent,
        agent_id: None,
        mission_id: None,
        text: (0..80).map(|idx| format!("prompt-line-{idx}\n")).collect(),
        prompt_msg_idx: None,
        turn: None,
        kind: None,
    });

    let theme = Theme::default();
    let screen = ratatui::layout::Rect {
        x: 0,
        y: 0,
        width: 120,
        height: 36,
    };
    let mut swarm = SwarmRuntime::default();
    let (max_scroll, _) = artifacts_popup_scroll_metrics(&state, &swarm, screen, &theme);
    state.agents.artifacts_popup_scroll = max_scroll.saturating_add(25);
    // Simulate what `artifacts_popup::render` does on each frame: cache the
    // current max_scroll and clamp the stored scroll. The scroll handlers now
    // rely on this cache (updated per render) instead of rebuilding the rendered
    // markdown on every keystroke.
    state.agents.artifacts_popup_last_max_scroll = max_scroll;
    state.agents.artifacts_popup_scroll = state.agents.artifacts_popup_scroll.min(max_scroll);

    let mut vitals = VitalsState::default();
    let mut clipboard = None;
    let mut shadow = crate::shadow::ShadowRuntime::default();
    // Ctrl+Up scrolls the content by the fast scroll step (plain Up navigates
    // the input cursor). Matches the editor's wheel step so keyboard nav feels
    // as fast as mouse-wheel scrolling.
    assert!(handle_artifacts_popup_key(
        &KeyEvent::new(KeyCode::Up, KeyModifiers::CONTROL),
        &mut state,
        &mut swarm,
        &mut shadow,
        &mut vitals,
        None,
        None,
        &mut clipboard,
        screen,
        &theme,
    ));
    assert_eq!(
        state.agents.artifacts_popup_scroll,
        max_scroll.saturating_sub(3)
    );
}

/// The forward-at-max clamp must hold on the very first wheel event even when
/// the cached `artifacts_popup_last_max_scroll` is still `usize::MAX` (i.e. no
/// render has run yet since the popup opened). Otherwise a burst of wheel-down
/// events would over-inflate the scroll offset past the real max, and a
/// subsequent reverse wheel would appear stuck until the inflation unwound.
#[test]
fn artifacts_popup_wheel_clamps_forward_at_max_and_allows_reverse() {
    let mut state = state_for_test();
    state.agents.artifacts_popup_open = true;
    state.agents.selected_agent = Some("planner".into());
    state.agents.agents.push(nit_core::AgentLane {
        id: "planner".into(),
        role: "Planner".into(),
        lane: "Local".into(),
        kind: nit_core::AgentLaneKind::Mock,
        status: nit_core::AgentStatus::Idle,
        heartbeat_age_secs: 0,
        queue_len: 0,
        current_mission: None,
        shadow: false,
        last_message: String::new(),
    });
    state.agents.messages.push(AgentMessage {
        at: "10:00:00".into(),
        channel: AgentChannel::Agent,
        agent_id: None,
        mission_id: None,
        text: (0..80).map(|idx| format!("prompt-line-{idx}\n")).collect(),
        prompt_msg_idx: None,
        turn: None,
        kind: None,
    });

    // Cache is still the sentinel — simulates "no render has run yet since
    // popup open". The first wheel event must compute metrics inline and
    // clamp forward; reverse must work without being blocked by inflation.
    assert_eq!(
        state.agents.artifacts_popup_last_max_scroll,
        usize::MAX,
        "cache starts as sentinel",
    );

    let theme = Theme::default();
    let screen = ratatui::layout::Rect {
        x: 0,
        y: 0,
        width: 120,
        height: 36,
    };
    let swarm = SwarmRuntime::default();
    let (expected_max, _) = artifacts_popup_scroll_metrics(&state, &swarm, screen, &theme);
    assert!(
        expected_max > 0,
        "content must actually be scrollable for this test to be meaningful",
    );

    let area = dynamic_popup_rect(
        screen,
        crate::widgets::artifacts_popup::preferred_size(screen),
    );
    let wheel_down = MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: area.x.saturating_add(2),
        row: area.y.saturating_add(2),
        modifiers: KeyModifiers::NONE,
    };
    let wheel_up = MouseEvent {
        kind: MouseEventKind::ScrollUp,
        column: area.x.saturating_add(2),
        row: area.y.saturating_add(2),
        modifiers: KeyModifiers::NONE,
    };

    let mut fuzzy_runtime =
        FuzzySearchRuntime::new(&Theme::default(), state.settings.highlight.clone());
    let mut input_state = InputState::new();
    let mut clipboard = None;

    // Burst of wheel-down events well past the real max. The fallback path
    // (cache == usize::MAX) must compute metrics inline on the first event
    // and populate the cache, so subsequent events clamp at `expected_max`.
    for _ in 0..(expected_max + 25) {
        assert!(handle_mouse_event(
            wheel_down,
            screen,
            &mut state,
            &mut fuzzy_runtime,
            &mut input_state,
            &mut clipboard,
            &theme,
        ));
    }
    assert_eq!(
        state.agents.artifacts_popup_scroll, expected_max,
        "forward wheel past max must clamp at max_scroll, not inflate",
    );
    assert_eq!(
        state.agents.artifacts_popup_last_max_scroll, expected_max,
        "cache must be populated after first wheel event",
    );

    // Reverse wheel: must decrease from max immediately (not stuck).
    assert!(handle_mouse_event(
        wheel_up,
        screen,
        &mut state,
        &mut fuzzy_runtime,
        &mut input_state,
        &mut clipboard,
        &theme,
    ));
    assert!(
        state.agents.artifacts_popup_scroll < expected_max,
        "reverse wheel from max must actually decrease the scroll offset",
    );
}

#[test]
fn swarm_artifacts_popup_follows_completed_clone_task() {
    let (workspace, mut state) = isolated_test_state();
    // The initial verification card requires a detected gate bundle.
    std::fs::write(workspace.path().join("Cargo.toml"), "[workspace]\n").unwrap();
    state.agents.messages.clear();
    state.agents.missions.clear();
    state.agents.agents.clear();
    state.agents.ops_viewport_width = 120;
    state.agents.artifacts_popup_open = true;
    state.agents.artifacts_selected = 0;
    state.agents.agents.push(nit_core::AgentLane {
        id: "planner".into(),
        role: "Planner".into(),
        lane: "Codex".into(),
        kind: nit_core::AgentLaneKind::Codex,
        status: nit_core::AgentStatus::Idle,
        heartbeat_age_secs: 0,
        queue_len: 0,
        current_mission: None,
        shadow: false,
        last_message: String::new(),
    });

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
    let planner_outcome = swarm.handle_event_outcome(&mut state, &planner_event);
    assert_eq!(planner_outcome.dispatches.len(), 1);
    assert!(matches!(
        agent_ops_view::artifacts_popup_ref(&state, &swarm, 120),
        Some(agent_ops_view::ArtifactsPopupRef::SwarmVerify { mission_id: ref mid })
            if mid == &mission_id
    ));

    let clone_event = AgentBusEvent::TurnCompleted {
        agent_id: clone_id,
        mission_id: Some(mission_id.clone()),
        thread_id: Some("thr-clone".into()),
        token_count: None,
        message: "clone output\n<SWARM_TASK_COMPLETE>".into(),
    };
    clone_event.apply(&mut state);
    let clone_outcome = swarm.handle_event_outcome(&mut state, &clone_event);
    state.agents.artifacts_popup_open = false;
    state.agents.dock_tab = nit_core::AgentOpsTab::Roster;
    state.agents.artifacts_popup_scroll = 9;
    let selected = state.agents.artifacts_selected;
    maybe_follow_swarm_artifact_in_popup(&mut state, &swarm, clone_outcome.artifact_focus.as_ref());
    assert_eq!(state.agents.artifacts_selected, selected);
    assert_eq!(state.agents.artifacts_popup_scroll, 9);
    state.agents.artifacts_popup_open = true;
    maybe_follow_swarm_artifact_in_popup(&mut state, &swarm, clone_outcome.artifact_focus.as_ref());

    assert!(matches!(
        agent_ops_view::artifacts_popup_ref(&state, &swarm, 120),
        Some(agent_ops_view::ArtifactsPopupRef::SwarmTask {
            mission_id: ref mid,
            ref task_id,
        }) if mid == &mission_id && task_id == "t1"
    ));
    assert_eq!(state.agents.artifacts_popup_scroll, 0);
}

#[test]
fn swarm_artifacts_popup_follows_final_report() {
    let workspace = tempfile::tempdir().unwrap();
    let editor = nit_core::Buffer::from_str("editor", "", None);
    let notes = nit_core::Buffer::from_str("notes", "", None);
    let mut state = AppState::new(workspace.path().to_path_buf(), editor, notes);
    let config_dir = state.workspace_root.join(".nit");
    std::fs::create_dir_all(&config_dir).unwrap();
    std::fs::write(
        config_dir.join("config.toml"),
        "[[swarm.gates.custom]]\nname = 'tests'\ncommand = 'cargo test'\n",
    )
    .unwrap();
    state.agents.messages.clear();
    state.agents.missions.clear();
    state.agents.agents.clear();
    state.agents.ops_viewport_width = 120;
    state.agents.artifacts_popup_open = true;
    state.agents.artifacts_selected = 0;
    state.agents.agents.push(nit_core::AgentLane {
        id: "planner".into(),
        role: "Planner".into(),
        lane: "Codex".into(),
        kind: nit_core::AgentLaneKind::Codex,
        status: nit_core::AgentStatus::Idle,
        heartbeat_age_secs: 0,
        queue_len: 0,
        current_mission: None,
        shadow: false,
        last_message: String::new(),
    });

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
        message: "clone output\n<SWARM_TASK_COMPLETE>".into(),
    };
    clone_event.apply(&mut state);
    let clone_outcome = swarm.handle_event_outcome(&mut state, &clone_event);
    maybe_follow_swarm_artifact_in_popup(&mut state, &swarm, clone_outcome.artifact_focus.as_ref());

    assert!(matches!(
        agent_ops_view::artifacts_popup_ref(&state, &swarm, 120),
        Some(agent_ops_view::ArtifactsPopupRef::SwarmTask {
            mission_id: ref mid,
            ref task_id,
        }) if mid == &mission_id && task_id == "t1"
    ));

    assert_eq!(clone_outcome.dispatches.len(), 1);
    assert_eq!(clone_outcome.dispatches[0].agent_id, clone_id);
    let verify_event = AgentBusEvent::TurnCompleted {
        agent_id: clone_id.clone(),
        mission_id: Some(mission_id.clone()),
        thread_id: Some("thr-verify".into()),
        token_count: None,
        message: r#"{"overall_ok":true,"gates":[{"name":"tests","command":"cargo test","ok":true,"status":"pass"}]}"#.into(),
    };
    verify_event.apply(&mut state);
    let verify_outcome = swarm.handle_event_outcome(&mut state, &verify_event);
    assert_eq!(verify_outcome.dispatches.len(), 1);
    assert_eq!(verify_outcome.dispatches[0].agent_id, "planner");

    let report_event = AgentBusEvent::TurnCompleted {
        agent_id: "planner".into(),
        mission_id: Some(mission_id.clone()),
        thread_id: None,
        token_count: None,
        message: "# Final Report\n\nShip it.\n".into(),
    };
    report_event.apply(&mut state);
    let report_outcome = swarm.handle_event_outcome(&mut state, &report_event);
    assert_eq!(swarm.completion_label(&mission_id), Some("Done"));
    maybe_follow_swarm_artifact_in_popup(
        &mut state,
        &swarm,
        report_outcome.artifact_focus.as_ref(),
    );

    assert!(matches!(
        report_outcome.artifact_focus,
        Some(SwarmArtifactFocus::Report { mission_id: ref mid }) if mid == &mission_id
    ));
    assert!(matches!(
        agent_ops_view::artifacts_popup_ref(&state, &swarm, 120),
        Some(agent_ops_view::ArtifactsPopupRef::SwarmReport { mission_id: ref mid })
            if mid == &mission_id
    ));
    assert_eq!(state.agents.artifacts_popup_scroll, 0);
}

#[test]
fn fuzzy_mode_switch_rejects_pending_results_and_preview() {
    use crate::fuzzy_preview_runner::{PreviewEvent, PreviewModel};
    use crate::fuzzy_search_runner::{ContentEvent, FuzzyEvent};

    let mut state = state_for_test();
    let mut runtime = FuzzySearchRuntime::new(&Theme::default(), state.settings.highlight.clone());
    let mut reader = markdown::Reader::default();
    let mut syntax = SyntaxRuntime::new(state.settings.highlight.clone());
    state.fuzzy_search.open = true;
    state.fuzzy_search.mode = SearchMode::Files;
    let preview_generation = runtime.preview_gen;
    let file_generation = runtime.file_gen;
    let tab = KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE);
    let screen = ratatui::layout::Rect::new(0, 0, 100, 40);
    assert!(file_tree_fuzzy::handle_fuzzy_search_key(
        &tab,
        &mut state,
        &mut syntax,
        &mut runtime,
        &mut reader,
        screen
    ));
    state.fuzzy_search.selected = 3;
    file_tree_fuzzy::handle_fuzzy_file_event(
        &mut state,
        &mut runtime,
        FuzzyEvent::ResultsReplace {
            generation: file_generation,
            results: vec![],
            total_indexed: 0,
            total_matches: 0,
            duration_ms: 1,
        },
    );
    assert_eq!(state.fuzzy_search.selected, 3);
    file_tree_fuzzy::handle_fuzzy_preview_event(
        &mut state,
        &mut runtime,
        PreviewEvent::Ready {
            generation: preview_generation,
            model: PreviewModel {
                path: "old.rs".into(),
                start_line: 0,
                anchor_line: 0,
                truncated: false,
                lines: vec![].into(),
            },
        },
    );
    assert!(runtime.preview_model.is_none());

    let content_generation = runtime.content_gen;
    assert!(file_tree_fuzzy::handle_fuzzy_search_key(
        &tab,
        &mut state,
        &mut syntax,
        &mut runtime,
        &mut reader,
        screen
    ));
    // The replacement file query is still pending. A late content event
    // must leave its status intact, even if the content scan failed.
    assert!(state.fuzzy_search.searching);
    let status = state.fuzzy_search.status_msg.clone();
    file_tree_fuzzy::handle_fuzzy_content_event(
        &mut state,
        &mut runtime,
        ContentEvent::Error {
            generation: content_generation,
            message: "superseded".into(),
        },
    );
    assert!(state.fuzzy_search.searching);
    assert_eq!(state.fuzzy_search.status_msg, status);
    runtime.shutdown();
}

#[test]
fn fuzzy_missing_content_match_preserves_cursor_and_picker() {
    let mut state = state_for_test_in_workspace("missing-content-result");
    let mut runtime = FuzzySearchRuntime::new(&Theme::default(), state.settings.highlight.clone());
    let mut reader = markdown::Reader::default();
    let mut syntax = SyntaxRuntime::new(state.settings.highlight.clone());
    state.fuzzy_search.open = true;
    state.fuzzy_search.mode = SearchMode::Content;
    state
        .fuzzy_search
        .match_results
        .push(nit_core::SearchResultMatch {
            rel_path: "deleted.rs".into(),
            abs_path: state.workspace_root.join("deleted.rs"),
            line: 8,
            col: 20,
            snippet: "needle".into(),
            match_start: 0,
            match_len: 6,
        });
    let cursor = state.editor_buffer().cursor;
    file_tree_fuzzy::handle_fuzzy_search_key(
        &KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        &mut syntax,
        &mut runtime,
        &mut reader,
        ratatui::layout::Rect::new(0, 0, 100, 40),
    );
    assert_eq!(state.editor_buffer().cursor, cursor);
    assert!(state.fuzzy_search.open);
    assert!(state.fuzzy_search.status_msg.contains("Open failed"));
    // The indexed position is stale even after the file reappears.
    let restored = state.workspace_root.join("deleted.rs");
    fs::write(&restored, "αβ").unwrap();
    file_tree_fuzzy::handle_fuzzy_search_key(
        &KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        &mut state,
        &mut syntax,
        &mut runtime,
        &mut reader,
        ratatui::layout::Rect::new(0, 0, 100, 40),
    );
    assert!(!state.fuzzy_search.open);
    assert_eq!(state.editor_buffer().path(), Some(&restored));
    assert_eq!(state.editor_buffer().cursor, nit_core::Cursor::new(0, 2));
    runtime.shutdown();
    fs::remove_dir_all(&state.workspace_root).unwrap();
}

#[test]
fn fuzzy_mouse_and_paging_use_the_actual_result_rows_after_resize() {
    let mut state = state_for_test();
    state.fuzzy_search.open = true;
    let mut runtime = FuzzySearchRuntime::new(&Theme::default(), state.settings.highlight.clone());
    let mut reader = markdown::Reader::default();
    let mut syntax = SyntaxRuntime::new(state.settings.highlight.clone());
    state.fuzzy_search.file_results = (0..90)
        .map(|i| nit_core::SearchResultFile {
            rel_path: format!("{i}.txt"),
            abs_path: format!("{i}.txt").into(),
            score: 0,
            matched_indices: vec![],
        })
        .collect();
    for (w, h) in [(292, 71), (80, 22), (120, 36)] {
        let screen = Rect::new(0, 0, w, h);
        let panes = fuzzy_search_popup::areas(
            dynamic_popup_rect(screen, fuzzy_popup_size(screen, &state)),
            SearchMode::Files,
        );
        let rows = panes.results;
        state.fuzzy_search.selected = 89;
        state.fuzzy_search.scroll_offset = 89;
        let click = |row| MouseEvent {
            kind: MouseEventKind::Down(crossterm::event::MouseButton::Left),
            column: rows.x + 2,
            row,
            modifiers: KeyModifiers::NONE,
        };
        handle_fuzzy_search_mouse_down(click(rows.y - 1), screen, &mut state, &mut runtime);
        assert_eq!(state.fuzzy_search.selected, 89);
        handle_fuzzy_search_mouse_down(click(rows.y), screen, &mut state, &mut runtime);
        assert_eq!(state.fuzzy_search.selected, 90 - rows.height as usize);
        handle_fuzzy_search_key(
            &KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE),
            &mut state,
            &mut syntax,
            &mut runtime,
            &mut reader,
            screen,
        );
        assert_eq!(state.fuzzy_search.selected, 90 - 2 * rows.height as usize);
        handle_fuzzy_search_mouse_down(click(rows.bottom() - 1), screen, &mut state, &mut runtime);
        assert_eq!(
            state.fuzzy_search.selected,
            state.fuzzy_search.scroll_offset + rows.height as usize - 1
        );
    }
    runtime.shutdown();
}

#[test]
fn fuzzy_controls_and_paste_keep_the_active_mode_and_query_in_sync() {
    let (workspace, mut state) = isolated_test_state();
    state
        .fuzzy_search
        .open(SearchMode::Files, workspace.path().to_owned());
    let mut runtime = FuzzySearchRuntime::new(&Theme::default(), state.settings.highlight.clone());
    let mut syntax = SyntaxRuntime::new(state.settings.highlight.clone());
    let screen = Rect::new(0, 0, 124, 36);
    let panes = fuzzy_search_popup::areas(
        dynamic_popup_rect(screen, fuzzy_popup_size(screen, &state)),
        SearchMode::Files,
    );
    for (control, area) in panes.controls() {
        let click = MouseEvent {
            kind: MouseEventKind::Down(crossterm::event::MouseButton::Left),
            column: area.x,
            row: area.y,
            modifiers: KeyModifiers::NONE,
        };
        handle_fuzzy_search_mouse_down(click, screen, &mut state, &mut runtime);
        if let fuzzy_search_popup::Control::Mode(mode) = control {
            assert_eq!(state.fuzzy_search.mode, mode);
        }
    }
    assert!(state.fuzzy_search.show_hidden && state.fuzzy_search.show_ignored);
    assert!(!state.fuzzy_search.searching);
    assert_eq!(state.fuzzy_search.status_msg, "Case sensitive");
    assert_eq!(runtime.index_gen, 4);
    handle_paste_event(
        "first\r\nsecond",
        &mut state,
        &mut syntax,
        &mut runtime,
        &mut VitalsState::default(),
    );
    assert_eq!(state.fuzzy_search.query, "first");
    assert!(state.fuzzy_search.searching);
    runtime.shutdown();
}

#[test]
fn fuzzy_query_shares_pending_index_and_rechecks_the_watcher_revision() {
    let (workspace, mut state) = isolated_test_state();
    state
        .fuzzy_search
        .open(SearchMode::Files, workspace.path().to_owned());
    let mut runtime = FuzzySearchRuntime::new(&Theme::default(), state.settings.highlight.clone());
    runtime.tick_open(&mut state);
    let first = runtime.index_gen;
    runtime.run_search_for_mode(&mut state);
    assert_eq!(runtime.index_gen, first);
    handle_fuzzy_index_event(
        &mut state,
        &mut runtime,
        IndexEvent::Done {
            generation: first,
            total_files: 3300,
            duration_ms: 10,
        },
    );
    let generation = runtime.file_gen;
    handle_fuzzy_file_event(
        &mut state,
        &mut runtime,
        FuzzyEvent::ResultsAppend {
            generation,
            results: vec![],
            total_indexed: 2000,
        },
    );
    assert_eq!(state.fuzzy_search.status_msg, "3300 files · showing 2000");
    state.fuzzy_search.invalidate_paths();
    runtime.switch_mode(&mut state, SearchMode::Content);
    assert_ne!(runtime.index_gen, first);
    let generation = runtime.index_gen;
    handle_fuzzy_index_event(
        &mut state,
        &mut runtime,
        IndexEvent::Done {
            generation,
            total_files: 3301,
            duration_ms: 1,
        },
    );
    assert_eq!(state.fuzzy_search.status_msg, "Case sensitive");
    runtime.shutdown();
}
