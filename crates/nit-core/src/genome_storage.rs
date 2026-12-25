//! On-disk genome report cache under `<workspace>/.nit/genome/v1/`.
//!
//! Each source report is written atomically to one of 256 shards.
//! The `schema` module encodes paths, `cache` handles reads and writes,
//! and `migrations` removes obsolete entries and enforces age and size
//! limits. Public calls tolerate cache failures.

mod cache;
mod errors;
mod migrations;
mod schema;

pub use cache::{delete_genome_report, load_genome_reports, persist_genome_report};
pub use migrations::gc_genome_cache;

#[cfg(test)]
#[path = "tests/genome_storage.rs"]
mod tests;

#[cfg(test)]
#[path = "tests/genome_storage_gc.rs"]
mod tests_gc;
