use super::*;
use crate::codex_runner::{CodexCommand, CodexRunner};
use nit_core::state::WorkspaceAccess;
use ratatui::{backend::TestBackend, Terminal};

struct Chat {
    state: AppState,
    runner: CodexRunner,
    commands: std::sync::mpsc::Receiver<CodexCommand>,
    swarm: SwarmRuntime,
}

impl Chat {
    fn new(draft: &str) -> Self {
        let mut state = state_for_test();
        state.focus = PaneId::Notes;
        state.center_tab = Some(nit_core::StationCenterTab::Chat);
        state.workspace_access = WorkspaceAccess::Ask;
        state.workspace_root = "/work/project".into();
        state.agents.chat_input = draft.into();
        state.agents.chat_input_cursor = draft.chars().count();
        let (runner, commands) = select_test_recipient(&mut state);
        Self {
            state,
            runner,
            commands,
            swarm: SwarmRuntime::default(),
        }
    }

    fn key(&mut self, key: KeyEvent) {
        assert!(handle_agent_station_key(
            key,
            &mut self.state,
            &mut VitalsState::default(),
            Some(&self.runner),
            None,
            &mut self.swarm
        ));
    }

    fn enter(&mut self) {
        self.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    }

    fn ctrl(&mut self, ch: char) {
        self.key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL));
    }

    fn render(&mut self, width: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, 18)).unwrap();
        terminal
            .draw(|frame| {
                agent_console_view::render(
                    frame,
                    frame.size(),
                    &mut self.state,
                    &self.swarm,
                    &Theme::default(),
                );
            })
            .unwrap();
        terminal
            .backend()
            .buffer()
            .content()
            .chunks(width as usize)
            .map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[test]
fn single_command_preserves_the_approval_draft_and_sends_just_the_body() {
    let draft = "@single Implement a game with tests and documentation";
    let mut chat = Chat::new(draft);
    chat.state.agents.swarm_default_template = "parallel".into();
    let screen = chat.render(90);
    assert!(
        screen.contains("To codex-test") && screen.contains(" Single "),
        "{screen}"
    );
    assert!(!screen.contains("Template parallel") && !screen.contains("Mission auto"));
    chat.enter();
    assert!(
        matches!(&chat.state.workspace_access, WorkspaceAccess::Pending { draft: saved, .. } if saved == draft)
    );
    assert!(chat.commands.try_recv().is_err());
    chat.ctrl('y');
    assert!(
        matches!(chat.commands.try_recv(), Ok(CodexCommand::RunTurn { model, prompt, workspace_edits: true, mission_id: None, .. })
        if model == "codex-test" && prompt.contains("Implement a game") && !prompt.contains("@single"))
    );
    assert!(chat.commands.try_recv().is_err());
    assert!(chat.state.agents.chat_input.is_empty());
    assert_eq!(chat.state.agents.swarm_default_template, "parallel");
}

#[test]
fn workspace_choice_sends_exactly_once_with_only_the_selected_access() {
    for (choice, allowed) in [('y', true), ('n', false)] {
        let draft = "@agent codex-test Fix the typo";
        let mut chat = Chat::new(draft);
        assert!(chat.render(78).contains("/auto"));
        chat.enter();
        chat.enter();
        chat.key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
        chat.key(KeyEvent::new_with_kind(
            KeyCode::Char('y'),
            KeyModifiers::CONTROL,
            KeyEventKind::Repeat,
        ));
        assert!(chat.state.agents.messages.is_empty());
        assert!(chat.commands.try_recv().is_err());
        assert_eq!(chat.state.agents.chat_input, draft);
        for width in [42, 78] {
            let screen = chat.render(width);
            for label in [
                "Allow workspace edits?",
                "/work/project",
                "This session",
                "Ctrl+Y",
                "Ctrl+N",
                "Esc",
                draft,
            ] {
                assert!(screen.contains(label), "{screen}");
            }
        }
        chat.ctrl(choice);
        assert!(
            matches!(chat.commands.try_recv(), Ok(CodexCommand::RunTurn { workspace_edits, auto: None, .. }) if workspace_edits == allowed)
        );
        assert!(chat.commands.try_recv().is_err());
        assert_eq!(chat.state.agents.messages.len(), 1);
        assert!(chat.state.agents.chat_input.is_empty());
        assert_eq!(
            chat.state.workspace_access,
            if allowed {
                WorkspaceAccess::Auto(chat.state.workspace_root.clone())
            } else {
                WorkspaceAccess::Inherit
            }
        );
    }
}

