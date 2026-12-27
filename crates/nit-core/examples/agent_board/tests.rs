use super::*;

fn replay(proofs: Vec<Proof>) -> Vec<Value> {
    let mut output = Vec::new();
    Simulation::new(proofs).unwrap().run(&mut output).unwrap();
    String::from_utf8(output)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn simulation_is_deterministic_with_causal_delivery_to_all_actors() {
    let rows = replay(vec![]);
    assert_eq!(rows, replay(vec![]));
    let roster = rows[0]["agents"].as_array().unwrap();
    assert_eq!(roster.len(), 160);
    let summary = &rows.last().unwrap()["summary"];
    assert_eq!(summary["completed"], 160);
    assert_eq!(summary["completed_teams"], 32);
    assert_eq!(summary["stale"], 32);
    assert_eq!(summary["conflicts"], 32);
    assert_eq!(summary["proofs"], 0);
    assert_eq!(summary["signals"], rows.len() - 2);
    assert_eq!(summary["delivered"], summary["mentions"]);
    assert_eq!(summary["evidence"], summary["deduplicated"]);
    let mut seen = HashMap::<&str, &Value>::new();
    let mut authors = HashSet::new();
    for row in &rows[1..rows.len() - 1] {
        let author = row["from"].as_str().unwrap();
        authors.insert(author);
        if let Some(id) = row["reply_to"].as_str() {
            let parent = seen[id];
            assert!(parent["tick"].as_u64().unwrap() < row["tick"].as_u64().unwrap());
            assert!(parent["to"].as_array().unwrap().contains(&row["from"]));
        }
        assert!(seen.insert(row["id"].as_str().unwrap(), row).is_none());
    }
    assert_eq!(authors.len(), roster.len());
}

#[test]
fn event_counts_match_deliveries_and_acknowledgements() {
    let rows = replay(vec![]);
    let agents: HashMap<_, _> = rows[0]["agents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| (a["id"].as_str().unwrap(), a))
        .collect();
    let events = &rows[1..rows.len() - 1];
    let summary = &rows.last().unwrap()["summary"];
    let mut cross_backend = 0;
    let mut cross_team = 0;
    let mut mentions = 0;
    let mut conflict_authors = HashSet::new();
    let mut claims = HashSet::new();
    for event in events {
        assert!(event["proof_ref"].is_null());
        let sender = agents[event["from"].as_str().unwrap()];
        for id in event["to"].as_array().unwrap() {
            let recipient = agents[id.as_str().unwrap()];
            mentions += 1;
            cross_team += usize::from(recipient["team"] != sender["team"]);
            cross_backend += usize::from(recipient["backend"] != sender["backend"]);
            if event["kind"] == "claim" {
                assert_eq!(recipient["group"], sender["group"]);
                assert_ne!(recipient["team"], sender["team"]);
                assert!(claims.insert(id.as_str().unwrap()));
            }
            if event["kind"] == "conflict" && recipient["backend"] != sender["backend"] {
                assert_ne!(recipient["team"], sender["team"]);
                conflict_authors.insert(sender["backend"].as_str().unwrap());
            }
        }
    }
    assert_eq!(claims.len(), TEAMS.len());
    assert_eq!(conflict_authors, HashSet::from(["Codex", "Claude"]));
    assert_eq!(summary["cross_backend"], cross_backend);
    assert_eq!(summary["cross_team"], cross_team);
    assert_eq!(summary["delivered"], mentions);
    for (kind, key, per_team) in [("reply", "replies", 1), ("ack", "acks", 3)] {
        let count = events.iter().filter(|e| e["kind"] == kind).count();
        assert_eq!(count, TEAMS.len() * per_team);
        assert_eq!(summary[key], count);
    }
}

#[test]
fn dependent_integrators_wait_for_all_subscribed_traces() {
    let rows = replay(vec![]);
    let events = &rows[1..rows.len() - 1];
    for &(from, to) in SUBSCRIPTIONS {
        let recipient = format!("{}-integrator", to.to_ascii_lowercase());
        let trace = events
            .iter()
            .find(|e| {
                e["team"] == from
                    && e["kind"] == "evidence"
                    && e["to"].as_array().unwrap().iter().any(|a| a == &recipient)
            })
            .unwrap();
        let done = events
            .iter()
            .find(|e| e["from"] == recipient && e["kind"] == "done")
            .unwrap();
        assert!(trace["tick"].as_u64().unwrap() < done["tick"].as_u64().unwrap());
    }
}

fn movement_proof() -> Proof {
    let pass = |verdict: &str, status: &str, hash: &str| {
        json!({
            "verdict": verdict, "checker":"CBMC fixture", "unwind":16,
            "harness":"check.c", "inputs_blake3":{"check.c":"0".repeat(64),"dash.c":hash.repeat(64)},
            "checks":[{"property":"main.assertion.1", "harness_assertion":true,
                "description":"dash cooldown steps toward zero and stays there (0..18)",
                "location":"check.c:8 (main)", "status":status}]
        })
    };
    Proof {
        team: "Movement".into(),
        path: "dash.c".into(),
        frames: 18,
        report: json!({"verdict":"verified","property":"main.assertion.1",
            "candidate":pass("verified","SUCCESS","a"),
            "control":pass("counterexample","FAILURE","b")}),
    }
}

#[test]
fn only_control_and_test_results_link_to_the_imported_report() {
    let rows = replay(vec![movement_proof()]);
    assert_eq!(rows.last().unwrap()["summary"]["proofs"], 1);
    let linked: Vec<_> = rows.iter().filter(|e| !e["proof_ref"].is_null()).collect();
    assert_eq!(linked.len(), 3);
    for (event, (sender, revision)) in linked.into_iter().zip([
        ("movement-reviewer", "control"),
        ("movement-tester", "candidate"),
        ("movement-reviewer", "candidate"),
    ]) {
        assert_eq!(event["from"], sender);
        assert_eq!(event["path"], "dash.c");
        assert_eq!(
            event["proof_ref"],
            json!({
            "path":"dash.c","team":"Movement","property":"main.assertion.1","revision":revision})
        );
    }
}

#[test]
fn inconsistent_or_duplicate_proofs_are_rejected_before_the_first_tick() {
    let mut wrong_team = movement_proof();
    wrong_team.team = "Unknown".into();
    let mut wrong_frames = movement_proof();
    wrong_frames.frames = 19;
    let mut wrong_path = movement_proof();
    wrong_path.path = "other.c".into();
    for proof in [wrong_team, wrong_frames, wrong_path] {
        assert!(Simulation::new(vec![proof]).is_err());
    }
    let changed_hash = "d".repeat(64);
    let same_hash = "a".repeat(64);
    for (path, value) in [
        ("/verdict", "inconclusive"),
        ("/property", "other.assertion.1"),
        ("/candidate/verdict", "counterexample"),
        ("/candidate/checks/0/status", "FAILURE"),
        ("/control/checks/0/status", "SUCCESS"),
        ("/control/checks/0/description", "unrelated assertion"),
        ("/candidate/inputs_blake3/check.c", changed_hash.as_str()),
        ("/control/inputs_blake3/dash.c", same_hash.as_str()),
    ] {
        let mut proof = movement_proof();
        *proof.report.pointer_mut(path).unwrap() = json!(value);
        assert!(Simulation::new(vec![proof]).is_err(), "{path}");
    }
    assert!(Simulation::new(vec![movement_proof(), movement_proof()]).is_err());
    let mut same_file = movement_proof();
    same_file.team = "Combat".into();
    assert!(Simulation::new(vec![movement_proof(), same_file]).is_err());
}

#[test]
fn malformed_or_contradictory_reports_do_not_count_as_proofs() {
    let mut malformed = movement_proof();
    malformed.report["candidate"]["inputs_blake3"]["dash.c"] = json!("");
    assert!(Simulation::new(vec![malformed]).is_err());

    let mut unrelated = movement_proof();
    unrelated.report["control"]["checks"][0]["location"] = json!("check.c:42 (main)");
    assert!(Simulation::new(vec![unrelated]).is_err());

    for pass in ["candidate", "control"] {
        let mut proof = movement_proof();
        proof.report[pass]["checks"]
            .as_array_mut()
            .unwrap()
            .push(json!({
                "property": "main.assertion.2", "status": "FAILURE"
            }));
        assert!(Simulation::new(vec![proof]).is_err(), "{pass}");
    }
}
