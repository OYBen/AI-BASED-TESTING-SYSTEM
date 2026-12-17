use std::{fs::File, io::Read, path::PathBuf};

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use super::{
    Store, group_delivery, report, review, valid_text,
    workspace_auth::{require_workspace_permission, task_business_version},
    workspace_direct::evidence_scope,
    workspace_scope::{WorkspaceScope, task_scope},
};
use crate::{evidence::valid_digest, model::Error};

const MAX_SOURCE_BYTES: usize = 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PublicationQuery {
    review_id: Option<i64>,
    report_version: Option<i64>,
    report_digest: Option<String>,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum ContextKind {
    Task,
    GroupReport,
    SingleReport,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadScope {
    principal_id: String,
    workspace_id: String,
    project_id: Option<String>,
    task_id: i64,
    kind: ContextKind,
    review_id: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SourceLocation {
    workspace_id: String,
    file: PathBuf,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SourceSnapshot {
    schema_version: u32,
    workspace_id: String,
    decisions: Vec<Decision>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Decision {
    scope: PublicationScope,
    decision: String,
    basis: String,
    decided_at: i64,
}

#[derive(Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(deny_unknown_fields)]
pub(crate) struct PublicationScope {
    workspace_id: String,
    project_id: Option<String>,
    task_id: i64,
    scope_version: i64,
    context: PublicationContext,
}

#[derive(Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum PublicationContext {
    Task {
        business_version: i64,
    },
    GroupReport {
        report_version: i64,
        report_digest: String,
    },
    SingleReport {
        review_id: i64,
        report_version: i64,
        report_digest: String,
    },
}

#[derive(Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub(crate) enum PublicationState {
    Forbidden,
    SourceUnconnected,
    NotRecorded,
    ReadFailed,
    Decided {
        decision: String,
        basis: String,
        decided_at: i64,
        scope: PublicationScope,
    },
}

impl PublicationQuery {
    fn kind(&self) -> ContextKind {
        if self.review_id.is_some() {
            ContextKind::SingleReport
        } else if self.report_version.is_some() || self.report_digest.is_some() {
            ContextKind::GroupReport
        } else {
            ContextKind::Task
        }
    }

    fn report_key(&self) -> Result<Option<(i64, &str)>, Error> {
        match (self.report_version, self.report_digest.as_deref()) {
            (None, None) => Ok(None),
            (Some(version), Some(digest)) if version > 0 && valid_digest(digest) => {
                Ok(Some((version, digest)))
            }
            _ => Err(Error::BadRequest("请提供一致的报告版本和摘要")),
        }
    }
}

impl PublicationScope {
    fn valid(&self, workspace: &str) -> bool {
        self.workspace_id == workspace
            && self.task_id > 0
            && self.scope_version > 0
            && self
                .project_id
                .as_ref()
                .is_none_or(|project| !project.is_empty())
            && match &self.context {
                PublicationContext::Task { business_version } => *business_version >= 0,
                PublicationContext::GroupReport {
                    report_version,
                    report_digest,
                } => *report_version > 0 && valid_digest(report_digest),
                PublicationContext::SingleReport {
                    review_id,
                    report_version,
                    report_digest,
                } => *review_id > 0 && *report_version > 0 && valid_digest(report_digest),
            }
    }
}

fn configuration<T: serde::de::DeserializeOwned>(name: &str) -> Result<Vec<T>, ()> {
    match std::env::var(name) {
        Ok(raw) => serde_json::from_str(&raw).map_err(|_| ()),
        Err(std::env::VarError::NotPresent) => Ok(Vec::new()),
        Err(_) => Err(()),
    }
}

fn resolve_decision(scope: PublicationScope, now: i64) -> PublicationState {
    let Ok(sources) = configuration::<SourceLocation>("COORDINATOR_PUBLICATION_SOURCES") else {
        return PublicationState::ReadFailed;
    };
    let mut matched = sources
        .iter()
        .filter(|source| source.workspace_id == scope.workspace_id);
    let Some(source) = matched.next() else {
        return PublicationState::SourceUnconnected;
    };
    if matched.next().is_some() || !source.file.is_absolute() {
        return PublicationState::ReadFailed;
    }
    let source = (|| {
        let file = File::open(&source.file).ok()?;
        if !file.metadata().ok()?.is_file() {
            return None;
        }
        let mut content = Vec::new();
        file.take(MAX_SOURCE_BYTES as u64 + 1)
            .read_to_end(&mut content)
            .ok()?;
        if content.len() > MAX_SOURCE_BYTES {
            return None;
        }
        let document: SourceSnapshot = serde_json::from_slice(&content).ok()?;
        if document.schema_version != 1 || document.workspace_id != scope.workspace_id {
            return None;
        }
        let mut seen = std::collections::HashSet::new();
        for item in &document.decisions {
            if !item.scope.valid(&document.workspace_id)
                || !valid_text(&item.decision, 256)
                || !valid_text(&item.basis, 4096)
                || !(1..=now).contains(&item.decided_at)
                || !seen.insert(&item.scope)
            {
                return None;
            }
        }
        Some(document)
    })();
    let Some(source) = source else {
        return PublicationState::ReadFailed;
    };
    match source
        .decisions
        .into_iter()
        .find(|item| item.scope == scope)
    {
        Some(item) => PublicationState::Decided {
            decision: item.decision,
            basis: item.basis,
            decided_at: item.decided_at,
            scope: item.scope,
        },
        None => PublicationState::NotRecorded,
    }
}

impl Store {
    pub(crate) fn workspace_publication_state(
        &self,
        principal: &str,
        task: i64,
        query: PublicationQuery,
        now: i64,
    ) -> Result<PublicationState, Error> {
        let system=super::workbench_accounts::browser_system_authority(principal);
        // Evaluate the reader grant before revealing whether a report exists.
        let grants=configuration::<ReadScope>("COORDINATOR_PUBLICATION_READ_SCOPES").unwrap_or_default();
        let mut matching=grants.iter().filter(|grant| {
            grant.principal_id==principal && grant.task_id==task && grant.kind==query.kind()
                && grant.review_id==query.review_id
        }).peekable();
        if !system && matching.peek().is_none() {
            return Ok(PublicationState::Forbidden);
        }
        let Some(scope) = task_scope(&self.db, task)? else {
            return Ok(PublicationState::Forbidden);
        };
        if !system && !matching.any(|grant| grant.workspace_id==scope.workspace_id && grant.project_id==scope.delivery_project_id) {
            return Ok(PublicationState::Forbidden);
        }
        match require_workspace_permission(
            &self.db,
            principal,
            "task.read",
            &scope.workspace_id,
            scope.delivery_project_id.as_deref(),
            "task",
            &task.to_string(),
        ) {
            Ok(()) => (),
            Err(Error::Forbidden(_)) | Err(Error::NotFound) => {
                return Ok(PublicationState::Forbidden);
            }
            Err(error) => return Err(error),
        }
        let context = match query.kind() {
            ContextKind::Task => PublicationContext::Task {
                business_version: task_business_version(&self.db, task)?,
            },
            ContextKind::SingleReport => {
                let Some(review_id) = query.review_id else {
                    return Err(Error::NotFound);
                };
                let (version, digest) = self.single_publication_key(task, &scope, review_id)?;
                if query
                    .report_key()?
                    .is_some_and(|key| key != (version, digest.as_str()))
                {
                    return Err(Error::NotFound);
                }
                PublicationContext::SingleReport {
                    review_id,
                    report_version: version,
                    report_digest: digest,
                }
            }
            ContextKind::GroupReport => {
                let (version, digest) = query.report_key()?.ok_or(Error::NotFound)?;
                if !self.has_group_publication_key(task, version, digest)? {
                    return Err(Error::NotFound);
                }
                PublicationContext::GroupReport {
                    report_version: version,
                    report_digest: digest.into(),
                }
            }
        };
        Ok(resolve_decision(
            PublicationScope {
                workspace_id: scope.workspace_id,
                project_id: scope.delivery_project_id,
                task_id: task,
                scope_version: scope.scope_version,
                context,
            },
            now,
        ))
    }

    fn single_publication_key(
        &self,
        task: i64,
        scope: &WorkspaceScope,
        review_id: i64,
    ) -> Result<(i64, String), Error> {
        let current = review::read_review(&self.db, review_id)?;
        if current.source_task_id != task
            || evidence_scope(&self.db, task, current.source_attempt_id)? != *scope
        {
            return Err(Error::NotFound);
        }
        if current.status == "archived" {
            let document = self.report_snapshot(review_id)?;
            return document["acceptance_version"]
                .as_i64()
                .zip(document["report_identity"].as_str())
                .filter(|(version, digest)| *version > 0 && valid_digest(digest))
                .map(|(version, digest)| (version, digest.into()))
                .ok_or(Error::NotFound);
        }
        if let Some(prior) = current.acceptance_resolution {
            return Ok((prior.acceptance_version, prior.report_identity));
        }
        if current.status != "awaiting_acceptance" {
            return Err(Error::NotFound);
        }
        let draft = report::draft(&self.db, &current)?;
        Ok((report::ACCEPTANCE_VERSION, report::identity(&draft)?))
    }

    fn has_group_publication_key(
        &self,
        task: i64,
        version: i64,
        digest: &str,
    ) -> Result<bool, Error> {
        let archived: Option<()> = self
            .db
            .query_row(
                "SELECT 1 FROM demand_delivery_decisions
             WHERE task_id=?1 AND plan_version=?2 AND report_digest=?3 AND decision='archive'",
                params![task, version, digest],
                |_| Ok(()),
            )
            .optional()?;
        if archived.is_some() {
            return Ok(true);
        }
        let current = self.demand_progress(task)?;
        group_delivery::require_group_scope(&self.db, &current)?;
        Ok(current.plan_version == version && current.report_digest.as_deref() == Some(digest))
    }
}
