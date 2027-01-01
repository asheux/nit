use crate::state::{AgentLaneKind, AppState};

pub(super) fn backend_source_for_agent(state: &AppState, agent_id: &str) -> &'static str {
    state
        .agents
        .agents_get(agent_id)
        .map(|a| match a.kind {
            AgentLaneKind::Claude => "claude",
            AgentLaneKind::Gemini => "gemini",
            AgentLaneKind::Mock => "local",
            AgentLaneKind::Codex | AgentLaneKind::Unknown => "codex",
        })
        .unwrap_or("codex")
}

// Runner-internal cancels emitted by `codex_runner` when an operator
// reconfigures MCP transport (`McpStop`, `McpReconnect`). These are
// deliberate cancels, not errors — they ride the soft-cancel path.
// Server-exit / disconnect messages stay on the error path so MCP
// health issues remain visible.
pub fn is_runner_internal_cancel(message: &str) -> bool {
    matches!(
        message,
        "Cancelled (MCP stop)" | "Cancelled (MCP reconnect)"
    )
}

/// Explicit stops and MCP transport resets must not schedule automatic work.
pub fn is_soft_cancel(message: &str) -> bool {
    message == super::OPERATOR_CANCEL_TURN_MESSAGE || is_runner_internal_cancel(message)
}

pub(super) fn timestamp_label(state: &AppState) -> String {
    format!("t+{}", state.metrics.frame_count)
}

pub(super) fn estimate_codex_context_tokens(text: &str) -> u32 {
    if text.is_empty() {
        return 0;
    }
    let bytes = text.len() as u32;
    bytes.div_ceil(4)
}

/// A locally rejected turn has no provider-side work or changed files.
pub const INPUT_TOO_LARGE: &str = "Nit stopped this request before dispatch. Input exceeds the maximum length of 1048576 characters.";
const INPUT: &str = "Failed · input too long";
const MAX_FAILURE_BYTES: usize = 64 * 1024;

// Exec may send a structured error directly or encode it in a message.
// Retain a known diagnosis without copying request details into the UI.
pub fn failure_label(code: &str) -> Option<&'static str> {
    const MODEL: &str = "Failed · model unavailable for this account";
    const RATE: &str = "Failed · provider rate limit";
    const CONTEXT: &str = "Failed · model context full";
    match code {
        "model_not_found" | "model_not_supported" | MODEL => Some(MODEL),
        "rate_limit_exceeded" | RATE => Some(RATE),
        "input_too_long" | "prompt_too_long" | INPUT => Some(INPUT),
        "context_length_exceeded"
        | "context_window_exceeded"
        | "contextWindowExceeded"
        | CONTEXT => Some(CONTEXT),
        _ => None,
    }
}

fn character_limit(message: &str) -> Option<u64> {
    let message = message
        .strip_prefix("Nit stopped this request before dispatch. ")
        .unwrap_or(message);
    let digits = message
        .strip_suffix('.')
        .unwrap_or(message)
        .strip_prefix("Input exceeds the maximum length of ")?
        .strip_suffix(" characters")?;
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok().filter(|&n| n > 0)
}

// Only trust a complete rejection or an explicit provider error field. A log
// quoting an earlier error or a context overflow during work cannot justify replay.
struct Failure {
    label: &'static str,
    limit: Option<u64>,
}

fn classify(part: &str) -> Option<Failure> {
    let part = part.trim();
    let payload = if part.starts_with('{') {
        Some(serde_json::from_str::<serde_json::Value>(part).ok()?)
    } else {
        None
    };
    let (code, detail) = if let Some(value) = &payload {
        if value
            .get("type")
            .and_then(|v| v.as_str())
            .is_some_and(|kind| !matches!(kind, "error" | "turn.failed" | "invalid_request_error"))
        {
            return None;
        }
        let error = value.get("error").unwrap_or(value);
        let code = error
            .get("codexErrorInfo")
            .filter(|v| !v.is_null())
            .or_else(|| error.get("code"))
            .filter(|v| !v.is_null());
        let message = error
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        (code.map(|v| v.as_str().unwrap_or_default()), message)
    } else {
        (None, part)
    };
    let limit = character_limit(detail);
    let label = match code {
        None | Some("invalid_request_error") if limit.is_some() => INPUT,
        _ => failure_label(code.unwrap_or(detail))?,
    };
    Some(Failure {
        label,
        limit: limit.filter(|_| label == INPUT),
    })
}

