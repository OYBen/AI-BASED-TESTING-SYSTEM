use rusqlite::{Connection, OptionalExtension, Row, Transaction, TransactionBehavior, params};

use crate::{
    evidence::{digest, valid_digest},
    human_api::{AuditEntry, Credential, HumanAction, HumanPolicy, RegisterCredential},
    model::Error,
};

use super::{Store, valid_text, valid_workspace_id};

pub(crate) struct HumanActor {
    project_id: String,
    actor_id: String,
    role: String,
    credential_id: Option<i64>,
    workspace_scope_version: Option<i64>,
}

impl HumanActor {
    pub(super) fn workspace(principal: &str, role: &str, scope_version: i64) -> Self {
        Self {
            project_id: String::new(),
            actor_id: principal.into(),
            role: role.into(),
            credential_id: None,
            workspace_scope_version: Some(scope_version),
        }
    }
    pub(super) fn credential_id(&self)->Option<i64>{self.credential_id}
    pub(crate) fn actor_id(&self) -> &str {
        &self.actor_id
    }

    pub(crate) fn role(&self) -> &str {
        &self.role
    }

    pub(super) fn workspace_scope_version(&self) -> Option<i64> {
        self.workspace_scope_version
    }
    pub(crate) fn is_fixture(&self) -> bool {
        self.credential_id.is_none() && self.workspace_scope_version.is_none()
    }

    fn mode(&self) -> &'static str {
        if self.credential_id.is_some() {
            "project"
        } else {
            "local_fixture"
        }
    }

    pub(crate) fn record(
        &self,
        tx: &Transaction<'_>,
        task: i64,
        action: &str,
        now: i64,
    ) -> Result<(), Error> {
        let event = tx.last_insert_rowid();
        if let Some(version) = self.workspace_scope_version {
            let inserted = tx.execute(
                "INSERT INTO workspace_task_decisions(event_id,task_id,scope_version,actor_id,role,action,at)
                 SELECT e.id,s.task_id,s.scope_version,?4,?5,?6,?7 FROM events e
                 JOIN task_scopes s ON s.task_id=e.task_id
                 WHERE e.id=?1 AND e.task_id=?2 AND s.scope_version=?3",
                params![event,task,version,self.actor_id,self.role,action,now],
            )?;
            if inserted != 1 {
                return Err(Error::Conflict(
                    "workspace scope changed before recording the decision",
                ));
            }
            return Ok(());
        }
        let inserted = tx.execute(
            "INSERT INTO human_action_audit (event_id, task_id, project_id, actor_id, role, credential_id, auth_mode, action, at)
             SELECT e.id, t.id, t.project_id, ?3, ?4, ?5, ?6, ?7, ?8 FROM events e
             JOIN tasks et ON et.id = e.task_id JOIN tasks t ON t.id = ?2
             WHERE e.id = ?1 AND t.project_id = ?9 AND et.project_id = t.project_id",
            params![event, task, self.actor_id, self.role, self.credential_id, self.mode(), action, now, self.project_id],
        )?;
        if inserted != 1 {
            return Err(Error::Internal(
                "human decision audit could not be attached to its project event".into(),
            ));
        }
        Ok(())
    }

    pub(crate) fn signed_review(
        &self,
        tx: &Transaction<'_>,
        task: i64,
        source_attempt: i64,
    ) -> Result<bool, Error> {
        if self.workspace_scope_version.is_some() {
            return Ok(tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM workspace_task_decisions d JOIN events e ON e.id=d.event_id
                 WHERE d.task_id=?1 AND e.attempt_id=?2 AND d.actor_id=?3 AND d.action='review_decision'
                 UNION ALL SELECT 1 FROM human_action_audit h JOIN events e ON e.id=h.event_id
                   WHERE h.task_id=?1 AND e.attempt_id=?2 AND h.actor_id=?3 AND h.action='review_decision')",
                params![task,source_attempt,self.actor_id], |row| row.get(0),
            )?);
        }
        if self.credential_id.is_none() {
            return Ok(false);
        }
        Ok(tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM human_action_audit h JOIN events e ON h.event_id = e.id
             WHERE h.task_id = ?1 AND e.attempt_id = ?2 AND h.project_id = ?3 AND h.actor_id = ?4
             AND h.auth_mode = 'project' AND h.action = 'review_decision')",
            params![task, source_attempt, self.project_id, self.actor_id],
            |row| row.get(0),
        )?)
    }
}

