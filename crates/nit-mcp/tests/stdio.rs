mod common;

use common::{run_once, MockBackchannel, TEST_AGENT_ID};
use nit_mcp::protocol::{BackchannelRequest, BackchannelResponse};
use nit_mcp::{server, Backchannel};
use serde_json::{json, Value};
use std::io::Write;

#[test]
fn license_needs_no_parent_or_backchannel() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_nit-mcp-server"))
        .arg("--license")
        .env_remove("NIT_MCP_BACKCHANNEL_PORT")
        .env_remove("NIT_MCP_BACKCHANNEL_SOCKET")
        .output()
        .unwrap();
    assert!(output.status.success());
    let terms = String::from_utf8(output.stdout).unwrap();
    assert!(terms.contains(env!("CARGO_PKG_LICENSE")));
    assert!(terms.contains(include_str!("../../../THIRD-PARTY.txt")));
}

fn exchange(mock: &impl Backchannel, input: &[u8]) -> Vec<Value> {
    let mut output = Vec::new();
    server::run(input, &mut output, mock, TEST_AGENT_ID).unwrap();
    String::from_utf8(output)
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str(s).expect("exactly one response per line"))
        .collect()
}

#[test]
fn notifications_are_silent_and_cannot_dispatch_tools() {
    let mock = MockBackchannel::new();
    let replies = exchange(&mock, br#"
{"jsonrpc":"2.0","id":"start","method":"initialize","params":{}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","method":"notifications/unknown"}
{"jsonrpc":"2.0","method":"tools/call","params":{"name":"emit_signal","arguments":{"kind":"lead","target":{"kind":"global"}}}}
{"jsonrpc":"2.0","id":2,"method":"ping"}
"#);
    assert_eq!(replies.len(), 2);
    assert_eq!(replies[0]["id"], "start");
    assert_eq!(replies[1], json!({"jsonrpc":"2.0","id":2,"result":{}}));
    assert!(mock.captured().is_empty());
}

#[test]
fn reject_invalid_frames_and_keep_the_next_request_in_sync() {
    let mock = MockBackchannel::new();
    let mut input = vec![b' '; 1024 * 1024 + 1];
    let ping = r#"{"jsonrpc":"2.0","id":3,"method":"ping"}"#;
    writeln!(input, "{ping}").unwrap();
    input.extend_from_slice(b"\xff\n{\n");
    writeln!(input, r#"{{"method":"ping","id":1}}"#).unwrap();
    writeln!(input, r#"{{"jsonrpc":"2.0","method":"ping","id":false}}"#).unwrap();
    writeln!(input, "{ping}").unwrap();
    let replies = exchange(&mock, &input);
    assert_eq!(replies.len(), 6);
    for (i, code) in [-32600, -32700, -32700, -32600, -32600]
        .into_iter()
        .enumerate()
    {
        assert_eq!(replies[i]["error"]["code"], code);
        assert!(replies[i]["id"].is_null());
    }
    assert_eq!(replies[5]["id"], 3);
}

fn call(mock: &impl Backchannel, tool: &str, arguments: Value) -> Value {
    run_once(
        mock,
        &json!({"jsonrpc":"2.0","method":"tools/call","id":"a","params":{
            "name":tool,"arguments":arguments
        }})
        .to_string(),
    )
}

#[test]
fn enforce_schema_before_forwarding() {
    let mock = MockBackchannel::new();
    let target = json!({"kind":"file","path":"src/lib.rs"});
    for tool in ["assert_claim", "assert_assumption"] {
        let mut args = json!({"target":target,"ttl_gens":1,"rationale":"check read"});
        if tool == "assert_claim" {
            args["kind"] = json!("exclusive_write");
        }
        for key in ["ttl_gens", "rationale"] {
            let mut missing = args.clone();
            missing.as_object_mut().unwrap().remove(key);
            assert_eq!(call(&mock, tool, missing)["error"]["code"], -32602);
        }
        for bad in [json!(-1), json!(0), json!(1.5), json!("1"), Value::Null] {
            args["ttl_gens"] = bad;
            assert_eq!(call(&mock, tool, args.clone())["error"]["code"], -32602);
        }
    }
    for bad in [json!([]), json!({"unknown":true}), Value::Null] {
        assert_eq!(call(&mock, "nit_skill", bad)["error"]["code"], -32602);
    }
    for strength in [json!("high"), json!(1e100)] {
        let args = json!({"target":target,"kind":"lead","strength":strength});
        assert_eq!(call(&mock, "emit_signal", args)["error"]["code"], -32602);
    }
    assert!(mock.captured().is_empty());
}

#[test]
fn all_four_tools_share_one_session_and_correlate_acknowledgements() {
    struct WrongId;
    impl Backchannel for WrongId {
        fn send(&self, _: &BackchannelRequest) -> anyhow::Result<BackchannelResponse> {
            Ok(BackchannelResponse {
                request_id: 42,
                ok: true,
                error: None,
            })
        }
    }
    let mock = MockBackchannel::new();
    let mut input = Vec::new();
    let signal = json!({"target":{"kind":"global"},"kind":"lead"});
    let args = json!({"target":{"kind":"file","path":"lib.rs"},"ttl_gens":2,"rationale":"review"});
    let mut claim = args.clone();
    claim["kind"] = json!("shared_read");
    for (name, arguments) in [
        ("nit_skill", json!({})),
        ("emit_signal", signal.clone()),
        ("assert_claim", claim),
        ("assert_assumption", args),
    ] {
        writeln!(input,"{}",json!({"jsonrpc":"2.0","method":"tools/call","id":name,"params":{"name":name,"arguments":arguments}})).unwrap();
    }
    let results = exchange(&mock, &input);
    assert_eq!(results.len(), 4);
    for reply in results {
        assert!(reply["result"]["content"][0]["text"].is_string(), "{reply}");
    }
    assert!(matches!(
        &mock.captured()[..],
        [
            BackchannelRequest::EmitSignal { request_id: 1, .. },
            BackchannelRequest::AssertClaim { request_id: 2, .. },
            BackchannelRequest::AssertAssumption { request_id: 3, .. }
        ]
    ));
    assert_eq!(
        call(&WrongId, "emit_signal", signal)["error"]["code"],
        -32603
    );
}
