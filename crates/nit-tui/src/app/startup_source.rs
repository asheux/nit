//! One bounded, read-only syntax sample when the workspace has no proof.
//! No checker or project program is started by this fallback.
use nit_core::genome_report::{analyze_function_scores, delta::is_generated};
use nit_core::AppState;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};

const MAX_FILES: usize = 32;
const MAX_FILE: u64 = 512 * 1024;
const MAX_BYTES: u64 = 4 * 1024 * 1024;

pub(super) fn start(state: &AppState) -> Receiver<String> {
    let root = state.workspace_root.clone();
    let ignored = state.gitignored_dirs.clone();
    let selected = state.editor_buffer().path().cloned();
    let (tx, rx) = mpsc::channel();
    let failure = tx.clone();
    if std::thread::Builder::new()
        .name("nit-startup-source".into())
        .spawn(move || {
            let paths = selected.iter().cloned().chain(
                crate::file_watcher::startup_files(&root, ignored)
                    .filter(|p| Some(p) != selected.as_ref()),
            );
            let _ = tx.send(check(&root, paths));
        })
        .is_err()
    {
        let _ = failure.send("Syntax check unavailable · no proof configured".into());
    }
    rx
}

fn check(root: &Path, paths: impl Iterator<Item = PathBuf>) -> String {
    let mut remaining = MAX_BYTES;
    let mut parsed = 0;
    let mut errors = 0;
    let mut skipped = 0;
    for path in paths.take(MAX_FILES) {
        let Some(text) = read_source(root, &path, &mut remaining) else {
            skipped += 1;
            continue;
        };
        match analyze_function_scores(&text, &path) {
            Ok(_) => parsed += 1,
            Err("syntax error") => errors += 1,
            Err(_) => skipped += 1,
        }
    }
    format!("Syntax sample · {parsed} parsed · {errors} errors · {skipped} skipped · no proof configured")
}

fn read_source(root: &Path, path: &Path, remaining: &mut u64) -> Option<String> {
    let meta = path.symlink_metadata().ok()?;
    let limit = MAX_FILE.min(*remaining);
    if !meta.is_file() || meta.len() > limit || !path.canonicalize().ok()?.starts_with(root) {
        return None;
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    *remaining = remaining.saturating_sub(bytes.len() as u64);
    if bytes.len() as u64 > limit || bytes.contains(&0) {
        return None;
    }
    let text = String::from_utf8(bytes).ok()?;
    (!is_generated(&text, path)).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_profile_runs_a_bounded_syntax_sample_without_claiming_a_proof() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        for (name, text) in [
            ("good.rs", "fn parse() {}"),
            ("broken.rs", "fn parse({"),
            ("skip.generated.rs", "fn generated() {}"),
        ] {
            std::fs::write(root.join(name), text).unwrap();
        }
        let result = check(&root, crate::file_watcher::startup_files(&root, Vec::new()));
        assert!(
            result.contains("1 parsed · 1 errors · 1 skipped · no proof configured"),
            "{result}"
        );
        let many = check(&root, std::iter::repeat(root.join("good.rs")));
        assert!(many.contains("32 parsed"));
    }
}
