//! `:help`, `?`, and the substrate-overlay UI commands — popup open/close
//! plumbing routed through `handle_command_line` and `apply_action`.

use super::*;

#[test]
fn verification_is_the_default_and_commands_focus_each_monitor_view() {
    use GateMonitorSubView::{FileScores, Live, Skills, Stats, Verification};

    let (_root, mut state) = empty_state("monitor-commands");
    assert_eq!(state.gate_monitor_sub_view, Verification);
    for (command, expected) in [
        (":skills", Skills),
        (":verification", Verification),
        (":quality", Stats),
        (":quality files", FileScores),
        (":quality live", Live),
        (":quality stats", Stats),
        (":verification", Verification),
    ] {
        state.focus = PaneId::Editor;
        state.gate_monitor_scroll = 7;
        assert!(!handle_command_line(&mut state, command));
        assert_eq!(state.focus, PaneId::GateMonitor);
        assert_eq!(state.gate_monitor_sub_view, expected);
        assert_eq!(state.gate_monitor_scroll, 0);
        assert!(!state.agents.workspace_scan_requested);
    }
}

#[test]
fn wrap_commands_change_the_session_without_editing_the_file() {
    let (root, mut state) = empty_state("cmd-wrap");
    let path = root.join("draft.md");
    let text = "one two three four\r\n";
    *state.editor_buffer_mut() = Buffer::from_str("draft.md", text, Some(path.clone()));
    state.editor_buffer_mut().cursor.col = 9;
    let cursor = state.editor_buffer().cursor;
    assert!(state.settings.editor.soft_wrap);
    for (command, enabled) in [
        (":set nowrap", false),
        ("set nowrap", false),
        (":set wrap", true),
    ] {
        assert!(!handle_command_line(&mut state, command));
        assert_eq!(state.settings.editor.soft_wrap, enabled);
        assert_eq!(state.editor_buffer().cursor, cursor);
        assert_eq!(state.editor_buffer().content_as_string(), text);
        assert!(!state.editor_buffer().is_dirty());
        assert!(!path.exists());
    }
}

#[test]
fn mdstyle_commands_leave_wrapping_and_markdown_source_intact() {
    let (root, mut state) = empty_state("cmd-mdstyle");
    let text = "A | B\r\n---|---\r\nx | y\r\n";
    *state.editor_buffer_mut() = Buffer::from_str("draft.md", text, Some(root.join("draft.md")));
    state.editor_buffer_mut().cursor.col = 4;
    let cursor = state.editor_buffer().cursor;
    assert!(state.settings.editor.markdown_style);
    for (command, styled, wrapped) in [
        (":set nomdstyle", false, true),
        ("set nomdstyle", false, true),
        (":set nowrap", false, false),
        (":set mdstyle", true, false),
        (":set wrap", true, true),
    ] {
        assert!(!handle_command_line(&mut state, command));
        assert_eq!(state.settings.editor.markdown_style, styled);
        assert_eq!(state.settings.editor.soft_wrap, wrapped);
        assert_eq!(state.editor_buffer().cursor, cursor);
        assert_eq!(state.editor_buffer().content_as_string(), text);
        assert!(!state.editor_buffer().is_dirty());
    }
}

#[test]
fn changes_refreshes_and_focuses_git_review() {
    let (_root, mut state) = empty_state("cmd-changes");
    assert!(!state.change_review.refresh);
    assert!(!handle_command_line(&mut state, ":changes"));
    assert_eq!(state.focus, PaneId::Changes);
    assert!(state.change_review.refresh);
}

#[test]
fn unknown_commands_report_the_full_input() {
    let (_root, mut state) = empty_state("cmd-unknown");
    assert!(!handle_command_line(&mut state, ":run unknown"));
    assert_eq!(
        state.status.as_deref(),
        Some("Unknown command: run unknown")
    );
}

#[test]
fn command_help_dash_question_opens_help_popup() {
    let (_root, mut state) = empty_state("cmd-help-dash");
    assert!(!state.show_help);
    assert!(!handle_command_line(&mut state, "help - ?"));
    assert!(state.show_help);
    assert_eq!(state.help_scroll, 0);
}

#[test]
fn command_question_mark_opens_help_popup() {
    let (_root, mut state) = empty_state("cmd-help-qmark");
    assert!(!state.show_help);
    assert!(!handle_command_line(&mut state, "?"));
    assert!(state.show_help);
    assert_eq!(state.help_scroll, 0);
}

#[test]
fn command_colon_help_dash_question_opens_help_with_file_tree_open() {
    let (_root, mut state) = empty_state("cmd-help-colon-tree");
    state.file_tree.open = true;
    assert!(!state.show_help);
    assert!(!handle_command_line(&mut state, ":help - ?"));
    assert!(state.show_help);
    assert_eq!(state.help_scroll, 0);
}

#[test]
fn substrate_overlay_toggle_cycles_through_three_tabs() {
    let (_root, mut state) = empty_state("substrate-overlay-toggle");
    assert_eq!(state.substrate_overlay_tab, SubstrateOverlayTab::Signals);
    let _ = apply_action(&mut state, Action::SubstrateOverlayToggleTab);
    assert_eq!(state.substrate_overlay_tab, SubstrateOverlayTab::Claims);
    let _ = apply_action(&mut state, Action::SubstrateOverlayToggleTab);
    assert_eq!(
        state.substrate_overlay_tab,
        SubstrateOverlayTab::Assumptions
    );
    let _ = apply_action(&mut state, Action::SubstrateOverlayToggleTab);
    assert_eq!(state.substrate_overlay_tab, SubstrateOverlayTab::Signals);
}

#[test]
fn show_substrate_opens_overlay_and_resets_scroll() {
    let (_root, mut state) = empty_state("substrate-overlay-show");
    state.substrate_overlay_scroll = 42;
    let _ = apply_action(&mut state, Action::ShowSubstrate);
    assert!(state.show_substrate_overlay);
    assert_eq!(state.substrate_overlay_scroll, 0);
}

#[test]
fn hide_substrate_closes_overlay() {
    let (_root, mut state) = empty_state("substrate-overlay-hide");
    state.show_substrate_overlay = true;
    let _ = apply_action(&mut state, Action::HideSubstrate);
    assert!(!state.show_substrate_overlay);
}

#[test]
fn operator_proof_preserves_case_and_requires_relative_input_paths() {
    let (_root, mut state) = empty_state("session-proof");
    state.verification.enabled = true;
    assert!(!handle_command_line(
        &mut state,
        ":prove Proof.c src/Tide.c src/Tide.h"
    ));
    let preview = state.verification.session_request.as_ref().unwrap();
    assert_eq!(preview.harness, std::path::Path::new("Proof.c"));
    assert_eq!(preview.sources[1], std::path::Path::new("src/Tide.h"));
    assert!(!preview.confirmed && !state.verification.requested);
    assert_eq!(state.focus, PaneId::GateMonitor);
    for input in [
        ":prove",
        ":prove Proof.c",
        ":prove ../foo.c x.c",
        ":prove /foo.c x.c",
        ":prove Proof.c src/../x.c",
        ":prove Proof.c x.c;",
    ] {
        assert!(!handle_command_line(&mut state, input));
        assert!(state.verification.session_request.is_none(), "{input}");
    }
}
