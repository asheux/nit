use nit_core::AgentTokenCount;

/// Recognize a successful single-turn exec stream. Unknown formats continue to
/// use the CLI's last-message file and process exit status.
#[derive(Default)]
pub(super) struct ExecReply {
    thread: Option<String>,
    text: Option<String>,
    unusable: bool,
    // A definitive failure also forbids accepting the last-message file.
    pub(super) failure: Option<&'static str>,
    tokens: Option<AgentTokenCount>,
}

impl ExecReply {
    pub(super) fn live_item<'a>(
        &self,
        value: &'a serde_json::Value,
    ) -> Option<(&'a str, &'a serde_json::Value)> {
        let kind = value["type"].as_str()?;
        if self.unusable {
            return None;
        }
        match kind {
            "turn.started" => Some((kind, &serde_json::Value::Null)),
            "item.started" | "item.completed" => Some((kind, value.get("item")?)),
            _ => None,
        }
    }

    pub(super) fn observe(
        &mut self,
        value: &serde_json::Value,
        resume: Option<&str>,
    ) -> Option<(String, String, Option<AgentTokenCount>)> {
        let payload = value.get("payload").unwrap_or(value);
        let kind = payload["type"].as_str()?;
        match kind {
            "thread.started" => {
                let id = payload["thread_id"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())?;
                if self
                    .thread
                    .as_deref()
                    .or(resume)
                    .is_some_and(|prior| prior != id)
                {
                    self.failure = Some("Codex returned a different thread");
                } else {
                    self.thread = Some(id.to_owned());
                }
            }
            "turn.failed" | "turn.aborted" | "turn.cancelled" | "turn.canceled"
            | "turn.interrupted" => self.failure = Some("Codex reported an unsuccessful turn"),
            "turn.completed"
                if !payload["error"].is_null()
                    || matches!(
                        payload["status"].as_str(),
                        Some("failed" | "interrupted" | "cancelled" | "canceled" | "aborted")
                    ) =>
            {
                self.failure = Some("Codex reported an unsuccessful turn")
            }
            _ => {}
        }
        if self.failure.is_some() {
            self.unusable = true;
        }
        if self.unusable {
            return None;
        }
        if let Some(tokens) = token_count_from_value(value) {
            self.tokens = Some(tokens);
        }
        match value.get("type")?.as_str()? {
            "turn.started" | "item.started" => self.text = None,
            "item.completed" => {
                self.text = None;
                let item = value.get("item")?;
                if item.get("type")?.as_str()? == "agent_message"
                    && item
                        .get("phase")
                        .and_then(|v| v.as_str())
                        .is_none_or(|p| p == "final_answer")
                {
                    self.text = item
                        .get("text")
                        .and_then(|v| v.as_str())
                        .map(str::trim_end)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned);
                }
            }
            "error" => self.unusable = true,
            "turn.completed" => {
                self.unusable = true;
                return Some((self.thread.take()?, self.text.take()?, self.tokens.take()));
            }
            _ => {}
        }
        None
    }
}

pub(super) fn extract_thread_id_from_jsonl(stdout: &[u8]) -> Option<String> {
    // `codex exec --json` emits a "thread.started" event with a `thread_id` field.
    let text = String::from_utf8_lossy(stdout);
    for raw in text.lines() {
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) else {
            continue;
        };
        let Some(thread_id) = value.get("thread_id").and_then(|v| v.as_str()) else {
            continue;
        };
        if thread_id.trim().is_empty() {
            continue;
        }
        // Prefer the canonical thread lifecycle events, but accept any event containing thread_id.
        if let Some(kind) = value.get("type").and_then(|v| v.as_str()) {
            if kind.starts_with("thread.") {
                return Some(thread_id.to_string());
            }
        }
        return Some(thread_id.to_string());
    }
    None
}

pub(super) fn extract_token_count_from_jsonl(stdout: &[u8]) -> Option<AgentTokenCount> {
    // Codex streams "token_count" events that include total token usage + context window.
    // Accepts both exec-mode JSONL and session-style wrapped events.
    let text = String::from_utf8_lossy(stdout);
    let mut last: Option<AgentTokenCount> = None;
    for raw in text.lines() {
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) else {
            continue;
        };

        if let Some(token_count) = token_count_from_value(&value) {
            last = Some(token_count);
        }
    }
    last
}

pub(super) fn token_count_from_value(value: &serde_json::Value) -> Option<AgentTokenCount> {
    let payload = value.get("payload").unwrap_or(value);
    let kind = payload.get("type").and_then(|v| v.as_str())?;
    if kind == "token_count" {
        let info = payload.get("info")?;
        let context_window = extract_context_window(info)?;
        let total_tokens = extract_total_tokens(info)?;
        if context_window > u32::MAX as u64 || total_tokens > u32::MAX as u64 {
            return None;
        }
        return Some(AgentTokenCount {
            total_tokens: total_tokens as u32,
            context_window: context_window as u32,
        });
    }

    // Fallback: some Codex CLI versions only report per-turn token usage at
    // `turn.completed`. Those payloads often omit the context window size; the
    // UI can stitch that in from the models cache. context_window=0 means
    // "unknown".
    let usage = payload.get("usage")?;
    let input = usage
        .get("input_tokens")
        .or_else(|| usage.get("prompt_tokens"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let output = usage
        .get("output_tokens")
        .or_else(|| usage.get("completion_tokens"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let total = input.saturating_add(output);
    if total == 0 || total > u32::MAX as u64 {
        return None;
    }
    Some(AgentTokenCount {
        total_tokens: total as u32,
        context_window: 0,
    })
}

pub(super) fn extract_context_window(info: &serde_json::Value) -> Option<u64> {
    info.get("model_context_window")
        .or_else(|| info.get("context_window"))
        .or_else(|| info.get("context_window_tokens"))
        .or_else(|| info.get("model_context_window_tokens"))
        .and_then(|v| v.as_u64())
        .filter(|v| *v > 0)
}

pub(super) fn extract_total_tokens(info: &serde_json::Value) -> Option<u64> {
    // Prefer the *last* model-visible token usage over lifetime totals. Codex
    // can auto-compact context when nearing the model context window. When that
    // happens lifetime usage (total_token_usage) keeps increasing but the
    // model-visible history size can decrease; `last_token_usage` reflects the
    // post-compaction size.
    info.get("last_token_usage")
        .and_then(|u| u.get("total_tokens"))
        .and_then(|v| v.as_u64())
        .or_else(|| {
            info.get("total_token_usage")
                .and_then(|u| u.get("total_tokens"))
                .and_then(|v| v.as_u64())
        })
        .or_else(|| info.get("total_tokens").and_then(|v| v.as_u64()))
        .or_else(|| info.get("used_tokens").and_then(|v| v.as_u64()))
}
