use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde_json::json;

use crate::{
    evidence::{digest, valid_digest},
    human_api::HumanActor,
    model::Error,
    tool_broker_api::{Approval, ApprovalInput, Execute, Operation, Prepare, Resource, Scope},
};

use super::{
    Store, event, fenced_attempt, get_task, require_active, valid_text, valid_workspace_id,
};

impl Store {
    pub(crate) fn register_fixture_tool_resource(
        &self,
        project: &str,
        key: &str,
    ) -> Result<Resource, Error> {
        if !valid_text(project, 128) || !valid_workspace_id(key) {
            return Err(Error::BadRequest("invalid fixture tool resource"));
        }
        self.db.execute(
            "INSERT INTO fixture_tool_resources (project_id, resource_key) VALUES (?1, ?2)
            ON CONFLICT(project_id, resource_key) DO NOTHING",
            params![project, key],
        )?;
        let resource_id = self.db.query_row(
            "SELECT id FROM fixture_tool_resources WHERE project_id = ?1 AND resource_key = ?2",
            params![project, key],
            |r| r.get(0),
        )?;
        Ok(Resource {
            resource_id,
            project_id: project.into(),
            resource_key: key.into(),
        })
    }

    pub(crate) fn set_fixture_tool_scope(
        &mut self,
        task_id: i64,
        scope: Scope,
        now: i64,
        actor: &HumanActor,
    ) -> Result<Scope, Error> {
        if scope.tool_id != "fixture-key-value"
            || scope.tool_version != "1"
            || scope.min_value < -1_000_000
            || scope.max_value > 1_000_000
            || scope.min_value > scope.max_value
        {
            return Err(Error::BadRequest(
                "unregistered fixture tool or invalid value scope",
            ));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let task = get_task(&tx, task_id)?;
        if task.role_id != "test-worker" || task.status != "received" {
            return Err(Error::Conflict(
                "fixture tool scope must be frozen before Worker release",
            ));
        }
        let owned: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM fixture_tool_resources WHERE id = ?1 AND project_id = ?2)",
            params![scope.resource_id, task.project_id],
            |r| r.get(0),
        )?;
        if !owned {
            return Err(Error::NotFound);
        }
        if let Some(existing) = issued_scope(&tx, task_id)? {
            if existing.resource_id == scope.resource_id
                && existing.min_value == scope.min_value
                && existing.max_value == scope.max_value
            {
                return Ok(existing);
            }
            return Err(Error::Conflict(
                "task already has a different frozen tool scope",
            ));
        }
        tx.execute("INSERT INTO fixture_tool_scopes(task_id, resource_id, tool_id, tool_version, min_value, max_value)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6)", params![task_id, scope.resource_id, scope.tool_id,
                scope.tool_version, scope.min_value, scope.max_value])?;
        event(&tx, task_id, None, "fixture_tool_scope_frozen", now)?;
        actor.record(&tx, task_id, "fixture_tool_scope_frozen", now)?;
        tx.commit()?;
        Ok(scope)
    }

    pub(crate) fn prepare_tool_operation(
        &mut self,
        attempt_id: i64,
        input: &Prepare,
        now: i64,
    ) -> Result<Operation, Error> {
        if !valid_workspace_id(&input.operation_id) || input.fence.role_id.is_none() {
            return Err(Error::BadRequest(
                "invalid tool operation identity or role fence",
            ));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let attempt = fenced_attempt(&tx, attempt_id, &input.fence)?;
        require_active(&attempt, now, &["running"])?;
        let scope = issued_scope(&tx, attempt.task_id)?
            .ok_or(Error::Forbidden("attempt has no frozen tool scope"))?;
        if scope.resource_id != input.resource_id
            || scope.tool_id != input.tool_id
            || scope.tool_version != input.tool_version
            || !(scope.min_value..=scope.max_value).contains(&input.value)
        {
            return Err(Error::Forbidden(
                "operation is outside the frozen tool scope",
            ));
        }
        let parameters = digest(&serde_json::to_vec(&json!({"value": input.value}))?);
        if let Some(previous) = operation(&tx, attempt.task_id, &input.operation_id)? {
            if previous.parameter_digest != parameters || previous.resource_id != input.resource_id
            {
                return Err(Error::Conflict(
                    "operation id refers to different parameters",
                ));
            }
            if matches!(previous.state.as_str(), "pending_approval" | "no_effect")
                && previous.attempt_id != attempt_id
            {
                tx.execute("UPDATE tool_operations SET attempt_id = ?1, generation = ?2, state = 'pending_approval', updated_at = ?3
                    WHERE task_id = ?4 AND operation_id = ?5", params![attempt_id, input.fence.generation, now,
                        attempt.task_id, input.operation_id])?;
                let current = current_operation(&tx, attempt.task_id, &input.operation_id)?;
                tx.commit()?;
                return Ok(current);
            }
            return Ok(previous);
        }
        tx.execute("INSERT INTO tool_operations (task_id, operation_id, attempt_id, generation, resource_id, parameter_digest,
            value, state, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'pending_approval', ?8, ?8)",
            params![attempt.task_id, input.operation_id, attempt_id, input.fence.generation, input.resource_id,
                parameters, input.value, now])?;
        event(
            &tx,
            attempt.task_id,
            Some(attempt_id),
            "tool_operation_pending_approval",
            now,
        )?;
        let created = current_operation(&tx, attempt.task_id, &input.operation_id)?;
        tx.commit()?;
        Ok(created)
    }

    pub(crate) fn read_tool_operation(&self, task: i64, key: &str) -> Result<Operation, Error> {
        current_operation(&self.db, task, key)
    }

    pub(crate) fn approve_tool_operation(
        &mut self,
        task: i64,
        key: &str,
        input: &ApprovalInput,
        now: i64,
        actor: &HumanActor,
    ) -> Result<Approval, Error> {
        self.approve_tool_operation_with_key(task,key,input,now,actor,None)
    }

    pub(super) fn approve_tool_operation_with_key(&mut self,task:i64,key:&str,input:&ApprovalInput,
         now:i64,actor:&HumanActor,decision_key:Option<&str>)->Result<Approval,Error> {
        if !valid_digest(&input.parameter_digest) {
            return Err(Error::BadRequest(
                "approval requires a parameter digest and a live expiry within 10 minutes",
            ));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let op = current_operation(&tx, task, key)?;
        if op.attempt_id != input.attempt_id
            || op.generation != input.generation
            || op.parameter_digest != input.parameter_digest
        {
            return Err(Error::Conflict(
                "tool approval is bound to a different operation generation or parameters",
            ));
        }
        let bridge:Option<(i64,i64,Option<i64>)>=tx.query_row("SELECT request_id,expires_at,approval_id
            FROM runtime_fixture_links WHERE task_id=?1 AND operation_id=?2 AND attempt_id=?3 AND generation=?4",
            params![task,key,input.attempt_id,input.generation],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
        if decision_key.is_some() && bridge.is_none(){return Err(Error::NotFound)}
        if let Some((_,deadline,Some(id)))=bridge {
            let (choice,approval)=tx.query_row("SELECT decision,id,expires_at,consumed_at FROM tool_approvals WHERE id=?1",[id],
                |r|Ok((r.get::<_,String>(0)?,Approval{approval_id:r.get(1)?,expires_at:r.get(2)?,consumed_at:r.get(3)?})))?;
            if choice!=input.decision.as_str(){return Err(Error::Conflict("a different decision already won"))}
            if decision_key.is_some() && deadline!=input.expires_at{return Err(Error::Conflict("fixture decision expiry differs"))}
            return Ok(approval)
        }
        if !(now+1..=now+600).contains(&input.expires_at) ||
            bridge.is_some_and(|(_,deadline,_)|input.expires_at>deadline || actor.credential_id().is_none()) {
            return Err(Error::Conflict("approval or controlled request has expired or lacks its original authority"));
        }
        if bridge.is_some(){
            super::human::bound_tool_controller(&tx,actor.actor_id(),actor.credential_id().ok_or(Error::NotFound)?,task)?;
            let same_scope:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM attempt_delivery_scopes f
                JOIN task_scopes s ON s.task_id=?2 AND s.workspace_id=f.workspace_id
                  AND s.delivery_project_id IS f.project_id AND s.scope_version=f.scope_version
                WHERE f.attempt_id=?1)",params![input.attempt_id,task],|r|r.get(0))?;
            if !same_scope{return Err(Error::Conflict("fixture execution scope changed"))}
        }
        let previous = tx.query_row("SELECT id, expires_at, consumed_at FROM tool_approvals
            WHERE task_id = ?1 AND operation_id = ?2 AND attempt_id = ?3 AND generation = ?4 AND actor_id = ?5
            AND decision = ?6 AND expires_at = ?7",
            params![task, key, input.attempt_id, input.generation, actor.actor_id(), input.decision.as_str(), input.expires_at],
            |r| Ok(Approval { approval_id: r.get(0)?, expires_at: r.get(1)?, consumed_at: r.get(2)? })).optional()?;
        if let Some(previous) = previous {
            return Ok(previous);
        }
        let active: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM attempts WHERE id = ?1 AND task_id = ?2
                AND generation = ?3 AND status = 'running' AND lease_expires_at > ?4)",
            params![op.attempt_id, task, op.generation, now],
            |r| r.get(0),
        )?;
        if op.state != "pending_approval" || !active {
            return Err(Error::Conflict(
                "tool operation has no current running execution authority",
            ));
        }
        if input.decision.as_str() == "deny" {
            tx.execute("UPDATE tool_operations SET state = 'denied', updated_at = ?1 WHERE task_id = ?2 AND operation_id = ?3",
                params![now, task, key])?;
        }
        tx.execute("INSERT INTO tool_approvals (task_id, operation_id, attempt_id, generation, parameter_digest,
                actor_id, decision, expires_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![task, key, op.attempt_id, op.generation, op.parameter_digest, actor.actor_id(),
                input.decision.as_str(), input.expires_at])?;
        let approval_id = tx.last_insert_rowid();
        if let Some((request,_,_))=bridge {
            tx.execute("UPDATE runtime_fixture_links SET approval_id=?2,credential_id=?3,decision_key=?4
                WHERE request_id=?1 AND approval_id IS NULL",params![request,approval_id,actor.credential_id(),decision_key])?;
        }
        let kind = if input.decision.as_str() == "deny" {
            "tool_operation_denied"
        } else {
            "tool_operation_approved"
        };
        event(&tx, task, Some(op.attempt_id), kind, now)?;
        actor.record(&tx, task, kind, now)?;
        tx.commit()?;
        Ok(Approval {
            approval_id,
            expires_at: input.expires_at,
            consumed_at: None,
        })
    }

    pub(crate) fn execute_fixture_operation(
        &mut self,
        attempt_id: i64,
        key: &str,
        input: &Execute,
        now: i64,
    ) -> Result<Operation, Error> {
        if input.fence.role_id.is_none() {
            return Err(Error::BadRequest(
                "tool execution requires an explicit role fence",
            ));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let attempt = fenced_attempt(&tx, attempt_id, &input.fence)?;
        require_active(&attempt, now, &["running"])?;
        let op = current_operation(&tx, attempt.task_id, key)?;
        if op.attempt_id != attempt_id || op.generation != input.fence.generation {
            return Err(Error::Conflict(
                "tool operation belongs to an earlier execution authority",
            ));
        }
        if op.state != "pending_approval" {
            return Ok(op);
        }
        let bridge:Option<(Option<i64>,Option<i64>,i64)>=tx.query_row("SELECT approval_id,credential_id,expires_at
            FROM runtime_fixture_links WHERE task_id=?1 AND operation_id=?2 AND attempt_id=?3 AND generation=?4",
            params![op.task_id,key,attempt_id,op.generation],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
        if let Some((approval,credential,deadline))=bridge {
            if approval!=Some(input.approval_id) || deadline<=now {
                return Err(Error::Conflict("controlled tool approval is no longer valid"));
            }
            let actor:String=tx.query_row("SELECT actor_id FROM tool_approvals WHERE id=?1",[input.approval_id],|r|r.get(0))?;
            super::human::bound_tool_controller(&tx,&actor,credential.ok_or(Error::NotFound)?,op.task_id)?;
            let same_scope:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM attempt_delivery_scopes f
                JOIN task_scopes s ON s.task_id=?2 AND s.workspace_id=f.workspace_id
                   AND s.delivery_project_id IS f.project_id AND s.scope_version=f.scope_version
                WHERE f.attempt_id=?1)",params![attempt_id,op.task_id],|r|r.get(0))?;
            if !same_scope{return Err(Error::Conflict("fixture execution scope changed"))}
        }
        let consumed = tx.execute(
            "UPDATE tool_approvals SET consumed_at = ?1 WHERE id = ?2 AND task_id = ?3
            AND operation_id = ?4 AND attempt_id = ?5 AND generation = ?6 AND parameter_digest = ?7
            AND decision = 'approve' AND expires_at > ?1 AND consumed_at IS NULL",
            params![
                now,
                input.approval_id,
                attempt.task_id,
                key,
                attempt_id,
                op.generation,
                op.parameter_digest
            ],
        )?;
        if consumed != 1 {
            return Err(Error::Conflict(
                "a current unused approval for this tool operation is required",
            ));
        }
        tx.execute("UPDATE tool_operations SET state = 'dispatching', updated_at = ?1 WHERE task_id = ?2 AND operation_id = ?3",
            params![now, attempt.task_id, key])?;
        event(
            &tx,
            attempt.task_id,
            Some(attempt_id),
            "tool_operation_dispatched",
            now,
        )?;
        tx.commit()?;

        // The test provider commits independently from the broker transaction and can lose its reply.
        let reference = format!("fixture-effect-{}-{key}", attempt.task_id);
        let committed = self.db.execute("INSERT INTO fixture_tool_effects (task_id, operation_id, resource_id, value, effect_reference)
            SELECT task_id, operation_id, resource_id, value, ?1 FROM tool_operations
            WHERE task_id = ?2 AND operation_id = ?3 AND state = 'dispatching'", params![reference, attempt.task_id, key]);
        let known = matches!(committed, Ok(1)) && !input.simulate_lost_reply;
        let state = if known { "succeeded" } else { "unknown" };
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "UPDATE tool_operations SET state = ?1, effect_reference = ?2, updated_at = ?3
            WHERE task_id = ?4 AND operation_id = ?5 AND state = 'dispatching'",
            params![state, known.then_some(reference), now, attempt.task_id, key],
        )?;
        let result = current_operation(&tx, attempt.task_id, key)?;
        event(
            &tx,
            attempt.task_id,
            Some(attempt_id),
            if known {
                "tool_operation_succeeded"
            } else {
                "tool_operation_unknown"
            },
            now,
        )?;
        tx.commit()?;
        Ok(result)
    }

    pub(crate) fn reconcile_fixture_operation(
        &mut self,
        task: i64,
        key: &str,
        now: i64,
        actor: &HumanActor,
    ) -> Result<Operation, Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let op = current_operation(&tx, task, key)?;
        if matches!(op.state.as_str(), "succeeded" | "no_effect") {
            return Ok(op);
        }
        if !matches!(op.state.as_str(), "unknown" | "dispatching") {
            return Err(Error::Conflict(
                "tool operation is not awaiting a reconciliation",
            ));
        }
        let effect: Option<String> = tx.query_row("SELECT effect_reference FROM fixture_tool_effects WHERE task_id = ?1 AND operation_id = ?2",
            params![task, key], |r| r.get(0)).optional()?;
        let state = if effect.is_some() {
            "succeeded"
        } else {
            "no_effect"
        };
        tx.execute("UPDATE tool_operations SET state = ?1, effect_reference = ?2, updated_at = ?3 WHERE task_id = ?4 AND operation_id = ?5",
            params![state, effect, now, task, key])?;
        event(
            &tx,
            task,
            Some(op.attempt_id),
            "tool_operation_reconciled",
            now,
        )?;
        actor.record(&tx, task, "tool_operation_reconciled", now)?;
        let updated = current_operation(&tx, task, key)?;
        tx.commit()?;
        Ok(updated)
    }
}

