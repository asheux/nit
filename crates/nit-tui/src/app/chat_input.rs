use arboard::Clipboard;
mod auto_swarm;
mod receipts;
mod recipient;
pub(super) mod workspace_access;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use nit_core::{
    AgentAlertSeverity, AgentChannel, AgentDiagnosticEvent, AgentMessage, AgentStatus, AppState,
    MissionPhase, CONSOLE_SCROLL_BOTTOM,
};
use nit_multiway::policy::Mood;
pub(crate) use recipient::{
    chat_lane_runnable, chat_recipient, direct_recipient_available, direct_recipient_eligible,
};

use crate::claude_runner::{ClaudeCommand, ClaudeRunner};
use crate::codex_runner::{CodexCommand, CodexRunner, CodexRunnerConfig};
use crate::intake::{self, IntakeStartContext};
use crate::multiway::dispatch as multiway_dispatch;
use crate::shadow::{parse_shadow_command, should_auto_enable_shadows, ShadowRuntime};
use crate::swarm::{
    create_chat_clone, current_fd_soft_limit, detect_swarm_mission_kind_from_prompt,
    drain_queued_turns_for_agent_pub, effective_max_swarm_size,
    explicit_swarm_mission_kind_from_prompt, is_agent_busy, is_agent_family_busy,
    is_chat_clone_agent_id, is_light_planner, large_swarm_warn_threshold, parse_swarm_command,
    parse_swarm_mission_kind, push_system_alert_to_mission, select_swarm_agents,
    swarm_intended_size, SwarmCommand, SwarmLaunch, SwarmMissionKind, SwarmRuntime, SwarmSize,
    BULK_PRACTICAL_MAX, DEFAULT_SWARM_SIZE, LARGE_SWARM_WARN_THRESHOLD,
    LIGHT_PLANNER_SWARM_THRESHOLD,
};
use crate::vitals::VitalsState;

use super::dispatch::{
    dispatch_agent_prompt, dispatch_swarm_prompt, enqueue_claude_turn, enqueue_codex_turn,
    estimate_codex_context_tokens, maybe_dispatch_claude_turn, maybe_dispatch_codex_turn,
    maybe_dispatch_next_queued_claude_turn, maybe_dispatch_next_queued_codex_turn, TurnPrompt,
};
use super::{
    chat_current_line_indent, chat_cursor_move_word_left, chat_cursor_move_word_right,
    copy_chat_input_selection, delete_chat_input_selection, insert_chat_input_text,
    mark_mission_provenance_dirty, timestamp_label,
};

const CHAT_PROMPT_HISTORY_MAX: usize = 200;

pub(crate) struct ChatInputEditResult {
    pub(crate) handled: bool,
    pub(crate) changed: bool,
    pub(crate) follow_cursor: bool,
}

#[allow(clippy::too_many_arguments)]
fn try_dispatch_swarm_command(
    state: &mut AppState,
    vitals: &mut VitalsState,
    codex: Option<&CodexRunner>,
    claude: Option<&ClaudeRunner>,
    swarm: &mut SwarmRuntime,
    mut cmd: SwarmCommand,
    launch: SwarmLaunch,
    raw: &str,
) -> bool {
    // Planning sends the entire request and workspace context to the
    // selected model. Never substitute an unrelated provider.
    let planner = chat_recipient(state)
        .filter(|id| recipient::runner_available(state, id, codex, claude))
        .map(str::to_owned);

    if let Some(planner) = planner {
        let original_size = cmd.size;
        let bulk_template = matches!(cmd.template.as_deref(), Some("bulk") | Some("bo"));
        let intended_count = swarm_intended_size(state, original_size);
        let mut bulk_capped_from = None;
        if bulk_template && original_size != SwarmSize::All && intended_count > BULK_PRACTICAL_MAX {
            cmd.size = SwarmSize::Count(BULK_PRACTICAL_MAX);
            bulk_capped_from = Some(intended_count);
        }
        // A plain request is addressed to the selected model only. Do not
        // bring a different provider into the conversation via priority marks.
        let mut agents = match launch {
            SwarmLaunch::Inferred(_) => vec![planner.clone()],
            SwarmLaunch::Requested => {
                select_swarm_agents(state, &planner, cmd.size, cmd.template.as_deref())
            }
        };
        agents.retain(|id| recipient::runner_available(state, id, codex, claude));
        if bulk_template && agents.len() > BULK_PRACTICAL_MAX {
            bulk_capped_from = Some(agents.len());
            agents.truncate(BULK_PRACTICAL_MAX);
        }
        // "all" normally joins the marked roster. Without marks, use only
        // the selected model, keeping the ordinary unmarked team-size bound.
        let unmarked_all = original_size == SwarmSize::All
            && agents.len() == 1
            && state.agents.swarm_priority_agent_ids.is_empty();
        if unmarked_all {
            let count = state
                .agents
                .agents
                .iter()
                .filter(|lane| !crate::swarm::is_any_clone_agent_id(&lane.id))
                .filter(|lane| !crate::multipane::agent_id::is_multipane_pane_id(&lane.id))
                .filter(|lane| recipient::runner_available(state, &lane.id, codex, claude))
                .take(DEFAULT_SWARM_SIZE)
                .count();
            cmd.size = SwarmSize::Count(count);
        }
        let agent_count = agents.len();
        let size = cmd.size;
        let prompt = cmd.prompt.clone();
        if let Some((mission_id, dispatches)) =
            swarm.start_command(state, planner.clone(), agents, cmd, launch)
        {
            chat_history_remember(state, raw);
            state.agents.chat_input = prompt;
            sync_cursor_to_input_end(state);
            let _ = push_chat_message(state);
            let warn_threshold = large_swarm_warn_threshold();
            let ceiling = effective_max_swarm_size();
            let fd_limit = current_fd_soft_limit();
            let final_size = match size {
                SwarmSize::Default => DEFAULT_SWARM_SIZE.min(ceiling).max(1),
                SwarmSize::All => agent_count,
                SwarmSize::Count(n) => n.clamp(1, ceiling),
            };
            let was_clamped = intended_count > final_size;
            let fd_bound_clamp = was_clamped && bulk_capped_from.is_none() && final_size == ceiling;
            if unmarked_all {
                push_system_alert_to_mission(
                    state,
                    &mission_id,
                    format!("No models marked. Started {final_size} agents using {planner} only."),
                );
            } else if let Some(intended_bulk) = bulk_capped_from {
                push_system_alert_to_mission(
                    state,
                    &mission_id,
                    format!(
                        "Bulk template capped at {BULK_PRACTICAL_MAX} proposers \
                         (requested {intended_bulk}, started {final_size}). The \
                         judge's per-dep budget is 240KB total / N proposers; past \
                         {BULK_PRACTICAL_MAX} each proposal is truncated below ~20KB \
                         and contributes headers, not reasoning. Use `template=parallel` \
                         for larger fan-outs where each agent owns its own write region."
                    ),
                );
            } else if fd_bound_clamp {
                push_system_alert_to_mission(
                    state,
                    &mission_id,
                    format!(
                        "Requested {intended_count} agents, started {final_size} \
                         (effective ceiling {ceiling}; `ulimit -n` is {fd_limit}). \
                         Bump `ulimit -n 4096` and restart nit for more headroom."
                    ),
                );
            } else if was_clamped {
                push_system_alert_to_mission(
                    state,
                    &mission_id,
                    format!(
                        "Requested {intended_count} agents, started {final_size} \
                         (only {final_size} eligible agents in the roster)."
                    ),
                );
            } else if final_size >= warn_threshold {
                let msg = if ceiling < LARGE_SWARM_WARN_THRESHOLD {
                    format!(
                        "Large swarm ({final_size} agents). Process FD limit \
                         is {fd_limit} (`ulimit -n`); effective swarm ceiling \
                         ~{ceiling}. Run `ulimit -n 4096` and restart nit for \
                         more headroom."
                    )
                } else {
                    format!(
                        "Large swarm ({final_size} agents). Each agent spawns a \
                         Codex/Claude subprocess (~4 fds, ~50–200 MB each). \
                         Verify the host has spare RAM/CPU before continuing."
                    )
                };
                push_system_alert_to_mission(state, &mission_id, msg);
            }
            if final_size > LIGHT_PLANNER_SWARM_THRESHOLD && is_light_planner(&planner) {
                push_system_alert_to_mission(
                    state,
                    &mission_id,
                    format!(
                        "Planner `{planner}` is a lightweight model — coherently \
                         planning {final_size} task assignments may exceed its \
                         reasoning depth. Consider re-running with a sonnet/opus-tier \
                         planner for swarms past ~{LIGHT_PLANNER_SWARM_THRESHOLD} agents."
                    ),
                );
            }
            for dispatch in dispatches {
                dispatch_swarm_prompt(state, vitals, codex, claude, dispatch);
            }
            maybe_dispatch_next_queued_codex_turn(state, vitals, codex);
            maybe_dispatch_next_queued_claude_turn(state, vitals, claude);
        }
        // Keep the draft for retry on failure. Never downgrade a failed
        // mission launch to an unchecked chat turn.
        true
    } else {
        super::choose_chat_recipient(state);
        false
    }
}

#[allow(clippy::too_many_arguments)]
fn try_dispatch_shadow_pipeline(
    state: &mut AppState,
    vitals: &mut VitalsState,
    codex: Option<&CodexRunner>,
    claude: Option<&ClaudeRunner>,
    shadow: &mut ShadowRuntime,
    selected_agent: &Option<String>,
    prompt: &str,
    mission_id: &Option<String>,
    prompt_msg_idx: usize,
) -> bool {
    if let Some(main_agent_id) = selected_agent.as_ref() {
        let dispatchable = state
            .agents
            .agents
            .iter()
            .find(|lane| &lane.id == main_agent_id)
            .is_some_and(|lane| lane.is_codex() || lane.is_claude());
        if dispatchable && !shadow.has_run_for(main_agent_id) {
            if let Some(dispatches) = shadow.start(
                state,
                main_agent_id.clone(),
                prompt.to_string(),
                mission_id.clone(),
                Some(prompt_msg_idx),
            ) {
                for mut d in dispatches {
                    super::augment_shadow_prompt_with_landscape(state, &mut d);
                    dispatch_agent_prompt(
                        state,
                        vitals,
                        codex,
                        claude,
                        d.agent_id,
                        d.mission_id,
                        d.prompt,
                    );
                }
                maybe_dispatch_next_queued_codex_turn(state, vitals, codex);
                maybe_dispatch_next_queued_claude_turn(state, vitals, claude);
                return true;
            }
        }
    }
    false
}

