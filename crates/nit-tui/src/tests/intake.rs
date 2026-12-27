//! Local intake and direct dispatch, with in-memory providers only.
use super::*;
use crate::claude_runner::{ClaudeCommand, ClaudeRunner};
use crate::swarm::with_walk_timeout;
use nit_core::{AgentLane, AgentLaneKind, AgentStatus, Buffer, MultipaneState, PaneSession};
use std::{fs, path::Path, time::Duration};
use tempfile::tempdir;

const LANE: &str = "claude-test";
const REQUEST: &str = "Update crates/foo to extract the iterator helper";

fn chat(cwd: &Path, agent: &str) -> AppState {
    let mut state = AppState::new(
        cwd.to_owned(),
        Buffer::empty("editor", None),
        Buffer::empty("notes", None),
    );
    state.agents.agents = vec![AgentLane {
        id: agent.into(),
        role: agent.into(),
        lane: "Claude".into(),
        kind: AgentLaneKind::Claude,
        status: AgentStatus::Idle,
        heartbeat_age_secs: 0,
        queue_len: 0,
        current_mission: None,
        last_message: String::new(),
        shadow: false,
    }];
    state.agents.rebuild_agents_index();
    state.agents.selected_agent = Some(agent.into());
    state.agents.claude_cli_available = true;
    state
}

fn fixture_hint(state: &AppState, agent: &str, raw: &str) -> Option<String> {
    with_walk_timeout(Duration::from_secs(10), || prepare(state, agent, raw))
}

fn fixture(root: &Path, filename: &str) {
    let folder = root.join("crates/foo/src");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join(filename), "").unwrap();
}

#[test]
fn direct_chat_reaches_only_the_selected_agent_and_preserves_history() {
    let cwd = tempdir().unwrap();
    fixture(cwd.path(), "lib.rs");
    for raw in [
        REQUEST,
        "What's in crates/foo?",
        "Hello",
        "Update the logger",
    ] {
        let mut state = chat(cwd.path(), LANE);
        state.agents.chat_input = raw.to_owned();
        let (runner, commands) = ClaudeRunner::test_channel();
        assert!(with_walk_timeout(Duration::from_secs(10), || {
            crate::app::submit_chat_input_and_dispatch(
                &mut state,
                &mut Default::default(),
                None,
                Some(&runner),
                &mut Default::default(),
                &mut Default::default(),
            )
        }));
        let ClaudeCommand::RunTurn { model, prompt, .. } = commands.try_recv().unwrap() else {
            panic!("expected a direct turn");
        };
        assert_eq!(model, LANE);
        assert!(commands.try_recv().is_err());
        assert_eq!(state.agents.agents.len(), 1);
        assert_eq!(state.agents.chat_prompt_history, [raw]);
        assert!(state.agents.messages.iter().any(|msg| msg.text == raw));
        assert!(prompt.contains(raw));
        assert_eq!(prompt.contains(HINT_PREFIX), raw == REQUEST, "{prompt}");
        assert!(!prompt.contains("FILE CHECKLIST"));
    }
}

#[test]
fn scope_is_local_sorted_and_optional() {
    let root = tempdir().unwrap();
    for file in ["z.rs", "a.py", ".hidden.rs", "note.txt"] {
        fixture(root.path(), file);
    }
    let mut state = chat(root.path(), LANE);
    let raw = "  Please update `./crates/foo/` with tests.  ";
    let provider = fixture_hint(&state, LANE, raw).unwrap();
    let expected =
        ["a.py", "z.rs"].map(|name| Path::new("crates").join("foo").join("src").join(name));
    assert_eq!(
        provider,
        format!(
            "{raw}{HINT_PREFIX}{}",
            serde_json::to_string(&expected).unwrap()
        )
    );
    assert!(matches_prompt(raw, &provider));
    state.settings.intake_enabled = false;
    assert!(fixture_hint(&state, LANE, raw).is_none());
    state.settings.intake_enabled = true;
    state.agents.agents[0].kind = AgentLaneKind::Codex;
    assert!(fixture_hint(&state, LANE, raw).is_none());
    assert!(disabled(Some("1")) && disabled(Some("TRUE")));
    assert!(!disabled(None) && !disabled(Some("0")));
}

#[test]
fn zero_timeout_omits_the_hint_for_an_existing_directory() {
    let root = tempdir().unwrap();
    fixture(root.path(), "lib.rs");
    let state = chat(root.path(), LANE);
    let hint = with_walk_timeout(Duration::ZERO, || prepare(&state, LANE, REQUEST));
    assert!(hint.is_none());
}

