use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

pub(super) const SCOPE_WALK_MAX_FILES: usize = 100;

pub(super) const SCOPE_WALK_MAX_DEPTH: usize = 12;

pub(super) const SCOPE_WALK_DEFAULT_TIMEOUT_MS: u64 = 200;

const SCOPE_WALK_SKIP_DIRS: &[&str] = &["target", "node_modules"];

fn is_source_extension(ext: &str) -> bool {
    // Every registered language (code + markup/data/docs) plus `conf` for
    // shell-rc style config files. `txt` is intentionally excluded — the
    // swarm scope walker treats note files as irrelevant context, even
    // though the file-watcher tracks them for buffer-reload.
    nit_core::languages::is_supported_extension(ext) || ext == "conf"
}

// `Path::extension()` returns `None` for `.zshrc` (the whole basename is the
// file name), so dotfile-style sources need a filename match. `Makefile` /
// `Dockerfile` / `Cargo.toml` / `Gemfile` / `Rakefile` are already filename
// entries in the central languages table; only the shell-rc set lives here.
fn is_source_filename(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if nit_core::languages::detect_by_filename(&lower).is_some() {
        return true;
    }
    matches!(
        name,
        ".zshrc"
            | ".zshenv"
            | ".zprofile"
            | ".bashrc"
            | ".bash_profile"
            | ".profile"
            | ".tmux.conf"
            | ".vimrc"
            | ".gvimrc"
    )
}

/// All writers, prompts and views must agree on the directory. Replacing
/// punctuation with '_' aliases unrelated tasks. Case and Unicode folding
/// on some filesystems can do the same. Reserve '~' for encoded names.
pub(crate) fn task_directory(id: &str) -> std::borrow::Cow<'_, str> {
    let stem = id.split('.').next().unwrap_or_default();
    let device = matches!(stem, "con" | "prn" | "aux" | "nul")
        || matches!(
            stem.as_bytes(),
            [b'c', b'o', b'm', b'0'..=b'9'] | [b'l', b'p', b't', b'0'..=b'9']
        );
    if !stem.is_empty()
        && !device
        && !id.ends_with('.')
        && id.len() <= 255
        && id.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_' | b'.')
        })
    {
        return id.into();
    }
    format!("task~{}", &blake3::hash(id.as_bytes()).to_hex()[..32]).into()
}

/// Extract directory tokens from the operator prompt and enumerate their
/// source files. Result is alphabetically sorted and capped at
/// `SCOPE_WALK_MAX_FILES`.
///
/// The walk runs on a background thread; the foreground waits up to
/// `scope_walk_timeout()` (default 200 ms; override via
/// `NIT_SCOPE_WALK_TIMEOUT_MS`). On slow disks or pathological trees the
/// foreground returns an empty `Vec` so the UI never freezes — the walker
/// continues in the background and its result is discarded.
///
/// Directory tokens may carry a shell glob or trailing punctuation
/// (`plugins/*`, `plugins/**`, `plugins/`, `src/auth/*.py`, `plugins/*;`);
/// each is normalised down to its real directory prefix before resolution
/// (see `normalize_dir_token`).
///
/// When the prompt contains no path tokens at all (no token with `/`), the
/// walk falls back to `git diff --name-only` against the merge-base with
/// `main` (or `master`) so the verifier can scope to in-progress edits
/// instead of running `--workspace`. Empty when not a git repo or git is
/// unavailable. If the prompt DID name a path that simply failed to resolve,
/// the walk returns empty rather than git-diff — silently scoping to whatever
/// is dirty in the tree is a more misleading outcome than no scope at all.
pub(crate) fn enumerate_scope_files(workspace_root: &Path, prompt: &str) -> Vec<String> {
    let timeout = std::env::var("NIT_SCOPE_WALK_TIMEOUT_MS").ok();
    enumerate_scope_files_with_deadline(
        workspace_root,
        prompt,
        scope_walk_timeout(timeout.as_deref()),
    )
}

