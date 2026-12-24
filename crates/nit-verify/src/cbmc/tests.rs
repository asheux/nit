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

fn encode(messages: &[Value]) -> Vec<u8> {
    serde_json::to_vec(messages).unwrap()
}

#[test]
fn incomplete_or_contradictory_proof_is_inconclusive() {
    let mut data = proof();
    assert!(results(0, &encode(&data[..2]), &mut report()).is_err());
    assert!(results(10, &encode(&data), &mut report()).is_err());
    data[1]["result"][0]["status"] = json!("UNKNOWN");
    assert!(results(0, &encode(&data), &mut report()).is_err());
    data[1]["result"] = json!([]);
    assert!(results(0, &encode(&data), &mut report()).is_err());
    let mut missing_id = proof();
    missing_id[1]["result"][0]["sourceLocation"]["propertyId"] = Value::Null;
    assert!(results(0, &encode(&missing_id), &mut report()).is_err());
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
        let error = results(10, &encode(&data), &mut report()).unwrap_err();
        assert!(error.to_string().contains("insufficient"), "{error}");
    }
}

#[test]
fn coverage_requires_matching_reachable_sites_and_unique_ids() {
    let mut report = report();
    results(0, &encode(&proof()), &mut report).unwrap();
    coverage(&encode(&goals()), &report).unwrap();
    let mut data = goals();
    data[1]["goals"][0]["sourceLocation"]["function"] = json!("different");
    assert!(coverage(&encode(&data), &report).is_err());
    let mut data = goals();
    data[1]["goals"][0]["status"] = json!("failed");
    assert!(coverage(&encode(&data), &report).is_err());
    let mut data = goals();
    data.push(json!({"messageType":"WARNING","messageText":"missing properties"}));
    assert!(coverage(&encode(&data), &report).is_err());
    let mut data = goals();
    data.push(json!({"cProverStatus":"failure"}));
    assert!(coverage(&encode(&data), &report).is_err());
    let mut data = goals();
    let duplicate = data[1]["goals"][0].clone();
    data[1]["goals"].as_array_mut().unwrap().push(duplicate);
    data[1]["totalGoals"] = json!(2);
    data[1]["goalsCovered"] = json!(2);
    let error = coverage(&encode(&data), &report).unwrap_err();
    assert!(error.to_string().contains("goal ID"), "{error}");
}

#[test]
fn duplicate_fields_cannot_mask_a_proof_failure() {
    let mut rows = proof();
    rows.push(json!({"messageType": "STATUS-MESSAGE", "messageText": "done"}));
    let valid = serde_json::to_string(&rows).unwrap();
    assert_eq!(
        results(0, valid.as_bytes(), &mut report()).unwrap(),
        Verdict::Verified
    );
    for (key, first) in [
        ("status", r#""FAILURE""#),
        ("result", "[]"),
        ("propertyId", r#""different""#),
        ("cProverStatus", r#""failure""#),
        ("messageType", r#""ERROR""#),
    ] {
        let duplicate = valid.replacen(
            &format!(r#""{key}":"#),
            &format!(r#""{key}":{first},"{key}":"#),
            1,
        );
        assert!(
            results(0, duplicate.as_bytes(), &mut report()).is_err(),
            "{key}"
        );
    }
}

#[test]
fn duplicate_fields_cannot_mask_missing_coverage() {
    let mut report = report();
    results(0, &encode(&proof()), &mut report).unwrap();
    let valid = serde_json::to_string(&goals()).unwrap();
    for (key, first) in [
        ("status", r#""failed""#),
        ("goals", "[]"),
        ("goalsCovered", "0"),
        ("totalGoals", "2"),
        ("line", r#""44""#),
    ] {
        let duplicate = valid.replacen(
            &format!(r#""{key}":"#),
            &format!(r#""{key}":{first},"{key}":"#),
            1,
        );
        assert!(coverage(duplicate.as_bytes(), &report).is_err(), "{key}");
    }
}

#[test]
fn only_numeric_release_versions_are_accepted() {
    for version in ["CBMC 6.preview", "CBMC 6.11.pre", "CBMC 6.11.0beta"] {
        let mut input = proof();
        input[0]["program"] = json!(version);
        assert!(results(0, &encode(&input), &mut report()).is_err());
    }
}
