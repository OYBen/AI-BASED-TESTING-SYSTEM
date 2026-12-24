use super::*;
#[test]
fn ack_does_not_equal_use_and_missing_source_hides_adoption() {
    let mut c = Counts::default();
    let hidden = BTreeMap::new();
    let proof = BTreeSet::new();
    for op in ["ack", "ack", "read", "adopt", "correct"] {
        c.add(10, op, &json!({"id":"revoked"}), &hidden, &proof, 1);
    }
    let v = c.summary();
    assert_eq!(v["acknowledged_work"], 1);
    for k in [
        "queried_work",
        "read",
        "adopt_intent",
        "proposed_corrections",
    ] {
        assert_eq!(v[k], 0)
    }
}
#[test]
fn correction_requires_exact_attempt_and_call_and_is_deduplicated() {
    let mut c = Counts::default();
    let entries = BTreeMap::from([("r".to_owned(), 42)]);
    let proof = BTreeSet::from([(3, 7)]);
    for op in ["query", "adopt", "read", "reject", "correct", "correct"] {
        c.add(
            11,
            op,
            &json!({"id":"r","current_attempt":3,"current_call":7}),
            &entries,
            &proof,
            2,
        );
    }
    c.add(
        11,
        "correct",
        &json!({"id":"r","current_attempt":4,"current_call":7}),
        &entries,
        &proof,
        2,
    );
    let v = c.summary();
    assert_eq!(v["proposed_corrections"], 2);
    assert_eq!(v["linked_observations"], 1);
    assert_eq!(v["adopt_intent"], 0);
    assert_eq!(v["reject_intent"], 1);
}
#[test]
fn same_work_and_reference_with_both_intents_counts_once_as_mixed() {
    let mut c = Counts::default();
    let visible = BTreeMap::from([("r".to_owned(), 42)]);
    for op in ["read","adopt","reject","adopt"] {
        c.add(12,op,&json!({"id":"r"}),&visible,&BTreeSet::new(),3);
    }
    let v = c.summary();
    assert_eq!(v["mixed_intent"],1);
    assert_eq!(v["adopt_intent"],0);
    assert_eq!(v["reject_intent"],0);
}
