//! Source analysis for files, changed functions and agent prompts.
//! The historical grid experiment is confined to tests and research examples.

use std::fmt;
use std::path::Path;

use serde::{Deserialize, Serialize};

#[cfg(any(test, feature = "genome-study"))]
use nit_gol::Rule;

#[cfg(any(test, feature = "genome-study"))]
use crate::config::GolSeedSource;
use crate::seed::SeedEncoderId;
#[cfg(any(test, feature = "genome-study"))]
use crate::seed::{encode_seed, SeedInput, SeedParams};

pub mod delta;
mod format;
mod function_scores;
mod instructions;
#[cfg(any(test, feature = "genome-study"))]
mod outlier;
#[cfg(any(test, feature = "genome-study"))]
mod parsimony;
#[cfg(any(test, feature = "genome-study"))]
mod recommendations;
#[cfg(any(test, feature = "genome-study"))]
mod simulation;
#[cfg(any(test, feature = "genome-study"))]
mod source_scan;

pub use format::{format_genome_diff, format_genome_report};
#[cfg(any(test, feature = "genome-study"))]
use function_scores::surface_top_offender_recommendation;
pub use function_scores::{analyze_function_scores, compute_function_scores};
pub use instructions::GENOME_AGENT_INSTRUCTIONS;
#[cfg(any(test, feature = "genome-study"))]
pub use recommendations::generate_recommendations;

/// Percentage of the gap between the worst and second-worst AST encoder used
/// to lift the soft bottleneck. Capped by `simulation::SOFT_BOTTLENECK_MAX_LIFT`.
#[cfg(any(test, feature = "genome-study"))]
const SOFT_BOTTLENECK_LIFT_PCT: u32 = 15;

/// Below this threshold we skip the simulation while retaining source metrics.
#[cfg(any(test, feature = "genome-study"))]
const GENOME_MIN_SIGNIFICANT_LINES: usize = 20;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GenomeReport {
    /// Source-only reports never contain simulated measurements. Older caches
    /// predate this mode and deserialize as simulation reports.
    #[serde(default)]
    pub source_only: bool,
    pub file_path: std::path::PathBuf,
    pub encoder_scores: Vec<EncoderScore>,
    /// Meaningful only when [`Self::has_measurements`] is true. Small-file
    /// reports retain the historic 1.0 placeholder for compatibility.
    pub cross_encoder_consistency: f32,
    pub tier: GenomeTier,
    pub recommendations: Vec<GenomeRecommendation>,
    pub timestamp_ms: u64,
    /// Adaptive grid dimension chosen by `simulation::adaptive_grid_size`.
    pub grid_size: usize,
    /// Source patterns worth reviewing, including repeated comments and tiny functions.
    #[serde(default)]
    pub parsimony: ParsimonyInfo,
    /// Per-function counts, sorted by `cognitive` descending. Empty when no
    /// function-like nodes were recognized. These do not determine the tier.
    #[serde(default)]
    pub function_scores: Vec<FunctionScore>,
}

/// Per-function structural metrics surfaced by the agent-retry prompt:
/// where the function lives, its size, cognitive complexity, peak depth.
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

