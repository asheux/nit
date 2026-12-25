//! Share the patch walk and stream only the HEAD blobs needed for comparison.
use super::{git, git_limited, hunks, MAX_FILE_BYTES, MAX_GIT_OUTPUT, MAX_TOTAL_BYTES};
use anyhow::{ensure, Context, Result};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};

const DIFF: &[&str] = &[
    "diff",
    "--no-color",
    "--no-ext-diff",
    "--no-textconv",
    "--no-renames",
    "--unified=0",
    "--inter-hunk-context=0",
    "--relative",
    "--no-prefix",
    "--full-index",
    "HEAD",
    "--",
];

struct Patch {
    ranges: Vec<(u32, u32)>,
    blob: String,
}

pub(super) struct Changes<'a> {
    root: &'a Path,
    patches: BTreeMap<PathBuf, Patch>,
    reader: Option<Blobs>,
    budget: u64,
}

impl<'a> Changes<'a> {
    pub(super) fn new(root: &'a Path, paths: &[&Path]) -> Self {
        let patches = if paths.len() > 1 {
            // A large combined patch or argument list can exceed a limit
            // even when every individual file fits. Fall back per path.
            git_limited(root, DIFF, paths.iter().copied(), MAX_GIT_OUTPUT)
                .ok()
                .and_then(|bytes| patches(paths, &bytes))
                .unwrap_or_default()
        } else {
            BTreeMap::new()
        };
        Self {
            root,
            patches,
            reader: None,
            budget: MAX_TOTAL_BYTES,
        }
    }

    pub(super) fn ranges(&mut self, path: &Path) -> Result<Vec<(u32, u32)>> {
        if let Some(patch) = self.patches.get_mut(path) {
            return Ok(std::mem::take(&mut patch.ranges));
        }
        hunks(&git(self.root, DIFF, Some(path))?)
    }

    pub(super) fn baseline(&mut self, path: &Path) -> Result<Vec<u8>> {
        let limit = MAX_FILE_BYTES.min(self.budget);
        ensure!(limit > 0, "baseline budget exhausted");
        self.budget -= limit;
        let result = if let Some(patch) = self.patches.get(path) {
            if self.reader.is_none() {
                self.reader = Some(Blobs::start(self.root)?);
            }
            let result = self.reader.as_mut().unwrap().read(&patch.blob, limit);
            if result.is_err() {
                // A rejected or incomplete reply may still have data pending.
                // Never feed that data into another file's comparison.
                if let Some(mut failed) = self.reader.take() {
                    let _ = failed.child.kill();
                }
            }
            result
        } else {
            let spec = format!("HEAD:./{}", path.to_str().context("invalid Git path")?);
            git_limited(self.root, &["cat-file", "blob", &spec], None, limit)
        };
        let bytes = result.context("HEAD source missing or exceeds baseline budget")?;
        self.budget += limit - bytes.len() as u64;
        Ok(bytes)
    }
}

// With no renames or path prefixes, each ordinary path occurs twice in
// its header. Match the complete header, never split filenames on spaces.
// Leave Git-quoted paths, mode changes and binary diffs to the single-file
// path. Lines of source in a patch always carry a leading diff marker.
fn patches(paths: &[&Path], bytes: &[u8]) -> Option<BTreeMap<PathBuf, Patch>> {
    let mut names = BTreeMap::new();
    for path in paths {
        let name = path.to_str()?;
        if !name.contains(['"', '\\']) && !name.contains(char::is_control) {
            names.insert(format!("{name} {name}"), *path);
        }
    }
    let mut result = BTreeMap::new();
    let diff = std::str::from_utf8(bytes)
        .ok()?
        .strip_prefix("diff --git ")?;
    for section in diff.split("\ndiff --git ") {
        let (header, body) = section.split_once('\n')?;
        let Some(path) = names.get(header) else {
            continue;
        };
        let Some(index) = body.strip_prefix("index ") else {
            continue;
        };
        let (blob, _) = index.lines().next()?.split_once("..")?;
        if !matches!(blob.len(), 40 | 64) || !blob.bytes().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let Ok(ranges) = hunks(body.as_bytes()) else {
            continue;
        };
        let patch = Patch {
            ranges,
            blob: blob.to_owned(),
        };
        if result.insert(path.to_path_buf(), patch).is_some() {
            return None;
        }
    }
    Some(result)
}

struct Blobs {
    child: Child,
    output: BufReader<ChildStdout>,
}

impl Blobs {
    fn start(root: &Path) -> Result<Self> {
        let mut child = Command::new("git")
            .current_dir(root)
            .args(["--no-pager", "--literal-pathspecs", "cat-file", "--batch"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let output = BufReader::new(child.stdout.take().unwrap());
        Ok(Self { child, output })
    }

    fn read(&mut self, id: &str, limit: u64) -> Result<Vec<u8>> {
        writeln!(self.child.stdin.as_mut().unwrap(), "{id}")?;
        let mut header = String::new();
        self.output.by_ref().take(128).read_line(&mut header)?;
        let size = header
            .strip_prefix(&format!("{id} blob "))
            .and_then(|s| s.strip_suffix('\n'))
            .context("unexpected Git blob header")?
            .parse::<u64>()?;
        ensure!(size <= limit, "baseline exceeds budget");
        let mut bytes = vec![0; size as usize + 1];
        self.output.read_exact(&mut bytes)?;
        ensure!(bytes.pop() == Some(b'\n'), "invalid Git blob separator");
        Ok(bytes)
    }
}

impl Drop for Blobs {
    fn drop(&mut self) {
        // A healthy cat-file exits when the input pipe closes.
        drop(self.child.stdin.take());
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patch_headers_use_exact_names_and_reject_duplicates() {
        let id = "a".repeat(40);
        let path = Path::new("turn [1].h");
        let diff = format!(
            "diff --git {path} {path}\nindex {id}..{id} 100644\n@@ -5 +5 @@\n-old\n+diff --git fake.c fake.c\n",
            path = path.display()
        );
        let files = [path, Path::new("fake.c")];
        let found = patches(&files, diff.as_bytes()).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[path].blob, id);
        assert_eq!(found[path].ranges, [(5, 5)]);
        assert!(patches(&files, diff.repeat(2).as_bytes()).is_none());
    }
}
