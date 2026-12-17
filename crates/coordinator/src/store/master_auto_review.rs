use std::path::Path;

use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Value, json};

use super::{Error, digest, event, report, review};
use crate::{model::Evidence, refund_rule::RefundAssertion, review_api::Review};

const SYSTEM: &str = "system:master-auto-review";
const AUDITOR_SOURCE: &str = "master-auto-review";
const WORKSPACE: &str = "system-test-ws";
const PROJECT: &str = "cr-client-pilot-0cc193ac";
const TARGET: &str = "refund-fixture-v1";

struct SubmittedAttempt {
    id: i64,
    generation: i64,
    runner: String,
    workspace: String,
    outcome: String,
    evidence: Vec<Evidence>,
}

struct PilotWorker {
    project: String,
    policy_version: i64,
    expectation: String,
}

fn pilot_worker(db: &Connection, worker: i64) -> Result<Option<PilotWorker>, Error> {
    Ok(db.query_row(
        "SELECT t.project_id,b.policy_version,b.expectation
         FROM master_planning_worker_tasks child JOIN tasks t ON t.id=child.task_id AND t.role_id='test-worker'
         JOIN master_planning_release_inputs r ON r.work_id=child.work_id AND r.released_at IS NOT NULL
         JOIN master_planning_work w ON w.id=r.work_id AND w.state='ready'
         JOIN master_intakes i ON i.intake_key=w.intake_key
         JOIN workbench_accounts a ON a.principal_id=i.principal_id AND a.username='cr-dingtalk-sender-0cc193ac'
         JOIN task_scopes s ON s.task_id=t.id AND s.workspace_id=i.workspace_id AND s.delivery_project_id=i.project_id
         JOIN workspace_task_baselines b ON b.task_id=t.id AND b.scope_version=s.scope_version
          AND b.workspace_id=s.workspace_id AND b.project_id=s.delivery_project_id
         WHERE child.task_id=?1 AND i.workspace_id=?2 AND i.project_id=?3 AND i.mode='master'
           AND i.conflicted=0 AND i.trial_scope_key IS NOT NULL AND i.original_segment_id IS NOT NULL
           AND r.target_build=?4 AND b.target_build=?4 AND b.target_environment='synthetic-local'",
        params![worker,WORKSPACE,PROJECT,TARGET],
        |row| Ok(PilotWorker{project:row.get(0)?,policy_version:row.get(1)?,expectation:row.get(2)?}),
    ).optional()?)
}

pub(super) fn is_auditor(db: &Connection, task: i64) -> Result<bool, Error> {
    Ok(db.query_row("SELECT EXISTS(SELECT 1 FROM tasks WHERE id=?1 AND source=?2 AND role_id='test-auditor')",
        params![task,AUDITOR_SOURCE], |row|row.get(0))?)
}

fn submitted(db: &Connection, task: i64, attempt: i64, role: &str) -> Result<SubmittedAttempt, Error> {
    let (generation,runner,workspace,outcome,evidence) = db.query_row(
        "SELECT generation,runner_id,workspace_id,outcome,evidence FROM attempts
         WHERE id=?1 AND task_id=?2 AND role_id=?3 AND status='submitted'
           AND id=(SELECT id FROM attempts WHERE task_id=?2 ORDER BY generation DESC,id DESC LIMIT 1)",
        params![attempt,task,role], |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get::<_,String>(4)?)),
    )?;
    Ok(SubmittedAttempt{id:attempt,generation,runner,workspace,outcome,evidence:serde_json::from_str(&evidence)?})
}

