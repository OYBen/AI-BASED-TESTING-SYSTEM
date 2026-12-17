use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    Store, fenced_attempt, require_active, valid_workspace_id, workspace_scope::task_scope,
};
use crate::{
    evidence::digest,
    model::{Error, Fence, RoleId},
};

const MASTER: &str = "master.clarification.enqueue";
const ORDER: &str = "fixture.order.create";
// Exact development-source authority supplied with the already approved synthetic target.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SourceAuthority {
    action_id: String,
    resource_ref: i64,
    principal_id: String,
}

fn source_authority(action: &str, resource: i64, principal: &str) -> bool {
    source_authorities().iter().any(|entry| {
        entry.action_id == action
            && entry.resource_ref == resource
            && entry.principal_id == principal
    })
}

fn source_authorities() -> &'static [SourceAuthority] {
    static SOURCES: std::sync::OnceLock<Vec<SourceAuthority>> = std::sync::OnceLock::new();
    SOURCES.get_or_init(|| {
        std::env::var("COORDINATOR_RUNTIME_SOURCE_AUTHORITIES_JSON")
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    })
}

const INVALID: Error = Error::BadRequest("invalid runtime authorization request");

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct OrderInput {
    schema_version: u32,
    pub(crate) fence: Fence,
    operation_id: String,
    resource_ref: i64,
    parameters: OrderParameters,
    host_request_ref: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OrderParameters {
    quantity: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReportRuntimeActionV1 {
    pub(crate) fence: Fence,
    schema_version: u32,
    operation_id: String,
    host_request_ref: String,
    event_id: String,
    outcome: String,
    effect_reference: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RuleInput {
    pub(crate) scope_kind: String,
    pub(crate) workspace_id: Option<String>,
    pub(crate) project_id: Option<String>,
    name: String,
    agent_id: Option<String>,
    role_id: Option<String>,
    environment_id: String,
    catalog_version: i64,
    expected_version: Option<i64>,
    rule_id: Option<i64>,
    actions: Vec<RuleAction>,
    expires_at: i64,
    preview_digest: Option<String>,
    idempotency_key: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RuleAction {
    action_id: String,
    resource: RuleResource,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RuleResource {
    resource_ref: Value,
}

#[derive(Deserialize)]
pub(crate) struct RuntimeQuery {
    scope_kind: String,
    workspace_id: Option<String>,
    project_id: Option<String>,
    after: Option<i64>,
    role_id: Option<String>,
    environment_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct WithdrawInput {
    pub(crate) expected_version: i64,
}

pub(super) struct Run<'a> {
    pub(super) host: &'static str,
    pub(super) id: &'a str,
    pub(super) generation: i64,
    pub(super) space: &'a str,
    pub(super) project: Option<&'a str>,
}

const CURRENT_PUBLISHER: &str = "EXISTS(SELECT 1 FROM workbench_accounts a
    JOIN workspace_principals p ON p.id=a.principal_id AND p.active=1
    WHERE a.principal_id=r.published_by AND a.active=1 AND a.temporary_until IS NULL
      AND (a.superadministrator=1 OR EXISTS(
        SELECT 1 FROM effective_workspace_permissions g WHERE g.principal_id=a.principal_id AND g.active=1
           AND g.workspace_id=r.workspace_id AND g.project_id IS r.project_id
           AND ((r.scope_kind='workspace' AND g.action='workspace.manage' AND g.object_kind='workspace'
               AND g.object_id IN ('*',r.workspace_id))
             OR (r.scope_kind='project' AND g.action='project.manage' AND g.object_kind='project'
               AND g.object_id IN ('*',r.project_id))))))";

const RULE_SCOPE: &str = "r.source_workspace=?4 AND r.source_project IS ?5
    AND (r.scope_kind='platform' OR (r.workspace_id=?4
        AND (r.scope_kind='workspace' OR r.project_id IS ?5)))";

const RULE_VIEW: &str = "json_object('id',r.id,'version',r.id,'name',r.name,'scope_kind',r.scope_kind,
    'workspace_id',r.workspace_id,'project_id',r.project_id,'agent_id',r.agent_id,
    'actions',json_array(json_object('action_id',r.action,'resource',json_object('resource_ref',r.resource_id))),
    'environment_id',CASE r.action WHEN 'fixture.order.create' THEN 'local_synthetic' ELSE 'bound_conversation' END,
    'role_id',CASE r.action WHEN 'fixture.order.create' THEN 'test-worker' ELSE 'master' END,
    'state',CASE WHEN r.revoked_at IS NOT NULL THEN 'revoked' WHEN r.expires_at<=?5 THEN 'expired' ELSE 'active' END,
    'expires_at',r.expires_at,'can_withdraw',json(CASE WHEN r.revoked_at IS NULL THEN 'true' ELSE 'false' END))";

fn runtime_page(items: &mut Vec<Value>, key: &str) -> Value {
    let more = items.len() > 50;
    items.truncate(50);
    json!({"items":items,"next":more.then(||items[49][key].clone())})
}

fn authorized_references(
    db: &Connection, actor: &str, platform: bool, target: &str, ordinal: Option<i64>, predicate: &str,
) -> Result<Vec<Value>, Error> {
    super::workbench_overview::documents(db,&format!("SELECT json_object('request_id',r.id)
        FROM runtime_auth_requests r JOIN runtime_auth_contexts c USING(host,run_id,generation)
        JOIN workspaces w ON w.id=c.workspace_id AND w.status='active'
        WHERE (c.project_id IS NULL OR EXISTS(SELECT 1 FROM workspace_projects p
            WHERE p.workspace_id=c.workspace_id AND p.id=c.project_id AND p.status='active'))
          AND (?2 OR EXISTS(SELECT 1 FROM effective_workspace_permissions g
            WHERE g.principal_id=?1 AND g.active=1 AND g.workspace_id=c.workspace_id AND g.project_id IS c.project_id
              AND ((c.project_id IS NULL AND g.action='workspace.manage' AND g.object_kind='workspace'
                    AND g.object_id IN ('*',c.workspace_id))
                OR (c.project_id IS NOT NULL AND g.action='project.manage' AND g.object_kind='project'
                    AND g.object_id IN ('*',c.project_id)))))
          AND (r.host='runner' OR ?2 OR EXISTS(SELECT 1 FROM master_intakes i
            JOIN conversation_audience a ON a.segment_id=i.original_segment_id
            JOIN conversation_segments s ON s.id=i.original_segment_id
            WHERE i.intake_key=r.run_id AND a.principal_id=?1 AND a.revoked_at IS NULL
              AND a.eligible_from<=i.received_at AND s.deactivated_at IS NULL))
          AND ({predicate}) ORDER BY r.id DESC LIMIT 25"),params![actor,platform,target,ordinal])
}

pub(super) fn task_references(db:&Connection,actor:&str,platform:bool,allowed_tasks:&str)
    -> Result<Vec<Value>,Error> {
    let mut visible=authorized_references(db,actor,platform,allowed_tasks,None,"?4 IS NULL AND r.host='runner' AND EXISTS(
        SELECT 1 FROM attempts a JOIN attempt_delivery_scopes f ON f.attempt_id=a.id
        JOIN task_scopes s ON s.task_id=a.task_id AND s.scope_version=f.scope_version
        WHERE a.id=CAST(r.run_id AS INTEGER) AND a.generation=r.generation AND f.workspace_id=c.workspace_id
          AND f.project_id IS c.project_id AND a.task_id IN(SELECT value FROM json_each(?3)))")?;
    let mut statement=db.prepare("SELECT l.request_id,l.task_id FROM runtime_fixture_links l
        JOIN attempts a ON a.id=l.attempt_id AND a.generation=l.generation
        JOIN attempt_delivery_scopes f ON f.attempt_id=a.id
        JOIN task_scopes s ON s.task_id=a.task_id AND s.scope_version=f.scope_version
          AND s.workspace_id=f.workspace_id AND s.delivery_project_id IS f.project_id
        WHERE l.task_id IN(SELECT value FROM json_each(?1)) ORDER BY l.request_id DESC LIMIT 25")?;
    let ids=statement.query_map([allowed_tasks],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?)))?;
    for row in ids{
        let (id,task)=row?;
        if !visible.iter().any(|value|value["request_id"]==id)
            && super::runtime_fixture::actor(db,actor,task).is_ok(){
            visible.push(json!({"request_id":id}));
        }
    }
    Ok(visible)
}
pub(super) fn intake_references(db:&Connection,actor:&str,platform:bool,intake:&str,ordinal:i64)
    -> Result<Vec<Value>,Error> {
    authorized_references(db,actor,platform,intake,Some(ordinal),"r.host='master' AND r.run_id=?3 AND EXISTS(
        SELECT 1 FROM master_actions a WHERE a.intake_key=r.run_id AND a.action_key=r.operation_id
          AND a.item_ordinal=?4)")
}

pub(super) fn message_references(db:&Connection,actor:&str,platform:bool,message:i64)
    -> Result<Vec<Value>,Error> {
    authorized_references(db,actor,platform,&message.to_string(),None,"?4 IS NULL AND r.host='master' AND EXISTS(
        SELECT 1 FROM master_actions a WHERE a.intake_key=r.run_id AND a.action_key=r.operation_id AND (
          EXISTS(SELECT 1 FROM master_conversation_inbound b WHERE b.intake_key=a.intake_key
            AND b.message_id=CAST(?3 AS INTEGER) AND b.item_ordinal IN(0,a.item_ordinal))
          OR EXISTS(SELECT 1 FROM master_notification_outbox o JOIN master_conversation_outbound b ON b.notification_id=o.id
            WHERE o.intake_key=a.intake_key AND o.intake_ordinal=a.item_ordinal AND b.message_id=CAST(?3 AS INTEGER))))")
}

fn request_receipt(db: &Connection, id: i64, replayed: bool) -> Result<Value, Error> {
    let value: String = db.query_row("SELECT json_object('request_id',r.id,'operation_id',r.operation_id,
        'action_id',r.action,'resource_ref',r.resource_id,'host_id',c.host_id,'agent_id',c.agent_id,'generation',r.generation,'match',r.match_state,
        'decision',CASE r.decision WHEN 'auto_allowed' THEN 'allowed' ELSE 'existing_exception' END,'permit_id',r.permit_id,'rule_version',p.rule_id,
        'host_state',e.host_state,'outcome',e.outcome,'effect_reference',e.effect_reference)
        FROM runtime_auth_requests r JOIN runtime_auth_contexts c USING(host,run_id,generation) LEFT JOIN runtime_auth_permits p ON p.id=r.permit_id
        LEFT JOIN runtime_auth_results e ON e.request_id=r.id WHERE r.id=?1",[id],|r|r.get(0))?;
    let mut result: Value = serde_json::from_str(&value)?;
    result["replayed"] = json!(replayed);
    result["version"] = json!(1);
    result["state"] = result["decision"].clone();
    result["can_decide"] = json!(false);
    Ok(result)
}

fn management_allowed(
    db: &Connection,
    actor: &super::workbench_accounts::AccountIdentity,
    kind: &str,
    space: Option<&str>,
    project: Option<&str>,
) -> Result<(), Error> {
    use super::workspace_auth::require_workspace_permission as require;
    match (kind, space, project) {
        ("platform", None, None) if actor.superadministrator => Ok(()),
        ("platform", None, None) => Err(Error::Forbidden("platform management required")),
        ("workspace", Some(space), None) => require(
            db,
            &actor.principal_id,
            "workspace.manage",
            space,
            None,
            "workspace",
            space,
        ),
        ("project", Some(space), Some(project)) => require(
            db,
            &actor.principal_id,
            "project.manage",
            space,
            Some(project),
            "project",
            project,
        ),
        _ => Err(INVALID),
    }
}

impl Store {
    pub(crate) fn runtime_index(
        &self,
        actor: &super::workbench_accounts::AccountIdentity,
        query: RuntimeQuery,
        resource: &str,
        now: i64,
    ) -> Result<Value, Error> {
        let db = self.db.unchecked_transaction()?;
        let space = query.workspace_id.as_deref();
        let project = query.project_id.as_deref();
        management_allowed(&db, actor, &query.scope_kind, space, project)?;
        let scope =
            json!({"scope_kind":query.scope_kind,"workspace_id":space,"project_id":project});
        let restricted_ds = [("master", "Master"), ("test-worker", "Tester Worker")];
        match resource {
            "capabilities" => Ok(
                json!({"scope":scope,"can_read":true,"can_configure":true,"version":1,
                "agents":[],"roles":restricted_ds.map(|(id,label)|json!({"id":id,"label":label})),
                "environments":[{"id":"bound_conversation","label":"已绑定会话"},
                    {"id":"local_synthetic","label":"本机合成环境"}]}),
            ),
            "catalog" => {
                let authority = |action| {
                    source_authorities().iter().any(|entry| {
                        entry.action_id == action && entry.principal_id == actor.principal_id
                    })
                };
                let action = |id, title, role, env| {
                    let selectable = authority(id)
                        && query.role_id.as_deref().is_none_or(|value| value == role)
                        && query
                            .environment_id
                            .as_deref()
                            .is_none_or(|value| value == env);
                    json!({"action_id":id,"title":title,"can_select":selectable,
                        "reason":(!selectable).then_some("缺少已核对的来源授权，或与所选角色、环境不符"),
                        "required_resource_fields":[{"key":"resource_ref","label":"登记资源编号"}]})
                };
                Ok(
                    json!({"catalog_version":1,"groups":[{"id":"registered","title":"已登记的首期操作",
                    "actions":[action(MASTER,"原会话澄清入队","master","bound_conversation"),
                        action(ORDER,"创建合成订单","test-worker","local_synthetic")]}],
                    "templates":[{"id":"master-intake","name":"渠道受理","action_ids":[MASTER]},
                        {"id":"synthetic-order","name":"合成订单","action_ids":[ORDER]}]}),
                )
            }
            "rules" => {
                let mut items=super::workbench_overview::documents(&db,&format!("SELECT {RULE_VIEW} FROM runtime_auth_rules r
                    WHERE r.scope_kind=?1 AND r.workspace_id IS ?2 AND r.project_id IS ?3 AND r.id>?4
                    ORDER BY r.id LIMIT 51"),params![query.scope_kind,space,project,query.after.unwrap_or(0),now])?;
                Ok(runtime_page(&mut items, "id"))
            }
            "requests" => {
                // Master history requires the exact source audience as well as scope authorization.
                let mut ids=db.prepare("SELECT r.id FROM runtime_auth_requests r JOIN runtime_auth_contexts c
                    USING(host,run_id,generation) WHERE (?1 IS NULL OR c.workspace_id=?1)
                    AND (?2 IS NULL OR c.project_id=?2) AND r.id>?3 AND
                    (r.host='runner' OR ?4 OR EXISTS(
                        SELECT 1 FROM master_intakes i JOIN conversation_audience a ON a.segment_id=i.original_segment_id
                        JOIN conversation_segments s ON s.id=i.original_segment_id
                        WHERE i.intake_key=r.run_id AND a.principal_id=?5 AND a.revoked_at IS NULL
                          AND a.eligible_from<=i.received_at AND s.deactivated_at IS NULL))
                    ORDER BY r.id LIMIT 51")?;
                let mut items = ids
                    .query_map(
                        params![
                            space,
                            project,
                            query.after.unwrap_or(0),
                            actor.superadministrator,
                            actor.principal_id
                        ],
                        |row| row.get::<_, i64>(0),
                    )?
                    .map(|id| request_receipt(&db, id?, false))
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(runtime_page(&mut items, "request_id"))
            }
            _ => Err(Error::NotFound),
        }
    }

    pub(crate) fn runtime_rule_detail(
        &self,
        actor: &super::workbench_accounts::AccountIdentity,
        id: i64,
        now: i64,
    ) -> Result<Value, Error> {
        let (kind, space, project): (String, Option<String>, Option<String>) = self
            .db
            .query_row(
                "SELECT scope_kind,workspace_id,project_id FROM runtime_auth_rules WHERE id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?
            .ok_or(Error::NotFound)?;
        management_allowed(&self.db, actor, &kind, space.as_deref(), project.as_deref())?;
        let string: String = self.db.query_row(
            &format!("SELECT {RULE_VIEW} FROM runtime_auth_rules r WHERE r.id=?1 AND ?5>0"),
            params![id, 0, 0, 0, now],
            |row| row.get(0),
        )?;
        Ok(json!({"item":serde_json::from_str::<Value>(&string)?}))
    }

    pub(crate) fn runtime_request_detail(
        &self,
        actor: &super::workbench_accounts::AccountIdentity,
        id: i64,
        now:i64,
    ) -> Result<Value, Error> {
        if let Some(item)=super::runtime_fixture::projection(&self.db,id,Some(&actor.principal_id),now)?
            && super::runtime_fixture::actor(&self.db,&actor.principal_id,item["task_id"].as_i64().ok_or(Error::NotFound)?).is_ok(){
            return Ok(json!({"item":item}));
        }
        let (host, run, space, project): (String, String, String, Option<String>) = self
            .db
            .query_row(
                "SELECT r.host,r.run_id,c.workspace_id,c.project_id FROM runtime_auth_requests r
            JOIN runtime_auth_contexts c USING(host,run_id,generation) WHERE r.id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?
            .ok_or(Error::NotFound)?;
        management_allowed(
            &self.db,
            actor,
            if project.is_some() {
                "project"
            } else {
                "workspace"
            },
            Some(&space),
            project.as_deref(),
        )?;
        if host == "master" && !actor.superadministrator {
            let visible: bool = self.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM master_intakes i
                 JOIN conversation_audience a ON a.segment_id=i.original_segment_id
                 JOIN conversation_segments s ON s.id=i.original_segment_id
                 WHERE i.intake_key=?1 AND a.principal_id=?2 AND a.revoked_at IS NULL
                   AND a.eligible_from<=i.received_at AND s.deactivated_at IS NULL)",
                params![run, actor.principal_id],
                |r| r.get(0),
            )?;
            if !visible {
                return Err(Error::NotFound);
            }
        }
        let item=super::runtime_fixture::projection(&self.db,id,None,now)?
            .unwrap_or(request_receipt(&self.db,id,false)?);
        Ok(json!({"item":item}))
    }

    pub(crate) fn preview_runtime_rule(
        &self,
        actor: &super::workbench_accounts::AccountIdentity,
        input: &RuleInput,
        now: i64,
    ) -> Result<Value, Error> {
        let normalized = validate_rule(&self.db, actor, input, now)?;
        let preview_digest = digest(&serde_json::to_vec(&normalized)?);
        Ok(
            json!({"scope":input.scope_kind,"normalized":normalized,"rejected":[],"preview_digest":preview_digest}),
        )
    }

    pub(crate) fn publish_runtime_rule(
        &mut self,
        actor: &super::workbench_accounts::AccountIdentity,
        input: RuleInput,
        now: i64,
    ) -> Result<Value, Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let key = input
            .idempotency_key
            .as_deref()
            .filter(|key| valid_workspace_id(key))
            .ok_or(INVALID)?;
        let preview = validate_rule(&tx, actor, &input, now)?;
        let payload_digest = digest(&serde_json::to_vec(&preview)?);
        if input.preview_digest.as_deref() != Some(payload_digest.as_str()) {
            return Err(Error::Conflict(
                "preview is stale or differs from the submitted rule",
            ));
        }
        let prior: Option<(i64, String)> = tx
            .query_row(
                "SELECT id,payload_digest FROM runtime_auth_rules
            WHERE published_by=?1 AND publication_key=?2",
                params![actor.principal_id, key],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if let Some((id, digest)) = prior {
            if digest != payload_digest {
                return Err(Error::Conflict("publication key has different parameters"));
            }
            return Ok(json!({"id":id,"version":id,"replayed":true}));
        }
        tx.execute("INSERT INTO runtime_auth_rules(name,agent_id,publication_key,payload_digest,
            scope_kind,workspace_id,project_id,action,resource_id,source_workspace,source_project,published_by,published_at,expires_at)
            VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
            params![input.name,input.agent_id,key,payload_digest,input.scope_kind,input.workspace_id,input.project_id,
                preview["action_id"].as_str(),preview["resource_ref"].as_i64(),
                preview["source_workspace"].as_str(),preview["source_project"].as_str(),actor.principal_id,now,input.expires_at])?;
        let id = tx.last_insert_rowid();
        tx.commit()?;
        Ok(json!({"id":id,"version":id,"rule":preview}))
    }

    pub(crate) fn revoke_runtime_rule(
        &mut self,
        actor: &super::workbench_accounts::AccountIdentity,
        id: i64,
        now: i64,
    ) -> Result<Value, Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (kind, space, project): (String, Option<String>, Option<String>) = tx
            .query_row(
                "SELECT scope_kind,workspace_id,project_id FROM runtime_auth_rules WHERE id=?1",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?
            .ok_or(Error::NotFound)?;
        management_allowed(&tx, actor, &kind, space.as_deref(), project.as_deref())?;
        tx.execute(
            "UPDATE runtime_auth_rules SET revoked_at=?2,revoked_by=?3
            WHERE id=?1 AND revoked_at IS NULL",
            params![id, now, actor.principal_id],
        )?;
        let revoked_at: i64 = tx.query_row(
            "SELECT revoked_at FROM runtime_auth_rules WHERE id=?1",
            [id],
            |row| row.get(0),
        )?;
        tx.commit()?;
        Ok(json!({"rule_version":id,"revoked_at":revoked_at}))
    }

    pub(crate) fn match_runtime_order(
        &mut self,
        attempt_id: i64,
        input: OrderInput,
        now: i64,
    ) -> Result<Value, Error> {
        if input.schema_version != 1
            || !valid_workspace_id(&input.host_request_ref)
            || input.fence.role_id != Some(RoleId::Worker)
            || !valid_workspace_id(&input.operation_id)
            || !(1..=50).contains(&input.parameters.quantity)
            || input.resource_ref <= 0
        {
            return Err(INVALID);
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let attempt = fenced_attempt(&tx, attempt_id, &input.fence)?;
        require_active(&attempt, now, &["running"])?;
        let scope = task_scope(&tx, attempt.task_id)?.ok_or(Error::NotFound)?;
        let resource:Option<(String,String)>=tx.query_row("SELECT r.resource_key,p.id FROM attempt_delivery_scopes f
            JOIN workspace_legacy_projects m ON m.workspace_id=f.workspace_id AND m.delivery_project_id=f.project_id
            JOIN fixture_tool_resources r ON r.project_id=m.legacy_project_id
            JOIN workspaces w ON w.id=f.workspace_id AND w.status='active'
            JOIN workspace_projects p ON p.workspace_id=f.workspace_id AND p.id=f.project_id AND p.status='active'
            WHERE f.attempt_id=?1 AND f.workspace_id=?2 AND f.project_id IS ?3 AND f.scope_version=?4
              AND r.id=?5",params![attempt_id,scope.workspace_id,scope.delivery_project_id,scope.scope_version,input.resource_ref],
            |row|Ok((row.get(0)?,row.get(1)?))).optional()?;
        let (resource_key, project_marker) = resource
            .filter(|(key, project)| {
                key.starts_with("synthetic-") && project.starts_with("synthetic-")
            })
            .ok_or(Error::NotFound)?;
        let run_id = attempt_id.to_string();
        let run = Run {
            host: "runner",
            id: &run_id,
            generation: input.fence.generation,
            space: &scope.workspace_id,
            project: scope.delivery_project_id.as_deref(),
        };
        let context: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM runtime_auth_contexts
            WHERE host='runner' AND run_id=?1 AND generation=?2 AND host_id=?3
              AND workspace_id=?4 AND project_id IS ?5)",
            params![
                run.id,
                run.generation,
                input.fence.runner_id,
                run.space,
                run.project
            ],
            |r| r.get(0),
        )?;
        if !context {
            return Err(Error::Forbidden(
                "runtime action unavailable for this attempt",
            ));
        }
        let parameter_digest = digest(&serde_json::to_vec(&input.parameters.quantity)?);
        let (id, allowed, replayed) = decide(
            &tx,
            &run,
            ORDER,
            input.resource_ref,
            &input.operation_id,
            &input.host_request_ref,
            &parameter_digest,
            now,
        )?;
        let mut receipt = request_receipt(&tx, id, replayed)?;
        if allowed && !replayed {
            receipt["dispatch"] = json!({"action_id":ORDER,"environment_id":"local_synthetic",
                "resource_ref":resource_key,"project_marker":project_marker,
                "operation_id":format!("attempt-{attempt_id}-{}",input.operation_id),"quantity":input.parameters.quantity});
        }
        tx.commit()?;
        Ok(receipt)
    }

    pub(crate) fn report_runtime_order(
        &mut self,
        attempt_id: i64,
        input: ReportRuntimeActionV1,
        now: i64,
    ) -> Result<Value, Error> {
        if input.schema_version != 1
            || input.fence.role_id != Some(RoleId::Worker)
            || input.event_id != input.operation_id
            || !valid_workspace_id(&input.event_id)
            || !matches!(input.outcome.as_str(), "succeeded" | "rejected" | "unknown")
            || (input.outcome == "succeeded") != input.effect_reference.is_some()
            || input.effect_reference.as_deref().is_some_and(|reference| {
                !reference
                    .strip_prefix("synthetic-order:")
                    .is_some_and(crate::evidence::valid_digest)
            })
        {
            return Err(INVALID);
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        fenced_attempt(&tx, attempt_id, &input.fence)?;
        let id:i64=tx.query_row("SELECT r.id FROM runtime_auth_requests r JOIN runtime_auth_contexts c
            USING(host,run_id,generation) WHERE r.host='runner' AND r.run_id=?1 AND r.generation=?2
            AND c.host_id=?3 AND r.operation_id=?4 AND r.host_request_ref=?5 AND r.decision='auto_allowed'
            AND r.action=?6",params![attempt_id.to_string(),input.fence.generation,input.fence.runner_id,
                input.operation_id,input.host_request_ref,ORDER],|row|row.get(0)).optional()?.ok_or(Error::NotFound)?;
        let before: Option<(String, Option<String>)> = tx
            .query_row(
                "SELECT outcome,effect_reference FROM runtime_auth_results WHERE request_id=?1",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if let Some((outcome, effect)) = before {
            if outcome == input.outcome && effect == input.effect_reference {
                return request_receipt(&tx, id, true);
            }
            if outcome == "unknown" && input.outcome == "succeeded" {
                tx.execute(
                    "UPDATE runtime_auth_results SET host_state='source_reconciled',outcome=?2,
                    effect_reference=?3,recorded_at=?4 WHERE request_id=?1",
                    params![id, input.outcome, input.effect_reference, now],
                )?;
                let receipt = request_receipt(&tx, id, true)?;
                tx.commit()?;
                return Ok(receipt);
            }
            return Err(Error::Conflict("operation already has a different receipt"));
        }
        record_result(
            &tx,
            id,
            "source_reported",
            &input.outcome,
            input.effect_reference.as_deref(),
            now,
        )?;
        let result = request_receipt(&tx, id, false)?;
        tx.commit()?;
        Ok(result)
    }
}

fn validate_rule(
    db: &Connection,
    actor: &super::workbench_accounts::AccountIdentity,
    input: &RuleInput,
    now: i64,
) -> Result<Value, Error> {
    management_allowed(
        db,
        actor,
        &input.scope_kind,
        input.workspace_id.as_deref(),
        input.project_id.as_deref(),
    )?;
    let [action] = input.actions.as_slice() else {
        return Err(INVALID);
    };
    let resource = action
        .resource
        .resource_ref
        .as_i64()
        .or_else(|| {
            action
                .resource
                .resource_ref
                .as_str()
                .and_then(|s| s.parse().ok())
        })
        .ok_or(INVALID)?;
    if input.catalog_version != 1
        || input.rule_id.is_some()
        || input.expected_version.is_some()
        || !super::valid_text(&input.name, 128)
        || input
            .agent_id
            .as_deref()
            .is_some_and(|id| !valid_workspace_id(id))
    {
        return Err(INVALID);
    }
    let (role, environment) = match action.action_id.as_str() {
        ORDER => ("test-worker", "local_synthetic"),
        MASTER => ("master", "bound_conversation"),
        _ => return Err(INVALID),
    };
    if input.environment_id != environment
        || input.role_id.as_deref().is_some_and(|value| value != role)
    {
        return Err(INVALID);
    }
    if !source_authority(&action.action_id, resource, &actor.principal_id) {
        return Err(Error::Forbidden(
            "no verified source authority for this operation and resource",
        ));
    }
    if input.expires_at <= now || resource <= 0 {
        return Err(INVALID);
    }
    let query=match action.action_id.as_str() {
        ORDER => "SELECT m.workspace_id,m.delivery_project_id FROM fixture_tool_resources r
            JOIN workspace_legacy_projects m ON m.legacy_project_id=r.project_id
            JOIN workspaces w ON w.id=m.workspace_id AND w.status='active'
            JOIN workspace_projects p ON p.workspace_id=m.workspace_id AND p.id=m.delivery_project_id AND p.status='active'
            WHERE r.id=?1",
        MASTER => "SELECT s.workspace_id,s.project_id FROM conversation_segments s
            JOIN workspaces w ON w.id=s.workspace_id AND w.status='active'
            WHERE s.id=?1 AND s.deactivated_at IS NULL AND s.body_allowed=1",
        _=>return Err(INVALID),
    };
    let (space, project): (String, Option<String>) = db
        .query_row(query, [resource], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()?
        .ok_or(Error::NotFound)?;
    if input.workspace_id.as_ref().is_some_and(|id| id != &space)
        || input
            .project_id
            .as_ref()
            .is_some_and(|id| Some(id) != project.as_ref())
    {
        return Err(Error::NotFound);
    }
    Ok(
        json!({"scope_kind":input.scope_kind,"workspace_id":input.workspace_id,"project_id":input.project_id,
        "source_workspace":space,"source_project":project,"action_id":action.action_id,"resource_ref":resource,
        "environment_id":environment,"role_id":role,"agent_id":input.agent_id,"name":input.name,
        "expires_at":input.expires_at}),
    )
}

pub(super) fn capture_worker(
    db: &Connection,
    task: i64,
    attempt: i64,
    generation: i64,
    runner: &str,
    now: i64,
) -> Result<Vec<i64>, Error> {
    let Some(scope) = task_scope(db, task)? else {
        return Ok(Vec::new());
    };
    let agent: Option<String> = db
        .query_row(
            "SELECT instance_id FROM task_agent_assignment_names
        WHERE task_id=?1 AND source='attempt' AND source_id=?2 AND generation=?3",
            params![task, attempt, generation],
            |r| r.get(0),
        )
        .optional()?;
    let Some(agent) = agent else {
        return Ok(Vec::new());
    };
    let id = attempt.to_string();
    capture_context(
        db,
        &Run {
            host: "runner",
            id: &id,
            generation,
            space: &scope.workspace_id,
            project: scope.delivery_project_id.as_deref(),
        },
        runner,
        &agent,
        now,
    )
}

pub(super) fn capture_master(
    db: &Connection,
    id: &str,
    generation: i64,
    space: &str,
    project: Option<&str>,
    now: i64,
) -> Result<bool, Error> {
    let (Ok(host), Ok(agent)) = (
        std::env::var("COORDINATOR_RUNTIME_MASTER_HOST_ID"),
        std::env::var("COORDINATOR_RUNTIME_MASTER_AGENT_ID"),
    ) else {
        return Ok(false);
    };
    if !valid_workspace_id(&host) || !valid_workspace_id(&agent) {
        return Ok(false);
    }
    let segment:Option<i64>=db.query_row("SELECT s.id FROM master_intakes i JOIN conversation_segments s
        ON s.id=i.original_segment_id AND s.app_id=i.app_id AND s.workspace_id=i.workspace_id AND s.project_id IS i.project_id
        JOIN conversation_audience a ON a.segment_id=s.id AND a.principal_id=i.principal_id
        WHERE i.intake_key=?1 AND s.app_id LIKE 'fixture-%' AND s.deactivated_at IS NULL AND s.body_allowed=1
        AND a.eligible_from<=i.received_at AND a.revoked_at IS NULL",[id],|row|row.get(0)).optional()?;
    let Some(segment) = segment else {
        return Ok(false);
    };
    let resources = capture_context(
        db,
        &Run {
            host: "master",
            id,
            generation,
            space,
            project,
        },
        &host,
        &agent,
        now,
    )?;
    Ok(resources.contains(&segment))
}

fn capture_context(
    db: &Connection,
    run: &Run<'_>,
    host_id: &str,
    agent_id: &str,
    now: i64,
) -> Result<Vec<i64>, Error> {
    let action = if run.host == "runner" { ORDER } else { MASTER };
    let sql = format!(
        "SELECT r.id,r.resource_id,r.published_by FROM runtime_auth_rules r WHERE r.action=?1
        AND r.revoked_at IS NULL AND r.published_at<=?2 AND r.expires_at>?2 AND {RULE_SCOPE}
        AND {CURRENT_PUBLISHER} AND (r.agent_id IS NULL OR r.agent_id=?3) ORDER BY r.id"
    );
    let mut rows = db.prepare(&sql)?;
    let ids = rows
        .query_map(
            params![action, now, agent_id, run.space, run.project],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                ))
            },
        )?
        .collect::<Result<Vec<_>, _>>()?;
    let mut eligible = ids
        .into_iter()
        .filter(|(_, resource, principal)| source_authority(action, *resource, principal))
        .collect::<Vec<_>>();
    let Some((id, _, _)) = eligible.last() else {
        return Ok(Vec::new());
    };
    db.execute(
        "INSERT INTO runtime_auth_contexts VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
        params![
            run.host,
            run.id,
            run.generation,
            host_id,
            agent_id,
            run.space,
            run.project,
            id
        ],
    )?;
    let mut resources: Vec<_> = eligible
        .drain(..)
        .map(|(_, resource, _)| resource)
        .collect();
    resources.sort_unstable();
    resources.dedup();
    Ok(resources)
}

fn decide(
    db: &Connection,
    run: &Run<'_>,
    action: &str,
    resource: i64,
    operation: &str,
    host_request: &str,
    fingerprint: &str,
    now: i64,
) -> Result<(i64, bool, bool), Error> {
    let previous:Option<(i64,String,i64,String,String,bool)>=db.query_row(
        "SELECT id,action,resource_id,parameter_digest,host_request_ref,decision='auto_allowed' FROM runtime_auth_requests
        WHERE host=?1 AND run_id=?2 AND generation=?3 AND operation_id=?4",
        params![run.host,run.id,run.generation,operation],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?))).optional()?;
    if let Some((id, old_action, old_resource, old_fingerprint, old_request, allowed)) = previous {
        if old_action != action
            || old_resource != resource
            || old_fingerprint != fingerprint
            || old_request != host_request
        {
            return Err(Error::Conflict(
                "operation id refers to different parameters",
            ));
        }
        return Ok((id, allowed, true));
    }
    let sql=format!("SELECT r.id,r.published_by FROM runtime_auth_rules r JOIN runtime_auth_contexts c
        ON c.host=?6 AND c.run_id=?7 AND c.generation=?8 AND c.workspace_id=?4 AND c.project_id IS ?5
        WHERE r.action=?1 AND r.resource_id=?2 AND r.id<=c.rule_ceiling
            AND r.revoked_at IS NULL AND r.expires_at>?3 AND {RULE_SCOPE}
            AND {CURRENT_PUBLISHER} AND (r.agent_id IS NULL OR r.agent_id=c.agent_id)
        ORDER BY CASE r.scope_kind WHEN 'project' THEN 0 WHEN 'workspace' THEN 1 ELSE 2 END,r.id DESC");
    let mut candidates = db.prepare(&sql)?;
    let mut rows = candidates.query(params![
        action,
        resource,
        now,
        run.space,
        run.project,
        run.host,
        run.id,
        run.generation
    ])?;
    let mut rule = None;
    while let Some(row) = rows.next()? {
        if source_authority(action, resource, &row.get::<_, String>(1)?) {
            rule = Some(row.get::<_, i64>(0)?);
            break;
        }
    }
    let (permit, match_state, decision) = if let Some(rule) = rule {
        let inserted = db.execute(
            "INSERT OR IGNORE INTO runtime_auth_permits(host,run_id,generation,rule_id,created_at)
            VALUES(?1,?2,?3,?4,?5)",
            params![run.host, run.id, run.generation, rule, now],
        )?;
        let permit:i64=db.query_row("SELECT id FROM runtime_auth_permits WHERE host=?1 AND run_id=?2 AND generation=?3 AND rule_id=?4",
            params![run.host,run.id,run.generation,rule],|r|r.get(0))?;
        (
            Some(permit),
            if inserted == 1 {
                "first_match"
            } else {
                "reuse"
            },
            "auto_allowed",
        )
    } else {
        (None, "source_required", "source_required")
    };
    db.execute("INSERT INTO runtime_auth_requests(host,run_id,generation,operation_id,action,resource_id,
        parameter_digest,host_request_ref,permit_id,match_state,decision,requested_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
        params![run.host,run.id,run.generation,operation,action,resource,fingerprint,host_request,permit,match_state,decision,now])?;
    Ok((db.last_insert_rowid(), permit.is_some(), false))
}

pub(super) fn authorize_master_clarification(
    db: &Connection,
    run: &Run<'_>,
    operation: &str,
    fingerprint: &str,
    now: i64,
) -> Result<Option<i64>, Error> {
    let segment:Option<i64>=db.query_row("SELECT s.id FROM master_intakes i
        JOIN runtime_auth_contexts c ON c.host='master' AND c.run_id=i.intake_key AND c.generation=i.generation
        JOIN conversation_segments s ON s.id=i.original_segment_id AND s.workspace_id=i.workspace_id
            AND s.project_id IS i.project_id AND s.deactivated_at IS NULL AND s.body_allowed=1
        JOIN conversation_audience a ON a.segment_id=s.id AND a.principal_id=i.principal_id
            AND a.eligible_from<=i.received_at AND a.revoked_at IS NULL
        WHERE i.intake_key=?1 AND i.generation=?2",params![run.id,run.generation],|r|r.get(0)).optional()?;
    let Some(segment) = segment else {
        return Ok(None);
    };
    let (id, allowed, replayed) = decide(
        db,
        run,
        MASTER,
        segment,
        operation,
        operation,
        fingerprint,
        now,
    )?;
    Ok((allowed && !replayed).then_some(id))
}

pub(super) fn record_result(
    db: &Connection,
    id: i64,
    host_state: &str,
    outcome: &str,
    effect: Option<&str>,
    now: i64,
) -> Result<(), Error> {
    db.execute(
        "INSERT INTO runtime_auth_results VALUES(?1,?2,?3,?4,?5)",
        params![id, host_state, outcome, effect, now],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runner_auth::{RunnerBinding, RunnerPrincipal};
    use crate::store::workbench_accounts::AccountIdentity;
    use std::sync::Arc;

    fn from<T: serde::de::DeserializeOwned>(value: Value) -> T {
        serde_json::from_value(value).unwrap()
    }

    fn draft(action: &str, environment: &str) -> Value {
        json!({"scope_kind":"project","workspace_id":"room","project_id":"synthetic-project",
            "name":"Synthetic permit","catalog_version":1,"environment_id":environment,"expires_at":200,
            "actions":[{"action_id":action,"resource":{"resource_ref":1}}]})
    }

    fn publish(s: &mut Store, actor: &AccountIdentity, action: &str, env: &str, key: &str) -> i64 {
        let mut input = draft(action, env);
        let preview = s
            .preview_runtime_rule(actor, &from(input.clone()), 100)
            .unwrap();
        input["preview_digest"] = preview["preview_digest"].clone();
        input["idempotency_key"] = json!(key);
        let version = s
            .publish_runtime_rule(actor, from(input.clone()), 100)
            .unwrap()["id"]
            .as_i64()
            .unwrap();
        assert_eq!(
            s.publish_runtime_rule(actor, from(input), 100).unwrap()["id"],
            version
        );
        version
    }

    #[test]
    #[ignore = "requires exact synthetic runtime authority and instance config"]
    fn runtime_authorization_master_and_scoped_worker() {
        let dir = tempfile::tempdir().unwrap();
        let mut s =
            Store::open(&dir.path().join("db.sqlite"), dir.path().join("evidence")).unwrap();
        s.conversation_body_enabled = true;
        s.enable_master_fixture("fixture-app".to_owned()).unwrap();
        s.db.execute_batch("
            INSERT INTO workspaces(id,organization_id) VALUES('room','org'),('other','org');
            INSERT INTO workspace_projects(workspace_id,id) VALUES('room','synthetic-project'),('other','synthetic-other');
            INSERT INTO workspace_legacy_projects(workspace_id,delivery_project_id,legacy_project_id)
                VALUES('room','synthetic-project','legacy'),('other','synthetic-other','other-legacy');
            INSERT INTO workspace_principals(id,kind) VALUES('fixture-root','person'),('sender','person'),('outsider','person');
            INSERT INTO workbench_accounts(username,principal_id,display_name,created_at,administrator,superadministrator)
                VALUES('superadmin','fixture-root','Fixture Root',1,1,1),('outsider','outsider','Outsider',1,0,0);
            INSERT INTO workspace_permissions(principal_id,workspace_id,project_id,object_kind,object_id,action,granted_at)
                VALUES('fixture-root','room','synthetic-project','project','synthetic-project','project.manage',1);
            INSERT INTO workspace_identities(channel,issuer,tenant,subject,principal_id)
                VALUES('dingtalk','fixture-app','org','staff','sender');
            INSERT INTO workspace_dingtalk_conversations(app_id,corp_id,conversation_id,workspace_id,project_id,active)
                VALUES('fixture-app','org','open','room','synthetic-project',1);
            INSERT INTO workspace_dingtalk_bridges(token_sha256,app_id,corp_id,expires_at)
                VALUES('fixture-digest','fixture-app','org',1000);
            INSERT INTO conversation_segments(id,app_id,corp_id,source_conversation,binding_version,workspace_id,project_id,
                display_name,kind,robot_name,retention_seconds,body_allowed)
                VALUES(1,'fixture-app','org','open',1,'room','synthetic-project','Synthetic','direct','Synthetic Bot',300,1);
            INSERT INTO conversation_audience(segment_id,principal_id,eligible_from,evidence_ref) VALUES(1,'sender',1,'fixture-only');
            INSERT INTO fixture_tool_resources(id,project_id,resource_key)
                VALUES(1,'legacy','synthetic-orders'),(2,'other-legacy','synthetic-other');
            INSERT INTO master_intakes(intake_key,app_id,corp_id,conversation_id,source_message,sender_staff_id,principal_id,
                workspace_id,project_id,source_instance,fingerprint,objective,mode,state,received_at,updated_at,original_segment_id)
                VALUES('fixture-intake','fixture-app','org','open','fixture-message','staff','sender',
                 'room','synthetic-project','fixture','fingerprint','synthetic','master','received',10,10,1);
        ").unwrap();
        let actor = |id: &str, root| AccountIdentity {
            username: id.into(),
            display_name: id.into(),
            principal_id: id.into(),
            administrator: root,
            superadministrator: root,
            password_change_required: false,
            verified_email: None,
        };
        let publisher = actor("fixture-root", true);
        assert!(
            s.preview_runtime_rule(
                &actor("outsider", false),
                &from(draft(ORDER, "local_synthetic")),
                100
            )
            .is_err()
        );
        let master_rule = publish(
            &mut s,
            &publisher,
            MASTER,
            "bound_conversation",
            "master-publish",
        );
        let worker_rule = publish(
            &mut s,
            &publisher,
            ORDER,
            "local_synthetic",
            "worker-publish",
        );

        let turn = s.claim_master_turn(101, 20).unwrap().unwrap();
        assert!(
            s.accept_master_result(
                &turn,
                &serde_json::to_vec(&json!({"schema_version":1,
            "intake_key":"fixture-intake","turn_generation":1,"items":[{"item_ref":"clarify",
            "action":"ask_authorized_clarification","workspace_id":"room","project_id":"synthetic-project",
            "objective":"Which synthetic build should be used?"}]}))
                .unwrap(),
                102
            )
            .unwrap()
        );
        assert!(s.apply_one_master_action(103).unwrap());
        assert!(!s.apply_one_master_action(104).unwrap());
        let (task_count,outbox_count):(i64,i64)=s.db.query_row(
            "SELECT (SELECT count(*) FROM tasks),(SELECT count(*) FROM master_notification_outbox)",
            [],|row|Ok((row.get(0)?,row.get(1)?))).unwrap();
        assert_eq!((task_count, outbox_count), (0, 1));
        let master = request_receipt(&s.db, 1, false).unwrap();
        assert_eq!(master["rule_version"], master_rule);
        assert_eq!(master["outcome"], "queued");
        s.db.execute("INSERT INTO master_intakes(intake_key,app_id,corp_id,conversation_id,source_message,
            sender_staff_id,principal_id,workspace_id,project_id,source_instance,fingerprint,
            objective,mode,state,received_at,updated_at,original_segment_id)
            VALUES('fixture-revoked','fixture-app','org','open','revoked-msg','staff','sender',
            'room','synthetic-project','fixture','fingerprint','synthetic','master','received',104,104,1)",[]).unwrap();
        let revoked_turn = s.claim_master_turn(104, 20).unwrap().unwrap();
        s.revoke_runtime_rule(&publisher, master_rule, 105).unwrap();
        assert!(s.accept_master_result(&revoked_turn,&serde_json::to_vec(&json!({"schema_version":1,
            "intake_key":"fixture-revoked","turn_generation":1,"items":[{"item_ref":"clarify",
            "action":"ask_authorized_clarification","workspace_id":"room","project_id":"synthetic-project",
            "objective":"Revoked fixture lookup"}]})).unwrap(),105).unwrap());
        assert!(s.apply_one_master_action(105).unwrap());
        assert_eq!(
            s.db.query_row("SELECT count(*) FROM master_notification_outbox", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            1
        );

        let manifest = json!({"digest":digest(b"[]"),"assets":[]}).to_string();
        s.db.execute("INSERT INTO tasks(project_id,source,external_id,objective,status,created_at,expectation,manifest,role_id)
            VALUES('legacy','runtime-fixture','order','synthetic order','ready',1,'fixture',?1,'test-worker')",[manifest]).unwrap();
        let binding: RunnerBinding = from(
            json!({"runner_id":"runner-fixture","token_sha256":digest(b"synthetic-runner"),
            "projects":["legacy"],"roles":["test-worker"]}),
        );
        let runner = RunnerPrincipal::Scoped(Arc::new(binding));
        let attempt = s
            .claim(from(json!({"runner_id":"runner-fixture","manifest_envelope_version":crate::manifest_contract::VERSION})), 106, &runner)
            .unwrap()
            .unwrap();
        assert_eq!(attempt.runtime_order_resources, [1]);
        let id = attempt.attempt_id;
        s.db.execute("UPDATE attempts SET status='running' WHERE id=?1", [id])
            .unwrap();
        let fence = json!({"runner_id":"runner-fixture","role_id":"test-worker","generation":attempt.generation});
        let request = |op: &str, quantity, resource| {
            from(json!({"schema_version":1,"fence":fence,
            "operation_id":op,"host_request_ref":op,"resource_ref":resource,"parameters":{"quantity":quantity}}))
        };
        let first = s
            .match_runtime_order(id, request("order-one", 2, 1), 107)
            .unwrap();
        let next = s
            .match_runtime_order(id, request("order-two", 3, 1), 108)
            .unwrap();
        assert_eq!(first["match"], "first_match");
        assert_eq!(next["match"], "reuse");
        assert_eq!(next["permit_id"], first["permit_id"]);
        assert_eq!(next["rule_version"], worker_rule);
        assert_eq!(first["dispatch"]["quantity"], 2);
        assert_eq!(first["dispatch"]["resource_ref"], "synthetic-orders");
        assert!(matches!(
            s.match_runtime_order(id, request("order-one", 3, 1), 109),
            Err(Error::Conflict(_))
        ));
        assert!(matches!(
            s.match_runtime_order(id, request("outside", 3, 2), 109),
            Err(Error::NotFound)
        ));
        s.db.execute("UPDATE attempts SET lease_expires_at=210 WHERE id=?1",[id]).unwrap();
        let natural=s.match_runtime_order(id,request("natural-rule-expiry",1,1),200).unwrap();
        assert_eq!(natural["decision"],"existing_exception");
        assert!(natural["dispatch"].is_null());
        s.revoke_runtime_rule(&publisher, worker_rule, 201).unwrap();
        let replay = s
            .match_runtime_order(id, request("order-one", 2, 1), 202)
            .unwrap();
        assert_eq!(replay["replayed"], true);
        assert!(replay["dispatch"].is_null());
        let revoked = s
            .match_runtime_order(id, request("order-after-revoke", 1, 1), 203)
            .unwrap();
        assert_eq!(revoked["decision"], "existing_exception");
        assert!(revoked["dispatch"].is_null());
        s.db.execute("UPDATE attempts SET lease_expires_at=204 WHERE id=?1", [id])
            .unwrap();
        assert!(
            s.match_runtime_order(id, request("expired-attempt", 1, 1), 204)
                .is_err()
        );
        println!(
            "runtime authorization proof: master={master}, worker_first={first}, worker_reuse={next}, after_revoke={revoked}"
        );
    }
}
