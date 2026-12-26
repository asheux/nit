//! Versioned, unsigned records of local verification checks. Anyone can
//! reissue a record. Compare its ID against a separately retained value.

use crate::{Report, Verdict};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::io::{self, Write};
use std::time::Duration;

pub const MAX_BYTES: usize = 1024 * 1024;
pub const GUARD_CHECKER: &str = "Nit branch conditions";
const SCHEMA: &str = "nit.verification.v1";
const BMC_PROCEDURE: &str = "local_bounded_model_checking";
const GUARD_PROCEDURE: &str = "branch_condition_partition_v1";
const TRUST: &str = "Unsigned local evidence. No authentication or independent proof.";

// V1 uses compact serde_json, struct fields in declaration order, sorted
// input names and no final newline. Changes to Report or Check that change
// their encoding require a new schema and a retained v1 reader.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Certificate<R, M> {
    id_blake3: String,
    payload: Payload<R, M>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Payload<R, M> {
    schema: String,
    procedure: String,
    trust: String,
    nit_verify_version: String,
    os: String,
    arch: String,
    origin: Origin<M>,
    completed_unix_ms: u64,
    elapsed_ms: u64,
    timeout_secs: u64,
    // The scope, checker (including version if known), bounds, hashes and
    // witnesses live here, with no second possibly conflicting copy.
    report: R,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Origin<M> {
    WorkspaceWatch,
    Swarm { mission: M },
}

// Bound memory while serializing even if the checker supplied a long trace.
#[derive(Default)]
struct Limited(Vec<u8>);

impl Write for Limited {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_BYTES - self.0.len() {
            return Err(io::Error::new(
                io::ErrorKind::FileTooLarge,
                "certificate exceeds 1 MiB",
            ));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn canonical<R: Serialize, M: Serialize>(payload: Payload<R, M>) -> Result<(String, Vec<u8>)> {
    let mut bytes = Limited::default();
    serde_json::to_writer(&mut bytes, &payload)?;
    let id = blake3::hash(&bytes.0).to_string();
    bytes.0.clear();
    let certificate = Certificate {
        id_blake3: id.clone(),
        payload,
    };
    serde_json::to_writer(&mut bytes, &certificate)?;
    Ok((id, bytes.0))
}

fn validate_guard_sources(report: &Report) -> Result<()> {
    let mut first = None;
    let mut failure = None;
    for check in &report.checks {
        // Both coordinates are one-based. Interpret relative paths consistently
        // even when a record is inspected on a different platform.
        let mut location = check.location.rsplitn(3, ':');
        for _ in 0..2 {
            location
                .next()
                .context("missing guard coordinate")?
                .parse::<std::num::NonZeroU64>()
                .context("invalid guard coordinate")?;
        }
        let file = location.next().context("missing guard source")?;
        ensure!(
            file.as_bytes().get(1) != Some(&b':')
                && file
                    .split(['/', '\\'])
                    .all(|part| !matches!(part, "" | "." | ".."))
                && report.inputs_blake3.contains_key(file),
            "guard requires a relative source with an input digest"
        );
        first.get_or_insert(file);
        if check.status == "FAILURE" {
            failure.get_or_insert(file);
        }
    }
    ensure!(
        failure.or(first) == Some(report.harness.as_str()),
        "missing guards or wrong primary guard source"
    );
    Ok(())
}

fn validate<M>(report: &Report, timeout_secs: u64, origin: &Origin<M>) -> Result<&'static str> {
    let inputs = &report.inputs_blake3;
    let procedure = if matches!(
        report.checker.as_str(),
        GUARD_CHECKER | "Nit integer guards"
    ) {
        ensure!(
            report.unwind == 0 && timeout_secs == 0 && matches!(origin, Origin::WorkspaceWatch),
            "branch checks require a workspace watch without model checker bounds"
        );
        validate_guard_sources(report)?;
        if report.checker == GUARD_CHECKER {
            GUARD_PROCEDURE
        } else {
            // Keep records exported by the original integer-only preview readable.
            "integer_guard_partition_v1"
        }
    } else {
        crate::validate_bounds(report.unwind, timeout_secs)?;
        // Snapshot errors can occur before there are any input digests.
        ensure!(
            (inputs.is_empty() && report.verdict == Verdict::Inconclusive)
                || inputs.contains_key(&report.harness),
            "missing harness digest"
        );
        BMC_PROCEDURE
    };
    ensure!(
        inputs.values().all(|digest| blake3::Hash::from_hex(digest)
            .is_ok_and(|hash| hash.to_hex().as_str() == digest)),
        "invalid input digest"
    );
    Ok(procedure)
}

/// Only the bounded writer can report this after input validation succeeds.
/// An oversized export does not invalidate the underlying checker result.
pub fn is_too_large(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<serde_json::Error>()
        .and_then(serde_json::Error::io_error_kind)
        == Some(io::ErrorKind::FileTooLarge)
}

/// Return the payload's lowercase BLAKE3 ID and the complete certificate.
/// A mission identifies a swarm attempt. Otherwise this is a workspace watch.
pub fn encode(
    report: &Report,
    mission: Option<&str>,
    elapsed: Duration,
    completed_unix_ms: u64,
    timeout_secs: u64,
) -> Result<(String, Vec<u8>)> {
    let origin = match mission {
        Some(mission) => Origin::Swarm { mission },
        None => Origin::WorkspaceWatch,
    };
    let procedure = validate(report, timeout_secs, &origin)?;
    canonical(Payload {
        schema: SCHEMA.into(),
        procedure: procedure.into(),
        trust: TRUST.into(),
        nit_verify_version: env!("CARGO_PKG_VERSION").into(),
        os: std::env::consts::OS.into(),
        arch: std::env::consts::ARCH.into(),
        origin,
        completed_unix_ms,
        elapsed_ms: elapsed.as_millis().try_into()?,
        timeout_secs,
        report,
    })
}

/// Check the exact v1 encoding and payload digest offline. This does not
/// authenticate the issuer, read the inputs or rerun the checker.
pub fn inspect(bytes: &[u8]) -> Result<String> {
    ensure!(bytes.len() <= MAX_BYTES, "certificate exceeds 1 MiB");
    let certificate: Certificate<Report, String> =
        serde_json::from_slice(bytes).context("invalid certificate")?;
    let payload = certificate.payload;
    let procedure = validate(&payload.report, payload.timeout_secs, &payload.origin)?;
    ensure!(
        payload.schema == SCHEMA
            && payload.procedure == procedure
            && payload.trust == TRUST
            && !payload.nit_verify_version.is_empty()
            && !payload.os.is_empty()
            && !payload.arch.is_empty(),
        "unsupported certificate schema or metadata"
    );
    let (id, expected) = canonical(payload)?;
    ensure!(certificate.id_blake3 == id, "certificate digest mismatch");
    // Also catches duplicate map keys, alternate escaping and trailing whitespace.
    ensure!(bytes == expected, "noncanonical certificate");
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Check;

    fn counterexample() -> Report {
        Report {
            verdict: Verdict::Counterexample,
            checker: "CBMC 6.5.0".into(),
            harness: "proof.c".into(),
            unwind: 4,
            inputs_blake3: [
                ("proof.c".into(), blake3::hash(b"harness").to_string()),
                ("impl.c".into(), blake3::hash(b"source").to_string()),
            ]
            .into(),
            checks: vec![Check {
                property: "main.assertion.1".into(),
                harness_assertion: true,
                description: "limit".into(),
                location: "proof.c:7 (main)".into(),
                status: "FAILURE".into(),
                witness: vec!["x=42".into()],
            }],
            reason: "Assertion failed.".into(),
        }
    }

    fn guard() -> Report {
        Report {
            verdict: Verdict::Verified,
            checker: GUARD_CHECKER.into(),
            harness: "src/main.rs".into(),
            unwind: 0,
            inputs_blake3: [(
                "src/main.rs".into(),
                blake3::hash(b"if x > 1 && x < 4 {}").to_string(),
            )]
            .into(),
            checks: vec![Check {
                property: "both outcomes".into(),
                harness_assertion: false,
                description: "x > 1 && x < 4".into(),
                location: "src/main.rs:1:1".into(),
                status: "SUCCESS".into(),
                witness: vec!["true: x=2".into(), "false: x=1".into()],
            }],
            reason: "Both outcomes are possible.".into(),
        }
    }

    #[test]
    fn procedure_must_match_the_checker_even_after_reissuing() {
        for (report, timeout, expected, other) in [
            (guard(), 0, "branch_condition_partition_v1", BMC_PROCEDURE),
            (
                Report {
                    checker: "Nit integer guards".into(),
                    ..guard()
                },
                0,
                "integer_guard_partition_v1",
                BMC_PROCEDURE,
            ),
            (
                counterexample(),
                30,
                "local_bounded_model_checking",
                GUARD_PROCEDURE,
            ),
        ] {
            let (id, bytes) = encode(&report, None, Duration::ZERO, 1, timeout).unwrap();
            assert_eq!(inspect(&bytes).unwrap(), id);
            let mut cert: Certificate<Report, String> = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(cert.payload.procedure, expected);
            cert.payload.procedure = other.into();
            let (_, reissued) = canonical(cert.payload).unwrap();
            assert!(inspect(&reissued).is_err());
        }
    }

    #[test]
    fn guards_require_checked_sources_and_no_mission_or_bmc_bounds() {
        let mut report = guard();
        assert!(encode(&report, Some("m1"), Duration::ZERO, 1, 0).is_err());
        assert!(encode(&report, None, Duration::ZERO, 1, 1).is_err());
        let rejected =
            |report: &Report| assert!(encode(report, None, Duration::ZERO, 1, 0).is_err());
        report.unwind = 1;
        rejected(&report);
        report = guard();
        report.checks.clear();
        rejected(&report);
        report = guard();
        report.verdict = Verdict::Inconclusive;
        report.inputs_blake3.clear();
        rejected(&report);
        report = guard();
        report.checker = "CBMC".into();
        rejected(&report);
    }

    #[test]
    fn guard_locations_bind_the_first_failure_to_a_relative_source() {
        let mut report = guard();
        let mut other = guard().checks.pop().unwrap();
        let file = r"src\other.rs";
        other.location = format!("{file}:2:3");
        report.checks.push(other);
        let issue = |r: &Report| encode(r, None, Duration::ZERO, 1, 0);
        assert!(issue(&report).is_err());
        report
            .inputs_blake3
            .insert(file.into(), blake3::hash(b"source").to_string());
        assert!(issue(&report).is_ok());
        report.checks[1].status = "FAILURE".into();
        report.verdict = Verdict::Counterexample;
        assert!(issue(&report).is_err());
        report.harness = file.into();
        let (id, bytes) = issue(&report).unwrap();
        assert_eq!(inspect(&bytes).unwrap(), id);
        for (name, coords) in [
            ("src/main.rs", "0:1"),
            ("src/main.rs", "1"),
            ("../outside.rs", "1:1"),
            ("/tmp/file.rs", "1:1"),
            (r"C:\tmp\file.rs", "1:1"),
        ] {
            report
                .inputs_blake3
                .insert(name.into(), blake3::hash(b"source").to_string());
            report.checks[0].location = format!("{name}:{coords}");
            assert!(issue(&report).is_err());
        }
    }

    #[test]
    fn round_trip_preserves_the_full_report_and_binds_the_origin() {
        let report = counterexample();
        let elapsed = Duration::from_millis(19);
        let (id, bytes) = encode(&report, Some("m1"), elapsed, 1234, 30).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let payload = &value["payload"];
        assert_eq!(payload["report"], serde_json::to_value(&report).unwrap());
        assert_eq!(payload["origin"]["mission"], "m1");
        assert_eq!(payload["elapsed_ms"], 19);
        assert_eq!(payload["completed_unix_ms"], 1234);
        assert_eq!(payload["timeout_secs"], 30);
        assert_eq!(inspect(&bytes).unwrap(), id);
        let (watch_id, watch) = encode(&report, None, elapsed, 1234, 30).unwrap();
        assert_ne!(id, watch_id);
        assert_eq!(inspect(&watch).unwrap(), watch_id);
    }

    #[test]
    fn id_hashes_the_exact_embedded_payload() {
        let mut report = counterexample();
        report.verdict = Verdict::Verified;
        report.reason = "Passed".into();
        report.checks[0].status = "SUCCESS".into();
        report.checks[0].witness.clear();
        let (id, bytes) = encode(&report, None, Duration::ZERO, 1, 60).unwrap();
        let envelope = format!(r#"{{"id_blake3":"{id}","payload":"#);
        let payload = bytes
            .strip_prefix(envelope.as_bytes())
            .unwrap()
            .strip_suffix(b"}")
            .unwrap();
        assert_eq!(blake3::hash(payload).to_string(), id);
        assert_eq!(inspect(&bytes).unwrap(), id);
    }

    #[test]
    fn altered_or_noncanonical_bytes_are_rejected() {
        let report = counterexample();
        let (id, bytes) = encode(&report, None, Duration::ZERO, 1, 30).unwrap();
        let text = String::from_utf8(bytes).unwrap();
        for (key, replacement) in [
            ("x=42", "x=43"),
            ("counterexample", "verified"),
            ("CBMC 6.5.0", "CBMC 6.5.1"),
            (id.as_str(), "wrong"),
            (r#""unwind":4"#, r#""unwind":4,"unwind":4"#),
            (r#""unwind":4"#, r#""unwind":4,"extra":1"#),
            (r#""impl.c":"#, r#""impl.c":"fake","impl.c":"#),
        ] {
            assert!(text.contains(key));
            assert!(inspect(text.replace(key, replacement).as_bytes()).is_err());
        }
        assert!(inspect(format!("{text}\n").as_bytes()).is_err());
        assert!(inspect(format!("{text}{{}}").as_bytes()).is_err());
        assert!(inspect(&text.as_bytes()[..text.len() - 1]).is_err());
        let mut cert: Certificate<Report, String> = serde_json::from_str(&text).unwrap();
        cert.payload.schema = "unknown".into();
        let (_, reissued) = canonical(cert.payload).unwrap();
        assert!(inspect(&reissued).is_err());
    }

    #[test]
    fn missing_snapshot_is_only_valid_for_an_inconclusive_result() {
        let mut report = counterexample();
        report.inputs_blake3.clear();
        assert!(encode(&report, None, Duration::ZERO, 1, 60).is_err());
        report.verdict = Verdict::Inconclusive;
        report.checks.clear();
        report.checker = "CBMC".into();
        report.reason = "File missing".into();
        let (id, bytes) = encode(&report, None, Duration::ZERO, 1, 60).unwrap();
        assert_eq!(inspect(&bytes).unwrap(), id);
    }

    #[test]
    fn limit_includes_the_envelope_and_no_witness_is_truncated() {
        let mut report = counterexample();
        let (_, bytes) = encode(&report, None, Duration::ZERO, 1, 60).unwrap();
        report.checks[0].witness[0].push_str(&"x".repeat(MAX_BYTES - bytes.len()));
        let (id, bytes) = encode(&report, None, Duration::ZERO, 1, 60).unwrap();
        assert_eq!(bytes.len(), MAX_BYTES);
        assert_eq!(inspect(&bytes).unwrap(), id);
        report.checks[0].witness[0].push('x');
        let oversized = encode(&report, None, Duration::ZERO, 1, 60).unwrap_err();
        assert!(is_too_large(&oversized));
        assert!(inspect(&vec![0; MAX_BYTES + 1]).is_err());
        report.inputs_blake3.clear();
        let invalid = encode(&report, None, Duration::ZERO, 1, 60).unwrap_err();
        assert!(!is_too_large(&invalid));
    }
}
