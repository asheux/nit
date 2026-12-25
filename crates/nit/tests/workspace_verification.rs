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
    let broken = scan(root, 1, "findings");
    let c = &broken["coverage"];
    assert_eq!(c["errors"], 1);
    assert_eq!(c["parsed"], 0);
    assert_eq!(c["skipped"], 0);
    assert!(c["issues"][0].as_str().unwrap().contains("order.rs"));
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
