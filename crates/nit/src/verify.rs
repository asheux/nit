mod directories;

use anyhow::Context;
use clap::Args;
use nit_verify::{certificate, lean, model, Plan, Verdict};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

#[derive(Debug, Args)]
pub(crate) struct Verify {
    /// Trusted standalone C/C++ or Rust proof harness
    #[arg(required_unless_present_any = ["model_dir", "inspect_certificate", "model", "trusted_lean", "claim_policy", "workspace", "branch_certificate", "observations", "theorem", "expect_source_blake3", "observation_input", "expect_snapshot_blake3"])]
    harness: Option<PathBuf>,
    /// Implementation files copied alongside the harness, with distinct filenames
    sources: Vec<PathBuf>,
    /// Known-bad C/C++ implementation that must fail the selected harness assertion
    #[arg(long, requires = "property", value_name = "SOURCE")]
    reject: Option<PathBuf>,
    /// Exact CBMC harness assertion ID expected to fail only in the control
    #[arg(long, requires = "reject", value_name = "ID")]
    property: Option<String>,
    /// Maximum loop unwind bound
    #[arg(long, default_value_t = 16)]
    unwind: u32,
    /// Wall-clock budget in seconds across all checker passes
    #[arg(long, default_value_t = 60)]
    timeout: u64,
    /// Check only an unsigned certificate's format and digest offline, without running a checker
    #[arg(
        long,
        value_name = "PATH",
        conflicts_with_all = ["harness", "sources", "reject", "property", "unwind", "timeout"]
    )]
    inspect_certificate: Option<PathBuf>,
    /// Check all direct *.nit-model.json entries. Repeat for more directories
    #[arg(long, value_name="DIR", conflicts_with_all = [
        "harness", "sources", "reject", "property", "unwind", "timeout", "inspect_certificate",
        "model", "observations", "observation_input", "expect_snapshot_blake3", "trusted_lean",
        "theorem", "expect_source_blake3", "claim_policy", "workspace", "branch_certificate"
    ])]
    model_dir: Vec<PathBuf>,
    /// Check a finite state model for reachable forbidden states without running any code
    #[arg(long, value_name="JSON", conflicts_with_all = ["harness", "sources", "reject", "property", "unwind", "timeout", "inspect_certificate"])]
    model: Option<PathBuf>,
    /// Compare the model to a complete transition table emitted by any implementation
    // Clap can waive a requires constraint if a conflicting mode was given.
    // Each companion flag must also reject incompatible modes on its own.
    #[arg(long, requires = "model", value_name = "JSON", conflicts_with_all = [
        "harness", "sources", "reject", "property", "unwind", "timeout", "inspect_certificate",
        "trusted_lean", "theorem", "claim_policy", "workspace", "branch_certificate"
    ])]
    observations: Option<PathBuf>,
    /// Bind a comparison to a workspace-relative source or exporter file (./ allowed).
    /// Repeat for up to 128 files totaling at most 8 MiB
    #[arg(long, value_name = "FILE", requires_all = ["model", "observations"], conflicts_with_all = [
        "harness", "sources", "reject", "property", "unwind", "timeout", "inspect_certificate",
        "trusted_lean", "theorem", "claim_policy", "workspace", "branch_certificate", "expect_source_blake3"
    ])]
    observation_input: Vec<PathBuf>,
    /// Require a prior digest of the exact model, rows and named observation inputs
    #[arg(long, value_name = "HEX", requires_all = ["model", "observations", "observation_input"], conflicts_with_all = [
        "harness", "sources", "reject", "property", "unwind", "timeout", "inspect_certificate",
        "trusted_lean", "theorem", "claim_policy", "workspace", "branch_certificate", "expect_source_blake3"
    ])]
    expect_snapshot_blake3: Option<model::SnapshotPin>,
    /// Check a reviewed standalone Lean file. Lean can execute arbitrary code as you
    #[arg(long, value_name="FILE", requires="theorem", conflicts_with_all = ["harness", "sources", "reject", "property", "unwind", "inspect_certificate", "model"])]
    trusted_lean: Option<PathBuf>,
    /// Exact name of the theorem declared in the trusted file
    #[arg(long, requires = "trusted_lean", conflicts_with_all = [
        "harness", "sources", "reject", "property", "unwind", "inspect_certificate",
        "model", "claim_policy", "workspace", "branch_certificate"
    ])]
    theorem: Option<String>,
    /// Require these 64 BLAKE3 hex digits for the trusted Lean source before starting Lean
    #[arg(long, value_name = "HEX", requires_all = ["trusted_lean", "theorem"], conflicts_with_all = [
        "harness", "sources", "reject", "property", "unwind", "inspect_certificate",
        "model", "observations", "claim_policy", "workspace", "branch_certificate"
    ])]
    expect_source_blake3: Option<lean::SourcePin>,
    /// Prove Nit's embedded claim model and compare all 128 linked conflict decisions
    #[arg(long, conflicts_with_all = ["harness", "sources", "reject", "property", "unwind", "inspect_certificate", "model", "trusted_lean"])]
    claim_policy: bool,
    /// Scan saved sources and *.nit-model.json files without executing project code
    #[arg(long, conflicts_with_all = ["harness", "sources", "reject", "property", "unwind", "timeout", "inspect_certificate", "model", "trusted_lean", "claim_policy"])]
    workspace: bool,
    /// Write only exact branch certificate bytes to stdout. The scan exit code still applies.
    #[arg(long, requires = "workspace", conflicts_with_all = [
        "harness", "sources", "reject", "property", "unwind", "timeout", "inspect_certificate",
        "model", "trusted_lean", "claim_policy", "json"
    ])]
    branch_certificate: bool,
    /// Print a machine-readable report, including property results and input hashes
    #[arg(long)]
    json: bool,
}

