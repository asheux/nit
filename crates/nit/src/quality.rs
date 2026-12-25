//! A local review queue. Rank changed functions by observed syntax, without
//! running a build or model, or assigning a correctness verdict.
use anyhow::{bail, ensure, Context, Result};
use clap::Args;
use nit_core::genome_report::delta::{analyze_delta, is_generated, ReviewChange};
use nit_core::genome_report::{analyze_function_scores, FunctionScore};
use serde::Serialize;
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

mod batch;

const MAX_FILES: usize = 64;
const MAX_FILE_BYTES: u64 = 1024 * 1024;
const MAX_TOTAL_BYTES: u64 = 16 * MAX_FILE_BYTES;
const MAX_GIT_OUTPUT: u64 = 8 * MAX_FILE_BYTES;

#[derive(Debug, Args)]
pub(crate) struct Quality {
    /// Whole source files to inspect. Omit to review Git changes under this directory.
    files: Vec<PathBuf>,
    /// Maximum number of functions to show
    #[arg(long, default_value_t = 10, value_parser = clap::value_parser!(u16).range(1..=100))]
    limit: u16,
    /// Print a machine-readable review queue
    #[arg(long)]
    json: bool,
}

#[derive(Serialize)]
struct Review {
    scope: &'static str,
    files_considered: usize,
    functions_considered: usize,
    candidates: Vec<Candidate>,
    skipped: Vec<Skipped>,
    files_over_limit: usize,
    non_utf8_paths: usize,
    comparison_skipped: Vec<Skipped>,
}

#[derive(Serialize)]
struct Skipped {
    path: PathBuf,
    reason: String,
}

#[derive(Serialize)]
struct Candidate {
    path: PathBuf,
    start_line: u32,
    end_line: u32,
    control_flow_nodes: u32,
    nesting_weighted_flow: u32,
    max_syntax_depth: u8,
    substitutions: Vec<ReviewChange>,
    substitutions_omitted: usize,
}

#[derive(Clone, Copy)]
enum Scope {
    Whole,
    Modified,
    Deleted,
}

impl Quality {
    pub fn run(&self, workspace: Option<&Path>) -> Result<()> {
        let root = workspace.unwrap_or_else(|| Path::new("."));
        let review = self.review(root)?;
        if self.json {
            println!("{}", serde_json::to_string_pretty(&review)?);
        } else {
            review.print();
        }
        Ok(())
    }

    fn review(&self, root: &Path) -> Result<Review> {
        let mut non_utf8_paths = 0;
        let files = if self.files.is_empty() {
            changed_files(root, &mut non_utf8_paths)?
        } else {
            self.files
                .iter()
                .filter_map(|path| {
                    if self.json && path.to_str().is_none() {
                        non_utf8_paths += 1;
                        return None;
                    }
                    Some((path.clone(), Scope::Whole))
                })
                .collect()
        };
        let mut review = Review {
            scope: if self.files.is_empty() {
                "working_tree"
            } else {
                "whole_files"
            },
            non_utf8_paths,
            files_considered: files.len().min(MAX_FILES),
            functions_considered: 0,
            candidates: Vec::new(),
            skipped: Vec::new(),
            comparison_skipped: Vec::new(),
            files_over_limit: files.len().saturating_sub(MAX_FILES),
        };
        let mut remaining = MAX_TOTAL_BYTES;
        let mut files: Vec<_> = files.into_iter().collect();
        if files.len() > MAX_FILES {
            // Prefer reviewable code when a large patch also removes or generates files.
            files.sort_by_cached_key(|(path, scope)| {
                matches!(scope, Scope::Deleted)
                    || is_generated("", path)
                    || !nit_core::languages::detect_by_path(path).is_some_and(|lang| lang.is_code)
            });
        }
        // Only ask Git for patches after applying the source limits and
        // excluding deleted, unparseable and generated files.
        let sources: Vec<_> = files
            .into_iter()
            .take(MAX_FILES)
            .map(|(path, scope)| {
                let source = read_source(root, &path, scope, &mut remaining);
                (path, scope, source)
            })
            .collect();
        let modified: Vec<_> = sources
            .iter()
            .filter(|(_, scope, src)| matches!(scope, Scope::Modified) && src.is_ok())
            .map(|(path, _, _)| path.as_path())
            .collect();
        let mut changes = batch::Changes::new(root, &modified);
        for (path, scope, source) in sources {
            match source.and_then(|src| inspect(&path, scope, src, &mut changes)) {
                Ok(mut candidates) => {
                    if let Some(reason) = candidates.comparison_error {
                        review.comparison_skipped.push(Skipped { path, reason });
                    }
                    review.candidates.append(&mut candidates.rows);
                }
                Err(err) => review.skipped.push(Skipped {
                    path,
                    reason: err.to_string(),
                }),
            }
        }
        review.functions_considered = review.candidates.len();
        // Stable sorting keeps ties in path and line order.
        review.candidates.sort_by_key(|f| {
            (
                f.substitutions.is_empty(),
                std::cmp::Reverse(f.nesting_weighted_flow),
                std::cmp::Reverse(f.control_flow_nodes),
            )
        });
        review.candidates.truncate(usize::from(self.limit));
        Ok(review)
    }
}

