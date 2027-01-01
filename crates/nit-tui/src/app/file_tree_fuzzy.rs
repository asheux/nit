#![allow(clippy::too_many_arguments)]
use std::path::{Path, PathBuf};

use arboard::Clipboard;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use nit_core::state::file_tree::{FileTreePrompt, FileTreePromptKind, PendingRename};
use nit_core::{actions::Action, AppState, FileTreeKind, Mode, PaneId, SearchMode, YankKind};

use crate::{
    file_tree,
    file_tree_runner::{FileTreeCommand, FileTreeMutation, FileTreeRunner},
    file_watcher::FileWatcher,
    fuzzy_preview_runner::PreviewEvent,
    fuzzy_search_runner::{ContentEvent, FuzzyEvent, IndexEvent},
    widgets::file_tree_view,
};

use super::*;

pub(super) fn file_tree_tick(state: &mut AppState, runner: &FileTreeRunner) -> bool {
    if !state.file_tree.open && !state.station_chat_center() {
        let tree = &mut state.file_tree;
        if tree.listings_scheduled {
            tree.listings_scheduled = false;
            tree.watch_generation = tree.watch_generation.wrapping_add(1);
            tree.loading_dirs.clear();
            runner.send(FileTreeCommand::Watch {
                generation: tree.watch_generation,
                dirs: Vec::new(),
                requested: Vec::new(),
                show_hidden: tree.show_hidden,
                show_ignored: tree.show_ignored,
            });
        }
        return false;
    }
    if dispatch_submitted_prompt(state, runner) {
        return true;
    }

    if state.file_tree.listings_scheduled {
        return false;
    }
    state.file_tree.listings_scheduled = true;
    let dirs = file_tree::needed_dirs(state);
    let tree = &mut state.file_tree;
    let mut requested = Vec::new();
    for dir in &dirs {
        if !tree.cache.contains_key(dir) && tree.loading_dirs.insert(dir.clone()) {
            requested.push(dir.clone());
        }
    }
    let redraw = !requested.is_empty() || tree.rows.is_empty();
    runner.send(FileTreeCommand::Watch {
        generation: tree.watch_generation,
        dirs,
        requested,
        show_hidden: tree.show_hidden,
        show_ignored: tree.show_ignored,
    });

    if tree.rows.is_empty() {
        file_tree::rebuild_view(state, None);
    }
    redraw
}

pub(super) fn drain_tree_events(
    state: &mut AppState,
    runner: &FileTreeRunner,
    vitals: &mut VitalsState,
) -> bool {
    let mut events = runner.events.try_iter().peekable();
    if events.peek().is_none() {
        return false;
    }
    let mut preserve = file_tree::selected_path(state);
    let tree = &mut state.file_tree;
    let mut changed = false;
    for event in events {
        match event {
            FileTreeEvent::RenameFinished(result) => {
                let Some(mut rename) = tree.pending_rename.take() else {
                    continue;
                };
                changed = true;
                if let Err(message) = result {
                    vitals.record_diag_event(Instant::now(), crate::vitals::DiagSeverity::Error);
                    state.status = Some(format!("NITTree: {message}"));
                    continue;
                }
                // The acknowledgement can arrive a frame before the sorted
                // parent listing. Keep the visible item attached to its name
                // across both events without stealing a newer selection.
                if preserve == rename.from {
                    preserve.clone_from(&rename.to);
                }
                follow_tree_rename(tree, &rename.from, &rename.to);
                for buffer in &mut state.buffers {
                    if let Some(path) = rename.documents.remove(&buffer.document_id()) {
                        buffer.follow_rename(path);
                    }
                }
                state.status = Some(format!("NITTree: renamed to {}", rename.to.display()));
            }
            FileTreeEvent::DirListed {
                generation,
                dir,
                recovered_error,
                entries,
                has_hidden,
                has_ignored,
            } => {
                if generation != tree.watch_generation
                    || (dir != tree.root && !tree.expanded_dirs.contains(&dir))
                {
                    continue;
                }
                if let Some(error) = recovered_error {
                    if state.status.as_ref() == Some(&format!("NITTree: {error}")) {
                        state.status = None;
                        changed = true;
                    }
                }
                if dir == tree.root {
                    changed |= (tree.has_hidden, tree.has_ignored) != (has_hidden, has_ignored);
                    tree.has_hidden = has_hidden;
                    tree.has_ignored = has_ignored;
                }
                changed |= tree.loading_dirs.remove(&dir);
                if tree.cache.get(&dir) == Some(&entries) {
                    continue;
                }
                // Forget the entire old subtree when a folder disappears,
                // becomes hidden, or is replaced by a file or symlink.
                let mut removed: HashSet<_> = tree
                    .expanded_dirs
                    .iter()
                    .filter(|path| path.parent() == Some(dir.as_path()))
                    .cloned()
                    .collect();
                for entry in &entries {
                    if removed.is_empty() {
                        break;
                    }
                    if entry.is_dir {
                        removed.remove(&entry.path);
                    }
                }
                if !removed.is_empty() {
                    discard_subtrees(tree, &removed);
                }
                tree.cache.insert(dir, entries);
                changed = true;
            }
            FileTreeEvent::Error {
                generation,
                dir,
                message,
            } => {
                if generation != tree.watch_generation {
                    continue;
                }
                tree.loading_dirs.remove(&dir);
                vitals.record_diag_event(Instant::now(), crate::vitals::DiagSeverity::Error);
                state.status = Some(format!("NITTree: {message}"));
                changed = true;
            }
        }
    }
    if changed {
        state.fuzzy_search.invalidate_paths();
        file_tree::rebuild_view(state, Some(preserve));
    }
    changed
}

