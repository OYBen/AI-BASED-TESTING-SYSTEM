use std::path::Path;

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use crate::{
    evidence,
    human_api::HumanActor,
    model::{Error, Evidence, RoleId},
    seal_api::{
        Membership, SealBuild, SealContext, SealMember, SealPolicy, SealPolicyInput, SealRegression,
    },
};

use super::{Store, defects, event, get_task, valid_text};

#[cfg(test)]
#[path = "seal_regression_tests.rs"]
mod tests;

pub(super) const INTERNAL_SOURCE: &str = "coordinator-seal-regression";

impl Store {
    pub(crate) fn set_seal_policy(
        &mut self,
        project: &str,
        input: SealPolicyInput,
        now: i64,
        actor: &HumanActor,
    ) -> Result<SealPolicy, Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if get_task(&tx, input.authority_task_id)?.project_id != project {
            return Err(Error::NotFound);
        }
        let previous = read_policy(&tx, project)?;
        if let Some(previous) = &previous {
            if previous.authority_task_id != input.authority_task_id {
                return Err(Error::Conflict(
                    "sealed regression authority task is already bound",
                ));
            }
        }
        if previous.is_none_or(|p| p.enabled != input.enabled) {
            tx.execute(
                "INSERT INTO seal_regression_policies (project_id, authority_task_id, enabled)
                 VALUES (?1, ?2, ?3) ON CONFLICT(project_id) DO UPDATE SET enabled = excluded.enabled",
                params![project, input.authority_task_id, input.enabled],
            )?;
            let action = if input.enabled {
                "seal_regression_enabled"
            } else {
                "seal_regression_disabled"
            };
            record(&tx, input.authority_task_id, actor, action, now)?;
        }
        tx.commit()?;
        self.seal_policy(project)
    }

    pub(crate) fn seal_policy(&self, project: &str) -> Result<SealPolicy, Error> {
        read_policy(&self.db, project)?.ok_or(Error::NotFound)
    }

    pub(crate) fn set_seal_membership(
        &mut self,
        project: &str,
        version: &str,
        mut input: Membership,
        now: i64,
        actor: &HumanActor,
    ) -> Result<SealRegression, Error> {
        validate_release_version(version)?;
        if input.expected_revision < 0
            || input.defect_ids.len() > 256
            || input.defect_ids.iter().any(|id| *id <= 0)
        {
            return Err(Error::BadRequest(
                "invalid release membership revision or defect identifiers",
            ));
        }
        input.defect_ids.sort_unstable();
        if input.defect_ids.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err(Error::BadRequest("release members must be unique"));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let policy = enabled_policy(&tx, project)?;
        let existing = read_regression(&tx, project, version)?;
        let ids_json = serde_json::to_string(&input.defect_ids)?;
        validate_membership(&tx, project, version, &ids_json)?;
        let revision = existing.as_ref().map_or(0, |r| r.membership_revision);
        if let Some(existing) = existing {
            let unchanged = existing
                .members
                .iter()
                .map(|m| m.defect_id)
                .eq(input.defect_ids.iter().copied());
            if unchanged
                && (input.expected_revision == revision || input.expected_revision == revision - 1)
            {
                return Ok(existing);
            }
            if existing.sealed_at.is_some() {
                return Err(Error::Conflict("sealed release membership is frozen"));
            }
        }
        if input.expected_revision != revision {
            return Err(Error::Conflict("release membership revision has changed"));
        }
        let next = revision
            .checked_add(1)
            .ok_or(Error::Conflict("release membership revision exhausted"))?;
        let id: i64 = tx.query_row(
            "INSERT INTO seal_regressions (project_id, release_version, membership_revision)
             VALUES (?1, ?2, ?3) ON CONFLICT(project_id, release_version)
             DO UPDATE SET membership_revision = excluded.membership_revision RETURNING id",
            params![project, version, next],
            |row| row.get(0),
        )?;
        tx.execute(
            "DELETE FROM seal_regression_members WHERE regression_id = ?1",
            [id],
        )?;
        tx.execute(
            "INSERT INTO seal_regression_members (regression_id, defect_id) SELECT ?1, value FROM json_each(?2)",
            params![id, ids_json],
        )?;
        record(
            &tx,
            policy.authority_task_id,
            actor,
            "seal_membership_registered",
            now,
        )?;
        tx.commit()?;
        self.seal_regression(project, version)
    }

    pub(crate) fn seal_regression(
        &self,
        project: &str,
        version: &str,
    ) -> Result<SealRegression, Error> {
        read_regression(&self.db, project, version)?.ok_or(Error::NotFound)
    }

    pub(crate) fn seal_build(
        &mut self,
        project: &str,
        version: &str,
        input: SealBuild,
        now: i64,
        actor: &HumanActor,
    ) -> Result<(SealRegression, bool), Error> {
        validate_release_version(version)?;
        if input.membership_revision <= 0
            || input.deployment_attempt_id <= 0
            || !defects::valid_id(&input.target_build_id)
            || !evidence::valid_digest(&input.deployment_evidence_digest)
        {
            return Err(Error::BadRequest(
                "invalid sealed build or its observed proof",
            ));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let policy = read_policy(&tx, project)?.ok_or(Error::NotFound)?;
        let prior = read_regression(&tx, project, version)?.ok_or(Error::NotFound)?;
        if prior.membership_revision != input.membership_revision {
            return Err(Error::Conflict("release membership revision has changed"));
        }
        if prior.sealed_at.is_some() {
            if prior.target_build_id.as_deref() == Some(&input.target_build_id)
                && prior.deployment_attempt_id == Some(input.deployment_attempt_id)
                && prior.deployment_evidence_digest.as_deref()
                    == Some(&input.deployment_evidence_digest)
            {
                return Ok((prior, false));
            }
            return Err(Error::Conflict(
                "release already names a different sealed build or proof",
            ));
        }
        if !policy.enabled {
            return Err(Error::Conflict(
                "sealed defect regression is disabled for this project",
            ));
        }
        let ids = prior
            .members
            .iter()
            .map(|m| m.defect_id)
            .collect::<Vec<_>>();
        validate_membership(&tx, project, version, &serde_json::to_string(&ids)?)?;
        defects::verify_sealed_build(
            &tx,
            &self.evidence_dir,
            project,
            &input.target_build_id,
            input.deployment_attempt_id,
            &input.deployment_evidence_digest,
        )?;
        tx.execute(
            "UPDATE seal_regressions
             SET target_build_id = ?2, deployment_attempt_id = ?3, deployment_evidence_digest = ?4, sealed_at = ?5, sealed_by = ?6
             WHERE id = ?1",
            params![prior.id, input.target_build_id, input.deployment_attempt_id, input.deployment_evidence_digest, now, actor.actor_id()],
        )?;
        for id in ids {
            freeze_member(&tx, prior.id, id, project, version, now)?;
        }
        record(
            &tx,
            policy.authority_task_id,
            actor,
            "seal_regression_frozen",
            now,
        )?;
        tx.commit()?;
        Ok((self.seal_regression(project, version)?, true))
    }
}

