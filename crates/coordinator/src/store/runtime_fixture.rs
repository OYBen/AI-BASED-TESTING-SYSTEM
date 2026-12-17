use super::{Store, human::HumanActor, valid_workspace_id, workspace_scope::task_scope};
use crate::{
    model::{Error, Fence, RoleId},
    tool_broker_api::{ApprovalDecision, ApprovalInput, Execute, Prepare},
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    principal_id: String,
    credential_id: i64,
}
fn bindings() -> &'static [Binding] {
    static BINDINGS: std::sync::OnceLock<Vec<Binding>> = std::sync::OnceLock::new();
    BINDINGS.get_or_init(|| {
        std::env::var("COORDINATOR_RUNTIME_FIXTURE_CONTROL_BINDINGS_JSON")
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Decision {
    expected_version: i64,
    parameter_digest: String,
    choice: String,
    idempotency_key: String,
    basis: Option<String>,
}

pub(super) fn actor(db: &Connection, principal: &str, task: i64) -> Result<HumanActor, Error> {
    let mut matching = bindings().iter().filter(|b| b.principal_id == principal);
    let binding = matching
        .next()
        .filter(|_| matching.next().is_none())
        .ok_or(Error::NotFound)?;
    super::human::bound_tool_controller(db, principal, binding.credential_id, task)
}

pub(super) fn capture(
    db: &Connection,
    task: i64,
    attempt: i64,
    generation: i64,
    host: &str,
) -> Result<bool, Error> {
    if !bindings()
        .iter()
        .any(|b| actor(db, &b.principal_id, task).is_ok())
    {
        return Ok(false);
    }
    let Some(scope) = task_scope(db, task)? else {
        return Ok(false);
    };
    let agent: Option<String> = db
        .query_row(
            "SELECT instance_id FROM task_agent_assignment_names
        WHERE task_id=?1 AND source='attempt' AND source_id=?2 AND generation=?3",
            params![task, attempt, generation],
            |r| r.get(0),
        )
        .optional()?;
    let Some(agent) = agent else { return Ok(false) };
    db.execute(
        "INSERT OR IGNORE INTO runtime_auth_contexts VALUES('runner',?1,?2,?3,?4,?5,?6,0)",
        params![
            attempt.to_string(),
            generation,
            host,
            agent,
            scope.workspace_id,
            scope.delivery_project_id
        ],
    )?;
    Ok(true)
}

fn link(db: &Connection, id: i64) -> Result<Option<(i64, String, i64, i64, i64)>, Error> {
    Ok(db.query_row("SELECT task_id,operation_id,attempt_id,generation,expires_at FROM runtime_fixture_links
        WHERE request_id=?1",[id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?))).optional()?)
}

pub(super) fn projection(
    db: &Connection,
    id: i64,
    principal: Option<&str>,
    now: i64,
) -> Result<Option<Value>, Error> {
    let Some((task, op, attempt, generation, deadline)) = link(db, id)? else {
        return Ok(None);
    };
    let (state,fingerprint,effect,active,approval,choice):(String,String,Option<String>,bool,Option<i64>,Option<String>)=db.query_row(
        "SELECT o.state,o.parameter_digest,o.effect_reference,
          (a.status='running' AND a.lease_expires_at>?2 AND a.generation=l.generation
            AND o.attempt_id=l.attempt_id AND o.generation=l.generation AND EXISTS(
              SELECT 1 FROM task_scopes s JOIN attempt_delivery_scopes f ON f.attempt_id=a.id
              WHERE s.task_id=o.task_id AND f.workspace_id=s.workspace_id AND f.project_id IS s.delivery_project_id AND f.scope_version=s.scope_version)),
          l.approval_id,p.decision
          FROM runtime_fixture_links l JOIN tool_operations o USING(task_id,operation_id)
          JOIN attempts a ON a.id=l.attempt_id LEFT JOIN tool_approvals p ON p.id=l.approval_id
          WHERE l.request_id=?1",params![id,now],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?)))?;
    let source_available=bindings().iter().any(|b|actor(db,&b.principal_id,task).is_ok());
    let pending = state == "pending_approval" && approval.is_none() && active && deadline > now && source_available;
    let approval_current = if let Some(approval) = approval {
        let source: Option<(i64, String)> = db
            .query_row(
                "SELECT l.credential_id,p.actor_id FROM runtime_fixture_links l
            JOIN tool_approvals p ON p.id=l.approval_id
            WHERE l.request_id=?1 AND p.id=?2 AND p.expires_at>?3 AND l.credential_id IS NOT NULL",
                params![id, approval, now],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        source.is_some_and(|(credential, actor)| {
            super::human::bound_tool_controller(db, &actor, credential, task).is_ok()
        })
    } else {
        false
    };
    let display = match (
        state.as_str(),
        choice.as_deref(),
        pending,
        active && deadline > now,
    ) {
        ("pending_approval", None, true, _) => "awaiting_decision",
        ("pending_approval", _, _, false) => "expired",
        ("pending_approval",None,_,_) if !source_available=>"source_unavailable",
        ("pending_approval", Some("approve"), _, _) if approval_current => "approved",
        ("pending_approval", Some("approve"), _, _) => "expired",
        (state, _, _, _) => state,
    };
    Ok(Some(
        json!({"request_id":id,"version":1,"task_id":task,"run_id":attempt,"generation":generation,
        "operation_id":op,"action_id":"fixture-key-value","environment_id":"local_synthetic",
        "parameter_digest":fingerprint,"expires_at":deadline,"state":display,
        "decision":choice,"can_decide":pending && principal.is_some_and(|person|actor(db,person,task).is_ok()),
        "approval_id":approval,"outcome":match state.as_str() {"succeeded"|"unknown"|"no_effect"|"denied"=>Some(state.as_str()),_=>None},
        "host_state":match state.as_str() {"succeeded"|"unknown"|"no_effect"=>Some("source_reported"),_=>None},
        "effect_reference":effect}),
    ))
}

impl Store {
    pub(crate) fn runtime_fixture_decision(
        &mut self,
        principal: &str,
        id: i64,
        input: Decision,
        now: i64,
    ) -> Result<Value, Error> {
        let (task, op, attempt, generation, expires_at) =
            link(&self.db, id)?.ok_or(Error::NotFound)?;
        let controller = actor(&self.db, principal, task)?;
        if input.expected_version != 1
            || !valid_workspace_id(&input.idempotency_key)
            || input.basis.as_deref().is_some_and(|x| x.len() > 500)
        {
            return Err(Error::BadRequest("invalid fixture decision"));
        }
        let choice = match input.choice.as_str() {
            "approve_once" | "approve" => ApprovalDecision::Approve,
            "deny" | "reject" => ApprovalDecision::Deny,
            _ => return Err(Error::BadRequest("invalid fixture decision choice")),
        };
        self.approve_tool_operation_with_key(
            task,
            &op,
            &ApprovalInput {
                attempt_id: attempt,
                generation,
                parameter_digest: input.parameter_digest,
                expires_at,
                decision: choice,
            },
            now,
            &controller,
            Some(&input.idempotency_key),
        )?;
        Ok(json!({"item":projection(&self.db,id,Some(principal),now)?.ok_or(Error::NotFound)?}))
    }

    pub(crate) fn prepare_runtime_fixture(
        &mut self,
        attempt: i64,
        input: Prepare,
        now: i64,
    ) -> Result<Value, Error> {
        if input.fence.role_id != Some(RoleId::Worker)
            || input.tool_id != "fixture-key-value"
            || input.tool_version != "1"
        {
            return Err(Error::BadRequest("invalid fixture operation"));
        }
        let context:bool=self.db.query_row("SELECT EXISTS(SELECT 1 FROM runtime_auth_contexts c
            JOIN attempts a ON a.id=?1 AND a.generation=c.generation AND a.runner_id=c.host_id
            WHERE c.host='runner' AND c.run_id=CAST(a.id AS TEXT) AND c.generation=?2
              AND c.host_id=?3 AND EXISTS(SELECT 1 FROM fixture_tool_scopes f WHERE f.task_id=a.task_id
              AND f.resource_id=?4))",params![attempt,input.fence.generation,input.fence.runner_id,input.resource_id],|r|r.get(0))?;
        if !context {
            return Err(Error::NotFound);
        }
        let task: i64 = self.db.query_row(
            "SELECT task_id FROM attempts WHERE id=?1",
            [attempt],
            |row| row.get(0),
        )?;
        if !bindings()
            .iter()
            .any(|b| actor(&self.db, &b.principal_id, task).is_ok())
        {
            return Err(Error::NotFound);
        }
        let op = self.prepare_tool_operation(attempt, &input, now)?;
        let tx = self.db.transaction()?;
        let previous: Option<i64> = tx
            .query_row(
                "SELECT request_id FROM runtime_fixture_links WHERE task_id=?1
            AND operation_id=?2 AND attempt_id=?3 AND generation=?4",
                params![op.task_id, op.operation_id, attempt, op.generation],
                |r| r.get(0),
            )
            .optional()?;
        let id = if let Some(id) = previous {
            id
        } else {
            tx.execute("INSERT INTO runtime_auth_requests(host,run_id,generation,operation_id,action,resource_id,
                parameter_digest,host_request_ref,match_state,decision,requested_at)
                VALUES('runner',?1,?2,?3,'fixture-key-value',?4,?5,?3,'source_required','source_required',?6)",
                params![attempt.to_string(),op.generation,op.operation_id,op.resource_id,op.parameter_digest,now])?;
            let id = tx.last_insert_rowid();
            tx.execute("INSERT INTO runtime_fixture_links(request_id,task_id,operation_id,attempt_id,generation,expires_at)
                VALUES(?1,?2,?3,?4,?5,?6)",params![id,op.task_id,op.operation_id,attempt,op.generation,now+60])?;
            id
        };
        let result = projection(&tx, id, None, now)?.ok_or(Error::NotFound)?;
        tx.commit()?;
        Ok(result)
    }

    pub(crate) fn resume_runtime_fixture(
        &mut self,
        attempt: i64,
        key: &str,
        fence: Fence,
        now: i64,
    ) -> Result<Value, Error> {
        let (id,approval):(i64,Option<i64>)=self.db.query_row("SELECT l.request_id,l.approval_id FROM runtime_fixture_links l
            JOIN runtime_auth_contexts c ON c.host='runner' AND c.run_id=CAST(l.attempt_id AS TEXT) AND c.generation=l.generation
            WHERE l.attempt_id=?1 AND l.generation=?2 AND l.operation_id=?3 AND c.host_id=?4",
            params![attempt,fence.generation,key,fence.runner_id],|r|Ok((r.get(0)?,r.get(1)?))).optional()?.ok_or(Error::NotFound)?;
        let receipt = projection(&self.db, id, None, now)?.ok_or(Error::NotFound)?;
        if receipt["state"] == "approved" {
            self.execute_fixture_operation(
                attempt,
                key,
                &Execute {
                    fence,
                    approval_id: approval.ok_or(Error::NotFound)?,
                    simulate_lost_reply: false,
                },
                now,
            )?;
            return projection(&self.db, id, None, now)?.ok_or(Error::NotFound);
        }
        Ok(receipt)
    }
}

pub(super) fn todos(
    db: &Connection,
    principal: &str,
    workspace: &str,
    now: i64,
) -> Result<Vec<Value>, Error> {
    let mut stmt=db.prepare("SELECT l.request_id,t.id,t.objective,COALESCE(p.display_name,p.id),r.requested_at FROM runtime_fixture_links l
        JOIN runtime_auth_requests r ON r.id=l.request_id JOIN tasks t ON t.id=l.task_id
        JOIN task_scopes s ON s.task_id=t.id JOIN workspace_projects p ON p.workspace_id=s.workspace_id AND p.id=s.delivery_project_id
        JOIN tool_operations o ON o.task_id=l.task_id AND o.operation_id=l.operation_id
        WHERE s.workspace_id=?1 AND l.approval_id IS NULL AND l.expires_at>?2 AND o.state='pending_approval'
        ORDER BY r.requested_at DESC,l.request_id DESC")?;
    let mut result = Vec::new();
    let mut rows = stmt.query(params![workspace, now])?;
    while let Some(row) = rows.next()? {
        let id: i64 = row.get(0)?;
        if projection(db, id, Some(principal), now)?.is_some_and(|v| v["can_decide"] == true) {
            result.push(json!({"runtime_authorization_request_id":id,"id":row.get::<_,i64>(1)?,
                "objective":row.get::<_,String>(2)?,"project_name":row.get::<_,String>(3)?,
                "at":row.get::<_,i64>(4)?,"state":"awaiting_decision","reason":"runtime_fixture_control","responsible":"已绑定项目 Leader"}));
        }
    }
    Ok(result)
}
