use serde_json::{json, Value};
use std::{fs, path::Path, process::Command};

#[test]
fn long_model_diagnostics_keep_all_findings_and_row_counts_in_view() {
    // Advance twice to enter a two-state trap. Recall works only before entry.
    // Long, valid Unicode labels fill the terminal budget even with five states.
    let label = |tag: &str| format!("{}{tag}", "moon port · ".repeat(8));
    let states = ["start", "review", "lost", "stuck", "goal"].map(label);
    let events = ["advance", "recall"].map(label);
    let mut rows = Vec::new();
    for (from, targets) in [[1_usize, 4], [2, 4], [3, 3], [2, 2], [4, 4]]
        .iter()
        .enumerate()
    {
        for (event, &to) in events.iter().zip(targets) {
            rows.push(json!({"from": states[from], "event": event, "to": states[to]}));
        }
    }
    let outputs: Vec<_> = states.iter().enumerate().map(|(i, state)| {
        json!({"state": state, "value": label(if i == 2 { "alert" } else { "quiet" })})
    }).collect();
    let model = json!({
        "version": 1, "initial": states[0], "states": states, "events": events,
        "forbidden": [states[2]], "recover_to": states[4], "must_reach": states[4],
        "must_recur": states[4], "transitions": rows,
        "visibility": {"alternate": states[4], "outputs": outputs}
    });
    let mut observed = json!({
        "version": 3, "initial": states[1], "transitions": rows, "visibility": model["visibility"]
    });
    observed["transitions"][4]["to"] = json!(states[4]);
    observed["visibility"]["outputs"][2]["value"] = json!(label("revised"));

    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("model.json"), model.to_string()).unwrap();
    fs::write(dir.path().join("rows.json"), observed.to_string()).unwrap();
    let run = |flags: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_nit"))
            .current_dir(dir.path())
            .args([
                "verify",
                "--model",
                "model.json",
                "--observations",
                "rows.json",
            ])
            .args(flags)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    };

    let report: Value = serde_json::from_str(&run(&["--json"])).unwrap();
    assert_eq!(report["model_verdict"], "counterexample");
    assert_eq!(report["observations_verdict"], "counterexample");
    assert_eq!(report["compared_rows"], 10);
    assert_eq!(report["mismatched_rows"], 1);
    assert_eq!(report["output_comparison"]["mismatched_outputs"], 1);
    assert_eq!(report["observed_initial"], states[1]);
    // From review we can reach lost and goal. Recall from lost still reaches stuck.
    assert_eq!(
        report["observed_safety"],
        json!({"reachable_states": 4, "witness": {"events": [events[0]], "forbidden": states[2]}})
    );
    assert!(report["observed_recovery"]["witness"].is_null());
    assert_eq!(report["observed_recovery"]["recoverable_states"], 4);
    for property in ["observed_progress", "observed_recurrence"] {
        assert_eq!(report[property]["witness"]["prefix"], json!([events[0]]));
        assert_eq!(
            report[property]["witness"]["cycle"],
            json!([events[1], events[0]])
        );
    }
    let public = &report["observed_visibility"]["witness"];
    assert_eq!(public["events"], json!([events[0]]));
    assert_eq!(public["left_output"], label("revised"));
    assert_eq!(public["right_output"], label("quiet"));
    let pair = json!([events[0], events[0]]);
    assert_eq!(report["witness"]["events"], pair);
    assert_eq!(report["recovery"]["witness"]["state"], states[2]);
    for property in ["progress", "recurrence"] {
        assert_eq!(report[property]["witness"]["prefix"], pair);
        assert_eq!(report[property]["witness"]["cycle"], pair);
    }
    assert_eq!(report["visibility"]["witness"]["events"], pair);
    assert_eq!(report["mismatch"]["model_prefix"], pair);
    assert_eq!(report["mismatch"]["expected"], states[3]);
    assert_eq!(report["mismatch"]["actual"], states[4]);

    let summary = run(&[]);
    assert!(summary.trim_end().chars().count() <= 3000, "{summary}");
    assert!(summary.contains("--json"), "{summary}");
    let front: String = summary.chars().take(512).collect();
    assert!(front.contains("Rows differ 1/10"), "{summary}");
    let findings = front
        .lines()
        .find_map(|line| line.strip_prefix("Findings · "))
        .expect("missing findings");
    for property in [
        "safety",
        "recovery",
        "progress",
        "recurrence",
        "visibility",
        "initial state",
        "observed outputs",
        "observed safety",
        "observed visibility",
        "observed progress",
        "observed recurrence",
    ] {
        assert!(
            findings.split(" · ").any(|item| item == property),
            "missing {property} in {front}"
        );
    }
}

