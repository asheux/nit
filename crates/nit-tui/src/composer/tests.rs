use super::*;
use crate::swarm::{
    test_runtime_with_running_tasks, test_runtime_with_running_tasks_and_template, SwarmTemplate,
};
use nit_core::{Buffer, MultipaneState};

fn draft(text: &str) -> AppState {
    let mut state = AppState::new(
        "/work".into(),
        Buffer::empty("main", Some("/work/src/control.rs".into())),
        Buffer::empty("notes", None),
    );
    state.agents.chat_input = text.into();
    state.agents.chat_input_cursor = text.chars().count();
    state
}

fn press(state: &mut AppState, swarm: &SwarmRuntime, code: KeyCode) -> bool {
    handle_key(state, swarm, &KeyEvent::new(code, KeyModifiers::NONE))
}

#[test]
fn does_not_intercept_literal_text_commands_or_selections() {
    for input in [
        "",
        "x@y",
        "See /tmp",
        "/tmp/file",
        "literal `@file",
        "@@twice",
        "@single hello",
        "/auto",
        "/tools",
        "/tools nit_skill",
        "@abort",
        "/abort all",
        "/skills formal-verification",
    ] {
        assert!(menu(&draft(input), None, None).is_none(), "{input}");
    }
    let mut s = draft("@");
    s.agents.chat_input_selection_anchor = Some(0);
    assert!(menu(&s, None, None).is_none());
    s.agents.chat_input_selection_anchor = None;
    s.agents.artifacts_popup_open = true;
    assert!(menu(&s, None, None).is_none());
    s.agents.artifacts_popup_open = false;
    s.workspace_access = WorkspaceAccess::Pending {
        recipient: None,
        mission: None,
        root: s.workspace_root.clone(),
        draft: "@".into(),
    };
    assert!(menu(&s, None, None).is_none());
}

#[test]
fn accepts_in_the_middle_of_a_unicode_draft_without_swallowing_the_suffix() {
    let swarm = SwarmRuntime::default();
    let mut s = draft("試験 ⇢ @ctrlrs before 🛠️\nnext");
    s.agents.chat_input_cursor = "試験 ⇢ @ctrlrs".chars().count();
    assert!(press(&mut s, &swarm, KeyCode::Tab));
    assert_eq!(
        s.agents.chat_input,
        "試験 ⇢ `src/control.rs` before 🛠️\nnext"
    );
    assert_eq!(
        s.agents.chat_input_cursor,
        "試験 ⇢ `src/control.rs` ".chars().count()
    );
    assert!(s.agents.messages.is_empty());
}

#[test]
fn inline_address_keeps_the_message_and_pins_the_current_mission() {
    for template in [
        SwarmTemplate::Parallel,
        SwarmTemplate::Bulk,
        SwarmTemplate::Lab,
    ] {
        let swarm = test_runtime_with_running_tasks_and_template(
            "alpha",
            &[("builder", "integrate"), ("critic", "review")],
            template,
        );
        let mut s = draft("Please 🇰🇪 @critic check clocks");
        s.agents.selected_mission = Some("alpha".into());
        s.agents.chat_input_cursor = "Please 🇰🇪 @critic".chars().count();
        assert!(press(&mut s, &swarm, KeyCode::Enter));
        assert_eq!(s.agents.chat_input, "@task task-01 Please 🇰🇪 check clocks");
        assert_eq!(
            s.agents.swarm_draft_target.as_ref().unwrap().mission_id,
            "alpha"
        );
        assert_eq!(
            s.agents.chat_input_cursor,
            "@task task-01 Please 🇰🇪 ".chars().count()
        );
        s.agents.selected_mission = Some("beta".into());
        assert_eq!(app::followup_mission(&s, &swarm), Some("alpha"));
        assert!(s.agents.messages.is_empty());
    }
}

#[test]
fn queue_and_explicit_recipient_are_preserved() {
    let swarm = test_runtime_with_running_tasks("alpha", &[("critic", "review")]);
    let mut s = draft("@queue @task task-0");
    s.agents.selected_mission = Some("alpha".into());
    assert!(press(&mut s, &swarm, KeyCode::Tab));
    assert_eq!(s.agents.chat_input, "@queue @task task-00 ");
    s.agents.chat_input.push_str("Review @");
    s.agents.chat_input_cursor = s.agents.chat_input.chars().count();
    let m = menu(&s, None, Some(&swarm)).unwrap();
    assert!(m.choices.iter().all(|r| !r.insert.starts_with('@')));
}

