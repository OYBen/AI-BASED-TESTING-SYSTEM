use super::*;

#[test]
fn disabled_historical_or_invalid_query_never_selects_live_project_index() {
    assert!(current_query(&json!({"enabled":true}), "潮位"));
    assert!(!current_query(&json!({"enabled":false}), "潮位"));
    assert!(!current_query(&json!({"enabled":true,"as_of":99}), "潮位"));
    assert!(!current_query(&json!({"enabled":true}), " ! "));
    assert!(!current_query(&Value::Null, "潮位"));
}

#[test]
fn mixed_source_observation_is_dropped_whole_without_erasing_independent_support() {
    let entries = vec![
        (json!({"id":"a"}), Value::Null),
        (json!({"id":"b"}), Value::Null),
    ];
    let docs = BTreeMap::from([("file".to_owned(), "description".to_owned())]);
    let (_, allowed) = index_permits("s", &entries, &docs);
    let mixed = vec!["a".to_owned(), "withdrawn".to_owned()];
    let wrong_domain = vec!["file".to_owned()];
    assert!(authorized_groups(&[mixed.clone(), wrong_domain], &allowed).is_empty());
    let independent = vec![mixed, vec!["b".into()], vec!["a".into(), "b".into()]];
    assert_eq!(authorized_groups(&independent, &allowed), ["b", "a"]);
}

#[test]
fn changed_task_or_withdrawn_document_invalidates_response_before_delivery() {
    let entries = vec![(json!({"id":"e"}), Value::Null)];
    let docs = BTreeMap::from([("k".to_owned(), "tide".to_owned())]);
    let (stamp, allowed) = index_permits("delegation", &entries, &docs);
    assert_eq!(
        allowed,
        BTreeSet::from(["knowledge:k".into(), "memory:e".into()])
    );
    assert_ne!(stamp, index_permits("new assignment", &entries, &docs).0);
    assert_ne!(stamp, index_permits("delegation", &[], &docs).0);
    assert_ne!(
        stamp,
        index_permits("delegation", &entries, &BTreeMap::new()).0
    );
}
