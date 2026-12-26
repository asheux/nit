use serde_json::{json, Value};
use std::{fs, path::Path, process::Command};

fn scan(root: &Path, exit: i32, status: &str) -> Value {
    let out = Command::new(env!("CARGO_BIN_EXE_nit"))
        .current_dir(root)
        .args(["verify", "--workspace", "--json"])
        .output()
        .unwrap();
    let report: Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|err| panic!("expected a JSON report: {err}: {out:?}"));
    assert_eq!(out.status.code(), Some(exit), "{report}");
    assert_eq!(report["status"], status, "{report}");
    assert_eq!(report["implementation_proof_run"], false);
    assert_eq!(report["observations_compared"], false);
    report
}

#[test]
fn mixed_workspace_reports_each_language_and_rechecks_changed_guards() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    fs::create_dir(&src).unwrap();
    let cases = [
        ("rust", "order.rs", "fn check(qty: i32) { if qty > 0 && qty < 100 {} }"),
        ("go", "order.go", "package order\nfunc check(qty int) { if qty > 0 && qty < 100 {} }\n"),
        ("c", "order.c", "void check(int qty) { if (qty > 0 && qty < 100) {} }"),
        ("cpp", "order.cpp", "void check(int qty) { if (qty > 0 && qty < 100) {} }"),
        ("java", "Order.java", "class Order { void check(int qty) { if (qty > 0 && qty < 100) {} } }"),
        ("csharp", "Order.cs", "class Order { void Check(int qty) { if (qty > 0 && qty < 100) {} } }"),
        ("javascript", "order.js", "function check(qty) { if (qty > 0 && qty < 100) {} }"),
        ("typescript", "order.ts", "function check(qty: number) { if (qty > 0 && qty < 100) {} }"),
        ("tsx", "Order.tsx", "function Order(qty: number) { if (qty > 0 && qty < 100) return <span/>; return null; }"),
        ("python", "order.py", "from pathlib import Path\nPath('executed').touch()\ndef check(qty):\n    if qty > 0 and qty < 100:\n        pass\n"),
        ("php", "order.php", "<?php function check($qty) { if ($qty > 0 && $qty < 100) {} }"),
        ("ruby", "order.rb", "def check(qty)\n  if qty > 0 && qty < 100\n    return true\n  end\nend\n"),
        ("kotlin", "order.kt", "fun check(qty: Int) { if (qty > 0 && qty < 100) {} }"),
        ("swift", "order.swift", "func check(_ qty: Int) { if qty > 0 && qty < 100 {} }"),
        ("lua", "order.lua", "function check(qty) if qty > 0 and qty < 100 then return true end end"),
        ("zig", "order.zig", "fn check(qty: i32) void { if (qty > 0 and qty < 100) {} }"),
    ];
    for (upper, exit, status) in [("< 100", 0, "checked"), ("< 0", 1, "findings")] {
        let constant = usize::from(upper == "< 0");
        for (_, name, code) in cases {
            fs::write(src.join(name), code.replace("< 100", upper)).unwrap();
        }
        let report = scan(dir.path(), exit, status);
        assert!(!dir.path().join("executed").exists());
        assert!(!src.join("executed").exists());
        let c = &report["coverage"];
        assert_eq!(c["visited"], cases.len());
        assert_eq!(c["parsed"], cases.len());
        assert_eq!(c["guards"], cases.len());
        assert_eq!(c["unmodeled_conditions"], 0, "{c}");
        assert_eq!(c["unmodeled_locations"], json!([]));
        assert_eq!(c["constant"], cases.len() * constant);
        assert_eq!(c["errors"], 0);
        assert_eq!(c["skipped"], 0);
        for (language, _, _) in cases {
            let counts = &c["languages"][language];
            assert_eq!(counts["parsed"], 1, "{language}: {c}");
            assert_eq!(counts["conditions"], 1, "{language}: {c}");
            assert_eq!(counts["constant"], constant, "{language}: {c}");
        }
        let checks = report["branch_certificate"]["payload"]["report"]["checks"]
            .as_array()
            .unwrap();
        assert_eq!(checks.len(), cases.len());
        for check in checks {
            let witnesses = check["witness"].as_array().unwrap();
            assert_eq!(witnesses.len(), 2 - constant);
            let has_outcome = |suffix| {
                witnesses
                    .iter()
                    .any(|w| w.as_str().unwrap().ends_with(suffix))
            };
            assert!(has_outcome("→ false"), "{check}");
            assert_eq!(has_outcome("→ true"), constant == 0, "{check}");
        }
    }
}

