//! Explicit, standalone Lean proofs. A Lean source file is executable code.
//! Never call this on a newly discovered workspace file or an agent proposal.
use crate::{process::Runner, validate_bounds, Verdict};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

const TOOLCHAIN: &str = "leanprover--lean4---v4.36.0";
const COMMIT: &str = "611c117bfaf7b7ae1cfcf246ce6fba31e8f509e9";
const INSPECT: &str = include_str!("../proofs/Inspect.lean");
const CLAIMS: &str = include_str!("../proofs/Claims.lean");
const CHECKER: &str = "Lean 4.36.0";
const KINDS: [&str; 4] = ["exclusive_write", "shared_read", "append_only", "soft"];

struct Lean {
    executable: PathBuf,
    scratch: tempfile::TempDir,
    deadline: Instant,
}

impl Lean {
    fn new(seconds: u64) -> Result<Self> {
        validate_bounds(1, seconds)?;
        let home = std::env::var_os("ELAN_HOME")
            .map(PathBuf::from)
            .or_else(|| {
                let key = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
                std::env::var_os(key).map(|root| PathBuf::from(root).join(".elan"))
            })
            .context("could not locate the Elan toolchain directory")?;
        ensure!(home.is_absolute(), "expected an absolute Elan home");
        // A direct path avoids project-local elan overrides and on-demand downloads.
        let executable = home
            .join("toolchains")
            .join(TOOLCHAIN)
            .join("bin")
            .join(format!("lean{}", std::env::consts::EXE_SUFFIX));
        ensure!(executable.is_file(), "Lean 4.36.0 unavailable. Install with `elan toolchain install leanprover/lean4:v4.36.0`");
        let instance = Self {
            executable,
            scratch: tempfile::tempdir()?,
            deadline: Instant::now() + Duration::from_secs(seconds),
        };
        ensure!(
            instance.run(&["--githash"])?.trim() == COMMIT,
            "expected the Lean 4.36.0 release"
        );
        Ok(instance)
    }

    fn run(&self, args: &[&str]) -> Result<String> {
        let mut command = Command::new(&self.executable);
        command.env_clear();
        #[cfg(windows)]
        if let Some(root) = std::env::var_os("SystemRoot") {
            command.env("SystemRoot", root);
        }
        let runner = Runner {
            dir: self.scratch.path(),
            builtin: None,
            deadline: self.deadline,
            cancel: &AtomicBool::new(false),
        };
        let (_, bytes) = runner.run_command("lean", command, args)?;
        String::from_utf8(bytes).context("invalid Lean output")
    }
}

#[derive(Serialize, Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub struct Theorem {
    pub theorem: String,
    pub statement: String,
    pub axioms: Vec<String>,
}

#[derive(Serialize, Debug)]
pub struct Report {
    pub verdict: Verdict,
    pub checker: &'static str,
    pub scope: &'static str,
    pub source_blake3: String,
    #[serde(flatten)]
    pub result: Theorem,
}

fn validate_theorem(theorem: Theorem, name: &str) -> Result<Theorem> {
    ensure!(
        theorem.theorem == name && !theorem.statement.trim().is_empty(),
        "unexpected theorem"
    );
    for axiom in &theorem.axioms {
        ensure!(
            matches!(
                axiom.as_str(),
                "propext" | "Quot.sound" | "Classical.choice"
            ),
            "unapproved axiom {axiom}"
        );
    }
    Ok(theorem)
}

/// Digest of one reviewed Lean source file, parsed from 64 hexadecimal digits.
pub type SourcePin = blake3::Hash;

/// Check a named theorem in a trusted single-file model. Lean elaboration
/// may execute arbitrary code as the operator. The private directory and
/// cleared environment are for reproducibility, not an execution sandbox.
pub fn verify_trusted(source: &[u8], name: &str, seconds: u64) -> Result<Report> {
    verify_trusted_with_pin(source, name, seconds, None)
}

/// Like [`verify_trusted`], checking any reviewed source pin before even
/// querying the toolchain. The pin covers this file only, not its imports.
pub fn verify_trusted_with_pin(
    source: &[u8],
    name: &str,
    seconds: u64,
    expected: Option<SourcePin>,
) -> Result<Report> {
    ensure!(
        !source.is_empty() && source.len() <= crate::MAX_BYTES as usize,
        "expected a Lean file up to 8 MiB"
    );
    ensure!(
        !name.is_empty()
            && name.len() <= 512
            && !name.starts_with('-')
            && !name.chars().any(|c| c.is_control() || c.is_whitespace()),
        "invalid theorem name"
    );
    let digest = blake3::hash(source);
    ensure!(
        expected.is_none_or(|pin| pin == digest),
        "Lean source BLAKE3 mismatch. Review the changed file before running Lean."
    );
    let lean = Lean::new(seconds)?;
    let dir = lean.scratch.path();
    std::fs::write(dir.join("Spec.lean"), source)?;
    // Never accept a verdict printed by the input file. Ask a second Lean
    // process about the declaration and its transitive dependencies.
    lean.run(&[
        "-DwarningAsError=true",
        "-j1",
        "-o",
        "Spec.olean",
        "Spec.lean",
    ])?;
    std::fs::write(dir.join("Inspect.lean"), INSPECT)?;
    let output = lean.run(&[
        "-DwarningAsError=true",
        "-j1",
        "--run",
        "Inspect.lean",
        name,
    ])?;
    let result = validate_theorem(serde_json::from_str(&output)?, name)?;
    Ok(Report {
        verdict: Verdict::Verified,
        checker: CHECKER,
        scope: "Lean theorem only",
        source_blake3: digest.to_string(),
        result,
    })
}

