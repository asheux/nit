use anyhow::Context;
use clap::Args;
use nit_verify::{certificate, Plan, Verdict};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

#[derive(Debug, Args)]
pub(crate) struct Verify {
    /// Trusted standalone C/C++ or Rust proof harness
    #[arg(required_unless_present = "inspect_certificate")]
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
    /// Print a machine-readable report, including property results and input hashes
    #[arg(long)]
    json: bool,
}

impl Verify {
    pub(crate) fn run(&self, workspace: Option<&Path>) -> anyhow::Result<i32> {
        let root = workspace.unwrap_or_else(|| Path::new("."));
        if let Some(path) = &self.inspect_certificate {
            return Ok(self.inspect(&root.join(path)));
        }
        let verdict = match self.check(root) {
            Ok(verdict) => verdict,
            Err(error) => {
                if self.json {
                    println!(
                        "{}",
                        serde_json::json!({"verdict":"inconclusive","reason":format!("{error:#}")})
                    );
                } else {
                    eprintln!(
                        "Inconclusive · {}",
                        nit_verify::visible(&format!("{error:#}"), 1000)
                    );
                }
                Verdict::Inconclusive
            }
        };
        Ok(match verdict {
            Verdict::Verified => 0,
            Verdict::Counterexample => 1,
            Verdict::Inconclusive => 2,
        })
    }

    fn inspect(&self, path: &Path) -> i32 {
        match inspect_file(path) {
            Ok(id) => {
                if self.json {
                    println!(
                        "{}",
                        serde_json::json!({"integrity":"match","id_blake3":id,"authenticated":false,"inputs_checked":false,"verdict_checked":false})
                    );
                } else {
                    println!("Certificate digest matches · BLAKE3 {id}\nUnsigned local evidence. Inputs and verdict were not checked.");
                }
                0
            }
            Err(error) => {
                if self.json {
                    println!(
                        "{}",
                        serde_json::json!({"integrity":"error","reason":error.to_string()})
                    );
                } else {
                    eprintln!("Certificate inspection failed · {error}");
                }
                2
            }
        }
    }

    fn check(&self, root: &Path) -> anyhow::Result<Verdict> {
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
            if self.json {
                println!("{}", serde_json::to_string_pretty(&paired)?);
            } else {
                println!(
                    "Candidate · {}\nControl · {}\n{:?} · {}",
                    paired.candidate.summary(),
                    paired
                        .control
                        .as_ref()
                        .map_or_else(|| "skipped".to_owned(), nit_verify::Report::summary),
                    paired.verdict,
                    paired.reason
                );
            }
            return Ok(paired.verdict);
        }
        let report = plan.verify(&cancel);
        if self.json {
            println!("{}", serde_json::to_string_pretty(&report)?);
        } else {
            println!("{}", report.summary());
        }
        Ok(report.verdict)
    }
}

fn inspect_file(path: &Path) -> anyhow::Result<String> {
    anyhow::ensure!(path.is_file(), "expected a regular certificate file");
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(certificate::MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    certificate::inspect(&bytes)
}
