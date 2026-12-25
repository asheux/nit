//! Source analysis for files, changed functions and agent prompts.

use std::path::Path;

use serde::{Deserialize, Serialize};

pub mod delta;
mod format;
mod function_scores;
mod instructions;

pub use format::format_genome_report;
pub use function_scores::{analyze_function_scores, compute_function_scores};
pub use instructions::GENOME_AGENT_INSTRUCTIONS;

pub type GenomeReportMap = std::collections::HashMap<std::path::PathBuf, GenomeReport>;

/// The cache loader must reject old reports carrying synthetic scores or
/// advice. Only reports in this source-analysis format can be reused.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GenomeReport {
    pub file_path: std::path::PathBuf,
    pub timestamp_ms: u64,
    pub recommendations: Vec<GenomeRecommendation>,
    /// Per-function counts, sorted by cognitive complexity descending.
    pub function_scores: Vec<FunctionScore>,
}

/// Structural counts for one function in a source file.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FunctionScore {
    pub kind: String,
    pub start_line: u32,
    pub end_line: u32,
    pub node_count: u32,
    pub max_depth: u8,
    /// Sum of `1 + cf_depth` over nodes Nit classifies as control flow.
    pub cognitive: u32,
    /// Count of nodes Nit classifies as control flow. This proxy includes
    /// nested functions and may include returns, depending on the grammar.
    pub cyclomatic: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GenomeRecommendation {
    pub metric: String,
    pub severity: RecommendationSeverity,
    pub message: String,
    pub location: Option<String>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RecommendationSeverity {
    Critical,
    Warning,
    Info,
}

/// Parse once for editor saves, turn feedback and workspace indexing.
pub fn compute_source_report(text: &str, file_path: &Path) -> GenomeReport {
    let mut recommendations = Vec::new();
    let function_scores = analyze_function_scores(text, file_path).unwrap_or_else(|reason| {
        recommendations.push(GenomeRecommendation {
            metric: "analysis_unavailable".into(),
            severity: RecommendationSeverity::Info,
            message: format!("Source analysis unavailable ({reason})."),
            location: None,
        });
        Vec::new()
    });
    GenomeReport {
        file_path: file_path.to_path_buf(),
        timestamp_ms: now_millis(),
        recommendations,
        function_scores,
    }
}

fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
#[path = "tests/genome_report.rs"]
mod tests;

#[cfg(test)]
#[path = "tests/genome_check.rs"]
mod genome_check;

#[cfg(test)]
#[path = "tests/genome_function_scores.rs"]
mod function_scores_tests;

#[cfg(test)]
#[path = "tests/genome_adversarial.rs"]
mod adversarial;

#[cfg(test)]
#[path = "tests/genome_proptest.rs"]
mod proptest;
