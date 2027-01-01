#![allow(clippy::too_many_arguments)]

use std::io;
use std::sync::mpsc::{self, Receiver};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::{Duration, Instant};

use arboard::Clipboard;
use crossterm::event::{self, Event, KeyEventKind};
use nit_core::{actions::Action, AgentBusEvent, AppState, Mode, PaneId};

use crate::claude_runner::{ClaudeRunner, ClaudeRunnerConfig};
use crate::codex_runner::{CodexRunner, CodexRunnerConfig, CodexRuntimeMode};
use crate::file_tree_runner::FileTreeRunner;
use crate::file_watcher::FileWatcher;
use crate::swarm::SwarmRuntime;
use crate::syntax::SyntaxRuntime;
use crate::system_stats::SystemStats;
use crate::theme::Theme;
use crate::vitals::VitalsState;

use super::*;

pub(super) const TICK_RATE: Duration = Duration::from_millis(50);

/// Minimum interval between full-screen redraws (~60 fps default). The
/// runner gates `terminal.draw` on this so a high-volume agent-bus burst
/// can't repaint faster than the terminal's compositor can absorb.
/// Operator override: `NIT_TUI_FPS` (clamped to 15..=120).
pub(crate) const DEFAULT_FRAME_INTERVAL: Duration = Duration::from_millis(16);

pub(super) const JOB_TICK: Duration = Duration::from_millis(120);

pub(super) const CHORD_TIMEOUT: Duration = Duration::from_millis(300);

pub(super) const INITIAL_SIZE_SETTLE: Duration = Duration::from_millis(80);

/// Auto and a provider request both use Ctrl+Y. Keep the current question in
/// front until it is answered, including on frames drawn for other reasons.
pub(crate) fn provider_approval_ready(
    state: &mut AppState,
    approvals: &crate::approval_ui::ApprovalUi,
) -> bool {
    use nit_core::state::WorkspaceAccess;
    if !matches!(
        state.workspace_access,
        WorkspaceAccess::ConfirmAuto { .. } | WorkspaceAccess::Pending { .. }
    ) {
        return true;
    }
    let in_chat = state.focus == PaneId::Notes
        && !state.terminal_pane_active
        && !state.terminal_popup.visible
        && !state.agents.artifacts_popup_open;
    if !approvals.visible() && (in_chat || !approvals.changed()) {
        return false;
    }
    // A hidden composer must not strand a provider. Keep the draft and
    // restore the previous setting before showing the provider request.
    super::chat_input::workspace_access::cancel(state);
    true
}

pub fn run(
    state: AppState,
    theme: Theme,
    log_rx: Receiver<String>,
    codex_runtime: CodexRuntimeMode,
    codex_config: CodexRunnerConfig,
    claude_config: ClaudeRunnerConfig,
) -> io::Result<()> {
    run_with_proof(
        state,
        theme,
        log_rx,
        codex_runtime,
        codex_config,
        claude_config,
        None,
    )
}

pub fn run_with_proof(
    mut state: AppState,
    theme: Theme,
    log_rx: Receiver<String>,
    codex_runtime: CodexRuntimeMode,
    codex_config: CodexRunnerConfig,
    claude_config: ClaudeRunnerConfig,
    proof: Option<nit_verify::Plan>,
) -> io::Result<()> {
    let (guard, mut stdout) = TerminalGuard::activate()?;
    install_terminal_panic_hook(guard.weak_state());
    let interrupted = Arc::new(AtomicBool::new(false));
    let signal = if proof.is_some() || (state.verification.enabled && state.multipane.is_none()) {
        // Give the checker watchdog a chance to stop and reap its own process group.
        let quit = interrupted.clone();
        ctrlc::set_handler(move || quit.store(true, Ordering::Release))
    } else {
        guard.install_sigint_handler()
    };
    if let Err(err) = signal {
        tracing::warn!("Failed to install Ctrl-C handler: {err}");
    }
    guard.apply_appearance(&mut stdout, &state.workspace_root, &theme);
    if guard.enable_mouse_capture(&mut stdout).is_err() {
        tracing::warn!("Mouse capture enable failed; continuing without it");
    }
    if guard.enable_bracketed_paste(&mut stdout).is_err() {
        tracing::warn!("Bracketed paste enable failed; continuing without it");
    }
    execute!(stdout, crossterm::cursor::Hide)?;
    guard.mark_cursor_hidden(true);
    let mut terminal = FrameTerminal::new(stdout)?;
    terminal.session = guard.weak_state();

    if state.multipane.is_some() {
        let result = crate::multipane::run_loop(
            &mut terminal,
            &mut state,
            &theme,
            log_rx,
            codex_runtime,
            codex_config,
            claude_config,
        );
        guard.restore();
        return result;
    }

    let mut syntax = SyntaxRuntime::new(state.settings.highlight.clone());
    let editor_id = state.active_editor_buffer_id;
    let notes_id = state.notes_buffer_id;
    syntax.prime_buffer(editor_id, state.editor_buffer());
    syntax.prime_buffer(notes_id, state.notes_buffer());

    // Load git HEAD base for diff gutter on initial editor buffer.
    if let Some(path) = state.editor_buffer().path().cloned() {
        if let Some(base) = git_head_content(&path) {
            state.editor_buffer_mut().set_git_base(&base);
        }
    }

    let result = run_loop(
        &mut terminal,
        &mut state,
        &theme,
        &mut syntax,
        log_rx,
        codex_runtime,
        codex_config,
        claude_config,
        proof,
        &interrupted,
    );

    guard.restore();
    if interrupted.load(Ordering::Acquire) {
        std::process::exit(130);
    }
    let _ = save_notes_on_exit(&state);
    result
}

/// Resolve the redraw cap. Out-of-range values (or anything unparseable)
/// fall back to `DEFAULT_FRAME_INTERVAL` silently — there's no panic
/// path for a typo'd env var. Called once at run start so the env read
/// stays out of the hot loop.
pub(crate) fn frame_interval() -> Duration {
    match std::env::var("NIT_TUI_FPS")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
    {
        Some(fps) if (15..=120).contains(&fps) => Duration::from_millis(1000 / fps),
        _ => DEFAULT_FRAME_INTERVAL,
    }
}

