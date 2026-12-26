use std::fs;
use std::process::Command;

const EXAMPLES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/verification");

fn nit() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_nit"));
    cmd.current_dir(EXAMPLES);
    cmd
}

#[test]
fn unavailable_checker_returns_structured_inconclusive() {
    let empty = tempfile::tempdir().unwrap();
    let out = nit()
        .env("PATH", empty.path())
        .args(["verify", "reserve.c", "fits.c", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["verdict"], "inconclusive");
    assert_eq!(report["inputs_blake3"].as_object().unwrap().len(), 2);
}

#[test]
#[ignore = "requires CBMC 6.x"]
fn local_checker_exit_codes_match_the_report() {
    for (file, exit, verdict) in [
        ("fits.c", 0, "verified"),
        ("overflow.c", 1, "counterexample"),
        ("absent.c", 2, "inconclusive"),
    ] {
        let out = nit()
            .args(["verify", "reserve.c", file, "--json"])
            .output()
            .unwrap();
        let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(out.status.code(), Some(exit), "{report}");
        assert_eq!(report["verdict"], verdict);
    }
}

const TARGET: &str = "main.assertion.1";

fn paired(candidate: &str, control: &str, property: &str) -> Command {
    let mut cmd = nit();
    cmd.args([
        "verify",
        "reserve.c",
        candidate,
        "--reject",
        control,
        "--property",
        property,
        "--unwind",
        "7",
        "--json",
    ]);
    cmd
}

fn expect_report(cmd: &mut Command, exit: i32, verdict: &str) -> serde_json::Value {
    let out = cmd.output().unwrap();
    let report: serde_json::Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|error| panic!("{cmd:?}: {error}: {out:?}"));
    assert_eq!(out.status.code(), Some(exit), "{cmd:?}: {report}");
    assert_eq!(report["verdict"], verdict, "{cmd:?}: {report}");
    report
}

#[test]
fn negative_control_needs_a_checker() {
    let empty = tempfile::tempdir().unwrap();
    expect_report(
        paired("fits.c", "overflow.c", TARGET).env("PATH", empty.path()),
        2,
        "inconclusive",
    );
}

#[test]
fn negative_control_requires_one_c_or_cpp_implementation() {
    for files in [
        &["reserve.c"][..],
        &["reserve.c", "fits.c", "overflow.c"],
        &["swarm_size.rs", "fits.c"],
    ] {
        expect_report(
            nit().arg("verify").args(files).args([
                "--reject",
                "overflow.c",
                "--property",
                TARGET,
                "--json",
            ]),
            2,
            "inconclusive",
        );
    }
}

#[test]
fn paired_inputs_distinguish_shared_headers_from_translation_units() {
    let dir = tempfile::tempdir().unwrap();
    for file in [
        "proof.cpp",
        "candidate.cpp",
        "bad.cpp",
        "shared.hpp",
        "extra.h",
        "second.cpp",
    ] {
        fs::write(dir.path().join(file), file).unwrap();
    }
    let check = |sources: &[&str]| {
        expect_report(
            nit()
                .current_dir(dir.path())
                .env("PATH", dir.path())
                .args(["verify", "proof.cpp"])
                .args(sources)
                .args(["--reject", "bad.cpp", "--property", TARGET, "--json"]),
            2,
            "inconclusive",
        )
    };
    let report = check(&["shared.hpp", "candidate.cpp", "extra.h"]);
    let inputs = report["candidate"]["inputs_blake3"].as_object().unwrap();
    assert_eq!(inputs.len(), 4);
    assert!(inputs.contains_key("shared.hpp") && inputs.contains_key("extra.h"));
    assert!(report["control"].is_null());
    for ambiguous in [
        &["shared.hpp"][..],
        &["candidate.cpp", "extra.h", "second.cpp"],
    ] {
        assert!(check(ambiguous).get("candidate").is_none());
    }
}

#[test]
#[ignore = "requires CBMC 6.x"]
fn paired_control_keeps_headers_identical_in_both_reports() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("route.h"),
        "int open_route(int x);\n#define LIMIT 3\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("proof.c"),
        r#"#include "route.h"