impl Review {
    fn print(&self) {
        println!(
            "Review suggestions · {} functions · {} files · {} skipped · {} over limit",
            self.functions_considered,
            self.files_considered,
            self.skipped.len(),
            self.files_over_limit
        );
        for f in &self.candidates {
            println!(
                "{}:{}–{}  weighted flow {}  control nodes {}  syntax depth {}",
                display_path(&f.path),
                f.start_line,
                f.end_line,
                f.nesting_weighted_flow,
                f.control_flow_nodes,
                f.max_syntax_depth
            );
            for change in &f.substitutions {
                let line = change.after_line;
                let kind = change.kind.as_str();
                match (&change.before_operator, &change.after_operator) {
                    (Some(a), Some(b)) => println!("  L{line}  {kind}  {a} → {b}"),
                    _ => println!("  L{line}  {kind} changed"),
                }
            }
            if f.substitutions_omitted > 0 {
                println!("  {} more substitutions", f.substitutions_omitted);
            }
        }
        if self.non_utf8_paths != 0 {
            println!("Skipped {} non-UTF-8 Git paths", self.non_utf8_paths);
        }
        for entry in &self.comparison_skipped {
            println!(
                "Skipped comparison {} · {}",
                display_path(&entry.path),
                entry.reason
            );
        }
        for entry in &self.skipped {
            println!("Skipped {} · {}", display_path(&entry.path), entry.reason);
        }
        println!(
            "Review the indicated branches and their tests. These signals do not verify behavior."
        );
    }
}

fn display_path(path: &Path) -> String {
    path.to_string_lossy().replace(char::is_control, "�")
}

struct Inspection {
    rows: Vec<Candidate>,
    comparison_error: Option<String>,
}

// A missing or invalid baseline should never hide current source locations.
fn substitutions(
    path: &Path,
    text: &str,
    changes: &mut batch::Changes<'_>,
) -> Result<Vec<ReviewChange>> {
    let old = changes.baseline(path)?;
    let before = std::str::from_utf8(&old).context("baseline is not UTF-8")?;
    ensure!(!before.contains('\0'), "binary baseline");
    analyze_delta(before, text, path).map_err(anyhow::Error::msg)
}

struct Source {
    text: String,
    scores: Vec<FunctionScore>,
}

fn read_source(root: &Path, path: &Path, scope: Scope, remaining: &mut u64) -> Result<Source> {
    ensure!(!matches!(scope, Scope::Deleted), "file deleted");
    let file = root.join(path);
    let meta = file.symlink_metadata().context("file missing or deleted")?;
    ensure!(meta.is_file(), "not a regular file");
    ensure!(meta.len() <= MAX_FILE_BYTES, "file exceeds 1 MiB");
    ensure!(meta.len() <= *remaining, "review exceeds 16 MiB");
    let limit = MAX_FILE_BYTES.min(*remaining);
    let mut bytes = Vec::new();
    std::fs::File::open(&file)?
        .take(limit + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= limit, "file grew beyond review limit");
    *remaining -= bytes.len() as u64;
    let text = String::from_utf8(bytes).context("not UTF-8")?;
    ensure!(!text.contains('\0'), "binary data");
    ensure!(!is_generated(&text, path), "generated or minified file");
    let scores = analyze_function_scores(&text, path).map_err(anyhow::Error::msg)?;
    ensure!(!scores.is_empty(), "no recognized functions");
    Ok(Source { text, scores })
}

fn inspect(
    path: &Path,
    scope: Scope,
    Source { text, scores }: Source,
    changes: &mut batch::Changes<'_>,
) -> Result<Inspection> {
    let changed = match scope {
        Scope::Deleted | Scope::Whole => None,
        Scope::Modified => Some(changes.ranges(path)?),
    };
    let mut candidates: Vec<_> = scores
        .into_iter()
        .filter(|s| {
            changed.as_ref().is_none_or(|spans| {
                let index = spans.partition_point(|&(_, end)| end < s.start_line);
                spans
                    .get(index)
                    .is_some_and(|&(start, _)| start <= s.end_line)
            })
        })
        .map(|s| Candidate {
            path: path.to_owned(),
            start_line: s.start_line,
            end_line: s.end_line,
            control_flow_nodes: s.cyclomatic,
            nesting_weighted_flow: s.cognitive,
            max_syntax_depth: s.max_depth,
            substitutions: Vec::new(),
            substitutions_omitted: 0,
        })
        .collect();
    ensure!(
        !candidates.is_empty(),
        "no current function overlaps the diff"
    );
    candidates.sort_by_key(|c| c.start_line);
    let mut comparison_error = None;
    if changed.is_some() {
        match substitutions(path, &text, changes) {
            Ok(edits) => {
                let mut by_range = BTreeMap::new();
                for (i, row) in candidates.iter().enumerate() {
                    // Multiple functions on a single line cannot be distinguished by range.
                    by_range
                        .entry((row.start_line, row.end_line))
                        .and_modify(|entry| *entry = None)
                        .or_insert(Some(i));
                }
                for edit in edits {
                    if let Some(&Some(i)) =
                        by_range.get(&(edit.function_start_line, edit.function_end_line))
                    {
                        let row = &mut candidates[i];
                        if row.substitutions.len() < 8 {
                            row.substitutions.push(edit);
                        } else {
                            row.substitutions_omitted += 1;
                        }
                    }
                }
            }
            Err(error) => comparison_error = Some(error.to_string()),
        }
    }
    Ok(Inspection {
        rows: candidates,
        comparison_error,
    })
}

