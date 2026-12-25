use std::io::Read;
use std::path::Path;

use nit_core::BackendModelsMetadata;
use serde::Deserialize;

use super::binary::{
    normalize_claude_model_token, parse_claude_models_from_binary, select_current_claude_models,
};
use crate::agents::discover::isolated_probe;

pub(super) const MIN_ASCII_RUN_LENGTH: usize = 8;
const PREFERRED_DEFAULT_EFFORT: &str = "high";
const DEFAULT_CLAUDE_EFFORTS: &[&str] = &["low", "medium", "high"];
const ALIASES: &[&str] = &["opus", "sonnet", "haiku", "fable"];
const INIT: &[u8] =
    br#"{"type":"control_request","request_id":"nit-catalog","request":{"subtype":"initialize"}}
"#;
const ARGS: &[&str] = &[
    "--bare",
    "--print",
    "--input-format",
    "stream-json",
    "--output-format",
    "stream-json",
    "--verbose",
    "--no-session-persistence",
    "--tools",
    "",
    "--strict-mcp-config",
];

#[derive(Default)]
pub(in crate::agents) struct Catalog {
    pub authoritative: bool,
    pub models: Vec<String>,
    pub metadata: BackendModelsMetadata,
}

impl Catalog {
    fn add(&mut self, id: &str, efforts: &[String]) {
        if self.models.iter().any(|m| m == id) {
            return;
        }
        self.models.push(id.into());
        let window = if id.ends_with("[1m]") {
            1_000_000
        } else {
            200_000
        };
        self.metadata
            .effective_context_window_tokens
            .insert(id.into(), window);
        if !efforts.is_empty() {
            let default = pick_claude_default_effort(efforts);
            self.metadata
                .supported_efforts
                .insert(id.into(), efforts.to_vec());
            self.metadata
                .default_effort
                .insert(id.into(), default.clone());
            self.metadata.selected_effort.insert(id.into(), default);
        }
    }
}

/// Claude Code accepts arbitrary positional words as prompts. Never guess
/// subcommands such as "models". Initialize the SDK stream, then close stdin.
pub(in crate::agents) fn probe_claude_models(exe: &Path) -> Catalog {
    probe_with(exe, |args, input| isolated_probe(exe, args, input))
}

fn probe_with(exe: &Path, probe: impl Fn(&[&str], &[u8]) -> std::io::Result<Vec<u8>>) -> Catalog {
    if let Ok(output) = probe(ARGS, INIT) {
        if let Some(catalog) = parse_catalog(&output) {
            return catalog;
        }
    }
    // Older releases may lack --bare or the SDK catalog. Use only the aliases
    // advertised in the --model option, then try small legacy distributions.
    let help = probe(&["--help"], &[]).unwrap_or_default();
    let help = String::from_utf8_lossy(&help);
    let efforts = parse_effort_choices_from_help(&help).unwrap_or_default();
    let mut catalog = Catalog::default();
    for alias in help_aliases(&help) {
        catalog.add(alias, &efforts);
    }
    if catalog.models.is_empty() {
        if let Some(models) = legacy_models(exe) {
            for model in models {
                catalog.add(&model, &efforts);
            }
        }
    }
    catalog
}

