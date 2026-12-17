use rusqlite::{OptionalExtension, params};

use super::{Error, Store, digest};

pub(crate) struct EnrolledInspector {
    pub(crate) runner_id: String,
    pub(crate) inspector_id: String,
}

impl Store {
    pub(crate) fn enrolled_inspector(&self, token: &str) -> Result<EnrolledInspector, Error> {
        let node=self.db.query_row(
            "SELECT n.id FROM execution_node_credentials c JOIN execution_nodes n ON n.id=c.node_id
             WHERE c.token_sha256=?1 AND c.component='inspector' AND c.revoked_at IS NULL
               AND (n.production_manifest=1 OR n.planner_manifest=1) AND n.state<>'revoked' AND EXISTS(SELECT 1 FROM execution_node_validation v WHERE v.node_id=n.id AND v.outcome='passed')",
            [digest(token.as_bytes())], |row| row.get::<_,String>(0),
        ).optional()?.ok_or(Error::Unauthorized)?;
        Ok(EnrolledInspector {
            inspector_id: format!("{node}-inspector"),
            runner_id: node,
        })
    }

    pub(crate) fn require_enrolled_inspector_attempt(
        &self,
        inspector: &EnrolledInspector,
        attempt: i64,
        inspector_id: &str,
        runner_id: &str,
        generation: i64,
    ) -> Result<(), Error> {
        if inspector.inspector_id != inspector_id || inspector.runner_id != runner_id {
            return Err(Error::NotFound);
        }
        let belongs:bool=self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM attempts a
             JOIN execution_node_credentials c ON c.token_sha256=a.runner_token_sha256
                 AND c.node_id=a.runner_id AND c.component='runner'
             JOIN execution_nodes n ON n.id=c.node_id
             JOIN tasks t ON t.id=a.task_id
             JOIN task_scopes s ON s.task_id=t.id AND s.workspace_id=n.workspace_id
             LEFT JOIN workspace_legacy_projects m ON m.workspace_id=n.workspace_id AND m.delivery_project_id=s.delivery_project_id
               AND m.legacy_project_id=t.project_id AND (n.registration_scope='workspace' OR
                   (n.project_id=s.delivery_project_id AND n.legacy_project_id=t.project_id))
             WHERE a.id=?1 AND a.runner_id=?2 AND a.generation=?3 AND
              (m.legacy_project_id IS NOT NULL OR (n.registration_scope='workspace' AND s.delivery_project_id IS NULL AND t.project_id IS NULL)))",
            params![attempt,inspector.runner_id,generation], |r|r.get(0),
        )?;
        if !belongs {
            return Err(Error::NotFound);
        }
        Ok(())
    }

    pub(crate) fn enrolled_inspector_commands(
        &self,
        inspector: &EnrolledInspector,
    ) -> Result<Vec<crate::inspector::StopCommand>, Error> {
        let commands = self.inspector_commands(&inspector.inspector_id)?;
        commands
            .into_iter()
            .filter_map(|command| {
                match self.require_enrolled_inspector_attempt(
                    inspector,
                    command.attempt_id,
                    &inspector.inspector_id,
                    &command.runner_id,
                    command.generation,
                ) {
                    Ok(()) => Some(Ok(command)),
                    Err(Error::NotFound) => None,
                    Err(error) => Some(Err(error)),
                }
            })
            .collect()
    }
}

const READINESS_SECONDS: i64 = 12;

const READY_SCOPE: &str = "
    FROM execution_nodes n
    JOIN workspaces w ON w.id=n.workspace_id AND w.status='active'

    JOIN workbench_accounts a ON a.principal_id=n.authorized_by AND a.active=1 AND a.superadministrator=1
    JOIN workspace_principals owner ON owner.id=n.authorized_by AND owner.active=1
";

const PRODUCTION_NODE:&str="
    n.state='active' AND n.enabled_at IS NOT NULL
    AND (n.registration_scope='workspace' OR EXISTS(SELECT 1 FROM enrolled_project_scopes x WHERE x.node_id=n.id))
    AND ((n.production_manifest=1)
      OR (n.planner_manifest=1))
    AND (SELECT count(DISTINCT value) FROM json_each(n.capabilities) WHERE value IN ('script','browser','codex'))=3
";

pub(super) fn production_available(
    db: &rusqlite::Connection,
    id: &str,
    now: i64,
) -> Result<bool, Error> {
    let sql=format!("SELECT EXISTS( SELECT 1 {READY_SCOPE}
        JOIN execution_node_inspector_readiness r ON r.node_id=n.id
        JOIN execution_node_credentials c ON c.token_sha256=r.token_sha256
            AND c.node_id=n.id AND c.component='inspector' AND c.revoked_at IS NULL
        JOIN execution_node_credentials runner ON runner.node_id=n.id AND runner.component='runner' AND runner.revoked_at IS NULL
        WHERE n.id=?1 AND r.seen_at BETWEEN ?2 AND ?3 AND {PRODUCTION_NODE} )");
    Ok(
        db.query_row(&sql, params![id, now - READINESS_SECONDS, now], |row| {
            row.get(0)
        })?,
    )
}

