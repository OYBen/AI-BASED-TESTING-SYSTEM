use std::path::Path;

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    evidence,
    model::{Error, Evidence, Fence, RoleId},
};

use super::{
    Store,
    asset_catalog::{RegisterRevision, register_revision},
    event, fenced_attempt, require_active, valid_text,
};

pub(crate) const INTERNAL_SOURCE: &str = "coordinator-asset-workflow";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Create {
    request_key: String,
    asset_id: String,
    version: String,
    parent_version: Option<String>,
    applicable_scope: String,
    source_evidence_digest: String,
}

#[derive(Deserialize)]
pub(crate) struct InputAccess {
    #[serde(flatten)]
    fence: Fence,
    workspace_id: String,
}

#[derive(Serialize)]
pub(crate) struct AssetTask {
    id: i64,
    task_id: i64,
    project_id: String,
    request_key: String,
    #[serde(flatten)]
    specification: Specification,
    #[serde(skip)]
    source_workspace_id: String,
    created_at: i64,
    task_status: String,
    task_outcome: Option<String>,
    candidate_attempt_id: Option<i64>,
    candidate_evidence_digest: Option<String>,
    catalog_revision_id: Option<i64>,
    candidate_status: String,
}

#[derive(Deserialize, Serialize, PartialEq, Eq)]
struct Specification {
    review_id: i64,
    source_task_id: i64,
    source_attempt_id: i64,
    source_evidence_digest: String,
    source_outcome: String,
    asset_id: String,
    version: String,
    parent_version: Option<String>,
    applicable_scope: String,
}

#[derive(Deserialize)]
struct Report {
    schema_version: i64,
    execution_kind: String,
    task_id: i64,
    project_id: String,
    attempt_id: i64,
    generation: i64,
    role_id: String,
    workspace_id: String,
    business_execution_performed: bool,
    outcome: String,
    observations: Extraction,
}

#[derive(Deserialize)]
struct Extraction {
    specification: Specification,
    candidate: Candidate,
}

#[derive(Deserialize)]
struct Candidate {
    format: String,
    review_status: String,
    digest: String,
    content: String,
    source_build_id: String,
    source_observation: String,
}

struct ArchivedEvidence {
    project_id: String,
    task_id: i64,
    attempt_id: i64,
    workspace_id: String,
    outcome: String,
    evidence: Vec<Evidence>,
}

impl Store {
    pub(crate) fn create_asset_task(
        &mut self,
        review: i64,
        input: Create,
        now: i64,
    ) -> Result<(AssetTask, bool), Error> {
        if !valid_key(&input.request_key)
            || !valid_key(&input.asset_id)
            || !valid_key(&input.version)
            || input
                .parent_version
                .as_ref()
                .is_some_and(|version| !valid_key(version))
            || !evidence::valid_digest(&input.source_evidence_digest)
            || !valid_text(&input.applicable_scope, 4096)
        {
            return Err(Error::BadRequest("invalid asset extraction specification"));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(existing_id) = tx
            .query_row(
                "SELECT id FROM asset_tasks WHERE review_id = ?1 AND request_key = ?2",
                params![review, input.request_key],
                |row| row.get(0),
            )
            .optional()?
        {
            let existing = asset_task(&tx, existing_id)?;
            let spec = &existing.specification;
            if spec.asset_id != input.asset_id
                || spec.version != input.version
                || spec.parent_version != input.parent_version
                || spec.source_evidence_digest != input.source_evidence_digest
                || spec.applicable_scope != input.applicable_scope
            {
                return Err(Error::Conflict(
                    "asset extraction request key is already used with different content",
                ));
            }
            return Ok((existing, false));
        }

        let source = archived_evidence(&tx, review)?;
        let source_item = source
            .evidence
            .iter()
            .find(|item| item.digest == input.source_evidence_digest)
            .ok_or(Error::NotFound)?;
        read_evidence(&tx, &self.evidence_dir, source.attempt_id, source_item)?;
        check_revision_slot(&tx, &source.project_id, &input)?;
        let specification = Specification {
            review_id: review,
            source_task_id: source.task_id,
            source_attempt_id: source.attempt_id,
            source_evidence_digest: input.source_evidence_digest,
            source_outcome: source.outcome,
            asset_id: input.asset_id,
            version: input.version,
            parent_version: input.parent_version,
            applicable_scope: input.applicable_scope,
        };
        let manifest = json!({
            "digest": evidence::digest(b"[]"),
            "assets": [],
        });
        tx.execute(
            "INSERT INTO tasks (project_id, source, external_id, objective, created_at, status, expectation, manifest, role_id)
             VALUES (?1, ?2, ?3, 'Extract a pending refund verification asset from archived evidence', ?4, 'ready', ?5, ?6, 'test-asset')",
            params![
                source.project_id, INTERNAL_SOURCE, format!("review-{review}-{}", input.request_key), now,
                serde_json::to_string(&specification)?, serde_json::to_string(&manifest)?,
            ],
        )?;
        let task_id = tx.last_insert_rowid();
        tx.execute(
            "INSERT INTO asset_tasks (review_id, task_id, project_id, request_key, source_task_id, source_attempt_id,
                     source_evidence_digest, source_outcome, source_workspace_id, asset_id, version, parent_version,
                     applicable_scope, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                review, task_id, source.project_id, input.request_key, specification.source_task_id,
                specification.source_attempt_id, specification.source_evidence_digest, specification.source_outcome,
                source.workspace_id, specification.asset_id, specification.version, specification.parent_version,
                specification.applicable_scope, now,
            ],
        )?;
        let asset_id = tx.last_insert_rowid();
        event(&tx, task_id, None, "asset_extraction_ready", now)?;
        let created = asset_task(&tx, asset_id)?;
        tx.commit()?;
        Ok((created, true))
    }