#[test]
fn no_sources_binary_files_and_parser_errors_are_distinguished() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    assert_eq!(scan(root, 2, "incomplete")["coverage"]["visited"], 0);
    fs::write(root.join("order.rs"), b"\0abc").unwrap();
    let skip = scan(root, 2, "incomplete");
    let c = &skip["coverage"];
    assert_eq!(c["skipped"], 1);
    assert_eq!(c["parsed"], 0);
    assert_eq!(c["errors"], 0);
    assert!(c["issues"][0].as_str().unwrap().contains("binary file"));
    fs::write(root.join("order.rs"), "fn incomplete(").unwrap();
    let broken = scan(root, 2, "incomplete");
    let c = &broken["coverage"];
    assert_eq!(c["errors"], 1);
    assert_eq!(c["parsed"], 0);
    assert_eq!(c["skipped"], 0);
    assert!(c["issues"][0].as_str().unwrap().contains("order.rs"));
}

#[test]
fn parser_gaps_report_location_without_claiming_a_counterexample() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let source = "#define API(name) __attribute__((export_name(name)))\nAPI(\"tick\") int tick(void) { return 1; }\n";
    fs::write(root.join("bridge.c"), source).unwrap();
    let incomplete = scan(root, 2, "incomplete");
    let warning = incomplete["coverage"]["issues"][0].as_str().unwrap();
    assert!(
        warning.starts_with("Parser warning · bridge.c:2:"),
        "{warning}"
    );
    assert!(incomplete["branch_certificate"].is_null());
    fs::write(
        root.join("render.c"),
        "void draw(int w) { if (w < 60 && w >= 60) {} }",
    )
    .unwrap();
    let report = scan(root, 1, "findings");
    assert_eq!(report["coverage"]["errors"], 1);
    assert_eq!(report["coverage"]["constant"], 1);
    assert_eq!(report["coverage"]["issues"][0], warning);
}

#[test]
fn unknown_extension_gets_text_checks_without_language_or_branch_claims() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("order.futurescript");
    fs::write(&source, "if (qty > 0 && qty < 0) {}\n").unwrap();
    let report = scan(dir.path(), 0, "checked");
    let c = &report["coverage"];
    assert_eq!(c["text_only"], 1);
    assert_eq!(c["parsed"], 0);
    assert_eq!(c["languages"], json!({}));
    assert_eq!(c["guards"], 0);
    assert_eq!(c["text_warnings"], 0);
    assert!(report["branch_certificate"].is_null());
    for (marker, code) in [
        ("<<<<<<< private_branch", "U+003C"),
        ("\u{202e}private_branch", "U+202E"),
    ] {
        fs::write(&source, format!("first line\n{marker}\n")).unwrap();
        let report = scan(dir.path(), 1, "findings");
        let c = &report["coverage"];
        assert_eq!(c["text_only"], 1);
        assert_eq!(c["text_warnings"], 1);
        let issue = c["issues"][0].as_str().unwrap();
        assert!(issue.contains("line 2") && issue.contains(code), "{issue}");
        assert!(!report.to_string().contains("private_branch"));
    }
}

