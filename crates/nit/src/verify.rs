use clap::Args;
use nit_verify::{Plan, Verdict};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

#[derive(Debug, Args)]
pub(crate) struct Verify {
    /// Trusted standalone C/C++ or Rust proof harness
    harness: PathBuf,
    /// Implementation files copied alongside the harness, with distinct filenames
    sources: Vec<PathBuf>,
    /// Maximum loop unwind bound
    #[arg(long, default_value_t = 16)]
    unwind: u32,
    /// Wall-clock budget in seconds across all checker passes
    #[arg(long, default_value_t = 60)]
    timeout: u64,
    /// Print a machine-readable report, including property results and input hashes
    #[arg(long)]
    json: bool,
}

impl Verify {
    pub(crate) fn run(&self, workspace: Option<&Path>) -> anyhow::Result<i32> {
        let root = workspace.unwrap_or_else(|| Path::new("."));
        let sources: Vec<_> = self.sources.iter().map(|file| root.join(file)).collect();
        let plan = match Plan::new(
            &root.join(&self.harness),
            &sources,
            self.unwind,
            self.timeout,
        ) {
            Ok(plan) => plan,
            Err(error) if self.json => {
                println!(
                    "{}",
                    serde_json::json!({"verdict":"inconclusive","reason":format!("{error:#}")})
                );
                return Ok(2);
            }
            Err(error) => {
                eprintln!(
                    "Inconclusive · {}",
                    nit_verify::visible(&format!("{error:#}"), 1000)
                );
                return Ok(2);
            }
        };
        let report = plan.verify(&AtomicBool::new(false));
        if self.json {
            println!("{}", serde_json::to_string_pretty(&report)?);
        } else {
            println!("{}", report.summary());
        }
        Ok(match report.verdict {
            Verdict::Verified => 0,
            Verdict::Counterexample => 1,
            Verdict::Inconclusive => 2,
        })
    }
}
