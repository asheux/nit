//! Quit / dirty-buffer interactions and `OpenFile` buffer-reuse semantics.

use super::*;

#[test]
fn command_q_quits_when_clean_and_prompts_when_dirty_in_file_launch_mode() {
    // `nit foo.rs` launch — `:q` quits the editor (confirm-if-dirty).
    let (_root, mut state) = empty_state("cmd-q-file-launch");
    state.launched_with_file_path = true;
    assert!(!state.editor_buffer().is_dirty());
    assert!(handle_command_line(&mut state, "q"));

    // Mark dirty: :q must request confirmation instead of exiting.
    state.editor_buffer_mut().insert_char('x');
    assert!(state.editor_buffer().is_dirty());
    assert!(!handle_command_line(&mut state, "q"));
    assert!(matches!(state.prompt, Some(Prompt::ConfirmQuit)));
}

#[test]
fn command_q_closes_buffer_in_directory_launch_mode() {
    // `nit src/` launch — `:q` closes the active buffer instead of
    // quitting the editor (mirror of `:wq` minus the save).
    let root = temp_dir("cmd-q-dir-launch-clean");
    let file_a = root.join("a.txt");
    fs::write(&file_a, "alpha").unwrap();

    let mut state = AppState::new(
        root.clone(),
        Buffer::from_str("a.txt", "alpha", Some(file_a.clone())),
        Buffer::empty("n", None),
    );
    state.launched_with_file_path = false;
    state.file_tree.open = false;
    state.focus = PaneId::Editor;

    // Buffer is clean → close in place, open NITTree (no other buffer
    // to fall back to). Does NOT quit the editor.
    assert!(!handle_command_line(&mut state, "q"));
    assert!(state.editor_buffer().path().is_none());
    assert!(state.file_tree.open);
}

#[test]
fn command_q_prompts_close_when_buffer_is_dirty_in_directory_launch_mode() {
    // Dirty buffer in dir-launch mode → `:q` raises ConfirmCloseBuffer
    // (NOT ConfirmQuit; we're not exiting, just closing the buffer).
    let root = temp_dir("cmd-q-dir-launch-dirty");
    let file_a = root.join("a.txt");
    fs::write(&file_a, "alpha").unwrap();

    let mut state = AppState::new(
        root.clone(),
        Buffer::from_str("a.txt", "alpha", Some(file_a.clone())),
        Buffer::empty("n", None),
    );
    state.launched_with_file_path = false;
    state.editor_buffer_mut().insert_char('!');

    assert!(!handle_command_line(&mut state, "q"));
    assert!(matches!(state.prompt, Some(Prompt::ConfirmCloseBuffer)));
    // Buffer is still around — dismissal/confirmation is the user's call.
    assert!(state.editor_buffer().is_dirty());
}

#[test]
fn confirm_close_buffer_yes_discards_dirty_buffer_and_closes() {
    // Following the prompt above: Y discards the dirty changes and
    // closes the buffer (replacing with untitled + opening NITTree
    // when it's the only buffer).
    let root = temp_dir("cmd-q-dir-launch-confirm-yes");
    let file_a = root.join("a.txt");
    fs::write(&file_a, "alpha").unwrap();

    let mut state = AppState::new(
        root.clone(),
        Buffer::from_str("a.txt", "alpha", Some(file_a.clone())),
        Buffer::empty("n", None),
    );
    state.launched_with_file_path = false;
    state.file_tree.open = false;
    state.editor_buffer_mut().insert_char('!');
    state.prompt = Some(Prompt::ConfirmCloseBuffer);

    let outcome = apply_action(&mut state, Action::ConfirmCloseBufferYes);
    assert!(!outcome.should_exit);
    assert!(state.prompt.is_none());
    assert!(state.editor_buffer().path().is_none());
    // Dirty changes were discarded — on-disk content is unchanged.
    assert_eq!(fs::read_to_string(&file_a).unwrap(), "alpha");
    assert!(state.file_tree.open);
}