#[derive(Serialize, Debug)]
pub struct ClaimReport {
    pub verdict: Verdict,
    pub checker: &'static str,
    pub scope: &'static str,
    pub source_blake3: String,
    pub theorems: [&'static str; 2],
    pub compared_rows: usize,
    pub mismatches: usize,
    pub first_mismatch: Option<String>,
}

/// Compare the complete finite conflict predicate in the running editor
/// against the predicate used in Lean's inductive proof.
pub fn verify_claim_policy(rust: &[bool; 128], seconds: u64) -> Result<ClaimReport> {
    let lean = Lean::new(seconds)?;
    std::fs::write(lean.scratch.path().join("Claims.lean"), CLAIMS)?;
    let output = lean.run(&["-DwarningAsError=true", "-j1", "Claims.lean"])?;
    compare(&output, rust)
}

fn compare(output: &str, rust: &[bool; 128]) -> Result<ClaimReport> {
    let mut lines = output.lines();
    ensure!(
        lines.next() == Some("'Claims.singleWriter' depends on axioms: [propext, Quot.sound]")
            && lines.next() == Some("'Claims.liveFileBlocksRegion' depends on axioms: [propext]"),
        "unexpected Lean theorem dependencies"
    );
    let bits = lines
        .next()
        .context("missing Lean decision table")?
        .as_bytes();
    ensure!(
        lines.next().is_none()
            && bits.len() == rust.len()
            && bits.iter().all(|x| matches!(x, b'0' | b'1')),
        "invalid Lean decision table"
    );
    let mut mismatches = 0;
    let mut first_mismatch = None;
    for (i, (&bit, &actual)) in bits.iter().zip(rust).enumerate() {
        let expected = bit == b'1';
        if actual != expected {
            mismatches += 1;
            first_mismatch.get_or_insert_with(|| {
                format!(
                    "held={} requested={} same_owner={} overlaps={} expired={} Lean={} Rust={}",
                    KINDS[i / 32],
                    KINDS[i / 8 % 4],
                    i & 4 != 0,
                    i & 2 != 0,
                    i & 1 != 0,
                    expected,
                    actual
                )
            });
        }
    }
    Ok(ClaimReport {
        verdict: if mismatches == 0 {
            Verdict::Verified
        } else {
            Verdict::Counterexample
        },
        checker: CHECKER,
        scope: "Lean claim model and linked Rust conflict predicate only",
        source_blake3: blake3::hash(CLAIMS.as_bytes()).to_string(),
        theorems: ["Claims.singleWriter", "Claims.liveFileBlocksRegion"],
        compared_rows: bits.len(),
        mismatches,
        first_mismatch,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(table: &str) -> String {
        format!("'Claims.singleWriter' depends on axioms: [propext, Quot.sound]\n'Claims.liveFileBlocksRegion' depends on axioms: [propext]\n{table}\n")
    }

    #[test]
    fn decision_table_requires_complete_clean_evidence() {
        let bits = "0".repeat(128);
        let mut rust = [false; 128];
        let good = fixture(&bits);
        assert_eq!(compare(&good, &rust).unwrap().verdict, Verdict::Verified);
        for bad in [
            good.replace("Quot.sound", "sorryAx"),
            fixture(&bits[1..]),
            fixture(&bits.replace('0', "x")),
            format!("{good}extra\n"),
        ] {
            assert!(compare(&bad, &rust).is_err());
        }
        rust[2] = true;
        let mismatch = compare(&good, &rust).unwrap();
        assert_eq!(mismatch.verdict, Verdict::Counterexample);
        assert_eq!(mismatch.mismatches, 1);
        assert!(mismatch
            .first_mismatch
            .unwrap()
            .contains("overlaps=true expired=false"));
    }

    #[test]
    fn no_axiom_exceptions_for_indirect_dependencies() {
        for dep in [
            "sorryAx",
            "Native.trust",
            "fake.propext",
            "«Classical.choice»",
        ] {
            let thm = Theorem {
                theorem: "bad".into(),
                statement: "False".into(),
                axioms: vec![dep.into()],
            };
            assert!(validate_theorem(thm, "bad").is_err());
        }
    }
}
