use nit_verify::{Plan, Verdict};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

fn example(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/verification")
        .join(name)
}

fn run(harness: &Path, files: &[PathBuf], expected: Verdict) -> nit_verify::Report {
    let report = Plan::new(harness, files, 16, 60)
        .unwrap()
        .verify(&AtomicBool::new(false));
    assert_eq!(report.verdict, expected, "{report:#?}");
    report
}

#[test]
#[ignore = "requires CBMC 6.x"]
fn cbmc() {
    let harness = example("reserve.c");
    run(&harness, &[example("fits.c")], Verdict::Verified);
    let report = run(&harness, &[example("overflow.c")], Verdict::Counterexample);
    assert!(report.checks.iter().any(|c| !c.witness.is_empty()));
    run(&example("index.cpp"), &[], Verdict::Verified);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("negative.c");
    for body in [
        "return 0;",
        "__CPROVER_assume(0); __CPROVER_assert(0, \"dead\");",
        "int i=0; while(i<64) i++; __CPROVER_assert(i==64, \"loop\");",
        "bad syntax",
    ] {
        std::fs::write(&path, format!("int main(void){{{body}}}")).unwrap();
        run(&path, &[], Verdict::Inconclusive);
    }
}

#[test]
#[ignore = "requires CBMC 6.x"]
fn cbmc_cpp_helper_with_argument_types_in_coverage() {
    let dir = tempfile::tempdir().unwrap();
    let harness = dir.path().join("board.cpp");
    std::fs::write(
        &harness,
        r#"
        unsigned nondet_uint();
        static bool occupied(unsigned board, int x, int y) {
            return (board >> (5 * y + x)) & 1u;
        }
        int main() {
            unsigned board = nondet_uint();
            int x = nondet_uint() % 5, y = nondet_uint() % 5;
            __CPROVER_assert(occupied(board, x, y) == ((board & (1u << (x + 5*y))) != 0), "cell");
        }
    "#,
    )
    .unwrap();
    let report = run(&harness, &[], Verdict::Verified);
    assert!(report
        .checks
        .iter()
        .any(|c| c.location.contains("occupied")));
}

#[test]
#[ignore = "requires CBMC 6.x"]
fn missing_implementation_cannot_supply_a_failure_trace() {
    let report = run(&example("reserve.c"), &[], Verdict::Inconclusive);
    assert_eq!(report.reason, "missing function body: fits");
    assert!(report.checks.is_empty());
}

#[test]
#[ignore = "requires Kani 0.69"]
fn kani() {
    let production = Path::new(env!("CARGO_MANIFEST_DIR")).join("../nit-tui/src/swarm/capacity.rs");
    run(&example("swarm_size.rs"), &[production], Verdict::Verified);
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("negative.rs");
    for (body, expected) in [
        (
            "let x:u8=kani::any(); assert!(x < 255);",
            Verdict::Counterexample,
        ),
        (
            "let x:u8=kani::any(); kani::assume(x<2); kani::assume(x>3); assert!(x==0);",
            Verdict::Inconclusive,
        ),
        ("", Verdict::Inconclusive),
    ] {
        std::fs::write(&file, format!("#[kani::proof] fn example(){{{body}}}")).unwrap();
        run(&file, &[], expected);
    }
}

#[test]
#[ignore = "requires Kani 0.69"]
fn kani_keeps_a_conservation_failure_that_blocks_later_assertions() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("transfer.rs");
    std::fs::write(
        &file,
        r#"#[kani::proof] fn transfer() {
            let before: u8 = kani::any();
            let amount: u8 = kani::any();
            if amount > 0 && amount <= before {
                let remaining = before - amount;
                let delivered = amount - 1;
                assert!(u16::from(remaining) + u16::from(delivered) == u16::from(before), "fuel conserved");
                assert!(delivered == amount, "delivery");
            }
        }"#,
    ).unwrap();
    let report = run(&file, &[], Verdict::Counterexample);
    assert!(report
        .checks
        .iter()
        .any(|c| c.status == "FAILURE" && c.description.contains("fuel conserved")));
}

#[test]
#[ignore = "requires Kani 0.69"]
fn kani_distinguishes_assertion_messages_from_actual_unwinding_failures() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("bounds.rs");
    std::fs::write(
        &file,
        r#"#[kani::proof] fn demo() {
            let x:u32 = kani::any();
            assert!(x != 23, "unwinding assertion");
        }"#,
    )
    .unwrap();
    let failure = run(&file, &[], Verdict::Counterexample);
    assert!(failure
        .checks
        .iter()
        .any(|c| c.status == "FAILURE" && c.description.contains("unwinding assertion")));
    for body in [
        "let mut i=0; while i<x { i+=1; } assert!(i==x);",
        "fn down(n:u32)->u32 { if n==0 {0} else {down(n-1)} } assert!(down(x)==0);",
    ] {
        std::fs::write(
            &file,
            format!("#[kani::proof] fn demo(){{let x:u32=kani::any(); {body}}}"),
        )
        .unwrap();
        let report = run(&file, &[], Verdict::Inconclusive);
        assert_eq!(report.reason, "insufficient loop or recursion bound");
    }
}

#[test]
fn cancels_before_spawning_a_checker() {
    let report = Plan::new(&example("reserve.c"), &[], 1, 1)
        .unwrap()
        .verify(&AtomicBool::new(true));
    assert_eq!(report.verdict, Verdict::Inconclusive);
    assert!(report.reason.contains("cancelled"));
}