fn follow_tree_rename(
    tree: &mut nit_core::state::file_tree::FileTreeState,
    from: &Path,
    to: &Path,
) {
    if let Some(entry) = from
        .parent()
        .and_then(|parent| tree.cache.get_mut(parent))
        .and_then(|entries| entries.iter_mut().find(|entry| entry.path == from))
    {
        entry.path = to.to_owned();
        entry.name = to
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
    }
    if tree.expanded_dirs.contains(from) {
        let expanded: Vec<_> = tree
            .expanded_dirs
            .iter()
            .filter_map(|p| p.strip_prefix(from).ok())
            .map(|suffix| {
                if suffix.as_os_str().is_empty() {
                    to.to_owned()
                } else {
                    to.join(suffix)
                }
            })
            .collect();
        discard_subtrees(tree, &HashSet::from([from.to_owned()]));
        tree.expanded_dirs.extend(expanded);
    }
}

fn discard_subtrees(
    tree: &mut nit_core::state::file_tree::FileTreeState,
    removed: &HashSet<PathBuf>,
) {
    tree.expanded_dirs
        .retain(|dir| !dir.ancestors().any(|ancestor| removed.contains(ancestor)));
    let keep = |dir: &PathBuf| *dir == tree.root || tree.expanded_dirs.contains(dir);
    tree.cache.retain(|dir, _| keep(dir));
    tree.loading_dirs.retain(keep);
    tree.listings_scheduled = false;
}

pub(super) fn handle_fuzzy_index_event(
    state: &mut AppState,
    runtime: &mut FuzzySearchRuntime,
    event: IndexEvent,
) {
    let open = state.fuzzy_search.open;
    match event {
        IndexEvent::Started { generation } => {
            if generation != runtime.index_gen {
                return;
            }
            if open {
                state.fuzzy_search.indexing = true;
                state.fuzzy_search.status_msg = "Indexing…".into();
            }
        }
        IndexEvent::Batch {
            generation,
            files,
            total_indexed,
        } => {
            if generation != runtime.index_gen {
                return;
            }
            if open {
                state.fuzzy_search.indexing = true;
                state.fuzzy_search.status_msg = format!("Indexing… ({total_indexed} files)");
            }
            runtime
                .fuzzy
                .send(FuzzyCommand::IndexBatch { generation, files });
        }
        IndexEvent::Done {
            generation,
            total_files,
            duration_ms,
        } => {
            if generation != runtime.index_gen {
                return;
            }
            runtime.index_ready = true;
            runtime.fuzzy.send(FuzzyCommand::IndexDone { generation });
            if open {
                state.fuzzy_search.indexing = false;
                if state.fuzzy_search.mode == SearchMode::Files
                    && state.fuzzy_search.query.is_empty()
                {
                    state.fuzzy_search.status_msg = format!("{total_files} files");
                } else if !state.fuzzy_search.searching {
                    state.fuzzy_search.status_msg =
                        format!("Indexed {total_files} files in {duration_ms}ms");
                }
            }
        }
        IndexEvent::Error {
            generation,
            message,
        } => {
            if generation != runtime.index_gen {
                return;
            }
            runtime.index_ready = false;
            if open {
                state.fuzzy_search.indexing = false;
                state.fuzzy_search.status_msg = format!("Index error: {message}");
                state.status = Some(format!("Search index error: {message}"));
            }
        }
    }
}

