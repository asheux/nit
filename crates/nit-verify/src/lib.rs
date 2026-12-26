//! Local model checking with operator-selected inputs or a built-in property.
//! Never take a command or a verdict from the project or from an agent.
#![forbid(unsafe_code)]

mod builtin;
pub use builtin::is_capacity_proof;
mod cbmc;
pub mod certificate;
mod control;
pub use control::ControlReport;
mod kani;
pub mod lean;
pub mod model;
mod process;

use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Verified,
    Counterexample,
    Inconclusive,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Check {
    pub property: String,
    /// Explicit CBMC assertion whose reported source file is the pinned harness.
    pub harness_assertion: bool,
    pub description: String,
    pub location: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub witness: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Report {
    pub verdict: Verdict,
    pub checker: String,
    pub harness: String,
    pub unwind: u32,
    pub inputs_blake3: BTreeMap<String, String>,
    pub checks: Vec<Check>,
    pub reason: String,
}

impl Report {
    pub fn summary(&self) -> String {
        let mut summary = format!(
            "{:?} · {} · {} · unwind {}\n{}",
            self.verdict, self.checker, self.harness, self.unwind, self.reason
        );
        for check in self
            .checks
            .iter()
            .filter(|c| !matches!(c.status.as_str(), "SUCCESS" | "SATISFIED"))
            .take(5)
        {
            summary.push_str(&format!(
                "\n{} {} {} — {}",
                check.location, check.property, check.status, check.description
            ));
            if !check.witness.is_empty() {
                summary.push_str(&format!("\n  {}", check.witness.join(", ")));
            }
        }
        visible(&summary, 3000)
    }
}

pub fn visible(message: &str, limit: usize) -> String {
    message
        .chars()
        .take(limit)
        .map(|c| {
            if c.is_control() && c != '\n' {
                '�'
            } else {
                c
            }
        })
        .collect()
}

/// A reviewable harness pinned before agents start. Explicit plans allow
/// implementation changes. Built-in plans pin every input.
#[derive(Clone, Debug)]
pub struct Plan {
    files: Vec<Input>,
    pinned: blake3::Hash,
    builtin: Option<builtin::Builtin>,
    rust: bool,
    unwind: u32,
    timeout: Duration,
}

#[derive(Clone, Debug)]
struct Input {
    name: String,
    // Keep the operator's path too. A symlinked parent can change targets
    // without changing any bytes at the original resolved location.
    requested: PathBuf,
    resolved: PathBuf,
}

impl Input {
    fn check_path(&self) -> Result<()> {
        ensure!(
            self.requested.canonicalize()? == self.resolved
                && self.resolved.canonicalize()? == self.resolved,
            "proof input redirected: {}",
            self.name
        );
        Ok(())
    }
}

const MAX_BYTES: u64 = 8 * 1024 * 1024;

fn read(path: &Path, remaining: u64) -> Result<Vec<u8>> {
    let meta = path.symlink_metadata()?;
    ensure!(
        meta.is_file() && meta.len() <= remaining,
        "expected regular files totalling at most 8 MiB"
    );
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(remaining + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= remaining, "input too large");
    Ok(bytes)
}

fn validate_bounds(unwind: u32, timeout_secs: u64) -> Result<()> {
    ensure!((1..=1024).contains(&unwind), "unwind must be 1..=1024");
    ensure!(
        (1..=600).contains(&timeout_secs),
        "timeout must be 1..=600 seconds"
    );
    Ok(())
}

impl Plan {
    pub fn new(
        harness: &Path,
        sources: &[PathBuf],
        unwind: u32,
        timeout_secs: u64,
    ) -> Result<Self> {
        validate_bounds(unwind, timeout_secs)?;
        ensure!(sources.len() <= 128, "too many proof inputs");
        let rust = match harness.extension().and_then(|e| e.to_str()) {
            Some("rs") => true,
            Some("c" | "cpp" | "cc" | "cxx") => false,
            _ => bail!("expected a .c, .cpp, .cc, .cxx or .rs harness"),
        };
        let mut files: Vec<Input> = Vec::new();
        let cwd = std::env::current_dir()?;
        for path in std::iter::once(harness).chain(sources.iter().map(PathBuf::as_path)) {
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .context("invalid proof filename")?;
            ensure!(
                name.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
                    && name
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c)),
                "invalid proof filename: {name}"
            );
            ensure!(
                !files.iter().any(|f| f.name.eq_ignore_ascii_case(name)),
                "duplicate proof filename: {name}"
            );
            let extension = path.extension().and_then(|e| e.to_str()).unwrap_or("");
            ensure!(
                if rust {
                    extension == "rs"
                } else {
                    matches!(
                        extension,
                        "c" | "cpp" | "cc" | "cxx" | "h" | "hpp" | "hh" | "hxx"
                    )
                },
                "unexpected source type: {name}"
            );
            ensure!(
                path.symlink_metadata()?.is_file(),
                "expected a regular file: {name}"
            );
            let requested = cwd.join(path);
            files.push(Input {
                name: name.to_owned(),
                resolved: requested.canonicalize()?,
                requested,
            });
        }
        let pinned = blake3::hash(&read(&files[0].resolved, MAX_BYTES)?);
        Ok(Self {
            files,
            pinned,
            builtin: None,
            rust,
            unwind,
            timeout: Duration::from_secs(timeout_secs),
        })
    }

    /// Avoid proving an unrelated checkout when the editor switches roots.
    pub fn within(&self, workspace: &Path) -> bool {
        workspace.canonicalize().is_ok_and(|root| {
            self.files
                .iter()
                .all(|f| f.resolved.starts_with(&root) && f.check_path().is_ok())
        })
    }

    /// Canonical paths in checker order, starting with the harness.
    pub fn input_paths(&self) -> impl Iterator<Item = &Path> {
        self.files.iter().map(|file| file.resolved.as_path())
    }

    /// Enrollment stores paths relative to the canonical workspace root.
    /// Reject symlinked aliases inside the workspace whose spellings would be lost.
    pub fn direct_inputs_within(&self, root: &Path) -> bool {
        self.within(root)
            && self.files.iter().all(|input| {
                let Ok(relative) = input.resolved.strip_prefix(root) else {
                    return false;
                };
                let Some(prefix) = input
                    .requested
                    .ancestors()
                    .nth(relative.components().count())
                else {
                    return false;
                };
                // Allow platform aliases above the workspace (e.g. /tmp on
                // macOS), but never strip a link inside it back to the root.
                input.requested.ends_with(relative)
                    && prefix.canonicalize().is_ok_and(|dir| dir == root)
                    && prefix
                        .ancestors()
                        .skip(1)
                        .all(|dir| dir.canonicalize().is_ok_and(|p| !p.starts_with(root)))
            })
    }

    pub fn harness_digest(&self) -> String {
        self.pinned.to_string()
    }

    pub fn unwind(&self) -> u32 {
        self.unwind
    }

    pub fn timeout_secs(&self) -> u64 {
        self.timeout.as_secs()
    }

    /// Recheck the requested paths and the pinned harness without invoking a checker.
    pub fn input_fingerprint(&self) -> Result<BTreeMap<String, String>> {
        self.snapshot(None)
    }

    pub fn harness(&self) -> &str {
        &self.files[0].name
    }

    pub fn sources(&self) -> impl Iterator<Item = &str> {
        self.files.iter().skip(1).map(|f| f.name.as_str())
    }

    // Copy a fixed, bounded set into a fresh directory. Both CBMC passes
    // see the same bytes. Do not load a project's build system or config.
    fn snapshot(&self, dest: Option<&Path>) -> Result<BTreeMap<String, String>> {
        let mut remaining = MAX_BYTES;
        let mut hashes = BTreeMap::new();
        for input in &self.files {
            let name = &input.name;
            input.check_path()?;
            let bytes =
                read(&input.resolved, remaining).with_context(|| format!("reading {name}"))?;
            remaining -= bytes.len() as u64;
            let hash = blake3::hash(&bytes);
            if name == self.harness() {
                ensure!(hash == self.pinned, "harness changed after review: {name}");
            } else if let Some(builtin) = &self.builtin {
                // Compare the buffer we are about to stage, even if discovery
                // or the watcher's most recent fingerprint saw approved bytes.
                ensure!(hash == builtin.source, "built-in source changed: {name}");
            }
            if let Some(dir) = dest {
                fs::write(dir.join(name), bytes)?;
            }
            hashes.insert(name.clone(), hash.to_string());
        }
        Ok(hashes)
    }

    /// The caller may consume a background result several frames later.
    /// Fail closed if the workspace moved on in the meantime.
    pub fn revalidate(&self, report: &mut Report) {
        if report.verdict != Verdict::Inconclusive
            && !self
                .snapshot(None)
                .is_ok_and(|hashes| hashes == report.inputs_blake3)
        {
            report.verdict = Verdict::Inconclusive;
            report.reason = "Proof inputs changed before the result was applied.".into();
        }
    }

    pub fn verify(&self, cancel: &AtomicBool) -> Report {
        self.verify_until(cancel, Instant::now() + self.timeout, None)
    }

    /// Launch the checker only if the staged files match an earlier
    /// [`Self::input_fingerprint`]. A mismatch returns an inconclusive
    /// report with the actual staged digests and no checker results.
    pub fn verify_snapshot(
        &self,
        cancel: &AtomicBool,
        expected: &BTreeMap<String, String>,
    ) -> Report {
        self.verify_until(cancel, Instant::now() + self.timeout, Some(expected))
    }

    fn verify_until(
        &self,
        cancel: &AtomicBool,
        deadline: Instant,
        expected: Option<&BTreeMap<String, String>>,
    ) -> Report {
        let mut report = Report {
            verdict: Verdict::Inconclusive,
            checker: if self.rust { "Kani" } else { "CBMC" }.into(),
            harness: self.harness().into(),
            inputs_blake3: BTreeMap::new(),
            unwind: self.unwind,
            checks: vec![],
            reason: String::new(),
        };
        match self.run(cancel, deadline, expected, &mut report) {
            Ok(verdict) => report.verdict = verdict,
            Err(error) => report.reason = visible(&format!("{error:#}"), 1200),
        }
        report
    }

    fn run(
        &self,
        cancel: &AtomicBool,
        deadline: Instant,
        expected: Option<&BTreeMap<String, String>>,
        report: &mut Report,
    ) -> Result<Verdict> {
        let dir = match &self.builtin {
            Some(builtin) => builtin.scratch()?,
            None => tempfile::tempdir()?,
        };
        report.inputs_blake3 = self.snapshot(Some(dir.path()))?;
        if let Some(expected) = expected {
            ensure!(
                &report.inputs_blake3 == expected,
                "proof inputs changed before checker launch"
            );
        }
        let runner = process::Runner {
            dir: dir.path(),
            builtin: self.builtin.as_ref(),
            deadline,
            cancel,
        };
        let verdict = if self.rust {
            kani::check(&runner, report)?
        } else {
            cbmc::check(&runner, report)?
        };
        ensure!(
            self.snapshot(None)? == report.inputs_blake3,
            "proof inputs changed while checking"
        );
        Ok(verdict)
    }
}
