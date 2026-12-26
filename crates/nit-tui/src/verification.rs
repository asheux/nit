//! Bounded session summaries. Raw evidence is exported only on a user action.
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use nit_core::{AppState, PropertyEvidence, VerificationRecord, VerificationVerdict};
use nit_verify::{Report, Verdict};

pub(crate) fn record(
    state: &mut AppState,
    report: &Report,
    mission: Option<&str>,
    elapsed: Duration,
    timeout_secs: u64,
) {
    state
        .verification
        .push(summarize(report, mission, elapsed, timeout_secs));
}

fn clean(text: &str, limit: usize) -> String {
    let mut chars = text.chars();
    let mut out: String = chars
        .by_ref()
        .take(limit)
        .map(|c| {
            if c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') {
                ' '
            } else {
                c
            }
        })
        .collect();
    if chars.next().is_some() {
        out.push('…');
    }
    out
}

pub(crate) fn summarize(
    report: &Report,
    mission: Option<&str>,
    elapsed: Duration,
    timeout_secs: u64,
) -> VerificationRecord {
    let completed_unix_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let encoded =
        nit_verify::certificate::encode(report, mission, elapsed, completed_unix_ms, timeout_secs);
    let oversized = encoded
        .as_ref()
        .is_err_and(nit_verify::certificate::is_too_large);
    // A successful scan is scoped separately from a checker proof. Never
    // promote an empty or incomplete checker report to a proof in the UI.
    let guard = report.checker == nit_verify::certificate::GUARD_CHECKER;
    let incomplete = report.verdict == Verdict::Verified
        && !guard
        && ((encoded.is_err() && !oversized)
            || report.checks.is_empty()
            || report.checks.iter().any(|c| c.status != "SUCCESS")
            || match report.checker.split_whitespace().next() {
                Some("CBMC") => !report.checks.iter().any(|c| c.harness_assertion),
                // Kani exports one successful row per proof function.
                Some("Kani") => false,
                _ => true,
            });
    let (digest, certificate) = match encoded {
        Ok((id, bytes)) if !incomplete => (Some(id), Some(bytes.into())),
        _ => (None, None),
    };
    // Put failing obligations first, then the harness contract, then the
    // remaining checks. Preserve original checker order inside each group.
    let priority = |c: &nit_verify::Check| {
        if !matches!(c.status.as_str(), "SUCCESS" | "SATISFIED") {
            0
        } else if c.harness_assertion {
            1
        } else {
            2
        }
    };
    let properties = (0..=2)
        .flat_map(|rank| report.checks.iter().filter(move |c| priority(c) == rank))
        .take(if guard { 512 } else { 64 })
        .map(|c| PropertyEvidence {
            property: clean(&c.property, 120),
            description: clean(&c.description, 280),
            location: clean(&c.location, if guard { 288 } else { 180 }),
            status: clean(&c.status, 32),
            witness: c
                .witness
                .iter()
                .take(16)
                .map(|s| clean(s, if guard { 960 } else { 128 }))
                .collect(),
            harness_assertion: c.harness_assertion,
        })
        .collect();
    VerificationRecord {
        id: 0,
        mission: mission.map(|s| clean(s, 100)),
        digest,
        certificate,
        completed_unix_ms,
        verdict: match report.verdict {
            Verdict::Verified if incomplete => VerificationVerdict::Inconclusive,
            Verdict::Verified => VerificationVerdict::Verified,
            Verdict::Counterexample => VerificationVerdict::Counterexample,
            Verdict::Inconclusive => VerificationVerdict::Inconclusive,
        },
        checker: clean(&report.checker, 128),
        harness: clean(&report.harness, 256),
        unwind: report.unwind,
        timeout_secs,
        elapsed_ms: elapsed.as_millis() as u64,
        inputs: report
            .inputs_blake3
            .iter()
            .map(|(name, hash)| (clean(name, 256), clean(hash, 64)))
            .collect(),
        reason: if incomplete {
            "Incomplete local proof evidence. Review the checker and rerun.".into()
        } else if oversized {
            format!(
                "Certificate exceeds the 1 MiB export limit. {}",
                clean(&report.reason, 800)
            )
        } else {
            clean(&report.reason, 800)
        },
        total_properties: report.checks.len(),
        properties,
    }
}