#[test]
fn only_opted_in_model_files_affect_the_workspace_result() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("order.json"), "not a model").unwrap();
    let path = root.join("order.nit-model.json");
    for (next, exit, status, verdict) in [
        ("unpaid", 0, "checked", "verified"),
        ("breach", 1, "findings", "counterexample"),
        ("missing", 2, "incomplete", "inconclusive"),
    ] {
        let model = json!({
            "version":1, "initial":"unpaid", "states":["unpaid","breach"],
            "events":["ship"], "forbidden":["breach"],
            "transitions":[
                {"from":"unpaid","event":"ship","to":next},
                {"from":"breach","event":"ship","to":"breach"}
            ]
        });
        fs::write(&path, model.to_string()).unwrap();
        let report = scan(root, exit, status);
        let c = &report["coverage"];
        assert_eq!(c["visited"], 1);
        assert_eq!(c["parsed"], 0);
        assert_eq!(c["models"].as_array().unwrap().len(), 1);
        assert_eq!(c["models"][0]["path"], "order.nit-model.json");
        assert_eq!(c["models"][0]["verdict"], verdict);
        if verdict == "counterexample" {
            assert!(c["models"][0]["detail"].as_str().unwrap().contains("ship"));
        }
    }
}

#[test]
fn workspace_reports_every_model_independently_of_the_diagnostic_preview() {
    let dir = tempfile::tempdir().unwrap();
    let model = |forbidden: &str| {
        json!({
            "version":1, "initial":"a", "states":["a","b"],
            "events":["wait"], "forbidden":[forbidden],
            "transitions":[
                {"from":"a","event":"wait","to":"a"},
                {"from":"b","event":"wait","to":"b"}
            ]
        })
        .to_string()
    };
    let files: Vec<_> = (0..64)
        .map(|i| dir.path().join(format!("case-{i}.nit-model.json")))
        .collect();
    for path in &files {
        fs::write(path, model("b")).unwrap();
    }
    let result = scan(dir.path(), 0, "checked");
    let c = &result["coverage"];
    assert_eq!(c["models"].as_array().unwrap().len(), files.len());
    assert_eq!(c["skipped"], 0);
    assert_eq!(c["truncated"], false);
    fs::write(&files[63], "{}").unwrap();
    let invalid = scan(dir.path(), 2, "incomplete");
    assert_eq!(
        invalid["coverage"]["models"].as_array().unwrap().len(),
        files.len()
    );

    fs::write(&files[62], model("a")).unwrap();
    let mixed = scan(dir.path(), 1, "findings");
    let rows = mixed["coverage"]["models"].as_array().unwrap();
    assert_eq!(rows.len(), files.len());
    for (i, expected) in [(62, "counterexample"), (63, "inconclusive")] {
        let row = rows
            .iter()
            .find(|r| r["path"] == format!("case-{i}.nit-model.json"))
            .unwrap();
        assert_eq!(row["verdict"], expected);
    }
    assert!(mixed["branch_certificate"].is_null());
}

#[test]
fn recoverability_is_distinct_from_collision_safety_in_the_editor_scan() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("track.nit-model.json");
    for (target, exit, status, message) in [
        ("free", 0, "checked", "all can reach free"),
        (
            "held",
            1,
            "findings",
            "No route to free from held · reserve",
        ),
    ] {
        let model = json!({
            "version":1, "initial":"free", "states":["free","held","collision"],
            "events":["reserve","release"], "forbidden":["collision"], "recover_to":"free",
            "transitions":[
                {"from":"free","event":"reserve","to":"held"},
                {"from":"free","event":"release","to":"free"},
                {"from":"held","event":"reserve","to":"held"},
                {"from":"held","event":"release","to":target},
                {"from":"collision","event":"reserve","to":"collision"},
                {"from":"collision","event":"release","to":"collision"}
            ]
        });
        fs::write(&path, model.to_string()).unwrap();
        let report = scan(dir.path(), exit, status);
        let detail = report["coverage"]["models"][0]["detail"].as_str().unwrap();
        assert!(detail.contains(message), "{detail}");
        if exit == 1 {
            assert!(!detail.contains("forbidden state reached"));
        }
    }
}