#[test]
fn escape_keeps_draft_and_enter_does_not_submit_an_unmatched_address() {
    let swarm = SwarmRuntime::default();
    let mut s = draft("@agent missing");
    assert!(menu(&s, None, Some(&swarm)).unwrap().choices.is_empty());
    assert!(press(&mut s, &swarm, KeyCode::Enter));
    assert!(press(&mut s, &swarm, KeyCode::Esc));
    assert!(menu(&s, None, Some(&swarm)).is_none());
    assert_eq!(s.agents.chat_input, "@agent missing");
    assert!(s.agents.messages.is_empty());
}

#[test]
fn keyboard_navigation_tracks_the_recipient_across_roster_changes() {
    let swarm = test_runtime_with_running_tasks("alpha", &[("one", "review"), ("two", "test")]);
    let mut s = draft("@agent ");
    s.agents.selected_mission = Some("alpha".into());
    assert!(press(&mut s, &swarm, KeyCode::Up));
    let reordered = test_runtime_with_running_tasks("alpha", &[("two", "test"), ("one", "review")]);
    let m = menu(&s, None, Some(&reordered)).unwrap();
    assert_eq!(m.choices[m.selected.unwrap()].insert, "@agent two ");
    let gone = test_runtime_with_running_tasks("alpha", &[("one", "review")]);
    let m = menu(&s, None, Some(&gone)).unwrap();
    assert_eq!(m.selected, None);
    assert_eq!(m.choices.len(), 1);
    assert!(press(&mut s, &gone, KeyCode::Enter));
    let previous = s.agents.composer_selection.clone();
    assert!(press(&mut s, &gone, KeyCode::Down));
    assert_eq!(menu(&s, None, Some(&gone)).unwrap().selected, Some(0));
    s.agents.composer_selection = previous;
    assert_eq!(s.agents.chat_input, "@agent ");
    assert!(press(&mut s, &reordered, KeyCode::Enter));
    assert_eq!(s.agents.chat_input, "@agent two ");
    let repeat = KeyEvent::new_with_kind(KeyCode::Enter, KeyModifiers::NONE, KeyEventKind::Repeat);
    assert!(handle_key(&mut s, &reordered, &repeat));
}

#[test]
fn pane_completion_edits_only_the_focused_pane() {
    let swarm = SwarmRuntime::default();
    let mut s = draft("Station @");
    let pane = |id| PaneSession {
        selected_agent_id: Some("main".into()),
        chat_input: "/ski".into(),
        chat_input_cursor: 4,
        ..PaneSession::for_pane(id)
    };
    s.multipane = Some(MultipaneState {
        panes: vec![pane(0), pane(1)],
        ..Default::default()
    });
    assert!(press(&mut s, &swarm, KeyCode::Esc));
    assert!(!press(&mut s, &swarm, KeyCode::Tab));
    s.multipane.as_mut().unwrap().focused = 1;
    assert!(press(&mut s, &swarm, KeyCode::Tab));
    let mp = s.multipane.unwrap();
    assert_eq!(mp.panes[0].chat_input, "/ski");
    assert_eq!(mp.panes[1].chat_input, "/skills");
    assert_eq!(s.agents.chat_input, "Station @");
}

#[test]
fn local_command_arguments_come_from_the_actual_catalog() {
    for (input, output) in [
        ("/tools emit", "/tools emit_signal "),
        ("/skills formal", "/skills formal-verification "),
    ] {
        let mut s = draft(input);
        let swarm = SwarmRuntime::default();
        assert!(press(&mut s, &swarm, KeyCode::Tab));
        assert_eq!(s.agents.chat_input, output);
        assert!(local_reply(&s, output).is_some());
        assert!(!press(&mut s, &swarm, KeyCode::Enter));
    }
}

#[test]
fn inline_target_at_end_accepts_more_text_and_modified_enter_never_sends() {
    let swarm = test_runtime_with_running_tasks("m", &[("critic", "review")]);
    let mut s = draft("Please @critic");
    s.agents.selected_mission = Some("m".into());
    assert!(handle_key(
        &mut s,
        &swarm,
        &KeyEvent::new(KeyCode::Enter, KeyModifiers::CONTROL)
    ));
    assert_eq!(s.agents.chat_input, "Please @critic");
    assert!(press(&mut s, &swarm, KeyCode::Tab));
    assert_eq!(s.agents.chat_input, "@task task-00 Please ");
    assert_eq!(
        s.agents.chat_input_cursor,
        s.agents.chat_input.chars().count()
    );
}

#[test]
fn source_filter_excludes_similarly_named_recipients() {
    let runtime = test_runtime_with_running_tasks("one", &[("control", "test")]);
    for (query, group) in [
        ("@file:ctrlrs", "File"),
        ("@agent:control", "Agent"),
        ("@task:control", "Task"),
        ("@tool:emit", "MCP"),
        ("@skill:formal", "Skill"),
    ] {
        let mut s = draft(&format!("Review {query}"));
        s.agents.selected_mission = Some("one".into());
        let m = menu(&s, None, Some(&runtime)).unwrap();
        assert!(!m.choices.is_empty(), "{query}");
        assert!(m.choices.iter().all(|c| c.group == group), "{query}");
    }
}

