use std::path::PathBuf;

use clap::Parser;

use crate::agents::{
    parse_claude_models_from_binary, parse_effort_choices_from_help,
    parse_gemini_models_from_source, select_current_claude_models, select_current_gemini_models,
    sync_backend_model_lanes,
};
use crate::cli::{AgentsArg, Cli, Command};

fn test_lane(id: &str, role: &str, kind: nit_core::AgentLaneKind) -> nit_core::AgentLane {
    nit_core::AgentLane {
        id: id.into(),
        role: role.into(),
        lane: role.into(),
        kind,
        status: nit_core::AgentStatus::Idle,
        heartbeat_age_secs: 0,
        queue_len: 0,
        current_mission: None,
        shadow: false,
        last_message: String::new(),
    }
}

#[test]
fn parses_gemini_models_from_backend_source() {
    let typescript_source = r#"
        export const PREVIEW_GEMINI_MODEL = 'gemini-3-pro-preview';
        export const DEFAULT_GEMINI_MODEL = 'gemini-2.5-pro';
        export const DEFAULT_GEMINI_FLASH_MODEL = 'gemini-2.5-flash';
        export const VALID_GEMINI_MODELS = new Set([
            PREVIEW_GEMINI_MODEL,
            DEFAULT_GEMINI_MODEL,
            DEFAULT_GEMINI_FLASH_MODEL,
        ]);
    "#;

    assert_eq!(
        parse_gemini_models_from_source(typescript_source),
        ["gemini-2.5-flash", "gemini-2.5-pro", "gemini-3-pro-preview"]
    );
}

#[test]
fn keeps_only_current_gemini_models_by_family() {
    let gemini_candidates = [
        "gemini-3-pro-preview",
        "gemini-3.1-pro-preview-customtools",
        "gemini-2.5-pro",
        "gemini-3-flash-preview",
        "gemini-2.5-flash",
        "gemini-2.5-flash-lite",
    ]
    .map(String::from)
    .to_vec();

    let filtered = select_current_gemini_models(gemini_candidates);
    assert_eq!(
        filtered,
        [
            "gemini-2.5-flash",
            "gemini-2.5-flash-lite",
            "gemini-2.5-pro"
        ]
    );
}

#[test]
fn surfaces_unknown_gemini_family_without_hardcoding() {
    // A family the code has never heard of ("ultra") must classify by its own
    // name rather than being dropped — no allowlist edit required.
    let filtered = select_current_gemini_models(
        ["gemini-3.0-ultra", "gemini-2.5-flash"]
            .map(String::from)
            .to_vec(),
    );
    assert_eq!(filtered, ["gemini-2.5-flash", "gemini-3.0-ultra"]);
}

#[test]
fn parses_claude_models_from_backend_binary_strings() {
    let binary_blob = br#"
        foundry
        claude-opus-4-6[1m]
        Opus 4.6 (with 1M context)
        claude-opus-4-6
        Opus 4.6
        claude-opus-4-5
        Opus 4.5
        claude-sonnet-4-6[1m]
        Sonnet 4.6 (with 1M context)
        claude-sonnet-4-6
        Sonnet 4.6
        claude-sonnet-4
        Sonnet 4
        claude-3-7-sonnet
        Claude 3.7 Sonnet
        claude-haiku-4-5
        Haiku 4.5
        haiku45
        sonnet46
        claude-3-5-haiku-20241022
        claude-sonnet-4-20250514
        claude-sonnet-4-latest
        claude-sonnet-4-v2
        claude-code
        claude-plugin-directory
    "#;

    let extracted = parse_claude_models_from_binary(binary_blob);
    assert_eq!(
        extracted,
        [
            "claude-3-7-sonnet",
            "claude-haiku-4-5",
            "claude-opus-4-5",
            "claude-opus-4-6",
            "claude-sonnet-4",
            "claude-sonnet-4-6",
        ]
    );
}

#[test]
fn keeps_only_current_claude_models_by_family() {
    let latest = select_current_claude_models(vec![
        "claude-3-5-haiku".into(),
        "claude-haiku-4-5".into(),
        "claude-3-7-sonnet".into(),
        "claude-sonnet-4".into(),
        "claude-sonnet-4-6".into(),
        "claude-opus-4-5".into(),
        "claude-opus-4-6".into(),
    ]);
    assert_eq!(
        latest,
        ["claude-haiku-4-5", "claude-opus-4-6", "claude-sonnet-4-6"]
    );
}

