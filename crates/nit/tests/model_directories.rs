//! End-to-end checks for explicit, non-recursive model directory verification.
use serde_json::{json, Value};
use std::{fs, path::Path, process::Command};

fn model(target: &str) -> String {
    json!({
        "version": 1,
        "initial": "queued",
        "states": ["queued", "review", "breach"],
        "events": ["advance"],
        "forbidden": ["breach"],
        "transitions": [
            {"from": "queued", "event": "advance", "to": "review"},
            {"from": "review", "event": "advance", "to": target},
            {"from": "breach", "event": "advance", "to": "breach"}
        ]
    })
    .to_string()
}

fn verify(root: &Path, args: &[&str], exit: i32) -> Value {
    let out = Command::new(env!("CARGO_BIN_EXE_nit"))
        .current_dir(root)
        .arg("verify")
        .args(args)
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(exit), "{args:?}: {out:?}");
    let report: Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|err| panic!("expected a JSON report: {err}: {out:?}"));
    assert_eq!(
        report["verdict"],
        ["verified", "counterexample", "inconclusive"][exit as usize],
        "{report}"
    );
    report
}

fn counts(batch: &Value, verified: usize, counterexamples: usize, inconclusive: usize) {
    assert_eq!(batch["verified"], verified, "{batch}");
    assert_eq!(batch["counterexamples"], counterexamples, "{batch}");
    assert_eq!(batch["inconclusive"], inconclusive, "{batch}");
    assert_eq!(
        batch["models"].as_array().unwrap().len(),
        verified + counterexamples + inconclusive
    );
}

#[test]
fn respects_root_order_then_filename_order_and_only_direct_model_files() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir_all(root.join("z group/nested")).unwrap();
    fs::create_dir(root.join("a")).unwrap();
    let paths = [
        "z group/a.nit-model.json",
        "z group/z.nit-model.json",
        "a/a.nit-model.json",
    ];
    for path in paths.iter().rev() {
        fs::write(root.join(path), model("queued")).unwrap();
    }
    for ignored in [
        "outside.nit-model.json",
        "z group/nested/wrong.nit-model.json",
        "z group/stale.nit-model.json.bak",
        "z group/rows.json",
        "a/notes.txt",
    ] {
        fs::write(root.join(ignored), "not a model").unwrap();
    }
    let args = ["--model-dir", "z group", "--model-dir", "a"];
    let report = verify(root, &args, 0);
    counts(&report, 3, 0, 0);
    let single = verify(root, &["--model", paths[0]], 0);
    for (entry, path) in report["models"].as_array().unwrap().iter().zip(paths) {
        assert!(
            Path::new(entry["path"].as_str().unwrap()).ends_with(path),
            "{entry}"
        );
        assert_eq!(entry["report"], single);
        assert!(entry["error"].is_null());
    }
    assert_eq!(verify(root, &args, 0), report);
}

#[test]
fn inconclusive_takes_precedence_without_losing_valid_reports_or_witnesses() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir(root.join("orders")).unwrap();
    let args = ["--model-dir", "orders"];
    let bad = "orders/a.nit-model.json";
    let malformed = "orders/b.nit-model.json";
    let good = "orders/c.nit-model.json";
    fs::write(root.join(bad), model("breach")).unwrap();
    fs::write(root.join(good), model("review")).unwrap();
    let counterexample = verify(root, &args, 1);
    counts(&counterexample, 1, 1, 0);
    let witness = &counterexample["models"][0]["report"]["witness"];
    assert_eq!(witness["events"], json!(["advance", "advance"]));
    assert_eq!(witness["forbidden"], "breach");

    for invalid in ["{", &model("undeclared")] {
        fs::write(root.join(malformed), invalid).unwrap();
        let mixed = verify(root, &args, 2);
        counts(&mixed, 1, 1, 1);
        let rows = &mixed["models"];
        for (i, path, exit) in [(0, bad, 1), (1, malformed, 2), (2, good, 0)] {
            assert_eq!(rows[i]["report"], verify(root, &["--model", path], exit));
        }
        assert_eq!(rows[1]["report"]["verdict"], "inconclusive");
        assert!(rows[1]["report"]["error"].is_string());
    }
}

// A directory setup failure may be returned before any models are checked.
// If it is reported in the batch, it must be counted and explained.
fn inconclusive(root: &Path, args: &[&str]) {
    let report = verify(root, args, 2);
    if let Some(reason) = report["reason"].as_str() {
        assert!(!reason.trim().is_empty());
    } else {
        assert!(report["inconclusive"].as_u64().unwrap() > 0, "{report}");
        assert!(
            report["models"].as_array().unwrap().iter().any(|entry| {
                entry["error"]
                    .as_str()
                    .is_some_and(|reason| !reason.is_empty())
                    || entry["report"]["verdict"] == "inconclusive"
            }),
            "{report}"
        );
    }
}

#[test]
fn every_requested_root_must_contain_a_direct_model() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir(root.join("good")).unwrap();
    fs::write(root.join("good/m.nit-model.json"), model("queued")).unwrap();
    fs::create_dir(root.join("empty")).unwrap();
    fs::create_dir_all(root.join("other/sub")).unwrap();
    fs::write(root.join("other/sub/m.nit-model.json"), model("queued")).unwrap();
    fs::write(root.join("other/ordinary.json"), model("queued")).unwrap();
    for invalid in ["missing", "empty", "other", "good/m.nit-model.json"] {
        inconclusive(root, &["--model-dir", invalid]);
        inconclusive(root, &["--model-dir", "good", "--model-dir", invalid]);
    }
}

