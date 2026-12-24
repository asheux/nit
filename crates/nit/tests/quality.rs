use serde_json::Value;
use std::{fs, path::Path, process::Command};

fn git(root: &Path, args: &[&str]) {
    let output = Command::new("git")
        .current_dir(root)
        .args([
            "-c",
            "user.name=Nit Test",
            "-c",
            "user.email=nit@example.invalid",
            "-c",
            "commit.gpgSign=false",
            "-c",
            "core.hooksPath=unused-hooks",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn review(root: &Path, args: &[&str]) -> Value {
    let out = Command::new(env!("CARGO_BIN_EXE_nit"))
        .current_dir(root)
        .args(["quality", "--json"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn git_review_focuses_on_changed_functions_and_untracked_source() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q"]);
    let name = "a file.rs";
    let code = "fn keep(x: bool) { if x { if x { if x { return; } } } }\nfn touched() {}\n";
    fs::write(root.join(name), code).unwrap();
    git(root, &["add", "--", name]);
    git(root, &["commit", "-qm", "baseline"]);
    let updated = code.replace("touched() {}", "touched(x: bool) { if x { return; } }");
    fs::write(root.join(name), &updated).unwrap();
    git(root, &["add", "--", name]);
    fs::write(root.join("new.py"), "def f(n):\n    return n\n").unwrap();
    fs::write(root.join("bad.rs"), "fn broken( {").unwrap();
    let result = review(root, &[]);
    assert_eq!(result["functions_considered"], 2);
    assert_eq!(result["candidates"][0]["path"], name);
    assert_eq!(result["candidates"][0]["start_line"], 2);
    assert_eq!(result["candidates"][1]["path"], "new.py");
    assert_eq!(result["skipped"][0]["reason"], "syntax error");
    let all = review(root, &[name, "--limit", "1"]);
    assert_eq!(all["functions_considered"], 2);
    assert_eq!(all["candidates"].as_array().unwrap().len(), 1);
    assert_eq!(all["candidates"][0]["start_line"], 1);
    // An unstaged change to a different function should join the staged one.
    fs::write(root.join(name), updated.replace("if x", "if !x")).unwrap();
    assert_eq!(review(root, &[])["functions_considered"], 3);
}

#[test]
fn individual_files_work_without_git_and_skips_are_explicit() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("a.rs"), "fn a() {}").unwrap();
    fs::write(root.join("data.unknown"), "test").unwrap();
    fs::write(root.join("big.rs"), vec![b'x'; 1024 * 1024 + 1]).unwrap();
    let result = review(root, &["a.rs", "missing.rs", "data.unknown", "big.rs"]);
    assert_eq!(result["scope"], "whole_files");
    assert_eq!(result["functions_considered"], 1);
    assert_eq!(result["skipped"].as_array().unwrap().len(), 3);
    assert!(result.get("verdict").is_none());
}

#[test]
#[ignore = "requires CBMC 6.x"]
fn equally_complex_functions_can_disagree_on_a_boundary() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let good = include_str!("../../../examples/verification/fits.c");
    fs::write(root.join("ok.c"), good).unwrap();
    fs::write(
        root.join("off.c"),
        good.replace("requested <=", "requested <"),
    )
    .unwrap();
    fs::write(
        root.join("reserve.c"),
        include_str!("../../../examples/verification/reserve.c"),
    )
    .unwrap();
    let result = review(root, &["ok.c", "off.c"]);
    let rows = result["candidates"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    for key in [
        "control_flow_nodes",
        "nesting_weighted_flow",
        "max_syntax_depth",
    ] {
        assert_eq!(rows[0][key], rows[1][key]);
    }
    for (file, expected) in [("ok.c", 0), ("off.c", 1)] {
        let out = Command::new(env!("CARGO_BIN_EXE_nit"))
            .current_dir(root)
            .args(["verify", "reserve.c", file])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(expected), "{out:#?}");
    }
}

#[test]
fn git_review_prioritizes_a_boundary_change_and_redacts_literals() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let sub = root.join("sub");
    fs::create_dir(&sub).unwrap();
    git(root, &["init", "-q"]);
    let name = "check [1].c";
    let code = include_str!("../../../examples/verification/fits.c");
    fs::write(sub.join(name), code).unwrap();
    let old = "fn f(a: bool) { if a { if a { if a { return; } } } }\n";
    fs::write(sub.join("large.rs"), old).unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "baseline"]);
    fs::write(sub.join(name), code.replace("requested <=", "requested <")).unwrap();
    fs::write(sub.join("large.rs"), old.replace("if a", "if !a")).unwrap();
    let result = review(&sub, &["--limit", "1"]);
    assert_eq!(result["functions_considered"], 2, "{result}");
    assert_eq!(result["candidates"][0]["path"], name);
    let delta = &result["candidates"][0]["substitutions"][0];
    assert_eq!(delta["kind"], "comparison", "{result}");
    assert_eq!(delta["before_operator"], "<=");
    assert_eq!(delta["after_operator"], "<");
    assert_eq!(delta["after_line"], 2);
    fs::write(
        sub.join(name),
        code.replace("requested <=", "requested /* <= */ <="),
    )
    .unwrap();
    fs::write(
        sub.join("large.rs"),
        old.replace("return;", "return 728965;"),
    )
    .unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "update"]);
    fs::write(
        sub.join("large.rs"),
        old.replace("return;", "return 728967;"),
    )
    .unwrap();
    let result = review(&sub, &[]);
    assert_eq!(
        result["candidates"][0]["substitutions"][0]["kind"], "literal",
        "{result}"
    );
    assert!(!result.to_string().contains("72896"));
}

#[test]
fn large_generated_patches_and_merged_context_do_not_hide_changed_source() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q"]);
    git(root, &["config", "diff.interHunkContext", "10"]);
    let old = "fn first() -> i32 { 1 }\nfn untouched() {}\nfn last() -> i32 { 2 }\n";
    fs::write(root.join("z.rs"), old).unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "start"]);
    fs::write(
        root.join("z.rs"),
        old.replace("1 }", "3 }").replace("2 }", "4 }"),
    )
    .unwrap();
    for i in 0..65 {
        fs::write(root.join(format!("a{i}.generated.rs")), old).unwrap();
    }
    let report = review(root, &[]);
    assert_eq!(report["files_over_limit"], 2);
    assert_eq!(report["functions_considered"], 2);
    assert_eq!(report["candidates"][0]["path"], "z.rs");
    assert_eq!(report["skipped"][0]["reason"], "generated or minified file");
}

// APFS rejects invalid UTF-8 before Git can see the path.
#[cfg(target_os = "linux")]
#[test]
fn invalid_git_path_does_not_suppress_review_of_other_files() {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q"]);
    fs::write(root.join(OsStr::from_bytes(b"bad\xff.rs")), "fn f() {}").unwrap();
    fs::write(root.join("ok.rs"), "fn g() {}").unwrap();
    let report = review(root, &[]);
    assert_eq!(report["non_utf8_paths"], 1);
    assert_eq!(report["functions_considered"], 1);
}
