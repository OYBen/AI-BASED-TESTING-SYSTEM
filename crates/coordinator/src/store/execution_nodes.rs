use ring::rand::{SecureRandom, SystemRandom};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Deserialize;
use serde_json::{Value, json};

use super::execution_node_verification::{Component, validation_summary};
use super::{
    Error, Store, digest, valid_digest, valid_text,
    workbench_accounts::AccountIdentity,
    workspace_auth::{new_token, require_workspace_permission},
};
use crate::{human_api::HumanPolicy, model::RoleId};

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum NodeChange {
    ComponentAction{node_id:String, component:String, operation:String, expected_generation:i64, request_id:String},
    Issue {
        node_name: String,
        workspace_id: String,
        project_id: String,
        registration_scope: Option<String>,
        priority: Option<i64>,
        capacity: Option<i64>,
        roles: Option<Value>,
        capabilities: Vec<String>,
        package_sha256: String,
    },
    Reissue {
        node_id: String,
        expected_version: i64,
    },
    StartValidation {
        node_id: String,
        expected_version: i64,
    },
    Revoke {
        node_id: String,
        expected_version: i64,
    },
    RevokeComponent {
        node_id: String,
        expected_version: i64,
        component: Component,
    },
    RotateComponent {
        node_id: String,
        expected_version: i64,
        component: Component,
        replacement_sha256: String,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Exchange {
    code: String,
    installation_id: String,
    runner_sha256: String,
    inspector_sha256: String,
    package_sha256: String,
}

fn secret() -> Result<String, Error> {
    let mut data = [0u8; 24];
    SystemRandom::new()
        .fill(&mut data)
        .map_err(|_| Error::Conflict("secure randomness unavailable"))?;
    Ok(data.iter().map(|byte| format!("{byte:02x}")).collect())
}

pub(super) fn item(db: &Connection, id: &str) -> Result<Value, Error> {
    let nodes=db.query_row("SELECT n.node_name,n.workspace_id,n.project_id,n.roles,n.capabilities,n.package_sha256,n.state,n.version,
        i.registered_at,(SELECT max(generation) FROM execution_node_validation WHERE node_id=n.id)
        FROM execution_nodes n LEFT JOIN execution_node_installations i ON i.node_id=n.id WHERE n.id=?1",[id],|row|{
        Ok((row.get::<_,String>(0)?,row.get::<_,String>(1)?,row.get::<_,String>(2)?,row.get::<_,String>(3)?,row.get::<_,String>(4)?,
            row.get::<_,String>(5)?,row.get::<_,String>(6)?,row.get::<_,i64>(7)?,row.get::<_,Option<i64>>(8)?,row.get::<_,Option<i64>>(9)?))
    }).optional()?.ok_or(Error::NotFound)?;
    let limits:(String,i64,i64,i64)=db.query_row("SELECT registration_scope,node_priority,max_slots,verified_slots FROM execution_nodes WHERE id=?",[id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?;
    let validation = validation_summary(db, id)?;
    Ok(
        json!({"node_id":id,"runner_id":id,"inspector_id":format!("{id}-inspector"),
        "registration_scope":limits.0,"priority":limits.1,"capacity":limits.2,"verified_slots":limits.3,
        "occupied":super::project_execution_nodes::occupied(db,id,crate::unix_seconds()?)?,
        "node_name":nodes.0,"workspace_id":nodes.1,"project_id":nodes.2,
        "capabilities":serde_json::from_str::<Value>(&nodes.4)?,
        "package_sha256":nodes.5,"state":nodes.6,"version":nodes.7,"registered_at":nodes.8,"validation_generation":nodes.9,
        "enabled_at":validation["enabled_at"],"validation":validation,
        "production_claims_enabled":super::enrolled_inspector::production_available(db,id,crate::unix_seconds()?)?}),
    )
}

pub(super) fn audit(
    db: &Connection,
    actor: &str,
    id: &str,
    version: i64,
    action: &str,
    now: i64,
) -> Result<(), Error> {
    db.execute("INSERT INTO workspace_authorization_audit(at,principal_id,channel,workspace_id,project_id,
        object_kind,object_id,object_version,action,outcome,reason)
        SELECT ?4,?1,'workbench',workspace_id,project_id,'execution_node',id,?3,?5,'allowed','scoped node enrollment'
        FROM execution_nodes WHERE id=?2",params![actor,id,version,now,action])?;
    Ok(())
}

fn issue_code(db: &Connection, node: &str, now: i64) -> Result<Value, Error> {
    let code = secret()?;
    let expires = now + 600;
    db.execute("UPDATE execution_node_codes SET canceled_at=?2 WHERE node_id=?1 AND canceled_at IS NULL AND consumed_at IS NULL",params![node,now])?;
    db.execute(
        "INSERT INTO execution_node_codes(code_sha256,node_id,expires_at) VALUES(?1,?2,?3)",
        params![digest(code.as_bytes()), node, expires],
    )?;
    Ok(json!({"node":item(db,node)?,"registration_code":code,"expires_at":expires}))
}

fn mapping(db: &Connection, space: &str, project: &str) -> Result<String, Error> {
    db.query_row("SELECT m.legacy_project_id FROM workspace_legacy_projects m
        JOIN workspace_projects p ON p.workspace_id=m.workspace_id AND p.id=m.delivery_project_id AND p.status='active'
        JOIN workspaces w ON w.id=m.workspace_id AND w.status='active'
        WHERE m.workspace_id=?1 AND m.delivery_project_id=?2",params![space,project],|row|row.get(0))
        .optional()?.ok_or(Error::Conflict("active project execution mapping required"))
}

impl Store {
    pub(crate) fn authorize_execution_node_release(
        &self,
        actor: &AccountIdentity,
        workspace: Option<&str>,
        project: Option<&str>,
    ) -> Result<(), Error> {
        if actor.superadministrator {
            return Ok(());
        }
        let (Some(workspace), Some(project)) = (workspace, project) else {
            return Err(Error::Forbidden(
                "project scope required for execution node download",
            ));
        };
        require_workspace_permission(
            &self.db,
            &actor.principal_id,
            "operations.read",
            workspace,
            Some(project),
            "project",
            project,
        )
    }

    pub(crate) fn execution_nodes(
        &self,
        actor: &AccountIdentity,
        scope: Option<&str>,
        project_filter: Option<&str>,
    ) -> Result<Value, Error> {
        let mut statement=self.db.prepare("SELECT id,workspace_id,project_id FROM execution_nodes WHERE (?1 IS NULL OR workspace_id=?1) AND (?2 IS NULL OR project_id=?2 OR registration_scope='workspace') ORDER BY created_at DESC,id")?;
        let mut cursor = statement.query(params![scope, project_filter])?;
        let mut results = Vec::new();
        while let Some(row) = cursor.next()? {
            let id: String = row.get(0)?;
            let workspace: String = row.get(1)?;
            let project: String = row.get(2)?;
            if actor.superadministrator
                || require_workspace_permission(
                    &self.db,
                    &actor.principal_id,
                    "operations.read",
                    &workspace,
                    Some(&project),
                    "project",
                    &project,
                )
                .is_ok()
            {
                let mut info=item(&self.db,&id)?;
                if actor.superadministrator {info["team"]=team_status(&self.db,&id,crate::unix_seconds()?,true)?;}
                results.push(info);
            }
        }
        Ok(json!({"nodes":results,"can_manage":actor.superadministrator}))
    }

    pub(crate) fn change_execution_node(
        &mut self,
        actor: &AccountIdentity,
        input: NodeChange,
        release_sha256: Option<&str>,
        production_manifest: bool,
        planner_manifest: bool,
        policy: &HumanPolicy,
        now: i64,
    ) -> Result<Value, Error> {
        if !actor.superadministrator {
            return Err(Error::Forbidden(
                "node enrollment requires platform administration",
            ));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let result = match input {
            NodeChange::ComponentAction{node_id,component,operation,expected_generation,request_id}=>{
                if !matches!(component.as_str(),"Runner"|"Inspector") || !matches!(operation.as_str(),"start"|"stop"|"restart"|"recover") || request_id.len()!=36 || !request_id.bytes().all(|b|b.is_ascii_hexdigit()||b==b'-'){return Err(Error::BadRequest("invalid component request"))}
                let cur=manager(&tx,&node_id,now)?;
                let v=&cur[&component];
                if v["request"]==request_id && v["operation"]==operation && v["generation"]==expected_generation+1{return Ok(v.clone())}
                if cur["online"]!=true || v["generation"]!=expected_generation || v["applied"]!=expected_generation{return Err(Error::Conflict("refresh node manager state"))}
                if tx.execute("UPDATE component_control SET generation=generation+1,operation=?3,request=?4 WHERE node=?1 AND component=?2 AND generation=?5 AND EXISTS(SELECT 1 FROM execution_nodes WHERE id=?1 AND state='active')",params![node_id,component,operation,request_id,expected_generation])?!=1{return Err(Error::Conflict("node no longer active"))}
                json!({"generation":expected_generation+1})
            },
            NodeChange::Issue {
                node_name,
                workspace_id,
                project_id,
                registration_scope,priority,capacity,
                roles,
                capabilities,
                package_sha256,
            } => {
                if roles.is_some(){return Err(Error::BadRequest("roles 已废弃，执行机按任务分配工作，请移除该字段"));}
                let capability_set = capabilities
                    .iter()
                    .collect::<std::collections::HashSet<_>>();
                if !valid_text(&node_name, 128)
                    || !valid_digest(&package_sha256)


                    || capabilities.len() != capability_set.len()
                    || !capabilities.iter().any(|c| c == "script")
                    || capabilities
                        .iter()
                        .any(|c| !matches!(c.as_str(), "script" | "browser" | "codex"))
                {
                    return Err(Error::BadRequest(
                        "invalid node roles, capabilities or package",
                    ));
                }
                if release_sha256 != Some(package_sha256.as_str()) {
                    return Err(Error::Conflict(
                        "installation package is not the configured release",
                    ));
                }
                let scope="workspace";
                let priority=priority.unwrap_or(0);
                if registration_scope.as_deref().unwrap_or("workspace")!=scope || !(-1000000..=1000000).contains(&priority)
                    || !(1..=2).contains(&capacity.unwrap_or(1)) || (capacity==Some(2) && !production_manifest) {
                    return Err(Error::BadRequest("invalid scope, priority or unverified concurrent capacity"));
                }
                let legacy = mapping(&tx, &workspace_id, &project_id)?;
                let id = format!("node-{}", secret()?);
                tx.execute("INSERT INTO execution_nodes(id,node_name,workspace_id,project_id,legacy_project_id,roles,capabilities,package_sha256,
                    authorized_by,state,created_at,production_manifest,planner_manifest) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,'awaiting_registration',?10,?11,?12)",
                    params![id,node_name,workspace_id,project_id,legacy,"[]",serde_json::to_string(&capabilities)?,
                        package_sha256,actor.principal_id,now,production_manifest,planner_manifest])?;
                if production_manifest && planner_manifest {
                    tx.execute("INSERT INTO team_auditor_nodes VALUES(?)",[&id])?;
                }
                tx.execute("UPDATE execution_nodes SET registration_scope=?,node_priority=?,verified_slots=?,max_slots=? WHERE id=?",params![scope,priority,capacity.unwrap_or(1),capacity.unwrap_or(1),id])?;
                audit(
                    &tx,
                    &actor.principal_id,
                    &id,
                    1,
                    "execution_node.authorize",
                    now,
                )?;
                issue_code(&tx, &id, now)?
            }
            NodeChange::Reissue {
                node_id,
                expected_version,
            } => {
                let changed=tx.execute("UPDATE execution_nodes SET version=version+1 WHERE id=?1 AND version=?2 AND state='awaiting_registration'",
                    params![node_id,expected_version])?;
                if changed != 1 {
                    return Err(Error::Conflict("registration state or version changed"));
                }
                audit(
                    &tx,
                    &actor.principal_id,
                    &node_id,
                    expected_version + 1,
                    "execution_node.reissue",
                    now,
                )?;
                issue_code(&tx, &node_id, now)?
            }
            NodeChange::Revoke {
                node_id,
                expected_version,
            } => {
                let changed=tx.execute("UPDATE execution_nodes SET version=version+1,state='revoked',enabled_at=NULL WHERE id=?1 AND version=?2 AND state<>'revoked'",
                    params![node_id,expected_version])?;
                if changed != 1 {
                    return Err(Error::Conflict("node state or version changed"));
                }
                super::enrolled_inspector::hold_enrolled_attempts(&tx, &node_id, now)?;
                tx.execute("UPDATE execution_node_credentials SET revoked_at=?2 WHERE node_id=?1 AND revoked_at IS NULL",params![node_id,now])?;
                tx.execute("UPDATE execution_node_codes SET canceled_at=?2 WHERE node_id=?1 AND canceled_at IS NULL",params![node_id,now])?;
                tx.execute("UPDATE execution_node_validation SET finished_at=?2,outcome='revoked' WHERE node_id=?1 AND finished_at IS NULL",params![node_id,now])?;
                audit(
                    &tx,
                    &actor.principal_id,
                    &node_id,
                    expected_version + 1,
                    "execution_node.revoke",
                    now,
                )?;
                item(&tx, &node_id)?
            }
            NodeChange::RevokeComponent {
                node_id,
                expected_version,
                component,
            } => {
                require_component_change(&tx, &node_id, expected_version)?;
                super::enrolled_inspector::hold_enrolled_attempts(&tx, &node_id, now)?;
                let changed = tx.execute(
                    "UPDATE execution_node_credentials SET revoked_at=?3
                    WHERE node_id=?1 AND component=?2 AND revoked_at IS NULL",
                    params![node_id, component.as_str(), now],
                )?;
                if changed != 1 {
                    return Err(Error::Conflict("component credential is not current"));
                }
                tx.execute("UPDATE execution_node_validation SET finished_at=?2,outcome='credential_revoked'
                    WHERE node_id=?1 AND finished_at IS NULL",params![node_id,now])?;
                audit(
                    &tx,
                    &actor.principal_id,
                    &node_id,
                    expected_version + 1,
                    component.revocation_action(),
                    now,
                )?;
                item(&tx, &node_id)?
            }
            NodeChange::RotateComponent {
                node_id,
                expected_version,
                component,
                replacement_sha256,
            } => {
                new_token(&tx, &replacement_sha256, policy)?;
                require_component_change(&tx, &node_id, expected_version)?;
                super::enrolled_inspector::hold_enrolled_attempts(&tx, &node_id, now)?;
                let exists:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM execution_node_credentials WHERE node_id=?1 AND component=?2)",
                    params![node_id,component.as_str()],|r|r.get(0))?;
                if !exists {
                    return Err(Error::Conflict("component was not registered"));
                }
                tx.execute(
                    "UPDATE execution_node_credentials SET revoked_at=?3
                    WHERE node_id=?1 AND component=?2 AND revoked_at IS NULL",
                    params![node_id, component.as_str(), now],
                )?;
                tx.execute(
                    "INSERT INTO execution_node_credentials VALUES(?1,?2,?3,?4,NULL)",
                    params![replacement_sha256, node_id, component.as_str(), now],
                )?;
                tx.execute("UPDATE execution_node_validation SET finished_at=?2,outcome='credential_rotated'
                    WHERE node_id=?1 AND finished_at IS NULL",params![node_id,now])?;
                audit(
                    &tx,
                    &actor.principal_id,
                    &node_id,
                    expected_version + 1,
                    component.rotation_action(),
                    now,
                )?;
                item(&tx, &node_id)?
            }
            NodeChange::StartValidation {
                node_id,
                expected_version,
            } => {
                let current = item(&tx, &node_id)?;
                if current["version"] != expected_version
                    || !matches!(
                        current["state"].as_str(),
                        Some("pending_validation" | "validating")
                    )
                {
                    return Err(Error::Conflict("node state or version changed"));
                }
                let components: i64 = tx.query_row(
                    "SELECT count(*) FROM execution_node_credentials
                    WHERE node_id=?1 AND revoked_at IS NULL",
                    [&node_id],
                    |r| r.get(0),
                )?;
                if components != 2 {
                    return Err(Error::Conflict("both component credentials are required"));
                }
                let pending:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM execution_node_validation WHERE node_id=?1 AND finished_at IS NULL AND expires_at>?2)",
                    params![node_id,now],|row|row.get(0))?;
                if pending {
                    return Err(Error::Conflict("validation already running"));
                }
                tx.execute("UPDATE execution_node_validation SET finished_at=?2,outcome='expired' WHERE node_id=?1 AND finished_at IS NULL",params![node_id,now])?;
                tx.execute("INSERT INTO execution_node_validation(node_id,generation,challenge,expires_at,started_at)
                    SELECT ?1,COALESCE(max(generation),0)+1,?2,?3,?4 FROM execution_node_validation WHERE node_id=?1",
                    params![node_id,secret()?,now+300,now])?;
                tx.execute(
                    "UPDATE execution_nodes SET state='validating',version=version+1 WHERE id=?1",
                    [&node_id],
                )?;
                audit(
                    &tx,
                    &actor.principal_id,
                    &node_id,
                    expected_version + 1,
                    "execution_node.validate",
                    now,
                )?;
                item(&tx, &node_id)?
            }
        };
        tx.commit()?;
        Ok(result)
    }

    pub(crate) fn exchange_execution_node(
        &mut self,
        policy: &HumanPolicy,
        input: Exchange,
        now: i64,
    ) -> Result<Value, Error> {
        let Exchange {
            code,
            installation_id,
            runner_sha256,
            inspector_sha256,
            package_sha256,
        } = input;
        if code.len() != 48
            || !code.bytes().all(|b| b.is_ascii_hexdigit())
            || !valid_digest(&installation_id)
            || !valid_digest(&runner_sha256)
            || !valid_digest(&inspector_sha256)
            || !valid_digest(&package_sha256)
            || runner_sha256 == inspector_sha256
        {
            return Err(Error::BadRequest("invalid registration exchange"));
        }
        let code_digest = digest(code.as_bytes());
        let request_digest = digest(&serde_json::to_vec(&(
            &installation_id,
            &runner_sha256,
            &inspector_sha256,
            &package_sha256,
        ))?);
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (node,expires,canceled,consumed,prior_digest,receipt):(String,i64,Option<i64>,Option<i64>,Option<String>,Option<String>)=tx.query_row(
            "SELECT node_id,expires_at,canceled_at,consumed_at,exchange_digest,exchange_receipt FROM execution_node_codes WHERE code_sha256=?1",
            [&code_digest],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?))).optional()?.ok_or(Error::Unauthorized)?;
        if canceled.is_some() || expires <= now {
            return Err(Error::Conflict("registration code expired or canceled"));
        }
        if consumed.is_some() {
            if prior_digest.as_deref() == Some(&request_digest) {
                let receipt = receipt.ok_or(Error::Conflict("registration receipt unavailable"))?;
                return Ok(serde_json::from_str(&receipt)?);
            }
            return Err(Error::Conflict(
                "registration code already used by another installation",
            ));
        }
        let current = item(&tx, &node)?;
        if current["state"] != "awaiting_registration"
            || current["package_sha256"] != package_sha256
        {
            return Err(Error::Conflict(
                "installation package or node state changed",
            ));
        }
        let scope: (String, String, String) = tx.query_row(
            "SELECT workspace_id,project_id,legacy_project_id FROM execution_nodes WHERE id=?1",
            [&node],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        if mapping(&tx, &scope.0, &scope.1)? != scope.2 {
            return Err(Error::Conflict("node execution mapping changed"));
        }
        let already_bound: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM execution_node_installations WHERE installation_id=?1)",
            [&installation_id],
            |r| r.get(0),
        )?;
        if already_bound {
            return Err(Error::Conflict("installation is already bound"));
        }
        for sum in [&runner_sha256, &inspector_sha256] {
            new_token(&tx, sum, policy)?;
            let occupied: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM execution_node_credentials WHERE token_sha256=?1)",
                [sum],
                |r| r.get(0),
            )?;
            if occupied {
                return Err(Error::Conflict("component credential already bound"));
            }
        }
        tx.execute(
            "INSERT INTO execution_node_installations VALUES(?1,?2,?3)",
            params![node, installation_id, now],
        )?;
        for (sum, role) in [(&runner_sha256, "runner"), (&inspector_sha256, "inspector")] {
            tx.execute(
                "INSERT INTO execution_node_credentials VALUES(?1,?2,?3,?4,NULL)",
                params![sum, node, role, now],
            )?;
        }
        tx.execute(
            "UPDATE execution_nodes SET state='pending_validation',version=version+1 WHERE id=?1",
            [&node],
        )?;
        let result = item(&tx, &node)?;
        tx.execute("UPDATE execution_node_codes SET consumed_at=?2,exchange_digest=?3,exchange_receipt=?4 WHERE code_sha256=?1",
            params![code_digest,now,request_digest,serde_json::to_string(&result)?])?;
        tx.commit()?;
        Ok(result)
    }
}