#[test]
fn confirm_close_buffer_no_keeps_the_buffer_open() {
    let root = temp_dir("cmd-q-dir-launch-confirm-no");
    let file_a = root.join("a.txt");
    fs::write(&file_a, "alpha").unwrap();

    let mut state = AppState::new(
        root.clone(),
        Buffer::from_str("a.txt", "alpha", Some(file_a.clone())),
        Buffer::empty("n", None),
    );
    state.launched_with_file_path = false;
    state.editor_buffer_mut().insert_char('!');
    state.prompt = Some(Prompt::ConfirmCloseBuffer);

    let outcome = apply_action(&mut state, Action::ConfirmCloseBufferNo);
    assert!(!outcome.should_exit);
    assert!(state.prompt.is_none());
    // Buffer survives, dirty flag preserved.
    assert_eq!(state.editor_buffer().path(), Some(&file_a));
    assert!(state.editor_buffer().is_dirty());
}

#[test]
fn action_quit_always_exits_regardless_of_launch_mode() {
    // Ctrl-Q (Action::Quit) is the global "exit nit" shortcut — always
    // quits, no buffer-close fallback. Diverges from `:q`, which is
    // launch-mode-aware. Tested here in directory-launch mode (where
    // `:q` would close a buffer) to pin the divergence.
    let root = temp_dir("action-quit-dir-clean");
    let file_a = root.join("a.txt");
    fs::write(&file_a, "alpha").unwrap();

    let mut state = AppState::new(
        root.clone(),
        Buffer::from_str("a.txt", "alpha", Some(file_a.clone())),
        Buffer::empty("n", None),
    );
    state.launched_with_file_path = false;

    let outcome = apply_action(&mut state, Action::Quit);
    assert!(
        outcome.should_exit,
        "Ctrl-Q must always quit, even in directory-launch mode"
    );
}

#[test]
fn command_q_on_untitled_buffer_in_directory_mode_quits_nit() {
    // When the active buffer is untitled — typical NITTree state, or
    // after `:q`-ing the last file — there's nothing to close, so `:q`
    // should exit the app. Otherwise it would be a no-op that looks
    // broken.
    let (_root, mut state) = empty_state("cmd-q-dir-untitled");
    state.launched_with_file_path = false;
    state.file_tree.open = true;
    assert!(state.editor_buffer().path().is_none());

    assert!(handle_command_line(&mut state, "q"));
}

#[test]
fn open_file_creates_new_editor_buffer_when_current_buffer_is_dirty() {
    let root = temp_dir("open-file-dirty");
    let file_a = root.join("a.txt");
    let file_b = root.join("b.txt");
    fs::write(&file_a, "alpha").unwrap();
    fs::write(&file_b, "beta").unwrap();

    let mut state = AppState::new(
        root.clone(),
        Buffer::from_str("a.txt", "alpha", Some(file_a.clone())),
        Buffer::empty("n", None),
    );
    state.editor_buffer_mut().insert_char('!');

    let outcome = apply_action(&mut state, Action::OpenFile(file_b.clone()));

    assert!(!outcome.should_exit);
    assert_eq!(state.buffers.len(), 3);
    assert_eq!(state.active_editor_buffer_id, 2);
    assert_eq!(state.editor_buffer().path(), Some(&file_b));
    assert_eq!(state.editor_buffer().content_as_string(), "beta");

    let original = state.buffer(0).expect("original editor buffer");
    assert_eq!(original.path(), Some(&file_a));
    assert!(original.is_dirty());
    assert_eq!(original.content_as_string(), "!alpha");
}

#[test]
fn open_file_switches_to_existing_dirty_buffer_instead_of_reloading() {
    let root = temp_dir("open-file-existing");
    let file_a = root.join("a.txt");
    let file_b = root.join("b.txt");
    fs::write(&file_a, "alpha").unwrap();
    fs::write(&file_b, "beta").unwrap();

    let mut state = AppState::new(
        root.clone(),
        Buffer::from_str("a.txt", "alpha", Some(file_a.clone())),
        Buffer::empty("n", None),
    );
    state.editor_buffer_mut().insert_char('!');
    let _ = apply_action(&mut state, Action::OpenFile(file_b.clone()));

    fs::write(&file_a, "disk copy changed").unwrap();
    let outcome = apply_action(&mut state, Action::OpenFile(file_a.clone()));

    assert!(!outcome.should_exit);
    assert_eq!(state.buffers.len(), 3);
    assert_eq!(state.active_editor_buffer_id, 0);
    assert_eq!(state.editor_buffer().path(), Some(&file_a));
    assert!(state.editor_buffer().is_dirty());
    assert_eq!(state.editor_buffer().content_as_string(), "!alpha");
}

