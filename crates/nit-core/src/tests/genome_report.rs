use super::*;

#[test]
fn source_report_analyzes_one_hundred_functions_within_budget() {
    // Build a ~10KB Rust source.
    let mut code = String::with_capacity(12_000);
    for i in 0..100 {
        code.push_str(&format!(
            "/// Function number {i}.\n\
             pub fn func_{i}(x: i32) -> i32 {{\n\
             \tlet result = x + {i};\n\
             \tresult\n\
             }}\n\n"
        ));
    }
    assert!(code.len() > 5_000);

    let path = Path::new("perf.rs");
    let start = std::time::Instant::now();
    let report = compute_source_report(&code, path);
    let elapsed = start.elapsed();

    assert!(report.recommendations.is_empty());
    assert_eq!(report.function_scores.len(), 100);
    assert!(
        elapsed < std::time::Duration::from_secs(2),
        "computing a source report took {elapsed:?} (limit 2 s)"
    );
}

#[test]
fn report_exposes_source_counts_and_limits_the_prompt_to_three_functions() {
    let source = "fn a() {}\nfn b(x: i32) { if x > 0 {} }\nfn c() {}\nfn d() {}";
    let report = compute_source_report(source, Path::new("input.rs"));
    assert_eq!(report.function_scores.len(), 4);
    let text = format_genome_report(&report);
    assert!(text.starts_with(
        "[source review] input.rs\nReview lines 2–2 · weighted flow 1 · control nodes 1"
    ));
    assert_eq!(text.matches("Review lines").count(), 3);

    let json = serde_json::to_value(&report).unwrap();
    let keys = json
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        keys,
        [
            "file_path",
            "timestamp_ms",
            "recommendations",
            "function_scores"
        ]
        .into()
    );
}

#[test]
fn empty_file_report_is_distinct_from_unavailable_analysis() {
    let path = Path::new("input.rs");
    let constants = compute_source_report("const LIMIT: usize = 42;", path);
    assert!(format_genome_report(&constants).contains("No recognized functions."));
    for (source, file, reason) in [
        ("fn f( {", path, "syntax error"),
        ("text", Path::new("input.unknown"), "unsupported language"),
    ] {
        let report = compute_source_report(source, file);
        assert!(report.function_scores.is_empty());
        assert_eq!(report.recommendations[0].metric, "analysis_unavailable");
        let text = format_genome_report(&report);
        assert!(text.contains(reason));
        assert!(!text.contains("No recognized functions."));
    }
}
