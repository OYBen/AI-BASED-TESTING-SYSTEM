use super::{
    Error, Store, checklist_admin, knowledge_sources, workbench_accounts::AccountIdentity,
    workspace_auth,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value as V, json};
use std::collections::BTreeMap;
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Query {
    project: Option<String>,
    case_id: Option<i64>,
    task: Option<i64>,
}
fn list(v: &V) -> &[V] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
fn text(v: &V) -> &str {
    v.as_str().unwrap_or_default()
}
fn select(id: &str, trigger: &str, intent: &str) -> bool {
    let words: &[&str] = match id {
        "TPL_BASE_CORE" => return true,
        "TPL_LVL_STATIC_CODE" => &["静态代码", "代码扫描"],
        "TPL_LVL_API" => &["接口", "API"],
        "TPL_LVL_E2E_UI" => &["界面", "端到端"],
        "TPL_LVL_PRE_RELEASE" => &["发布前"],
        "TPL_QA_FUNCTIONAL" => &["功能"],
        "TPL_QA_PERFORMANCE" => &["性能", "压测"],
        "TPL_QA_SECURITY" => &["安全测试"],
        "TPL_QA_COMPATIBILITY" => &["兼容性"],
        "TPL_QA_RELIABILITY" => &["可靠性"],
        "TPL_APP_EXPLORATORY" => &["探索性"],
        "TPL_APP_REGRESSION" => &["回归"],
        "TPL_APP_SMOKE" => &["冒烟"],
        "TPL_ART_EDM_PKG" => &["EDM"],
        _ => return !trigger.is_empty() && intent.contains(trigger),
    };
    words.iter().any(|w| {
        intent.contains(w)
            && !["不测", "排除", "不含", "无需", "不做"]
                .iter()
                .any(|n| intent.contains(&format!("{n}{w}")))
    })
}
pub(super) fn capture(
    db: &Connection,
    id: i64,
    project: Option<&str>,
    now: i64,
) -> Result<(), Error> {
    let (space,key,ord,ver,title,scope,task):(String,String,i64,i64,String,String,Option<i64>)=db.query_row(
 "SELECT i.workspace_id,c.intake_key,c.item_ordinal,c.version,c.title,coalesce((SELECT test_scope FROM master_case_material_updates WHERE case_id=c.id ORDER BY version DESC LIMIT 1),''),t.task_id FROM master_cases c JOIN master_intakes i USING(intake_key) LEFT JOIN checklist_case_tasks t ON t.case_id=c.id WHERE c.id=?1",[id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?)))?;
    let p = project.unwrap_or_default();
    if db
        .prepare(
            "SELECT 1 FROM checklist_instances WHERE case_id=? AND case_version=? AND project=?",
        )?
        .exists(params![id, ver, p])?
    {
        return Ok(());
    }
    let prior:Option<String>=db.query_row("SELECT manifest FROM checklist_instances WHERE case_id=? AND project=? ORDER BY case_version LIMIT 1",params![id,p],|r|r.get(0)).optional()?;
    let manifest = if let Some(old) = prior {
        serde_json::from_str::<V>(&old)?
    } else {
        let cfg = checklist_admin::read(db, &space, project)?;
        let intent = format!("{title} {scope}");
        let selected: Vec<_> = list(&cfg["templates"])
            .iter()
            .filter(|t| select(text(&t["id"]), text(&t["trigger"]), &intent))
            .collect();
        let mut facts = BTreeMap::new();
        for t in &selected {
            for rule in list(&t["rules"]) {
                let field = text(&rule["item_id"]);
                if let Some(def) = list(&cfg["dictionary"])
                    .iter()
                    .find(|d| d["id"] == field && d["active"] != false)
                {
                    let expected = text(&rule["item_revision"])
                        .split('.')
                        .next()
                        .and_then(|n| n.parse::<i64>().ok())
                        .unwrap_or(1);
                    let prior_type:Option<String>=db.query_row("SELECT value_type FROM info_dictionary WHERE field_id=? AND revision=?",params![field,expected],|r|r.get(0)).optional()?;
                    let f = facts
                        .entry(field)
                        .or_insert_with(|| json!({"definition":def,"uses":[]}));
                    if prior_type.as_deref() != def["type"].as_str() {
                        f["incompatible"] = json!(true);
                    }
                    f["uses"].as_array_mut().unwrap().push(json!({"template":t["id"],"name":t["name"],"revision":t["revision"],"origin":t["origin"],"rule":rule}));
                }
            }
        }
        json!({"facts":facts,"version":cfg["version"],"templates":selected.iter().map(|t|&t["name"]).collect::<Vec<_>>()})
    };
    let anchor:Option<i64>=db.query_row("SELECT max(id) FROM agent_observation_events WHERE case_id=? AND event_type IN ('material_recorded','case_accepted')",[id],|r|r.get(0))?;
    let event:i64=db.query_row("INSERT INTO agent_observation_events(event_key,workspace_id,project_id,intake_key,item_ordinal,case_id,task_id,agent_id,stage,kind,event_type,input_json,output_json,context_json,reason,config_version,related_event_id,created_at)
 SELECT ?1,?2,?3,?4,?5,?6,?7,'master','S1','decision','template_selection',?8,?9,'{}','按委托目标与活动匹配已发布模板，同一对象合并采集',version,?10,?11 FROM agent_observation_active WHERE id=1 RETURNING id",
 params![format!("templates:{id}:{ver}:{p}"),space,project,key,ord,id,task,json!({"case_version":ver}).to_string(),json!({"templates":manifest["templates"],"version":manifest["version"],"count":manifest["facts"].as_object().map(|o|o.len())}).to_string(),anchor,now],|r|r.get(0))?;
    db.execute(
        "INSERT INTO checklist_instances VALUES(?,?,?,?,?,?)",
        params![id, ver, space, p, manifest.to_string(), event],
    )?;
    // Notify while holding the transaction. The consumer acquires the same store
    // lock after commit and can only see committed captures.
    super::checklist_provider::WAKE.notify_one();
    Ok(())
}