#[allow(clippy::too_many_arguments)]
fn try_dispatch_intake(
    state: &mut AppState,
    vitals: &mut VitalsState,
    codex: Option<&CodexRunner>,
    claude: Option<&ClaudeRunner>,
    selected_agent: Option<&str>,
    prompt: &str,
    mission_id: &Option<String>,
    prompt_msg_idx: usize,
    channel: AgentChannel,
    force_new: bool,
) -> bool {
    let Some(target_agent_id) = selected_agent else {
        return false;
    };
    let target_cwd = crate::app::resolve_dispatch_cwd(state, target_agent_id);
    let ctx = IntakeStartContext {
        mission_id: mission_id.clone(),
        prompt_msg_idx,
        channel,
        force_new,
        target_agent_id: target_agent_id.to_string(),
    };
    let Some(dispatch) = intake::start(state, prompt, target_cwd.as_path(), &ctx) else {
        return false;
    };
    let intake_agent_id = dispatch.agent_id.clone();
    dispatch_agent_prompt(
        state,
        vitals,
        codex,
        claude,
        dispatch.agent_id,
        dispatch.mission_id,
        dispatch.prompt,
    );
    // Set-after-enqueue: stash pending state ONLY after the dispatch
    // landed in `active_turns`. A dead runner channel emits a Warn diag
    // from `dispatch_agent_prompt`'s send-failure path and removes the
    // optimistic active-turns entry; in that case we must NOT stash a
    // `pending_intake` that would block every subsequent chat submit
    // for 30s waiting on a `TurnCompleted` that will never arrive. The
    // caller falls through to `dispatch_to_selected_targets` and the
    // operator's prompt lands raw.
    if !state.agents.active_turns.contains_key(&intake_agent_id) {
        // Tear down the synthetic intake lane the dispatch path
        // inserted — `pending_intake` is not yet set so
        // `cancel_pending_intake` would no-op. Without this cleanup the
        // lane lingers as a phantom row in the agent ops view until the
        // next chat submit.
        intake::cleanup_intake_lane_after_failed_dispatch(state, &intake_agent_id);
        return false;
    }
    intake::stash_pending_intake(state, intake_agent_id, prompt, target_cwd.as_path(), &ctx);
    maybe_dispatch_next_queued_codex_turn(state, vitals, codex);
    maybe_dispatch_next_queued_claude_turn(state, vitals, claude);
    true
}

#[allow(clippy::too_many_arguments)]
fn dispatch_to_selected_targets(
    state: &mut AppState,
    vitals: &mut VitalsState,
    codex: Option<&CodexRunner>,
    claude: Option<&ClaudeRunner>,
    targets: Vec<String>,
    prompt: &str,
    mission_id: &Option<String>,
    prompt_msg_idx: usize,
    force_new: bool,
) {
    for model in targets {
        let base_model = if force_new {
            crate::swarm::resolve_base_agent_id(&model).to_owned()
        } else {
            model
        };
        let Some(lane) = state.agents.agents_get(&base_model) else {
            continue;
        };
        let is_claude = lane.is_claude();
        if !is_claude && !lane.is_codex() {
            continue;
        }

        // The intake agent (when `state.settings.intake_enabled`) owns
        // the FILE CHECKLIST decision now; chat dispatch hands the
        // operator's prompt to the runner verbatim. The legacy
        // `is_real_work` heuristic was deleted along with this branch.
        let target_prompt = if force_new {
            TurnPrompt::fresh(prompt.to_owned())
        } else {
            prompt.into()
        };

        if force_new && is_agent_family_busy(state, &base_model) {
            if let Some(clone_id) = create_chat_clone(state, &base_model) {
                dispatch_agent_turn_for_model_kind(
                    state,
                    vitals,
                    codex,
                    claude,
                    &clone_id,
                    mission_id,
                    target_prompt,
                    prompt_msg_idx,
                    is_claude,
                );
            } else if is_claude {
                enqueue_claude_turn(
                    state,
                    vitals,
                    Some(base_model),
                    mission_id.clone(),
                    target_prompt,
                    Some(prompt_msg_idx),
                );
            } else {
                enqueue_codex_turn(
                    state,
                    vitals,
                    Some(base_model),
                    mission_id.clone(),
                    target_prompt,
                    Some(prompt_msg_idx),
                );
            }
        } else if is_agent_busy(state, &base_model) {
            if is_claude {
                enqueue_claude_turn(
                    state,
                    vitals,
                    Some(base_model),
                    mission_id.clone(),
                    target_prompt,
                    Some(prompt_msg_idx),
                );
            } else {
                enqueue_codex_turn(
                    state,
                    vitals,
                    Some(base_model),
                    mission_id.clone(),
                    target_prompt,
                    Some(prompt_msg_idx),
                );
            }
        } else {
            dispatch_agent_turn_for_model_kind(
                state,
                vitals,
                codex,
                claude,
                &base_model,
                mission_id,
                target_prompt,
                prompt_msg_idx,
                is_claude,
            );
        }
    }
    maybe_dispatch_next_queued_codex_turn(state, vitals, codex);
    maybe_dispatch_next_queued_claude_turn(state, vitals, claude);
}

pub(super) fn reset_chat_input_and_history_nav(state: &mut AppState) {
    state.agents.swarm_draft_target = None;
    state.agents.chat_input.clear();
    state.agents.chat_input_cursor = 0;
    state.agents.chat_input_selection_anchor = None;
    super::chat_history_reset_nav(state);
}

#[allow(clippy::too_many_arguments)]
fn dispatch_agent_turn_for_model_kind(
    state: &mut AppState,
    vitals: &mut VitalsState,
    codex: Option<&CodexRunner>,
    claude: Option<&ClaudeRunner>,
    agent_id: &str,
    mission_id: &Option<String>,
    prompt: TurnPrompt,
    prompt_msg_idx: usize,
    is_claude: bool,
) {
    // This is a fresh user request. Internal corrections bypass this path.
    state.genome_retry_counts.remove(agent_id);
    if is_claude {
        state
            .agents
            .claude_turn_prompt_idx
            .insert(agent_id.to_string(), prompt_msg_idx);
        maybe_dispatch_claude_turn(
            state,
            vitals,
            claude,
            Some(agent_id.to_string()),
            mission_id.clone(),
            prompt,
            true,
        );
    } else {
        state
            .agents
            .codex_turn_prompt_idx
            .insert(agent_id.to_string(), prompt_msg_idx);
        maybe_dispatch_codex_turn(
            state,
            vitals,
            codex,
            Some(agent_id.to_string()),
            mission_id.clone(),
            prompt,
            true,
        );
    }
}

fn sync_cursor_to_input_end(state: &mut AppState) {
    state.agents.chat_input_cursor = state.agents.chat_input.chars().count();
}

fn update_chat_selection_anchor(state: &mut AppState, selecting: bool, cursor: usize) {
    if selecting {
        if state.agents.chat_input_selection_anchor.is_none() {
            state.agents.chat_input_selection_anchor = Some(cursor);
        }
    } else {
        state.agents.chat_input_selection_anchor = None;
    }
}

fn apply_cursor_movement(
    state: &mut AppState,
    clipboard: &mut Option<arboard::Clipboard>,
    new_cursor: usize,
    selecting: bool,
) -> (bool, bool) {
    let cursor = state.agents.chat_input_cursor;
    let (changed, follow_cursor) = if new_cursor != cursor {
        state.agents.chat_input_cursor = new_cursor;
        (true, true)
    } else {
        (false, false)
    };
    if selecting {
        copy_chat_input_selection(state, clipboard);
    }
    (changed, follow_cursor)
}