// Exec can repeat a rejection across an error and a terminal event. Only
// classify as an input rejection when *all* parts support that diagnosis.
fn diagnose(message: &str) -> Option<Failure> {
    if message.len() > MAX_FAILURE_BYTES {
        return None;
    }
    let mut input = None;
    let mut unknown = false;
    for part in message.rsplit(" | ") {
        match classify(part) {
            Some(failure) if failure.label != INPUT => return Some(failure),
            Some(failure) if input.is_none() || failure.limit.is_some() => input = Some(failure),
            Some(_) => {}
            None => unknown = true,
        }
    }
    if unknown {
        None
    } else {
        input
    }
}

/// True only for a request rejected because the input was too long.
pub fn input_too_long(message: &str) -> bool {
    diagnose(message).is_some_and(|failure| failure.label == INPUT)
}

// Preserve numeric rejections verbatim in the transport for later diagnosis.
pub fn provider_failure(message: &str) -> Option<&'static str> {
    diagnose(message)
        .filter(|failure| failure.limit.is_none())
        .map(|failure| failure.label)
}

/// Allow only stable labels and a verified numeric limit onto chat rows.
pub fn provider_failure_reason(message: &str) -> Option<String> {
    let failure = diagnose(message)?;
    Some(match failure.limit {
        Some(limit) => format!("{INPUT} (provider limit {limit} characters)"),
        None => failure.label.to_owned(),
    })
}

#[test]
fn failed_turns_explain_model_rejection_without_replaying_payloads() {
    let failure = r#"{"type":"error","status":400,"error":{"code":"model_not_found","message":"sensitive response"}}"#;
    assert_eq!(
        provider_failure(&format!("{failure} | {failure}")),
        Some("Failed · model unavailable for this account")
    );
    assert_eq!(
        provider_failure("Failed · provider rate limit | Failed · provider rate limit"),
        Some("Failed · provider rate limit")
    );
    assert_eq!(provider_failure("unknown provider error"), None);
    assert_eq!(
        summarize_agent_error(&format!("{failure} | {failure}")),
        "model unavailable for this account"
    );
}

#[test]
fn rejected_input_keeps_the_numeric_limit_without_echoing_request_data() {
    let rejection = "Input exceeds the maximum length of 1048576 characters.";
    let structured = serde_json::json!({
        "error": {"code": "invalid_request_error", "message": rejection},
        "request": "private prompt"
    })
    .to_string();
    for error in [
        rejection.to_owned(),
        format!("{rejection} | {rejection}"),
        structured,
    ] {
        assert!(input_too_long(&error));
        assert_eq!(
            provider_failure_reason(&error).as_deref(),
            Some("Failed · input too long (provider limit 1048576 characters)")
        );
        assert_eq!(
            summarize_agent_error(&error),
            "input too long (provider limit 1048576 characters)"
        );
    }
    let code = r#"{"error":{"code":"input_too_long","message":"private prompt"}}"#;
    assert_eq!(provider_failure(code), Some(INPUT));
    assert!(input_too_long(INPUT));
    assert!(input_too_long(code));
}

#[test]
fn context_overflow_and_embedded_rejections_do_not_authorize_replay() {
    let limit = "Input exceeds the maximum length of 1048576 characters.";
    let context = serde_json::json!({
        "error": {"code": "context_length_exceeded", "message": limit}
    })
    .to_string();
    assert_eq!(
        provider_failure(&context),
        Some("Failed · model context full")
    );
    for message in [
        context,
        "contextWindowExceeded".into(),
        "Input exceeds the maximum length of 0 characters.".into(),
        "Input exceeds the maximum length of +12 characters.".into(),
        format!("Tool output: {limit}"),
        format!("Network disconnected | {limit}"),
        format!("{limit} | context_window_exceeded"),
        format!("{limit} Another error"),
        serde_json::json!({"type":"user","message": limit}).to_string(),
        serde_json::json!({"error":{"message": "unexpected"}, "request": limit}).to_string(),
        serde_json::json!({"error":{"code":"unknown","message": limit}}).to_string(),
    ] {
        assert!(!input_too_long(&message), "{message}");
    }
}

// The failure banner shares the transcript's allowlist. Arbitrary errors can
// contain the full prompt, request metadata or logs. They remain in Diag.
pub(super) fn summarize_agent_error(message: &str) -> String {
    if let Some(reason) = provider_failure_reason(message) {
        return reason.trim_start_matches("Failed · ").to_owned();
    }
    match message.trim() {
        "" => "unknown error",
        "rate limited" => "rate limited",
        _ => "see Agent Ops → Diag",
    }
    .to_owned()
}

#[test]
fn arbitrary_provider_errors_stay_out_of_chat_and_the_status_banner() {
    for message in [
        "failed to send private data",
        r#"{"error":{"code":"unknown","message":"private request"}}"#,
    ] {
        assert!(provider_failure_reason(message).is_none());
        assert_eq!(summarize_agent_error(message), "see Agent Ops → Diag");
    }
}
