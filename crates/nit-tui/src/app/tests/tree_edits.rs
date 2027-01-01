//! Drive the station's real input handlers, asynchronous worker and listings.
use super::*;

struct Tree {
    workspace: tempfile::TempDir,
    state: AppState,
    runner: FileTreeRunner,
    syntax: SyntaxRuntime,
    fuzzy: FuzzySearchRuntime,
    vitals: VitalsState,
}

impl Tree {
    fn new() -> Self {
        let workspace = tempfile::tempdir().unwrap();
        let mut state = state_for_test();
        state.workspace_root = workspace.path().to_path_buf();
        state.file_tree.root = state.workspace_root.clone();
        state.center_tab = Some(nit_core::StationCenterTab::Chat);
        state.focus_file_tree();
        let config = state.settings.highlight.clone();
        Self {
            workspace,
            state,
            runner: FileTreeRunner::spawn(),
            syntax: SyntaxRuntime::new(config.clone()),
            fuzzy: FuzzySearchRuntime::new(&Theme::default(), config),
            vitals: VitalsState::default(),
        }
    }

    fn wait(&mut self, ready: impl Fn(&AppState) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            file_tree_tick(&mut self.state, &self.runner);
            drain_tree_events(&mut self.state, &self.runner, &mut self.vitals);
            if ready(&self.state) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "tree did not settle: {:?} {:?}",
                self.state.status,
                self.state.file_tree.rows
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn wait_for_entry(&mut self, name: &str) {
        let path = self.workspace.path().join(name);
        self.wait(|state| state.file_tree.rows.iter().any(|row| row.path == path));
    }

    fn key(&mut self, key: KeyCode) {
        assert!(handle_file_tree_key(
            &KeyEvent::new(key, KeyModifiers::NONE),
            &mut self.state,
            &mut self.syntax,
            ratatui::layout::Rect::new(0, 0, 34, 14),
        ));
    }

    fn paste(&mut self, text: &str) {
        assert!(handle_paste_event(
            text,
            &mut self.state,
            &mut self.syntax,
            &mut self.fuzzy,
            &mut self.vitals
        ));
    }

    fn submit(&mut self, action: char, name: &str) {
        self.key(KeyCode::Char(action));
        self.paste(name);
        assert_eq!(self.state.file_tree.prompt.as_ref().unwrap().input, name);
        self.key(KeyCode::Enter);
        assert!(self.state.file_tree.prompt.as_ref().unwrap().submitted);
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        self.runner.shutdown();
        self.fuzzy.shutdown();
    }
}

#[test]
fn home_selects_root_for_sibling_directories_and_files() {
    let mut tree = Tree::new();
    tree.wait(|state| state.file_tree.cache.contains_key(&state.workspace_root));
    tree.submit('N', "src");
    tree.wait_for_entry("src");
    assert_eq!(
        file_tree::selected_path(&tree.state),
        tree.workspace.path().join("src")
    );
    tree.key(KeyCode::Home);
    assert_eq!(file_tree::selected_path(&tree.state), tree.workspace.path());
    tree.key(KeyCode::Char('r'));
    assert!(tree.state.file_tree.prompt.is_none());
    tree.submit('N', "tests");
    tree.wait_for_entry("tests");
    tree.key(KeyCode::Home);
    tree.submit('n', "README.md");
    tree.wait_for_entry("README.md");
    assert!(tree.workspace.path().join("tests").is_dir());
    assert!(tree.workspace.path().join("README.md").is_file());
    assert!(!tree.workspace.path().join("src/tests").exists());
    tree.key(KeyCode::Down);
    tree.key(KeyCode::Enter);
    tree.submit('n', "main.rs");
    tree.wait_for_entry("src/main.rs");
}

#[test]
fn refreshing_a_scrolled_folder_keeps_the_selected_file_and_its_screen_row() {
    let mut tree = Tree::new();
    let src = tree.workspace.path().join("src");
    fs::create_dir(&src).unwrap();
    for n in 0..30 {
        fs::write(src.join(format!("sample-{n:02}.rs")), "").unwrap();
    }
    fs::write(src.join(".env"), "").unwrap();
    tree.wait_for_entry("src");
    tree.key(KeyCode::Enter);
    tree.wait_for_entry("src/sample-29.rs");
    tree.key(KeyCode::End);
    let screen_row =
        |tree: &Tree| tree.state.file_tree.selected - tree.state.file_tree.scroll_offset;
    let row = screen_row(&tree);
    assert!(tree.state.file_tree.scroll_offset > 0);
    tree.key(KeyCode::Char('.'));
    tree.wait_for_entry("src/.env");
    assert_eq!(
        file_tree::selected_path(&tree.state),
        src.join("sample-29.rs")
    );
    assert_eq!(screen_row(&tree), row);
    tree.key(KeyCode::Char('i'));
    assert_eq!(
        file_tree::selected_path(&tree.state),
        src.join("sample-29.rs")
    );

    fs::write(src.join("first.rs"), "").unwrap();
    tree.key(KeyCode::Char('R'));
    tree.key(KeyCode::Up);
    tree.wait_for_entry("src/first.rs");
    assert_eq!(
        file_tree::selected_path(&tree.state),
        src.join("sample-28.rs")
    );
    assert_eq!(screen_row(&tree), row - 1);
}

#[test]
fn hiding_an_expanded_ignored_folder_clears_descendants_and_keeps_home() {
    let mut tree = Tree::new();
    let root = tree.workspace.path().to_owned();
    assert!(std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&root)
        .status()
        .unwrap()
        .success());
    let ignored = root.join("generated");
    fs::create_dir(&ignored).unwrap();
    fs::write(ignored.join("temp.txt"), "").unwrap();
    fs::write(root.join(".gitignore"), "generated/\n").unwrap();
    fs::write(root.join("README.md"), "").unwrap();
    tree.wait_for_entry("README.md");
    tree.key(KeyCode::Home);
    tree.key(KeyCode::Char('i'));
    tree.wait_for_entry("generated");
    assert_eq!(file_tree::selected_path(&tree.state), root);
    tree.key(KeyCode::Down);
    tree.key(KeyCode::Enter);
    tree.wait_for_entry("generated/temp.txt");
    tree.key(KeyCode::Home);
    tree.key(KeyCode::Char('i'));
    tree.wait(|s| s.file_tree.has_ignored && s.file_tree.rows.len() == 2);
    assert_eq!(file_tree::selected_path(&tree.state), root);
    assert!(tree.state.file_tree.expanded_dirs.is_empty());
    assert!(!tree.state.file_tree.cache.contains_key(&ignored));
}

