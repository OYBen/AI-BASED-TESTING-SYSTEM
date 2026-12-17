use super::{
    Error, Store, asset_catalog, digest, event,
    human::HumanActor,
    valid_digest, valid_text,
    workbench_accounts::AccountIdentity,
    workspace_auth::require_workspace_permission,
    workspace_business_duties::{BusinessDutyTarget, consume_business_duty, require_business_duty},
    workspace_scope::task_scope,
};
use crate::{model::Manifest, refund_rule::RefundAssertion};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Deserialize;
use serde_json::{Value, json};

const STALE: Error = Error::Conflict("current Master plan or release basis changed");
const ENVIRONMENT: &str = "synthetic-local";
const OBSERVER_BYTES: &[u8] = include_bytes!("../../../../scripts/observe-refund.mjs");

#[cfg(test)]
#[test]
fn manual_closed_case_replay() {
    let Some(root) = std::env::var_os("SPECUS_CLOSED_CASE_COPY") else { return };
    use super::workbench_accounts::{BrowserAuthority, PasswordMaterial};
    use super::master_case_resume::Change;
    let root = std::path::PathBuf::from(root);
    let file = root.join("case71-replay.sqlite");
    let fence = root.join("case71-replay-fence.sqlite");
    let mut store = Store::open(&file, root.join("case71-replay-evidence")).unwrap();
    store.enable_conversation_recovery_fence(&file,&fence,false).unwrap();
    let now = crate::unix_seconds().unwrap();
    let password=std::env::var("SPECUS_COPY_ADMIN").unwrap();
    let verified=PasswordMaterial::verify(&password,store.workbench_login_material("superadmin",now).unwrap()).unwrap();
    let (secret,_)=store.issue_workbench_session("superadmin",verified,None,now,900,1800).unwrap();
    let _browser=BrowserAuthority::begin();
    let actor=store.workbench_identity(&secret,now).unwrap();
    let policy=crate::human_api::HumanPolicy::new(true,"isolated-copy-only".into(),None,None,None,&[]);
    store.change_master_case_resume(&actor,&policy,Change::Revoke{work_id:1,
        reason:"技术暂停：原办件放行兼容修复，未授权发送".into()},now).unwrap();
    assert!(matches!(store.master_plan_release_preview(&actor,1,now),Err(Error::NotFound)));
    store.change_master_case_resume(&actor,&policy,Change::Prepare{work_id:1,segment_id:4,binding_version:3,
        manifest_digest:"eba6468bdc2fad94334aa117af88920ee8d8f49b1c4f0abd0ebcacac938126b1".into(),
        expires_at:Some(now+600),authority_ref:"isolated closed-case replay".into()},now).unwrap();
    let prepared=store.master_plan_release_preview(&actor,1,now).unwrap();
    assert_eq!(prepared["can_release"],true);
    let released=store.master_plan_release(&actor,1,ReleaseRequest::Release{
        release_digest:prepared["release_digest"].as_str().unwrap().into(),note:"isolated replay".into()},now).unwrap();
    assert_eq!(released["state"],"released");
    assert_eq!(store.db.query_row("SELECT active FROM workbench_accounts
        WHERE username='cr-dingtalk-sender-0cc193ac'",[],|row|row.get::<_,i64>(0)).unwrap(),0);
    println!("closed-case mapped replay: {}",released["worker_tasks"]);
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum ReleaseRequest {
    Prepare {
        proposal_digest: String,
        target_build: String,
        manifest: Manifest,
    },
    Release {
        release_digest: String,
        note: String,
    },
}

#[derive(Deserialize)]
struct Item {
    key: String,
    objective: String,
    expectation: String,
    story_ids: Vec<String>,
}
struct ResultRef {
    task: i64,
    workspace: String,
    project: Option<String>,
    scope_version: i64,
    digest: String,
    items: Vec<Item>,
}

fn current_plan(db: &Connection, work_id: i64) -> Result<ResultRef, Error> {
    let (key,ordinal,version,task,scope_version,manifest,digest_,proposal):
        (String,i64,i64,i64,i64,String,String,String)=db.query_row(
        "SELECT w.intake_key,w.ordinal,w.attribution_version,w.task_id,w.scope_version,w.manifest,
          r.proposal_digest,r.proposal FROM master_planning_work w JOIN master_planning_results r ON r.work_id=w.id
          WHERE w.id=?1 AND w.state='ready'",[work_id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,
            r.get(4)?,r.get(5)?,r.get(6)?,r.get(7)?))).optional()?.ok_or(Error::NotFound)?;
    let scope = task_scope(db, task)?.ok_or(STALE)?;
    let manifest: Value = serde_json::from_str(&manifest)?;
    if manifest["target_environment"] != ENVIRONMENT || manifest.get("activities").is_some() {
        return Err(STALE);
    }
    if super::master_case_resume::execution_allowed(db, Some(work_id), crate::unix_seconds()?)? {
        let confirmer = super::master_attribution::validate_planning_basis(
            db, &key, ordinal, version, task, scope_version, &scope.workspace_id,
            scope.delivery_project_id.as_deref(),
        )?;
        let exact_original: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM master_intakes WHERE intake_key=?1 AND principal_id=?2)",
            params![key, confirmer], |row| row.get(0),
        )?;
        if !exact_original { return Err(STALE); }
    } else {
        super::master_attribution::validate_planning_work(
            db, &key, ordinal, version, task, scope_version, &scope.workspace_id,
            scope.delivery_project_id.as_deref(),
        )?;
    }
    let items: Vec<Item> = serde_json::from_str(&proposal)?;
    let blocked = super::master_questions::blocked_stories(db, work_id)?;
    if items
        .iter()
        .any(|item| item.story_ids.iter().any(|id| blocked.contains(id)))
    {
        return Err(STALE);
    }
    Ok(ResultRef {
        task,
        workspace: scope.workspace_id,
        project: scope.delivery_project_id,
        scope_version,
        digest: digest_,
        items,
    })
}