impl Store {
    pub(crate) fn reject_human_engineering_overlap(
        &self,
        policy: &HumanPolicy,
    ) -> Result<(), Error> {
        let mut statement = self.db.prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM human_credentials WHERE token_sha256 = ?1)",
        )?;
        for digest in &policy.reserved_digests {
            if statement.query_row([digest], |row| row.get::<_, bool>(0))? {
                return Err(Error::Conflict(
                    "a service token overlaps an existing project credential",
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn register_human_credential(
        &mut self,
        project: String,
        request: RegisterCredential,
        policy: &HumanPolicy,
        now: i64,
    ) -> Result<(Credential, bool), Error> {
        if super::workspace_roles::role_authority(&self.db)? {
            return Err(Error::Conflict("use role assignments to authorize workspace principals"));
        }
        if !valid_text(&project, 128)
            || !valid_workspace_id(&request.actor_id)
            || request.actor_id.starts_with("fixture-")
            || !valid_digest(&request.token_sha256)
        {
            return Err(Error::BadRequest(
                "invalid project actor or credential hash",
            ));
        }
        if policy.reserved_digests.contains(&request.token_sha256) {
            return Err(Error::Conflict(
                "project credential overlaps a service token",
            ));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if super::workspace_auth::workspace_token_exists(&tx, &request.token_sha256)? {
            return Err(Error::Conflict(
                "project credential overlaps a workspace credential",
            ));
        }
        if let Some(record) = by_digest(&tx, &request.token_sha256)? {
            if record.project_id == project
                && record.actor_id == request.actor_id
                && record.role == request.role.as_str()
            {
                return Ok((record, false));
            }
            return Err(Error::Conflict("credential hash is already assigned"));
        }
        tx.execute("INSERT INTO human_projects (project_id, enforced_at) VALUES (?1, ?2) ON CONFLICT DO NOTHING",
                   params![project, now])?;
        tx.execute(
            "INSERT INTO human_credentials (project_id, actor_id, role, token_sha256, issued_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![project, request.actor_id, request.role.as_str(), request.token_sha256, now],
        )?;
        let record = by_digest(&tx, &request.token_sha256)?
            .ok_or_else(|| Error::Internal("credential could not be recovered".into()))?;
        tx.commit()?;
        Ok((record, true))
    }

    pub(crate) fn revoke_human_credential(
        &mut self,
        project: &str,
        id: i64,
        now: i64,
    ) -> Result<Credential, Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "UPDATE human_credentials SET revoked_at = ?1 WHERE id = ?2 AND project_id = ?3 AND revoked_at IS NULL",
            params![now, id, project],
        )?;
        let record = tx.query_row(
            "SELECT id, project_id, actor_id, role, issued_at, revoked_at FROM human_credentials WHERE id = ?1 AND project_id = ?2",
            params![id, project], read_credential,
        ).optional()?.ok_or(Error::NotFound)?;
        tx.commit()?;
        Ok(record)
    }

    pub(crate) fn authorize_human_task(
        &self,
        task: i64,
        token: &str,
        policy: &HumanPolicy,
        action: HumanAction,
    ) -> Result<HumanActor, Error> {
        authorized_resource(
            &self.db,
            "SELECT project_id FROM tasks WHERE id = ?1",
            task,
            token,
            policy,
            action,
        )
    }

    pub(crate) fn authorize_human_review(
        &self,
        review: i64,
        token: &str,
        policy: &HumanPolicy,
        action: HumanAction,
    ) -> Result<HumanActor, Error> {
        authorized_resource(
            &self.db,
            "SELECT project_id FROM reviews WHERE id = ?1",
            review,
            token,
            policy,
            action,
        )
    }

    pub(crate) fn human_audit(&self, task: i64) -> Result<Vec<AuditEntry>, Error> {
        let mut statement = self.db.prepare(
            "SELECT h.event_id, h.task_id, e.task_id, e.attempt_id, h.project_id, h.actor_id, h.role,
                    h.credential_id, h.auth_mode, h.action, h.at FROM human_action_audit h
             JOIN events e ON h.event_id = e.id WHERE h.task_id = ?1 ORDER BY h.event_id",
        )?;
        let rows = statement.query_map([task], |row| {
            Ok(AuditEntry {
                event_id: row.get(0)?,
                task_id: row.get(1)?,
                event_task_id: row.get(2)?,
                attempt_id: row.get(3)?,
                project_id: row.get(4)?,
                actor_id: row.get(5)?,
                role: row.get(6)?,
                credential_id: row.get(7)?,
                auth_mode: row.get(8)?,
                action: row.get(9)?,
                at: row.get(10)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

fn authorized_resource(
    db: &Connection,
    project_query: &str,
    id: i64,
    token: &str,
    policy: &HumanPolicy,
    action: HumanAction,
) -> Result<HumanActor, Error> {
    if super::workspace_roles::role_authority(db)? {
        return Err(Error::Forbidden("legacy project credentials cannot authorize role-managed operations"));
    }
    let credential = by_digest(db, &digest(token.as_bytes()))?;
    let fixture = policy.fixture_actor(token, action);
    if credential.is_none() && fixture.is_none() {
        return Err(Error::Unauthorized);
    }
    if credential.as_ref().is_some_and(|record| {
        record.revoked_at.is_some()
            || token.len() < 32
            || token.len() > 256
            || !token
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    }) {
        return Err(Error::Unauthorized);
    }
    let project: String = db
        .query_row(project_query, [id], |row| row.get::<_, Option<String>>(0))
        .optional()?
        .flatten()
        .filter(|project| !project.is_empty())
        .ok_or(Error::NotFound)?;
    if let Some(record) = credential {
        if record.project_id != project {
            return Err(Error::NotFound);
        }
        if !action.allows(&record.role) {
            return Err(Error::Forbidden(
                "project actor lacks authority for this action",
            ));
        }
        return Ok(HumanActor {
            project_id: project,
            actor_id: record.actor_id,
            role: record.role,
            credential_id: Some(record.id),
            workspace_scope_version: None,
        });
    }
    let enrolled: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM human_projects WHERE project_id = ?1)",
        [&project],
        |row| row.get(0),
    )?;
    if enrolled || policy.project_required {
        return Err(Error::Forbidden(
            "project credential required for this action",
        ));
    }
    let (actor, role) = fixture.ok_or(Error::Unauthorized)?;
    Ok(HumanActor {
        project_id: project,
        actor_id: actor.into(),
        role: role.as_str().into(),
        credential_id: None,
        workspace_scope_version: None,
    })
}

pub(super) fn bound_tool_controller(db:&Connection,principal:&str,id:i64,task:i64)->Result<HumanActor,Error>{
    if super::workspace_roles::role_authority(db)? {return Err(Error::NotFound)}
    let project:String=db.query_row("SELECT c.project_id FROM human_credentials c JOIN tasks t ON t.project_id=c.project_id
        JOIN workbench_accounts a ON a.principal_id=c.actor_id AND a.active=1 AND a.temporary_until IS NULL
        JOIN workspace_principals p ON p.id=a.principal_id AND p.active=1 AND p.kind='person'
        WHERE c.id=?1 AND t.id=?2 AND c.actor_id=?3 AND c.role='leader' AND c.revoked_at IS NULL",
        params![id,task,principal],|row|row.get(0)).optional()?.ok_or(Error::NotFound)?;
    Ok(HumanActor{project_id:project,actor_id:principal.into(),role:"leader".into(),credential_id:Some(id),workspace_scope_version:None})
}

fn by_digest(db: &Connection, digest: &str) -> Result<Option<Credential>, Error> {
    Ok(db.query_row(
        "SELECT id, project_id, actor_id, role, issued_at, revoked_at FROM human_credentials WHERE token_sha256 = ?1",
        [digest], read_credential,
    ).optional()?)
}

fn read_credential(row: &Row<'_>) -> rusqlite::Result<Credential> {
    Ok(Credential {
        id: row.get(0)?,
        project_id: row.get(1)?,
        actor_id: row.get(2)?,
        role: row.get(3)?,
        issued_at: row.get(4)?,
        revoked_at: row.get(5)?,
    })
}

#[cfg(test)]
mod tests {
    use std::{
        path::{Path, PathBuf},
        sync::Arc,
    };

    use super::*;
    use crate::{
        human_api::HumanRole,
        model::{Manifest, Release},
        review_api::Acceptance,
        store::event,
    };

    const LEADER: &str = "project-A-leader-token-fixture-32";
    const REVIEWER: &str = "project-A-review-token-fixture-32";
    const SAME_ACTOR_ACCEPTOR: &str = "project-A-accept-token-fixture-32";

    fn store() -> Store {
        Store::open(Path::new(":memory:"), PathBuf::new()).unwrap()
    }

    fn policy(required: bool) -> HumanPolicy {
        let intake = Arc::<str>::from("synthetic-intake");
        let plan = Arc::<str>::from("synthetic-plan");
        HumanPolicy::new(
            required,
            intake.clone(),
            Some(plan.clone()),
            None,
            None,
            &[Some(&intake), Some(&plan)],
        )
    }

    fn task(store: &Store, project: &str, key: &str, role: &str) -> i64 {
        store.db.execute(
            "INSERT INTO tasks (project_id, source, external_id, objective, status, created_at, role_id)
             VALUES (?1, 'smoke', ?2, 'Synthetic task', 'received', 1, ?3)", params![project, key, role],
        ).unwrap();
        store.db.last_insert_rowid()
    }

    fn grant(
        store: &mut Store,
        policy: &HumanPolicy,
        project: &str,
        actor: &str,
        role: HumanRole,
        token: &str,
    ) -> Credential {
        store
            .register_human_credential(
                project.into(),
                RegisterCredential {
                    actor_id: actor.into(),
                    role,
                    token_sha256: digest(token.as_bytes()),
                },
                policy,
                1,
            )
            .unwrap()
            .0
    }

    #[test]
    fn enrolled_project_fails_closed_after_scope_role_and_revocation_changes() {
        let mut db = store();
        let policy = policy(false);
        let task_a = task(&db, "A", "one", "test-worker");
        let task_b = task(&db, "B", "two", "test-worker");
        let legacy = db
            .authorize_human_task(task_a, "synthetic-intake", &policy, HumanAction::Release)
            .unwrap();
        assert_eq!(legacy.mode(), "local_fixture");
        let leader = grant(&mut db, &policy, "A", "alice", HumanRole::Leader, LEADER);
        assert!(matches!(
            db.authorize_human_task(task_a, "synthetic-intake", &policy, HumanAction::Release),
            Err(Error::Forbidden(_))
        ));
        assert!(
            db.authorize_human_task(task_b, "synthetic-intake", &policy, HumanAction::Release)
                .is_ok()
        );
        assert!(matches!(
            db.authorize_human_task(task_b, LEADER, &policy, HumanAction::Release),
            Err(Error::NotFound)
        ));
        assert!(matches!(
            db.authorize_human_task(task_a, LEADER, &policy, HumanAction::Review),
            Err(Error::Forbidden(_))
        ));
        assert!(matches!(
            db.authorize_human_task(task_a, "unknown", &policy, HumanAction::Release),
            Err(Error::Unauthorized)
        ));
        db.revoke_human_credential("A", leader.id, 8).unwrap();
        assert!(matches!(
            db.authorize_human_task(task_a, LEADER, &policy, HumanAction::Release),
            Err(Error::Unauthorized)
        ));
        assert!(matches!(
            db.authorize_human_task(task_a, "synthetic-intake", &policy, HumanAction::Release),
            Err(Error::Forbidden(_))
        ));
        let strict = HumanPolicy::new(true, Arc::from("synthetic-intake"), None, None, None, &[]);
        assert!(matches!(
            db.authorize_human_task(task_b, "synthetic-intake", &strict, HumanAction::Release),
            Err(Error::Forbidden(_))
        ));
    }

    #[test]
    fn human_release_and_actor_audit_commit_together() {
        let mut db = store();
        let policy = policy(false);
        let task = task(&db, "A", "one", "test-worker");
        grant(&mut db, &policy, "A", "alice", HumanRole::Leader, LEADER);
        let actor = db
            .authorize_human_task(task, LEADER, &policy, HumanAction::Release)
            .unwrap();
        let release = || Release {
            expectation: "Observe synthetic refund".into(),
            manifest: Manifest {
                digest: digest(b"[]"),
                assets: vec![],
            },
        };
        db.db.execute_batch("CREATE TEMP TRIGGER fail_audit BEFORE INSERT ON human_action_audit BEGIN SELECT RAISE(ABORT, 'test'); END;").unwrap();
        assert!(db.release(task, release(), 1, &actor).is_err());
        assert_eq!(db.get(task).unwrap().status, "received");
        assert!(db.human_audit(task).unwrap().is_empty());
        db.db.execute_batch("DROP TRIGGER fail_audit;").unwrap();
        assert_eq!(
            db.release(task, release(), 2, &actor).unwrap().status,
            "ready"
        );
        db.release(task, release(), 3, &actor).unwrap();
        let audit = db.human_audit(task).unwrap();
        assert_eq!(audit.len(), 1);
        assert_eq!(audit[0].actor_id, "alice");
        assert_eq!(audit[0].auth_mode, "project");
        assert_eq!(audit[0].action, "release");
    }

    #[test]
    fn reviewer_cannot_use_a_second_role_token_to_archive_the_same_review() {
        let mut db = store();
        let policy = policy(false);
        let worker = task(&db, "A", "worker", "test-worker");
        let audit_task = task(&db, "A", "auditor", "test-auditor");
        grant(
            &mut db,
            &policy,
            "A",
            "same-person",
            HumanRole::Reviewer,
            REVIEWER,
        );
        grant(
            &mut db,
            &policy,
            "A",
            "same-person",
            HumanRole::Acceptor,
            SAME_ACTOR_ACCEPTOR,
        );
        let reviewer = db
            .authorize_human_task(worker, REVIEWER, &policy, HumanAction::Review)
            .unwrap();
        let tx = db.db.transaction().unwrap();
        tx.execute(
            "INSERT INTO attempts (task_id, runner_id, generation, lease_expires_at, status)
                    VALUES (?1, 'dummy', 1, 1, 'submitted')",
            params![worker],
        )
        .unwrap();
        let attempt = tx.last_insert_rowid();
        tx.execute("INSERT INTO reviews (project_id, source_task_id, source_attempt_id, source_evidence,
                    source_outcome, source_workspace_id, auditor_task_id, status, created_at, decision)
                    VALUES ('A', ?1, ?2, '[]', 'failed', 'dummy', ?3, 'awaiting_acceptance', 1, 'approve')",
                   params![worker, attempt, audit_task]).unwrap();
        let review = tx.last_insert_rowid();
        event(&tx, worker, Some(attempt), "awaiting_acceptance", 1).unwrap();
        reviewer.record(&tx, worker, "review_decision", 1).unwrap();
        tx.commit().unwrap();
        let acceptor = db
            .authorize_human_review(
                review,
                SAME_ACTOR_ACCEPTOR,
                &policy,
                HumanAction::Acceptance,
            )
            .unwrap();
        assert!(matches!(
            db.accept_review(
                review,
                Acceptance {
                    note: "Synthetic confirmation".into()
                },
                2,
                &acceptor
            ),
            Err(Error::Forbidden(_))
        ));
        assert_eq!(db.review(review).unwrap().status, "awaiting_acceptance");
        assert_eq!(db.human_audit(worker).unwrap().len(), 1);
    }
}