pub(crate) fn handle_chat_input_editing_key(
    key: &KeyEvent,
    state: &mut AppState,
    clipboard: &mut Option<Clipboard>,
) -> ChatInputEditResult {
    state.agents.composer_selection = None;
    let mut changed = false;
    let mut handled = false;
    let mut follow_cursor = false;

    let input_len_chars = state.agents.chat_input.chars().count();
    if state.agents.chat_input_cursor > input_len_chars {
        state.agents.chat_input_cursor = input_len_chars;
    }
    if state
        .agents
        .chat_input_selection_anchor
        .is_some_and(|anchor| anchor > input_len_chars)
    {
        state.agents.chat_input_selection_anchor = Some(input_len_chars);
    }

    match *key {
        KeyEvent {
            code: KeyCode::Enter,
            modifiers,
            ..
        } if modifiers.contains(KeyModifiers::SHIFT) => {
            handled = true;
            delete_chat_input_selection(state);
            let indent =
                chat_current_line_indent(&state.agents.chat_input, state.agents.chat_input_cursor);
            let insert = if indent.is_empty() {
                "\n".to_string()
            } else {
                format!("\n{indent}")
            };
            let insert_at =
                chat_input_byte_index(&state.agents.chat_input, state.agents.chat_input_cursor);
            state.agents.chat_input.insert_str(insert_at, &insert);
            state.agents.chat_input_cursor = state
                .agents
                .chat_input_cursor
                .saturating_add(insert.chars().count());
            state.agents.chat_input_selection_anchor = None;
            changed = true;
            follow_cursor = true;
        }
        KeyEvent {
            code: KeyCode::Char('a'),
            modifiers,
            ..
        } if modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::SUPER) => {
            handled = true;
            let total_chars = state.agents.chat_input.chars().count();
            state.agents.chat_input_selection_anchor = Some(0);
            state.agents.chat_input_cursor = total_chars;
            copy_chat_input_selection(state, clipboard);
            changed = true;
            follow_cursor = true;
        }
        KeyEvent {
            code: KeyCode::Char('c'),
            modifiers,
            ..
        } if modifiers.contains(KeyModifiers::SUPER)
            || (modifiers.contains(KeyModifiers::CONTROL)
                && modifiers.contains(KeyModifiers::SHIFT)) =>
        {
            handled = true;
            copy_chat_input_selection(state, clipboard);
        }
        KeyEvent {
            code: KeyCode::Char('x'),
            modifiers,
            ..
        } if modifiers.contains(KeyModifiers::SUPER)
            || (modifiers.contains(KeyModifiers::CONTROL)
                && modifiers.contains(KeyModifiers::SHIFT)) =>
        {
            handled = true;
            if copy_chat_input_selection(state, clipboard) && delete_chat_input_selection(state) {
                changed = true;
                follow_cursor = true;
            }
        }
        KeyEvent {
            code: KeyCode::Char('v'),
            modifiers,
            ..
        } if modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::SUPER) => {
            handled = true;
            if let Some(cb) = clipboard.as_mut() {
                if let Ok(text) = cb.get_text() {
                    if insert_chat_input_text(state, &text) {
                        changed = true;
                        follow_cursor = true;
                    }
                }
            }
        }
        KeyEvent {
            code: KeyCode::Insert,
            modifiers,
            ..
        } if modifiers.contains(KeyModifiers::CONTROL) => {
            handled = true;
            copy_chat_input_selection(state, clipboard);
        }
        KeyEvent {
            code: KeyCode::Insert,
            modifiers,
            ..
        } if modifiers.contains(KeyModifiers::SHIFT) => {
            handled = true;
            if let Some(cb) = clipboard.as_mut() {
                if let Ok(text) = cb.get_text() {
                    if insert_chat_input_text(state, &text) {
                        changed = true;
                        follow_cursor = true;
                    }
                }
            }
        }
        KeyEvent {
            code: KeyCode::Char('u'),
            modifiers,
            ..
        } if modifiers.contains(KeyModifiers::CONTROL) => {
            handled = true;
            if !state.agents.chat_input.is_empty() {
                reset_chat_input_and_history_nav(state);
                changed = true;
                follow_cursor = true;
            }
        }
        KeyEvent {
            code: KeyCode::Char('c'),
            modifiers,
            ..
        } if modifiers.contains(KeyModifiers::CONTROL) => {
            // Copy selection if any, else clear non-empty input. When
            // BOTH branches no-op (no selection AND empty input), leave
            // `handled = false` so the agent-console-level Ctrl+C
            // handler (added for the abort feature) gets a turn.
            if copy_chat_input_selection(state, clipboard) {
                handled = true;
            } else if !state.agents.chat_input.is_empty() {
                reset_chat_input_and_history_nav(state);
                handled = true;
                changed = true;
                follow_cursor = true;
            }
        }
        KeyEvent {
            code: KeyCode::Char('\u{3}'),
            modifiers: KeyModifiers::NONE,
            ..
        } => {
            // Same as above for terminals that send Ctrl+C as the raw
            // ETX byte — fall through when nothing to do so the abort
            // path can pick it up.
            if copy_chat_input_selection(state, clipboard) {
                handled = true;
            } else if !state.agents.chat_input.is_empty() {
                reset_chat_input_and_history_nav(state);
                handled = true;
                changed = true;
                follow_cursor = true;
            }
        }
        KeyEvent {
            code: KeyCode::Backspace,
            modifiers,
            ..
        } if modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) => {
            handled = true;
            if delete_chat_input_selection(state) {
                changed = true;
                follow_cursor = true;
            } else {
                let cursor = state.agents.chat_input_cursor;
                let remove_start = chat_cursor_move_word_left(&state.agents.chat_input, cursor);
                if remove_start < cursor {
                    let start = chat_input_byte_index(&state.agents.chat_input, remove_start);
                    let end = chat_input_byte_index(&state.agents.chat_input, cursor);
                    state.agents.chat_input.replace_range(start..end, "");
                    state.agents.chat_input_cursor = remove_start;
                    state.agents.chat_input_selection_anchor = None;
                    changed = true;
                    follow_cursor = true;
                }
            }
        }
        KeyEvent {
            code: KeyCode::Backspace,
            ..
        } => {
            handled = true;
            if delete_chat_input_selection(state) {
                changed = true;
                follow_cursor = true;
            } else if state.agents.chat_input_cursor > 0 {
                let remove_start = chat_input_byte_index(
                    &state.agents.chat_input,
                    state.agents.chat_input_cursor - 1,
                );
                let remove_end =
                    chat_input_byte_index(&state.agents.chat_input, state.agents.chat_input_cursor);
                state
                    .agents
                    .chat_input
                    .replace_range(remove_start..remove_end, "");
                state.agents.chat_input_cursor = state.agents.chat_input_cursor.saturating_sub(1);
                state.agents.chat_input_selection_anchor = None;
                changed = true;
                follow_cursor = true;
            }
        }
        KeyEvent {
            code: KeyCode::Delete,
            modifiers,
            ..
        } if modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) => {
            handled = true;
            if delete_chat_input_selection(state) {
                changed = true;
                follow_cursor = true;
            } else {
                let cursor = state.agents.chat_input_cursor;
                let remove_end = chat_cursor_move_word_right(&state.agents.chat_input, cursor);
                if remove_end > cursor {
                    let start = chat_input_byte_index(&state.agents.chat_input, cursor);
                    let end = chat_input_byte_index(&state.agents.chat_input, remove_end);
                    state.agents.chat_input.replace_range(start..end, "");
                    state.agents.chat_input_selection_anchor = None;
                    changed = true;
                    follow_cursor = true;
                }
            }
        }
        KeyEvent {
            code: KeyCode::Delete,
            ..
        } => {
            handled = true;
            if delete_chat_input_selection(state) {
                changed = true;
                follow_cursor = true;
            } else if state.agents.chat_input_cursor < state.agents.chat_input.chars().count() {
                let remove_start =
                    chat_input_byte_index(&state.agents.chat_input, state.agents.chat_input_cursor);
                let remove_end = chat_input_byte_index(
                    &state.agents.chat_input,
                    state.agents.chat_input_cursor + 1,
                );
                state
                    .agents
                    .chat_input
                    .replace_range(remove_start..remove_end, "");
                state.agents.chat_input_selection_anchor = None;
                changed = true;
                follow_cursor = true;
            }
        }
        KeyEvent {
            code: KeyCode::Left,
            modifiers,
            ..
        } => {
            handled = true;
            let total_chars = state.agents.chat_input.chars().count();
            let cursor = state.agents.chat_input_cursor.min(total_chars);
            let selecting = modifiers.contains(KeyModifiers::SHIFT);
            update_chat_selection_anchor(state, selecting, cursor);
            let new_cursor = if modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) {
                chat_cursor_move_word_left(&state.agents.chat_input, cursor)
            } else {
                cursor.saturating_sub(1)
            };
            let (c, f) = apply_cursor_movement(state, clipboard, new_cursor, selecting);
            changed = changed || c;
            follow_cursor = follow_cursor || f;
        }
        KeyEvent {
            code: KeyCode::Right,
            modifiers,
            ..
        } => {
            handled = true;
            let max = state.agents.chat_input.chars().count();
            let cursor = state.agents.chat_input_cursor.min(max);
            let selecting = modifiers.contains(KeyModifiers::SHIFT);
            update_chat_selection_anchor(state, selecting, cursor);
            let new_cursor = if modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) {
                chat_cursor_move_word_right(&state.agents.chat_input, cursor)
            } else {
                cursor.saturating_add(1).min(max)
            };
            let (c, f) = apply_cursor_movement(state, clipboard, new_cursor, selecting);
            changed = changed || c;
            follow_cursor = follow_cursor || f;
        }
        KeyEvent {
            code: KeyCode::Home,
            modifiers,
            ..
        } => {
            handled = true;
            let total_chars = state.agents.chat_input.chars().count();
            let cursor = state.agents.chat_input_cursor.min(total_chars);
            let selecting = modifiers.contains(KeyModifiers::SHIFT);
            update_chat_selection_anchor(state, selecting, cursor);
            let (line_start, _line_end) =
                super::chat_current_line_bounds(&state.agents.chat_input, cursor);
            let new_cursor = if modifiers.contains(KeyModifiers::CONTROL) {
                0
            } else {
                line_start
            };
            let (c, f) = apply_cursor_movement(state, clipboard, new_cursor, selecting);
            changed = changed || c;
            follow_cursor = follow_cursor || f;
        }
        KeyEvent {
            code: KeyCode::End,
            modifiers,
            ..
        } => {
            handled = true;
            let max = state.agents.chat_input.chars().count();
            let cursor = state.agents.chat_input_cursor.min(max);
            let selecting = modifiers.contains(KeyModifiers::SHIFT);
            update_chat_selection_anchor(state, selecting, cursor);
            let (_line_start, line_end) =
                super::chat_current_line_bounds(&state.agents.chat_input, cursor);
            let new_cursor = if modifiers.contains(KeyModifiers::CONTROL) {
                max
            } else {
                line_end
            };
            let (c, f) = apply_cursor_movement(state, clipboard, new_cursor, selecting);
            changed = changed || c;
            follow_cursor = follow_cursor || f;
        }
        KeyEvent {
            code: KeyCode::Tab,
            modifiers,
            ..
        } if modifiers.is_empty() => {
            handled = true;
            delete_chat_input_selection(state);
            let insert_at =
                chat_input_byte_index(&state.agents.chat_input, state.agents.chat_input_cursor);
            state.agents.chat_input.insert(insert_at, '\t');
            state.agents.chat_input_cursor = state.agents.chat_input_cursor.saturating_add(1);
            state.agents.chat_input_selection_anchor = None;
            changed = true;
            follow_cursor = true;
        }
        KeyEvent {
            code: KeyCode::Char('t') | KeyCode::Char('T'),
            modifiers,
            ..
        } if modifiers.contains(KeyModifiers::CONTROL)
            && modifiers.contains(KeyModifiers::SHIFT) =>
        {
            // Yield Ctrl+Shift+T to the top-level popup binding: the chat
            // editor must never capture it as text, even if the char-insert
            // guard below is ever broadened to admit modified chords.
        }
        KeyEvent {
            code: KeyCode::Char(c),
            modifiers,
            ..
        } if modifiers.is_empty() || modifiers == KeyModifiers::SHIFT => {
            handled = true;
            delete_chat_input_selection(state);
            let insert_at =
                chat_input_byte_index(&state.agents.chat_input, state.agents.chat_input_cursor);
            state.agents.chat_input.insert(insert_at, c);
            state.agents.chat_input_cursor += 1;
            state.agents.chat_input_selection_anchor = None;
            changed = true;
            follow_cursor = true;
        }
        _ => {}
    }

    ChatInputEditResult {
        handled,
        changed,
        follow_cursor,
    }
}

