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
    let (_, sites) = results(0, &encode(&proof()), &mut report).unwrap();
    coverage(&encode(&goals()), &report, &sites).unwrap();
    let mut data = goals();
    data[1]["goals"][0]["sourceLocation"]["function"] = json!("different");
    assert!(coverage(&encode(&data), &report, &sites).is_err());
    let mut data = goals();
    data[1]["goals"][0]["status"] = json!("failed");
    assert!(coverage(&encode(&data), &report, &sites).is_err());
    let mut data = goals();
    data.push(json!({"messageType":"WARNING","messageText":"missing properties"}));
    assert!(coverage(&encode(&data), &report, &sites).is_err());
    let mut data = goals();
    data.push(json!({"cProverStatus":"failure"}));
    assert!(coverage(&encode(&data), &report, &sites).is_err());
    let mut data = goals();
    let duplicate = data[1]["goals"][0].clone();
    data[1]["goals"].as_array_mut().unwrap().push(duplicate);
    data[1]["totalGoals"] = json!(2);
    data[1]["goalsCovered"] = json!(2);
    let error = coverage(&encode(&data), &report, &sites).unwrap_err();
    assert!(error.to_string().contains("goal ID"), "{error}");
}

#[test]
fn duplicate_fields_cannot_mask_a_proof_failure() {
    let mut rows = proof();
    rows.push(json!({"messageType": "STATUS-MESSAGE", "messageText": "done"}));
    let valid = serde_json::to_string(&rows).unwrap();
    assert_eq!(
        results(0, valid.as_bytes(), &mut report()).unwrap().0,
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
    let (_, sites) = results(0, &encode(&proof()), &mut report).unwrap();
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
        assert!(
            coverage(duplicate.as_bytes(), &report, &sites).is_err(),
            "{key}"
        );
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

const SIGNED: &str = "occupied(unsigned_int,signed_int,signed_int)";

fn cpp_pair(file: &str, functions: &[&str]) -> (Vec<Value>, Vec<Value>) {
    let mut p = proof();
    let mut g = goals();
    let mut checks = Vec::new();
    let mut sites = Vec::new();
    for (i, function) in functions.iter().enumerate() {
        let mut check = p[1]["result"][0].clone();
        let mut site = g[1]["goals"][0].clone();
        let proof_id = format!("occupied.assertion.{}", i + 1);
        let goal_id = format!("{function}.coverage.{}", i + 1);
        check["property"] = json!(proof_id);
        check["sourceLocation"]["propertyId"] = json!(proof_id);
        check["sourceLocation"]["function"] = json!("occupied");
        check["sourceLocation"]["file"] = json!(file);
        site["goal"] = json!(goal_id);
        site["sourceLocation"]["propertyId"] = json!(goal_id);
        site["sourceLocation"]["function"] = json!(function);
        site["sourceLocation"]["file"] = json!(file);
        checks.push(check);
        sites.push(site);
    }
    p[1]["result"] = json!(checks);
    g[1]["goals"] = json!(sites);
    g[1]["totalGoals"] = json!(functions.len());
    g[1]["goalsCovered"] = json!(functions.len());
    (p, g)
}

fn paired(file: &str, proof: &[Value], goals: &[Value]) -> Result<()> {
    let mut report = report();
    report.harness = file.into();
    report.inputs_blake3.insert(file.into(), "digest".into());
    let (verdict, sites) = results(0, &encode(proof), &mut report)?;
    assert_eq!(verdict, Verdict::Verified);
    coverage(&encode(goals), &report, &sites)
}

#[test]
fn cpp_qualification_requires_a_unique_scalar_signature() {
    const MIXED: &str = "occupied(unsigned_int,signed_int,bool)";
    for file in ["board.cc", "board.cpp", "board.cxx"] {
        for signature in [SIGNED, MIXED] {
            let (proof, goals) = cpp_pair(file, &[signature, signature]);
            paired(file, &proof, &goals).unwrap();
        }
    }
    let (proof, goals) = cpp_pair("board.c", &[SIGNED]);
    assert!(paired("board.c", &proof, &goals).is_err());
    for other in [
        MIXED,
        "occupied",
        "occupied(unsigned_int)",
        "occupied(signed_int)",
    ] {
        let (proof, goals) = cpp_pair("board.cpp", &[SIGNED, other]);
        assert!(paired("board.cpp", &proof, &goals).is_err(), "{other}");
    }
    for name in [
        "other(signed_int)",
        "occupied()",
        "occupied(,signed_int)",
        "occupied(signed_int,)",
        "occupied(signed_int)tail",
        "occupied(signed_int",
        "occupied((signed_int))",
        "occupied(bogus)",
        "occupied(boolean)",
        "occupied(bool*)",
        "occupied( signed_int)",
        "scope::occupied(signed_int)",
        "occupied(signed_int).coverage.1",
    ] {
        let (proof, goals) = cpp_pair("board.cpp", &[name]);
        assert!(paired("board.cpp", &proof, &goals).is_err(), "{name}");
    }
}

#[test]
fn cpp_qualification_requires_the_full_ids_on_both_sides() {
    let file = "board.cpp";
    let (proof, goals) = cpp_pair(file, &[SIGNED]);
    for id in [
        "other.assertion.1",
        "occupied.foo.assertion.1",
        "occupied.coverage.1",
        "occupied.assertion.0",
        "occupied.assertion.01",
        "occupied.assertion.+1",
    ] {
        let mut p = proof.clone();
        p[1]["result"][0]["property"] = json!(id);
        p[1]["result"][0]["sourceLocation"]["propertyId"] = json!(id);
        assert!(paired(file, &p, &goals).is_err(), "{id}");
    }
    for id in [
        "occupied.coverage.1".into(),
        format!("{SIGNED}.coverage.0"),
        format!("{SIGNED}.assertion.1"),
        format!("{SIGNED}.coverage.1.more"),
    ] {
        let mut g = goals.clone();
        g[1]["goals"][0]["goal"] = json!(id);
        g[1]["goals"][0]["sourceLocation"]["propertyId"] = json!(id);
        assert!(paired(file, &proof, &g).is_err(), "{id}");
    }
}

#[test]
fn cpp_qualification_preserves_multiplicities_and_metadata() {
    let file = "board.cpp";
    let (proof, goals) = cpp_pair(file, &[SIGNED, SIGNED]);
    let (single, _) = cpp_pair(file, &[SIGNED]);
    assert!(paired(file, &single, &goals).is_err());
    let mut duplicate = goals.clone();
    duplicate[1]["goals"][1] = goals[1]["goals"][0].clone();
    assert!(paired(file, &proof, &duplicate).is_err());
    for (key, value) in [("file", "wrong.cpp"), ("line", "4")] {
        let mut g = goals.clone();
        g[1]["goals"][1]["sourceLocation"][key] = json!(value);
        assert!(paired(file, &proof, &g).is_err());
    }
    let mut g = goals.clone();
    g[1]["goals"][1]["description"] = json!("different");
    assert!(paired(file, &proof, &g).is_err());
    let mut p = proof.clone();
    p[1]["result"][0]["description"] = json!("different");
    paired(file, &p, &g).unwrap(); // Reordering is fine.
    g[1]["goals"][1]["status"] = json!("failed");
    assert!(paired(file, &p, &g).is_err());
}

#[test]
fn exact_cpp_site_cannot_mask_contradictory_function_ids() {
    let file = "board.cpp";
    let (proof, mut goals) = cpp_pair(file, &[SIGNED]);
    goals[1]["goals"][0]["sourceLocation"]["function"] = json!("occupied");
    assert!(paired(file, &proof, &goals).is_err());

    let (mut proof, goals) = cpp_pair(file, &["occupied"]);
    paired(file, &proof, &goals).unwrap();
    let id = json!("elsewhere.assertion.1");
    proof[1]["result"][0]["property"] = id.clone();
    proof[1]["result"][0]["sourceLocation"]["propertyId"] = id;
    assert!(paired(file, &proof, &goals).is_err());
}