/// Parsimony analysis: measures whether code structure is proportional to purpose.
/// Detects over-split functions, excessive item counts, and comment padding that
/// inflate genome scores without improving actual code quality.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ParsimonyInfo {
    pub fn_count: usize,
    /// Average significant lines per function body (0.0 if no functions).
    pub avg_fn_body_lines: f32,
    /// Top-level items (fn, struct, enum, impl, trait, const, static, type) per
    /// 100 significant lines.
    pub item_density: f32,
    /// Ratio of comment lines to total non-blank lines (0.0–1.0).
    /// Comments include `//`, `///`, `/*`, `*` (doc + block continuation).
    #[serde(default)]
    pub comment_ratio: f32,
    /// Fraction of functions whose body is <= 5 significant lines (0.0–1.0).
    /// A high ratio means most functions are trivially small — likely predicate
    /// extraction or stub duplication rather than meaningful decomposition.
    #[serde(default)]
    pub tiny_fn_fraction: f32,
    /// Count of consecutive-duplicate `//` / `///` comment lines (each repeat
    /// of a non-blank comment after an identical prior comment counts once).
    /// A single duplicate is almost always a merge/refactor accident — it
    /// never carries new information — so any occurrence is flagged.
    #[serde(default)]
    pub duplicate_comment_lines: usize,
    /// `true` when the file shows signs of over-engineering for genome scores.
    /// When set, the tier is capped at Methuselah (IV).
    pub bloat_detected: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EncoderScore {
    pub encoder: SeedEncoderId,
    pub density: f32,
    pub components: usize,
    pub generations_survived: u32,
    pub peak_population: u32,
    pub cycle_period: Option<u32>,
    pub growth_class: GrowthClass,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum GrowthClass {
    /// Late sampled population exceeded the early sample by more than 15%.
    Expanding,
    /// Samples were within 15%, or a cycle ended the run before both samples.
    Stable,
    /// Late sampled population fell more than 15% below the early sample.
    Collapsing,
    /// Population died out completely.
    Extinct,
}

impl GrowthClass {
    pub fn label(self) -> &'static str {
        match self {
            GrowthClass::Expanding => "expanding",
            GrowthClass::Stable => "stable",
            GrowthClass::Collapsing => "collapsing",
            GrowthClass::Extinct => "extinct",
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum GenomeTier {
    StillLife = 0,
    Oscillator = 1,
    Spaceship = 2,
    Methuselah = 3,
    Replicator = 4,
}

/// Single source of truth for tier boundaries: `(upper_bound_inclusive, tier)`.
/// Hit-tested in order; the last entry is a sentinel matching all higher
/// generation counts.
const TIER_BOUNDARIES: &[(u32, GenomeTier)] = &[
    (50, GenomeTier::StillLife),
    (200, GenomeTier::Oscillator),
    (500, GenomeTier::Spaceship),
    (2000, GenomeTier::Methuselah),
    (u32::MAX, GenomeTier::Replicator),
];

impl GenomeTier {
    pub fn from_generations(g: u32) -> Self {
        for &(upper, tier) in TIER_BOUNDARIES {
            if g <= upper {
                return tier;
            }
        }
        GenomeTier::Replicator
    }

    pub fn numeral(&self) -> &str {
        match self {
            GenomeTier::StillLife => "I",
            GenomeTier::Oscillator => "II",
            GenomeTier::Spaceship => "III",
            GenomeTier::Methuselah => "IV",
            GenomeTier::Replicator => "V",
        }
    }

    pub fn name(&self) -> &str {
        match self {
            GenomeTier::StillLife => "Still Life",
            GenomeTier::Oscillator => "Oscillator",
            GenomeTier::Spaceship => "Spaceship",
            GenomeTier::Methuselah => "Methuselah",
            GenomeTier::Replicator => "Replicator",
        }
    }
}

impl fmt::Display for GenomeTier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", self.numeral(), self.name())
    }
}

/// Per-tier minimum cross-encoder consistency required for the next quality
/// label up. Driven by `quality_level` / `quality_reason`. StillLife has no
/// entry — it always falls through to the "low tier" reason.
const QUALITY_THRESHOLDS: &[(GenomeTier, f32, &str)] = &[
    (GenomeTier::Replicator, 0.85, "Exceptional"),
    (GenomeTier::Methuselah, 0.70, "Excellent"),
    (GenomeTier::Spaceship, 0.50, "Standard"),
    (GenomeTier::Oscillator, 0.25, "Minimum"),
];

impl GenomeReport {
    pub fn is_source_only(&self) -> bool {
        self.source_only
    }

    /// Whether the report contains simulation results. This also identifies
    /// older cached presets, whose tier and consistency were assigned directly.
    pub fn has_measurements(&self) -> bool {
        !self.encoder_scores.is_empty()
    }

    pub fn quality_level(&self) -> &'static str {
        if !self.has_measurements() {
            return "Unmeasured";
        }
        for &(tier, threshold, label) in QUALITY_THRESHOLDS {
            if self.tier == tier && self.cross_encoder_consistency >= threshold {
                return label;
            }
        }
        "Failing"
    }

    /// Short reason why quality is at its current level. Returns `None` if
    /// quality meets the tier's consistency threshold.
    pub fn quality_reason(&self) -> Option<&'static str> {
        if !self.has_measurements() {
            return Some("simulation skipped");
        }
        if self.tier == GenomeTier::StillLife {
            return Some("low tier");
        }
        let threshold = QUALITY_THRESHOLDS
            .iter()
            .find(|(tier, _, _)| *tier == self.tier)
            .map(|(_, t, _)| *t)?;
        (self.cross_encoder_consistency < threshold).then_some("low cons")
    }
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

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GenomeDiff {
    pub file_path: std::path::PathBuf,
    pub tier_before: GenomeTier,
    pub tier_after: GenomeTier,
    pub encoder_diffs: Vec<EncoderDiff>,
    pub consistency_before: f32,
    pub consistency_after: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EncoderDiff {
    pub encoder: SeedEncoderId,
    pub density_delta: f32,
    pub components_delta: i32,
    pub generations_delta: i32,
}

/// One syntax parse for editor saves, turn feedback and workspace indexing.
/// Tier and consistency are compatibility placeholders, never measurements.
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
        source_only: true,
        file_path: file_path.to_path_buf(),
        encoder_scores: Vec::new(),
        cross_encoder_consistency: 0.0,
        tier: GenomeTier::Spaceship,
        recommendations,
        timestamp_ms: now_millis(),
        grid_size: 0,
        parsimony: ParsimonyInfo::default(),
        function_scores,
    }
}