/// Maximum gap between two Esc presses for them to count as Esc-Esc.
/// Tuned above typical double-press latency (~300ms) and below the
/// threshold where the operator could plausibly hit two unrelated
/// Escs in a row.
pub(crate) const ESC_ESC_ABORT_WINDOW: std::time::Duration = std::time::Duration::from_millis(500);

// Per-thread state for the Esc-Esc trigger. Thread-local (not a
// process-wide static) so parallel `cargo test` runs don't pollute
// each other through shared state — an Esc in test A would otherwise
// bleed into test B if their threads were close enough in time. Lives
// here (not on `InputState`) because `handle_agent_console_key`
// doesn't take an `InputState` and threading one through every key
// path for this single bit is more surgery than it's worth.
thread_local! {
    static LAST_CHAT_ESC_AT: std::cell::Cell<Option<std::time::Instant>>
        = const { std::cell::Cell::new(None) };
}

/// Returns true when an Esc key event lands within `ESC_ESC_ABORT_WINDOW`
/// of the previous one. Updates the timestamp regardless. Caller resets
/// (via `clear_chat_esc_state`) once the abort fires so a third Esc
/// doesn't immediately re-trigger.
pub(crate) fn record_chat_esc_press() -> bool {
    let now = std::time::Instant::now();
    LAST_CHAT_ESC_AT.with(|cell| {
        let prev = cell.get();
        cell.set(Some(now));
        prev.is_some_and(|t| now.duration_since(t) <= ESC_ESC_ABORT_WINDOW)
    })
}

pub(crate) fn clear_chat_esc_state() {
    LAST_CHAT_ESC_AT.with(|cell| cell.set(None));
}

/// Scope of an `/abort` (or `@abort`) request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AbortScope {
    /// Abort the mission currently in chat context. Most common form;
    /// `/abort` alone resolves to this.
    Current,
    /// Abort every active swarm mission and clear both runner queues.
    /// Triggered by `/abort all`.
    All,
    /// Cancel any in-flight + queued turns for a single agent id, leave
    /// the rest of the mission running. Surgical strike for `/abort
    /// <agent-id>` when one clone is hung.
    Agent(String),
}

/// Parses `/abort` and `@abort` prefixes. Forms: bare → `Current`,
/// `all` → `All`, `<agent-id>` → `Agent`. Rejects substring matches
/// like `/abortif` so prompts that happen to start with those letters
/// aren't hijacked.
pub(crate) fn parse_abort_command(raw: &str) -> Option<AbortScope> {
    let trimmed = raw.trim_start();
    let after = trimmed
        .strip_prefix("/abort")
        .or_else(|| trimmed.strip_prefix("@abort"))?;
    // Reject substring matches like `/abortif` so the parser doesn't
    // hijack a real prompt that happens to start with the same letters.
    if !after.is_empty() && !after.starts_with(char::is_whitespace) {
        return None;
    }
    let arg = after.trim();
    if arg.is_empty() {
        return Some(AbortScope::Current);
    }
    if arg.eq_ignore_ascii_case("all") {
        return Some(AbortScope::All);
    }
    Some(AbortScope::Agent(arg.to_string()))
}

/// Parsed `@multiway <task>` command. Leading `mood=` / `k=` tokens tune the
/// search policy; the remaining text is the task prompt. `k` stays `Option`
/// so the runtime can fall back to its `SearchPolicy` default when omitted.
///
/// Drives the `MultiwayRuntime` wiring split across two files: the chat submit
/// here detects an `@multiway` command and hands the raw input to the run loop
/// as `pending_multiway`, and `app/runner.rs` (which owns `MultiwayRuntime`)
/// re-parses it to start the search and routes `/abort` to the runtime's
/// worktree/ref teardown. Splitting it this way keeps
/// `submit_chat_input_and_dispatch` and `handle_abort` at the exact signatures
/// the multipane dispatch path shares (threading a runtime through them would
/// ripple across every caller).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MultiwayCommand {
    pub(crate) task: String,
    pub(crate) mood: Mood,
    pub(crate) k: Option<usize>,
}

/// Parses `@multiway [mood=explore|balanced|exploit] [k=N] <task>`. Returns
/// `None` when the input isn't an `@multiway` command or carries no task body —
/// the same empty-body rejection `parse_shadow_command` / `parse_swarm_command`
/// use so a bare prefix is never handed to an agent as a literal prompt.
/// Recognised `mood=` / `k=` tokens may lead in any order; the first token that
/// is neither (or one with an unparseable value) begins the task text.
pub(crate) fn parse_multiway_command(raw: &str) -> Option<MultiwayCommand> {
    let rest = raw.trim_start().strip_prefix("@multiway")?;
    // Require end-of-input or whitespace after the prefix so a longer word like
    // `@multiwayfoo` isn't hijacked (mirrors `parse_shadow_command`).
    if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let mut mood = Mood::Balanced;
    let mut k = None;
    let mut remainder = rest.trim_start();
    while !remainder.is_empty() {
        let (token, tail) = match remainder.split_once(char::is_whitespace) {
            Some((token, tail)) => (token, tail.trim_start()),
            None => (remainder, ""),
        };
        if let Some(value) = token.strip_prefix("mood=") {
            mood = match value.to_ascii_lowercase().as_str() {
                "explore" => Mood::Explore,
                "balanced" => Mood::Balanced,
                "exploit" => Mood::Exploit,
                _ => break,
            };
        } else if let Some(value) = token.strip_prefix("k=") {
            let Ok(parsed) = value.parse::<usize>() else {
                break;
            };
            k = Some(parsed);
        } else {
            break;
        }
        remainder = tail;
    }
    let task = remainder.trim().to_string();
    if task.is_empty() {
        return None;
    }
    Some(MultiwayCommand { task, mood, k })
}

/// True when the operator's input is just a meta-prefix command without
/// a real prompt body (e.g. `@shadow`, `@swarm`, `@swarm 5 template=lab`).
/// These slip past `parse_shadow_command` / `parse_swarm_command` (both
/// return `None` when the body is empty) and would otherwise reach
/// `push_chat_message` as a literal string and be sent to the agent —
/// the operator never wanted to dispatch a single-word `@shadow`.
///
/// `@all` / `@new` / `@queue` / `@q` prefix-only inputs are NOT covered
/// here because they're already neutralised downstream:
/// - `@all` alone → `parse_chat_input_channel` strips the prefix to ""
///   and `push_chat_message` rejects on empty body.
/// - `@new` / `@queue` / `@q` alone → the dispatcher strips the prefix,
///   leaving `chat_input` empty before `push_chat_message` runs.
pub(crate) fn is_meta_prefix_only_command(raw: &str) -> bool {
    let trimmed = raw.trim();
    if matches!(trimmed, "@shadow" | "@swarm") {
        return true;
    }
    // `@shadow <ws>...` and `@swarm <ws>...` with empty body.
    if let Some(rest) = trimmed.strip_prefix("@shadow") {
        if rest.starts_with(char::is_whitespace) && parse_shadow_command(trimmed).is_none() {
            return true;
        }
    }
    if let Some(rest) = trimmed.strip_prefix("@swarm") {
        if rest.starts_with(char::is_whitespace) && parse_swarm_command(trimmed).is_none() {
            return true;
        }
    }
    false
}

/// Routes every abort trigger (chat `/abort`, `@abort`, Ctrl+C with
/// empty input, Esc-Esc, mission `x`) to the same path: resolve scope
/// to a list of agent ids, send the scope to each runner, and post
/// a system alert. Returns true when at least one agent was cancelled.
pub(crate) fn handle_abort(
    state: &mut AppState,
    codex: Option<&CodexRunner>,
    claude: Option<&ClaudeRunner>,
    swarm: &mut SwarmRuntime,
    shadow: &mut ShadowRuntime,
    scope: AbortScope,
) -> bool {
    let multipane_focus = state.multipane.as_ref().map(|mp| mp.focused);
    // Resolve a targeted shadow stop before the broader mission fallback.
    // No runner event is guaranteed when review is waiting for the writer.
    let shadow_agent = match &scope {
        AbortScope::Current => state.agents.selected_context_agent(),
        AbortScope::Agent(id) => Some(id.as_str()),
        AbortScope::All => None,
    };
    if let Some(main) = shadow_agent
        .filter(|id| {
            multipane_focus.is_none_or(|idx| crate::multipane::agent_id::pane_owns_agent(id, idx))
        })
        .and_then(|id| shadow.run_id_for_agent(id))
    {
        let mut targets = shadow.abort_run(state, &main);
        state.status = Some(format!("Aborted shadow run for {main}."));
        targets.extend(cancel_pending_intake_for_scope(
            state,
            &AbortScope::Agent(main),
        ));
        return cancel_targets(codex, claude, swarm, &targets);
    }
    // Route a mission-wide `/abort` (or `/abort all`) to any in-flight multiway
    // search; the run loop owns the runtime and tears down its worktrees/refs.
    // Gated on the flag and idempotent when no search is running, so the
    // off-path and the per-agent `/abort <id>` scope are unchanged.
    if state.agents.multiway_enabled && matches!(scope, AbortScope::Current | AbortScope::All) {
        state.agents.pending_multiway_abort = true;
    }
    // Cancel any in-flight intake before resolving mission scopes — a
    // stranded `pending_intake` would still drive the deferred dispatch
    // even after the operator aborted.
    let intake_lane = cancel_pending_intake_for_scope(state, &scope);
    let abort_pane = multipane_focus.is_some() && scope == AbortScope::All;
    let agents_to_cancel = match scope {
        AbortScope::Current => resolve_current_abort(state, swarm, multipane_focus),
        AbortScope::All => {
            let mut targets = shadow.abort_all(state, multipane_focus);
            targets.extend(
                resolve_all_abort(state, codex, claude, swarm, multipane_focus).unwrap_or_default(),
            );
            targets.sort_unstable();
            targets.dedup();
            Some(targets)
        }
        AbortScope::Agent(agent_id) => resolve_agent_abort(state, agent_id, multipane_focus),
    };
    let mut targets = agents_to_cancel.unwrap_or_default();
    if let Some(lane) = intake_lane {
        if !targets.iter().any(|id| id == &lane) {
            targets.push(lane);
        }
    }
    if abort_pane && targets.is_empty() {
        state.status = Some("/abort all: no active work for this pane.".into());
    }
    cancel_targets(codex, claude, swarm, &targets)
}