#[test]
fn selection_follows_renames_across_siblings_unless_the_user_moved() {
    let mut tree = Tree::new();
    let root = tree.workspace.path().to_owned();
    for name in ["a", "b", "c"] {
        fs::write(root.join(name), "").unwrap();
    }
    tree.wait_for_entry("b");
    tree.key(KeyCode::Down);
    tree.submit('r', "z");
    tree.wait(|s| s.file_tree.rows.last().unwrap().path == root.join("z"));
    assert_eq!(file_tree::selected_path(&tree.state), root.join("z"));
    tree.submit('r', "aa");
    assert!(file_tree_tick(&mut tree.state, &tree.runner));
    tree.key(KeyCode::Up);
    tree.wait(|s| s.file_tree.rows[2].path == root.join("aa"));
    assert_eq!(file_tree::selected_path(&tree.state), root.join("c"));
}

#[test]
fn renamed_folder_keeps_nested_expansions_and_collapse_drops_only_its_children() {
    let mut tree = Tree::new();
    let root = tree.workspace.path().to_owned();
    fs::create_dir_all(root.join("src/sub")).unwrap();
    fs::write(root.join("src/sub/main.rs"), "").unwrap();
    fs::write(root.join("other.rs"), "").unwrap();
    tree.wait_for_entry("src");
    tree.key(KeyCode::Enter);
    tree.wait_for_entry("src/sub");
    tree.key(KeyCode::Down);
    tree.key(KeyCode::Enter);
    tree.wait_for_entry("src/sub/main.rs");
    tree.key(KeyCode::Up);
    tree.submit('r', "lib");
    tree.wait_for_entry("lib/sub/main.rs");
    assert_eq!(file_tree::selected_path(&tree.state), root.join("lib"));
    assert!(!tree.state.file_tree.cache.contains_key(&root.join("src")));
    tree.key(KeyCode::Enter);
    assert!(tree.state.file_tree.expanded_dirs.is_empty());
    assert_eq!(tree.state.file_tree.rows.len(), 3);
    tree.key(KeyCode::Down);
    assert_eq!(file_tree::selected_path(&tree.state), root.join("other.rs"));
}