#[test]
fn exported_bytes_round_trip_through_strict_offline_inspection() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let export = || {
        Command::new(env!("CARGO_BIN_EXE_nit"))
            .current_dir(root)
            .args(["verify", "--workspace", "--branch-certificate"])
            .output()
            .unwrap()
    };
    let none = export();
    assert_eq!(none.status.code(), Some(2));
    assert!(none.stdout.is_empty());
    let file = tempfile::NamedTempFile::new().unwrap();
    let inspect = || {
        Command::new(env!("CARGO_BIN_EXE_nit"))
            .current_dir(root)
            .args(["verify", "--inspect-certificate"])
            .arg(file.path())
            .arg("--json")
            .output()
            .unwrap()
    };
    for (hi, status) in [(2, 0), (0, 1)] {
        fs::write(root.join("range.py"), format!("if 0 < x < {hi}: pass\n")).unwrap();
        let mut output = export();
        assert_eq!(output.status.code(), Some(status));
        fs::write(file.path(), &output.stdout).unwrap();
        let result = inspect();
        assert!(result.status.success(), "{result:?}");
        let data: Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(data["integrity"], "match");
        assert_eq!(data["authenticated"], false);
        assert_eq!(data["inputs_checked"], false);
        assert_eq!(data["verdict_checked"], false);
        output.stdout.push(b'\n');
        fs::write(file.path(), output.stdout).unwrap();
        assert_eq!(inspect().status.code(), Some(2));
    }
}

#[test]
fn independent_safety_recovery_and_progress_failures_stay_visible() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("dispatch.nit-model.json");
    let mut rows = Vec::new();
    for (state, dispatch, release) in [
        ("idle", "reserved", "stuck"),
        ("reserved", "lost", "closed"),
        ("lost", "closed", "closed"),
        ("closed", "closed", "closed"),
        ("stuck", "stuck", "stuck"),
    ] {
        for (event, dest) in [("dispatch", dispatch), ("release", release)] {
            rows.push(json!({"from":state,"event":event,"to":dest}));
        }
    }
    let mut model = json!({
        "version":1, "initial":"idle", "states":["idle","reserved","lost","closed","stuck"],
        "events":["dispatch","release"], "forbidden":["lost"], "recover_to":"closed",
        "transitions": rows
    });
    fs::write(&file, model.to_string()).unwrap();
    let check = |code, status| scan(dir.path(), code, status)["coverage"]["models"][0].clone();
    let both = check(1, "findings");
    assert_eq!(both["failed_properties"], json!(["safety", "recovery"]));
    assert_eq!(
        both["additional_details"][0],
        "No route to closed from stuck · release"
    );
    model["must_reach"] = json!("closed");
    fs::write(&file, model.to_string()).unwrap();
    let all = check(1, "findings");
    assert_eq!(
        all["failed_properties"],
        json!(["safety", "recovery", "progress"])
    );
    assert_eq!(all["additional_details"].as_array().unwrap().len(), 2);
    let summary = Command::new(env!("CARGO_BIN_EXE_nit"))
        .current_dir(dir.path())
        .args(["verify", "--workspace"])
        .output()
        .unwrap();
    let text = String::from_utf8(summary.stdout).unwrap();
    for term in [
        "Forbidden lost",
        "No route to closed from stuck",
        "Can avoid closed forever",
    ] {
        assert!(text.contains(term), "{text}");
    }
    // Always possible to finish, but repeated releases can now starve the task.
    model["transitions"][1]["to"] = json!("idle");
    model["transitions"][2]["to"] = json!("closed");
    fs::write(&file, model.to_string()).unwrap();
    let starvation = check(1, "findings");
    assert_eq!(starvation["failed_properties"], json!(["progress"]));
    assert!(starvation["detail"]
        .as_str()
        .unwrap()
        .contains("Can avoid closed"));
    model["transitions"][1]["to"] = json!("closed");
    fs::write(&file, model.to_string()).unwrap();
    assert_eq!(check(0, "checked")["progress_bound"], 2);
    // After reaching closed the first time, dispatch can now get stuck
    // indefinitely on a later request. Release still permits recovery.
    model["must_recur"] = json!("closed");
    model["transitions"][6]["to"] = json!("stuck");
    model["transitions"][9]["to"] = json!("closed");
    fs::write(&file, model.to_string()).unwrap();
    let stalled = check(1, "findings");
    assert_eq!(stalled["failed_properties"], json!(["recurrence"]));
    assert_eq!(stalled["progress_bound"], 2);
    assert!(stalled["detail"]
        .as_str()
        .unwrap()
        .contains("stop visiting closed"));
    model["transitions"][8]["to"] = json!("idle");
    fs::write(&file, model.to_string()).unwrap();
    let fixed = check(0, "checked");
    assert!(fixed.to_string().contains("returns within 4"));
    assert!(fixed.get("failed_properties").is_none());
}