#[test]
fn surfaces_unknown_claude_family_without_hardcoding() {
    // A newly added family ("fable") must flow through with no allowlist edit:
    // `claude-code` / `claude-plugin-directory` stay rejected (no version / a
    // disqualifying keyword), while `claude-fable-5` is recognized by structure.
    let blob = br#"
        claude-fable-5
        Fable 5
        claude-opus-4-8
        Opus 4.8
        claude-code
        claude-plugin-directory
    "#;
    let extracted = parse_claude_models_from_binary(blob);
    assert_eq!(extracted, ["claude-fable-5", "claude-opus-4-8"]);
    assert_eq!(
        select_current_claude_models(extracted),
        ["claude-fable-5", "claude-opus-4-8"]
    );
}

#[test]
fn sync_backend_model_lanes_replaces_placeholder_backend_rows() {
    let mut state = nit_core::AgentsState::default();
    state
        .agents
        .push(test_lane("local", "Local", nit_core::AgentLaneKind::Mock));
    state.agents.push(test_lane(
        "claude",
        "Claude",
        nit_core::AgentLaneKind::Claude,
    ));
    state.claude_models = vec!["claude-sonnet-4-6".into(), "claude-opus-4-6".into()];

    sync_backend_model_lanes(&mut state, AgentsArg::All);

    assert_eq!(
        state.agents.len(),
        3,
        "expected local + 2 claude model lanes"
    );

    let mock_lane = state
        .agents
        .iter()
        .find(|lane| lane.id == "local")
        .expect("mock lane preserved");
    assert!(matches!(mock_lane.kind, nit_core::AgentLaneKind::Mock));

    assert!(
        !state.agents.iter().any(|lane| lane.id == "claude"),
        "placeholder claude lane should be expanded into per-model lanes"
    );
    for expected_model in ["claude-sonnet-4-6", "claude-opus-4-6"] {
        let expanded = state
            .agents
            .iter()
            .find(|lane| lane.id == expected_model)
            .unwrap_or_else(|| panic!("missing lane {expected_model}"));
        assert!(matches!(expanded.kind, nit_core::AgentLaneKind::Claude));
    }
}

#[test]
fn parses_claude_effort_choices_from_help_text() {
    let help_output = "\
Usage: claude [options] [command] [prompt]

Options:
  --allowedTools <tools...>                         tools list
  --effort <level>                                  Effort level for the current session (low, medium, high, xhigh, max)
  --model <model>                                   Model for the current session.
";

    let parsed = parse_effort_choices_from_help(help_output).expect("parsed effort list");
    assert_eq!(parsed, ["low", "medium", "high", "xhigh", "max"]);
}

#[test]
fn parses_claude_effort_choices_sorts_by_canonical_rank() {
    let help_output =
        "--effort <level>   Effort level for the current session (max, low, xhigh, high, medium)";
    let parsed = parse_effort_choices_from_help(help_output).expect("parsed effort list");
    assert_eq!(parsed, ["low", "medium", "high", "xhigh", "max"]);
}

#[test]
fn parses_claude_effort_choices_ignores_unknown_tokens() {
    let help_output = "--effort <level>    Effort level (low, medium, high, experimental!!, )";
    let parsed = parse_effort_choices_from_help(help_output).expect("parsed effort list");
    assert_eq!(parsed, ["low", "medium", "high"]);
}

#[test]
fn parses_claude_effort_choices_returns_none_when_flag_absent() {
    let help_output = "--model <model>    Model for the current session.";
    assert!(parse_effort_choices_from_help(help_output).is_none());
}

#[test]
fn parses_claude_effort_choices_returns_none_when_parens_missing() {
    let help_output = "--effort <level>    Effort level for the current session";
    assert!(parse_effort_choices_from_help(help_output).is_none());
}

fn parse_multipane(argv: &[&str]) -> Result<Cli, clap::Error> {
    Cli::try_parse_from(argv.iter().copied())
}

#[test]
fn multipane_args_parses_with_backend() {
    let cli = parse_multipane(&[
        "nit",
        "multipane",
        "--backend",
        "claude-haiku-4-5",
        "--panes",
        "4",
        "--cwd",
        "/tmp",
        "--terminal-command",
        "tail -F one.log",
        "--terminal-command",
        "tail -F two.log",
        "--terminal-command",
        "tail -F three.log",
        "--terminal-command",
        "tail -F four.log",
    ])
    .expect("parses");
    match cli.command {
        Some(Command::Multipane(args)) => {
            assert_eq!(args.backend.as_deref(), Some("claude-haiku-4-5"));
            assert_eq!(args.panes, 4);
            assert_eq!(args.cwd, Some(PathBuf::from("/tmp")));
            assert_eq!(
                args.terminal_commands,
                [
                    "tail -F one.log",
                    "tail -F two.log",
                    "tail -F three.log",
                    "tail -F four.log",
                ]
            );
        }
        other => panic!("expected Multipane, got {other:?}"),
    }
}