impl Store {
    pub(crate) fn record_enrolled_production_readiness(
        &mut self,
        token: &str,
        now: i64,
    ) -> Result<(), Error> {
        let hash = digest(token.as_bytes());
        let sql=format!("SELECT n.id {READY_SCOPE}
            JOIN execution_node_credentials c ON c.node_id=n.id AND c.component='inspector' AND c.revoked_at IS NULL
            JOIN inspector_nodes i ON i.runner_id=n.id AND i.inspector_id=n.id||'-inspector'
            WHERE c.token_sha256=?1 AND {PRODUCTION_NODE}");
        let node: String = self
            .db
            .query_row(&sql, [&hash], |row| row.get(0))
            .optional()?
            .ok_or(Error::Unauthorized)?;
        self.db.execute("INSERT INTO execution_node_inspector_readiness(node_id,token_sha256,seen_at)
            VALUES(?1,?2,?3) ON CONFLICT(node_id) DO UPDATE SET token_sha256=excluded.token_sha256,seen_at=excluded.seen_at",
            params![node,hash,now])?;
        Ok(())
    }

    pub(crate) fn promote_validated_node(&mut self,token:&str,now:i64,worker:bool,planner:bool)->Result<(),Error>{
        let tx=self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let row:Option<(String,String,i64)>=tx.query_row("SELECT n.id,n.authorized_by,n.version
            FROM execution_nodes n JOIN execution_node_credentials c ON c.node_id=n.id
            WHERE c.token_sha256=? AND c.component='inspector' AND c.revoked_at IS NULL AND (n.production_manifest=0 OR n.planner_manifest=0 OR NOT EXISTS(SELECT 1 FROM team_auditor_nodes WHERE node_id=n.id)) AND ?2 AND ?3
              
              AND (SELECT outcome FROM execution_node_validation WHERE node_id=n.id ORDER BY generation DESC LIMIT 1)='passed'
              AND NOT EXISTS (SELECT 1 FROM execution_node_credentials k JOIN runner_credential_revocations r ON k.token_sha256=r.token_sha256
                  WHERE k.node_id=n.id AND k.revoked_at IS NULL)",params![digest(token.as_bytes()),worker,planner],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
        if let Some((node,actor,v))=row {
            if production_available(&tx,&node,now)? && super::project_execution_nodes::occupied(&tx,&node,now)?==0 {
                tx.execute("UPDATE execution_nodes SET production_manifest=1,planner_manifest=1,version=version+1 WHERE id=?",[&node])?;
                tx.execute("INSERT OR IGNORE INTO team_auditor_nodes VALUES(?)",[&node])?;
                super::execution_nodes::audit(&tx,&actor,&node,v+1,"execution_node.team_compatibility",now)?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn enrolled_runner_binding(
        &self,
        hash: &str,
    ) -> Result<crate::runner_auth::RunnerBinding, Error> {
        let sql=format!("SELECT n.id,n.legacy_project_id,n.workspace_id,n.project_id,
            n.production_manifest=1,
            n.planner_manifest=1
            {READY_SCOPE}
            JOIN execution_node_credentials c ON c.node_id=n.id AND c.component='runner' AND c.revoked_at IS NULL
            WHERE c.token_sha256=?1 AND {PRODUCTION_NODE}");
        let mut binding=self.db
            .query_row(&sql, [hash], |row| {
                Ok(crate::runner_auth::RunnerBinding::enrollment(
                    hash.to_owned(),
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,row.get(4)?,row.get(5)?,
                ))
            })
            .optional()?
            .ok_or(Error::Unauthorized)?;
        let id=binding.runner_id();
        let limits:(i64,i64)=self.db.query_row("SELECT node_priority,max_slots FROM execution_nodes WHERE id=?",[id],|r|Ok((r.get(0)?,r.get(1)?)))?;
        let projects=self.db.prepare("SELECT project_id,legacy_project_id FROM enrolled_project_scopes WHERE node_id=? ORDER BY project_id,legacy_project_id")?
            .query_map([id],|r|Ok((r.get(0)?,r.get(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
        if self.db.query_row("SELECT EXISTS(SELECT 1 FROM team_auditor_nodes s
          WHERE s.node_id=?)",
          [id],|r|r.get::<_,bool>(0))?{binding.allow_team_auditor();}
        binding.set_enrolled_projects(projects,limits.0,limits.1);
        Ok(binding)
    }

    pub(crate) fn require_enrolled_production_ready(
        &self,
        id: &str,
        now: i64,
    ) -> Result<(), Error> {
        if !production_available(&self.db, id, now)? {
            return Err(Error::Forbidden(
                "independent Inspector is not ready for production",
            ));
        }
        Ok(())
    }
}

pub(super) fn hold_enrolled_attempts(
    tx: &rusqlite::Transaction<'_>,
    node: &str,
    now: i64,
) -> Result<(), Error> {
    let mut statement = tx.prepare(
        "SELECT a.id,a.task_id FROM attempts a
         JOIN execution_node_credentials c ON c.token_sha256=a.runner_token_sha256
           AND c.node_id=a.runner_id AND c.component='runner'
         WHERE a.runner_id=?1 AND a.status IN ('claimed','loaded','running')",
    )?;
    let attempts = statement
        .query_map([node], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(statement);
    for (attempt, task) in attempts {
        super::transition(tx, attempt, task, "stop_pending", now)?;
        super::inspector::enqueue_stop(tx, attempt, now)?;
    }
    Ok(())
}

impl Store {
    pub(crate) fn require_legacy_inspector_attempt(&self, attempt: i64) -> Result<(), Error> {
        let enrolled:bool=self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM attempts a JOIN execution_node_credentials c
                ON c.token_sha256=a.runner_token_sha256 AND c.node_id=a.runner_id AND c.component='runner'
              WHERE a.id=?1)",
            [attempt],|row|row.get(0),
        )?;
        if enrolled {
            return Err(Error::NotFound);
        }
        Ok(())
    }

    pub(crate) fn require_legacy_inspector_registration(
        &self,
        runner: &str,
        inspector: &str,
    ) -> Result<(), Error> {
        let enrolled: bool = self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM execution_nodes WHERE id=?1 OR id||'-inspector'=?2)",
            params![runner, inspector],
            |row| row.get(0),
        )?;
        if enrolled {
            return Err(Error::NotFound);
        }
        Ok(())
    }

    pub(crate) fn legacy_inspector_commands(
        &self,
        inspector: &str,
    ) -> Result<Vec<crate::inspector::StopCommand>, Error> {
        self.require_legacy_inspector_registration("", inspector)?;
        self.inspector_commands(inspector)
    }
}

impl Store {
    pub(crate) fn admit_enrolled_attempt(
        &mut self,
        token: &str,
        id: i64,
        fence: &crate::model::Fence,
        now: i64,
    ) -> Result<(), Error> {
        let identity = self.enrolled_inspector(token)?;
        self.require_enrolled_production_ready(&identity.runner_id, now)?;
        self.require_enrolled_inspector_attempt(
            &identity,
            id,
            &identity.inspector_id,
            &fence.runner_id,
            fence.generation,
        )?;
        if !matches!(fence.role_id,Some(crate::model::RoleId::Worker|crate::model::RoleId::Auditor)) {
            return Err(Error::Forbidden(
                "supervised worker admission requires matching role",
            ));
        }
        let tx = self
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let hash = digest(token.as_bytes());
        let attempt = super::fenced_attempt(&tx, id, fence)?;
        let existing:Option<String>=tx.query_row("SELECT inspector_sha256 FROM execution_node_attempt_admissions WHERE attempt_id=?1",
            [id],|r|r.get(0)).optional()?;
        if existing.as_deref() == Some(&hash) {
            super::require_active(&attempt, now, &["loaded", "running"])?;
            return Ok(());
        }
        super::require_active(&attempt, now, &["loaded"])?;
        if existing.is_some() {
            return Err(Error::Conflict(
                "attempt was admitted under a different Inspector credential",
            ));
        }
        tx.execute(
            "INSERT INTO execution_node_attempt_admissions VALUES(?1,?2,?3)",
            params![id, hash, now],
        )?;
        tx.commit()?;
        Ok(())
    }
}

pub(super) fn require_enrolled_attempt_admission(
    db: &rusqlite::Connection,
    id: i64,
    now: i64,
) -> Result<(), Error> {
    let node: Option<String> = db
        .query_row(
            "SELECT a.runner_id FROM attempts a JOIN execution_node_credentials c
         ON c.token_sha256=a.runner_token_sha256 AND c.component='runner' AND c.node_id=a.runner_id
         WHERE a.id=?1",
            [id],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(node) = node {
        let admitted: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM execution_node_attempt_admissions a
             JOIN execution_node_credentials c ON c.token_sha256=a.inspector_sha256 AND c.node_id=?2
                 AND c.component='inspector' AND c.revoked_at IS NULL
             WHERE a.attempt_id=?1)",
            params![id, node],
            |row| row.get(0),
        )?;
        if !admitted || !production_available(db, &node, now)? {
            return Err(Error::Forbidden(
                "current independent Inspector admission required before start",
            ));
        }
    }
    Ok(())
}