fn safety_model() -> Value {
    let states = ["lobby", "slow", "ready", "breach", "other"];
    let events = ["wait", "call"];
    let mut rows = Vec::new();
    for (from, targets) in [[0_usize, 2], [2, 1], [2, 0], [4, 3], [4, 4]]
        .iter()
        .enumerate()
    {
        for (event, &to) in events.iter().zip(targets) {
            rows.push(json!({"from": states[from], "event": event, "to": states[to]}));
        }
    }
    json!({
        "version": 1, "initial": "lobby", "states": states, "events": events,
        "forbidden": ["other", "breach"], "transitions": rows
    })
}

fn compare(root: &Path, flags: &[&str], exit: i32) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_nit"))
        .current_dir(root)
        .args(["verify", "--model", "model", "--observations", "rows"])
        .args(flags)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(exit), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn comparison(root: &Path, rows: &Value, exit: i32) -> Value {
    fs::write(root.join("rows"), rows.to_string()).unwrap();
    serde_json::from_str(&compare(root, &["--json"], exit)).unwrap()
}

#[test]
fn observed_safety_follows_actual_rows_beyond_the_first_difference() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let model = safety_model();
    fs::write(root.join("model"), model.to_string()).unwrap();
    let mut rows = json!({"version": 2, "initial": "lobby", "transitions": model["transitions"]});
    // The first mismatch opens a harmless detour. Calling immediately is
    // shorter. From ready either event fails, with wait first in event order.
    rows["transitions"][0]["to"] = json!("slow");
    rows["transitions"][4]["to"] = json!("breach");
    rows["transitions"][5]["to"] = json!("other");
    rows["transitions"].as_array_mut().unwrap().reverse();
    let report = comparison(root, &rows, 1);
    assert_eq!(report["verdict"], "counterexample");
    assert_eq!(report["model_verdict"], "verified");
    assert!(report["witness"].is_null());
    assert_eq!(report["reachable_states"], 2);
    assert_eq!(report["observations_verdict"], "counterexample");
    assert_eq!(report["mismatched_rows"], 3);
    assert_eq!(report["mismatch"]["event"], "wait");
    assert_eq!(report["mismatch"]["actual"], "slow");
    assert_eq!(
        report["observed_safety"],
        json!({"reachable_states": 5,
            "witness": {"events": ["call", "wait"], "forbidden": "breach"}})
    );
    let text = compare(root, &[], 1);
    assert!(text.contains("Observed forbidden"), "{text}");
}

