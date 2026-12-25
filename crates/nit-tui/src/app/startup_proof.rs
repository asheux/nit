//! Read-only, independent of swarm gating and repair. Keep only the latest
//! status so a slow frame cannot replay a queue of superseded verdicts.
use std::collections::{BTreeMap, VecDeque};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::thread::{Builder, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use crossbeam_channel::{bounded, RecvTimeoutError, Sender};
use nit_core::{verification::HISTORY_LIMIT, AppState, VerificationRecord};
use nit_verify::{Plan, Report, Verdict};

const POLL: Duration = Duration::from_millis(300);
const AUDIT: Duration = Duration::from_secs(5);

pub(super) struct StartupProof {
    status: Arc<Mutex<Mailbox>>,
    command: Sender<Command>,
    worker: Option<JoinHandle<()>>,
}

enum Command {
    Verify,
    Stop,
}

// Only the latest update may supply the current verdict. Keep earlier
// accepted reports for history if a frame spans more than one check.
#[derive(Default)]
struct Mailbox {
    latest: Option<Update>,
    history: VecDeque<VerificationRecord>,
}

impl Mailbox {
    fn publish(&mut self, update: Update) {
        if let Some(record) = self.latest.replace(update).and_then(|old| old.record) {
            if self.history.len() == HISTORY_LIMIT {
                self.history.pop_front();
            }
            self.history.push_back(record);
        }
    }

    fn apply(self, state: &mut AppState) -> Option<String> {
        let latest = self.latest?;
        for record in self.history {
            state.verification.push(record);
        }
        Some(latest.apply(state))
    }
}

struct Update {
    label: String,
    running_since: Option<Instant>,
    record: Option<VerificationRecord>,
}

impl Update {
    fn running(name: &str) -> Self {
        Self {
            label: format!("Proof running · {name}"),
            running_since: Some(Instant::now()),
            record: None,
        }
    }

    fn failed(label: String) -> Self {
        Self {
            label,
            running_since: None,
            record: None,
        }
    }

    fn apply(self, state: &mut AppState) -> String {
        state.verification.running_since = self.running_since;
        state.verification.current = None;
        if let Some(record) = self.record {
            state.verification.push(record);
        }
        if state.verification.builtin {
            self.label.replace("swarm_size.rs", "swarm size")
        } else {
            self.label
        }
    }
}

impl StartupProof {
    pub(super) fn start(state: &mut AppState, plan: Plan) -> Self {
        state.verification.harness = Some(plan.harness().to_owned());
        state.verification.checker = if plan.harness().ends_with(".rs") {
            "Kani"
        } else {
            "CBMC"
        }
        .into();
        state.verification.unwind = plan.unwind();
        state.verification.timeout_secs = plan.timeout_secs();
        state.verification.inputs = plan.sources().map(str::to_owned).collect();
        state.verification_status = Some(Update::running(plan.harness()).apply(state));
        let status = Arc::new(Mutex::new(Mailbox::default()));
        let output = Arc::clone(&status);
        let (command, rx) = bounded(1);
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
                            output.lock().unwrap().publish(Update::running(name));
                            drop(active.take());
                        }
                        Action::Start => {
                            active = Check::start(plan.clone());
                            output.lock().unwrap().publish(if active.is_some() {
                                Update::running(name)
                            } else {
                                Update::failed(format!(
                                    "Proof inconclusive · {name} · cannot start worker"
                                ))
                            });
                        }
                        Action::Invalid => {
                            output.lock().unwrap().publish(Update::failed(format!(
                                "Proof inconclusive · {name} · check pinned harness and sources"
                            )));
                            drop(active.take());
                        }
                        Action::Finish => {
                            let check = active.take().unwrap();
                            let update = match check.finish() {
                                Some((report, elapsed)) => watch.result(&plan, report, elapsed),
                                None => Update::failed(format!(
                                    "Proof inconclusive · {name} · worker failed"
                                )),
                            };
                            output.lock().unwrap().publish(update);
                        }
                    }
                    match rx.recv_timeout(POLL) {
                        Ok(Command::Stop) | Err(RecvTimeoutError::Disconnected) => break,
                        // Re-enter the full snapshot and pin checks, even when
                        // the files have not changed. Never overlap workers.
                        Ok(Command::Verify) if active.is_none() => watch = Watch::default(),
                        _ => {}
                    }
                }
            })
            .ok();
        if worker.is_none() {
            state.verification_status = Some(
                Update::failed("Proof inconclusive · cannot start watcher".into()).apply(state),
            );
        }
        Self {
            status,
            command,
            worker,
        }
    }

    pub(super) fn tick(&mut self, state: &mut AppState) -> Option<String> {
        let updates = std::mem::take(&mut *self.status.try_lock().ok()?);
        let label = updates.apply(state);
        if std::mem::take(&mut state.verification.requested)
            && state.verification.running_since.is_none()
        {
            let name = state.verification.harness.as_deref()?;
            let update = if self.command.try_send(Command::Verify).is_ok() {
                Update::running(name)
            } else {
                Update::failed("Proof inconclusive · checker unavailable".into())
            };
            return Some(update.apply(state));
        }
        label
    }
}