int nondet_int(void);
int main(void) {
    int x = nondet_int();
    __CPROVER_assert(open_route(x) == (x < LIMIT), "check boundary");
    return 0;
}"#,
    )
    .unwrap();
    for (file, op) in [("route.c", "<"), ("bad.c", "<=")] {
        fs::write(
            dir.path().join(file),
            format!("#include \"route.h\"\nint open_route(int x) {{ return x {op} LIMIT; }}"),
        )
        .unwrap();
    }
    let report = expect_report(
        nit().current_dir(dir.path()).args([
            "verify",
            "proof.c",
            "route.c",
            "route.h",
            "--reject",
            "bad.c",
            "--property",
            TARGET,
            "--json",
        ]),
        0,
        "verified",
    );
    let good = &report["candidate"]["inputs_blake3"];
    let bad = &report["control"]["inputs_blake3"];
    assert_eq!(good["route.h"].as_str().unwrap().len(), 64);
    assert_eq!(good["route.h"], bad["route.h"]);
    assert_ne!(good["route.c"], bad["route.c"]);
    assert!(bad.get("bad.c").is_none());
}

#[cfg(unix)]
#[test]
fn negative_control_rejects_malformed_checker_output() {
    use std::os::unix::fs::PermissionsExt;
    let bin = tempfile::tempdir().unwrap();
    let checker = bin.path().join("cbmc");
    fs::write(&checker, "#!/bin/sh\necho 'not JSON'\nexit 10\n").unwrap();
    fs::set_permissions(&checker, fs::Permissions::from_mode(0o755)).unwrap();
    expect_report(
        paired("fits.c", "overflow.c", TARGET).env("PATH", bin.path()),
        2,
        "inconclusive",
    );
}

#[test]
#[ignore = "requires CBMC 6.x"]
fn negative_control_fails_the_selected_assertion_under_the_same_conditions() {
    let report = expect_report(&mut paired("fits.c", "overflow.c", TARGET), 0, "verified");
    let candidate = &report["candidate"];
    let control = &report["control"];
    assert_eq!(candidate["verdict"], "verified");
    assert_eq!(control["verdict"], "counterexample");
    for (run, status) in [(candidate, "SUCCESS"), (control, "FAILURE")] {
        assert_eq!(run["harness"], "reserve.c");
        assert_eq!(run["unwind"], 7);
        let inputs = run["inputs_blake3"].as_object().unwrap();
        assert_eq!(inputs.len(), 2);
        for name in ["reserve.c", "fits.c"] {
            assert_eq!(inputs[name].as_str().unwrap().len(), 64);
        }
        assert!(
            run["checks"]
                .as_array()
                .unwrap()
                .iter()
                .any(|check| check["property"] == TARGET && check["status"] == status),
            "{report}"
        );
    }
    assert_eq!(
        candidate["inputs_blake3"]["reserve.c"],
        control["inputs_blake3"]["reserve.c"]
    );
    assert_ne!(
        candidate["inputs_blake3"]["fits.c"],
        control["inputs_blake3"]["fits.c"]
    );
}

#[test]
#[ignore = "requires CBMC 6.x"]
fn negative_control_does_not_hide_a_candidate_counterexample() {
    let report = expect_report(
        &mut paired("overflow.c", "fits.c", TARGET),
        1,
        "counterexample",
    );
    assert_eq!(report["candidate"]["verdict"], "counterexample");
    assert!(report["control"].is_null());
}