/// Use a private, non-overwriting file outside the checkout. Never trust a
/// project-owned path to choose where a witness is stored.
pub(crate) fn export(record: &VerificationRecord, root: &Path) -> io::Result<PathBuf> {
    let base = nit_utils::paths::state_dir()
        .or_else(nit_utils::paths::data_dir)
        .ok_or_else(|| io::Error::other("No local state directory"))?;
    export_into(record, root, &base)
}

fn export_into(record: &VerificationRecord, root: &Path, base: &Path) -> io::Result<PathBuf> {
    let (Some(bytes), Some(digest)) = (&record.certificate, &record.digest) else {
        return Err(io::Error::other("Full certificate unavailable"));
    };
    let root = root.canonicalize()?;
    let dir = base.join("certificates");
    if !dir.is_absolute()
        || dir.starts_with(&root)
        || dir
            .ancestors()
            .any(|a| a.canonicalize().is_ok_and(|p| p.starts_with(&root)))
    {
        return Err(io::Error::other("Choose a workspace outside Nit state"));
    }
    std::fs::create_dir_all(&dir)?;
    let dir = dir.canonicalize()?;
    if dir.starts_with(&root) {
        return Err(io::Error::other("Refusing export into workspace"));
    }
    let mut file = tempfile::Builder::new()
        .prefix(&format!(
            "nit-{}-",
            digest.chars().take(12).collect::<String>()
        ))
        .suffix(".json")
        .tempfile_in(dir)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    Ok(file.keep().map_err(|e| e.error)?.1)
}

/// Observe only operator-selected inputs, on the runner thread. Sample
/// both edges *before* forwarding the event. A busy UI must not turn an
/// idle save after completion into an automatic proof request.
#[derive(Clone, Default)]
pub(crate) struct TurnProof(std::sync::Arc<std::sync::OnceLock<TurnWatch>>);

type Fingerprint = std::collections::BTreeMap<String, String>;

struct TurnWatch {
    plan: nit_verify::Plan,
    active: std::sync::Mutex<std::collections::HashMap<String, Option<Fingerprint>>>,
}

impl TurnProof {
    pub(crate) fn enroll(&self, plan: &nit_verify::Plan) {
        self.0.get_or_init(|| TurnWatch {
            plan: plan.clone(),
            active: Default::default(),
        });
    }

    pub(crate) fn events(
        &self,
        tx: std::sync::mpsc::Sender<nit_core::AgentBusEvent>,
    ) -> ProviderEvents {
        ProviderEvents {
            tx,
            proof: self.clone(),
        }
    }
}

#[derive(Clone)]
pub(crate) struct ProviderEvents {
    tx: std::sync::mpsc::Sender<nit_core::AgentBusEvent>,
    proof: TurnProof,
}

// Progress and scheduling helpers only need the underlying sender. Keep
// all active-turn lifecycle events on ProviderEvents::send.
impl std::ops::Deref for ProviderEvents {
    type Target = std::sync::mpsc::Sender<nit_core::AgentBusEvent>;
    fn deref(&self) -> &Self::Target {
        &self.tx
    }
}

impl ProviderEvents {
    pub(crate) fn send(&self, event: nit_core::AgentBusEvent) -> Result<(), ()> {
        if let Some(watch) = self.proof.0.get() {
            if let Some(observation) = watch.observe(&event) {
                self.tx.send(observation).map_err(|_| ())?;
            }
        }
        self.tx.send(event).map_err(|_| ())
    }
}