fn execution_report<'a>(
    tx: &Transaction<'_>, root: &Path, task: i64, attempt: &'a SubmittedAttempt,
    project: &str, role: &str, kind: &str,
) -> Result<Option<(&'a Evidence, Value)>, Error> {
    let mut matching = None;
    for item in &attempt.evidence {
        let bytes = match review::read_registered_evidence(tx,root,attempt.id,item) {
            Ok(bytes) => bytes,
            Err(Error::Conflict(_) | Error::BadRequest(_) | Error::NotFound | Error::Internal(_)) => continue,
            Err(error) => return Err(error),
        };
        let Ok(report)=serde_json::from_slice::<Value>(&bytes) else { continue; };
        if report["execution_kind"]==kind && report["role_id"]==role && report["task_id"]==task
            && report["attempt_id"]==attempt.id && report["generation"]==attempt.generation
            && report["project_id"]==project && report["runner_id"]==attempt.runner
            && report["workspace_id"]==attempt.workspace && report["outcome"]==attempt.outcome
        {
            if matching.is_some() { return Ok(None); }
            matching=Some((item,report));
        }
    }
    Ok(matching)
}

fn system_event(tx: &Transaction<'_>, task: i64, attempt: Option<i64>, kind: &str, now: i64) -> Result<(),Error> {
    event(tx,task,attempt,kind,now)?;
    tx.execute("INSERT INTO workspace_task_decisions(event_id,task_id,actor_id,role,action,scope_version,at)
       SELECT ?1,task_id,?2,'system',?3,scope_version,?4 FROM task_scopes WHERE task_id=?5",
       params![tx.last_insert_rowid(),SYSTEM,kind,now,task])?;
    Ok(())
}

fn archive(
    tx: &Transaction<'_>, current: &Review, auditor: Option<&SubmittedAttempt>, worker: &SubmittedAttempt,
    outcome: &str, reason: &str, now: i64,
) -> Result<(), Error> {
    let changed=tx.execute("UPDATE reviews SET status='archived',auditor_attempt_id=?2,accepted_at=?3
        WHERE id=?1 AND status='review_pending' AND decision IS NULL",
        params![current.id,auditor.map(|a|a.id),now])?;
    if changed!=1 { return Err(Error::Conflict("automatic review is already decided")); }
    let archived=review::read_review(tx,current.id)?;
    let mut document=report::draft_with_optional_auditor(tx,&archived)?;
    document["business_outcome"]=json!(outcome);
    document["decision_source"]=json!("system");
    document["automatic_review"]=json!({"actor_id":SYSTEM,"reason":reason,
        "worker_generation":worker.generation,"auditor_generation":auditor.map(|a|a.generation)});
    if outcome=="inconclusive" {
        document["unverified_scope"]=json!([if reason=="missing_worker_evidence" {
            "Worker 原始执行证据"
        }else{
            "本轮独立复核结论"
        }]);
    }
    let identity=report::identity(&document)?;
    system_event(tx,current.source_task_id,Some(worker.id),"master_review_auto_archived",now)?;
    report::archive(tx,&archived,document,&identity,now)
}