fn validate_release_version(version: &str) -> Result<(), Error> {
    if !valid_identifier(version, 128) {
        return Err(Error::BadRequest("invalid release version"));
    }
    Ok(())
}

fn valid_identifier(value: &str, max: usize) -> bool {
    valid_text(value, max)
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn record(
    tx: &Transaction<'_>,
    task: i64,
    actor: &HumanActor,
    action: &str,
    now: i64,
) -> Result<(), Error> {
    event(tx, task, None, action, now)?;
    actor.record(tx, task, action, now)
}

fn read_policy(db: &Connection, project: &str) -> Result<Option<SealPolicy>, Error> {
    Ok(db
        .query_row(
            "SELECT authority_task_id, enabled FROM seal_regression_policies WHERE project_id = ?1",
            [project],
            |row| {
                Ok(SealPolicy {
                    project_id: project.into(),
                    authority_task_id: row.get(0)?,
                    enabled: row.get(1)?,
                })
            },
        )
        .optional()?)
}

fn enabled_policy(db: &Connection, project: &str) -> Result<SealPolicy, Error> {
    let policy = read_policy(db, project)?.ok_or(Error::NotFound)?;
    if !policy.enabled {
        return Err(Error::Conflict(
            "sealed defect regression is disabled for this project",
        ));
    }
    Ok(policy)
}

fn validate_membership(
    db: &Connection,
    project: &str,
    version: &str,
    ids: &str,
) -> Result<(), Error> {
    let missing_or_foreign: bool = db.query_row(
        "SELECT EXISTS (SELECT 1 FROM json_each(?2) j LEFT JOIN product_defects d
           ON d.id = j.value AND d.project_id = ?1 WHERE d.id IS NULL)",
        params![project, ids],
        |row| row.get(0),
    )?;
    if missing_or_foreign {
        return Err(Error::NotFound);
    }
    let omitted_handoff: bool = db.query_row(
        "SELECT EXISTS (SELECT 1 FROM defect_handoffs h JOIN product_defects d ON d.id = h.defect_id
         WHERE d.project_id = ?1 AND h.release_version = ?2 AND h.defect_id NOT IN (SELECT value FROM json_each(?3)))",
        params![project, version, ids], |row| row.get(0),
    )?;
    if omitted_handoff {
        return Err(Error::Conflict(
            "release membership omits a known legacy handoff",
        ));
    }
    Ok(())
}