#[test]
fn quit_prompts_when_hidden_editor_buffer_is_dirty() {
    // Action::Quit (Ctrl-Q) checks ALL buffers — a dirty hidden buffer
    // still triggers the confirm prompt regardless of launch mode.
    let root = temp_dir("quit-hidden-dirty");
    let file_a = root.join("a.txt");
    let file_b = root.join("b.txt");
    fs::write(&file_a, "alpha").unwrap();
    fs::write(&file_b, "beta").unwrap();

    let mut state = AppState::new(
        root.clone(),
        Buffer::from_str("a.txt", "alpha", Some(file_a.clone())),
        Buffer::empty("n", None),
    );
    state.editor_buffer_mut().insert_char('!');
    let _ = apply_action(&mut state, Action::OpenFile(file_b));

    let outcome = apply_action(&mut state, Action::Quit);

    assert!(!outcome.should_exit);
    assert!(matches!(state.prompt, Some(Prompt::ConfirmQuit)));
}

#[test]
fn command_q_prompts_when_hidden_editor_buffer_is_dirty_in_file_launch_mode() {
    // File-launch path: `:q` checks ALL buffers for dirtiness, not just
    // the active one — so a hidden dirty buffer still triggers
    // ConfirmQuit. (In directory-launch mode `:q` only inspects the
    // active buffer, which is a different code path covered by the
    // close-buffer tests below.)
    let root = temp_dir("cmd-q-hidden-dirty");
    let file_a = root.join("a.txt");
    let file_b = root.join("b.txt");
    fs::write(&file_a, "alpha").unwrap();
    fs::write(&file_b, "beta").unwrap();

    let mut state = AppState::new(
        root.clone(),
        Buffer::from_str("a.txt", "alpha", Some(file_a.clone())),
        Buffer::empty("n", None),
    );
    state.launched_with_file_path = true;
    state.editor_buffer_mut().insert_char('!');
    let _ = apply_action(&mut state, Action::OpenFile(file_b));

    assert!(!handle_command_line(&mut state, "q"));
    assert!(matches!(state.prompt, Some(Prompt::ConfirmQuit)));
}

#[test]
fn command_w_writes_active_buffer_to_disk() {
    let root = temp_dir("cmd-w-write");
    let file_a = root.join("a.txt");
    fs::write(&file_a, "alpha").unwrap();

    let mut state = AppState::new(
        root.clone(),
        Buffer::from_str("a.txt", "alpha", Some(file_a.clone())),
        Buffer::empty("n", None),
    );
    state.editor_buffer_mut().insert_char('!');
    assert!(state.editor_buffer().is_dirty());

    // `:w` writes, marks clean, surfaces "Saved" in status. Does NOT exit.
    assert!(!handle_command_line(&mut state, "w"));
    assert!(!state.editor_buffer().is_dirty());
    assert_eq!(state.status.as_deref(), Some("Saved"));
    assert_eq!(fs::read_to_string(&file_a).unwrap(), "!alpha");
}

#[test]
fn command_w_reports_no_path_for_untitled_buffer() {
    let (_root, mut state) = empty_state("cmd-w-untitled");
    // Initial editor buffer in `empty_state` has no path — `:w` must not
    // silently no-op; it must surface the error so the user knows.
    assert!(state.editor_buffer().path().is_none());
    assert!(!handle_command_line(&mut state, "w"));
    assert_eq!(state.status.as_deref(), Some("No path to save"));
}

#[test]
fn command_wq_quits_when_launched_with_file_path() {
    // `nit foo.rs` launch — `:wq` saves, then quits the editor. Matches
    // vim's single-file ergonomics.
    let root = temp_dir("cmd-wq-file-launch");
    let file_a = root.join("a.txt");
    fs::write(&file_a, "alpha").unwrap();

    let mut state = AppState::new(
        root.clone(),
        Buffer::from_str("a.txt", "alpha", Some(file_a.clone())),
        Buffer::empty("n", None),
    );
    state.launched_with_file_path = true;
    state.editor_buffer_mut().insert_char('!');

    assert!(handle_command_line(&mut state, "wq"));
    assert!(!state.editor_buffer().is_dirty());
    assert_eq!(fs::read_to_string(&file_a).unwrap(), "!alpha");
}

#[test]
fn command_wq_saves_active_file_and_protects_other_dirty_buffers() {
    let (root, mut state) = empty_state("cmd-wq-other-dirty");
    state.launched_with_file_path = true;
    state.editor_buffer_mut().insert_char('!');
    let file = root.join("second.txt");
    fs::write(&file, "second").unwrap();
    apply_action(&mut state, Action::OpenFile(file.clone()));
    state.editor_buffer_mut().insert_char('+');
    assert!(!handle_command_line(&mut state, "wq"));
    assert!(matches!(state.prompt, Some(Prompt::ConfirmQuit)));
    assert_eq!(fs::read_to_string(file).unwrap(), "+second");
}