pub(super) fn issued_scope(db: &Connection, task: i64) -> Result<Option<Scope>, Error> {
    Ok(db.query_row("SELECT s.resource_id, s.tool_id, s.tool_version, s.min_value, s.max_value FROM fixture_tool_scopes s
        JOIN tasks t ON t.id = s.task_id JOIN fixture_tool_resources r ON r.id = s.resource_id AND r.project_id = t.project_id
        WHERE t.id = ?1", [task], |r| Ok(Scope { resource_id: r.get(0)?, tool_id: r.get(1)?, tool_version: r.get(2)?,
            min_value: r.get(3)?, max_value: r.get(4)? })).optional()?)
}

fn current_operation(db: &Connection, task: i64, key: &str) -> Result<Operation, Error> {
    operation(db, task, key)?.ok_or(Error::NotFound)
}

fn operation(db: &Connection, task: i64, key: &str) -> Result<Option<Operation>, Error> {
    Ok(db
        .query_row(
            "SELECT attempt_id, generation, resource_id, parameter_digest, state, effect_reference
        FROM tool_operations WHERE task_id = ?1 AND operation_id = ?2",
            params![task, key],
            |r| {
                Ok(Operation {
                    task_id: task,
                    operation_id: key.into(),
                    attempt_id: r.get(0)?,
                    generation: r.get(1)?,
                    resource_id: r.get(2)?,
                    parameter_digest: r.get(3)?,
                    state: r.get(4)?,
                    effect_reference: r.get(5)?,
                })
            },
        )
        .optional()?)
}