impl Verify {
    pub(crate) fn run(&self, workspace: Option<&Path>) -> anyhow::Result<i32> {
        let root = workspace.unwrap_or_else(|| Path::new("."));
        let verdict = match self.check(root) {
            Ok(verdict) => verdict,
            Err(error) if self.json => deliver(Verdict::Inconclusive, |out| {
                writeln!(
                    out,
                    "{}",
                    serde_json::json!({"verdict":"inconclusive","reason":format!("{error:#}")})
                )
            }),
            Err(error) => {
                let _ = writeln!(
                    std::io::stderr().lock(),
                    "Inconclusive · {}",
                    nit_verify::visible(&format!("{error:#}"), 1000)
                );
                Verdict::Inconclusive
            }
        };
        Ok(match verdict {
            Verdict::Verified => 0,
            Verdict::Counterexample => 1,
            Verdict::Inconclusive => 2,
        })
    }

    fn inspect(&self, path: &Path) -> Verdict {
        match inspect_file(path) {
            Ok(id) => deliver(Verdict::Verified, |out| {
                if self.json {
                    writeln!(
                        out,
                        "{}",
                        serde_json::json!({"integrity":"match","id_blake3":id,"authenticated":false,"inputs_checked":false,"verdict_checked":false})
                    )
                } else {
                    writeln!(out, "Certificate digest matches · BLAKE3 {id}\nUnsigned local evidence. Inputs and verdict were not checked.")
                }
            }),
            Err(error) if self.json => deliver(Verdict::Inconclusive, |out| {
                writeln!(
                    out,
                    "{}",
                    serde_json::json!({"integrity":"error","reason":error.to_string()})
                )
            }),
            Err(error) => {
                let _ = writeln!(
                    std::io::stderr().lock(),
                    "Certificate inspection failed · {error}"
                );
                Verdict::Inconclusive
            }
        }
    }

    fn report(
        &self,
        verdict: Verdict,
        data: &impl serde::Serialize,
        text: impl FnOnce() -> String,
    ) -> Verdict {
        deliver(verdict, |out| {
            if self.json {
                serde_json::to_writer_pretty(&mut *out, data)?;
                writeln!(out)
            } else {
                writeln!(out, "{}", text())
            }
        })
    }

