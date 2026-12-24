use std::process::Command;

fn nit() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_nit"));
    cmd.current_dir(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../examples/verification"
    ));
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