pub(crate) fn enumerate_scope_files_with_deadline(
    workspace_root: &Path,
    prompt: &str,
    deadline: Duration,
) -> Vec<String> {
    let prompt = prompt.to_owned();
    walk_with_deadline(workspace_root, deadline, move |root| {
        enumerate_scope_files_blocking(root, &prompt)
    })
}

/// Local chat hints only consider a named directory. Never use the swarm
/// fallback to unrelated working-tree changes. Limit directory entries as
/// well as files so even trees with no matching sources have bounded cost.
pub(crate) fn intake_directory_files(workspace_root: &Path, relative: &str) -> Vec<String> {
    let timeout = std::env::var("NIT_SCOPE_WALK_TIMEOUT_MS").ok();
    let deadline = scope_walk_timeout(timeout.as_deref()).min(Duration::from_millis(40));
    let relative = relative.to_owned();
    walk_with_deadline(workspace_root, deadline, move |root| {
        let mut dir = root.to_owned();
        for part in Path::new(&relative).components() {
            let std::path::Component::Normal(name) = part else {
                return Vec::new();
            };
            if name
                .to_str()
                .is_none_or(|s| s.starts_with('.') || SCOPE_WALK_SKIP_DIRS.contains(&s))
            {
                return Vec::new();
            }
            dir.push(name);
            if !dir.symlink_metadata().is_ok_and(|m| m.is_dir()) {
                return Vec::new();
            }
        }
        if dir == root {
            return Vec::new();
        }
        let mut files = Vec::new();
        let mut remaining = 256;
        collect_source_files(&dir, root, &mut files, 0, &mut remaining);
        if remaining == 0 {
            return Vec::new();
        }
        files.retain(|f| {
            Path::new(f)
                .file_name()
                .is_some_and(|n| !n.to_string_lossy().starts_with('.'))
        });
        files.sort();
        files
    })
}

#[cfg(test)]
thread_local! {
    static TEST_WALK_TIMEOUT: std::cell::Cell<Option<Duration>> = const { std::cell::Cell::new(None) };
}

// Exercise the full dispatch path without changing other tests' environment.
#[cfg(test)]
pub(crate) fn with_walk_timeout<T>(timeout: Duration, run: impl FnOnce() -> T) -> T {
    let previous = TEST_WALK_TIMEOUT.replace(Some(timeout));
    let result = run();
    TEST_WALK_TIMEOUT.set(previous);
    result
}

fn walk_with_deadline(
    workspace_root: &Path,
    deadline: Duration,
    walk: impl FnOnce(&Path) -> Vec<String> + Send + 'static,
) -> Vec<String> {
    #[cfg(test)]
    let deadline = TEST_WALK_TIMEOUT.get().unwrap_or(deadline);
    // `recv_timeout(Duration::ZERO)` races with the worker on fast machines
    // (the walker can deliver before the timeout fires), so short-circuit
    // before spawning when callers explicitly request "skip the walk".
    if deadline.is_zero() {
        return Vec::new();
    }
    let workspace_root = workspace_root.to_path_buf();
    let (tx, rx) = mpsc::channel();

    if thread::Builder::new()
        .name("nit-scope-walk".into())
        .spawn(move || {
            let result = walk(&workspace_root);
            let _ = tx.send(result);
        })
        .is_err()
    {
        // Spawn failure (fd exhaustion) → no-scope rather than block the UI
        // on a synchronous walk.
        return Vec::new();
    }

    rx.recv_timeout(deadline).unwrap_or_default()
}

// Result of scanning the operator prompt for directory tokens. Separates
// "no path-like tokens at all" (a read / verify prompt — safe to fall back to
// `git diff`) from "the operator named a path we could not resolve" (a
// `plugins/*` glob, a typo, a not-yet-created dir). A `git diff` fallback in
// the latter case silently scopes the mission to unrelated working-tree edits.
struct PromptDirScan {
    dirs: Vec<PathBuf>,
    // Tokens that looked like a path (`contains('/')`) but did not resolve to
    // a real directory after glob / punctuation normalisation.
    unresolved_path_tokens: usize,
}