#[test]
fn workspace_approval_requires_a_live_target_and_an_edit_request() {
    for text in [
        "What should I fix?",
        "Read-only. Do not edit files.",
        "/unknown fix",
        "Explain how to fix this",
    ] {
        let mut chat = Chat::new(text);
        chat.enter();
        assert_eq!(chat.state.workspace_access, WorkspaceAccess::Ask, "{text}");
    }
    let mut chat = Chat::new("Create a file");
    chat.state.agents.codex_cli_available = false;
    chat.enter();
    assert_eq!(chat.state.workspace_access, WorkspaceAccess::Ask);
    assert!(chat.commands.try_recv().is_err());
}

#[test]
fn cancelled_or_stale_prompts_never_send_or_grant_access() {
    for draft in ["@swarm 2 Create a file", "/auto on"] {
        for cause in ["esc", "paste", "draft", "root", "abort"] {
            let mut chat = Chat::new(draft);
            chat.enter();
            assert!(matches!(
                chat.state.workspace_access,
                WorkspaceAccess::Pending { .. } | WorkspaceAccess::ConfirmAuto { .. }
            ));
            match cause {
                "esc" => chat.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
                "abort" => chat.ctrl('c'),
                "paste" => {
                    assert!(insert_chat_input_text(&mut chat.state, "\u{19}\n"));
                    assert_eq!(chat.state.agents.chat_input, format!("{draft}\u{19}\n"));
                }
                "draft" => {
                    chat.state.agents.chat_input.push(' ');
                    chat.ctrl('y');
                }
                _ => {
                    chat.state.workspace_root = "/work/other".into();
                    chat.ctrl('y');
                }
            }
            assert_eq!(chat.state.workspace_access, WorkspaceAccess::Ask);
            assert!(chat.state.agents.chat_input.starts_with(draft));
            assert!(chat.commands.try_recv().is_err());
            assert!(chat.swarm.active_mission_ids().is_empty());
        }
    }
}

#[test]
fn full_auto_can_be_switched_off_and_back_on_while_busy() {
    let mut chat = Chat::new("/auto");
    let previous = WorkspaceAccess::Auto(chat.state.workspace_root.clone());
    chat.state.workspace_access = previous.clone();
    chat.enter();
    chat.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert_eq!(chat.state.workspace_access, previous);
    chat.enter();
    chat.enter();
    let screen = chat.render(84);
    for label in [
        "Enable Auto?",
        "Both backends · This session only",
        "Full access · No prompts",
        "outside this workspace",
        "Auto mode · Can still deny actions",
        "Ctrl+Y",
        "Esc",
    ] {
        assert!(screen.contains(label), "{screen}");
    }
    chat.ctrl('y');
    assert!(chat.render(60).contains("Auto  ON   /auto"));
    assert!(chat.state.agents.chat_input.is_empty());
    assert!(chat.commands.try_recv().is_err());
    chat.state.agents.chat_input = "@agent codex-test Edit the README".into();
    chat.enter();
    assert!(matches!(
        chat.commands.try_recv(),
        Ok(CodexCommand::RunTurn { auto: Some(_), .. })
    ));
    chat.state.agents.chat_input = "/auto off".into();
    chat.enter();
    assert_eq!(chat.state.workspace_access, WorkspaceAccess::Ask);
    assert!(!chat.state.agents.active_turns.is_empty());
    assert!(chat.render(80).contains("Running turns keep their access"));
    assert!(chat.render(42).contains("Active turns unchanged"));
    assert!(chat.commands.try_recv().is_err());
    chat.state.agents.chat_input = "/auto on".into();
    chat.enter();
    assert!(chat.render(84).contains("Enable Auto?"));
    chat.ctrl('y');
    assert!(chat
        .render(80)
        .contains("Running and queued turns keep their access"));
    assert!(chat.render(42).contains("New turns only"));
    assert!(chat.render(60).contains("Auto  ON   /auto"));
    assert!(chat.state.agents.chat_input.is_empty());
    assert_eq!(chat.state.agents.active_turns.len(), 1);
    assert!(chat.commands.try_recv().is_err());
}

