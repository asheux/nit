//! Check source reports against real files with different control flow.

use std::path::Path;

use crate::genome_report::compute_source_report;

#[test]
fn source_reports_point_to_functions_in_the_input_file() {
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for name in ["state/defaults.rs", "state/cmd_line.rs"] {
        let file = base.join(name);
        let text = std::fs::read_to_string(&file).unwrap();
        let report = compute_source_report(&text, &file);
        assert_eq!(report.file_path, file);
        let scores = &report.function_scores;
        assert!(!scores.is_empty(), "no functions found in {name}");
        let lines = text.lines().count();
        for score in scores {
            assert!(score.start_line > 0 && score.start_line <= score.end_line);
            assert!(score.end_line as usize <= lines, "{name}");
            assert!(score.node_count > 0);
        }
        assert!(scores
            .windows(2)
            .all(|pair| pair[0].cognitive >= pair[1].cognitive));
    }
}
