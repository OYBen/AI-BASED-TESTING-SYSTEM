#[test]
fn browser_access_is_project_scoped(){
    let mut p=json!({"workspace":"w","project":"p","origin":"https://example.org","paths":["https://example.org/map"]});
    let allowed=|p:&Value,t,project:&str|browser_access(p,&json!({"workspace":"w","project_id":project,"parent_task":t}),"https://example.org","https://example.org/map");
    assert!(allowed(&p,1,"p")&&allowed(&p,2,"p"));
    assert!(!allowed(&p,1,"other"));
    p["work_id"]=json!(1);
    assert!(!allowed(&p,1,"p"));
    p["parent_task"]=json!(1);p["plan_digest"]=json!("d".repeat(64));
    let mut migrated=project_grants(json!({"targets":[p.clone()],"references":[p]}));
    assert!(migrated["references"][0]["work_id"]==1);
    let grant=&mut migrated["targets"][0];
    assert!(allowed(grant,53,"p") && allowed(grant,72,"p") && !allowed(grant,53,"q"));
    grant["enabled"]=json!(false);assert!(!allowed(grant,53,"p"));
}
#[test]
fn browser_access_ignores_task_but_not_resource_changes(){
    let target="https://stand.invalid:8443/atlas?zone=orchard#relief";
    let mut p=json!({"workspace":"seed","project":"atlas","origin":"https://stand.invalid:8443","paths":[target],"environment":"QA"});
    let mut s=json!({"workspace":"seed","project_id":"atlas","shared_context":{"environment":"QA"}});
    let allows=|p:&Value,s:&Value,t:&str|browser_access(p,s,"https://stand.invalid:8443",t);
    assert!(allows(&p,&s,target));
    assert!(!allows(&p,&s,&target.replace("orchard","orchards")));
    s["workspace"]=json!("other");
    assert!(!allows(&p,&s,target));
    s["workspace"]=json!("seed");
    p["environment"]=json!("prod");
    assert!(!allows(&p,&s,target));
}
