use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    Store, valid_text,
    workbench_accounts::AccountIdentity,
    workspace_auth::{require_workspace_permission, task_business_version},
    workspace_memberships::is_authoritative,
    workspace_scope::task_scope,
};
use crate::model::Error;

const DENIED: Error = Error::Forbidden("当前对象没有有效的专项签发授权");
const STALE: Error = Error::Conflict("对象版本已变化，请刷新后重新办理");

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct IssueDuty {
    authority_id: i64,
    reason: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RevokeDuty {
    duty_id: i64,
    reason: String,
}
#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum TaskContent {
    Edit {
        scope_version: i64,
        business_version: i64,
        objective: String,
    },
    Case {
        scope_version: i64,
        business_version: i64,
        id: Option<i64>,
        version: Option<i64>,
        title: String,
        description: String,
        expected: String,
    },
}
#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ManualArtifact {
    request_key: String,
    scope_version: i64,
    business_version: i64,
    control_version: i64,
    attempt_id: i64,
    generation: i64,
    title: String,
    result: String,
}

fn controlled_manual_attempt(
    db: &Connection, principal: &str, task: i64, scope: &super::workspace_scope::WorkspaceScope,
) -> Result<Option<(i64,i64,i64)>, Error> {
    let control = super::work_control::snapshot(db,task)?;
    if control.state!="manual" || !control.recovery_blockers.is_empty()
       || control.decided_by.as_deref()!=Some(principal)
    { return Ok(None); }
    let Some(attempt)=control.attempt.filter(|attempt| attempt.status=="stopped") else { return Ok(None); };
    let matches_decision: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM task_control_decisions
          WHERE task_id=?1 AND version=?2 AND attempt_id=?3 AND generation=?4 AND desired='manual' AND actor_id=?5)",
        params![task,control.version,attempt.attempt_id,attempt.generation,principal], |r| r.get(0),
    )?;
    if !matches_decision { return Ok(None); }
    let frozen=super::workspace_direct::evidence_scope(db,task,attempt.attempt_id)?;
    if &frozen!=scope { return Ok(None); }
    Ok(Some((attempt.attempt_id,attempt.generation,control.version)))
}

fn active(db: &Connection) -> Result<(), Error> {
    if !is_authoritative(db)? {
        return Err(Error::Conflict("成员授权尚未启用"));
    }
    Ok(())
}

pub(super) fn require_evidence_duty(
    db: &Connection,
    principal: &str,
    task: i64,
    attempt: i64,
    digest: &str,
    now: i64,
) -> Result<(), Error> {
    if super::workbench_accounts::browser_system_authority(principal) { return Ok(()); }
    if !is_authoritative(db)? {
        return Ok(());
    }
    let person: bool = db
        .query_row(
            "SELECT kind='person' FROM workspace_principals WHERE id=?1",
            [principal],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(false);
    if !person {
        return Ok(());
    }
    let found:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM workspace_specialist_duties d
       JOIN workspace_memberships m ON m.id=d.membership_id AND m.removed_at IS NULL
       JOIN workspace_live_duty_authorities a ON a.id=d.authority_id AND a.revoked_at IS NULL AND a.delegation_allowed=1
       JOIN task_scopes s ON s.task_id=d.task_id AND s.workspace_id=m.workspace_id AND s.scope_version=d.scope_version
       WHERE m.principal_id=?1 AND d.task_id=?2 AND a.evidence_attempt_id=?3 AND a.evidence_digest=?4
         AND d.action='task.evidence.read' AND d.revoked_at IS NULL AND d.expires_at>?5 AND a.not_after>?5
         AND a.business_version=(SELECT coalesce(max(id),0) FROM events WHERE task_id=d.task_id))",
       params![principal,task,attempt,digest,now],|r|r.get(0))?;
    if found { Ok(()) } else { Err(DENIED) }
}

