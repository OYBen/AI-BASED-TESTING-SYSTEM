use super::workbench_accounts::AccountIdentity;
use super::workspace_auth::{require_workspace_permission, scope_exists};
use super::workspace_scope::{WorkspaceIntake, task_scope};
use super::{Error, Store, digest, valid_digest, valid_text};
use crate::model::RoleId;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StorySnapshot {
    id: String,
    version: String,
    received_digest: String,
    read_state: ReadState,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ReadState {
    Verified,
    Unreadable,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SourceSnapshot {
    workspace_id: String,
    source_instance: String,
    external_project: String,
    iteration: String,
    source_version: i64,
    stories: Vec<StorySnapshot>,
}

#[derive(Clone, Serialize, Deserialize)]
struct SourceKey {
    source_instance: String,
    external_project: String,
    iteration: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PilotSourceBinding {
    workspace_id: String,
    project_id: String,
    source: SourceKey,
    expected_source_version: i64,
    expected_story: StorySnapshot,
    #[serde(default)]
    register_if_absent: bool,
    expires_at: Option<i64>,
    reason: String,
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Kind {
    Existing,
    Create,
    Direct,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum AttributionChange {
    Propose {
        kind: Kind,
        project_id: Option<String>,
        project_name: Option<String>,
        source_instance: String,
        external_project: String,
        iteration: String,
        story_ids: Vec<String>,
        expires_in_seconds: Option<i64>,
    },
    Confirm {
        expected_version: i64,
        expected_digest: String,
        message_id: String,
    },
    Commit {
        expected_version: i64,
        expected_digest: String,
        action_key: String,
        expected_scope_version: Option<i64>,
    },
    Freeze {
        expected_version: i64,
        expected_digest: String,
        action_key: String,
        expected_scope_version: i64,
        target_environment: String,
        exclusive_resource: Option<String>,
    },
}

#[derive(Serialize, Deserialize)]
struct Proposal {
    kind: Kind,
    project_id: Option<String>,
    project_name: Option<String>,
    project_snapshot: Option<String>,
    source: SourceKey,
    source_version: i64,
    stories: Vec<StorySnapshot>,
}

struct Item {
    workspace: String,
    source_principal: String,
    origin_project: Option<String>,
    objective: String,
    source_instance: String,
    original_task: Option<i64>,
}

struct Version {
    version: i64,
    proposal: Proposal,
    digest: String,
    expires: i64,
    confirmed_by: Option<String>,
    confirmed_message: Option<String>,
}

const DENIED: Error = Error::Forbidden("Master attribution permission required");
const STALE: Error = Error::Conflict("attribution source, confirmation, or target changed");

fn current_version(db: &Connection, key: &str, ordinal: i64) -> Result<Option<Version>, Error> {
    let row=db.query_row(
        "SELECT version,proposal,digest,expires_at,confirmed_by,confirmed_message
         FROM master_attribution_versions WHERE intake_key=?1 AND ordinal=?2 ORDER BY version DESC LIMIT 1",
        params![key,ordinal],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,
                                   r.get::<_,i64>(3)?,r.get::<_,Option<String>>(4)?,r.get::<_,Option<String>>(5)?)),
    ).optional()?;
    row.map(
        |(version, proposal, digest, expires, confirmed_by, confirmed_message)| {
            Ok(Version {
                version,
                proposal: serde_json::from_str(&proposal)?,
                digest,
                expires,
                confirmed_by,
                confirmed_message,
            })
        },
    )
    .transpose()
}

fn authority_item(
    db: &Connection,
    app: &str,
    actor: &AccountIdentity,
    key: &str,
    ordinal: i64,
    platform_read: bool,
) -> Result<Item, Error> {
    if platform_read && !actor.superadministrator {
        return Err(DENIED);
    }
    if !valid_digest(key) || ordinal <= 0 {
        return Err(Error::NotFound);
    }
    let row=db.query_row(
        "SELECT i.workspace_id,i.project_id,i.objective,i.source_instance,a.task_id,i.principal_id
         FROM master_intakes i JOIN master_actions a USING(intake_key)
         WHERE i.intake_key=?1 AND a.item_ordinal=?2 AND i.mode='master' AND i.app_id=?3
           AND (i.principal_id=?4 OR ?5) AND i.conflicted=0 AND a.state='applied'
           AND (?5 OR EXISTS(SELECT 1 FROM workspace_principals p WHERE p.id=i.principal_id AND p.active=1 AND p.kind='person'))",
        params![key,ordinal,app,actor.principal_id,platform_read], |r|Ok(Item{
           workspace:r.get(0)?,origin_project:r.get(1)?,objective:r.get(2)?,source_instance:r.get(3)?,original_task:r.get(4)?,
           source_principal:r.get(5)?
        })
    ).optional()?.ok_or(Error::NotFound)?;
    if platform_read {
        return Ok(row);
    }
    require_workspace_permission(
        db,
        &actor.principal_id,
        "task.create",
        &row.workspace,
        row.origin_project.as_deref(),
        if row.origin_project.is_some() {
            "project"
        } else {
            "workspace"
        },
        row.origin_project.as_deref().unwrap_or(&row.workspace),
    )?;
    Ok(row)
}

fn source_snapshot(
    db: &Connection,
    workspace: &str,
    source: &SourceKey,
) -> Result<(i64, Vec<StorySnapshot>), Error> {
    let (version, stories): (i64, String) = db
        .query_row(
            "SELECT source_version,stories FROM master_attribution_sources
         WHERE workspace_id=?1 AND source_instance=?2 AND external_project=?3 AND iteration=?4",
            params![
                workspace,
                source.source_instance,
                source.external_project,
                source.iteration
            ],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .ok_or(Error::NotFound)?;
    Ok((version, serde_json::from_str(&stories)?))
}

fn source_project(
    db: &Connection,
    workspace: &str,
    source: &SourceKey,
) -> Result<Option<String>, Error> {
    Ok(db
        .query_row(
            "SELECT project_id FROM master_project_attributions
           WHERE workspace_id=?1 AND source_instance=?2 AND external_project=?3 AND iteration=?4",
            params![
                workspace,
                source.source_instance,
                source.external_project,
                source.iteration
            ],
            |r| r.get(0),
        )
        .optional()?)
}

fn project_snapshot(db: &Connection, workspace: &str, id: &str) -> Result<Option<String>, Error> {
    Ok(db.query_row("SELECT json_array(p.status,p.display_name,p.owner_id,p.delivery_type,m.legacy_project_id)
        FROM workspace_projects p LEFT JOIN workspace_legacy_projects m
          ON p.workspace_id=m.workspace_id AND p.id=m.delivery_project_id
        WHERE p.workspace_id=?1 AND p.id=?2",params![workspace,id],|r|r.get(0)).optional()?)
}

fn assert_project_manager(
    db: &Connection,
    actor: &AccountIdentity,
    workspace: &str,
    project: Option<&str>,
) -> Result<(), Error> {
    if !super::workbench_scopes::can_manage_project_scope(db, actor, workspace, project) {
        return Err(DENIED);
    }
    Ok(())
}

fn assert_destination(
    db: &Connection,
    actor: &AccountIdentity,
    workspace: &str,
    proposal: &Proposal,
) -> Result<(), Error> {
    if !scope_exists(db, workspace, None)? {
        return Err(DENIED);
    }
    match (proposal.kind, proposal.project_id.as_deref()) {
        (Kind::Existing, Some(id)) if scope_exists(db, workspace, Some(id))? => {
            require_workspace_permission(
                db,
                &actor.principal_id,
                "task.create",
                workspace,
                Some(id),
                "project",
                id,
            )?;
        }
        (Kind::Create, Some(_)) => assert_project_manager(db, actor, workspace, None)?,
        (Kind::Direct, None) => require_workspace_permission(
            db,
            &actor.principal_id,
            "task.create",
            workspace,
            None,
            "workspace",
            workspace,
        )?,
        _ => return Err(DENIED),
    }
    Ok(())
}

fn current_source_and_project(
    db: &Connection,
    workspace: &str,
    proposal: &Proposal,
    committed: bool,
) -> Result<(), Error> {
    let (version, stories) = source_snapshot(db, workspace, &proposal.source)?;
    if version != proposal.source_version
        || proposal.stories.iter().any(|s| {
            s.read_state != ReadState::Verified
                || !stories.iter().any(|current| {
                    current.id == s.id
                        && current.version == s.version
                        && current.received_digest == s.received_digest
                        && current.read_state == ReadState::Verified
                })
        })
    {
        return Err(STALE);
    }
    let mapped = source_project(db, workspace, &proposal.source)?;
    if mapped
        .as_deref()
        .is_some_and(|id| Some(id) != proposal.project_id.as_deref())
    {
        return Err(STALE);
    }
    if let Some(id) = proposal.project_id.as_deref() {
        let now = project_snapshot(db, workspace, id)?;
        if proposal.kind == Kind::Create {
            if (!committed && (now.is_some() || mapped.is_some()))
                || (committed
                    && (!scope_exists(db, workspace, Some(id))? || mapped.as_deref() != Some(id)))
            {
                return Err(STALE);
            }
        } else if now != proposal.project_snapshot || !scope_exists(db, workspace, Some(id))? {
            return Err(STALE);
        }
    }
    Ok(())
}

fn numbered(db: &Connection, key: &str, ordinal: i64) -> Result<Option<(i64, i64, i64)>, Error> {
    Ok(db
        .query_row(
            "SELECT task_id,scope_version,version FROM master_attribution_tasks
        WHERE intake_key=?1 AND ordinal=?2",
            params![key, ordinal],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?)
}

const DIRECT_SCOPE_FACTS: &str = "workspace-direct";

fn committed_destination_current(
    db: &Connection,
    item: &Item,
    key: &str,
    ordinal: i64,
    project: Option<&str>,
) -> Result<bool, Error> {
    let frozen: Option<String> = db
        .query_row(
            "SELECT project_snapshot FROM master_attribution_tasks
        WHERE intake_key=?1 AND ordinal=?2",
            params![key, ordinal],
            |r| r.get(0),
        )
        .optional()?;
    Ok(match project {
        Some(project) => {
            frozen.is_some() && frozen == project_snapshot(db, &item.workspace, project)?
        }
        None => {
            frozen.as_deref() == Some(DIRECT_SCOPE_FACTS)
                && scope_exists(db, &item.workspace, None)?
        }
    })
}

fn view(db: &Connection, item: &Item, key: &str, ordinal: i64, now: i64) -> Result<Value, Error> {
    let clarification =
        super::master_notifications::intake_clarification_projection(db, key, ordinal, now)?;
    let Some(version) = current_version(db, key, ordinal)? else {
        return Ok(
            json!({"state":"pending","task_id":item.original_task,"dispatch_state":"waiting_confirmation","work_id":null,
                "workspace_id":item.workspace,"project_id":item.origin_project,"source_principal_id":item.source_principal,"intake_clarification":clarification}),
        );
    };
    let task = numbered(db, key, ordinal)?;
    let committed = task.is_some_and(|(_, _, v)| v == version.version);
    let task_id = task.map(|(id, _, _)| id).or(item.original_task);
    let work:Option<(i64,String,String,String)>=db.query_row(
        "SELECT id,state,digest,manifest FROM master_planning_work WHERE intake_key=?1 AND ordinal=?2 AND attribution_version=?3",
        params![key,ordinal,version.version],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))
    ).optional()?;
    let source_current =
        match current_source_and_project(db, &item.workspace, &version.proposal, committed) {
            Ok(()) => true,
            Err(Error::Conflict(_) | Error::NotFound) => false,
            Err(error) => return Err(error),
        };
    let scope_current = match task {
        Some((id, scope_version, _)) => task_scope(db, id)?.is_some_and(|scope| {
            scope.workspace_id == item.workspace
                && scope.delivery_project_id == version.proposal.project_id
                && scope.scope_version == scope_version
        }),
        None => true,
    };
    let destination_current = match (committed, version.proposal.project_id.as_deref()) {
        (true, project) => committed_destination_current(db, item, key, ordinal, project)?,
        _ => false,
    };
    let ready = work
        .as_ref()
        .is_some_and(|(_, state, _, _)| state == "ready")
        && source_current
        && scope_current
        && destination_current;
    let dispatch_state = if ready {
        "ready"
    } else if work.is_some() {
        "stale"
    } else if committed {
        "waiting_handoff"
    } else {
        "waiting_confirmation"
    };
    let state = if ready {
        "ready"
    } else if task_id.is_some() {
        "numbered"
    } else if !source_current || (version.expires != 0 && version.expires <= now) {
        "needs_clarification"
    } else if version.confirmed_by.is_some() {
        "confirmed"
    } else {
        "proposed"
    };
    let manifest = work
        .as_ref()
        .map(|(_, _, _, encoded)| serde_json::from_str::<Value>(encoded))
        .transpose()?;
    Ok(
        json!({"state":state,"version":version.version,"digest":version.digest,"expires_at":(version.expires!=0).then_some(version.expires),
        "workspace_id":item.workspace,"project_id":version.proposal.project_id,"source":version.proposal.source,
        "source_principal_id":item.source_principal,
        "source_version":version.proposal.source_version,"stories":version.proposal.stories,
        "confirmed_by":version.confirmed_by,"confirmation_message":version.confirmed_message,
        "task_id":task_id,"scope_version":task.map(|(_,v,_)|v),"dispatch_state":dispatch_state,"intake_clarification":clarification,
        "work_id":work.as_ref().map(|(id,_,_,_)|id),
        "manifest_digest":work.as_ref().map(|(_,_,digest,_)|digest),"manifest":manifest,
        "claim_state":if ready {super::master_project_planning::claim_state(db,work.as_ref().map(|(id,_,_,_)|*id),now)?}else{None},
        "scheduler":if ready {work.as_ref().map(|(id,_,_,_)|super::master_scheduler::projection(db,*id)).transpose()?}else{None},
        "planning_result":if ready {work.as_ref().map(|(id,_,_,_)|super::master_project_planning::result_projection(db,*id)).transpose()?.flatten()}else{None}}),
    )
}

pub(super) fn validate_planning_work(
    db: &Connection,
    key: &str,
    ordinal: i64,
    work_version: i64,
    task_id: i64,
    scope_version: i64,
    workspace: &str,
    project: Option<&str>,
) -> Result<(), Error> {
    let actor = validate_planning_basis(db, key, ordinal, work_version, task_id, scope_version, workspace, project)?;
    require_planning_permissions(db, &actor, workspace, project, task_id)
}

pub(super) fn validate_planning_basis(
    db: &Connection,
    key: &str,
    ordinal: i64,
    work_version: i64,
    task_id: i64,
    scope_version: i64,
    workspace: &str,
    project: Option<&str>,
) -> Result<String, Error> {
    let version = current_version(db, key, ordinal)?.ok_or(STALE)?;
    if version.version != work_version || version.proposal.project_id.as_deref() != project {
        return Err(STALE);
    }
    current_source_and_project(db, workspace, &version.proposal, true)?;
    let committed_facts: String = db.query_row(
        "SELECT project_snapshot FROM master_attribution_tasks WHERE intake_key=?1 AND ordinal=?2
         AND task_id=?3 AND version=?4 AND scope_version=?5",
        params![key, ordinal, task_id, work_version, scope_version], |r| r.get(0)
    ).optional()?.ok_or(STALE)?;
    let current = match project {
        Some(project) => project_snapshot(db, workspace, project)?,
        None if scope_exists(db, workspace, None)? => Some(DIRECT_SCOPE_FACTS.to_string()),
        None => None,
    };
    if current.as_deref() != Some(committed_facts.as_str()) {
        return Err(STALE);
    }
    let scope = task_scope(db, task_id)?.ok_or(STALE)?;
    if scope.scope_version != scope_version
        || scope.workspace_id != workspace
        || scope.delivery_project_id.as_deref() != project
    {
        return Err(STALE);
    }
    version.confirmed_by.ok_or(STALE)
}

fn require_planning_permissions(
    db: &Connection,
    actor: &str,
    workspace: &str,
    project: Option<&str>,
    task: i64,
) -> Result<(), Error> {
    require_workspace_permission(
        db,
        actor,
        "task.create",
        workspace,
        project,
        if project.is_some() {
            "project"
        } else {
            "workspace"
        },
        project.unwrap_or(workspace),
    )?;
    require_workspace_permission(
        db,
        actor,
        "task.read",
        workspace,
        project,
        "task",
        &task.to_string(),
    )?;
    Ok(())
}

fn validate_source_key(key: &SourceKey) -> bool {
    key.source_instance.starts_with("fixture-")
        && valid_text(&key.source_instance, 128)
        && valid_text(&key.external_project, 128)
        && valid_text(&key.iteration, 128)
}

impl Store {
    pub(crate) fn bind_master_pilot_source(
        &mut self,
        actor: &AccountIdentity,
        input: PilotSourceBinding,
        now: i64,
    ) -> Result<Value, Error> {
        use super::master_pilot_sender::{PROJECT, SPACE};

        if input.workspace_id != SPACE || input.project_id != PROJECT
            || input.source.external_project != PROJECT
            || !input.source.source_instance.starts_with("fixture-specus-8791-refund-")
        {
            return Err(DENIED);
        }
        if !validate_source_key(&input.source)
            || !valid_text(&input.reason, 512)
            || input.expected_source_version < 1
            || input.expires_at.is_some_and(|end| end <= now)
            || !valid_text(&input.expected_story.id, 128)
            || !valid_text(&input.expected_story.version, 128)
            || !valid_digest(&input.expected_story.received_digest)
            || input.expected_story.read_state != ReadState::Verified
        {
            return Err(Error::BadRequest("valid source, version and authorization required"));
        }
        let tx = self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !actor.superadministrator {
            assert_project_manager(&tx, actor, SPACE, Some(PROJECT))?;
        }
        if !scope_exists(&tx, SPACE, Some(PROJECT))? {
            return Err(Error::NotFound);
        }
        let sealed = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM master_pilot_sender_restorations r
                JOIN workbench_accounts a ON a.username=r.username AND a.principal_id=r.principal_id AND a.active=0
                JOIN workspace_identities i ON i.principal_id=r.principal_id AND i.channel='dingtalk'
                  AND i.issuer=r.app_id AND i.tenant=r.corp_id AND i.subject=r.sender_staff_id AND i.active=0
                JOIN workspace_dingtalk_conversations c ON c.app_id=r.app_id AND c.corp_id=r.corp_id
                  AND c.conversation_id=r.conversation_id AND c.workspace_id=r.workspace_id
                  AND c.project_id=r.project_id AND c.active=0
                WHERE r.workspace_id=?1 AND r.project_id=?2 AND r.sealed_at IS NOT NULL
                AND NOT EXISTS(SELECT 1 FROM master_dingtalk_route_windows w WHERE w.app_id=r.app_id
                  AND w.corp_id=r.corp_id AND w.conversation_id=r.conversation_id AND w.closed_at IS NULL))",
            params![SPACE, PROJECT], |row| row.get::<_,bool>(0),
        )?;
        if !sealed {
            return Err(Error::Conflict("seal the original pilot sender and DingTalk route before preparing Story"));
        }
        let (version, stories, registered) = match source_snapshot(&tx, SPACE, &input.source) {
            Ok((version, stories)) => (version, stories, false),
            Err(Error::NotFound) if input.register_if_absent && input.expected_source_version == 1 => {
                let stories = vec![input.expected_story.clone()];
                tx.execute(
                    "INSERT INTO master_attribution_sources VALUES(?1,?2,?3,?4,1,?5)",
                    params![SPACE, input.source.source_instance, input.source.external_project,
                        input.source.iteration, serde_json::to_string(&stories)?],
                )?;
                (1, stories, true)
            }
            Err(error) => return Err(error),
        };
        if version != input.expected_source_version
            || !stories.iter().any(|story| {
                story.read_state == ReadState::Verified
                    && story.id == input.expected_story.id
                    && story.version == input.expected_story.version
                    && story.received_digest == input.expected_story.received_digest
            })
        {
            return Err(STALE);
        }
        let source_id = digest(&serde_json::to_vec(&input.source)?);
        let existing = source_project(&tx, SPACE, &input.source)?;
        let created = match existing.as_deref() {
            Some(PROJECT) => false,
            Some(_) => return Err(STALE),
            None => {
                tx.execute(
                    "INSERT INTO master_project_attributions VALUES(?1,?2,?3,?4,?5,?6,?7)",
                    params![SPACE, input.source.source_instance, input.source.external_project,
                        input.source.iteration, PROJECT, actor.principal_id, now],
                )?;
                tx.execute(
                    "INSERT INTO workspace_authorization_audit(at,principal_id,channel,client_id,workspace_id,
                        project_id,object_kind,object_id,action,outcome,reason)
                     VALUES(?1,?2,'workbench','master-pilot',?3,?4,'master_attribution_source',?5,
                        'master.pilot_source.bind','allowed',?6)",
                    params![now, actor.principal_id, SPACE, PROJECT, source_id,
                        format!("source_version={version}; story_digest={}; registered={registered}; expires_at={:?} | {}",
                            input.expected_story.received_digest, input.expires_at, input.reason)],
                )?;
                true
            }
        };
        tx.commit()?;
        Ok(json!({"workspace_id":SPACE,"project_id":PROJECT,"source":input.source,
            "source_version":version,"story":input.expected_story,"source_id":source_id,
            "registered":registered,"created":created}))
    }

    pub(crate) fn list_master_attributions(
        &self,
        actor: &AccountIdentity,
        workspace: Option<&str>,
        platform_read: bool,
        after_key: Option<&str>,
        after_ordinal: Option<i64>,
        now: i64,
    ) -> Result<Value, Error> {
        let app = self.master_fixture_app.as_deref();
        if app.is_none() && !platform_read {
            return Err(Error::NotFound);
        }
        if after_key.is_some() != after_ordinal.is_some()
            || after_key.is_some_and(|key| !valid_digest(key))
            || after_ordinal.is_some_and(|n| n <= 0)
        {
            return Err(Error::BadRequest("invalid Master attribution cursor"));
        }
        if platform_read && !actor.superadministrator {
            return Err(DENIED);
        }
        if !platform_read && workspace.is_none() {
            return Err(Error::BadRequest("workspace is required"));
        }
        if workspace
            .map(|id| scope_exists(&self.db, id, None))
            .transpose()?
            .is_some_and(|exists| !exists)
        {
            return Err(Error::NotFound);
        }
        let mut statement = self.db.prepare(
            "WITH candidates AS (
                SELECT i.intake_key,a.item_ordinal,i.objective,i.workspace_id
                FROM master_intakes i JOIN master_actions a USING(intake_key)
                WHERE (i.principal_id=?2 OR ?6) AND i.app_id=?3
                  AND i.mode='master' AND i.conflicted=0 AND a.state='applied'
                UNION ALL
                SELECT i.intake_key,1,'钉钉提测待归属',i.workspace_id
                 FROM master_intakes i
                 JOIN master_conversation_inbound inbound ON inbound.intake_key=i.intake_key AND inbound.item_ordinal=0
                 JOIN dingtalk_managed_segments segment ON segment.segment_id=i.original_segment_id
                 WHERE ?6 AND i.mode='master' AND (i.state='received' OR EXISTS(
                       SELECT 1 FROM trusted_channel_intake_authority proof WHERE proof.intake_key=i.intake_key))
                   AND i.conflicted=0
                   AND NOT EXISTS(SELECT 1 FROM master_actions a WHERE a.intake_key=i.intake_key AND a.state='applied')
            )
            SELECT intake_key,item_ordinal,objective FROM candidates
             WHERE (?1 IS NULL OR workspace_id=?1)
               AND (?4 IS NULL OR (intake_key,item_ordinal)>(?4,?5))
             ORDER BY intake_key,item_ordinal",
        )?;
        let mut rows = statement.query(params![
            workspace,
            actor.principal_id,
            app,
            after_key,
            after_ordinal,
            platform_read
        ])?;
        let mut items = Vec::new();
        let mut next = None;
        while let Some(row) = rows.next()? {
            let key: String = row.get(0)?;
            let ordinal: i64 = row.get(1)?;
            let objective: String = row.get(2)?;
            match self.read_master_attribution(actor, &key, ordinal, now, platform_read) {
                Ok(view) => {
                    if items.len() == 50 {
                        let last: &Value = items.last().ok_or(Error::NotFound)?;
                        next = Some(
                            json!({"after_key":last["intake_key"],"after_ordinal":last["ordinal"]}),
                        );
                        break;
                    }
                    items.push(json!({"intake_key":key,"ordinal":ordinal,"objective":objective,"attribution":view}));
                }
                Err(Error::NotFound | Error::Forbidden(_)) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(json!({"items":items,"next":next}))
    }

    pub(crate) fn seed_master_attribution_source(
        &mut self,
        actor: &AccountIdentity,
        mut input: SourceSnapshot,
        _now: i64,
    ) -> Result<(), Error> {
        if self.master_fixture_app.is_none() || !actor.superadministrator {
            return Err(DENIED);
        }
        if !scope_exists(&self.db, &input.workspace_id, None)? {
            return Err(Error::NotFound);
        }
        let source = SourceKey {
            source_instance: input.source_instance,
            external_project: input.external_project,
            iteration: input.iteration,
        };
        if !validate_source_key(&source)
            || input.source_version < 1
            || input.stories.is_empty()
            || input.stories.len() > 128
        {
            return Err(Error::BadRequest("invalid fixture source snapshot"));
        }
        input.stories.sort_by(|a, b| a.id.cmp(&b.id));
        if input.stories.windows(2).any(|w| w[0].id == w[1].id)
            || input.stories.iter().any(|story| {
                !valid_text(&story.id, 128)
                    || !valid_text(&story.version, 128)
                    || !valid_digest(&story.received_digest)
            })
        {
            return Err(Error::BadRequest(
                "invalid Story identity, version or digest",
            ));
        }
        let body = serde_json::to_string(&input.stories)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let prior: Option<(i64, String)> = tx
            .query_row(
                "SELECT source_version,stories FROM master_attribution_sources
          WHERE workspace_id=?1 AND source_instance=?2 AND external_project=?3 AND iteration=?4",
                params![
                    input.workspace_id,
                    source.source_instance,
                    source.external_project,
                    source.iteration
                ],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((version, stored)) = prior {
            if input.source_version == version && body == stored {
                return Ok(());
            }
            if input.source_version <= version {
                return Err(Error::Conflict("source version already recorded"));
            }
        }
        tx.execute(
            "INSERT INTO master_attribution_sources VALUES(?1,?2,?3,?4,?5,?6)
            ON CONFLICT(workspace_id,source_instance,external_project,iteration)
            DO UPDATE SET source_version=excluded.source_version,stories=excluded.stories",
            params![
                input.workspace_id,
                source.source_instance,
                source.external_project,
                source.iteration,
                input.source_version,
                body
            ],
        )?;
        tx.execute("UPDATE master_planning_work SET state='superseded' WHERE state='ready' AND EXISTS(
            SELECT 1 FROM master_attribution_versions v JOIN master_intakes i USING(intake_key)
            WHERE v.intake_key=master_planning_work.intake_key AND v.ordinal=master_planning_work.ordinal
              AND v.version=master_planning_work.attribution_version AND i.workspace_id=?1
              AND json_extract(v.proposal,'$.source.source_instance')=?2
              AND json_extract(v.proposal,'$.source.external_project')=?3
              AND json_extract(v.proposal,'$.source.iteration')=?4)",
            params![input.workspace_id,source.source_instance,source.external_project,source.iteration])?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn read_master_attribution(
        &self,
        actor: &AccountIdentity,
        key: &str,
        ordinal: i64,
        now: i64,
        platform_read: bool,
    ) -> Result<Value, Error> {
        if platform_read && !actor.superadministrator {
            return Err(DENIED);
        }
        if platform_read && ordinal == 1 && valid_digest(key) {
            let pending: Option<(String,String,Option<String>)> = self.db.query_row(
                "SELECT i.workspace_id,i.state,
                    (SELECT d.principal_id FROM trusted_channel_intake_authority a
                     JOIN trusted_channel_request_decisions d ON d.receipt_id=a.receipt_id
                     WHERE a.intake_key=i.intake_key AND d.result='accepted')
                 FROM master_intakes i
                 JOIN master_conversation_inbound inbound ON inbound.intake_key=i.intake_key AND inbound.item_ordinal=0
                 JOIN dingtalk_managed_segments segment ON segment.segment_id=i.original_segment_id
                 WHERE i.intake_key=?1 AND i.mode='master' AND (i.state='received' OR EXISTS(
                     SELECT 1 FROM trusted_channel_intake_authority proof WHERE proof.intake_key=i.intake_key))
                   AND i.conflicted=0
                   AND NOT EXISTS(SELECT 1 FROM master_actions a WHERE a.intake_key=i.intake_key AND a.state='applied')",
                [key], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?)),
            ).optional()?;
            if let Some((workspace,master_state,principal)) = pending {
                let source_identity_type = if principal.is_some() {"trusted_dingtalk"} else {"external_dingtalk"};
                return Ok(json!({"state":"pending","dispatch_state":"waiting_confirmation","task_id":null,
                    "work_id":null,"workspace_id":workspace,"project_id":null,"source_principal_id":principal,
                    "source_identity_type":source_identity_type,"master_state":master_state,"allowed_operations":[]}));
            }
        }
        let app = self.master_fixture_app.as_deref().ok_or(Error::NotFound)?;
        let item = authority_item(&self.db, app, actor, key, ordinal, platform_read)?;
        if platform_read {
            let mut result = view(&self.db, &item, key, ordinal, now)?;
            result["allowed_operations"] = json!([]);
            result["runtime_authorization_requests"]=json!(super::runtime_authorization::intake_references(
                &self.db,&actor.principal_id,true,key,ordinal)?);
            return Ok(result);
        }
        let mut result = actionable_view(
            &self.db,
            actor,
            &item,
            key,
            ordinal,
            now,
            self.workspace_direct_enabled,
        )?;
        require_attribution_task_read(&self.db, actor, &item, &result)?;
        result["runtime_authorization_requests"]=json!(super::runtime_authorization::intake_references(
            &self.db,&actor.principal_id,actor.superadministrator,key,ordinal)?);
        Ok(result)
    }

    pub(crate) fn change_master_attribution(
        &mut self,
        actor: &AccountIdentity,
        key: &str,
        ordinal: i64,
        input: AttributionChange,
        now: i64,
    ) -> Result<Value, Error> {
        let app = self.master_fixture_app.as_deref().ok_or(Error::NotFound)?;
        if !self.workspace_direct_enabled {
            let targets_direct = match &input {
                AttributionChange::Propose { kind, .. } => *kind == Kind::Direct,
                _ => current_version(&self.db, key, ordinal)?
                    .is_some_and(|v| v.proposal.kind == Kind::Direct),
            };
            if targets_direct {
                return Err(Error::NotFound);
            }
        }

        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let item = authority_item(&tx, app, actor, key, ordinal, false)?;
        let action_key = match &input {
            AttributionChange::Commit { action_key, .. }
            | AttributionChange::Freeze { action_key, .. } => Some(action_key.clone()),
            _ => None,
        };
        let fingerprint = digest(&serde_json::to_vec(&input)?);
        if let Some(action_key) = &action_key {
            if !valid_text(action_key, 128) {
                return Err(Error::BadRequest("invalid attribution action key"));
            }
            let prior: Option<(String, String, String)> = tx
                .query_row(
                    "SELECT fingerprint,actor,receipt FROM master_attribution_writes
              WHERE intake_key=?1 AND ordinal=?2 AND action_key=?3",
                    params![key, ordinal, action_key],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            if let Some((prior, owner, receipt)) = prior {
                if prior != fingerprint || owner != actor.principal_id {
                    return Err(Error::Conflict("attribution action key differs"));
                }
                let value: Value = serde_json::from_str(&receipt)?;
                require_attribution_task_read(&tx, actor, &item, &value)?;
                let current = view(&tx, &item, key, ordinal, now)?;
                if value.get("version") != current.get("version") {
                    return Err(STALE);
                }
                return Ok(current);
            }
        }
        if matches!(
            &input,
            AttributionChange::Commit { .. } | AttributionChange::Freeze { .. }
        ) && super::master_notifications::intake_clarification_projection(
            &tx, key, ordinal, now,
        )?
        .is_some_and(|question| question["state"] == "waiting_answer")
        {
            return Err(Error::Conflict(
                "Master intake is waiting for the original sender's answer",
            ));
        }
        match input {
            AttributionChange::Propose {
                kind,
                project_id,
                project_name,
                source_instance,
                external_project,
                iteration,
                story_ids,
                expires_in_seconds,
            } => {
                let source = SourceKey {
                    source_instance,
                    external_project,
                    iteration,
                };
                propose(
                    &tx,
                    actor,
                    &item,
                    key,
                    ordinal,
                    kind,
                    project_id,
                    project_name,
                    source,
                    story_ids,
                    expires_in_seconds,
                    now,
                )?;
            }
            AttributionChange::Confirm {
                expected_version,
                expected_digest,
                message_id,
            } => {
                let version = check_version(&tx, key, ordinal, expected_version, &expected_digest)?;
                if !valid_text(&message_id, 256) {
                    return Err(Error::BadRequest("confirmation reference required"));
                }
                assert_destination(&tx, actor, &item.workspace, &version.proposal)?;
                if version.confirmed_by.as_deref() == Some(actor.principal_id.as_str())
                    && version.confirmed_message.as_deref() == Some(message_id.as_str())
                {
                    let result = view(&tx, &item, key, ordinal, now)?;
                    require_attribution_task_read(&tx, actor, &item, &result)?;
                    return Ok(result);
                }
                if version.confirmed_by.is_some() || (version.expires != 0 && version.expires <= now) {
                    return Err(STALE);
                }
                current_source_and_project(&tx, &item.workspace, &version.proposal, false)?;
                let changed=tx.execute("UPDATE OR IGNORE master_attribution_versions SET confirmed_by=?4,confirmed_message=?5,confirmed_at=?6
                    WHERE intake_key=?1 AND ordinal=?2 AND version=?3 AND confirmed_by IS NULL",
                    params![key,ordinal,version.version,actor.principal_id,message_id,now])?;
                if changed != 1 {
                    return Err(Error::Conflict("confirmation reference was already used"));
                }
            }
            AttributionChange::Commit {
                expected_version,
                expected_digest,
                expected_scope_version,
                ..
            } => {
                let version = check_version(&tx, key, ordinal, expected_version, &expected_digest)?;
                commit_attribution(
                    &tx,
                    actor,
                    &item,
                    key,
                    ordinal,
                    &version,
                    expected_scope_version,
                    now,
                )?;
            }
            AttributionChange::Freeze {
                expected_version,
                expected_digest,
                expected_scope_version,
                target_environment,
                exclusive_resource,
                ..
            } => {
                let version = check_version(&tx, key, ordinal, expected_version, &expected_digest)?;
                freeze_work(
                    &tx,
                    actor,
                    &item,
                    key,
                    ordinal,
                    &version,
                    expected_scope_version,
                    &target_environment,
                    exclusive_resource.as_deref(),
                    now,
                )?;
            }
        }
        let result = view(&tx, &item, key, ordinal, now)?;
        require_attribution_task_read(&tx, actor, &item, &result)?;
        if let Some(action_key) = action_key {
            tx.execute(
                "INSERT INTO master_attribution_writes VALUES(?1,?2,?3,?4,?5,?6)",
                params![
                    key,
                    ordinal,
                    action_key,
                    fingerprint,
                    actor.principal_id,
                    serde_json::to_string(&result)?
                ],
            )?;
        }
        tx.commit()?;
        Ok(result)
    }
}

fn actionable_view(
    db: &Connection,
    actor: &AccountIdentity,
    item: &Item,
    key: &str,
    ordinal: i64,
    now: i64,
    direct_enabled: bool,
) -> Result<Value, Error> {
    let mut projection = view(db, item, key, ordinal, now)?;
    let mut actions = vec!["propose"];
    if let Some(version) = current_version(db, key, ordinal)? {
        let kind = version.proposal.kind;
        let project = version.proposal.project_id.as_deref();
        let task = numbered(db, key, ordinal)?;
        let committed = task.is_some_and(|(_, _, revision)| revision == version.version);
        let available = |result: Result<(), Error>| -> Result<bool, Error> {
            match result {
                Ok(()) => Ok(true),
                Err(Error::NotFound | Error::Forbidden(_) | Error::Conflict(_)) => Ok(false),
                Err(error) => Err(error),
            }
        };
        if (kind != Kind::Direct || direct_enabled)
            && (version.expires == 0 || version.expires > now)
            && available(assert_destination(
                db,
                actor,
                &item.workspace,
                &version.proposal,
            ))?
            && available(current_source_and_project(
                db,
                &item.workspace,
                &version.proposal,
                committed,
            ))?
        {
            if version.confirmed_by.is_none() {
                actions.push("confirm");
            } else if version.confirmed_by.as_deref() == Some(actor.principal_id.as_str()) {
                if committed {
                    if projection["work_id"].is_null()
                        && committed_destination_current(db, item, key, ordinal, project)?
                    {
                        actions.push("freeze");
                    }
                } else {
                    let existing = task.map(|(id, _, _)| id).or(item.original_task);
                    let exact_existing = match existing {
                        None => true,
                        Some(id) => task_scope(db, id)?.is_some_and(|scope| {
                            scope.workspace_id == item.workspace
                                && scope.delivery_project_id.as_deref() == project
                        }),
                    };
                    if exact_existing
                        && (project.is_none()
                            || source_project(db, &item.workspace, &version.proposal.source)?
                                .is_some()
                            || available(assert_project_manager(
                                db,
                                actor,
                                &item.workspace,
                                project,
                            ))?)
                    {
                        actions.push("commit");
                    }
                }
            }
        }
    }
    if projection["intake_clarification"]["state"] == "waiting_answer" {
        actions.retain(|operation| !matches!(*operation, "commit" | "freeze"));
    }
    projection["allowed_operations"] = json!(actions);
    Ok(projection)
}

fn require_attribution_task_read(
    db: &Connection,
    actor: &AccountIdentity,
    item: &Item,
    result: &Value,
) -> Result<(), Error> {
    if let Some(id) = result.get("task_id").and_then(Value::as_i64) {
        let scope = task_scope(db, id)?.ok_or(Error::NotFound)?;
        if scope.workspace_id != item.workspace {
            return Err(DENIED);
        }
        require_workspace_permission(
            db,
            &actor.principal_id,
            "task.read",
            &scope.workspace_id,
            scope.delivery_project_id.as_deref(),
            "task",
            &id.to_string(),
        )?;
    }
    Ok(())
}

fn check_version(
    db: &Connection,
    key: &str,
    ordinal: i64,
    expected: i64,
    digest_: &str,
) -> Result<Version, Error> {
    let version = current_version(db, key, ordinal)?.ok_or(Error::NotFound)?;
    if expected != version.version || digest_ != version.digest {
        return Err(STALE);
    }
    Ok(version)
}

#[allow(clippy::too_many_arguments)]
fn propose(
    tx: &Transaction<'_>,
    actor: &AccountIdentity,
    item: &Item,
    key: &str,
    ordinal: i64,
    kind: Kind,
    project_id: Option<String>,
    project_name: Option<String>,
    source: SourceKey,
    story_ids: Vec<String>,
    expires: Option<i64>,
    now: i64,
) -> Result<(), Error> {
    if !validate_source_key(&source)
        || story_ids.is_empty()
        || story_ids.len() > 32
        || story_ids.iter().any(|id| !valid_text(id, 128))
        || story_ids.iter().collect::<HashSet<_>>().len() != story_ids.len()
    {
        return Err(Error::BadRequest("invalid attribution proposal"));
    }
    let snapshot = match (kind, project_id.as_deref(), project_name.as_deref()) {
        (Kind::Existing, Some(id), None) => project_snapshot(tx, &item.workspace, id)?
            .ok_or(Error::NotFound)
            .map(Some)?,
        (Kind::Create, Some(id), Some(name)) if valid_text(id, 128) && valid_text(name, 128) => {
            if project_snapshot(tx, &item.workspace, id)?.is_some() {
                return Err(STALE);
            }
            None
        }
        (Kind::Direct, None, None) => None,
        _ => {
            return Err(Error::BadRequest(
                "project target does not match attribution kind",
            ));
        }
    };
    let (source_version, available) = source_snapshot(tx, &item.workspace, &source)?;
    let mut stories = Vec::with_capacity(story_ids.len());
    for id in story_ids {
        stories.push(
            available
                .iter()
                .find(|story| story.id == id)
                .cloned()
                .ok_or(Error::NotFound)?,
        );
    }
    let proposal = Proposal {
        kind,
        project_id,
        project_name,
        project_snapshot: snapshot,
        source,
        source_version,
        stories,
    };
    assert_destination(tx, actor, &item.workspace, &proposal)?;
    let mapped = source_project(tx, &item.workspace, &proposal.source)?;
    if mapped
        .as_deref()
        .is_some_and(|id| kind != Kind::Existing || proposal.project_id.as_deref() != Some(id))
    {
        return Err(STALE);
    }
    let encoded = serde_json::to_string(&proposal)?;
    let proposal_digest = digest(encoded.as_bytes());
    let prior = current_version(tx, key, ordinal)?;
    if prior
        .as_ref()
        .is_some_and(|v| v.digest == proposal_digest && (v.expires == 0 || v.expires > now))
    {
        return Ok(());
    }
    let version = prior.map_or(1, |v| v.version + 1);
    tx.execute("UPDATE master_planning_work SET state='superseded' WHERE intake_key=?1 AND ordinal=?2 AND state='ready'",params![key,ordinal])?;
    tx.execute("INSERT INTO master_attribution_versions
      (intake_key,ordinal,version,proposal,digest,expires_at,proposed_by,proposed_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
      params![key,ordinal,version,encoded,proposal_digest,super::master_intake::business_deadline(now,expires)?,actor.principal_id,now])?;
    Ok(())
}

fn commit_attribution(
    tx: &Transaction<'_>,
    actor: &AccountIdentity,
    item: &Item,
    key: &str,
    ordinal: i64,
    version: &Version,
    expected_scope: Option<i64>,
    now: i64,
) -> Result<(), Error> {
    if version.confirmed_by.as_deref() != Some(actor.principal_id.as_str())
        || (version.expires != 0 && version.expires <= now)
    {
        return Err(STALE);
    }
    let proposal = &version.proposal;
    let prior = numbered(tx, key, ordinal)?;
    assert_destination(tx, actor, &item.workspace, proposal)?;
    let already_created = prior.is_some_and(|(_, _, v)| v == version.version);
    current_source_and_project(tx, &item.workspace, proposal, already_created)?;
    let project = proposal.project_id.as_deref();
    if already_created && !committed_destination_current(tx, item, key, ordinal, project)? {
        return Err(STALE);
    }
    let existing = prior.map(|(task, _, _)| task).or(item.original_task);
    let scope = if let Some(id) = existing {
        let scope = task_scope(tx, id)?.ok_or(Error::NotFound)?;
        if expected_scope != Some(scope.scope_version)
            || scope.workspace_id != item.workspace
            || scope.delivery_project_id.as_deref() != project
        {
            return Err(STALE);
        }
        Some((id, scope.scope_version))
    } else {
        if expected_scope.is_some() {
            return Err(STALE);
        }
        None
    };
    if let Some(project) = project {
        if proposal.kind == Kind::Create && !already_created {
            super::workbench_scopes::create_project_in_transaction(
                tx,
                actor,
                &item.workspace,
                project,
                proposal.project_name.as_deref().ok_or(STALE)?,
                None,
                "other",
                true,
                now,
            )?;
        }
        if source_project(tx, &item.workspace, &proposal.source)?.is_none() {
            assert_project_manager(tx, actor, &item.workspace, Some(project))?;
            tx.execute(
                "INSERT INTO master_project_attributions VALUES(?1,?2,?3,?4,?5,?6,?7)",
                params![
                    item.workspace,
                    proposal.source.source_instance,
                    proposal.source.external_project,
                    proposal.source.iteration,
                    project,
                    actor.principal_id,
                    now
                ],
            )?;
        }
    }
    let (task, scope_version) = if let Some(existing) = scope {
        existing
    } else {
        let request = WorkspaceIntake {
            workspace_id: item.workspace.clone(),
            project_id: project.map(str::to_string),
            external_id: digest(&serde_json::to_vec(&(
                "master-attribution-v1",
                key,
                ordinal,
            ))?),
            objective: item.objective.clone(),
            role_id: Some(RoleId::Leader),
        };
        let (task, _) = if project.is_some() {
            Store::intake_workspace_in_transaction(
                tx,
                None,
                false,
                &actor.principal_id,
                &item.source_instance,
                request,
                now,
            )?
        } else {
            Store::intake_master_direct_planning(
                tx,
                &actor.principal_id,
                &item.source_instance,
                request,
                now,
            )?
        };
        (
            task.id,
            task_scope(tx, task.id)?
                .ok_or(Error::NotFound)?
                .scope_version,
        )
    };
    let project_facts = match project {
        Some(project) => project_snapshot(tx, &item.workspace, project)?.ok_or(STALE)?,
        None => DIRECT_SCOPE_FACTS.to_string(),
    };
    tx.execute("INSERT INTO master_attribution_tasks VALUES(?1,?2,?3,?4,?5,?6)
              ON CONFLICT(intake_key,ordinal) DO UPDATE SET version=excluded.version,scope_version=excluded.scope_version,
              project_snapshot=excluded.project_snapshot",
              params![key,ordinal,task,version.version,scope_version,project_facts])?;
    super::master_conversation_records::link_task(tx,key)?;
    Ok(())
}

fn freeze_work(
    tx: &Transaction<'_>,
    actor: &AccountIdentity,
    item: &Item,
    key: &str,
    ordinal: i64,
    version: &Version,
    expected_scope: i64,
    environment: &str,
    exclusive_resource: Option<&str>,
    now: i64,
) -> Result<(), Error> {
    if version.confirmed_by.as_deref() != Some(actor.principal_id.as_str())
        || (version.expires != 0 && version.expires <= now)
    {
        return Err(STALE);
    }
    if environment != "synthetic-local" {
        return Err(Error::BadRequest("fixture planning environment required"));
    }
    if exclusive_resource
        .is_some_and(|resource| !resource.starts_with("fixture-") || !valid_text(resource, 128))
    {
        return Err(Error::BadRequest("invalid fixture planning resource"));
    }
    let (task, scope_version, numbered_version) = numbered(tx, key, ordinal)?.ok_or(STALE)?;
    let scope = task_scope(tx, task)?.ok_or(Error::NotFound)?;
    if expected_scope != scope_version
        || numbered_version != version.version
        || scope.scope_version != scope_version
        || scope.workspace_id != item.workspace
        || scope.delivery_project_id != version.proposal.project_id
    {
        return Err(STALE);
    }
    let project = scope.delivery_project_id.as_deref();
    require_planning_permissions(tx, &actor.principal_id, &item.workspace, project, task)?;
    current_source_and_project(tx, &item.workspace, &version.proposal, true)?;
    if !committed_destination_current(tx, item, key, ordinal, project)? {
        return Err(STALE);
    }
    let candidate = tx.query_row(
        "SELECT status='received' AND role_id='test-leader' FROM tasks WHERE id=?1",
        [task],
        |r| r.get::<_, bool>(0),
    )?;
    if !candidate {
        return Err(STALE);
    }
    let work_type = if project.is_some() {
        "leader_planning"
    } else {
        "workspace_direct_leader_planning"
    };
    let mut manifest = json!({"schema_version":1,"work_type":work_type,
        "task_id":task,"workspace_id":item.workspace,"project_id":project,"scope_version":scope_version,
        "attribution_version":version.version,"attribution_digest":version.digest,"objective":item.objective,
        "stories":version.proposal.stories,"source":version.proposal.source,"source_version":version.proposal.source_version,
        "target_environment":environment,"assets":[],"limits":{"planning_only":true,"execution_authority":false}
    });
    let verified_build: Option<String> = tx
        .query_row(
            "SELECT answer FROM master_intake_replies WHERE intake_key=?1 AND item_ordinal=?2",
            params![key, ordinal],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(build) = verified_build {
        manifest["verified_build"] = json!(build);
    }
    if let Some(resource) = exclusive_resource {
        manifest["exclusive_resource"] = json!(resource);
    }
    let manifest = serde_json::to_string(&manifest)?;
    let digest_ = digest(manifest.as_bytes());
    let prior:Option<String>=tx.query_row("SELECT digest FROM master_planning_work WHERE intake_key=?1 AND ordinal=?2 AND attribution_version=?3",
        params![key,ordinal,version.version],|r|r.get(0)).optional()?;
    if prior.as_ref().is_some_and(|old| old != &digest_) {
        return Err(STALE);
    }
    if prior.is_none() {
        tx.execute("INSERT INTO master_planning_work(intake_key,ordinal,attribution_version,task_id,scope_version,manifest,digest,created_by,created_at,state)
        VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,'ready')",
        params![key,ordinal,version.version,task,scope_version,manifest,digest_,actor.principal_id,now])?;
    }
    Ok(())
}
