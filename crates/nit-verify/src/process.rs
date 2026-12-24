use anyhow::{bail, ensure, Context, Result};
use std::fs::File;
use std::io::{Read, Seek};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub(super) struct Runner<'a> {
    pub dir: &'a Path,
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

    pub fn run(&self, tool: &str, args: &[&str]) -> Result<(i32, Vec<u8>)> {
        self.ready()?;
        let stdout = tempfile::tempfile()?;
        let stderr = tempfile::tempfile()?;
        let mut command = Command::new(tool);
        command
            .current_dir(self.dir)
            .args(args)
            .stdin(Stdio::null())
            .stdout(stdout.try_clone()?)
            .stderr(stderr.try_clone()?)
            .env_clear();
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
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        let mut child = command
            .spawn()
            .with_context(|| format!("could not start {tool} from PATH"))?;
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
