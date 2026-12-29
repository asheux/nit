use super::*;
use crate::{buffer::Buffer, io, prompt::Prompt};

/// True if `tokens` decodes to one of the recognised "help" forms:
/// `help`, `commands`, `?`, or any combination separated by `-` / `/` / `|`
/// (and their unicode dash variants).
fn is_help_command_tokens(tokens: &[&str]) -> bool {
    if tokens.is_empty() {
        return false;
    }
    let mut saw_keyword = false;
    let mut saw_question = false;
    for token in tokens {
        match *token {
            "help" | "commands" => saw_keyword = true,
            "?" => saw_question = true,
            "-" | "/" | "|" | "–" | "—" => {}
            _ => return false,
        }
    }
    saw_keyword || saw_question
}

/// `:q` semantics, launch-mode-aware. Returns `true` when the caller
/// should exit the app, `false` when control stays in the editor
/// (either a confirmation prompt was raised or a buffer was closed in
/// place).
///
/// - **File-launch (`nit foo.rs`)**: quit immediately when clean; raise
///   `ConfirmQuit` when any buffer is dirty.
/// - **Directory-launch (`nit src/`)**: behaviour depends on whether
///   the active buffer represents an actual file. If it does, close
///   that buffer (confirming first if dirty). If the active buffer is
///   *untitled* — which is the state right after closing the last
///   file, and the default state of NITTree-only sessions — there's
///   nothing meaningful to close, so `:q` quits the app (with the same
///   dirty-check across all buffers as the file-launch path).
///
/// Diverges from `Action::Quit` (Ctrl-Q), which always quits the app
/// regardless of launch mode — Ctrl-Q is the global "exit nit"
/// shortcut and shouldn't surprise users by hiding the only file
/// instead of exiting.
pub(super) fn quit_or_close_buffer(state: &mut AppState) -> bool {
    if state.launched_with_file_path {
        return if state.has_unsaved_editor_buffers() {
            state.prompt = Some(Prompt::ConfirmQuit);
            false
        } else {
            true
        };
    }

    // Directory-launch path.
    let active_is_untitled = state.editor_buffer().path().is_none();
    if active_is_untitled {
        // No file to close → user is asking to exit nit. Honour the
        // dirty-buffer guard so unsaved work in OTHER buffers isn't
        // silently discarded.
        if state.has_unsaved_editor_buffers() {
            state.prompt = Some(Prompt::ConfirmQuit);
            false
        } else {
            true
        }
    } else if state.editor_buffer().is_dirty() {
        state.prompt = Some(Prompt::ConfirmCloseBuffer);
        false
    } else {
        close_active_editor_buffer(state);
        false
    }
}

/// A focused Scratchpad owns its save. Other non-editing panes keep
/// the global editor shortcut. Never fall back if the notes write fails.
pub(super) fn save_active_buffer(state: &mut AppState) -> bool {
    let notes = state.notes_focused();
    let id = if notes {
        state.notes_buffer_id
    } else {
        state.active_editor_buffer_id
    };
    let buf = &mut state.buffers[id];
    if state
        .file_tree
        .pending_rename
        .as_ref()
        .is_some_and(|rename| rename.documents.contains_key(&buf.document_id()))
    {
        state.status = Some("Save blocked during rename. Retry when it finishes".into());
        return false;
    }
    let Some(path) = buf.path().cloned() else {
        state.status = Some(if notes {
            "No path to save Scratchpad".into()
        } else {
            "No path to save".into()
        });
        return false;
    };
    if let Err(e) = io::save_buffer(buf) {
        state.status = Some(format!("Save failed: {e}"));
        return false;
    }
    buf.mark_clean();
    if notes {
        state.status = Some("Scratchpad saved".into());
    } else {
        state.status = Some("Saved".into());
        state.genome_save_eval_pending = Some(path);
    }
    true
}

