//! Successful probes are cached independently so a slow or failed backend
//! cannot delay or overwrite another's results. Ignore the combined v3
//! `agents_cache.json`, which could contain failures and empty model lists.

use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use nit_core::{BackendKind, BackendModelsMetadata};
use serde::{Deserialize, Serialize};

const SCHEMA_VERSION: u32 = 4;
const CACHE_TTL: Duration = Duration::from_secs(24 * 60 * 60);
const MAX_CACHE_BYTES: usize = 256 * 1024;

fn filename(backend: BackendKind) -> &'static str {
    match backend {
        BackendKind::Claude => "claude_models.json",
        BackendKind::Gemini => "gemini_models.json",
    }
}

#[derive(Serialize, Deserialize, PartialEq)]
pub(super) struct Binary {
    path: PathBuf,
    modified: SystemTime,
    len: u64,
}

impl Binary {
    pub(super) fn inspect(path: &Path) -> Option<Self> {
        // Follow CLI symlinks. Keep subsecond precision and check size even
        // on filesystems with coarse timestamps, without reading the binary.
        let path = std::path::absolute(path).ok()?;
        let info = fs::metadata(&path).ok()?;
        if !info.is_file() {
            return None;
        }
        Some(Self {
            path,
            modified: info.modified().ok()?,
            len: info.len(),
        })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProbeCache {
    schema_version: u32,
    probed_at: SystemTime,
    binary: Binary,
    models: Vec<String>,
    metadata: Option<BackendModelsMetadata>,
}

fn valid_models(models: &[String]) -> bool {
    !models.is_empty() && models.iter().all(|model| !model.trim().is_empty())
}

pub(super) fn load(
    backend: BackendKind,
    path: &Path,
) -> Option<(Vec<String>, Option<BackendModelsMetadata>)> {
    load_from(&nit_utils::paths::cache_dir()?, backend, path)
}

fn load_from(
    dir: &Path,
    backend: BackendKind,
    path: &Path,
) -> Option<(Vec<String>, Option<BackendModelsMetadata>)> {
    let file = dir.join(filename(backend));
    let info = fs::symlink_metadata(&file).ok()?;
    if !info.is_file() || info.len() > MAX_CACHE_BYTES as u64 {
        return None;
    }
    // Also bound the actual read in case the file changed after the stat.
    let mut bytes = Vec::with_capacity(info.len() as usize);
    fs::File::open(file)
        .ok()?
        .take(MAX_CACHE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > MAX_CACHE_BYTES {
        return None;
    }
    let cache: ProbeCache = serde_json::from_slice(&bytes).ok()?;
    if cache.schema_version != SCHEMA_VERSION
        || cache.probed_at.elapsed().ok()? >= CACHE_TTL
        || !valid_models(&cache.models)
        || cache.binary != Binary::inspect(path)?
    {
        return None;
    }
    Some((cache.models, cache.metadata))
}

pub(super) fn save(
    backend: BackendKind,
    path: &Path,
    models: &[String],
    metadata: Option<&BackendModelsMetadata>,
) {
    let Some(dir) = nit_utils::paths::cache_dir() else {
        return;
    };
    if let Err(err) = save_in(&dir, backend, path, models, metadata) {
        tracing::debug!(?backend, kind = ?err.kind(), "could not cache model list");
    }
}

fn save_in(
    dir: &Path,
    backend: BackendKind,
    path: &Path,
    models: &[String],
    metadata: Option<&BackendModelsMetadata>,
) -> io::Result<()> {
    if !valid_models(models) {
        return Ok(());
    }
    let Some(binary) = Binary::inspect(path) else {
        return Ok(());
    };
    let cache = ProbeCache {
        schema_version: SCHEMA_VERSION,
        probed_at: SystemTime::now(),
        binary,
        models: models.to_vec(),
        metadata: metadata.cloned(),
    };
    let bytes = serde_json::to_vec(&cache)?;
    if bytes.len() > MAX_CACHE_BYTES {
        return Ok(());
    }
    fs::create_dir_all(dir)?;
    nit_utils::fs::write_atomic(&dir.join(filename(backend)), |writer| {
        writer.write_all(&bytes)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use BackendKind::{Claude, Gemini};

    #[test]
    fn backend_caches_are_independent_and_preserve_efforts() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let path = dir.join("cli");
        fs::write(&path, b"binary").unwrap();
        let mut metadata = BackendModelsMetadata::default();
        metadata
            .supported_efforts
            .insert("opus".into(), vec!["custom".into()]);
        save_in(dir, Claude, &path, &["opus".into()], Some(&metadata)).unwrap();
        assert!(load_from(dir, Gemini, &path).is_none());

        save_in(dir, Gemini, &path, &["flash".into()], None).unwrap();
        save_in(dir, Claude, &path, &[], None).unwrap();
        let (models, metadata) = load_from(dir, Claude, &path).unwrap();
        assert_eq!(models, ["opus"]);
        assert_eq!(metadata.unwrap().supported_efforts["opus"], ["custom"]);
        assert_eq!(load_from(dir, Gemini, &path).unwrap().0, ["flash"]);
    }

    #[test]
    fn path_mtime_and_size_changes_each_invalidate_the_cache() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let path = dir.join("claude");
        let file = fs::File::create(&path).unwrap();
        let original = file.metadata().unwrap().modified().unwrap();
        save_in(dir, Claude, &path, &["opus".into()], None).unwrap();
        let other = dir.join("another-claude");
        fs::hard_link(&path, &other).unwrap();
        assert!(load_from(dir, Claude, &other).is_none());

        file.set_modified(original - Duration::from_secs(10))
            .unwrap();
        assert!(load_from(dir, Claude, &path).is_none());
        file.set_len(10).unwrap();
        file.set_modified(original).unwrap();
        assert!(load_from(dir, Claude, &path).is_none());
    }

    #[test]
    fn rejected_entries_are_cache_misses() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let path = dir.join("claude");
        fs::write(&path, b"binary").unwrap();
        let cache = dir.join(filename(Claude));
        let mut entry = ProbeCache {
            schema_version: SCHEMA_VERSION,
            probed_at: SystemTime::now(),
            binary: Binary::inspect(&path).unwrap(),
            models: vec!["opus".into()],
            metadata: None,
        };
        let hit = |entry: &ProbeCache| {
            fs::write(&cache, serde_json::to_vec(entry).unwrap()).unwrap();
            load_from(dir, Claude, &path).is_some()
        };
        assert!(hit(&entry));
        entry.probed_at -= CACHE_TTL;
        assert!(!hit(&entry));
        entry.probed_at = SystemTime::now();
        entry.schema_version -= 1;
        assert!(!hit(&entry));
        entry.schema_version = SCHEMA_VERSION;
        entry.models.clear();
        assert!(!hit(&entry));

        fs::write(&cache, b"{").unwrap();
        assert!(load_from(dir, Claude, &path).is_none());
        entry.models.push("opus".into());
        let mut oversized = serde_json::to_vec(&entry).unwrap();
        oversized.resize(MAX_CACHE_BYTES + 1, b' ');
        fs::write(&cache, oversized).unwrap();
        assert!(load_from(dir, Claude, &path).is_none());
    }
}
