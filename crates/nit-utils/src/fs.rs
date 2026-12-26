use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

// `path.with_extension("tmp")` would turn `foo.json` into `foo.tmp`, so two
// concurrent writes that differ only by extension would race on the same
// sibling. A process-unique suffix avoids the collision without depending on
// clock resolution.
static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn tmp_sibling(path: &Path) -> PathBuf {
    let counter = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut name = path.as_os_str().to_os_string();
    name.push(format!(".tmp.{}.{counter}", std::process::id()));
    PathBuf::from(name)
}

struct TempGuard<'a>(Option<&'a Path>);

impl Drop for TempGuard<'_> {
    fn drop(&mut self) {
        if let Some(path) = self.0 {
            let _ = fs::remove_file(path);
        }
    }
}

// Take `writer` by value so the buffered bytes flush, then sync to disk, then
// rename — order matters for the durability contract. A `&mut` parameter would
// let a caller observe the file pre-flush.
fn commit(mut writer: BufWriter<File>, tmp_path: &Path, dest: &Path) -> io::Result<()> {
    writer.flush()?;
    writer.get_ref().sync_all()?;
    fs::rename(tmp_path, dest)
}

pub fn write_atomic<F>(path: &Path, f: F) -> io::Result<()>
where
    F: FnOnce(&mut BufWriter<File>) -> io::Result<()>,
{
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    let permissions = {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        match fs::symlink_metadata(path) {
            Ok(meta) if meta.is_file() => {
                let mode = meta.permissions().mode() & 0o777;
                options.mode(mode);
                Some(fs::Permissions::from_mode(mode))
            }
            Ok(_) => None,
            Err(err) if err.kind() == io::ErrorKind::NotFound => None,
            Err(err) => return Err(err),
        }
    };
    let (tmp_path, file) = loop {
        let candidate = tmp_sibling(path);
        match options.open(&candidate) {
            Ok(file) => break (candidate, file),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    };
    let mut guard = TempGuard(Some(&tmp_path));
    #[cfg(unix)]
    if let Some(permissions) = permissions {
        file.set_permissions(permissions)?;
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        copy_attributes(path, &file).map_err(|err| {
            io::Error::new(
                err.kind(),
                format!("cannot preserve extended attributes: {err}"),
            )
        })?;
    }
    let mut writer = BufWriter::new(file);

    f(&mut writer)?;
    commit(writer, &tmp_path, path)?;

    guard.0 = None;
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn copy_attributes(source: &Path, staged: &File) -> io::Result<()> {
    use xattr::FileExt;

    // Operate on the staged descriptor before sync and rename. If copying a
    // listed value fails, the old file stays intact and TempGuard cleans up.
    let names = match xattr::list(source) {
        Ok(names) => names,
        Err(err) if err.kind() == io::ErrorKind::Unsupported => return Ok(()),
        Err(err) => return Err(err),
    };
    for name in names {
        // Never transfer Linux capabilities or other system-managed data
        // onto newly edited bytes.
        #[cfg(target_os = "linux")]
        if !name.as_encoded_bytes().starts_with(b"user.") {
            continue;
        }
        if let Some(value) = xattr::get(source, &name)? {
            staged.set_xattr(&name, &value)?;
        }
    }
    Ok(())
}
