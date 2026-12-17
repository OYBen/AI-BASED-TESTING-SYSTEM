use crate::model::Error;
use rusqlite::{Connection, params};
use serde_json::{Value as V, json};
use std::collections::BTreeSet;

type Res<T> = Result<T, Error>;
const BAD: Error = Error::BadRequest("信息项或清单配置不合法");
const STALE: Error = Error::Conflict("配置已更新，请刷新后比较差异");
fn arr(v: &V) -> &[V] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
fn find<'a>(v: &'a V, id: &V) -> Option<&'a V> {
    arr(v).iter().find(|x| x["id"] == *id)
}
fn text<'a>(v: &'a V, k: &str) -> Res<&'a str> {
    v[k].as_str()
        .filter(|s| !s.trim().is_empty() && s.len() <= 2048 && !s.contains('\0'))
        .ok_or(BAD)
}
fn key_rules(t: &V) -> V {
    let mut copy = t.clone();
    if let Some(m) = copy.as_object_mut() {
        m.remove("origin");
        m.remove("revision");
        let mut rules = json!({});
        for r in arr(&t["rules"]) {
            if let Some(k) = r["item_id"].as_str() {
                rules[k] = r.clone()
            }
        }
        m.insert("rules".into(), rules);
    }
    copy
}
// Only compare the same rule property. Deletion vs modification is a conflict
// at the rule boundary; independent changes flow through immediately.
fn merge(b: &V, p: &V, l: &V, path: &mut Vec<String>, id: &str, conflicts: &mut Vec<V>) -> V {
    if b == l || p == l {
        return p.clone();
    }
    if b == p {
        return l.clone();
    }
    if p.is_object() && l.is_object() && b.is_object() {
        let mut out = json!({});
        for k in [b, p, l]
            .iter()
            .flat_map(|x| x.as_object().unwrap().keys())
            .collect::<BTreeSet<_>>()
        {
            path.push(k.clone());
            let value = merge(&b[k], &p[k], &l[k], path, id, conflicts);
            path.pop();
            if !value.is_null() {
                out[k] = value
            }
        }
        return out;
    }
    conflicts.push(json!({"template_id":id,"item_id":path.get(1),"property":path.last(),"parent":p,"local":l,"base":b}));
    l.clone()
}
fn merged(id: &str, b: &V, p: &V, l: &V, origin: &str, c: &mut Vec<V>) -> V {
    if b.is_null() && p.is_null() {
        let mut t = l.clone();
        t["origin"] = json!(origin);
        return t;
    }
    let mut t = merge(
        &key_rules(b),
        &key_rules(p),
        &key_rules(l),
        &mut vec![],
        id,
        c,
    );
    let rules = t["rules"]
        .as_object()
        .map(|rs| rs.values().cloned().collect::<Vec<_>>())
        .unwrap_or_default();
    t["rules"] = V::Array(rules);
    t["revision"] = if b["revision"] == p["revision"] {
        l["revision"].clone()
    } else {
        json!(format!(
            "{}+{}",
            p["revision"].as_str().unwrap_or_default(),
            l["revision"].as_str().unwrap_or_default()
        ))
    };
    t["origin"] = json!(origin);
    t
}
fn rows(db: &Connection, query: &str, w: &str, p: &str) -> Res<Vec<V>> {
    let mut stmt = db.prepare(query)?;
    let mut out = vec![];
    for x in stmt.query_map([w, p], |r| r.get::<_, String>(0))? {
        out.push(serde_json::from_str(&x?)?)
    }
    Ok(out)
}
fn supply(db: &Connection, w: &str, p: &str) -> Res<(Vec<V>, Vec<V>, Vec<V>)> {
    let mut caps=rows(db,"SELECT json_object('kind',kind,'reference',reference,'name',name,'project',project)
 FROM effective_read_capabilities WHERE workspace=?1 AND project IN ('',?2) AND active=1 ORDER BY project DESC,kind,name",w,p)?;
    let mut sources=rows(db,"SELECT json_object('source_id',s.id,'name',s.name,'source_revision',s.index_revision,
 'mode',coalesce(b.mode,s.source_type),'inherited',json(iif(s.project_id IS NULL AND ?2<>'','true','false')),
 'capability_kind',b.capability_kind,'capability_ref',b.capability_ref,'repository_id',b.repository_id,
 'repository_revision',b.repository_revision,
 'fields',(SELECT json_group_array(o.field_id) FROM info_source_offer o WHERE o.source_id=s.id AND o.source_revision=s.index_revision))
 FROM knowledge_sources s LEFT JOIN checklist_source_binding b ON b.source_id=s.id AND b.revision=s.index_revision
 WHERE s.workspace_id=?1 AND s.active=1 AND s.usage IN ('input','both')
 AND (coalesce(s.project_id,'')=?2 OR (s.project_id IS NULL AND EXISTS(SELECT 1 FROM knowledge_inheritance h
 WHERE h.workspace_id=?1 AND h.project_id=?2 AND h.enabled=1)
 AND NOT EXISTS(SELECT 1 FROM knowledge_exclusions e WHERE e.workspace_id=?1 AND e.project_id=?2 AND e.source_id=s.id))) ORDER BY s.id",w,p)?;
    let repos: Vec<_> = sources
        .iter()
        .filter(|s| s["mode"] == "git")
        .map(|s| (s["source_id"].clone(), s["source_revision"].clone()))
        .collect();
    for src in &mut sources {
        let cap = caps.iter().any(|c| {
            c["kind"] == src["capability_kind"]
                && c["reference"] == src["capability_ref"]
                && (src["inherited"] != true || c["project"] == "")
        });
        let repo = src["repository_id"].is_null()
            || repos
                .iter()
                .any(|(i, r)| *i == src["repository_id"] && *r == src["repository_revision"]);
        src["available"] =
            json!(repo && (cap || src["capability_ref"].is_null() && src["mode"] != "dynamic"));
        if !cap && src["capability_kind"]!="skill" {
            src["capability_kind"] = V::Null;
            src["capability_ref"] = V::Null
        }
        if !repo {
            src["repository_id"] = V::Null;
            src["repository_revision"] = V::Null
        }
    }
    // A package declaration describes supported tools, never grants access.
    for cap in &mut caps {
        cap["actions"] = json!(["read"]);
        cap["fields"] = json!(
            sources
                .iter()
                .filter(|s| s["capability_kind"] == cap["kind"]
                    && s["capability_ref"] == cap["reference"]
                    && s["available"] == true)
                .flat_map(|s| arr(&s["fields"]))
                .filter_map(V::as_str)
                .collect::<BTreeSet<_>>()
        );
    }
    let declared=rows(db,"SELECT json_object('kind','skill','reference',v.action,'name',v.entry||' · '||v.action,
 'project',coalesce(s.project_id,''),'repository',s.id,'commit',v.commit_id,'selectable',json('false'))
 FROM verified_skill_offers v JOIN knowledge_sources s ON s.id=v.source_id
 JOIN knowledge_git_checks g ON g.source_id=s.id AND g.observed_commit=v.commit_id
 WHERE s.workspace_id=?1 AND coalesce(s.project_id,'') IN ('',?2) AND s.active=1 AND s.index_revision=v.revision",w,p)?;
    for d in declared {
        if !repos.iter().any(|(id,_)|id==&d["repository"]) {continue}
        if let Some(c)=caps.iter_mut().find(|c|c["kind"]=="skill" && c["reference"]==d["reference"] && c["project"]==d["project"]){
            c["name"]=d["name"].clone();
        } else {caps.push(d)}
    }
    for src in &mut sources {
        if src["capability_kind"]=="skill" && !caps.iter().any(|c| c["kind"]=="skill" && c["reference"]==src["capability_ref"] && (src["inherited"]!=true || c["project"]=="")) {
            src["capability_ref"]=V::Null;
            src["capability_kind"]=V::Null;
        }
    }
    let mut priorities=rows(db,"SELECT json_object('item_id',field_id,'source_id',source_id,'project',project)
 FROM info_source_priority WHERE workspace=?1 AND project IN ('',?2) ORDER BY project DESC,field_id",w,p)?;
    priorities.retain(|m| {
        sources.iter().any(|s| {
            s["source_id"] == m["source_id"]
                && s["available"] == true
                && arr(&s["fields"]).contains(&m["item_id"])
        })
    });
    Ok((caps, sources, priorities))
}
pub(crate) fn read(db: &Connection, space: &str, project: Option<&str>) -> Res<V> {
    let p = project.unwrap_or("");
    let raw: String = db.query_row("SELECT body FROM checklist_seed WHERE id=1", [], |r| {
        r.get(0)
    })?;
    let seed: V = serde_json::from_str(&raw)?;
    let mut dictionary = seed["dictionary"].clone();
    let mut templates = seed["templates"].clone();
    for d in dictionary.as_array_mut().ok_or(BAD)? {
        d["active"] = json!(true)
    }
    for t in templates.as_array_mut().ok_or(BAD)? {
        t["origin"] = json!("system")
    }
    let mut drafts = vec![];
    let mut conflicts = vec![];
    let mut version = 0i64;
    let mut q=db.prepare("SELECT id,project,action,target,body,base FROM(
 SELECT *,row_number() OVER(PARTITION BY project,target,CASE WHEN action IN ('draft','publish','inherit') THEN 'draft' ELSE action END ORDER BY id DESC) AS latest,
 row_number() OVER(PARTITION BY project,target,CASE WHEN action IN ('publish','inherit','resolve') THEN 'template' ELSE action END ORDER BY id DESC) AS effective
 FROM checklist_change WHERE workspace=?1 AND project IN ('',?2))
 WHERE (latest=1 AND action NOT IN ('publish','resolve')) OR (action IN ('publish','resolve') AND effective=1) ORDER BY project,id")?;
    let mut changes = q.query([space, p])?;

    while let Some(r) = changes.next()? {
        let seq: i64 = r.get(0)?;
        version = version.max(seq);
        let scope: String = r.get(1)?;
        let action: String = r.get(2)?;
        let id: String = r.get(3)?;
        let local: V = serde_json::from_str(&r.get::<_, String>(4)?)?;
        match action.as_str() {
            "field" => {
                let d = dictionary.as_array_mut().ok_or(BAD)?;
                d.retain(|f| f["id"] != id);
                d.push(local)
            }
            "draft" if scope == p => drafts.push(local),
            "publish" | "resolve" => {
                let base: V = serde_json::from_str(&r.get::<_, String>(5)?)?;
                let parent = find(&templates, &json!(id)).unwrap_or(&V::Null);
                let t = merged(
                    &id,
                    &base,
                    parent,
                    &local,
                    if scope.is_empty() {
                        "workspace"
                    } else {
                        "project"
                    },
                    &mut conflicts,
                );
                let list = templates.as_array_mut().ok_or(BAD)?;
                list.retain(|v| v["id"] != id);
                list.push(t);
            }
            _ => {}
        }
    }
    for c in &mut conflicts {
        let rule = find(&templates, &c["template_id"])
            .and_then(|t| {
                arr(&t["rules"])
                    .iter()
                    .find(|r| r["item_id"] == c["item_id"])
            })
            .unwrap_or(&c["base"]);
        c["impact"] = json!({"activity":rule["activity"],"required_for":rule["required_for"],"missing_action":rule["missing_action"],"scope":"仅影响后续选用此模板的请求，历史冻结版本不变"});
    }
    let (caps, sources, priorities) = supply(db, space, p)?;
    Ok(
        json!({"version":version,"dictionary":dictionary,"templates":templates,"drafts":drafts,"conflicts":conflicts,"sources":sources,"priorities":priorities,"capabilities":caps}),
    )
}

fn field(db: &Connection, state: &V, input: &V) -> Res<V> {
    let mut f = json!({});
    let old = find(&state["dictionary"], &input["id"]);
    if old.is_none() && !input["id"].is_null() && input["id"] != "" {
        return Err(BAD);
    }
    for k in ["name", "type", "path", "category", "meaning"] {
        f[k] = json!(text(input, k)?)
    }
    if arr(&state["dictionary"])
        .iter()
        .any(|x| x["path"] == f["path"] && x["id"] != input["id"])
    {
        return Err(Error::Conflict("字段路径已存在"));
    }
    let id = if let Some(o) = old {
        text(o, "id")?.to_owned()
    } else {
        db.query_row("SELECT printf('I%03d',coalesce(max(CAST(substr(field_id,2) AS INTEGER)),64)+1) FROM info_dictionary WHERE field_id GLOB 'I[0-9]*'",[],|r|r.get::<_,String>(0))?
    };
    let rev: i64 = db.query_row(
        "SELECT coalesce(max(revision),0)+1 FROM info_dictionary WHERE field_id=?1",
        [&id],
        |r| r.get(0),
    )?;
    db.execute("INSERT INTO info_dictionary(field_id,revision,label,meaning,value_type) VALUES(?1,?2,?3,?4,?5)",params![id,rev,text(&f,"name")?,text(&f,"meaning")?,text(&f,"type")?])?;
    f["id"] = json!(id);
    f["revision"] = json!(format!("{rev}.0"));
    f["active"] = json!(input["active"].as_bool().unwrap_or(true));
    f["origin"] = json!("workspace");
    f["provides"] = old.map(|o| o["provides"].clone()).unwrap_or(json!([]));
    Ok(f)
}
fn template(state: &V, input: &V, seq: i64, project: bool) -> Res<V> {
    let mut t = json!({});
    for k in ["name", "trigger", "kind"] {
        t[k] = json!(text(input, k)?)
    }
    let id = input["id"].as_str().unwrap_or_default();
    if id.len() > 100
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(BAD);
    }
    t["id"] = if id.is_empty() {
        json!(format!("TPL_CUSTOM_{seq}"))
    } else {
        json!(id)
    };
    let old = find(&state["templates"], &t["id"]);
    if project && old.is_none() {
        return Err(BAD);
    }
    if old.is_none()
        && !id.is_empty()
        && find(&state["drafts"], &t["id"]).is_none()
        && !id.starts_with("TPL_")
    {
        return Err(BAD);
    }
    let mut keys = BTreeSet::new();
    let mut rules = vec![];
    for r in arr(&input["rules"]) {
        let f = find(&state["dictionary"], &r["item_id"]).ok_or(BAD)?;
        let key = text(f, "id")?;
        let prior = old.and_then(|o| arr(&o["rules"]).iter().find(|x| x["item_id"] == key));
        if !keys.insert(key)
            || !matches!(text(r, "required_level")?, "HARD" | "SOFT" | "OPTIONAL")
            || !matches!(
                text(r, "required_for")?,
                "TASK_CREATION" | "HANDOFF" | "PLANNING" | "EXECUTION" | "JUDGMENT"
            )
        {
            return Err(BAD);
        }
        let mut rule = json!({"item_id":key,"item_revision":f["revision"]});
        if let Some(prev) = prior {
            if r["item_revision"] == prev["item_revision"] {
                rule["item_revision"] = prev["item_revision"].clone()
            }
        }
        for k in [
            "required_level",
            "required_for",
            "activity",
            "applies_when",
            "missing_action",
            "resume_when",
        ] {
            rule[k] = json!(text(r, k)?)
        }
        if f["active"] != true && prior != Some(&rule) {
            return Err(Error::Conflict("停用信息项不可新增或调整"));
        }
        rules.push(rule)
    }
    if rules.is_empty() || rules.len() > 512 {
        return Err(BAD);
    }
    t["rules"] = V::Array(rules);
    t["revision"] = json!(format!("v{seq}"));
    t["origin"] = json!(if project { "project" } else { "workspace" });
    Ok(t)
}
fn source(db: &Connection, state: &V, b: &V, p: &str, now: i64) -> Res<V> {
    let id = b["source_id"].as_i64().ok_or(BAD)?;
    let src = arr(&state["sources"])
        .iter()
        .find(|s| s["source_id"] == id && s["inherited"] == false)
        .ok_or(Error::NotFound)?;
    if src["source_revision"] != b["source_revision"] {
        return Err(STALE);
    }
    let rev = b["source_revision"].as_i64().ok_or(BAD)? + 1;
    let mode = text(b, "mode")?;
    let kind = b["capability_kind"].as_str().filter(|x| !x.is_empty());
    let handle = b["capability_ref"].as_str().filter(|x| !x.is_empty());
    if !matches!(mode, "git" | "reference" | "dynamic")
        || (src["mode"] == "git") != (mode == "git")
        || kind.is_some() != handle.is_some()
        || (mode == "git" && handle.is_some())
    {
        return Err(BAD);
    }
    if handle.is_some()
        && !arr(&state["capabilities"]).iter().any(|c| {
            (c["selectable"] != false || c["repository"].is_number()) && c["reference"] == b["capability_ref"]
                && c["kind"] == b["capability_kind"]
                && (c["project"] == "" || c["project"] == p)
        })
    {
        return Err(Error::Forbidden("访问能力未获登记授权"));
    }
    let repo = b["repository_id"].as_i64();
    let mut repo_rev = None;
    if let Some(rid) = repo {
        if mode != "reference" {
            return Err(BAD);
        }
        let repo_src = arr(&state["sources"])
            .iter()
            .find(|s| s["source_id"] == rid && s["mode"] == "git")
            .ok_or(Error::NotFound)?;
        repo_rev = repo_src["source_revision"].as_i64();
    }
    let mut fields = BTreeSet::new();
    for item in b["fields"].as_array().ok_or(BAD)? {
        let f = find(&state["dictionary"], item)
            .filter(|d| d["active"] == true)
            .ok_or(BAD)?;
        if !fields.insert(item.as_str().ok_or(BAD)?) {
            return Err(BAD);
        }
        let d_rev = text(f, "revision")?
            .split('.')
            .next()
            .and_then(|n| n.parse::<i64>().ok())
            .ok_or(BAD)?;
        db.execute("INSERT INTO info_source_offer(source_id,field_id,dictionary_rev,source_revision,capability_kind,capability_ref) VALUES(?1,?2,?3,?4,?5,?6)",params![id,text(f,"id")?,d_rev,rev,kind,handle])?;
    }
    db.execute(
        "INSERT INTO checklist_source_binding VALUES(?1,?2,?3,?4,?5,?6,?7)",
        params![id, rev, mode, kind, handle, repo, repo_rev],
    )?;
    if db.execute("UPDATE knowledge_sources SET index_revision=?1,updated_at=?2 WHERE id=?3 AND index_revision=?4",params![rev,now,id,rev-1])?!=1{return Err(STALE)}
    db.execute("DELETE FROM info_source_priority WHERE source_id=?1 AND field_id NOT IN(SELECT field_id FROM info_source_offer WHERE source_id=?1 AND source_revision=?2)",params![id,rev])?;
    Ok(
        json!({"source_id":id,"source_revision":rev,"fields":fields,"mode":mode,"capability_kind":kind,"capability_ref":handle,"repository_id":repo,"repository_revision":repo_rev}),
    )
}
// Work with the saved local revision and its original per-property baseline.
// Rebasing the complete template here would silently resolve other conflicts.
fn set_conflict(t: &mut V, conflict: &V, value: &V) -> Res<()> {
    let property = text(conflict, "property")?;
    if let Some(item) = conflict["item_id"].as_str() {
        let rules = t["rules"].as_array_mut().ok_or(BAD)?;
        if property == item {
            rules.retain(|r| r["item_id"] != item);
            if !value.is_null() {
                if value["item_id"] != item {
                    return Err(BAD);
                }
                rules.push(value.clone());
            }
        } else {
            let rule = rules
                .iter_mut()
                .find(|r| r["item_id"] == item)
                .ok_or(STALE)?;
            rule[property] = value.clone();
        }
    } else {
        t[property] = value.clone();
    }
    Ok(())
}

pub(crate) fn write(
    db: &Connection,
    space: &str,
    project: Option<&str>,
    actor: &str,
    body: &V,
    now: i64,
) -> Res<V> {
    let p = project.unwrap_or("");
    let state = read(db, space, project)?;
    if state["version"] != body["expected_version"] {
        return Err(STALE);
    }
    let seq: i64 = db.query_row(
        "SELECT coalesce(max(id),0)+1 FROM checklist_change",
        [],
        |r| r.get(0),
    )?;
    let action = text(body, "action")?;
    let mut base = V::Null;
    let (target, value) = match action {
        "field" if project.is_none() => {
            let v = field(db, &state, &body["field"])?;
            (text(&v, "id")?.to_owned(), v)
        }
        "draft" => {
            let v = template(&state, &body["template"], seq, project.is_some())?;
            base = find(&state["templates"], &v["id"])
                .cloned()
                .unwrap_or(V::Null);
            (text(&v, "id")?.to_owned(), v)
        }
        "publish" => {
            let id = text(body, "template_id")?;
            let draft = find(&state["drafts"], &body["template_id"]).ok_or(Error::NotFound)?;
            let draft_base:String=db.query_row("SELECT base FROM checklist_change WHERE workspace=?1 AND project=?2 AND action='draft' AND target=?3 ORDER BY id DESC LIMIT 1",params![space,p,id],|r|r.get(0))?;
            if serde_json::from_str::<V>(&draft_base)?
                != find(&state["templates"], &body["template_id"])
                    .cloned()
                    .unwrap_or(V::Null)
            {
                return Err(STALE);
            }
            let parent = if project.is_some() {
                read(db, space, None)?
            } else {
                serde_json::from_str(&db.query_row(
                    "SELECT body FROM checklist_seed WHERE id=1",
                    [],
                    |r| r.get::<_, String>(0),
                )?)?
            };
            base = find(&parent["templates"], &body["template_id"])
                .cloned()
                .unwrap_or(V::Null);
            // An unrelated edit must not implicitly accept every outstanding
            // conflict. Keep the original ancestor of each disputed property
            // until it is resolved, or both values converge.
            if project.is_some() {
                for conflict in arr(&state["conflicts"])
                    .iter()
                    .filter(|c| c["template_id"] == body["template_id"])
                {
                    set_conflict(&mut base, conflict, &conflict["base"])?;
                }
            }
            (
                id.to_owned(),
                template(&state, draft, seq, project.is_some())?,
            )
        }
        "resolve" if project.is_some() => {
            let id = text(body, "template_id")?;
            let conflict = arr(&state["conflicts"])
                .iter()
                .find(|c| {
                    c["template_id"] == id
                        && c["item_id"] == body["item_id"]
                        && c["property"] == body["property"]
                })
                .ok_or(STALE)?;
            let choice = match text(body, "choice")? {
                "local" => &conflict["local"],
                "parent" => &conflict["parent"],
                "manual"
                    if body["value"].is_string() && conflict["property"] != "item_revision" =>
                {
                    &body["value"]
                }
                _ => return Err(BAD),
            };
            let (b,l):(String,String)=db.query_row("SELECT base,body FROM checklist_change WHERE workspace=? AND project=? AND target=? AND action IN ('publish','resolve') ORDER BY id DESC LIMIT 1",params![space,p,id],|r|Ok((r.get(0)?,r.get(1)?)))?;
            base = serde_json::from_str(&b)?;
            let mut local: V = serde_json::from_str(&l)?;
            set_conflict(&mut base, conflict, &conflict["parent"])?;
            set_conflict(&mut local, conflict, choice)?;
            let valid = template(&state, &local, seq, true)?;
            (id.to_owned(), valid)
        }
        "inherit" => {
            let id = text(body, "template_id")?;
            if project.is_none() {
                return Err(BAD);
            }
            (id.to_owned(), V::Null)
        }
        "source" => {
            let v = source(db, &state, body, p, now)?;
            (v["source_id"].to_string(), v)
        }
        "priority" => {
            let id = text(body, "item_id")?;
            let f = find(&state["dictionary"], &body["item_id"])
                .filter(|d| d["active"] == true)
                .ok_or(BAD)?;
            let source = &body["source_id"];
            if !source.is_null()
                && !arr(&state["sources"]).iter().any(|s| {
                    s["source_id"] == *source
                        && s["available"] == true
                        && arr(&s["fields"]).contains(&f["id"])
                })
            {
                return Err(Error::NotFound);
            }
            db.execute("DELETE FROM info_source_priority WHERE workspace=?1 AND project=?2 AND field_id=?3",params![space,p,id])?;
            if !source.is_null() {
                db.execute(
                    "INSERT INTO info_source_priority VALUES(?1,?2,?3,?4)",
                    params![space, p, id, source.as_i64().ok_or(BAD)?],
                )?;
            }
            (id.to_owned(), json!({"item_id":id,"source_id":source}))
        }
        _ => return Err(BAD),
    };
    db.execute("INSERT INTO checklist_change(id,workspace,project,action,target,body,base,actor,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
 params![seq,space,p,action,target,value.to_string(),base.to_string(),actor,now])?;
    read(db, space, project)
}
