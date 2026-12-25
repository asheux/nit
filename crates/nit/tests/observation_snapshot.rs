use serde_json::{json, Value};
use std::{fs, path::Path, process::Command};

fn fixture() -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    let model = include_str!("../../../examples/verification/portable/order.nit-model.json");
    let rows = &serde_json::from_str::<Value>(model).unwrap()["transitions"];
    fs::write(dir.join("m"), model).unwrap();
    fs::write(
        dir.join("r"),
        json!({"version":1, "transitions":rows}).to_string(),
    )
    .unwrap();
    fs::create_dir(dir.join("src")).unwrap();
    fs::write(
        dir.join("src/app.py"),
        "raise RuntimeError('never execute')",
    )
    .unwrap();
    fs::write(dir.join("export"), "v1").unwrap();
    root
}

fn run(root: &Path, paths: &[&str], pin: Option<&str>, exit: i32) -> Value {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_nit"));
    cmd.current_dir(root)
        .args(["verify", "--model", "m", "--observations", "r", "--json"]);
    for path in paths {
        cmd.args(["--observation-input", path]);
    }
    if let Some(pin) = pin {
        cmd.args(["--expect-snapshot-blake3", pin]);
    }
    let output = cmd.output().unwrap();
    assert_eq!(output.status.code(), Some(exit), "{output:?}");
    let data: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        data["verdict"],
        ["verified", "counterexample", "inconclusive"][exit as usize]
    );
    data
}

const INPUTS: &[&str] = &["src/app.py", "export"];

#[test]
fn replay_requires_exact_model_rows_names_and_source_bytes() {
    let tmp = fixture();
    let root = tmp.path();
    let old = run(root, &[], None, 0);
    assert!(old.get("snapshot").is_none());
    let first = run(root, INPUTS, None, 0);
    let pin = first["snapshot"]["blake3"].as_str().unwrap();
    assert_eq!(pin.len(), 64);
    assert_eq!(first["snapshot"]["pin_checked"], false);
    assert_eq!(
        first["snapshot"]["inputs_blake3"]
            .as_object()
            .unwrap()
            .len(),
        2
    );
    let fresh = run(root, &["export", "src/app.py"], Some(pin), 0);
    assert_eq!(fresh["compared_rows"], 8);
    assert_eq!(fresh["snapshot"]["pin_checked"], true);
    let dotted = run(root, &["././src/./app.py", "./export"], Some(pin), 0);
    assert_eq!(dotted, fresh);
    for file in ["src/app.py", "export", "m", "r"] {
        let path = root.join(file);
        let mut bytes = fs::read(&path).unwrap();
        bytes.push(b' ');
        fs::write(&path, &bytes).unwrap();
        let drift = run(root, INPUTS, Some(pin), 2);
        assert_eq!(drift["compared_rows"], 0);
        assert_eq!(drift["observations_verdict"], "inconclusive");
        assert_eq!(drift["model_verdict"], "verified");
        assert!(drift["error"]
            .as_str()
            .unwrap()
            .contains("snapshot changed"));
        bytes.pop();
        fs::write(path, bytes).unwrap();
    }
    fs::copy(root.join("export"), root.join("alias")).unwrap();
    for files in [
        &["src/app.py", "alias"][..],
        &["src/app.py"],
        &["src/app.py", "export", "alias"],
    ] {
        assert_eq!(run(root, files, Some(pin), 2)["compared_rows"], 0);
    }
    fs::remove_file(root.join("export")).unwrap();
    assert_eq!(run(root, INPUTS, Some(pin), 2)["compared_rows"], 0);
}

#[test]
fn refuse_ambiguous_missing_oversized_or_indirect_inputs() {
    let tmp = fixture();
    let root = tmp.path();
    let big = fs::File::create(root.join("large")).unwrap();
    big.set_len(8 * 1024 * 1024).unwrap();
    for files in [
        &["export", "export"][..],
        &["src/app.py", "src/./app.py"],
        &["."],
        &["././"],
        &["src"],
        &["./src"],
        &["missing"],
        &["./src/../export"],
        &["../export"],
        &["large", "export"],
        &[root.join("export").to_str().unwrap()],
    ] {
        let report = run(root, files, None, 2);
        assert!(report.get("snapshot").is_none());
        assert_eq!(report["compared_rows"], 0);
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(root.join("src"), root.join("indirect")).unwrap();
        std::os::unix::fs::symlink("export", root.join("link")).unwrap();
        for path in ["indirect/app.py", "./indirect/app.py", "./link"] {
            let report = run(root, &[path], None, 2);
            assert_eq!(report["compared_rows"], 0);
            assert!(report["error"].as_str().unwrap().contains("symlink"));
        }
    }
}

#[test]
fn dotted_aliases_are_duplicates() {
    let tmp = fixture();
    let paths = ["./src/app.py", "src/./app.py"];
    let report = run(tmp.path(), &paths, None, 2);
    assert_eq!(report["compared_rows"], 0);
    assert!(report["error"]
        .as_str()
        .unwrap()
        .contains("duplicate observation input src/app.py"));
}

