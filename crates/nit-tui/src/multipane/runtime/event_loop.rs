use std::collections::HashMap;
use std::io::{self, Stdout};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use crossterm::event::{self, Event, KeyEvent, KeyEventKind, MouseEvent, MouseEventKind};
use nit_core::AppState;
use ratatui::{
    backend::CrosstermBackend,
    layout::Rect,
    style::Style,
    widgets::{Block, Borders, Clear},
    Terminal,
};

use super::keys::handle_key;
use super::mouse::handle_mouse;
use super::render::{grid_area, grid_too_small, render_grid, render_help_overlay};
use crate::app::{clear_chat_esc_state, is_global_quit_key};
use crate::claude_runner::{ClaudeRunner, ClaudeRunnerConfig};
use crate::codex_runner::{CodexRunner, CodexRunnerConfig, CodexRuntimeMode};
use crate::multipane::dir_search_runner::{DirSearchEvent, DirSearchRunner};
use crate::multipane::dispatch::with_pane_aliased;
use crate::multipane::persistence;
use crate::shadow::ShadowRuntime;
use crate::swarm::SwarmRuntime;
use crate::theme::Theme;
use crate::vitals::VitalsState;
use crate::widgets::artifacts_popup;

const TICK_RATE: Duration = Duration::from_millis(50);

