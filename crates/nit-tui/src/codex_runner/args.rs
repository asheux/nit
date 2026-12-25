use std::path::Path;
use std::process::Command;

use super::CodexRunnerConfig;

pub(super) fn codex_exec_endpoint_label(agent_id: &str, resume_thread_id: Option<&str>) -> String {
    let model_slug = codex_model_slug_for_agent_id(agent_id);
    let suffix = if model_slug == agent_id {
        String::new()
    } else {
        format!(" (agent {agent_id})")
    };
    if let Some(thread_id) = resume_thread_id {
        format!(
            "codex exec resume {} -m {model_slug}{suffix}",
            shorten_thread_id(thread_id),
        )
    } else {
        format!("codex exec -m {model_slug}{suffix}")
    }
}

// Strip every clone-style suffix in one go: split on the first '#'. Known
// suffix conventions (`#swarm-…`, `#chat-clone-…`, `#shadow-…`, `#mp-pane-…`)
// all start with `#`, and base model slugs never contain `#`. Handles nested
// suffixes like `claude-opus-4-7#mp-pane-01#swarm-mis-001-clone-01` — the
// FIRST `#` separates the model slug from the lane decoration.
pub(crate) fn codex_model_slug_for_agent_id(agent_id: &str) -> &str {
    match agent_id.split_once('#') {
        Some((base, _)) if !base.trim().is_empty() => base,
        _ => agent_id,
    }
}

pub(super) fn build_codex_mcp_tool_call(
    agent_id: &str,
    prompt: &str,
    cwd: &Path,
    reasoning_effort: Option<&str>,
    config: &CodexRunnerConfig,
    resume_thread_id: Option<&str>,
) -> (&'static str, serde_json::Value) {
    if let Some(thread_id) = resume_thread_id {
        return (
            "codex-reply",
            serde_json::json!({ "threadId": thread_id, "prompt": prompt }),
        );
    }

    let mut args = serde_json::Map::new();
    args.insert(
        "prompt".into(),
        serde_json::Value::String(prompt.to_string()),
    );
    args.insert(
        "model".into(),
        serde_json::Value::String(codex_model_slug_for_agent_id(agent_id).to_string()),
    );
    args.insert(
        "cwd".into(),
        serde_json::Value::String(cwd.to_string_lossy().to_string()),
    );
    if let Some(effort) = reasoning_effort.map(str::trim).filter(|s| !s.is_empty()) {
        args.insert(
            "config".into(),
            serde_json::json!({ "model_reasoning_effort": effort }),
        );
    }
    if let Some(sandbox) = config.sandbox.as_deref() {
        args.insert(
            "sandbox".into(),
            serde_json::Value::String(sandbox.to_string()),
        );
    }
    if let Some(policy) = config
        .approval_policy
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        args.insert(
            "approval-policy".into(),
            serde_json::Value::String(policy.to_string()),
        );
    }
    ("codex", serde_json::Value::Object(args))
}

// Bind the child process cwd as well as the Codex session cwd.
pub(super) fn prepare_codex_command(
    config: &CodexRunnerConfig,
    cwd: &Path,
    args: Vec<String>,
) -> Command {
    let mut cmd = config.command();
    cmd.current_dir(cwd).args(args);
    cmd
}

pub(super) fn build_codex_exec_args(
    agent_id: &str,
    cwd: &Path,
    persist_session: bool,
    reasoning_effort: Option<&str>,
    out_file: &Path,
    resume_thread_id: Option<&str>,
    config: &CodexRunnerConfig,
) -> Vec<String> {
    // exec owns the sandbox and config options, including for resume.
    // Codex accepts top-level "-a" but ignores it in exec mode.
    let mut args = vec!["exec".into()];
    if let Some(sandbox) = config.sandbox.as_deref() {
        args.push("-s".into());
        args.push(sandbox.to_string());
    }
    if let Some(policy) = config
        .approval_policy
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        args.push("-c".into());
        args.push(format!("approval_policy={policy:?}"));
    }

    // Without an explicit directory, resume restores the thread's old
    // workspace even when we launch the subprocess in a different cwd.
    args.push("-C".into());
    args.push(cwd.to_string_lossy().to_string());
    if resume_thread_id.is_some() {
        args.push("resume".into());
    }
    args.push("--json".into());
    if resume_thread_id.is_none() {
        args.push("--color".into());
        args.push("never".into());
        if !persist_session {
            args.push("--ephemeral".into());
        }
    }
    args.push("-m".into());
    args.push(codex_model_slug_for_agent_id(agent_id).to_string());
    if let Some(effort) = reasoning_effort.map(str::trim).filter(|s| !s.is_empty()) {
        // Override any global config (e.g. `xhigh`) that some models don't support.
        args.push("-c".into());
        args.push(format!("model_reasoning_effort={effort:?}"));
    }
    push_nit_mcp_config_args(&mut args, config, agent_id);
    args.push("-o".into());
    args.push(out_file.to_string_lossy().to_string());
    if let Some(thread_id) = resume_thread_id {
        args.push(thread_id.to_string());
    }
    args.push("-".into());
    args
}

// Push `-c mcp_servers.nit=...` overrides so the child Codex process can
// discover the back-channel MCP server via a TOML inline table. Agent id
// propagates via env so signals/claims carry the right `posted_by`.
//
// Note: Codex's exact TOML inline-table escaping for `-c` overrides hasn't
// been empirically verified — if Codex rejects the override at runtime the
// in-process nit-mcp side still works; only the Codex-discoverable tool
// bridge is affected.
pub(super) fn push_nit_mcp_config_args(
    args: &mut Vec<String>,
    config: &CodexRunnerConfig,
    agent_id: &str,
) {
    let Some(socket_path) = config
        .mcp_backchannel_socket
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return;
    };
    let Some(bin_path) = nit_mcp_server_binary_path() else {
        return;
    };
    // Escape backslashes and double quotes so the TOML-string literals remain
    // well-formed no matter what lives in $PATH.
    let bin_esc = escape_toml_string(&bin_path);
    let sock_esc = escape_toml_string(socket_path);
    let agent_esc = escape_toml_string(agent_id);
    let value = format!(
        "{{ command = \"{bin_esc}\", args = [], env = {{ NIT_MCP_BACKCHANNEL_SOCKET = \"{sock_esc}\", NIT_MCP_AGENT_ID = \"{agent_esc}\" }} }}"
    );
    args.push("-c".into());
    args.push(format!("mcp_servers.nit={value}"));
}

// Locates `nit-mcp-server` next to the running binary. `cargo install` lays it
// down alongside `nit`; development builds put it in the same `target/debug`.
// Returns `None` when discovery fails so callers can skip the `-c` injection.
fn nit_mcp_server_binary_path() -> Option<String> {
    let self_exe = std::env::current_exe().ok()?;
    let dir = self_exe.parent()?;
    let candidate = dir.join("nit-mcp-server");
    Some(candidate.to_string_lossy().into_owned())
}

fn escape_toml_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            _ => out.push(ch),
        }
    }
    out
}

fn shorten_thread_id(thread_id: &str) -> String {
    const MAX_CHARS: usize = 8;
    let id = thread_id.trim();
    match id.char_indices().nth(MAX_CHARS) {
        Some((idx, _)) => format!("{}…", &id[..idx]),
        None => id.to_string(),
    }
}