#[test]
fn command_wq_in_directory_mode_opens_nittree_when_only_one_buffer() {
    // `nit src/` launch with only one editor buffer open: `:wq` saves,
    // closes the buffer (replacing with untitled to keep the
    // active-id invariant), and opens NITTree so the user has somewhere
    // to land. No previous-buffer hop available.
    let root = temp_dir("cmd-wq-dir-launch-single");
    let file_a = root.join("a.txt");
    fs::write(&file_a, "alpha").unwrap();

    let mut state = AppState::new(
        root.clone(),
        Buffer::from_str("a.txt", "alpha", Some(file_a.clone())),
        Buffer::empty("n", None),
    );
    state.launched_with_file_path = false;
    state.file_tree.open = false;
    state.focus = PaneId::Editor;
    state.editor_buffer_mut().insert_char('!');

    assert!(!handle_command_line(&mut state, "wq"));
    // File is written.
    assert_eq!(fs::read_to_string(&file_a).unwrap(), "!alpha");
    // Active buffer was replaced with an untitled blank (closed in place).
    assert!(state.editor_buffer().path().is_none());
    assert_eq!(state.editor_buffer().content_as_string(), "");
    // NITTree was opened so the user has a landing place.
    assert!(state.file_tree.open);
    assert_eq!(state.focus, PaneId::Editor);
}

#[test]
fn command_wq_in_directory_mode_switches_to_last_buffer_when_multiple_open() {
    // `nit src/` launch with TWO editor buffers open: `:wq` saves the
    // active one, removes it from the buffer list, and switches to the
    // remaining file buffer. NITTree is NOT triggered when another
    // buffer is still around.
    let root = temp_dir("cmd-wq-dir-launch-multi");
    let file_a = root.join("a.txt");
    let file_b = root.join("b.txt");
    fs::write(&file_a, "alpha").unwrap();
    fs::write(&file_b, "beta").unwrap();

    let mut state = AppState::new(
        root.clone(),
        Buffer::from_str("a.txt", "alpha", Some(file_a.clone())),
        Buffer::empty("n", None),
    );
    state.launched_with_file_path = false;
    state.file_tree.open = false;
    // Open b.txt while a.txt is dirty → pushed as a new buffer; b becomes
    // active. Buffer layout: [a (dirty), notes, b (active)].
    state.editor_buffer_mut().insert_char('!');
    let _ = apply_action(&mut state, Action::OpenFile(file_b.clone()));
    assert_eq!(state.buffers.len(), 3);
    assert_eq!(state.editor_buffer().path(), Some(&file_b));

    // Save + close b.txt — should switch back to a.txt, NOT open NITTree.
    state.editor_buffer_mut().insert_char('?');
    assert!(!handle_command_line(&mut state, "wq"));
    assert_eq!(fs::read_to_string(&file_b).unwrap(), "?beta");
    // Active buffer is now a.txt (the remaining file buffer).
    assert_eq!(state.editor_buffer().path(), Some(&file_a));
    // NITTree was NOT opened; we had a buffer to switch to.
    assert!(!state.file_tree.open);
    assert_eq!(state.focus, PaneId::Editor);
    // Buffer was removed, not just hidden.
    assert_eq!(state.buffers.len(), 2);
}

#[test]
fn command_wq_does_not_quit_when_save_fails_on_untitled() {
    // `:wq` on a path-less buffer: save fails, status reports the
    // problem, and we DO NOT quit (because the file wasn't actually
    // saved). Important guard against data loss.
    let (_root, mut state) = empty_state("cmd-wq-untitled-no-quit");
    state.launched_with_file_path = true;
    state.editor_buffer_mut().insert_char('x');

    assert!(!handle_command_line(&mut state, "wq"));
    assert_eq!(state.status.as_deref(), Some("No path to save"));
    // Buffer still dirty — the failed save didn't lie about success.
    assert!(state.editor_buffer().is_dirty());
}

