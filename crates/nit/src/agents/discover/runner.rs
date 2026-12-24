use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::process::{Command as ProcessCommand, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use super::parse::parse_model_list_from_output;
use super::path::{find_executable_in_path, preferred_path_for_executable};

const SUBPROCESS_TIMEOUT: Duration = Duration::from_millis(1500);
const POLL_INTERVAL: Duration = Duration::from_millis(25);

pub(in crate::agents) const DEFAULT_MODEL_LIST_ARG_SETS: &[&[&str]] = &[
    &["models", "--json"],
    &["models"],
    &["list-models"],
    &["--list-models"],
];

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

pub(in crate::agents) fn probe_models_from_cli(
    binary_name: &str,
    arg_sets: &[&[&str]],
) -> (Vec<String>, Option<String>) {
    let mut latest_error: Option<String> = None;
    for attempt_args in arg_sets {
        match attempt_model_probe(binary_name, attempt_args) {
            Ok(models) => return (models, None),
            Err(error) => latest_error = Some(error),
        }
    }
    (Vec::new(), latest_error)
}

fn attempt_model_probe(binary_name: &str, attempt_args: &[&str]) -> Result<Vec<String>, String> {
    let (exit_status, raw_stdout, raw_stderr) =
        run_command_capture_timeout(binary_name, attempt_args, SUBPROCESS_TIMEOUT)
            .map_err(|spawn_err| spawn_err.to_string())?;

    if !exit_status.success() {
        let suffix = format!(
            "{binary_name} {} exited with {exit_status}",
            attempt_args.join(" ")
        );
        return Err(stderr_or_fallback(&raw_stderr, suffix));
    }

    let discovered = parse_model_list_from_output(&raw_stdout);
    if discovered.is_empty() {
        let suffix = format!(
            "{binary_name} {} returned no models",
            attempt_args.join(" ")
        );
        return Err(stderr_or_fallback(&raw_stderr, suffix));
    }
    Ok(discovered)
}

fn stderr_or_fallback(raw_stderr: &[u8], fallback_message: String) -> String {
    let decoded = String::from_utf8_lossy(raw_stderr).trim().to_string();
    if decoded.is_empty() {
        fallback_message
    } else {
        decoded
    }
}

fn run_command_capture_timeout(
    binary_name: &str,
    cli_args: &[&str],
    timeout: Duration,
) -> io::Result<(std::process::ExitStatus, Vec<u8>, Vec<u8>)> {
    let resolved_exe =
        find_executable_in_path(binary_name).unwrap_or_else(|| PathBuf::from(binary_name));
    let mut process = ProcessCommand::new(&resolved_exe);
    process.args(cli_args).stdin(Stdio::null());
    if let Some(augmented_path) = preferred_path_for_executable(&resolved_exe) {
        process.env("PATH", augmented_path);
    }
    capture(process, timeout)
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
