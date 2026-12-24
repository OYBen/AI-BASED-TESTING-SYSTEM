{
    // Only the built-in observer may run against a typed local refund plan.
    // Planner output never supplies executable bytes or an observer location.
    let latency = activity == "performance" && serde_json::from_str::<Value>(expectation).is_ok_and(|v|{
        let (Some(order),Some(refund))=(v["order_id"].as_str(),v["refund_id"].as_str()) else{return false};
        [order,refund].iter().all(|s| !s.is_empty() && s.len()<=64 && s.bytes().all(|b|b.is_ascii_alphanumeric()||b"-_".contains(&b)))
            && v==serde_json::json!({"kind":"refund_latency_probe_v1","target_build":build,"order_id":order,"refund_id":refund})
    });
    let assets = if latency || activity == "functional"
        && serde_json::from_str::<crate::refund_rule::RefundAssertion>(expectation)
            .is_ok_and(|a| a.valid())
    {
        let observer = if latency {
            crate::model::Asset {
                id: "refund-latency-observer".into(), version:"1".into(), kind:None,
                digest: digest(include_bytes!("../../../scripts/observe-refund-latency.mjs")),
            }
        } else {crate::model::Asset {
            id: "refund-web-observer".into(), version: "1".into(), kind: None,
            digest: digest(include_bytes!("../../../scripts/observe-refund.mjs")),
        }};
        if !super::asset_catalog::catalog_manifest_usable(tx, &legacy, std::slice::from_ref(&observer))? {
            return Err(STALE);
        }
        vec![observer]
    } else { Vec::new() };
    assets
}
