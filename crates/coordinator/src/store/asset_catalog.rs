use std::path::Path;

use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use crate::{
    evidence::{self, digest, valid_digest},
    model::{Asset, Error, Evidence},
};

use super::{Store, block_withdrawn_ready_tasks, valid_text};

const REVISION_BY_ID: &str =
    "SELECT id, source_project_id, asset_id, version, digest, parent_revision_id,
         source_attempt_id, source_evidence_digest, applicable_scope, created_at,
         validation_reference, validated_at, withdrawal_reason, withdrawn_at
     FROM asset_catalog_revisions WHERE id = ?1";
const MAX_CONTENT_BYTES: usize = 64 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RegisterProject {
    organization_id: String,
    project_id: String,
    access_token: String,
}

#[derive(Serialize)]
pub(crate) struct Project {
    organization_id: String,
    project_id: String,
    registered_at: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RegisterRevision {
    pub(super) source_project_id: String,
    pub(super) asset_id: String,
    pub(super) version: String,
    pub(super) digest: String,
    pub(super) parent_version: Option<String>,
    pub(super) source_attempt_id: i64,
    pub(super) source_evidence_digest: String,
    pub(super) applicable_scope: String,
    pub(super) content: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct Revision {
    pub(super) id: i64,
    source_project_id: String,
    asset_id: String,
    version: String,
    digest: String,
    parent_revision_id: Option<i64>,
    source_attempt_id: i64,
    source_evidence_digest: String,
    applicable_scope: String,
    created_at: i64,
    validation_reference: Option<String>,
    validated_at: Option<i64>,
    withdrawal_reason: Option<String>,
    withdrawn_at: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Validate {
    reference: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Publish {
    target_project_id: String,
    authorization_reference: String,
}

#[derive(Serialize)]
pub(crate) struct Grant {
    revision_id: i64,
    target_project_id: String,
    authorization_reference: String,
    published_at: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Withdraw {
    reason: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Verify {
    applicable: bool,
    reference: String,
}

#[derive(Serialize)]
pub(crate) struct Verification {
    id: i64,
    revision_id: i64,
    target_project_id: String,
    applicable: bool,
    reference: String,
    verified_at: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Select {
    selection_key: String,
}

#[derive(Serialize)]
pub(crate) struct Selection {
    id: i64,
    project_id: String,
    revision_id: i64,
    asset_id: String,
    version: String,
    digest: String,
    verification_id: Option<i64>,
    selection_key: String,
    selected_at: i64,
    currently_available: bool,
}

#[derive(Serialize)]
pub(crate) struct ProjectRevision {
    id: i64,
    source_project_id: String,
    asset_id: String,
    version: String,
    digest: String,
    applicable_scope: String,
    state: &'static str,
    selectable: bool,
    content_available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<PrivateSource>,
}

#[derive(Serialize)]
pub(crate) struct Content {
    revision_id: i64,
    digest: String,
    content: String,
}

#[derive(Serialize)]
struct PrivateSource {
    parent_revision_id: Option<i64>,
    attempt_id: i64,
    evidence_digest: String,
}

impl Store {
    pub(crate) fn catalog_register_project(
        &mut self,
        input: RegisterProject,
        now: i64,
    ) -> Result<(Project, bool), Error> {
        if !valid_key(&input.organization_id)
            || !valid_key(&input.project_id)
            || !valid_token(&input.access_token)
        {
            return Err(Error::BadRequest(
                "invalid organization, project or project bearer",
            ));
        }
        let access = digest(input.access_token.as_bytes());
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let created = tx.execute(
            "INSERT INTO asset_catalog_projects (project_id, organization_id, access_digest, registered_at)
             VALUES (?1, ?2, ?3, ?4) ON CONFLICT DO NOTHING",
            params![input.project_id, input.organization_id, access, now],
        )? == 1;
        let (organization_id, current_access, registered_at): (String, String, i64) = tx.query_row(
            "SELECT organization_id, access_digest, registered_at FROM asset_catalog_projects WHERE project_id = ?1",
            [&input.project_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        ).optional()?.ok_or(Error::Conflict("project bearer is already assigned"))?;
        if input.organization_id != organization_id || !same_secret(&access, &current_access) {
            return Err(Error::Conflict(
                "project is already registered with different authority",
            ));
        }
        tx.commit()?;
        Ok((
            Project {
                organization_id,
                project_id: input.project_id,
                registered_at,
            },
            created,
        ))
    }

    pub(crate) fn catalog_register_revision(
        &mut self,
        input: RegisterRevision,
        now: i64,
    ) -> Result<(Revision, bool), Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let result = register_revision(&tx, &self.evidence_dir, input, now)?;
        tx.commit()?;
        Ok(result)
    }

    pub(crate) fn catalog_validate(
        &mut self,
        id: i64,
        input: Validate,
        now: i64,
    ) -> Result<Revision, Error> {
        validate_reference(&input.reference)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = revision(&tx, id)?;
        if current.withdrawn_at.is_some() {
            return Err(Error::Conflict("withdrawn revisions cannot be validated"));
        }
        if let Some(previous) = &current.validation_reference {
            return if previous == &input.reference {
                Ok(current)
            } else {
                Err(Error::Conflict("asset validation is already fixed"))
            };
        }
        tx.execute(
            "UPDATE asset_catalog_revisions SET validation_reference = ?1, validated_at = ?2 WHERE id = ?3",
            params![input.reference, now, id],
        )?;
        let result = revision(&tx, id)?;
        tx.commit()?;
        Ok(result)
    }

    pub(crate) fn catalog_publish(
        &mut self,
        id: i64,
        input: Publish,
        now: i64,
    ) -> Result<(Grant, bool), Error> {
        validate_reference(&input.authorization_reference)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = revision(&tx, id)?;
        if current.validated_at.is_none() || current.withdrawn_at.is_some() {
            return Err(Error::Conflict(
                "only validated active revisions can be published",
            ));
        }
        let origin = project_organization(&tx, &current.source_project_id)?;
        let target = project_organization(&tx, &input.target_project_id)?;
        if origin != target || current.source_project_id == input.target_project_id {
            return Err(Error::Conflict(
                "publication requires another project in the same organization",
            ));
        }
        let created = tx.execute(
            "INSERT INTO asset_catalog_grants (revision_id, target_project_id, authorization_reference, published_at)
             VALUES (?1, ?2, ?3, ?4) ON CONFLICT (revision_id, target_project_id) DO NOTHING",
            params![id, input.target_project_id, input.authorization_reference, now],
        )? == 1;
        let result = grant(&tx, id, &input.target_project_id)?.ok_or(Error::NotFound)?;
        if result.authorization_reference != input.authorization_reference {
            return Err(Error::Conflict(
                "publication already has a different authorization reference",
            ));
        }
        tx.commit()?;
        Ok((result, created))
    }

    pub(crate) fn catalog_withdraw(
        &mut self,
        id: i64,
        input: Withdraw,
        now: i64,
    ) -> Result<Revision, Error> {
        validate_reference(&input.reason)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = revision(&tx, id)?;
        if let Some(previous) = &current.withdrawal_reason {
            return if previous == &input.reason {
                Ok(current)
            } else {
                Err(Error::Conflict("withdrawal reason is already fixed"))
            };
        }
        tx.execute(
            "UPDATE asset_catalog_revisions SET withdrawal_reason = ?1, withdrawn_at = ?2 WHERE id = ?3",
            params![input.reason, now, id],
        )?;
        block_withdrawn_ready_tasks(&tx, now)?;
        let result = revision(&tx, id)?;
        tx.commit()?;
        Ok(result)
    }

    pub(crate) fn catalog_project_revision(
        &self,
        project: &str,
        bearer: &str,
        id: i64,
    ) -> Result<ProjectRevision, Error> {
        authorize_project(&self.db, project, bearer)?;
        let current = revision(&self.db, id)?;
        let owns_revision = current.source_project_id == project;
        if !owns_revision && grant(&self.db, id, project)?.is_none() {
            return Err(Error::NotFound);
        }
        let state = if current.withdrawn_at.is_some() {
            "withdrawn"
        } else if current.validated_at.is_some() {
            "validated"
        } else {
            "candidate"
        };
        let selectable = usable(&self.db, project, id)?;
        Ok(ProjectRevision {
            id,
            source_project_id: current.source_project_id,
            asset_id: current.asset_id,
            version: current.version,
            digest: current.digest,
            applicable_scope: current.applicable_scope,
            state,
            selectable,
            content_available: selectable
                && self.db.query_row(
                    "SELECT content IS NOT NULL FROM asset_catalog_revisions WHERE id = ?1",
                    [id],
                    |row| row.get::<_, bool>(0),
                )?,
            source: owns_revision.then(|| PrivateSource {
                parent_revision_id: current.parent_revision_id,
                attempt_id: current.source_attempt_id,
                evidence_digest: current.source_evidence_digest,
            }),
        })
    }

    pub(crate) fn catalog_content(
        &self,
        project: &str,
        bearer: &str,
        id: i64,
    ) -> Result<Content, Error> {
        authorize_project(&self.db, project, bearer)?;
        if !usable(&self.db, project, id)? {
            return Err(Error::NotFound);
        }
        let current = revision(&self.db, id)?;
        let content = stored_content(&self.db, id)?.ok_or(Error::NotFound)?;
        if content.len() > MAX_CONTENT_BYTES || digest(content.as_bytes()) != current.digest {
            return Err(Error::Conflict(
                "catalog asset content no longer matches its digest",
            ));
        }
        Ok(Content {
            revision_id: id,
            digest: current.digest,
            content,
        })
    }

    pub(crate) fn catalog_verify(
        &mut self,
        project: &str,
        bearer: &str,
        id: i64,
        input: Verify,
        now: i64,
    ) -> Result<(Verification, bool), Error> {
        validate_reference(&input.reference)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        authorize_project(&tx, project, bearer)?;
        grant(&tx, id, project)?.ok_or(Error::NotFound)?;
        let current = revision(&tx, id)?;
        if current.withdrawn_at.is_some() {
            return Err(Error::Conflict("withdrawn revisions cannot be verified"));
        }
        let created = tx.execute(
            "INSERT INTO asset_catalog_verifications (revision_id, target_project_id, applicable, reference, verified_at)
             VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT (revision_id, target_project_id, applicable, reference) DO NOTHING",
            params![id, project, input.applicable, input.reference, now],
        )? == 1;
        let verification = tx.query_row(
            "SELECT id, revision_id, target_project_id, applicable, reference, verified_at
             FROM asset_catalog_verifications WHERE revision_id = ?1 AND target_project_id = ?2
                 AND applicable = ?3 AND reference = ?4",
            params![id, project, input.applicable, input.reference],
            |row| {
                Ok(Verification {
                    id: row.get(0)?,
                    revision_id: row.get(1)?,
                    target_project_id: row.get(2)?,
                    applicable: row.get(3)?,
                    reference: row.get(4)?,
                    verified_at: row.get(5)?,
                })
            },
        )?;
        tx.commit()?;
        Ok((verification, created))
    }

    pub(crate) fn catalog_select(
        &mut self,
        project: &str,
        bearer: &str,
        id: i64,
        input: Select,
        now: i64,
    ) -> Result<(Selection, bool), Error> {
        if !valid_text(&input.selection_key, 256) {
            return Err(Error::BadRequest("selection_key must be nonempty"));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        authorize_project(&tx, project, bearer)?;
        let existing: Option<i64> = tx.query_row(
            "SELECT id FROM asset_catalog_selections WHERE project_id = ?1 AND selection_key = ?2",
            params![project, input.selection_key],
            |row| row.get(0),
        ).optional()?;
        if let Some(existing) = existing {
            let prior = selection(&tx, project, existing)?;
            return if prior.revision_id == id {
                Ok((prior, false))
            } else {
                Err(Error::Conflict(
                    "selection key is bound to another revision",
                ))
            };
        }
        let current = revision(&tx, id)?;
        let verification_id = if current.source_project_id == project {
            None
        } else {
            grant(&tx, id, project)?.ok_or(Error::NotFound)?;
            let latest: Option<i64> = tx.query_row(
                "SELECT id FROM asset_catalog_verifications WHERE target_project_id = ?1 AND revision_id = ?2
                 ORDER BY id DESC LIMIT 1",
                params![project, id], |row| row.get(0),
            ).optional()?;
            latest
        };
        if !usable(&tx, project, id)? {
            return Err(Error::Conflict(
                "asset revision is unavailable or lacks applicable verification",
            ));
        }
        tx.execute(
            "INSERT INTO asset_catalog_selections (project_id, revision_id, verification_id, selection_key, selected_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![project, id, verification_id, input.selection_key, now],
        )?;
        let created = selection(&tx, project, tx.last_insert_rowid())?;
        tx.commit()?;
        Ok((created, true))
    }

    pub(crate) fn catalog_selection(
        &self,
        project: &str,
        bearer: &str,
        id: i64,
    ) -> Result<Selection, Error> {
        authorize_project(&self.db, project, bearer)?;
        selection(&self.db, project, id)
    }
}

pub(super) fn register_revision(
    tx: &rusqlite::Transaction<'_>,
    evidence_dir: &Path,
    input: RegisterRevision,
    now: i64,
) -> Result<(Revision, bool), Error> {
    if !valid_key(&input.asset_id)
        || !valid_key(&input.version)
        || !valid_digest(&input.digest)
        || !valid_digest(&input.source_evidence_digest)
        || !valid_text(&input.applicable_scope, 4096)
        || input.source_attempt_id <= 0
    {
        return Err(Error::BadRequest("invalid asset revision fields"));
    }
    if let Some(content) = &input.content {
        if content.is_empty()
            || content.len() > MAX_CONTENT_BYTES
            || content.contains('\0')
            || digest(content.as_bytes()) != input.digest
        {
            return Err(Error::BadRequest(
                "asset content must be bounded UTF-8 with its registered digest",
            ));
        }
    }
    project_organization(tx, &input.source_project_id)?;
    let parent = input
        .parent_version
        .as_ref()
        .map(|version| {
            natural_revision(tx, &input.source_project_id, &input.asset_id, version)?.ok_or(
                Error::Conflict("parent revision must belong to the same source asset"),
            )
        })
        .transpose()?;
    if let Some(id) = natural_revision(
        tx,
        &input.source_project_id,
        &input.asset_id,
        &input.version,
    )? {
        let current = revision(tx, id)?;
        if current.digest != input.digest
            || current.parent_revision_id != parent
            || current.source_attempt_id != input.source_attempt_id
            || current.source_evidence_digest != input.source_evidence_digest
            || current.applicable_scope != input.applicable_scope
            || stored_content(tx, id)? != input.content
        {
            return Err(Error::Conflict("asset revision is immutable"));
        }
        return Ok((current, false));
    }
    if parent.is_none() && tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM asset_catalog_revisions WHERE source_project_id = ?1 AND asset_id = ?2)",
        params![input.source_project_id, input.asset_id],
        |row| row.get::<_, bool>(0),
    )? {
        return Err(Error::Conflict("later asset revisions require a parent from the source asset"));
    }
    validate_source(tx, evidence_dir, &input)?;
    tx.execute(
        "INSERT INTO asset_catalog_revisions
         (source_project_id, asset_id, version, digest, parent_revision_id,
          source_attempt_id, source_evidence_digest, applicable_scope, created_at, content)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            input.source_project_id,
            input.asset_id,
            input.version,
            input.digest,
            parent,
            input.source_attempt_id,
            input.source_evidence_digest,
            input.applicable_scope,
            now,
            input.content,
        ],
    )?;
    let created = revision(tx, tx.last_insert_rowid())?;
    Ok((created, true))
}

pub(crate) fn catalog_manifest_usable(
    db: &Connection,
    project: &str,
    assets: &[Asset],
) -> Result<bool, Error> {
    for asset in assets {
        let unavailable: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM asset_catalog_revisions
                     WHERE (asset_id = ?1 AND version = ?2) OR digest = ?3)
             AND NOT EXISTS(SELECT 1 FROM asset_catalog_assignable WHERE asset_id = ?1 AND version = ?2
                 AND digest = ?3 AND project_id = ?4)",
            params![asset.id, asset.version, asset.digest, project], |row| row.get(0),
        )?;
        if unavailable {
            return Ok(false);
        }
    }
    Ok(true)
}

fn revision(db: &Connection, id: i64) -> Result<Revision, Error> {
    db.query_row(REVISION_BY_ID, [id], |row| {
        Ok(Revision {
            id: row.get(0)?,
            source_project_id: row.get(1)?,
            asset_id: row.get(2)?,
            version: row.get(3)?,
            digest: row.get(4)?,
            parent_revision_id: row.get(5)?,
            source_attempt_id: row.get(6)?,
            source_evidence_digest: row.get(7)?,
            applicable_scope: row.get(8)?,
            created_at: row.get(9)?,
            validation_reference: row.get(10)?,
            validated_at: row.get(11)?,
            withdrawal_reason: row.get(12)?,
            withdrawn_at: row.get(13)?,
        })
    })
    .optional()?
    .ok_or(Error::NotFound)
}

fn natural_revision(
    db: &Connection,
    project: &str,
    asset: &str,
    version: &str,
) -> Result<Option<i64>, Error> {
    Ok(db.query_row(
        "SELECT id FROM asset_catalog_revisions WHERE source_project_id = ?1 AND asset_id = ?2 AND version = ?3",
        params![project, asset, version], |row| row.get(0),
    ).optional()?)
}

fn stored_content(db: &Connection, id: i64) -> Result<Option<String>, Error> {
    Ok(db.query_row(
        "SELECT content FROM asset_catalog_revisions WHERE id = ?1",
        [id],
        |row| row.get(0),
    )?)
}

fn grant(db: &Connection, id: i64, project: &str) -> Result<Option<Grant>, Error> {
    Ok(db.query_row(
        "SELECT revision_id, target_project_id, authorization_reference, published_at FROM asset_catalog_grants
         WHERE revision_id = ?1 AND target_project_id = ?2",
        params![id, project],
        |row| Ok(Grant { revision_id: row.get(0)?, target_project_id: row.get(1)?,
            authorization_reference: row.get(2)?, published_at: row.get(3)? }),
    ).optional()?)
}

fn selection(db: &Connection, project: &str, id: i64) -> Result<Selection, Error> {
    db.query_row(
        "SELECT s.id, s.project_id, s.revision_id, r.asset_id, r.version, r.digest, s.verification_id,
            s.selection_key, s.selected_at,
            EXISTS(SELECT 1 FROM asset_catalog_assignable u
                WHERE u.project_id = s.project_id AND u.revision_id = s.revision_id
                AND (s.verification_id IS NULL OR s.verification_id = (
                    SELECT v.id FROM asset_catalog_verifications v
                    WHERE v.revision_id = s.revision_id AND v.target_project_id = s.project_id
                    ORDER BY v.id DESC LIMIT 1
                )))
         FROM asset_catalog_selections s JOIN asset_catalog_revisions r ON r.id = s.revision_id
         WHERE s.project_id = ?1 AND s.id = ?2",
        params![project, id],
        |row: &Row<'_>| Ok(Selection {
            id: row.get(0)?, project_id: row.get(1)?, revision_id: row.get(2)?, asset_id: row.get(3)?,
            version: row.get(4)?, digest: row.get(5)?, verification_id: row.get(6)?,
            selection_key: row.get(7)?, selected_at: row.get(8)?, currently_available: row.get(9)?,
        }),
    ).optional()?.ok_or(Error::NotFound)
}

fn usable(db: &Connection, project: &str, id: i64) -> Result<bool, Error> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM asset_catalog_usable WHERE project_id = ?1 AND revision_id = ?2)",
        params![project, id], |row| row.get(0),
    )?)
}