#[test]
fn switching_auto_during_work_keeps_the_agent_and_unsent_draft() {
    use crate::app::chat_input::workspace_access::toggle;
    let mut chat = Chat::new("@agent codex-test Count the crossings");
    chat.enter();
    assert!(matches!(
        chat.commands.try_recv(),
        Ok(CodexCommand::RunTurn { auto: None, .. })
    ));
    let draft = "Follow up later";
    chat.state.agents.chat_input = draft.into();
    let started = chat.state.agents.active_turns["codex-test"].started_at;
    for key in ['c', 'y'] {
        assert!(toggle(&mut chat.state, &chat.swarm));
        assert!(chat.render(84).contains("New turns"));
        chat.ctrl(key);
        assert_eq!(
            chat.state
                .workspace_access
                .unattended(&chat.state.workspace_root),
            key == 'y'
        );
        assert_eq!(chat.state.agents.chat_input, draft);
        assert_eq!(
            chat.state.agents.active_turns["codex-test"].started_at,
            started
        );
        assert!(chat.commands.try_recv().is_err());
    }
}

#[test]
fn auto_explains_both_backends_starting_with_the_selected_writer() {
    use nit_core::AgentLaneKind::{Claude, Codex, Unknown};
    for (kind, lane, claude_first) in [
        (Claude, "Codex", true),
        (Codex, "Claude", false),
        (Unknown, "Claude", true),
    ] {
        let mut chat = Chat::new("/auto on");
        // A typed provider wins over the label. Old rosters had only a label.
        chat.state.agents.claude_cli_available = true;
        chat.state.agents.agents[0].kind = kind;
        chat.state.agents.agents[0].lane = lane.into();
        chat.enter();
        let screen = chat.render(92);
        let claude = screen.find("Claude  Auto mode").expect("Claude policy");
        let codex = screen.find("Codex   Full access").expect("Codex policy");
        assert_eq!(claude < codex, claude_first, "{screen}");
        assert!(screen.contains("Both backends · This session only"));
        assert!(screen.contains("outside this workspace"));
        assert!(
            screen.contains("Template lab") && screen.contains("Mission auto"),
            "{screen}"
        );
        assert!(chat.commands.try_recv().is_err());
        chat.ctrl('y');
        assert_eq!(chat.state.agents.agents[0].kind, kind);
        assert!(chat
            .render(92)
            .contains("Claude and Codex · This session only"));
        assert!(chat
            .state
            .workspace_access
            .unattended(&chat.state.workspace_root));
        assert!(chat.commands.try_recv().is_err());
    }
}

