//! Unit tests for the `nit-mcp-server` backchannel listener.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::mpsc;
use std::time::Duration;

use nit_core::substrate::{AssumptionTarget, ClaimKind, ClaimTarget, SignalKind, SignalTarget};
use nit_core::AgentBusEvent;
use nit_mcp::protocol::{BackchannelRequest, BackchannelResponse};

use super::{McpBackchannel, MAX_FRAME};

fn signal() -> BackchannelRequest {
    BackchannelRequest::EmitSignal {
        request_id: 42,
        agent_id: "agent-x".into(),
        kind: SignalKind::Warning,
        target: SignalTarget::Global,
        payload: serde_json::json!({"k": "v"}),
        strength: Some(0.7),
    }
}

fn request(bc: &McpBackchannel, req: BackchannelRequest) -> BackchannelResponse {
    let mut line = serde_json::to_vec(&req).unwrap();
    line.push(b'\n');
    exchange(bc, &line)
}

#[test]
fn socket_forwards_all_three_tools_and_acknowledges_each_request() {
    let (tx, rx) = mpsc::channel();
    let bc = McpBackchannel::spawn(tx).unwrap();
    let send = |req, id| {
        let reply = request(&bc, req);
        assert_eq!(reply.request_id, id);
        assert!(reply.ok && reply.error.is_none());
        rx.recv_timeout(Duration::from_secs(1)).unwrap()
    };
    assert!(matches!(send(signal(), 42),
        AgentBusEvent::EmitSignalRequest {
            posted_by,
            kind: SignalKind::Warning,
            target: SignalTarget::Global,
            initial_strength: Some(strength),
            payload,
        } if posted_by == "agent-x" && (strength - 0.7).abs() < f32::EPSILON && payload["k"] == "v"
    ));
    let claim = BackchannelRequest::AssertClaim {
        request_id: 9,
        agent_id: "agent-y".into(),
        kind: ClaimKind::Soft,
        target: ClaimTarget::Global,
        ttl_gens: 2,
        rationale: "claim".into(),
    };
    assert!(matches!(send(claim, 9),
        AgentBusEvent::AssertClaimRequest {
            claimed_by,
            kind: ClaimKind::Soft,
            target: ClaimTarget::Global,
            ttl_gens: 2,
            rationale,
        } if claimed_by == "agent-y" && rationale == "claim"
    ));
    let assumption = BackchannelRequest::AssertAssumption {
        request_id: 103,
        agent_id: "agent-z".into(),
        target: AssumptionTarget::File {
            path: "src/lib.rs".into(),
        },
        fact: serde_json::json!({"exists": true}),
        ttl_gens: 4,
        rationale: "exists".into(),
    };
    assert!(matches!(send(assumption, 103),
        AgentBusEvent::AssertAssumptionRequest {
            posted_by,
            target: AssumptionTarget::File { path },
            fact,
            ttl_gens: 4,
            rationale,
        } if posted_by == "agent-z" && path == std::path::Path::new("src/lib.rs")
          && fact["exists"] == true && rationale == "exists"
    ));
    assert!(rx.try_recv().is_err());
}

#[test]
fn independent_private_sockets_report_closed_event_channel() {
    use std::os::unix::fs::PermissionsExt;
    let (tx, rx) = mpsc::channel();
    let first = McpBackchannel::spawn(tx.clone()).unwrap();
    let second = McpBackchannel::spawn(tx).unwrap();
    assert_ne!(first.socket_path, second.socket_path);
    let parent = std::path::Path::new(&second.socket_path).parent().unwrap();
    assert_eq!(parent.metadata().unwrap().permissions().mode() & 0o077, 0);
    drop(first);
    drop(rx);
    let reply = request(&second, signal());
    assert!(!reply.ok);
    assert_eq!(reply.request_id, 42);
    assert_eq!(reply.error.as_deref(), Some("nit event channel closed"));
}

#[test]
fn oversized_frame_never_posts_and_next_connection_still_works() {
    let (tx, rx) = mpsc::channel();
    let bc = McpBackchannel::spawn(tx).unwrap();
    let mut line = serde_json::to_vec(&signal()).unwrap();
    line.resize(MAX_FRAME, b' ');
    line.push(b'\n');
    let reply = exchange(&bc, &line);
    assert!(!reply.ok);
    assert!(reply.error.unwrap().contains("4 MiB"));
    assert!(rx.try_recv().is_err());
    line.remove(MAX_FRAME - 1);
    assert!(exchange(&bc, &line).ok);
    assert!(matches!(
        rx.try_recv(),
        Ok(AgentBusEvent::EmitSignalRequest { .. })
    ));
}

#[test]
fn dropping_listener_disconnects_idle_clients_and_releases_sender() {
    let (tx, rx) = mpsc::channel();
    let bc = McpBackchannel::spawn(tx).unwrap();
    let path = bc.socket_path.clone();
    let mut idle = UnixStream::connect(&path).unwrap();
    idle.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    // A second connection completing ensures the first one has been accepted.
    let reply = exchange(&bc, b"invalid\n");
    assert!(!reply.ok);
    drop(bc);
    assert!(!std::path::Path::new(&path).exists());
    assert!(matches!(
        rx.recv_timeout(Duration::from_secs(1)),
        Err(mpsc::RecvTimeoutError::Disconnected)
    ));
    assert_eq!(idle.read(&mut [0; 1]).unwrap(), 0);
}

fn exchange(bc: &McpBackchannel, line: &[u8]) -> BackchannelResponse {
    let mut stream = UnixStream::connect(&bc.socket_path).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    stream
        .set_write_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    stream.write_all(line).unwrap();
    let mut reply = String::new();
    BufReader::new(stream).read_line(&mut reply).unwrap();
    serde_json::from_str(&reply).unwrap()
}