fn schedule(
    tx: &Transaction<'_>, root: &Path, task: i64, attempt: i64, pilot: PilotWorker, now: i64,
) -> Result<(),Error> {
    let worker=submitted(tx,task,attempt,"test-worker")?;
    let assertion:RefundAssertion=serde_json::from_str(&pilot.expectation)?;
    let input=execution_report(tx,root,task,&worker,&pilot.project,"test-worker","controlled_refund")?;
    let ready=input.is_some();
    let manifest=json!({"assets":[],"digest":digest(b"[]")}).to_string();
    let expectation=input.as_ref().map(|(item,_)|json!({
        "source_task_id":task,"source_attempt_id":attempt,"evidence_digest":item.digest,
        "expected":{"refund_id":assertion.refund_id,"order_id":assertion.order_id,
        "status":assertion.status,"amount_minor":assertion.amount_minor,"currency":assertion.currency}
    }).to_string());
    tx.execute("INSERT INTO tasks(project_id,source,external_id,objective,status,created_at,role_id,expectation,manifest)
        VALUES(?1,?2,?3,'独立复核固定退款执行证据',?4,?5,'test-auditor',?6,?7)",
        params![pilot.project,AUDITOR_SOURCE,attempt.to_string(),if ready {"ready"} else {"blocked"},now,expectation,manifest])?;
    let auditor_task=tx.last_insert_rowid();
    super::workspace_scope::ensure_new_task_scope(tx,auditor_task,WORKSPACE,Some(PROJECT))?;
    if let Some(expectation)=expectation {
        tx.execute("INSERT INTO workspace_task_baselines VALUES(?1,1,?2,?3,?4,?5,'synthetic-local',?6,?7,?8,?9)",
            params![auditor_task,WORKSPACE,PROJECT,pilot.policy_version,TARGET,expectation,manifest,SYSTEM,now])?;
    }
    tx.execute("INSERT INTO reviews(project_id,source_task_id,source_attempt_id,source_evidence,source_outcome,
        source_workspace_id,auditor_task_id,created_at,status) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,'review_pending')",
        params![pilot.project,task,attempt,serde_json::to_string(&worker.evidence)?,worker.outcome,worker.workspace,auditor_task,now])?;
    let id=tx.last_insert_rowid();
    if ready {
        system_event(tx,task,Some(attempt),"master_review_auto_scheduled",now)?;
    }else{
        tx.execute("UPDATE tasks SET blocked_reason='automatic_review_missing_worker_evidence' WHERE id=?1",[auditor_task])?;
        archive(tx,&review::read_review(tx,id)?,None,&worker,"inconclusive","missing_worker_evidence",now)?;
    }
    Ok(())
}

fn observed_outcome(
    tx: &Transaction<'_>, root: &Path, current: &Review, worker: &SubmittedAttempt, auditor: &SubmittedAttempt,
    assertion: &RefundAssertion,
) -> Result<(&'static str,&'static str),Error> {
    if worker.runner==auditor.runner || worker.workspace==auditor.workspace {
        return Ok(("inconclusive","auditor_not_independent"));
    }
    if review::check_review_scopes(tx,current,auditor.id).is_err()
        || review::validate_review_proofs(tx,root,current,auditor.id).is_err()
    {
        return Ok(("inconclusive","evidence_could_not_be_verified"));
    }
    let Some((source,raw))=execution_report(tx,root,current.source_task_id,worker,&current.project_id,"test-worker","controlled_refund")?
    else {return Ok(("inconclusive","missing_worker_evidence"));};
    let Some((_,audit))=execution_report(tx,root,current.auditor_task_id,auditor,&current.project_id,"test-auditor","controlled_refund_audit")?
    else {return Ok(("inconclusive","missing_auditor_evidence"));};
    let observation=&audit["observations"];
    let api=&raw["observations"]["api"];
    let web=&raw["observations"]["web"];
    let receipt=&api["record"]["receipt"];
    let record=&api["record"];
    if raw["business_execution_performed"]!=true || api["state"]!="observed" || web["state"]!="observed"
        || api["record"].is_null() || api["record"]!=web["record"] || api["record"]["build_id"]!=TARGET
        || observation["observed_record"]!=api["record"] || observation["source_task_id"]!=current.source_task_id
        || observation["source_attempt_id"]!=worker.id || observation["source_evidence_digest"]!=source.digest
        || record["refund_id"]!=assertion.refund_id || record["order_id"]!=assertion.order_id
        || observation["source_outcome"]!=worker.outcome || observation["verified_outcome"]!=worker.outcome
        || auditor.outcome!="passed"
    {
        return Ok(("inconclusive","independent_results_do_not_establish_outcome"));
    }
    let actual=match (receipt["status"].as_str(),receipt["amount_minor"].as_i64(),receipt["currency"].as_str()){
        (Some(status),Some(amount),Some(currency)) if status==assertion.status
            && amount==assertion.amount_minor && currency==assertion.currency => "passed",
        (Some(status),Some(amount),Some(currency)) if !status.is_empty() && amount>=0 && currency.len()==3 => "failed",
        _=>"inconclusive",
    };
    match (worker.outcome.as_str(),actual) {
        ("passed","passed")=>Ok(("passed","independent_observations_agree")),
        ("failed","failed")=>Ok(("failed","independent_observations_identified_failure")),
        _=>Ok(("inconclusive","evidence_insufficient")),
    }
}

