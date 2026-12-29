use super::*;
use crate::swarm::test_fixtures::{merge_single_mission_runtime, test_runtime_with_running_tasks};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use nit_core::Buffer;

const MID: &str = "mis-001";

fn mission(mid: &str, root: &Path) -> SwarmRuntime {
    let mut swarm = test_runtime_with_running_tasks(
        mid,
        &[
            ("engine", "integrate"),
            ("screen", "integrate"),
            ("audit", "review"),
            ("qa", "test"),
        ],
    );
    swarm.set_test_workspace(mid, root);
    let tasks = &mut swarm.runs.get_mut(mid).unwrap().tasks;
    tasks[0].title = "Simulation".into();
    tasks[1].title = "Terminal".into();
    tasks[0].writes = true;
    tasks[1].writes = true;
    swarm
}

fn fixture() -> (SwarmRuntime, AppState, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let mut state = AppState::new(
        dir.path().into(),
        Buffer::empty("editor", None),
        Buffer::empty("notes", None),
    );
    state.agents.selected_mission = Some(MID.into());
    (mission(MID, dir.path()), state, dir)
}

fn send(swarm: &mut SwarmRuntime, state: &mut AppState) -> bool {
    crate::app::submit_chat_input_and_dispatch(
        state,
        &mut crate::vitals::VitalsState::default(),
        None,
        None,
        swarm,
        &mut crate::shadow::ShadowRuntime::default(),
    )
}

#[test]
fn writer_topics_and_role_addresses_resolve_only_one_live_task() {
    let (mut swarm, state, _dir) = fixture();
    for (text, id) in [
        ("Fix the simulation", "task-00"),
        ("Use C17 for the terminal", "task-01"),
        ("How does the Terminal work?", "task-01"),
        ("Please ask the reviewer to inspect src/core.c", "task-02"),
        ("Tester, check the simulation", "task-03"),
        ("Tell task-01 to continue", "task-01"),
    ] {
        let (task, _) = swarm.infer_followup(&state, MID, text).unwrap().unwrap();
        assert_eq!(task, id, "{text}");
    }
    assert!(swarm.infer_followup(&state, MID, "Use C17").is_err());
    let tasks = &mut swarm.runs.get_mut(MID).unwrap().tasks;
    tasks[0].title = "Canal simulation".into();
    tasks[1].title = "Canal terminal".into();
    assert_eq!(
        swarm
            .infer_followup(&state, MID, "Fix the canal terminal")
            .unwrap(),
        Some(("task-01".into(), "task topic"))
    );
    swarm.runs.get_mut(MID).unwrap().tasks[1].writes = false;
    assert_eq!(
        swarm.infer_followup(&state, MID, "Use C17").unwrap(),
        Some(("task-00".into(), "writer"))
    );
    assert!(swarm.followups.is_empty());
}

#[test]
fn short_titles_and_numbers_distinguish_drafts_even_after_one_closes() {
    for (first, second) in [
        ("UK label", "US label"),
        ("Pier 2 notice", "Pier 6 notice"),
        ("Pier A notice", "Pier B notice"),
        ("Part I", "Part II"),
        ("Go guide", "C guide"),
        ("C guide", "C++ guide"),
        ("C++ guide", "C# guide"),
    ] {
        let (mut swarm, mut state, _dir) = fixture();
        let tasks = &mut swarm.runs.get_mut(MID).unwrap().tasks;
        for (t, title) in tasks.iter_mut().zip([first, second]) {
            t.role = Some("draft".into());
            t.writes = false;
            t.title = title.into();
        }
        for (title, expected) in [(first, "task-00"), (second, "task-01")] {
            let text = format!("Drafter, shorten the {title}");
            let route = swarm.infer_followup(&state, MID, &text).unwrap().unwrap();
            assert_eq!(route.0, expected, "{text}");
        }
        for ambiguous in ["Drafter, tell us more", "Drafter, use 01 as the example"] {
            assert!(swarm.infer_followup(&state, MID, ambiguous).is_err());
        }
        swarm.runs.get_mut(MID).unwrap().tasks[0].state = crate::swarm::SwarmTaskState::Done;
        let text = format!("Drafter, shorten the {first}");
        state.agents.chat_input = text.clone();
        assert!(!send(&mut swarm, &mut state), "{text}");
        assert_eq!(state.agents.chat_input, text);
        assert!(swarm.followups.is_empty());
    }
}

