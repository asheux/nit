use nit_multiway::{policy::is_solution, Value};

#[test]
fn legacy_scores_and_tiers_cannot_rank_or_accept_a_node() {
    let legacy = r#"{"gated":false,"score":0.99,"tier":"Replicator"}"#;
    let value: Value = serde_json::from_str(legacy).unwrap();
    assert_eq!(value, Value::gate_verdict(false));
    assert!(!is_solution(&value));
    assert_eq!(serde_json::to_string(&value).unwrap(), r#"{"gated":false}"#);
    assert!(!Value::gate_verdict(true).is_viable());
}