pub(super) fn on_submission(tx: &Transaction<'_>, root: &Path, task: i64, id: i64, now: i64) -> Result<(),Error> {
    if let Some(pilot)=pilot_worker(tx,task)? {
        return schedule(tx,root,task,id,pilot,now);
    }
    if !is_auditor(tx,task)? { return Ok(()); }
    let review_id=tx.query_row("SELECT id FROM reviews WHERE auditor_task_id=?1",[task],|r|r.get(0))?;
    let current=review::read_review(tx,review_id)?;
    if super::task_lifecycle::is_held(tx,current.source_task_id)? {
        tx.execute("INSERT OR IGNORE INTO task_lifecycle_deferred_reviews VALUES(?1,?2,?3,?4,?5)",
            params![review_id,current.source_task_id,task,id,now])?;
        return Ok(());
    }
    let pilot=pilot_worker(tx,current.source_task_id)?.ok_or(Error::Conflict("automatic review is outside its frozen pilot"))?;
    let worker=submitted(tx,current.source_task_id,current.source_attempt_id,"test-worker")?;
    let auditor=submitted(tx,task,id,"test-auditor")?;
    if current.project_id!=pilot.project { return Err(Error::Conflict("automatic review project changed")); }
    let assertion=serde_json::from_str(&pilot.expectation)?;
    let (outcome,reason)=observed_outcome(tx,root,&current,&worker,&auditor,&assertion)?;
    archive(tx,&current,Some(&auditor),&worker,outcome,reason,now)
}