#[test]
fn a_verb_quantity_or_pronoun_is_not_a_recipient() {
    let (mut swarm, state, _dir) = fixture();
    for (first, second, instruction) in [
        ("Add login", "Fix layout", "Please add tests"),
        ("Go guide", "C guide", "Writer, go ahead"),
        ("Part I", "Part II", "Writer, can I see it?"),
        ("Pier 2 notice", "Pier 6 notice", "Writer, add 2 lines"),
    ] {
        let tasks = &mut swarm.runs.get_mut(MID).unwrap().tasks;
        tasks[0].title = first.into();
        tasks[1].title = second.into();
        assert!(
            swarm.infer_followup(&state, MID, instruction).is_err(),
            "{instruction}"
        );
    }
    let tasks = &mut swarm.runs.get_mut(MID).unwrap().tasks;
    tasks[0].title = "Add login".into();
    tasks[1].title = "Fix layout".into();
    assert_eq!(
        swarm
            .infer_followup(&state, MID, "Fix login")
            .unwrap()
            .unwrap()
            .0,
        "task-00"
    );
}

#[test]
fn polite_role_addresses_do_not_route_to_the_subjects_author() {
    let (mut swarm, mut state, _dir) = fixture();
    for text in [
        "Would you ask the reviewer to check the simulation?",
        "Can we have the reviewer check the simulation?",
        "Hey reviewer, check the simulation",
    ] {
        let route = swarm.infer_followup(&state, MID, text).unwrap().unwrap();
        assert_eq!(route.0, "task-02", "{text}");
    }
    for text in [
        "Would you ask the researcher about the simulation?",
        "Have the reviewer and tester check the simulation",
    ] {
        state.agents.chat_input = text.into();
        assert!(!send(&mut swarm, &mut state), "{text}");
        assert_eq!(state.agents.chat_input, text);
        assert!(swarm.followups.is_empty());
    }
}

#[test]
fn file_ownership_must_agree_with_the_rest_of_the_request() {
    let (mut swarm, mut state, _dir) = fixture();
    swarm.record_task_write(MID, "engine", Path::new("src/clock.c"));
    swarm.record_task_write(MID, "screen", Path::new("src/light.c"));
    assert_eq!(
        swarm
            .infer_followup(&state, MID, "Check `src/clock.c`.")
            .unwrap(),
        Some(("task-00".into(), "file owner"))
    );
    for text in [
        "Fix the simulation and the terminal",
        "Fix the simulation and terminal in src/clock.c",
        "Tell task-99 to fix the terminal",
        "Tell @missing to fix the terminal",
        "Update ../src/clock.c",
        "Reviewer and tester, check this",
        "Tell task-00 and task-01 to continue",
        "Update src/clock.c and src/light.c",
        "Fix the terminal in src/clock.c",
        "Fix src/light.c for task-00",
        "Edit src/unknown.c",
    ] {
        assert!(swarm.infer_followup(&state, MID, text).is_err(), "{text}");
    }
    swarm.record_task_write(MID, "screen", Path::new("src/clock.c"));
    state.agents.chat_input = "Fix src/clock.c".into();
    assert!(!send(&mut swarm, &mut state));
    assert_eq!(state.agents.chat_input, "Fix src/clock.c");
    assert!(swarm.followups.is_empty());
}

#[test]
fn explicit_addresses_and_pinned_tasks_take_precedence_over_topics() {
    for (draft, pinned, expected) in [
        ("@task task-01 Fix the simulation", None, "task-01"),
        ("@agent engine Fix the terminal", Some("task-01"), "task-00"),
        ("Fix the simulation", Some("task-01"), "task-01"),
    ] {
        let (mut swarm, mut state, _dir) = fixture();
        if pinned.is_some() {
            crate::app::prepare_swarm_followup_draft(&mut state, MID, pinned, None).unwrap();
        }
        state.agents.chat_input = draft.into();
        assert!(send(&mut swarm, &mut state), "{draft}");
        let entries = &swarm.followups[MID].entries;
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].task_id, expected, "{draft}");
        assert!(entries[0].text.starts_with("Fix the "));
    }
}

