use std::path::{Path, PathBuf};

use nit_core::Buffer;

mod files;
mod state_paths;

use files::load_file_buffer;

pub(crate) use state_paths::{export_legacy_notes_snapshot, load_notes};

pub(crate) fn open_target(path: Option<&Path>) -> anyhow::Result<(PathBuf, Buffer)> {
    match path {
        Some(p) if p.is_file() => {
            let absolute = std::path::absolute(p)?;
            let root = absolute
                .parent()
                .expect("file has a parent")
                .canonicalize()?;
            let file = root.join(absolute.file_name().expect("file has a name"));
            let buffer = load_file_buffer(&file, "untitled")?;
            Ok((root, buffer))
        }
        Some(p) if p.is_dir() => Ok((p.canonicalize()?, Buffer::empty("untitled", None))),
        None => Ok((std::env::current_dir()?, Buffer::empty("untitled", None))),
        Some(missing) => anyhow::bail!("path does not exist: {}", missing.display()),
    }
}

pub(crate) fn find_theme() -> Option<PathBuf> {
    let candidate = std::env::current_dir()
        .ok()?
        .join("assets/themes/devs.toml");
    candidate.exists().then_some(candidate)
}