#[test]
fn auto_feedback_expires_in_chat_and_preserves_global_status() {
    use crate::app::chat_input::workspace_access::toggle;
    use std::time::Duration;
    let mut chat = Chat::new("Draft stays put");
    chat.state.status = Some("File saved".into());
    assert!(toggle(&mut chat.state, &chat.swarm));
    chat.ctrl('y');
    assert!(chat.render(80).contains("Auto on"));
    assert!(toggle(&mut chat.state, &chat.swarm));
    let screen = chat.render(80);
    let lines: Vec<_> = screen.lines().collect();
    let prompt = lines
        .iter()
        .position(|l| l.contains("Draft stays put"))
        .unwrap();
    assert!(
        lines[prompt - 2].contains("Auto off  New turns use default permissions"),
        "{screen}"
    );
    assert!(chat.render(42).contains("Auto off  Default permissions"));
    assert!(chat.render(24).contains("Auto off"));
    assert_eq!(chat.state.status.as_deref(), Some("File saved"));

    chat.state.auto_notice.as_mut().unwrap().0 -= Duration::from_secs(5);
    let expired = chat.render(80);
    assert!(!expired.contains("Auto off"));
    assert!(expired.contains("@swarm") && expired.contains("Auto  OFF"));
    assert!(expired
        .lines()
        .nth(prompt)
        .unwrap()
        .contains("Draft stays put"));
}

#[test]
fn workspace_consent_replaces_an_auto_off_notice() {
    let mut chat = Chat::new("/auto off");
    chat.enter();
    assert!(chat.render(80).contains("Auto off"));
    chat.state.agents.chat_input = "@agent codex-test Fix the typo".into();
    chat.enter();
    chat.ctrl('y');
    let screen = chat.render(80);
    assert!(screen.contains("Workspace edits"), "{screen}");
    assert!(!screen.contains("New turns use default permissions"));
}

#[test]
fn full_auto_respects_launch_flags_and_leaves_newly_queued_work_untouched() {
    let mut chat = Chat::new("/auto on");
    chat.state.workspace_access = WorkspaceAccess::Configured;
    assert!(!chat.render(78).contains("Auto  OFF"));
    assert!(!agent_console_view::auto_toggle_hit(
        Rect::new(0, 0, 78, 18),
        &chat.state,
        68,
        16
    ));
    chat.enter();
    assert_eq!(chat.state.workspace_access, WorkspaceAccess::Configured);
    assert!(chat.state.status.as_deref().unwrap().contains("launch"));
    chat.state.workspace_access = WorkspaceAccess::Ask;
    chat.enter();
    chat.state
        .agents
        .queued_codex_turns
        .push_back(nit_core::QueuedCodexTurn {
            auto: None,
            agent_id: "codex-test".into(),
            session: Default::default(),
            prompt: "background".into(),
            mission_id: None,
            prompt_msg_idx: None,
            operator_workspace: None,
        });
    chat.ctrl('y');
    assert!(chat
        .state
        .workspace_access
        .unattended(&chat.state.workspace_root));
    assert_eq!(chat.state.agents.queued_codex_turns.len(), 1);
    assert!(chat.state.agents.queued_codex_turns[0].auto.is_none());
    assert!(chat.commands.try_recv().is_err());
}

#[test]
fn edit_consent_still_rechecks_before_sending_a_draft() {
    for key in ['y', 'n'] {
        let draft = "Fix the typo";
        let mut chat = Chat::new(draft);
        chat.enter();
        assert!(matches!(
            chat.state.workspace_access,
            WorkspaceAccess::Pending { .. }
        ));
        chat.state.agents.agents[0].status = nit_core::AgentStatus::Running;
        chat.ctrl(key);
        assert_eq!(chat.state.workspace_access, WorkspaceAccess::Ask);
        assert_eq!(chat.state.agents.chat_input, draft);
        assert!(chat.commands.try_recv().is_err());
    }
}