#[test]
#[ignore = "requires CBMC 6.x"]
fn negative_control_requires_a_distinct_failing_implementation_and_exact_property() {
    for (control, property) in [("fits.c", TARGET), ("overflow.c", "main.assertion.2")] {
        expect_report(&mut paired("fits.c", control, property), 2, "inconclusive");
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("control.c");
    let passing = include_str!("../../../examples/verification/fits.c");
    for source in [
        passing,
        &format!("{passing}\n// still correct\n"),
        "int fits( {",
    ] {
        fs::write(&path, source).unwrap();
        expect_report(
            &mut paired("fits.c", path.to_str().unwrap(), TARGET),
            2,
            "inconclusive",
        );
    }
}

#[test]
#[ignore = "requires CBMC 6.x"]
fn weak_unreachable_and_unrelated_assertions_cannot_validate_a_control() {
    let dir = tempfile::tempdir().unwrap();
    for file in ["fits.c", "overflow.c"] {
        fs::copy(format!("{EXAMPLES}/{file}"), dir.path().join(file)).unwrap();
    }
    for body in [
        r#"__CPROVER_assert(fits(0, 1, 1), "fits exactly");"#,
        r#"__CPROVER_assume(0);
           __CPROVER_assert(!fits(~0u, 1, 0), "unreachable");"#,
        r#"__CPROVER_assert(fits(0, 1, 1), "fits exactly");
           __CPROVER_assert(!fits(~0u, 1, 0), "different assertion");"#,
    ] {
        fs::write(
            dir.path().join("reserve.c"),
            format!(
                "int fits(unsigned, unsigned, unsigned);\nint main(void) {{ {body} return 0; }}"
            ),
        )
        .unwrap();
        expect_report(
            paired("fits.c", "overflow.c", TARGET).current_dir(dir.path()),
            2,
            "inconclusive",
        );
    }
    // The final harness distinguishes the implementations only at the second assertion.
    expect_report(
        paired("fits.c", "overflow.c", "main.assertion.2").current_dir(dir.path()),
        0,
        "verified",
    );
}

#[test]
fn certificate_inspection_is_offline_and_separate_from_the_verdict() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("record.json");
    let report = nit_verify::Report {
        verdict: nit_verify::Verdict::Inconclusive,
        checker: "CBMC".into(),
        harness: "missing.c".into(),
        unwind: 16,
        inputs_blake3: Default::default(),
        checks: Vec::new(),
        reason: "Missing input".into(),
    };
    let (id, bytes) =
        nit_verify::certificate::encode(&report, None, std::time::Duration::ZERO, 1, 60).unwrap();
    fs::write(&path, bytes).unwrap();
    let inspect = || {
        let mut cmd = nit();
        cmd.env("PATH", dir.path())
            .args(["verify", "--json", "--inspect-certificate"])
            .arg(&path);
        cmd
    };
    #[cfg(unix)]
    check_disconnected_reader(&mut inspect());
    let out = inspect().output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let info: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(info["id_blake3"], id);
    assert_eq!(info["integrity"], "match");
    assert_eq!(info["authenticated"], false);
    assert_eq!(info["inputs_checked"], false);
    assert!(info.get("verdict").is_none());
    for extra in [&["reserve.c"][..], &["--timeout", "2"]] {
        assert_eq!(
            inspect().args(extra).output().unwrap().status.code(),
            Some(2)
        );
    }
    fs::write(&path, b"{}").unwrap();
    #[cfg(unix)]
    check_disconnected_reader(&mut inspect());
    let out = inspect().output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    let info: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(info["integrity"], "error");
}

#[test]
fn proof_modes_do_not_consume_conflicting_or_ignored_options() {
    for flags in [
        vec!["--claim-policy", "main.c"],
        vec!["--workspace", "--unwind", "4"],
        vec!["--model", "order.json", "--timeout", "7"],
        vec![
            "--model",
            "order.json",
            "--trusted-lean",
            "foo",
            "--theorem",
            "bar",
        ],
        vec!["--observations", "rows.json"],
        vec!["--workspace", "--observations", "rows.json"],
        vec!["--workspace", "--theorem", "ignored"],
        vec!["--model", "m.json", "--theorem", "ignored"],
        vec!["--claim-policy", "--observations", "rows.json"],
        vec!["--inspect-certificate", "c", "--theorem", "ignored"],
        vec!["main.c", "--observations", "rows.json"],
        vec!["main.c", "--theorem", "ignored"],
        vec!["--branch-certificate"],
        vec!["--branch-certificate", "--model", "m.json"],
        vec!["--branch-certificate", "--claim-policy"],
        vec!["--branch-certificate", "--inspect-certificate", "c"],
        vec!["--branch-certificate", "main.c"],
        vec!["--workspace", "--branch-certificate", "--json"],
        vec![
            "--workspace",
            "--branch-certificate",
            "--observations",
            "rows.json",
        ],
        vec!["--trusted-lean", "foo.lean"],
        vec!["--theorem", "example"],
        vec!["--workspace", "--inspect-certificate", "cert.json"],
    ] {
        let out = nit().arg("verify").args(&flags).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{flags:?}");
        assert!(
            out.stdout.is_empty() && String::from_utf8_lossy(&out.stderr).contains("Usage:"),
            "{flags:?}"
        );
    }
}