fn require_component_change(db: &Connection, node: &str, expected: i64) -> Result<(), Error> {
    let changed = db.execute(
        "UPDATE execution_nodes SET version=version+1,state='pending_validation',enabled_at=NULL
      WHERE id=?1 AND version=?2 AND state IN ('pending_validation','validating','active')",
        params![node, expected],
    )?;
    if changed != 1 {
        return Err(Error::Conflict("node state or version changed"));
    }
    Ok(())
}

impl Store {
 pub(crate) fn supervise_node(&mut self,token:&str,input:Value,now:i64)->Result<Value,Error>{
    let b=self.enrolled_runner_binding(&digest(token.as_bytes()))?;
    let id=b.runner_id();
    let tx=self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let package=input["package"].as_str().unwrap_or("");
    if !tx.query_row("SELECT EXISTS(SELECT 1 FROM execution_nodes WHERE id=? AND state='active' AND package_sha256=?)",params![id,package],|r|r.get::<_,bool>(0))?{return Err(Error::Forbidden("node identity changed"))}
    tx.execute_batch("CREATE TABLE IF NOT EXISTS component_control(node TEXT, component TEXT, generation INTEGER DEFAULT 0, applied INTEGER DEFAULT 0, operation TEXT DEFAULT 'stop', request TEXT DEFAULT '', actual TEXT, seen INTEGER, PRIMARY KEY(node,component))")?;
    for k in ["Runner","Inspector"]{
        let actual=input[k]["actual"].as_str().unwrap_or("");
        if !matches!(actual,"running"|"stopped"|"backoff"|"draining"|"manual"|"failed"){return Err(Error::BadRequest("invalid component state"))}
        tx.execute("INSERT INTO component_control(node,component,actual,seen) VALUES(?1,?2,?3,?4)
            ON CONFLICT(node,component) DO UPDATE SET actual=?3,seen=?4,
            operation=CASE WHEN seen<?4-30 AND applied<generation THEN 'cancelled' ELSE operation END,
            applied=CASE WHEN seen<?4-30 OR ?5=generation THEN generation ELSE applied END",params![id,k,actual,now,input[k]["applied"].as_i64()])?;
    }
    let mut state=manager(&tx,id,now)?;
    state["occupied"]=json!(super::project_execution_nodes::occupied(&tx,id,now)?);
    tx.commit()?;Ok(state)
 }
 pub(crate) fn startup_preview(&self,token:&str,now:i64)->Result<Value,Error>{
    let binding=self.enrolled_runner_binding(&digest(token.as_bytes()))?;
    team_status(&self.db,binding.runner_id(),now,false)
 }
}
fn manager(db:&Connection,node:&str,now:i64)->Result<Value,Error>{
    let mut output=json!({"online":false});
    if db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='component_control')",[],|r|r.get::<_,bool>(0))?{
        let mut s=db.prepare("SELECT component,generation,applied,operation,actual,seen,request FROM component_control WHERE node=?")?;
        let mut rows=s.query([node])?;
        while let Some(r)=rows.next()?{
            output["online"]=json!(r.get::<_,i64>(5)?>=now-15);
            output[r.get::<_,String>(0)?]=json!({"generation":r.get::<_,i64>(1)?,"applied":r.get::<_,i64>(2)?,"operation":r.get::<_,String>(3)?,"actual":r.get::<_,String>(4)?,"request":r.get::<_,String>(6)?});
        }
    }
    Ok(output)
}
fn team_status(db:&Connection,node:&str,now:i64,detail:bool)->Result<Value,Error>{
    let owners=db.prepare("SELECT task_id FROM team_owners WHERE runner_id=? ORDER BY task_id")?
       .query_map([node],|r|r.get::<_,i64>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
    let ready=super::enrolled_inspector::production_available(db,node,now)?;
    let used=super::project_execution_nodes::occupied(db,node,now)?;
    let (planner,worker,slots,inspect_at,plan_at,poll_at):(bool,bool,i64,Option<i64>,Option<i64>,Option<i64>)=
        db.query_row("SELECT planner_manifest,
          production_manifest,
          min(max_slots,verified_slots),(SELECT seen_at FROM execution_node_inspector_readiness WHERE node_id=n.id),
          (SELECT heartbeat_at FROM master_planning_nodes WHERE runner_id=n.id),
          (SELECT seen_at FROM project_execution_node_polls WHERE node_id=n.id) FROM execution_nodes n WHERE id=?",
          [node],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?)))?;
    let mut resume=0;
    let mut fresh=0;
    if planner {
        let mut query=db.prepare("SELECT w.id,t.id,w.manifest FROM master_planning_work w JOIN tasks t ON t.id=w.task_id
          JOIN enrolled_project_scopes p ON p.node_id=?1 AND p.workspace_id=json_extract(w.manifest,'$.workspace_id')
          AND p.project_id=json_extract(w.manifest,'$.project_id')
          WHERE w.state='ready' AND t.status='received' AND NOT EXISTS(SELECT 1 FROM task_lifecycle_holds WHERE task_id=t.id)
          AND NOT EXISTS(SELECT 1 FROM master_planning_results WHERE work_id=w.id)
          AND NOT EXISTS(SELECT 1 FROM master_planning_unreconciled_leases l JOIN master_planning_work z ON z.id=l.work_id
              WHERE z.task_id=t.id AND (l.loaded_at IS NOT NULL OR l.expires_at>?2))")?;
        let mut rows=query.query(params![node,now])?;
        while let Some(r)=rows.next()?{
            let m:Value=serde_json::from_str(&r.get::<_,String>(2)?)?;
            if super::master_scheduler::eligible(db,r.get(0)?,&m,now)?.iter().any(|v|v.0==node)
                && super::project_execution_nodes::rank_planner(db,m["workspace_id"].as_str().unwrap_or(""),
                   m["project_id"].as_str().unwrap_or(""),node,true,now)?.is_some(){
                if owners.contains(&r.get(1)?){resume+=1}else{fresh+=1}
            }
        }
    }
    let mut result=json!({"at":now,"inspector_ready":ready,"inspector_at":inspect_at,"planner_at":plan_at,"worker_at":poll_at,
         "responsibilities":owners.len(),"resume":resume,"new_limit":if owners.is_empty() && fresh>0{1}else{0},
         "worker_free":if worker && ready{(slots-used).max(0)}else{0},"available":(slots-used).max(0),
         "planner":planner,"worker":worker});
    let (pending,audit):(i64,i64)=db.query_row("SELECT count(*) FILTER(WHERE t.role_id='test-worker'),count(*) FILTER(WHERE t.role_id='test-auditor')
      FROM tasks t JOIN task_scopes s ON s.task_id=t.id JOIN enrolled_project_scopes p
       ON p.workspace_id=s.workspace_id AND p.project_id=s.delivery_project_id AND p.legacy_project_id=t.project_id
      WHERE p.node_id=?1 AND t.status='ready' AND NOT EXISTS(SELECT 1 FROM task_lifecycle_holds h WHERE h.task_id=t.id)
       AND EXISTS(SELECT 1 FROM team_assignments a WHERE a.runner_id=?1 AND
        (a.task_id=t.id OR EXISTS(SELECT 1 FROM reviews r WHERE r.source_task_id=a.task_id AND (r.auditor_task_id=t.id OR r.rework_task_id=t.id))))",
       [node],|r|Ok((r.get(0)?,r.get(1)?)))?;
    result["team_workers"]=json!(pending);
    result["team_audits"]=json!(audit);
    result["auditor"]=json!(db.query_row("SELECT EXISTS(SELECT 1 FROM team_auditor_nodes WHERE node_id=?)",[node],|r|r.get::<_,bool>(0))?);
    if detail {
        result["manager"]=manager(db,node,now)?;
        result["owners"]=json!(owners);
        result["tasks"]=json!(db.prepare("SELECT t.id,u.public_id,t.objective,s.delivery_project_id,
           (SELECT parent_task_id FROM task_lifecycle_exclusive_children WHERE child_task_id=t.id)
           FROM tasks t JOIN task_scopes s ON s.task_id=t.id JOIN master_public_ids u ON u.kind='task' AND u.local_id=t.id
           WHERE t.id IN (SELECT task_id FROM attempts WHERE runner_id=?1 UNION SELECT w.task_id FROM master_planning_work w
            JOIN master_planning_leases l ON l.work_id=w.id WHERE l.runner_id=?1)")?
           .query_map([node],|r|Ok(json!({"id":r.get::<_,i64>(0)?,"uuid":r.get::<_,String>(1)?,"name":r.get::<_,String>(2)?,
            "project":r.get::<_,Option<String>>(3)?,"parent":r.get::<_,Option<i64>>(4)?})))?.collect::<rusqlite::Result<Vec<_>>>()?);
        result["leases"]=json!(db.prepare("SELECT w.task_id,l.work_id,l.generation,l.acquired_at,r.submitted_at,x.observed_at,
           u.work_id IS NOT NULL AND (l.loaded_at IS NOT NULL OR l.expires_at>?2),
           (SELECT count(*) FROM master_case_activity_workers a WHERE a.work_id=w.id),l.accepted_at,l.expires_at
           FROM master_planning_leases l JOIN master_planning_work w ON w.id=l.work_id
           LEFT JOIN master_planning_results r USING(work_id,generation)
           LEFT JOIN team_normal_exits x USING(work_id,generation)
           LEFT JOIN master_planning_unreconciled_leases u USING(work_id,generation)
           WHERE l.runner_id=?1 ORDER BY l.acquired_at DESC")?
           .query_map(params![node,now],|r|Ok(json!({"task":r.get::<_,i64>(0)?,"work":r.get::<_,i64>(1)?,
             "generation":r.get::<_,i64>(2)?,"start":r.get::<_,i64>(3)?,"result":r.get::<_,Option<i64>>(4)?,
             "exit":r.get::<_,Option<i64>>(5)?,"held":r.get::<_,bool>(6)?,"issued":r.get::<_,i64>(7)?,"accepted":r.get::<_,Option<i64>>(8)?,"expires_at":r.get::<_,i64>(9)?})))?
           .collect::<rusqlite::Result<Vec<_>>>()?);
        result["attempts"]=json!(db.prepare("SELECT task_id,id,generation,role_id,status,outcome FROM attempts WHERE runner_id=? ORDER BY id DESC")?
           .query_map([node],|r|Ok(json!({"task":r.get::<_,i64>(0)?,"id":r.get::<_,i64>(1)?,"generation":r.get::<_,i64>(2)?,
             "role":r.get::<_,String>(3)?,"state":r.get::<_,String>(4)?,"outcome":r.get::<_,Option<String>>(5)?})))?
           .collect::<rusqlite::Result<Vec<_>>>()?);
    }
    Ok(result)
}
