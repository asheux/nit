//! MCP tool semantics: initialize handshake, tools/list catalog, and the
//! `tools/call` path that lifts argument bags into typed [`BackchannelRequest`]s
//! and forwards them across the [`Backchannel`] trait.

use std::sync::LazyLock;

use serde::de::DeserializeOwned;
use serde_json::{json, Value};

use crate::backchannel::Backchannel;
use crate::jsonrpc::{JsonRpcError, INTERNAL_ERROR, INVALID_PARAMS, METHOD_NOT_FOUND};
use crate::protocol::BackchannelRequest;

// Substrate enums round-trip through `serde_json` at the handler boundary,
// so the JSON-Schema `target` / `kind` descriptions are informational only.
static TOOLS_SCHEMA: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!("tools_schema.json"))
        .expect("embedded tools_schema.json must be valid JSON")
});

/// The local definitions advertised by `tools/list`, independent of any
/// client connection or provider configuration.
pub fn tool_catalog() -> &'static [Value] {
    TOOLS_SCHEMA["tools"]
        .as_array()
        .expect("embedded MCP catalog has a tools array")
}

pub(crate) fn handle_initialize(_params: Value) -> Result<Value, JsonRpcError> {
    Ok(json!({
        "protocolVersion": "2024-11-05",
        "capabilities": { "tools": {} },
        "serverInfo": {
            "name": "nit-mcp",
            "version": env!("CARGO_PKG_VERSION"),
        },
    }))
}

pub(crate) fn handle_tools_list() -> Result<Value, JsonRpcError> {
    Ok(TOOLS_SCHEMA.clone())
}

pub(crate) fn handle_tools_call<B: Backchannel>(
    params: Value,
    bc: &B,
    agent_id: &str,
    counter: &mut u64,
) -> Result<Value, JsonRpcError> {
    let tool = params
        .get("name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| JsonRpcError {
            code: INVALID_PARAMS,
            message: "missing tool name".into(),
        })?;
    let empty = json!({});
    let args = params.get("arguments").unwrap_or(&empty);
    let Some(fields) = args.as_object() else {
        return Err(invalid("arguments must be an object"));
    };
    if tool == "nit_skill" {
        if fields.keys().any(|key| key != "name") {
            return Err(invalid("nit_skill accepts only name"));
        }
        let name = args
            .get("name")
            .map(|value| {
                value.as_str().ok_or_else(|| JsonRpcError {
                    code: INVALID_PARAMS,
                    message: "name must be a string".into(),
                })
            })
            .transpose()?;
        let text = nit_core::skills::lookup(name).map_err(|message| JsonRpcError {
            code: INVALID_PARAMS,
            message,
        })?;
        return Ok(json!({ "content": [{ "type": "text", "text": text }] }));
    }
    let request_id = counter.checked_add(1).ok_or_else(|| JsonRpcError {
        code: INTERNAL_ERROR,
        message: "request ID space exhausted".into(),
    })?;
    let req = build_backchannel_request(tool, request_id, agent_id, args)?;
    *counter = request_id;
    let resp = bc.send(&req).map_err(|e| JsonRpcError {
        code: INTERNAL_ERROR,
        message: format!("back-channel error: {e}"),
    })?;
    if resp.request_id != request_id {
        return Err(JsonRpcError {
            code: INTERNAL_ERROR,
            message: "back-channel reply has a different request ID".into(),
        });
    }
    if resp.ok {
        Ok(json!({ "content": [{ "type": "text", "text": "ok" }] }))
    } else {
        Err(JsonRpcError {
            code: INTERNAL_ERROR,
            message: resp.error.unwrap_or_else(|| "unknown error".into()),
        })
    }
}

pub(crate) fn build_backchannel_request(
    tool: &str,
    request_id: u64,
    agent_id: &str,
    args: &Value,
) -> Result<BackchannelRequest, JsonRpcError> {
    let owned_agent = agent_id.to_string();
    match tool {
        "emit_signal" => build_emit_signal(request_id, owned_agent, args),
        "assert_claim" => build_assert_claim(request_id, owned_agent, args),
        "assert_assumption" => build_assert_assumption(request_id, owned_agent, args),
        other => Err(JsonRpcError {
            code: METHOD_NOT_FOUND,
            message: format!("unknown tool: {other}"),
        }),
    }
}

fn build_emit_signal(
    request_id: u64,
    agent_id: String,
    args: &Value,
) -> Result<BackchannelRequest, JsonRpcError> {
    Ok(BackchannelRequest::EmitSignal {
        request_id,
        agent_id,
        kind: parse_arg(args, "kind")?,
        target: parse_arg(args, "target")?,
        payload: args.get("payload").cloned().unwrap_or(Value::Null),
        strength: args
            .get("strength")
            .map(|v| {
                v.as_f64()
                    .map(|n| n as f32)
                    .filter(|n| n.is_finite())
                    .ok_or_else(|| invalid("strength must be a finite f32 number"))
            })
            .transpose()?,
    })
}

fn build_assert_claim(
    request_id: u64,
    agent_id: String,
    args: &Value,
) -> Result<BackchannelRequest, JsonRpcError> {
    Ok(BackchannelRequest::AssertClaim {
        request_id,
        agent_id,
        kind: parse_arg(args, "kind")?,
        target: parse_arg(args, "target")?,
        ttl_gens: ttl(args)?,
        rationale: parse_arg(args, "rationale")?,
    })
}

fn build_assert_assumption(
    request_id: u64,
    agent_id: String,
    args: &Value,
) -> Result<BackchannelRequest, JsonRpcError> {
    Ok(BackchannelRequest::AssertAssumption {
        request_id,
        agent_id,
        target: parse_arg(args, "target")?,
        fact: args.get("fact").cloned().unwrap_or(Value::Null),
        ttl_gens: ttl(args)?,
        rationale: parse_arg(args, "rationale")?,
    })
}

fn invalid(message: &str) -> JsonRpcError {
    JsonRpcError {
        code: INVALID_PARAMS,
        message: message.into(),
    }
}

fn ttl(args: &Value) -> Result<u64, JsonRpcError> {
    args.get("ttl_gens")
        .and_then(Value::as_u64)
        .filter(|n| *n > 0)
        .ok_or_else(|| invalid("ttl_gens must be a positive integer"))
}

fn parse_arg<T: DeserializeOwned>(args: &Value, field: &str) -> Result<T, JsonRpcError> {
    serde_json::from_value(args.get(field).cloned().unwrap_or(Value::Null)).map_err(|e| {
        JsonRpcError {
            code: INVALID_PARAMS,
            message: format!("invalid {field}: {e}"),
        }
    })
}
