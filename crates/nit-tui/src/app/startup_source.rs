//! Sample saved source without running any project code. An exact result
//! belongs only to the guards and input bytes recorded in its certificate.
use nit_core::genome_report::{analyze_function_scores, delta::is_generated};
use nit_core::{guard_check, AppState, VerificationRecord};
use nit_verify::{certificate::GUARD_CHECKER, Check, Report, Verdict};
use std::collections::VecDeque;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

const MAX_FILES: usize = 32;
const MAX_FILE: u64 = 512 * 1024;
const MAX_BYTES: u64 = 4 * 1024 * 1024;
const MAX_GUARDS: usize = 64;
const AUDIT: Duration = Duration::from_secs(5);
const DEBOUNCE: Duration = Duration::from_millis(300);

struct Sample {
    label: String,
    record: Option<VerificationRecord>,
    inputs: Vec<(PathBuf, blake3::Hash)>,
}

// Recheck the same saved bytes independently of mtime events, including
// syntax-only files that may acquire new guards without changing size.
fn unchanged(root: &Path, inputs: &[(PathBuf, blake3::Hash)]) -> bool {
    let mut remaining = MAX_BYTES;
    inputs.iter().all(|(path, hash)| {
        read_source(root, path, &mut remaining)
            .is_some_and(|text| blake3::hash(text.as_bytes()) == *hash)
    })
}

pub(super) struct SourceWatch {
    // Replacing or dropping this sender wakes the previous audit thread.
    worker: Option<(Receiver<Option<Sample>>, mpsc::Sender<()>)>,
    pending: Option<Instant>,
    recent: VecDeque<PathBuf>,
}

impl SourceWatch {
    pub(super) fn start(state: &mut AppState) -> Self {
        state.verification.checker = GUARD_CHECKER.into();
        let mut watch = Self {
            worker: None,
            pending: None,
            recent: VecDeque::new(),
        };
        watch.run(state);
        watch
    }

    fn run(&mut self, state: &mut AppState) {
        let root = state.workspace_root.clone();
        let ignored = state.gitignored_dirs.clone();
        let mut recent = self.recent.clone();
        if let Some(selected) = state.editor_buffer().path() {
            if !recent.contains(selected) {
                recent.push_front(selected.clone());
            }
        }
        let (tx, rx) = mpsc::channel();
        self.pending = None;
        let (stop, quit) = mpsc::channel();
        self.worker = Some((rx, stop));
        state.verification.current = None;
        state.verification.running_since = Some(Instant::now());
        state.verification_status = Some("Checking saved source".into());
        // A spawn failure or panic disconnects the receiver, handled in tick.
        let _ = std::thread::Builder::new()
            .name("nit-source-check".into())
            .spawn(move || {
                let paths = recent.iter().cloned().chain(
                    crate::file_watcher::startup_files(&root, ignored)
                        .filter(|p| !recent.contains(p)),
                );
                let mut sample = check(&root, paths);
                let inputs = std::mem::take(&mut sample.inputs);
                if !unchanged(&root, &inputs) {
                    let _ = tx.send(None);
                    return;
                }
                if tx.send(Some(sample)).is_err() {
                    return;
                }
                while quit.recv_timeout(AUDIT) == Err(mpsc::RecvTimeoutError::Timeout) {
                    if !unchanged(&root, &inputs) {
                        let _ = tx.send(None);
                        break;
                    }
                }
            });
    }

    pub(super) fn changed(&mut self, state: &mut AppState, path: &Path) {
        if !crate::workspace_scan::is_code_file(path) || !path.starts_with(&state.workspace_root) {
            return;
        }
        self.recent.retain(|p| p != path);
        self.recent.push_front(path.to_owned());
        self.recent.truncate(MAX_FILES - 1);
        self.pending = Some(Instant::now() + DEBOUNCE);
        state.verification.current = None;
        state.verification_status = Some("Saved source changed".into());
    }

