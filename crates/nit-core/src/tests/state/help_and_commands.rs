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
fn run_aliases_start_the_visualizer_and_reject_unknown_targets() {
    let (_root, mut state) = empty_state("cmd-gol-run");
    for command in [
        ":run",
        ":gol run",
        ":run gol",
        ":life run",
        ":gol start",
        ":run life",
    ] {
        state.visualizer.pending_run = false;
        state.visualizer.pending_snapshot = false;
        assert!(!handle_command_line(&mut state, command));
        assert!(state.visualizer.pending_run, "{command}");
        assert!(state.visualizer.pending_snapshot, "{command}");
    }
    state.visualizer.pending_run = false;
    state.visualizer.pending_snapshot = false;
    assert!(!handle_command_line(&mut state, ":run unknown"));
    assert!(!state.visualizer.pending_run);
    assert!(!state.visualizer.pending_snapshot);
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