pub(super) fn cancel_targets(
    codex: Option<&CodexRunner>,
    claude: Option<&ClaudeRunner>,
    swarm: &mut SwarmRuntime,
    targets: &[String],
) -> bool {
    if let Some(c) = codex {
        match targets {
            [] => {}
            [agent_id] => {
                let _ = c.send(CodexCommand::CancelTurn {
                    agent_id: agent_id.clone(),
                });
            }
            _ => {
                let _ = c.send(CodexCommand::CancelTurns {
                    agent_ids: targets.iter().cloned().collect(),
                });
            }
        }
    }
    for agent_id in targets {
        swarm.chat_steers.cancel(agent_id);
        if let Some(c) = claude {
            let _ = c.send(ClaudeCommand::CancelTurn {
                agent_id: agent_id.clone(),
            });
        }
    }
    !targets.is_empty()
}

fn cancel_pending_intake_for_scope(state: &mut AppState, scope: &AbortScope) -> Option<String> {
    let pending = state.agents.pending_intake.as_ref()?;
    if state.multipane.as_ref().is_some_and(|mp| {
        !crate::multipane::agent_id::pane_owns_agent(&pending.target_agent_id, mp.focused)
    }) {
        return None;
    }
    let should_cancel = match scope {
        AbortScope::Current | AbortScope::All => true,
        AbortScope::Agent(id) => id == &pending.intake_agent_id || id == &pending.target_agent_id,
    };
    if !should_cancel {
        return None;
    }
    intake::cancel_pending_intake(state)
}

/// Resolve `AbortScope::Current` to the list of agent ids whose runners
/// still need a stop request. Returns `None` (with a `state.status`
/// message attached) when there's nothing to abort. In multipane the
/// pane-aware caller routes synthetic-only state to `AbortScope::Agent`
/// before this runs, so the global `active_mission_ids` fallback is
/// disabled here to avoid cross-pane swarm kills.
fn resolve_current_abort(
    state: &mut AppState,
    swarm: &mut SwarmRuntime,
    multipane_focus: Option<usize>,
) -> Option<Vec<String>> {
    let selected = state
        .agents
        .selected_context_mission()
        .map(|s| s.to_string())
        .filter(|mid| swarm.is_active_mission(mid));
    // A direct conversation has a live runner but no swarm mission.
    // Scope cancellation to its recipient even if a background team is busy.
    let mission_target = if selected.is_some() {
        selected
    } else if state.station_chat_center() {
        let agent = chat_recipient(state)?.to_owned();
        let mission = state.agents.selected_context_mission().map(str::to_owned);
        let running = state.agents.agents_get(&agent).is_some_and(|lane| {
            lane.current_mission == mission
                && (state.agents.active_turns.contains_key(&agent)
                    || lane.status == AgentStatus::Running)
        });
        let removed =
            crate::swarm::drain_matching_turns(state, &agent, |mid| mid == mission.as_deref());
        if running {
            return Some(vec![agent]);
        }
        state.status = Some(if removed == 0 {
            "/abort: no active turn in this conversation.".into()
        } else {
            format!("Cancelled {removed} queued turn(s) for {agent}.")
        });
        return None;
    } else if multipane_focus.is_some() {
        let agent = state
            .agents
            .selected_context_agent()
            .filter(|id| lane_has_in_flight_turn(state, id))
            .map(str::to_owned);
        let Some(agent) = agent else {
            state.status = Some("/abort: no active mission for this pane.".into());
            return None;
        };
        drain_queued_turns_for_agent_pub(state, &agent);
        return Some(vec![agent]);
    } else {
        swarm.active_mission_ids().into_iter().next()
    };
    let Some(mission_id) = mission_target else {
        state.status = Some(
            "/abort: no active swarm mission. Use `/abort all` for runner-wide cancel.".into(),
        );
        return None;
    };
    let aborted = swarm.abort_mission(state, &mission_id);
    if aborted.is_empty() {
        state.status = Some(format!(
            "/abort: mission `{mission_id}` is not active (already complete or unknown)."
        ));
        return None;
    }
    Some(aborted)
}

/// Resolve `AbortScope::All`. Single-pane is global (`swarm.abort_all` +
/// `CancelAll`). Multipane scopes to the focused pane's missions and
/// sends only those targets, leaving other panes out of the stop request.
fn resolve_all_abort(
    state: &mut AppState,
    codex: Option<&CodexRunner>,
    claude: Option<&ClaudeRunner>,
    swarm: &mut SwarmRuntime,
    multipane_focus: Option<usize>,
) -> Option<Vec<String>> {
    if let Some(focus) = multipane_focus {
        return Some(abort_all_for_pane(state, swarm, focus));
    }
    let aborted = swarm.abort_all(state);
    if let Some(c) = codex {
        let _ = c.send(CodexCommand::CancelAll);
    }
    if let Some(c) = claude {
        let _ = c.send(ClaudeCommand::CancelAll);
    }
    Some(aborted)
}

/// Resolve `AbortScope::Agent(<id>)`. Single-pane: surgical, always
/// honoured. Multipane: rejected (with a `state.status` message) when
/// the targeted id does not belong to the focused pane, so the operator
/// can't kill sibling-pane work via the surgical path.
fn resolve_agent_abort(
    state: &mut AppState,
    agent_id: String,
    multipane_focus: Option<usize>,
) -> Option<Vec<String>> {
    if let Some(focus) = multipane_focus {
        let owns_via_id = crate::multipane::agent_id::pane_owns_agent(&agent_id, focus);
        let owns_via_lane = state
            .multipane
            .as_ref()
            .and_then(|mp| mp.panes.get(focus))
            .is_some_and(|p| p.agent_id == agent_id);
        if !owns_via_id && !owns_via_lane {
            state.status = Some(format!(
                "/abort {agent_id}: agent does not belong to the focused pane."
            ));
            return None;
        }
    }
    drain_queued_turns_for_agent_pub(state, &agent_id);
    Some(vec![agent_id])
}

/// Pane-scoped `/abort all`. Aborts every active swarm mission owned
/// by `pane_idx`, then surgically drains any pane-owned lane with an
/// in-flight non-swarm turn. Returns the union of agent ids whose
/// runners still need a stop request.
fn abort_all_for_pane(
    state: &mut AppState,
    swarm: &mut SwarmRuntime,
    pane_idx: usize,
) -> Vec<String> {
    use crate::multipane::agent_id::pane_owns_agent;

    let pane_missions = collect_pane_missions(state, swarm, pane_idx);
    let mut aborted: Vec<String> = Vec::new();
    for mid in &pane_missions {
        for agent in swarm.abort_mission(state, mid) {
            if !aborted.contains(&agent) {
                aborted.push(agent);
            }
        }
    }
    let pane_lanes: Vec<String> = state
        .agents
        .agents
        .iter()
        .filter(|lane| pane_owns_agent(&lane.id, pane_idx))
        // An intake override may clone this pane's backend for another
        // pane. Intake ownership was already resolved using its target.
        .filter(|lane| {
            state
                .agents
                .pending_intake
                .as_ref()
                .is_none_or(|pending| pending.intake_agent_id != lane.id)
        })
        .map(|lane| lane.id.clone())
        .collect();
    for lane_id in pane_lanes {
        if aborted.contains(&lane_id) || !lane_has_in_flight_turn(state, &lane_id) {
            continue;
        }
        drain_queued_turns_for_agent_pub(state, &lane_id);
        aborted.push(lane_id);
    }
    aborted
}

fn collect_pane_missions(state: &AppState, swarm: &SwarmRuntime, pane_idx: usize) -> Vec<String> {
    use crate::multipane::agent_id::pane_owns_agent;
    swarm
        .active_mission_ids()
        .into_iter()
        .filter(|mid| {
            state
                .agents
                .missions
                .iter()
                .find(|m| &m.id == mid)
                .is_some_and(|m| {
                    m.assigned_agents
                        .iter()
                        .any(|aid| pane_owns_agent(aid, pane_idx))
                })
        })
        .collect()
}

pub(crate) fn lane_has_in_flight_turn(state: &AppState, lane_id: &str) -> bool {
    let agents = &state.agents;
    agents.active_turns.contains_key(lane_id)
        || agents
            .queued_codex_turns
            .iter()
            .any(|t| t.agent_id == lane_id)
        || agents
            .queued_claude_turns
            .iter()
            .any(|t| t.agent_id == lane_id)
        || agents
            .agents_get(lane_id)
            .is_some_and(|lane| matches!(lane.status, AgentStatus::Running))
}

fn mission_has_pending_turn(state: &AppState, mid: &str) -> bool {
    let agents = &state.agents;
    agents.agents.iter().any(|lane| {
        lane.current_mission.as_deref() == Some(mid)
            && (agents.active_turns.contains_key(&lane.id) || lane.status == AgentStatus::Running)
    }) || agents
        .queued_codex_turns
        .iter()
        .any(|turn| turn.mission_id.as_deref() == Some(mid))
        || agents
            .queued_claude_turns
            .iter()
            .any(|turn| turn.mission_id.as_deref() == Some(mid))
}

