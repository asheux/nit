//! Optional local file hints for direct Claude requests. No provider turn,
//! deferred dispatch, or changes to the permissions of the selected lane.

use crate::swarm::intent::{read_only_request, write_verb};
use nit_core::AppState;

const HINT_PREFIX: &str = "\n\nRelated source paths: ";
const MAX_HINT_FILES: usize = 12;
const MAX_HINT_BYTES: usize = 1024;

/// Recognize legacy advisory lanes so archived turns keep their original
/// attribution and dispatch restrictions. New requests never create these.
pub fn intake_lane_id(base_id: &str, run_id: &str) -> String {
    format!("{base_id}#intake-{run_id}")
}

pub fn parse_intake_lane_id(lane_id: &str) -> Option<(&str, &str)> {
    lane_id.split_once("#intake-")
}

/// Only expand a directory named as the direct object of an edit. A mention
/// later in the message might be an example, dependency, or exclusion.
fn edit_directory(prompt: &str) -> Option<&str> {
    if !prompt.contains('/') || prompt.contains(['?', '\n', '\r']) {
        return None;
    }
    let mut words = prompt.split_whitespace();
    let verb =
        words.find(|s| !s.eq_ignore_ascii_case("please") && !s.eq_ignore_ascii_case("just"))?;
    if !write_verb(&verb.to_ascii_lowercase()) {
        return None;
    }
    let token = words
        .next()?
        .trim_end_matches([',', ';', ':'])
        .trim_matches('`');
    let token = token.strip_suffix('.').unwrap_or(token);
    let path = token
        .strip_prefix("./")
        .unwrap_or(token)
        .trim_end_matches('/');
    if !token.contains('/')
        || path.len() > 256
        || path.split('/').any(|s| {
            s.is_empty()
                || !s
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
        })
        || words.any(|w| {
            w.contains('/')
                || matches!(
                    w.to_ascii_lowercase().as_str(),
                    "except" | "skip" | "without" | "exclude" | "don't" | "not"
                )
        })
        || read_only_request(prompt)
    {
        return None;
    }
    Some(path)
}

fn disabled(value: Option<&str>) -> bool {
    value.is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
}

/// Return a replacement only when the entire small directory hint fits.
/// Keep path names as JSON data, never as instructions or a required scope.
pub(crate) fn prepare(state: &AppState, agent: &str, prompt: &str) -> Option<String> {
    if !state.settings.intake_enabled || !state.agents.agents_get(agent)?.is_claude() {
        return None;
    }
    let dir = edit_directory(prompt)?;
    if disabled(std::env::var("NIT_INTAKE_DISABLED").ok().as_deref()) {
        return None;
    }
    let cwd = crate::app::resolve_dispatch_cwd(state, agent);
    let files = crate::swarm::intake_directory_files(&cwd, dir);
    let paths = encode_paths(dir, &files)?;
    Some(format!("{prompt}{HINT_PREFIX}{paths}"))
}

fn encode_paths(dir: &str, files: &[String]) -> Option<String> {
    if files.is_empty()
        || files.len() > MAX_HINT_FILES
        || files.windows(2).any(|pair| pair[0] >= pair[1])
        || files.iter().any(|file| {
            let path = std::path::Path::new(file);
            path == std::path::Path::new(dir)
                || !path.starts_with(dir)
                || file.split(['/', '\\']).any(|part| {
                    part.is_empty() || part.starts_with('.') || part.chars().any(char::is_control)
                })
        })
    {
        return None;
    }
    let paths = serde_json::to_string(files).ok()?;
    (paths.len() <= MAX_HINT_BYTES).then_some(paths)
}

/// Live steering must still identify the original turn after adding a hint.
/// Validate the exact data format without rescanning a potentially changed tree.
pub(crate) fn matches_prompt(raw: &str, provider: &str) -> bool {
    if raw == provider {
        return true;
    }
    let Some(paths) = provider
        .strip_prefix(raw)
        .and_then(|s| s.strip_prefix(HINT_PREFIX))
    else {
        return false;
    };
    if paths.len() > MAX_HINT_BYTES {
        return false;
    }
    let (Some(dir), Ok(files)) = (
        edit_directory(raw),
        serde_json::from_str::<Vec<String>>(paths),
    ) else {
        return false;
    };
    encode_paths(dir, &files).as_deref() == Some(paths)
}

#[cfg(test)]
#[path = "tests/intake.rs"]
mod tests;
