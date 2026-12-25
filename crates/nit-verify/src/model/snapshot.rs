//! Bind a saved transition comparison to caller-selected local files.
//! JSON is data only. It must never select a file for us to read.
use super::{check, Report};
use crate::{read, Verdict, MAX_BYTES};
use anyhow::{ensure, Context, Result};
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

pub type SnapshotPin = blake3::Hash;

#[derive(Debug, Serialize)]
pub struct ObservationSnapshot {
    pub blake3: String,
    pub inputs_blake3: BTreeMap<String, String>,
    /// False when collecting a reference, true when it matched a supplied pin.
    pub pin_checked: bool,
}

fn snapshot(
    model: &[u8],
    rows: &[u8],
    root: &Path,
    paths: &[PathBuf],
    expected: Option<SnapshotPin>,
) -> Result<ObservationSnapshot> {
    ensure!(
        (1..=128).contains(&paths.len()),
        "expected 1 to 128 observation inputs"
    );
    let mut remaining = MAX_BYTES;
    let mut inputs = BTreeMap::new();
    for path in paths {
        let mut full = root.to_owned();
        let mut parts = Vec::new();
        for part in path.components() {
            // components() already drops interior dots but preserves a leading one.
            if part == Component::CurDir {
                continue;
            }
            let Component::Normal(part) = part else {
                anyhow::bail!("expected a workspace-relative observation input");
            };
            let name = part.to_str().context("expected UTF-8 observation input")?;
            ensure!(
                !name.contains(['\\', ':']) && !name.chars().any(char::is_control),
                "expected portable observation input names"
            );
            parts.push(name);
            full.push(part);
            ensure!(
                !full.symlink_metadata()?.is_symlink(),
                "observation input traverses a symlink"
            );
        }
        ensure!(!parts.is_empty(), "empty observation input");
        let key = parts.join("/");
        ensure!(
            !inputs.contains_key(&key),
            "duplicate observation input {key}"
        );
        let data = read(&full, remaining).with_context(|| format!("reading {key}"))?;
        remaining -= data.len() as u64;
        inputs.insert(key, blake3::hash(&data).to_string());
    }
    // Fixed-size digests in role order, then sorted length-prefixed UTF-8 names
    // and their fixed-width lowercase hex digests. Argument order is irrelevant.
    let mut digest = blake3::Hasher::new();
    digest.update(b"nit-observation-snapshot-v1\0");
    digest.update(blake3::hash(model).as_bytes());
    digest.update(blake3::hash(rows).as_bytes());
    for (key, hash) in &inputs {
        digest.update(&(key.len() as u64).to_le_bytes());
        digest.update(key.as_bytes());
        digest.update(hash.as_bytes());
    }
    let actual = digest.finalize();
    ensure!(
        expected.is_none_or(|pin| pin == actual),
        "observation snapshot changed. Regenerate the rows from reviewed inputs"
    );
    Ok(ObservationSnapshot {
        blake3: actual.to_string(),
        inputs_blake3: inputs,
        pin_checked: expected.is_some(),
    })
}

/// Compare supplied rows only after collecting or matching a local snapshot.
/// This detects drift since capture. It cannot attest how rows were generated.
/// Use stable files while collecting the snapshot. Reads are sequential.
pub fn check_with_snapshot(
    model: &[u8],
    rows: &[u8],
    root: &Path,
    paths: &[PathBuf],
    expected: Option<SnapshotPin>,
) -> Result<Report> {
    ensure!(
        model.len() <= MAX_BYTES as usize && rows.len() <= MAX_BYTES as usize,
        "each input must be at most 8 MiB"
    );
    match snapshot(model, rows, root, paths, expected) {
        Ok(saved) => {
            let mut report = check(model, Some(rows))?;
            report.snapshot = Some(saved);
            Ok(report)
        }
        Err(error) => {
            let reason = format!("Cannot check observation snapshot. {error:#}");
            let mut report = unavailable_observations(model, &reason)?;
            report.observations_blake3 = Some(blake3::hash(rows).to_string());
            Ok(report)
        }
    }
}

/// Preserve independently checked model evidence if a requested comparison
/// cannot be performed. The combined request is incomplete even when the
/// model already has a counterexample. Never use stale or missing rows.
pub fn unavailable_observations(model: &[u8], reason: &str) -> Result<Report> {
    let mut report = check(model, None)?;
    report.verdict = Verdict::Inconclusive;
    report.observations_verdict = Some(Verdict::Inconclusive);
    let reason = reason
        .chars()
        .take(300)
        .flat_map(char::escape_debug)
        .collect::<String>();
    report.error = Some(match report.error {
        Some(model_error) => format!("{model_error}\n{reason}"),
        None => reason,
    });
    Ok(report)
}