impl TurnWatch {
    fn observe(&self, event: &nit_core::AgentBusEvent) -> Option<nit_core::AgentBusEvent> {
        use nit_core::AgentBusEvent;
        match event {
            AgentBusEvent::TurnStarted {
                agent_id,
                mission_id,
                ..
            } => {
                self.active.lock().unwrap().remove(agent_id);
                if mission_id.is_none()
                    && crate::shadow::parse_shadow_lane_id(agent_id).is_none()
                    && crate::intake::parse_intake_lane_id(agent_id).is_none()
                {
                    let before = self.plan.input_fingerprint().ok();
                    self.active.lock().unwrap().insert(agent_id.clone(), before);
                }
            }
            AgentBusEvent::TurnCompleted { agent_id, .. }
            | AgentBusEvent::TurnFailed { agent_id, .. } => {
                let before = self.active.lock().unwrap().remove(agent_id)?;
                if matches!(event, AgentBusEvent::TurnFailed { message, .. } if message == nit_core::OPERATOR_CANCEL_TURN_MESSAGE || nit_core::agent_bus::is_runner_internal_cancel(message))
                {
                    return None;
                }
                let after = self.plan.input_fingerprint().ok();
                if after.is_none() || before != after {
                    return Some(AgentBusEvent::ProofObserved {
                        agent_id: agent_id.clone(),
                        observation: nit_core::verification::ProofObservation {
                            changed: before.is_some() && after.is_some(),
                            after,
                        },
                    });
                }
            }
            _ => {}
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nit_core::AgentBusEvent::{self, ProofObserved, TurnCompleted, TurnFailed, TurnStarted};
    use std::sync::mpsc::{channel, Receiver};

    fn proof_events() -> (
        tempfile::TempDir,
        nit_verify::Plan,
        ProviderEvents,
        Receiver<AgentBusEvent>,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let harness = dir.path().join("proof.c");
        let input = dir.path().join("input.c");
        std::fs::write(&harness, "reviewed").unwrap();
        std::fs::write(&input, "A").unwrap();
        let plan = nit_verify::Plan::new(&harness, &[input], 4, 10).unwrap();
        let (tx, rx) = channel();
        let proof = TurnProof::default();
        let events = proof.events(tx);
        // A :prove session enrolls after the runner has started.
        proof.enroll(&plan);
        (dir, plan, events, rx)
    }

    fn start(agent: &str, mission: Option<&str>) -> AgentBusEvent {
        TurnStarted {
            agent_id: agent.into(),
            mission_id: mission.map(str::to_owned),
            resume_thread_id: None,
        }
    }

    fn complete(agent: &str, mission: Option<&str>) -> AgentBusEvent {
        TurnCompleted {
            agent_id: agent.into(),
            mission_id: mission.map(str::to_owned),
            thread_id: None,
            token_count: None,
            message: "done".into(),
        }
    }

    fn fail(agent: &str, message: &str) -> AgentBusEvent {
        TurnFailed {
            agent_id: agent.into(),
            mission_id: None,
            thread_id: None,
            token_count: None,
            message: message.into(),
        }
    }

    #[test]
    fn idle_save_before_ui_drain_cannot_trigger_or_retarget_a_proof() {
        let (dir, plan, events, rx) = proof_events();
        let path = dir.path().join("input.c");
        events.send(start("reader", None)).unwrap();
        events.send(complete("reader", None)).unwrap();
        std::fs::write(&path, "idle").unwrap();
        events.send(start("writer", None)).unwrap();
        std::fs::write(&path, "turn").unwrap();
        let saved = plan.input_fingerprint().unwrap();
        events.send(complete("writer", None)).unwrap();
        std::fs::write(&path, "later").unwrap();

        // Both idle saves happened before the UI received any events.
        let received: Vec<_> = rx.try_iter().collect();
        assert!(matches!(received.as_slice(), [
            TurnStarted { .. }, TurnCompleted { .. },
            TurnStarted { .. }, ProofObserved { agent_id, observation }, TurnCompleted { .. }
        ] if agent_id == "writer" && observation.changed && observation.after.as_ref() == Some(&saved)));
    }

    #[test]
    fn overlapping_turns_consume_only_their_own_baseline_once() {
        let (dir, _, events, rx) = proof_events();
        let other = events.clone();
        events.send(start("first", None)).unwrap();
        std::fs::write(dir.path().join("input.c"), "B").unwrap();
        other.send(start("second", None)).unwrap();
        other.send(complete("second", None)).unwrap();
        events.send(fail("first", "turn limit")).unwrap();
        events.send(complete("first", None)).unwrap();

        let received: Vec<_> = rx.try_iter().collect();
        assert!(matches!(received.as_slice(), [
            TurnStarted { .. }, TurnStarted { .. }, TurnCompleted { .. },
            ProofObserved { agent_id, observation }, TurnFailed { .. }, TurnCompleted { .. }
        ] if agent_id == "first" && observation.changed));
    }

    #[test]
    fn helpers_missions_and_cancelled_turns_forward_without_observations() {
        let (dir, _, events, rx) = proof_events();
        let intake = crate::intake::intake_lane_id("writer", "01");
        let shadow = crate::shadow::shadow_lane_id("writer", "02", "judge");
        for (agent, mission) in [
            (intake.as_str(), None),
            (shadow.as_str(), None),
            ("team", Some("mission")),
        ] {
            events.send(start(agent, mission)).unwrap();
            std::fs::write(dir.path().join("input.c"), agent).unwrap();
            events.send(complete(agent, mission)).unwrap();
            let received: Vec<_> = rx.try_iter().collect();
            assert!(
                matches!(
                    received.as_slice(),
                    [TurnStarted { .. }, TurnCompleted { .. }]
                ),
                "{agent}"
            );
        }

        events.send(start("writer", None)).unwrap();
        std::fs::write(dir.path().join("input.c"), "partial").unwrap();
        events
            .send(fail("writer", nit_core::OPERATOR_CANCEL_TURN_MESSAGE))
            .unwrap();
        events.send(complete("writer", None)).unwrap();
        let received: Vec<_> = rx.try_iter().collect();
        assert!(matches!(
            received.as_slice(),
            [TurnStarted { .. }, TurnFailed { .. }, TurnCompleted { .. }]
        ));
    }

    #[test]
    fn absent_input_is_inconclusive_without_claiming_a_change() {
        let (dir, _, events, rx) = proof_events();
        std::fs::remove_file(dir.path().join("input.c")).unwrap();
        events.send(start("reader", None)).unwrap();
        events.send(complete("reader", None)).unwrap();
        let received: Vec<_> = rx.try_iter().collect();
        assert!(matches!(received.as_slice(), [
            TurnStarted { .. }, ProofObserved { observation, .. }, TurnCompleted { .. }
        ] if !observation.changed && observation.after.is_none()));
    }

    #[test]
    fn exported_records_are_private_and_cannot_overwrite_an_earlier_run() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("workspace");
        std::fs::create_dir(&root).unwrap();
        let report = Report {
            checker: "CBMC".into(),
            verdict: Verdict::Inconclusive,
            harness: "limits.c".into(),
            unwind: 16,
            inputs_blake3: Default::default(),
            checks: vec![],
            reason: "No checker".into(),
        };
        let r = summarize(&report, None, Duration::from_millis(13), 60);
        let base = dir.path().join("state");
        let first = export_into(&r, &root, &base).unwrap();
        let second = export_into(&r, &root, &base).unwrap();
        assert_ne!(first, second);
        let bytes = std::fs::read(&first).unwrap();
        assert_eq!(bytes.as_slice(), r.certificate.as_deref().unwrap());
        assert_eq!(
            nit_verify::certificate::inspect(&bytes).unwrap(),
            r.digest.as_deref().unwrap()
        );
        assert!(export_into(&r, &root, &root).is_err());
        #[cfg(unix)]
        {
            use std::os::unix::fs::{symlink, PermissionsExt};
            assert_eq!(first.metadata().unwrap().permissions().mode() & 0o077, 0);
            let external = dir.path().join("link");
            symlink(&root, &external).unwrap();
            assert!(export_into(&r, &root, &external).is_err());
            assert!(!root.join("certificates").exists());
        }
    }
}