impl Store {
    pub(crate) fn checklist(
        &self,
        actor: &AccountIdentity,
        space: &str,
        q: Query,
        body: Option<V>,
        now: i64,
    ) -> Result<V, Error> {
        self.checklist_for(&actor.principal_id,actor.superadministrator,space,q,body,now)
    }

    pub(super) fn checklist_for(
        &self, user: &str, admin: bool, space: &str, q: Query, body: Option<V>, now: i64,
    ) -> Result<V, Error> {
        let db = self.db.unchecked_transaction()?;
        let requested=q.project.as_deref();
        let p=requested.filter(|v|!matches!(*v,"__unassigned__"|"__direct__"));
        if body.is_some() && (p!=requested || q.task.is_some()){return Err(Error::NotFound)}

        if !workspace_auth::scope_exists(&db, space, p)? {
            return Err(Error::NotFound);
        }
        let readable = admin || knowledge_sources::permit(&db, user, space, p, false).is_ok();
        let manage = admin || knowledge_sources::permit(&db, user, space, p, true).is_ok();
        let mut out = if let Some(body) = body {
            if !manage {
                return Err(Error::Forbidden("checklist management denied"));
            }
            checklist_admin::write(&db, space, p, user, &body, now)?
        } else if readable {
            checklist_admin::read(&db, space, p)?
        } else {
            if p.is_some() {
                return Err(Error::NotFound);
            }
            workspace_auth::require_workspace_permission(
                &db,
                user,
                "task.create",
                space,
                None,
                "workspace",
                space,
            )?;
            json!({"dictionary":[],"templates":[],"sources":[],"capabilities":[],"priorities":[],"conflicts":[]})
        };
        out["can_manage"] = json!(manage);
        if admin && out["capabilities"].is_array() {
            let mut stmt=db.prepare("SELECT 'service',display_name,'仅支持钉钉消息收发', '' FROM dingtalk_integration_configs WHERE workspace_id=?1
             UNION ALL SELECT 'mcp',name,'客户端授权仅允许访问 SPECUS',coalesce(project_id,'') FROM workspace_mcp_clients
             WHERE workspace_id=?1 AND coalesce(project_id,'') IN ('',?2) AND disabled_at IS NULL")?;
            for row in stmt.query_map([space,p.unwrap_or("")], |r|Ok(json!({"kind":r.get::<_,String>(0)?,"name":r.get::<_,String>(1)?,
             "reason":r.get::<_,String>(2)?,"project":r.get::<_,String>(3)?,"selectable":false})))? {
                out["capabilities"].as_array_mut().unwrap().push(row?);
            }
        }
        if !manage {
            out["drafts"] = json!([]);
            out["capabilities"] = json!([]);
            if let Some(sources) = out["sources"].as_array_mut() {
                for source in sources {
                    source["capability_ref"] = V::Null;
                }
            }
        }
        let mut cases = vec![];
        if admin
            || workspace_auth::require_workspace_permission(
                &db,
                user,
                "task.create",
                space,
                None,
                "workspace",
                space,
            )
            .is_ok()
        {
            let mut stmt=db.prepare("SELECT c.id,c.version,t.task_id,CASE WHEN t.task_id IS NULL THEN i.project_id ELSE s.delivery_project_id END,i.principal_id,c.title,
 coalesce(u.target_build,''),coalesce(u.test_scope,''),f.manifest,f.event_id
 FROM master_cases c JOIN master_intakes i USING(intake_key)
 LEFT JOIN checklist_case_tasks t ON t.case_id=c.id LEFT JOIN task_scopes s ON s.task_id=t.task_id
 LEFT JOIN master_case_material_updates u ON u.case_id=c.id AND u.version=(SELECT max(version) FROM master_case_material_updates WHERE case_id=c.id)
 JOIN checklist_instances f ON f.case_id=c.id AND f.project=coalesce(s.delivery_project_id,'')
 AND f.case_version=(SELECT max(case_version) FROM checklist_instances WHERE case_id=c.id AND project=f.project)
 WHERE i.workspace_id=?1 AND f.workspace=?1 AND (?2 OR i.principal_id=?3) AND (?4 IS NULL OR CASE WHEN t.task_id IS NULL THEN i.project_id ELSE s.delivery_project_id END=?4)
 AND (?5 IS NULL OR c.id=?5) AND (t.task_id IS NULL OR s.workspace_id=?1)
 AND NOT EXISTS (SELECT 1 FROM master_conversation_inbound b JOIN conversation_messages m ON m.id=b.message_id
 JOIN conversation_segments g ON g.id=m.segment_id WHERE b.intake_key=i.intake_key AND
 (m.content_state<>'available' OR g.body_allowed=0 OR m.recorded_at+g.retention_seconds<=?6))
 ORDER BY c.id DESC")?;
            let mut rows = stmt.query(params![space, admin, user, p, q.case_id, now])?;
            while let Some(row) = rows.next()? {
                let case: i64 = row.get(0)?;
                let ver: i64 = row.get(1)?;
                let task: Option<i64> = row.get(2)?;
                let project: Option<String> = row.get(3)?;
                if q.task.is_some_and(|id|task!=Some(id)) ||
                   requested==Some("__unassigned__") && (project.is_some() || task.is_some()) ||
                   requested==Some("__direct__") && (project.is_some() || task.is_none()) {continue}
                let dest = project.as_deref();
                if let Some(pr) = dest
                    && super::projects::project_allowed(&db, user, admin, space, pr).is_err()
                {
                    continue;
                }
                if let Some(t) = task
                    && !admin
                    && workspace_auth::require_workspace_permission(
                        &db,
                        user,
                        "task.read",
                        space,
                        dest,
                        "task",
                        &t.to_string(),
                    )
                    .is_err()
                {
                    continue;
                }
                let holder: String = row.get(4)?;
                let title: String = row.get(5)?;
                let build: String = row.get(6)?;
                let observed:Option<String>=db.query_row("SELECT json_extract(summary,'$.observed_build') FROM master_case_completions WHERE case_id=? AND task_id=? AND case_version=?",params![case,task,ver],|r|r.get(0)).optional()?.flatten();
                // For split work the functional evidence may predate a later performance-only supplement.
                // Only surface the actual observation for the same target and the current authorized child.
                let mut observed=observed;
                if observed.is_none() && !build.is_empty() && let Some(parent)=task {
                    let proof:Option<(i64,i64,String)>=db.query_row("SELECT w.task_id,a.id,a.evidence
                      FROM master_case_activity_workers w JOIN attempts a ON a.task_id=w.task_id
                      JOIN master_planning_work p ON p.id=w.work_id
                      JOIN task_scopes s ON s.task_id=w.task_id JOIN execution_node_attempt_admissions e ON e.attempt_id=a.id
                      WHERE w.case_id=? AND p.task_id=? AND w.activity_id='functional' AND a.status='submitted'
                      AND s.workspace_id=? AND s.delivery_project_id=? AND json_extract(p.manifest,'$.case_basis.target_build')=?
                      AND NOT EXISTS(SELECT 1 FROM attempts newer WHERE newer.task_id=a.task_id AND newer.id>a.id)",
                      params![case,parent,space,dest,build],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
                    if let Some((child,attempt,raw))=proof {
                        let can=|op|workspace_auth::require_workspace_permission(&db,user,op,space,dest,"task",&child.to_string()).is_ok();
                        if admin || can("task.read") && (can("task.evidence.read") || can("workspace.evidence.summary.read")){
                            let mut values=std::collections::BTreeSet::new();
                            for evidence in serde_json::from_str::<Vec<crate::model::Evidence>>(&raw).unwrap_or_default().iter().take(16){
                                let size:Option<i64>=db.query_row("SELECT size_bytes FROM evidence_uploads WHERE attempt_id=? AND digest=? AND size_bytes BETWEEN 1 AND 65536",params![attempt,evidence.digest],|r|r.get(0)).optional()?;
                                if let Some(n)=size && let Ok(bytes)=crate::evidence::read(&self.evidence_dir,attempt,evidence,n as usize)
                                  && let Ok(doc)=serde_json::from_slice::<V>(&bytes) && doc["task_id"]==child && doc["execution_kind"]=="controlled_refund"
                                  && let Some(actual)=super::projects::observed_build(&doc){values.insert(actual.to_owned());}
                            }
                            if values.len()==1 { observed=values.pop_first(); }
                        }
                    }
                }
                let policy:Option<String>=db.query_row("SELECT policy FROM master_version_intent WHERE case_id=?",[case],|r|r.get(0)).optional()?;
                let scope: String = row.get(7)?;
                let manifest: V = serde_json::from_str(&row.get::<_, String>(8)?)?;
                let event: i64 = row.get(9)?;
                let access =
                    |id: &str| knowledge_sources::permit(&db, id, space, dest, false).is_ok();
                let cfg = if (admin || access(user)) && access(&holder) {
                    checklist_admin::read(&db, space, dest)?
                } else {
                    V::Null
                };
                let mut items = vec![];
                for (field, f) in manifest["facts"].as_object().into_iter().flatten() {
                    let uses = list(&f["uses"]);
                    let joined = |key: &str| {
                        uses.iter()
                            .map(|u| text(&u["rule"][key]))
                            .collect::<std::collections::BTreeSet<_>>()
                            .into_iter()
                            .collect::<Vec<_>>()
                            .join("、")
                    };
                    let mut value = match field.as_str() {
                        "I002" => space,
                        "I003" => dest.unwrap_or(""),
                        "I005" => &title,
                        "I057" => &build,
                        "I058" => observed.as_deref().unwrap_or(""),
                        "I013" => scope
                            .split('；')
                            .next()
                            .and_then(|s| s.strip_prefix("功能："))
                            .unwrap_or(""),
                        "I062" => scope
                            .split('；')
                            .find_map(|s| s.strip_prefix("性能："))
                            .and_then(|s| s.split('，').next())
                            .filter(|s| {
                                (s.contains("环境") || s.contains("PERF-"))
                                    && !["未提供", "待补", "未确认", "缺少"]
                                        .iter()
                                        .any(|word| s.contains(word))
                            })
                            .unwrap_or(""),
                        _ => "",
                    }
                    .to_string();
                    let mut sources = vec![];
                    let mut inapplicable=field=="I004" && dest.is_some();
                    if let Some(label)=match field.as_str(){
                        "I001"=>Some("被测系统"),"I017"=>Some("功能预期"),"I020"=>Some("目标环境"),"I023"=>Some("第三方"),"I038"=>Some("负载模型"),_=>None
                    }{
                        let declared=title.split(['，','；',';']).filter_map(|piece|piece.trim().split_once(['：',':']))
                          .filter(|(k,v)|k.trim()==label && !v.trim().is_empty() && !matches!(v.trim(),"未知"|"待定"|"待补"|"无"))
                          .map(|(_,v)|v.trim()).collect::<std::collections::BTreeSet<_>>();
                        if declared.len()==1{
                           value=declared.first().unwrap().to_string();
                           if field=="I023" && matches!(value.as_str(),"不涉及"|"不适用"){inapplicable=true;}
                        }
                    }
                    let mut vals = std::collections::BTreeSet::new();
                    let mut resolved = std::collections::BTreeSet::new();
                    for src in list(&cfg["sources"]).iter().filter(|s| {
                        s["available"] == true && list(&s["fields"]).contains(&json!(field))
                    }) {
                        let Some(sid) = src["source_id"].as_i64() else {
                            continue;
                        };
                        let rev = src["source_revision"].as_i64().unwrap_or(-1);
                        let priority: Option<i64> = if dest.is_none() {
                            Some(
                                if list(&cfg["priorities"])
                                    .iter()
                                    .any(|m| m["source_id"] == sid && m["item_id"] == *field)
                                {
                                    1
                                } else {
                                    0
                                },
                            )
                        } else {
                            db.query_row("SELECT priority FROM info_project_candidates WHERE workspace_id=? AND project_id=? AND field_id=? AND source_id=?",params![space,dest,field,sid],|r|r.get(0)).optional()?
                        };
                        let Some(rank) = priority else { continue };
                        let mut results = vec![];
                        let mut st=db.prepare("SELECT record_ref,value,result FROM checklist_results WHERE case_id=? AND case_version=? AND field_id=? AND source_id=? AND source_revision=? AND object_key='target'")?;
                        let mut rr = st.query(params![case, ver, field, sid, rev])?;
                        while let Some(hit) = rr.next()? {
                            let state: String = hit.get(2)?;
                            let v: Option<String> = hit.get(1)?;
                            if let Some(v) = v.as_ref().filter(|v| {
                                !v.is_empty()
                                    && matches!(state.as_str(), "candidate" | "applicable")
                            }) {
                                vals.insert(v.clone());
                                if state == "applicable" {
                                    resolved.insert(v.clone());
                                }
                            }
                            results.push(
                                json!({"record":hit.get::<_,String>(0)?,"value":v,"status":state}),
                            );
                        }
                        sources.push(json!({"source_id":sid,"mode":src["mode"],"name":src["name"],"revision":rev,"priority":rank,"results":results}));
                    }
                    sources.sort_by_key(|v| std::cmp::Reverse(v["priority"].as_i64()));
                    if !value.is_empty() {
                        vals.insert(value.clone());
                        resolved.insert(value.clone());
                    }
                    let applicable = !resolved.is_empty();
                    if applicable {
                        vals = resolved;
                    }
                    let status = if f["incompatible"] == true {
                        "待确认"
                    } else if inapplicable {
                        "不适用"
                    } else if vals.len() > 1 {
                        "存在冲突"
                    } else if applicable {
                        "已获取"
                    } else if !vals.is_empty() {
                        "待确认"
                    } else {
                        "待获取"
                    };
                    if !vals.is_empty() {
                        value = vals.into_iter().collect::<Vec<_>>().join(" / ")
                    }
                    if f["incompatible"] == true {
                        value.clear();
                        sources.clear();
                    }
                    let info_state=match (field.as_str(),policy.as_deref()){
                        ("I057"|"I058",_) if !value.is_empty() && status=="已获取"=>"已明确",
                        ("I057",Some("any"))=>"不限定",
                        ("I057",Some("future"))=>"待产生",
                        ("I057",Some("url"|"deployed"|"fix_pending"))|("I058",Some(_))=>"待获取",
                        ("I057",_)=>"未提供",
                        _=>status,
                    };
                    let tracked=policy.is_some() && matches!(field.as_str(),"I057"|"I058") || track(field,&manifest,&title,&scope) || f["incompatible"]==true || !value.is_empty() || status=="存在冲突";
                    for source in &mut sources {
                        if let Some(records)=source["results"].as_array_mut(){
                            for record in records{
                                record["adopted"]=json!(status=="已获取" && record["status"]=="applicable" && record["value"]==value);
                            }
                        }
                    }
                    items.push(json!({"field_id":field,"version_policy":policy,"information_state":info_state,"tracked":tracked,"label":f["definition"]["name"],"object_key":"target","status":status,"impact":joined("missing_action"),"activity":uses.iter().map(|u|text(&u["name"])).collect::<Vec<_>>().join("、"),"value":value,"reason":if f["incompatible"]==true{"引用版本与当前字段类型不同，需核对"}else if status=="不适用"{if field=="I004"{"已有项目归属"}else{"委托人明确声明不涉及"}}else if status=="存在冲突"{"来源值不一致，保留待澄清"}else if applicable{"已核对当前办件材料或适用依据"}else{"尚无适用依据"},"event_id":event,"sources":sources,"rules":uses}));
                }
                super::checklist_reply::overlay(&db,case,ver,&mut items)?;
                let actual=items.iter().find(|x|x["field_id"]=="I058").map(|x|text(&x["value"]).to_string()).unwrap_or_default();
                if !actual.is_empty() && !build.is_empty() && actual!=build {
                    for item in items.iter_mut().filter(|x|x["field_id"]=="I058"){
                        item["reason"]=json!("部署观测与目标构建不一致，保留两项依据，执行前核对环境");
                    }
                }
                for item in &mut items{
                    if item["question_id"].is_number() && item["status"]=="已获取" {
                        let chosen=item["value"].clone();
                        if let Some(sources)=item["sources"].as_array_mut(){
                            for src in sources{
                                if let Some(hits)=src["results"].as_array_mut(){
                                    for hit in hits{hit["adopted"]=json!(hit["value"]==chosen);}
                                }
                            }
                        }
                    }
                }
                cases.push(json!({"case_uuid":super::public_id(&db,"case",case)?,"task_uuid":task.map(|id|super::public_id(&db,"task",id)).transpose()?,"case_id":case,"version":ver,"task_id":task,"project_id":dest,"items":items,"templates":manifest["templates"],"config_version":manifest["version"],"reason":"按委托目标与活动组合，同一对象合并采集"}));
            }
        }
        out["cases"] = json!(cases);
        db.commit()?;
        Ok(out)
    }
}

// Display the active dependencies of the actual request. Matching a template
// alone does not turn each optional or later-stage rule into an active question.
fn track(field:&str,manifest:&V,title:&str,scope:&str)->bool{
 let intent=format!("{title} {scope}");
 let has=|terms:&[&str]|terms.iter().any(|word|intent.contains(word));
 let perf=select("TPL_QA_PERFORMANCE","",&intent);
 let functional=select("TPL_QA_FUNCTIONAL","",&intent);
 match field{
 "I001"|"I002"|"I003"|"I005"|"I013"|"I057"=>true,
 "I004"=>has(&["直属","无项目"]),
 "I017"=>functional||has(&["预期","断言"]),
 "I020"=>perf||has(&["环境","部署","端到端"]),
 "I023"=>has(&["第三方","外部依赖","模拟依赖","mock"]),
 "I038"|"I062"=>perf,
 "I040"=>perf&&has(&["响应","延迟","耗时","P95"]),
 "I039"=>perf&&has(&["吞吐","TPS","QPS"]),
 "I041"=>perf&&has(&["错误率"]),
 "I042"=>perf&&has(&["数据量"]),
 "I058"=>has(&["部署","发布前","实际版本"]),
 "I022"=>has(&["测试数据","数据准备"]),
 "I059"=>has(&["历史用例","复用用例"]),
 "I060"=>has(&["缺陷","历史问题"]),
 "I064"=>has(&["回归清单","用例清单"]),
 _=>{
 let f=&manifest["facts"][field];
 let name=text(&f["definition"]["name"]);
 (!name.is_empty() && intent.contains(name)) || list(&f["uses"]).iter().any(|u|{
 let template=text(&u["template"]);
 (template.starts_with("TPL_LVL_")||template.starts_with("TPL_ART_")||template.starts_with("TPL_CUSTOM_")||
 matches!(template,"TPL_QA_SECURITY"|"TPL_QA_RELIABILITY"|"TPL_QA_COMPATIBILITY"|"TPL_APP_EXPLORATORY")) && u["rule"]["required_level"]!="OPTIONAL"
 })
 }
 }
}