impl Drop for StartupProof {
    fn drop(&mut self) {
        let _ = self.command.send(Command::Stop);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

struct Check {
    cancel: Arc<AtomicBool>,
    worker: Option<JoinHandle<(Report, Duration)>>,
}

impl Check {
    fn start(plan: Plan) -> Option<Self> {
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&cancel);
        let worker = Builder::new()
            .name("nit-startup-proof".into())
            .spawn(move || {
                let started = Instant::now();
                (plan.verify(&stop), started.elapsed())
            })
            .ok()?;
        Some(Self {
            cancel,
            worker: Some(worker),
        })
    }

    fn finish(mut self) -> Option<(Report, Duration)> {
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

    fn result(&mut self, plan: &Plan, report: Report, elapsed: Duration) -> Update {
        let name = plan.harness();
        // poll always took a fresh, pinned snapshot on completion. Compare
        // against the exact bytes the checker saw, including for A→B→A edits.
        if (report.verdict != Verdict::Inconclusive || !report.inputs_blake3.is_empty())
            && Some(&report.inputs_blake3) != self.inputs.as_ref()
        {
            self.pending = true;
            return Update::running(name);
        }
        let label = match report.verdict {
            Verdict::Verified => format!("Proof verified on disk · {name}"),
            Verdict::Counterexample => format!("Proof failed on disk · {name}"),
            Verdict::Inconclusive => {
                // Checker diagnostics can include file contents, paths and witnesses.
                let reason = match report.reason.as_str() {
                    s if s.starts_with("could not start cbmc from PATH") => {
                        "CBMC unavailable on PATH"
                    }
                    s if s.starts_with("Kani 0.69.0 bundle unavailable") => {
                        "Kani bundle unavailable"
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
        };
        Update {
            label,
            running_since: None,
            record: Some(crate::verification::summarize(
                &report,
                None,
                elapsed,
                plan.timeout_secs(),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nit_core::{Buffer, VerificationVerdict};

    fn state() -> AppState {
        AppState::new(
            ".".into(),
            Buffer::from_str("editor", "", None),
            Buffer::from_str("notes", "", None),
        )
    }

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
        let update = watch.result(&plan, stale, POLL);
        assert_eq!(update.label, "Proof running · proof.c");
        assert!(update.running_since.is_some());
        assert!(update.record.is_none());
        assert_eq!(watch.poll(&plan, false, now), Action::Start);
        assert_eq!(watch.poll(&plan, true, now), Action::Finish);
        assert_eq!(
            watch.result(&plan, report(&plan), POLL).label,
            "Proof verified on disk · proof.c"
        );
        assert_eq!(watch.poll(&plan, false, now + AUDIT), Action::Idle);
    }

    #[test]
    fn startup_sets_plan_details_before_checking_the_inputs() {
        let (dir, plan) = fixture();
        std::fs::remove_file(dir.path().join("proof.c")).unwrap();
        let mut state = state();
        let _proof = StartupProof::start(&mut state, plan);
        assert_eq!(state.verification.harness.as_deref(), Some("proof.c"));
        assert_eq!(state.verification.inputs, ["src.c"]);
        assert_eq!(state.verification.checker, "CBMC");
        assert_eq!(state.verification.unwind, 4);
        assert_eq!(state.verification.timeout_secs, 10);
        assert!(state.verification.running_since.is_some());
        assert!(state.verification.current.is_none());
    }

    #[test]
    fn slow_frame_retains_history_but_only_latest_valid_result_is_current() {
        let (_dir, plan) = fixture();
        let mut state = state();
        let mut watch = Watch::default();
        watch.poll(&plan, false, Instant::now());
        let name = plan.harness();
        let mut events = Mailbox::default();
        events.publish(watch.result(&plan, report(&plan), POLL));
        events.publish(Update::running(name));
        assert_eq!(
            events.apply(&mut state).as_deref(),
            Some("Proof running · proof.c")
        );
        assert_eq!(state.verification.history.len(), 1);
        assert!(state.verification.current.is_none());
        assert!(state.verification.running_since.is_some());

        let mut events = Mailbox::default();
        events.publish(watch.result(&plan, report(&plan), POLL));
        events.publish(watch.result(&plan, report(&plan), POLL));
        events.apply(&mut state).unwrap();
        assert_eq!(state.verification.history.len(), 3);
        let latest = &state.verification.history[0];
        assert_eq!(latest.verdict, VerificationVerdict::Verified);
        assert_eq!(latest.timeout_secs, plan.timeout_secs());
        assert_eq!(latest.elapsed_ms, POLL.as_millis() as u64);
        let id = nit_verify::certificate::inspect(latest.certificate.as_deref().unwrap()).unwrap();
        assert_eq!(latest.digest.as_deref(), Some(id.as_str()));
        assert!(latest.mission.is_none());
        assert_eq!(state.verification.current, Some(latest.id));
        assert!(state.verification.running_since.is_none());

        Update::failed("invalid".into()).apply(&mut state);
        assert!(state.verification.current.is_none());
        assert!(state.verification.running_since.is_none());
        assert_eq!(state.verification.history.len(), 3);

        let mut events = Mailbox::default();
        for i in 0..HISTORY_LIMIT + 2 {
            events.publish(watch.result(&plan, report(&plan), Duration::from_secs(i as u64)));
        }
        events.publish(Update::running(name));
        assert_eq!(events.history.len(), HISTORY_LIMIT);
        assert_eq!(events.history.front().unwrap().elapsed_ms, 2000);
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
        let update = watch.result(&plan, failure, POLL);
        assert_eq!(update.label, "Proof failed on disk · proof.c");
        assert_eq!(
            update.record.unwrap().verdict,
            VerificationVerdict::Counterexample
        );
        let mut error = report(&plan);
        error.verdict = Verdict::Inconclusive;
        error
            .reason
            .insert_str(0, "could not start cbmc from PATH: ");
        let update = watch.result(&plan, error, POLL);
        assert_eq!(
            update.label,
            "Proof inconclusive · proof.c · CBMC unavailable on PATH"
        );
        assert_eq!(
            update.record.unwrap().verdict,
            VerificationVerdict::Inconclusive
        );
    }
}
