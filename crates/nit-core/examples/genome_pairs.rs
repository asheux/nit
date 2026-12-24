//! Measure edit coverage on matched source files, without executing them.
//!
//! For https://github.com/jkoppel/QuixBugs at 4257f44b0ff1181dedaedee6a447e133219fcebf,
//! set Q to the checkout and run once for each language:
//!
//!     cargo run --locked -p nit-core --features genome-study --example genome_pairs -- "$Q/python_programs" "$Q/correct_python_programs"
//!     cargo run --locked -p nit-core --features genome-study --example genome_pairs -- "$Q/java_programs" "$Q/correct_java_programs"
//!
//! The corrected directory defines the sample. Use the original files verbatim.
//! Module documentation, packages and imports can differ alongside the fixes,
//! so whole-file differences cannot be attributed to a particular edit.
//! A signal indicates an observed change. Neither correctness nor defect
//! prediction can be inferred from this set of known repairs.
//! These are exploratory results. Several edits were inspected while
//! developing the detector, and both languages cover the same algorithms.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

use nit_core::compute_genome_report;
use nit_core::genome_report::{analyze_function_scores, delta::analyze_delta};
use serde::Serialize;

#[derive(Default, Serialize)]
struct Coverage {
    pairs: usize,
    whitespace_separated_words_changed: usize,
    structure_compared: usize,
    structure_changed: usize,
    structure_unavailable: BTreeMap<String, &'static str>,
    both_simulated: usize,
    tier_higher: usize,
    tier_lower: usize,
    tier_same: usize,
    measured_tiers_by_file: BTreeMap<String, [String; 2]>,
    delta_analyzed: usize,
    delta_flagged: usize,
    delta_flagged_with_unchanged_structure: usize,
    delta_kinds_by_file: BTreeMap<String, Vec<&'static str>>,
    delta_silent: Vec<String>,
    unchanged_structure_and_silent_delta: Vec<String>,
    delta_unavailable: BTreeMap<String, &'static str>,
    comment_controls_analyzed: usize,
    comment_controls_flagged: usize,
    comment_controls_words_changed: usize,
}

// Compare multisets, ignoring line numbers and function order.
fn structure(text: &str, path: &Path) -> Result<Vec<impl Ord>, &'static str> {
    let mut scores: Vec<_> = analyze_function_scores(text, path)?
        .into_iter()
        .map(|f| (f.kind, f.node_count, f.max_depth, f.cognitive, f.cyclomatic))
        .collect();
    if scores.is_empty() {
        return Err("no recognized functions");
    }
    scores.sort_unstable();
    Ok(scores)
}

impl Coverage {
    fn observe(&mut self, name: &str, before: &str, after: &str) {
        let path = Path::new(name);
        self.pairs += 1;
        if before.split_whitespace().ne(after.split_whitespace()) {
            self.whitespace_separated_words_changed += 1;
        }
        let unchanged = match (structure(before, path), structure(after, path)) {
            (Ok(old), Ok(new)) => {
                self.structure_compared += 1;
                self.structure_changed += usize::from(old != new);
                old == new
            }
            (Err(reason), _) | (_, Err(reason)) => {
                self.structure_unavailable.insert(name.into(), reason);
                false
            }
        };

        let old = compute_genome_report(before, path);
        let new = compute_genome_report(after, path);
        if old.has_measurements() && new.has_measurements() {
            self.both_simulated += 1;
            self.measured_tiers_by_file
                .insert(name.into(), [old.tier.to_string(), new.tier.to_string()]);
            match new.tier.cmp(&old.tier) {
                Ordering::Greater => self.tier_higher += 1,
                Ordering::Less => self.tier_lower += 1,
                Ordering::Equal => self.tier_same += 1,
            }
        }

        match analyze_delta(before, after, path) {
            Ok(changes) => {
                self.delta_analyzed += 1;
                if changes.is_empty() {
                    self.delta_silent.push(name.into());
                    if unchanged {
                        self.unchanged_structure_and_silent_delta.push(name.into());
                    }
                } else {
                    self.delta_flagged += 1;
                    self.delta_flagged_with_unchanged_structure += usize::from(unchanged);
                    self.delta_kinds_by_file.insert(
                        name.into(),
                        changes.iter().map(|c| c.kind.as_str()).collect(),
                    );
                }
            }
            Err(reason) => {
                self.delta_unavailable.insert(name.into(), reason);
            }
        }

        // Negative control: shift line numbers without changing the body.
        let prefix = if name.ends_with(".py") { "#" } else { "//" };
        let control = format!("{prefix} review control\n{before}");
        if let Ok(changes) = analyze_delta(before, &control, path) {
            self.comment_controls_analyzed += 1;
            self.comment_controls_flagged += usize::from(!changes.is_empty());
            self.comment_controls_words_changed +=
                usize::from(before.split_whitespace().ne(control.split_whitespace()));
        }
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let [buggy, corrected] = args.as_slice() else {
        return Err("usage: genome_pairs <buggy-dir> <corrected-dir>".into());
    };

    let mut coverage = Coverage::default();
    let mut names = Vec::new();
    for entry in fs::read_dir(corrected)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| "non-UTF8 filename")?;
        if name.ends_with(".java")
            || (name.ends_with(".py") && name != "node.py" && !name.ends_with("_test.py"))
        {
            names.push(name);
        }
    }
    if names.is_empty() {
        return Err("no Python or Java programs in corrected directory".into());
    }
    names.sort();
    for name in names {
        let before = fs::read_to_string(buggy.join(&name))?;
        let after = fs::read_to_string(corrected.join(&name))?;
        coverage.observe(&name, &before, &after);
    }
    println!("{}", serde_json::to_string_pretty(&coverage)?);
    Ok(())
}
