use serde_json::{json, Value};
use std::{fs, process::Command};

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
    ] {
        assert!(
            findings.split(" · ").any(|item| item == property),
            "missing {property} in {front}"
        );
    }
}