#[test]
fn equal_rows_can_start_in_different_places_or_agree_on_an_unsafe_machine() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut model = safety_model();
    fs::write(root.join("model"), model.to_string()).unwrap();
    let mut rows = json!({"version": 2, "initial": "lobby", "transitions": model["transitions"]});
    let safe = comparison(root, &rows, 0);
    assert_eq!(
        safe["observed_safety"],
        json!({"reachable_states": 2, "witness": null})
    );
    assert!(!compare(root, &[], 0).contains("Observed forbidden"));

    rows["initial"] = json!("breach");
    let changed = comparison(root, &rows, 1);
    assert_eq!(changed["model_verdict"], "verified");
    assert_eq!(changed["observations_verdict"], "counterexample");
    assert_eq!(changed["mismatched_rows"], 0);
    // A zero-event witness must not stop enumeration of reachable states.
    assert_eq!(
        changed["observed_safety"],
        json!({"reachable_states": 2, "witness": {"events": [], "forbidden": "breach"}})
    );

    model["initial"] = json!("breach");
    fs::write(root.join("model"), model.to_string()).unwrap();
    let same = comparison(root, &rows, 1);
    assert_eq!(same["verdict"], "counterexample");
    assert_eq!(same["model_verdict"], "counterexample");
    assert_eq!(same["observations_verdict"], "verified");
    assert_eq!(same["observed_safety"], changed["observed_safety"]);
    assert_eq!(same["witness"], same["observed_safety"]["witness"]);

    rows["initial"] = json!("lobby");
    let fixed = comparison(root, &rows, 1);
    assert_eq!(fixed["model_verdict"], "counterexample");
    assert_eq!(fixed["observations_verdict"], "counterexample");
    assert_eq!(fixed["observed_safety"], safe["observed_safety"]);
}

#[test]
fn observed_safety_requires_a_valid_start_and_complete_current_comparison() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut model = safety_model();
    model["recover_to"] = json!("ready");
    model["must_reach"] = json!("lobby");
    // Force every possible first choice from lobby to reach ready.
    model["transitions"][0]["to"] = json!("ready");
    model["must_recur"] = json!("ready");
    fs::write(root.join("model"), model.to_string()).unwrap();
    let legacy = json!({"version": 1, "transitions": model["transitions"]});
    let report = comparison(root, &legacy, 0);
    assert_eq!(report["compared_rows"], 10);
    for key in [
        "observed_safety",
        "observed_recovery",
        "observed_progress",
        "observed_recurrence",
    ] {
        assert!(report.get(key).is_none());
    }

    let mut rows = json!({"version": 2, "initial": "lobby", "transitions": model["transitions"]});
    fs::write(root.join("rows"), rows.to_string()).unwrap();
    fs::write(root.join("source"), "first").unwrap();
    let fresh: Value = serde_json::from_str(&compare(
        root,
        &["--json", "--observation-input", "source"],
        0,
    ))
    .unwrap();
    assert_eq!(fresh["observed_safety"]["reachable_states"], 2);
    assert_eq!(fresh["observed_progress"]["max_steps"], 0);
    assert_eq!(fresh["observed_recurrence"]["first_max_steps"], 1);
    assert_eq!(fresh["observed_recurrence"]["return_max_steps"], 2);
    let pin = fresh["snapshot"]["blake3"].as_str().unwrap();
    fs::write(root.join("source"), "changed").unwrap();
    let flags = [
        "--json",
        "--observation-input",
        "source",
        "--expect-snapshot-blake3",
        pin,
    ];
    let stale: Value = serde_json::from_str(&compare(root, &flags, 2)).unwrap();
    assert!(stale["error"]
        .as_str()
        .unwrap()
        .contains("snapshot changed"));
    fs::remove_file(root.join("rows")).unwrap();
    let missing: Value = serde_json::from_str(&compare(root, &["--json"], 2)).unwrap();
    rows["initial"] = json!("nowhere");
    let unknown_start = comparison(root, &rows, 2);
    rows["initial"] = json!("lobby");
    rows["transitions"].as_array_mut().unwrap().pop();
    let partial = comparison(root, &rows, 2);

    // Even a complete transition table is insufficient when version 3
    // visibility fails validation after the transitions have been read.
    let outputs: Vec<_> = model["states"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| json!({"state": s, "value": "quiet"}))
        .collect();
    model["visibility"] = json!({"alternate": "ready", "outputs": outputs});
    fs::write(root.join("model"), model.to_string()).unwrap();
    let mut invalid = json!({"version": 3, "initial": "lobby",
        "transitions": model["transitions"], "visibility": model["visibility"]});
    invalid["visibility"]["outputs"][4]["state"] = json!("lobby");
    let malformed = comparison(root, &invalid, 2);
    for report in [stale, missing, unknown_start, partial, malformed] {
        assert_eq!(report["model_verdict"], "verified");
        assert_eq!(report["observations_verdict"], "inconclusive");
        assert_eq!(report["compared_rows"], 0);
        assert!(report.get("observed_safety").is_none(), "{report}");
        assert!(report.get("observed_visibility").is_none(), "{report}");
        for key in [
            "observed_recovery",
            "observed_progress",
            "observed_recurrence",
        ] {
            assert!(report.get(key).is_none(), "{report}");
        }
    }
}