fn freeze_member(
    tx: &Transaction<'_>,
    regression: i64,
    defect: i64,
    project: &str,
    version: &str,
    now: i64,
) -> Result<(), Error> {
    let (task, attempt, source_proof, workspace, expectation, manifest, legacy):
        (i64, i64, String, String, String, String, Option<String>) = tx.query_row(
        "SELECT d.source_task_id, d.source_attempt_id, d.source_evidence_digest, d.source_workspace_id,
                d.expectation, d.manifest,
                CASE WHEN h.defect_id IS NOT NULL THEN json_object(
                    'release_version', h.release_version, 'recipient', h.recipient, 'due_at', h.due_at, 'reason', h.reason) END
         FROM product_defects d LEFT JOIN defect_handoffs h ON h.defect_id = d.id AND h.release_version = ?3
         WHERE d.id = ?1 AND d.project_id = ?2",
        params![defect, project, version],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)),
    )?;
    let (verification_task, result, reason) = if defects::replay_manifest_available(
        tx, project, &manifest,
    )? {
        tx.execute(
            "INSERT INTO tasks (project_id, source, external_id, objective, status, created_at, role_id, expectation, manifest)
             VALUES (?1, ?2, ?3, ?4, 'ready', ?5, ?6, ?7, ?8)",
            params![project, INTERNAL_SOURCE, format!("{regression}:{defect}"),
                format!("Replay defect {defect} on the sealed build of release {version}"),
                now, RoleId::Worker.as_str(), expectation, manifest],
        )?;
        let id = tx.last_insert_rowid();
        event(tx, id, None, "seal_member_issued", now)?;
        (Some(id), None, None)
    } else {
        (
            None,
            Some("unable_to_run"),
            Some("original_verification_asset_unavailable"),
        )
    };
    tx.execute(
        "UPDATE seal_regression_members
         SET source_task_id = ?3, source_attempt_id = ?4, source_evidence_digest = ?5, source_workspace_id = ?6,
             frozen_expectation = ?7, frozen_manifest = ?8, legacy_handoff = ?9, verification_task_id = ?10,
             result = ?11, result_reason = ?12, recorded_at = ?13
         WHERE regression_id = ?1 AND defect_id = ?2",
        params![regression, defect, task, attempt, source_proof, workspace, expectation, manifest, legacy,
            verification_task, result, reason, result.map(|_| now)],
    )?;
    Ok(())
}

