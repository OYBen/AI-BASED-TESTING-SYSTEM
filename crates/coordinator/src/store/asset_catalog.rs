use std::path::Path;

use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    evidence::{self, digest, valid_digest},
    model::{Asset, Error, Evidence},
};

use super::{
    Store, block_withdrawn_ready_tasks, valid_text,
    workspace_business_duties::{BusinessDutyTarget, DutyAuthority, consume_business_duty, require_business_duty},
    workspace_duty_appointments::active_person,
    workspace_memberships::is_authoritative,
    workspace_project_duties::{ProjectDutyTarget, consume_project_duty, require_project_duty},
};

const REVISION_BY_ID: &str =
    "SELECT id, source_project_id, asset_id, version, digest, parent_revision_id,
         source_attempt_id, source_evidence_digest, applicable_scope, created_at,
         validation_reference, validated_at, withdrawal_reason, withdrawn_at
     FROM asset_catalog_revisions WHERE id = ?1";
const MAX_CONTENT_BYTES: usize = 64 * 1024;
pub(super) const SHARE_PUBLISH: &str = "workspace.asset.share.publish";
pub(super) const SHARE_ADOPT: &str = "workspace.asset.share.adopt";
const CROSS_SPACE_DENIED: Error =
    Error::Forbidden("跨工作空间选版需要源端发布及目标采用的具名专项授权");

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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CrossSpacePublish {
    target_workspace_id: String,
    target_project_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CrossSpaceAdopt {
    selection_key: String,
    verification_reference: String,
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
        require_catalog_write_scope(&tx, id, &input.target_project_id)?;
        let result = publish_revision(
            &tx,
            id,
            &input.target_project_id,
            &input.authorization_reference,
            now,
        )?;
        tx.commit()?;
        Ok(result)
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
        let result = withdraw_revision(&tx, id, &input.reason, now)?;
        tx.commit()?;
        Ok(result)
    }

    pub(crate) fn catalog_project_revisions(
        &self,
        project: &str,
        bearer: &str,
    ) -> Result<Vec<ProjectRevision>, Error> {
        authorize_project(&self.db, project, bearer, "asset.catalog.read")?;
        let mut statement = self.db.prepare(
            "SELECT r.id FROM asset_catalog_revisions r WHERE r.source_project_id=?1
             OR EXISTS (SELECT 1 FROM asset_catalog_grants g WHERE g.revision_id=r.id
             AND g.target_project_id=?1) ORDER BY r.id DESC LIMIT 100",
        )?;
        let ids = statement.query_map([project], |row| row.get(0))?;
        ids.map(|id| self.catalog_project_revision(project, bearer, id?))
            .collect()
    }

    pub(crate) fn catalog_project_revision(
        &self,
        project: &str,
        bearer: &str,
        id: i64,
    ) -> Result<ProjectRevision, Error> {
        authorize_project(&self.db, project, bearer, "asset.catalog.read")?;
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
        authorize_project(&self.db, project, bearer, "asset.catalog.read")?;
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
        authorize_project(&tx, project, bearer, "asset.catalog.verify")?;
        require_catalog_write_scope(&tx, id, project)?;
        let result = verify_for_project(&tx, project, id, input, now)?;
        tx.commit()?;
        Ok(result)
    }

    pub(crate) fn catalog_select(
        &mut self,
        project: &str,
        bearer: &str,
        id: i64,
        input: Select,
        now: i64,
    ) -> Result<(Selection, bool), Error> {
        validate_selection_key(&input.selection_key)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        authorize_project(&tx, project, bearer, "asset.catalog.select")?;
        require_catalog_write_scope(&tx, id, project)?;
        let result = select_for_project(&tx, project, id, input, now)?;
        tx.commit()?;
        Ok(result)
    }

    pub(crate) fn publish_cross_space_asset(
        &mut self,
        actor: &str,
        source_workspace: &str,
        id: i64,
        input: CrossSpacePublish,
        now: i64,
    ) -> Result<(Grant, bool), Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        require_cross_space_mode(&tx)?;
        active_person(&tx, actor)?;
        let context = cross_space_asset(
            &tx,
            &input.target_workspace_id,
            &input.target_project_id,
            id,
        )?;
        if source_workspace != context.source_workspace {
            return Err(Error::NotFound);
        }
        super::workspace_auth::require_workspace_permission(
            &tx,
            actor,
            "task.read",
            &context.source_workspace,
            Some(&context.source_project),
            "task",
            &context.source_task.to_string(),
        )?;
        if let Some(prior) = grant(&tx, id, &context.target_legacy_project)? {
            if completed_share_publication(&tx, &context, &prior)?.as_deref() == Some(actor) {
                return Ok((prior, false));
            }
            return Err(Error::Conflict("目标项目已登记其他发布来源或办理人"));
        }
        let target = context.publish_target()?;
        let duty = require_business_duty(&tx, actor, SHARE_PUBLISH, &target, now)?;
        let authorization=match duty {
            DutyAuthority::Appointment(appointment)=>format!("asset-publish-duty:{appointment}"),
            DutyAuthority::System=>format!("asset-publish-system:{}",super::workbench_accounts::session_secret()?),
        };
        let result =
            publish_revision(&tx, id, &context.target_legacy_project, &authorization, now)?;
        if matches!(duty,DutyAuthority::System) {
            let detail=json!({"revision_id":id,"authorization":authorization,"source_task":context.source_task});
            tx.execute("INSERT INTO workspace_scope_changes(actor_id,operation,workspace_id,project_id,details,at)
                VALUES(?1,'asset.share.system_publish',?2,?3,?4,?5)",
                params![actor,context.target_workspace,context.target_project,detail.to_string(),now])?;
        }
        consume_business_duty(&tx, duty, now)?;
        tx.commit()?;
        Ok(result)
    }

    pub(crate) fn adopt_cross_space_asset(
        &mut self,
        actor: &str,
        workspace: &str,
        project: &str,
        id: i64,
        input: CrossSpaceAdopt,
        now: i64,
    ) -> Result<(Selection, bool), Error> {
        validate_selection_key(&input.selection_key)?;
        validate_reference(&input.verification_reference)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        require_cross_space_mode(&tx)?;
        active_person(&tx, actor)?;
        let context = cross_space_asset(&tx, workspace, project, id)?;
        super::workspace_auth::require_workspace_permission(
            &tx,
            actor,
            "project.read",
            workspace,
            Some(project),
            "project",
            project,
        )?;
        let source = grant(&tx, id, &context.target_legacy_project)?.ok_or(Error::NotFound)?;
        let publisher =
            completed_share_publication(&tx, &context, &source)?.ok_or(CROSS_SPACE_DENIED)?;
        if publisher == actor {
            return Err(Error::Forbidden("源端发布人不能代办目标采用"));
        }
        if let Some(prior) =
            existing_selection(&tx, &context.target_legacy_project, &input.selection_key)?
        {
            let approved_replay: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM workspace_project_duty_appointments d
                  JOIN asset_catalog_verifications v ON v.id=?1 AND v.applicable=1 AND v.reference=?2
                  WHERE d.grantee_id=?3 AND d.action=?4 AND d.workspace_id=?5 AND d.project_id=?6
                    AND d.object_id=?7 AND d.consumed_at=?8 AND d.revoked_at IS NULL
                    AND json_extract(d.selector,'$.selection_key')=?9
                    AND json_extract(d.selector,'$.verification_reference')=?2)",
                params![prior.verification_id, input.verification_reference, actor, SHARE_ADOPT, workspace,
                    project, id, prior.selected_at, input.selection_key],
                |row| row.get(0),
            )?;
            if prior.revision_id == id && approved_replay {
                return Ok((prior, false));
            }
            return Err(Error::Conflict("选版重送与已执行的专项办理不一致"));
        }
        let target = context.adopt_target(
            &tx,
            &source,
            &input.selection_key,
            &input.verification_reference,
        )?;
        let duty = require_project_duty(&tx, actor, SHARE_ADOPT, &target, now)?;
        let (verification, _) = verify_for_project(
            &tx,
            &context.target_legacy_project,
            id,
            Verify {
                applicable: true,
                reference: input.verification_reference,
            },
            now,
        )?;
        let result = select_for_project(
            &tx,
            &context.target_legacy_project,
            id,
            Select {
                selection_key: input.selection_key,
            },
            now,
        )?;
        if result.0.verification_id != Some(verification.id) {
            return Err(Error::Conflict("采用必须绑定本次批准的最新适用性核验"));
        }
        consume_project_duty(&tx, duty, now)?;
        tx.commit()?;
        Ok(result)
    }

    pub(crate) fn catalog_selection(
        &self,
        project: &str,
        bearer: &str,
        id: i64,
    ) -> Result<Selection, Error> {
        authorize_project(&self.db, project, bearer, "asset.catalog.read")?;
        selection(&self.db, project, id)
    }
}

