const STEPS:[&str;5]=["bound/all","bound/presale","bound/regular","unbound/all","unselected/all"];
pub(super) fn auto_dispatch(tx:&rusqlite::Transaction<'_>,work_id:i64,manifest:&Value,objective:&str,
    expectation:&str,checks:Vec<String>,proposal_digest:&str,now:i64,legacy:bool)->Result<Option<Value>,Error>{
    let c=&manifest["case_basis"];
    // Browser / generic agent-exec work runs through the owner's capability heartbeat after Inspector reconciles exit.
    if browser_target(manifest).is_some() || agent_exec_targets(manifest).is_some() {return Ok(None)}
    // A planning result is durable even when its executable order probe has no build yet.
    if c["target_build"].is_null() && c["execution_dependency"].is_string() {return Ok(None)}
    let scope=c["test_scope"].as_str().unwrap_or_default();
    if manifest["target_environment"]!="synthetic-local" || manifest["activities"][0]["id"]!="case-scope"
        || manifest["activities"][0]["state"]!="ready" || !scope.contains("海外店铺") || !scope.contains("订单") {
        return if checks.is_empty(){Ok(None)}else{Err(STALE)}
    }
    let mut contract=json!({"kind":"membership-orders-local-v1","target_build":c["target_build"],"expectation":expectation,
        "plan_digest":proposal_digest,"work_id":work_id});
    if checks.is_empty(){
        if !legacy || !objective.contains("tmall_i18n") || !objective.contains("is_presale") || !objective.contains("订单"){return Ok(None)}
    } else {
        if checks.len()!=STEPS.len() || !STEPS.iter().all(|step|checks.iter().any(|s|s==step)){return Err(STALE)}
        contract["checks"]=json!(checks);
    }
    let spec=contract.to_string();
    let case=c["case_id"].as_i64().ok_or(STALE)?;
    let lookup=||tx.query_row("SELECT a.task_id FROM master_case_activity_workers a JOIN tasks t ON t.id=a.task_id
        WHERE a.case_id=?1 AND a.activity_id='case-scope' AND a.work_id=?2 AND a.proposal_digest=?3
        AND t.expectation=?4",params![case,work_id,proposal_digest,spec],|r|r.get::<_,i64>(0)).optional();
    let old=lookup()?;
    if old.is_none(){
        issue_activity_worker(tx,work_id,manifest,"case-scope",objective,&spec,proposal_digest,now)?;
    }
    let worker=lookup()?.ok_or(STALE)?;
    Ok(Some(json!({"case_id":case,"task_id":c["task_id"],"work_id":work_id,"worker_task_id":worker,"reused":old.is_some()})))
}

pub(super) fn settle(tx:&rusqlite::Transaction<'_>,root:&std::path::Path,child:i64,now:i64)->Result<(),Error>{
    let row=tx.query_row("SELECT b.case_id,b.case_version,w.task_id,w.id,w.manifest,w.digest,r.proposal_digest,
        t.expectation,a.id,a.generation,a.outcome,a.evidence FROM master_case_activity_workers x
        JOIN master_case_planning_basis b ON b.work_id=x.work_id AND b.case_id=x.case_id
        JOIN master_planning_work w ON w.id=b.work_id AND w.state='ready'
        JOIN master_planning_results r ON r.work_id=w.id AND r.manifest_digest=w.digest AND r.proposal_digest=x.proposal_digest
        JOIN master_planning_leases l ON l.work_id=w.id AND l.generation=r.generation AND l.accepted_at IS NOT NULL
        JOIN task_lifecycle_exclusive_children k ON k.parent_task_id=w.task_id AND k.child_task_id=x.task_id
        JOIN tasks t ON t.id=x.task_id AND t.status='submitted' AND t.role_id='test-worker'
        JOIN attempts a ON a.task_id=t.id AND a.status='submitted' AND a.outcome=t.outcome
        JOIN execution_node_attempt_admissions e ON e.attempt_id=a.id
        WHERE x.task_id=? AND x.activity_id='case-scope' AND a.outcome IN ('passed','failed')
        AND a.generation=(SELECT max(generation) FROM attempts WHERE task_id=t.id)
        AND NOT EXISTS(SELECT 1 FROM master_case_completions WHERE case_id=x.case_id)
        AND NOT EXISTS(SELECT 1 FROM shared_delivery_history WHERE task_id=w.task_id)
        AND NOT EXISTS(SELECT 1 FROM task_lifecycle_exclusive_children WHERE parent_task_id=w.task_id AND child_task_id<>t.id)",
        [child],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?,r.get::<_,i64>(2)?,r.get::<_,i64>(3)?,
            r.get::<_,String>(4)?,r.get::<_,String>(5)?,r.get::<_,String>(6)?,r.get::<_,String>(7)?,
            r.get::<_,i64>(8)?,r.get::<_,i64>(9)?,r.get::<_,String>(10)?,r.get::<_,String>(11)?))).optional()?;
    let Some((case,version,parent,work,raw,hash,plan,contract,attempt,generation,outcome,evidence))=row else{return Ok(())};
    let manifest:Value=serde_json::from_str(&raw)?;
    let spec:Value=serde_json::from_str(&contract)?;
    if digest(raw.as_bytes())!=hash || manifest["target_environment"]!="synthetic-local"
        || manifest["activities"].as_array().map(Vec::len)!=Some(1) || manifest["activities"][0]["id"]!="case-scope"
        || spec["kind"]!="membership-orders-local-v1" || spec["plan_digest"]!=plan || spec["work_id"]!=work
        || spec["target_build"]!=manifest["case_basis"]["target_build"] {return Ok(())}
    match verify_work(tx,work,parent,&manifest){
        Ok(Some(_))=>(), Ok(None)|Err(Error::Forbidden(_)|Error::Conflict(_)|Error::NotFound)=>return Ok(()),
        Err(e)=>return Err(e)
    }
    super::task_lifecycle::ensure_dispatch(tx,parent)?;
    let entries:Vec<crate::model::Evidence>=serde_json::from_str(&evidence)?;
    let [file]=entries.as_slice() else{return Ok(())};
    let bytes=super::review::read_registered_evidence(tx,root,attempt,file)?;
    let Ok(report)=serde_json::from_slice::<Value>(&bytes) else{return Ok(())};
    let obs=&report["observations"];
    if report["execution_kind"]!="synthetic_membership_orders" || report["business_execution_performed"]!=true
        || report["task_id"]!=child || report["attempt_id"]!=attempt || report["generation"]!=generation
        || report["outcome"]!=outcome || obs["environment"]!="synthetic-local" || obs["profile"]!=spec{return Ok(())}
    let Some(rows)=obs["checks"].as_array() else{return Ok(())};
    if rows.len()!=STEPS.len(){return Ok(())}
    let mut passed=0;
    for (step,(ids,cents)) in STEPS.iter().zip([(vec![1,2,3],3475),(vec![1,3],2225),(vec![2],1250),(vec![],0),(vec![],0)]){
        let (shop,mode)=step.split_once('/').ok_or(STALE)?;
        let Some(row)=rows.iter().find(|x|x["shop"]==shop && x["mode"]==mode) else{return Ok(())};
        let expected=json!({"ids":ids,"count":ids.len(),"amount_cents":cents});
        let ok=row["actual"]==expected;
        if row["expected"]!=expected || row["passed"]!=ok{return Ok(())}
        if ok {passed+=1;}
    }
    if (passed==rows.len())!=(outcome=="passed"){return Ok(())}
    let observed=rows.first().and_then(|v|v["observed_build"].as_str()).filter(|b|!b.is_empty()
        && spec["target_build"]==*b && rows.iter().all(|v|v["observed_build"]==*b));
    let summary=json!({"observed_build":observed,"actor":"system:order-evidence-v1","environment":"synthetic-local","outcome":outcome,
        "passed":passed,"total":rows.len(),"evidence_digest":file.digest,"plan_digest":plan,"completed_at":now});
    if tx.execute("UPDATE tasks SET status='submitted',outcome=? WHERE id=? AND status='received'",params![outcome,parent])?!=1{return Err(STALE)}
    tx.execute("INSERT INTO master_case_completions VALUES(?,?,?,?,?,?,?)",params![case,version,parent,work,attempt,summary.to_string(),now])?;
    super::event(tx,parent,None,"system_order_evidence_settled",now)?;
    Ok(())
}

