use std::sync::OnceLock;

use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{valid_text, workspace_scope::task_scope};
use crate::{model::Error, runner_auth::RunnerBinding};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfiguredInstance {
    workspace_id: String,
    project_id: Option<String>,
    runner_id: String,
    role_id: String,
    instance_id: String,
    name: String,
}

pub(super) struct Assignment<'a> {
    pub(super) task: i64,
    pub(super) source: &'static str,
    pub(super) source_id: i64,
    pub(super) generation: i64,
    pub(super) role: &'a str,
}

pub(super) fn snapshot(
    db: &Connection,
    binding: &RunnerBinding,
    assignment: Assignment<'_>,
) -> Result<(), Error> {
    static INSTANCES: OnceLock<Vec<ConfiguredInstance>> = OnceLock::new();
    let instances = INSTANCES.get_or_init(|| {
        std::env::var("COORDINATOR_TASK_AGENT_INSTANCES_JSON")
            .ok()
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_default()
    });
    snapshot_configured(db, binding.runner_id(), assignment, instances)
}

fn snapshot_configured(
    db: &Connection,
    runner_id: &str,
    assignment: Assignment<'_>,
    instances: &[ConfiguredInstance],
) -> Result<(), Error> {
    let Some(scope) = task_scope(db, assignment.task)? else {
        return Ok(());
    };
    let mut matches = instances.iter().filter(|instance| {
        instance.workspace_id == scope.workspace_id
            && instance.project_id == scope.delivery_project_id
            && instance.runner_id == runner_id
            && instance.role_id == assignment.role
    });
    let Some(instance) = matches.next() else {
        return Ok(());
    };
    if matches.next().is_some()
        || !valid_text(&instance.instance_id, 128)
        || !valid_text(&instance.name, 128)
    {
        return Ok(());
    }
    db.execute(
        "INSERT INTO task_agent_assignment_names (task_id,source,source_id,generation,instance_id,name)
         VALUES (?1,?2,?3,?4,?5,?6)",
        params![assignment.task, assignment.source, assignment.source_id,
            assignment.generation, instance.instance_id, instance.name],
    )?;
    Ok(())
}

pub(super) fn project(db: &Connection, task: i64, now: i64) -> Result<Value, Error> {
    let value = db.query_row(
        "WITH scope AS (
            SELECT scope_version FROM task_scopes WHERE task_id=?1
         ), candidates AS (
            SELECT 'attempt' AS source,a.id AS source_id,a.generation,
                coalesce((SELECT min(e.at) FROM events e WHERE e.attempt_id=a.id AND e.kind='claimed'),0) AS at,
                (a.lease_expires_at>?2 AND a.status IN ('claimed','loaded','running','stop_pending')) AS is_current
            FROM attempts a LEFT JOIN attempt_delivery_scopes f ON f.attempt_id=a.id
            WHERE a.task_id=?1 AND (f.scope_version IS (SELECT scope_version FROM scope)
                OR (f.scope_version IS NULL AND (SELECT scope_version FROM scope)=1))
            UNION ALL
            SELECT 'planning_lease',l.work_id,l.generation,l.acquired_at,
                (w.state='ready' AND l.expires_at>?2
                  AND EXISTS (SELECT 1 FROM master_planning_unreconciled_leases u
                    WHERE u.work_id=w.id AND u.generation=l.generation)
                  AND NOT EXISTS (SELECT 1 FROM master_planning_results r
                    WHERE r.work_id=w.id AND r.generation=l.generation))
            FROM master_planning_work w JOIN master_planning_leases l ON l.work_id=w.id
            WHERE w.task_id=?1 AND w.scope_version=(SELECT scope_version FROM scope)
         )
         SELECT json_object('state',CASE WHEN n.instance_id IS NULL THEN 'assigned_name_missing' ELSE 'named' END,
            'instance_id',n.instance_id,'name',n.name,'source',a.source,'source_id',a.source_id,'generation',a.generation)
         FROM candidates a LEFT JOIN task_agent_assignment_names n
            ON n.task_id=?1 AND n.source=a.source AND n.source_id=a.source_id AND n.generation=a.generation
         ORDER BY a.is_current DESC,a.at DESC,a.source_id DESC,a.generation DESC LIMIT 1",
        params![task,now], |row| row.get::<_, String>(0),
    ).optional()?;
    match value {
        Some(value) => Ok(serde_json::from_str(&value)?),
        None => Ok(json!({"state":"unassigned","instance_id":null,"name":null,"source":null})),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;

    #[test]
    fn task_agent_assignment_uses_scoped_generation_and_name_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let s = Store::open(&dir.path().join("db.sqlite"), dir.path().join("evidence")).unwrap();
        let db = &s.db;
        db.execute_batch("
            INSERT INTO workspaces(id,organization_id) VALUES('one','fixture');
            INSERT INTO workspace_projects(workspace_id,id) VALUES('one','target'),('one','other');
            INSERT INTO tasks(id,project_id,source,external_id,objective,created_at,status,role_id) VALUES
                (1,NULL,'fixture','one','First',1,'running','test-worker'),
                (2,NULL,'fixture','two','Second',1,'submitted','test-worker'),
                (3,NULL,'fixture','three','Unassigned',1,'received','test-worker'),
                (4,NULL,'fixture','four','Legacy',1,'submitted','test-worker');
            INSERT INTO task_scopes(task_id,workspace_id,delivery_project_id,origin_workspace_id,origin_delivery_project_id)
                SELECT id,'one','target','one','target' FROM tasks;
            INSERT INTO attempts(id,task_id,runner_id,generation,lease_expires_at,status,role_id) VALUES
                (10,1,'runner-1',1,100,'running','test-worker'),
                (11,2,'runner-2',1,50,'submitted','test-worker'),
                (12,4,'runner-old',1,50,'submitted','test-worker');
        ").unwrap();
        let instances = serde_json::from_value::<Vec<ConfiguredInstance>>(json!([
            {"workspace_id":"one","project_id":"target","runner_id":"runner-1","role_id":"test-worker","instance_id":"worker-1","name":"First fixture Agent"},
            {"workspace_id":"one","project_id":"target","runner_id":"runner-2","role_id":"test-worker","instance_id":"worker-2","name":"Second fixture Agent"},
            {"workspace_id":"one","project_id":"other","runner_id":"runner-old","role_id":"test-worker","instance_id":"wrong","name":"Other project Agent"}
        ])).unwrap();
        for (task, id, runner) in [
            (1, 10, "runner-1"),
            (2, 11, "runner-2"),
            (4, 12, "runner-old"),
        ] {
            snapshot_configured(
                db,
                runner,
                Assignment {
                    task,
                    source: "attempt",
                    source_id: id,
                    generation: 1,
                    role: "test-worker",
                },
                &instances,
            )
            .unwrap();
        }
        assert_eq!(project(db, 1, 80).unwrap()["instance_id"], "worker-1");
        assert_eq!(project(db, 2, 80).unwrap()["name"], "Second fixture Agent");
        assert_eq!(project(db, 3, 80).unwrap()["state"], "unassigned");
        assert_eq!(
            project(db, 4, 80).unwrap()["state"],
            "assigned_name_missing"
        );
        db.execute(
            "UPDATE task_scopes SET scope_version=2,delivery_project_id='other' WHERE task_id=2",
            [],
        )
        .unwrap();
        assert_eq!(project(db, 2, 80).unwrap()["state"], "unassigned");
    }
}