#[test]
fn ignore_unclear_reads_exclusions_and_unresolved_paths() {
    let root = tempdir().unwrap();
    fixture(root.path(), "lib.rs");
    let state = chat(root.path(), LANE);
    for raw in [
        "Update crates/foo?",
        "Please review crates/foo",
        "Update crates/foo. Plan only.",
        "Update crates/foo, no edits",
        "Update crates/foo without changing src",
        "Update crates/foo except tests",
        "Explain how to update crates/foo",
        "Update crates/foo and crates/bar",
        "Update crates/foo/src/lib.rs",
        "Update missing/path",
        "Update ./",
        "Update ../outside",
        "Update crates/foo/..",
        "Update crates/foo/../../bar",
        "Update ./crates/foo/../foo",
        "Update /tmp",
        "Update crates/foo/*",
        "Update crates/foo\nExample",
        "Hi",
        "Update foo",
    ] {
        assert!(fixture_hint(&state, LANE, raw).is_none(), "{raw}");
    }
}

#[test]
fn steering_uses_only_exact_hints_for_the_named_directory() {
    let raw = REQUEST;
    assert!(matches_prompt(raw, raw));
    for suffix in [
        "[]",
        "freeform",
        r#"["elsewhere/main.rs"]"#,
        r#"["crates/foo/../other.rs"]"#,
        r#"["crates/foo/a.rs"] trailing"#,
        r#"["crates/foo/b.rs","crates/foo/a.rs"]"#,
        r#"["crates/foo/a.rs","crates/foo/a.rs"]"#,
    ] {
        assert!(!matches_prompt(raw, &format!("{raw}{HINT_PREFIX}{suffix}")));
    }
}

#[test]
fn local_intake_uses_the_selected_panes_directory() {
    let parent = tempdir().unwrap();
    let pane = tempdir().unwrap();
    fixture(parent.path(), "other.rs");
    fixture(pane.path(), "mine.rs");
    let agent = "claude-test#mp-pane-00";
    let mut state = chat(parent.path(), agent);
    state.multipane = Some(MultipaneState {
        panes: vec![PaneSession {
            agent_id: agent.into(),
            cwd: pane.path().to_owned(),
            ..Default::default()
        }],
        ..Default::default()
    });
    let text = fixture_hint(&state, agent, REQUEST).unwrap();
    assert!(text.contains("mine.rs"));
    assert!(!text.contains("other.rs"));
}

#[test]
fn skip_large_scopes_and_ignored_subtrees() {
    let root = tempdir().unwrap();
    let state = chat(root.path(), LANE);
    fixture(root.path(), "lib.rs");
    let skip = root.path().join("crates/foo/node_modules");
    fs::create_dir_all(&skip).unwrap();
    fs::write(skip.join("ignored.js"), "").unwrap();
    assert!(!fixture_hint(&state, LANE, REQUEST)
        .unwrap()
        .contains("ignored.js"));
    assert!(fixture_hint(&state, LANE, "Update crates/foo/node_modules").is_none());
    for n in 0..MAX_HINT_FILES {
        fixture(root.path(), &format!("module_{n}.rs"));
    }
    assert!(fixture_hint(&state, LANE, REQUEST).is_none());
}

#[test]
fn omit_partial_directory_results_when_the_entry_budget_is_used() {
    let root = tempdir().unwrap();
    fixture(root.path(), "only.rs");
    for index in 0..256 {
        fixture(root.path(), &format!("note_{index}.txt"));
    }
    assert!(fixture_hint(&chat(root.path(), LANE), LANE, REQUEST).is_none());
}

#[cfg(unix)]
#[test]
fn ignore_symlinks_in_the_named_directory_and_its_contents() {
    let root = tempdir().unwrap();
    let other = tempdir().unwrap();
    fixture(other.path(), "external.rs");
    std::os::unix::fs::symlink(other.path().join("crates"), root.path().join("crates")).unwrap();
    assert!(fixture_hint(&chat(root.path(), LANE), LANE, REQUEST).is_none());
}

#[test]
fn legacy_advisory_lane_identification_survives() {
    let id = intake_lane_id("claude-test#mp-pane-01", "07");
    assert_eq!(
        parse_intake_lane_id(&id),
        Some(("claude-test#mp-pane-01", "07"))
    );
    assert!(parse_intake_lane_id(LANE).is_none());
}