    fn check(&self, root: &Path) -> anyhow::Result<Verdict> {
        if let Some(path) = &self.inspect_certificate {
            return Ok(self.inspect(&root.join(path)));
        }
        if !self.model_dir.is_empty() {
            return directories::run(root, &self.model_dir, self.json);
        }
        if self.workspace {
            let scan = nit_tui::app::scan_saved_sources(root)?;
            if self.branch_certificate {
                let bytes = scan
                    .canonical_branch
                    .as_deref()
                    .context("no branch certificate available for this scan")?;
                return Ok(deliver(scan.outcome(), |out| out.write_all(bytes)));
            }
            return Ok(self.report(scan.outcome(), &scan, || scan.summary()));
        }
        if let Some(file) = &self.model {
            let data = read_input(&root.join(file))?;
            let observations = self
                .observations
                .as_ref()
                .map(|f| read_input(&root.join(f)))
                .transpose();
            let report = match observations {
                Err(error) => model::unavailable_observations(
                    &data,
                    &format!("Cannot read observations. {error}"),
                )?,
                Ok(rows)
                    if self.observation_input.is_empty()
                        && self.expect_snapshot_blake3.is_none() =>
                {
                    model::check(&data, rows.as_deref())?
                }
                Ok(rows) => model::check_with_snapshot(
                    &data,
                    rows.as_deref().context("missing observations")?,
                    root,
                    &self.observation_input,
                    self.expect_snapshot_blake3,
                )?,
            };
            return Ok(self.report(report.verdict, &report, || report.summary()));
        }
        if let (Some(file), Some(name)) = (&self.trusted_lean, &self.theorem) {
            let data = read_input(&root.join(file))?;
            let report = lean::verify_trusted_with_pin(
                &data,
                name,
                self.timeout,
                self.expect_source_blake3,
            )?;
            return Ok(self.report(report.verdict, &report, || {
                format!(
                    "Proved · {} · {}\n{}\n{}\nAxioms · {:?}",
                    report.checker,
                    report.scope,
                    nit_verify::visible(name, 512),
                    nit_verify::visible(&report.result.statement, 2048),
                    report.result.axioms
                )
            }));
        }
        if self.claim_policy {
            let report = lean::verify_claim_policy(&claim_decisions(), self.timeout)?;
            return Ok(self.report(report.verdict, &report, || {
                let mut text = format!(
                    "{:?} · {} · {}\n{}\n{} decisions compared · {} mismatches",
                    report.verdict,
                    report.checker,
                    report.scope,
                    report.theorems.join(" · "),
                    report.compared_rows,
                    report.mismatches
                );
                if let Some(row) = &report.first_mismatch {
                    text.push_str(&format!("\n{row}"));
                }
                text
            }));
        }
        let sources: Vec<_> = self.sources.iter().map(|file| root.join(file)).collect();
        let plan = Plan::new(
            &root.join(self.harness.as_deref().context("missing harness")?),
            &sources,
            self.unwind,
            self.timeout,
        )?;
        let cancel = AtomicBool::new(false);
        if let (Some(source), Some(id)) = (&self.reject, &self.property) {
            let paired = plan.verify_with_control(&root.join(source), id, &cancel)?;
            return Ok(self.report(paired.verdict, &paired, || {
                format!(
                    "Candidate · {}\nControl · {}\n{:?} · {}",
                    paired.candidate.summary(),
                    paired
                        .control
                        .as_ref()
                        .map_or_else(|| "skipped".to_owned(), nit_verify::Report::summary),
                    paired.verdict,
                    paired.reason
                )
            }));
        }
        let report = plan.verify(&cancel);
        Ok(self.report(report.verdict, &report, || report.summary()))
    }
}

// Once a report has started, a delivery failure belongs on stderr. Appending a
// second result could turn a partial JSON document into ambiguous evidence.
fn deliver(verdict: Verdict, emit: impl FnOnce(&mut dyn Write) -> std::io::Result<()>) -> Verdict {
    if let Err(error) = write_once(|out| Ok(emit(out)?)) {
        let _ = writeln!(
            std::io::stderr().lock(),
            "Incomplete verification report · {error}"
        );
        return Verdict::Inconclusive;
    }
    verdict
}

// On Unix std::io::stdout treats EBADF as a successful write. Use an owned
// duplicate so a read-only descriptor cannot silently swallow a report.
// Keep the standard console writer on other platforms (notably Windows).
fn write_once<T>(emit: impl FnOnce(&mut dyn Write) -> anyhow::Result<T>) -> anyhow::Result<T> {
    #[cfg(unix)]
    let sink = {
        use std::os::fd::AsFd;
        std::fs::File::from(std::io::stdout().as_fd().try_clone_to_owned()?)
    };
    #[cfg(not(unix))]
    let sink = std::io::stdout().lock();
    let mut out = std::io::BufWriter::new(sink);
    let result = emit(&mut out).and_then(|value| {
        out.flush()?;
        Ok(value)
    });
    let _ = out.into_parts(); // Do not retry buffered bytes on drop.
    result
}

fn inspect_file(path: &Path) -> anyhow::Result<String> {
    anyhow::ensure!(path.is_file(), "expected a regular certificate file");
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(certificate::MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    certificate::inspect(&bytes)
}

fn read_input(path: &Path) -> anyhow::Result<Vec<u8>> {
    const MAX: u64 = 8 * 1024 * 1024;
    anyhow::ensure!(path.is_file(), "expected a regular file");
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(MAX + 1)
        .read_to_end(&mut bytes)?;
    anyhow::ensure!(bytes.len() <= MAX as usize, "input exceeds 8 MiB");
    Ok(bytes)
}

// Bit order is shared with the nested loops in Claims.lean.
fn claim_decisions() -> [bool; 128] {
    use nit_core::substrate::{claim_blocks, ClaimKind::*};
    let kinds = [ExclusiveWrite, SharedRead, AppendOnly, Soft];
    std::array::from_fn(|i| {
        claim_blocks(
            kinds[i / 32],
            kinds[i / 8 % 4],
            i & 4 != 0,
            i & 2 != 0,
            i & 1 != 0,
        )
    })
}