#[test]
fn lean_is_explicit_and_never_uses_a_workspace_toolchain() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("lean-toolchain"), "invalid").unwrap();
    let out = expect_report(
        nit()
            .env("ELAN_HOME", root.path())
            .env("PATH", root.path())
            .args(["verify", "--claim-policy", "--json"]),
        2,
        "inconclusive",
    );
    assert!(out["reason"].as_str().unwrap().contains("unavailable"));
}

#[test]
#[ignore = "requires Lean 4.36.0"]
fn lean_proves_the_model_and_matches_the_linked_admission_predicate() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("Claims.lean"),
        "#eval IO.println \"forged\"",
    )
    .unwrap();
    let report = expect_report(
        nit()
            .current_dir(dir.path())
            .env("LEAN_PATH", dir.path())
            .args(["verify", "--claim-policy", "--json"]),
        0,
        "verified",
    );
    assert_eq!(report["compared_rows"], 128);
    assert_eq!(report["mismatches"], 0);
    assert_eq!(report["theorems"].as_array().unwrap().len(), 2);
}

#[test]
#[ignore = "requires Lean 4.36.0"]
fn lean_requires_an_actual_local_theorem_and_audited_axioms() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("input.lean");
    let run = |name: &str, code: i32| {
        expect_report(
            nit().current_dir(dir.path()).args([
                "verify",
                "--trusted-lean",
                "input.lean",
                "--theorem",
                name,
                "--json",
            ]),
            code,
            if code == 0 {
                "verified"
            } else {
                "inconclusive"
            },
        )
    };
    fs::write(
        &input,
        r#"
#eval IO.println "fake result"
theorem valid (x : Nat) : x + 0 = x := by rfl
axiom assumptionOnly : False
theorem invalid : False := assumptionOnly
def program := 1
"#,
    )
    .unwrap();
    let proof = run("valid", 0);
    assert_eq!(proof["theorem"], "valid");
    assert!(proof["statement"].as_str().unwrap().contains("Nat"));
    assert_eq!(
        run("invalid", 2)["reason"],
        "unapproved axiom assumptionOnly"
    );
    for name in ["program", "assumptionOnly", "missing", "Nat.add_comm"] {
        run(name, 2);
    }
    fs::write(
        &input,
        "prelude\nimport Init.Prelude\naxiom propext : False\ntheorem fake : False := propext\n",
    )
    .unwrap();
    run("fake", 2);
    fs::write(
        &input,
        "theorem standard (p : Prop) : p ∨ ¬ p := Classical.em p\n",
    )
    .unwrap();
    run("standard", 0);
    fs::write(input, "theorem valid : False := by sorry").unwrap();
    run("valid", 2);
}

#[test]
fn lean_pin_requires_both_lean_flags_and_rejects_other_modes() {
    let pin = "a".repeat(64);
    for flags in [
        vec![],
        vec!["--theorem", "example"],
        vec!["--trusted-lean", "input.lean"],
        vec!["--claim-policy"],
        vec!["--workspace"],
        vec!["--workspace", "--branch-certificate"],
        vec!["--model", "m.json"],
        vec!["--observations", "rows.json"],
        vec!["--inspect-certificate", "c"],
        vec!["proof.c"],
        vec!["proof.rs", "impl.rs"],
        vec!["--reject", "bad.c", "--property", "id"],
        vec![
            "--trusted-lean",
            "input.lean",
            "--theorem",
            "example",
            "--unwind",
            "2",
        ],
    ] {
        let out = nit()
            .arg("verify")
            .args(&flags)
            .args(["--expect-source-blake3", &pin])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{flags:?}");
        assert!(
            out.stdout.is_empty() && String::from_utf8_lossy(&out.stderr).contains("Usage:"),
            "{flags:?}: {out:?}"
        );
    }
}