#[test]
fn hidden_choice_is_visible_only_after_a_shared_sequence() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("receipt.nit-model.json");
    let states = ["a", "b", "waitA", "waitB", "left", "right", "bad"];
    let rows: Vec<_> = states
        .iter()
        .zip(["waitA", "waitB", "left", "right", "left", "right", "bad"])
        .map(|(s, t)| json!({"from":s,"event":"tick","to":t}))
        .collect();
    let labels: Vec<_> = states
        .iter()
        .zip(["idle", "idle", "ready", "ready", "ring", "dot", "error"])
        .map(|(s, v)| json!({"state":s,"value":v}))
        .collect();
    let mut model = json!({"version":1,"initial":"a","states":states,"events":["tick"],
        "transitions":rows,"forbidden":["bad"],"visibility":{"alternate":"b","outputs":labels}});
    fs::write(&file, model.to_string()).unwrap();
    let found = scan(dir.path(), 1, "findings");
    let result = &found["coverage"]["models"][0];
    assert_eq!(result["failed_properties"], json!(["visibility"]));
    assert!(result["detail"].as_str().unwrap().contains("tick → tick"));
    let out = Command::new(env!("CARGO_BIN_EXE_nit"))
        .args(["verify", "--model"])
        .arg(&file)
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let r: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        r["visibility"]["witness"]["events"],
        json!(["tick", "tick"])
    );
    assert_eq!(r["visibility"]["witness"]["right_output"], "dot");
    model["visibility"]["outputs"][5]["value"] = json!("ring");
    fs::write(&file, model.to_string()).unwrap();
    let ok = scan(dir.path(), 0, "checked");
    assert!(ok["coverage"]["models"][0]["detail"]
        .as_str()
        .unwrap()
        .contains("Public outputs agree"));
}

#[test]
fn workspace_distinguishes_event_labels_from_trace_markers() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("signal.nit-model.json");
    let preview = |event: &str, initial_leak: bool, output: &str| {
        let model = json!({
            "version":1, "initial":"a", "states":["a","b","c"],
            "events":[event], "forbidden":["c"],
            "transitions":[
                {"from":"a","event":event,"to":"a"},
                {"from":"b","event":event,"to":"c"},
                {"from":"c","event":event,"to":"c"}
            ],
            "visibility":{"alternate":"b","outputs":[
                {"state":"a","value":"0"},
                {"state":"b","value":if initial_leak {output} else {"0"}},
                {"state":"c","value":output}
            ]}
        });
        fs::write(&path, model.to_string()).unwrap();
        let report = scan(dir.path(), 1, "findings");
        let result = &report["coverage"]["models"][0];
        assert_eq!(result["failed_properties"], json!(["visibility"]));
        result["detail"].as_str().unwrap().to_owned()
    };
    assert_eq!(
        preview("initial state", true, "1"),
        r#"Public outputs differ · initial state · "0" vs "1""#
    );
    for event in ["initial state", "read → post", "alert …", r#"say "wait""#] {
        assert_eq!(
            preview(event, false, "1"),
            format!(r#"Public outputs differ · {event:?} · "0" vs "1""#)
        );
    }
    let at_wrap = format!("{}  A", "x".repeat(29));
    assert!(preview("wait", true, &at_wrap).contains(r"\x20\x20A"));
    // The terminal can add one invisible padding cell before wrapping 界.
    let wide = format!("{} 界", "x".repeat(30));
    let visible = preview("wait", true, &wide);
    assert!(visible.contains(r"\x20界"));
    assert_ne!(visible, preview("wait", true, &wide.replace(' ', "")));
    let lengthy = preview(&"\\".repeat(128), false, &"\"".repeat(128));
    assert!(lengthy.contains("see --model --json"));
    assert!(!lengthy.contains('\\'));
    assert!(lengthy.chars().count() <= 512);
}

