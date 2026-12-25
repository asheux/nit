use std::io::{self, Read, Seek, Write};
use std::path::Path;
use std::process::Command as ProcessCommand;
use std::thread;
use std::time::{Duration, Instant};

use super::path::preferred_path_for_executable;

const SUBPROCESS_TIMEOUT: Duration = Duration::from_millis(1500);
const POLL_INTERVAL: Duration = Duration::from_millis(25);

/// Probe a CLI without forwarding the workspace, credentials, or a user prompt.
/// File-backed stdin is finite and signals EOF after the one control message.
pub(in crate::agents) fn isolated_probe(
    exe: &Path,
    args: &[&str],
    input: &[u8],
) -> io::Result<Vec<u8>> {
    let dir = tempfile::tempdir()?;
    let mut stdin = tempfile::tempfile()?;
    stdin.write_all(input)?;
    stdin.rewind()?;
    let mut process = ProcessCommand::new(std::path::absolute(exe)?);
    process
        .args(args)
        .current_dir(dir.path())
        .stdin(stdin)
        .env_clear();
    for key in ["SystemRoot", "WINDIR", "PATHEXT", "COMSPEC"] {
        if let Some(value) = std::env::var_os(key) {
            process.env(key, value);
        }
    }
    for key in [
        "HOME",
        "USERPROFILE",
        "CLAUDE_CONFIG_DIR",
        "TMPDIR",
        "TEMP",
        "TMP",
    ] {
        process.env(key, dir.path());
    }
    if let Some(path) = preferred_path_for_executable(exe) {
        process.env("PATH", path);
    }
    process
        .env("CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC", "1")
        .env("DISABLE_AUTOUPDATER", "1");
    let (status, stdout, _) = capture(process, SUBPROCESS_TIMEOUT)?;
    if !status.success() {
        return Err(io::Error::other("model discovery unavailable"));
    }
    Ok(stdout)
}

const MAX_OUTPUT: u64 = 2 * 1024 * 1024;

fn capture(
    mut process: ProcessCommand,
    timeout: Duration,
) -> io::Result<(std::process::ExitStatus, Vec<u8>, Vec<u8>)> {
    // File-backed captures also complete when a wrapper exits but a descendant
    // retains its output handles. Pipe buffers can fill before the child exits.
    let mut stdout = tempfile::tempfile()?;
    let mut stderr = tempfile::tempfile()?;
    process
        .stdout(stdout.try_clone()?)
        .stderr(stderr.try_clone()?);
    let mut child = process.spawn()?;
    let started_at = Instant::now();
    loop {
        if let Some(exit_status) = child.try_wait()? {
            return Ok((
                exit_status,
                read_capture(&mut stdout)?,
                read_capture(&mut stderr)?,
            ));
        }
        if stdout.metadata().is_ok_and(|m| m.len() > MAX_OUTPUT)
            || stderr.metadata().is_ok_and(|m| m.len() > MAX_OUTPUT)
        {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::other("model discovery output too large"));
        }
        if started_at.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            let suffix = format!("model discovery timed out after {timeout:?}");
            return Err(io::Error::new(io::ErrorKind::TimedOut, suffix));
        }
        thread::sleep(POLL_INTERVAL);
    }
}

fn read_capture(file: &mut std::fs::File) -> io::Result<Vec<u8>> {
    let size = file.metadata()?.len();
    if size > MAX_OUTPUT {
        return Err(io::Error::other("model discovery output too large"));
    }
    file.rewind()?;
    let mut bytes = Vec::new();
    file.take(size).read_to_end(&mut bytes)?;
    Ok(bytes)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn run_command_capture_timeout(
        binary: &str,
        args: &[&str],
        timeout: Duration,
    ) -> io::Result<(std::process::ExitStatus, Vec<u8>, Vec<u8>)> {
        let mut process = ProcessCommand::new(binary);
        process.args(args).stdin(std::process::Stdio::null());
        capture(process, timeout)
    }

    #[test]
    fn captures_output_larger_than_a_pipe_and_bounds_a_silent_child() {
        let (status, stdout, stderr) = run_command_capture_timeout(
            "/bin/sh",
            &[
                "-c",
                "head -c 262144 /dev/zero; head -c 262144 /dev/zero >&2",
            ],
            Duration::from_secs(3),
        )
        .unwrap();
        assert!(status.success());
        assert_eq!((stdout.len(), stderr.len()), (262144, 262144));
        let error = run_command_capture_timeout(
            "/bin/sh",
            &["-c", "exec sleep 8"],
            Duration::from_millis(100),
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    }
}
