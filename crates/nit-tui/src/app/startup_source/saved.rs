//! Synchronous entry point to the same saved-source pass used by the editor.
//! Even a clean scan is not a proof of the workspace.
use super::{check, condition_count, unchanged, Cache};
use nit_core::verification::{VerificationVerdict, WorkspaceCoverage};
use nit_verify::Verdict;
use serde::Serialize;
use std::io;
use std::path::Path;

#[derive(Serialize)]
pub struct SavedScan {
    pub status: &'static str,
    pub scope: &'static str,
    /// A workspace scan does not run implementation harnesses or capture live observations.
    pub implementation_proof_run: bool,
    pub observations_compared: bool,
    pub coverage: WorkspaceCoverage,
    pub branch_certificate: Option<serde_json::Value>,
    // Preserve exact bytes covered by the digest. Pretty-printing a Value changes
    // key order, whitespace and sometimes escaping.
    #[serde(skip)]
    pub canonical_branch: Option<std::sync::Arc<[u8]>>,
    #[serde(skip)]
    label: String,
}

impl SavedScan {
    pub fn outcome(&self) -> Verdict {
        match self.status {
            "checked" => Verdict::Verified,
            "findings" => Verdict::Counterexample,
            _ => Verdict::Inconclusive,
        }
    }

    pub fn summary(&self) -> String {
        let c = &self.coverage;
        let mut lines = vec![format!("{} · {}", self.status, self.label)];
        for (lang, counts) in &c.languages {
            lines.push(format!(
                "{lang} · {} parsed · {} · {} constant · {} unmodeled",
                counts.parsed,
                condition_count(counts.conditions),
                counts.constant,
                counts.unmodeled_conditions
            ));
        }
        for model in &c.models {
            lines.push(format!(
                "{} · {:?} · {}",
                model.path, model.verdict, model.detail
            ));
            for detail in &model.additional_details {
                lines.push(format!("  {detail}"));
            }
        }
        lines.extend(c.issues.iter().cloned());
        if c.unmodeled_conditions > 0 {
            lines.push(format!(
                "Unmodeled conditions · showing {} of {}",
                c.unmodeled_locations.len(),
                c.unmodeled_conditions
            ));
            lines.extend(c.unmodeled_locations.iter().map(|name| format!("  {name}")));
        }
        lines.push(self.scope.into());
        lines.join("\n")
    }
}

pub fn scan_saved_sources(root: &Path) -> io::Result<SavedScan> {
    let root = root.canonicalize()?;
    // Do not turn an invalid root into a successful empty scan.
    std::fs::read_dir(&root)?;
    let ignored = crate::file_watcher::parse_gitignore_dirs(&root);
    let files = crate::file_watcher::startup_files(&root, ignored);
    let mut cache = Cache::new();
    let sample = check(&root, files, &mut cache, |_| true)
        .ok_or_else(|| io::Error::other("saved-source scan interrupted"))?;
    if !unchanged(&root, &cache, None) {
        return Err(io::Error::other("saved sources changed during the scan"));
    }
    let c = sample.coverage;
    let status = if c.constant + c.text_warnings > 0
        || c.models
            .iter()
            .any(|m| m.verdict == VerificationVerdict::Counterexample)
    {
        "findings"
    } else if c.truncated
        || c.errors > 0
        || c.skipped > 0
        || c.visited == 0
        || c.model_problems() > 0
    {
        "incomplete"
    } else {
        "checked"
    };
    let canonical_branch = sample.record.and_then(|r| r.certificate);
    let branch_certificate = canonical_branch
        .as_deref()
        .map(serde_json::from_slice)
        .transpose()?;
    Ok(SavedScan {
        status,
        scope: "Saved files only. Each condition and model stands alone. No whole-program proof.",
        implementation_proof_run: false,
        observations_compared: false,
        coverage: c,
        label: sample.label,
        branch_certificate,
        canonical_branch,
    })
}