fn enumerate_scope_files_blocking(workspace_root: &Path, prompt: &str) -> Vec<String> {
    let scan = collect_prompt_dirs(workspace_root, prompt);
    if scan.dirs.is_empty() {
        if scan.unresolved_path_tokens > 0 {
            // The operator clearly named a path (e.g. `plugins/*`) that did
            // not resolve. Falling back to `git diff` here would silently
            // scope the mission to whatever happens to be dirty in the tree —
            // the exact failure that makes a "refactor all of plugins/" run
            // quietly touch only the handful of files already changed. Return
            // empty so the planner / proposers survey from the operator
            // prompt instead of an unrelated scope.
            tracing::warn!(
                unresolved = scan.unresolved_path_tokens,
                "scope walk: path-like prompt token(s) did not resolve to a \
                 directory; skipping git-diff fallback to avoid a misleading scope"
            );
            return Vec::new();
        }
        // No path tokens at all. Fall back to the operator's working-tree
        // edits so the verifier still runs scoped commands instead of
        // collapsing to `--workspace --all-features`.
        return git_changed_scope_files(workspace_root);
    }

    let mut files = Vec::new();
    let mut remaining = usize::MAX;
    for dir in scan.dirs.iter() {
        collect_source_files(dir, workspace_root, &mut files, 0, &mut remaining);
        if files.len() >= SCOPE_WALK_MAX_FILES {
            break;
        }
    }
    files.sort();
    files.dedup();
    files.truncate(SCOPE_WALK_MAX_FILES);
    files
}

// Extract directory tokens from the operator prompt. A token is a candidate
// only when it contains `/` (an explicit path), so a bare English word like
// `state` can't spuriously match a `state/` dir. Operators routinely write
// shell globs (`plugins/*`, `plugins/**`, `src/auth/*.py`) and leave trailing
// punctuation (`plugins/*;`), none of which name a directory literally — each
// candidate is normalised to its real directory prefix before the `is_dir()`
// check, and path-like tokens that still don't resolve are counted so the
// caller can avoid the misleading `git diff` fallback.
fn collect_prompt_dirs(workspace_root: &Path, prompt: &str) -> PromptDirScan {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut unresolved_path_tokens = 0usize;
    for token in prompt.split_whitespace() {
        let token = token.trim_matches(|c: char| {
            matches!(c, ',' | '.' | '"' | '\'' | ';' | ':' | '`' | '(' | ')')
        });
        if token.is_empty() || !token.contains('/') {
            continue;
        }
        let Some(normalized) = normalize_dir_token(token) else {
            continue;
        };
        let candidate = workspace_root.join(&normalized);
        if candidate.is_dir() {
            dirs.push(candidate);
        } else {
            unresolved_path_tokens += 1;
        }
    }
    PromptDirScan {
        dirs,
        unresolved_path_tokens,
    }
}

// Peel trailing shell-glob and empty path segments off a path-like token so
// `plugins/*`, `plugins/**`, `plugins/`, and `src/auth/*.py` all collapse to
// the directory the operator meant (`plugins`, `plugins`, `plugins`,
// `src/auth`). Returns `None` when nothing usable remains (a bare `/` or
// `*/`). The caller has already confirmed the raw token contained `/`, so a
// single-segment result like `plugins` is still an intentional path token.
fn normalize_dir_token(token: &str) -> Option<String> {
    let mut segments: Vec<&str> = token.split('/').collect();
    while let Some(last) = segments.last() {
        if last.is_empty() || last.contains('*') || last.contains('?') {
            segments.pop();
        } else {
            break;
        }
    }
    let joined = segments.join("/");
    if joined.is_empty() {
        None
    } else {
        Some(joined)
    }
}