    pub(crate) fn asset_task(&self, id: i64) -> Result<AssetTask, Error> {
        asset_task(&self.db, id)
    }

    pub(crate) fn asset_candidate(&self, id: i64) -> Result<Vec<u8>, Error> {
        let task = asset_task(&self.db, id)?;
        let attempt = task.candidate_attempt_id.ok_or(Error::NotFound)?;
        let digest = task.candidate_evidence_digest.ok_or(Error::NotFound)?;
        let candidate = Evidence {
            reference: format!("{digest}.json"),
            digest,
        };
        read_evidence(&self.db, &self.evidence_dir, attempt, &candidate)
    }

    pub(crate) fn asset_input(
        &mut self,
        attempt_id: i64,
        digest: &str,
        access: InputAccess,
        now: i64,
    ) -> Result<Vec<u8>, Error> {
        if !evidence::valid_digest(digest) || !valid_key(&access.workspace_id) {
            return Err(Error::BadRequest(
                "invalid archived asset evidence or workspace identifier",
            ));
        }
        if access.fence.role_id != Some(RoleId::Asset) {
            return Err(Error::Conflict(
                "asset evidence requires a test-asset fence",
            ));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let attempt = fenced_attempt(&tx, attempt_id, &access.fence)?;
        require_active(&attempt, now, &["running"])?;
        let link = task_link(&tx, attempt.task_id)?.ok_or(Error::NotFound)?;
        let (project, actual_workspace): (String, Option<String>) = tx.query_row(
            "SELECT t.project_id, a.workspace_id FROM attempts a JOIN tasks t ON t.id = a.task_id
             WHERE a.id = ?1 AND a.role_id = 'test-asset' AND t.role_id = 'test-asset'",
            [attempt_id], |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional()?.ok_or(Error::NotFound)?;
        if actual_workspace.as_deref() != Some(access.workspace_id.as_str())
            || project != link.project_id
        {
            return Err(Error::Conflict(
                "asset evidence is outside the active attempt workspace",
            ));
        }
        require_separate_workspace(&link, actual_workspace.as_deref())?;
        let spec = &link.specification;
        if digest != spec.source_evidence_digest {
            return Err(Error::NotFound);
        }
        let source = archived_evidence(&tx, spec.review_id)?;
        if source.project_id != link.project_id
            || source.task_id != spec.source_task_id
            || source.attempt_id != spec.source_attempt_id
            || source.workspace_id != link.source_workspace_id
            || source.outcome != spec.source_outcome
        {
            return Err(Error::Conflict("archived source binding changed"));
        }
        let item = source
            .evidence
            .iter()
            .find(|item| item.digest == digest)
            .ok_or(Error::NotFound)?;
        let bytes = read_evidence(&tx, &self.evidence_dir, source.attempt_id, item)?;
        require_active(&attempt, crate::unix_seconds()?, &["running"])?;
        tx.execute(
            "INSERT INTO asset_task_reads (attempt_id, asset_task_id, workspace_id, source_evidence_digest, read_at)
             VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT (attempt_id) DO NOTHING",
            params![attempt_id, link.id, access.workspace_id, digest, now],
        )?;
        tx.commit()?;
        Ok(bytes)
    }
}

pub(super) fn check_workspace(
    tx: &Transaction<'_>,
    task_id: i64,
    workspace_id: Option<&str>,
) -> Result<(), Error> {
    if let Some(link) = task_link(tx, task_id)? {
        require_separate_workspace(&link, workspace_id)?;
    }
    Ok(())
}

pub(super) fn capture_candidate(
    tx: &Transaction<'_>,
    evidence_dir: &Path,
    task_id: i64,
    attempt_id: i64,
    outcome: &str,
    items: &[Evidence],
    now: i64,
) -> Result<(), Error> {
    let Some(link) = task_link(tx, task_id)? else {
        return Ok(());
    };
    if outcome != "passed" {
        return Ok(());
    }
    let [item] = items else {
        return Err(Error::Conflict(
            "asset extraction requires one independent candidate artifact",
        ));
    };
    let (generation, workspace): (i64, Option<String>) = tx
        .query_row(
            "SELECT generation, workspace_id FROM attempts WHERE id = ?1 AND task_id = ?2
         AND role_id = 'test-asset' AND status = 'submitted'",
            params![attempt_id, task_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?
        .ok_or(Error::Conflict(
            "candidate role execution was not submitted",
        ))?;
    require_separate_workspace(&link, workspace.as_deref())?;
    let spec = &link.specification;
    if item.digest == spec.source_evidence_digest {
        return Err(Error::Conflict(
            "candidate artifact must differ from the original archived evidence",
        ));
    }
    let input_read: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM asset_task_reads
         WHERE attempt_id = ?1 AND asset_task_id = ?2 AND workspace_id = ?3 AND source_evidence_digest = ?4)",
        params![attempt_id, link.id, workspace, spec.source_evidence_digest],
        |row| row.get(0),
    )?;
    if !input_read {
        return Err(Error::Conflict(
            "candidate attempt did not read its frozen evidence",
        ));
    }
    let bytes = read_evidence(tx, evidence_dir, attempt_id, item)?;
    let report: Report = serde_json::from_slice(&bytes)
        .map_err(|_| Error::BadRequest("invalid asset candidate evidence schema"))?;
    let candidate = report.observations.candidate;
    if report.schema_version != 1
        || report.execution_kind != "refund_asset_candidate"
        || report.task_id != task_id
        || report.attempt_id != attempt_id
        || report.generation != generation
        || report.project_id != link.project_id
        || report.role_id != "test-asset"
        || workspace.as_deref() != Some(report.workspace_id.as_str())
        || report.business_execution_performed
        || report.outcome != outcome
        || report.observations.specification != *spec
        || candidate.format != "text/markdown"
        || candidate.review_status != "pending_review"
        || candidate.source_observation != spec.source_outcome
        || !valid_key(&candidate.source_build_id)
        || !candidate
            .content
            .starts_with("# Refund receipt observation\n")
        || evidence::digest(candidate.content.as_bytes()) != candidate.digest
    {
        return Err(Error::Conflict(
            "asset candidate does not match its frozen task binding",
        ));
    }

    let (revision, _) = register_revision(
        tx,
        evidence_dir,
        RegisterRevision {
            source_project_id: link.project_id,
            asset_id: spec.asset_id.clone(),
            version: spec.version.clone(),
            digest: candidate.digest,
            parent_version: spec.parent_version.clone(),
            source_attempt_id: attempt_id,
            source_evidence_digest: item.digest.clone(),
            applicable_scope: spec.applicable_scope.clone(),
            content: Some(candidate.content),
        },
        now,
    )?;
    tx.execute(
        "UPDATE asset_tasks SET candidate_attempt_id = ?1, candidate_evidence_digest = ?2, catalog_revision_id = ?3
         WHERE id = ?4 AND catalog_revision_id IS NULL",
        params![attempt_id, item.digest, revision.id, link.id],
    )?;
    event(
        tx,
        task_id,
        Some(attempt_id),
        "asset_candidate_pending_review",
        now,
    )
}

fn asset_task(db: &Connection, id: i64) -> Result<AssetTask, Error> {
    db.query_row(
        "SELECT a.id, a.task_id, a.project_id, a.request_key, a.review_id, a.source_task_id, a.source_attempt_id,
             a.source_evidence_digest, a.source_outcome, a.asset_id, a.version, a.parent_version, a.applicable_scope,
             a.source_workspace_id, a.created_at, t.status, t.outcome,
             a.candidate_attempt_id, a.candidate_evidence_digest, a.catalog_revision_id,
             CASE WHEN r.id IS NULL THEN 'not_generated'
                  WHEN r.withdrawn_at IS NOT NULL THEN 'withdrawn'
                  WHEN r.validated_at IS NOT NULL THEN 'validated'
                  ELSE 'pending_review' END
         FROM asset_tasks a JOIN tasks t ON t.id = a.task_id
         LEFT JOIN asset_catalog_revisions r ON r.id = a.catalog_revision_id WHERE a.id = ?1",
        [id], |row| Ok(AssetTask {
            id: row.get(0)?, task_id: row.get(1)?, project_id: row.get(2)?, request_key: row.get(3)?,
            specification: Specification {
                review_id: row.get(4)?, source_task_id: row.get(5)?, source_attempt_id: row.get(6)?,
                source_evidence_digest: row.get(7)?, source_outcome: row.get(8)?, asset_id: row.get(9)?,
                version: row.get(10)?, parent_version: row.get(11)?, applicable_scope: row.get(12)?,
            },
            source_workspace_id: row.get(13)?, created_at: row.get(14)?, task_status: row.get(15)?,
            task_outcome: row.get(16)?, candidate_attempt_id: row.get(17)?, candidate_evidence_digest: row.get(18)?,
            catalog_revision_id: row.get(19)?, candidate_status: row.get(20)?,
        }),
    ).optional()?.ok_or(Error::NotFound)
}

fn task_link(db: &Connection, task: i64) -> Result<Option<AssetTask>, Error> {
    let id = db
        .query_row(
            "SELECT id FROM asset_tasks WHERE task_id = ?1",
            [task],
            |row| row.get(0),
        )
        .optional()?;
    id.map(|id| asset_task(db, id)).transpose()
}

fn archived_evidence(db: &Connection, id: i64) -> Result<ArchivedEvidence, Error> {
    let (project, task, attempt, workspace, outcome, refs, status): (String, i64, i64, String, String, String, String) =
        db.query_row(
            "SELECT r.project_id, r.source_task_id, r.source_attempt_id, r.source_workspace_id, r.source_outcome,
                     r.source_evidence, r.status
             FROM reviews r JOIN tasks t ON t.id = r.source_task_id
             JOIN attempts a ON a.id = r.source_attempt_id AND a.task_id = t.id
             WHERE r.id = ?1 AND t.project_id = r.project_id AND a.role_id = 'test-worker'
                 AND a.status = 'submitted' AND a.workspace_id = r.source_workspace_id",
            [id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?)),
        ).optional()?.ok_or(Error::NotFound)?;
    if status != "archived" {
        return Err(Error::Conflict(
            "only archived evidence can start an asset extraction",
        ));
    }
    Ok(ArchivedEvidence {
        project_id: project,
        task_id: task,
        attempt_id: attempt,
        workspace_id: workspace,
        outcome,
        evidence: serde_json::from_str(&refs)?,
    })
}

fn read_evidence(
    db: &Connection,
    directory: &Path,
    attempt: i64,
    item: &Evidence,
) -> Result<Vec<u8>, Error> {
    let size: Option<i64> = db
        .query_row(
            "SELECT size_bytes FROM evidence_uploads WHERE attempt_id = ?1 AND digest = ?2",
            params![attempt, item.digest],
            |row| row.get(0),
        )
        .optional()?;
    let size = size
        .and_then(|value| usize::try_from(value).ok())
        .ok_or(Error::Conflict("asset extraction evidence is unavailable"))?;
    evidence::read(directory, attempt, item, size)
}

fn require_separate_workspace(link: &AssetTask, workspace_id: Option<&str>) -> Result<(), Error> {
    if workspace_id
        .is_none_or(|workspace| !valid_key(workspace) || workspace == link.source_workspace_id)
    {
        return Err(Error::Conflict(
            "asset extraction requires an independent workspace",
        ));
    }
    Ok(())
}

fn check_revision_slot(db: &Connection, project: &str, input: &Create) -> Result<(), Error> {
    let registered: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM asset_catalog_projects WHERE project_id = ?1)",
        [project],
        |row| row.get(0),
    )?;
    if !registered {
        return Err(Error::Conflict(
            "source project is not registered in the asset catalog",
        ));
    }
    let occupied: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM asset_catalog_revisions WHERE source_project_id = ?1 AND asset_id = ?2 AND version = ?3)
             OR EXISTS(SELECT 1 FROM asset_tasks WHERE project_id = ?1 AND asset_id = ?2 AND version = ?3)",
        params![project, input.asset_id, input.version], |row| row.get(0),
    )?;
    if occupied {
        return Err(Error::Conflict(
            "asset version is already registered or reserved",
        ));
    }
    let compatible_parent: bool = db.query_row(
        "SELECT CASE WHEN ?3 IS NULL THEN NOT EXISTS(
              SELECT 1 FROM asset_catalog_revisions WHERE source_project_id = ?1 AND asset_id = ?2)
         ELSE EXISTS(
              SELECT 1 FROM asset_catalog_revisions WHERE source_project_id = ?1 AND asset_id = ?2 AND version = ?3)
         END",
        params![project, input.asset_id, input.parent_version], |row| row.get(0),
    )?;
    if !compatible_parent {
        return Err(Error::Conflict(
            "asset lineage requires an existing parent from the same source asset",
        ));
    }
    Ok(())
}

fn valid_key(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'+'))
}