fn read_regression(
    db: &Connection,
    project: &str,
    version: &str,
) -> Result<Option<SealRegression>, Error> {
    let row = db
        .query_row(
            "SELECT r.id, r.membership_revision, r.target_build_id, r.deployment_attempt_id,
                r.deployment_evidence_digest, r.sealed_at, r.sealed_by, p.enabled
         FROM seal_regressions r JOIN seal_regression_policies p ON p.project_id = r.project_id
         WHERE r.project_id = ?1 AND r.release_version = ?2",
            params![project, version],
            |row| {
                Ok(SealRegression {
                    id: row.get(0)?,
                    project_id: project.into(),
                    release_version: version.into(),
                    membership_revision: row.get(1)?,
                    target_build_id: row.get(2)?,
                    deployment_attempt_id: row.get(3)?,
                    deployment_evidence_digest: row.get(4)?,
                    sealed_at: row.get(5)?,
                    sealed_by: row.get(6)?,
                    enabled: row.get(7)?,
                    status: "membership_draft",
                    conclusion: None,
                    members: Vec::new(),
                })
            },
        )
        .optional()?;
    let Some(mut regression) = row else {
        return Ok(None);
    };
    let mut statement = db.prepare(
        "SELECT m.defect_id, m.source_task_id, m.source_attempt_id, m.source_evidence_digest, m.legacy_handoff,
                m.verification_task_id, m.verification_attempt_id, m.verification_evidence_digest,
                m.result, m.result_reason, m.recorded_at, t.status, t.blocked_reason, json_extract(m.frozen_expectation,'$.scenario'),
                (SELECT max(e.at) FROM events e WHERE e.task_id = t.id AND e.kind IN ('blocked','blocked_asset_withdrawn'))
         FROM seal_regression_members m LEFT JOIN tasks t ON t.id = m.verification_task_id
         WHERE m.regression_id = ?1 ORDER BY m.defect_id",
    )?;
    let mut rows = statement.query([regression.id])?;
    while let Some(row) = rows.next()? {
        let legacy: Option<String> = row.get(4)?;
        let mut result: Option<String> = row.get(8)?;
        let mut result_reason: Option<String> = row.get(9)?;
        let mut recorded_at: Option<i64> = row.get(10)?;
        let task_status: Option<String> = row.get(11)?;
        let blocked_reason: Option<String> = row.get(12)?;
        if result.is_none() && task_status.as_deref() == Some("blocked") {
            result = Some("unable_to_run".into());
            result_reason =
                Some(blocked_reason.unwrap_or_else(|| "verification_task_blocked".into()));
            recorded_at = row.get(14)?;
        }
        let requires_legacy_review =
            legacy.is_some() && result.as_deref().is_some_and(|r| r != "passed");
        regression.members.push(SealMember {
            defect_id: row.get(0)?,
            source_task_id: row.get(1)?,
            source_attempt_id: row.get(2)?,
            source_evidence_digest: row.get(3)?,
            legacy_handoff: legacy.as_deref().map(serde_json::from_str).transpose()?,
            verification_task_id: row.get(5)?,
            verification_attempt_id: row.get(6)?,
            verification_evidence_digest: row.get(7)?,
            result,
            result_reason,
            recorded_at,
            task_status,
            requires_legacy_review,
            scenario: row.get(13)?,
        });
    }
    if regression.sealed_at.is_some() {
        if regression
            .members
            .iter()
            .any(|member| member.result.is_none())
        {
            regression.status = if regression.enabled {
                "pending"
            } else {
                "paused"
            };
        } else {
            regression.status = "completed";
            regression.conclusion = Some(if regression.members.is_empty() {
                "no_defects"
            } else if regression
                .members
                .iter()
                .any(|member| member.result.as_deref() == Some("unable_to_run"))
            {
                "incomplete"
            } else if regression
                .members
                .iter()
                .any(|member| member.result.as_deref() == Some("still_reproduces"))
            {
                "still_reproduces"
            } else {
                "passed"
            });
        }
    }
    Ok(Some(regression))
}