/// Close the active editor buffer, vim-`:bd`-style. If another non-notes
/// buffer is still open, switch to the highest-indexed one (= the most
/// recently added) and remove the closed buffer from the vec. If the
/// active buffer was the only file open, replace it with an untitled
/// blank and pop open NITTree so the user has a place to land — that's
/// the "nothing in the buffers → NITTree" fallback.
///
/// Never removes the notes buffer; only buffers other than
/// `state.notes_buffer_id` are eligible to be active or to be closed.
///
/// Exposed `pub(super)` so `action_apply::ConfirmCloseBufferYes` can
/// share this exact implementation — keeps `:q` and `:wq`'s
/// directory-launch close behaviour byte-identical.
pub(super) fn close_active_editor_buffer(state: &mut AppState) {
    let active = state.active_editor_buffer_id;
    let notes = state.notes_buffer_id;

    // Defensive: `:wq` should only fire on the editor pane, but if the
    // active id ever points at notes, do nothing rather than nuke notes.
    if active == notes {
        return;
    }

    // Highest-indexed non-notes, non-active buffer = "last buffer".
    // None when the active buffer is the only editor buffer open.
    let next_active = (0..state.buffers.len())
        .rev()
        .find(|&i| i != active && i != notes);

    match next_active {
        Some(idx) => {
            // Remove the active slot; trailing indices shift down by 1.
            state.jumplist.remove_buffer(active);
            state.buffers.remove(active);
            if state.notes_buffer_id > active {
                state.notes_buffer_id -= 1;
            }
            let new_active = if idx > active { idx - 1 } else { idx };
            let label = state.buffers[new_active]
                .path()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "untitled".into());
            state.status = Some(format!("Buffer closed; switched to {label}"));
            state.activate_cached_editor(new_active);
        }
        None => {
            // No fallback buffer — replace the just-closed slot with an
            // untitled blank (so `active_editor_buffer_id` stays valid)
            // and open NITTree so the user has somewhere to go.
            state.jumplist.clear();
            state.buffers[active] = Buffer::empty("untitled", None);
            state.file_tree.root = state.workspace_root.clone();
            state.file_tree.open = true;
            state.focus_file_tree();
            state.mode = Mode::Normal;
            state.status = Some("Buffer closed; NITTree opened".into());
        }
    }
}

fn open_file_at_path(state: &mut AppState, raw_path: &str) {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        state.status = Some("Usage: :e <path>".into());
        return;
    }
    let path = std::path::PathBuf::from(trimmed);
    let absolute = if path.is_absolute() {
        path
    } else {
        state.workspace_root.join(path)
    };

    open_editor_file(state, absolute);
}

/// All entry points share buffer identity, disk refresh and jump history.
pub(super) fn open_editor_file(state: &mut AppState, absolute: PathBuf) {
    // Keep a stable path when `:e sub/../file` is the first open and sub
    // later disappears. Resolve through the filesystem, including symlinks.
    let absolute = if absolute
        .components()
        .any(|part| part == std::path::Component::ParentDir)
    {
        absolute.canonicalize().unwrap_or(absolute)
    } else {
        absolute
    };
    if state
        .file_tree
        .pending_rename
        .as_ref()
        .is_some_and(|rename| {
            absolute.starts_with(&rename.from) || absolute.starts_with(&rename.to)
        })
    {
        state.status = Some("NITTree: rename in progress. Retry when it finishes".into());
        return;
    }
    let pre_open = state.current_jump_entry();
    if let Some(buffer_id) = state.find_editor_buffer_by_path(&absolute) {
        if buffer_id != state.active_editor_buffer_id {
            state.jumplist.push(pre_open);
        }
        state.status = Some(format!("Opened {}", absolute.display()));
        state.activate_cached_editor(buffer_id);
        return;
    }
    match io::load_to_string(&absolute) {
        Ok(content) => {
            let name = absolute
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "untitled".into());
            let buf = Buffer::from_str(name, &content, Some(absolute.clone()));
            // Preserve clean files for Ctrl-O. Only an initial untitled
            // buffer may be replaced in place.
            let active_is_initial_blank =
                state.editor_buffer().path().is_none() && !state.editor_buffer().is_dirty();
            state.jumplist.push(pre_open);
            if active_is_initial_blank {
                state.buffers[state.active_editor_buffer_id] = buf;
            } else {
                state.buffers.push(buf);
                state.active_editor_buffer_id = state.buffers.len() - 1;
            }
            state.select_station_center(crate::StationCenterTab::Editor);
            state.mode = Mode::Normal;
            state.status = Some(format!("Opened {}", absolute.display()));
        }
        Err(err) => {
            state.status = Some(format!("Open failed: {err}"));
        }
    }
}