pub fn run_loop(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    state: &mut AppState,
    theme: &Theme,
    log_rx: Receiver<String>,
    codex_runtime: CodexRuntimeMode,
    codex_config: CodexRunnerConfig,
    claude_config: ClaudeRunnerConfig,
) -> io::Result<()> {
    let (mut codex_config, mut claude_config) = (codex_config, claude_config);
    let mut approvals =
        crate::approval_ui::ApprovalUi::attach(&mut codex_config, &mut claude_config);
    let popup_theme = theme.for_popup();
    state.agents.codex_max_parallel_turns = codex_config.max_parallel_turns;
    state.agents.claude_max_parallel_turns = claude_config.max_parallel_turns;
    if state.gitignored_dirs.is_empty() {
        state.gitignored_dirs = crate::file_watcher::parse_gitignore_dirs(&state.workspace_root);
    }
    let codex = if state.agents.codex_cli_available {
        CodexRunner::spawn(codex_runtime, codex_config, None)
    } else {
        CodexRunner::disabled()
    };
    let claude = if state.agents.claude_cli_available {
        ClaudeRunner::spawn(claude_config)
    } else {
        ClaudeRunner::disabled()
    };
    let dir_search_runner = DirSearchRunner::spawn();
    let mut swarm = SwarmRuntime::default();
    let mut shadow = ShadowRuntime::default();
    let mut vitals = VitalsState::default();
    // Idle-sleep guard mirrors the single-pane runner so multipane sessions
    // also survive the macOS inactivity timer mid-swarm. See
    // `crate::power::IdleSleepGuard`.
    let mut idle_sleep_guard = crate::power::IdleSleepGuard::default();
    clear_chat_esc_state();
    let mut clipboard: Option<arboard::Clipboard> = arboard::Clipboard::new().ok();
    // Per-pane terminal PTYs (Ctrl+\), keyed by pane index and reconciled
    // against each pane's `terminal_active` flag. nit-core owns no subprocess.
    let mut terminals: HashMap<usize, crate::pty::PtySession> = HashMap::new();
    // The one-per-process modal terminal popup (Ctrl+Shift+T), overlaid on the
    // whole grid. Persists across hide; killed at quit via `finalize_session`.
    let mut terminal_popup: Option<crate::pty::PtySession> = None;

    let workspace_root = state.workspace_root.clone();
    let had_prior_session = persistence::session_path(&workspace_root)
        .map(|p| p.exists())
        .unwrap_or(false);
    if let Some(prior) = persistence::load_session(&workspace_root) {
        crate::multipane::setup::restore_session(state, prior);
    }
    crate::app::restore_followup_drafts(state);
    let mut last_save = Instant::now();
    let mut last_focused = state.multipane.as_ref().map(|mp| mp.focused);
    let save_debounce = Duration::from_secs(1);
    // Mirror the single-pane runner's frame-rate cap so a high-volume
    // bus burst can't repaint faster than the terminal compositor. Resolved
    // once via the same `NIT_TUI_FPS` env knob the single-pane path uses.
    let frame_interval = crate::app::frame_interval();
    let mut last_render = Instant::now()
        .checked_sub(frame_interval)
        .unwrap_or_else(Instant::now);

    let mut needs_redraw = true;
    // A resize notification can arrive before the grid is visible again.
    // Resume input only after a full-sized frame has actually been drawn.
    let mut size_warning = false;
    loop {
        needs_redraw |= approvals.changed();
        // Drain any already-buffered input BEFORE the agent-bus drain so
        // wheel / PgUp / Ctrl+Q events don't get queued behind a 100+
        // event swarm burst. Non-blocking drain (capped at 32 per pass)
        // so a runaway producer can't starve the bus. The bottom-of-loop
        // `event::poll(TICK_RATE)` remains the idle-wait pump.
        if event::poll(Duration::from_millis(0))? {
            needs_redraw = true;
            let area = terminal_size(terminal)?;
            let should_quit = drain_input_burst(
                state,
                &mut vitals,
                &codex,
                &claude,
                &mut swarm,
                &mut shadow,
                &dir_search_runner,
                &mut terminals,
                &terminal_popup,
                &mut clipboard,
                theme,
                area,
                &mut size_warning,
                ready_events()
                    .take(32)
                    .filter(|event| !event.as_ref().is_ok_and(|e| approvals.consumes(e))),
            )?;
            if should_quit {
                return finalize_session(
                    state,
                    &workspace_root,
                    had_prior_session,
                    &mut terminals,
                    &mut terminal_popup,
                );
            }
        }
        for log_line in log_rx.try_iter() {
            // v1: discard. Phase 5 may route to a status row.
            let _ = log_line;
        }
        // Mirror the single-pane runner's per-event pipeline. Without
        // this, swarm follow-ups never dispatch (planner finishes,
        // propose/judge/review never run), breathers stick on
        // "Waiting…", and queued turns never drain. Genome retries are
        // disabled in multipane v1 (genome_worker = None).
        needs_redraw |= swarm.chat_steers.poll(state, &mut vitals, &codex, &claude);
        needs_redraw |= swarm.poll_live_followups(state);
        let mut codex_batch = swarm.take_ready_live_terminals();
        codex_batch.extend(codex.events.try_iter());
        if !codex_batch.is_empty() {
            needs_redraw = true;
            crate::app::event_coalesce::coalesce_heartbeats(&mut codex_batch);
            for event in codex_batch {
                crate::app::event_drain::drain_codex_event(
                    state,
                    &mut vitals,
                    &codex,
                    &claude,
                    &mut swarm,
                    &mut shadow,
                    None,
                    None,
                    event,
                );
            }
        }
        let mut claude_batch: Vec<nit_core::AgentBusEvent> = claude.events.try_iter().collect();
        if !claude_batch.is_empty() {
            needs_redraw = true;
            crate::app::event_coalesce::coalesce_heartbeats(&mut claude_batch);
            for event in claude_batch {
                crate::app::event_drain::drain_claude_event(
                    state,
                    &mut vitals,
                    &codex,
                    &claude,
                    &mut swarm,
                    &mut shadow,
                    None,
                    None,
                    event,
                );
            }
        }

        // Publish swarm snapshots in each pane's own workspace. Chat
        // archives belong to the single-pane runner.
        if crate::app::flush_mission_snapshots(
            state,
            &mut swarm,
            crate::app::write_swarm_run_provenance,
        )
        .is_err()
        {
            vitals.record_diag_event(Instant::now(), crate::vitals::DiagSeverity::Warn);
        }

        // Async backend-probe events (cache-miss path of init_agents).
        // See app/runner.rs for the single-pane mirror.
        for event in nit_core::agent_bus::async_queue::drain() {
            needs_redraw = true;
            event.apply(state);
        }
        for event in dir_search_runner.events.try_iter() {
            needs_redraw = true;
            apply_dir_search_event(state, event);
        }

        // Reconcile the idle-sleep guard with the current in-flight count.
        // Cheap when nothing changed; covers the multipane case where
        // several panes can have parallel turns but each pane's
        // TurnStarted/Completed flows through the same `active_turns` map.
        idle_sleep_guard.sync(
            state.settings.power.prevent_idle_sleep_during_turns,
            state.agents.active_turns.len(),
        );

        if needs_redraw {
            capture_pane_mission_ids(state);
        }
        let mut reap_terminal = false;
        for (idx, session) in &terminals {
            reap_terminal |= session.has_exited();
            if session.take_output_changed()
                && state
                    .multipane
                    .as_ref()
                    .and_then(|mp| mp.panes.get(*idx))
                    .is_some_and(|pane| pane.terminal_active)
            {
                needs_redraw = true;
            }
        }
        if terminal_popup
            .as_ref()
            .is_some_and(|s| s.take_output_changed())
            && state.terminal_popup.visible
        {
            needs_redraw = true;
        }
        if needs_redraw || reap_terminal {
            needs_redraw = true;
            let term_area = terminal_size(terminal)?;
            reconcile_pane_terminals(state, &mut terminals, term_area);
            reconcile_grid_terminal_popup(state, &mut terminal_popup, term_area);
        }

        let animating = !state.agents.active_turns.is_empty()
            || state.multipane.as_ref().is_some_and(|mp| {
                mp.panes
                    .iter()
                    .filter_map(|pane| pane.mission_id.as_deref())
                    .any(|id| swarm.is_active_mission(id))
            });
        if (needs_redraw || animating) && last_render.elapsed() >= frame_interval {
            state.metrics.frame_count = state.metrics.frame_count.wrapping_add(1);

            // Sample the queue before drawing. A key sent in response to the
            // restored frame must not be mistaken for hidden input.
            let backlog = size_warning && event::poll(Duration::ZERO)?;
            let rendered = terminal.draw(|frame| {
                // Don't reveal a composer or a live shell while keys are
                // still being discarded, even if the grid now fits.
                if backlog && !grid_too_small(state, frame.size()) {
                    approvals.hide_controls();
                    state.terminal_select_regions.clear();
                    super::render::paint_bar(
                        frame,
                        frame.size(),
                        "Restoring panes…  ·  Ctrl+Q quit".to_owned(),
                        super::render::top_strip_style(theme),
                    );
                    return;
                }
                if approvals.changed() || approvals.visible() {
                    state.terminal_select_regions.clear();
                    render_grid(frame, frame.size(), state, &swarm, theme);
                    if approvals.render(frame, &popup_theme) {
                        return;
                    }
                }
                draw_grid_frame(
                    frame,
                    state,
                    &swarm,
                    theme,
                    &popup_theme,
                    &terminals,
                    terminal_popup.as_ref(),
                );
            })?;
            size_warning = suppress_after_frame(state, rendered.area, backlog);
            let cursor_style = if state.terminal_popup.visible
                || (!state.agents.artifacts_popup_open && focused_terminal_active(state))
            {
                crossterm::cursor::SetCursorStyle::SteadyBar
            } else {
                crossterm::cursor::SetCursorStyle::BlinkingBar
            };
            let _ = crossterm::execute!(terminal.backend_mut(), cursor_style);
            last_render = Instant::now();
            needs_redraw = false;
        }

        // Input interrupts poll immediately. Keep checking background workers
        // and PTYs while idle, without waking at the configured frame rate.
        let wait = if needs_redraw || animating {
            frame_interval
                .saturating_sub(last_render.elapsed())
                .min(TICK_RATE)
                .max(Duration::from_millis(1))
        } else {
            TICK_RATE
        };
        if !event::poll(wait)? {
            continue;
        }
        needs_redraw = true;
        let area = terminal_size(terminal)?;
        // Coalesce a burst of input (e.g. wheel scroll fires 5–20
        // events per gesture) so we render once per batch instead of
        // once per event. Bounded at 32 so a runaway producer can't
        // starve the redraw indefinitely.
        let should_quit = drain_input_burst(
            state,
            &mut vitals,
            &codex,
            &claude,
            &mut swarm,
            &mut shadow,
            &dir_search_runner,
            &mut terminals,
            &terminal_popup,
            &mut clipboard,
            theme,
            area,
            &mut size_warning,
            ready_events()
                .take(32)
                .filter(|event| !event.as_ref().is_ok_and(|e| approvals.consumes(e))),
        )?;
        if should_quit {
            return finalize_session(
                state,
                &workspace_root,
                had_prior_session,
                &mut terminals,
                &mut terminal_popup,
            );
        }

        // Debounced session save: focus change or cwd change is the
        // signal; an idle pane never costs disk IO.
        let current_focus = state.multipane.as_ref().map(|mp| mp.focused);
        let focus_changed = current_focus != last_focused;
        if focus_changed {
            last_focused = current_focus;
        }
        if focus_changed && last_save.elapsed() >= save_debounce {
            if let Some(mp) = state.multipane.as_ref() {
                if let Err(err) = persistence::save_session(mp, &workspace_root) {
                    tracing::warn!(%err, "multipane autosave failed");
                }
            }
            last_save = Instant::now();
        }
    }
}