impl Store {
    pub(crate) fn workspace_read_mcp_evidence(
        &self,
        principal: &str,
        task: i64,
        attempt: i64,
        digest: &str,
        now: i64,
    ) -> Result<Vec<u8>, Error> {
        require_evidence_duty(&self.db, principal, task, attempt, digest, now)?;
        self.workspace_scoped_evidence(task, attempt, digest)
    }
    pub(crate) fn evidence_duty_options(
        &self,
        actor: &AccountIdentity,
        task: i64,
        now: i64,
    ) -> Result<Value, Error> {
        let scope = task_scope(&self.db, task)?.ok_or(Error::NotFound)?;
        require_workspace_permission(
            &self.db,
            &actor.principal_id,
            "task.read",
            &scope.workspace_id,
            scope.delivery_project_id.as_deref(),
            "task",
            &task.to_string(),
        )?;
        let mut stmt=self.db.prepare("SELECT a.id,w.display_name,a.evidence_attempt_id,a.evidence_digest,a.not_after,a.issued_duty_id
         FROM workspace_live_duty_authorities a JOIN workspace_memberships m ON m.id=a.grantee_membership_id AND m.removed_at IS NULL
         JOIN workbench_accounts w ON w.principal_id=m.principal_id AND w.active=1 AND w.password_hash IS NOT NULL
         WHERE a.issuer_id=?1 AND a.object_kind='task' AND a.object_id=?2 AND a.workspace_id=?3
          AND a.scope_version=?4 AND a.business_version=?5 AND a.action='task.evidence.read'
          AND a.revoked_at IS NULL AND a.not_after>?6 AND a.delegation_allowed=1 ORDER BY a.id")?;
        let rows = stmt.query_map(
            params![
                actor.principal_id,
                task,
                scope.workspace_id,
                scope.scope_version,
                task_business_version(&self.db, task)?,
                now
            ],
            |r| {
                Ok(
                    json!({"authority_id":r.get::<_,i64>(0)?,"member":r.get::<_,String>(1)?,
             "attempt":r.get::<_,i64>(2)?,"digest":r.get::<_,String>(3)?,
             "expires_at":r.get::<_,i64>(4)?,"duty_id":r.get::<_,Option<i64>>(5)?}),
                )
            },
        )?;
        Ok(json!(rows.collect::<Result<Vec<_>, _>>()?))
    }
    pub(crate) fn issue_evidence_duty(
        &mut self,
        actor: &AccountIdentity,
        task: i64,
        input: IssueDuty,
        now: i64,
    ) -> Result<Value, Error> {
        if !valid_text(&input.reason, 500) {
            return Err(Error::BadRequest("请填写签发依据"));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        active(&tx)?;
        let scope = task_scope(&tx, task)?.ok_or(Error::NotFound)?;
        let business = task_business_version(&tx, task)?;
        let authority=tx.query_row("SELECT a.grantee_membership_id,m.principal_id,a.not_after,a.basis_reference,a.issued_duty_id
           FROM workspace_live_duty_authorities a
           JOIN workspace_memberships m ON m.id=a.grantee_membership_id AND m.removed_at IS NULL
           JOIN workbench_accounts w ON w.principal_id=m.principal_id AND w.active=1 AND w.password_hash IS NOT NULL
           JOIN workspace_principals p ON p.id=m.principal_id AND p.active=1 AND p.kind='person'
           JOIN attempts t ON t.id=a.evidence_attempt_id AND t.task_id=a.object_id
           JOIN evidence_uploads e ON e.attempt_id=t.id AND e.digest=a.evidence_digest
           WHERE a.id=?1 AND a.issuer_id=?2 AND a.workspace_id=?3 AND m.workspace_id=a.workspace_id
             AND a.object_kind='task' AND a.object_id=?4 AND a.action='task.evidence.read'
             AND a.scope_version=?5 AND a.business_version=?6 AND a.revoked_at IS NULL AND a.not_after>?7
             AND a.delegation_allowed=1 AND m.base_role IN ('reader','editor')",
           params![input.authority_id,actor.principal_id,scope.workspace_id,task,scope.scope_version,business,now],
           |r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?,r.get::<_,i64>(2)?,r.get::<_,String>(3)?,r.get::<_,Option<i64>>(4)?))).optional()?.ok_or(DENIED)?;
        let (membership, grantee, expires, basis, issued) = authority;
        if grantee == actor.principal_id {
            return Err(DENIED);
        }
        let project = scope.delivery_project_id.as_deref();
        let object = task.to_string();
        for person in [&actor.principal_id, &grantee] {
            require_workspace_permission(
                &tx,
                person,
                "task.read",
                &scope.workspace_id,
                project,
                "task",
                &object,
            )?;
        }
        if let Some(id) = issued {
            let active:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM workspace_specialist_duties WHERE id=?1 AND revoked_at IS NULL)",[id],|r|r.get(0))?;
            if active {
                return Ok(json!({"duty_id":id,"expires_at":expires}));
            }
            return Err(DENIED);
        }
        tx.execute("INSERT INTO workspace_specialist_duties(membership_id,task_id,scope_version,action,basis,appointed_at,expires_at,authority_id)
           VALUES(?1,?2,?3,'task.evidence.read',?4,?5,?6,?7)",params![membership,task,scope.scope_version,basis,now,expires,input.authority_id])?;
        let id = tx.last_insert_rowid();
        tx.execute(
            "UPDATE workspace_duty_authorities SET issued_duty_id=?2 WHERE id=?1",
            params![input.authority_id, id],
        )?;
        tx.execute("INSERT INTO workspace_duty_events(duty_id,authority_id,actor_id,action,reason,occurred_at)
           VALUES(?1,?2,?3,'issue',?4,?5)",params![id,input.authority_id,actor.principal_id,input.reason,now])?;
        tx.commit()?;
        Ok(json!({"duty_id":id,"expires_at":expires}))
    }
    pub(crate) fn revoke_evidence_duty(
        &mut self,
        actor: &AccountIdentity,
        task: i64,
        input: RevokeDuty,
        now: i64,
    ) -> Result<Value, Error> {
        if !valid_text(&input.reason, 500) {
            return Err(Error::BadRequest("请填写撤销原因"));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        active(&tx)?;
        let (authority, revoked): (i64, Option<i64>) = tx
            .query_row(
                "SELECT a.id,d.revoked_at FROM workspace_specialist_duties d
           JOIN workspace_duty_authorities a ON a.id=d.authority_id
           WHERE d.id=?1 AND d.task_id=?2 AND a.issuer_id=?3",
                params![input.duty_id, task, actor.principal_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .ok_or(DENIED)?;
        if revoked.is_none() {
            tx.execute(
                "UPDATE workspace_specialist_duties SET revoked_at=?2 WHERE id=?1",
                params![input.duty_id, now],
            )?;
            tx.execute(
                "UPDATE workspace_duty_authorities SET revoked_at=?2 WHERE id=?1",
                params![authority, now],
            )?;
            super::workspace_delegation::note_role_losses(&tx, now)?;
            tx.execute("INSERT INTO workspace_duty_events(duty_id,authority_id,actor_id,action,reason,occurred_at)
              VALUES(?1,?2,?3,'revoke',?4,?5)",params![input.duty_id,authority,actor.principal_id,input.reason,now])?;
        }
        tx.commit()?;
        Ok(json!({"revoked":true,"duty_id":input.duty_id}))
    }
    pub(crate) fn workspace_manual_artifacts(
        &self, actor: &AccountIdentity, task: i64,
    ) -> Result<Value, Error> {
        let scope=task_scope(&self.db,task)?.ok_or(Error::NotFound)?;
        let object=task.to_string();
        let project=scope.delivery_project_id.as_deref();
        require_workspace_permission(&self.db,&actor.principal_id,"task.read",&scope.workspace_id,project,"task",&object)?;
        let mut stmt=self.db.prepare(
            "SELECT id,attempt_id,generation,submitter_id,digest,title,result,submitted_at
             FROM workspace_manual_artifacts WHERE task_id=?1 AND scope_version=?2 ORDER BY id",
        )?;
        let records=stmt.query_map(params![task,scope.scope_version],|r| Ok(json!({
            "id":r.get::<_,i64>(0)?,"attempt_id":r.get::<_,i64>(1)?,"generation":r.get::<_,i64>(2)?,
            "submitter":r.get::<_,String>(3)?,"digest":r.get::<_,String>(4)?,"title":r.get::<_,String>(5)?,
            "result":r.get::<_,String>(6)?,"submitted_at":r.get::<_,i64>(7)?,
        })))?.collect::<Result<Vec<_>,_>>()?;
        let can_submit=is_authoritative(&self.db)? && require_workspace_permission(
            &self.db,&actor.principal_id,"workspace.execution.submit",&scope.workspace_id,project,"task",&object,
        ).is_ok();
        let submission=if can_submit {
            controlled_manual_attempt(&self.db,&actor.principal_id,task,&scope)?
                .map(|(attempt,generation,version)| json!({"attempt_id":attempt,"generation":generation,
                    "control_version":version,"scope_version":scope.scope_version}))
        } else { None };
        Ok(json!({"records":records,"submission":submission,"business_version":task_business_version(&self.db,task)?}))
    }

    pub(crate) fn submit_workspace_manual_artifact(
        &mut self, actor: &AccountIdentity, task: i64, input: ManualArtifact, now: i64,
    ) -> Result<Value, Error> {
        if !super::valid_workspace_id(&input.request_key) || !valid_text(&input.title,256)
            || !valid_text(&input.result,16384)
        { return Err(Error::BadRequest("请填写产物标题和人工执行记录")); }
        let tx=self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        active(&tx)?;
        let scope=task_scope(&tx,task)?.ok_or(Error::NotFound)?;
        require_workspace_permission(&tx,&actor.principal_id,"workspace.execution.submit",&scope.workspace_id,
            scope.delivery_project_id.as_deref(),"task",&task.to_string())?;
        let content_digest=crate::evidence::digest(&serde_json::to_vec(&input)?);
        let prior=tx.query_row(
            "SELECT id,digest FROM workspace_manual_artifacts WHERE task_id=?1 AND submitter_id=?2 AND request_key=?3",
            params![task,actor.principal_id,input.request_key],
            |r| Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?)),
        ).optional()?;
        if scope.scope_version!=input.scope_version { return Err(STALE); }
        if let Some((id,digest))=prior {
            if digest!=content_digest { return Err(STALE); }
            return Ok(json!({"id":id,"digest":digest}));
        }
        if task_business_version(&tx,task)?!=input.business_version { return Err(STALE); }
        let current=controlled_manual_attempt(&tx,&actor.principal_id,task,&scope)?;
        if current!=Some((input.attempt_id,input.generation,input.control_version)) {
            return Err(Error::Forbidden("仅当前人工接管负责人可以提交该代次的执行产物"));
        }
        tx.execute(
            "INSERT INTO workspace_manual_artifacts(task_id,attempt_id,generation,scope_version,control_version,
                 base_business_version,submitter_id,request_key,digest,title,result,submitted_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
            params![task,input.attempt_id,input.generation,input.scope_version,input.control_version,input.business_version,
                actor.principal_id,input.request_key,content_digest,input.title,input.result,now],
        )?;
        let id=tx.last_insert_rowid();
        super::event(&tx,task,Some(input.attempt_id),"manual_execution_artifact_submitted",now)?;
        crate::human_api::HumanActor::workspace(&actor.principal_id,"operator",scope.scope_version)
            .record(&tx,task,"manual_execution_artifact_submitted",now)?;
        tx.commit()?;
        Ok(json!({"id":id,"digest":content_digest}))
    }

    pub(crate) fn workspace_task_content(
        &self,
        actor: &AccountIdentity,
        task: i64,
    ) -> Result<Value, Error> {
        let scope = task_scope(&self.db, task)?.ok_or(Error::NotFound)?;
        require_workspace_permission(
            &self.db,
            &actor.principal_id,
            "task.read",
            &scope.workspace_id,
            scope.delivery_project_id.as_deref(),
            "task",
            &task.to_string(),
        )?;
        let mut cases = Vec::new();
        if require_workspace_permission(
            &self.db,
            &actor.principal_id,
            "workspace.case.read",
            &scope.workspace_id,
            scope.delivery_project_id.as_deref(),
            "task",
            &task.to_string(),
        )
        .is_ok()
        {
            let mut stmt = self.db.prepare(
                "SELECT id,title,description,expected,version FROM workspace_test_cases
              WHERE task_id=?1 AND workspace_id=?2 AND scope_version=?3 ORDER BY id",
            )?;
            for row in stmt.query_map(params![task,scope.workspace_id,scope.scope_version],|r|Ok(json!({"id":r.get::<_,i64>(0)?,
                "title":r.get::<_,String>(1)?,"description":r.get::<_,String>(2)?,"expected":r.get::<_,String>(3)?,"version":r.get::<_,i64>(4)?})))?{
                cases.push(row?);
            }
        }
        let can = |action| {
            require_workspace_permission(
                &self.db,
                &actor.principal_id,
                action,
                &scope.workspace_id,
                scope.delivery_project_id.as_deref(),
                "task",
                &task.to_string(),
            )
            .is_ok()
        };
        Ok(
            json!({"scope_version":scope.scope_version,"business_version":task_business_version(&self.db,task)?,
           "cases":cases,"can_edit":can("workspace.task.edit"),"can_write_cases":can("workspace.case.write")}),
        )
    }
    pub(crate) fn change_workspace_task_content(
        &mut self,
        actor: &AccountIdentity,
        task: i64,
        change: TaskContent,
        now: i64,
    ) -> Result<Value, Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        active(&tx)?;
        let scope = task_scope(&tx, task)?.ok_or(Error::NotFound)?;
        let business = task_business_version(&tx, task)?;
        let (scope_version, business_version, action) = match &change {
            TaskContent::Edit {
                scope_version,
                business_version,
                ..
            } => (*scope_version, *business_version, "workspace.task.edit"),
            TaskContent::Case {
                scope_version,
                business_version,
                ..
            } => (*scope_version, *business_version, "workspace.case.write"),
        };
        require_workspace_permission(
            &tx,
            &actor.principal_id,
            action,
            &scope.workspace_id,
            scope.delivery_project_id.as_deref(),
            "task",
            &task.to_string(),
        )?;
        if scope.scope_version != scope_version || business != business_version {
            return Err(STALE);
        }
        let mutable: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM tasks t WHERE t.id=?1 AND t.status='received'
             AND NOT EXISTS(SELECT 1 FROM attempts a WHERE a.task_id=t.id)
             AND NOT EXISTS(SELECT 1 FROM leader_plans p WHERE p.task_id=t.id))",
            [task],
            |r| r.get(0),
        )?;
        if !mutable {
            return Err(Error::Conflict("只有尚未规划或执行的已受理任务可修改"));
        }
        match change {
            TaskContent::Edit { objective, .. } => {
                if !valid_text(&objective, 16_384) {
                    return Err(Error::BadRequest("请填写任务目标"));
                }
                tx.execute(
                    "UPDATE tasks SET objective=?2 WHERE id=?1",
                    params![task, objective],
                )?;
            }
            TaskContent::Case {
                id,
                version,
                title,
                description,
                expected,
                ..
            } => {
                if !valid_text(&title, 200)
                    || !valid_text(&description, 16_384)
                    || !valid_text(&expected, 16_384)
                {
                    return Err(Error::BadRequest("请填写用例标题、步骤和预期"));
                }
                match (id,version){
                    (Some(id),Some(version))=>{
                        if tx.execute("UPDATE workspace_test_cases SET title=?5,description=?6,expected=?7,version=version+1,updated_by=?8,updated_at=?9
                             WHERE id=?1 AND task_id=?2 AND scope_version=?3 AND version=?4",
                             params![id,task,scope_version,version,title,description,expected,actor.principal_id,now])?!=1{return Err(STALE);}
                    }
                    (None,None)=>{
                        tx.execute("INSERT INTO workspace_test_cases(task_id,workspace_id,scope_version,title,description,expected,updated_by,updated_at)
                            VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",params![task,scope.workspace_id,scope_version,title,description,expected,actor.principal_id,now])?;
                    }
                    _=>return Err(Error::BadRequest("需要同时提供用例和版本")),
                }
            }
        }
        tx.execute(
            "INSERT INTO events(task_id,kind,at) VALUES(?1,?2,?3)",
            params![task, action, now],
        )?;
        tx.execute("INSERT INTO workspace_task_content_events(task_id,scope_version,actor_id,business_version,action,occurred_at)
         VALUES(?1,?2,?3,?4,?5,?6)", params![task,scope_version,actor.principal_id,business_version,action,now])?;
        tx.commit()?;
        self.workspace_task_content(actor, task)
    }
}