#[test]
fn paste_in_name_prompt_only_commits_on_enter_and_rejects_control_characters() {
    let mut tree = Tree::new();
    tree.wait(|state| state.file_tree.cache.contains_key(&state.workspace_root));
    tree.key(KeyCode::Char('n'));
    tree.key(KeyCode::Char('c'));
    tree.paste("afé.txt");
    tree.paste("unsafe\nname");
    assert_eq!(
        tree.state.file_tree.prompt.as_ref().unwrap().input,
        "café.txt"
    );
    assert!(!file_tree_tick(&mut tree.state, &tree.runner));
    assert!(!tree.workspace.path().join("café.txt").exists());
    tree.key(KeyCode::Esc);
    assert!(tree.state.file_tree.prompt.is_none());
    tree.submit('n', "PASTE-NAME.txt");
    tree.paste("extra");
    tree.key(KeyCode::Char('x'));
    tree.wait_for_entry("PASTE-NAME.txt");
    assert_eq!(tree.state.editor_buffer().content_as_string(), "");
    assert!(!tree.workspace.path().join("café.txt").exists());
}

#[test]
fn case_only_rename_changes_directory_entry_spelling() {
    let mut tree = Tree::new();
    fs::write(tree.workspace.path().join("module.rs"), "base").unwrap();
    tree.wait_for_entry("module.rs");
    tree.submit('r', "Module.rs");
    tree.wait_for_entry("Module.rs");
    assert_eq!(
        fs::read_to_string(tree.workspace.path().join("Module.rs")).unwrap(),
        "base"
    );
    assert!(!fs::read_dir(tree.workspace.path())
        .unwrap()
        .any(|e| e.unwrap().file_name() == "module.rs"));
}

#[test]
fn dirty_editor_follows_rename_even_if_tree_refreshes_before_acknowledgement() {
    let mut tree = Tree::new();
    let old = tree.workspace.path().join("old.txt");
    let new = tree.workspace.path().join("after.txt");
    fs::write(&old, "base").unwrap();
    tree.wait_for_entry("old.txt");
    tree.key(KeyCode::Enter);
    let id = tree.state.editor_buffer().document_id();
    tree.state.editor_buffer_mut().insert_str("edited-");
    tree.state.focus_file_tree();
    tree.submit('r', "after.txt");
    assert!(file_tree_tick(&mut tree.state, &tree.runner));
    assert!(tree.state.file_tree.pending_rename.is_some());
    nit_core::apply_action(&mut tree.state, Action::Save);
    assert!(tree
        .state
        .status
        .as_deref()
        .unwrap()
        .contains("during rename"));
    assert!(tree.state.editor_buffer().is_dirty());
    tree.key(KeyCode::Char('R'));
    tree.wait_for_entry("after.txt");
    assert!(tree.state.file_tree.pending_rename.is_none());
    assert_eq!(tree.state.editor_buffer().path(), Some(&new));
    assert_eq!(tree.state.editor_buffer().document_id(), id);
    assert_eq!(tree.state.editor_buffer().name(), "after.txt");
    assert!(tree.state.editor_buffer().is_dirty());
    assert_eq!(fs::read_to_string(&new).unwrap(), "base");
    tree.key(KeyCode::Esc);
    nit_core::apply_action(&mut tree.state, Action::Save);
    assert_eq!(fs::read_to_string(&new).unwrap(), "edited-base");
    assert!(!old.exists());
    assert!(tree.state.editor_buffer_mut().undo());
    assert_eq!(tree.state.editor_buffer().content_as_string(), "base");
}

#[test]
fn directory_rename_retargets_active_and_inactive_children_only() {
    let mut tree = Tree::new();
    let root = tree.workspace.path().to_path_buf();
    fs::create_dir_all(root.join("src/nested")).unwrap();
    let names = ["src-other.txt", "src/a.txt", "src/nested/b.txt"];
    for name in names {
        let path = root.join(name);
        fs::write(&path, "base").unwrap();
        nit_core::apply_action(&mut tree.state, Action::OpenFile(path));
        tree.state.editor_buffer_mut().insert_char('!');
    }
    tree.state.focus_file_tree();
    tree.wait_for_entry("src");
    tree.submit('r', "lib");
    tree.wait_for_entry("lib");
    for name in ["lib/nested/b.txt", "lib/a.txt", "src-other.txt"] {
        let path = root.join(name);
        nit_core::apply_action(&mut tree.state, Action::OpenFile(path.clone()));
        assert!(tree.state.editor_buffer().is_dirty(), "{name}");
        nit_core::apply_action(&mut tree.state, Action::Save);
        assert_eq!(fs::read_to_string(path).unwrap(), "!base");
    }
    assert_eq!(tree.state.buffers.len(), 4);
    assert!(!root.join("src").exists());
}