struct CrossSpaceAsset {
    revision: Revision,
    source_task: i64,
    source_workspace: String,
    source_project: String,
    source_scope_version: i64,
    source_policy_version: i64,
    target_workspace: String,
    target_project: String,
    target_legacy_project: String,
    target_policy_version: i64,
}

impl CrossSpaceAsset {
    fn publish_target(&self) -> Result<BusinessDutyTarget, Error> {
        let binding = json!({
            "revision_id": self.revision.id, "version": self.revision.version, "digest": self.revision.digest,
            "applicable_scope": self.revision.applicable_scope, "validated_at": self.revision.validated_at,
            "source_task": self.source_task, "source_workspace": self.source_workspace,
            "source_project": self.source_project, "source_scope_version": self.source_scope_version,
            "source_policy_version": self.source_policy_version, "source_attempt": self.revision.source_attempt_id,
            "source_evidence": self.revision.source_evidence_digest,
            "target_workspace": self.target_workspace, "target_project": self.target_project,
            "target_legacy_project": self.target_legacy_project, "target_policy_version": self.target_policy_version,
        });
        Ok(BusinessDutyTarget {
            task_id: self.source_task,
            object_kind: "asset_revision",
            object_id: self.revision.id,
            binding_digest: digest(&serde_json::to_vec(&binding)?),
        })
    }