#[test]
fn command_e_opens_file_at_workspace_relative_path() {
    let root = temp_dir("cmd-e-relative");
    let file_a = root.join("a.txt");
    fs::write(&file_a, "alpha").unwrap();

    // Editor starts untitled (clean) → `:e a.txt` swaps in place.
    let (_root_dummy, mut state) = empty_state("cmd-e-dummy");
    state.workspace_root = root.clone();

    assert!(!handle_command_line(&mut state, "e a.txt"));
    assert_eq!(state.editor_buffer().path(), Some(&file_a));
    assert_eq!(state.editor_buffer().content_as_string(), "alpha");
    assert!(state
        .status
        .as_deref()
        .is_some_and(|s| s.starts_with("Opened")));
}

#[test]
fn command_e_with_no_arg_shows_usage() {
    let (_root, mut state) = empty_state("cmd-e-noarg");
    assert!(!handle_command_line(&mut state, "e"));
    assert_eq!(state.status.as_deref(), Some("Usage: :e <path>"));
}

#[test]
fn command_e_with_missing_file_reports_error() {
    let (_root, mut state) = empty_state("cmd-e-missing");
    assert!(!handle_command_line(&mut state, "e does-not-exist.txt"));
    assert!(state
        .status
        .as_deref()
        .is_some_and(|s| s.starts_with("Open failed")));
    // Active buffer was NOT replaced — the load failed before any state
    // mutation could happen.
    assert!(state.editor_buffer().path().is_none());
}

#[test]
fn command_edit_is_alias_for_e() {
    let root = temp_dir("cmd-edit-alias");
    let file_a = root.join("a.txt");
    fs::write(&file_a, "alpha").unwrap();

    let (_root_dummy, mut state) = empty_state("cmd-edit-dummy");
    state.workspace_root = root.clone();

    assert!(!handle_command_line(&mut state, "edit a.txt"));
    assert_eq!(state.editor_buffer().path(), Some(&file_a));
}

#[test]
fn command_e_preserves_filename_case() {
    // Filesystems may be case-sensitive. Tokens are lowercased for
    // dispatch, but the path arg must be extracted from the case-
    // preserving raw input so `:e Foo.RS` opens `Foo.RS`, not `foo.rs`.
    let root = temp_dir("cmd-e-case");
    let file = root.join("MixedCase.TXT");
    fs::write(&file, "mixed").unwrap();

    let (_root_dummy, mut state) = empty_state("cmd-e-case-dummy");
    state.workspace_root = root.clone();

    assert!(!handle_command_line(&mut state, "e MixedCase.TXT"));
    assert_eq!(state.editor_buffer().path(), Some(&file));
}

#[test]
fn command_x_is_alias_for_wq() {
    // vim parity: `:x` and `:wq` are the same command.
    let root = temp_dir("cmd-x-alias");
    let file_a = root.join("a.txt");
    fs::write(&file_a, "alpha").unwrap();

    let mut state = AppState::new(
        root.clone(),
        Buffer::from_str("a.txt", "alpha", Some(file_a.clone())),
        Buffer::empty("n", None),
    );
    state.launched_with_file_path = true;
    state.editor_buffer_mut().insert_char('!');

    assert!(handle_command_line(&mut state, "x"));
    assert_eq!(fs::read_to_string(&file_a).unwrap(), "!alpha");
}

#[test]
fn quit_follows_saved_revision_after_undo_and_redo() {
    let (root, mut state) = empty_state("quit-saved-revision");
    state.launched_with_file_path = true;
    state.editor_buffer_mut().set_path(root.join("saved.txt"));
    state.editor_buffer_mut().insert_char('Z');
    assert!(state.editor_buffer_mut().undo());
    assert!(handle_command_line(&mut state, "q"));
    assert!(state.prompt.is_none());
    assert!(state.editor_buffer_mut().redo());
    assert!(!handle_command_line(&mut state, "w"));
    assert_eq!(fs::read_to_string(root.join("saved.txt")).unwrap(), "Z");
    assert!(state.editor_buffer_mut().undo());
    assert!(!handle_command_line(&mut state, "q"));
    assert!(matches!(state.prompt.take(), Some(Prompt::ConfirmQuit)));
    assert!(state.editor_buffer_mut().redo());
    assert!(handle_command_line(&mut state, "q"));
    assert!(state.prompt.is_none());
}

