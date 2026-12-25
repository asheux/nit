//! Back-channel client inside `nit-mcp-server`. Each `tools/call` opens a
//! fresh connection, writes one NDJSON request line, reads one NDJSON
//! response. The `Backchannel` trait exists so tests can inject a mock in
//! place of the real socket transport.

use std::io::{BufRead, BufReader, Read, Write};
use std::time::Duration;

use crate::protocol::{BackchannelRequest, BackchannelResponse};

const IO_TIMEOUT: Duration = Duration::from_secs(2);

#[cfg(unix)]
type Stream = std::os::unix::net::UnixStream;
#[cfg(not(unix))]
type Stream = std::net::TcpStream;

pub trait Backchannel {
    fn send(&self, req: &BackchannelRequest) -> anyhow::Result<BackchannelResponse>;
}

pub struct BackchannelClient {
    /// Unix socket path, or decimal TCP port (validated by [`Self::from_env`]).
    addr: String,
}

impl BackchannelClient {
    pub fn from_env() -> anyhow::Result<Self> {
        #[cfg(unix)]
        let addr = std::env::var("NIT_MCP_BACKCHANNEL_SOCKET")
            .map_err(|_| anyhow::anyhow!("NIT_MCP_BACKCHANNEL_SOCKET not set"))?;
        #[cfg(not(unix))]
        let addr = {
            let raw = std::env::var("NIT_MCP_BACKCHANNEL_PORT")
                .map_err(|_| anyhow::anyhow!("NIT_MCP_BACKCHANNEL_PORT not set"))?;
            raw.parse::<u16>()?;
            raw
        };
        Ok(Self { addr })
    }

    fn connect(&self) -> anyhow::Result<Stream> {
        #[cfg(unix)]
        let stream = Stream::connect(&self.addr)?;
        #[cfg(not(unix))]
        let stream = Stream::connect(("127.0.0.1", self.addr.parse::<u16>()?))?;
        stream.set_read_timeout(Some(IO_TIMEOUT))?;
        stream.set_write_timeout(Some(IO_TIMEOUT))?;
        Ok(stream)
    }
}

impl Backchannel for BackchannelClient {
    fn send(&self, req: &BackchannelRequest) -> anyhow::Result<BackchannelResponse> {
        let mut stream = self.connect()?;
        let line = serde_json::to_string(req)?;
        writeln!(stream, "{line}")?;
        stream.flush()?;
        // Only a small acknowledgement is expected for these three tools.
        const MAX_REPLY: u64 = 64 * 1024;
        let mut response = Vec::new();
        BufReader::new(stream)
            .take(MAX_REPLY + 1)
            .read_until(b'\n', &mut response)?;
        anyhow::ensure!(
            response.len() as u64 <= MAX_REPLY,
            "oversized back-channel reply"
        );
        Ok(serde_json::from_slice(&response)?)
    }
}