fn legacy_models(exe: &Path) -> Option<Vec<String>> {
    const LIMIT: u64 = 16 * 1024 * 1024;
    let file = std::fs::File::open(exe).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > LIMIT {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(LIMIT).read_to_end(&mut bytes).ok()?;
    Some(select_current_claude_models(
        parse_claude_models_from_binary(&bytes),
    ))
}

fn help_aliases(help: &str) -> Vec<&str> {
    let mut names = Vec::new();
    for line in help
        .lines()
        .map(str::trim)
        .skip_while(|s| !s.starts_with("--model "))
        .take(6)
    {
        if !line.starts_with("--model ") && line.starts_with('-') {
            break;
        }
        for word in line.split(|c: char| !c.is_ascii_alphanumeric() && c != '-') {
            if ALIASES.contains(&word) && !names.contains(&word) {
                names.push(word);
            }
        }
    }
    names
}

// Deserialize only the catalog. Initialization also returns unrelated command,
// account and environment data which must never enter the cache or diagnostics.
#[derive(Deserialize)]
struct Envelope {
    #[serde(rename = "type")]
    kind: String,
    response: Response,
}
#[derive(Deserialize)]
struct Response {
    subtype: String,
    request_id: String,
    response: Contents,
}
#[derive(Deserialize)]
struct Contents {
    models: Vec<Model>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Model {
    value: String,
    resolved_model: Option<String>,
    supports_effort: Option<bool>,
    supported_effort_levels: Option<Vec<String>>,
}

fn model_id(raw: &str) -> Option<&str> {
    if raw.len() > 96 || raw.trim() != raw {
        return None;
    }
    let stem = raw.strip_suffix("[1m]").unwrap_or(raw);
    let stem = match stem.rsplit_once('-') {
        Some((prefix, date)) if date.len() == 8 && date.bytes().all(|b| b.is_ascii_digit()) => {
            prefix
        }
        _ => stem,
    };
    normalize_claude_model_token(stem).map(|_| raw)
}

fn parse_catalog(output: &[u8]) -> Option<Catalog> {
    for line in output.split(|b| *b == b'\n') {
        let Ok(msg) = serde_json::from_slice::<Envelope>(line) else {
            continue;
        };
        let reply = msg.response;
        if msg.kind != "control_response"
            || reply.request_id != "nit-catalog"
            || reply.subtype != "success"
        {
            continue;
        }
        let mut catalog = Catalog::default();
        for model in reply.response.models.into_iter().take(128) {
            let Some(id) = model
                .resolved_model
                .as_deref()
                .and_then(model_id)
                .or_else(|| model_id(&model.value))
                .or_else(|| {
                    ALIASES
                        .contains(&model.value.as_str())
                        .then_some(model.value.as_str())
                })
            else {
                continue;
            };
            let mut efforts = Vec::new();
            if model.supports_effort != Some(false) {
                if let Some(levels) = model.supported_effort_levels {
                    for value in levels {
                        if matches!(value.as_str(), "low" | "medium" | "high" | "xhigh" | "max")
                            && !efforts.contains(&value)
                        {
                            efforts.push(value);
                        }
                    }
                } else if model.supports_effort == Some(true) {
                    efforts.extend(DEFAULT_CLAUDE_EFFORTS.iter().map(|s| (*s).into()));
                }
            }
            catalog.add(id, &efforts);
        }
        if !catalog.models.is_empty() {
            catalog.authoritative = true;
            return Some(catalog);
        }
    }
    None
}

pub(super) fn pick_claude_default_effort(supported: &[String]) -> String {
    [PREFERRED_DEFAULT_EFFORT, "medium", "low"]
        .iter()
        .find_map(|target| {
            supported
                .iter()
                .find(|effort| effort.eq_ignore_ascii_case(target))
                .cloned()
        })
        .or_else(|| supported.first().cloned())
        .unwrap_or_else(|| PREFERRED_DEFAULT_EFFORT.to_string())
}

pub(crate) fn parse_effort_choices_from_help(help_output: &str) -> Option<Vec<String>> {
    let needle = "--effort";
    let start = help_output.find(needle)?;
    let after = &help_output[start + needle.len()..];
    let open = after.find('(')?;
    let close = after[open + 1..].find(')')?;
    let raw = &after[open + 1..open + 1 + close];

    let mut choices: Vec<String> = raw
        .split(',')
        .map(|piece| piece.trim().to_ascii_lowercase())
        .filter(|piece| !piece.is_empty() && piece.chars().all(|c| c.is_ascii_alphanumeric()))
        .collect();

    let rank = |effort: &str| match effort {
        "low" => 0u8,
        "medium" => 1,
        "high" => 2,
        "xhigh" => 3,
        "max" => 4,
        _ => 10,
    };
    choices.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| a.cmp(b)));
    choices.dedup();

    (!choices.is_empty()).then_some(choices)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(models: serde_json::Value) -> String {
        serde_json::json!({
            "type": "control_response",
            "response":{"request_id":"nit-catalog","subtype":"success",
                "response":{"models":models, "account":{"name":"not a model"}}}
        })
        .to_string()
    }

    #[test]
    fn uses_resolved_ids_once_in_cli_order_with_per_model_efforts() {
        let answer = response(serde_json::json!([
            {"value":"default","resolvedModel":"claude-opus-5-6","supportedEffortLevels":["medium","high","max","bad flag"]},
            {"value":"opus","resolvedModel":"claude-opus-5-6"},
            {"value":"novel","resolvedModel":"claude-novel-6","supportsEffort":false},
            {"value":"sonnet","resolvedModel":"claude-sonnet-4-6[1m]","supportedEffortLevels":["low","medium"]},
            {"value":"claude-3-5-haiku-20241022"}
        ]));
        let stream = format!("{{\"type\":\"system\"}}\n{answer}\n");
        let catalog = parse_catalog(stream.as_bytes()).unwrap();
        assert_eq!(
            catalog.models,
            [
                "claude-opus-5-6",
                "claude-novel-6",
                "claude-sonnet-4-6[1m]",
                "claude-3-5-haiku-20241022"
            ]
        );
        assert!(catalog.authoritative);
        let meta = catalog.metadata;
        assert_eq!(
            meta.supported_efforts["claude-opus-5-6"],
            ["medium", "high", "max"]
        );
        assert_eq!(meta.selected_effort["claude-opus-5-6"], "high");
        assert!(!meta.default_effort.contains_key("claude-novel-6"));
        assert_eq!(meta.selected_effort["claude-sonnet-4-6[1m]"], "medium");
        assert_eq!(
            meta.effective_context_window_tokens["claude-sonnet-4-6[1m]"],
            1_000_000
        );
    }

    #[test]
    fn unrelated_responses_diagnostics_and_lane_ids_are_not_models() {
        let valid = response(serde_json::json!([{"value":"sonnet"}]));
        assert_eq!(parse_catalog(valid.as_bytes()).unwrap().models, ["sonnet"]);
        for input in [
            valid.replace("nit-catalog", "different-request"),
            valid.replace("success", "error"),
            valid.replace("control_response", "system"),
            response(
                serde_json::json!([{"value":"default"},{"value":"--flag"},{"value":"local"},{"value":"claude-opus-5#shadow"},{"value":"x","resolvedModel":"claude-opus-5\ntext"}]),
            ),
            "Error: no such command. Try claude-opus-5".to_string(),
        ] {
            assert!(parse_catalog(input.as_bytes()).is_none());
        }
    }

    #[test]
    fn older_help_only_yields_model_option_aliases() {
        assert_eq!(help_aliases("  --fallback-model <model> haiku\n  --model <model> Use an alias\n    'fable', 'opus' or 'sonnet'\n  --next haiku"), ["fable","opus","sonnet"]);
        assert!(help_aliases("unrelated example: sonnet").is_empty());
    }

    // Run the fixture as data using the installed shell. On a busy Mac,
    // launching a freshly created executable can consume the entire probe
    // budget before the first line of the script runs. Keep the real
    // deadline, isolated environment, file-backed stdin and process count.
    #[cfg(unix)]
    fn probe_fixture(script: &Path) -> Catalog {
        probe_with(script, |args, input| {
            let mut argv = vec![script.to_str().unwrap()];
            argv.extend_from_slice(args);
            isolated_probe(Path::new("/bin/sh"), &argv, input)
        })
    }

    #[cfg(unix)]
    #[test]
    fn a_single_isolated_initialize_does_not_send_a_prompt_or_run_help() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("claude");
        let reply = response(serde_json::json!([{"value":"opus","resolvedModel":"claude-opus-5"}]));
        std::fs::write(
            &path,
            format!(
                r#"#!/bin/sh
set -eu
echo "$1" >> "$0.calls"
[ "$1" = --bare ]
# The macOS temporary directory can have both /var and /private/var spellings.
[ "$HOME" -ef "$PWD" ]
[ "$CLAUDE_CONFIG_DIR" -ef "$PWD" ]
[ "$CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC" = 1 ]
IFS= read -r request
[ "$request" = '{}' ]
if read -r more; then exit 7; fi
echo '{}'
"#,
                std::str::from_utf8(INIT).unwrap().trim(),
                reply
            ),
        )
        .unwrap();
        assert_eq!(probe_fixture(&path).models, ["claude-opus-5"]);
        assert_eq!(
            std::fs::read_to_string(path.with_extension("calls")).unwrap(),
            "--bare\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn degraded_discovery_retries_next_launch_and_never_guesses_effort() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("claude");
        std::fs::write(
            &path,
            r#"#!/bin/sh
echo "$1" >> "$0.calls"
[ "$1" = --help ] || exit 1
if read -r more; then exit 7; fi
echo "--model <model> Use 'opus' or 'sonnet'"
"#,
        )
        .unwrap();
        let catalog = probe_fixture(&path);
        assert_eq!(catalog.models, ["opus", "sonnet"]);
        assert_eq!(
            std::fs::read_to_string(path.with_extension("calls")).unwrap(),
            "--bare\n--help\n"
        );
        assert!(!catalog.authoritative);
        assert!(catalog.metadata.selected_effort.is_empty());
    }
}
