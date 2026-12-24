use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Component, Path};

use super::{
    Store, knowledge_sources::commit_id, valid_text, workbench_overview::documents,
    workspace_auth::require_workspace_permission,
};
use crate::{
    evidence::{digest, valid_digest},
    model::Error,
    runner_auth::{RunnerBinding, RunnerPolicy},
};

const STALE: Error = Error::Conflict("knowledge authorization changed");
const INVALID: Error = Error::BadRequest("invalid knowledge receipt");

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct Pin {
    workspace_id: String,
    project_id: Option<String>,
    address: String,
    git_ref: String,
    commit: String,
    #[serde(default)]
    fallback_commits: Vec<String>,
}

fn pins() -> Result<Vec<Pin>, Error> {
    let Some(path) = std::env::var_os("COORDINATOR_KNOWLEDGE_GIT_PINS_FILE") else {
        return Ok(vec![]);
    };
    let bytes = std::fs::read(path)
        .map_err(|_| Error::Internal("could not read trusted knowledge pins".into()))?;
    if bytes.len() > 1024 * 1024 {
        return Err(INVALID);
    }
    let values: Vec<Pin> = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
    for (index, pin) in values.iter().enumerate() {
        if !commit_id(&pin.commit)
            || pin.fallback_commits.len() > 16
            || pin.fallback_commits.iter().enumerate().any(|(i, commit)| {
                !commit_id(commit)
                    || commit == &pin.commit
                    || pin.fallback_commits[..i].contains(commit)
            })
            || values[..index].iter().any(|other| {
                other.workspace_id == pin.workspace_id
                    && other.project_id == pin.project_id
                    && other.address == pin.address
                    && other.git_ref == pin.git_ref
            })
        {
            return Err(INVALID);
        }
    }
    Ok(values)
}

#[derive(Deserialize, Serialize)]
pub(crate) struct SyncReport {
    event_id: String,
    generation: String,
    source_id: i64,
    workspace_id: String,
    project_id: Option<String>,
    commit: String,
    active_commit: Option<String>,
    status: String,
    error_code: Option<String>,
    #[serde(default)]
    data_root: Option<String>,
}

#[derive(Deserialize, Serialize)]
pub(crate) struct Receipt {
    event_id: String,
    generation: String,
    source_id: i64,
    workspace_id: String,
    project_id: Option<String>,
    commit: String,
    relative_path: String,
    local_path: Option<String>,
    digest: String,
    name: String,
    kind: String,
    state: String,
    agent_id: Option<String>,
    attempt_id: Option<i64>,
    evidence_ref: String,
}

#[derive(Deserialize)]
pub(crate) struct RunnerKnowledgeQuery {
    runner_id: String,
    workspace_id: String,
    project_id: Option<String>,
    after: Option<i64>,
}

fn repository<'a>(
    manifest: &'a Value,
    source: i64,
    space: &str,
    project: Option<&str>,
) -> Option<&'a Value> {
    manifest["repositories"].as_array()?.iter().find(|entry| {
        entry["source_id"] == source
            && entry["workspace_id"] == space
            && entry["project_id"] == json!(project)
    })
}

fn allows_commit(repository: &Value, commit: &str) -> bool {
    repository["commit"] == commit
        || repository["fallback_commits"]
            .as_array()
            .is_some_and(|commits| commits.iter().any(|entry| entry == commit))
}

fn authorized<'a>(
    manifest: &'a Value,
    generation: &str,
    source: i64,
    space: &str,
    project: Option<&str>,
    commit: &str,
) -> Result<&'a Value, Error> {
    if manifest["generation"] != generation {
        return Err(STALE);
    }
    repository(manifest, source, space, project)
        .filter(|repo| allows_commit(repo, commit))
        .ok_or(STALE)
}

fn relative_path(value: &str) -> bool {
    valid_text(value, 1024)
        && !value.contains(['\\', ':'])
        && value
            .split('/')
            .all(|p| !p.is_empty() && p != "." && p != "..")
        && Path::new(value)
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}

