#[path = "git_verify.rs"]
pub(crate) mod git_verify;
use rusqlite::{
    Connection, OptionalExtension, ToSql, Transaction, TransactionBehavior, params,
    params_from_iter,
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    Store, valid_text, workbench_overview::documents, workspace_auth::require_workspace_permission,
};
use crate::{evidence::digest, model::Error};

const PAGE: usize = 50;
const CONFLICT: Error = Error::Conflict("知识索引已变化，请重新读取");
const INVALID: Error = Error::BadRequest("invalid knowledge source fields or cursor");
const ITEM: &str = "json_object('id',s.id,'workspace_id',s.workspace_id,'project_id',s.project_id,'name',s.name,
    'description',s.description,'address',s.address,'category',s.category,'usage',s.usage,'source_type',s.source_type,
    'category_id',s.category_id,'category_name',c.name,
    'git_ref',s.git_ref,'source_version',s.source_version,'index_revision',s.index_revision,
    'active',json(CASE WHEN s.active=1 THEN 'true' ELSE 'false' END),'updated_at',s.updated_at,
    'origin',CASE WHEN ?2 IS NOT NULL AND s.project_id IS NULL THEN 'inherited' ELSE 'own' END)";

#[derive(Deserialize)]
pub(crate) struct DirectoryQuery {
    workspace_id: String,
    project_id: Option<String>,
    q: Option<String>,
    category: Option<String>,
    category_id: Option<i64>,
    usage: Option<String>,
    after: Option<String>,
    mode: Option<String>,
    status: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct SourceWrite {
    workspace_id: String,
    project_id: Option<String>,
    operation: String,
    id: Option<i64>,
    expected_revision: Option<i64>,
    source: Option<SourceInput>,
    declaration: Option<Value>,
}

#[derive(Deserialize)]
struct SourceInput {
    name: String,
    #[serde(default)]
    description: String,
    address: String,
    category: String,
    #[serde(default, deserialize_with = "category_selection")]
    category_id: Option<Option<i64>>,
    usage: Option<String>,
    source_type: Option<String>,
    git_ref: Option<String>,
    source_version: Option<String>,
}

fn category_selection<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Option<i64>>, D::Error> {
    Option::<i64>::deserialize(deserializer).map(Some)
}

#[derive(Deserialize)]
pub(crate) struct CategoryWrite {
    workspace_id: String,
    operation: String,
    id: Option<i64>,
    expected_revision: Option<i64>,
    name: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct ProjectQuery {
    workspace_id: String,
    project_id: String,
}

#[derive(Deserialize)]
pub(crate) struct InheritanceWrite {
    operation: String,
    expected_revision: i64,
    enabled: Option<bool>,
    source_id: Option<i64>,
}

fn category(s: &str) -> bool {
    matches!(s, "basis" | "skill" | "asset" | "knowledge" | "environment")
}
fn usage(s: &str) -> bool {
    matches!(s, "input" | "output" | "both")
}
pub(super) fn commit_id(s: &str) -> bool {
    matches!(s.len(), 40 | 64)
        && s.bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

fn input(mut s: SourceInput, prior: &Value) -> Result<(SourceInput, String, String), Error> {
    let usage_value = prior["usage"]
        .as_str()
        .or(s.usage.as_deref())
        .unwrap_or("input")
        .to_owned();
    let source_type = s
        .source_type
        .as_deref()
        .or(prior["source_type"].as_str())
        .unwrap_or("reference")
        .to_owned();
    s.name = s.name.trim().into();
    s.description = s.description.trim().into();
    if !valid_text(&s.name, 256)
        || s.description.len() > 4096
        || s.description.contains('\0')
        || !valid_text(&s.address, 2048)
        || !category(&s.category)
        || s.usage.as_deref().is_some_and(|value| !usage(value))
        || !matches!(source_type.as_str(), "reference" | "git")
        || (s.category == "skill" && source_type != "git")
    {
        return Err(INVALID);
    }
    let mut url = reqwest::Url::parse(s.address.trim()).map_err(|_| INVALID)?;
    if !matches!(url.scheme(), "https" | "http" | "file")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || (url.scheme() == "file" && url.host_str().is_some())
    {
        return Err(INVALID);
    }
    if source_type == "git" {
        if !matches!(url.scheme(), "https" | "file")
            || url.fragment().is_some()
            || !s.git_ref.as_deref().is_some_and(|r| {
                valid_text(r, 256)
                    && r.starts_with("refs/")
                    && !r.contains("..")
                    && !r.contains("@{")
                    && r.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_./".contains(&b))
            })
            || s.source_version.as_deref().is_some_and(|v| !commit_id(v))
        {
            return Err(INVALID);
        }
    } else if s.git_ref.is_some()
        || s.source_version
            .as_deref()
            .is_some_and(|v| !valid_text(v, 256))
    {
        return Err(INVALID);
    }
    if url.fragment() == Some("") {
        url.set_fragment(None);
    }
    s.address = url.into();
    Ok((s, usage_value, source_type))
}

pub(super) fn permit(
    db: &Connection,
    actor: &str,
    space: &str,
    project: Option<&str>,
    manage: bool,
) -> Result<(), Error> {
    let (action, kind, object) = match (project, manage) {
        (Some(id), false) => ("project.read", "project", id),
        (Some(id), true) => ("project.manage", "project", id),
        (None, false) => ("workspace.read", "workspace", space),
        (None, true) => ("workspace.manage", "workspace", space),
    };
    require_workspace_permission(db, actor, action, space, project, kind, object)
}

fn settings(db: &Connection, space: &str, project: &str) -> Result<(bool, i64), Error> {
    Ok(db.query_row("SELECT enabled,index_revision FROM knowledge_inheritance WHERE workspace_id=?1 AND project_id=?2",
       params![space,project],|r|Ok((r.get(0)?,r.get(1)?))).optional()?.unwrap_or((false,0)))
}

fn item(db: &Connection, space: &str, project: Option<&str>, id: i64) -> Result<Value, Error> {
    let result = db
        .query_row(
            &format!(
                "SELECT {ITEM} FROM knowledge_sources s LEFT JOIN knowledge_categories c
                 ON c.workspace_id=s.workspace_id AND c.id=s.category_id
         WHERE s.workspace_id=?1 AND s.project_id IS ?2 AND s.id=?3"
            ),
            params![space, project, id],
            |r| r.get::<_, String>(0),
        )
        .optional()?
        .ok_or(Error::NotFound)?;
    Ok(serde_json::from_str(&result)?)
}

fn audit(
    tx: &Transaction<'_>,
    space: &str,
    project: Option<&str>,
    source: Option<i64>,
    action: &str,
    revision: i64,
    actor: &str,
    now: i64,
    previous: &Value,
    current: &Value,
) -> Result<(), Error> {
    tx.execute("INSERT INTO knowledge_index_audit(workspace_id,project_id,source_id,action,revision,actor_id,at,previous,current)
        VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",params![space,project,source,action,revision,actor,now,
            serde_json::to_string(previous)?,serde_json::to_string(current)?])?;
    Ok(())
}

// An observation is a result in an authorized scope, never a source's edit
// timestamp. Do not expose its business value, case, invocation or private user.
fn decorate(
    db: &Connection,
    actor: &str,
    space: &str,
    project: Option<&str>,
    row: &mut Value,
) -> Result<(), Error> {
    let id = row["id"].as_i64().ok_or(INVALID)?;
    let revision =
        row["index_revision"].as_i64().ok_or(INVALID)? - i64::from(row["active"] != true);
    let (mode,status,fields):(String,String,String)=db.query_row(
        "SELECT coalesce(b.mode,s.source_type),CASE WHEN s.active=0 THEN 'disabled'
         WHEN (b.mode='dynamic' OR b.capability_ref IS NOT NULL) AND NOT EXISTS(
         SELECT 1 FROM effective_read_capabilities a WHERE a.workspace=s.workspace_id AND a.active=1
         AND a.project IN ('',coalesce(s.project_id,'')) AND a.reference=b.capability_ref AND a.kind=b.capability_kind)
         THEN 'pending' ELSE 'active' END,
         (SELECT json_group_array(field_id) FROM info_source_offer WHERE source_id=s.id AND source_revision=?2)
         FROM knowledge_sources s LEFT JOIN checklist_source_binding b ON b.source_id=s.id AND b.revision=?2 WHERE s.id=?1",
        params![id,revision],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
    row["mode"] = json!(mode);
    row["status"] = json!(status);
    row["fields"] = serde_json::from_str(&fields)?;
    row["observation"] = Value::Null;
    row["git_verification"] = Value::Null;
    if status != "active" || row["usage"] == "output" {
        return Ok(());
    }
    if row["source_type"] == "git" {
        row["git_verification"] = db.query_row(
            "SELECT observed_commit,checked_at,checked_revision FROM knowledge_git_checks
             WHERE source_id=? AND checked_at IS NOT NULL", [id],
            |r| Ok(json!({"commit":r.get::<_,String>(0)?,"checked_at":r.get::<_,i64>(1)?,
                          "source_revision":r.get::<_,i64>(2)?,"git_ref":row["git_ref"]})),
        ).optional()?.unwrap_or(Value::Null);
    }
    let mut q=db.prepare(
        "SELECT status,at,project_id FROM (
         SELECT CASE WHEN r.result='error' THEN 'error' ELSE 'success' END status,e.created_at AS at,e.project_id
         FROM checklist_results r JOIN agent_observation_events e ON e.event_key='info_read:'||r.rowid
         WHERE r.source_id=?1 AND r.source_revision=?2 AND e.workspace_id=?3
         UNION ALL SELECT status,recorded_at,project_id FROM knowledge_runner_sync WHERE source_id=?1 AND workspace_id=?3
         AND recorded_at>=(SELECT updated_at FROM knowledge_sources WHERE id=?1))
         WHERE (?4 IS NULL OR project_id=?4) ORDER BY at DESC")?;
    let mut observed = q.query(params![id, revision, space, project])?;
    while let Some(hit) = observed.next()? {
        let scope: Option<String> = hit.get(2)?;
        let dest = scope.as_deref().filter(|v| !v.is_empty());
        if permit(db, actor, space, dest, false).is_err() {
            continue;
        }
        if let Some(pr) = dest {
            if row["project_id"].is_null() && !db.prepare("SELECT 1 FROM knowledge_inheritance h WHERE workspace_id=?1 AND project_id=?2 AND enabled=1
             AND NOT EXISTS(SELECT 1 FROM knowledge_exclusions WHERE workspace_id=?1 AND project_id=?2 AND source_id=?3)")?.exists(params![space,pr,id])?{continue}
        }
        row["observation"] = json!({"status":hit.get::<_,String>(0)?,"at":hit.get::<_,i64>(1)?});
        break;
    }
    Ok(())
}

fn preview(
    db: &Connection,
    actor: &str,
    w: &str,
    p: Option<&str>,
    id: i64,
    item: Value,
) -> Result<Value, Error> {
    let mut projects = Vec::<String>::new();
    if let Some(pr) = p {
        projects.push(pr.to_owned())
    } else {
        let mut statement=db.prepare("SELECT h.project_id FROM knowledge_inheritance h WHERE h.workspace_id=?1 AND h.enabled=1
         AND NOT EXISTS(SELECT 1 FROM knowledge_exclusions x WHERE x.workspace_id=h.workspace_id AND x.project_id=h.project_id AND x.source_id=?2)
         ORDER BY h.project_id")?;
        for r in statement.query_map(params![w, id], |r| r.get::<_, String>(0))? {
            let pr = r?;
            if permit(db, actor, w, Some(&pr), false).is_ok() {
                projects.push(pr)
            }
        }
    }
    let mut priorities = documents(
        db,
        "SELECT json_object('project',project,'item_id',field_id) FROM info_source_priority
       WHERE workspace=?1 AND source_id=?2 ORDER BY project,field_id",
        params![w, id],
    )?;
    priorities.retain(|m| {
        m["project"]
            .as_str()
            .is_some_and(|pr| pr.is_empty() && p.is_none() || projects.iter().any(|k| pr == k))
    });
    let mut shared = vec![];
    let mut dependents = vec![];
    let mut q=db.prepare("SELECT s.id,s.name,s.project_id,b.repository_id=?2 AS dependent
       FROM knowledge_sources s JOIN checklist_source_binding b ON b.source_id=s.id AND b.revision=s.index_revision
       JOIN knowledge_sources parent ON parent.id=?2 AND parent.workspace_id=s.workspace_id
       LEFT JOIN checklist_source_binding current ON current.source_id=?2 AND current.revision=parent.index_revision
       WHERE s.workspace_id=?1 AND s.active=1 AND s.id<>?2
       AND ((b.repository_id=?2 AND b.repository_revision=parent.index_revision) OR
          (b.capability_kind=current.capability_kind AND b.capability_ref=current.capability_ref))
       ORDER BY s.id")?;
    let mut rs = q.query(params![w, id])?;
    while let Some(r) = rs.next()? {
        let scope: Option<String> = r.get(2)?;
        if permit(db, actor, w, scope.as_deref(), false).is_err() {
            continue;
        }
        let source = json!({"id":r.get::<_,i64>(0)?,"name":r.get::<_,String>(1)?});
        if r.get::<_, Option<bool>>(3)? == Some(true) {
            if scope.as_deref() == p || projects.iter().any(|pr| Some(pr) == scope.as_ref()) {
                dependents.push(source)
            }
        } else {
            shared.push(source)
        }
    }
    Ok(
        json!({"item":item,"fields":item["fields"],"projects":projects,"priorities":priorities,"shared":shared,"dependents":dependents,
       "effect":"仅停用此来源，新请求跳过该来源及依赖它的引用。原件、历史记录、共用连接和其他独立来源保留，不触发重跑。仅展示当前有权查看的关联。"}),
    )
}

impl Store {
    pub(crate) fn knowledge_directory(
        &self,
        actor: &str,
        query: DirectoryQuery,
    ) -> Result<Value, Error> {
        let db = self.db.unchecked_transaction()?;
        let space = &query.workspace_id;
        let project = query.project_id.as_deref();
        permit(&db, actor, space, project, false)?;
        let text = query.q.as_deref().unwrap_or_default().trim();
        if text.len() > 512
            || query.category.as_deref().is_some_and(|v| !category(v))
            || query.category_id.is_some_and(|id| id <= 0)
            || (query.category.is_some() && query.category_id.is_some())
            || query.usage.as_deref().is_some_and(|v| !usage(v))
        {
            return Err(INVALID);
        }
        let policy = project
            .map(|project| settings(&db, space, project))
            .transpose()?;
        let inherited = policy.is_some_and(|(enabled, _)| enabled)
            && permit(&db, actor, space, None, false).is_ok();
        if query
            .mode
            .as_deref()
            .is_some_and(|m| !matches!(m, "reference" | "dynamic" | "git"))
            || query
                .status
                .as_deref()
                .is_some_and(|x| !matches!(x, "pending" | "active" | "disabled" | "all"))
        {
            return Err(INVALID);
        }
        let cursor_scope = (
            actor,
            space,
            project,
            text,
            &query.category,
            &query.usage,
            &query.mode,
            &query.status,
        );
        let digest = digest(&match query.category_id {
            Some(id) => serde_json::to_vec(&(cursor_scope, id))?,
            None => serde_json::to_vec(&cursor_scope)?,
        });
        let after = query
            .after
            .as_deref()
            .map(|raw| {
                let (id, end) = raw.split_once('.').ok_or(INVALID)?;
                id.parse::<i64>()
                    .ok()
                    .filter(|id| *id > 0 && end == digest)
                    .ok_or(INVALID)
            })
            .transpose()?
            .unwrap_or(0);
        // Disabled rows use the binding that existed at deactivation. None of its
        // results or capabilities become selectable through the directory.
        let filter="FROM knowledge_sources s LEFT JOIN knowledge_categories c ON c.workspace_id=s.workspace_id AND c.id=s.category_id
            LEFT JOIN checklist_source_binding b ON b.source_id=s.id AND b.revision=s.index_revision-(1-s.active)
            WHERE s.workspace_id=?1 AND (s.active=1 OR s.project_id IS ?2)
            AND (s.project_id IS ?2 OR (?3 AND s.project_id IS NULL AND NOT EXISTS(
                SELECT 1 FROM knowledge_exclusions e WHERE e.workspace_id=?1 AND e.project_id=?2 AND e.source_id=s.id)))
            AND (?4='' OR instr(lower(s.name),lower(?4))>0 OR instr(lower(s.description),lower(?4))>0
                OR instr(lower(s.address),lower(?4))>0 OR instr(c.name_key,?8)>0 OR EXISTS (
                 SELECT 1 FROM info_source_offer o JOIN info_dictionary d ON d.field_id=o.field_id AND d.revision=o.dictionary_rev
                 WHERE o.source_id=s.id AND o.source_revision=s.index_revision-(1-s.active)
                 AND (instr(lower(o.field_id),lower(?4))>0 OR instr(lower(d.label),lower(?4))>0 OR
                   instr(lower((SELECT json_extract(x.body,'$.name') FROM checklist_change x WHERE x.workspace=s.workspace_id
                   AND x.project='' AND x.action='field' AND x.target=o.field_id ORDER BY x.id DESC LIMIT 1)),lower(?4))>0)))
            AND (?5 IS NULL OR (s.category=?5 AND s.category_id IS NULL))
            AND (?6 IS NULL OR s.usage=?6) AND (?7 IS NULL OR c.id=?7)
            AND (?9 IS NULL OR coalesce(b.mode,s.source_type)=?9)
            AND ((?10 IS NULL AND s.active=1) OR ?10='all' OR ?10=
            CASE WHEN s.active=0 THEN 'disabled'
            WHEN (b.mode='dynamic' OR b.capability_ref IS NOT NULL) AND NOT EXISTS(
             SELECT 1 FROM effective_read_capabilities a WHERE a.workspace=s.workspace_id AND a.active=1 AND a.project IN ('',coalesce(s.project_id,''))
             AND a.reference=b.capability_ref AND a.kind=b.capability_kind) THEN 'pending' ELSE 'active' END)";
        let category_search = category_key(text);
        let args: &[&dyn ToSql] = &[
            &space,
            &project,
            &inherited,
            &text,
            &query.category,
            &query.usage,
            &query.category_id,
            &category_search,
            &query.mode,
            &query.status,
        ];
        let total: i64 = db.query_row(&format!("SELECT count(*) {filter}"), args, |r| r.get(0))?;
        let mut items = documents(
            &db,
            &format!("SELECT {ITEM} {filter} AND s.id>?11 ORDER BY s.id LIMIT 51"),
            params_from_iter(args.iter().copied().chain([&after as &dyn ToSql])),
        )?;
        let more = items.len() > PAGE;
        items.truncate(PAGE);
        for row in &mut items {
            decorate(&db, actor, space, project, row)?;
        }
        let next = more.then(|| format!("{}.{digest}", items[PAGE - 1]["id"]));
        let can_manage_categories = permit(&db, actor, space, None, true).is_ok();
        let categories = documents(&db, "SELECT json_object('id',id,'name',name,
            'active',json(CASE active WHEN 1 THEN 'true' ELSE 'false' END),'index_revision',index_revision)
            FROM knowledge_categories WHERE workspace_id=?1
                AND (active=1 OR ?2 OR id IN(SELECT c.id FROM knowledge_sources s
                    JOIN knowledge_categories c ON c.workspace_id=s.workspace_id AND c.id=s.category_id
                    WHERE s.workspace_id=?1 AND s.active=1
                    AND (s.project_id IS ?3 OR (?4 AND s.project_id IS NULL AND NOT EXISTS(
                        SELECT 1 FROM knowledge_exclusions e WHERE e.workspace_id=?1 AND e.project_id=?3 AND e.source_id=s.id)))))
            ORDER BY name_key,id",params![space,can_manage_categories,project,inherited])?;
        Ok(
            json!({"external_index":super::project_index::overview(space,project,can_manage_categories),"categories":categories,"can_manage_categories":can_manage_categories,"workspace_id":space,"project_id":project,"items":items,"total":total,"next_after":next,
          "inheritance":policy.map(|(enabled,rev)|json!({"enabled":enabled,"index_revision":rev})),
          "can_manage":permit(&db,actor,space,project,true).is_ok()}),
        )
    }

    pub(crate) fn knowledge_source_write(
        &mut self,
        actor: &str,
        write: SourceWrite,
        now: i64,
    ) -> Result<Value, Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let space = &write.workspace_id;
        let project = write.project_id.as_deref();
        permit(&tx, actor, space, project, true)?;
        if write.operation == "preview_disable" {
            let id = write.id.ok_or(INVALID)?;
            permit(&tx, actor, space, project, false)?;
            let mut before = item(&tx, space, project, id)?;
            if before["index_revision"].as_i64() != write.expected_revision
                || before["active"] != true
            {
                return Err(CONFLICT);
            }
            decorate(&tx, actor, space, project, &mut before)?;
            return preview(&tx, actor, space, project, id, before);
        }
        if write.declaration.is_some() && !matches!(write.operation.as_str(), "update" | "create") {
            return Err(INVALID);
        }
        let (id, prior) = match write.operation.as_str() {
            "create" if write.id.is_none() && write.expected_revision.is_none() => {
                let (source, usage, source_type) =
                    input(write.source.ok_or(INVALID)?, &Value::Null)?;
                if let Some(id) = find_location(&tx, space, project, &source.address, &source_type)?
                {
                    if write.declaration.is_some() {
                        return Err(Error::Conflict("同址来源已存在，请打开原记录维护声明"));
                    }
                    return Ok(json!({"item":item(&tx,space,project,id)?,"reused":true}));
                }
                let category_id = selected_category(&tx, space, source.category_id, None)?;
                tx.execute("INSERT INTO knowledge_sources(workspace_id,project_id,name,description,address,
                    category,usage,source_type,git_ref,source_version,updated_at,category_id)
                    VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,NULL,?10,?11)",
                    params![space,project,source.name,source.description,source.address,source.category,usage,
                      source_type,source.git_ref,now,category_id])?;
                (tx.last_insert_rowid(), Value::Null)
            }
            "update" | "disable" => {
                let id = write.id.ok_or(INVALID)?;
                let before = item(&tx, space, project, id)?;
                if before["index_revision"].as_i64() != write.expected_revision {
                    return Err(CONFLICT);
                }
                if write.operation == "update" {
                    let mut source = write.source.ok_or(INVALID)?;
                    if source.source_type.is_none() && source.git_ref.is_none() {
                        source.git_ref = before["git_ref"].as_str().map(str::to_owned);
                    }
                    let (source, usage, source_type) = input(source, &before)?;
                    let category_id = selected_category(
                        &tx,
                        space,
                        source.category_id,
                        before["category_id"].as_i64(),
                    )?;
                    if find_location(&tx, space, project, &source.address, &source_type)?
                        .is_some_and(|other| other != id)
                    {
                        return Err(Error::Conflict("该作用域已有相同来源，请打开原记录"));
                    }
                    tx.execute("UPDATE knowledge_sources SET name=?2,description=?3,address=?4,category=?5,usage=?6,
                       source_type=?7,git_ref=?8,source_version=CASE WHEN source_type=?7 AND address=?4 AND git_ref IS ?8 THEN source_version END,
                       index_revision=index_revision+1,updated_at=?9,category_id=?10 WHERE id=?1",
                       params![id,source.name,source.description,source.address,source.category,usage,source_type,
                        source.git_ref,now,category_id])?;
                } else if before["active"] == true {
                    tx.execute("UPDATE knowledge_sources SET active=0,index_revision=index_revision+1,updated_at=?2 WHERE id=?1",
                        params![id,now])?;
                } else {
                    return Ok(json!({"item":before,"reused":true}));
                }
                (id, before)
            }
            _ => return Err(INVALID),
        };
        if let Some(mut body) = write.declaration {
            if !body.is_object() {
                return Err(INVALID);
            }
            body["action"] = json!("source");
            body["source_id"] = json!(id);
            body["source_revision"] = item(&tx, space, project, id)?["index_revision"].clone();
            super::checklist_admin::write(&tx, space, project, actor, &body, now)?;
        }
        let mut current = item(&tx, space, project, id)?;

        audit(
            &tx,
            space,
            project,
            Some(id),
            &write.operation,
            current["index_revision"].as_i64().ok_or(Error::NotFound)?,
            actor,
            now,
            &prior,
            &current,
        )?;
        decorate(&tx, actor, space, project, &mut current)?;
        tx.commit()?;
        Ok(json!({"item":current,"reused":false}))
    }

    pub(crate) fn knowledge_category_write(
        &mut self,
        actor: &str,
        write: CategoryWrite,
        now: i64,
    ) -> Result<Value, Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let space = &write.workspace_id;
        permit(&tx, actor, space, None, true)?;
        let before = match (write.operation.as_str(), write.id, write.expected_revision) {
            ("create", None, None) => Value::Null,
            ("update" | "disable", Some(id), Some(revision)) => {
                let item = category_item(&tx, space, id)?;
                if item["index_revision"] != revision {
                    return Err(CONFLICT);
                }
                if item["active"] == false {
                    return Err(Error::Conflict("该知识类别已停用"));
                }
                item
            }
            _ => return Err(INVALID),
        };
        let id = if write.operation == "disable" {
            if write.name.is_some() {
                return Err(INVALID);
            }
            let id = write.id.ok_or(INVALID)?;
            tx.execute("UPDATE knowledge_categories SET active=0,index_revision=index_revision+1 WHERE id=?1", [id])?;
            id
        } else {
            let name = write.name.as_deref().ok_or(INVALID)?.trim();
            if !valid_text(name, 128) {
                return Err(INVALID);
            }
            let key = category_key(name);
            let duplicate: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM knowledge_categories
                WHERE workspace_id=?1 AND name_key=?2 AND id IS NOT ?3)",
                params![space, key, write.id],
                |row| row.get(0),
            )?;
            if duplicate {
                return Err(Error::Conflict("该工作空间已有同名知识类别"));
            }
            if let Some(id) = write.id {
                tx.execute("UPDATE knowledge_categories SET name=?2,name_key=?3,index_revision=index_revision+1 WHERE id=?1",
                    params![id,name,key])?;
                id
            } else {
                tx.execute(
                    "INSERT INTO knowledge_categories(workspace_id,name,name_key) VALUES(?1,?2,?3)",
                    params![space, name, key],
                )?;
                tx.last_insert_rowid()
            }
        };
        let current = category_item(&tx, space, id)?;
        audit(
            &tx,
            space,
            None,
            None,
            &format!("category.{}", write.operation),
            current["index_revision"].as_i64().ok_or(Error::NotFound)?,
            actor,
            now,
            &before,
            &current,
        )?;
        tx.commit()?;
        Ok(json!({"item":current}))
    }