#[test]
fn picker_replaces_a_typed_selector_after_queue_without_changing_the_note() {
    for selector in ["@agent screen", "@task task-01"] {
        let (mut swarm, mut state, _dir) = fixture();
        state.agents.chat_input = format!("@queue {selector} Keep the terminal ✓");
        state.agents.chat_input_cursor = state.agents.chat_input.chars().count();
        let right = KeyEvent::new(KeyCode::Right, KeyModifiers::ALT);
        assert!(crate::app::cycle_followup_target(
            &mut state, &swarm, &right
        ));
        assert_eq!(
            state.agents.chat_input,
            "@queue @task task-00 Keep the terminal ✓"
        );
        assert_eq!(
            state.agents.chat_input_cursor,
            state.agents.chat_input.chars().count()
        );
        assert!(send(&mut swarm, &mut state));
        let note = &swarm.followups[MID].entries[0];
        assert_eq!(note.status, Status::Pending);
        assert_eq!(note.task_id, "task-00");
        assert_eq!(note.text, "Keep the terminal ✓");
    }
}

#[test]
fn a_continuation_never_follows_another_runs_matching_lane_and_task_ids() {
    let (mut swarm, mut state, dir) = fixture();
    let other = "mis-002";
    merge_single_mission_runtime(&mut swarm, mission(other, dir.path()));
    swarm
        .queue_operator_followup(&state, MID, Some("task-01"), "Keep the layout", None)
        .unwrap();
    assert_eq!(
        swarm
            .infer_followup(&state, MID, "Also keep it compact")
            .unwrap(),
        Some(("task-01".into(), "same task"))
    );
    state.agents.selected_mission = Some(other.into());
    state.agents.chat_input = "Also keep it compact".into();
    assert!(!send(&mut swarm, &mut state));
    assert!(!swarm.followups.contains_key(other));
    assert_eq!(swarm.followups[MID].entries.len(), 1);
    swarm.followups.get_mut(MID).unwrap().entries[0].status = Status::Unknown;
    assert!(swarm
        .infer_followup(&state, MID, "Also keep it compact")
        .is_err());
    let fresh = mission(MID, dir.path());
    assert!(fresh
        .infer_followup(&state, MID, "Also keep it compact")
        .is_err());
}

#[test]
fn a_finished_component_or_continuation_cannot_be_redirected_to_another_writer() {
    let (mut swarm, mut state, _dir) = fixture();
    swarm
        .queue_operator_followup(&state, MID, Some("task-01"), "Add undo", None)
        .unwrap();
    let followup = "Make sure undo restores fuel and passengers too.";
    assert_eq!(
        swarm.infer_followup(&state, MID, followup).unwrap(),
        Some(("task-01".into(), "same task"))
    );
    assert!(swarm
        .infer_followup(&state, MID, "Also fix the simulation")
        .is_err());
    swarm.runs.get_mut(MID).unwrap().tasks[1].state = crate::swarm::SwarmTaskState::Done;
    for text in [
        "Fix the terminal",
        "Writer, fix the terminal",
        "Also use C17",
        followup,
    ] {
        state.agents.chat_input = text.into();
        assert!(!send(&mut swarm, &mut state), "{text}");
        assert_eq!(state.agents.chat_input, text);
        assert_eq!(swarm.followups[MID].entries.len(), 1);
    }
    assert_eq!(
        swarm
            .infer_followup(&state, MID, "Fix the simulation")
            .unwrap()
            .unwrap()
            .0,
        "task-00"
    );
}

#[test]
fn pasted_queue_keeps_its_mission_when_an_ambiguous_draft_is_addressed() {
    for prefix in ["@queue", "@q"] {
        let (mut swarm, mut state, dir) = fixture();
        merge_single_mission_runtime(&mut swarm, mission("mis-002", dir.path()));
        state.agents.chat_input = format!("{prefix} Use C17");
        assert!(!send(&mut swarm, &mut state));
        assert_eq!(
            state.agents.swarm_draft_target.as_ref().unwrap().mission_id,
            MID
        );
        state.agents.selected_mission = Some("mis-002".into());
        state.agents.chat_input = format!("{prefix} @task task-00 Use C17");
        assert!(send(&mut swarm, &mut state));
        let note = &swarm.followups[MID].entries[0];
        assert_eq!(note.task_id, "task-00");
        assert_eq!(note.status, Status::Pending);
        assert_eq!(note.text, "Use C17");
        assert!(!swarm.followups.contains_key("mis-002"));
    }
}

