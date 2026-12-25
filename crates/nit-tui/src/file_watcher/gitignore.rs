use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::path::Path;

// The walker can race with replacement of a directory entry. Do not follow
// a final link or block on a pipe swapped in after the initial metadata check.
pub(crate) fn open_regular(path: &Path) -> io::Result<File> {
    if !path.symlink_metadata()?.is_file() {
        return Err(io::Error::other("expected a regular file"));
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("file type changed"));
    }
    Ok(file)
}

/// Parse `.gitignore` at `workspace_root` and return simple directory names.
/// Handles only bare-name patterns; ignores globs, negations, and nested
/// `.gitignore` files. Public so startup can pre-populate
/// `AppState.gitignored_dirs`.
pub fn parse_gitignore_dirs(workspace_root: &Path) -> Vec<String> {
    let gitignore_path = workspace_root.join(".gitignore");
    const MAX_BYTES: u64 = 512 * 1024;
    let Ok(file) = open_regular(&gitignore_path) else {
        return Vec::new();
    };
    let mut content = String::new();
    if file
        .take(MAX_BYTES + 1)
        .read_to_string(&mut content)
        .is_err()
        || content.len() > MAX_BYTES as usize
    {
        return Vec::new();
    }
    content
        .lines()
        .filter_map(parse_gitignore_dir_line)
        .collect()
}

fn parse_gitignore_dir_line(raw: &str) -> Option<String> {
    let line = raw.trim();
    if line.is_empty()
        || line.starts_with('#')
        || line.starts_with('!')
        || line.contains('*')
        || line.contains('?')
    {
        return None;
    }
    let trimmed = line.strip_prefix('/').unwrap_or(line);
    let trimmed = trimmed.strip_suffix('/').unwrap_or(trimmed);
    if trimmed.is_empty() || trimmed.contains('/') {
        return None;
    }
    Some(trimmed.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oversized_rules_do_not_partially_exclude_paths() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".gitignore");
        std::fs::write(&path, "src/\n").unwrap();
        assert_eq!(parse_gitignore_dirs(dir.path()), ["src"]);
        std::fs::write(path, format!("src/\n{}", "x".repeat(512 * 1024))).unwrap();
        assert!(parse_gitignore_dirs(dir.path()).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn never_open_linked_or_special_rules() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".gitignore");
        let external = dir.path().join("other");
        std::fs::write(&external, "src/\n").unwrap();
        std::os::unix::fs::symlink(external, &path).unwrap();
        assert!(parse_gitignore_dirs(dir.path()).is_empty());
        std::fs::remove_file(&path).unwrap();
        let _socket = std::os::unix::net::UnixListener::bind(&path).unwrap();
        assert!(parse_gitignore_dirs(dir.path()).is_empty());
    }
}