/// Scroll whichever embedded terminal the multipane pointer sits over: the
/// modal popup when it's open, otherwise the per-pane terminal under the
/// cursor. Geometry comes straight from the grid (no snapshot), so any visible
/// pane terminal scrolls, not only the focused one. Returns true when the wheel
/// was consumed (including a modal-absorbed scroll behind the popup).
fn scroll_terminal_mp(
    state: &AppState,
    terminals: &HashMap<usize, crate::pty::PtySession>,
    terminal_popup: &Option<crate::pty::PtySession>,
    area: Rect,
    mouse: &MouseEvent,
) -> bool {
    const LINES: usize = 3;
    let up = match mouse.kind {
        MouseEventKind::ScrollUp => true,
        MouseEventKind::ScrollDown => false,
        _ => return false,
    };
    let scroll = |session: &crate::pty::PtySession| {
        if up {
            session.scroll_up(LINES);
        } else {
            session.scroll_down(LINES);
        }
    };
    if state.terminal_popup.visible {
        // Modal: only the popup scrolls; panes behind it stay put.
        if let Some(session) = terminal_popup.as_ref() {
            let inner = crate::widgets::terminal_popup::popup_inner_rect(area);
            if super::mouse::point_in_rect(mouse.column, mouse.row, inner) {
                scroll(session);
            }
        }
        return true;
    }
    if state.agents.artifacts_popup_open {
        return false;
    }
    let Some(mp) = state.multipane.as_ref() else {
        return false;
    };
    // `handle_mouse` strips the top status strip + bottom hint row before
    // hit-testing panes; mirror that so the pointer maps to the right pane.
    let grid_area = grid_area(area);
    let Some(pane_idx) = crate::multipane::grid::pane_at_point(
        grid_area,
        mp.grid_cols,
        mp.grid_rows,
        mouse.column,
        mouse.row,
    ) else {
        return false;
    };
    if !mp.panes.get(pane_idx).is_some_and(|p| p.terminal_active) {
        return false;
    }
    // The chat or roster is covered even before the first shell frame.
    if let Some(session) = terminals.get(&pane_idx) {
        scroll(session);
    }
    true
}