#[test]
fn ambiguity_picker_pins_only_the_selected_writer_and_needs_a_fresh_enter() {
    let (mut swarm, mut state, _dir) = fixture();
    state.agents.chat_input = "@queue Use C17".into();
    assert!(!send(&mut swarm, &mut state));
    let target = state.agents.swarm_draft_target.as_ref().unwrap();
    assert_eq!(
        target.task_choices,
        [
            ("task-00".into(), "Simulation".into()),
            ("task-01".into(), "Terminal".into())
        ]
    );
    let mut key = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
    key.kind = crossterm::event::KeyEventKind::Repeat;
    assert!(crate::app::cycle_followup_target(&mut state, &swarm, &key));
    assert_eq!(
        state.agents.swarm_draft_target.as_ref().unwrap().task_id,
        None
    );
    for code in [KeyCode::Up, KeyCode::Down, KeyCode::Down, KeyCode::Enter] {
        assert!(crate::app::cycle_followup_target(
            &mut state,
            &swarm,
            &KeyEvent::new(code, KeyModifiers::NONE)
        ));
    }
    assert!(crate::app::cycle_followup_target(&mut state, &swarm, &key));
    assert!(swarm.followups.is_empty());
    assert_eq!(state.agents.chat_input, "@queue Use C17");
    assert!(send(&mut swarm, &mut state));
    let entries = &swarm.followups[MID].entries;
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].task_id, "task-01");
    assert_eq!(entries[0].text, "Use C17");
}

#[test]
fn cancel_paste_and_closed_task_never_forward_the_draft() {
    let (mut swarm, mut state, _dir) = fixture();
    let note = "Make pump repairs take two full turns. A pump must stay offline until both turns finish. Add a test that catches early credit.";
    state.agents.chat_input = note.into();
    assert!(!send(&mut swarm, &mut state));
    let saved = state
        .agents
        .swarm_draft_target
        .as_ref()
        .unwrap()
        .saved_draft
        .clone();
    assert!(saved.is_some());
    assert!(crate::app::cycle_followup_target(
        &mut state,
        &swarm,
        &KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)
    ));
    assert!(state
        .agents
        .swarm_draft_target
        .as_ref()
        .unwrap()
        .task_choices
        .is_empty());
    assert_eq!(state.agents.chat_input, note);
    assert!(!send(&mut swarm, &mut state));
    state.agents.chat_input.push_str(" Please.");
    crate::app::pin_composing_mission(&mut state, &swarm);
    assert!(state
        .agents
        .swarm_draft_target
        .as_ref()
        .unwrap()
        .task_choices
        .is_empty());
    assert!(!send(&mut swarm, &mut state));
    swarm.runs.get_mut(MID).unwrap().tasks[0].state = crate::swarm::SwarmTaskState::Done;
    crate::app::choose_followup_task(&mut state, &swarm, 0);
    let target = state.agents.swarm_draft_target.as_ref().unwrap();
    assert!(target.task_choices.is_empty() && target.task_id.is_none());
    assert_eq!(target.saved_draft, saved);
    assert_eq!(state.agents.chat_input, format!("{note} Please."));
    assert!(swarm.followups.is_empty());
}

#[test]
fn role_addresses_respect_topics_and_never_fall_through_to_the_last_worker() {
    let (mut swarm, mut state, _dir) = fixture();
    let tasks = &mut swarm.runs.get_mut(MID).unwrap().tasks;
    for (i, (t, (role, title))) in tasks
        .iter_mut()
        .zip([
            ("draft", "French label"),
            ("draft", "English label"),
            ("analyze", "Price sheet"),
            ("check", "Price sheet and both labels"),
        ])
        .enumerate()
    {
        t.writes = false;
        t.id = format!("t{}", i + 1);
        t.role = Some(role.into());
        t.title = title.into();
    }
    for (text, id) in [
        ("Please ask the analyst to compare prices", "t3"),
        ("Checker, confirm the price sheet", "t4"),
        ("Drafter, shorten the French label", "t1"),
        ("Tell the drafter to shorten the English label", "t2"),
    ] {
        assert_eq!(
            swarm.infer_followup(&state, MID, text).unwrap().unwrap().0,
            id
        );
    }
    swarm.runs.get_mut(MID).unwrap().tasks[0].state = crate::swarm::SwarmTaskState::Done;
    for text in [
        "Drafter, shorten the French label",
        "Ask the analyst and the checker to compare totals",
        "Tell t99 to shorten the English label",
        "Ask the researcher about the price sheet",
        "Drafter, tell t3 to continue",
    ] {
        state.agents.chat_input = text.into();
        assert!(!send(&mut swarm, &mut state), "{text}");
        assert_eq!(state.agents.chat_input, text);
        assert!(swarm.followups.is_empty());
    }
}
