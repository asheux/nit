use std::path::{Path, PathBuf};

use nit_core::{AppState, FileTreeKind, FileTreeRow};

pub fn selected_path(state: &AppState) -> PathBuf {
    state
        .file_tree
        .rows
        .get(state.file_tree.selected)
        .map(|r| r.path.clone())
        .unwrap_or_else(|| state.file_tree.root.clone())
}

pub fn needed_dirs(state: &AppState) -> Vec<PathBuf> {
    let tree = &state.file_tree;
    let mut out = Vec::with_capacity(tree.expanded_dirs.len() + 1);
    out.push(tree.root.clone());
    out.extend(
        tree.expanded_dirs
            .iter()
            .filter(|dir| dir.starts_with(&tree.root) && dir.as_path() != tree.root)
            .cloned(),
    );
    out[1..].sort_unstable();
    out
}

pub fn clear_cache(state: &mut AppState) {
    refresh(state);
    let tree = &mut state.file_tree;
    tree.has_hidden = false;
    tree.has_ignored = false;
    tree.cache.clear();
    tree.rows.clear();
    tree.selected = 0;
    tree.scroll_offset = 0;
}

/// The generation change makes the worker reread all watched directories.
/// Keep the last snapshot until replacements arrive, including the user's
/// selection if they move while a nested directory is still being read.
pub(crate) fn refresh(state: &mut AppState) {
    let tree = &mut state.file_tree;
    tree.listings_scheduled = false;
    tree.watch_generation = tree.watch_generation.wrapping_add(1);
    tree.loading_dirs.clear();
}

pub fn rebuild_view(state: &mut AppState, preserve_path: Option<PathBuf>) {
    let root = state.file_tree.root.clone();
    let desired = preserve_path.unwrap_or_else(|| selected_path(state));

    if !state.file_tree.cache.contains_key(&root) {
        let rows = if state.file_tree.open {
            vec![placeholder_root_row(state, &root)]
        } else {
            Vec::new()
        };
        state.file_tree.rows = rows;
        state.file_tree.selected = 0;
        state.file_tree.scroll_offset = 0;
        return;
    }

    let mut rows = std::mem::take(&mut state.file_tree.rows);
    // Empty listings already target the root and have their own filter hints.
    // On first load keep Enter on the first child, with Home one row above it.
    let first_listing = rows.first().is_none_or(|r| r.kind == FileTreeKind::Loading);
    let children = state.file_tree.cache[&root].len();
    if children == 0 {
        rows.clear();
    } else {
        if rows
            .first()
            .is_none_or(|r| r.kind != FileTreeKind::Root || r.path != root)
        {
            rows.clear();
            rows.reserve(children + 1);
            rows.push(FileTreeRow {
                text: "./ Workspace root".into(),
                path: root.clone(),
                kind: FileTreeKind::Root,
                depth: 0,
            });
        }
        let count = append_dir(state, &root, 0, &mut rows, 1);
        rows.truncate(count);
    }

    let fallback_selected = state.file_tree.selected.min(rows.len().saturating_sub(1));
    let new_selected = if first_listing && desired == root && rows.len() > 1 {
        1
    } else if rows
        .get(fallback_selected)
        .is_some_and(|r| r.path == desired)
    {
        fallback_selected
    } else {
        rows.iter()
            .position(|r| r.path == desired)
            .unwrap_or(fallback_selected)
    };
    // Keep a scrolled selection on its screen row when siblings above it
    // change. The renderer clamps against the current viewport height.
    let tree = &mut state.file_tree;
    let screen_row = tree.selected.saturating_sub(tree.scroll_offset);
    if tree.scroll_offset != 0 {
        tree.scroll_offset = new_selected.saturating_sub(screen_row);
    }
    tree.selected = new_selected;
    tree.rows = rows;
}

fn placeholder_root_row(state: &AppState, root: &Path) -> FileTreeRow {
    let label = if state.file_tree.loading_dirs.contains(root) {
        format!("Loading {}", root.display())
    } else {
        format!("(empty) {}", root.display())
    };
    FileTreeRow {
        text: label,
        path: root.to_path_buf(),
        kind: FileTreeKind::Loading,
        depth: 0,
    }
}

fn append_dir(
    state: &AppState,
    dir: &Path,
    depth: usize,
    out: &mut Vec<FileTreeRow>,
    mut index: usize,
) -> usize {
    let Some(entries) = state.file_tree.cache.get(dir) else {
        return index;
    };
    for entry in entries {
        let kind = if entry.is_dir {
            FileTreeKind::Dir
        } else {
            FileTreeKind::File
        };
        // Reuse flattened rows across directory updates. Only the visible
        // rows need labels, icons and guides, which depend on pane width.
        if let Some(row) = out.get_mut(index) {
            if row.path.as_os_str() != entry.path.as_os_str() {
                row.path.clone_from(&entry.path);
            }
            row.kind = kind;
            row.depth = depth;
        } else {
            out.push(FileTreeRow {
                text: String::new(),
                path: entry.path.clone(),
                kind,
                depth,
            });
        }
        index += 1;
        if entry.is_dir && state.file_tree.expanded_dirs.contains(&entry.path) {
            index = append_dir(state, &entry.path, depth + 1, out, index);
        }
    }
    index
}