impl Store {
    pub(crate) fn knowledge_search_plan(
        &self, binding: &RunnerBinding, attempt: i64, query: &str, now:i64,
    ) -> Result<Option<crate::hindsight::Plan>,Error> {
        let manifest=self.knowledge_attempt_manifest(binding,attempt,now)?;
        let actor:Option<(String,String,String,i64)>=self.db.query_row(
            "SELECT s.actor,s.ws,s.project,s.task FROM attempts a
             JOIN master_case_activity_workers x ON x.task_id=a.task_id
             JOIN memory_scope s ON s.work=x.work_id
             WHERE a.id=? AND a.status='running' AND a.lease_expires_at>?",
            params![attempt,now],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?;
        let Some((actor,ws,p,task))=actor else{return Ok(None)};
        if require_workspace_permission(&self.db,&actor,"task.read",&ws,Some(&p),"task",&task.to_string()).is_err(){
            return Ok(None);
        }
        Ok(crate::hindsight::Plan::knowledge(&manifest,&ws,&p,&actor,query))
    }

    pub(crate) fn knowledge_attempt_manifest(
        &self,
        binding: &RunnerBinding,
        attempt: i64,
        now: i64,
    ) -> Result<Value, Error> {
        self.authorize_runner_attempt(attempt, binding)?;
        let mut manifest = self.knowledge_manifest(binding, now)?;
        let scope:Option<(String,Option<String>)>=self.db.query_row(
            "SELECT f.workspace_id,f.project_id FROM attempt_delivery_scopes f JOIN attempts a ON a.id=f.attempt_id
             WHERE a.id=?1 AND a.status IN ('claimed','loaded','running') AND a.lease_expires_at>?2",
            params![attempt,now],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
        manifest["repositories"]
            .as_array_mut()
            .ok_or(INVALID)?
            .retain(|entry| {
                scope.as_ref().is_some_and(|(space, project)| {
                    entry["workspace_id"] == space.as_str() && entry["project_id"] == json!(project)
                })
            });
        Ok(manifest)
    }

    pub(crate) fn knowledge_manifest(
        &self,
        binding: &RunnerBinding,
        now: i64,
    ) -> Result<Value, Error> {
        self.require_runner_valid(binding, now)?;
        self.knowledge_manifest_from(binding, now, &pins()?)
    }

    fn knowledge_manifest_from(
        &self,
        binding: &RunnerBinding,
        now: i64,
        pins: &[Pin],
    ) -> Result<Value, Error> {
        let mut repositories = Vec::new();
        let rows=documents(&self.db,
            "SELECT json_object('source_id',s.id,'workspace_id',p.workspace_id,'project_id',p.id,
             'source_project_id',s.project_id,'address',s.address,'git_ref',s.git_ref,'index_revision',s.index_revision,
             'legacy_project',m.legacy_project_id,'layout_version',1,'name',s.name)
             FROM workspace_projects p JOIN workspaces w ON w.id=p.workspace_id AND w.status='active'
             JOIN knowledge_sources s ON s.workspace_id=p.workspace_id
             LEFT JOIN workspace_legacy_projects m ON m.workspace_id=p.workspace_id AND m.delivery_project_id=p.id
             LEFT JOIN knowledge_inheritance i ON i.workspace_id=p.workspace_id AND i.project_id=p.id
             WHERE p.status='active' AND s.active=1 AND s.source_type='git' AND s.usage IN ('input','both')
               AND (s.project_id=p.id OR (s.project_id IS NULL AND i.enabled=1 AND NOT EXISTS(
                 SELECT 1 FROM knowledge_exclusions e WHERE e.workspace_id=p.workspace_id AND e.project_id=p.id AND e.source_id=s.id)))
             UNION ALL
             SELECT json_object('source_id',s.id,'workspace_id',s.workspace_id,'project_id',NULL,
               'source_project_id',NULL,'address',s.address,'git_ref',s.git_ref,'index_revision',s.index_revision,
               'layout_version',1,'name',s.name)
             FROM knowledge_sources s JOIN workspaces w ON w.id=s.workspace_id AND w.status='active'
             WHERE s.project_id IS NULL AND s.active=1 AND s.source_type='git' AND s.usage IN ('input','both')
             ORDER BY 1",[])?;
        for mut row in rows {
            let space = row["workspace_id"].as_str().ok_or(INVALID)?;
            let project = row["project_id"].as_str();
            let allowed = match project {
                Some(project) => {
                    binding.enrolled_scope() == Some((space, project))
                        || (binding.enrolled_scope().is_none()
                            && (binding.can_plan_master(space, project)
                                || row["legacy_project"]
                                    .as_str()
                                    .is_some_and(|legacy| binding.owns_knowledge_project(legacy))))
                }
                None => binding.can_plan_master_direct(space),
            };
            if !allowed {
                continue;
            }
            if let Some(pin) = pins.iter().find(|pin| {
                pin.workspace_id == space
                    && json!(pin.project_id) == row["source_project_id"]
                    && row["address"] == pin.address
                    && row["git_ref"] == pin.git_ref
            }) {
                row["commit"] = json!(pin.commit);
                row["fallback_commits"] = json!(pin.fallback_commits);
                row.as_object_mut().ok_or(INVALID)?.remove("legacy_project");
                repositories.push(row);
            }
        }
        let generation = digest(&serde_json::to_vec(&(
            binding.runner_id(),
            binding.token_sha256(),
            &repositories,
        ))?);
        Ok(
            json!({"runner_id":binding.runner_id(),"generation":generation,"issued_at":now,
            "expires_at":binding.expires_at().map_or(now+60,|end|end.min(now+60)),"repositories":repositories}),
        )
    }

    pub(crate) fn knowledge_sync_report(
        &self,
        binding: &RunnerBinding,
        report: SyncReport,
        now: i64,
    ) -> Result<Value, Error> {
        let manifest = self.knowledge_manifest(binding, now)?;
        self.record_knowledge_sync(binding, report, now, &manifest)
    }

    fn record_knowledge_sync(
        &self,
        binding: &RunnerBinding,
        report: SyncReport,
        now: i64,
        manifest: &Value,
    ) -> Result<Value, Error> {
        let repo = authorized(
            manifest,
            &report.generation,
            report.source_id,
            &report.workspace_id,
            report.project_id.as_deref(),
            &report.commit,
        )?;
        if repo["commit"] != report.commit {
            return Err(STALE);
        }
        if report
            .data_root
            .as_deref()
            .is_some_and(|root| !valid_text(root, 2048) || !Path::new(root).is_absolute())
        {
            return Err(INVALID);
        }
        if !valid_text(&report.event_id, 128)
            || !matches!(report.status.as_str(), "active" | "failed")
            || report
                .active_commit
                .as_deref()
                .is_some_and(|v| !commit_id(v))
            || (report.status == "active"
                && (report.active_commit.as_deref() != Some(&report.commit)
                    || report.error_code.is_some()))
            || (report.status == "failed"
                && !report.error_code.as_deref().is_some_and(|v| {
                    matches!(
                        v,
                        "fetch_failed" | "invalid_commit" | "invalid_layout" | "activation_failed"
                    )
                }))
        {
            return Err(INVALID);
        }
        let tx = self.db.unchecked_transaction()?;
        let mut recorded = serde_json::to_value(&report)?;
        recorded["repository_address"] = repo["address"].clone();
        recorded["git_ref"] = repo["git_ref"].clone();
        let payload = serde_json::to_string(&recorded)?;
        let prior: Option<String> = tx
            .query_row(
                "SELECT payload FROM knowledge_runner_sync WHERE runner_id=?1 AND event_id=?2",
                params![binding.runner_id(), report.event_id],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(prior) = prior {
            if prior != payload {
                return Err(STALE);
            }
            return Ok(json!({"recorded":true,"reused":true}));
        }
        if report.status == "failed" {
            if let Some(commit) = &report.active_commit {
                if !allows_commit(repo,commit) || !tx.query_row("SELECT EXISTS(SELECT 1 FROM knowledge_runner_sync
                    WHERE runner_id=?1 AND source_id=?2 AND workspace_id=?3 AND project_id IS ?4
                      AND commit_id=?5 AND status='active' AND json_extract(payload,'$.repository_address')=?6
                      AND json_extract(payload,'$.git_ref')=?7 AND json_extract(payload,'$.data_root') IS ?8)",
                    params![binding.runner_id(),report.source_id,report.workspace_id,report.project_id,commit,
                        repo["address"].as_str(),repo["git_ref"].as_str(),report.data_root],|r|r.get::<_,bool>(0))? {
                    return Err(INVALID);
                }
            }
        }
        tx.execute(
            "INSERT INTO knowledge_runner_sync VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
            params![
                binding.runner_id(),
                report.event_id,
                report.source_id,
                report.workspace_id,
                report.project_id,
                report.generation,
                report.commit,
                report.active_commit,
                report.status,
                report.error_code,
                now,
                payload
            ],
        )?;
        if report.status == "active" {
            tx.execute(
                "UPDATE knowledge_sources SET source_version=?2 WHERE id=?1",
                params![report.source_id, report.commit],
            )?;
        }
        tx.commit()?;
        Ok(json!({"recorded":true,"reused":false}))
    }

    pub(crate) fn knowledge_receipt(
        &self,
        binding: &RunnerBinding,
        report: Receipt,
        now: i64,
    ) -> Result<Value, Error> {
        let manifest = self.knowledge_manifest(binding, now)?;
        self.record_knowledge_receipt(binding, report, now, &manifest)
    }

    fn record_knowledge_receipt(
        &self,
        binding: &RunnerBinding,
        report: Receipt,
        now: i64,
        manifest: &Value,
    ) -> Result<Value, Error> {
        authorized(
            manifest,
            &report.generation,
            report.source_id,
            &report.workspace_id,
            report.project_id.as_deref(),
            &report.commit,
        )?;
        if !valid_text(&report.event_id, 128)
            || !relative_path(&report.relative_path)
            || !valid_digest(&report.digest)
            || !valid_text(&report.name, 256)
            || !matches!(report.kind.as_str(), "skill" | "knowledge")
            || !matches!(report.state.as_str(), "discovered" | "loaded" | "used")
            || !valid_digest(&report.evidence_ref)
            || report
                .local_path
                .as_deref()
                .is_some_and(|p| !valid_text(p, 2048))
            || report
                .agent_id
                .as_deref()
                .is_some_and(|p| !valid_text(p, 256))
        {
            return Err(INVALID);
        }
        let attempt = report.attempt_id.ok_or(INVALID)?;
        self.authorize_runner_attempt(attempt, binding)?;
        let frozen:Option<(String,Option<String>,i64)>=self.db.query_row(
            "SELECT s.workspace_id,s.project_id,s.scope_version FROM attempt_delivery_scopes s JOIN attempts a ON a.id=s.attempt_id
               WHERE a.id=?1 AND a.status='running' AND a.lease_expires_at>?2",
            params![attempt,now],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
        if !frozen.is_some_and(|(space, project, _)| {
            space == report.workspace_id && project == report.project_id
        }) {
            return Err(Error::NotFound);
        }
        let size:i64=self.db.query_row("SELECT size_bytes FROM evidence_uploads WHERE attempt_id=?1 AND digest=?2 AND size_bytes<=65536",
            params![attempt,report.evidence_ref],|r|r.get(0)).optional()?.ok_or(INVALID)?;
        let evidence = crate::model::Evidence {
            reference: format!("{}.json", report.evidence_ref),
            digest: report.evidence_ref.clone(),
        };
        let bytes = crate::evidence::read(&self.evidence_dir, attempt, &evidence, size as usize)?;
        let proof: Value = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
        if proof["runner_id"] != binding.runner_id()
            || proof["attempt_id"] != attempt
            || proof["source_id"] != report.source_id
            || proof["commit"] != report.commit
            || proof["relative_path"] != report.relative_path
            || proof["digest"] != report.digest
            || proof["local_path"] != json!(report.local_path)
            || proof["agent_id"] != json!(report.agent_id)
            || report.agent_id.as_deref().is_none()
            || report.local_path.as_deref().is_none()
        {
            return Err(INVALID);
        }
        let observation = &proof["observation"];
        let mut recorded = serde_json::to_value(&report)?;
        if report.state == "discovered" {
            if report.kind != "skill"
                || proof["kind"] != "codex_discovery"
                || observation["method"] != "skills/list"
                || observation["scope"] != "repo"
                || observation["enabled"] != true
                || observation["name"] != report.name
            {
                return Err(INVALID);
            }
            if let Some(frozen) = proof["frozen_authorization_generation"].as_str() {
                let observed = proof["observed_at"]
                    .as_i64()
                    .filter(|at| *at > 0 && *at <= now + 5)
                    .ok_or(INVALID)?;
                if !valid_digest(frozen) {
                    return Err(INVALID);
                }
                recorded["frozen_authorization_generation"] = json!(frozen);
                recorded["observed_at"] = json!(observed);
            }
        } else {
            let action = if report.state == "loaded" {
                "adopt"
            } else {
                "read"
            };
            if proof["proof_type"] != "codex_hosted_knowledge"
                || proof["state"] != report.state
                || proof["generation"] != report.generation
                || proof["workspace_id"] != report.workspace_id
                || proof["project_id"] != json!(report.project_id)
                || proof["kind"] != report.kind
                || proof["name"] != report.name
                || !proof["entry_id"].as_str().is_some_and(valid_digest)
                || observation["method"] != "item/tool/call"
                || observation["action"] != action
                || observation["success"] != true
                || !["thread_id", "turn_id", "call_id"].iter().all(|key| {
                    observation[*key]
                        .as_str()
                        .is_some_and(|id| valid_text(id, 192))
                })
            {
                return Err(INVALID);
            }
            recorded["host_event"] = observation.clone();
            recorded["entry_id"] = proof["entry_id"].clone();
        }
        let payload = serde_json::to_string(&recorded)?;
        let tx = self.db.unchecked_transaction()?;
        let prior: Option<String> = tx
            .query_row(
                "SELECT payload FROM knowledge_runner_receipts WHERE runner_id=?1 AND event_id=?2",
                params![binding.runner_id(), report.event_id],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(prior) = prior {
            if prior != payload {
                return Err(STALE);
            }
            return Ok(json!({"recorded":true,"reused":true}));
        }
        if report.state == "used" && !tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM knowledge_runner_receipts
               WHERE runner_id=?1 AND source_id=?2 AND attempt_id=?3 AND commit_id=?4 AND relative_path=?5 AND digest=?6
                 AND state='loaded' AND json_extract(payload,'$.entry_id')=?7
                 AND json_extract(payload,'$.host_event.thread_id')=?8 AND json_extract(payload,'$.host_event.turn_id')=?9)",
            params![binding.runner_id(),report.source_id,attempt,report.commit,report.relative_path,report.digest,
                proof["entry_id"].as_str(),observation["thread_id"].as_str(),observation["turn_id"].as_str()],
            |row|row.get::<_,bool>(0))? {
            return Err(STALE);
        }
        tx.execute("INSERT INTO knowledge_runner_receipts(runner_id,event_id,source_id,workspace_id,project_id,commit_id,
           relative_path,digest,state,attempt_id,at,payload) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
           params![binding.runner_id(),report.event_id,report.source_id,report.workspace_id,report.project_id,
                report.commit,report.relative_path,report.digest,report.state,report.attempt_id,now,payload])?;
        tx.commit()?;
        Ok(json!({"recorded":true,"reused":false}))
    }

    pub(crate) fn runner_knowledge(
        &self,
        actor: &str,
        query: RunnerKnowledgeQuery,
        policy: &RunnerPolicy,
        now: i64,
    ) -> Result<Value, Error> {
        let space = &query.workspace_id;
        let project = query.project_id.as_deref();
        require_workspace_permission(
            &self.db,
            actor,
            "operations.read",
            space,
            project,
            if project.is_some() {
                "project"
            } else {
                "workspace"
            },
            project.unwrap_or(space),
        )?;
        let space_read = require_workspace_permission(
            &self.db,
            actor,
            "workspace.read",
            space,
            None,
            "workspace",
            space,
        )
        .is_ok();
        let project_read = project.is_some_and(|id| {
            require_workspace_permission(
                &self.db,
                actor,
                "project.read",
                space,
                Some(id),
                "project",
                id,
            )
            .is_ok()
        });
        let enrolled = self.db.query_row(
            "SELECT c.token_sha256 FROM execution_node_credentials c JOIN execution_nodes n ON n.id=c.node_id
              WHERE n.id=?1 AND n.workspace_id=?2 AND n.project_id IS ?3
                AND c.component='runner' AND c.revoked_at IS NULL",
            params![query.runner_id,space,project], |row| row.get::<_,String>(0)).optional()?
             .map(|hash| match self.enrolled_runner_binding(&hash) {
                Ok(binding) => Ok(Some(binding)),
                Err(Error::Unauthorized) => Ok(None),
                Err(error) => Err(error),
            }).transpose()?.flatten();
        let manifest = enrolled
            .as_ref()
            .or_else(|| policy.knowledge_binding(&query.runner_id))
            .filter(|binding| self.require_runner_valid(binding, now).is_ok())
            .map(|binding| self.knowledge_manifest(binding, now))
            .transpose()?;
        let mut sync=documents(&self.db,
           "SELECT json_object('source_id',v.source_id,'source_name',s.name,'latest_authorized_commit',NULL,
             'reported_commit',v.commit_id,'active_commit',NULL,'last_enabled_commit',v.active_commit,
             'repository_address',json_extract(v.payload,'$.repository_address'),'git_ref',json_extract(v.payload,'$.git_ref'),
             'data_root',json_extract(v.payload,'$.data_root'),'status','authorization_inactive','reported_status',v.status,'error_code',v.error_code,'recorded_at',v.recorded_at)
            FROM knowledge_runner_sync v JOIN knowledge_sources s ON s.id=v.source_id AND s.workspace_id=v.workspace_id
            WHERE v.runner_id=?1 AND v.workspace_id=?2 AND v.project_id IS ?3
              AND ((s.project_id IS NULL AND ?4) OR (s.project_id=?3 AND ?5))
              AND v.rowid=(SELECT x.rowid FROM knowledge_runner_sync x WHERE x.runner_id=v.runner_id
                AND x.workspace_id=v.workspace_id AND x.project_id IS v.project_id AND x.source_id=v.source_id
                ORDER BY x.recorded_at DESC,x.rowid DESC LIMIT 1)
            ORDER BY s.id LIMIT 100",params![query.runner_id,space,project,space_read,project_read])?;
        if let Some(repositories) = manifest
            .as_ref()
            .and_then(|value| value["repositories"].as_array())
        {
            for repo in repositories.iter().filter(|repo| {
                repo["workspace_id"] == space.as_str()
                    && repo["project_id"] == json!(project)
                    && if repo["source_project_id"].is_null() {
                        space_read
                    } else {
                        project_read
                    }
            }) {
                if let Some(row) = sync
                    .iter_mut()
                    .find(|row| row["source_id"] == repo["source_id"])
                {
                    if row["repository_address"] == repo["address"]
                        && row["git_ref"] == repo["git_ref"]
                    {
                        if row["last_enabled_commit"]
                            .as_str()
                            .is_some_and(|commit| allows_commit(repo, commit))
                        {
                            row["active_commit"] = row["last_enabled_commit"].clone();
                        }
                    } else {
                        row["data_root"] = Value::Null;
                    }
                    row["repository_address"] = repo["address"].clone();
                    row["git_ref"] = repo["git_ref"].clone();
                    row["latest_authorized_commit"] = repo["commit"].clone();
                    row["status"] =
                        if row["active_commit"].is_null() && row["reported_status"] == "active" {
                            json!("authorization_inactive")
                        } else {
                            row["reported_status"].clone()
                        };
                } else if sync.len() < 100 {
                    sync.push(
                        json!({"source_id":repo["source_id"],"source_name":repo["name"],
                        "repository_address":repo["address"],"git_ref":repo["git_ref"],
                        "latest_authorized_commit":repo["commit"],"reported_commit":null,
                        "active_commit":null,"data_root":null,"status":"unreported"}),
                    );
                }
            }
        }
        let after = query.after.unwrap_or(0);
        let mut items=documents(&self.db,
           "SELECT json_set(r.payload,'$.id',r.id,'$.recorded_at',r.at,'$.source_name',s.name,'$.task_id',a.task_id,
              '$.name',COALESCE((SELECT json_extract(d.payload,'$.name') FROM knowledge_runner_receipts d
                WHERE d.runner_id=r.runner_id AND d.attempt_id=r.attempt_id AND d.workspace_id=r.workspace_id
                  AND d.project_id IS r.project_id AND d.source_id=r.source_id AND d.commit_id=r.commit_id
                  AND d.relative_path=r.relative_path AND d.digest=r.digest AND d.state='discovered'
                  AND json_extract(d.payload,'$.kind')='skill'
                ORDER BY d.id LIMIT 1),json_extract(r.payload,'$.name')))
            FROM knowledge_runner_receipts r JOIN knowledge_sources s ON s.id=r.source_id AND s.workspace_id=r.workspace_id
            JOIN attempts a ON a.id=r.attempt_id JOIN task_scopes t ON t.task_id=a.task_id
            WHERE r.runner_id=?1 AND r.workspace_id=?2 AND r.project_id IS ?3
              AND ((s.project_id IS NULL AND ?4) OR (s.project_id=?3 AND ?5)) AND r.id>?6
              AND t.workspace_id=r.workspace_id AND t.delivery_project_id IS r.project_id
              AND (?8 OR EXISTS(SELECT 1 FROM effective_workspace_permissions g
                WHERE g.principal_id=?7 AND g.workspace_id=t.workspace_id AND g.project_id IS t.delivery_project_id
                  AND g.active=1 AND g.action='task.read' AND g.object_kind='task'
                  AND g.object_id IN('*',CAST(t.task_id AS TEXT))))
            ORDER BY r.id LIMIT 51",params![query.runner_id,space,project,space_read,project_read,after,actor,
                super::workbench_accounts::browser_system_authority(actor)])?;
        let more = items.len() > 50;
        items.truncate(50);
        let next = more.then(|| items[49]["id"].clone());
        Ok(
            json!({"runner_id":query.runner_id,"workspace_id":space,"project_id":project,"sync":sync,
            "items":items,"next_after":next}),
        )
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knowledge_runner_manifest_is_bound_to_project_and_fails_closed_on_revoke() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::open(&tmp.path().join("copy.sqlite"), tmp.path().join("ev")).unwrap();
        store.db.execute_batch("
            INSERT INTO workspaces(id,organization_id) VALUES('one','test');
            INSERT INTO workspace_projects(workspace_id,id) VALUES('one','a'),('one','b');
            INSERT INTO workspace_legacy_projects(workspace_id,delivery_project_id,legacy_project_id)
                VALUES('one','a','legacy-a'),('one','b','legacy-b');
            INSERT INTO knowledge_sources(id,workspace_id,name,description,address,category,usage,source_type,git_ref,updated_at)
                VALUES(1,'one','Synthetic','','file:///workspace/fixture','skill','input','git','refs/heads/main',1),
                      (2,'one','Historical output','','file:///workspace/output','skill','output','git','refs/heads/main',1);
            INSERT INTO knowledge_inheritance VALUES('one','a',1,1),('one','b',1,1);
            INSERT INTO knowledge_exclusions VALUES('one','b',1);
        ").unwrap();
        let parse = |runner: &str, legacy: &str| -> RunnerBinding {
            serde_json::from_value(
                json!({"runner_id":runner,"token_sha256":digest(runner.as_bytes()),
                "projects":[legacy],"roles":["test-worker"],"expires_at":null}),
            )
            .unwrap()
        };
        let a = parse("runner-a", "legacy-a");
        let b = parse("runner-b", "legacy-b");
        let mut pin = Pin {
            workspace_id: "one".into(),
            project_id: None,
            address: "file:///workspace/fixture".into(),
            git_ref: "refs/heads/main".into(),
            commit: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(),
            fallback_commits: vec![],
        };
        let output = Pin { address:"file:///workspace/output".into(), ..pin.clone() };
        let first = store
            .knowledge_manifest_from(&a, 10, &[pin.clone(), output])
            .unwrap();
        assert_eq!(first["repositories"].as_array().unwrap().len(),1);
        assert_eq!(first["repositories"][0]["project_id"], "a");
        assert_eq!(
            store
                .knowledge_manifest_from(&b, 10, std::slice::from_ref(&pin))
                .unwrap()["repositories"],
            json!([])
        );
        let receipt =
            |event: &str, manifest: &Value, commit: &str, active: Option<&str>, status: &str| {
                SyncReport {
                    event_id: event.into(),
                    generation: manifest["generation"].as_str().unwrap().into(),
                    source_id: 1,
                    workspace_id: "one".into(),
                    project_id: Some("a".into()),
                    commit: commit.into(),
                    active_commit: active.map(str::to_owned),
                    status: status.into(),
                    error_code: (status == "failed").then(|| "fetch_failed".into()),
                    data_root: None,
                }
            };
        let earlier = pin.commit.clone();
        let v1 = receipt("first", &first, &earlier, Some(&earlier), "active");
        assert_eq!(
            store.record_knowledge_sync(&a, v1, 11, &first).unwrap()["reused"],
            false
        );
        assert_eq!(
            store
                .record_knowledge_sync(
                    &a,
                    receipt("first", &first, &earlier, Some(&earlier), "active"),
                    12,
                    &first
                )
                .unwrap()["reused"],
            true
        );
        pin.commit = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into();
        pin.fallback_commits = vec![earlier.clone()];
        let allows_fallback = store
            .knowledge_manifest_from(&a, 13, std::slice::from_ref(&pin))
            .unwrap();
        let failed = receipt(
            "second",
            &allows_fallback,
            &pin.commit,
            Some(&earlier),
            "failed",
        );
        store
            .record_knowledge_sync(&a, failed, 14, &allows_fallback)
            .unwrap();
        assert!(
            authorized(
                &allows_fallback,
                allows_fallback["generation"].as_str().unwrap(),
                1,
                "one",
                Some("a"),
                &earlier
            )
            .is_ok()
        );
        pin.fallback_commits.clear();
        let revoked = store
            .knowledge_manifest_from(&a, 15, std::slice::from_ref(&pin))
            .unwrap();
        assert!(
            authorized(
                &revoked,
                revoked["generation"].as_str().unwrap(),
                1,
                "one",
                Some("a"),
                &earlier
            )
            .is_err()
        );
        let stale = receipt("third", &revoked, &pin.commit, Some(&earlier), "failed");
        assert!(
            store
                .record_knowledge_sync(&a, stale, 16, &revoked)
                .is_err()
        );
        store
            .record_knowledge_sync(
                &a,
                receipt("third", &revoked, &pin.commit, None, "failed"),
                17,
                &revoked,
            )
            .unwrap();
        assert_eq!(store.db.query_row("SELECT COUNT(*) FROM knowledge_runner_sync WHERE event_id='first' AND commit_id=?1",
            [&earlier],|r|r.get::<_,i64>(0)).unwrap(),1);
        store
            .db
            .execute("UPDATE knowledge_sources SET active=0 WHERE id=1", [])
            .unwrap();
        let current = store
            .knowledge_manifest_from(&a, 20, std::slice::from_ref(&pin))
            .unwrap();
        assert_eq!(current["repositories"], json!([]));
        assert!(matches!(
            authorized(
                &current,
                first["generation"].as_str().unwrap(),
                1,
                "one",
                Some("a"),
                &pin.commit
            ),
            Err(Error::Conflict(_))
        ));
    }
    #[test]
    fn knowledge_receipts_require_correlated_host_adoption() {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::open(
            &tmp.path().join("local.sqlite"),
            tmp.path().join("evidence"),
        )
        .unwrap();
        let token = digest(b"fixture-runner");
        let binding:RunnerBinding = serde_json::from_value(json!({
            "runner_id":"fixture-runner","token_sha256":token,"projects":["legacy"],"roles":["test-worker"]
        })).unwrap();
        store.db.execute_batch("
            INSERT INTO workspaces(id,organization_id) VALUES('one','test');
            INSERT INTO workspace_projects(workspace_id,id) VALUES('one','p');
            INSERT INTO workspace_legacy_projects(workspace_id,delivery_project_id,legacy_project_id) VALUES('one','p','legacy');
            INSERT INTO tasks(id,project_id,source,external_id,objective,created_at,status)
                VALUES(1,'legacy','fixture','knowledge','Test reading',1,'running');
            INSERT INTO knowledge_sources(id,workspace_id,project_id,name,description,address,category,usage,source_type,git_ref,updated_at)
                VALUES(1,'one','p','Synthetic','','file:///fixture','knowledge','input','git','refs/heads/main',1);
        ").unwrap();
        store.db.execute("INSERT INTO attempts(id,task_id,runner_id,generation,lease_expires_at,status,runner_token_sha256)
            VALUES(1,1,'fixture-runner',1,80,'running',?1)",[&token]).unwrap();
        let commit = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let manifest = store
            .knowledge_manifest_from(
                &binding,
                10,
                &[Pin {
                    workspace_id: "one".into(),
                    project_id: Some("p".into()),
                    address: "file:///fixture".into(),
                    git_ref: "refs/heads/main".into(),
                    commit: commit.into(),
                    fallback_commits: vec![],
                }],
            )
            .unwrap();
        let content_digest = digest(b"knowledge");
        let send = |event: &str, state: &str, turn: &str, method: &str, now: i64| {
            let observation = json!({"method":method,"thread_id":"thread","turn_id":turn,"call_id":event,
                "action":if state=="loaded" {"adopt"} else {"read"},"success":true});
            let mut report = json!({"event_id":event,"generation":manifest["generation"],"source_id":1,
                "workspace_id":"one","project_id":"p","commit":commit,"relative_path":"knowledge/note.txt",
                "local_path":".agents/knowledge/note.txt","digest":content_digest,"name":"note.txt",
                "kind":"knowledge","state":state,"agent_id":"fixture-runner:test-worker","attempt_id":1});
            let mut proof = report.clone();
            proof["proof_type"] = json!("codex_hosted_knowledge");
            proof["runner_id"] = json!("fixture-runner");
            proof["entry_id"] = json!(digest(b"entry"));
            proof["observation"] = observation;
            let bytes = serde_json::to_vec(&proof).unwrap();
            let digest = digest(&bytes);
            crate::evidence::publish(&store.evidence_dir, 1, &digest, &bytes).unwrap();
            store.db.execute("INSERT OR IGNORE INTO evidence_uploads(attempt_id,digest,size_bytes,uploaded_at)
                VALUES(1,?1,?2,?3)",params![digest,bytes.len() as i64,now]).unwrap();
            report["evidence_ref"] = json!(digest);
            store.record_knowledge_receipt(
                &binding,
                serde_json::from_value(report).unwrap(),
                now,
                &manifest,
            )
        };
        assert!(matches!(
            send("before", "used", "turn", "item/tool/call", 10),
            Err(Error::Conflict(_))
        ));
        assert!(matches!(
            send("fabricated", "loaded", "turn", "skills/list", 10),
            Err(Error::BadRequest(_))
        ));
        assert_eq!(
            send("adopt", "loaded", "turn", "item/tool/call", 10).unwrap()["reused"],
            false
        );
        assert_eq!(
            send("adopt", "loaded", "turn", "item/tool/call", 11).unwrap()["reused"],
            true
        );
        assert!(matches!(
            send("wrong-turn", "used", "other", "item/tool/call", 11),
            Err(Error::Conflict(_))
        ));
        assert_eq!(
            send("correct", "used", "turn", "item/tool/call", 11).unwrap()["reused"],
            false
        );
        assert!(matches!(
            send("expired", "used", "turn", "item/tool/call", 80),
            Err(Error::NotFound)
        ));
        assert_eq!(
            store
                .db
                .query_row("SELECT count(*) FROM knowledge_runner_receipts", [], |r| {
                    r.get::<_, i64>(0)
                })
                .unwrap(),
            2
        );
    }
}
