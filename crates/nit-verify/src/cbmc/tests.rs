use super::*;
use serde_json::json;

fn report() -> Report {
    Report {
        checker: "CBMC".into(),
        harness: "test.c".into(),
        verdict: Verdict::Inconclusive,
        unwind: 16,
        inputs_blake3: Default::default(),
        checks: vec![],
        reason: String::new(),
    }
}

fn proof() -> Vec<Value> {
    vec![
        json!({"program": "CBMC 6.11.0"}),
        json!({"result": [{
            "property": "f.unwind.helper.assertion.1", "description": "safe size", "status": "SUCCESS",
            "sourceLocation": {"file": "test.c", "line": "3", "function": "f.unwind.helper",
                "propertyClass": "assertion", "propertyId": "f.unwind.helper.assertion.1"}
        }]}),
        json!({"cProverStatus": "success"}),
    ]
}

fn goals() -> Vec<Value> {
    vec![
        json!({"program": "CBMC 6.11.0"}),
        json!({"totalGoals": 1, "goalsCovered": 1, "goals": [{
            "goal": "f.unwind.helper.coverage.1", "description": "safe size", "status": "satisfied",
            "sourceLocation": {"file": "test.c", "line": "3", "function": "f.unwind.helper",
                "propertyClass": "coverage", "propertyId": "f.unwind.helper.coverage.1"}
        }]}),
    ]
}

#[test]
fn incomplete_or_contradictory_proof_is_inconclusive() {
    let mut data = proof();
    assert!(results(0, &data[..2], &mut report()).is_err());
    assert!(results(10, &data, &mut report()).is_err());
    data[1]["result"][0]["status"] = json!("UNKNOWN");
    assert!(results(0, &data, &mut report()).is_err());
    data[1]["result"] = json!([]);
    assert!(results(0, &data, &mut report()).is_err());
    let mut missing_id = proof();
    missing_id[1]["result"][0]["sourceLocation"]["propertyId"] = Value::Null;
    assert!(results(0, &missing_id, &mut report()).is_err());
}

#[test]
fn loop_and_recursion_bounds_are_not_counterexamples() {
    for id in ["f.unwind.0", "f.recursion"] {
        let mut data = proof();
        data[1]["result"].as_array_mut().unwrap().push(json!({
            "property": id, "description": "recursion unwinding assertion", "status": "FAILURE",
            "sourceLocation": {"file": "test.c", "line": "4", "function": "f"}
        }));
        data[2]["cProverStatus"] = json!("failure");
        let error = results(10, &data, &mut report()).unwrap_err();
        assert!(error.to_string().contains("insufficient"), "{error}");
    }
}

#[test]
fn coverage_requires_matching_reachable_sites_and_unique_ids() {
    let mut report = report();
    results(0, &proof(), &mut report).unwrap();
    coverage(&goals(), &report).unwrap();
    let mut data = goals();
    data[1]["goals"][0]["sourceLocation"]["function"] = json!("different");
    assert!(coverage(&data, &report).is_err());
    let mut data = goals();
    data[1]["goals"][0]["status"] = json!("failed");
    assert!(coverage(&data, &report).is_err());
    let mut data = goals();
    data.push(json!({"messageType":"WARNING","messageText":"missing properties"}));
    assert!(coverage(&data, &report).is_err());
    let mut data = goals();
    data.push(json!({"cProverStatus":"failure"}));
    assert!(coverage(&data, &report).is_err());
    let mut data = goals();
    let duplicate = data[1]["goals"][0].clone();
    data[1]["goals"].as_array_mut().unwrap().push(duplicate);
    data[1]["totalGoals"] = json!(2);
    data[1]["goalsCovered"] = json!(2);
    let error = coverage(&data, &report).unwrap_err();
    assert!(error.to_string().contains("goal ID"), "{error}");
}