#[test]
fn callsign_search_keeps_real_agent_and_task_addresses() {
    let id = "worker#swarm-mis-008-clone-321";
    let name = crate::swarm::clone_callsign(id).unwrap();
    let runtime = test_runtime_with_running_tasks("mis-008", &[(id, "review")]);
    let packed = name.replace(' ', "");
    let slug = name.replace(' ', "-");
    for (input, address) in [
        (format!("@agent {packed}"), format!("@agent {id} ")),
        (format!("@agent:{slug}"), format!("@agent {id} ")),
        (format!("@agent {id}"), format!("@agent {id} ")),
        (format!("@{packed}"), "@task task-00 ".into()),
        (format!("@task {slug}"), "@task task-00 ".into()),
    ] {
        let mut s = draft(&input);
        s.agents.selected_mission = Some("mis-008".into());
        let menu = menu(&s, None, Some(&runtime)).unwrap();
        let row = &menu.choices[0];
        assert!(
            row.label.contains(&name) || row.detail.contains(&name),
            "{row:?}"
        );
        assert!(press(&mut s, &runtime, KeyCode::Tab));
        assert_eq!(s.agents.chat_input, address, "{input}");
    }
    let shared = test_runtime_with_running_tasks("mis-008", &[(id, "review"), (id, "test")]);
    let mut s = draft(&format!("@agent {slug}"));
    s.agents.selected_mission = Some("mis-008".into());
    let rows = menu(&s, None, Some(&shared)).unwrap().choices;
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|row| row.detail.contains(&name)));
    assert_eq!(rows[0].insert, "@task task-00 ");
    assert_eq!(rows[1].insert, "@task task-01 ");
}

#[test]
fn live_team_shows_each_task_once_and_keeps_shared_owner_choices() {
    let swarm = crate::swarm::test_runtime_with_running_and_queued_tasks(
        "alpha",
        &[("engine", "review"), ("screen", "test")],
        &[("engine", "integrate")],
    );
    let mut s = draft("@");
    s.agents.selected_mission = Some("alpha".into());
    let m = menu(&s, None, Some(&swarm)).unwrap();
    let routes: Vec<_> = m
        .choices
        .iter()
        .take(3)
        .map(|c| c.insert.as_str())
        .collect();
    assert_eq!(
        routes,
        ["@task task-00 ", "@task task-01 ", "@task queued-02 "]
    );
    assert!(m.choices[3..]
        .iter()
        .all(|c| !matches!(c.group, "Agent" | "Task")));
    for input in [
        "@agent:engine",
        "Please check @agent:engine",
        "@agent engine",
    ] {
        s.agents.chat_input = input.into();
        s.agents.chat_input_cursor = input.chars().count();
        let m = menu(&s, None, Some(&swarm)).unwrap();
        let selected: Vec<_> = m.choices.iter().map(|c| c.insert.as_str()).collect();
        assert_eq!(selected, ["@task task-00 ", "@task queued-02 "]);
    }
}

#[test]
fn context_completion_preserves_punctuation_and_line_references() {
    let swarm = SwarmRuntime::default();
    let head = "文 Review @file:control.rs";
    for suffix in [", then retry", ":42", ":42:7.", "。", ");"] {
        let mut s = draft(&format!("{head}{suffix}"));
        s.agents.chat_input_cursor = head.chars().count();
        assert!(press(&mut s, &swarm, KeyCode::Tab));
        assert_eq!(
            s.agents.chat_input,
            format!("文 Review `src/control.rs`{suffix}")
        );
        assert!(s.agents.messages.is_empty());
    }
}

#[test]
fn exact_recipient_beats_a_prefix_and_scoped_ids_win_collisions() {
    let swarm = crate::swarm::test_runtime_with_running_and_queued_tasks(
        "alpha",
        &[
            ("task-01", "review"),
            ("task-00", "test"),
            ("engine-docs", "integrate"),
        ],
        &[("engine", "review")],
    );
    for (input, expected) in [
        ("@task:task-01", "@task task-01 "),
        ("@task task-00", "@task task-00 "),
        ("@agent:task-01", "@agent task-01 "),
        ("@agent task-00", "@agent task-00 "),
        ("@engine", "@task queued-03 "),
        ("@agent:engine", "@agent engine "),
        ("@tsk02", "@task task-02 "),
    ] {
        let mut s = draft(input);
        s.agents.selected_mission = Some("alpha".into());
        assert!(press(&mut s, &swarm, KeyCode::Tab));
        assert_eq!(s.agents.chat_input, expected, "{input}");
    }
}
