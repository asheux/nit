//! Compact contract shared by source-aware turns.
pub const GENOME_AGENT_INSTRUCTIONS: &str = "\
Use function ranges to choose what to inspect. Run nit quality --json for changed lines. \
Check the actual diff and cite a location, behavior and relevant test. Preserve useful \
comments. Keep cohesive code together. Never edit solely to lower a count. \
Nit analyzes saved changes automatically. Do not call evaluate_genome. \
NitSkills: read genome-quality for review guidance and genome-encoders for limits. \
Use nit_skill(name) or run `nit skills NAME`.";