pub(super) fn resume_deferred(tx:&Transaction<'_>,root:&Path,source:i64,now:i64)->Result<(),Error> {
    let pending={
        let mut query=tx.prepare(
            "SELECT d.review_id,d.auditor_task_id,d.auditor_attempt_id
               FROM task_lifecycle_deferred_reviews d JOIN reviews r ON r.id=d.review_id
              WHERE d.source_task_id=?1 AND r.status='review_pending' ORDER BY d.review_id"
        )?;
        query.query_map([source],|row|Ok((row.get::<_,i64>(0)?,row.get::<_,i64>(1)?,row.get::<_,i64>(2)?)))?
            .collect::<Result<Vec<_>,_>>()?
    };
    for (review,auditor,attempt) in pending {
        tx.execute_batch("SAVEPOINT deferred_lifecycle_review")?;
        match on_submission(tx,root,auditor,attempt,now) {
            Ok(()) => {
                tx.execute("DELETE FROM task_lifecycle_deferred_reviews WHERE review_id=?1",[review])?;
                tx.execute_batch("RELEASE deferred_lifecycle_review")?;
            }
            Err(_) => {
                tx.execute_batch("ROLLBACK TO deferred_lifecycle_review; RELEASE deferred_lifecycle_review")?;
                event(tx,source,None,"lifecycle_deferred_review_pending",now)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{evidence, model::{Fence,Outcome,RoleId,Submission}, store::Store};

    fn fixture(store: &Store) {
        store.db.execute_batch(r#"
            INSERT INTO workspaces(id,organization_id) VALUES('system-test-ws','fixture');
            INSERT INTO workspace_projects(workspace_id,id) VALUES('system-test-ws','cr-client-pilot-0cc193ac');
            INSERT INTO workspace_legacy_projects(workspace_id,delivery_project_id,legacy_project_id)
             VALUES('system-test-ws','cr-client-pilot-0cc193ac','fixture-legacy');
            INSERT INTO workspace_principals(id,kind) VALUES('fixture-master','person');
            INSERT INTO workbench_accounts(username,principal_id,display_name,active,password_salt,password_hash,password_rounds,created_at)
             VALUES('cr-dingtalk-sender-0cc193ac','fixture-master','Synthetic fixture',1,zeroblob(32),zeroblob(32),600000,1);
            INSERT INTO conversation_segments(id,app_id,corp_id,source_conversation,binding_version,workspace_id,project_id,
                display_name,kind,robot_name,retention_seconds,body_allowed)
             VALUES(1,'fixture-app','fixture-corp','fixture-chat',1,'system-test-ws','cr-client-pilot-0cc193ac',
                'Synthetic fixture','direct','Fixture',15552000,1);
            INSERT INTO master_intakes(intake_key,app_id,corp_id,conversation_id,source_message,sender_staff_id,
                principal_id,workspace_id,project_id,source_instance,fingerprint,objective,mode,state,received_at,
                updated_at,trial_scope_key,original_segment_id)
             VALUES('fixture-intake','fixture-app','fixture-corp','fixture-chat','fixture-message','fixture-sender',
               'fixture-master','system-test-ws','cr-client-pilot-0cc193ac','fixture-source','fixture-digest',
               'Synthetic refund','master','completed',1,1,'fixture-profile',1);
            INSERT INTO master_items VALUES('fixture-intake',1,'refund');
            INSERT INTO master_attribution_versions(intake_key,ordinal,version,proposal,digest,expires_at,proposed_by,proposed_at)
             VALUES('fixture-intake',1,1,'{}','fixture-digest',2000000000,'fixture-master',1);
            INSERT INTO tasks(id,project_id,source,external_id,objective,status,created_at,role_id) VALUES
             (1,'fixture-legacy','fixture-master','leader','Synthetic lead','received',1,'test-leader'),
             (2,'fixture-legacy','master-plan-release','worker','Synthetic worker','running',1,'test-worker'),
             (3,'fixture-legacy','unrelated','worker','Unrelated worker','running',1,'test-worker');
            INSERT INTO master_planning_work VALUES(1,'fixture-intake',1,1,1,1,'{}','fixture-digest','fixture-master',1,'ready');
            INSERT INTO master_planning_leases VALUES(1,1,'fixture-leader','fixture-binding','fixture-digest',1,2,1,1);
            INSERT INTO master_planning_results VALUES(1,1,'fixture-digest','fixture-proposal','{}',1);
            INSERT INTO master_planning_release_inputs VALUES(1,'fixture-proposal','fixture-release','refund-fixture-v1',
                '{}','fixture-master',1,'fixture-master',1,'fixture approved');
            INSERT INTO master_planning_worker_tasks VALUES(1,'refund',2);
            INSERT INTO workspace_task_baselines VALUES(2,1,'system-test-ws','cr-client-pilot-0cc193ac',1,
               'refund-fixture-v1','synthetic-local','{"scenario":"normal","refund_id":"RF-DEMO-001","order_id":"ORD-DEMO-001",
               "amount_minor":1999,"currency":"CNY","status":"settled"}','{}','fixture-master',1);
        "#).unwrap();
    }

    fn running(store:&Store,task:i64,runner:&str,workspace:&str,role:&str)->i64 {
        store.db.execute("UPDATE tasks SET status='running' WHERE id=?1",[task]).unwrap();
        store.db.execute("INSERT INTO attempts(task_id,runner_id,generation,lease_expires_at,status,role_id,workspace_id,manifest)
            VALUES(?1,?2,1,unixepoch()+100,'running',?3,?4,?5)",params![task,runner,role,workspace,json!({"digest":digest(b"[]"),"assets":[]}).to_string()]).unwrap();
        store.db.last_insert_rowid()
    }

    fn publish(store:&Store,attempt:i64,document:&Value)->Evidence {
        let bytes=serde_json::to_vec(document).unwrap();
        let hash=digest(&bytes);
        evidence::publish(&store.evidence_dir,attempt,&hash,&bytes).unwrap();
        store.db.execute("INSERT INTO evidence_uploads(attempt_id,digest,size_bytes,uploaded_at) VALUES(?1,?2,?3,1)",
            params![attempt,hash,bytes.len()]).unwrap();
        Evidence{reference:format!("{hash}.json"),digest:hash}
    }

    fn submit(store:&mut Store,attempt:i64,runner:&str,role:RoleId,outcome:Outcome,evidence:Vec<Evidence>){
        store.submit(attempt,Submission{fence:Fence{runner_id:runner.into(),generation:1,role_id:Some(role)},
            outcome,evidence},crate::unix_seconds().unwrap()).unwrap();
    }

    fn verify(worker_outcome:Outcome, observed_amount:i64, with_worker_evidence:bool, expected:&str) {
        let home=tempfile::tempdir().unwrap();
        let mut store=Store::open(&home.path().join("copy.sqlite"),home.path().join("evidence")).unwrap();
        fixture(&store);
        let unrelated=running(&store,3,"fixture-unrelated","unrelated-root","test-worker");
        submit(&mut store,unrelated,"fixture-unrelated",RoleId::Worker,Outcome::Inconclusive,vec![]);
        assert_eq!(store.db.query_row("SELECT count(*) FROM reviews",[],|row|row.get::<_,i64>(0)).unwrap(),0);
        let worker=running(&store,2,"fixture-worker","worker-root","test-worker");
        let record=json!({"build_id":TARGET,"refund_id":"RF-DEMO-001","order_id":"ORD-DEMO-001",
            "receipt":{"status":"settled","amount_minor":observed_amount,"currency":"CNY"}});
        let observed=json!({"state":"observed","record":record});
        let source_outcome=worker_outcome.as_str();
        let evidence=with_worker_evidence.then(|| publish(&store,worker,&json!({
            "execution_kind":"controlled_refund","task_id":2,"attempt_id":worker,"generation":1,"project_id":"fixture-legacy",
            "role_id":"test-worker","runner_id":"fixture-worker","workspace_id":"worker-root",
            "outcome":source_outcome,"business_execution_performed":true,
            "observations":{"api":observed,"web":observed}
        })));
        let source_hash=evidence.as_ref().map(|item|item.digest.clone());
        submit(&mut store,worker,"fixture-worker",RoleId::Worker,worker_outcome,evidence.into_iter().collect());
        let review_id=store.db.query_row("SELECT id FROM reviews WHERE source_attempt_id=?1",[worker],|r|r.get(0)).unwrap();
        let current=review::read_review(&store.db,review_id).unwrap();
        let auditor=source_hash.map(|hash|{
            assert_eq!(current.status,"review_pending");
            let auditor=running(&store,current.auditor_task_id,"fixture-auditor","auditor-root","test-auditor");
            let evidence=publish(&store,auditor,&json!({"execution_kind":"controlled_refund_audit",
                "task_id":current.auditor_task_id,"attempt_id":auditor,"generation":1,"project_id":"fixture-legacy",
                "role_id":"test-auditor","runner_id":"fixture-auditor","workspace_id":"auditor-root","outcome":"passed",
                "observations":{"source_task_id":2,"source_attempt_id":worker,"source_evidence_digest":hash,
                    "source_outcome":source_outcome,"verified_outcome":source_outcome,"observed_record":record}}));
            submit(&mut store,auditor,"fixture-auditor",RoleId::Auditor,Outcome::Passed,vec![evidence]);
            auditor
        });
        let archived=review::read_review(&store.db,review_id).unwrap();
        assert_eq!(archived.status,"archived");
        assert_eq!(archived.auditor_attempt_id,auditor);
        assert!(archived.decision.is_none());
        let document:String=store.db.query_row("SELECT document FROM report_snapshots WHERE review_id=?1",
            [review_id],|r|r.get(0)).unwrap();
        let snapshot:Value=serde_json::from_str(&document).unwrap();
        assert_eq!(snapshot["business_outcome"],expected);
        assert_eq!(snapshot["decision_source"],"system");
        assert!(snapshot["reviewer_id"].is_null());
        assert_eq!(store.db.query_row("SELECT count(*) FROM report_acceptance_decisions",[],|r|r.get::<_,i64>(0)).unwrap(),0);
        assert_eq!(store.db.query_row("SELECT count(*) FROM master_notification_outbox WHERE archive_work_id=1 AND segment_id=1 AND status='pending'",
            [],|r|r.get::<_,i64>(0)).unwrap(),1);
        let progress=super::super::projects::master_progress(&store.db,1).unwrap().unwrap();
        assert_eq!(progress["board_status"],"completed");
        assert_eq!(progress["report_archived"],true);
        assert_eq!(progress["quality"],expected);
        store.workspace_direct_enabled=true;
        use super::super::projects::{AgentQuery, BoardQuery};
        let board = |query: Value| store.project_board(
            "fixture-admin",true,WORKSPACE,PROJECT,serde_json::from_value::<BoardQuery>(query).unwrap()
        ).unwrap();
        let completed=board(json!({"status":"completed","q":"#1"}));
        assert_eq!(completed["items"][0]["id"],1);
        assert_eq!(completed["counts"]["completed"],1);
        assert_eq!(completed["items"][0]["agent_assignment"]["source"],"planning_lease");
        assert_eq!(completed["items"][0]["agent_assignment"]["state"],"assigned_name_missing");
        let named = |store: &Store| {
            store.db.execute("INSERT INTO task_agent_assignment_names
                (task_id,source,source_id,generation,instance_id,name)
                VALUES(1,'planning_lease',1,1,'fixture-instance','Fixture Leader')",[]).unwrap();
        };
        named(&store);
        assert_eq!(board(json!({"status":"completed","assignee":"Fixture Leader"}))["items"][0]["id"],1);
        assert_eq!(board(json!({"status":"completed","assignee":"fixture-instance"}))["counts"]["completed"],1);
        assert_eq!(board(json!({"status":"completed","assignee":"other"}))["counts"]["completed"],0);
        let auditors=board(json!({"task_type":"test-auditor"}));
        assert_eq!(auditors["items"][0]["reviewed_task_id"],2);
        let agents=store.project_agents("fixture-admin",true,WORKSPACE,PROJECT,AgentQuery::default(),2).unwrap();
        assert_eq!(agents["delegations"][0]["id"],1);
        assert!(agents["default_session_id"].is_null());
        assert_eq!(agents["decisions"],json!([]));
        assert!(matches!(store.project_board("fixture-admin",false,WORKSPACE,PROJECT,
            serde_json::from_value(json!({})).unwrap()),Err(Error::NotFound)));
        if expected=="passed" {
            store.db.execute_batch("
                INSERT INTO workspace_permissions(principal_id,workspace_id,project_id,object_kind,object_id,action,granted_at)
                 VALUES('fixture-master','system-test-ws','cr-client-pilot-0cc193ac','project','cr-client-pilot-0cc193ac','project.read',1),
                 ('fixture-master','system-test-ws','cr-client-pilot-0cc193ac','task','2','task.evidence.read',1),
                 ('fixture-master','system-test-ws',NULL,'workspace','system-test-ws','workspace.conversation.read',1);
                INSERT INTO conversation_messages(id,segment_id,logical_key,direction,sender_name,sent_at,recorded_at,business_state,content_state)
                 VALUES(1,1,'fixture-message','inbound','Synthetic fixture',1,1,'accepted','unavailable');
                INSERT INTO master_conversation_inbound VALUES('fixture-intake',0,1);
                WITH RECURSIVE fixture(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM fixture WHERE n<52)
                INSERT INTO tasks(project_id,source,external_id,objective,status,created_at,role_id)
                SELECT 'fixture-legacy','fixture-page',n,'Project page sample '||n,'ready',1,'test-worker' FROM fixture;
            ").unwrap();
            let direct=store.direct_details(1,"fixture-master",false).unwrap();
            assert_eq!(direct["progress"]["kind"],"master");
            assert_eq!(direct["progress"]["report_archived"],true);
            assert_eq!(direct["task"]["lifecycle"],"done");
            let worker_detail=store.direct_details(2,"fixture-master",false).unwrap();
            assert_eq!(worker_detail["attempts"][0]["observed_builds"][0]["build"],TARGET);
            let projected=store.workbench_single_acceptance(review_id,"fixture-master",2).unwrap();
            assert_eq!(projected["summary"]["observed_builds"],json!([TARGET]));
            let first=board(json!({"status":"new","q":"Project page sample"}));
            assert_eq!(first["counts"]["new"],52);
            assert_eq!(first["items"].as_array().unwrap().len(),50);
            let second=board(json!({"status":"new","q":"Project page sample","after":first["next_after"]}));
            assert_eq!(second["counts"]["new"],52);
            assert_eq!(second["items"].as_array().unwrap().len(),2);
            assert!(matches!(store.project_board("fixture-admin",true,WORKSPACE,PROJECT,
                serde_json::from_value(json!({"q":"different","after":first["next_after"]})).unwrap()),
                Err(Error::BadRequest(_))));
            let no_audience=store.project_agents("fixture-master",false,WORKSPACE,PROJECT,AgentQuery::default(),2).unwrap();
            assert_eq!(no_audience["sessions"],json!([]));
            store.db.execute("INSERT INTO conversation_audience(segment_id,principal_id,eligible_from,evidence_ref)
                VALUES(1,'fixture-master',1,'synthetic')",[]).unwrap();
            let eligible=store.project_agents("fixture-master",false,WORKSPACE,PROJECT,AgentQuery::default(),2).unwrap();
            assert_eq!(eligible["sessions"][0]["id"],1);
            assert!(eligible["sessions"][0].get("body").is_none());
            let session=store.project_agents("fixture-master",false,WORKSPACE,PROJECT,AgentQuery {session_id:Some(1),..Default::default()},2).unwrap();
            assert_eq!(session["events"][0]["id"],1);
            assert_eq!(session["events"][0]["session_id"],1);
            assert!(session["events"][0].get("body").is_none());
            let child=store.project_agents("fixture-master",false,WORKSPACE,PROJECT,AgentQuery {task_id:Some(2),..Default::default()},2).unwrap();
            assert_eq!(child["delegations"],json!([]));
            assert_eq!(child["sessions"],json!([]));
            assert_eq!(child["related_tasks"][0]["id"],2);
            assert_eq!(child["agents"][0]["role_id"],"test-worker");
        }
        let after:String=store.db.query_row("SELECT document FROM report_snapshots WHERE review_id=?1",
            [review_id],|r|r.get(0)).unwrap();
        assert_eq!(after,document);
        println!("synthetic automatic archive: {}",json!({"outcome":expected,"reason":snapshot["automatic_review"]["reason"],
            "review_id":review_id,"worker_attempt":worker,"auditor_attempt":auditor,"human_decisions":0,"original_segment_pending":true}));
    }

    #[test]
    fn automatic_refund_review_preserves_outcomes_and_refuses_unproven_pass() {
        verify(Outcome::Passed,1999,true,"passed");
        verify(Outcome::Failed,2999,true,"failed");
        verify(Outcome::Passed,2999,true,"inconclusive");
        verify(Outcome::Inconclusive,1999,false,"inconclusive");
    }
}
