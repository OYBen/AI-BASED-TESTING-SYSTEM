use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    Store, asset_catalog, valid_text, workspace_auth::require_workspace_permission,
    workspace_business_duties::{BusinessDutyTarget, consume_business_duty, require_business_duty},
    workspace_memberships::is_authoritative,
    workspace_scope::task_scope,
};
use crate::{evidence, model::Error};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct IterationLink {
    source_instance: String,
    source_tenant: String,
    external_project_id: String,
    external_iteration_id: String,
    link_kind: IterationKind,
    reason: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum IterationKind {
    Schedule,
    Delivery,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProjectReport {
    expected_previous_version: i64,
    target_build: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReportReference {
    expected_report_version: i64,
    source_task_id: i64,
    source_snapshot_id: i64,
    source_kind: SnapshotKind,
    snapshot_digest: String,
    purpose: ReferencePurpose,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ReferencePurpose {
    PriorVerification,
    RelatedEvidence,
}

impl ReferencePurpose {
    fn as_str(self) -> &'static str {
        match self {
            Self::PriorVerification => "prior_verification",
            Self::RelatedEvidence => "related_evidence",
        }
    }
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SnapshotKind {
    Review,
    Group,
}

#[derive(Serialize)]
struct SnapshotIdentity {
    task_id: i64,
    snapshot_id: i64,
    kind: SnapshotKind,
    digest: String,
    build: Option<String>,
    scope_version: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AssetPublication {
    target_project_id: Option<String>,
    target_build: Option<String>,
    visible_until: Option<i64>,
    approval_reference: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AssetAdoption {
    expected_scope_version: i64,
    approval_reference: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AssetWithdraw {
    reason: String,
}

impl Store {
    pub(crate) fn add_iteration_link(
        &mut self,
        actor: &str,
        workspace: &str,
        project: &str,
        input: IterationLink,
        now: i64,
    ) -> Result<Value, Error> {
        require_fields(&[
            &input.source_instance,
            &input.source_tenant,
            &input.external_project_id,
            &input.external_iteration_id,
            &input.reason,
        ])?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let project_type = permit_project(&tx, actor, "iteration_link.write", workspace, project)?;
        let kind = match input.link_kind {
            IterationKind::Schedule => "schedule",
            IterationKind::Delivery if project_type == "iteration" => "delivery",
            IterationKind::Delivery => {
                return Err(Error::Conflict(
                    "delivery mapping requires an iteration project",
                ));
            }
        };
        tx.execute(
            "INSERT INTO project_iteration_links (workspace_id, project_id, source_instance, source_tenant,
                external_project_id, external_iteration_id, link_kind, actor_id, reason, linked_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10) ON CONFLICT DO NOTHING",
            params![workspace, project, input.source_instance, input.source_tenant,
                input.external_project_id, input.external_iteration_id, kind, actor, input.reason, now],
        )?;
        let (id, prior_reason): (i64, String) = tx.query_row(
            "SELECT id, reason FROM project_iteration_links
             WHERE workspace_id = ?1 AND project_id = ?2 AND source_instance = ?3 AND source_tenant = ?4
               AND external_project_id = ?5 AND external_iteration_id = ?6 AND link_kind = ?7",
            params![workspace, project, input.source_instance, input.source_tenant,
                input.external_project_id, input.external_iteration_id, kind],
            |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional()?.ok_or(Error::Conflict("external iteration already has a delivery mapping"))?;
        if prior_reason != input.reason {
            return Err(Error::Conflict(
                "iteration link was recorded with a different reason",
            ));
        }
        tx.commit()?;
        Ok(json!({"id": id, "link_kind": kind}))
    }

    pub(crate) fn iteration_links(
        &self,
        actor: &str,
        workspace: &str,
        project: &str,
    ) -> Result<Value, Error> {
        permit_project(&self.db, actor, "iteration_link.read", workspace, project)?;
        let mut query = self.db.prepare(
            "SELECT id, source_instance, source_tenant, external_project_id, external_iteration_id, link_kind
             FROM project_iteration_links WHERE workspace_id = ?1 AND project_id = ?2 ORDER BY id"
        )?;
        let rows = query
            .query_map(params![workspace, project], |row| {
                Ok(json!({
                    "id": row.get::<_, i64>(0)?,
                    "source_instance": row.get::<_, String>(1)?,
                    "source_tenant": row.get::<_, String>(2)?,
                    "external_project_id": row.get::<_, String>(3)?,
                    "external_iteration_id": row.get::<_, String>(4)?,
                    "link_kind": row.get::<_, String>(5)?,
                }))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(json!(rows))
    }

    pub(crate) fn create_project_report(
        &mut self,
        actor: &str,
        workspace: &str,
        project: &str,
        input: ProjectReport,
        now: i64,
    ) -> Result<Value, Error> {
        require_fields(&[&input.target_build])?;
        let version = input
            .expected_previous_version
            .checked_add(1)
            .filter(|value| *value > 0)
            .ok_or(Error::BadRequest("invalid previous report version"))?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        permit_project(&tx, actor, "report.write", workspace, project)?;
        let current = current_report_version(&tx, workspace, project)?;
        if current == input.expected_previous_version {
            tx.execute(
                "INSERT INTO workspace_project_reports (workspace_id, project_id, version, target_build, actor_id, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![workspace, project, version, input.target_build, actor, now],
            )?;
        } else if current != version
            || report_build(&tx, workspace, project, version)? != input.target_build
        {
            return Err(Error::Conflict("project report version has changed"));
        }
        tx.commit()?;
        Ok(json!({"version": version, "target_build": input.target_build}))
    }

    pub(crate) fn report_source_identity(
        &self,
        actor: &str,
        task: i64,
        kind: SnapshotKind,
        snapshot: i64,
    ) -> Result<Value, Error> {
        let scope = snapshot_scope(&self.db, task, kind, snapshot)?;
        let source_action = if is_authoritative(&self.db)? { "workspace.report.archived.read" } else { "report_snapshot.read" };
        require_workspace_permission(
            &self.db,
            actor,
            source_action,
            &scope.workspace_id,
            scope.delivery_project_id.as_deref(),
            "task",
            &task.to_string(),
        )?;
        Ok(serde_json::to_value(snapshot_identity(
            &self.db,
            task,
            kind,
            snapshot,
            scope.scope_version,
        )?)?)
    }

    pub(crate) fn add_report_reference(
        &mut self,
        actor: &str,
        workspace: &str,
        project: &str,
        input: ReportReference,
        now: i64,
    ) -> Result<Value, Error> {
        if !evidence::valid_digest(&input.snapshot_digest) {
            return Err(Error::BadRequest("invalid snapshot digest"));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let authoritative = is_authoritative(&tx)?;
        let target_kind = permit_project(&tx, actor, if authoritative { "project.read" } else { "report.write" }, workspace, project)?;
        let scope = snapshot_scope(
            &tx,
            input.source_task_id,
            input.source_kind,
            input.source_snapshot_id,
        )?;
        require_workspace_permission(
            &tx,
            actor,
            if authoritative { "workspace.report.archived.read" } else { "report_snapshot.share" },
            &scope.workspace_id,
            scope.delivery_project_id.as_deref(),
            "task",
            &input.source_task_id.to_string(),
        )?;
        let same_project = scope.delivery_project_id.as_deref() == Some(project);
        let direct_reference = self.workspace_direct_enabled && scope.delivery_project_id.is_none()
            && target_kind == "iteration";
        if scope.workspace_id != workspace || (!same_project && !direct_reference) {
            return Err(Error::Conflict(
                "cross-project and workspace task references require the scope cutover",
            ));
        }
        let source = snapshot_identity(
            &tx,
            input.source_task_id,
            input.source_kind,
            input.source_snapshot_id,
            scope.scope_version,
        )?;
        if input.snapshot_digest != source.digest {
            return Err(Error::Conflict("source snapshot digest does not match"));
        }
        let duty = if authoritative {
            let target = share_duty_target(&tx, input.source_task_id, input.source_kind,
                input.source_snapshot_id, workspace, project, input.expected_report_version, input.purpose)?;
            Some(require_business_duty(&tx, actor, "report_snapshot.share", &target, now)?)
        } else {
            None
        };
        let purpose = input.purpose.as_str();
        let (review_id, group_id) = match source.kind {
            SnapshotKind::Review => (Some(source.snapshot_id), None),
            SnapshotKind::Group => (None, Some(source.snapshot_id)),
        };
        let prior: Option<i64> = tx.query_row(
            "SELECT id FROM workspace_report_references WHERE workspace_id = ?1 AND project_id = ?2
             AND report_version = ?3 AND source_review_id IS ?4 AND source_group_report_id IS ?5 AND purpose = ?6",
            params![workspace, project, input.expected_report_version, review_id, group_id, purpose],
            |row| row.get(0),
        ).optional()?;
        if let Some(id) = prior {
            return Ok(json!({"id": id}));
        }
        if input.expected_report_version < 1
            || current_report_version(&tx, workspace, project)? != input.expected_report_version
        {
            return Err(Error::Conflict("project report version has changed"));
        }
        tx.execute(
            "INSERT INTO workspace_report_references (workspace_id, project_id, report_version, source_task_id,
                 source_review_id, source_group_report_id, source_workspace_id, source_project_id, source_scope_version,
                 snapshot_digest, source_build, purpose, actor_id, referenced_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![workspace, project, input.expected_report_version, source.task_id, review_id, group_id,
                scope.workspace_id,scope.delivery_project_id,source.scope_version, source.digest, source.build, purpose, actor, now],
        )?;
        let id = tx.last_insert_rowid();
        if let Some(duty_id) = duty {
            consume_business_duty(&tx, duty_id, now)?;
        }
        tx.commit()?;
        Ok(json!({"id": id}))
    }

    pub(crate) fn project_report_references(
        &self,
        actor: &str,
        workspace: &str,
        project: &str,
        version: i64,
    ) -> Result<Value, Error> {
        let authoritative = is_authoritative(&self.db)?;
        permit_project(&self.db, actor, if authoritative { "project.read" } else { "report.read" }, workspace, project)?;
        let source_action = if authoritative { "workspace.report.archived.read" } else { "report_snapshot.read" };
        let target_build = report_build(&self.db, workspace, project, version)?;
        let mut query = self.db.prepare(
            "SELECT source_task_id, source_workspace_id, source_project_id, source_scope_version,
                snapshot_digest, source_build, purpose, source_review_id, source_group_report_id FROM workspace_report_references
             WHERE workspace_id = ?1 AND project_id = ?2 AND report_version = ?3 ORDER BY id"
        )?;
        let mut rows = query.query(params![workspace, project, version])?;
        let mut references = Vec::new();
        while let Some(row) = rows.next()? {
            let task_id: i64 = row.get(0)?;
            let source_workspace: String = row.get(1)?;
            let source_project: Option<String> = row.get(2)?;
            match require_workspace_permission(
                &self.db,
                actor,
                source_action,
                &source_workspace,
                source_project.as_deref(),
                "task",
                &task_id.to_string(),
            ) {
                Ok(()) => {}
                Err(Error::Forbidden(_) | Error::NotFound) => continue,
                Err(error) => return Err(error),
            }
            let source_build: Option<String> = row.get(5)?;
            let (kind, snapshot_id) = match row.get::<_, Option<i64>>(7)? {
                Some(review_id) => (SnapshotKind::Review, review_id),
                None => (SnapshotKind::Group, row.get::<_, i64>(8)?),
            };
            references.push(json!({
                "source_task_id": task_id, "source_kind": kind, "source_snapshot_id": snapshot_id,
                "source_scope_version": row.get::<_, i64>(3)?, "snapshot_digest": row.get::<_, String>(4)?,
                "build_comparison": match source_build.as_deref() {
                    Some(build) if build == target_build => "same_build",
                    Some(_) => "distinct_build",
                    None => "source_build_unknown",
                },
                "source_build": source_build,
                "purpose": row.get::<_, String>(6)?,
            }));
        }
        Ok(json!({"version": version, "target_build": target_build, "references": references}))
    }
}

fn require_fields(fields: &[&str]) -> Result<(), Error> {
    if fields.iter().any(|value| !valid_text(value, 512)) {
        return Err(Error::BadRequest(
            "delivery fields must be nonempty and at most 512 bytes",
        ));
    }
    Ok(())
}

fn permit_project(
    db: &Connection,
    actor: &str,
    action: &str,
    workspace: &str,
    project: &str,
) -> Result<String, Error> {
    require_workspace_permission(
        db,
        actor,
        action,
        workspace,
        Some(project),
        "project",
        project,
    )?;
    db.query_row(
        "SELECT p.delivery_type FROM workspace_projects p JOIN workspaces w ON w.id = p.workspace_id
         WHERE p.workspace_id = ?1 AND p.id = ?2 AND p.status = 'active' AND w.status = 'active'",
        params![workspace, project],
        |row| row.get(0),
    ).optional()?.ok_or(Error::NotFound)
}

fn current_report_version(db: &Connection, workspace: &str, project: &str) -> Result<i64, Error> {
    Ok(db.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM workspace_project_reports WHERE workspace_id = ?1 AND project_id = ?2",
        params![workspace, project],
        |row| row.get(0),
    )?)
}

fn report_build(
    db: &Connection,
    workspace: &str,
    project: &str,
    version: i64,
) -> Result<String, Error> {
    db.query_row(
        "SELECT target_build FROM workspace_project_reports WHERE workspace_id = ?1 AND project_id = ?2 AND version = ?3",
        params![workspace, project, version],
        |row| row.get(0),
    ).optional()?.ok_or(Error::NotFound)
}

pub(super) fn share_duty_target(
    db: &Connection, source_task: i64, kind: SnapshotKind, snapshot: i64,
    target_workspace: &str, target_project: &str, target_report_version: i64,
    purpose: ReferencePurpose,
) -> Result<BusinessDutyTarget, Error> {
    let scope = snapshot_scope(db, source_task, kind, snapshot)?;
    if scope.workspace_id != "trial-retail" || target_workspace != scope.workspace_id {
        return Err(Error::Forbidden("snapshot sharing is outside the approved workspace"));
    }
    let target_kind: String = db.query_row(
        "SELECT p.delivery_type FROM workspace_projects p JOIN workspaces w ON w.id=p.workspace_id
         WHERE p.workspace_id=?1 AND p.id=?2 AND p.status='active' AND w.status='active'",
        params![target_workspace, target_project], |row| row.get(0),
    ).optional()?.ok_or(Error::NotFound)?;
    if scope.delivery_project_id.as_deref() != Some(target_project)
        && !(scope.delivery_project_id.is_none() && target_kind == "iteration")
    {
        return Err(Error::Forbidden("snapshot destination is outside the frozen source scope"));
    }
    if target_report_version < 1 || current_report_version(db, target_workspace, target_project)? != target_report_version {
        return Err(Error::Conflict("project report version has changed"));
    }
    let source = snapshot_identity(db, source_task, kind, snapshot, scope.scope_version)?;
    let target_build = report_build(db, target_workspace, target_project, target_report_version)?;
    let binding = json!({"source":source,"scope":scope,"target_workspace":target_workspace,
        "target_project":target_project,"target_version":target_report_version,
        "target_build":target_build,"purpose":purpose.as_str()});
    let object_kind = match kind {
        SnapshotKind::Review => "review_snapshot",
        SnapshotKind::Group => "group_snapshot",
    };
    Ok(BusinessDutyTarget {task_id:source_task, object_kind, object_id:snapshot,
        binding_digest:evidence::digest(&serde_json::to_vec(&binding)?),})
}

fn snapshot_scope(
    db: &Connection,
    task: i64,
    kind: SnapshotKind,
    snapshot: i64,
) -> Result<super::workspace_scope::WorkspaceScope, Error> {
    if matches!(kind, SnapshotKind::Review) {
        let attempt:i64 = db.query_row("SELECT source_attempt_id FROM reviews WHERE id=?1 AND source_task_id=?2 AND status='archived'",
            params![snapshot,task],|r|r.get(0)).optional()?.ok_or(Error::NotFound)?;
        if let Some(scope) = super::workspace_direct::frozen_attempt_scope(db, attempt)? {
            return Ok(scope);
        }
    }
    task_scope(db, task)?
        .filter(|scope| scope.scope_version == 1)
        .ok_or(Error::NotFound)
}

fn snapshot_identity(
    db: &Connection,
    task: i64,
    kind: SnapshotKind,
    snapshot_id: i64,
    scope_version: i64,
) -> Result<SnapshotIdentity, Error> {
    let sql = match kind {
        SnapshotKind::Review => {
            "SELECT s.document FROM report_snapshots s
            JOIN reviews r ON r.id = s.review_id
            WHERE s.review_id = ?1 AND r.source_task_id = ?2 AND r.status = 'archived'"
        }
        SnapshotKind::Group => {
            "SELECT document FROM demand_delivery_decisions
            WHERE id = ?1 AND task_id = ?2 AND decision = 'archive'"
        }
    };
    let document: String = db
        .query_row(sql, params![snapshot_id, task], |row| row.get(0))
        .optional()?
        .ok_or(Error::NotFound)?;
    let snapshot: Value = serde_json::from_str(&document)?;
    Ok(SnapshotIdentity {
        task_id: task,
        snapshot_id,
        kind,
        digest: evidence::digest(document.as_bytes()),
        build: snapshot
            .get("target_build_id")
            .and_then(Value::as_str)
            .map(str::to_owned),
        scope_version,
    })
}

#[derive(Serialize)]
pub(crate) struct PublicationRecord {
    id: i64,
    revision_id: i64,
    owner_project_id: String,
    target_project_id: Option<String>,
    target_build: Option<String>,
    visible_until: Option<i64>,
    published_at: i64,
}

impl Store {
    pub(crate) fn publish_workspace_asset(
        &mut self,
        actor: &str,
        workspace: &str,
        revision: i64,
        input: AssetPublication,
        now: i64,
    ) -> Result<PublicationRecord, Error> {
        require_fields(&[&input.approval_reference])?;
        if let Some(build) = input.target_build.as_deref() {
            require_fields(&[build])?;
        }
        let is_preview = input.target_build.is_some();
        if is_preview != input.visible_until.is_some()
            || is_preview && input.target_project_id.is_none()
        {
            return Err(Error::BadRequest(
                "target rule preview requires a target project, build, and expiry",
            ));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let owner = asset_owner(&tx, workspace, revision)?;
        require_workspace_permission(
            &tx,
            actor,
            "asset_version.publish",
            workspace,
            Some(&owner),
            "asset_version",
            &revision.to_string(),
        )?;
        match input.target_project_id.as_deref() {
            Some(project) => {
                permit_project(&tx, actor, "asset_publication.receive", workspace, project)?;
            }
            None => require_workspace_permission(
                &tx,
                actor,
                "asset_publication.publish_workspace",
                workspace,
                None,
                "asset_version",
                &revision.to_string(),
            )?,
        }
        let prior: Option<(i64, Option<i64>, String)> = tx.query_row(
            "SELECT id, visible_until, approval_reference FROM workspace_asset_publications
             WHERE workspace_id = ?1 AND revision_id = ?2 AND target_project_id IS ?3 AND target_build IS ?4",
            params![workspace, revision, input.target_project_id, input.target_build],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        ).optional()?;
        if let Some((id, expiry, approval)) = prior {
            if expiry != input.visible_until || approval != input.approval_reference {
                return Err(Error::Conflict(
                    "asset publication already has a different approval or expiry",
                ));
            }
            return publication(&tx, workspace, id);
        }
        require_active_revision(&tx, revision)?;
        if input.visible_until.is_some_and(|expiry| expiry <= now) {
            return Err(Error::BadRequest(
                "target rule preview expiry must be in the future",
            ));
        }
        if let Some(project) = input.target_project_id.as_deref().filter(|_| !is_preview) {
            let legacy_target: String = tx
                .query_row(
                    "SELECT legacy_project_id FROM workspace_legacy_projects
                 WHERE workspace_id = ?1 AND delivery_project_id = ?2",
                    params![workspace, project],
                    |row| row.get(0),
                )
                .optional()?
                .ok_or(Error::Conflict(
                    "ordinary asset use requires a mapped target project",
                ))?;
            asset_catalog::publish_revision(
                &tx,
                revision,
                &legacy_target,
                &input.approval_reference,
                now,
            )?;
        }
        tx.execute(
            "INSERT INTO workspace_asset_publications (revision_id, workspace_id, owner_project_id,
                 target_project_id, target_build, visible_until, approval_reference, actor_id, published_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![revision, workspace, owner, input.target_project_id, input.target_build,
                input.visible_until, input.approval_reference, actor, now],
        )?;
        let result = publication(&tx, workspace, tx.last_insert_rowid())?;
        tx.commit()?;
        Ok(result)
    }

    pub(crate) fn workspace_asset_publication(
        &self,
        actor: &str,
        workspace: &str,
        id: i64,
        now: i64,
    ) -> Result<Value, Error> {
        let record = publication(&self.db, workspace, id)?;
        require_workspace_permission(
            &self.db,
            actor,
            "asset_publication.read",
            workspace,
            record.target_project_id.as_deref(),
            "asset_publication",
            &id.to_string(),
        )?;
        let (asset, version, digest, withdrawn): (String, String, String, Option<i64>) = self.db.query_row(
            "SELECT asset_id, version, digest, withdrawn_at FROM asset_catalog_revisions WHERE id = ?1",
            [record.revision_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )?;
        if super::workspace_memberships::is_authoritative(&self.db)? && withdrawn.is_some() {
            return Err(Error::NotFound);
        }
        if record.target_build.is_some() {
            require_workspace_permission(
                &self.db,
                actor,
                "target_rule.preview",
                workspace,
                record.target_project_id.as_deref(),
                "asset_publication",
                &id.to_string(),
            )?;
            if record.visible_until.is_some_and(|expiry| expiry <= now) {
                return Err(Error::NotFound);
            }
        }
        Ok(
            json!({"publication": record, "asset_id": asset, "version": version, "digest": digest,
                "state": match (withdrawn, &record.target_build) {
                    (Some(_), _) => "withdrawn",
                    (None, Some(_)) => "preview",
                    (None, None) => "published",
                }
            }),
        )
    }

    pub(crate) fn adopt_workspace_asset(
        &mut self,
        actor: &str,
        workspace: &str,
        id: i64,
        task: i64,
        input: AssetAdoption,
        now: i64,
    ) -> Result<Value, Error> {
        require_fields(&[&input.approval_reference])?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let record = publication(&tx, workspace, id)?;
        let scope = task_scope(&tx, task)?.ok_or(Error::NotFound)?;
        require_workspace_permission(
            &tx,
            actor,
            "target_rule.adopt",
            &scope.workspace_id,
            scope.delivery_project_id.as_deref(),
            "task",
            &task.to_string(),
        )?;
        if scope.workspace_id != workspace
            || scope.delivery_project_id.is_none()
            || scope.delivery_project_id != record.target_project_id
            || record.target_build.is_none()
        {
            return Err(Error::NotFound);
        }
        require_workspace_permission(
            &tx,
            actor,
            "target_rule.preview",
            workspace,
            record.target_project_id.as_deref(),
            "asset_publication",
            &id.to_string(),
        )?;
        if scope.scope_version != input.expected_scope_version {
            return Err(Error::Conflict("task scope version has changed"));
        }
        let key = params![id, task, scope.scope_version];
        let prior: Option<String> = tx
            .query_row(
                "SELECT approval_reference FROM workspace_asset_adoptions WHERE publication_id = ?1
             AND task_id = ?2 AND task_scope_version = ?3",
                key,
                |row| row.get(0),
            )
            .optional()?;
        if let Some(approval) = prior {
            if approval != input.approval_reference {
                return Err(Error::Conflict("adoption already has a different approval"));
            }
        } else {
            require_active_revision(&tx, record.revision_id)?;
            if record.visible_until.is_some_and(|expiry| expiry <= now) {
                return Err(Error::Conflict("target rule preview has expired"));
            }
            tx.execute(
                "INSERT INTO workspace_asset_adoptions (publication_id, task_id, task_scope_version,
                    approval_reference, actor_id, adopted_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![id, task, scope.scope_version, input.approval_reference, actor, now],
            )?;
        }
        tx.commit()?;
        Ok(json!({
            "publication_id": id, "task_id": task, "task_scope_version": scope.scope_version,
            "target_build": record.target_build, "state": "adoption_recorded", "included_in_release": false
        }))
    }

    pub(crate) fn withdraw_workspace_asset(
        &mut self,
        actor: &str,
        workspace: &str,
        revision: i64,
        input: AssetWithdraw,
        now: i64,
    ) -> Result<Value, Error> {
        require_fields(&[&input.reason])?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let owner = asset_owner(&tx, workspace, revision)?;
        require_workspace_permission(
            &tx,
            actor,
            "asset_version.withdraw",
            workspace,
            Some(&owner),
            "asset_version",
            &revision.to_string(),
        )?;
        tx.execute(
            "INSERT INTO workspace_asset_withdrawal_audit (revision_id, workspace_id, owner_project_id, actor_id)
             SELECT id, ?2, ?3, ?4 FROM asset_catalog_revisions WHERE id = ?1 AND withdrawn_at IS NULL
             ON CONFLICT DO NOTHING",
            params![revision, workspace, owner, actor],
        )?;
        asset_catalog::withdraw_revision(&tx, revision, &input.reason, now)?;
        tx.commit()?;
        Ok(json!({"revision_id": revision, "state": "withdrawn"}))
    }
}

fn asset_owner(db: &Connection, workspace: &str, revision: i64) -> Result<String, Error> {
    db.query_row(
        "SELECT m.delivery_project_id FROM asset_catalog_revisions r
         JOIN workspace_legacy_projects m ON m.legacy_project_id = r.source_project_id
         JOIN workspace_projects p ON (p.workspace_id, p.id) = (m.workspace_id, m.delivery_project_id)
         JOIN workspaces w ON w.id = p.workspace_id
         WHERE r.id = ?1 AND w.id = ?2 AND p.status = 'active' AND w.status = 'active'",
        params![revision, workspace],
        |row| row.get(0),
    ).optional()?.ok_or(Error::NotFound)
}

fn require_active_revision(db: &Connection, revision: i64) -> Result<(), Error> {
    let active: bool = db.query_row(
        "SELECT validated_at IS NOT NULL AND withdrawn_at IS NULL FROM asset_catalog_revisions WHERE id = ?1",
        [revision],
        |row| row.get(0),
    )?;
    if !active {
        return Err(Error::Conflict(
            "asset revision must be validated and active",
        ));
    }
    Ok(())
}

fn publication(db: &Connection, workspace: &str, id: i64) -> Result<PublicationRecord, Error> {
    db.query_row(
        "SELECT id, revision_id, owner_project_id, target_project_id, target_build, visible_until, published_at
         FROM workspace_asset_publications WHERE workspace_id = ?1 AND id = ?2",
        params![workspace, id],
        |row| Ok(PublicationRecord {
            id: row.get(0)?, revision_id: row.get(1)?, owner_project_id: row.get(2)?,
            target_project_id: row.get(3)?, target_build: row.get(4)?, visible_until: row.get(5)?,
            published_at: row.get(6)?,
        }),
    ).optional()?.ok_or(Error::NotFound)
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;

    fn fixture() -> Store {
        let store = Store::open(Path::new(":memory:"), PathBuf::new()).unwrap();
        store.db.execute_batch(
            "INSERT INTO workspaces (id, organization_id) VALUES ('ws', 'org');
             INSERT INTO workspace_projects (workspace_id, id, delivery_type)
             VALUES ('ws','patch','iteration'), ('ws','release','iteration');
             INSERT INTO workspace_legacy_projects (legacy_project_id, workspace_id, delivery_project_id)
             VALUES ('legacy-patch','ws','patch'), ('legacy-release','ws','release');
             INSERT INTO workspace_principals (id, kind) VALUES ('operator','person'), ('reader','person');
             INSERT INTO tasks (id, project_id, source, external_id, objective, created_at, status)
             VALUES (100,'legacy-patch','fixture','100','Synthesize a refund',1,'submitted'),
                    (101,'legacy-patch','fixture','101','Audit a refund',1,'submitted'),
                    (102,'legacy-release','fixture','102','Check the release',1,'received');
             INSERT INTO attempts (id, task_id, runner_id, generation, lease_expires_at, status)
             VALUES (200,100,'fixture-runner',1,4,'submitted');
             INSERT INTO reviews (id,project_id,source_task_id,source_attempt_id,source_evidence,source_outcome,
                source_workspace_id,auditor_task_id,status,created_at)
             VALUES (300,'legacy-patch',100,200,'[]','passed','runner-ws',101,'archived',2);
             INSERT INTO events (id, task_id, kind, at) VALUES (400,100,'report_ready',3);
             INSERT INTO outbox (id) VALUES (400);",
        ).unwrap();
        store
    }

    fn permit(
        store: &Store,
        principal: &str,
        project: Option<&str>,
        kind: &str,
        id: &str,
        action: &str,
    ) {
        store.db.execute(
            "INSERT INTO workspace_permissions (principal_id, workspace_id, project_id, object_kind,
                object_id, action, granted_at) VALUES (?1, 'ws', ?2, ?3, ?4, ?5, 1)",
            params![principal, project, kind, id, action],
        ).unwrap();
    }

    fn link(kind: IterationKind) -> IterationLink {
        IterationLink {
            source_instance: "tapd-fixture".into(),
            source_tenant: "tenant-A".into(),
            external_project_id: "app-A".into(),
            external_iteration_id: "iteration-2".into(),
            link_kind: kind,
            reason: "verified project mapping".into(),
        }
    }

    #[test]
    fn iteration_links_keep_schedule_and_delivery_distinct() {
        let mut store = fixture();
        for project in ["patch", "release"] {
            for action in ["iteration_link.read", "iteration_link.write"] {
                permit(
                    &store,
                    "operator",
                    Some(project),
                    "project",
                    project,
                    action,
                );
            }
        }

        let first = store
            .add_iteration_link("operator", "ws", "patch", link(IterationKind::Delivery), 5)
            .unwrap();
        let replay = store
            .add_iteration_link("operator", "ws", "patch", link(IterationKind::Delivery), 6)
            .unwrap();
        assert_eq!(first, replay);
        assert!(matches!(
            store.add_iteration_link(
                "operator",
                "ws",
                "release",
                link(IterationKind::Delivery),
                7
            ),
            Err(Error::Conflict(_))
        ));
        store
            .add_iteration_link(
                "operator",
                "ws",
                "release",
                link(IterationKind::Schedule),
                8,
            )
            .unwrap();
        let rows = store.iteration_links("operator", "ws", "release").unwrap();
        assert_eq!(rows.as_array().unwrap().len(), 1);
        assert_eq!(rows[0]["link_kind"], "schedule");
        assert!(store.iteration_links("reader", "ws", "release").is_err());
    }

    #[test]
    fn share_binding_distinguishes_target_report_revision_and_purpose() {
        let store = fixture();
        store.db.execute_batch(
            "INSERT INTO workspaces (id,organization_id) VALUES ('trial-retail','org');
             INSERT INTO workspace_projects (workspace_id,id,delivery_type)
                 VALUES ('trial-retail','patch','iteration'), ('trial-retail','release','iteration');
             INSERT INTO workspace_legacy_projects (legacy_project_id,workspace_id,delivery_project_id)
                 VALUES ('trial-patch','trial-retail','patch');
             INSERT INTO tasks (id,project_id,source,external_id,objective,created_at,status)
                 VALUES (500,'trial-patch','fixture','500','refund',1,'submitted'),
                        (501,'trial-patch','fixture','501','review refund',1,'submitted');
             INSERT INTO attempts (id,task_id,runner_id,generation,lease_expires_at,status)
                 VALUES (600,500,'trial-runner',1,4,'submitted');
             INSERT INTO reviews (id,project_id,source_task_id,source_attempt_id,source_evidence,source_outcome,
                source_workspace_id,auditor_task_id,status,created_at)
                 VALUES (700,'trial-patch',500,600,'[]','passed','trial-runner',501,'archived',2);
             INSERT INTO events (id,task_id,kind,at) VALUES (800,500,'report_ready',3);
             INSERT INTO outbox (id) VALUES (800);
             INSERT INTO report_snapshots (review_id,outbox_event_id,created_at,document)
                 VALUES (700,800,3,'{\"target_build_id\":\"trial-1\"}');
             INSERT INTO workspace_project_reports (workspace_id,project_id,version,target_build,actor_id,created_at)
                 VALUES ('trial-retail','patch',1,'trial-1','operator',4);"
        ).unwrap();

        let target = |project: &str, version, purpose| share_duty_target(
            &store.db, 500, SnapshotKind::Review, 700, "trial-retail", project, version, purpose,
        );
        let original = target("patch", 1, ReferencePurpose::PriorVerification).unwrap();
        assert_eq!(original.task_id,500);
        assert_eq!(original.object_kind,"review_snapshot");
        assert_eq!(original.object_id,700);
        assert_ne!(original.binding_digest,
            target("patch", 1, ReferencePurpose::RelatedEvidence).unwrap().binding_digest);
        assert!(matches!(target("release", 1, ReferencePurpose::PriorVerification), Err(Error::Forbidden(_))));
        store.db.execute(
            "INSERT INTO workspace_project_reports (workspace_id,project_id,version,target_build,actor_id,created_at)
             VALUES ('trial-retail','patch',2,'trial-2','operator',5)",
            [],
        ).unwrap();
        assert!(matches!(target("patch", 1, ReferencePurpose::PriorVerification), Err(Error::Conflict(_))));
        assert_ne!(original.binding_digest,
            target("patch", 2, ReferencePurpose::PriorVerification).unwrap().binding_digest);
    }

    #[test]
    fn report_reference_preserves_snapshot_and_uses_current_source_permission() {
        let mut store = fixture();
        let document =
            json!({"target_build_id": "6.3.2", "evidence": "source-only fixture"}).to_string();
        store.db.execute(
            "INSERT INTO report_snapshots (review_id, outbox_event_id, created_at, document) VALUES (300,400,3,?1)",
            [&document],
        ).unwrap();
        for project in ["patch", "release"] {
            permit(
                &store,
                "operator",
                Some(project),
                "project",
                project,
                "report.write",
            );
        }
        permit(
            &store,
            "reader",
            Some("patch"),
            "project",
            "patch",
            "report.read",
        );
        permit(
            &store,
            "operator",
            Some("patch"),
            "task",
            "100",
            "report_snapshot.share",
        );
        permit(
            &store,
            "operator",
            Some("patch"),
            "task",
            "100",
            "report_snapshot.read",
        );

        let source = store
            .report_source_identity("operator", 100, SnapshotKind::Review, 300)
            .unwrap();
        assert_eq!(source["digest"], evidence::digest(document.as_bytes()));
        assert!(
            store
                .report_source_identity("reader", 100, SnapshotKind::Review, 300)
                .is_err()
        );
        assert!(matches!(
            store.report_source_identity("operator", 100, SnapshotKind::Review, 301),
            Err(Error::NotFound)
        ));
        for project in ["patch", "release"] {
            store
                .create_project_report(
                    "operator",
                    "ws",
                    project,
                    ProjectReport {
                        expected_previous_version: 0,
                        target_build: "6.4-RC1".into(),
                    },
                    5,
                )
                .unwrap();
        }
        let reference = |digest: &str| ReportReference {
            expected_report_version: 1,
            source_task_id: 100,
            source_snapshot_id: 300,
            source_kind: SnapshotKind::Review,
            snapshot_digest: digest.into(),
            purpose: ReferencePurpose::PriorVerification,
        };
        assert!(matches!(
            store.add_report_reference(
                "operator",
                "ws",
                "release",
                reference(source["digest"].as_str().unwrap()),
                6
            ),
            Err(Error::Conflict(_))
        ));
        assert!(matches!(
            store.add_report_reference("operator", "ws", "patch", reference(&"a".repeat(64)), 6),
            Err(Error::Conflict(_))
        ));
        let write = store
            .add_report_reference(
                "operator",
                "ws",
                "patch",
                reference(source["digest"].as_str().unwrap()),
                6,
            )
            .unwrap();
        let replay = store
            .add_report_reference(
                "operator",
                "ws",
                "patch",
                reference(source["digest"].as_str().unwrap()),
                7,
            )
            .unwrap();
        assert_eq!(write, replay);

        let denied = store
            .project_report_references("reader", "ws", "patch", 1)
            .unwrap();
        assert_eq!(denied["references"], json!([]));
        permit(
            &store,
            "reader",
            Some("patch"),
            "task",
            "100",
            "report_snapshot.read",
        );
        let allowed = store
            .project_report_references("reader", "ws", "patch", 1)
            .unwrap();
        assert_eq!(
            allowed["references"][0]["build_comparison"],
            "distinct_build"
        );
        assert_eq!(allowed["references"][0]["source_build"], "6.3.2");
        assert!(!allowed.to_string().contains("source-only fixture"));
        store.db.execute_batch(
            "INSERT INTO leader_plans (task_id, version, project_id, leader_task_id, leader_attempt_id,
                proposal_digest, status, created_at) VALUES (100,1,'legacy-patch',100,200,'fixture','accepted',2);
             INSERT INTO demand_deliveries (task_id, plan_version) VALUES (100,1);
             INSERT INTO events (id, task_id, kind, at) VALUES (401,100,'report_ready',4);
             INSERT INTO outbox (id) VALUES (401);
             INSERT INTO demand_delivery_decisions (id,task_id,plan_version,report_digest,decision,note,actor_id,
                outbox_event_id,document,decided_at)
             VALUES (300,100,1,'fixture','archive','fixture','operator',401,'{}',4);",
        ).unwrap();
        let grouped = store
            .report_source_identity("operator", 100, SnapshotKind::Group, 300)
            .unwrap();
        store
            .add_report_reference(
                "operator",
                "ws",
                "patch",
                ReportReference {
                    source_kind: SnapshotKind::Group,
                    ..reference(grouped["digest"].as_str().unwrap())
                },
                8,
            )
            .unwrap();
        let combined = store
            .project_report_references("reader", "ws", "patch", 1)
            .unwrap();
        assert_eq!(combined["references"][1]["source_kind"], "group");
        assert_eq!(
            combined["references"][1]["build_comparison"],
            "source_build_unknown"
        );
        store.db.execute(
            "UPDATE workspace_permissions SET active = 0 WHERE principal_id='reader' AND action='report_snapshot.read'", [],
        ).unwrap();
        assert_eq!(
            store
                .project_report_references("reader", "ws", "patch", 1)
                .unwrap()["references"],
            json!([])
        );
        let preserved: String = store
            .db
            .query_row(
                "SELECT document FROM report_snapshots WHERE review_id = 300",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(preserved, document);
    }

    #[test]
    fn preview_never_creates_a_catalog_grant_and_ordinary_withdrawal_unassigns() {
        let mut store = fixture();
        let checksum = "a".repeat(64);
        store.db.execute_batch(
            "INSERT INTO asset_catalog_projects (project_id,organization_id,access_digest,registered_at)
             VALUES ('legacy-patch','org','fixture-digest-A',1), ('legacy-release','org','fixture-digest-B',1);",
        ).unwrap();
        store.db.execute(
            "INSERT INTO evidence_uploads (attempt_id,digest,size_bytes,uploaded_at) VALUES (200,?1,10,2)",
            [&checksum],
        ).unwrap();
        store.db.execute(
            "INSERT INTO asset_catalog_revisions (id,source_project_id,asset_id,version,digest,source_attempt_id,
                source_evidence_digest,applicable_scope,created_at,validation_reference,validated_at)
             VALUES (500,'legacy-patch','refund-rules','v3',?1,200,?1,'fixture',2,'fixture approval',3)",
            [&checksum],
        ).unwrap();
        permit(
            &store,
            "operator",
            Some("patch"),
            "asset_version",
            "500",
            "asset_version.publish",
        );
        permit(
            &store,
            "operator",
            Some("patch"),
            "asset_version",
            "500",
            "asset_version.withdraw",
        );
        permit(
            &store,
            "operator",
            Some("release"),
            "project",
            "release",
            "asset_publication.receive",
        );
        permit(
            &store,
            "operator",
            Some("release"),
            "asset_publication",
            "*",
            "target_rule.preview",
        );
        permit(
            &store,
            "operator",
            Some("release"),
            "asset_publication",
            "*",
            "asset_publication.read",
        );
        permit(
            &store,
            "operator",
            Some("release"),
            "task",
            "102",
            "target_rule.adopt",
        );
        permit(
            &store,
            "reader",
            Some("release"),
            "asset_publication",
            "*",
            "asset_publication.read",
        );

        let publication = |build: Option<&str>| AssetPublication {
            target_project_id: Some("release".into()),
            target_build: build.map(str::to_owned),
            visible_until: build.map(|_| 30),
            approval_reference: "fixture-review-reference".into(),
        };
        let preview = store
            .publish_workspace_asset("operator", "ws", 500, publication(Some("6.4-RC1")), 10)
            .unwrap();
        assert!(
            store
                .workspace_asset_publication("reader", "ws", preview.id, 11)
                .is_err()
        );
        assert_eq!(
            store
                .workspace_asset_publication("operator", "ws", preview.id, 11)
                .unwrap()["state"],
            "preview"
        );

        let adopted = store
            .adopt_workspace_asset(
                "operator",
                "ws",
                preview.id,
                102,
                AssetAdoption {
                    expected_scope_version: 1,
                    approval_reference: "fixture adopt".into(),
                },
                12,
            )
            .unwrap();
        assert_eq!(adopted["included_in_release"], false);
        let count: i64 = store
            .db
            .query_row("SELECT COUNT(*) FROM asset_catalog_grants", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(count, 0);
        assert!(matches!(
            store.workspace_asset_publication("operator", "ws", preview.id, 30),
            Err(Error::NotFound)
        ));

        let published = store
            .publish_workspace_asset("operator", "ws", 500, publication(None), 13)
            .unwrap();
        let granted: String = store
            .db
            .query_row(
                "SELECT target_project_id FROM asset_catalog_grants",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(granted, "legacy-release");
        let selections: i64 = store
            .db
            .query_row("SELECT COUNT(*) FROM asset_catalog_selections", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(selections, 0);
        store
            .withdraw_workspace_asset(
                "operator",
                "ws",
                500,
                AssetWithdraw {
                    reason: "fixture retirement".into(),
                },
                14,
            )
            .unwrap();
        assert_eq!(
            store
                .workspace_asset_publication("operator", "ws", published.id, 15)
                .unwrap()["state"],
            "withdrawn"
        );
        let remaining: i64 = store
            .db
            .query_row(
                "SELECT COUNT(*) FROM asset_catalog_usable WHERE revision_id=500",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(remaining, 0);
    }
}