// A redraw can land between 32-event batches. Keep dropping a hidden
// burst, even across full-sized redraws, until the ready queue is empty.
pub(super) fn suppress_after_frame(state: &AppState, area: Rect, hidden_backlog: bool) -> bool {
    hidden_backlog || grid_too_small(state, area)
}

// The caller has already polled the first event.
fn ready_events() -> impl Iterator<Item = io::Result<Event>> {
    std::iter::once_with(event::read).chain(std::iter::from_fn(|| {
        match event::poll(Duration::ZERO) {
            Ok(true) => Some(event::read()),
            Ok(false) => None,
            Err(error) => Some(Err(error)),
        }
    }))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn drain_input_burst(
    state: &mut AppState,
    vitals: &mut VitalsState,
    codex: &CodexRunner,
    claude: &ClaudeRunner,
    swarm: &mut SwarmRuntime,
    shadow: &mut ShadowRuntime,
    dir_runner: &DirSearchRunner,
    terminals: &mut HashMap<usize, crate::pty::PtySession>,
    terminal_popup: &Option<crate::pty::PtySession>,
    clipboard: &mut Option<arboard::Clipboard>,
    theme: &Theme,
    mut area: Rect,
    size_warning: &mut bool,
    events: impl Iterator<Item = io::Result<Event>>,
) -> io::Result<bool> {
    *size_warning |= grid_too_small(state, area);
    // Drag events fire ~30/burst on fast mouse movement; each one
    // calls build_lines via the popup / chat-thread mappers (markdown
    // render + syntax highlighting). Coalesce by deferring drag events
    // into `pending_drag` and only handling the LAST one — flushed
    // when a non-drag event arrives or at end-of-drain. Auto-scroll
    // overshoot already scales with mouse distance past the edge, so
    // dropping intermediate drags doesn't hurt scroll throughput; it
    // just stops the build_lines burst that was causing the visible
    // lag.
    let mut pending_drag: Option<MouseEvent> = None;
    for event in events.take(32) {
        match event? {
            Event::Resize(width, height) => {
                pending_drag = None;
                area = Rect::new(0, 0, width, height);
                *size_warning |= grid_too_small(state, area);
            }
            Event::Key(key) if key.kind != KeyEventKind::Release && is_global_quit_key(&key) => {
                return Ok(true)
            }
            _ if *size_warning => {}

            // Accept both Press and Repeat so held keys (Backspace,
            // Delete, arrow nav, character repeats) auto-fire — single
            // pane already does this in `app/runner.rs` and the UX
            // mismatch was breaking long edits in multipane.
            Event::Key(key) if key.kind != KeyEventKind::Release => {
                if let Some(drag) = pending_drag.take() {
                    handle_mouse(state, swarm, theme, clipboard, area, drag);
                }
                // The modal popup is top-level: while visible it swallows every
                // key, forwarding to its shell except the two close intercepts.
                if super::keys::route_help_key(state, &key) {
                    // Help owns the keyboard, including over a live shell.
                } else if state.terminal_popup.visible {
                    forward_key_to_terminal_popup(state, terminal_popup, key, clipboard);
                } else if state.agents.artifacts_popup_open {
                    crate::app::handle_artifacts_popup_key(
                        &key,
                        state,
                        swarm,
                        shadow,
                        vitals,
                        Some(codex),
                        Some(claude),
                        clipboard,
                        area,
                        theme,
                    );
                } else if !forward_key_to_focused_terminal(state, terminals, key, clipboard)
                    && handle_key(
                        state, vitals, codex, claude, swarm, shadow, dir_runner, key, clipboard,
                        area,
                    )
                {
                    return Ok(true);
                }
            }
            // Bracketed paste arrives as a single text blob (not a
            // sequence of Char key events), so without this branch
            // Cmd-V / right-click-paste / iTerm paste in multipane is
            // silently dropped.
            Event::Paste(text) => {
                if let Some(drag) = pending_drag.take() {
                    handle_mouse(state, swarm, theme, clipboard, area, drag);
                }
                // A live terminal owns pasted text: the popup first, then the
                // focused pane's terminal; otherwise the chat input.
                if help_open(state) {
                    // Read-only modal.
                } else if state.terminal_popup.visible || state.terminal_popup.toggle_requested {
                    let session = terminal_popup
                        .as_ref()
                        .filter(|_| !state.terminal_popup.toggle_requested);
                    paste_to_terminal(state, session, &text);
                } else if state.agents.artifacts_popup_open {
                    handle_paste(state, swarm, &text);
                } else if focused_terminal_active(state) {
                    paste_to_terminal(state, focused_terminal(state, terminals), &text);
                } else if super::keys::focused_pane_dir_search_active(state) {
                    super::keys::insert_directory_query(state, dir_runner, &text);
                } else {
                    handle_paste(state, swarm, &text);
                }
            }
            Event::Mouse(mouse) => {
                // Wheel over any terminal grid scrolls that session instead of
                // the chat thread underneath (modal popup wins when open).
                if help_open(state) {
                    // Keep the covered panes and their selections fixed.
                } else if scroll_terminal_mp(state, terminals, terminal_popup, area, &mouse) {
                    if let Some(drag) = pending_drag.take() {
                        handle_mouse(state, swarm, theme, clipboard, area, drag);
                    }
                } else if state.terminal_popup.visible {
                    // Modal popup: route selection (down/drag/up) through the
                    // mouse handler; an outside-left-down closes it. Other
                    // events behind the popup are absorbed.
                    let popup_area = crate::widgets::terminal_popup::popup_rect(area);
                    match mouse.kind {
                        MouseEventKind::Down(crossterm::event::MouseButton::Left)
                            if !super::mouse::point_in_rect(
                                mouse.column,
                                mouse.row,
                                popup_area,
                            ) =>
                        {
                            if let Some(drag) = pending_drag.take() {
                                handle_mouse(state, swarm, theme, clipboard, area, drag);
                            }
                            state.terminal_popup.toggle_requested = true;
                        }
                        MouseEventKind::Drag(_) => {
                            pending_drag = Some(mouse);
                        }
                        _ => {
                            if let Some(drag) = pending_drag.take() {
                                handle_mouse(state, swarm, theme, clipboard, area, drag);
                            }
                            handle_mouse(state, swarm, theme, clipboard, area, mouse);
                        }
                    }
                } else if matches!(mouse.kind, MouseEventKind::Drag(_)) {
                    pending_drag = Some(mouse);
                } else {
                    if let Some(drag) = pending_drag.take() {
                        handle_mouse(state, swarm, theme, clipboard, area, drag);
                    }
                    handle_mouse(state, swarm, theme, clipboard, area, mouse);
                }
            }
            _ => {}
        }
    }
    if let Some(drag) = pending_drag.take() {
        handle_mouse(state, swarm, theme, clipboard, area, drag);
    }
    Ok(false)
}

/// Terminal creation runs between input bursts. A paste can arrive
/// immediately after the toggle, before the terminal is available.
fn paste_to_terminal(state: &mut AppState, session: Option<&crate::pty::PtySession>, text: &str) {
    match session.map(|session| session.paste(text)) {
        None => {
            state.status = Some("Paste not sent. Wait for the terminal and paste again.".into())
        }
        Some(Err(error)) => state.status = Some(format!("Terminal paste failed: {error}")),
        Some(Ok(())) => {}
    }
}

/// Routes a bracketed-paste blob to whichever input is currently
/// receiving keystrokes: the artifacts popup chat input when it's
/// open, otherwise the focused pane's chat input.
fn handle_paste(state: &mut AppState, swarm: &SwarmRuntime, text: &str) {
    if text.is_empty() {
        return;
    }
    if state.agents.artifacts_popup_open {
        let _ = crate::app::insert_popup_chat_text(state, text);
        return;
    }
    let pane_idx = super::keys::focused_pane_idx(state);
    with_pane_aliased(state, pane_idx, |state| {
        if crate::app::insert_chat_input_text(state, text) {
            crate::app::pin_composing_mission(state, swarm);
        }
    });
}

// Discard the session file if nothing was run yet and no prior file
// existed; otherwise persist so the operator can resume.
fn finalize_session(
    state: &AppState,
    workspace_root: &Path,
    had_prior: bool,
    terminals: &mut HashMap<usize, crate::pty::PtySession>,
    terminal_popup: &mut Option<crate::pty::PtySession>,
) -> io::Result<()> {
    for (_, mut session) in terminals.drain() {
        session.shutdown();
    }
    if let Some(mut session) = terminal_popup.take() {
        session.shutdown();
    }
    let Some(mp) = state.multipane.as_ref() else {
        return Ok(());
    };
    if persistence::is_fresh(mp) && !had_prior {
        persistence::drop_session(workspace_root);
        return Ok(());
    }
    persistence::save_session(mp, workspace_root).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("Could not save Multipane drafts and history: {error}"),
        )
    })
}