#[test]
fn lean_pin_format_and_mismatch_are_checked_before_toolchain_lookup() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("input.lean"),
        "theorem ok : True := True.intro\n",
    )
    .unwrap();
    let verify = |pin: &str| {
        let mut cmd = nit();
        cmd.current_dir(dir.path())
            .env("ELAN_HOME", dir.path())
            .args([
                "verify",
                "--trusted-lean",
                "input.lean",
                "--theorem",
                "ok",
                "--expect-source-blake3",
                pin,
            ]);
        cmd
    };
    for bad in [
        "a".repeat(63),
        "a".repeat(65),
        "g".repeat(64),
        format!(" {}", "a".repeat(63)),
    ] {
        let out = verify(&bad).arg("--json").output().unwrap();
        assert_eq!(out.status.code(), Some(2));
        assert!(
            out.stdout.is_empty() && String::from_utf8_lossy(&out.stderr).contains("invalid value"),
            "{out:?}"
        );
    }
    let mut cmd = verify(&"0".repeat(64));
    let plain = cmd.output().unwrap();
    assert_eq!(plain.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&plain.stderr).contains("Lean source BLAKE3 mismatch"));
    let report = expect_report(cmd.arg("--json"), 2, "inconclusive");
    assert!(
        report["reason"]
            .as_str()
            .unwrap()
            .contains("Lean source BLAKE3 mismatch"),
        "{report}"
    );
}

#[test]
#[ignore = "requires Lean 4.36.0"]
fn lean_pin_catches_changed_definitions_behind_the_same_statement() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("input.lean");
    let src =
        "def Allowed (x : Nat) : Prop := x ≤ 8\ntheorem admits : Allowed 1 := by simp [Allowed]\n";
    fs::write(&path, src).unwrap();
    let verify = || {
        let mut cmd = nit();
        cmd.current_dir(dir.path()).args([
            "verify",
            "--trusted-lean",
            "input.lean",
            "--theorem",
            "admits",
            "--timeout",
            "30",
            "--json",
        ]);
        cmd
    };
    let reviewed = expect_report(&mut verify(), 0, "verified");
    let pin = reviewed["source_blake3"]
        .as_str()
        .unwrap()
        .to_ascii_uppercase();
    let pinned = || {
        let mut cmd = verify();
        cmd.args(["--expect-source-blake3", &pin]);
        cmd
    };
    assert_eq!(expect_report(&mut pinned(), 0, "verified"), reviewed);
    for edit in [src.replace("≤ 8", "≤ 1000"), src.replace('\n', "\r\n")] {
        fs::write(&path, edit).unwrap();
        let mismatch = expect_report(&mut pinned(), 2, "inconclusive");
        assert!(mismatch["reason"]
            .as_str()
            .unwrap()
            .contains("Lean source BLAKE3 mismatch"));
    }
    fs::write(path, src.replace("≤ 8", "≤ 1000")).unwrap();
    let changed = expect_report(&mut verify(), 0, "verified");
    assert_eq!(reviewed["statement"], changed["statement"]);
    assert_ne!(reviewed["source_blake3"], changed["source_blake3"]);
}

#[cfg(unix)]
fn check_disconnected_reader(cmd: &mut Command) {
    use std::process::Stdio;

    // Close the pipe before spawning Nit. Even a short buffered report must
    // notice the failed final flush, without relying on scheduler timing.
    let mut sink = Command::new("true").stdin(Stdio::piped()).spawn().unwrap();
    let pipe = sink.stdin.take().unwrap();
    sink.wait().unwrap();
    let out = cmd
        .stdout(Stdio::from(pipe))
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    let text = String::from_utf8(out.stderr).unwrap();
    assert_eq!(out.status.code(), Some(2), "{cmd:?} {text}");
    assert!(
        text.contains("Incomplete verification report"),
        "{cmd:?} {text}"
    );
    assert!(!text.contains("panicked"), "{cmd:?} {text}");
}

