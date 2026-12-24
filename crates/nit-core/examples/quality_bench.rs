//! Compare the editor analysis paths on identical in-memory sources.
use nit_core::genome_report::{compute_genome_report, compute_source_report, GenomeReport};
use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::time::Instant;

type Analyze = fn(&str, &Path) -> GenomeReport;

fn measure(files: &[(PathBuf, String)], analyze: Analyze) -> f64 {
    let start = Instant::now();
    for (path, text) in files {
        black_box(analyze(black_box(text), path));
    }
    start.elapsed().as_secs_f64() * 1000.0
}

fn main() {
    let files: Vec<_> = std::env::args_os()
        .skip(1)
        .map(|arg| {
            let path = PathBuf::from(arg);
            let text = std::fs::read_to_string(&path).expect("read benchmark input");
            (path, text)
        })
        .collect();
    assert!(!files.is_empty(), "supply one or more source files");
    let mut functions = 0;
    for (path, text) in &files {
        let source = compute_source_report(text, path);
        let full = compute_genome_report(text, path);
        assert!(
            !source.function_scores.is_empty(),
            "no usable functions in {path:?}"
        );
        assert!(full.has_measurements(), "simulation skipped {path:?}");
        assert_eq!(source.function_scores.len(), full.function_scores.len());
        for (a, b) in source.function_scores.iter().zip(&full.function_scores) {
            assert_eq!(
                (
                    a.start_line,
                    a.end_line,
                    a.cognitive,
                    a.cyclomatic,
                    a.max_depth,
                    a.node_count
                ),
                (
                    b.start_line,
                    b.end_line,
                    b.cognitive,
                    b.cyclomatic,
                    b.max_depth,
                    b.node_count
                )
            );
        }
        functions += source.function_scores.len();
    }
    let mut source = [0.0; 7];
    let mut full = [0.0; 7];
    for i in 0..7 {
        if i % 2 == 0 {
            source[i] = measure(&files, compute_source_report);
            full[i] = measure(&files, compute_genome_report);
        } else {
            full[i] = measure(&files, compute_genome_report);
            source[i] = measure(&files, compute_source_report);
        }
    }
    source.sort_by(f64::total_cmp);
    full.sort_by(f64::total_cmp);
    println!("{} files, {functions} functions · median of 7 warm batches in ms · source {:.3}, simulation {:.3}, ratio {:.1}x",
        files.len(), source[3], full[3], full[3] / source[3]);
}