pub(super) fn handle_fuzzy_file_event(
    state: &mut AppState,
    runtime: &mut FuzzySearchRuntime,
    event: FuzzyEvent,
) {
    if !state.fuzzy_search.open || state.fuzzy_search.mode != SearchMode::Files {
        return;
    }
    match event {
        FuzzyEvent::ResultsReplace {
            generation,
            results,
            total_indexed,
            total_matches,
            duration_ms,
        } => {
            if generation != runtime.file_gen {
                return;
            }
            state.fuzzy_search.searching = false;
            state.fuzzy_search.file_results = results;
            let len = state.fuzzy_search.file_results.len();
            state.fuzzy_search.selected = state.fuzzy_search.selected.min(len.saturating_sub(1));
            state.fuzzy_search.scroll_offset = state.fuzzy_search.scroll_offset.min(len);
            if state.fuzzy_search.query.is_empty() {
                if state.fuzzy_search.indexing {
                    state.fuzzy_search.status_msg = format!("Indexing… ({total_indexed} files)");
                } else {
                    state.fuzzy_search.status_msg = format!("{total_indexed} files");
                }
            } else {
                state.fuzzy_search.status_msg =
                    format!("{total_matches} matches (showing {len}) · {duration_ms}ms");
            }
            runtime.request_preview_for_selection(state);
        }
        FuzzyEvent::ResultsAppend {
            generation,
            results,
            total_indexed,
        } => {
            if generation != runtime.file_gen {
                return;
            }
            state.fuzzy_search.file_results.extend(results);
            if state.fuzzy_search.indexing {
                state.fuzzy_search.status_msg = format!("Indexing… ({total_indexed} files)");
            } else if state.fuzzy_search.query.is_empty() {
                state.fuzzy_search.status_msg = format!("{total_indexed} files");
            }
            runtime.request_preview_for_selection(state);
        }
    }
}

pub(super) fn handle_fuzzy_content_event(
    state: &mut AppState,
    runtime: &mut FuzzySearchRuntime,
    event: ContentEvent,
) {
    if !state.fuzzy_search.open || state.fuzzy_search.mode != SearchMode::Content {
        return;
    }
    match event {
        ContentEvent::Started { generation } => {
            if generation != runtime.content_gen {
                return;
            }
            state.fuzzy_search.searching = true;
            state.fuzzy_search.status_msg = "Searching…".into();
        }
        ContentEvent::MatchBatch {
            generation,
            results,
        } => {
            if generation != runtime.content_gen {
                return;
            }
            state.fuzzy_search.match_results.extend(results);
            state.fuzzy_search.status_msg = format!(
                "Searching… ({} matches)",
                state.fuzzy_search.match_results.len()
            );
            runtime.request_preview_for_selection(state);
        }
        ContentEvent::Done {
            generation,
            total_matches,
            duration_ms,
        } => {
            if generation != runtime.content_gen {
                return;
            }
            state.fuzzy_search.searching = false;
            state.fuzzy_search.status_msg = format!("{total_matches} matches · {duration_ms}ms");
            runtime.request_preview_for_selection(state);
        }
        ContentEvent::Error {
            generation,
            message,
        } => {
            if generation != runtime.content_gen {
                return;
            }
            state.fuzzy_search.searching = false;
            state.fuzzy_search.status_msg = format!("Search error: {message}");
            state.status = Some(format!("Search error: {message}"));
        }
    }
}

pub(super) fn handle_fuzzy_preview_event(
    state: &mut AppState,
    runtime: &mut FuzzySearchRuntime,
    event: PreviewEvent,
) {
    if !state.fuzzy_search.open {
        return;
    }
    match event {
        PreviewEvent::Ready { generation, model } => {
            if generation != runtime.preview_gen {
                return;
            }
            runtime.preview_model = Some(model);
        }
        PreviewEvent::Error {
            generation,
            message,
        } => {
            if generation != runtime.preview_gen {
                return;
            }
            runtime.preview_model = None;
            tracing::debug!("preview error: {message}");
        }
    }
}