#[test]
fn a_late_but_possible_repair_fails_the_workspace_gate() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("relay.nit-model.json");
    let mut model = json!({
        "version":1, "initial":"online", "states":["online","offline","standby","lost"],
        "events":["tick"], "forbidden":["lost"], "recover_to":"online", "recover_within":1,
        "transitions":[
            {"from":"online","event":"tick","to":"offline"},
            {"from":"offline","event":"tick","to":"standby"},
            {"from":"standby","event":"tick","to":"online"},
            {"from":"lost","event":"tick","to":"lost"}
        ]
    });
    fs::write(&file, model.to_string()).unwrap();
    let failed = &scan(dir.path(), 1, "findings")["coverage"]["models"][0];
    assert_eq!(failed["failed_properties"], json!(["recovery"]));
    assert!(failed["detail"]
        .as_str()
        .unwrap()
        .contains("2 events from offline"));
    assert!(failed["additional_details"][0]
        .as_str()
        .unwrap()
        .starts_with("Shortest repair"));
    model["recover_within"] = json!(2);
    fs::write(&file, model.to_string()).unwrap();
    let passed = &scan(dir.path(), 0, "checked")["coverage"]["models"][0];
    assert!(passed["detail"].as_str().unwrap().contains("limit 2"));

    model["transitions"][1]["to"] = json!("online");
    fs::write(&file, model.to_string()).unwrap();
    let shorter = &scan(dir.path(), 0, "checked")["coverage"]["models"][0];
    assert!(shorter["detail"]
        .as_str()
        .unwrap()
        .contains("1 event from offline"));
}

#[test]
fn a_header_constant_is_not_a_free_input_in_a_branch_certificate() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("game.h"), "enum { H, R, D, SITES };\n").unwrap();
    fs::write(
        root.path().join("game.c"),
        r#"#include "game.h"
int validate(int site) {
    if (site < 0 || site >= SITES) return -1;
    if (site >= 0 && site < 2) return 1;
    return 0;
}
"#,
    )
    .unwrap();
    let report = scan(root.path(), 0, "checked");
    assert_eq!(report["coverage"]["guards"], 1, "{report}");
    assert_eq!(report["coverage"]["unmodeled_conditions"], 1);
    assert_eq!(
        report["coverage"]["unmodeled_locations"],
        json!(["game.c:3"])
    );
    let branch = report["branch_certificate"].to_string();
    assert!(
        branch.contains("site = 0") && !branch.contains("SITES"),
        "{branch}"
    );
}