pub(super) fn duty_target(db: &Connection, work: i64) -> Result<BusinessDutyTarget, Error> {
    let plan = current_plan(db, work)?;
    let prepared: String = db
        .query_row(
            "SELECT release_digest FROM master_planning_release_inputs
        WHERE work_id=?1 AND proposal_digest=?2",
            params![work, plan.digest],
            |r| r.get(0),
        )
        .optional()?
        .ok_or(STALE)?;
    Ok(BusinessDutyTarget {
        task_id: plan.task,
        object_kind: "leader_plan",
        object_id: plan.task,
        binding_digest: prepared,
    })
}

fn context(db: &Connection, plan: &ResultRef) -> Result<(Option<String>, Option<i64>), Error> {
    let Some(project) = &plan.project else {
        return Ok((None, None));
    };
    db.query_row("SELECT m.legacy_project_id,p.policy_version FROM workspace_legacy_projects m JOIN workspace_projects p
        ON p.workspace_id=m.workspace_id AND p.id=m.delivery_project_id
        WHERE m.workspace_id=?1 AND m.delivery_project_id=?2 AND p.status='active'",
        params![plan.workspace,project],|r|Ok((Some(r.get(0)?),Some(r.get(1)?)))).optional()?.ok_or(STALE)
}

fn eligible_assets(
    db: &Connection,
    legacy: Option<&str>,
    manifest: &Manifest,
) -> Result<(), Error> {
    if manifest.assets.len() != 1
        || manifest.assets[0].id != "refund-web-observer"
        || manifest.assets[0].digest != digest(OBSERVER_BYTES)
        || !super::valid_asset(&manifest.assets[0])
        || digest(&serde_json::to_vec(&manifest.assets)?) != manifest.digest
        || !asset_catalog::catalog_manifest_usable(
            db,
            legacy.unwrap_or_default(),
            &manifest.assets,
        )?
    {
        return Err(Error::BadRequest(
            "approved synthetic refund observer is required",
        ));
    }
    Ok(())
}