pub(super) fn handle_file_tree_key(
    key: &KeyEvent,
    state: &mut AppState,
    syntax: &mut SyntaxRuntime,
    editor_area: ratatui::layout::Rect,
) -> bool {
    if !state.file_tree.open && !state.station_chat_center() {
        return false;
    }
    // When the substrate overlay is open, all keys (including Esc) should
    // route to the overlay handler, not to the file tree. Otherwise Esc
    // would close the file tree instead of the overlay.
    if state.show_substrate_overlay {
        return false;
    }
    if is_global_quit_key(key) {
        return false;
    }
    // While the inline name prompt is open every other key feeds the input
    // (so typing `r`/`q`/`:` edits the name instead of firing tree actions).
    if state.file_tree.prompt.is_some() {
        return handle_file_tree_prompt_key(key, state);
    }
    if state.station_chat_center()
        && (matches!(key.code, KeyCode::Tab | KeyCode::BackTab)
            || map_focus_hotkey(key).is_some()
            || crate::pty::is_terminal_toggle_key(key))
    {
        return false;
    }
    if ctrl_nav_dir(key).is_some() {
        return false;
    }
    if is_command_prompt_open_key(key) || is_help_toggle_key(key) {
        return false;
    }

    if matches!(
        key,
        KeyEvent {
            code: KeyCode::Char('t'),
            modifiers,
            ..
        } if modifiers.contains(KeyModifiers::CONTROL)
    ) {
        state.toggle_file_tree();
        return true;
    }

    match key.code {
        KeyCode::Char('/') if key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT => {
            let picker = &mut state.fuzzy_search;
            picker.open(SearchMode::Files, state.file_tree.root.clone());
            picker.in_tree = true;
            picker.popup_filters = Some((picker.show_hidden, picker.show_ignored));
            picker.show_hidden = state.file_tree.show_hidden;
            picker.show_ignored = state.file_tree.show_ignored;
            true
        }
        KeyCode::Esc | KeyCode::Char('q') => {
            state.toggle_file_tree();
            true
        }
        KeyCode::Char('R') => {
            file_tree::refresh(state);
            state.fuzzy_search.invalidate_paths();
            state.status = Some("NITTree refreshed".into());
            true
        }
        KeyCode::Char('r') => {
            open_file_tree_prompt(state, FileTreePromptKind::Rename);
            true
        }
        KeyCode::Char('n') => {
            open_file_tree_prompt(state, FileTreePromptKind::NewFile);
            true
        }
        KeyCode::Char('N') => {
            open_file_tree_prompt(state, FileTreePromptKind::NewDir);
            true
        }
        KeyCode::Char('.') => {
            state.file_tree.show_hidden = !state.file_tree.show_hidden;
            file_tree::refresh(state);
            state.status = Some(if state.file_tree.show_hidden {
                "NITTree: hidden files ON".into()
            } else {
                "NITTree: hidden files OFF".into()
            });
            true
        }
        KeyCode::Char('i') => {
            state.file_tree.show_ignored = !state.file_tree.show_ignored;
            file_tree::refresh(state);
            state.status = Some(if state.file_tree.show_ignored {
                "NITTree: ignored files ON".into()
            } else {
                "NITTree: ignored files OFF".into()
            });
            true
        }
        KeyCode::Enter | KeyCode::Left | KeyCode::Right | KeyCode::Char('h' | 'l')
            if key.code == KeyCode::Enter || key.modifiers.is_empty() =>
        {
            let tree = &mut state.file_tree;
            let Some(row) = tree.rows.get(tree.selected) else {
                return true;
            };
            let left = matches!(key.code, KeyCode::Left | KeyCode::Char('h'));
            let right = matches!(key.code, KeyCode::Right | KeyCode::Char('l'));
            let directory = row.kind == FileTreeKind::Dir;
            let expanded = directory && tree.expanded_dirs.contains(&row.path);
            if left && !expanded {
                // Root and its immediate children both have depth zero.
                tree.selected = if row.depth == 0 {
                    0
                } else {
                    tree.rows[..tree.selected]
                        .iter()
                        .rposition(|parent| parent.depth < row.depth)
                        .unwrap_or(0)
                };
            } else if right && (!directory || expanded) {
                // A loading or empty folder must never jump to its next sibling.
                if tree.rows.get(tree.selected + 1).is_some_and(|next| {
                    row.kind == FileTreeKind::Root || (expanded && next.depth > row.depth)
                }) {
                    tree.selected += 1;
                }
            } else if directory {
                let path = row.path.clone();
                let depth = row.depth;
                if expanded {
                    discard_subtrees(tree, &HashSet::from([path]));
                    let first = tree.selected + 1;
                    let count = tree.rows[first..]
                        .iter()
                        .take_while(|r| r.depth > depth)
                        .count();
                    tree.rows.drain(first..first + count);
                } else {
                    tree.expanded_dirs.insert(path);
                }
                tree.listings_scheduled = false;
            } else if row.kind == FileTreeKind::File {
                let path = row.path.clone();
                apply_action_with_syntax(state, syntax, Action::OpenFile(path.clone()));
                state.file_tree.open = state.station_chat_center() || !state.editor_has_path(&path);
                return true;
            }
            adjust_file_tree_scroll(state, editor_area);
            true
        }
        KeyCode::Up
        | KeyCode::Char('k')
        | KeyCode::Down
        | KeyCode::Char('j')
        | KeyCode::PageUp
        | KeyCode::PageDown
        | KeyCode::Home
        | KeyCode::End => {
            let inner_height = file_tree_view::rows_area(editor_area, state).height as usize;
            let page = inner_height.max(1);
            let len = state.file_tree.rows.len();
            if len == 0 {
                return true;
            }
            match key.code {
                KeyCode::Up | KeyCode::Char('k') => {
                    state.file_tree.selected = state.file_tree.selected.saturating_sub(1);
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    state.file_tree.selected = (state.file_tree.selected + 1).min(len - 1);
                }
                KeyCode::PageUp => {
                    state.file_tree.selected = state.file_tree.selected.saturating_sub(page);
                }
                KeyCode::PageDown => {
                    state.file_tree.selected = (state.file_tree.selected + page).min(len - 1);
                }
                KeyCode::Home => {
                    state.file_tree.selected = 0;
                }
                KeyCode::End => {
                    state.file_tree.selected = len - 1;
                }
                _ => {}
            }
            adjust_file_tree_scroll(state, editor_area);
            true
        }
        _ => true,
    }
}