#[test]
fn workspace_distinguishes_unmodeled_guards_from_skipped_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let path = root.join("route.c");
    for mask in ["(occupied | blocked)", "occupied"] {
        let source = format!("int reserve(int path, int occupied, int blocked) {{\n    if (path < 0 || path >= 4) return 0;\n    if (path & {mask}) return 0;\n    return 1;\n}}");
        fs::write(&path, source).unwrap();
        let report = scan(root, 0, "checked");
        let c = &report["coverage"];
        assert_eq!(c["parsed"], 1);
        assert_eq!(c["guards"], 1);
        assert_eq!(c["skipped"], 0);
        assert_eq!(c["unmodeled_conditions"], 1);
        assert_eq!(c["languages"]["c"]["unmodeled_conditions"], 1);
        assert_eq!(c["unmodeled_locations"], json!(["route.c:3"]));
        assert_eq!(c["issues"], json!([]));
        let evidence = &report["branch_certificate"]["payload"]["report"];
        assert_eq!(evidence["checks"].as_array().unwrap().len(), 1);
        assert_eq!(evidence["checks"][0]["location"], "route.c:2:5");
        assert!(!report.to_string().contains("occupied"));
    }
    let output = Command::new(env!("CARGO_BIN_EXE_nit"))
        .current_dir(root)
        .args(["verify", "--workspace"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let summary = String::from_utf8(output.stdout).unwrap();
    assert!(summary.contains("1 condition · 0 constant"), "{summary}");
    assert!(!summary.contains("1 conditions"), "{summary}");
    assert!(summary.contains("Unmodeled conditions · showing 1 of 1"));
    assert!(summary.contains("route.c:3"));

    // Unmodeled-only files should never produce a branch certificate.
    fs::write(path, "int f(int x) { if (x & 1) return 0; return 1; }").unwrap();
    let report = scan(root, 0, "checked");
    assert_eq!(report["coverage"]["guards"], 0);
    assert_eq!(report["coverage"]["unmodeled_conditions"], 1);
    assert!(report["branch_certificate"].is_null());
}

#[test]
fn lean_proofs_get_syntax_coverage_without_elaboration_or_guard_claims() {
    let dir = tempfile::tempdir().unwrap();
    let proofs = Path::new(env!("CARGO_MANIFEST_DIR")).join("../nit-verify/proofs");
    let names = [
        "Inspect",
        "Claims",
        "GuardDomain",
        "Recovery",
        "Progress",
        "Visible",
    ];
    for name in names {
        let file = format!("{name}.lean");
        fs::copy(proofs.join(&file), dir.path().join(file)).unwrap();
    }
    // Keep these separate so the unresolved import cannot prevent #eval.
    fs::write(dir.path().join("Import.lean"), "import Missing.Module\n").unwrap();
    fs::write(
        dir.path().join("OnlyParse.lean"),
        "#eval IO.FS.writeFile \"executed\" \"bad\"\n",
    )
    .unwrap();
    let report = scan(dir.path(), 0, "checked");
    let c = &report["coverage"];
    assert_eq!(c["languages"]["lean"]["parsed"], names.len() + 2);
    assert_eq!(c["errors"], 0);
    assert_eq!(c["guards"], 0);
    assert!(report["branch_certificate"].is_null());
    assert!(!dir.path().join("executed").exists());

    // A broken declaration after any of those proof constructs must still
    // cause recovery. Keep the two other files clean to check mixed coverage.
    for name in names {
        let file = dir.path().join(format!("{name}.lean"));
        let mut text = fs::read_to_string(&file).unwrap();
        text.push_str("\ntheorem partialProof : True := by\n");
        fs::write(file, text).unwrap();
    }
    let report = scan(dir.path(), 2, "incomplete");
    let c = &report["coverage"];
    assert_eq!(c["errors"], names.len());
    assert_eq!(c["languages"]["lean"]["parsed"], 2);
    assert!(!dir.path().join("executed").exists());
}

#[test]
fn malformed_lean_keeps_parser_locations_and_incomplete_status() {
    let dir = tempfile::tempdir().unwrap();
    for source in [
        "theorem broken (x : Nat : x = x := by rfl\n",
        "theorem bad : ∀ x ∈ , x = x := by rfl\n",
        "def bad : Bool → Bool\n  | true | => false\n",
        "theorem bad : True := by\n  rcases h with | x\n",
        "theorem bad : True := by\n  by_cases h :\n",
        "theorem bad : True := by\n  induction n with\n  | zero =>\n",
        "def bad : IO Unit := do\n  let some (.mk x) := y |\n",
    ] {
        fs::write(dir.path().join("Broken.lean"), source).unwrap();
        let report = scan(dir.path(), 2, "incomplete");
        let c = &report["coverage"];
        assert_eq!(c["errors"], 1, "{source}");
        assert_eq!(c["parsed"], 0);
        assert!(c["issues"][0]
            .as_str()
            .unwrap()
            .starts_with("Parser warning · Broken.lean:"));
        assert!(report["branch_certificate"].is_null());
    }
}
