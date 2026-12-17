use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Store, get_task, valid_text};
use crate::{
    evidence::digest,
    model::{Error, Intake, RoleId, Task},
};

pub(super) const INTAKE_SOURCE_PREFIX: &str = "workspace-intake:";

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub(crate) struct WorkspaceScope {
    pub workspace_id: String,
    pub delivery_project_id: Option<String>,
    pub scope_version: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct WorkspaceIntake {
    pub(crate) workspace_id: String,
    pub(crate) project_id: Option<String>,
    pub(crate) external_id: String,
    pub(crate) objective: String,
    #[serde(default)]
    pub(crate) role_id: Option<RoleId>,
}

#[derive(Serialize)]
pub(crate) struct WorkspaceTask {
    pub(crate) id: i64,
    pub(crate) project_id: Option<String>,
    pub(crate) workspace_id: String,
    pub(crate) scope_version: i64,
    pub(crate) objective: String,
    pub(crate) role_id: String,
    pub(crate) status: String,
    pub(crate) created_at: i64,
    pub(crate) outcome: Option<String>,
    pub(crate) blocked_reason: Option<String>,
}

impl WorkspaceTask {
    pub(super) fn from_task(task: Task, scope: WorkspaceScope) -> Self {
        Self {
            id: task.id,
            project_id: scope.delivery_project_id,
            workspace_id: scope.workspace_id,
            scope_version: scope.scope_version,
            objective: task.objective,
            role_id: task.role_id,
            status: task.status,
            created_at: task.created_at,
            outcome: task.outcome,
            blocked_reason: task.blocked_reason,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ConfirmWorkspaceMapping {
    pub(crate) workspace_id: String,
    pub(crate) organization_id: String,
    pub(crate) project_id: String,
    pub(crate) legacy_project_id: String,
    pub(crate) delivery_type: String,
}

pub(crate) fn task_scope(db: &Connection, task_id: i64) -> Result<Option<WorkspaceScope>, Error> {
    Ok(db.query_row(
        "SELECT workspace_id, delivery_project_id, scope_version FROM task_scopes WHERE task_id = ?1",
        [task_id],
        |row| Ok(WorkspaceScope {
            workspace_id: row.get(0)?,
            delivery_project_id: row.get(1)?,
            scope_version: row.get(2)?,
        }),
    ).optional()?)
}

pub(super) fn ensure_new_task_scope(
    tx: &Transaction<'_>,
    task_id: i64,
    workspace: &str,
    project: Option<&str>,
) -> Result<(), Error> {
    // Mapped legacy tasks already get their initial scope from the tasks INSERT trigger.
    tx.execute(
        "INSERT INTO task_scopes(task_id,workspace_id,delivery_project_id,origin_workspace_id,origin_delivery_project_id)
         VALUES (?1,?2,?3,?2,?3) ON CONFLICT(task_id) DO NOTHING",
        params![task_id, workspace, project],
    )?;
    let exact: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM task_scopes WHERE task_id=?1
         AND workspace_id=?2 AND delivery_project_id IS ?3 AND scope_version=1
         AND origin_workspace_id=?2 AND origin_delivery_project_id IS ?3)",
        params![task_id, workspace, project],
        |row| row.get(0),
    )?;
    if !exact {
        return Err(Error::Conflict("task scope differs from the frozen project"));
    }
    Ok(())
}

impl Store {
    pub(crate) fn intake_workspace(
        &mut self,
        principal_id: &str,
        source_instance: &str,
        request: WorkspaceIntake,
        now: i64,
    ) -> Result<(WorkspaceTask, bool), Error> {
        let automatic_leader_project = self.automatic_leader_project.as_deref();
        let workspace_direct_enabled = self.workspace_direct_enabled;
        let tx = self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let result = Self::intake_workspace_in_transaction(
            &tx, automatic_leader_project, workspace_direct_enabled,
            principal_id, source_instance, request, now,
        )?;
        tx.commit()?;
        Ok(result)
    }

    pub(super) fn intake_workspace_in_transaction(
        tx: &Transaction<'_>,
        automatic_leader_project: Option<&str>,
        workspace_direct_enabled: bool,
        principal_id: &str,
        source_instance: &str,
        request: WorkspaceIntake,
        now: i64,
    ) -> Result<(WorkspaceTask, bool), Error> {
        Self::intake_workspace_scoped(tx, automatic_leader_project, workspace_direct_enabled,
            false, principal_id, source_instance, request, now)
    }

    pub(super) fn intake_master_direct_planning(
        tx: &Transaction<'_>, principal_id: &str, source_instance: &str,
        request: WorkspaceIntake, now: i64,
    ) -> Result<(WorkspaceTask, bool), Error> {
        if request.project_id.is_some() || request.role_id != Some(RoleId::Leader) {
            return Err(Error::BadRequest("Master direct intake requires a workspace Leader task"));
        }
        Self::intake_workspace_scoped(tx, None, true, true, principal_id, source_instance, request, now)
    }

    fn intake_workspace_scoped(
        tx: &Transaction<'_>, automatic_leader_project: Option<&str>, workspace_direct_enabled: bool,
        master_planning_direct: bool, principal_id: &str, source_instance: &str,
        request: WorkspaceIntake, now: i64,
    ) -> Result<(WorkspaceTask, bool), Error> {
        let project_id = request.project_id.as_deref();
        let role_id = request.role_id.unwrap_or(if project_id.is_some() {
            RoleId::Leader
        } else {
            RoleId::Worker
        });
        if project_id.is_none() && !workspace_direct_enabled {
            return Err(Error::Conflict("workspace direct intake is disabled"));
        }
        super::workspace_auth::require_workspace_permission(
            &tx,
            principal_id,
            "task.create",
            &request.workspace_id,
            project_id,
            if project_id.is_some() {
                "project"
            } else {
                "workspace"
            },
            project_id.unwrap_or(&request.workspace_id),
        )?;
        let legacy_project_id: Option<String> = if let Some(project_id) = project_id {
            Some(
                tx.query_row(
                    "SELECT legacy_project_id FROM workspace_legacy_projects
             WHERE workspace_id = ?1 AND delivery_project_id = ?2",
                    params![request.workspace_id, project_id],
                    |row| row.get(0),
                )
                .optional()?
                .ok_or(Error::Conflict("project has no confirmed legacy mapping"))?,
            )
        } else {
            None
        };
        let identity = serde_json::to_vec(&(&request.workspace_id, source_instance))?;
        let source = format!("{INTAKE_SOURCE_PREFIX}{}", digest(&identity));
        if !matches!(role_id, RoleId::Leader | RoleId::Worker) {
            return Err(Error::BadRequest("invalid workspace intake role"));
        }
        let (task, created) = if let Some(legacy_project_id) = legacy_project_id {
            Self::intake_in_transaction(
                &tx,
                automatic_leader_project,
                Intake {
                    project_id: legacy_project_id,
                    source,
                    external_id: request.external_id,
                    objective: request.objective,
                    role_id,
                },
                now,
            )?
        } else {
            if role_id != RoleId::Worker && !master_planning_direct {
                return Err(Error::BadRequest(
                    "local Workspace direct intake requires test-worker",
                ));
            }
            if !valid_text(&request.external_id, 256) || !valid_text(&request.objective, 16_384) {
                return Err(Error::BadRequest("invalid workspace intake fields"));
            }
            let created = tx.execute(
                "INSERT INTO tasks(project_id,source,external_id,objective,status,created_at,role_id)
                 VALUES(NULL,?1,?2,?3,'received',?4,?5) ON CONFLICT(source,external_id) DO NOTHING",
                params![source,request.external_id,request.objective,now,role_id.as_str()],
            )? == 1;
            let (id, original_project): (i64, Option<String>) = tx.query_row(
                "SELECT id,project_id FROM tasks WHERE source=?1 AND external_id=?2",
                params![source, request.external_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            let task = get_task(&tx, id)?;
            if original_project.is_some()
                || task.objective != request.objective
                || task.role_id != role_id.as_str()
            {
                return Err(Error::Conflict(
                    "intake identity already has different content",
                ));
            }
            if created {
                tx.execute(
                    "INSERT INTO task_scopes(task_id,workspace_id,origin_workspace_id) VALUES (?1,?2,?2)",
                    params![id,request.workspace_id],
                )?;
                super::event(&tx, id, None, "received", now)?;
            }
            (task, created)
        };
        let scope =
            task_scope(&tx, task.id)?.ok_or(Error::Conflict("task has no confirmed scope"))?;
        if created {
            tx.execute(
                "INSERT INTO workspace_intake_actors(task_id, principal_id, source_instance, received_at)
                 VALUES (?1, ?2, ?3, ?4)",
                params![task.id, principal_id, source_instance, now],
            )?;
        } else {
            let same_actor: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM workspace_intake_actors WHERE task_id = ?1 AND principal_id = ?2)",
                params![task.id, principal_id], |row| row.get(0),
            )?;
            if !same_actor {
                return Err(Error::Conflict(
                    "workspace intake identity belongs to a different actor",
                ));
            }
            if scope.delivery_project_id.as_deref() != project_id {
                super::workspace_auth::require_workspace_permission(
                    &tx,
                    principal_id,
                    "task.read",
                    &scope.workspace_id,
                    scope.delivery_project_id.as_deref(),
                    "task",
                    &task.id.to_string(),
                )?;
            }
        }
        Ok((WorkspaceTask::from_task(task, scope), created))
    }

    pub(crate) fn get_workspace_task(
        &self,
        principal_id: &str,
        task_id: i64,
    ) -> Result<WorkspaceTask, Error> {
        let tx = self.db.unchecked_transaction()?;
        let scope = task_scope(&tx, task_id)?.ok_or(Error::NotFound)?;
        super::workspace_auth::require_workspace_permission(
            &tx,
            principal_id,
            "task.read",
            &scope.workspace_id,
            scope.delivery_project_id.as_deref(),
            "task",
            &task_id.to_string(),
        )
        .map_err(|error| match error {
            Error::Forbidden(_) => Error::NotFound,
            other => other,
        })?;
        let task = get_task(&tx, task_id)?;
        tx.commit()?;
        Ok(WorkspaceTask::from_task(task, scope))
    }

    pub(crate) fn workbench_task_view(
        &self,
        principal: &str,
        task_id: i64,
        platform_reader: bool,
    ) -> Result<Value, Error> {
        let mut result = if !platform_reader {
            json!(self.get_workspace_task(principal, task_id)?)
        } else {
            let task = get_task(&self.db, task_id)?;
            if let Some(scope) = task_scope(&self.db, task_id)? {
                json!(WorkspaceTask::from_task(task, scope))
            } else {
                json!({"id":task.id,"objective":task.objective,"role_id":task.role_id,
                    "status":task.status,"created_at":task.created_at,"outcome":task.outcome,
                    "legacy_project_id":(!task.project_id.is_empty()).then_some(task.project_id),
                    "attribution_pending":true})
            }
        };
        self.workbench_task_lifecycle(&self.db, &mut result, None)?;
        Ok(result)
    }

    pub(crate) fn confirm_workspace_mapping(
        &mut self,
        mapping: ConfirmWorkspaceMapping,
        now: i64,
    ) -> Result<usize, Error> {
        if ![
            &mapping.workspace_id,
            &mapping.organization_id,
            &mapping.project_id,
            &mapping.legacy_project_id,
        ]
        .into_iter()
        .all(|value| valid_text(value, 128))
            || !matches!(
                mapping.delivery_type.as_str(),
                "iteration" | "release" | "maintenance" | "other"
            )
        {
            return Err(Error::BadRequest("invalid workspace mapping"));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO workspaces(id, organization_id, created_at) VALUES(?1, ?2, ?3)
             ON CONFLICT(id) DO NOTHING",
            params![mapping.workspace_id, mapping.organization_id, now],
        )?;
        let workspace_matches: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM workspaces WHERE id = ?1 AND organization_id = ?2 AND status = 'active')",
            params![mapping.workspace_id, mapping.organization_id], |row| row.get(0),
        )?;
        if !workspace_matches {
            return Err(Error::Conflict(
                "workspace organization or status does not match",
            ));
        }
        tx.execute(
            "INSERT INTO workspace_projects(workspace_id, id, delivery_type) VALUES(?1, ?2, ?3)
             ON CONFLICT(workspace_id,id) DO NOTHING",
            params![
                mapping.workspace_id,
                mapping.project_id,
                mapping.delivery_type
            ],
        )?;
        let compatible: bool = tx.query_row(
            "SELECT EXISTS (
                SELECT 1 FROM workspace_projects WHERE workspace_id = ?1 AND id = ?2
                AND delivery_type = ?3 AND status = 'active'
             ) AND NOT EXISTS (
                SELECT 1 FROM workspace_legacy_projects
                WHERE (legacy_project_id = ?4 OR (workspace_id = ?1 AND delivery_project_id = ?2))
                AND NOT (legacy_project_id = ?4 AND workspace_id = ?1 AND delivery_project_id = ?2)
             )",
            params![
                mapping.workspace_id,
                mapping.project_id,
                mapping.delivery_type,
                mapping.legacy_project_id
            ],
            |row| row.get(0),
        )?;
        if !compatible {
            return Err(Error::Conflict(
                "legacy project already maps to a different scope or project type",
            ));
        }
        tx.execute(
            "INSERT INTO workspace_legacy_projects(legacy_project_id, workspace_id, delivery_project_id, confirmed_at)
             VALUES (?1, ?2, ?3, ?4) ON CONFLICT(legacy_project_id) DO NOTHING",
            params![mapping.legacy_project_id, mapping.workspace_id, mapping.project_id, now],
        )?;
        let backfilled = tx.execute(
            "INSERT INTO task_scopes(task_id, workspace_id, delivery_project_id, origin_workspace_id, origin_delivery_project_id)
             SELECT id, ?2, ?3, ?2, ?3 FROM tasks WHERE project_id = ?1
             AND NOT EXISTS (SELECT 1 FROM task_scopes WHERE task_id = tasks.id)",
            params![mapping.legacy_project_id, mapping.workspace_id, mapping.project_id],
        )?;
        tx.execute(
            "INSERT INTO attempt_delivery_scopes(attempt_id,workspace_id,project_id,scope_version)
             SELECT a.id,s.workspace_id,s.delivery_project_id,1 FROM attempts a
             JOIN tasks t ON t.id=a.task_id JOIN task_scopes s ON s.task_id=t.id
             WHERE t.project_id=?1 AND s.scope_version=1 ON CONFLICT(attempt_id) DO NOTHING",
            [mapping.legacy_project_id],
        )?;
        tx.commit()?;
        Ok(backfilled)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn intake(project: &str, external_id: &str) -> Intake {
        Intake {
            project_id: project.into(),
            source: "synthetic".into(),
            external_id: external_id.into(),
            objective: "Synthetic refund test".into(),
            role_id: RoleId::Worker,
        }
    }

    fn mapping(project: &str, legacy: &str) -> ConfirmWorkspaceMapping {
        ConfirmWorkspaceMapping {
            workspace_id: "refunds".into(),
            organization_id: "synthetic-org".into(),
            project_id: project.into(),
            legacy_project_id: legacy.into(),
            delivery_type: "iteration".into(),
        }
    }

    #[test]
    fn confirmed_mapping_preserves_legacy_ownership_and_backfills_only_its_tasks() {
        let directory = tempfile::tempdir().unwrap();
        let mut store = Store::open(
            &directory.path().join("db"),
            directory.path().join("evidence"),
        )
        .unwrap();
        let (old, _) = store.intake(intake("legacy-refunds", "old"), 10).unwrap();
        let (unmapped, _) = store.intake(intake("private", "private"), 10).unwrap();
        assert!(task_scope(&store.db, old.id).unwrap().is_none());
        assert_eq!(
            store
                .confirm_workspace_mapping(mapping("6.4", "legacy-refunds"), 11)
                .unwrap(),
            1
        );
        assert_eq!(
            store
                .confirm_workspace_mapping(mapping("6.4", "legacy-refunds"), 12)
                .unwrap(),
            0
        );
        assert!(matches!(
            store.confirm_workspace_mapping(mapping("6.5", "legacy-refunds"), 13),
            Err(Error::Conflict(_))
        ));
        assert_eq!(store.get(old.id).unwrap().project_id, "legacy-refunds");
        assert!(task_scope(&store.db, unmapped.id).unwrap().is_none());
        let (new, _) = store.intake(intake("legacy-refunds", "new"), 14).unwrap();
        let scope = task_scope(&store.db, old.id).unwrap().unwrap();
        assert_eq!(scope.workspace_id, "refunds");
        assert_eq!(scope.delivery_project_id.as_deref(), Some("6.4"));
        assert_eq!(scope.scope_version, 1);
        assert_eq!(task_scope(&store.db, new.id).unwrap(), Some(scope));
    }
}