    pub(crate) fn knowledge_inheritance(
        &self,
        actor: &str,
        query: ProjectQuery,
    ) -> Result<Value, Error> {
        inheritance_view(&self.db, actor, &query.workspace_id, &query.project_id)
    }

    pub(crate) fn knowledge_inheritance_write(
        &mut self,
        actor: &str,
        query: ProjectQuery,
        write: InheritanceWrite,
        now: i64,
    ) -> Result<Value, Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let space = &query.workspace_id;
        let project = &query.project_id;
        permit(&tx, actor, space, Some(project), true)?;
        let (enabled, revision) = settings(&tx, space, project)?;
        if revision != write.expected_revision {
            return Err(CONFLICT);
        }
        let (new_enabled, source) = match write.operation.as_str() {
            "set" if write.source_id.is_none() => (write.enabled.ok_or(INVALID)?, None),
            "exclude" | "restore" if write.enabled.is_none() => {
                permit(&tx, actor, space, None, false)?;
                let source = write.source_id.ok_or(INVALID)?;
                item(&tx, space, None, source)?;
                (enabled, Some(source))
            }
            _ => return Err(INVALID),
        };
        tx.execute("INSERT INTO knowledge_inheritance(workspace_id,project_id,enabled,index_revision)
            VALUES(?1,?2,?3,?4) ON CONFLICT(workspace_id,project_id) DO UPDATE SET enabled=excluded.enabled,index_revision=excluded.index_revision",
            params![space,project,new_enabled,revision+1])?;
        if let Some(id) = source {
            let sql = if write.operation == "exclude" {
                "INSERT OR IGNORE INTO knowledge_exclusions(workspace_id,project_id,source_id) VALUES(?1,?2,?3)"
            } else {
                "DELETE FROM knowledge_exclusions WHERE workspace_id=?1 AND project_id=?2 AND source_id=?3"
            };
            tx.execute(sql, params![space, project, id])?;
        }
        audit(
            &tx,
            space,
            Some(project),
            source,
            &write.operation,
            revision + 1,
            actor,
            now,
            &json!({"enabled":enabled}),
            &json!({"enabled":new_enabled,"source_id":source}),
        )?;
        let result = inheritance_view(&tx, actor, space, project)?;
        tx.commit()?;
        Ok(result)
    }
}