#[test]
fn auto_switch_and_choices_match_rendered_cells_and_preserve_the_draft() {
    use crate::app::chat_input::workspace_access::toggle;
    use agent_console_view::{auto_toggle_hit, workspace_choice_hit};
    use ratatui::layout::Rect;
    for width in [42, 78] {
        let mut chat = Chat::new("Unsent draft");
        let area = Rect::new(0, 0, width, 18);
        let screen = chat.render(width);
        let footer = screen.lines().nth(16).unwrap();
        let start = footer.chars().position(|ch| ch == 'A').unwrap() as u16 - 1;
        assert!(footer.contains(" Auto  OFF "), "{screen}");
        for x in 0..width {
            assert_eq!(
                auto_toggle_hit(area, &chat.state, x, 16),
                (start..width - 2).contains(&x),
                "{x}: {screen}"
            );
            assert!(!auto_toggle_hit(area, &chat.state, x, 15));
        }
        assert!(toggle(&mut chat.state, &chat.swarm));
        assert!(!auto_toggle_hit(area, &chat.state, start, 16));
        let screen = chat.render(width);
        let (y, line) = screen
            .lines()
            .enumerate()
            .find(|(_, line)| line.contains("Ctrl+Y"))
            .unwrap();
        let key = workspace_choice_hit(
            area,
            &chat.state,
            line.chars().position(|ch| ch == 'Y').unwrap() as u16,
            y as u16,
        )
        .unwrap();
        assert_eq!(
            key,
            KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL)
        );
        assert!(workspace_choice_hit(area, &chat.state, 1, y as u16).is_none());
        chat.key(key);
        assert!(chat
            .state
            .workspace_access
            .unattended(&chat.state.workspace_root));
        assert!(toggle(&mut chat.state, &chat.swarm));
        assert_eq!(chat.state.workspace_access, WorkspaceAccess::Ask);
        assert_eq!(chat.state.agents.chat_input, "Unsent draft");
        assert!(chat.commands.try_recv().is_err());
    }
}

#[test]
fn a_plain_write_request_to_claude_requires_workspace_consent() {
    let mut chat = Chat::new("Please write README.md");
    chat.state.agents.claude_cli_available = true;
    chat.state.agents.agents[0].kind = nit_core::AgentLaneKind::Claude;
    let (runner, commands) = ClaudeRunner::test_channel();
    for key in [
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL),
    ] {
        assert!(commands.try_recv().is_err());
        assert!(handle_agent_station_key(
            key,
            &mut chat.state,
            &mut VitalsState::default(),
            None,
            Some(&runner),
            &mut chat.swarm
        ));
    }
    assert!(matches!(
        commands.try_recv(),
        Ok(crate::claude_runner::ClaudeCommand::RunTurn {
            workspace_edits: true,
            auto: None,
            ..
        })
    ));
    assert!(commands.try_recv().is_err());
}

#[test]
fn pending_edit_is_bound_to_the_recipient_and_mission() {
    let draft = "Implement the grid";
    for key in ['y', 'n'] {
        for change_mission in [false, true] {
            let mut chat = Chat::new(draft);
            chat.enter();
            assert!(matches!(
                chat.state.workspace_access,
                WorkspaceAccess::Pending { .. }
            ));
            if change_mission {
                chat.state.agents.selected_mission = Some("mis-changed".into());
            } else {
                chat.state.agents.selected_agent = Some("other-agent".into());
            }
            chat.ctrl(key);
            assert_eq!(chat.state.workspace_access, WorkspaceAccess::Ask);
            assert_eq!(chat.state.agents.chat_input, draft);
            assert!(chat.commands.try_recv().is_err());
        }
    }
}

#[test]
fn disabling_auto_revokes_existing_queue_grants_even_after_reenabling() {
    let mut chat = Chat::new("/auto on");
    chat.enter();
    chat.ctrl('y');
    let root = chat.state.workspace_root.clone();
    let first = chat
        .state
        .workspace_access
        .grant_for(&root)
        .unwrap()
        .clone();
    assert!(first.active());
    chat.state.agents.chat_input = "/auto off".into();
    chat.enter();
    assert!(!first.active());
    chat.state.agents.chat_input = "/auto on".into();
    chat.enter();
    chat.ctrl('y');
    assert!(chat.state.workspace_access.unattended(&root));
    assert!(!first.active());
}