#[test]
fn reopening_external_file_refreshes_clean_snapshot_and_refuses_later_divergence() {
    let (root, mut state) = empty_state("reopen-local");
    let outside = temp_dir("reopen-external");
    let external = outside.join("external.txt");
    fs::write(&external, "old").unwrap();
    fs::write(root.join("next.txt"), "next").unwrap();
    let command = format!(":e {}", external.display());
    handle_command_line(&mut state, &command);
    let id = state.editor_buffer().document_id();
    handle_command_line(&mut state, ":e next.txt");
    fs::write(&external, "new").unwrap();
    handle_command_line(&mut state, &command);
    assert_eq!(state.editor_buffer().document_id(), id);
    assert_eq!(state.editor_buffer().content_as_string(), "new");
    assert!(!state.editor_buffer().is_dirty());
    state.editor_buffer_mut().insert_char('!');
    handle_command_line(&mut state, ":w");
    assert_eq!(fs::read_to_string(&external).unwrap(), "!new");
    state.editor_buffer_mut().insert_char('?');
    fs::write(&external, "peer").unwrap();
    handle_command_line(&mut state, ":e next.txt");
    apply_action(&mut state, Action::OpenFile(external.clone()));
    assert!(state.status.as_deref().unwrap().contains("changed on disk"));
    assert_eq!(state.editor_buffer().content_as_string(), "!?new");
    handle_command_line(&mut state, ":w");
    assert!(state.editor_buffer().is_dirty());
    assert_eq!(fs::read_to_string(&external).unwrap(), "peer");
    fs::remove_dir_all(outside).unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn cross_buffer_jump_and_close_refresh_clean_destinations() {
    let (root, mut state) = empty_state("reactivate");
    state.launched_with_file_path = false;
    let a = root.join("a");
    let b = root.join("b");
    fs::write(&a, "first\nsecond").unwrap();
    fs::write(&b, "other").unwrap();
    apply_action(&mut state, Action::OpenFile(a.clone()));
    state.editor_buffer_mut().go_to_line(2);
    apply_action(&mut state, Action::OpenFile(b.clone()));
    fs::write(&a, "new").unwrap();
    apply_action(&mut state, Action::JumpBack);
    assert_eq!(state.editor_buffer().content_as_string(), "new");
    assert_eq!(state.editor_buffer().cursor.line, 0);
    apply_action(&mut state, Action::OpenFile(b));
    fs::write(&a, "again").unwrap();
    handle_command_line(&mut state, ":q");
    assert_eq!(state.editor_buffer().content_as_string(), "again");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn parent_directory_aliases_reuse_the_dirty_document_in_both_open_orders() {
    for alias_first in [false, true] {
        let (root, mut state) = empty_state("open-alias");
        let path = root.join("sample.txt");
        let sub = root.join("sub");
        fs::create_dir(&sub).unwrap();
        fs::write(&path, "base").unwrap();
        let alias = "sub/../sample.txt";
        let (first, second) = if alias_first {
            (alias, "sample.txt")
        } else {
            ("sample.txt", alias)
        };
        handle_command_line(&mut state, &format!(":e {first}"));
        state.editor_buffer_mut().insert_str("FIRST-");
        let id = state.editor_buffer().document_id();
        handle_command_line(&mut state, &format!(":e {second}"));
        assert!(state.editor_has_path(&path));
        assert!(state.editor_has_path(&root.join(alias)));
        assert_eq!(state.editor_buffer().document_id(), id);
        assert_eq!(state.buffers.len(), 2);
        assert!(state.editor_buffer().is_dirty());
        fs::remove_dir(sub).unwrap();
        state.editor_buffer_mut().insert_str("SECOND-");
        handle_command_line(&mut state, ":w");
        assert_eq!(fs::read_to_string(path).unwrap(), "FIRST-SECOND-base");
        fs::remove_dir_all(root).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn picker_and_command_share_a_document_through_a_symlink() {
    let (root, mut state) = empty_state("open-symlink");
    let path = root.join("sample.txt");
    let link = root.join("link");
    fs::write(&path, "base").unwrap();
    std::os::unix::fs::symlink(&path, &link).unwrap();
    handle_command_line(&mut state, ":e link");
    state.editor_buffer_mut().insert_char('!');
    apply_action(&mut state, Action::OpenFile(path.clone()));
    assert!(state.editor_has_path(&path));
    assert_eq!(state.buffers.len(), 2);
    assert_eq!(state.editor_buffer().content_as_string(), "!base");
    handle_command_line(&mut state, ":w");
    assert!(link.is_symlink());
    assert_eq!(fs::read_to_string(path).unwrap(), "!base");
    fs::remove_dir_all(root).unwrap();
}
