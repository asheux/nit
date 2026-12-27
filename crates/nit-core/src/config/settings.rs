use super::editor::EditorConfig;
use super::genome::AgentGenomeConfig;
use super::highlight::HighlightConfig;
use super::power::PowerConfig;
use super::swarm::SwarmConfig;

/// Top-level merged config — global TOML layered with the per-workspace
/// override. `#[serde(default)]` on the optional sub-blocks lets older config
/// files that predate a section keep deserializing.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Settings {
    pub highlight: HighlightConfig,
    pub editor: EditorConfig,
    #[serde(default)]
    pub genome: AgentGenomeConfig,
    #[serde(default)]
    pub swarm: SwarmConfig,
    #[serde(default)]
    pub power: PowerConfig,
    /// Include local source path hints for explicit directory edits in Claude chats.
    /// Set `NIT_INTAKE_DISABLED=1` to skip hints for a single launch.
    #[serde(default = "super::default_true")]
    pub intake_enabled: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            highlight: HighlightConfig::default(),
            editor: EditorConfig::default(),
            genome: AgentGenomeConfig::default(),
            swarm: SwarmConfig::default(),
            power: PowerConfig::default(),
            intake_enabled: super::default_true(),
        }
    }
}
