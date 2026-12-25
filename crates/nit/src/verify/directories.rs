//! Explicit CLI regression runs. Keep at most one parsed model and one report
//! alive, independent of the total bytes in the selected directories.
use anyhow::{ensure, Context, Result};
use nit_verify::{model, visible, Verdict};
use serde::Serialize;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

const SUFFIX: &str = ".nit-model.json";

#[derive(Serialize)]
struct Record<'a> {
    path: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    report: Option<model::Report>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Default)]
struct Counts {
    verified: usize,
    counterexamples: usize,
    inconclusive: usize,
}

impl Counts {
    fn add(&mut self, result: Verdict) {
        match result {
            Verdict::Verified => self.verified += 1,
            Verdict::Counterexample => self.counterexamples += 1,
            Verdict::Inconclusive => self.inconclusive += 1,
        }
    }

    fn verdict(&self) -> Verdict {
        if self.inconclusive > 0 {
            Verdict::Inconclusive
        } else if self.counterexamples > 0 {
            Verdict::Counterexample
        } else {
            Verdict::Verified
        }
    }
}

fn inventory(root: &Path, directories: &[PathBuf]) -> Result<Vec<String>> {
    let mut files = Vec::new();
    let mut selected = std::collections::HashSet::new();
    for folder in directories {
        // A trailing slash or "/." makes lstat follow the last link on Unix.
        // Normalize syntactic separators and dots, preserving parent components.
        let full: PathBuf = root.join(folder).components().collect();
        ensure!(
            full.symlink_metadata()
                .with_context(|| format!("Cannot inspect {folder:?}"))?
                .is_dir(),
            "Expected a directory, not a link: {folder:?}"
        );
        ensure!(
            selected.insert(full.canonicalize()?),
            "Repeated model directory: {folder:?}"
        );
        let begin = files.len();
        for entry in fs::read_dir(&full).with_context(|| format!("Cannot list {folder:?}"))? {
            let name = entry?.file_name();
            if !name.as_encoded_bytes().ends_with(SUFFIX.as_bytes()) {
                continue;
            }
            let path = folder
                .join(name)
                .into_os_string()
                .into_string()
                .map_err(|_| anyhow::anyhow!("model paths must be UTF-8"))?;
            files.push(path);
        }
        ensure!(
            files.len() > begin,
            "No direct *{SUFFIX} entries in {folder:?}"
        );
        files[begin..].sort_unstable();
    }
    ensure!(!files.is_empty(), "No models selected");
    Ok(files)
}

fn check(path: &Path) -> Result<model::Report> {
    let meta = path.symlink_metadata()?;
    ensure!(
        meta.is_file(),
        "Expected a regular model file without a link"
    );
    // A directory entry can change while the batch runs. On Unix reject
    // links during open as well, and never wait on a substituted FIFO.
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    ensure!(file.metadata()?.is_file(), "Expected a regular model file");
    const LIMIT: u64 = 8 * 1024 * 1024;
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= LIMIT, "input exceeds 8 MiB");
    model::check(&bytes, None)
}

pub(super) fn run(root: &Path, dirs: &[PathBuf], json: bool) -> Result<Verdict> {
    // Selection errors can still be reported as a standalone JSON document.
    let files = inventory(root, dirs)?;
    let mut out = std::io::BufWriter::new(std::io::stdout().lock());
    let result = emit(root, &files, json, &mut out);
    // Never append a diagnostic to a partial JSON document or retry a
    // failed write when the buffered writer drops.
    let _ = out.into_parts();
    match result {
        Ok(verdict) => Ok(verdict),
        Err(error) => {
            let _ = writeln!(
                std::io::stderr().lock(),
                "Incomplete model report · {error}"
            );
            Ok(Verdict::Inconclusive)
        }
    }
}

fn emit(root: &Path, files: &[String], json: bool, mut out: impl Write) -> Result<Verdict> {
    let mut counts = Counts::default();
    if json {
        write!(out, "{{\"models\":[")?;
    } else {
        writeln!(
            out,
            "Finite-state models · direct entries only · no program execution"
        )?;
    }
    for (i, name) in files.iter().enumerate() {
        let entry = match check(&root.join(name)) {
            Ok(report) => Record {
                path: name,
                report: Some(report),
                error: None,
            },
            Err(error) => Record {
                path: name,
                report: None,
                error: Some(visible(&format!("{error:#}"), 500)),
            },
        };
        let result = entry
            .report
            .as_ref()
            .map_or(Verdict::Inconclusive, |r| r.verdict);
        counts.add(result);
        if json {
            if i != 0 {
                write!(out, ",")?;
            }
            serde_json::to_writer(&mut out, &entry)?;
        } else {
            writeln!(out, "{result:?} · {}", visible(&format!("{name:?}"), 1024))?;
            if let Some(error) = entry.error {
                writeln!(out, "{error}")?;
            }
            if let Some(report) = entry.report.filter(|r| r.verdict != Verdict::Verified) {
                writeln!(out, "{}", report.summary())?;
            }
        }
    }
    let verdict = counts.verdict();
    let Counts {
        verified,
        counterexamples,
        inconclusive,
    } = counts;
    if json {
        write!(out,"],\"verified\":{verified},\"counterexamples\":{counterexamples},\"inconclusive\":{inconclusive},\"verdict\":")?;
        serde_json::to_writer(&mut out, &verdict)?;
        writeln!(out, "}}")?;
    } else {
        writeln!(out,"{} models · {verified} verified · {counterexamples} counterexamples · {inconclusive} inconclusive",files.len())?;
    }
    out.flush()?;
    Ok(verdict)
}