fn terminal_size(terminal: &Terminal<CrosstermBackend<Stdout>>) -> io::Result<Rect> {
    let size = terminal.size()?;
    Ok(Rect::new(0, 0, size.width, size.height))
}

/// Centered popup rect, matching `app::layout_rects::dynamic_popup_rect`
/// (which is `pub(super)` on the single-pane app side). Local copy keeps
/// multipane independent of the single-pane app module's private
/// layout helpers.
pub(super) fn popup_rect_for(screen: Rect, desired: (u16, u16)) -> Rect {
    use ratatui::layout::{Constraint, Direction, Layout};
    let max_w = screen.width.saturating_sub(4).max(10);
    let max_h = screen.height.saturating_sub(2).max(5);
    let width = desired.0.min(max_w);
    let height = desired.1.min(max_h);
    let vertical = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length((screen.height.saturating_sub(height)) / 2),
            Constraint::Length(height),
            Constraint::Min(0),
        ])
        .split(screen)[1];
    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Length((screen.width.saturating_sub(width)) / 2),
            Constraint::Length(width),
            Constraint::Min(0),
        ])
        .split(vertical)[1]
}

pub(in crate::multipane) fn capture_pane_mission_ids(state: &mut AppState) {
    // pre-collect to avoid two simultaneous borrows on state inside the loop
    let real_mission_ids: std::collections::HashSet<String> =
        state.agents.missions.iter().map(|m| m.id.clone()).collect();
    let lane_missions: std::collections::HashMap<String, Option<String>> = state
        .agents
        .agents
        .iter()
        .map(|l| (l.id.clone(), l.current_mission.clone()))
        .collect();
    let Some(mp) = state.multipane.as_mut() else {
        return;
    };
    for pane in &mut mp.panes {
        // Only short-circuit when the pane already has a *real* swarm
        // mission overlaid; the synthetic chat id (or a stale id no
        // longer in `state.agents.missions`) must not block capture.
        let already_real = pane
            .mission_id
            .as_deref()
            .is_some_and(|m| real_mission_ids.contains(m));
        if already_real {
            if let Some(mid) = pane.mission_id.clone() {
                if !pane.mission_ids.iter().any(|m| m == &mid) {
                    pane.mission_ids.push(mid);
                }
            }
            continue;
        }
        let lookup_id = Some(pane.agent_id.as_str())
            .filter(|s| !s.is_empty())
            .or(pane.selected_agent_id.as_deref());
        let Some(lookup_id) = lookup_id else { continue };
        let candidate = lane_missions.get(lookup_id).cloned().unwrap_or(None);
        if let Some(mid) = candidate.filter(|id| real_mission_ids.contains(id)) {
            pane.mission_id = Some(mid.clone());
            if !pane.mission_ids.iter().any(|m| m == &mid) {
                pane.mission_ids.push(mid);
            }
        }
    }
}

