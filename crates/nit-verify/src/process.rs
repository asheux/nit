use anyhow::{bail, ensure, Context, Result};
use std::fs::File;
use std::io::{Read, Seek};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub(super) struct Runner<'a> {
    pub dir: &'a Path,
    pub builtin: Option<&'a crate::builtin::Builtin>,
    pub deadline: Instant,
    pub cancel: &'a AtomicBool,
}

const OUTPUT_LIMIT: u64 = 16 * 1024 * 1024;

impl Runner<'_> {
    fn ready(&self) -> Result<()> {
        ensure!(
            !self.cancel.load(Ordering::Acquire),
            "verification cancelled"
        );
        ensure!(Instant::now() < self.deadline, "verification timed out");
        Ok(())
    }

    fn command(&self, tool: &str) -> Result<Command> {
        if let Some(builtin) = self.builtin {
            ensure!(tool == "kani", "unexpected built-in checker");
            let mut command = builtin
                .command()
                .context("Kani 0.69.0 bundle unavailable")?;
            command.env("TMPDIR", self.dir);
            return Ok(command);
        }
        let mut command = Command::new(tool);
        command.env_clear();
        // Kani, rustup and the system preprocessor need these. Don't
        // forward provider tokens or compiler flags from the editor.
        for key in [
            "PATH",
            "HOME",
            "TMPDIR",
            "TMP",
            "TEMP",
            "SystemRoot",
            "USERPROFILE",
            "CARGO_HOME",
            "RUSTUP_HOME",
            "SDKROOT",
            "DEVELOPER_DIR",
        ] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        Ok(command)
    }

    pub fn run(&self, tool: &str, args: &[&str]) -> Result<(i32, Vec<u8>)> {
        self.run_command(tool, self.command(tool)?, args)
    }

    /// Use the same deadline, output caps and process-group teardown for
    /// tools with an absolute executable and a private environment.
    pub(super) fn run_command(
        &self,
        tool: &str,
        mut command: Command,
        args: &[&str],
    ) -> Result<(i32, Vec<u8>)> {
        self.ready()?;
        let stdout = tempfile::tempfile_in(self.dir)?;
        let stderr = tempfile::tempfile_in(self.dir)?;
        command
            .current_dir(self.dir)
            .args(args)
            .stdin(Stdio::null())
            .stdout(stdout.try_clone()?)
            .stderr(stderr.try_clone()?);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let mut child = command.spawn().with_context(|| match self.builtin {
            Some(_) => "Kani 0.69.0 bundle unavailable".into(),
            None if tool == "lean" => "could not start the installed Lean toolchain".into(),
            None => format!("could not start {tool} from PATH"),
        })?;
        let code = self.wait(&mut child, &stdout, &stderr).inspect_err(|_| {
            #[cfg(unix)]
            {
                use nix::{
                    sys::signal::{killpg, Signal},
                    unistd::Pid,
                };
                let _ = killpg(Pid::from_raw(child.id() as i32), Signal::SIGKILL);
            }
            let _ = child.kill();
            let _ = child.wait();
        })?;
        let out = contents(stdout)?;
        if code != 0 && !matches!((tool, code), ("cbmc", 10) | ("kani", 1)) {
            bail!(
                "{tool} exited {code}: {} {}",
                String::from_utf8_lossy(&contents(stderr)?),
                String::from_utf8_lossy(&out)
            );
        }
        if tool == "lean" && stderr.metadata()?.len() > 0 {
            bail!(
                "Lean diagnostic: {}",
                String::from_utf8_lossy(&contents(stderr)?)
            );
        }
        Ok((code, out))
    }

    fn wait(&self, child: &mut Child, out: &File, err: &File) -> Result<i32> {
        loop {
            self.ready()?;
            ensure!(
                out.metadata()?.len() + err.metadata()?.len() <= OUTPUT_LIMIT,
                "checker output exceeded 16 MiB"
            );
            if let Some(status) = child.try_wait()? {
                return Ok(status.code().unwrap_or(-1));
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }
}

pub(super) fn contents(mut file: File) -> Result<Vec<u8>> {
    file.rewind()?;
    let mut data = Vec::new();
    file.take(OUTPUT_LIMIT + 1).read_to_end(&mut data)?;
    ensure!(
        data.len() as u64 <= OUTPUT_LIMIT,
        "checker output exceeded 16 MiB"
    );
    Ok(data)
}