/// Extract the argument to a single-keyword command (e.g. `:e foo/bar`)
/// from the raw trimmed input. Returns the slice after the first
/// whitespace, with surrounding whitespace stripped. `None` when the
/// command had no argument. Case-preserving — necessary for filesystems
/// where `Foo.RS` and `foo.rs` are distinct files.
fn extract_command_arg<'a>(trimmed: &'a str, keyword: &str) -> Option<&'a str> {
    let without_colon = trimmed.trim_start_matches(':');
    let rest = without_colon
        .strip_prefix(keyword)
        .filter(|r| r.starts_with(char::is_whitespace) || r.is_empty())?;
    let arg = rest.trim();
    (!arg.is_empty()).then_some(arg)
}

pub(super) fn handle_command_line(state: &mut AppState, input: &str) -> bool {
    let trimmed = input.trim();
    let cmd = trimmed.trim_start_matches(':').trim().to_lowercase();
    if cmd.is_empty() {
        return false;
    }
    let normalized = cmd
        .split_whitespace()
        .map(|token| token.trim_matches(':'))
        .filter(|token| !token.is_empty())
        .collect::<Vec<_>>();
    let tokens: Vec<&str> = normalized;
    if trimmed.trim_start_matches(':').split_whitespace().next() == Some("prove") {
        let panel = &mut state.verification;
        panel.session_request = None;
        // The command uses workspace-relative names. No shell, expansion or
        // implicit selection of a harness from the project.
        let mut paths = trimmed
            .trim_start_matches(':')
            .split_whitespace()
            .skip(1)
            .map(PathBuf::from);
        let harness = paths.next();
        let sources: Vec<_> = paths.take(129).collect();
        if !panel.enabled || state.multipane.is_some() || panel.harness.is_some() {
            state.status = Some(
                "A session proof needs the single-pane editor without an existing proof".into(),
            );
        } else if let Some(harness) =
            harness.filter(|_| !sources.is_empty() && sources.len() <= 128)
        {
            if std::iter::once(&harness).chain(&sources).any(|p| {
                p.components().any(|c| {
                    !matches!(
                        c,
                        std::path::Component::Normal(_) | std::path::Component::CurDir
                    )
                }) || !p
                    .to_string_lossy()
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"_./-".contains(&c))
            }) {
                state.status =
                    Some("Use simple workspace-relative proof paths without spaces or ..".into());
                return false;
            }
            panel.session_request = Some(crate::verification::ProofRequest {
                harness,
                sources,
                snapshot: None,
                shown: None,
                confirmed: false,
                scroll: 0,
            });
            action_apply::set_monitor_view(state, GateMonitorSubView::Verification);
            state.focus = PaneId::GateMonitor;
            state.status = Some("Review the proof inputs in Verification".into());
        } else {
            state.status = Some("Usage · :prove harness.c src/game.c src/game.h".into());
        }
        return false;
    }
    let monitor = match tokens.as_slice() {
        ["verification"] => Some(GateMonitorSubView::Verification),
        ["skills"] => Some(GateMonitorSubView::Skills),
        ["quality"] | ["quality", "stats"] => Some(GateMonitorSubView::Stats),
        ["quality", "files"] => Some(GateMonitorSubView::FileScores),
        ["quality", "live"] => Some(GateMonitorSubView::Live),
        _ => None,
    };
    if let Some(target) = monitor {
        action_apply::set_monitor_view(state, target);
        state.focus = PaneId::GateMonitor;
        return false;
    }
    if is_help_command_tokens(&tokens) {
        state.show_help = true;
        state.help_scroll = 0;
        state.status = Some("Help opened".into());
        return false;
    }
    // Vim `:<N>` jump-to-line. Bare-number command, no other tokens.
    if tokens.len() == 1 {
        if let Ok(line) = tokens[0].parse::<usize>() {
            let origin = state.current_jump_entry();
            if let Some(buf) = state.focused_buffer_mut() {
                buf.go_to_line(line);
                buf.ensure_visible();
            }
            if state.current_jump_entry() != origin {
                state.jumplist.push(origin);
            }
            state.status = Some(format!("Line {line}"));
            return false;
        }
    }
    match tokens.as_slice() {
        ["set", "wrap" | "nowrap"] => {
            let enabled = tokens[1] == "wrap";
            state.settings.editor.soft_wrap = enabled;
            state.status = Some(if enabled {
                "Editor wrapping on".into()
            } else {
                "Editor wrapping off".into()
            });
            false
        }
        ["set", "mdstyle" | "nomdstyle"] => {
            let enabled = tokens[1] == "mdstyle";
            state.settings.editor.markdown_style = enabled;
            state.status = Some(if enabled {
                "Markdown styling on".into()
            } else {
                "Markdown styling off".into()
            });
            false
        }
        ["changes"] => {
            state.change_review.refresh = true;
            state.focus = PaneId::Changes;
            state.status = Some("Git review".into());
            false
        }
        ["substrate"] | ["sub"] | ["sig"] | ["signals"] => {
            state.show_substrate_overlay = true;
            state.substrate_overlay_tab = SubstrateOverlayTab::Signals;
            state.substrate_overlay_scroll = 0;
            false
        }
        ["claims"] => {
            state.show_substrate_overlay = true;
            state.substrate_overlay_tab = SubstrateOverlayTab::Claims;
            state.substrate_overlay_scroll = 0;
            false
        }
        ["assumptions"] | ["asm"] => {
            state.show_substrate_overlay = true;
            state.substrate_overlay_tab = SubstrateOverlayTab::Assumptions;
            state.substrate_overlay_scroll = 0;
            false
        }
        ["q"] | ["quit"] | ["exit"] => quit_or_close_buffer(state),
        ["w"] | ["write"] => {
            save_active_buffer(state);
            false
        }
        ["e"] | ["edit"] => {
            state.status = Some("Usage: :e <path>".into());
            false
        }
        _ if tokens.first() == Some(&"e") || tokens.first() == Some(&"edit") => {
            // Re-extract the path from the case-preserving `trimmed`
            // string (tokens are lowercased; filesystems are not).
            let keyword = tokens[0];
            if let Some(arg) = extract_command_arg(trimmed, keyword) {
                open_file_at_path(state, arg);
            } else {
                state.status = Some("Usage: :e <path>".into());
            }
            false
        }
        ["wq"] | ["x"] => {
            if !save_active_buffer(state) || state.notes_focused() {
                // A note save must never close an unrelated editor buffer.
                return false;
            }
            if state.launched_with_file_path {
                quit_or_close_buffer(state)
            } else {
                // `nit` / `nit src/` style launch — close the buffer in
                // place, stay in the editor pane on an untitled buffer.
                // Explicitly NOT jumping to NITTree or another buffer.
                close_active_editor_buffer(state);
                false
            }
        }
        ["tree"] | ["nittree"] | ["explore"] => {
            state.toggle_file_tree();
            state.status = Some(
                if state.tree_focused() {
                    "NITTree focused"
                } else if state.station_chat_center() {
                    "Center focused"
                } else {
                    "NITTree closed"
                }
                .into(),
            );
            false
        }
        ["chat"] if state.station_chat_center() => {
            state.select_station_center(crate::StationCenterTab::Chat);
            false
        }
        ["editor"] if state.station_chat_center() => {
            state.select_station_center(crate::StationCenterTab::Editor);
            false
        }
        ["find"] | ["ff"] => {
            state
                .fuzzy_search
                .open(SearchMode::Files, state.workspace_root.clone());
            state.status = Some("Search: files".into());
            false
        }
        ["grep"] | ["rg"] | ["search"] => {
            state
                .fuzzy_search
                .open(SearchMode::Content, state.workspace_root.clone());
            state.status = Some("Search: content".into());
            false
        }
        ["close"] => {
            if state.fuzzy_search.open {
                state.fuzzy_search.close();
                state.status = Some("Search closed".into());
            }
            false
        }
        other => {
            state.status = Some(format!("Unknown command: {}", other.join(" ")));
            false
        }
    }
}
