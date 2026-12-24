//! Read-only, independent of swarm gating and repair. Keep only the latest
//! status so a slow frame cannot replay a queue of superseded verdicts.
use std::collections::BTreeMap;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::thread::{Builder, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use crossbeam_channel::{bounded, RecvTimeoutError, Sender};
use nit_verify::{Plan, Report, Verdict};

const POLL: Duration = Duration::from_millis(300);
const AUDIT: Duration = Duration::from_secs(5);

pub(super) struct StartupProof {
    status: Arc<Mutex<String>>,
    shown: String,
    stop: Sender<()>,
    worker: Option<JoinHandle<()>>,
}

impl StartupProof {
    pub(super) fn start(plan: Plan) -> Self {
        let status = Arc::new(Mutex::new(format!("Proof running · {}", plan.harness())));
        let output = Arc::clone(&status);
        let (stop, rx) = bounded(1);
        let worker = Builder::new()
            .name("nit-proof-watch".into())
            .spawn(move || {
                let mut watch = Watch::default();
                let mut active: Option<Check> = None;
                loop {
                    let finished = active
                        .as_ref()
                        .is_some_and(|c| c.worker.as_ref().is_some_and(JoinHandle::is_finished));
                    let action = watch.poll(&plan, finished, Instant::now());
                    let name = plan.harness();
                    match action {
                        Action::Idle => {}
                        Action::Changed => {
                            *output.lock().unwrap() = format!("Proof running · {name}");
                            drop(active.take());
                        }
                        Action::Start => {
                            active = Check::start(plan.clone());
                            if active.is_none() {
                                *output.lock().unwrap() =
                                    format!("Proof inconclusive · {name} · cannot start worker");
                            }
                        }
                        Action::Invalid => {
                            *output.lock().unwrap() = format!(
                                "Proof inconclusive · {name} · check pinned harness and sources"
                            );
                            drop(active.take());
                        }
                        Action::Finish => {
                            let check = active.take().unwrap();
                            let message = match check.finish() {
                                Some(report) => watch.result(name, report),
                                None => format!("Proof inconclusive · {name} · worker failed"),
                            };
                            *output.lock().unwrap() = message;
                        }
                    }
                    if rx.recv_timeout(POLL) != Err(RecvTimeoutError::Timeout) {
                        break;
                    }
                }
            })
            .ok();
        if worker.is_none() {
            *status.lock().unwrap() = "Proof inconclusive · cannot start watcher".into();
        }
        Self {
            status,
            shown: String::new(),
            stop,
            worker,
        }
    }

    pub(super) fn tick(&mut self) -> Option<String> {
        let status = self.status.try_lock().ok()?;
        if *status == self.shown {
            return None;
        }
        self.shown.clone_from(&status);
        Some(self.shown.clone())
    }
}

impl Drop for StartupProof {
    fn drop(&mut self) {
        let _ = self.stop.try_send(());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

struct Check {
    cancel: Arc<AtomicBool>,
    worker: Option<JoinHandle<Report>>,
}

impl Check {
    fn start(plan: Plan) -> Option<Self> {
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&cancel);
        let worker = Builder::new()
            .name("nit-startup-proof".into())
            .spawn(move || plan.verify(&stop))
            .ok()?;
        Some(Self {
            cancel,
            worker: Some(worker),
        })
    }

    fn finish(mut self) -> Option<Report> {
        self.worker.take()?.join().ok()
    }
}

impl Drop for Check {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            self.cancel.store(true, Ordering::Release);
            let _ = worker.join();
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Action {
    Idle,
    Changed,
    Start,
    Invalid,
    Finish,
}

#[derive(Default)]
struct Watch {
    stamps: Vec<Option<(u64, SystemTime)>>,
    inputs: Option<BTreeMap<String, String>>,
    audited: Option<Instant>,
    pending: bool,
}

impl Watch {
    fn poll(&mut self, plan: &Plan, finished: bool, now: Instant) -> Action {
        let stamps = plan
            .input_paths()
            .map(|path| {
                let meta = path.symlink_metadata().ok()?;
                Some((meta.len(), meta.modified().ok()?))
            })
            .collect::<Vec<_>>();
        let first = self.audited.is_none();
        // Rehash periodically even if metadata is unchanged. This catches
        // preserved timestamps and redirected parents of canonical paths.
        if !finished
            && !self.pending
            && stamps == self.stamps
            && self.audited.is_some_and(|t| now.duration_since(t) < AUDIT)
        {
            return Action::Idle;
        }
        self.audited = Some(now);
        self.stamps = stamps;
        let inputs = plan.input_fingerprint().ok();
        if first || inputs != self.inputs {
            self.inputs = inputs;
            self.pending = !first && self.inputs.is_some();
            if self.inputs.is_none() {
                return Action::Invalid;
            }
            if !first {
                return Action::Changed;
            }
            return Action::Start;
        }
        if std::mem::take(&mut self.pending) {
            return Action::Start;
        }
        if finished {
            return Action::Finish;
        }
        Action::Idle
    }

    fn result(&mut self, name: &str, report: Report) -> String {
        // poll always took a fresh, pinned snapshot on completion. Compare
        // against the exact bytes the checker saw, including for A→B→A edits.
        if (report.verdict != Verdict::Inconclusive || !report.inputs_blake3.is_empty())
            && Some(&report.inputs_blake3) != self.inputs.as_ref()
        {
            self.pending = true;
            return format!("Proof running · {name}");
        }
        match report.verdict {
            Verdict::Verified => format!("Proof verified on disk · {name}"),
            Verdict::Counterexample => format!("Proof failed on disk · {name}"),
            Verdict::Inconclusive => {
                // Checker diagnostics can include file contents, paths and witnesses.
                let reason = match report.reason.as_str() {
                    s if s.starts_with("could not start cbmc from PATH") => {
                        "CBMC unavailable on PATH"
                    }
                    s if s.starts_with("could not start kani from PATH") => {
                        "Kani unavailable on PATH"
                    }
                    "verification timed out" => "checker timed out",
                    "insufficient loop or recursion bound" => "increase unwind bound",
                    "no explicit assertions in the harness" => "missing assertions",
                    "unreachable assertion" => "unreachable assertion",
                    _ => "check harness and checker diagnostics",
                };
                format!("Proof inconclusive · {name} · {reason}")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, Plan) {
        let dir = tempfile::tempdir().unwrap();
        let harness = dir.path().join("proof.c");
        let src = dir.path().join("src.c");
        std::fs::write(&harness, "reviewed").unwrap();
        std::fs::write(&src, "A").unwrap();
        let plan = Plan::new(&harness, &[src], 4, 10).unwrap();
        (dir, plan)
    }

    fn report(plan: &Plan) -> Report {
        Report {
            verdict: Verdict::Verified,
            checker: "CBMC".into(),
            harness: plan.harness().into(),
            unwind: 4,
            inputs_blake3: plan.input_fingerprint().unwrap(),
            checks: vec![],
            reason: "secret\n\x1b[1m".into(),
        }
    }

    #[test]
    fn starts_once_coalesces_edits_and_rejects_superseded_results() {
        let (dir, plan) = fixture();
        let mut watch = Watch::default();
        let now = Instant::now();
        assert_eq!(watch.poll(&plan, false, now), Action::Start);
        let stale = report(&plan);
        std::fs::write(dir.path().join("other.c"), "unrelated").unwrap();
        assert_eq!(watch.poll(&plan, false, now), Action::Idle);
        std::fs::write(dir.path().join("src.c"), "BB").unwrap();
        assert_eq!(watch.poll(&plan, true, now), Action::Changed);
        std::fs::write(dir.path().join("src.c"), "CCC").unwrap();
        assert_eq!(watch.poll(&plan, false, now), Action::Changed);
        assert_eq!(watch.poll(&plan, false, now), Action::Start);
        assert_eq!(watch.poll(&plan, true, now), Action::Finish);
        assert_eq!(
            watch.result(plan.harness(), stale),
            "Proof running · proof.c"
        );
        assert_eq!(watch.poll(&plan, false, now), Action::Start);
        assert_eq!(watch.poll(&plan, true, now), Action::Finish);
        assert_eq!(
            watch.result(plan.harness(), report(&plan)),
            "Proof verified on disk · proof.c"
        );
        assert_eq!(watch.poll(&plan, false, now + AUDIT), Action::Idle);
    }

    #[test]
    fn invalid_harness_clears_verdict_until_restored() {
        let (dir, plan) = fixture();
        let mut watch = Watch::default();
        let now = Instant::now();
        assert_eq!(watch.poll(&plan, false, now), Action::Start);
        std::fs::write(dir.path().join("proof.c"), "different").unwrap();
        assert_eq!(watch.poll(&plan, true, now), Action::Invalid);
        assert_eq!(watch.poll(&plan, false, now + AUDIT), Action::Idle);
        std::fs::write(dir.path().join("proof.c"), "reviewed").unwrap();
        assert_eq!(watch.poll(&plan, false, now + AUDIT), Action::Changed);
        assert_eq!(watch.poll(&plan, false, now + AUDIT), Action::Start);
    }

    #[test]
    fn shows_failure_and_checker_errors_without_diagnostics() {
        let (_dir, plan) = fixture();
        let mut watch = Watch::default();
        watch.poll(&plan, false, Instant::now());
        let mut failure = report(&plan);
        failure.verdict = Verdict::Counterexample;
        assert_eq!(
            watch.result(plan.harness(), failure),
            "Proof failed on disk · proof.c"
        );
        let mut error = report(&plan);
        error.verdict = Verdict::Inconclusive;
        error
            .reason
            .insert_str(0, "could not start cbmc from PATH: ");
        assert_eq!(
            watch.result(plan.harness(), error),
            "Proof inconclusive · proof.c · CBMC unavailable on PATH"
        );
    }
}