    pub(super) fn tick(&mut self, state: &mut AppState) -> Option<String> {
        if std::mem::take(&mut state.verification.requested) {
            self.pending = Some(Instant::now());
        }
        if let Some((rx, _)) = &self.worker {
            // The worker publishes at most one result followed by one
            // invalidation. A stalled editor must not flash an obsolete pass.
            match rx.try_iter().last().map_or_else(|| rx.try_recv(), Ok) {
                Ok(Some(result)) => {
                    state.verification.running_since = None;
                    // Discard work overtaken by another edit.
                    if self.pending.is_none() {
                        if let Some(record) = result.record {
                            state.verification.push(record);
                        }
                        return Some(result.label);
                    }
                }
                Ok(None) => {
                    self.worker = None;
                    state.verification.current = None;
                    state.verification.running_since = None;
                    self.pending.get_or_insert_with(Instant::now);
                }
                Err(TryRecvError::Disconnected) => {
                    self.worker = None;
                    state.verification.current = None;
                    state.verification.running_since = None;
                    if self.pending.is_none() {
                        return Some("Source check unavailable".into());
                    }
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        if state.verification.running_since.is_none()
            && self.pending.is_some_and(|at| Instant::now() >= at)
        {
            self.run(state);
            return state.verification_status.clone();
        }
        None
    }
}

fn check(root: &Path, paths: impl Iterator<Item = PathBuf>) -> Sample {
    let started = Instant::now();
    let mut remaining = MAX_BYTES;
    let mut inputs = Vec::new();
    let (mut parsed, mut errors, mut skipped) = (0, 0, 0);
    let mut report = Report {
        verdict: Verdict::Verified,
        checker: GUARD_CHECKER.into(),
        harness: String::new(),
        inputs_blake3: Default::default(),
        unwind: 0,
        checks: Vec::new(),
        reason: String::new(),
    };
    for path in paths.take(MAX_FILES) {
        let Some(text) = read_source(root, &path, &mut remaining) else {
            skipped += 1;
            continue;
        };
        let Some(name) = path.strip_prefix(root).ok().and_then(Path::to_str) else {
            skipped += 1;
            continue;
        };
        let digest = blake3::hash(text.as_bytes());
        inputs.push((path.clone(), digest));
        let guards = guard_check::check(&text, &path, MAX_GUARDS - report.checks.len());
        if guards.is_empty() {
            match analyze_function_scores(&text, &path) {
                Ok(_) => parsed += 1,
                Err("syntax error") => errors += 1,
                Err(_) => skipped += 1,
            }
            continue;
        }
        parsed += 1;
        report.inputs_blake3.insert(name.into(), digest.to_string());
        for guard in guards {
            let mut witness = Vec::new();
            for (outcome, value) in [(true, guard.when_true), (false, guard.when_false)] {
                if let Some(x) = value {
                    witness.push(format!("{} = {x} → {outcome}", guard.variable));
                }
            }
            let passes = witness.len() == 2;
            if report.checks.is_empty() || (!passes && report.verdict == Verdict::Verified) {
                report.harness = name.into();
            }
            if !passes {
                report.verdict = Verdict::Counterexample;
            }
            report.checks.push(Check {
                property: format!("if #{} · both outcomes possible", report.checks.len() + 1),
                description: if passes {
                    "True and false are both possible".into()
                } else {
                    format!(
                        "Always {} for integer {}",
                        guard.when_true.is_some(),
                        guard.variable
                    )
                },
                harness_assertion: false,
                location: format!("{name}:{}:{}", guard.line, guard.column),
                status: if passes { "SUCCESS" } else { "FAILURE" }.into(),
                witness,
            });
        }
    }
    let counts = format!("{parsed} parsed · {errors} errors · {skipped} skipped");
    if report.checks.is_empty() {
        return Sample {
            inputs,
            label: format!("Syntax sample · {counts}"),
            record: None,
        };
    }
    let constant = report
        .checks
        .iter()
        .filter(|c| c.status == "FAILURE")
        .count();
    let label = format!(
        "{} integer guards · {constant} constant · {counts}",
        report.checks.len()
    );
    report.reason = format!("{label}. Each listed condition is checked alone for both outcomes over one stable mathematical integer. Types, macros and prior control flow are outside this model.");
    Sample {
        inputs,
        label,
        record: Some(crate::verification::summarize(
            &report,
            None,
            started.elapsed(),
            0,
        )),
    }
}

fn read_source(root: &Path, path: &Path, remaining: &mut u64) -> Option<String> {
    let meta = path.symlink_metadata().ok()?;
    let limit = MAX_FILE.min(*remaining);
    if !meta.is_file()
        || meta.len() > limit
        || path.canonicalize().ok()? != path
        || !path.starts_with(root)
    {
        return None;
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    *remaining = remaining.saturating_sub(bytes.len() as u64);
    if bytes.len() as u64 > limit || bytes.contains(&0) {
        return None;
    }
    let text = String::from_utf8(bytes).ok()?;
    (!is_generated(&text, path)).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integer_guard_sample_pins_only_modeled_files_and_prioritizes_failures() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let paths = ["valid.rs", "noop.rs", "empty.py"].map(|n| root.join(n));
        std::fs::write(&paths[0], "fn f(x:i32) { if x > 1 && x <= 10 {} }").unwrap();
        std::fs::write(&paths[1], "fn f() {}").unwrap();
        std::fs::write(&paths[2], "if x < 0 and x >= 0:\n    pass\n").unwrap();
        let result = check(&root, paths.into_iter());
        let record = result.record.unwrap();
        assert_eq!(record.harness, "empty.py");
        assert_eq!(record.inputs.len(), 2);
        assert_eq!(record.properties[0].location, "empty.py:1:1");
        assert_eq!(
            record.properties[0].description,
            "Always false for integer x"
        );
        assert_eq!(record.properties[1].witness.len(), 2);
        let bytes = record.certificate.unwrap();
        assert_eq!(
            nit_verify::certificate::inspect(&bytes).unwrap(),
            record.digest.unwrap()
        );
    }

    #[test]
    fn auditing_rejects_equal_length_edits_with_preserved_mtime() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let path = root.join("check.rs");
        std::fs::write(&path, "fn f(x:i32) { if x > 1 && x < 3 {} }").unwrap();
        let time = path.metadata().unwrap().modified().unwrap();
        let sample = check(&root, std::iter::once(path.clone()));
        assert!(unchanged(&root, &sample.inputs));
        std::fs::write(&path, "fn f(x:i32) { if x > 1 && x < 2 {} }").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(time)
            .unwrap();
        assert!(!unchanged(&root, &sample.inputs));
    }

    #[test]
    fn slow_frame_consumes_a_queued_invalidation_before_displaying_success() {
        use nit_core::Buffer;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let path = root.join("check.rs");
        std::fs::write(&path, "fn f(x:i32) { if x > 1 && x < 3 {} }").unwrap();
        let sample = check(&root, std::iter::once(path));
        assert!(sample.record.is_some());
        let (tx, rx) = mpsc::channel();
        tx.send(Some(sample)).unwrap();
        tx.send(None).unwrap();
        let mut state = AppState::new(
            root,
            Buffer::empty("editor", None),
            Buffer::empty("notes", None),
        );
        let mut watch = SourceWatch {
            worker: Some((rx, mpsc::channel().0)),
            recent: VecDeque::new(),
            pending: None,
        };
        watch.tick(&mut state);
        assert!(state.verification.history.is_empty());
        assert!(state.verification.current.is_none());
        assert!(state.verification.running_since.is_some());
    }

    #[test]
    fn watch_suppresses_superseded_results_and_reruns_identical_inputs_on_request() {
        use nit_core::{Buffer, VerificationVerdict};
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let path = root.join("check.rs");
        let mut state = AppState::new(
            root,
            Buffer::empty("editor", None),
            Buffer::empty("notes", None),
        );
        std::fs::write(&path, "fn f(x:i32) { if x < 1 && x > 2 {} }").unwrap();
        let mut watch = SourceWatch::start(&mut state);
        std::fs::write(&path, "fn f(x:i32) { if x > 1 && x < 3 {} }").unwrap();
        watch.changed(&mut state, &path);
        let wait = |watch: &mut SourceWatch, state: &mut AppState, count| {
            let start = Instant::now();
            while state.verification.history.len() < count {
                watch.tick(state);
                assert!(start.elapsed() < Duration::from_secs(5));
                std::thread::sleep(Duration::from_millis(4));
            }
        };
        wait(&mut watch, &mut state, 1);
        assert_eq!(
            state.verification.history[0].verdict,
            VerificationVerdict::Verified
        );
        state.verification.requested = true;
        watch.tick(&mut state);
        assert!(state.verification.current.is_none());
        wait(&mut watch, &mut state, 2);
        assert_eq!(state.verification.current, Some(2));
        assert_eq!(
            state.verification.history[0].inputs,
            state.verification.history[1].inputs
        );
    }

    #[test]
    fn no_profile_runs_a_bounded_syntax_sample_without_claiming_a_proof() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        for (name, text) in [
            ("good.rs", "fn parse() {}"),
            ("broken.rs", "fn parse({"),
            ("skip.generated.rs", "fn generated() {}"),
        ] {
            std::fs::write(root.join(name), text).unwrap();
        }
        let result = check(&root, crate::file_watcher::startup_files(&root, Vec::new()));
        assert!(
            result.label.contains("1 parsed · 1 errors · 1 skipped") && result.record.is_none(),
            "{}",
            result.label
        );
        let many = check(&root, std::iter::repeat(root.join("good.rs")));
        assert!(many.label.contains("32 parsed"));
    }
}
