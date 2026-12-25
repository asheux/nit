//! Human-readable source analysis for logs and agent feedback.

use super::GenomeReport;

pub fn format_genome_report(report: &GenomeReport) -> String {
    let mut out = format!("[source review] {}\n", report.file_path.display());
    for rec in &report.recommendations {
        out.push_str(&rec.message);
        out.push('\n');
    }
    if report.function_scores.is_empty() && report.recommendations.is_empty() {
        out.push_str("No recognized functions.\n");
    }
    for score in report.function_scores.iter().take(3) {
        out.push_str(&format!(
            "Review lines {}–{} · weighted flow {} · control nodes {}\n",
            score.start_line, score.end_line, score.cognitive, score.cyclomatic
        ));
    }
    out
}