pub(super) fn require_open_release(
    db: &Connection,
    project: &str,
    version: &str,
) -> Result<(), Error> {
    let sealed: bool = db.query_row(
        "SELECT EXISTS (SELECT 1 FROM seal_regressions WHERE project_id = ?1 AND release_version = ?2 AND sealed_at IS NOT NULL)",
        params![project, version], |r| r.get(0),
    )?;
    if sealed {
        return Err(Error::Conflict(
            "new legacy handoff cannot change a frozen sealed release",
        ));
    }
    Ok(())
}

pub(super) fn require_dispatchable(db: &Connection, task: i64) -> Result<(), Error> {
    let disabled: bool = db.query_row(
        "SELECT EXISTS (SELECT 1 FROM seal_regression_disabled_tasks WHERE task_id = ?1)",
        [task],
        |r| r.get(0),
    )?;
    if disabled {
        return Err(Error::Conflict(
            "sealed defect regression is disabled for this project",
        ));
    }
    Ok(())
}

pub(super) fn claim_context(db: &Connection, task: i64) -> Result<Option<SealContext>, Error> {
    Ok(db
        .query_row(
            "SELECT r.id, m.defect_id, m.source_task_id, m.source_attempt_id, r.target_build_id,
                json_extract(m.frozen_expectation, '$.scenario')
         FROM seal_regression_members m JOIN seal_regressions r ON r.id = m.regression_id
         WHERE m.verification_task_id = ?1",
            [task],
            |row| {
                Ok(SealContext {
                    regression_id: row.get(0)?,
                    defect_id: row.get(1)?,
                    source_task_id: row.get(2)?,
                    source_attempt_id: row.get(3)?,
                    target_build_id: row.get(4)?,
                    scenario: row.get(5)?,
                })
            },
        )
        .optional()?)
}

pub(super) fn capture_result(
    tx: &Transaction<'_>,
    directory: &Path,
    task: i64,
    attempt: i64,
    _outcome: &str,
    evidence: &[Evidence],
    now: i64,
) -> Result<(), Error> {
    let Some(context) = claim_context(tx, task)? else {
        return Ok(());
    };
    let [item] = evidence else {
        return Err(Error::Conflict(
            "sealed regression requires one observed artifact",
        ));
    };
    let (project, expectation, manifest, workspace): (String, String, String, String) = tx
        .query_row(
            "SELECT r.project_id, m.frozen_expectation, m.frozen_manifest, m.source_workspace_id
         FROM seal_regression_members m JOIN seal_regressions r ON r.id = m.regression_id
         WHERE m.verification_task_id = ?1",
            [task],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
    let source = defects::SealedSource {
        project: &project,
        expectation: &expectation,
        manifest: &manifest,
        original_workspace: &workspace,
    };
    let (result, reason) =
        defects::qualify_sealed_replay(tx, directory, &context, source, attempt, &item.digest)?;
    let updated = tx.execute(
        "UPDATE seal_regression_members SET verification_attempt_id = ?2, verification_evidence_digest = ?3,
             result = ?4, result_reason = ?5, recorded_at = ?6
         WHERE verification_task_id = ?1 AND result IS NULL",
        params![task, attempt, item.digest, result, reason, now],
    )?;
    if updated != 1 {
        return Err(Error::Conflict(
            "sealed regression result is already recorded",
        ));
    }
    event(tx, task, Some(attempt), "seal_member_result_recorded", now)
}