#[test]
fn multipane_defaults_eight_panes_and_no_cwd() {
    let cli = parse_multipane(&["nit", "multipane", "--backend", "gpt-5"]).expect("parses");
    match cli.command {
        Some(Command::Multipane(args)) => {
            assert_eq!(args.panes, 8);
            assert_eq!(args.cwd, None);
            assert!(args.terminal_commands.is_empty());
        }
        other => panic!("expected Multipane, got {other:?}"),
    }
}

#[test]
fn multipane_no_backend_now_accepted() {
    let cli = parse_multipane(&["nit", "multipane"]).expect("parses without --backend");
    match cli.command {
        Some(Command::Multipane(args)) => {
            assert!(args.backend.is_none());
            assert_eq!(args.panes, 8);
            assert_eq!(args.cwd, None);
        }
        other => panic!("expected Multipane, got {other:?}"),
    }
}

#[test]
fn multipane_with_backend_family() {
    let cli = parse_multipane(&["nit", "multipane", "--backend", "claude"]).expect("parses");
    match cli.command {
        Some(Command::Multipane(args)) => {
            assert_eq!(args.backend.as_deref(), Some("claude"));
            assert_eq!(args.panes, 8);
        }
        other => panic!("expected Multipane, got {other:?}"),
    }
}

#[test]
fn multipane_panes_zero_rejected() {
    let err = parse_multipane(&["nit", "multipane", "--backend", "x", "--panes", "0"])
        .expect_err("--panes 0 must be rejected");
    assert!(err.to_string().contains('0'));
}

#[test]
fn multipane_panes_thirtythree_rejected() {
    let err = parse_multipane(&["nit", "multipane", "--backend", "x", "--panes", "33"])
        .expect_err("--panes 33 must be rejected");
    assert!(err.to_string().contains("33"));
}

#[test]
fn multipane_panes_at_bounds_accepted() {
    for boundary in [1u8, 32u8] {
        let cli = parse_multipane(&[
            "nit",
            "multipane",
            "--backend",
            "x",
            "--panes",
            &boundary.to_string(),
        ])
        .expect("parses at bound");
        match cli.command {
            Some(Command::Multipane(args)) => assert_eq!(args.panes, boundary),
            _ => panic!("expected Multipane"),
        }
    }
}

#[test]
fn runtime_defaults_to_auto_and_preserves_explicit_mcp() {
    use crate::cli::CodexRuntimeArg;
    let defaults = Cli::try_parse_from(["nit"]).unwrap();
    assert!(matches!(defaults.codex_runtime, CodexRuntimeArg::Auto));
    let explicit = Cli::try_parse_from(["nit", "--codex-runtime", "mcp"]).unwrap();
    assert!(matches!(explicit.codex_runtime, CodexRuntimeArg::Mcp));
    let app_server = Cli::try_parse_from(["nit", "--codex-runtime", "app-server"]).unwrap();
    assert!(matches!(
        app_server.codex_runtime,
        CodexRuntimeArg::AppServer
    ));
}

#[test]
fn station_launch_shows_chat_for_directories_and_editor_for_files() {
    use nit_core::{AppState, Buffer, GateMonitorSubView, PaneId};

    let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let file = directory.join("Cargo.toml");
    for (target, tree_open) in [(Some(&file), false), (Some(&directory), true), (None, true)] {
        for (review, tab) in [
            (true, GateMonitorSubView::Skills),
            (false, GateMonitorSubView::Stats),
        ] {
            let mut state = AppState::new(
                directory.clone(),
                Buffer::empty("editor", None),
                Buffer::empty("notes", None),
            );
            crate::bootstrap::configure_app_state(
                &mut state,
                Some(AgentsArg::Local),
                target.map(PathBuf::as_path),
                review,
            );
            assert_eq!(state.gate_monitor_sub_view, tab);
            assert_eq!(state.show_change_review, review);
            let expects_chat = review && tree_open;
            assert_eq!(
                state.focus,
                if expects_chat {
                    PaneId::Notes
                } else {
                    PaneId::Editor
                }
            );
            assert_eq!(state.file_tree.open, review || tree_open);
            assert_eq!(state.station_chat_center(), review);
            if review {
                assert_eq!(
                    state.station_center_tab(),
                    if expects_chat {
                        nit_core::StationCenterTab::Chat
                    } else {
                        nit_core::StationCenterTab::Editor
                    }
                );
            }
            assert_eq!(state.selected_skill, 0);
            assert!(!state.skill_reader_open);
        }
    }
}