fn open_file_tree_prompt(state: &mut AppState, kind: FileTreePromptKind) {
    let root = state.file_tree.root.clone();
    let selected = state
        .file_tree
        .rows
        .get(state.file_tree.selected)
        .filter(|r| matches!(r.kind, FileTreeKind::File | FileTreeKind::Dir))
        .map(|r| (r.path.clone(), matches!(r.kind, FileTreeKind::Dir)));

    let (target_dir, source) = match kind {
        FileTreePromptKind::Rename => {
            let Some((path, _)) = selected else {
                state.status = Some("NITTree: nothing to rename".into());
                return;
            };
            let parent = path
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| root.clone());
            (parent, Some(path))
        }
        // Create inside a selected directory, alongside a selected file, or in
        // the tree root when nothing is selected.
        _ => {
            let dir = match selected {
                Some((path, true)) => path,
                Some((path, false)) => path
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| root.clone()),
                None => root.clone(),
            };
            (dir, None)
        }
    };

    state.file_tree.prompt = Some(FileTreePrompt {
        kind,
        input: String::new(),
        target_dir,
        source,
        submitted: false,
    });
}

fn handle_file_tree_prompt_key(key: &KeyEvent, state: &mut AppState) -> bool {
    // Freeze validated input until the worker receives the command.
    if state.file_tree.prompt.as_ref().is_some_and(|p| p.submitted) {
        return true;
    }
    match key.code {
        KeyCode::Esc => state.file_tree.prompt = None,
        KeyCode::Enter => submit_file_tree_prompt(state),
        KeyCode::Backspace => {
            if let Some(prompt) = state.file_tree.prompt.as_mut() {
                prompt.input.pop();
            }
        }
        KeyCode::Char(c) if !c.is_control() && !key.modifiers.contains(KeyModifiers::CONTROL) => {
            if let Some(prompt) = state.file_tree.prompt.as_mut() {
                prompt.input.push(c);
            }
        }
        _ => {}
    }
    true
}

// Validates the typed name at submit time; on success flags the prompt so the
// per-frame tick dispatches it, otherwise reports the refusal and leaves the
// prompt open for another attempt.
fn submit_file_tree_prompt(state: &mut AppState) {
    let Some(prompt) = state.file_tree.prompt.as_ref() else {
        return;
    };
    let name = prompt.input.trim();
    let target = prompt.target_dir.join(name);
    let rejection = if state.file_tree.pending_rename.is_some() {
        Some("rename in progress. Retry when it finishes".into())
    } else if !nit_utils::paths::is_safe_leaf_name(name) {
        Some(format!("invalid name '{name}'"))
    } else if !nit_utils::paths::path_within(&state.file_tree.root, &target) {
        Some(format!("'{name}' escapes the workspace"))
    } else {
        crate::file_tree_runner::check_destination(prompt.source.as_deref(), &target).err()
    };
    match rejection {
        Some(message) => state.status = Some(format!("NITTree: {message}")),
        None => {
            if let Some(prompt) = state.file_tree.prompt.as_mut() {
                prompt.submitted = true;
            }
        }
    }
}

fn dispatch_submitted_prompt(state: &mut AppState, runner: &FileTreeRunner) -> bool {
    if !matches!(state.file_tree.prompt.as_ref(), Some(p) if p.submitted) {
        return false;
    }
    let mut prompt = state
        .file_tree
        .prompt
        .take()
        .expect("submitted prompt present");
    let name = prompt.input.trim().to_string();
    let target = prompt.target_dir.join(&name);
    let op = match (prompt.kind, prompt.source.as_ref()) {
        (FileTreePromptKind::Rename, Some(from)) => {
            match PendingRename::prepare(from, &target, &state.buffers) {
                Ok(rename) => state.file_tree.pending_rename = Some(rename),
                Err(path) => {
                    state.status = Some(format!(
                        "NITTree: {} is open in another buffer",
                        path.display()
                    ));
                    prompt.submitted = false;
                    state.file_tree.prompt = Some(prompt);
                    return true;
                }
            }
            FileTreeMutation::Rename {
                from: from.clone(),
                to: target,
            }
        }
        (FileTreePromptKind::Rename, None) => return true,
        (FileTreePromptKind::NewFile, _) => FileTreeMutation::CreateFile { path: target },
        (FileTreePromptKind::NewDir, _) => FileTreeMutation::CreateDir { path: target },
    };
    runner.send(FileTreeCommand::Mutate {
        workspace_root: state.file_tree.root.clone(),
        parent: prompt.target_dir,
        op,
    });
    let verb = match prompt.kind {
        FileTreePromptKind::Rename => "rename",
        FileTreePromptKind::NewFile => "new file",
        FileTreePromptKind::NewDir => "new dir",
    };
    state.status = Some(format!("NITTree: {verb} {name}"));
    true
}