    fn adopt_target(
        &self,
        db: &Connection,
        source: &Grant,
        key: &str,
        reference: &str,
    ) -> Result<ProjectDutyTarget, Error> {
        let latest = latest_verification(db, &self.target_legacy_project, self.revision.id)?;
        let binding = json!({
            "asset_binding": self.publish_target()?.binding_digest,
            "publication_reference": source.authorization_reference, "published_at": source.published_at,
            "latest_verification": latest,
            "selection_key": key, "verification_reference": reference,
        });
        Ok(ProjectDutyTarget {
            workspace_id: self.target_workspace.clone(),
            project_id: self.target_project.clone(),
            object_kind: "asset_revision_adoption",
            object_id: self.revision.id,
            binding_digest: digest(&serde_json::to_vec(&binding)?),
        })
    }
}

fn cross_space_asset(
    db: &Connection,
    target_workspace: &str,
    target_project: &str,
    id: i64,
) -> Result<CrossSpaceAsset, Error> {
    let revision = revision(db, id)?;
    if revision.validated_at.is_none() || revision.withdrawn_at.is_some() {
        return Err(Error::Conflict("只能跨空间发布和采用已核验的有效资产版本"));
    }
    let origin: (i64, String, String, i64, String) = db.query_row(
        "SELECT a.task_id,w.id,p.id,p.policy_version,w.organization_id FROM asset_catalog_revisions r
         JOIN attempts a ON a.id=r.source_attempt_id AND a.status='submitted'
         JOIN tasks t ON t.id=a.task_id AND t.project_id=r.source_project_id
         JOIN evidence_uploads e ON e.attempt_id=a.id AND e.digest=r.source_evidence_digest
         JOIN workspace_legacy_projects m ON m.legacy_project_id=r.source_project_id
         JOIN workspaces w ON w.id=m.workspace_id AND w.status='active'
         JOIN workspace_projects p ON p.workspace_id=w.id AND p.id=m.delivery_project_id AND p.status='active'
         WHERE r.id=?1 AND EXISTS(SELECT 1 FROM json_each(a.evidence) item
             WHERE json_extract(item.value,'$.digest')=r.source_evidence_digest)",
        [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
    ).optional()?.ok_or(Error::NotFound)?;
    let (source_task, source_workspace, source_project, source_policy_version, source_org) = origin;
    let frozen =
        super::workspace_direct::evidence_scope(db, source_task, revision.source_attempt_id)?;
    if frozen.workspace_id != source_workspace
        || frozen.delivery_project_id.as_deref() != Some(source_project.as_str())
        || super::workspace_scope::task_scope(db, source_task)?.as_ref() != Some(&frozen)
    {
        return Err(Error::Conflict("资产来源任务的冻结空间和项目已变化"));
    }
    let target: (String, i64, String) = db.query_row(
        "SELECT m.legacy_project_id,p.policy_version,w.organization_id FROM workspace_projects p
         JOIN workspaces w ON w.id=p.workspace_id AND w.status='active'
         JOIN workspace_legacy_projects m ON m.workspace_id=p.workspace_id AND m.delivery_project_id=p.id
         JOIN asset_catalog_projects c ON c.project_id=m.legacy_project_id
         WHERE p.workspace_id=?1 AND p.id=?2 AND p.status='active'",
        params![target_workspace, target_project], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    ).optional()?.ok_or(Error::NotFound)?;
    if target_workspace == source_workspace
        || target.2 != source_org
        || project_organization(db, &target.0)? != source_org
        || project_organization(db, &revision.source_project_id)? != source_org
    {
        return Err(Error::Conflict("跨空间资产限定在同组织的不同有效工作空间"));
    }
    Ok(CrossSpaceAsset {
        revision,
        source_task,
        source_workspace,
        source_project,
        source_scope_version: frozen.scope_version,
        source_policy_version,
        target_workspace: target_workspace.into(),
        target_project: target_project.into(),
        target_legacy_project: target.0,
        target_policy_version: target.1,
    })
}

fn completed_share_publication(
    db: &Connection,
    context: &CrossSpaceAsset,
    source: &Grant,
) -> Result<Option<String>, Error> {
    if source.authorization_reference.starts_with("asset-publish-system:") {
        return Ok(db.query_row(
            "SELECT a.principal_id FROM workspace_scope_changes e
             JOIN workbench_accounts a ON a.principal_id=e.actor_id AND a.superadministrator=1
             WHERE e.operation='asset.share.system_publish' AND e.workspace_id=?1 AND e.project_id=?2 AND e.at=?3
               AND json_extract(e.details,'$.revision_id')=?4 AND json_extract(e.details,'$.source_task')=?5
               AND json_extract(e.details,'$.authorization')=?6",
            params![context.target_workspace,context.target_project,source.published_at,context.revision.id,
                context.source_task,source.authorization_reference],|row|row.get(0),
        ).optional()?);
    }
    let Some(id) = source
        .authorization_reference
        .strip_prefix("asset-publish-duty:")
        .and_then(|value| value.parse::<i64>().ok())
    else {
        return Ok(None);
    };
    Ok(db.query_row(
        "SELECT grantee_id FROM workspace_business_duty_appointments
         WHERE id=?1 AND action=?2 AND task_id=?3 AND workspace_id=?4 AND project_id=?5
           AND object_kind='asset_revision' AND object_id=?6 AND consumed_at=?7 AND revoked_at IS NULL
           AND json_extract(selector,'$.target_workspace_id')=?8 AND json_extract(selector,'$.target_project_id')=?9",
        params![id, SHARE_PUBLISH, context.source_task, context.source_workspace, context.source_project,
            context.revision.id, source.published_at, context.target_workspace, context.target_project],
        |row| row.get(0),
    ).optional()?)
}

pub(super) fn asset_publish_duty_target(
    db: &Connection,
    task: i64,
    revision: i64,
    workspace: &str,
    project: &str,
) -> Result<BusinessDutyTarget, Error> {
    let context = cross_space_asset(db, workspace, project, revision)?;
    if context.source_task != task {
        return Err(CROSS_SPACE_DENIED);
    }
    context.publish_target()
}

pub(super) fn asset_adopt_duty_target(
    db: &Connection,
    workspace: &str,
    project: &str,
    revision: i64,
    selection_key: &str,
    verification_reference: &str,
) -> Result<ProjectDutyTarget, Error> {
    validate_selection_key(selection_key)?;
    validate_reference(verification_reference)?;
    let context = cross_space_asset(db, workspace, project, revision)?;
    let source = grant(db, revision, &context.target_legacy_project)?.ok_or(Error::NotFound)?;
    if completed_share_publication(db, &context, &source)?.is_none() {
        return Err(CROSS_SPACE_DENIED);
    }
    context.adopt_target(db, &source, selection_key, verification_reference)
}

fn require_cross_space_mode(db: &Connection) -> Result<(), Error> {
    if !is_authoritative(db)? {
        return Err(CROSS_SPACE_DENIED);
    }
    if cfg!(feature = "access-recovery") {
        return Err(Error::Conflict("恢复构建暂停跨工作空间发布及采用"));
    }
    Ok(())
}

fn validate_selection_key(key: &str) -> Result<(), Error> {
    if !valid_text(key, 256) {
        return Err(Error::BadRequest("selection_key must be nonempty"));
    }
    Ok(())
}

fn verify_for_project(
    db: &Connection,
    project: &str,
    id: i64,
    input: Verify,
    now: i64,
) -> Result<(Verification, bool), Error> {
    grant(db, id, project)?.ok_or(Error::NotFound)?;
    if revision(db, id)?.withdrawn_at.is_some() {
        return Err(Error::Conflict("withdrawn revisions cannot be verified"));
    }
    let created = db.execute(
        "INSERT INTO asset_catalog_verifications (revision_id, target_project_id, applicable, reference, verified_at)
         VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT (revision_id, target_project_id, applicable, reference) DO NOTHING",
        params![id, project, input.applicable, input.reference, now],
    )? == 1;
    let record = db.query_row(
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
    Ok((record, created))
}

fn existing_selection(
    db: &Connection,
    project: &str,
    key: &str,
) -> Result<Option<Selection>, Error> {
    let id = db
        .query_row(
            "SELECT id FROM asset_catalog_selections WHERE project_id = ?1 AND selection_key = ?2",
            params![project, key],
            |row| row.get(0),
        )
        .optional()?;
    id.map(|id| selection(db, project, id)).transpose()
}

fn latest_verification(
    db: &Connection,
    project: &str,
    id: i64,
) -> Result<Option<Verification>, Error> {
    Ok(db
        .query_row(
            "SELECT id, revision_id, target_project_id, applicable, reference, verified_at
         FROM asset_catalog_verifications WHERE target_project_id = ?1 AND revision_id = ?2
         ORDER BY id DESC LIMIT 1",
            params![project, id],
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
        )
        .optional()?)
}

fn select_for_project(
    db: &Connection,
    project: &str,
    id: i64,
    input: Select,
    now: i64,
) -> Result<(Selection, bool), Error> {
    if let Some(prior) = existing_selection(db, project, &input.selection_key)? {
        return if prior.revision_id == id {
            Ok((prior, false))
        } else {
            Err(Error::Conflict(
                "selection key is bound to another revision",
            ))
        };
    }
    let current = revision(db, id)?;
    let verification_id = if current.source_project_id == project {
        None
    } else {
        grant(db, id, project)?.ok_or(Error::NotFound)?;
        latest_verification(db, project, id)?.map(|verify| verify.id)
    };
    if !usable(db, project, id)? {
        return Err(Error::Conflict(
            "asset revision is unavailable or lacks applicable verification",
        ));
    }
    db.execute(
        "INSERT INTO asset_catalog_selections (project_id, revision_id, verification_id, selection_key, selected_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![project, id, verification_id, input.selection_key, now],
    )?;
    Ok((selection(db, project, db.last_insert_rowid())?, true))
}

fn require_catalog_write_scope(db: &Connection, id: i64, project: &str) -> Result<(), Error> {
    if !is_authoritative(db)? {
        return Ok(());
    }
    let source = revision(db, id)?.source_project_id;
    if source == project {
        return Ok(());
    }
    let same_workspace: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM workspace_legacy_projects source
           JOIN workspace_legacy_projects target ON target.workspace_id=source.workspace_id
           WHERE source.legacy_project_id=?1 AND target.legacy_project_id=?2)",
        params![source, project],
        |row| row.get(0),
    )?;
    if !same_workspace {
        return Err(CROSS_SPACE_DENIED);
    }
    Ok(())
}