#[test]
fn aggregate_limits_include_all_dotted_inputs() {
    let tmp = fixture();
    let root = tmp.path();
    let files: Vec<_> = (0..129).map(|i| format!("./file{i}")).collect();
    for file in &files {
        fs::write(root.join(file), []).unwrap();
    }
    let paths: Vec<_> = files.iter().map(String::as_str).collect();
    let large = fs::File::create(root.join("file0")).unwrap();
    large.set_len(8 * 1024 * 1024).unwrap();
    let exact = run(root, &paths[..128], None, 0);
    assert_eq!(exact["compared_rows"], 8);
    assert_eq!(
        exact["snapshot"]["inputs_blake3"]
            .as_object()
            .unwrap()
            .len(),
        128
    );
    assert_eq!(run(root, &paths, None, 2)["compared_rows"], 0);
    fs::write(root.join("file127"), b"x").unwrap();
    assert_eq!(run(root, &paths[..128], None, 2)["compared_rows"], 0);
}

#[test]
fn stale_rows_never_hide_an_independent_model_failure() {
    let tmp = fixture();
    let root = tmp.path();
    let first = run(root, INPUTS, None, 0);
    let pin = first["snapshot"]["blake3"].as_str().unwrap();
    let path = root.join("m");
    let mut doc: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    doc["initial"] = json!("breach");
    fs::write(path, doc.to_string()).unwrap();
    let report = run(root, INPUTS, Some(pin), 2);
    assert_eq!(report["compared_rows"], 0);
    assert_eq!(report["model_verdict"], "counterexample");
    assert_eq!(report["witness"]["forbidden"], "breach");
    assert_eq!(report["observations_verdict"], "inconclusive");
    let path = root.join("r");
    let mut doc: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    doc["transitions"][0]["to"] = json!("breach");
    fs::write(path, doc.to_string()).unwrap();
    let observed = run(root, INPUTS, None, 1);
    assert_eq!(observed["mismatched_rows"], 1);
    assert_eq!(observed["observations_verdict"], "counterexample");
}

#[test]
fn never_ignore_snapshot_flags_outside_comparison_mode() {
    let valid = "0".repeat(64);
    for flag in ["--observation-input", "--expect-snapshot-blake3"] {
        for mode in [
            &[][..],
            &["--model", "m"],
            &["--workspace"],
            &["--claim-policy"],
            &["--trusted-lean", "x", "--theorem", "x"],
            &["--inspect-certificate", "x"],
            &["x.c"],
        ] {
            let output = Command::new(env!("CARGO_BIN_EXE_nit"))
                .arg("verify")
                .args(mode)
                .args([flag, &valid, "--json"])
                .output()
                .unwrap();
            assert_eq!(output.status.code(), Some(2), "{mode:?} {flag}");
            assert!(output.stdout.is_empty(), "{output:?}");
        }
    }
    for flags in [
        &["--observation-input", ""][..],
        &["--expect-snapshot-blake3", valid.as_str()],
        &[
            "--observation-input",
            "export",
            "--expect-snapshot-blake3",
            "no",
        ],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_nit"))
            .args(["verify", "--model", "m", "--observations", "r", "--json"])
            .args(flags)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
    }
}

#[test]
fn changed_start_fails_without_a_row_difference_and_invalidates_an_older_pin() {
    let tmp = fixture();
    let root = tmp.path();
    let path = root.join("r");
    let mut rows: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    rows["version"] = json!(2);
    rows["initial"] = json!("unpaid");
    fs::write(&path, rows.to_string()).unwrap();
    let good = run(root, INPUTS, None, 0);
    assert_eq!(good["observed_initial"], good["initial"]);
    rows["initial"] = json!("paid");
    fs::write(&path, rows.to_string()).unwrap();
    let changed = run(root, INPUTS, None, 1);
    assert_eq!(changed["observed_initial"], "paid");
    assert_eq!(changed["initial"], "unpaid");
    assert_eq!(changed["model_verdict"], "verified");
    assert_eq!(changed["observations_verdict"], "counterexample");
    assert_eq!(changed["compared_rows"], 8);
    assert_eq!(changed["mismatched_rows"], 0);
    let stale = run(root, INPUTS, good["snapshot"]["blake3"].as_str(), 2);
    assert!(stale.get("observed_initial").is_none());
    assert_eq!(stale["compared_rows"], 0);
}

#[test]
fn missing_invalid_and_unpinned_rows_preserve_the_same_independent_evidence() {
    for failing in [false, true] {
        let tmp = fixture();
        let root = tmp.path();
        let path = root.join("m");
        let mut doc: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        if failing {
            doc["initial"] = json!("breach");
            fs::write(path, doc.to_string()).unwrap();
        }
        let base = run(root, INPUTS, None, i32::from(failing));
        let stale = run(root, INPUTS, Some(&"0".repeat(64)), 2);
        let rows = root.join("r");
        fs::write(&rows, r#"{"version":3}"#).unwrap();
        let invalid = run(root, &[], None, 2);
        let pinned = run(root, INPUTS, Some(&"0".repeat(64)), 2);
        fs::remove_file(&rows).unwrap();
        let missing = run(root, &[], None, 2);
        let missing_pinned = run(root, INPUTS, Some(&"0".repeat(64)), 2);
        assert!(missing["observations_blake3"].is_null());
        assert!(missing_pinned.get("snapshot").is_none());
        fs::File::create(&rows)
            .unwrap()
            .set_len((8 << 20) + 1)
            .unwrap();
        let oversized = run(root, INPUTS, None, 2);
        for report in [stale, invalid, pinned, missing, missing_pinned, oversized] {
            assert_eq!(report["model_verdict"], base["model_verdict"]);
            assert_eq!(report["model_blake3"], base["model_blake3"]);
            assert_eq!(report["witness"], base["witness"]);
            assert_eq!(report["observations_verdict"], "inconclusive");
            assert_eq!(report["compared_rows"], 0);
            assert!(report["error"].is_string());
        }
    }
}
