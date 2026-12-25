use crate::buffer::Buffer;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Seek};
use std::path::Path;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum IoError {
    #[error("buffer has no path")]
    MissingPath,
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

pub type Result<T> = std::result::Result<T, IoError>;

pub fn load_to_string(path: &Path) -> Result<String> {
    if !fs::metadata(path)?.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "expected a regular file").into());
    }
    let mut file = File::open(path)?;
    let mut buf = String::new();
    file.read_to_string(&mut buf)?;
    Ok(buf)
}

pub fn save_buffer(buffer: &Buffer) -> Result<()> {
    let path = buffer.path().ok_or(IoError::MissingPath)?;
    // Opening a symlink reads its target. Saving should update the same file.
    let target;
    let path = if path.is_symlink() {
        target = path.canonicalize()?;
        &target
    } else {
        path
    };
    let before = save_target(path)?;
    if before.is_some() {
        verify_contents(path, buffer)?;
    }
    nit_utils::fs::write_atomic(path, |w| {
        buffer.rope_ref().write_to(w)?;
        // Catch replacements during comparison or staging. This is still a
        // best-effort check, not a filesystem compare-and-swap at rename.
        if save_target(path)? != before {
            return Err(io::Error::other(CHANGED_ON_DISK));
        }
        Ok(())
    })?;
    Ok(())
}

const CHANGED_ON_DISK: &str = "file changed on disk. Review the changes before saving";

#[derive(PartialEq)]
struct SaveTarget {
    len: u64,
    modified: Option<std::time::SystemTime>,
    permissions: fs::Permissions,
    #[cfg(unix)]
    identity: (u64, u64, i64, i64),
}

fn save_target(path: &Path) -> io::Result<Option<SaveTarget>> {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;

    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    };
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a regular file",
        ));
    }
    if metadata.permissions().readonly() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "file is read-only",
        ));
    }
    #[cfg(unix)]
    if metadata.nlink() > 1 {
        return Err(io::Error::other(
            "saving would break a hard link. Save under a different name",
        ));
    }
    Ok(Some(SaveTarget {
        len: metadata.len(),
        modified: metadata.modified().ok(),
        permissions: metadata.permissions(),
        #[cfg(unix)]
        identity: (
            metadata.dev(),
            metadata.ino(),
            metadata.ctime(),
            metadata.ctime_nsec(),
        ),
    }))
}

fn verify_contents(path: &Path, buffer: &Buffer) -> io::Result<()> {
    // Atomic rename only needs write access to the directory. Check effective
    // access to the file itself without truncating it, including ACLs.
    let mut file = File::options().read(true).write(true).open(path)?;
    if matches_file(&mut file, buffer.saved_rope_ref())? {
        return Ok(());
    }
    // Another writer may have independently saved the same edit.
    if buffer.is_dirty() {
        file.rewind()?;
        if matches_file(&mut file, buffer.rope_ref())? {
            return Ok(());
        }
    }
    Err(io::Error::other(CHANGED_ON_DISK))
}

/// A shared copy of the saved text for the background watcher's first read.
/// Keeping only the rope avoids copying the editor's history and selections.
pub struct SavedSnapshot {
    saved: ropey::Rope,
    was_present: bool,
}

impl SavedSnapshot {
    pub fn capture(buffer: &Buffer) -> Self {
        Self {
            saved: buffer.saved_rope_ref().clone(),
            was_present: buffer.disk_present == Some(true),
        }
    }

    pub fn changed(&self, path: &Path) -> bool {
        match fs::metadata(path) {
            Ok(meta) if meta.is_file() => {
                !self.was_present
                    || File::open(path)
                        .and_then(|mut file| matches_file(&mut file, &self.saved))
                        .is_ok_and(|matches| !matches)
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => self.was_present,
            _ => false,
        }
    }
}

// Compare exact bytes even when the watcher missed an edit or couldn't
// decode it. Neither line hashes nor timestamps distinguish every edit.
fn matches_file(file: &mut File, rope: &ropey::Rope) -> io::Result<bool> {
    if file.metadata()?.len() != rope.len_bytes() as u64 {
        return Ok(false);
    }
    let mut reader = BufReader::new(file);
    for chunk in rope.chunks() {
        let mut bytes = chunk.as_bytes();
        while !bytes.is_empty() {
            let data = reader.fill_buf()?;
            let n = bytes.len().min(data.len());
            if n == 0 || bytes[..n] != data[..n] {
                return Ok(false);
            }
            reader.consume(n);
            bytes = &bytes[n..];
        }
    }
    Ok(reader.fill_buf()?.is_empty())
}