pub(super) fn handle_fuzzy_search_key(
    key: &KeyEvent,
    state: &mut AppState,
    syntax: &mut SyntaxRuntime,
    runtime: &mut FuzzySearchRuntime,
    reader: &mut markdown::Reader,
    screen: ratatui::layout::Rect,
) -> bool {
    if !state.fuzzy_search.open {
        return false;
    }
    if is_global_quit_key(key) {
        return false;
    }
    // Allow global pause/resume while the modal is open.
    if is_job_pause_key(key) {
        return false;
    }

    let list_height = if state.fuzzy_search.in_tree {
        file_tree_view::search_rows(crate::layout::split_for_state(screen, state).tree).height
    } else {
        dynamic_popup_rect(screen, fuzzy_popup_size(screen, state))
            .height
            .saturating_sub(6)
    }
    .max(1) as usize;
    let preview_page = ((list_height as i32) / 2).max(1);

    match key {
        KeyEvent {
            code: KeyCode::Esc, ..
        } => {
            state.fuzzy_search.close();
            runtime.preview_model = None;
            runtime.last_preview_key = None;
            true
        }
        KeyEvent {
            code: KeyCode::Enter | KeyCode::Char('\n') | KeyCode::Char('\r'),
            modifiers,
            ..
        } if modifiers.is_empty() => {
            let selected = state.fuzzy_search.selected;
            let target = match state.fuzzy_search.mode {
                SearchMode::Files => state
                    .fuzzy_search
                    .file_results
                    .get(selected)
                    .map(|item| (item.abs_path.clone(), None)),
                SearchMode::Content => state
                    .fuzzy_search
                    .match_results
                    .get(selected)
                    .map(|item| (item.abs_path.clone(), Some((item.line, item.col)))),
            };
            let Some((path, location)) = target else {
                return true;
            };
            let origin = state.current_jump_entry();
            let origin_document = state.editor_buffer().document_id();
            let _ = apply_action_with_syntax(state, syntax, Action::OpenFile(path.clone()));
            if !state.editor_has_path(&path) {
                if let Some(message) = &state.status {
                    state.fuzzy_search.status_msg.clone_from(message);
                }
                return true;
            }
            if let Some((line, col)) = location {
                let buf = state.editor_buffer_mut();
                buf.go_to_line(line);
                buf.cursor.col = col
                    .saturating_sub(1)
                    .min(buf.line_char_len(buf.cursor.line));
                buf.cursor.desired_col = None;
                buf.ensure_visible();
                // OpenFile already records cross-document jumps, including a
                // fresh file replacing the initial untitled slot.
                if buf.document_id() == origin_document && state.current_jump_entry() != origin {
                    state.jumplist.push(origin);
                }
                reader.reveal_search_match(state);
            }
            state.file_tree.open = state.station_chat_center();
            state.fuzzy_search.close();
            runtime.preview_model = None;
            runtime.last_preview_key = None;
            true
        }
        KeyEvent {
            code: KeyCode::Tab, ..
        } => {
            // Tab expands the same query into the full content picker.
            state.fuzzy_search.in_tree = false;
            state.fuzzy_search.mode = match state.fuzzy_search.mode {
                SearchMode::Files => SearchMode::Content,
                SearchMode::Content => SearchMode::Files,
            };
            state.fuzzy_search.selected = 0;
            state.fuzzy_search.scroll_offset = 0;
            runtime.run_search_for_mode(state);
            true
        }
        KeyEvent {
            code: KeyCode::F(2),
            ..
        } => {
            state.fuzzy_search.show_hidden = !state.fuzzy_search.show_hidden;
            runtime.rebuild_index(state);
            runtime.run_search_for_mode(state);
            true
        }
        KeyEvent {
            code: KeyCode::Char('.'),
            modifiers,
            ..
        } if modifiers.contains(KeyModifiers::CONTROL) => {
            state.fuzzy_search.show_hidden = !state.fuzzy_search.show_hidden;
            runtime.rebuild_index(state);
            runtime.run_search_for_mode(state);
            true
        }
        KeyEvent {
            code: KeyCode::Char('\u{1e}'),
            modifiers,
            ..
        } if modifiers.is_empty() => {
            state.fuzzy_search.show_hidden = !state.fuzzy_search.show_hidden;
            runtime.rebuild_index(state);
            runtime.run_search_for_mode(state);
            true
        }
        KeyEvent {
            code: KeyCode::F(3),
            ..
        } => {
            state.fuzzy_search.show_ignored = !state.fuzzy_search.show_ignored;
            runtime.rebuild_index(state);
            runtime.run_search_for_mode(state);
            true
        }
        KeyEvent {
            code: KeyCode::Char('g') | KeyCode::Char('G'),
            modifiers,
            ..
        } if modifiers.contains(KeyModifiers::CONTROL) => {
            state.fuzzy_search.show_ignored = !state.fuzzy_search.show_ignored;
            runtime.rebuild_index(state);
            runtime.run_search_for_mode(state);
            true
        }
        KeyEvent {
            code: KeyCode::Char('\u{7}'),
            modifiers,
            ..
        } if modifiers.is_empty() => {
            state.fuzzy_search.show_ignored = !state.fuzzy_search.show_ignored;
            runtime.rebuild_index(state);
            runtime.run_search_for_mode(state);
            true
        }
        KeyEvent {
            code: KeyCode::F(5),
            ..
        } => {
            match state.fuzzy_search.mode {
                SearchMode::Files => {
                    runtime.rebuild_index(state);
                    runtime.run_file_query(state);
                }
                SearchMode::Content => {
                    runtime.run_content_query(state);
                }
            }
            true
        }
        KeyEvent {
            code: KeyCode::Char('r') | KeyCode::Char('R'),
            modifiers,
            ..
        } if modifiers.contains(KeyModifiers::CONTROL) => {
            match state.fuzzy_search.mode {
                SearchMode::Files => {
                    runtime.rebuild_index(state);
                    runtime.run_file_query(state);
                }
                SearchMode::Content => {
                    runtime.run_content_query(state);
                }
            }
            true
        }
        KeyEvent {
            code: KeyCode::Char('\u{12}'),
            modifiers,
            ..
        } if modifiers.is_empty() => {
            match state.fuzzy_search.mode {
                SearchMode::Files => {
                    runtime.rebuild_index(state);
                    runtime.run_file_query(state);
                }
                SearchMode::Content => {
                    runtime.run_content_query(state);
                }
            }
            true
        }
        KeyEvent {
            code: KeyCode::Backspace,
            modifiers,
            ..
        } => {
            if modifiers.contains(KeyModifiers::CONTROL) {
                delete_last_word(&mut state.fuzzy_search.query);
            } else {
                state.fuzzy_search.query.pop();
            }
            runtime.run_search_for_mode(state);
            true
        }
        KeyEvent {
            code: KeyCode::Char('u') | KeyCode::Char('U'),
            modifiers,
            ..
        } if modifiers.contains(KeyModifiers::CONTROL) => {
            runtime.preview_scroll_delta =
                runtime.preview_scroll_delta.saturating_sub(preview_page);
            true
        }
        KeyEvent {
            code: KeyCode::Char('\u{15}'),
            modifiers,
            ..
        } if modifiers.is_empty() => {
            runtime.preview_scroll_delta =
                runtime.preview_scroll_delta.saturating_sub(preview_page);
            true
        }
        KeyEvent {
            code: KeyCode::PageUp,
            modifiers,
            ..
        } if modifiers.contains(KeyModifiers::CONTROL) => {
            runtime.preview_scroll_delta =
                runtime.preview_scroll_delta.saturating_sub(preview_page);
            true
        }
        KeyEvent {
            code: KeyCode::Char('d') | KeyCode::Char('D'),
            modifiers,
            ..
        } if modifiers.contains(KeyModifiers::CONTROL) => {
            runtime.preview_scroll_delta =
                runtime.preview_scroll_delta.saturating_add(preview_page);
            true
        }
        KeyEvent {
            code: KeyCode::Char('\u{4}'),
            modifiers,
            ..
        } if modifiers.is_empty() => {
            runtime.preview_scroll_delta =
                runtime.preview_scroll_delta.saturating_add(preview_page);
            true
        }
        KeyEvent {
            code: KeyCode::PageDown,
            modifiers,
            ..
        } if modifiers.contains(KeyModifiers::CONTROL) => {
            runtime.preview_scroll_delta =
                runtime.preview_scroll_delta.saturating_add(preview_page);
            true
        }
        KeyEvent {
            code: KeyCode::Char('y') | KeyCode::Char('Y'),
            modifiers,
            ..
        } if modifiers.contains(KeyModifiers::CONTROL) => {
            runtime.preview_scroll_delta = runtime.preview_scroll_delta.saturating_sub(1);
            true
        }
        KeyEvent {
            code: KeyCode::Char('\u{19}'),
            modifiers,
            ..
        } if modifiers.is_empty() => {
            runtime.preview_scroll_delta = runtime.preview_scroll_delta.saturating_sub(1);
            true
        }
        KeyEvent {
            code: KeyCode::Up,
            modifiers,
            ..
        } if modifiers.contains(KeyModifiers::CONTROL) => {
            runtime.preview_scroll_delta = runtime.preview_scroll_delta.saturating_sub(1);
            true
        }
        KeyEvent {
            code: KeyCode::Char('e') | KeyCode::Char('E'),
            modifiers,
            ..
        } if modifiers.contains(KeyModifiers::CONTROL) => {
            runtime.preview_scroll_delta = runtime.preview_scroll_delta.saturating_add(1);
            true
        }
        KeyEvent {
            code: KeyCode::Char('\u{5}'),
            modifiers,
            ..
        } if modifiers.is_empty() => {
            runtime.preview_scroll_delta = runtime.preview_scroll_delta.saturating_add(1);
            true
        }
        KeyEvent {
            code: KeyCode::Down,
            modifiers,
            ..
        } if modifiers.contains(KeyModifiers::CONTROL) => {
            runtime.preview_scroll_delta = runtime.preview_scroll_delta.saturating_add(1);
            true
        }
        KeyEvent {
            code: KeyCode::Char('\u{0b}'),
            modifiers,
            ..
        } if modifiers.is_empty() => {
            // Some terminals report Ctrl+K as a raw control character.
            state.fuzzy_search.selected = state.fuzzy_search.selected.saturating_sub(1);
            adjust_fuzzy_scroll(state, list_height);
            runtime.request_preview_for_selection(state);
            true
        }
        KeyEvent {
            code: KeyCode::Char('k') | KeyCode::Char('K') | KeyCode::Char('\u{0b}'),
            modifiers,
            ..
        } if modifiers.contains(KeyModifiers::CONTROL) => {
            state.fuzzy_search.selected = state.fuzzy_search.selected.saturating_sub(1);
            adjust_fuzzy_scroll(state, list_height);
            runtime.request_preview_for_selection(state);
            true
        }
        KeyEvent {
            code: KeyCode::Char('j') | KeyCode::Char('J') | KeyCode::Char('\n'),
            modifiers,
            ..
        } if modifiers.contains(KeyModifiers::CONTROL) => {
            let len = fuzzy_results_len(state);
            if len > 0 {
                state.fuzzy_search.selected = (state.fuzzy_search.selected + 1).min(len - 1);
            }
            adjust_fuzzy_scroll(state, list_height);
            runtime.request_preview_for_selection(state);
            true
        }
        KeyEvent {
            code: KeyCode::Up, ..
        } => {
            state.fuzzy_search.selected = state.fuzzy_search.selected.saturating_sub(1);
            adjust_fuzzy_scroll(state, list_height);
            runtime.request_preview_for_selection(state);
            true
        }
        KeyEvent {
            code: KeyCode::Down,
            ..
        } => {
            let len = fuzzy_results_len(state);
            if len > 0 {
                state.fuzzy_search.selected = (state.fuzzy_search.selected + 1).min(len - 1);
            }
            adjust_fuzzy_scroll(state, list_height);
            runtime.request_preview_for_selection(state);
            true
        }
        KeyEvent {
            code: KeyCode::PageUp,
            ..
        } => {
            state.fuzzy_search.selected = state
                .fuzzy_search
                .selected
                .saturating_sub(list_height.max(1));
            adjust_fuzzy_scroll(state, list_height);
            runtime.request_preview_for_selection(state);
            true
        }
        KeyEvent {
            code: KeyCode::PageDown,
            ..
        } => {
            let len = fuzzy_results_len(state);
            if len > 0 {
                state.fuzzy_search.selected =
                    (state.fuzzy_search.selected + list_height.max(1)).min(len - 1);
            }
            adjust_fuzzy_scroll(state, list_height);
            runtime.request_preview_for_selection(state);
            true
        }
        KeyEvent {
            code: KeyCode::Home,
            ..
        } => {
            state.fuzzy_search.selected = 0;
            adjust_fuzzy_scroll(state, list_height);
            runtime.request_preview_for_selection(state);
            true
        }
        KeyEvent {
            code: KeyCode::End, ..
        } => {
            let len = fuzzy_results_len(state);
            if len > 0 {
                state.fuzzy_search.selected = len - 1;
            }
            adjust_fuzzy_scroll(state, list_height);
            runtime.request_preview_for_selection(state);
            true
        }
        KeyEvent {
            code: KeyCode::Char(c),
            modifiers,
            ..
        } if (modifiers.is_empty() || *modifiers == KeyModifiers::SHIFT) && !c.is_control() => {
            state.fuzzy_search.query.push(*c);
            runtime.run_search_for_mode(state);
            true
        }
        _ => true,
    }
}

pub(super) fn fuzzy_results_len(state: &AppState) -> usize {
    match state.fuzzy_search.mode {
        SearchMode::Files => state.fuzzy_search.file_results.len(),
        SearchMode::Content => state.fuzzy_search.match_results.len(),
    }
}

pub(super) fn delete_last_word(query: &mut String) {
    while query.chars().last().is_some_and(|c| c.is_whitespace()) {
        query.pop();
    }
    while query.chars().last().is_some_and(|c| !c.is_whitespace()) {
        query.pop();
    }
}
