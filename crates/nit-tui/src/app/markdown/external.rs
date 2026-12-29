//! Hand a web link to the system browser only after explicit activation.
use std::net::{Ipv6Addr, SocketAddrV6};
use std::process::{Command, Stdio};

// Accept web addresses with a host. A local path, custom protocol or link with
// credentials must never be handed to the operating system's general opener.
fn validate(destination: &str) -> Result<(), &'static str> {
    let (_, rest) = destination
        .split_once("://")
        .filter(|(s, _)| s.eq_ignore_ascii_case("http") || s.eq_ignore_ascii_case("https"))
        .ok_or("Only HTTP and HTTPS links open in a browser.")?;
    if destination.chars().any(|c| {
        c.is_whitespace()
            || c.is_control()
            || matches!(c, '\\' | '"' | '<' | '>' | '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    }) {
        return Err("This web address contains invalid characters.");
    }

    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if host.contains('@') {
        return Err("Links with a username or password cannot be opened.");
    }
    let valid = if host.starts_with('[') {
        host.parse::<SocketAddrV6>().is_ok()
            || host
                .strip_prefix('[')
                .and_then(|h| h.strip_suffix(']'))
                .is_some_and(|ip| ip.parse::<Ipv6Addr>().is_ok())
    } else {
        let name = if let Some((name, port)) = host.split_once(':') {
            if !port.bytes().all(|b| b.is_ascii_digit()) || port.parse::<u16>().is_err() {
                return Err("This web address has an invalid port.");
            }
            name
        } else {
            host
        };
        name.strip_suffix('.')
            .unwrap_or(name)
            .split('.')
            .all(|label| {
                !label.is_empty()
                    && label
                        .chars()
                        .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
            })
    };
    if !valid {
        return Err("This web address needs a valid host.");
    }
    Ok(())
}

fn browser_command(destination: &str) -> Result<Command, String> {
    validate(destination)?;
    // Pass the address as a single literal argument, including on Windows.
    let mut command = if cfg!(target_os = "macos") {
        Command::new("open")
    } else if cfg!(target_os = "linux") {
        Command::new("xdg-open")
    } else if cfg!(windows) {
        let root = std::env::var_os("SystemRoot")
            .map(std::path::PathBuf::from)
            .filter(|path| path.is_absolute())
            .ok_or("Cannot locate Windows Explorer.")?;
        Command::new(root.join("explorer.exe"))
    } else {
        return Err("Opening web links is unavailable on this platform.".into());
    };
    command
        .arg(destination)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Ok(command)
}

pub(super) fn open(destination: &str) -> Result<(), String> {
    let mut command = browser_command(destination)?;
    let mut child = command.spawn().map_err(|err| {
        format!(
            "Could not start {}. {err}",
            command.get_program().to_string_lossy()
        )
    })?;
    // Some desktop helpers wait until the browser closes. Reap the child
    // without tying up the editor or logging potentially private addresses.
    std::thread::Builder::new()
        .name("nit-browser".into())
        .spawn(move || match child.wait() {
            Ok(status) if status.success() => {}
            Ok(status) => tracing::warn!(%status, "Browser launcher failed"),
            Err(err) => tracing::warn!(%err, "Could not wait for browser launcher"),
        })
        .map_err(|err| format!("Could not monitor the browser launcher. {err}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_web_hosts_and_local_development_servers() {
        for url in [
            "https://nit.tools/docs#start",
            "HTTP://localhost:4178/",
            "http://127.0.0.1:8080?x=1",
            "https://[::1]:443",
            "http://[::1]/test",
            "https://例子.测试/文档",
        ] {
            assert_eq!(validate(url), Ok(()), "{url:?}");
        }
    }

    #[test]
    fn rejects_other_destinations_before_launch() {
        for url in [
            "",
            "../README.md",
            "#heading",
            "//example.org",
            "file:///tmp/report",
            "mailto:a@example.org",
            "data:text/plain,hi",
            "javascript:alert(1)",
            "https://",
            "https:///path",
            "https://?x=1",
            "http://:80",
            "http://example.org:65536",
            "https://example.org:port",
            "https://[::1",
            "https://user@example.org",
            "https://user:pw@example.org",
            "https://example.org/\n",
            "https://example.org/\0",
            "https://example.org/\u{202e}",
            "http://example.org\\path",
            "https://example.org/a b",
            " http://example.org",
        ] {
            assert!(browser_command(url).is_err(), "{url:?}");
        }
    }

    #[test]
    #[cfg(any(target_os = "macos", target_os = "linux", windows))]
    fn passes_query_and_fragment_in_one_argument() {
        let url = "https://example.org/path%20name?q=a+b&x=2#heading";
        let command = browser_command(url).unwrap();
        assert!(command.get_args().eq([std::ffi::OsStr::new(url)]));
    }
}
