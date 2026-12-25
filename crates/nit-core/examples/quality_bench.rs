//! Time the editor's source analysis on warm, in-memory inputs.
use nit_core::genome_report::compute_source_report;
use std::hint::black_box;
use std::path::PathBuf;
use std::time::Instant;

fn measure(files: &[(PathBuf, String)]) -> f64 {
    let start = Instant::now();
    for (path, text) in files {
        black_box(compute_source_report(black_box(text), path));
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
        assert!(
            !source.function_scores.is_empty(),
            "no usable functions in {path:?}"
        );
        functions += source.function_scores.len();
    }
    let mut batches: [f64; 7] = std::array::from_fn(|_| measure(&files));
    batches.sort_by(f64::total_cmp);
    println!(
        "{} files, {functions} functions · median of 7 warm batches · {:.3} ms",
        files.len(),
        batches[3]
    );
}