#[test]
fn switching_between_changes_and_gol_preserves_selected_quality_tab() {
    use nit_core::{apply_action, Action, AppState, Buffer, GateMonitorSubView, PaneId};

    let mut state = AppState::new(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")),
        Buffer::empty("editor", None),
        Buffer::empty("notes", None),
    );
    apply_action(
        &mut state,
        Action::GateMonitorSetSubView(GateMonitorSubView::FileScores),
    );
    for (command, review) in [("gol", false), ("changes", true)] {
        apply_action(&mut state, Action::CommandPromptOpen);
        for ch in command.chars() {
            apply_action(&mut state, Action::CommandPromptInput(ch));
        }
        apply_action(&mut state, Action::CommandPromptExecute);
        assert_eq!(state.show_change_review, review);
        assert_eq!(state.gate_monitor_sub_view, GateMonitorSubView::FileScores);
        assert_eq!(state.focus, PaneId::Visualizer);
    }
}

#[test]
fn station_expands_codex_once_and_respects_user_choice_during_model_refresh() {
    use nit_core::{AgentLaneKind, AppState, Buffer};
    let root = tempfile::tempdir().unwrap();
    let mut state = AppState::new(
        root.path().to_owned(),
        Buffer::empty("editor", None),
        Buffer::empty("notes", None),
    );
    crate::bootstrap::configure_app_state(
        &mut state,
        Some(AgentsArg::Codex),
        Some(root.path()),
        true,
    );
    assert_eq!(
        state.agents.roster_selected_backend,
        Some(AgentLaneKind::Codex)
    );
    assert_eq!(
        state
            .agents
            .roster_expanded_backend_kinds
            .iter()
            .copied()
            .collect::<Vec<_>>(),
        [AgentLaneKind::Codex]
    );
    state
        .agents
        .roster_expanded_backend_kinds
        .remove(&AgentLaneKind::Codex);
    state
        .agents
        .roster_expanded_backend_kinds
        .insert(AgentLaneKind::Claude);
    state.agents.roster_selected_backend = Some(AgentLaneKind::Claude);
    state.agents.claude_models = vec!["claude-test".into()];
    sync_backend_model_lanes(&mut state.agents, AgentsArg::All);
    assert_eq!(
        state.agents.roster_selected_backend,
        Some(AgentLaneKind::Claude)
    );
    assert!(state
        .agents
        .roster_expanded_backend_kinds
        .contains(&AgentLaneKind::Claude));
    assert!(!state
        .agents
        .roster_expanded_backend_kinds
        .contains(&AgentLaneKind::Codex));
    crate::bootstrap::configure_app_state(
        &mut state,
        Some(AgentsArg::Local),
        Some(root.path()),
        true,
    );
    assert!(state.agents.roster_expanded_backend_kinds.is_empty());
    assert_ne!(
        state.agents.roster_selected_backend,
        Some(AgentLaneKind::Codex)
    );
}

#[test]
fn former_tournament_name_is_a_normal_workspace_path() {
    let args = Cli::try_parse_from(["nit", "games"]).unwrap();
    assert!(args.command.is_none());
    assert_eq!(args.path.as_deref(), Some(std::path::Path::new("games")));
    assert!(Cli::try_parse_from(["nit", "games", "run"]).is_err());
    assert!(Cli::try_parse_from(["nit", "--lab=games"]).is_err());
}

#[test]
fn source_visualizer_stays_available_by_command_and_legacy_flag() {
    let args = Cli::try_parse_from(["nit", "gol", "src"]).unwrap();
    assert!(
        matches!(args.command, Some(Command::Gol { path: Some(path) }) if path == std::path::Path::new("src"))
    );
    let argv = crate::cli::normalize_lab_args(["nit", "--lab", "gol", "src"].map(String::from));
    let args = Cli::try_parse_from(argv).unwrap();
    assert_eq!(args.lab.as_deref(), Some("gol"));
    assert_eq!(args.path, Some(PathBuf::from("src")));
}
