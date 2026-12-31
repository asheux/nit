//! Imported reports describe the local checker run. The simulation never
//! verifies code itself or treats an agent's prose as a check result.
use super::{Module, TEAMS};
use serde::Deserialize;
use serde_json::Value;

const PROPERTY: &str = "main.assertion.1";

#[derive(Deserialize)]
pub(super) struct Proof {
    pub team: String,
    pub path: String,
    pub frames: u8,
    pub report: Value,
}

fn digest(value: &Value) -> bool {
    value.as_str().is_some_and(|s| {
        s.len() == 64
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

impl Proof {
    // Validate the paired-run shape emitted by the cooldown demo. This
    // checks consistency only; it cannot authenticate an imported report.
    fn selected<'a>(&self, pass: &'a Value, description: &str, status: &str) -> Option<&'a str> {
        let hashes = pass["inputs_blake3"].as_object()?;
        if pass["harness"] != "check.c"
            || hashes.len() != 2
            || !digest(hashes.get("check.c")?)
            || !digest(hashes.get(&self.path)?)
        {
            return None;
        }
        let mut location = None;
        for check in pass["checks"].as_array()? {
            if check["property"] == PROPERTY {
                if location.is_some()
                    || check["harness_assertion"] != true
                    || check["description"] != description
                    || check["status"] != status
                {
                    return None;
                }
                location = Some(check["location"].as_str()?.strip_prefix("check.c:")?);
            } else if check["status"] != "SUCCESS" {
                // Only the selected property can fail in the control.
                return None;
            }
        }
        location.filter(|line| !line.is_empty())
    }

    fn valid(&self, action: &str, frames: u8) -> bool {
        let report = &self.report;
        let candidate = &report["candidate"];
        let control = &report["control"];
        let description =
            format!("{action} cooldown steps toward zero and stays there (0..{frames})");
        self.path == format!("{action}.c")
            && self.frames == frames
            && report["property"] == PROPERTY
            && report["verdict"] == "verified"
            && candidate["verdict"] == "verified"
            && control["verdict"] == "counterexample"
            && candidate["checker"]
                .as_str()
                .is_some_and(|s| s.starts_with("CBMC "))
            && candidate["checker"] == control["checker"]
            && candidate["unwind"] == 16
            && control["unwind"] == 16
            && candidate["inputs_blake3"]["check.c"] == control["inputs_blake3"]["check.c"]
            && candidate["inputs_blake3"][&self.path] != control["inputs_blake3"][&self.path]
            && self
                .selected(candidate, &description, "SUCCESS")
                .is_some_and(|location| {
                    self.selected(control, &description, "FAILURE") == Some(location)
                })
    }
}

pub(super) fn modules(proofs: Vec<Proof>) -> Result<Vec<Module>, String> {
    let mut modules: Vec<_> = TEAMS
        .iter()
        .map(|&(name, _, _)| Module {
            path: format!("game/{}/cooldown.c", name.to_ascii_lowercase()),
            proof: None,
            fixed: false,
        })
        .collect();
    for proof in proofs {
        let team = TEAMS
            .iter()
            .position(|&(name, _, _)| name == proof.team)
            .ok_or_else(|| format!("unknown proof team: {}", proof.team))?;
        let (name, action, frames) = TEAMS[team];
        if modules[team].proof.is_some() || modules.iter().any(|m| m.path == proof.path) {
            return Err(format!("duplicate proof team or module: {name}"));
        }
        if !proof.valid(action, frames) {
            return Err(format!("unexpected checker report or cooldown for {name}"));
        }
        modules[team].path.clone_from(&proof.path);
        modules[team].proof = Some(proof);
    }
    Ok(modules)
}
