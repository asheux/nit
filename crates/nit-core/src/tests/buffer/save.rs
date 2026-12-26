use super::{Buffer, ReloadOutcome};
use crate::{apply_action, Action, AppState};
use std::{fs, path::PathBuf};

struct Fixture(PathBuf);

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn editor() -> (Fixture, PathBuf, AppState) {
    let root = Fixture(crate::test_helpers::temp_dir("buffer-save"));
    let path = root.0.join("sample.txt");
    fs::write(&path, "base").unwrap();
    let state = AppState::new(
        root.0.clone(),
        Buffer::from_str("sample.txt", "base", Some(path.clone())),
        Buffer::empty("notes", None),
    );
    (root, path, state)
}

fn write_command(state: &mut AppState) {
    apply_action(state, Action::CommandPromptOpen);
    apply_action(state, Action::CommandPromptInput('w'));
    apply_action(state, Action::CommandPromptExecute);
}

#[test]
fn clean_save_preserves_non_utf8_replacement_and_reports_conflict() {
    let (_dir, path, mut state) = editor();
    let binary = [0xff, 0xfe, b'x', 0];
    fs::write(&path, binary).unwrap();
    let outcome = state.editor_buffer_mut().reload_if_clean();
    write_command(&mut state);
    assert_eq!(fs::read(&path).unwrap(), binary);
    assert_eq!(outcome, ReloadOutcome::Conflict);
    assert!(state.status.unwrap().contains("changed on disk"));
}

#[test]
fn dirty_save_checks_for_external_edits_even_before_watcher_runs() {
    let (_dir, path, mut state) = editor();
    state.editor_buffer_mut().insert_char('!');
    fs::write(&path, "peer").unwrap();
    apply_action(&mut state, Action::Save);
    assert_eq!(fs::read_to_string(&path).unwrap(), "peer");
    assert_eq!(state.editor_buffer().content_as_string(), "!base");
    assert!(state.editor_buffer().is_dirty());
    assert!(state.status.unwrap().contains("changed on disk"));
}

#[test]
fn save_refuses_read_only_file_even_in_writable_directory() {
    let (_dir, path, mut state) = editor();
    let original = fs::metadata(&path).unwrap().permissions();
    let mut permissions = original.clone();
    permissions.set_readonly(true);
    fs::set_permissions(&path, permissions).unwrap();
    state.editor_buffer_mut().insert_char('!');
    write_command(&mut state);
    let still_readonly = fs::metadata(&path).unwrap().permissions().readonly();
    fs::set_permissions(&path, original).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "base");
    assert!(still_readonly);
    assert!(state.editor_buffer().is_dirty());
    assert!(state.status.unwrap().contains("read-only"));
}

#[cfg(unix)]
#[test]
fn save_does_not_detach_hard_link() {
    use std::os::unix::fs::MetadataExt;
    let (dir, path, mut state) = editor();
    let alias = dir.0.join("alias.txt");
    fs::hard_link(&path, &alias).unwrap();
    state.editor_buffer_mut().insert_char('!');
    write_command(&mut state);
    assert_eq!(
        path.metadata().unwrap().ino(),
        alias.metadata().unwrap().ino()
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), "base");
    assert!(state.editor_buffer().is_dirty());
    assert!(state.status.unwrap().contains("hard link"));
}

#[test]
fn clean_and_repeated_saves_advance_the_disk_snapshot() {
    let (_dir, path, mut state) = editor();
    write_command(&mut state);
    assert_eq!(state.status.as_deref(), Some("Saved"));
    for c in ['a', 'b'] {
        state.editor_buffer_mut().insert_char(c);
        write_command(&mut state);
        assert!(!state.editor_buffer().is_dirty());
    }
    assert_eq!(fs::read_to_string(path).unwrap(), "abbase");
}

#[cfg(unix)]
#[test]
fn symlink_saves_preserve_link_and_target_mode() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let (dir, path, mut state) = editor();
    let link = dir.0.join("link");
    symlink(&path, &link).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    state.editor_buffer_mut().set_path(link.clone());
    state.editor_buffer_mut().insert_char('!');
    write_command(&mut state);
    assert!(link.is_symlink());
    assert_eq!(fs::read_to_string(&path).unwrap(), "!base");
    assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o700);
}

#[test]
fn new_file_and_multichunk_saves_compare_exact_bytes() {
    let (dir, _, _) = editor();
    let path = dir.0.join("new.txt");
    let mut buffer = Buffer::empty("new.txt", Some(path.clone()));
    let content = "界\r\n".repeat(5_000);
    buffer.insert_str(&content);
    crate::save_buffer(&buffer).unwrap();
    buffer.mark_clean();
    buffer.insert_char('!');
    crate::save_buffer(&buffer).unwrap();
    buffer.mark_clean();
    assert_eq!(fs::read_to_string(&path).unwrap(), format!("{content}!"));
    let changed = format!("{content}!").replacen("\r\n", "\n\r", 1);
    fs::write(&path, &changed).unwrap();
    assert!(crate::save_buffer(&buffer).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), changed);
}

