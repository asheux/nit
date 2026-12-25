//! Function metrics, nesting weights and ordering in source reports.

use std::path::Path;

use crate::genome_report::{analyze_function_scores, compute_source_report};

#[test]
fn source_analysis_distinguishes_missing_grammar_parse_error_and_no_functions() {
    assert_eq!(
        analyze_function_scores("hello", Path::new("unknown.txt")).unwrap_err(),
        "unsupported language"
    );
    let path = Path::new("declarations.rs");
    assert_eq!(
        analyze_function_scores("fn broken(", path).unwrap_err(),
        "syntax error"
    );
    assert!(analyze_function_scores("struct S;", path)
        .unwrap()
        .is_empty());
}

#[test]
fn source_analysis_matches_editor_metrics_for_valid_functions() {
    let code = "fn f(x: bool) { if x { while x {} } }";
    let path = Path::new("nested.rs");
    let scores = analyze_function_scores(code, path).unwrap();
    assert_eq!(scores.len(), 1);
    assert_eq!(scores[0].cyclomatic, 2);
    assert_eq!(scores[0].cognitive, 3);
    let report = compute_source_report(code, path);
    assert_eq!(report.function_scores.len(), 1);
    assert_eq!(scores[0].node_count, report.function_scores[0].node_count);
    assert_eq!(scores[0].cognitive, report.function_scores[0].cognitive);
}

#[test]
fn flat_function_records_low_cognitive_complexity() {
    let code = r#"
fn add(a: i32, b: i32) -> i32 {
    a + b
}
"#;
    let report = compute_source_report(code, Path::new("flat.rs"));
    assert_eq!(report.function_scores.len(), 1);
    let score = &report.function_scores[0];
    assert_eq!((score.cognitive, score.cyclomatic), (0, 0));
    assert!(score.node_count > 0);
}

#[test]
fn nested_branches_score_higher_than_flat_branches() {
    let nested = r#"
fn complex(items: &[i32]) -> i32 {
    let mut acc = 0;
    for v in items {
        if *v > 0 {
            for w in items {
                if *w > *v {
                    acc += v + w;
                }
            }
        }
    }
    acc
}
"#;
    let flat = r#"
fn simple(items: &[i32]) -> i32 {
    let mut acc = 0;
    for v in items {
        acc += v;
    }
    acc
}
"#;
    let nested_report = compute_source_report(nested, Path::new("nested.rs"));
    let flat_report = compute_source_report(flat, Path::new("flat.rs"));
    assert_eq!(nested_report.function_scores.len(), 1);
    assert_eq!(flat_report.function_scores.len(), 1);
    let nested = &nested_report.function_scores[0];
    let flat = &flat_report.function_scores[0];
    assert_eq!((nested.cognitive, nested.cyclomatic), (10, 4));
    assert_eq!((flat.cognitive, flat.cyclomatic), (1, 1));
}

#[test]
fn function_scores_sorted_worst_first() {
    let code = r#"
fn easy(a: i32) -> i32 {
    a + 1
}

fn hard(items: &[i32]) -> i32 {
    let mut acc = 0;
    for v in items {
        if *v > 0 {
            if *v > 10 {
                if *v > 100 {
                    acc += v;
                }
            }
        }
    }
    acc
}
"#;
    let report = compute_source_report(code, Path::new("sort.rs"));
    let scores = &report.function_scores;
    assert_eq!(scores.len(), 2);
    assert!(scores[0].cognitive > scores[1].cognitive);
    assert!(scores[0].start_line > scores[1].start_line);
}

#[test]
fn empty_file_yields_no_function_scores() {
    let report = compute_source_report("", Path::new("empty.rs"));
    assert!(report.function_scores.is_empty());
    assert!(report.recommendations.is_empty());
}

#[test]
fn python_lambda_keyword_does_not_count_as_a_second_function() {
    let scores = analyze_function_scores("f = lambda x: x\n", Path::new("a.py")).unwrap();
    assert_eq!(scores.len(), 1);
    assert_eq!(scores[0].kind, "lambda");
}