fn category_key(value: &str) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn category_item(db: &Connection, space: &str, id: i64) -> Result<Value, Error> {
    let (name, active, revision): (String, bool, i64) = db.query_row(
        "SELECT name,active,index_revision FROM knowledge_categories WHERE workspace_id=?1 AND id=?2",
        params![space,id], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?)),
    ).optional()?.ok_or(Error::NotFound)?;
    Ok(json!({"id":id,"name":name,"active":active,"index_revision":revision}))
}

fn selected_category(
    db: &Connection,
    space: &str,
    selection: Option<Option<i64>>,
    prior: Option<i64>,
) -> Result<Option<i64>, Error> {
    let current = selection.unwrap_or(prior);
    if let Some(id) = current.filter(|id| Some(*id) != prior) {
        if category_item(db, space, id)?["active"] != true {
            return Err(Error::Conflict("该知识类别已停用"));
        }
    }
    Ok(current)
}

fn find_location(
    db: &Connection,
    space: &str,
    project: Option<&str>,
    address: &str,
    source_type: &str,
) -> Result<Option<i64>, Error> {
    Ok(db
        .query_row(
            "SELECT id FROM knowledge_sources WHERE workspace_id=?1 AND project_id IS ?2
         AND source_type=?3 AND address=?4",
            params![space, project, source_type, address],
            |r| r.get(0),
        )
        .optional()?)
}