pub(super) fn apply_dir_search_event(state: &mut AppState, event: DirSearchEvent) {
    let DirSearchEvent::Results {
        request_id,
        base,
        results,
    } = event;
    let Some(mp) = state.multipane.as_mut() else {
        return;
    };
    let target = mp.panes.iter_mut().find(|p| {
        p.dir_search
            .as_ref()
            .map(|ds| ds.generation == request_id && ds.base == base)
            .unwrap_or(false)
    });
    let Some(pane) = target else { return };
    let Some(ds) = pane.dir_search.as_mut() else {
        return;
    };
    let last = results.len().saturating_sub(1);
    ds.results = results;
    ds.selected = ds.selected.min(last);
    ds.view_offset = 0;
}

pub(super) fn draw_grid_frame(
    frame: &mut ratatui::Frame,
    state: &mut AppState,
    swarm: &crate::swarm::SwarmRuntime,
    theme: &Theme,
    popup_theme: &Theme,
    terminals: &HashMap<usize, crate::pty::PtySession>,
    terminal_popup: Option<&crate::pty::PtySession>,
) {
    let area = frame.size();
    // Rebuilt every frame: terminals register their on-screen region
    // + visible text so the mouse handler can hit-test + copy.
    state.terminal_select_regions.clear();
    let cursor = render_grid(frame, area, state, swarm, theme);
    if grid_too_small(state, area) {
        return;
    }
    let term_cursor = overlay_pane_terminals(frame, area, state, terminals, theme);
    let reply_cursor = if state.agents.artifacts_popup_open {
        let popup_area = popup_rect_for(area, artifacts_popup::preferred_size(area));
        artifacts_popup::render(frame, popup_area, state, swarm, popup_theme)
    } else {
        None
    };
    let visible_cursor = if state.terminal_popup.visible {
        terminal_popup.and_then(|session| {
            let inner = crate::widgets::terminal_popup::popup_inner_rect(area);
            let lines = crate::widgets::terminal_view::visible_text_lines(inner, session);
            let selection = state.ui_selection;
            state
                .terminal_select_regions
                .push(nit_core::TerminalSelectRegion {
                    pane: nit_core::UiSelectionPane::TerminalPopup,
                    x: inner.x,
                    y: inner.y,
                    width: inner.width,
                    height: inner.height,
                    lines,
                });
            let cwd = state.terminal_popup.cwd.as_deref();
            crate::widgets::terminal_popup::render(
                frame,
                area,
                session,
                cwd,
                popup_theme,
                selection.as_ref(),
            )
        })
    } else if state.agents.artifacts_popup_open {
        reply_cursor
    } else if focused_terminal_active(state) {
        term_cursor
    } else {
        cursor.map(|c| (c.x, c.y))
    };
    if help_open(state) {
        render_help_overlay(frame, popup_rect_for(area, (60, 18)), theme);
    } else if let Some((x, y)) = visible_cursor {
        frame.set_cursor(x, y);
    }
}

fn help_open(state: &AppState) -> bool {
    state.multipane.as_ref().is_some_and(|mp| mp.help_open)
}

/// Whether the focused pane is showing its terminal.
fn focused_terminal_active(state: &AppState) -> bool {
    let idx = super::keys::focused_pane_idx(state);
    state
        .multipane
        .as_ref()
        .and_then(|mp| mp.panes.get(idx))
        .map(|pane| pane.terminal_active)
        .unwrap_or(false)
}

/// The focused pane's live terminal session, when that pane is in terminal mode.
fn focused_terminal<'a>(
    state: &AppState,
    terminals: &'a HashMap<usize, crate::pty::PtySession>,
) -> Option<&'a crate::pty::PtySession> {
    if !focused_terminal_active(state) {
        return None;
    }
    terminals.get(&super::keys::focused_pane_idx(state))
}