#[cfg(any(test, feature = "genome-study"))]
pub fn compute_genome_report(text: &str, file_path: &Path) -> GenomeReport {
    compute_genome_report_inner(text, file_path, simulation::MAX_GENERATIONS)
}

/// Test-only entry point with a reduced generation limit for fast tests.
#[cfg(test)]
pub fn compute_genome_report_fast(text: &str, file_path: &Path) -> GenomeReport {
    compute_genome_report_inner(text, file_path, 500)
}

#[cfg(any(test, feature = "genome-study"))]
fn compute_genome_report_inner(text: &str, file_path: &Path, max_generations: u32) -> GenomeReport {
    let significant_lines = count_significant_lines(text, Some(file_path));
    // Parsimony runs FIRST regardless of file size — its job is to catch
    // comment-bloat / duplicate-doc patterns, and those can exist in
    // small files too. Auto-passing a small file shouldn't silently
    // suppress the bloat detector (an agent could dump a file full of
    // duplicate `///` lines and a small body, and we'd miss it).
    let (parsimony_info, parsimony_recs) =
        parsimony::compute_parsimony(text, file_path, significant_lines);
    let function_scores = compute_function_scores(text, file_path);
    if significant_lines < GENOME_MIN_SIGNIFICANT_LINES {
        return small_file_report(
            file_path,
            significant_lines,
            parsimony_info,
            parsimony_recs,
            function_scores,
        );
    }

    let grid_size = simulation::adaptive_grid_size(significant_lines);
    let encoder_scores = run_encoders(text, file_path, grid_size, max_generations);
    let cross_encoder_consistency = simulation::compute_consistency(&encoder_scores);

    let tier = compute_tier(&encoder_scores, parsimony_info.bloat_detected);

    let mut recommendations = generate_recommendations(text, file_path, &encoder_scores);
    recommendations.extend(parsimony_recs);
    surface_top_offender_recommendation(&function_scores, &mut recommendations);

    GenomeReport {
        source_only: false,
        file_path: file_path.to_path_buf(),
        encoder_scores,
        cross_encoder_consistency,
        tier,
        recommendations,
        timestamp_ms: now_millis(),
        grid_size,
        parsimony: parsimony_info,
        function_scores,
    }
}

#[cfg(any(test, feature = "genome-study"))]
fn count_significant_lines(text: &str, file_path: Option<&Path>) -> usize {
    // Prefer AST-derived row count when tree-sitter can parse — sprinkling
    // attributes / docs doesn't move this count, so the small-file
    // threshold can't be gamed by padding. The regex fallback only runs
    // on unparseable files (unknown extension / missing grammar).
    if let Some(features) =
        crate::seed::encoders::ast_features::compute_ast_features(text, file_path)
    {
        return features.significant_rows;
    }
    text.lines()
        .filter(|line| {
            let trimmed = line.trim();
            !trimmed.is_empty() && !source_scan::is_comment_line(trimmed)
        })
        .count()
}