#[test]
fn supplied_rows_can_serve_once_then_stall_without_becoming_unsafe() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let model = json!({
        "version": 1, "initial": "queue", "states": ["queue", "served", "waiting", "forbidden"],
        "events": ["tick"], "forbidden": ["forbidden"],
        "recover_to": "served", "must_reach": "served", "must_recur": "served",
        "transitions": [
            {"from":"queue", "event":"tick", "to":"served"},
            {"from":"served", "event":"tick", "to":"waiting"},
            {"from":"waiting", "event":"tick", "to":"served"},
            {"from":"forbidden", "event":"tick", "to":"forbidden"}
        ]
    });
    fs::write(root.join("model"), model.to_string()).unwrap();
    let mut rows = json!({"version": 2, "initial": "queue", "transitions": model["transitions"]});
    let same = comparison(root, &rows, 0);
    for key in ["progress", "recovery", "recurrence"] {
        assert_eq!(same[format!("observed_{key}")], same[key]);
    }
    rows["transitions"][2]["to"] = json!("waiting");
    rows["transitions"].as_array_mut().unwrap().reverse();
    let report = comparison(root, &rows, 1);
    assert_eq!(report["model_verdict"], "verified");
    assert_eq!(report["recurrence"]["return_max_steps"], 2);
    assert!(report["observed_safety"]["witness"].is_null());
    assert_eq!(report["observed_progress"]["max_steps"], 1);
    assert_eq!(
        report["observed_recovery"],
        json!({
            "goal":"served", "recoverable_states":2,
            "witness":{"events":["tick","tick"],"state":"waiting"}
        })
    );
    assert_eq!(
        report["observed_recurrence"],
        json!({
            "goal":"served", "first_max_steps":1, "first_longest":["tick"],
            "return_max_steps":null, "return_longest":null,
            "witness":{"prefix":["tick","tick"],"state":"waiting","cycle":["tick"]}
        })
    );
    let text = compare(root, &[], 1);
    let observed = text
        .split_once("Observed service")
        .unwrap()
        .1
        .split_once("Model Verified")
        .unwrap()
        .0;
    assert!(observed.contains("Can stop visiting"), "{text}");
    assert!(!observed.contains("returns within"), "{text}");
    assert!(
        text.contains("observed recovery · observed recurrence"),
        "{text}"
    );

    // Exact agreement on a stalled machine proves only the comparison.
    let mut stuck = model;
    stuck["transitions"] = rows["transitions"].clone();
    fs::write(root.join("model"), stuck.to_string()).unwrap();
    let equal = comparison(root, &rows, 1);
    assert_eq!(equal["observations_verdict"], "verified");
    assert_eq!(equal["observed_recurrence"], report["observed_recurrence"]);

    // Same rows but a different observed start. Losing recovery and missing
    // the first visit now require no prefix at all.
    rows["initial"] = json!("waiting");
    let changed = comparison(root, &rows, 1);
    assert_eq!(changed["mismatched_rows"], 0);
    assert_eq!(changed["observed_recovery"]["witness"]["events"], json!([]));
    assert_eq!(changed["observed_recovery"]["recoverable_states"], 0);
    assert_eq!(changed["observed_progress"]["witness"]["prefix"], json!([]));
    assert_eq!(
        changed["observed_recurrence"]["witness"]["cycle"],
        json!(["tick"])
    );
    assert_eq!(changed["progress"]["max_steps"], 1);
}