#[allow(clippy::too_many_arguments)]
fn dispatch_swarm_followup(
    state: &mut AppState,
    vitals: &mut VitalsState,
    codex: Option<&CodexRunner>,
    claude: Option<&ClaudeRunner>,
    swarm: &mut SwarmRuntime,
    mid: &str,
    config: crate::swarm::SwarmSessionConfig,
    prompt: &str,
    prompt_msg_idx: usize,
) {
    crate::swarm::ensure_swarm_agents_for_followup(state, mid, &config);
    swarm.reactivate_for_followup(state, mid, Some(prompt));
    if let Some(mission) = state.agents.missions.iter_mut().find(|m| m.id == mid) {
        mission.status = "PLAN".into();
        mission.phase = MissionPhase::Plan;
    }
    let planner = config.planner_agent_id;
    let plan_prompt = swarm
        .build_followup_planner_prompt(state, mid, prompt)
        .unwrap_or_else(|| prompt.to_string());
    let planner_is_claude = state
        .agents
        .agents
        .iter()
        .find(|lane| lane.id == planner)
        .is_some_and(|lane| lane.is_claude());
    if planner_is_claude {
        state
            .agents
            .claude_turn_prompt_idx
            .insert(planner.clone(), prompt_msg_idx);
    } else {
        state
            .agents
            .codex_turn_prompt_idx
            .insert(planner.clone(), prompt_msg_idx);
    }
    dispatch_swarm_prompt(
        state,
        vitals,
        codex,
        claude,
        crate::swarm::SwarmDispatch {
            read_only: true,
            agent_id: planner,
            mission_id: mid.to_string(),
            task_role: None,
            prompt: plan_prompt,
        },
    );
    maybe_dispatch_next_queued_codex_turn(state, vitals, codex);
    maybe_dispatch_next_queued_claude_turn(state, vitals, claude);
}

/// A one-turn routing choice. Keep the original draft intact through approval.
pub(crate) fn is_single_command(raw: &str) -> bool {
    raw.trim_start()
        .strip_prefix("@single")
        .is_some_and(|tail| tail.is_empty() || tail.starts_with(char::is_whitespace))
}