#[test]
fn oversized_and_nonregular_matches_cannot_be_ignored_or_truncated() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir(root.join("models")).unwrap();
    fs::write(root.join("models/good.nit-model.json"), model("queued")).unwrap();
    let path = root.join("models/other.nit-model.json");
    fs::create_dir(&path).unwrap();
    inconclusive(root, &["--model-dir", "models"]);
    fs::remove_dir(&path).unwrap();

    // A truncated reader would see a complete, valid model plus whitespace.
    let mut oversized = model("review").into_bytes();
    oversized.resize(8 * 1024 * 1024 + 1, b' ');
    fs::write(path, oversized).unwrap();
    inconclusive(root, &["--model-dir", "models"]);
}

#[cfg(unix)]
#[test]
fn reject_symlinked_roots_and_matching_entries_even_when_the_targets_are_valid() {
    use std::os::unix::fs::symlink;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir(root.join("direct")).unwrap();
    fs::write(root.join("direct/good.nit-model.json"), model("queued")).unwrap();
    symlink("direct", root.join("alias")).unwrap();
    for spelling in ["alias", "alias/", "alias/.", "alias//./"] {
        inconclusive(root, &["--model-dir", spelling]);
    }
    let alias = root.join("direct/alias.nit-model.json");
    for target in ["good.nit-model.json", "missing.nit-model.json"] {
        symlink(target, &alias).unwrap();
        inconclusive(root, &["--model-dir", "direct"]);
        fs::remove_file(&alias).unwrap();
    }
}

#[test]
fn reject_other_modes_and_their_companions_at_argument_parsing() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::write(root.join("m.nit-model.json"), model("queued")).unwrap();
    let pin = "0".repeat(64);
    // Pass each companion alone too. A mode-level conflict can otherwise
    // waive a required flag and leave an ignored companion on the command.
    for extra in [
        &["--model", "m.nit-model.json"][..],
        &["proof.c"],
        &["proof.c", "source.c"],
        &["--reject", "wrong.c", "--property", "main.assertion.1"],
        &["--reject", "wrong.c"],
        &["--property", "main.assertion.1"],
        &["--unwind", "16"],
        &["--timeout", "60"],
        &["--workspace"],
        &["--branch-certificate"],
        &["--workspace", "--branch-certificate"],
        &["--inspect-certificate", "proof.json"],
        &["--observations", "rows.json"],
        &["--observation-input", "app.py"],
        &["--expect-snapshot-blake3", pin.as_str()],
        &["--trusted-lean", "T.lean", "--theorem", "T.ok"],
        &["--trusted-lean", "T.lean"],
        &["--theorem", "T.ok"],
        &["--expect-source-blake3", pin.as_str()],
        &["--claim-policy"],
    ] {
        // No --json here, since it independently conflicts with branch output.
        let out = Command::new(env!("CARGO_BIN_EXE_nit"))
            .current_dir(root)
            .args(["verify", "--model-dir", "."])
            .args(extra)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{extra:?}: {out:?}");
        assert!(out.stdout.is_empty(), "{extra:?}: {out:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("Usage:"), "{extra:?}: {stderr}");
    }
}

#[test]
fn aliases_of_one_directory_do_not_duplicate_the_results() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir(root.join("one")).unwrap();
    fs::write(root.join("one/m.nit-model.json"), model("review")).unwrap();
    inconclusive(root, &["--model-dir", "one", "--model-dir", "./one"]);
}

#[test]
fn text_output_lists_each_model_and_keeps_the_failure_exit_code() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::write(root.join("old.nit-model.json"), model("breach")).unwrap();
    fs::write(root.join("new.nit-model.json"), model("queued")).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_nit"))
        .current_dir(root)
        .args(["verify", "--model-dir", "."])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("old.nit-model.json"), "{text}");
    assert!(text.contains("new.nit-model.json"), "{text}");
    assert!(text.contains("advance"), "{text}");
}

#[cfg(unix)]
#[test]
fn a_closed_output_pipe_fails_without_panicking_or_retrying_json() {
    use std::process::Stdio;
    let temp = tempfile::tempdir().unwrap();
    // Point stdout at a pipe whose reader has already exited.
    let mut sink = Command::new("true").stdin(Stdio::piped()).spawn().unwrap();
    let pipe = sink.stdin.take().unwrap();
    sink.wait().unwrap();
    fs::write(temp.path().join("a.nit-model.json"), model("queued")).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_nit"))
        .current_dir(temp.path())
        .args(["verify", "--model-dir", ".", "--json"])
        .stdout(Stdio::from(pipe))
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let diagnostic = String::from_utf8(out.stderr).unwrap();
    assert!(
        diagnostic.contains("Incomplete model report"),
        "{diagnostic}"
    );
    assert!(!diagnostic.contains("panicked"));
}

#[cfg(unix)]
#[test]
fn model_names_cannot_insert_extra_status_lines() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(
        temp.path().join("a\nVerified · other.nit-model.json"),
        model("queued"),
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_nit"))
        .current_dir(temp.path())
        .args(["verify", "--model-dir", "."])
        .output()
        .unwrap();
    assert!(out.status.success());
    let result = String::from_utf8(out.stdout).unwrap();
    assert_eq!(result.lines().count(), 3, "{result}");
}