// Zero-context unified patches carry the coordinates in the new file.
// A deletion has no new line, so inspect both sides of its boundary.
fn hunks(patch: &[u8]) -> Result<Vec<(u32, u32)>> {
    let mut spans = Vec::new();
    for line in patch
        .split(|b| *b == b'\n')
        .filter(|l| l.starts_with(b"@@ -"))
    {
        let range = line
            .split(|b| *b == b' ')
            .nth(2)
            .and_then(|r| r.strip_prefix(b"+"))
            .context("malformed diff")?;
        let range = std::str::from_utf8(range)?;
        let (start, count) = range.split_once(',').unwrap_or((range, "1"));
        let start = start.parse::<u32>()?;
        let count = count.parse::<u32>()?;
        let end = start.saturating_add(if count == 0 { 1 } else { count - 1 });
        spans.push((start, end));
    }
    ensure!(!spans.is_empty(), "no text hunks");
    Ok(spans)
}

fn changed_files(root: &Path, non_utf8_paths: &mut usize) -> Result<BTreeMap<PathBuf, Scope>> {
    let mut files = BTreeMap::new();
    let mut record = |paths: Vec<u8>, scope| -> Result<()> {
        for bytes in paths.split(|b| *b == 0).filter(|p| !p.is_empty()) {
            let Ok(utf8) = std::str::from_utf8(bytes) else {
                *non_utf8_paths += 1;
                continue;
            };
            let path = Path::new(utf8);
            ensure!(
                path.components()
                    .all(|part| matches!(part, std::path::Component::Normal(_))),
                "invalid relative Git path"
            );
            files.insert(path.to_owned(), scope);
        }
        Ok(())
    };
    if git(root, &["rev-parse", "--verify", "--quiet", "HEAD"], None).is_ok() {
        let tracked = git(
            root,
            &[
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--relative",
                "--no-renames",
                "--name-status",
                "-z",
                "HEAD",
                "--",
                ".",
            ],
            None,
        )?;
        let mut entries = tracked.split(|b| *b == 0).filter(|part| !part.is_empty());
        while let Some(status) = entries.next() {
            let path = entries.next().context("missing path in Git status")?;
            record(
                path.to_vec(),
                match status {
                    b"A" => Scope::Whole,
                    b"D" => Scope::Deleted,
                    _ => Scope::Modified,
                },
            )?;
        }
    } else {
        // A newly initialized repository has no HEAD yet.
        record(
            git(root, &["ls-files", "--cached", "-z", "--", "."], None)?,
            Scope::Whole,
        )?;
    }
    record(
        git(
            root,
            &[
                "ls-files",
                "--others",
                "--exclude-standard",
                "-z",
                "--",
                ".",
            ],
            None,
        )?,
        Scope::Whole,
    )?;
    Ok(files)
}

fn git(root: &Path, args: &[&str], path: Option<&Path>) -> Result<Vec<u8>> {
    git_limited(root, args, path, MAX_GIT_OUTPUT)
}

fn git_limited<'p>(
    root: &Path,
    args: &[&str],
    paths: impl IntoIterator<Item = &'p Path>,
    limit: u64,
) -> Result<Vec<u8>> {
    let mut child = Command::new("git")
        .current_dir(root)
        .args(["--no-pager", "--literal-pathspecs"])
        .args(args)
        .args(paths)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut bytes = Vec::new();
    let read = child
        .stdout
        .take()
        .context("missing Git output")?
        .take(limit + 1)
        .read_to_end(&mut bytes);
    if read.is_err() || bytes.len() as u64 > limit {
        let _ = child.kill();
        let _ = child.wait();
        read?;
        bail!("Git output exceeded {limit} bytes, specify individual files");
    }
    ensure!(
        child.wait()?.success(),
        "Git could not read changes. Run inside a repository or specify source files."
    );
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_additions_and_deletion_boundaries_in_current_coordinates() {
        let patch = b"@@ -1 +2 @@ fn a()\n-old\n+new\n@@ -7,3 +8,0 @@\n@@ -9,1 +11,3 @@\n";
        assert_eq!(hunks(patch).unwrap(), [(2, 2), (8, 9), (11, 13)]);
        assert!(hunks(b"binary files differ").is_err());
    }
}