fn inheritance_view(
    db: &Connection,
    actor: &str,
    space: &str,
    project: &str,
) -> Result<Value, Error> {
    permit(db, actor, space, Some(project), false)?;
    let (enabled, revision) = settings(db, space, project)?;
    let excluded = if permit(db, actor, space, None, false).is_ok() {
        documents(db,&format!("SELECT {ITEM} FROM knowledge_sources s LEFT JOIN knowledge_categories c ON c.workspace_id=s.workspace_id AND c.id=s.category_id JOIN knowledge_exclusions e ON e.source_id=s.id
            WHERE e.workspace_id=?1 AND e.project_id=?2 AND s.workspace_id=?1 AND s.project_id IS NULL ORDER BY s.id"),
            params![space,project])?
    } else {
        Vec::new()
    };
    Ok(
        json!({"workspace_id":space,"project_id":project,"enabled":enabled,"index_revision":revision,
        "excluded":excluded,"can_manage":permit(db,actor,space,Some(project),true).is_ok()}),
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    fn from<T: serde::de::DeserializeOwned>(value: Value) -> T {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn knowledge_sources_category_and_legacy_usage() {
        let dir = tempfile::tempdir().unwrap();
        let mut s =
            Store::open(&dir.path().join("db.sqlite"), dir.path().join("evidence")).unwrap();
        s.db.execute_batch("
            INSERT INTO workspace_principals(id,kind) VALUES('owner','person'),('reader','person');
            INSERT INTO workspaces(id,organization_id) VALUES('one','fixture'),('two','fixture');
            INSERT INTO workspace_permissions(principal_id,workspace_id,object_kind,object_id,action,granted_at) VALUES
            ('owner','one','workspace','one','workspace.read',1),
            ('owner','one','workspace','one','workspace.manage',1),
            ('reader','one','workspace','one','workspace.read',1),
            ('owner','two','workspace','two','workspace.manage',1);
        ").unwrap();
        let category =
            |s: &mut Store, actor, request| s.knowledge_category_write(actor, from(request), 1);
        let create = json!({"workspace_id":"one","operation":"create","name":"Delivery  Notes"});
        let id = category(&mut s, "owner", create.clone()).unwrap()["item"]["id"]
            .as_i64()
            .unwrap();
        assert!(matches!(
            category(&mut s, "reader", create),
            Err(Error::Forbidden(_))
        ));
        assert!(matches!(
            category(
                &mut s,
                "owner",
                json!({"workspace_id":"one","operation":"create",
            "name":" delivery notes "})
            ),
            Err(Error::Conflict(_))
        ));
        let other = category(
            &mut s,
            "owner",
            json!({"workspace_id":"two","operation":"create",
            "name":"delivery notes"}),
        )
        .unwrap()["item"]["id"]
            .as_i64()
            .unwrap();
        let save = |s: &mut Store, request| s.knowledge_source_write("owner", from(request), 2);
        let make = |address, category_id| {
            json!({"workspace_id":"one","operation":"create","source":{
            "name":"Fixture","address":address,"category":"knowledge","category_id":category_id}})
        };
        assert!(matches!(
            save(&mut s, make("https://example.invalid/foreign", other)),
            Err(Error::NotFound)
        ));
        let created = save(&mut s, make("https://example.invalid/reference", id)).unwrap();
        assert_eq!(created["item"]["source_type"], "reference");
        assert_eq!(created["item"]["usage"], "input");
        let old = save(
            &mut s,
            json!({"workspace_id":"one","operation":"create","source":{
            "name":"Legacy output","address":"https://example.invalid/old","source_type":"git",
            "category":"knowledge","git_ref":"refs/heads/main","usage":"output","category_id":id}}),
        )
        .unwrap();
        let old_id = old["item"]["id"].as_i64().unwrap();
        s.db.execute(
            "UPDATE knowledge_sources SET source_version=?1 WHERE id=?2",
            params!["aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", old_id],
        )
        .unwrap();
        category(
            &mut s,
            "owner",
            json!({"workspace_id":"one","operation":"update","id":id,
            "expected_revision":1,"name":"Release Notes"}),
        )
        .unwrap();
        let list = |s: &Store| {
            s.knowledge_directory(
                "reader",
                from(json!({"workspace_id":"one",
            "q":"RELEASE","category_id":id})),
            )
            .unwrap()
        };
        assert_eq!(list(&s)["total"], 2);
        assert_eq!(list(&s)["items"][0]["category_name"], "Release Notes");
        category(
            &mut s,
            "owner",
            json!({"workspace_id":"one","operation":"disable","id":id,
            "expected_revision":2}),
        )
        .unwrap();
        assert!(matches!(
            save(&mut s, make("https://example.invalid/new", id)),
            Err(Error::Conflict(_))
        ));
        let edited = save(&mut s,json!({"workspace_id":"one","operation":"update","id":old_id,
            "expected_revision":1,"source":{"name":"Revised legacy","address":"https://example.invalid/old",
                "category":"knowledge","usage":"input"}})).unwrap();
        assert_eq!(edited["item"]["usage"], "output");
        assert_eq!(edited["item"]["category_id"], id);
        assert_eq!(
            edited["item"]["source_version"],
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
        );
        assert_eq!(list(&s)["total"], 2);
        let cleared = save(&mut s,json!({"workspace_id":"one","operation":"update","id":old_id,
            "expected_revision":2,"source":{"name":"Revised legacy","address":"https://example.invalid/old",
                "category":"knowledge","category_id":null}})).unwrap();
        assert!(cleared["item"]["category_id"].is_null());
        assert_eq!(cleared["item"]["usage"], "output");
        assert_eq!(list(&s)["total"], 1);
    }

    #[test]
    fn knowledge_sources_preserve_revision_and_project_boundaries() {
        let tmp = tempfile::tempdir().unwrap();
        let mut store =
            Store::open(&tmp.path().join("copy.sqlite"), tmp.path().join("evidence")).unwrap();
        store.db.execute_batch("
            INSERT INTO workspace_principals(id,kind) VALUES('operator','person'),('limited','person');
            INSERT INTO workspaces(id,organization_id) VALUES('one','synthetic'),('two','synthetic');
            INSERT INTO workspace_projects(workspace_id,id) VALUES('one','a'),('one','b');
            INSERT INTO workspace_permissions(principal_id,workspace_id,project_id,object_kind,object_id,action,granted_at) VALUES
             ('operator','one',NULL,'workspace','one','workspace.read',1),
             ('operator','one',NULL,'workspace','one','workspace.manage',1),
             ('operator','one','a','project','a','project.read',1),
             ('operator','one','a','project','a','project.manage',1),
             ('operator','one','b','project','b','project.read',1),
             ('operator','one','b','project','b','project.manage',1),
             ('limited','one','a','project','a','project.read',1);
        ").unwrap();
        let source = json!({"name":"Automated skill","description":"","address":"https://example.invalid/demo",
          "category":"skill","usage":"input","source_type":"git","git_ref":"refs/heads/main","source_version":"abababababababababababababababababababab"});
        let create = json!({"workspace_id":"one","operation":"create","source":source});
        let first = store
            .knowledge_source_write("operator", from(create.clone()), 1)
            .unwrap();
        let id = first["item"]["id"].as_i64().unwrap();
        assert_eq!(first["reused"], false);
        assert_eq!(
            store
                .knowledge_source_write("operator", from(create), 2)
                .unwrap()["item"]["id"],
            id
        );
        for project in ["a", "b"] {
            let inheritance = store
                .knowledge_inheritance_write(
                    "operator",
                    from(json!({"workspace_id":"one","project_id":project})),
                    from(json!({"operation":"set","expected_revision":0,"enabled":true})),
                    2,
                )
                .unwrap();
            assert_eq!(inheritance["enabled"], true);
        }
        let directory = |store: &Store, actor, project: &str| {
            store
                .knowledge_directory(
                    actor,
                    from(json!({"workspace_id":"one","project_id":project,"q":"Automated"})),
                )
                .unwrap()
        };
        assert_eq!(directory(&store, "operator", "a")["total"], 1);
        assert_eq!(directory(&store, "limited", "a")["total"], 0);
        let settings = json!({"workspace_id":"one","project_id":"a"});
        store
            .knowledge_inheritance_write(
                "operator",
                from(settings.clone()),
                from(json!({"operation":"exclude","expected_revision":1,"source_id":id})),
                3,
            )
            .unwrap();
        assert_eq!(directory(&store, "operator", "a")["total"], 0);
        assert_eq!(directory(&store, "operator", "b")["total"], 1);
        assert!(matches!(
            store.knowledge_inheritance_write(
                "operator",
                from(settings.clone()),
                from(json!({"operation":"restore","expected_revision":1,"source_id":id})),
                4
            ),
            Err(Error::Conflict(_))
        ));
        store
            .knowledge_inheritance_write(
                "operator",
                from(settings),
                from(json!({"operation":"restore","expected_revision":2,"source_id":id})),
                5,
            )
            .unwrap();
        assert_eq!(directory(&store, "operator", "a")["total"], 1);
        assert!(first["item"]["source_version"].is_null());
        store
            .db
            .execute(
                "UPDATE knowledge_sources SET source_version=?2 WHERE id=?1",
                params![id, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"],
            )
            .unwrap();
        let edited=store.knowledge_source_write("operator",from(json!({"workspace_id":"one","operation":"update",
            "id":id,"expected_revision":1,"source":{"name":"Revised","address":"https://example.invalid/demo","category":"skill",
            "usage":"input","source_type":"git","git_ref":"refs/heads/main","source_version":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}})),6).unwrap();
        assert_eq!(
            edited["item"]["source_version"],
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
        );
        let changed=store.knowledge_source_write("operator",from(json!({"workspace_id":"one","operation":"update",
            "id":id,"expected_revision":2,"source":{"name":"Revised","address":"https://example.invalid/demo","category":"skill",
            "usage":"input","source_type":"git","git_ref":"refs/heads/other","source_version":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}})),7).unwrap();
        assert!(changed["item"]["source_version"].is_null());
        let disable =
            json!({"workspace_id":"one","operation":"disable","id":id,"expected_revision":3});
        let disabled = store
            .knowledge_source_write("operator", from(disable), 6)
            .unwrap();
        assert_eq!(disabled["item"]["active"], false);
        assert_eq!(directory(&store, "operator", "b")["total"], 0);
        assert!(
            store
                .knowledge_directory("operator", from(json!({"workspace_id":"two"})))
                .is_err()
        );
        assert!(
            store
                .db
                .query_row("pragma user_version", [], |r| r.get::<_, i64>(0))
                .unwrap()
                >= 104
        );
    }
}