pub(crate) fn submit_chat_input_and_dispatch(
    state: &mut AppState,
    vitals: &mut VitalsState,
    codex: Option<&CodexRunner>,
    claude: Option<&ClaudeRunner>,
    swarm: &mut SwarmRuntime,
    shadow: &mut ShadowRuntime,
) -> bool {
    let raw = state.agents.chat_input.clone();
    if matches!(
        state.workspace_access,
        nit_core::state::WorkspaceAccess::Pending { .. }
            | nit_core::state::WorkspaceAccess::ConfirmAuto { .. }
    ) && parse_abort_command(&raw).is_none()
    {
        return false;
    }
    if let Some(handled) = workspace_access::command(state, swarm, &raw) {
        return handled;
    }
    if raw.trim().is_empty() {
        if chat_recipient(state).is_none() && super::followup_mission(state, swarm).is_none() {
            super::choose_chat_recipient(state);
        }
        return false;
    }
    if let Some(handled) = receipts::handle(state, &raw) {
        return handled;
    }
    if let Some(reply) = crate::composer::local_reply(state, &raw) {
        let message = AgentMessage {
            at: timestamp_label(state),
            channel: AgentChannel::Agent,
            agent_id: state.agents.selected_context_agent().map(str::to_owned),
            mission_id: state.agents.selected_context_mission().map(str::to_owned),
            text: reply,
            prompt_msg_idx: None,
            turn: None,
            kind: Some(
                if raw.trim_start().starts_with("/tools") {
                    "nit-tools"
                } else {
                    "nit-skills"
                }
                .into(),
            ),
        };
        chat_history_remember(state, &raw);
        reset_chat_input_and_history_nav(state);
        state.agents.messages.push(message);
        state.agents.console_scroll = CONSOLE_SCROLL_BOTTOM;
        return true;
    }
    // Reject "@shadow" / "@swarm" with no body — the parsers return None
    // for these (so no prefix-strip runs) and `push_chat_message` would
    // otherwise hand the literal `@shadow` / `@swarm` string to the agent
    // as a prompt. The `@all` / `@new` / `@queue` / `@q` prefix-only
    // variants are already neutralised downstream (see push_chat_message
    // and the force_new / legacy_queue branches below) — only these two
    // currently leak.
    if is_meta_prefix_only_command(&raw) {
        reset_chat_input_and_history_nav(state);
        return false;
    }
    // `/abort` and `@abort` short-circuit before any other parsing —
    // they're never a prompt, never a swarm/shadow command, and the
    // operator wants the side-effect (kill in-flight work), not a
    // dispatch. Always clear the input regardless of outcome so the
    // operator doesn't accidentally re-submit the abort string.
    if let Some(scope) = parse_abort_command(&raw) {
        workspace_access::cancel(state);
        let aborted = handle_abort(state, codex, claude, swarm, shadow, scope);
        reset_chat_input_and_history_nav(state);
        return aborted;
    }
    // An unsupported provider mention must not become the body of a
    // request to the currently selected (possibly external) provider.
    if let Some(name) = raw
        .split_whitespace()
        .next()
        .and_then(|s| s.strip_prefix('@'))
    {
        if name.eq_ignore_ascii_case("gemini")
            || name.eq_ignore_ascii_case("local")
            || state.agents.agents_get(name).is_some_and(|lane| {
                matches!(
                    lane.kind,
                    nit_core::AgentLaneKind::Gemini | nit_core::AgentLaneKind::Mock
                )
            })
        {
            state.status = Some(
                "Draft kept. Choose an available Codex or Claude model with @agent MODEL MESSAGE."
                    .into(),
            );
            return false;
        }
    }
    let single = is_single_command(&raw);
    // Never redirect a pinned task draft to another agent or race its writer.
    if single && super::followup_mission(state, swarm).is_some() {
        state.status = Some(
            "Draft kept. Use @task for a swarm follow-up or open a separate agent chat for @single.".into(),
        );
        return false;
    }
    // Multiway cannot run the required local proof. Reject conflicts before
    // an active mission can consume a leading mode token as a follow-up.
    if !single
        && state.agents.multiway_enabled
        && swarm.requires_proof()
        && (parse_multiway_command(&raw).is_some()
            || multiway_dispatch::extract_mode_multiway(&raw).0)
    {
        state.status = Some(
            "Draft kept. Multiway cannot run the required local proof. Use @swarm without mode=multiway.".into(),
        );
        return false;
    }
    let direct_address = raw.split_whitespace().next() == Some("@agent")
        && super::followup_mission(state, swarm).is_none()
        && state
            .agents
            .selected_context_mission()
            .is_none_or(crate::multipane::agent_id::is_pane_chat_mission_id);
    if !direct_address {
        if let Some(result) =
            super::swarm_chat::submit_active_followup(state, swarm, &raw, codex, claude)
        {
            return result;
        }
    }
    // Multiway routing (Phase 6/7), gated behind `NIT_MULTIWAY` (snapshotted into
    // `multiway_enabled` at run start). With the flag off this whole block is
    // skipped and `raw` flows untouched to the existing parsers below — the
    // byte-identical off-path (the FROZEN non-negotiable). Each branch only
    // records an intent on `state.agents`; the run loop owns the `MultiwayRuntime`,
    // so this signature stays frozen for the shared multipane path.
    if state.agents.multiway_enabled && !direct_address && !single {
        // Phase 6a: render the current DAG to an image on demand.
        if multiway_dispatch::parse_multiway_graph_command(&raw) {
            state.agents.pending_multiway_graph = true;
            reset_chat_input_and_history_nav(state);
            return true;
        }
        // Phase 6b: toggle the live search popup.
        if multiway_dispatch::parse_multiway_popup_command(&raw) {
            state.agents.show_multiway_popup = !state.agents.show_multiway_popup;
            reset_chat_input_and_history_nav(state);
            return true;
        }
        // Every Multiway search uses a dedicated Claude runner, regardless
        // of the current chat recipient. Keep the draft if it is excluded.
        if !state.agents.claude_cli_available
            && (parse_multiway_command(&raw).is_some()
                || multiway_dispatch::extract_mode_multiway(&raw).0
                || (state.agents.multiway_default_mode_on
                    && !swarm.requires_proof()
                    && multiway_dispatch::classify(&raw).is_some()))
        {
            state.status = Some("Draft kept. Multiway requires an enabled Claude runner.".into());
            return false;
        }
        if parse_multiway_command(&raw).is_some() {
            state.agents.pending_multiway = Some(nit_core::PendingMultiway {
                source: nit_core::MultiwaySource::Explicit,
                command: raw.clone(),
            });
            // A typed `@multiway` carries its own `mood=`; the roster selector
            // never overrides an explicit choice (Phase 9 precedence).
            state.agents.pending_multiway_mood = None;
            reset_chat_input_and_history_nav(state);
            return true;
        }
        // `mode=multiway` modifier on @shadow / @swarm / @all / bare chat: strip
        // the token, classify the front-end, and hand the cleaned command over.
        let (is_multiway, cleaned) = multiway_dispatch::extract_mode_multiway(&raw);
        if is_multiway {
            if let Some(source) = multiway_dispatch::classify(&cleaned) {
                state.agents.pending_multiway = Some(nit_core::PendingMultiway {
                    source,
                    command: cleaned,
                });
                // An explicit `mode=multiway` selects the backend by token; the
                // selector default mood does not apply.
                state.agents.pending_multiway_mood = None;
                reset_chat_input_and_history_nav(state);
                return true;
            }
        }
        // Phase 9: roster Mode selector. The typed forms above already returned and
        // win, so this fires only when Mode=multiway is selected and the input
        // carries no explicit token — routing the token-less dispatch through the
        // engine with the roster's default mood. `classify` returning `None` (empty
        // or a body-less prefix) falls through to the normal parsers below rather
        // than hijacking them.
        if state.agents.multiway_default_mode_on && !swarm.requires_proof() {
            if let Some(source) = multiway_dispatch::classify(&raw) {
                state.agents.pending_multiway = Some(nit_core::PendingMultiway {
                    source,
                    command: raw.clone(),
                });
                state.agents.pending_multiway_mood = Some(state.agents.multiway_default_mood);
                reset_chat_input_and_history_nav(state);
                return true;
            }
        }
    }
    // `@shadow <prompt>` — explicit opt-in to the single-agent shadow pipeline.
    // Strip the prefix so `push_chat_message` sees just the user's text.
    let shadow_explicit = parse_shadow_command(&raw).is_some();
    let mut swarm_handled = false;
    // When `@shadow` was given explicitly, do NOT also try to interpret the
    // prompt as `@swarm` — the user picked shadows on purpose.
    let cmd = if shadow_explicit || single || direct_address {
        None
    } else {
        parse_swarm_command(&raw)
            .map(|mut cmd| {
                if cmd.template.is_none() {
                    cmd.template = Some(state.agents.swarm_default_template.clone());
                }
                cmd.mission_kind =
                    effective_swarm_mission_kind(state, cmd.prompt.as_str(), cmd.mission_kind);
                cmd
            })
            .or_else(|| {
                chat_recipient(state)
                    .filter(|id| !is_agent_busy(state, id))
                    .and_then(|_| detect_implicit_swarm_command(state, &raw))
            })
            .map(|cmd| (cmd, SwarmLaunch::Requested))
            .or_else(|| {
                let selected = chat_recipient(state)?;
                if shadow.has_run_for(selected)
                    || !recipient::runner_available(state, selected, codex, claude)
                {
                    return None;
                }
                auto_swarm::infer(state, &raw, swarm.requires_proof())
            })
    };
    if let Some((cmd, launch)) = cmd {
        if chat_recipient(state)
            .is_some_and(|id| recipient::runner_available(state, id, codex, claude))
            && workspace_access::ask(state, swarm, &cmd.prompt)
        {
            return false;
        }
        swarm_handled =
            try_dispatch_swarm_command(state, vitals, codex, claude, swarm, cmd, launch, &raw);
        if !swarm_handled
            && (raw.split_whitespace().next() == Some("@swarm")
                || state.agents.chat_needs_recipient)
        {
            return false;
        }
    }

    if !swarm_handled {
        let prefix_isolated = |prefix: &str| -> bool {
            raw.starts_with(prefix)
                && (raw.len() == prefix.len()
                    || raw[prefix.len()..].starts_with(char::is_whitespace))
        };
        // @new: spawn a clone with fresh context when the agent family is busy.
        let force_new = prefix_isolated("@new");
        // @q / @queue: legacy alias — now the same as the default (queue to base).
        let legacy_queue = prefix_isolated("@queue") || prefix_isolated("@q");

        let mission_id = state.agents.selected_context_mission().map(str::to_owned);
        // Task follow-ups and new missions were routed above. A direct turn
        // (e.g. @all, @new or @shadow) would run outside the task graph and
        // could still be writing when the local proof finishes.
        if swarm.requires_proof()
            && mission_id
                .as_deref()
                .is_some_and(|mid| swarm.is_active_mission(mid))
        {
            state.status = Some(
                "Draft kept. Direct turns are disabled during a proof-gated mission. Send a task follow-up during execution or start another @swarm.".into(),
            );
            return false;
        }
        let reopen = mission_id
            .as_deref()
            .filter(|mid| !single && swarm.mission_is_complete(mid));
        // Reopening while a direct reply is pending could let the planner's
        // direct answer become the next plan, or a writer's answer finish a task.
        if reopen.is_some_and(|mid| mission_has_pending_turn(state, mid)) {
            state.status = Some(
                "Draft kept. Wait for the direct reply before restarting the swarm, or use @single to follow up.".into(),
            );
            return false;
        }
        let team = reopen.and_then(|mid| swarm.session_config(mid).map(|config| (mid, config)));
        if team.as_ref().is_some_and(|(_, team)| {
            !recipient::runner_available(state, &team.planner_agent_id, codex, claude)
        }) {
            state.status = Some("Draft kept. The mission planner is unavailable.".into());
            return false;
        }
        let completed_team = team.is_some();
        let mut selected_agent = chat_recipient(state).map(str::to_owned);
        let mut body = raw.as_str();
        if direct_address {
            let tail = raw.trim_start()["@agent".len()..].trim_start();
            let Some((id, message)) = tail
                .split_once(char::is_whitespace)
                .filter(|(_, body)| !body.trim().is_empty())
            else {
                state.status = Some("Use @agent MODEL MESSAGE.".into());
                return false;
            };
            let pane = state
                .multipane
                .as_ref()
                .and_then(|mp| mp.panes.get(mp.focused));
            if state.multipane.is_some() && pane.is_none() {
                state.status = Some("Draft kept. Open the pane for the addressed agent.".into());
                return false;
            }
            if state.agents.agents_get(id).is_some_and(|lane| {
                !direct_recipient_available(state, lane, pane, mission_id.as_deref())
            }) {
                state.status = Some("Draft kept. Choose an available agent in this chat.".into());
                return false;
            }
            selected_agent = Some(id.to_owned());
            body = message.trim_start();
        } else if single || force_new || legacy_queue || shadow_explicit {
            body = raw
                .trim_start()
                .split_once(char::is_whitespace)
                .map_or("", |(_, tail)| tail.trim_start());
        }
        // A second address inside a direct message is literal prompt text.
        let (channel, text) = if direct_address || single {
            (AgentChannel::Agent, body.to_owned())
        } else {
            parse_chat_input_channel(body)
        };
        if text.trim().is_empty() {
            return false;
        }
        let targets = if channel == AgentChannel::Broadcast {
            broadcast_target_agents(state, mission_id.as_deref())
        } else {
            selected_agent.iter().cloned().collect()
        };
        let targets: Vec<_> = targets
            .into_iter()
            .filter(|id| recipient::runner_available(state, id, codex, claude))
            .collect();
        if !completed_team && targets.is_empty() {
            super::choose_chat_recipient(state);
            if direct_address {
                state.status = Some(format!(
                    "Draft kept. Choose an available Codex or Claude model or edit @agent {}.",
                    selected_agent.as_deref().unwrap_or_default()
                ));
            }
            return false;
        }
        if workspace_access::ask(state, swarm, &text) {
            return false;
        }
        if direct_address {
            state.agents.selected_agent = selected_agent.clone();
        }
        if !completed_team && swarm.requires_proof() && auto_swarm::may_request_edits(&text) {
            crate::swarm::push_system_alert(
                state,
                mission_id.as_deref(),
                "This chat runs without the proof gate. Use @swarm to require a proof.".into(),
            );
        }
        if !completed_team
            && !force_new
            && !shadow_explicit
            && matches!(channel, AgentChannel::Agent)
        {
            if let Some(agent) = selected_agent
                .as_deref()
                .filter(|id| is_agent_busy(state, id))
            {
                return super::live_followup::submit(
                    state,
                    vitals,
                    codex,
                    claude,
                    &mut swarm.chat_steers,
                    agent,
                    mission_id.as_deref(),
                    &text,
                    &raw,
                    legacy_queue,
                );
            }
        }
        let prompt = text;
        let prompt_msg_idx = state.agents.messages.len();
        if let Some((mid, config)) = team {
            record_chat_message(state, channel, &prompt, &raw);
            dispatch_swarm_followup(
                state,
                vitals,
                codex,
                claude,
                swarm,
                mid,
                config,
                &prompt,
                prompt_msg_idx,
            );
        }
        // Both shadow review and intake can add provider calls. An explicit
        // single-agent turn must reach only the selected model.
        let pipeline_eligible = !single
            && !direct_address
            && !completed_team
            && !force_new
            && !legacy_queue
            && matches!(channel, AgentChannel::Agent);
        let shadow_requested =
            pipeline_eligible && (shadow_explicit || should_auto_enable_shadows(&prompt));
        let shadow_handled = shadow_requested
            && try_dispatch_shadow_pipeline(
                state,
                vitals,
                codex,
                claude,
                shadow,
                &selected_agent,
                &prompt,
                &mission_id,
                prompt_msg_idx,
            );

        // Intake gate: when enabled, an LLM-based classifier runs
        // before the real dispatch and may append a FILE CHECKLIST.
        // The deferred dispatch resumes via
        // `event_drain::drain_intake_outcome` on the intake turn's
        // `TurnCompleted` / `TurnFailed`.
        let intake_handled = pipeline_eligible
            && !shadow_handled
            && selected_agent.is_some()
            && try_dispatch_intake(
                state,
                vitals,
                codex,
                claude,
                selected_agent.as_deref(),
                &prompt,
                &mission_id,
                prompt_msg_idx,
                channel,
                force_new,
            );

        let targets = if completed_team || shadow_handled || intake_handled {
            Vec::new()
        } else {
            targets
        };
        // An idle @new reuses the lane. Give it a distinct synthetic chat
        // so replies to older artifacts still resume their original thread.
        // A busy family already dispatches @new to a separate clone.
        let next_chat = state
            .multipane
            .as_ref()
            .and_then(|mp| mp.panes.get(mp.focused))
            .filter(|p| {
                force_new
                    && !completed_team
                    && Some(&p.chat_mission_id) == mission_id.as_ref()
                    && !targets.is_empty()
                    && targets.iter().all(|id| !is_agent_family_busy(state, id))
            })
            .map(crate::multipane::agent_id::next_chat_id);
        let dispatch_mission = next_chat.clone().or(mission_id);
        dispatch_to_selected_targets(
            state,
            vitals,
            codex,
            claude,
            targets,
            &prompt,
            &dispatch_mission,
            prompt_msg_idx,
            force_new,
        );
        if !completed_team {
            if !shadow_handled && !intake_handled && !recipient::accepted(state, prompt_msg_idx) {
                state.status =
                    Some("Draft kept. The selected agent did not accept this turn.".into());
                return false;
            }
            if let Some(next) = next_chat {
                if let Some(pane) = state
                    .multipane
                    .as_mut()
                    .and_then(|mp| mp.panes.get_mut(mp.focused))
                {
                    crate::multipane::agent_id::advance_chat(pane, next.clone());
                    state.agents.selected_mission = Some(next);
                }
            }
            record_chat_message(state, channel, &prompt, &raw);
        }
        chat_history_remember(state, &raw);
        state.agents.chat_needs_recipient = false;
    }
    state.agents.chat_input_scroll = usize::MAX;
    true
}

pub(crate) fn chat_history_remember(state: &mut AppState, raw: &str) {
    super::chat_history_reset_nav(state);
    if raw.trim().is_empty() {
        return;
    }
    if state
        .agents
        .chat_prompt_history
        .last()
        .is_some_and(|prev| prev == raw)
    {
        return;
    }
    state.agents.chat_prompt_history.push(raw.to_string());
    if state.agents.chat_prompt_history.len() > CHAT_PROMPT_HISTORY_MAX {
        let excess = state.agents.chat_prompt_history.len() - CHAT_PROMPT_HISTORY_MAX;
        state.agents.chat_prompt_history.drain(0..excess);
    }
}