/// Forward a keystroke to the focused pane's live terminal. The `Ctrl+\` toggle
/// and the global quit fall through to `handle_key` so the operator can always
/// escape. Returns whether the terminal consumed the key.
fn forward_key_to_focused_terminal(
    state: &AppState,
    terminals: &HashMap<usize, crate::pty::PtySession>,
    key: KeyEvent,
    clipboard: &mut Option<arboard::Clipboard>,
) -> bool {
    if !focused_terminal_active(state)
        || crate::pty::is_terminal_toggle_key(&key)
        || crate::app::popup_keys::is_terminal_popup_toggle_key(&key)
        || is_global_quit_key(&key)
    {
        return false;
    }
    if let Some(session) = focused_terminal(state, terminals) {
        crate::app::popup_keys::forward_terminal_key(session, key, state, clipboard);
    }
    true
}

/// Route a key to the focused modal popup: the clipboard chords act on the
/// clipboard, the close intercepts request a close (serviced by
/// `reconcile_grid_terminal_popup`), everything else forwards to the shell.
fn forward_key_to_terminal_popup(
    state: &mut AppState,
    popup: &Option<crate::pty::PtySession>,
    key: KeyEvent,
    clipboard: &mut Option<arboard::Clipboard>,
) {
    if crate::app::popup_keys::handle_terminal_popup_clipboard_key(
        &key,
        state,
        popup.as_ref(),
        clipboard,
    ) {
        return;
    }
    match crate::app::popup_keys::terminal_popup_session_key(&key, popup.as_ref()) {
        crate::app::popup_keys::TerminalPopupKey::Close => {
            state.terminal_popup.toggle_requested = true;
        }
        crate::app::popup_keys::TerminalPopupKey::Forward(bytes) => {
            if let Some(session) = popup.as_ref() {
                let _ = session.write_input(&bytes);
            }
        }
        crate::app::popup_keys::TerminalPopupKey::ForwardAndClose(bytes) => {
            if let Some(session) = popup.as_ref() {
                let _ = session.write_input(&bytes);
            }
            state.terminal_popup.toggle_requested = true;
        }
        crate::app::popup_keys::TerminalPopupKey::Ignore => {}
    }
}

/// cwd for a popup opened in multipane: the focused pane's directory, falling
/// back to the workspace root when that pane has none.
fn focused_pane_cwd(state: &AppState) -> PathBuf {
    state
        .multipane
        .as_ref()
        .and_then(|mp| mp.panes.get(mp.focused))
        .map(|pane| pane.cwd.clone())
        .filter(|cwd| !cwd.as_os_str().is_empty())
        .unwrap_or_else(|| state.workspace_root.clone())
}

/// Service a pending popup toggle over the grid: pin the focused pane's cwd
/// (re-pinned only after the prior shell exits), flip visibility, and spawn a
/// fresh shell when opening without a live one. Close only HIDES.
fn reconcile_grid_terminal_popup(
    state: &mut AppState,
    popup: &mut Option<crate::pty::PtySession>,
    area: Rect,
) {
    if !std::mem::take(&mut state.terminal_popup.toggle_requested) {
        return;
    }
    let exited = popup.as_ref().is_some_and(|s| s.has_exited());
    let cwd = focused_pane_cwd(state);
    state.terminal_popup.apply_toggle(&cwd, exited);
    let needs_spawn = popup.is_none() || popup.as_ref().is_some_and(|s| s.has_exited());
    if state.terminal_popup.visible && needs_spawn {
        if let Some(mut dead) = popup.take() {
            dead.shutdown();
        }
        let dir = state.terminal_popup.cwd.clone().unwrap_or(cwd);
        let popup_area = crate::widgets::terminal_popup::popup_rect(area);
        let size = crate::pty::PtySize {
            rows: popup_area.height.saturating_sub(2).max(1),
            cols: popup_area.width.saturating_sub(2).max(1),
        };
        match crate::pty::PtySession::spawn(&dir, size) {
            Ok(session) => *popup = Some(session),
            Err(err) => {
                state.terminal_popup.visible = false;
                state.status = Some(format!("Terminal popup: {err}"));
            }
        }
    }
}

/// Spawn/kill per-pane terminals to match each pane's `terminal_active` flag,
/// resync live winsizes, and revert a pane to chat when its shell exits.
pub(super) fn reconcile_pane_terminals(
    state: &mut AppState,
    terminals: &mut HashMap<usize, crate::pty::PtySession>,
    area: Rect,
) {
    let too_small = grid_too_small(state, area);
    let Some(mp) = state.multipane.as_mut() else {
        return;
    };
    let (cols, rows) = (mp.grid_cols, mp.grid_rows);
    terminals.retain(|idx, _| *idx < mp.panes.len());
    for (idx, pane) in mp.panes.iter_mut().enumerate() {
        // Reap a session that exited (operator ran `exit`, or it
        // crashed). If the pane was visible, also revert it to chat
        // so the operator doesn't stare at a dead shell. If it was
        // parked we just drop the dead session silently — flipping
        // back to TERM will spawn fresh.
        if terminals.get(&idx).is_some_and(|s| s.has_exited()) {
            if let Some(mut session) = terminals.remove(&idx) {
                session.shutdown();
            }
            pane.terminal_active = false;
            continue;
        }
        // Hidden shells stay alive. A launch command belongs to the
        // requested workspace even when chat restored a different F2 cwd.
        if !pane.terminal_active {
            continue;
        }
        // Shrinking the PTY also truncates the parser's screen. Programs
        // without a redraw handler cannot reconstruct that text on restore.
        if too_small && terminals.contains_key(&idx) {
            continue;
        }
        let size = (!too_small)
            .then(|| pane_terminal_inner(area, cols, rows, idx))
            .flatten()
            .map(|inner| crate::pty::PtySize {
                rows: inner.height,
                cols: inner.width,
            })
            .unwrap_or(crate::pty::PtySize { rows: 24, cols: 80 });
        if let Some(session) = terminals.get(&idx) {
            let _ = session.resize(size);
            continue;
        }
        let result = match pane.terminal_command.take() {
            Some(command) => {
                crate::pty::PtySession::spawn_shell_command(&state.workspace_root, size, &command)
            }
            None => crate::pty::PtySession::spawn(&pane.cwd, size),
        };
        match result {
            Ok(session) => {
                terminals.insert(idx, session);
            }
            Err(err) => {
                pane.terminal_active = false;
                state.status = Some(format!("Pane {} terminal: {err}", idx + 1));
            }
        }
    }
}

