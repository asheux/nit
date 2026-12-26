//! Read-only, independent of swarm gating and repair. Keep only the latest
//! status so a slow frame cannot replay a queue of superseded verdicts.
use std::collections::{BTreeMap, VecDeque};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::thread::{Builder, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use crossbeam_channel::{bounded, Sender, TrySendError};
use nit_core::verification::ProofObservation;
use nit_core::{verification::HISTORY_LIMIT, AppState, VerificationRecord};
use nit_verify::{Plan, Report, Verdict};

const POLL: Duration = Duration::from_millis(300);
const AUDIT: Duration = Duration::from_secs(5);

/// Session proofs monitor saved files only. This never changes a required
/// swarm gate or remembers a plan for the next session.
fn session_plan(
    state: &AppState,
    request: &nit_core::verification::ProofRequest,
) -> Result<Plan, String> {
    if !state.verification.enabled
        || state.verification.harness.is_some()
        || request.sources.is_empty()
    {
        return Err("expected confirmation and an unoccupied proof slot".into());
    }
    let root = &state.workspace_root;
    let sources: Vec<_> = request.sources.iter().map(|p| root.join(p)).collect();
    let harness = root.join(&request.harness);
    // Reject links before reading any file contents, including links in
    // intermediate directories. The plan also revalidates on each check.
    let canonical = root.canonicalize().map_err(|_| "workspace unavailable")?;
    for name in std::iter::once(&request.harness).chain(&request.sources) {
        let direct = canonical.join(name);
        if !direct.starts_with(&canonical) || direct.canonicalize().as_ref().ok() != Some(&direct) {
            return Err("expected direct files in the workspace".into());
        }
    }
    let plan = Plan::new(&harness, &sources, 16, 60).map_err(|err| err.to_string())?;
    if !plan.direct_inputs_within(&canonical) {
        return Err("proof inputs must be inside the workspace".into());
    }
    if request.confirmed {
        let now = plan.input_fingerprint().map_err(|err| err.to_string())?;
        if request.snapshot.as_ref() != Some(&now) {
            return Err("inputs changed during review · run :prove again".into());
        }
    }
    Ok(plan)
}

// Hash the reviewed inputs once, then compare a fresh snapshot on confirmation.
// No file I/O is done by the renderer or while waiting for a decision.
pub(super) fn review_session(
    state: &mut AppState,
    worker: &mut Option<StartupProof>,
    enroll: impl FnOnce(&Plan),
) -> bool {
    let Some(mut request) = state
        .verification
        .session_request
        .take_if(|r| r.confirmed || r.snapshot.is_none())
    else {
        return false;
    };
    let prepared = session_plan(state, &request).and_then(|plan| {
        if !request.confirmed {
            request.snapshot = Some(plan.input_fingerprint().map_err(|e| e.to_string())?);
        }
        Ok(plan)
    });
    match prepared {
        Err(error) => state.status = Some(format!("Proof unavailable · {error}")),
        Ok(_) if !request.confirmed => state.verification.session_request = Some(request),
        Ok(_) if worker.is_some() => state.status = Some("Already watching a proof".into()),
        Ok(plan) => {
            enroll(&plan);
            state.verification.agent_only = false;
            state.verification.request_live();
            *worker = Some(StartupProof::start(state, plan));
            state.status = Some("Session proof enabled · matching edits will rerun it".into());
        }
    }
    true
}

pub(super) struct StartupProof {
    status: Arc<Mutex<Mailbox>>,
    command: Sender<Command>,
    observations: Sender<Vec<ProofObservation>>,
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

#[derive(Default)]
struct Update {
    label: String,
    waiting: bool,
    observed: Option<bool>,
    running_since: Option<Instant>,
    record: Option<VerificationRecord>,
}

impl Update {
    fn ready(name: &str) -> Self {
        Self {
            label: format!("Proof ready · {name}"),
            waiting: true,
            ..Self::default()
        }
    }

    fn running(name: &str) -> Self {
        Self {
            label: format!("Proof running · {name}"),
            running_since: Some(Instant::now()),
            ..Self::default()
        }
    }

    fn failed(label: String) -> Self {
        Self {
            label,
            ..Self::default()
        }
    }

    fn apply(self, state: &mut AppState) -> String {
        if self.observed.is_some() {
            state.verification.agent_only = false;
        }
        state.verification.observed_change = self.observed.unwrap_or_default();
        state.verification.proof_waiting = self.waiting;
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
        state.verification.watched_paths = plan.input_paths().map(ToOwned::to_owned).collect();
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
        state.verification_status = Some(Update::ready(plan.harness()).apply(state));
        let status = Arc::new(Mutex::new(Mailbox::default()));
        let output = Arc::clone(&status);
        let (command, rx) = bounded(1);
        let (observations, audits) = bounded::<Vec<ProofObservation>>(1);
        let worker = Builder::new()
            .name("nit-proof-watch".into())
            .spawn(move || {
                let mut watch = Watch::default();
                let mut observed = None;
                let mut active: Option<Check> = None;
                // tick queues requests under this same lock. A newer request
                // can supersede a result even during the final fingerprint.
                let publish = |update| {
                    let mut status = output.lock().unwrap();
                    if rx.is_empty() {
                        status.publish(update);
                    }
                };
                loop {
                    let run = match active.as_ref() {
                        None => Run::Idle,
                        Some(c) if c.worker.as_ref().is_some_and(JoinHandle::is_finished) => {
                            Run::Finished
                        }
                        Some(_) => Run::Active,
                    };
                    let source = watch
                        .expected
                        .as_ref()
                        .map(|observation| observation.changed);
                    let action = watch.poll(&plan, run, Instant::now());
                    if matches!(action, Action::Start | Action::Invalid) {
                        observed = source;
                    }
                    let name = plan.harness();
                    let post = |mut update: Update| {
                        if !update.waiting {
                            update.observed = observed;
                        }
                        publish(update);
                    };
                    match action {
                        Action::Idle => {}
                        Action::Changed => {
                            if !watch.requested {
                                post(Update::ready(name));
                            }
                            drop(active.take());
                        }
                        Action::Start => {
                            active = Check::start(
                                plan.clone(),
                                watch
                                    .inputs
                                    .clone()
                                    .expect("start requires a validated snapshot"),
                            );
                            post(if active.is_some() {
                                Update::running(name)
                            } else {
                                Update::failed(format!(
                                    "Proof inconclusive · {name} · cannot start worker"
                                ))
                            });
                        }
                        Action::Invalid => {
                            post(Update::failed(format!(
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
                            post(update);
                        }
                    }
                    if watch.requested && active.is_none() && rx.is_empty() {
                        continue;
                    }
                    // Sleep until a request when there is no live evidence to
                    // invalidate. In particular startup does no input reads.
                    let poll = if watch.inputs.is_none() {
                        crossbeam_channel::never()
                    } else {
                        crossbeam_channel::after(POLL)
                    };
                    // Keep observations separate so a stale or duplicate snapshot
                    // cannot displace a manual request or suppress a result.
                    crossbeam_channel::select_biased! {
                        recv(rx) -> command => match command {
                            Ok(Command::Stop) | Err(_) => break,
                            Ok(Command::Verify) => {
                                watch.expected = None;
                                watch.requested = true;
                            }
                        },
                        recv(audits) -> observation => {
                            let Ok(batch) = observation else { break };
                            watch.request_observed(&plan, batch);
                        },
                        recv(poll) -> _ => {}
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
            observations,
            worker,
        }
    }

    pub(super) fn tick(&mut self, state: &mut AppState) -> Option<String> {
        let mut status = self.status.try_lock().ok()?;
        let updates = std::mem::take(&mut *status);
        let manual = std::mem::take(&mut state.verification.requested);
        let agent = std::mem::take(&mut state.verification.agent_proof_requested);
        let queued = (manual || agent).then(|| self.command.try_send(Command::Verify));
        drop(status);
        let pending = &mut state.verification.pending_observations;
        if manual || agent {
            pending.clear();
        } else if !pending.is_empty() {
            match self.observations.try_send(std::mem::take(pending)) {
                Ok(()) => {}
                Err(TrySendError::Full(batch)) => *pending = batch,
                Err(TrySendError::Disconnected(_)) => {
                    state.verification.agent_only = false;
                    return Some(
                        Update::failed("Proof inconclusive · checker unavailable".into())
                            .apply(state),
                    );
                }
            }
        }
        let label = updates.apply(state);
        if let Some(queued) = queued {
            let name = state.verification.harness.as_deref()?;
            let update = match queued {
                // The one-slot queue already contains the same request.
                Ok(()) | Err(TrySendError::Full(_)) => Update::running(name),
                Err(TrySendError::Disconnected(_)) => {
                    Update::failed("Proof inconclusive · checker unavailable".into())
                }
            };
            return Some(update.apply(state));
        }
        label
    }
}

impl Drop for StartupProof {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            let _ = self.command.send(Command::Stop);
            let _ = worker.join();
        }
    }
}

struct Check {
    cancel: Arc<AtomicBool>,
    worker: Option<JoinHandle<(Report, Duration)>>,
}

impl Check {
    fn start(plan: Plan, expected: BTreeMap<String, String>) -> Option<Self> {
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&cancel);
        let worker = Builder::new()
            .name("nit-startup-proof".into())
            .spawn(move || {
                let started = Instant::now();
                (plan.verify_snapshot(&stop, &expected), started.elapsed())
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
enum Run {
    Idle,
    Active,
    Finished,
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
    requested: bool,
    expected: Option<ProofObservation>,
}

impl Watch {
    fn request_observed(&mut self, plan: &Plan, batch: Vec<ProofObservation>) {
        // A manual request already covers the current bytes. A delayed
        // observation must never supersede a valid in-flight result.
        if self.requested && self.expected.is_none() {
            return;
        }
        let current = plan.input_fingerprint().ok();
        if current.is_some() && current == self.inputs {
            return;
        }
        if let Some(observation) = batch.into_iter().find(|entry| entry.after == current) {
            self.expected = Some(observation);
            self.requested = true;
        }
    }

    fn poll(&mut self, plan: &Plan, run: Run, now: Instant) -> Action {
        // One request may wait behind a running check. Discard a superseded
        // result and join the old worker before starting its replacement.
        if run == Run::Finished && self.requested && self.expected.is_none() {
            return Action::Changed;
        }
        let start = run == Run::Idle && std::mem::take(&mut self.requested);
        if !start && self.inputs.is_none() {
            return Action::Idle;
        }
        let stamps = plan
            .input_paths()
            .map(|path| {
                let meta = path.symlink_metadata().ok()?;
                Some((meta.len(), meta.modified().ok()?))
            })
            .collect::<Vec<_>>();
        // Rehash periodically even if metadata is unchanged. This catches
        // preserved timestamps and redirected parents of canonical paths.
        if !start
            && run != Run::Finished
            && self.expected.is_none()
            && stamps == self.stamps
            && self.audited.is_some_and(|t| now.duration_since(t) < AUDIT)
        {
            return Action::Idle;
        }
        self.audited = Some(now);
        self.stamps = stamps;
        let inputs = plan.input_fingerprint().ok();
        // An observed edit can be reverted before this poll. If the
        // current bytes still match the active proof, preserve its verdict
        // and provenance instead of replacing it with a stale request.
        if self.expected.as_ref().is_some_and(|e| e.after != inputs) {
            self.expected = None;
            self.requested = false;
            if start {
                if self.inputs == inputs {
                    return Action::Idle;
                }
                self.inputs = None;
                return if inputs.is_none() {
                    Action::Invalid
                } else {
                    Action::Changed
                };
            }
        }
        if start {
            self.expected = None;
            self.inputs = inputs;
            return if self.inputs.is_some() {
                Action::Start
            } else {
                Action::Invalid
            };
        }
        if inputs != self.inputs {
            // An edit invalidates evidence. Only an explicit or agent request
            // can launch another worker, even if the input is later restored.
            self.inputs = None;
            return Action::Changed;
        }
        if run == Run::Finished {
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
            self.inputs = None;
            return Update::ready(name);
        }
        let record = crate::verification::summarize(&report, None, elapsed, plan.timeout_secs());
        let label = match record.verdict {
            nit_core::VerificationVerdict::Verified => format!("Proof verified on disk · {name}"),
            nit_core::VerificationVerdict::Counterexample => {
                format!("Proof failed on disk · {name}")
            }
            nit_core::VerificationVerdict::Inconclusive => {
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
                    s if s.starts_with("missing function body:") => "missing implementation",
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
            record: Some(record),
            ..Update::default()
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
            checks: vec![nit_verify::Check {
                property: "main.assertion.1".into(),
                description: "range".into(),
                location: "proof.c:5".into(),
                status: "SUCCESS".into(),
                witness: vec![],
                harness_assertion: true,
            }],
            reason: "secret\n\x1b[1m".into(),
        }
    }

    #[test]
    fn session_proof_needs_review_and_never_replaces_a_gate() {
        let (dir, _) = fixture();
        let mut s = state();
        s.workspace_root = dir.path().to_owned();
        s.verification.enabled = true;
        let mut req = nit_core::verification::ProofRequest {
            harness: "proof.c".into(),
            sources: vec!["src.c".into()],
            snapshot: None,
            shown: None,
            confirmed: false,
            scroll: 0,
        };
        let preview = session_plan(&s, &req).unwrap();
        req.confirmed = true;
        assert!(session_plan(&s, &req).is_err());
        req.snapshot = Some(preview.input_fingerprint().unwrap());
        let plan = session_plan(&s, &req).unwrap();
        assert_eq!(plan.sources().collect::<Vec<_>>(), ["src.c"]);
        std::fs::write(dir.path().join("proof.c"), "changed").unwrap();
        assert!(plan.input_fingerprint().is_err());
        assert!(session_plan(&s, &req).is_err());
        std::fs::write(dir.path().join("proof.c"), "reviewed").unwrap();
        assert!(session_plan(&s, &req).is_ok());
        s.verification.harness = Some("required.c".into());
        assert!(session_plan(&s, &req).is_err());
        #[cfg(unix)]
        {
            s.verification.harness = None;
            std::os::unix::fs::symlink(dir.path(), dir.path().join("alias")).unwrap();
            req.sources = vec!["alias/src.c".into()];
            assert!(session_plan(&s, &req).is_err());
        }
    }

    #[test]
    fn incomplete_proofs_never_receive_a_success_mark_or_export() {
        let (_dir, plan) = fixture();
        let mut r = report(&plan);
        let check = |r: &Report| {
            let row = crate::verification::summarize(r, None, POLL, 60);
            assert_eq!(row.verdict, VerificationVerdict::Inconclusive);
            assert!(row.certificate.is_none());
        };
        r.checks[0].harness_assertion = false;
        check(&r);
        r.checks[0].harness_assertion = true;
        r.checks[0].status = "UNKNOWN".into();
        check(&r);
        r.checks.clear();
        check(&r);
        r.checker = "Kani".into();
        check(&r);
        let mut r = report(&plan);
        r.inputs_blake3.clear();
        check(&r);
    }

    #[test]
    fn all_plans_start_ready_without_reading_inputs() {
        for builtin in [false, true] {
            let (dir, plan) = fixture();
            std::fs::remove_file(dir.path().join("proof.c")).unwrap();
            let mut watch = Watch::default();
            assert_eq!(watch.poll(&plan, Run::Idle, Instant::now()), Action::Idle);
            assert!(watch.audited.is_none() && watch.stamps.is_empty());
            let mut state = state();
            state.verification.builtin = builtin;
            let _proof = StartupProof::start(&mut state, plan);
            assert_eq!(state.verification.harness.as_deref(), Some("proof.c"));
            assert_eq!(state.verification.inputs, ["src.c"]);
            assert_eq!(state.verification.checker, "CBMC");
            assert_eq!(state.verification.unwind, 4);
            assert_eq!(state.verification.timeout_secs, 10);
            assert!(state.verification.proof_waiting);
            assert!(state.verification.running_since.is_none());
            assert!(state.verification.current.is_none());
        }
    }

    #[test]
    fn manual_and_agent_requests_share_one_queue_slot() {
        let mut state = state();
        state.verification.builtin = true;
        state.verification.harness = Some("swarm_size.rs".into());
        let (command, rx) = bounded(1);
        let mut proof = StartupProof {
            status: Arc::new(Mutex::new(Mailbox::default())),
            command,
            observations: bounded(1).0,
            worker: None,
        };
        proof
            .status
            .lock()
            .unwrap()
            .publish(Update::ready("swarm_size.rs"));
        assert_eq!(
            proof.tick(&mut state).as_deref(),
            Some("Proof ready · swarm size")
        );
        assert!(state.verification.proof_waiting);
        assert!(rx.is_empty());
        state.verification.requested = true;
        assert_eq!(
            proof.tick(&mut state).as_deref(),
            Some("Proof running · swarm size")
        );
        assert!(!state.verification.proof_waiting);
        assert!(state.verification.running_since.is_some());
        assert!(matches!(rx.try_recv(), Ok(Command::Verify)));
        for _ in 0..2 {
            state.verification.agent_proof_requested = true;
            assert_eq!(
                proof.tick(&mut state).as_deref(),
                Some("Proof running · swarm size")
            );
            assert!(!state.verification.agent_proof_requested);
        }
        assert!(matches!(rx.try_recv(), Ok(Command::Verify)));
        assert!(rx.is_empty());
    }

    #[test]
    fn automatic_checks_are_bound_to_the_observed_terminal_snapshot() {
        let (dir, plan) = fixture();
        let input = dir.path().join("src.c");
        let now = Instant::now();
        let mut watch = Watch::default();
        let snapshot = ProofObservation {
            after: Some(plan.input_fingerprint().unwrap()),
            changed: true,
        };
        watch.request_observed(&plan, vec![snapshot.clone()]);
        assert!(watch.requested);
        std::fs::write(&input, "idle save").unwrap();
        assert_eq!(watch.poll(&plan, Run::Idle, now), Action::Changed);
        assert_eq!(watch.poll(&plan, Run::Idle, now), Action::Idle);
        let saved = ProofObservation {
            after: plan.input_fingerprint().ok(),
            changed: true,
        };
        // An older snapshot from another provider is drained last.
        watch.request_observed(&plan, vec![saved.clone(), snapshot.clone()]);
        assert_eq!(watch.poll(&plan, Run::Idle, now), Action::Start);
        watch.request_observed(&plan, vec![saved]);
        watch.request_observed(&plan, vec![snapshot]);
        assert!(!watch.requested);
        assert_eq!(watch.poll(&plan, Run::Finished, now), Action::Finish);
        std::fs::remove_file(input).unwrap();
        let missing = ProofObservation {
            after: None,
            changed: false,
        };
        watch.request_observed(&plan, vec![missing]);
        assert!(watch.requested);
        assert_eq!(watch.poll(&plan, Run::Active, now), Action::Changed);
        assert_eq!(watch.poll(&plan, Run::Idle, now), Action::Invalid);
        assert!(!watch.requested);
    }

    #[test]
    fn reverted_automatic_requests_keep_matching_manual_evidence() {
        let (dir, plan) = fixture();
        let input = dir.path().join("src.c");
        let now = Instant::now();
        let mut watch = Watch {
            requested: true,
            ..Watch::default()
        };
        assert_eq!(watch.poll(&plan, Run::Idle, now), Action::Start);
        for (run, outcome) in [
            (Run::Active, Action::Idle),
            (Run::Finished, Action::Finish),
            (Run::Idle, Action::Idle),
        ] {
            std::fs::write(&input, "B").unwrap();
            let edit = ProofObservation {
                after: plan.input_fingerprint().ok(),
                changed: true,
            };
            watch.request_observed(&plan, vec![edit]);
            assert!(watch.requested);
            std::fs::write(&input, "A").unwrap();
            assert_eq!(watch.poll(&plan, run, now), outcome);
            assert!(!watch.requested);
            assert!(watch.expected.is_none());
            assert_eq!(watch.inputs, plan.input_fingerprint().ok());
        }
    }

    #[test]
    fn active_check_coalesces_requests_and_revalidates_before_restart() {
        let (_dir, plan) = fixture();
        let now = Instant::now();
        let mut watch = Watch {
            requested: true,
            ..Watch::default()
        };
        assert_eq!(watch.poll(&plan, Run::Idle, now), Action::Start);
        for _ in 0..2 {
            watch.requested = true;
            assert_eq!(watch.poll(&plan, Run::Active, now), Action::Idle);
        }
        assert_eq!(watch.poll(&plan, Run::Finished, now), Action::Changed);
        assert_eq!(watch.poll(&plan, Run::Idle, now), Action::Start);
        assert_eq!(watch.poll(&plan, Run::Finished, now), Action::Finish);
        assert_eq!(watch.poll(&plan, Run::Idle, now + AUDIT), Action::Idle);
    }

    #[test]
    fn edits_invalidate_active_and_completed_checks_without_restarting() {
        let (dir, plan) = fixture();
        let mut watch = Watch {
            requested: true,
            ..Watch::default()
        };
        let now = Instant::now();
        assert_eq!(watch.poll(&plan, Run::Idle, now), Action::Start);
        let stale = report(&plan);
        std::fs::write(dir.path().join("src.c"), "BB").unwrap();
        assert_eq!(watch.poll(&plan, Run::Active, now), Action::Changed);
        assert_eq!(watch.poll(&plan, Run::Idle, now + AUDIT), Action::Idle);
        watch.requested = true;
        assert_eq!(watch.poll(&plan, Run::Idle, now), Action::Start);
        assert_eq!(watch.poll(&plan, Run::Finished, now), Action::Finish);
        let update = watch.result(&plan, stale, POLL);
        assert!(update.waiting && update.record.is_none());
        assert_eq!(watch.poll(&plan, Run::Idle, now + AUDIT), Action::Idle);

        watch.requested = true;
        assert_eq!(watch.poll(&plan, Run::Idle, now), Action::Start);
        assert_eq!(watch.poll(&plan, Run::Finished, now), Action::Finish);
        let mut state = state();
        watch.result(&plan, report(&plan), POLL).apply(&mut state);
        assert!(state.verification.current.is_some());
        std::fs::write(dir.path().join("src.c"), "CCC").unwrap();
        assert_eq!(watch.poll(&plan, Run::Idle, now), Action::Changed);
        Update::ready(plan.harness()).apply(&mut state);
        assert!(state.verification.current.is_none());
        assert!(state.verification.proof_waiting);
        assert_eq!(watch.poll(&plan, Run::Idle, now + AUDIT), Action::Idle);
    }

    #[test]
    fn slow_frame_retains_history_but_only_latest_valid_result_is_current() {
        let (_dir, plan) = fixture();
        let mut state = state();
        let mut watch = Watch {
            requested: true,
            ..Watch::default()
        };
        watch.poll(&plan, Run::Idle, Instant::now());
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
    fn bad_pins_prevent_runs_and_restoring_them_does_not_trigger_one() {
        let (dir, plan) = fixture();
        let mut watch = Watch {
            requested: true,
            ..Watch::default()
        };
        let now = Instant::now();
        assert_eq!(watch.poll(&plan, Run::Idle, now), Action::Start);
        std::fs::write(dir.path().join("proof.c"), "different").unwrap();
        assert_eq!(watch.poll(&plan, Run::Finished, now), Action::Changed);
        watch.requested = true;
        assert_eq!(watch.poll(&plan, Run::Idle, now), Action::Invalid);
        std::fs::write(dir.path().join("proof.c"), "reviewed").unwrap();
        assert_eq!(watch.poll(&plan, Run::Idle, now + AUDIT), Action::Idle);
        watch.requested = true;
        assert_eq!(watch.poll(&plan, Run::Idle, now + AUDIT), Action::Start);
    }

    #[test]
    fn shows_failure_and_checker_errors_without_diagnostics() {
        let (_dir, plan) = fixture();
        let mut watch = Watch {
            requested: true,
            ..Watch::default()
        };
        watch.poll(&plan, Run::Idle, Instant::now());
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