pub(super) fn publish_revision(
    tx: &rusqlite::Transaction<'_>,
    id: i64,
    target_project: &str,
    authorization: &str,
    now: i64,
) -> Result<(Grant, bool), Error> {
    let current = revision(tx, id)?;
    if current.validated_at.is_none() || current.withdrawn_at.is_some() {
        return Err(Error::Conflict(
            "only validated active revisions can be published",
        ));
    }
    let origin = project_organization(tx, &current.source_project_id)?;
    let target = project_organization(tx, target_project)?;
    if origin != target || current.source_project_id == target_project {
        return Err(Error::Conflict(
            "publication requires another project in the same organization",
        ));
    }
    let created = tx.execute(
        "INSERT INTO asset_catalog_grants (revision_id, target_project_id, authorization_reference, published_at)
         VALUES (?1, ?2, ?3, ?4) ON CONFLICT (revision_id, target_project_id) DO NOTHING",
        params![id, target_project, authorization, now],
    )? == 1;
    let result = grant(tx, id, target_project)?.ok_or(Error::NotFound)?;
    if result.authorization_reference != authorization {
        return Err(Error::Conflict(
            "publication already has a different authorization reference",
        ));
    }
    Ok((result, created))
}

pub(super) fn withdraw_revision(
    tx: &rusqlite::Transaction<'_>,
    id: i64,
    reason: &str,
    now: i64,
) -> Result<Revision, Error> {
    let current = revision(tx, id)?;
    if let Some(previous) = &current.withdrawal_reason {
        return if previous == reason {
            Ok(current)
        } else {
            Err(Error::Conflict("withdrawal reason is already fixed"))
        };
    }
    tx.execute(
        "UPDATE asset_catalog_revisions SET withdrawal_reason = ?1, withdrawn_at = ?2 WHERE id = ?3",
        params![reason, now, id],
    )?;
    block_withdrawn_ready_tasks(tx, now)?;
    revision(tx, id)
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

fn authorize_project(
    db: &Connection,
    project: &str,
    bearer: &str,
    action: &str,
) -> Result<(), Error> {
    if let Some(secret) = bearer.strip_prefix(super::workbench_accounts::INTERNAL_SESSION_PREFIX) {
        let actor =
            super::workbench_accounts::identify_session(db, secret, crate::unix_seconds()?)?;
        let (workspace,delivery):(String,String)=db.query_row(
            "SELECT workspace_id,delivery_project_id FROM workspace_legacy_projects WHERE legacy_project_id=?1",
            [project],|r|Ok((r.get(0)?,r.get(1)?)),
        ).optional()?.ok_or(Error::NotFound)?;
        return super::workspace_auth::require_workspace_permission(
            db,
            &actor.principal_id,
            action,
            &workspace,
            Some(&delivery),
            "project",
            &delivery,
        )
        .map_err(|error| match error {
            Error::Forbidden(_) => Error::NotFound,
            other => other,
        });
    }
    if super::workspace_memberships::is_authoritative(db)? {
        return Err(Error::NotFound);
    }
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