/// The terminal owns the caret. Focus alone doesn't require animation.
/// Keep polling workers every tick even when only telemetry needs a refresh.
fn repaint_interval(state: &AppState, swarm: &SwarmRuntime, scanning: bool) -> Duration {
    if !state.agents.active_turns.is_empty()
        || !state.agents.queued_codex_turns.is_empty()
        || !state.agents.queued_claude_turns.is_empty()
        || swarm.has_active_missions()
        || scanning
        || state.genome_computing
        || gate_monitor_view::verification::animating(state)
    {
        TICK_RATE
    } else {
        Duration::from_millis(250)
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn run_loop(
    terminal: &mut FrameTerminal,
    state: &mut AppState,
    theme: &Theme,
    syntax: &mut SyntaxRuntime,
    log_rx: Receiver<String>,
    codex_runtime: CodexRuntimeMode,
    codex_config: CodexRunnerConfig,
    claude_config: ClaudeRunnerConfig,
    proof: Option<nit_verify::Plan>,
    interrupted: &AtomicBool,
) -> io::Result<()> {
    let (mut codex_config, mut claude_config) = (codex_config, claude_config);
    let mut approvals =
        crate::approval_ui::ApprovalUi::attach(&mut codex_config, &mut claude_config);
    restore_followup_drafts(state);
    let popup_theme = theme.for_popup();
    let panel_theme = Theme {
        background: theme.panel_background,
        ..theme.clone()
    };
    let frame_interval = frame_interval();
    let mut last_tick = Instant::now();
    // Underflow-safe init that also lets the very first redraw fire
    // immediately (no startup blank): if the host clock is too young to
    // subtract `frame_interval`, fall back to `app_start`-equivalent
    // (which is "now", same effect — the gate sees `elapsed() == 0`
    // only on the very first iteration and the existing `needs_redraw =
    // true` initialisation forces the draw anyway).
    let mut last_render = Instant::now()
        .checked_sub(frame_interval)
        .unwrap_or_else(Instant::now);
    let mut last_job = Instant::now();
    let mut last_metabolism = Instant::now();
    let mut last_vitals_sample = Instant::now();
    let app_start = Instant::now();
    let mut last_resize_event: Option<(Duration, u16, u16)> = None;
    let mut needs_redraw = true;
    let mut input_state = InputState::new();
    let mut reader = markdown::Reader::default();
    let mut stashed_event: Option<Event> = None;
    let mut buffered_input = 0;
    let mut review_runtime = crate::change_review::ReviewRuntime::default();
    let mut system_stats = SystemStats::new();
    let mut clipboard = Clipboard::new().ok();
    let mut file_tree_runner = FileTreeRunner::spawn();
    let mut file_watcher = FileWatcher::spawn();
    let genome_worker = crate::genome_worker::GenomeWorker::new();
    let compile_gate = crate::compile_gate_worker::CompileGateWorker::new();
    let mut workspace_scan = crate::workspace_scan::WorkspaceScanRuntime::new();
    // Parse .gitignore for directory exclusions (shared with file watcher and FILESCORES view).
    state.gitignored_dirs = crate::file_watcher::parse_gitignore_dirs(&state.workspace_root);
    // Load any previously-cached genome reports from disk so FILESCORES has
    // something to show on launch. The expensive workspace walk + per-file
    // eval is deferred — large projects (~2500 files) would otherwise pin
    // the CPU at boot and risk crashing low-power laptops. The operator
    // triggers the walk via the EVALUATE button in the gate monitor's
    // FILESCORES sub-view (`Action::WorkspaceScanStart`).
    workspace_scan.load_cache(state);
    // Count code files and stale reports using mtimes so the EVAL button
    // can show "stale/total" without parsing the workspace on launch.
    let (stale, total) = crate::workspace_scan::WorkspaceScanRuntime::count_workspace(state);
    state.agents.workspace_scan_stale_files = stale;
    state.agents.workspace_scan_total_files = total;
    // Pre-seed `workspace_scan_clean` based on the dry walk so the button
    // renders correctly on first frame: if total > 0 and stale == 0, the
    // cache is already complete and the button should read "✓ ALL
    // EVALUATED" without the operator having to click first.
    state.agents.workspace_scan_clean = total > 0 && stale == 0;
    // Establish open file baselines before the worker begins its workspace walk.
    file_watcher.sync_editor_buffers(state);
    file_watcher.watch_workspace(state.workspace_root.clone());
    let has_codex =
        state.agents.codex_cli_available && state.agents.agents.iter().any(|lane| lane.is_codex());
    state.agents.codex_max_parallel_turns = codex_config.max_parallel_turns;
    // nit-mcp back-channel: spawn the UDS listener before Codex so the
    // socket is bound by the time Codex's first tool call arrives.
    // Unix-only in v1; Windows builds skip this and lose deliberate-emit MCP.
    #[cfg(unix)]
    let (mcp_backchannel, mcp_event_rx): (
        Option<crate::mcp_backchannel::McpBackchannel>,
        Option<Receiver<AgentBusEvent>>,
    ) = {
        let (tx, rx) = mpsc::channel();
        match crate::mcp_backchannel::McpBackchannel::spawn(tx) {
            Ok(bc) => {
                tracing::info!("nit-mcp back-channel listening at {}", bc.socket_path);
                (Some(bc), Some(rx))
            }
            Err(err) => {
                tracing::warn!("nit-mcp back-channel disabled: {err}");
                (None, None)
            }
        }
    };
    #[cfg(not(unix))]
    let mcp_event_rx: Option<Receiver<AgentBusEvent>> = None;
    let mcp_backchannel_socket: Option<String> = {
        #[cfg(unix)]
        {
            mcp_backchannel.as_ref().map(|bc| bc.socket_path.clone())
        }
        #[cfg(not(unix))]
        {
            None
        }
    };
    let mut codex_runner = if has_codex {
        CodexRunner::spawn(codex_runtime, codex_config, mcp_backchannel_socket.clone())
    } else {
        CodexRunner::disabled()
    };
    state.agents.claude_max_parallel_turns = claude_config.max_parallel_turns;
    // Clone the Claude config before it's moved into the app runner: each
    // `@multiway` search spawns its own dedicated `ClaudeRunner` from this so its
    // event channel never competes with the app runner's.
    let multiway_claude_config = claude_config.clone();
    let mut claude_runner = if state.agents.claude_cli_available {
        ClaudeRunner::spawn(claude_config)
    } else {
        ClaudeRunner::disabled()
    };
    // Keep the MCP listener alive for the lifetime of the run loop.
    #[cfg(unix)]
    let _mcp_backchannel_keepalive = mcp_backchannel;
    let enroll = |plan: &nit_verify::Plan| {
        codex_runner.proof.enroll(plan);
        claude_runner.proof.enroll(plan);
    };
    if let Some(plan) = proof
        .as_ref()
        .filter(|_| state.verification.enabled && !state.verification.builtin)
    {
        enroll(plan);
    }
    let mut startup_proof = proof
        .clone()
        .map(|plan| super::startup_proof::StartupProof::start(state, plan));
    let mut startup_source = state
        .verification
        .enabled
        .then(super::startup_source::SourceWatch::start);
    // A discovered property is strictly observational. Only an explicitly
    // required or remembered proof is a mission completion condition.
    let mut swarm = SwarmRuntime::with_proof(proof.filter(|_| !state.verification.builtin));
    let mut shadow = crate::shadow::ShadowRuntime::default();
    // Multiway best-first search (NIT_MULTIWAY): the flag is resolved once here
    // so a mid-session env change can't flip behaviour. The chat submit only
    // intercepts `@multiway` when this is enabled; `multiway_mission` tracks the
    // single in-flight v1 search so the tick can poll progress and reap it.
    let mut multiway = crate::multiway::MultiwayRuntime::from_env();
    state.agents.multiway_enabled = multiway.enabled();
    let mut multiway_mission: Option<String> = None;
    // Idle-sleep guard: held while at least one agent turn is in flight so
    // macOS doesn't hibernate mid-swarm and SIGSTOP the runner subprocesses.
    // Released on Drop, so a panic / hard-exit can't leave caffeinate behind.
    let mut idle_sleep_guard = crate::power::IdleSleepGuard::default();
    let mut fuzzy_runtime = FuzzySearchRuntime::new(theme, state.settings.highlight.clone());
    // The single-pane terminal pane's PtySession lives here (nit-core owns no
    // subprocess); reconciled against `state.terminal_pane_active` each tick.
    let mut terminal_pane: Option<crate::pty::PtySession> = None;
    // The modal terminal popup's PtySession. Distinct from the pane: closing
    // the popup HIDES it (the session persists) — it is killed only at quit.
    let mut terminal_popup_session: Option<crate::pty::PtySession> = None;
    // Polls the popup shell's cwd via sysinfo (throttled inside the probe)
    // so the popup title bar follows `cd` instead of staying pinned to the
    // spawn dir.
    let mut popup_cwd_probe = crate::shell_cwd::ShellCwdProbe::new();
    let mut vitals = VitalsState::default();
    let mut last_status_text = state.status.clone();
    let mut last_agent_event_epoch = state.agents.event_epoch;
    let initial_size = settle_initial_terminal_size(terminal, INITIAL_SIZE_SETTLE)?;
    let mut last_screen_size = Some((initial_size.width, initial_size.height));
    tracing::info!(
        "init_size size=({},{}) settle_ms={}",
        initial_size.width,
        initial_size.height,
        INITIAL_SIZE_SETTLE.as_millis()
    );
    tracing::info!("Nit editor started. Local proof monitoring uses configured checkers.");
    let mut ui = super::ui_events::UiEvents::start(&codex_runner.events, &claude_runner.events)?;
    let mut keyboard = terminal.keyboard_session();
    while !interrupted.load(Ordering::Acquire) && !ui.terminal_gone() {
        keyboard.sync(state.prompt, approvals.visible());
        // Shortcuts can continue the loop before the regular reconciliation.
        // Change the input target before reading another key or paste.
        if state.terminal_popup.toggle_requested {
            needs_redraw |= reconcile_terminal_popup(state, &mut terminal_popup_session, terminal);
        }
        fuzzy_runtime.tick_open(state);
        if let Some(deferred) = input_state.take_deferred() {
            if let Some(action) = map_key_to_action(deferred, state, &mut input_state) {
                prepare_clipboard_paste(state, &mut clipboard, &action);
                let action_copy = action.clone();
                let outcome = apply_action_with_syntax(state, syntax, action);
                if matches!(action_copy, Action::ToggleSyntax) {
                    fuzzy_runtime.update_syntax_config(state.settings.highlight.clone());
                }
                handle_clipboard_copy(state, &mut clipboard, &action_copy);
                handle_selection_autocopy(state, &mut clipboard, &mut input_state);
                if outcome.should_exit {
                    break;
                }
                needs_redraw = needs_redraw || outcome.state_changed;
            }
            continue;
        }

        // A shortcut may have requested a frame and continued the loop.
        // Once due, check the input queue without sleeping before the paint.
        let timeout = if needs_redraw {
            frame_interval
                .saturating_sub(last_render.elapsed())
                .max(fuzzy_runtime.paint_delay(state))
        } else if syntax.awaiting_interactive_result(state.active_editor_buffer_id)
            || syntax.awaiting_interactive_result(state.notes_buffer_id)
        {
            frame_interval.min(TICK_RATE)
        } else {
            TICK_RATE
        };
        let mut handled_input = false;
        // Modal handlers can continue directly to the next key. Yield to
        // both providers and the renderer even during sustained input.
        let mut next_event = if buffered_input >= 16 {
            None
        } else if let Some(event) = stashed_event.take() {
            Some(event)
        } else if state.fuzzy_search.open {
            ui.wait_for_search(timeout, &fuzzy_runtime)?
        } else {
            ui.wait(timeout)?
        };
        buffered_input += usize::from(next_event.is_some());
        if matches!(next_event, Some(Event::Resize(..))) {
            terminal.invalidate();
            needs_redraw = true;
            // Only combine adjacent resize notifications. Preserve the
            // first intervening keystroke, paste or mouse event in order.
            for event in ui.input.try_iter().take(31) {
                match event? {
                    latest @ Event::Resize(..) => next_event = Some(latest),
                    other => {
                        stashed_event = Some(other);
                        break;
                    }
                }
            }
        }
        if provider_approval_ready(state, &approvals) && approvals.changed() {
            if let Some(r) = state.verification.session_request.as_mut() {
                r.shown = None;
            }
            needs_redraw = true;
        }
        needs_redraw |= reader.expire_hint();
        if let Some(next_event) = next_event.filter(|event| {
            // Route wheel events through the same burst handler in Read
            // and Edit. Otherwise Read renders once for every trackpad tick.
            let wheel = matches!(event, Event::Mouse(m) if matches!(m.kind,
                MouseEventKind::ScrollUp | MouseEventKind::ScrollDown));
            let consumed = approvals.consumes(event)
                || (!wheel
                    && reader.handle(
                        event,
                        state,
                        &mut input_state,
                        syntax,
                        theme,
                        &mut clipboard,
                    ));
            needs_redraw |= consumed;
            !consumed
        }) {
            match next_event {
                // The discard dialog owns input even above a search or
                // embedded shell. Never paste or click through to either.
                Event::Paste(_) | Event::Mouse(_) if state.prompt.is_some() => continue,
                Event::Key(key) => {
                    if key.kind == KeyEventKind::Release {
                        continue;
                    }
                    handled_input = true;
                    if state.prompt.is_some() {
                        if let Some(action) = map_key_to_action(key, state, &mut input_state) {
                            let outcome = apply_action_with_syntax(state, syntax, action);
                            if outcome.should_exit {
                                break;
                            }
                            needs_redraw |= outcome.state_changed;
                        }
                        continue;
                    }
                    // Top-level modal: while the terminal popup is visible it
                    // swallows every key — forwarding to the shell — except the
                    // two intercepts (Ctrl+Shift+T / Esc) that close it.
                    if state.terminal_popup.visible {
                        if super::popup_keys::handle_terminal_popup_clipboard_key(
                            &key,
                            state,
                            terminal_popup_session.as_ref(),
                            &mut clipboard,
                        ) {
                            needs_redraw = true;
                            continue;
                        }
                        match terminal_popup_session_key(&key, terminal_popup_session.as_ref()) {
                            TerminalPopupKey::Close => {
                                state.terminal_popup.toggle_requested = true;
                            }
                            TerminalPopupKey::Forward(bytes) => {
                                if let Some(session) = terminal_popup_session.as_ref() {
                                    let _ = session.write_input(&bytes);
                                }
                            }
                            TerminalPopupKey::ForwardAndClose(bytes) => {
                                if let Some(session) = terminal_popup_session.as_ref() {
                                    let _ = session.write_input(&bytes);
                                }
                                state.terminal_popup.toggle_requested = true;
                            }
                            TerminalPopupKey::Ignore => {}
                        }
                        needs_redraw = true;
                        continue;
                    }
                    let station_tab_switch = state.station_chat_center()
                        && key.code == crossterm::event::KeyCode::F(6)
                        && key.modifiers.is_empty();
                    if is_job_pause_key(&key) && !station_tab_switch {
                        let outcome =
                            apply_action_with_syntax(state, syntax, Action::ToggleJobPause);
                        if outcome.should_exit {
                            break;
                        }
                        needs_redraw = needs_redraw || outcome.state_changed;
                        continue;
                    }
                    if !state.fuzzy_search.open
                        && state.command_line.is_none()
                        && state.prompt.is_none()
                        && matches!(
                            key,
                            KeyEvent {
                                code: KeyCode::Char('p')
                                    | KeyCode::Char('P')
                                    | KeyCode::Char('f')
                                    | KeyCode::Char('F'),
                                modifiers,
                                ..
                            } if modifiers.contains(KeyModifiers::CONTROL)
                        )
                    {
                        if let Some(action) = map_key_to_action(key, state, &mut input_state) {
                            prepare_clipboard_paste(state, &mut clipboard, &action);
                            let action_copy = action.clone();
                            let outcome = apply_action_with_syntax(state, syntax, action);
                            if matches!(action_copy, Action::ToggleSyntax) {
                                fuzzy_runtime
                                    .update_syntax_config(state.settings.highlight.clone());
                            }
                            handle_clipboard_copy(state, &mut clipboard, &action_copy);
                            handle_selection_autocopy(state, &mut clipboard, &mut input_state);
                            if outcome.should_exit {
                                break;
                            }
                            needs_redraw = needs_redraw || outcome.state_changed;
                        }
                        continue;
                    }
                    if state.fuzzy_search.open {
                        let screen = terminal.size().unwrap_or_default();
                        if handle_fuzzy_search_key(
                            &key,
                            state,
                            syntax,
                            &mut fuzzy_runtime,
                            &mut reader,
                            screen,
                        ) {
                            needs_redraw = true;
                            continue;
                        }
                    }
                    if state.command_line.is_some() {
                        if let Some(action) = map_key_to_action(key, state, &mut input_state) {
                            prepare_clipboard_paste(state, &mut clipboard, &action);
                            let action_copy = action.clone();
                            let outcome = apply_action_with_syntax(state, syntax, action);
                            if matches!(action_copy, Action::ToggleSyntax) {
                                fuzzy_runtime
                                    .update_syntax_config(state.settings.highlight.clone());
                            }
                            handle_clipboard_copy(state, &mut clipboard, &action_copy);
                            handle_selection_autocopy(state, &mut clipboard, &mut input_state);
                            if outcome.should_exit {
                                break;
                            }
                            needs_redraw = needs_redraw || outcome.state_changed;
                        }
                        continue;
                    }
                    if state.definition_popup.is_some() {
                        let screen = terminal.size().unwrap_or_default();
                        if handle_definition_popup_key(&key, state, screen) {
                            needs_redraw = true;
                            continue;
                        }
                    }
                    if state.agents.artifacts_popup_open {
                        let screen = terminal.size().unwrap_or_default();
                        if handle_artifacts_popup_key(
                            &key,
                            state,
                            &mut swarm,
                            &mut shadow,
                            &mut vitals,
                            Some(&codex_runner),
                            Some(&claude_runner),
                            &mut clipboard,
                            screen,
                            theme,
                        ) {
                            needs_redraw = true;
                            continue;
                        }
                    }
                    if state.agents.global_archive_open {
                        let screen = terminal.size().unwrap_or_default();
                        if handle_global_archive_key(&key, state, screen, theme) {
                            needs_redraw = true;
                            continue;
                        }
                    }
                    // Multiway live popup (NIT_MULTIWAY, Phase 6b): Ctrl+Shift+M
                    // toggles the "watch the agents think" overlay from any focus;
                    // while open it is modal and owns scroll/close. Gated on
                    // multiway_enabled so the off-path never sees these keys —
                    // byte-identical to NIT_MULTIWAY=0.
                    if state.agents.multiway_enabled {
                        if super::popup_keys::is_multiway_popup_toggle_key(&key) {
                            state.agents.show_multiway_popup = !state.agents.show_multiway_popup;
                            needs_redraw = true;
                            continue;
                        }
                        if handle_multiway_popup_key(&key, state) {
                            needs_redraw = true;
                            continue;
                        }
                    }
                    if state.show_help {
                        let screen = terminal.size().unwrap_or_default();
                        if handle_help_popup_key(&key, state, screen, theme) {
                            needs_redraw = true;
                            continue;
                        }
                    }
                    if state.show_substrate_overlay && handle_substrate_overlay_key(&key, state) {
                        needs_redraw = true;
                        continue;
                    }
                    // Switch the central surface before the shell or chat consumes F6.
                    if station_tab_switch
                        && state.command_line.is_none()
                        && state.prompt.is_none()
                        && state.search_prompt.is_none()
                        && state.file_tree.prompt.is_none()
                    {
                        let tab = if state.station_center_tab() == nit_core::StationCenterTab::Chat
                        {
                            nit_core::StationCenterTab::Editor
                        } else {
                            nit_core::StationCenterTab::Chat
                        };
                        state.select_station_center(tab);
                        needs_redraw = true;
                        continue;
                    }
                    // Terminal pane owns input while live; the Ctrl+\ toggle and
                    // the global quit fall through so the operator can escape.
                    if state.terminal_pane_active
                        && state.focus == PaneId::Notes
                        && !super::popup_keys::is_terminal_popup_toggle_key(&key)
                        && !crate::pty::is_terminal_toggle_key(&key)
                        && !is_global_quit_key(&key)
                    {
                        if let Some(session) = terminal_pane.as_ref() {
                            super::popup_keys::forward_terminal_key(
                                session,
                                key,
                                state,
                                &mut clipboard,
                            );
                            needs_redraw = true;
                            continue;
                        }
                    }
                    // Top-level overlay chord: `Ctrl+Shift+T` opens/closes the
                    // modal terminal popup from any focus (Editor, Chat,
                    // FileTree, AgentOps). Intercepted BEFORE the pane-
                    // specific handlers below so the chat input doesn't
                    // swallow it as a character keystroke. Mirrors the
                    // existing chord-precedence pattern for Ctrl+P / Ctrl+F.
                    if super::popup_keys::is_terminal_popup_toggle_key(&key) {
                        let outcome =
                            apply_action_with_syntax(state, syntax, Action::ToggleTerminalPopup);
                        if outcome.should_exit {
                            break;
                        }
                        needs_redraw = true;
                        continue;
                    }
                    if state.tree_focused() {
                        let screen = terminal.size().unwrap_or_default();
                        let tree_area = layout::split_for_state(screen, state).tree;
                        if handle_file_tree_key(&key, state, syntax, tree_area) {
                            needs_redraw = true;
                            continue;
                        }
                    }
                    if state.focus == PaneId::GateMonitor {
                        let gate =
                            layout::split_for_state(terminal.size().unwrap_or_default(), state)
                                .gate;
                        if gate_monitor_view::verification::handle_key(state, key, gate) {
                            needs_redraw = true;
                            continue;
                        }
                    }
                    if gate_monitor_view::skills::focused(state) {
                        let gate = layout::split(terminal.size().unwrap_or_default()).gate;
                        if gate_monitor_view::skills::handle_key(state, key, gate) {
                            needs_redraw = true;
                            continue;
                        }
                    }
                    if state.focus == PaneId::Changes {
                        let area = layout::split(terminal.size().unwrap_or_default()).changes;
                        if change_followup::key(state, &swarm, key, &mut clipboard) {
                            needs_redraw = true;
                            continue;
                        }
                        if handle_change_review_key(key, state, syntax, area) {
                            needs_redraw = true;
                            continue;
                        }
                    }
                    if matches!(
                        state.workspace_access,
                        nit_core::state::WorkspaceAccess::Pending { .. }
                            | nit_core::state::WorkspaceAccess::ConfirmAuto { .. }
                    ) && matches!(key.code, event::KeyCode::Char('y' | 'n'))
                        && key.modifiers.contains(event::KeyModifiers::CONTROL)
                    {
                        let area =
                            layout::split_for_state(terminal.size().unwrap_or_default(), state)
                                .notes;
                        if !crate::widgets::agent_console_view::workspace_choice_visible(
                            area, state,
                        ) {
                            state.status =
                                Some("Resize Agent Chat to review the permission request.".into());
                            needs_redraw = true;
                            continue;
                        }
                    }
                    if handle_agent_station_key_with_clipboard(
                        key,
                        state,
                        &mut vitals,
                        Some(&codex_runner),
                        Some(&claude_runner),
                        &mut swarm,
                        &mut shadow,
                        &mut clipboard,
                    ) {
                        needs_redraw = true;
                        continue;
                    }
                    if handle_editor_buffer_shortcuts(key, state, syntax, &mut clipboard) {
                        needs_redraw = true;
                        continue;
                    }
                    if let Some(action) = map_key_to_action(key, state, &mut input_state) {
                        prepare_clipboard_paste(state, &mut clipboard, &action);
                        let action_copy = action.clone();
                        let outcome = apply_action_with_syntax(state, syntax, action);
                        if matches!(action_copy, Action::ToggleSyntax) {
                            fuzzy_runtime.update_syntax_config(state.settings.highlight.clone());
                        }
                        handle_clipboard_copy(state, &mut clipboard, &action_copy);
                        handle_selection_autocopy(state, &mut clipboard, &mut input_state);
                        if outcome.should_exit {
                            break;
                        }
                        needs_redraw = needs_redraw || outcome.state_changed;
                    }
                }
                Event::Paste(text) => {
                    handled_input = true;
                    // A modal owns paste even when its contents are read-only.
                    if state.terminal_popup.visible {
                        if let Some(session) = terminal_popup_session.as_ref() {
                            let _ = session.paste(&text);
                        }
                        needs_redraw = true;
                    } else if state.agents.artifacts_popup_open {
                        if paste_artifact_reply(state, &swarm, &text) {
                            state.agents.note_event();
                            vitals.record_agent_event(Instant::now());
                            needs_redraw = true;
                        }
                    } else if state.terminal_pane_active && state.focus == PaneId::Notes {
                        if let Some(session) = terminal_pane.as_ref() {
                            let _ = session.paste(&text);
                        }
                        needs_redraw = true;
                    } else if change_followup::focused(state) {
                        if !text.is_empty() {
                            change_followup::draft(state, &swarm, Some(&text));
                        }
                        needs_redraw = true;
                    } else if handle_paste_event(
                        &text,
                        state,
                        syntax,
                        &mut fuzzy_runtime,
                        &mut vitals,
                    ) {
                        if state.focus == PaneId::Notes
                            && state.command_line.is_none()
                            && state.search_prompt.is_none()
                            && !state.fuzzy_search.open
                        {
                            pin_composing_mission(state, &swarm);
                        }
                        needs_redraw = true;
                    }
                }
                Event::Mouse(mouse) => {
                    handled_input = true;
                    // The popup absorbs mouse events so clicks can't fall
                    // through to the dimmed layout behind it. A Left-button
                    // down OUTSIDE the popup rect is the outside-click close
                    // affordance (mirrors definition_popup et al.); every
                    // other mouse event inside or outside is dropped so a
                    // drag-select on the chat below doesn't leak through.
                    if state.terminal_popup.visible {
                        let screen = terminal.size().unwrap_or_default();
                        let popup_area = crate::widgets::terminal_popup::popup_rect(screen);
                        match mouse.kind {
                            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                                if scroll_terminal_under_pointer(
                                    state,
                                    terminal_pane.as_ref(),
                                    terminal_popup_session.as_ref(),
                                    &mouse,
                                ) {
                                    needs_redraw = true;
                                }
                            }
                            MouseEventKind::Down(crossterm::event::MouseButton::Left)
                                if !point_in_rect(mouse.column, mouse.row, popup_area) =>
                            {
                                // Outside-click closes the modal.
                                state.terminal_popup.toggle_requested = true;
                                needs_redraw = true;
                            }
                            _ => {
                                // Inside the popup: route to the mouse handler so a
                                // drag selects the grid. The handler absorbs
                                // non-grid clicks (the popup is modal).
                                if handle_mouse_event_with_swarm(
                                    &swarm,
                                    mouse,
                                    screen,
                                    syntax,
                                    state,
                                    &mut fuzzy_runtime,
                                    &mut reader,
                                    &mut input_state,
                                    &mut clipboard,
                                    theme,
                                ) {
                                    needs_redraw = true;
                                }
                            }
                        }
                        continue;
                    }
                    let screen = terminal.size().unwrap_or_default();
                    let is_scroll = matches!(
                        mouse.kind,
                        MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
                    );
                    // Wheel over an inline terminal scrolls its scrollback rather
                    // than the chat/editor underneath it.
                    if is_scroll
                        && scroll_terminal_under_pointer(
                            state,
                            terminal_pane.as_ref(),
                            terminal_popup_session.as_ref(),
                            &mouse,
                        )
                    {
                        needs_redraw = true;
                        continue;
                    }
                    // Coalesce drag events the same way scroll events get
                    // coalesced below: each drag fires the popup-body /
                    // chat-thread mapper which calls `build_lines`
                    // (markdown rendering + syntax highlighting), so a
                    // burst of 30+ drag events per gesture compounds into
                    // visible scroll lag. Replace the to-handle event
                    // with the LAST drag in the burst — auto-scroll
                    // overshoot already scales with mouse-distance-past-
                    // edge so dropping intermediate drags doesn't hurt
                    // scroll throughput.
                    let mut to_handle = mouse;
                    if matches!(to_handle.kind, MouseEventKind::Drag(_)) {
                        for next in ui.input.try_iter().take(31) {
                            match next? {
                                Event::Mouse(m) if matches!(m.kind, MouseEventKind::Drag(_)) => {
                                    to_handle = m;
                                }
                                other => {
                                    stashed_event = Some(other);
                                    break;
                                }
                            }
                        }
                    }
                    let mut mouse_changed = handle_mouse_event_with_swarm(
                        &swarm,
                        to_handle,
                        screen,
                        syntax,
                        state,
                        &mut fuzzy_runtime,
                        &mut reader,
                        &mut input_state,
                        &mut clipboard,
                        theme,
                    );
                    if let Some(choice) = input_state.access_choice.take() {
                        // Mouse and keyboard choices share one consent check, including
                        // the workspace, pending draft and active mission guards.
                        if matches!(
                            state.workspace_access,
                            nit_core::state::WorkspaceAccess::Pending { .. }
                                | nit_core::state::WorkspaceAccess::ConfirmAuto { .. }
                        ) {
                            approvals.workspace_clicked();
                            super::agent_station::handle_agent_console_key(
                                choice,
                                state,
                                &mut vitals,
                                Some(&codex_runner),
                                Some(&claude_runner),
                                &mut swarm,
                                &mut shadow,
                                &mut clipboard,
                            );
                        }
                    }
                    // Coalesce pending scroll events to prevent phantom-offset
                    // lag from trackpad momentum scrolling. Without this, each
                    // queued scroll event triggers a full render cycle, so
                    // reversing direction feels delayed.
                    if is_scroll {
                        for next in ui.input.try_iter().take(31) {
                            match next? {
                                Event::Mouse(m)
                                    if matches!(
                                        m.kind,
                                        MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
                                    ) =>
                                {
                                    mouse_changed |= scroll_terminal_under_pointer(
                                        state,
                                        terminal_pane.as_ref(),
                                        terminal_popup_session.as_ref(),
                                        &m,
                                    ) || handle_mouse_event_with_swarm(
                                        &swarm,
                                        m,
                                        screen,
                                        syntax,
                                        state,
                                        &mut fuzzy_runtime,
                                        &mut reader,
                                        &mut input_state,
                                        &mut clipboard,
                                        theme,
                                    );
                                }
                                other => {
                                    stashed_event = Some(other);
                                    break;
                                }
                            }
                        }
                    }
                    if mouse_changed {
                        clamp_modal_scroll_offsets(state, screen, theme);
                        needs_redraw = true;
                    }
                }
                Event::Resize(w, h) => {
                    let ts = app_start.elapsed();
                    tracing::info!(
                        "resize_event ts_ms={} w={} h={} prev_size={:?}",
                        ts.as_millis(),
                        w,
                        h,
                        last_screen_size
                    );
                    last_resize_event = Some((ts, w, h));
                    needs_redraw = true;
                }
                _ => {}
            }
        }

        // Typing or pasting via a terminal without bracketed paste can deliver
        // several characters together. Paint their combined edit in one frame.
        if handled_input
            && state.focus == PaneId::Editor
            && state.mode == Mode::Insert
            && buffered_input < 16
            && !ui.input.is_empty()
        {
            continue;
        }
        buffered_input = 0;
        if !handled_input && matches!(state.focus, PaneId::Editor) && state.mode == Mode::Insert {
            if let Some(action) = input_state.flush_insert_timeout() {
                prepare_clipboard_paste(state, &mut clipboard, &action);
                let action_copy = action.clone();
                let outcome = apply_action_with_syntax(state, syntax, action);
                handle_clipboard_copy(state, &mut clipboard, &action_copy);
                handle_selection_autocopy(state, &mut clipboard, &mut input_state);
                if outcome.should_exit {
                    break;
                }
                needs_redraw = needs_redraw || outcome.state_changed;
            }
        }

        // job tick
        if last_job.elapsed() >= JOB_TICK {
            tick_agent_turn_liveness(state);
            // Sync the idle-sleep guard with the current in-flight count.
            // 120ms cadence is plenty fast — the worst case is "turn started
            // 119ms ago and the system has already begun the idle-sleep
            // countdown", which the assertion still cancels in time. Costs
            // nothing when the count and setting haven't changed.
            idle_sleep_guard.sync(
                state.settings.power.prevent_idle_sleep_during_turns,
                state.agents.active_turns.len(),
            );
            last_job = Instant::now();
        }

        // metabolic tick — wall-clock substrate sweep, no gen advance.
        // Phase 9: interval breathes with mood (Exploration 10s, Consolidation
        // 5s, Defensive 3s).
        if last_metabolism.elapsed()
            >= nit_core::metabolism::tick_interval_for(state.substrate.mood)
        {
            let outcome = nit_core::metabolism::tick(state);
            if !outcome.is_noop() {
                needs_redraw = true;
            }
            last_metabolism = Instant::now();
        }

        // drain logs
        while let Ok(line) = log_rx.try_recv() {
            let now = Instant::now();
            record_log_line_vitals(&mut vitals, now, &line);
            state.receive_log(line.clone());
            append_log_to_agent_diagnostics(state, &line);
            needs_redraw = true;
        }

        needs_redraw |= drain_tree_events(state, &file_tree_runner, &mut vitals);

        // fuzzy search runner events
        while let Ok(event) = fuzzy_runtime.indexer.events.try_recv() {
            handle_fuzzy_index_event(state, &mut fuzzy_runtime, event);
            needs_redraw = needs_redraw || state.fuzzy_search.open;
        }
        while let Ok(event) = fuzzy_runtime.fuzzy.events.try_recv() {
            handle_fuzzy_file_event(state, &mut fuzzy_runtime, event);
            needs_redraw = needs_redraw || state.fuzzy_search.open;
        }
        while let Ok(event) = fuzzy_runtime.content.events.try_recv() {
            handle_fuzzy_content_event(state, &mut fuzzy_runtime, event);
            needs_redraw = needs_redraw || state.fuzzy_search.open;
        }
        while let Ok(event) = fuzzy_runtime.preview.events.try_recv() {
            handle_fuzzy_preview_event(state, &mut fuzzy_runtime, event);
            needs_redraw = needs_redraw || state.fuzzy_search.open;
        }

        // nit-mcp back-channel events (*Request variants from subprocess
        // Codex agents).  Mint-on-apply ids live on the main thread, so the
        // listener is just a translator from socket bytes to AgentBusEvent.
        if let Some(rx) = mcp_event_rx.as_ref() {
            while let Ok(event) = rx.try_recv() {
                record_agent_bus_vitals(&mut vitals, &event);
                event.apply(state);
                needs_redraw = true;
            }
        }

        // codex runner events: collect this tick's batch first so the
        // heartbeat coalescer can drop dominated heartbeats before the
        // per-event side-effect pipeline runs. Other variants are
        // preserved verbatim (see crate::app::event_coalesce docs).
        needs_redraw |= swarm
            .chat_steers
            .poll(state, &mut vitals, &codex_runner, &claude_runner);
        needs_redraw |= swarm.poll_live_followups(state);
        let mut codex_batch = swarm.take_ready_live_terminals();
        codex_batch.extend(ui.codex.drain());
        codex_batch.append(&mut state.agents.rejected_codex_turns);
        if !codex_batch.is_empty() {
            super::event_coalesce::coalesce_heartbeats(&mut codex_batch);
            for event in codex_batch {
                let outcome = super::event_drain::drain_codex_event(
                    state,
                    &mut vitals,
                    &codex_runner,
                    &claude_runner,
                    &mut swarm,
                    &mut shadow,
                    Some(&genome_worker),
                    Some(&compile_gate),
                    event,
                );
                if outcome.redraw {
                    needs_redraw = true;
                }
            }
        }

        // claude runner events
        let mut claude_batch: Vec<AgentBusEvent> = ui.claude.drain().collect();
        claude_batch.append(&mut state.agents.rejected_claude_turns);
        if !claude_batch.is_empty() {
            super::event_coalesce::coalesce_heartbeats(&mut claude_batch);
            for event in claude_batch {
                let outcome = super::event_drain::drain_claude_event(
                    state,
                    &mut vitals,
                    &codex_runner,
                    &claude_runner,
                    &mut swarm,
                    &mut shadow,
                    Some(&genome_worker),
                    Some(&compile_gate),
                    event,
                );
                if outcome.redraw {
                    needs_redraw = true;
                }
            }
        }

        // Multiway search lifecycle: start a pending `@multiway` submit, surface
        // its progress on the status line, honour a pending `/abort`, and reap
        // finished runs. Every step is inert unless NIT_MULTIWAY is on, because
        // the intent fields are only ever set on the enabled submit path.
        if drive_multiway(
            state,
            &mut multiway,
            &mut multiway_mission,
            &multiway_claude_config,
        ) {
            needs_redraw = true;
        }

        // Async backend-probe events (cache-miss path of init_agents).
        // Bypasses the runner channels because the probe thread runs
        // before any runner exists. One event per backend; redraw on each
        // so the operator sees the loader clear immediately.
        for event in nit_core::agent_bus::async_queue::drain() {
            event.apply(state);
            needs_redraw = true;
        }

        if file_tree_tick(state, &file_tree_runner) {
            needs_redraw = true;
        }

        if reconcile_terminal_pane(state, &mut terminal_pane, terminal) {
            needs_redraw = true;
        }

        if reconcile_terminal_popup(state, &mut terminal_popup_session, terminal) {
            needs_redraw = true;
        }

        // syntax ticks
        let editor_id = state.active_editor_buffer_id;
        let notes_id = state.notes_buffer_id;
        // Cross-buffer reactivation and tree renames can request a full
        // reparse outside the focused editor's key dispatch.
        syntax.note_buffer_change(editor_id, state.editor_buffer_mut());
        syntax.tick(editor_id, state.editor_buffer());
        syntax.tick(notes_id, state.notes_buffer());
        needs_redraw |= syntax.poll_results(editor_id, state.editor_buffer().version());
        needs_redraw |= syntax.poll_results(notes_id, state.notes_buffer().version());

        let generation = state.change_review.preview_generation;
        review_runtime.tick(&state.workspace_root, &mut state.change_review);
        if generation != state.change_review.preview_generation {
            needs_redraw = true;
            if state
                .ui_selection
                .is_some_and(|s| s.pane == nit_core::UiSelectionPane::ChangesPatch)
            {
                reset_ui_selection(state, &mut input_state);
            }
        }
        let now = Instant::now();
        if state.status != last_status_text {
            if let Some(status) = state.status.as_deref() {
                // Banners can repeat a typed failure and contain arbitrary paths.
                if status_looks_busy(status) {
                    vitals.record_job_event(now);
                }
            }
            last_status_text = state.status.clone();
        }
        if let Some(message) = state.agents.pending_legacy_notes_alert.take() {
            state.agents.alerts.push(AgentAlert {
                severity: AgentAlertSeverity::Info,
                source: "migration".into(),
                message: message.clone(),
                at: timestamp_label(state),
            });
            state.agents.diag_events.push(AgentDiagnosticEvent {
                severity: AgentAlertSeverity::Info,
                source: "migration".into(),
                message,
                at: timestamp_label(state),
            });
            state.agents.note_event();
            needs_redraw = true;
        }
        if state.agents.event_epoch != last_agent_event_epoch {
            let pulses = state
                .agents
                .event_epoch
                .wrapping_sub(last_agent_event_epoch);
            vitals.record_agent_events(now, pulses);
            last_agent_event_epoch = state.agents.event_epoch;
        }
        // Drain file watcher notifications — reload any open buffers
        // that changed on disk and route every event through the
        // workspace-scan runtime for genome cache invalidation.
        let editor_version = state.editor_buffer().version();
        drain_file_watcher(
            state,
            syntax,
            &file_watcher,
            &mut workspace_scan,
            startup_source.as_mut(),
        );
        needs_redraw |=
            state.editor_buffer().version() != editor_version || state.status != last_status_text;
        if startup_source.is_some() && state.verification.session_request.is_some() {
            needs_redraw |= super::startup_proof::review_session(state, &mut startup_proof, enroll);
        }
        // Mission proof reports remain independent. A background result
        // never authorizes completion of a swarm or initiates a writer.
        if startup_proof.is_none() {
            state.verification.requested = false;
        }
        let source_update = startup_source
            .as_mut()
            .and_then(|worker| worker.tick(state));
        let proof_update = startup_proof.as_mut().and_then(|worker| worker.tick(state));
        if proof_update.is_some() || source_update.is_some() {
            needs_redraw = true;
            if let Some(label) = proof_update {
                state.verification_status = Some(label);
            } else if startup_proof.is_none()
                || state.verification.proof_waiting
                || state.verification.agent_only
            {
                state.verification_status = source_update;
            }
        }
        for (mid, retry) in swarm.poll_proofs(state) {
            mark_mission_provenance_dirty(state, &mid);
            needs_redraw = true;
            if let Some(dispatch) = retry {
                dispatch_swarm_prompt(
                    state,
                    &mut vitals,
                    Some(&codex_runner),
                    Some(&claude_runner),
                    dispatch,
                );
            }
        }

        if flush_agent_run_provenance(state, &mut swarm).is_err() {
            let now = Instant::now();
            vitals.record_diag_event(now, DiagSeverity::Warn);
        }

        // redraw — gated on the per-frame minimum interval so high-volume
        // bus bursts can't repaint faster than the terminal compositor.
        // `needs_redraw` is left true on a deferred redraw so the next
        // iteration wakes at the frame boundary (see input-poll timeout).
        if (needs_redraw
            || last_tick.elapsed() >= repaint_interval(state, &swarm, workspace_scan.is_scanning()))
            && last_render.elapsed() >= frame_interval
            && fuzzy_runtime.paint_delay(state).is_zero()
        {
            fuzzy_runtime.pending_frame = None;
            system_stats.refresh_if_needed();
            let now = Instant::now();
            let dt = now.saturating_duration_since(last_vitals_sample);
            last_vitals_sample = now;
            let vitals_snapshot = sample_agent_vitals(state, &mut vitals, now, dt);
            file_watcher.sync_editor_buffers(state);

            drain_genome_results(state, &genome_worker, &mut workspace_scan);
            super::compile_gate::drain_compile_results(
                state,
                &compile_gate,
                &mut vitals,
                &codex_runner,
                &claude_runner,
            );
            // EVALUATE click → walk + queue stale files. `rescan` no-ops
            // while a scan is in flight, so a stuck flag can't double-queue.
            if state.agents.workspace_scan_requested {
                state.agents.workspace_scan_requested = false;
                workspace_scan.rescan(state);
                let (_done, queued) = workspace_scan.progress();
                // Refresh dry-walk counts (total may have drifted from external
                // edits; stale = whatever rescan just queued).
                let (_stale, total) =
                    crate::workspace_scan::WorkspaceScanRuntime::count_workspace(state);
                state.agents.workspace_scan_total_files = total;
                state.agents.workspace_scan_stale_files = queued;
                if queued == 0 {
                    // Cache fully fresh — surface "up to date" instead of
                    // leaving a misleading "evaluating…" status on screen.
                    state.status =
                        Some("Genome cache up to date — no files need re-evaluation".into());
                    state.agents.workspace_scan_clean = true;
                } else {
                    state.status = Some(format!("Evaluating genome for {queued} files…"));
                    state.agents.workspace_scan_clean = false;
                }
            }
            // Non-blocking background scan; cap adapts to available_parallelism().
            workspace_scan.drive(&genome_worker);
            // Surface progress to the agent-console breather; None when idle so
            // the indicator auto-hides. Detect scanning→idle to flip clean.
            let was_scanning = state.agents.workspace_scan_progress.is_some();
            let is_scanning_now = workspace_scan.is_scanning();
            state.agents.workspace_scan_progress = if is_scanning_now {
                Some(workspace_scan.progress())
            } else {
                None
            };
            if was_scanning && !is_scanning_now {
                // Scan just drained — every queued file has a fresh report
                // now, so stale drops to 0 and the cache is clean.
                state.agents.workspace_scan_clean = true;
                state.agents.workspace_scan_stale_files = 0;
            }

            // Dispatch save-triggered genome evaluation to background worker.
            // Non-code files (markdown, config, plaintext) skip evaluation —
            // the metric is only meaningful for code, and computing it for
            // a README just to throw the report away is waste.
            if let Some(path) = state.genome_save_eval_pending.take() {
                if crate::workspace_scan::is_code_file(&path) {
                    genome_worker.evaluate_saved_file(path);
                }
            }

            // Auto-compute genome report for the active editor buffer if missing.
            maybe_compute_genome_report(state, &genome_worker);

            let popup_live_cwd = if state.terminal_popup.visible {
                terminal_popup_session
                    .as_ref()
                    .and_then(|s| s.process_id())
                    .and_then(|pid| popup_cwd_probe.cwd(pid))
            } else {
                None
            };
            keyboard.sync(state.prompt, approvals.visible());
            last_render = Instant::now();
            let result = draw(
                terminal,
                state,
                &swarm,
                &workspace_scan,
                theme,
                &panel_theme,
                &popup_theme,
                syntax,
                &system_stats,
                fuzzy_runtime
                    .preview_error
                    .as_deref()
                    .map_or(Ok(fuzzy_runtime.preview_model.as_ref()), Err),
                &mut fuzzy_runtime.preview_scroll_delta,
                terminal_pane.as_ref(),
                terminal_popup_session.as_ref(),
                popup_live_cwd.as_deref(),
                &vitals_snapshot,
                &mut approvals,
                &mut reader,
            )?;
            if let FrameResult::Painted(screen) = result {
                let size = (screen.width, screen.height);
                if Some(size) != last_screen_size {
                    let ts = app_start.elapsed();
                    let last_resize = last_resize_event
                        .as_ref()
                        .map(|(t, w, h)| (t.as_millis(), *w, *h));
                    tracing::info!(
                        "draw_size ts_ms={} size={:?} prev={:?} last_resize_event={:?} trigger_handled_input={}",
                        ts.as_millis(),
                        size,
                        last_screen_size,
                        last_resize,
                        handled_input
                    );
                    last_screen_size = Some(size);
                }
            }
            needs_redraw = result == FrameResult::Retry;
            last_tick = Instant::now();
        }
    }
    // For direct exits, unwind while the input reader is still running.
    drop(keyboard);
    drop(startup_proof);
    drop(swarm);
    file_tree_runner.shutdown();
    file_watcher.shutdown();
    codex_runner.shutdown();
    claude_runner.shutdown();
    fuzzy_runtime.shutdown();
    if let Some(mut session) = terminal_pane.take() {
        session.shutdown();
    }
    // The popup shell persists across hide; quitting nit kills it here.
    if let Some(mut session) = terminal_popup_session.take() {
        session.shutdown();
    }
    Ok(())
}

/// Scroll whichever embedded terminal the pointer sits over, resolving inline
/// vs popup through the per-frame `terminal_select_regions` snapshot so the
/// input layer can reach the right `PtySession` (which lives here in the
/// runner, not in `AppState`). The snapshot rects are absolute screen
/// coordinates, so a raw `MouseEvent` column/row maps directly. Returns true
/// when a terminal consumed the wheel (so the generic scroll handler is
/// skipped).
fn scroll_terminal_under_pointer(
    state: &AppState,
    terminal_pane: Option<&crate::pty::PtySession>,
    terminal_popup_session: Option<&crate::pty::PtySession>,
    mouse: &crossterm::event::MouseEvent,
) -> bool {
    const TERMINAL_SCROLL_LINES: usize = 3;
    let Some(region) = state.terminal_select_regions.iter().rev().find(|r| {
        mouse.column >= r.x
            && mouse.column < r.x.saturating_add(r.width)
            && mouse.row >= r.y
            && mouse.row < r.y.saturating_add(r.height)
    }) else {
        return false;
    };
    let session = match region.pane {
        nit_core::UiSelectionPane::TerminalPopup => terminal_popup_session,
        nit_core::UiSelectionPane::Terminal if !state.fuzzy_search.open => terminal_pane,
        _ => None,
    };
    let Some(session) = session else {
        return false;
    };
    match mouse.kind {
        MouseEventKind::ScrollUp => session.scroll_up(TERMINAL_SCROLL_LINES),
        MouseEventKind::ScrollDown => session.scroll_down(TERMINAL_SCROLL_LINES),
        _ => return false,
    }
    true
}

/// Inner chat-pane dimensions for the terminal PTY winsize. The chat pane draws
/// an all-borders block, so the shell fills the area minus one cell per side.
fn terminal_pane_size(terminal: &FrameTerminal, state: &AppState) -> crate::pty::PtySize {
    let screen = terminal.size().unwrap_or_default();
    let notes = layout::split_for_state(screen, state).notes;
    crate::pty::PtySize {
        rows: notes.height.saturating_sub(2).max(1),
        cols: notes.width.saturating_sub(2).max(1),
    }
}

/// Spawn the shell on first toggle-on; keep it parked across tab swaps so
/// re-opening AGENT CHAT → TERMINAL resumes the same shell with its history
/// and live processes intact. Mirrors the modal popup's hide-not-kill
/// semantics. The shell is only torn down when:
///
///   * the operator runs `exit` (or it dies) — pane reverts to chat,
///   * `nit` shuts down (the runner's drop path takes the session).
///
/// Returns whether a redraw is needed.
fn reconcile_terminal_pane(
    state: &mut AppState,
    terminal_pane: &mut Option<crate::pty::PtySession>,
    terminal: &FrameTerminal,
) -> bool {
    if state.terminal_pane_active {
        // Operator ran `exit` (or the shell crashed) while the pane was
        // visible — flip back to chat so they don't see a dead shell
        // sitting there. Re-clicking TERMINAL spawns a fresh session.
        if terminal_pane.as_ref().is_some_and(|s| s.has_exited()) {
            if let Some(mut session) = terminal_pane.take() {
                session.shutdown();
            }
            state.terminal_pane_ended();
            return true;
        }
        if terminal_pane.is_none() {
            match crate::pty::PtySession::spawn(
                &state.workspace_root,
                terminal_pane_size(terminal, state),
            ) {
                Ok(session) => {
                    *terminal_pane = Some(session);
                    return true;
                }
                Err(err) => {
                    state.terminal_pane_ended();
                    state.status = Some(format!("Terminal: {err}"));
                    return true;
                }
            }
        }
        if let Some(session) = terminal_pane.as_ref() {
            let _ = session.resize(terminal_pane_size(terminal, state));
            return session.take_output_changed();
        }
        false
    } else {
        // PARKED: keep the session alive so the operator can flip back
        // to TERMINAL and pick up where they left off. The only cleanup
        // here is reaping a parked session that died on its own; an
        // owner-driven shutdown happens at `nit` quit.
        if terminal_pane.as_ref().is_some_and(|s| s.has_exited()) {
            if let Some(mut session) = terminal_pane.take() {
                session.shutdown();
            }
        }
        false
    }
}

/// Inner dimensions of the modal terminal popup for the PTY winsize. The popup
/// draws an all-borders block, so the shell fills its area minus one cell/side.
fn terminal_popup_size(terminal: &FrameTerminal) -> crate::pty::PtySize {
    let area = crate::widgets::terminal_popup::popup_rect(terminal.size().unwrap_or_default());
    crate::pty::PtySize {
        rows: area.height.saturating_sub(2).max(1),
        cols: area.width.saturating_sub(2).max(1),
    }
}

/// Service a pending popup toggle and keep the shell live. Unlike the pane,
/// closing only HIDES (the session persists, killed at quit), so re-opening
/// resumes the same shell — unless it exited, in which case a fresh one spawns
/// in the re-pinned cwd. The PTY parser marks new output and shell exits.
fn reconcile_terminal_popup(
    state: &mut AppState,
    popup: &mut Option<crate::pty::PtySession>,
    terminal: &FrameTerminal,
) -> bool {
    if std::mem::take(&mut state.terminal_popup.toggle_requested) {
        let exited = popup.as_ref().is_some_and(|s| s.has_exited());
        let cwd = state.workspace_root.clone();
        state.terminal_popup.apply_toggle(&cwd, exited);
        let needs_spawn = popup.is_none() || popup.as_ref().is_some_and(|s| s.has_exited());
        if state.terminal_popup.visible && needs_spawn {
            if let Some(mut dead) = popup.take() {
                dead.shutdown();
            }
            let dir = state.terminal_popup.cwd.clone().unwrap_or(cwd);
            match crate::pty::PtySession::spawn(&dir, terminal_popup_size(terminal)) {
                Ok(session) => *popup = Some(session),
                Err(err) => {
                    state.terminal_popup.visible = false;
                    state.status = Some(format!("Terminal popup: {err}"));
                }
            }
        }
        return true;
    }
    state.terminal_popup.visible && popup.as_ref().is_some_and(|s| s.take_output_changed())
}

pub(super) fn settle_initial_terminal_size(
    terminal: &mut FrameTerminal,
    max_wait: Duration,
) -> io::Result<Rect> {
    let mut size = terminal.size()?;
    let start = Instant::now();
    let mut probes = 0;
    while start.elapsed() < max_wait {
        thread::sleep(Duration::from_millis(10));
        let current = terminal.size()?;
        if current == size {
            break;
        }
        probes += 1;
        tracing::info!(
            "init_size_probe ts_ms={} size=({},{}) prev=({},{})",
            start.elapsed().as_millis(),
            current.width,
            current.height,
            size.width,
            size.height
        );
        size = current;
    }
    if probes > 0 {
        tracing::info!(
            "init_size_settle ts_ms={} size=({},{}) probes={}",
            start.elapsed().as_millis(),
            size.width,
            size.height,
            probes
        );
    }
    Ok(size)
}

/// Per-tick multiway lifecycle: start a pending `@multiway` search, surface its
/// progress on the status line, honour a pending `/abort`, and reap finished
/// runs. Returns whether the status line changed so the caller can redraw.
/// Every step is inert unless `NIT_MULTIWAY` is on, because the intent fields
/// are only ever set on the enabled submit path.
fn drive_multiway(
    state: &mut AppState,
    multiway: &mut crate::multiway::MultiwayRuntime,
    active_mission: &mut Option<String>,
    claude_config: &ClaudeRunnerConfig,
) -> bool {
    let mut changed = false;
    let abort = std::mem::take(&mut state.agents.pending_multiway_abort);
    if abort {
        multiway.abort_all();
        state.agents.pending_multiway = None;
        state.agents.pending_multiway_mood = None;
    }
    if std::mem::take(&mut state.agents.pending_multiway_graph) {
        render_multiway_graph(state);
        changed = true;
    }
    if let Some(mission) = active_mission.as_deref() {
        // The worker sends its final event before marking itself finished.
        // Sample first so a concurrent completion cannot lose the final
        // message between poll and cleanup.
        let finished = !multiway.is_active(mission);
        for event in multiway.poll(mission) {
            match event {
                crate::multiway::MultiwayEvent::View(view) => {
                    // Live "watch the agents think" feed: swap in the latest
                    // snapshot. The popup auto-opens once at search start; we do
                    // NOT re-open per view, so a manual close (Ctrl+Shift+M / q /
                    // Esc) stays closed while the search keeps streaming —
                    // reopening shows the live state. (6b close/reopen contract.)
                    state.agents.multiway_view = Some(view);
                }
                other => state.status = Some(multiway_status_line(&other)),
            }
            changed = true;
        }
        if finished {
            multiway.cleanup_finished();
            *active_mission = None;
        }
    }
    if let Some(pending) = state.agents.pending_multiway.take() {
        start_multiway(state, multiway, active_mission, claude_config, &pending);
        changed = true;
    }
    changed
}

/// Phase 6a: render the most recent persisted multiway DAG to an image and open
/// it in the OS viewer. v1 reads `<state_dir>/multiway/<mission>.json` (written
/// when a search ends), so it shows the last completed run. The load + `dot`
/// spawn run on a detached worker so a large graph never blocks the event loop;
/// `render_and_open` writes a placeholder, opens the viewer, then overwrites it.
/// Best-effort: a missing DAG surfaces a hint, and a render failure (e.g. no
/// graphviz, which saves the `.dot` instead) is swallowed by the worker.
fn render_multiway_graph(state: &mut AppState) {
    let Some(base) = nit_utils::paths::state_dir().or_else(nit_utils::paths::data_dir) else {
        state.status = Some("multiway: no state directory for graph render".to_owned());
        return;
    };
    let Some(dag) = latest_multiway_dag(&base.join("multiway")) else {
        state.status = Some("multiway: no search DAG yet — run a multiway search first".to_owned());
        return;
    };
    state.status = Some("multiway: rendering graph…".to_owned());
    let _ = std::thread::Builder::new()
        .name("nit-multiway-graph".to_owned())
        .spawn(move || {
            if let Ok(graph) = nit_multiway::graph::Graph::load(&dag) {
                let _ = crate::multiway::render::render_and_open(&graph, &base);
            }
        });
}

/// The newest `*.json` DAG under the multiway state dir, by mtime.
fn latest_multiway_dag(dir: &std::path::Path) -> Option<std::path::PathBuf> {
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .max_by_key(|path| {
            std::fs::metadata(path)
                .and_then(|meta| meta.modified())
                .ok()
        })
}

/// DAGs and worktree roots are shared across projects and nit processes.
pub(super) fn next_multiway_mission_id() -> String {
    static SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let sequence = SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!(
        "mw-{}-{}-{sequence}",
        nit_utils::now_millis(),
        std::process::id()
    )
}

/// Spawn a dedicated `ClaudeRunner` and start a search from a pending multiway
/// dispatch, mapping its source to a `(SearchPolicy, Task)` first. v1 runs one
/// search at a time; the mission id keys both the persisted DAG file and the
/// throwaway `refs/nit-multiway/<mission>/*` namespace.
pub(super) fn start_multiway(
    state: &mut AppState,
    multiway: &mut crate::multiway::MultiwayRuntime,
    active_mission: &mut Option<String>,
    claude_config: &ClaudeRunnerConfig,
    pending: &nit_core::PendingMultiway,
) {
    // Each request gets a fresh mission ID. A per-ID runtime check cannot
    // protect the UI's single live search from being replaced.
    if let Some(mission) = active_mission.as_deref() {
        let draft = if pending.source == nit_core::MultiwaySource::Explicit
            || state.agents.pending_multiway_mood.is_some()
        {
            pending.command.clone()
        } else {
            format!("mode=multiway {}", pending.command)
        };
        let saved = if state.agents.chat_input.is_empty() {
            state.agents.chat_input_cursor = draft.chars().count();
            state.agents.chat_input = draft;
            "Draft kept."
        } else {
            super::chat_input::chat_history_remember(state, &draft);
            "Request saved in chat history."
        };
        state.status = Some(format!(
            "Multiway search `{mission}` is running. {saved} Wait for it to finish or use /abort."
        ));
        return;
    }
    if !state.agents.claude_cli_available {
        state.status = Some("Multiway requires an enabled Claude runner.".into());
        return;
    }
    let Some((policy, task)) = resolve_multiway_dispatch(state, pending) else {
        return;
    };
    let mission = next_multiway_mission_id();
    let model = multiway_model(state);
    let runner = ClaudeRunner::spawn(claude_config.clone());
    match multiway.start(
        &mission,
        state.workspace_root.clone(),
        runner,
        model,
        task,
        policy,
    ) {
        Ok(()) => {
            // Auto-open the live popup so the operator watches from turn one; a
            // fresh search clears any prior snapshot and resets the scroll.
            state.agents.multiway_view = None;
            state.agents.show_multiway_popup = true;
            state.agents.multiway_popup_scroll = 0;
            state.status = Some(format!("multiway: search `{mission}` started"));
            *active_mission = Some(mission);
        }
        Err(err) => state.status = Some(format!("multiway: {err}")),
    }
}

/// Resolve a pending multiway dispatch to its `(SearchPolicy, Task)`. The
/// canonical `@multiway` form keeps its own `mood=`/`k=` grammar, parsed here in
/// the app layer where `parse_multiway_command` lives; every other front-end
/// defers to `multiway::dispatch::resolve_multiway_policy`, which re-parses the
/// cleaned command through that front-end's parser and applies its policy mapper.
/// `@all`'s fork width is the broadcast fan-out, computed the same way the chat
/// broadcast resolves its targets.
pub(super) fn resolve_multiway_dispatch(
    state: &AppState,
    pending: &nit_core::PendingMultiway,
) -> Option<(crate::multiway::SearchPolicy, crate::multiway::Task)> {
    if pending.source == nit_core::MultiwaySource::Explicit {
        let command = super::chat_input::parse_multiway_command(&pending.command)?;
        let defaults = crate::multiway::SearchPolicy::default();
        return Some((
            crate::multiway::SearchPolicy {
                mood: command.mood,
                k: command.k.unwrap_or(defaults.k),
                budget: defaults.budget,
            },
            crate::multiway::Task {
                prompt: command.task,
                role: "integrate".to_owned(),
            },
        ));
    }
    let fan_out =
        super::chat_input::broadcast_target_agents(state, state.agents.selected_context_mission())
            .len();
    let (mut policy, task) = crate::multiway::dispatch::resolve_multiway_policy(
        pending.source,
        &pending.command,
        fan_out,
    )?;
    // Phase 9 selector carry: a roster Mode/Mood dispatch records the chosen mood
    // here; typed `@multiway` / `mode=` dispatches leave it None and keep their own.
    if let Some(mood) = state.agents.pending_multiway_mood {
        policy.mood = crate::multiway::dispatch::engine_mood(mood);
    }
    Some((policy, task))
}

/// The `--model` slug for the dedicated multiway runner: the first Claude lane's
/// base id (clone/swarm suffixes stripped), falling back to a plain `claude`
/// when the roster carries no Claude lane.
fn multiway_model(state: &AppState) -> String {
    state
        .agents
        .agents
        .iter()
        .find(|lane| lane.is_claude())
        .map(|lane| crate::swarm::resolve_base_agent_id(&lane.id).to_owned())
        .unwrap_or_else(|| "claude".to_owned())
}

fn multiway_status_line(event: &crate::multiway::MultiwayEvent) -> String {
    match event {
        crate::multiway::MultiwayEvent::Progress {
            nodes,
            turns,
            frontier,
        } => format!("multiway: {nodes} nodes · {turns} turns · frontier {frontier}"),
        // No node survived its gates (`best` is None): surface the NIT_MULTIWAY_GATES
        // steer instead of the empty-handed node/turn summary.
        crate::multiway::MultiwayEvent::Done(outcome) => {
            match crate::multiway::runtime::all_gated_hint(outcome) {
                Some(hint) => format!("multiway: {hint}"),
                None => format!(
                    "multiway: {:?} · {} nodes · {} turns",
                    outcome.stop_reason, outcome.nodes_expanded, outcome.turns_spent
                ),
            }
        }
        crate::multiway::MultiwayEvent::Failed(err) => format!("multiway: failed — {err}"),
        crate::multiway::MultiwayEvent::View(_) => String::new(),
    }
}

#[test]
fn idle_chat_and_shells_use_the_editor_cadence_until_work_starts() {
    let mut state = AppState::new(
        ".".into(),
        nit_core::Buffer::empty("editor", None),
        nit_core::Buffer::empty("notes", None),
    );
    let swarm = SwarmRuntime::default();
    let idle = Duration::from_millis(250);
    state.focus = PaneId::Notes;
    assert_eq!(repaint_interval(&state, &swarm, false), idle);
    state.terminal_pane_active = true;
    assert_eq!(repaint_interval(&state, &swarm, false), idle);
    state.terminal_pane_active = false;
    state.terminal_popup.visible = true;
    assert_eq!(repaint_interval(&state, &swarm, false), idle);
    state.terminal_popup.visible = false;
    assert_eq!(repaint_interval(&state, &swarm, true), TICK_RATE);

    state.gate_monitor_sub_view = nit_core::GateMonitorSubView::Verification;
    state.verification.running_since = Some(Instant::now());
    assert_eq!(repaint_interval(&state, &swarm, false), TICK_RATE);
    state.verification.running_since = None;
    assert_eq!(repaint_interval(&state, &swarm, false), idle);
    state.agents.active_turns.insert(
        "worker".into(),
        nit_core::state::AgentTurnState {
            started_at: Instant::now(),
            last_heartbeat_at: Instant::now(),
            last_output_at: Instant::now(),
            stage: None,
            progress: None,
        },
    );
    assert_eq!(repaint_interval(&state, &swarm, false), TICK_RATE);
}
