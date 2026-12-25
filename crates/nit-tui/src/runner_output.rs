//! Shared CLI streams and workspace paths for provider events.
use std::io::{Seek, Write};
use std::path::{Path, PathBuf};

/// A CLI that never reads a full pipe must not block our cancellation loop.
/// The unnamed file supplies the same newline and EOF as the old pipe.
pub(crate) fn prompt_input(prompt: &str) -> std::io::Result<std::fs::File> {
    let mut file = tempfile::tempfile()?;
    // Anonymous Linux files may inherit group/other read bits from the
    // process umask. Set the mode on the descriptor before writing a prompt.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    file.write_all(prompt.as_bytes())?;
    file.write_all(b"\n")?;
    file.rewind()?;
    Ok(file)
}

pub(crate) fn private_output_stream() -> std::io::Result<(std::fs::File, std::fs::File)> {
    let file = tempfile::NamedTempFile::new()?;
    Ok((file.reopen()?, file.reopen()?))
}

/// A moved or deleted file may no longer exist. Resolve the nearest existing
/// ancestor so a symlink cannot attribute another workspace's file to this one.
pub(crate) fn workspace_change(cwd: &Path, raw: &str) -> Option<PathBuf> {
    if raw.is_empty() || raw.chars().any(char::is_control) {
        return None;
    }
    let path = cwd.join(raw);
    if path
        .components()
        .any(|c| c == std::path::Component::ParentDir)
    {
        return None;
    }
    let root = cwd.canonicalize().ok()?;
    let ancestor = path.ancestors().find(|p| p.symlink_metadata().is_ok())?;
    let mut resolved = ancestor.canonicalize().ok()?;
    let suffix = path.strip_prefix(ancestor).ok()?;
    if !suffix.as_os_str().is_empty() {
        resolved.push(suffix);
    }
    (resolved != root && resolved.starts_with(&root)).then_some(resolved)
}