// Last-resort scope source: ask git which files changed in the current
// branch, starting from the merge-base with `main`/`master`. Filtered to
// the walk's accepted extensions, capped at `SCOPE_WALK_MAX_FILES`. Empty
// on any failure (not a git repo, git missing, no merge-base, garbled
// output) — caller treats empty as "no scope" and falls back to unscoped
// commands.
fn git_changed_scope_files(workspace_root: &Path) -> Vec<String> {
    let base = git_diff_base(workspace_root).unwrap_or_else(|| "HEAD".to_string());

    let output = Command::new("git")
        .args(["diff", "--name-only", "--relative", "-z", &base, "--"])
        .current_dir(workspace_root)
        .output();
    let Ok(output) = output else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    // Keep names relative to the directory Nit opened. Line-oriented
    // output quotes tabs and Unicode, and trimming changes legal names.
    let mut files: Vec<String> = output
        .stdout
        .split(|&byte| byte == 0)
        .filter_map(|name| std::str::from_utf8(name).ok())
        .filter(|line| !line.is_empty())
        .filter(|line| has_source_basename(line))
        .filter(|line| !line_is_in_skipped_dir(line))
        .filter(|line| workspace_root.join(line).exists())
        .map(String::from)
        .collect();
    files.sort();
    files.dedup();
    files.truncate(SCOPE_WALK_MAX_FILES);
    files
}

pub(super) fn has_source_basename(line: &str) -> bool {
    let path = Path::new(line);
    let ext_match = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(is_source_extension);
    let filename_match = path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(is_source_filename);
    ext_match || filename_match
}

// Skip files in directories the walk skips so the two sources stay
// consistent. Allow leaf files starting with `.` (dotfiles like .zshrc) —
// only intermediate dot-DIRS are skipped.
fn line_is_in_skipped_dir(line: &str) -> bool {
    let parts: Vec<&str> = line.split('/').collect();
    let dir_components: &[&str] = if parts.len() > 1 {
        &parts[..parts.len() - 1]
    } else {
        &[]
    };
    dir_components
        .iter()
        .any(|component| component.starts_with('.') || SCOPE_WALK_SKIP_DIRS.contains(component))
}

// Walk ancestors looking for `merge-base HEAD <branch>` against `main`,
// then `master`. `None` when neither exists; caller falls back to `HEAD`
// so we still catch uncommitted edits.
fn git_diff_base(workspace_root: &Path) -> Option<String> {
    for branch in ["main", "master"] {
        let output = Command::new("git")
            .args(["merge-base", "HEAD", branch])
            .current_dir(workspace_root)
            .output()
            .ok()?;
        if !output.status.success() {
            continue;
        }
        let sha = String::from_utf8(output.stdout).ok()?.trim().to_string();
        if !sha.is_empty() {
            return Some(sha);
        }
    }
    None
}

fn collect_source_files(
    dir: &Path,
    workspace_root: &Path,
    out: &mut Vec<String>,
    depth: usize,
    remaining: &mut usize,
) {
    if depth >= SCOPE_WALK_MAX_DEPTH || out.len() >= SCOPE_WALK_MAX_FILES {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries {
        if *remaining == 0 || out.len() >= SCOPE_WALK_MAX_FILES {
            return;
        }
        *remaining -= 1;
        let Ok(entry) = entry else { continue };
        // `symlink_metadata` does not follow symlinks: any symlink (including
        // self-loops or upward-pointing links) shows up as a symlink, not as
        // its target. This is the cycle guard — cheap and traversal-free.
        let Ok(meta) = entry.path().symlink_metadata() else {
            continue;
        };
        if meta.is_symlink() {
            continue;
        }
        let path = entry.path();
        if meta.is_dir() {
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                if name.starts_with('.') || SCOPE_WALK_SKIP_DIRS.contains(&name) {
                    continue;
                }
            }
            collect_source_files(&path, workspace_root, out, depth + 1, remaining);
        } else if meta.is_file() && has_source_basename_path(&path) {
            if let Ok(rel) = path.strip_prefix(workspace_root) {
                out.push(rel.display().to_string());
            }
        }
    }
}

fn has_source_basename_path(path: &Path) -> bool {
    has_source_basename(path.to_str().unwrap_or(""))
}

pub(super) fn scope_walk_timeout(raw: Option<&str>) -> Duration {
    let ms = raw
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(SCOPE_WALK_DEFAULT_TIMEOUT_MS);
    Duration::from_millis(ms)
}