fn validate_source(
    db: &Connection,
    evidence_dir: &Path,
    input: &RegisterRevision,
) -> Result<(), Error> {
    let (references, size): (String, i64) = db.query_row(
        "SELECT a.evidence, e.size_bytes FROM attempts a JOIN tasks t ON t.id = a.task_id
         JOIN evidence_uploads e ON e.attempt_id = a.id AND e.digest = ?1
         WHERE a.id = ?2 AND t.project_id = ?3 AND a.status = 'submitted' AND a.evidence IS NOT NULL",
        params![input.source_evidence_digest, input.source_attempt_id, input.source_project_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    ).optional()?.ok_or(Error::Conflict("source evidence is not registered to a submitted source attempt"))?;
    let items: Vec<Evidence> = serde_json::from_str(&references)?;
    let item = items
        .iter()
        .find(|item| item.digest == input.source_evidence_digest)
        .ok_or(Error::Conflict(
            "source evidence is outside the submitted source findings",
        ))?;
    evidence::verify(
        evidence_dir,
        input.source_attempt_id,
        item,
        usize::try_from(size).map_err(|_| Error::Conflict("invalid source evidence size"))?,
    )
}

fn project_organization(db: &Connection, project: &str) -> Result<String, Error> {
    db.query_row(
        "SELECT organization_id FROM asset_catalog_projects WHERE project_id = ?1",
        [project],
        |row| row.get(0),
    )
    .optional()?
    .ok_or(Error::NotFound)
}

fn authorize_project(db: &Connection, project: &str, bearer: &str) -> Result<(), Error> {
    if !valid_token(bearer) {
        return Err(Error::NotFound);
    }
    let expected: String = db
        .query_row(
            "SELECT access_digest FROM asset_catalog_projects WHERE project_id = ?1",
            [project],
            |row| row.get(0),
        )
        .optional()?
        .ok_or(Error::NotFound)?;
    if !same_secret(&expected, &digest(bearer.as_bytes())) {
        return Err(Error::NotFound);
    }
    Ok(())
}

fn same_secret(left: &str, right: &str) -> bool {
    left.len() == right.len()
        && left
            .bytes()
            .zip(right.bytes())
            .fold(0, |difference, (a, b)| difference | (a ^ b))
            == 0
}

fn valid_token(token: &str) -> bool {
    (24..=512).contains(&token.len()) && token.bytes().all(|byte| byte.is_ascii_graphic())
}

fn valid_key(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'+'))
}

fn validate_reference(value: &str) -> Result<(), Error> {
    if !valid_text(value, 2048) {
        return Err(Error::BadRequest("invalid or missing asset reference"));
    }
    Ok(())
}
