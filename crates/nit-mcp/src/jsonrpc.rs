//! JSON-RPC 2.0 framing: request parsing, dispatch, and response encoding.
//! Tool semantics live in [`crate::tools`] — this module cares only about
//! lifting a wire line into a typed request and lowering a typed outcome
//! back onto the wire.

use serde_json::{json, Value};

use crate::backchannel::Backchannel;
use crate::tools::{handle_initialize, handle_tools_call, handle_tools_list};

pub(crate) const PARSE_ERROR: i64 = -32700;
pub(crate) const INVALID_REQUEST: i64 = -32600;
pub const METHOD_NOT_FOUND: i64 = -32601;
pub const INVALID_PARAMS: i64 = -32602;
pub(crate) const INTERNAL_ERROR: i64 = -32603;

#[derive(Debug)]
pub(crate) struct JsonRpcError {
    pub(crate) code: i64,
    pub(crate) message: String,
}

/// Parse one JSON-RPC request line, dispatch, and return the wire-encoded
/// reply, or an empty string for a notification (no wire frame).
/// `counter` is bumped for forwarded calls to keep synthetic
/// `request_id`s collision-free on the back-channel wire.
pub fn handle_line<B: Backchannel>(raw: &str, bc: &B, agent_id: &str, counter: &mut u64) -> String {
    let value: Value = match serde_json::from_str(raw) {
        Ok(v) => v,
        Err(err) => {
            return encode_response(
                Value::Null,
                Err(JsonRpcError {
                    code: PARSE_ERROR,
                    message: format!("parse error: {err}"),
                }),
            );
        }
    };
    let method = value.get("method").and_then(Value::as_str);
    let id = value.get("id");
    if value.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
        || method.is_none()
        || id.is_some_and(|v| !(v.is_string() || v.is_i64() || v.is_u64()))
    {
        return protocol_error(INVALID_REQUEST, "invalid MCP request");
    }
    // Notifications never get a reply, including unknown methods. In
    // particular an ID-less tools/call must not mutate the substrate.
    let Some(id) = id else {
        return String::new();
    };
    let id = id.clone();
    if value.get("params").is_some_and(|p| !p.is_object()) {
        return encode_response(
            id,
            Err(JsonRpcError {
                code: INVALID_PARAMS,
                message: "params must be an object".into(),
            }),
        );
    }
    let params = value.get("params").cloned().unwrap_or(Value::Null);
    let outcome = match method.expect("validated above") {
        "initialize" => handle_initialize(params),
        "ping" => Ok(json!({})),
        "tools/list" => handle_tools_list(),
        "tools/call" => handle_tools_call(params, bc, agent_id, counter),
        other => Err(JsonRpcError {
            code: METHOD_NOT_FOUND,
            message: format!("unknown method: {other}"),
        }),
    };
    encode_response(id, outcome)
}

pub(crate) fn protocol_error(code: i64, message: &str) -> String {
    encode_response(
        Value::Null,
        Err(JsonRpcError {
            code,
            message: message.into(),
        }),
    )
}

fn encode_response(id: Value, outcome: Result<Value, JsonRpcError>) -> String {
    match outcome {
        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string(),
        Err(err) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": err.code, "message": err.message },
        })
        .to_string(),
    }
}
