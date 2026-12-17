use rusqlite::{OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use crate::{evidence, model::Error, runner_auth::RunnerBinding};

use super::{Store, inspector, transition, valid_text};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RevokeCredential {
    pub(crate) token_sha256: String,
    reason: String,
}

#[derive(Serialize)]
pub(crate) struct CredentialRevocation {
    token_sha256: String,
    runner_id: String,
    revoked_at: i64,
    reason: String,
    fenced_attempt_ids: Vec<i64>,
}

impl Store {
    pub(crate) fn require_runner_valid(
        &self,
        binding: &RunnerBinding,
        now: i64,
    ) -> Result<(), Error> {
        if binding.enrolled_scope().is_some(){
            self.enrolled_runner_binding(binding.token_sha256())?;
        }
        if binding.expires_at().is_some_and(|expires_at| now >= expires_at)
            || self.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM runner_credential_revocations WHERE token_sha256 = ?1)",
                [binding.token_sha256()],
                |row| row.get::<_, bool>(0),
            )?
        {
            return Err(Error::Unauthorized);
        }
        Ok(())
    }

    pub(crate) fn authorize_runner_attempt(
        &self,
        id: i64,
        binding: &RunnerBinding,
    ) -> Result<(), Error> {
        if let Some((ws,_))=binding.enrolled_scope() {
            let direct:bool=self.db.query_row("SELECT EXISTS(SELECT 1 FROM attempts a JOIN tasks t ON t.id=a.task_id
                JOIN task_scopes s ON s.task_id=t.id JOIN execution_nodes n ON n.id=a.runner_id AND n.workspace_id=s.workspace_id
                JOIN attempt_delivery_scopes d ON d.attempt_id=a.id AND d.scope_version=s.scope_version AND d.workspace_id=s.workspace_id
                WHERE a.id=? AND a.runner_token_sha256=? AND a.runner_id=? AND s.workspace_id=? AND n.registration_scope='workspace'
                AND t.project_id IS NULL AND s.delivery_project_id IS NULL AND d.project_id IS NULL AND t.role_id=a.role_id AND a.role_id='test-worker')",
                params![id,binding.token_sha256(),binding.runner_id(),ws],|r|r.get(0))?;
            if direct{return Ok(())}
        }
        let stored: Option<(String, String, String)> = self
            .db
            .query_row(
                "SELECT a.runner_id, t.project_id, a.role_id FROM attempts a
             JOIN tasks t ON t.id = a.task_id AND t.role_id = a.role_id
             WHERE a.id = ?1 AND a.runner_token_sha256 = ?2",
                params![id, binding.token_sha256()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        match stored {
            Some((runner, project, role)) if binding.owns_attempt(&runner, &project, &role) => {
                Ok(())
            }
            _ => Err(Error::NotFound),
        }
    }

    pub(crate) fn revoke_runner_credential(
        &mut self,
        binding: &RunnerBinding,
        request: RevokeCredential,
        now: i64,
    ) -> Result<(CredentialRevocation, bool), Error> {
        if !evidence::valid_digest(&request.token_sha256)
            || request.token_sha256 != binding.token_sha256()
            || !valid_text(&request.reason, 512)
        {
            return Err(Error::BadRequest(
                "invalid runner credential digest or reason",
            ));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let digest = &request.token_sha256;
        let saved: Option<(String, i64, String)> = tx
            .query_row(
                "SELECT runner_id, revoked_at, reason FROM runner_credential_revocations
                 WHERE token_sha256 = ?1",
                [digest],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        let created = saved.is_none();
        let (runner_id, revoked_at, reason) = if let Some(saved) = saved {
            if saved.2 != request.reason {
                return Err(Error::Conflict("runner credential is already revoked"));
            }
            saved
        } else {
            tx.execute(
                "INSERT INTO runner_credential_revocations
                 (token_sha256, runner_id, revoked_at, reason) VALUES (?1, ?2, ?3, ?4)",
                params![digest, binding.runner_id(), now, request.reason],
            )?;
            let active = {
                let mut query = tx.prepare(
                    "SELECT id, task_id FROM attempts WHERE runner_token_sha256 = ?1
                     AND status IN ('claimed', 'loaded', 'running') ORDER BY id",
                )?;
                query
                    .query_map([digest], |row| Ok((row.get(0)?, row.get(1)?)))?
                    .collect::<rusqlite::Result<Vec<(i64, i64)>>>()?
            };
            for (attempt, task) in active {
                transition(&tx, attempt, task, "stop_pending", now)?;
                inspector::enqueue_stop(&tx, attempt, now)?;
                tx.execute(
                    "INSERT INTO runner_credential_revoked_attempts (token_sha256, attempt_id)
                     VALUES (?1, ?2)",
                    params![digest, attempt],
                )?;
            }
            (binding.runner_id().to_owned(), now, request.reason)
        };
        let fenced_attempt_ids = {
            let mut query = tx.prepare(
                "SELECT attempt_id FROM runner_credential_revoked_attempts WHERE token_sha256 = ?1
                 ORDER BY attempt_id",
            )?;
            query
                .query_map([digest], |row| row.get(0))?
                .collect::<rusqlite::Result<Vec<i64>>>()?
        };
        tx.commit()?;
        Ok((
            CredentialRevocation {
                token_sha256: request.token_sha256,
                runner_id,
                revoked_at,
                reason,
                fenced_attempt_ids,
            },
            created,
        ))
    }
}