#[test]
fn failed_worker_rename_leaves_the_editor_on_the_source() {
    let mut tree = Tree::new();
    let old = tree.workspace.path().join("old.txt");
    let other = tree.workspace.path().join("occupied.txt");
    fs::write(&old, "base").unwrap();
    tree.wait_for_entry("old.txt");
    tree.key(KeyCode::Enter);
    tree.state.editor_buffer_mut().insert_char('!');
    tree.state.focus_file_tree();
    tree.submit('r', "occupied.txt");
    // The destination appears after validation but before worker dispatch.
    fs::write(&other, "peer").unwrap();
    tree.wait(|state| state.file_tree.pending_rename.is_none());
    assert!(tree
        .state
        .status
        .as_deref()
        .unwrap()
        .contains("already exists"));
    assert_eq!(tree.state.editor_buffer().path(), Some(&old));
    assert!(tree.state.editor_buffer().is_dirty());
    nit_core::apply_action(&mut tree.state, Action::Save);
    assert_eq!(fs::read_to_string(old).unwrap(), "!base");
    assert_eq!(fs::read_to_string(other).unwrap(), "peer");
}

#[test]
fn removed_destinations_held_by_open_documents_block_file_and_directory_rename() {
    for child in ["", "nested/child.txt"] {
        let mut tree = Tree::new();
        let root = tree.workspace.path().to_path_buf();
        let source = root.join("a");
        let destination = root.join("b");
        let (old, held) = if child.is_empty() {
            (source.clone(), destination.clone())
        } else {
            fs::create_dir_all(source.join("nested")).unwrap();
            fs::create_dir_all(destination.join("nested")).unwrap();
            (source.join(child), destination.join(child))
        };
        fs::write(&old, "first").unwrap();
        fs::write(&held, "second").unwrap();
        for path in [&old, &held] {
            nit_core::apply_action(&mut tree.state, Action::OpenFile(path.clone()));
            tree.state.editor_buffer_mut().insert_char('!');
        }
        if child.is_empty() {
            fs::remove_file(&held).unwrap();
        } else {
            fs::remove_dir_all(&destination).unwrap();
        }
        tree.state.focus_file_tree();
        tree.wait_for_entry("a");
        tree.submit('r', "b");
        assert!(file_tree_tick(&mut tree.state, &tree.runner));
        assert!(tree
            .state
            .status
            .as_deref()
            .unwrap()
            .contains("open in another buffer"));
        assert!(!tree.state.file_tree.prompt.as_ref().unwrap().submitted);
        assert!(tree.state.file_tree.pending_rename.is_none());
        assert_eq!(tree.state.editor_buffer().path(), Some(&held));
        assert_eq!(tree.state.editor_buffer().content_as_string(), "!second");
        assert_eq!(tree.state.buffers[0].path(), Some(&old));
        assert_eq!(tree.state.buffers[0].content_as_string(), "!first");
        assert_eq!(fs::read_to_string(old).unwrap(), "first");
        assert!(!destination.exists());
    }
}

#[test]
fn horizontal_keys_follow_the_tree_without_opening_files_or_skipping_empty_folders() {
    let mut tree = Tree::new();
    let root = tree.workspace.path().to_path_buf();
    fs::create_dir_all(root.join("src/empty")).unwrap();
    fs::write(root.join("src/lib.rs"), "").unwrap();
    fs::write(root.join("README.md"), "").unwrap();
    tree.wait_for_entry("src");
    tree.key(KeyCode::Home);
    tree.key(KeyCode::Right);
    assert_eq!(file_tree::selected_path(&tree.state), root.join("src"));
    tree.key(KeyCode::Char('l'));
    tree.wait_for_entry("src/lib.rs");
    tree.key(KeyCode::Right);
    tree.key(KeyCode::Right);
    tree.key(KeyCode::Right);
    tree.wait(|s| s.file_tree.cache.contains_key(&root.join("src/empty")));
    tree.key(KeyCode::Char('l'));
    assert_eq!(
        file_tree::selected_path(&tree.state),
        root.join("src/empty")
    );
    tree.key(KeyCode::Left);
    assert!(!tree
        .state
        .file_tree
        .expanded_dirs
        .contains(&root.join("src/empty")));
    tree.key(KeyCode::Down);
    tree.key(KeyCode::Char('l'));
    assert_eq!(
        file_tree::selected_path(&tree.state),
        root.join("src/lib.rs")
    );
    assert!(tree.state.station_chat_center());
    tree.key(KeyCode::Char('h'));
    assert_eq!(file_tree::selected_path(&tree.state), root.join("src"));
    tree.key(KeyCode::Left);
    assert!(tree.state.file_tree.expanded_dirs.is_empty());
    tree.key(KeyCode::Char('h'));
    assert_eq!(file_tree::selected_path(&tree.state), root);
}
