//! Versioned, unsigned records of local bounded model checks. Anyone can
//! reissue a record. Compare its ID against a separately retained value.

use crate::{Report, Verdict};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::io::{self, Write};
use std::time::Duration;

pub const MAX_BYTES: usize = 1024 * 1024;
const SCHEMA: &str = "nit.verification.v1";
const PROCEDURE: &str = "local_bounded_model_checking";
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
            return Err(io::Error::other("certificate exceeds 1 MiB"));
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

fn validate(report: &Report, timeout_secs: u64) -> Result<()> {
    crate::validate_bounds(report.unwind, timeout_secs)?;
    let inputs = &report.inputs_blake3;
    // Snapshot errors can occur before there are any input digests.
    ensure!(
        (inputs.is_empty() && report.verdict == Verdict::Inconclusive)
            || inputs.contains_key(&report.harness),
        "missing harness digest"
    );
    ensure!(
        inputs.values().all(|digest| blake3::Hash::from_hex(digest)
            .is_ok_and(|hash| hash.to_hex().as_str() == digest)),
        "invalid input digest"
    );
    Ok(())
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
    validate(report, timeout_secs)?;
    canonical(Payload {
        schema: SCHEMA.into(),
        procedure: PROCEDURE.into(),
        trust: TRUST.into(),
        nit_verify_version: env!("CARGO_PKG_VERSION").into(),
        os: std::env::consts::OS.into(),
        arch: std::env::consts::ARCH.into(),
        origin: match mission {
            Some(mission) => Origin::Swarm { mission },
            None => Origin::WorkspaceWatch,
        },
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
    ensure!(
        payload.schema == SCHEMA
            && payload.procedure == PROCEDURE
            && payload.trust == TRUST
            && !payload.nit_verify_version.is_empty()
            && !payload.os.is_empty()
            && !payload.arch.is_empty(),
        "unsupported certificate schema or metadata"
    );
    validate(&payload.report, payload.timeout_secs)?;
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
        assert!(encode(&report, None, Duration::ZERO, 1, 60).is_err());
        assert!(inspect(&vec![0; MAX_BYTES + 1]).is_err());
    }
}
