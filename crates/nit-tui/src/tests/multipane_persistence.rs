use super::*;
use nit_core::PaneSession;
use std::path::PathBuf;

fn fixture_state() -> MultipaneState {
    MultipaneState {
        backend_agent_id: "claude-haiku-4-5".into(),
        panes: vec![
            PaneSession {
                pane_id: 0,
                cwd: PathBuf::from("/p0"),
                chat_input: "draft".into(),
                chat_input_cursor: 5,
                swarm_template: "lab".into(),
                swarm_mission: "auto".into(),
                has_run_mission: true,
                ..PaneSession::default()
            },
            PaneSession {
                pane_id: 1,
                cwd: PathBuf::from("/p1"),
                ..PaneSession::default()
            },
        ],
        focused: 1,
        grid_cols: 2,
        grid_rows: 1,
        backend_filter: Some("claude-haiku-4-5".into()),
        help_open: false,
    }
}

#[test]
fn saved_draft_ends_on_a_whole_character() {
    let prefix = "a".repeat(CHAT_INPUT_CAP_BYTES - 1);
    let mut pane = PaneSession {
        chat_input: format!("{prefix}🦀"),
        chat_input_cursor: prefix.len() + 1,
        ..PaneSession::default()
    };
    cap_chat_input(&mut pane);
    assert_eq!(pane.chat_input, prefix);
    assert_eq!(pane.chat_input_cursor, prefix.len());
}

#[test]
fn save_then_load_roundtrips_per_pane_cwd_and_chat_input() {
    // Roundtrip through serde_json without touching the shared state
    // dir (ProjectDirs is unmocked in this crate's tests).
    let state = fixture_state();
    let json = serde_json::to_string_pretty(&state).unwrap();
    let loaded: MultipaneState = serde_json::from_str(&json).unwrap();
    assert_eq!(loaded.panes.len(), 2);
    assert_eq!(loaded.panes[0].cwd, PathBuf::from("/p0"));
    assert_eq!(loaded.panes[0].chat_input, "draft");
    assert_eq!(loaded.panes[0].chat_input_cursor, 5);
    assert_eq!(loaded.focused, 1);
    assert_eq!(loaded.backend_filter.as_deref(), Some("claude-haiku-4-5"));
    // help_open is #[serde(skip)] so always defaults.
    assert!(!loaded.help_open);
}

#[test]
fn merge_prior_lifts_per_pane_fields_when_panes_match() {
    let mut target = fixture_state();
    for p in &mut target.panes {
        p.chat_input.clear();
        p.cwd = PathBuf::from("/fresh");
        p.has_run_mission = false;
    }
    let prior = fixture_state();
    let merged = merge_prior(&mut target, prior);
    assert!(merged);
    assert_eq!(target.panes[0].cwd, PathBuf::from("/p0"));
    assert_eq!(target.panes[0].chat_input, "draft");
    assert_eq!(target.focused, 1);
}

#[test]
fn merge_prior_rejects_when_pane_count_changes() {
    let mut target = fixture_state();
    let mut prior = fixture_state();
    prior.panes.pop();
    let merged = merge_prior(&mut target, prior);
    assert!(!merged);
}

#[test]
fn is_fresh_flips_after_first_dispatch() {
    let mut state = fixture_state();
    for p in &mut state.panes {
        p.has_run_mission = false;
    }
    assert!(is_fresh(&state));
    state.panes[0].has_run_mission = true;
    assert!(!is_fresh(&state));
}

#[test]
fn workspace_hash_is_deterministic() {
    let p = PathBuf::from("/workspace/example");
    assert_eq!(workspace_hash(&p), workspace_hash(&p));
}

#[test]
fn saves_full_hunk_and_requires_fresh_target_after_reload() {
    let mut prior = fixture_state();
    let pane = &mut prior.panes[0];
    pane.chat_input = "line with an edited value\n".repeat(350);
    let draft = pane.chat_input.clone();
    pane.swarm_draft_target = Some(nit_core::SwarmDraftTarget {
        mission_id: "m".into(),
        task_id: Some("t".into()),
        ..Default::default()
    });
    cap_chat_input(pane);
    let mut next = fixture_state();
    assert!(merge_prior(&mut next, prior));
    assert_eq!(next.panes[0].chat_input, draft);
    assert!(
        next.panes[0]
            .swarm_draft_target
            .as_ref()
            .unwrap()
            .needs_choice
    );
}

#[test]
fn session_keeps_draft_and_history_in_per_user_storage() {
    let workspace = tempfile::tempdir().unwrap();
    let root = nit_utils::paths::state_dir()
        .or_else(nit_utils::paths::data_dir)
        .unwrap();
    assert!(session_path(workspace.path())
        .unwrap()
        .starts_with(root.join("multipane")));
    let path = workspace.path().join("multipane/session.json");
    let mut state = fixture_state();
    state.panes[0].chat_prompt_history.push("previous".into());
    save_snapshot(&state, &path).unwrap();
    let prior = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let mut restored = fixture_state();
    restored.panes[0].chat_input.clear();
    assert!(merge_prior(&mut restored, prior));
    assert_eq!(restored.panes[0].chat_input, "draft");
    assert_eq!(restored.panes[0].chat_prompt_history, ["previous"]);
    assert!(save_snapshot(&state, &path.join("unwritable")).is_err());
}

#[test]
fn suspended_history_draft_round_trips_and_down_restores_whole_characters() {
    use nit_core::{AppState, Buffer};
    let dir = tempfile::tempdir().unwrap();
    let mut state = AppState::new(
        dir.path().into(),
        Buffer::empty("e", None),
        Buffer::empty("n", None),
    );
    let prefix = "a".repeat(CHAT_INPUT_CAP_BYTES - 1);
    let mut mp = fixture_state();
    mp.panes[0].chat_prompt_history = vec!["sent".into()];
    mp.panes[0].chat_input = format!("{prefix}🦀");
    state.multipane = Some(mp);
    assert!(crate::multipane::dispatch::with_pane_aliased(
        &mut state,
        0,
        crate::app::chat_history_prev
    ));
    let path = dir.path().join("saved.json");
    save_snapshot(state.multipane.as_ref().unwrap(), &path).unwrap();
    let prior = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    let mut restored = fixture_state();
    assert!(merge_prior(&mut restored, prior));
    assert_eq!(restored.panes[0].chat_input, "sent");
    state.multipane = Some(restored);
    assert!(crate::multipane::dispatch::with_pane_aliased(
        &mut state,
        0,
        crate::app::chat_history_next
    ));
    let pane = &state.multipane.as_ref().unwrap().panes[0];
    assert_eq!(pane.chat_input, prefix);
    assert_eq!(pane.chat_input_cursor, prefix.len());
    assert!(pane.chat_prompt_history_draft.is_none());
}