#[test]
fn independently_saved_identical_edit_can_be_marked_clean() {
    let (_dir, path, mut state) = editor();
    state.editor_buffer_mut().insert_char('!');
    fs::write(&path, "!base").unwrap();
    write_command(&mut state);
    assert_eq!(state.status.as_deref(), Some("Saved"));
    assert!(!state.editor_buffer().is_dirty());
    assert_eq!(fs::read_to_string(&path).unwrap(), "!base");
}

#[test]
fn unattached_notes_cannot_fall_back_to_saving_an_editor() {
    let (_dir, path, mut state) = editor();
    state.editor_buffer_mut().insert_char('!');
    state.focus = crate::PaneId::Notes;
    state.notes_buffer_mut().insert_char('n');
    write_command(&mut state);
    assert!(state.status.as_deref().unwrap().contains("Scratchpad"));
    assert_eq!(fs::read_to_string(&path).unwrap(), "base");
    assert!(state.editor_buffer().is_dirty());
    assert!(state.notes_buffer().is_dirty());
    assert!(state.genome_save_eval_pending.is_none());
}

#[test]
fn scratchpad_write_quit_leaves_the_editor_open_and_dirty() {
    let (dir, path, mut state) = editor();
    let notes = dir.0.join("notes.md");
    *state.notes_buffer_mut() = Buffer::empty("notes", Some(notes.clone()));
    state.editor_buffer_mut().insert_char('!');
    state.focus = crate::PaneId::JobOutput;
    state.agents.dock_tab = crate::AgentOpsTab::Scratchpad;
    state.notes_buffer_mut().insert_char('n');
    apply_action(&mut state, Action::CommandPromptOpen);
    apply_action(&mut state, Action::CommandPromptInput('w'));
    apply_action(&mut state, Action::CommandPromptInput('q'));
    apply_action(&mut state, Action::CommandPromptExecute);
    assert_eq!(fs::read_to_string(&path).unwrap(), "base");
    assert_eq!(fs::read_to_string(notes).unwrap(), "n");
    assert_eq!(state.editor_buffer().content_as_string(), "!base");
    assert!(state.editor_buffer().is_dirty());
    assert!(!state.notes_buffer().is_dirty());
}

#[test]
fn deletion_keeps_the_snapshot_until_reappearance_or_save() {
    let (_dir, path, mut state) = editor();
    fs::remove_file(&path).unwrap();
    let buffer = state.editor_buffer_mut();
    assert_eq!(buffer.reload_if_clean(), ReloadOutcome::Unchanged);
    assert!(buffer.is_missing_on_disk());
    assert_eq!(buffer.content_as_string(), "base");
    assert!(!buffer.is_dirty());

    fs::write(&path, "base").unwrap();
    assert_eq!(buffer.reload_if_clean(), ReloadOutcome::Unchanged);
    assert!(!buffer.is_missing_on_disk());

    buffer.insert_char('!');
    fs::remove_file(&path).unwrap();
    assert_eq!(buffer.reload_if_clean(), ReloadOutcome::Conflict);
    assert!(buffer.is_missing_on_disk());
    fs::write(&path, "peer").unwrap();
    assert_eq!(buffer.reload_if_clean(), ReloadOutcome::Conflict);
    assert!(!buffer.is_missing_on_disk());
    assert!(buffer.is_dirty());
    assert_eq!(buffer.content_as_string(), "!base");

    fs::remove_file(&path).unwrap();
    buffer.reload_if_clean();
    write_command(&mut state);
    assert_eq!(fs::read_to_string(&path).unwrap(), "!base");
    assert!(!state.editor_buffer().is_missing_on_disk());

    let mut new_file = Buffer::empty("new", Some(path.with_file_name("new")));
    assert_eq!(new_file.reload_if_clean(), ReloadOutcome::Unchanged);
    assert!(!new_file.is_missing_on_disk());
}

#[test]
fn split_and_save_preserves_crlf_bytes() {
    let (_dir, path, mut state) = editor();
    fs::write(&path, b"alpha\r\nbeta\r\n").unwrap();
    assert!(state.editor_buffer_mut().reload_from_disk());
    state.editor_buffer_mut().cursor.col = 2;
    apply_action(&mut state, Action::InsertNewline);
    write_command(&mut state);
    assert_eq!(fs::read(&path).unwrap(), b"al\r\npha\r\nbeta\r\n");
}
