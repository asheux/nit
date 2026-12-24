//! Optional source context for agent prompts. Older files can still include
//! obsolete advisory settings. Explicit verification gates are configured
//! independently in `swarm.gates` and validated before a mission starts.

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct AgentGenomeConfig {
    /// Include cached source locations and function counts in agent prompts.
    #[serde(default = "super::default_true")]
    pub genome_context_enabled: bool,
}

impl Default for AgentGenomeConfig {
    fn default() -> Self {
        Self {
            genome_context_enabled: super::default_true(),
        }
    }
}
