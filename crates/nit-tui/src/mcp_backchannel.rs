//! UDS listener that terminates connections from the `nit-mcp-server` child
//! process. Each `BackchannelRequest` is translated into a mint-on-apply
//! `AgentBusEvent::*Request` and forwarded to the main loop's shared event
//! channel, where it drains alongside runner events.
//!
//! Unix-only in v1 — Windows callers can opt into a TCP fallback later; the
//! whole module is gated with `#[cfg(unix)]` so non-Unix builds keep compiling
//! with MCP disabled.

use std::io::{self, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::{mpsc::Sender, Arc, Weak};
use std::thread;
use std::time::{Duration, Instant};

use nit_core::AgentBusEvent;
use nit_mcp::protocol::{BackchannelRequest, BackchannelResponse};

const MAX_FRAME: usize = 4 * 1024 * 1024;
const MAX_CONNECTIONS: usize = 16;
const IO_TIMEOUT: Duration = Duration::from_secs(2);

pub struct McpBackchannel {
    pub socket_path: String,
    // Only the station owns the sender. On drop the socket disappears and
    // the listener and idle readers wind down without joining on the UI thread.
    _events: Arc<Sender<AgentBusEvent>>,
    _directory: tempfile::TempDir,
}

impl McpBackchannel {
    pub fn spawn(event_tx: Sender<AgentBusEvent>) -> io::Result<Self> {
        // Short paths fit sockaddr_un even on macOS. Never unlink another
        // station's socket or allow other users to connect to the event bus.
        let directory = tempfile::Builder::new()
            .prefix("nit-mcp-")
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir_in("/tmp")?;
        let path = directory.path().join("listener.sock");
        let listener = UnixListener::bind(&path)?;
        listener.set_nonblocking(true)?;
        let events = Arc::new(event_tx);
        let tx = Arc::downgrade(&events);
        thread::Builder::new()
            .name("nit-mcp-backchannel".into())
            .spawn(move || accept_loop(listener, tx))?;
        Ok(Self {
            socket_path: path.to_string_lossy().into_owned(),
            _events: events,
            _directory: directory,
        })
    }
}

fn accept_loop(listener: UnixListener, events: Weak<Sender<AgentBusEvent>>) {
    while events.strong_count() > 0 {
        let Ok((stream, _)) = listener.accept() else {
            // Polling bounds shutdown latency even if no more clients arrive.
            thread::sleep(Duration::from_millis(25));
            continue;
        };
        // One weak handle in this loop and one per active connection.
        if events.weak_count() > MAX_CONNECTIONS {
            continue;
        }
        let tx = events.clone();
        let _ = thread::Builder::new()
            .name("nit-mcp-conn".into())
            .spawn(move || handle_connection(stream, tx));
    }
}

fn handle_connection(mut stream: UnixStream, events: Weak<Sender<AgentBusEvent>>) {
    if stream.set_nonblocking(false).is_err()
        || stream
            .set_read_timeout(Some(Duration::from_millis(100)))
            .is_err()
        || stream.set_write_timeout(Some(IO_TIMEOUT)).is_err()
    {
        return;
    }

    // Short reads let idle connections notice shutdown. Bound the entire
    // frame's lifetime as well, including clients sending a byte at a time.
    let deadline = Instant::now() + IO_TIMEOUT;
    let mut buf = [0u8; 8192];
    let mut line = Vec::new();
    let req = loop {
        if events.strong_count() == 0 || Instant::now() >= deadline {
            return;
        }
        let len = match stream.read(&mut buf) {
            Ok(0) => return,
            Ok(n) => n,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) =>
            {
                continue
            }
            Err(_) => return,
        };
        let newline = buf[..len].iter().position(|&c| c == b'\n');
        let count = newline.map_or(len, |i| i + 1);
        if line.len() + count > MAX_FRAME {
            break Err("back-channel request exceeds 4 MiB".into());
        }
        line.extend_from_slice(&buf[..count]);
        if newline.is_some() {
            break serde_json::from_slice(&line).map_err(|err| format!("parse error: {err}"));
        }
    };

    let resp = match req {
        Ok(req) => {
            let (request_id, event) = backchannel_to_event(req);
            let ok = events.upgrade().is_some_and(|tx| tx.send(event).is_ok());
            BackchannelResponse {
                request_id,
                ok,
                error: (!ok).then(|| "nit event channel closed".to_string()),
            }
        }
        Err(error) => BackchannelResponse {
            request_id: 0,
            ok: false,
            error: Some(error),
        },
    };
    let _ = write_response(&mut stream, &resp);
}

fn write_response<W: Write>(w: &mut W, resp: &BackchannelResponse) -> std::io::Result<()> {
    let line = serde_json::to_string(resp).unwrap_or_else(|_| "{}".into());
    writeln!(w, "{line}")?;
    w.flush()
}

pub(crate) fn backchannel_to_event(req: BackchannelRequest) -> (u64, AgentBusEvent) {
    match req {
        BackchannelRequest::EmitSignal {
            request_id,
            agent_id,
            kind,
            target,
            payload,
            strength,
        } => (
            request_id,
            AgentBusEvent::EmitSignalRequest {
                posted_by: agent_id,
                kind,
                target,
                payload,
                initial_strength: strength,
            },
        ),
        BackchannelRequest::AssertClaim {
            request_id,
            agent_id,
            kind,
            target,
            ttl_gens,
            rationale,
        } => (
            request_id,
            AgentBusEvent::AssertClaimRequest {
                claimed_by: agent_id,
                kind,
                target,
                ttl_gens,
                rationale,
            },
        ),
        BackchannelRequest::AssertAssumption {
            request_id,
            agent_id,
            target,
            fact,
            ttl_gens,
            rationale,
        } => (
            request_id,
            AgentBusEvent::AssertAssumptionRequest {
                posted_by: agent_id,
                target,
                fact,
                ttl_gens,
                rationale,
            },
        ),
    }
}

#[cfg(test)]
#[path = "tests/mcp_backchannel.rs"]
mod tests;
