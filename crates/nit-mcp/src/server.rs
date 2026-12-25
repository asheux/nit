//! MCP stdio server loop. Consumes NDJSON JSON-RPC 2.0 requests on stdin,
//! emits NDJSON replies on stdout until EOF or a closed pipe. Framing and
//! tool semantics live in [`crate::jsonrpc`] and [`crate::tools`]; this
//! module stays thin so the binary entry point in `main.rs` is trivial.

use std::io::{BufRead, Read, Write};

// Bound a single inbound JSON line, excluding the newline.
const MAX_FRAME: usize = 1024 * 1024;

use crate::backchannel::Backchannel;
use crate::jsonrpc;

pub fn run<R: BufRead, W: Write, B: Backchannel>(
    mut reader: R,
    mut writer: W,
    bc: &B,
    agent_id: &str,
) -> anyhow::Result<()> {
    let mut counter: u64 = 0;
    let mut line = Vec::new();
    loop {
        line.clear();
        if reader
            .by_ref()
            .take(MAX_FRAME as u64 + 1)
            .read_until(b'\n', &mut line)?
            == 0
        {
            return Ok(());
        }
        if line.last() == Some(&b'\n') {
            line.pop();
        }
        let response = if line.len() > MAX_FRAME {
            // Drain the remainder so its tail cannot become a second request.
            reader.skip_until(b'\n')?;
            jsonrpc::protocol_error(jsonrpc::INVALID_REQUEST, "MCP message exceeds 1 MiB")
        } else if let Ok(raw) = std::str::from_utf8(&line) {
            if raw.trim().is_empty() {
                continue;
            }
            jsonrpc::handle_line(raw, bc, agent_id, &mut counter)
        } else {
            jsonrpc::protocol_error(jsonrpc::PARSE_ERROR, "invalid UTF-8")
        };
        if response.is_empty() {
            continue;
        }
        if let Err(err) = writeln!(writer, "{response}").and_then(|_| writer.flush()) {
            if err.kind() == std::io::ErrorKind::BrokenPipe {
                return Ok(());
            }
            return Err(err.into());
        }
    }
}