#[cfg(any(test, feature = "genome-study"))]
fn run_encoders(
    text: &str,
    file_path: &Path,
    grid_size: usize,
    max_generations: u32,
) -> Vec<EncoderScore> {
    let input = SeedInput {
        text,
        source: GolSeedSource::Editor,
        file_path: Some(file_path),
        version: 0,
    };
    let params = SeedParams::default();
    let conway = Rule::conway();

    simulation::QUALITY_ENCODERS
        .iter()
        .map(|&encoder_id| {
            let encoded = encode_seed(&input, encoder_id, &params, 0, 0, grid_size, grid_size);
            simulation::simulate_gol(
                encoder_id,
                &encoded.grid,
                encoded.stats.density,
                encoded.stats.components,
                conway,
                max_generations,
            )
        })
        .collect()
}

/// Adjust the shortest AST simulation by a bounded fraction of the gap
/// to the next shortest. This band summarizes simulated lifetimes only.
#[cfg(any(test, feature = "genome-study"))]
fn compute_tier(scores: &[EncoderScore], bloat_detected: bool) -> GenomeTier {
    let mut ast_gens: Vec<u32> = scores
        .iter()
        .filter(|s| simulation::AST_ENCODERS.contains(&s.encoder))
        .map(|s| s.generations_survived)
        .collect();
    ast_gens.sort_unstable();
    let raw_min = ast_gens.first().copied().unwrap_or(0);
    let effective_min = if ast_gens.len() >= 2 {
        let gap = ast_gens[1].saturating_sub(raw_min);
        let lift = (gap * SOFT_BOTTLENECK_LIFT_PCT / 100).min(simulation::SOFT_BOTTLENECK_MAX_LIFT);
        raw_min + lift
    } else {
        raw_min
    };
    let tier = GenomeTier::from_generations(effective_min);
    if bloat_detected && tier > GenomeTier::Methuselah {
        GenomeTier::Methuselah
    } else {
        tier
    }
}

#[cfg(any(test, feature = "genome-study"))]
fn small_file_report(
    file_path: &Path,
    significant_lines: usize,
    parsimony: ParsimonyInfo,
    mut recommendations: Vec<GenomeRecommendation>,
    function_scores: Vec<FunctionScore>,
) -> GenomeReport {
    // The tier IV cap applies to simulated results. It must never raise the
    // small-file preset when a source-level check flags a problem.
    recommendations.insert(0, GenomeRecommendation {
        metric: "file_size".into(),
        severity: RecommendationSeverity::Info,
        message: format!(
            "Only {significant_lines} significant lines. Simulation requires {GENOME_MIN_SIGNIFICANT_LINES}. Keep small files minimal."
        ),
        location: None,
    });
    GenomeReport {
        source_only: false,
        file_path: file_path.to_path_buf(),
        encoder_scores: Vec::new(),
        cross_encoder_consistency: 1.0,
        tier: GenomeTier::Spaceship,
        recommendations,
        timestamp_ms: now_millis(),
        grid_size: 0,
        parsimony,
        function_scores,
    }
}

fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn compute_genome_diff(before: &GenomeReport, after: &GenomeReport) -> GenomeDiff {
    let encoder_diffs = after
        .encoder_scores
        .iter()
        .filter_map(|after_score| diff_encoder(before, after_score))
        .collect();

    GenomeDiff {
        file_path: after.file_path.clone(),
        tier_before: before.tier,
        tier_after: after.tier,
        encoder_diffs,
        consistency_before: before.cross_encoder_consistency,
        consistency_after: after.cross_encoder_consistency,
    }
}

// An absent baseline is not a measurement of zero. Only compare encoders
// that ran on both revisions.
fn diff_encoder(before: &GenomeReport, after_score: &EncoderScore) -> Option<EncoderDiff> {
    let before_score = before
        .encoder_scores
        .iter()
        .find(|s| s.encoder == after_score.encoder)?;
    Some(EncoderDiff {
        encoder: after_score.encoder,
        density_delta: after_score.density - before_score.density,
        components_delta: after_score.components as i32 - before_score.components as i32,
        generations_delta: after_score.generations_survived as i32
            - before_score.generations_survived as i32,
    })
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
#[path = "tests/genome_parsimony.rs"]
mod parsimony_tests;

#[cfg(test)]
#[path = "tests/genome_adversarial.rs"]
mod adversarial;

#[cfg(test)]
#[path = "tests/genome_proptest.rs"]
mod proptest;