/// Inner (chrome-stripped) rect for a pane's terminal grid. Mirrors
/// `render_grid`'s reserved top/bottom strips plus an all-borders block, so the
/// PTY winsize matches what `overlay_pane_terminals` paints.
fn pane_terminal_inner(area: Rect, cols: usize, rows: usize, idx: usize) -> Option<Rect> {
    let grid_area = grid_area(area);
    let rect = crate::multipane::grid::pane_rect(grid_area, cols, rows, idx);
    if rect.width < 2 || rect.height < 2 {
        return None;
    }
    Some(Rect::new(
        rect.x + 1,
        rect.y + 1,
        rect.width - 2,
        rect.height - 2,
    ))
}

/// Paint each active pane's terminal over the chat render it replaces. Returns
/// the focused pane's cursor cell — rendered last so it wins the frame slot.
fn overlay_pane_terminals(
    frame: &mut ratatui::Frame,
    area: Rect,
    state: &mut AppState,
    terminals: &HashMap<usize, crate::pty::PtySession>,
    theme: &Theme,
) -> Option<(u16, u16)> {
    if terminals.is_empty() {
        return None;
    }
    let (focused, cols, rows) = state
        .multipane
        .as_ref()
        .map(|mp| (mp.focused, mp.grid_cols, mp.grid_rows))?;
    let grid_area = grid_area(area);
    // Only paint sessions whose pane is currently showing the TERM
    // tab. `reconcile_pane_terminals` keeps parked sessions alive in
    // the HashMap across NIT ↔ TERM flips so history survives, but
    // we must NOT render them over the chat when the operator
    // switched back to NIT — without this filter the chat is
    // invisible behind the parked terminal block.
    let mp_panes = state.multipane.as_ref().map(|mp| &mp.panes);
    let mut order: Vec<usize> = terminals.keys().copied().collect();
    order.sort_unstable_by_key(|idx| *idx == focused);
    let mut focused_cursor = None;
    for idx in order {
        let active = mp_panes
            .and_then(|panes| panes.get(idx))
            .is_some_and(|pane| pane.terminal_active);
        if !active {
            continue;
        }
        let Some(session) = terminals.get(&idx) else {
            continue;
        };
        let rect = crate::multipane::grid::pane_rect(grid_area, cols, rows, idx);
        if rect.width < 2 || rect.height < 2 {
            continue;
        }
        let is_focused = idx == focused;
        let cwd_text = super::render::pane_path_label(state, session.launch_dir());
        let context = session
            .title()
            .map(|title| format!("{cwd_text} · {title}"))
            .unwrap_or(cwd_text);
        let title_line = crate::multipane::runtime::render::pane_tabs_line(
            idx,
            crate::multipane::runtime::render::PaneTab::Terminal,
            &context,
            is_focused,
            theme,
        );
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(if is_focused {
                theme.border_focused
            } else {
                theme.border
            }))
            .title(title_line)
            .style(Style::default().bg(theme.background));
        let inner = block.inner(rect);
        frame.render_widget(Clear, rect);
        frame.render_widget(block, rect);
        // Terminal selection is scoped to the focused pane (clicking a pane
        // focuses it), so only the focused terminal registers a selectable
        // region and receives the selection overlay — the shared `Terminal`
        // pane id can't disambiguate multiple simultaneous grids otherwise.
        let selection = if is_focused { state.ui_selection } else { None };
        if is_focused {
            let lines = crate::widgets::terminal_view::visible_text_lines(inner, session);
            state
                .terminal_select_regions
                .push(nit_core::TerminalSelectRegion {
                    pane: nit_core::UiSelectionPane::Terminal,
                    x: inner.x,
                    y: inner.y,
                    width: inner.width,
                    height: inner.height,
                    lines,
                });
        }
        crate::widgets::terminal_view::render_screen(
            frame,
            inner,
            session,
            theme,
            selection.as_ref(),
            nit_core::UiSelectionPane::Terminal,
        );
        if is_focused {
            focused_cursor = crate::widgets::terminal_view::cursor_position(inner, session);
        }
    }
    focused_cursor
}
