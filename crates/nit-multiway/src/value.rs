use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Value {
    /// A failed gate excludes this candidate from the frontier and result.
    pub gated: bool,
    /// Optional scheduling priority for scripted searches. Live candidates
    /// tie at zero. Ignore the old simulation-derived score when loading logs.
    #[serde(default, rename = "priority", skip_serializing_if = "is_zero")]
    pub score: f32,
    /// Only an explicit goal oracle can request early termination.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub terminal: bool,
}

fn is_zero(priority: &f32) -> bool {
    *priority == 0.0
}

impl Value {
    pub fn gate_verdict(gated: bool) -> Self {
        Self {
            gated,
            score: 0.0,
            terminal: false,
        }
    }
    pub fn is_viable(&self) -> bool {
        !self.gated
    }
}