fn report(db: &Connection, work: i64) -> Result<Value, Error> {
    let (proposal, digest_, build, who, released): (
        String,
        String,
        String,
        Option<String>,
        Option<i64>,
    ) = db.query_row(
        "SELECT proposal_digest,release_digest,target_build,released_by,released_at
         FROM master_planning_release_inputs WHERE work_id=?1",
        [work],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
    )?;
    let mut stmt=db.prepare("SELECT item_key,task_id FROM master_planning_worker_tasks WHERE work_id=?1 ORDER BY item_key")?;
    let workers = stmt
        .query_map([work], |r| {
            Ok(json!({"item_key":r.get::<_,String>(0)?,"task_id":r.get::<_,i64>(1)?}))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(
        json!({"work_id":work,"state":if released.is_some(){"released"}else{"prepared"},
        "proposal_digest":proposal,"release_digest":digest_,"target_build":build,"target_environment":ENVIRONMENT,
        "released_by":who,"released_at":released,"worker_tasks":workers}),
    )
}

impl Store {
    pub(crate) fn master_plan_release_preview(
        &self,
        actor: &AccountIdentity,
        work: i64,
        now: i64,
    ) -> Result<Value, Error> {
        if self.master_fixture_app.is_none()
            && !super::master_case_resume::execution_allowed(&self.db, Some(work), now)?
        {
            return Err(Error::NotFound);
        }
        let plan = current_plan(&self.db, work)?;
        require_workspace_permission(
            &self.db,
            &actor.principal_id,
            "task.read",
            &plan.workspace,
            plan.project.as_deref(),
            "task",
            &plan.task.to_string(),
        )?;
        let can_prepare = match require_workspace_permission(
            &self.db,
            &actor.principal_id,
            "task.create",
            &plan.workspace,
            plan.project.as_deref(),
            if plan.project.is_some() {
                "project"
            } else {
                "workspace"
            },
            plan.project.as_deref().unwrap_or(&plan.workspace),
        ) {
            Ok(()) => true,
            Err(Error::Forbidden(_) | Error::NotFound) => false,
            Err(error) => return Err(error),
        };
        let mut value = match duty_target(&self.db, work) {
            Ok(target) => {
                let mut value = report(&self.db, work)?;
                value["can_release"] = json!(
                    value["state"] == "prepared"
                        && match require_business_duty(
                            &self.db,
                            &actor.principal_id,
                            "task.release",
                            &target,
                            now
                        ) {
                            Ok(_) => true,
                            Err(Error::Forbidden(_) | Error::NotFound) => false,
                            Err(error) => return Err(error),
                        }
                );
                value
            }
            Err(Error::Conflict(_)) => {
                json!({"state":"awaiting_target","can_release":false,"work_id":work,"proposal_digest":plan.digest})
            }
            Err(error) => return Err(error),
        };
        value["can_prepare"] = json!(can_prepare && value["state"] == "awaiting_target");
        value["archive_notification"] = json!(super::master_notifications::for_archive(
            &self.db, work, now
        )?);
        Ok(value)
    }

    pub(crate) fn master_plan_release(
        &mut self,
        actor: &AccountIdentity,
        work: i64,
        input: ReleaseRequest,
        now: i64,
    ) -> Result<Value, Error> {
        if self.master_fixture_app.is_none()
            && !super::master_case_resume::execution_allowed(&self.db, Some(work), now)?
        {
            return Err(Error::NotFound);
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let plan = current_plan(&tx, work)?;
        super::task_lifecycle::ensure_dispatch(&tx,plan.task)?;
        require_workspace_permission(
            &tx,
            &actor.principal_id,
            "task.read",
            &plan.workspace,
            plan.project.as_deref(),
            "task",
            &plan.task.to_string(),
        )?;
        let (legacy, policy_version) = context(&tx, &plan)?;
        match input {
            ReleaseRequest::Prepare {
                proposal_digest,
                target_build,
                manifest,
            } => {
                require_workspace_permission(
                    &tx,
                    &actor.principal_id,
                    "task.create",
                    &plan.workspace,
                    plan.project.as_deref(),
                    if plan.project.is_some() {
                        "project"
                    } else {
                        "workspace"
                    },
                    plan.project.as_deref().unwrap_or(&plan.workspace),
                )?;
                if proposal_digest != plan.digest
                    || !matches!(
                        target_build.as_str(),
                        "refund-fixture-v1" | "refund-fixture-v2" | "refund-fixture-v3"
                    )
                {
                    return Err(STALE);
                }
                eligible_assets(&tx, legacy.as_deref(), &manifest)?;
                for item in &plan.items {
                    let assertion: RefundAssertion = serde_json::from_str(&item.expectation)
                        .map_err(|_| {
                            Error::BadRequest(
                                "frozen item lacks a supported synthetic refund assertion",
                            )
                        })?;
                    if !assertion.valid() {
                        return Err(Error::BadRequest("invalid frozen refund assertion"));
                    }
                }
                let digest_ = digest(&serde_json::to_vec(&(
                    work,
                    plan.task,
                    plan.scope_version,
                    &plan.digest,
                    &target_build,
                    ENVIRONMENT,
                    &manifest,
                ))?);
                tx.execute("INSERT OR IGNORE INTO master_planning_release_inputs VALUES(?1,?2,?3,?4,?5,?6,?7,NULL,NULL,NULL)",
                    params![work,plan.digest,digest_,target_build,serde_json::to_string(&manifest)?,actor.principal_id,now])?;
                if report(&tx, work)?["release_digest"] != digest_ {
                    return Err(STALE);
                }
            }
            ReleaseRequest::Release {
                release_digest,
                note,
            } => {
                if !valid_digest(&release_digest) || !valid_text(&note, 4096) {
                    return Err(Error::BadRequest(
                        "release digest and approval note required",
                    ));
                }
                let target = duty_target(&tx, work)?;
                if release_digest != target.binding_digest {
                    return Err(STALE);
                }
                let (build,encoded,who,prior_note):(String,String,Option<String>,Option<String>)=tx.query_row(
                    "SELECT target_build,assets,released_by,release_note FROM master_planning_release_inputs WHERE work_id=?1",
                    [work],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?;
                if let Some(who) = who {
                    if who == actor.principal_id && prior_note.as_deref() == Some(note.as_str()) {
                        return report(&tx, work);
                    }
                    return Err(STALE);
                }
                let authority =
                    require_business_duty(&tx, &actor.principal_id, "task.release", &target, now)?;
                let manifest: Manifest = serde_json::from_str(&encoded)?;
                eligible_assets(&tx, legacy.as_deref(), &manifest)?;
                for item in plan.items {
                    tx.execute("INSERT INTO tasks(project_id,source,external_id,objective,status,created_at,role_id,expectation,manifest)
                        VALUES(?1,'master-plan-release',?2,?3,'ready',?4,'test-worker',?5,?6)",
                        params![legacy,format!("{work}:{}",item.key),item.objective,now,item.expectation,encoded])?;
                    let child = tx.last_insert_rowid();
                    super::workspace_scope::ensure_new_task_scope(
                        &tx, child, &plan.workspace, plan.project.as_deref(),
                    )?;
                    tx.execute("INSERT INTO workspace_task_baselines VALUES(?1,1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                        params![child,plan.workspace,plan.project,policy_version,build,ENVIRONMENT,item.expectation,encoded,actor.principal_id,now])?;
                    tx.execute(
                        "INSERT INTO master_planning_worker_tasks VALUES(?1,?2,?3)",
                        params![work, item.key, child],
                    )?;
                    tx.execute("INSERT INTO task_lifecycle_exclusive_children VALUES(?1,?2,?3)",
                        params![child,plan.task,now])?;
                    event(&tx, child, None, "master_plan_work_released", now)?;
                }
                tx.execute("UPDATE master_planning_release_inputs SET released_by=?2,released_at=?3,release_note=?4 WHERE work_id=?1",
                    params![work,actor.principal_id,now,note])?;
                event(&tx, plan.task, None, "master_plan_released", now)?;
                HumanActor::workspace(&actor.principal_id, "leader", plan.scope_version).record(
                    &tx,
                    plan.task,
                    "master_plan_release",
                    now,
                )?;
                consume_business_duty(&tx, authority, now)?;
            }
        }
        let value = report(&tx, work)?;
        tx.commit()?;
        Ok(value)
    }
}
