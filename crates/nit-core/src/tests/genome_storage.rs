//! On-disk genome cache tests. Sub-modules cover round-trip persistence,
//! and garbage collection. Shared fixtures live here so
//! each sub-module can construct a `GenomeReport` without duplicating the
//! field set.

use std::path::Path;

use crate::genome_report::GenomeReport;

#[path = "genome_storage/gc.rs"]
mod gc;
#[path = "genome_storage/round_trip.rs"]
mod round_trip;

pub(super) fn sample_report(file_path: &Path) -> GenomeReport {
    GenomeReport {
        file_path: file_path.to_path_buf(),
        recommendations: Vec::new(),
        timestamp_ms: 1_700_000_000_000,
        function_scores: Vec::new(),
    }
}