// Append a per-file refactor checklist when the operator's prompt names a
// directory the agent should sweep. Chat-dispatch gating moved to the
// intake agent (`crates/nit-tui/src/intake.rs`); the helper is retained
// as a `pub(crate)` API for swarm prompt builders that may need to
// stitch a checklist onto a downstream task without round-tripping
// through the LLM. Returns the prompt unchanged when no scope files
// resolve, so callers don't need a separate gate.
#[allow(dead_code)]
pub(crate) fn augment_with_module_file_checklist(cwd: &std::path::Path, prompt: String) -> String {
    let scope = crate::swarm::enumerate_scope_files(cwd, &prompt);
    if scope.is_empty() {
        return prompt;
    }
    let mut out = prompt;
    out.push_str("\n\n## FILE CHECKLIST (non-negotiable)\n");
    out.push_str("\"Refactor module\" = refactor EVERY file below. No exceptions, no skipping.\n");
    out.push_str(
        "Process this checklist in order. Open each file, read it, refactor it, then move to the next.\n",
    );
    out.push_str("Even if a file looks clean, improve naming, docs, structure, or consistency.\n");
    out.push_str(
        "COMMENTS: Trim doc comments that restate the type/function name, \
         echo visible type signatures, or describe obvious behavior (e.g. \
         \"/// Returns the value\" on fn value()). Keep comments that explain \
         WHY something is done, document non-obvious constraints, safety \
         invariants, or algorithmic choices. A comment worth keeping tells \
         the reader something the code alone cannot.\n",
    );
    out.push_str("Your task is NOT complete until every file has been modified.\n\n");
    for (i, path) in scope.iter().enumerate() {
        out.push_str(&format!("{}. {path}\n", i + 1));
    }
    out.push_str("\nAfter finishing, list every file and what you changed in each.\n");
    out
}

pub(crate) fn chat_input_byte_index(input: &str, char_idx: usize) -> usize {
    if char_idx == 0 {
        return 0;
    }
    input
        .char_indices()
        .nth(char_idx)
        .map(|(idx, _)| idx)
        .unwrap_or(input.len())
}

pub(crate) fn broadcast_target_agents(state: &AppState, mission_id: Option<&str>) -> Vec<String> {
    if let Some(mission_id) = mission_id {
        if let Some(mission) = state.agents.missions.iter().find(|m| m.id == mission_id) {
            let mut targets = Vec::new();
            for agent_id in mission.assigned_agents.iter() {
                if targets.iter().any(|id| id == agent_id) {
                    continue;
                }
                // Skip @new chat clones — they should not receive @all broadcasts.
                if is_chat_clone_agent_id(agent_id) {
                    continue;
                }
                let is_dispatchable = state
                    .agents
                    .agents
                    .iter()
                    .find(|agent| agent.id == *agent_id)
                    .is_some_and(|agent| agent.is_codex() || agent.is_claude());
                if is_dispatchable {
                    targets.push(agent_id.clone());
                }
            }
            if !targets.is_empty() {
                return targets;
            }
        }
    }

    // In multipane mode the fallback must NOT cross pane boundaries:
    // restrict to lanes whose id encodes the focused pane index. Without
    // this filter, `@all` from pane 0 fans out to every pane's lanes.
    let focused_pane = state.multipane.as_ref().map(|mp| mp.focused);
    state
        .agents
        .agents
        .iter()
        .filter(|agent| {
            if !(agent.is_codex() || agent.is_claude()) || is_chat_clone_agent_id(&agent.id) {
                return false;
            }
            match focused_pane {
                Some(idx) => crate::multipane::agent_id::pane_owns_agent(&agent.id, idx),
                None => true,
            }
        })
        .map(|agent| agent.id.clone())
        .collect()
}

pub(crate) fn parse_chat_input_channel(raw: &str) -> (AgentChannel, String) {
    if let Some(after) = raw.strip_prefix("@all") {
        if after.is_empty() || after.starts_with(char::is_whitespace) {
            return (AgentChannel::Broadcast, after.trim_start().to_string());
        }
    }
    (AgentChannel::Agent, raw.to_string())
}

pub(crate) fn push_chat_message(state: &mut AppState) -> Option<(AgentChannel, String)> {
    let raw = state.agents.chat_input.clone();
    if raw.trim().is_empty() {
        return None;
    }
    let (channel, text) = parse_chat_input_channel(&raw);
    if text.trim().is_empty() {
        return None;
    }

    record_chat_message(state, channel, &text, &raw);
    Some((channel, text))
}

pub(super) fn record_chat_message(
    state: &mut AppState,
    channel: AgentChannel,
    text: &str,
    raw: &str,
) {
    let message = AgentMessage {
        at: timestamp_label(state),
        channel,
        agent_id: None,
        mission_id: state
            .agents
            .selected_context_mission()
            .map(ToString::to_string),
        text: text.to_owned(),
        prompt_msg_idx: None,
        turn: None,
        kind: None,
    };
    if let Some(mission_id) = message.mission_id.as_deref() {
        mark_mission_provenance_dirty(state, mission_id);
        let delta = estimate_codex_context_tokens(text);
        let entry = state
            .agents
            .codex_estimated_tokens_used_by_mission
            .entry(mission_id.to_string())
            .or_insert(0);
        *entry = entry.saturating_add(delta);
    } else if let Some(agent_id) = state.agents.selected_context_agent().map(str::to_string) {
        mark_ad_hoc_provenance_dirty(state, &agent_id);
    }
    state.agents.messages.push(message);
    state.agents.swarm_draft_target = None;
    state.agents.diag_events.push(AgentDiagnosticEvent {
        severity: AgentAlertSeverity::Info,
        source: "thread".into(),
        message: format!("sent message: {raw}"),
        at: timestamp_label(state),
    });
    state.agents.console_scroll = CONSOLE_SCROLL_BOTTOM;
    state.agents.chat_input.clear();
    state.agents.chat_input_cursor = 0;
    state.agents.chat_input_scroll = usize::MAX;
    state.agents.chat_input_selection_anchor = None;
}

pub(super) fn slice_by_char(input: &str, start: usize, end: usize) -> String {
    if start >= end {
        return String::new();
    }
    let mut start_byte = None;
    let mut end_byte = None;
    for (count, (idx, _)) in input.char_indices().enumerate() {
        if count == start {
            start_byte = Some(idx);
        }
        if count == end {
            end_byte = Some(idx);
            break;
        }
    }
    let start_byte = start_byte.unwrap_or(input.len());
    let end_byte = end_byte.unwrap_or(input.len());
    input[start_byte..end_byte].to_string()
}

fn detect_swarm_template_from_prompt(raw: &str) -> Option<String> {
    for line in raw.lines() {
        let trimmed = line
            .trim()
            .trim_start_matches(['-', '*', '\u{2022}'])
            .trim_start();
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        let Some(rest) = lower.strip_prefix("template:") else {
            continue;
        };
        let value = rest.trim();
        if value.is_empty() {
            continue;
        }
        let value = value
            .trim_matches(|ch: char| matches!(ch, '`' | '"' | '\''))
            .trim();
        let token = value
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .trim_matches(|ch: char| matches!(ch, ',' | '.' | ';' | ')'));
        let canonical =
            if token.eq_ignore_ascii_case("parallel") || token.eq_ignore_ascii_case("v1") {
                Some("parallel")
            } else if token.eq_ignore_ascii_case("bulk") || token.eq_ignore_ascii_case("bo") {
                Some("bulk")
            } else if token.eq_ignore_ascii_case("lab")
                || token.eq_ignore_ascii_case("default")
                || token.eq_ignore_ascii_case("v2")
            {
                Some("lab")
            } else {
                None
            };
        if let Some(canonical) = canonical {
            return Some(canonical.to_string());
        }
    }
    None
}

fn effective_swarm_mission_kind(
    state: &AppState,
    raw: &str,
    current: Option<SwarmMissionKind>,
) -> Option<SwarmMissionKind> {
    current
        .or_else(|| explicit_swarm_mission_kind_from_prompt(raw))
        .or_else(|| parse_swarm_mission_kind(Some(state.agents.swarm_default_mission.as_str())))
        .or_else(|| detect_swarm_mission_kind_from_prompt(raw))
}

fn detect_implicit_swarm_command(state: &AppState, raw: &str) -> Option<SwarmCommand> {
    if raw.trim().is_empty() {
        return None;
    }
    // Avoid hijacking explicit `@all`/`@swarm`/etc. prefixes.
    if raw.trim_start().starts_with('@') {
        return None;
    }

    let template = detect_swarm_template_from_prompt(raw)
        .or_else(|| {
            let upper = raw.to_ascii_uppercase();
            if upper.contains("SWARM PLANNER") || upper.contains("SWARM SYNTHESIZER") {
                Some(state.agents.swarm_default_template.clone())
            } else {
                None
            }
        })
        .or_else(|| {
            // Operator-selected template in the roster: treat the next prompt as a swarm launch.
            if matches!(
                state.agents.swarm_default_template.as_str(),
                "bulk" | "parallel"
            ) && state
                .agents
                .agents
                .iter()
                .filter(|lane| lane.is_codex())
                .count()
                >= 2
            {
                Some(state.agents.swarm_default_template.clone())
            } else {
                None
            }
        })?;

    let size = if state.agents.codex_max_parallel_turns
        != CodexRunnerConfig::default().max_parallel_turns
    {
        SwarmSize::Count(state.agents.codex_max_parallel_turns)
    } else {
        SwarmSize::Default
    };
    Some(SwarmCommand {
        size,
        template: Some(template),
        mission_kind: effective_swarm_mission_kind(state, raw, None),
        prompt: raw.to_string(),
        prompt_budgets: std::collections::HashMap::new(),
    })
}

pub(super) fn mark_ad_hoc_provenance_dirty(state: &mut AppState, agent_id: &str) {
    if state
        .agents
        .pending_provenance_agent_ids
        .iter()
        .all(|id| id != agent_id)
    {
        state
            .agents
            .pending_provenance_agent_ids
            .push(agent_id.to_string());
    }
}