#[cfg(unix)]
#[test]
fn failed_single_report_writes_never_panic_or_claim_success() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("demo.py"), "if 0 < x < 2:\n    pass\n").unwrap();
    fs::write(
        dir.path().join("model.nit-model.json"),
        include_bytes!("../../../examples/verification/portable/order.nit-model.json"),
    )
    .unwrap();
    for json in [false, true] {
        for flags in [&["--model", "model.nit-model.json"][..], &["--workspace"]] {
            let mut cmd = nit();
            cmd.current_dir(dir.path()).arg("verify").args(flags);
            if json {
                cmd.arg("--json");
            }
            check_disconnected_reader(&mut cmd);
        }
    }
    check_disconnected_reader(nit().current_dir(dir.path()).args([
        "verify",
        "--workspace",
        "--branch-certificate",
    ]));
    // Both a preflight failure and an unavailable checker use JSON output.
    check_disconnected_reader(nit().args(["verify", "--model", "missing.json", "--json"]));
    check_disconnected_reader(nit().env("PATH", dir.path()).args([
        "verify",
        "reserve.c",
        "fits.c",
        "--json",
    ]));
}

#[cfg(unix)]
#[test]
fn a_read_only_stdout_does_not_silently_accept_verification_reports() {
    use std::process::Stdio;
    let model = "portable/order.nit-model.json";
    for flags in [["--model", model], ["--model-dir", "portable"]] {
        let run = |out: Stdio| {
            nit()
                .arg("verify")
                .args(flags)
                .arg("--json")
                .stdout(out)
                .output()
                .unwrap()
        };
        let file = fs::File::open(std::path::Path::new(EXAMPLES).join(model)).unwrap();
        let failed = run(Stdio::from(file));
        assert_eq!(failed.status.code(), Some(2), "{flags:?} {failed:?}");
        assert!(String::from_utf8_lossy(&failed.stderr).contains("Incomplete"));
        assert!(run(Stdio::null()).status.success());
    }
}

#[test]
#[ignore = "requires CBMC 6.x"]
fn paired_cpp_control_keeps_the_header_and_checks_exact_capacity() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("slot.hpp"), "bool admit(int, int, bool);\n").unwrap();
    fs::write(
        dir.path().join("proof.cpp"),
        r#"#include "slot.hpp"
int nondet_int();
bool nondet_bool();
int main() {
    int length = nondet_int();
    int snow = nondet_int();
    bool occupied = nondet_bool();
    bool fits = !occupied && length > 0 && snow >= 0 && snow <= 3
        && (long long)length + snow <= 6;
    __CPROVER_assert(admit(length, snow, occupied) == fits, "admit exactly the trains that fit");
    return 0;
}"#,
    )
    .unwrap();
    for (file, op) in [("slot.cpp", "<="), ("strict.cpp", "<")] {
        fs::write(
            dir.path().join(file),
            format!(
                r#"#include "slot.hpp"
bool admit(int length, int snow, bool occupied) {{
    return !occupied && length > 0 && snow >= 0 && snow <= 3 && length {op} 6 - snow;
}}"#
            ),
        )
        .unwrap();
    }
    let report = expect_report(
        nit().current_dir(dir.path()).args([
            "verify",
            "proof.cpp",
            "slot.hpp",
            "slot.cpp",
            "--reject",
            "strict.cpp",
            "--property",
            TARGET,
            "--json",
        ]),
        0,
        "verified",
    );
    let good = &report["candidate"]["inputs_blake3"];
    let bad = &report["control"]["inputs_blake3"];
    assert_eq!(good["slot.hpp"].as_str().unwrap().len(), 64);
    assert_eq!(good["slot.hpp"], bad["slot.hpp"]);
    assert_ne!(good["slot.cpp"], bad["slot.cpp"]);
    assert_eq!(report["control"]["verdict"], "counterexample");
}