#[test]
fn rejects_invalid_scope_bounds_and_ambiguous_inputs() {
    let harness = example("reserve.c");
    for (unwind, timeout) in [(0, 1), (1025, 3), (4, 0), (8, 601)] {
        assert!(Plan::new(&harness, &[], unwind, timeout).is_err());
    }
    assert!(Plan::new(&harness, std::slice::from_ref(&harness), 16, 3).is_err());
    assert!(Plan::new(&harness, &[example("swarm_size.rs")], 16, 3).is_err());
    let plan = Plan::new(&harness, &[example("fits.c")], 16, 3).unwrap();
    assert!(plan.within(&example("")));
    assert!(!plan.within(tempfile::tempdir().unwrap().path()));
}

#[test]
fn refuses_replaced_harness_without_running_the_checker() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("pinned.rs");
    std::fs::write(&path, "reviewed harness").unwrap();
    let plan = Plan::new(&path, &[], 16, 3).unwrap();
    std::fs::write(&path, "weaker harness").unwrap();
    let report = plan.verify(&AtomicBool::new(false));
    assert_eq!(report.verdict, Verdict::Inconclusive);
    assert!(report.reason.contains("harness changed"));
}

#[cfg(unix)]
#[test]
fn only_matching_snapshots_launch_cbmc_and_kani() {
    use std::{env, fs, os::unix::fs::PermissionsExt, process::Command};

    // Isolate PATH from the rest of the parallel test suite.
    let Some(root) = env::var_os("NIT_VERIFY_SNAPSHOT_FIXTURE") else {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        for tool in ["cbmc", "kani"] {
            let path = root.join(tool);
            fs::write(
                &path,
                format!("#!/bin/sh\necho launch >> \"$HOME/{tool}.log\"\nexit 2\n"),
            )
            .unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let status = Command::new(env::current_exe().unwrap())
            .args(["--exact", "only_matching_snapshots_launch_cbmc_and_kani"])
            .env("NIT_VERIFY_SNAPSHOT_FIXTURE", root)
            .env("HOME", root)
            .env("PATH", root)
            .status()
            .unwrap();
        assert!(status.success());
        for tool in ["cbmc", "kani"] {
            assert_eq!(
                fs::read_to_string(root.join(format!("{tool}.log"))).unwrap(),
                "launch\n"
            );
        }
        return;
    };

    let root = PathBuf::from(root);
    let cancel = AtomicBool::new(false);
    for (tool, ext) in [("cbmc", "c"), ("kani", "rs")] {
        let harness = root.join(format!("proof.{ext}"));
        let source = root.join(format!("input.{ext}"));
        fs::write(&harness, "reviewed").unwrap();
        fs::write(&source, "A").unwrap();
        let plan = Plan::new(&harness, std::slice::from_ref(&source), 16, 5).unwrap();
        let expected = plan.input_fingerprint().unwrap();
        fs::write(&source, "B").unwrap();
        let report = plan.verify_snapshot(&cancel, &expected);
        assert_eq!(report.verdict, Verdict::Inconclusive);
        assert_eq!(report.reason, "proof inputs changed before checker launch");
        assert_eq!(report.inputs_blake3, plan.input_fingerprint().unwrap());
        assert!(report.checks.is_empty());
        assert!(!root.join(format!("{tool}.log")).exists());

        // Restoring the expected bytes must reach the fake checker.
        fs::write(&source, "A").unwrap();
        let report = plan.verify_snapshot(&cancel, &expected);
        assert!(
            report.reason.contains(&format!("{tool} exited 2")),
            "{report:?}"
        );
    }
}

#[test]
#[ignore = "requires CBMC 6.x"]
fn late_change_invalidates_a_finished_proof() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("implementation.c");
    std::fs::copy(example("fits.c"), &source).unwrap();
    let plan = Plan::new(&example("reserve.c"), std::slice::from_ref(&source), 16, 30).unwrap();
    let mut report = plan.verify(&AtomicBool::new(false));
    assert_eq!(report.verdict, Verdict::Verified);
    std::fs::copy(example("overflow.c"), &source).unwrap();
    plan.revalidate(&mut report);
    assert_eq!(report.verdict, Verdict::Inconclusive);
}

#[cfg(unix)]
#[test]
fn redirected_parent_directory_invalidates_the_plan() {
    use std::{fs, os::unix::fs::symlink};
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for version in ["v1", "v2"] {
        fs::create_dir(dir.join(version)).unwrap();
        fs::write(dir.join(version).join("impl.c"), version).unwrap();
    }
    let current = dir.join("current");
    symlink("v1", &current).unwrap();
    let harness = dir.join("harness.c");
    fs::copy(example("reserve.c"), &harness).unwrap();
    let plan = Plan::new(&harness, &[current.join("impl.c")], 16, 30).unwrap();
    assert!(plan.within(dir));
    fs::remove_file(&current).unwrap();
    symlink("v2", current).unwrap();
    assert!(!plan.within(dir));
    let report = plan.verify(&AtomicBool::new(false));
    assert_eq!(report.verdict, Verdict::Inconclusive);
    assert!(report.reason.contains("redirected: impl.c"), "{report:?}");
}
