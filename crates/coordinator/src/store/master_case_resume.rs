use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    Error, Store, valid_digest, valid_text,
    workbench_accounts::AccountIdentity,
    workspace_auth::{new_token, require_workspace_permission},
};
use crate::human_api::HumanPolicy;

const TASK: i64 = 5;
const WORKSPACE: &str = "system-test-ws";
const PROJECT: &str = "cr-client-pilot-0cc193ac";
const DENIED: Error = Error::Forbidden("approved original case continuation required");
const REPAIR_PAUSE: &str = "技术暂停：原办件放行兼容修复，未授权发送";

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Change {
    Prepare {
        work_id: i64,
        segment_id: i64,
        binding_version: i64,
        manifest_digest: String,
        expires_at: Option<i64>,
        authority_ref: String,
    },
    GrantDelivery {
        expires_at: Option<i64>,
        work_id: i64,
        archive_fingerprint: String,
        replacement_sha256: String,
        current_audience_evidence: String,
    },
    Revoke {
        work_id: i64,
        reason: String,
    },
}

const ORIGINAL: &str = "
 FROM master_planning_work w
 JOIN task_scopes t ON t.task_id=w.task_id AND t.scope_version=w.scope_version
 JOIN workspace_projects p ON p.workspace_id=t.workspace_id AND p.id=t.delivery_project_id AND p.status='active'
 JOIN workspaces space ON space.id=p.workspace_id AND space.status='active'
 JOIN master_intakes i ON i.intake_key=w.intake_key AND i.workspace_id=t.workspace_id AND i.project_id=t.delivery_project_id
 JOIN conversation_segments s ON s.id=i.original_segment_id AND s.app_id=i.app_id AND s.corp_id=i.corp_id
      AND s.source_conversation=i.conversation_id AND s.workspace_id=t.workspace_id AND s.project_id=t.delivery_project_id
 JOIN master_dingtalk_route_windows route ON route.segment_id=s.id AND route.app_id=s.app_id
      AND route.corp_id=s.corp_id AND route.conversation_id=s.source_conversation
      AND route.binding_version=s.binding_version AND route.principal_id=i.principal_id AND route.sender_staff_id=i.sender_staff_id
 JOIN workspace_dingtalk_bridges old_bridge ON old_bridge.token_sha256=route.token_sha256 AND old_bridge.active=0
 JOIN workspace_dingtalk_conversations binding ON binding.app_id=s.app_id AND binding.corp_id=s.corp_id
      AND binding.conversation_id=s.source_conversation AND binding.workspace_id=s.workspace_id AND binding.project_id=s.project_id
 JOIN conversation_audience audience ON audience.segment_id=s.id AND audience.principal_id=i.principal_id
      AND audience.eligible_from<=i.received_at AND audience.revoked_at=route.closed_at
 JOIN workspace_principals subject ON subject.id=i.principal_id AND subject.kind='person'
 JOIN workspace_identities ident ON ident.channel='dingtalk' AND ident.issuer=s.app_id AND ident.tenant=s.corp_id
      AND ident.subject=i.sender_staff_id AND ident.principal_id=i.principal_id
 WHERE w.task_id=5 AND w.state='ready' AND i.mode='master' AND i.state='completed'
   AND t.workspace_id='system-test-ws' AND t.delivery_project_id='cr-client-pilot-0cc193ac'
   AND s.kind='direct' AND s.retention_seconds=15552000 AND s.body_allowed=1
   AND binding.active=0 AND s.deactivated_at=route.closed_at AND route.closed_at IS NOT NULL
   AND EXISTS(SELECT 1 FROM master_conversation_inbound source JOIN conversation_messages original ON original.id=source.message_id
       WHERE source.intake_key=i.intake_key AND source.item_ordinal=0 AND original.segment_id=s.id AND original.content_state='available')
   AND s.binding_version=(SELECT max(latest.binding_version) FROM conversation_segments latest
      WHERE latest.app_id=s.app_id AND latest.corp_id=s.corp_id AND latest.source_conversation=s.source_conversation)
   AND EXISTS(SELECT 1 FROM workspace_authorization_audit a WHERE a.action='master.conversation.close'
      AND a.outcome='allowed' AND a.at=route.closed_at AND a.client_id=s.app_id AND a.workspace_id=s.workspace_id
      AND a.project_id=s.project_id AND a.object_id=s.source_conversation AND a.object_version=s.binding_version
      AND a.reason=audience.revocation_ref)
";

pub(crate) fn execution_allowed(
    db: &Connection,
    work_id: Option<i64>,
    now: i64,
) -> Result<bool, Error> {
    let sql = format!(
        "SELECT EXISTS(SELECT 1 {ORIGINAL}
       AND EXISTS(SELECT 1 FROM master_case_resumes c WHERE c.work_id=w.id AND c.segment_id=s.id
          AND c.binding_version=s.binding_version AND c.manifest_digest=w.digest
          AND (c.execution_until=0 OR c.execution_until>?1) AND c.revoked_at IS NULL AND (?2 IS NULL OR c.work_id=?2))
       AND NOT EXISTS(SELECT 1 FROM master_notification_outbox o WHERE o.archive_work_id=w.id))"
    );
    Ok(db.query_row(&sql, params![now, work_id], |r| r.get(0))?)
}

pub(super) fn audit(
    db: &Connection,
    actor: &str,
    work: i64,
    now: i64,
    action: &str,
    reason: &str,
) -> Result<(), Error> {
    db.execute("INSERT INTO workspace_authorization_audit(at,principal_id,channel,workspace_id,project_id,
        object_kind,object_id,action,outcome,reason) VALUES(?1,?2,'workbench',?3,?4,'master_case_resume',?5,?6,'allowed',?7)",
        params![now,actor,WORKSPACE,PROJECT,work.to_string(),action,reason])?;
    Ok(())
}

impl Store {
    pub(crate) fn change_master_case_resume(
        &mut self,
        actor: &AccountIdentity,
        policy: &HumanPolicy,
        change: Change,
        now: i64,
    ) -> Result<Value, Error> {
        if !actor.superadministrator {
            require_workspace_permission(
                &self.db,
                &actor.principal_id,
                "project.manage",
                WORKSPACE,
                Some(PROJECT),
                "project",
                PROJECT,
            )?;
        }
        self.verify_conversation_recovery_fence()?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let receipt = match change {
            Change::Prepare {
                work_id,
                segment_id,
                binding_version,
                manifest_digest,
                expires_at,
                authority_ref,
            } => {
                if !valid_digest(&manifest_digest)
                    || !valid_text(&authority_ref, 1024)
                    || expires_at.is_some_and(|end|end<=now)
                {
                    return Err(Error::BadRequest(
                        "exact approved case and valid authorization required",
                    ));
                }
                let sql=format!("SELECT EXISTS(SELECT 1 {ORIGINAL} AND w.id=?1 AND s.id=?2 AND s.binding_version=?3 AND w.digest=?4
                    AND EXISTS(SELECT 1 FROM master_planning_results pr WHERE pr.work_id=w.id)
                    AND NOT EXISTS(SELECT 1 FROM master_notification_outbox o WHERE o.archive_work_id=w.id))");
                if !tx.query_row(
                    &sql,
                    params![work_id, segment_id, binding_version, manifest_digest],
                    |r| r.get::<_, bool>(0),
                )? {
                    return Err(DENIED);
                }
                let created=tx.execute("INSERT OR IGNORE INTO master_case_resumes(work_id,segment_id,binding_version,manifest_digest,
                    execution_until,prepared_by,authority_ref) VALUES(?1,?2,?3,?4,?5,?6,?7)",
                    params![work_id,segment_id,binding_version,manifest_digest,expires_at.unwrap_or(0),actor.principal_id,authority_ref])?;
                let rearmed = if created == 0 {
                    tx.execute("UPDATE master_case_resumes AS c
                        SET execution_until=?5, authority_ref=?7, revoked_at=NULL
                        WHERE c.work_id=?1 AND c.segment_id=?2 AND c.binding_version=?3 AND c.manifest_digest=?4
                          AND c.prepared_by=?6 AND c.revoked_at IS NOT NULL AND c.notification_id IS NULL
                          AND c.delivery_sha256 IS NULL AND c.authorized_at IS NULL AND EXISTS (
                            SELECT 1 FROM workspace_authorization_audit a
                            WHERE a.action='master.case_resume.revoke' AND a.outcome='allowed'
                              AND a.principal_id=?6 AND a.object_kind='master_case_resume'
                              AND a.object_id=CAST(c.work_id AS TEXT) AND a.at=c.revoked_at AND a.reason=?8)",
                        params![work_id,segment_id,binding_version,manifest_digest,expires_at.unwrap_or(0),
                            actor.principal_id,authority_ref,REPAIR_PAUSE])?
                } else { 0 };
                if created == 0 && rearmed == 0 {
                    let same:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM master_case_resumes
                        WHERE work_id=?1 AND segment_id=?2 AND binding_version=?3 AND manifest_digest=?4 AND execution_until=?5
                          AND prepared_by=?6 AND authority_ref=?7 AND revoked_at IS NULL)",
                        params![work_id,segment_id,binding_version,manifest_digest,expires_at.unwrap_or(0),actor.principal_id,authority_ref],|r|r.get(0))?;
                    if !same {
                        return Err(Error::Conflict("case continuation already recorded"));
                    }
                } else {
                    audit(
                        &tx,
                        &actor.principal_id,
                        work_id,
                        now,
                        if rearmed == 1 {"master.case_resume.rearm_after_repair"} else {"master.case_resume.prepare"},
                        &authority_ref,
                    )?;
                }
                json!({"task_id":TASK,"work_id":work_id,"segment_id":segment_id,"execution_until":expires_at})
            }
            Change::GrantDelivery {
                expires_at,
                work_id,
                archive_fingerprint,
                replacement_sha256,
                current_audience_evidence,
            } => {
                if !valid_digest(&archive_fingerprint)
                    || !valid_text(&current_audience_evidence, 1024)
                {
                    return Err(Error::BadRequest(
                        "frozen archive and current audience evidence required",
                    ));
                }
                new_token(&tx, &replacement_sha256, policy)?;
                let archive = super::master_notifications::closed_case_archive(&tx, work_id, now)?;
                if archive.fingerprint != archive_fingerprint
                    || archive.status != "pending"
                    || archive.generation != 0
                {
                    return Err(Error::Conflict(
                        "frozen result is unavailable or already processed",
                    ));
                }
                let sql = format!("SELECT EXISTS(SELECT 1 {ORIGINAL} AND w.id=?1 AND s.id=?2)");
                if !tx.query_row(&sql, params![work_id, archive.segment], |r| {
                    r.get::<_, bool>(0)
                })? {
                    return Err(DENIED);
                }
                let expires = expires_at;
                if expires.is_some_and(|end|end<=now) {
                    return Err(Error::BadRequest("expired delivery authorization"));
                }
                let changed=tx.execute("UPDATE master_case_resumes SET notification_id=?2,archive_fingerprint=?3,body_sha256=?4,
                    delivery_sha256=?5,delivery_until=?6,delivery_by=?7,delivery_authority_ref=?8
                    WHERE work_id=?1 AND segment_id=?9 AND revoked_at IS NULL AND notification_id IS NULL
                    AND EXISTS(SELECT 1 FROM master_planning_work actual WHERE actual.id=?1 AND actual.digest=master_case_resumes.manifest_digest)",
                    params![work_id,archive.id,archive.fingerprint,archive.body_sha256,replacement_sha256,expires,
                       actor.principal_id,current_audience_evidence,archive.segment])?;
                if changed != 1 {
                    return Err(Error::Conflict(
                        "case delivery authorization already recorded",
                    ));
                }
                audit(
                    &tx,
                    &actor.principal_id,
                    work_id,
                    now,
                    "master.case_resume.delivery_grant",
                    &current_audience_evidence,
                )?;
                json!({"work_id":work_id,"notification_id":archive.id,"segment_id":archive.segment,
                    "archive_fingerprint":archive.fingerprint,"expires_at":expires})
            }
            Change::Revoke { work_id, reason } => {
                if !valid_text(&reason, 1024) {
                    return Err(Error::BadRequest("revocation reason required"));
                }
                if tx.execute("UPDATE master_case_resumes SET revoked_at=?2 WHERE work_id=?1 AND revoked_at IS NULL",
                    params![work_id,now])?!=1 {return Err(DENIED);}
                audit(
                    &tx,
                    &actor.principal_id,
                    work_id,
                    now,
                    "master.case_resume.revoke",
                    &reason,
                )?;
                json!({"work_id":work_id,"revoked":true})
            }
        };
        tx.commit()?;
        Ok(receipt)
    }
}

fn operator_current(db: &Connection, actor: &str) -> Result<bool, Error> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM workbench_accounts a
       JOIN workspace_principals p ON p.id=a.principal_id AND p.kind='person' AND p.active=1
       WHERE a.principal_id=?1 AND a.active=1 AND (a.superadministrator=1 OR EXISTS(
           SELECT 1 FROM effective_workspace_permissions g WHERE g.principal_id=a.principal_id
             AND g.action='project.manage' AND g.active=1 AND g.workspace_id=?2
             AND ((g.project_id=?3 AND g.object_kind='project' AND g.object_id IN ('*',?3))
                  OR (g.project_id IS NULL AND g.object_kind='project' AND g.object_id='*')))))",
        params![actor, WORKSPACE, PROJECT],
        |r| r.get(0),
    )?)
}

pub(super) struct DeliveryGrant {
    pub(super) work: i64,
    pub(super) actor: String,
    pub(super) notification: i64,
    pub(super) until: Option<i64>,
    pub(super) fingerprint: String,
    pub(super) body_sha256: String,
}

pub(super) fn outbound_grant(
    db: &Connection,
    digest_: &str,
    now: i64,
) -> Result<DeliveryGrant, Error> {
    let sql=format!("SELECT c.work_id,c.notification_id,c.delivery_until,c.archive_fingerprint,c.body_sha256,c.delivery_by {ORIGINAL}
        AND EXISTS(SELECT 1 FROM master_case_resumes candidate WHERE candidate.work_id=w.id AND candidate.segment_id=s.id
          AND candidate.binding_version=s.binding_version AND candidate.manifest_digest=w.digest)
        AND c.delivery_sha256=?1 AND (c.delivery_until IS NULL OR c.delivery_until>?2) AND c.revoked_at IS NULL")
        .replace("FROM master_planning_work w","FROM master_planning_work w JOIN master_case_resumes c ON c.work_id=w.id");
    let grant = db
        .query_row(&sql, params![digest_, now], |r| {
            Ok(DeliveryGrant {
                work: r.get(0)?,
                notification: r.get(1)?,
                until: r.get(2)?,
                fingerprint: r.get(3)?,
                body_sha256: r.get(4)?,
                actor: r.get(5)?,
            })
        })
        .optional()?
        .ok_or(DENIED)?;
    if !operator_current(db, &grant.actor)? {
        return Err(DENIED);
    }
    Ok(grant)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{
        digest,
        master_notifications::{CaseDelivery, closed_case_archive, enqueue_archive},
        workspace_auth::DingTalkCaller,
    };
    use std::sync::Arc;

    #[test]
    fn closed_original_case_has_one_authorized_archive_and_no_intake_reopen() {
        let fixture = tempfile::tempdir().unwrap();
        let database = fixture.path().join("case.sqlite");
        let fence = fixture.path().join("fence.sqlite");
        let mut store = Store::open(&database, fixture.path().join("evidence")).unwrap();
        store
            .enable_conversation_recovery_fence(&database, &fence, false)
            .unwrap();
        store.db.execute_batch(r#"
          INSERT INTO workspaces(id,organization_id) VALUES('system-test-ws','fixture-org');
          INSERT INTO workspace_projects(workspace_id,id) VALUES('system-test-ws','cr-client-pilot-0cc193ac');
          INSERT INTO workspace_legacy_projects(legacy_project_id,workspace_id,delivery_project_id)
            VALUES('fixture-project','system-test-ws','cr-client-pilot-0cc193ac');
          INSERT INTO workspace_principals(id,kind) VALUES('fixture-admin','person'),('fixture-sender','person');
          INSERT INTO workbench_accounts(username,principal_id,display_name,administrator,superadministrator,created_at)
            VALUES('superadmin','fixture-admin','Fixture',1,1,10);
          INSERT INTO workspace_identities(channel,issuer,tenant,subject,principal_id,active)
            VALUES('dingtalk','fixture-app','fixture-corp','fixture-staff','fixture-sender',0);
          INSERT INTO workspace_dingtalk_conversations(app_id,corp_id,conversation_id,workspace_id,project_id,active)
            VALUES('fixture-app','fixture-corp','fixture-chat','system-test-ws','cr-client-pilot-0cc193ac',0);
          INSERT INTO workspace_dingtalk_bridges(token_sha256,app_id,corp_id,expires_at,active)
            VALUES('closed-fixture-bridge','fixture-app','fixture-corp',500,0);
          INSERT INTO conversation_segments(id,app_id,corp_id,source_conversation,binding_version,workspace_id,
            project_id,display_name,kind,robot_name,retention_seconds,body_allowed,deactivated_at)
            VALUES(4,'fixture-app','fixture-corp','fixture-chat',3,'system-test-ws','cr-client-pilot-0cc193ac',
              'synthetic','direct','fixture-robot',15552000,1,90);
          INSERT INTO conversation_audience(segment_id,principal_id,eligible_from,evidence_ref,revoked_at,revocation_ref)
            VALUES(4,'fixture-sender',20,'original synthetic authorization',90,'technical close proof');
          INSERT INTO master_dingtalk_route_windows VALUES
            (4,'fixture-app','fixture-corp','fixture-chat',3,'fixture-sender','fixture-staff','closed-fixture-bridge',20,500,90);
          INSERT INTO workspace_authorization_audit(at,principal_id,channel,client_id,workspace_id,project_id,
              object_kind,object_id,object_version,action,outcome,reason)
            VALUES(90,'fixture-admin','workbench','fixture-app','system-test-ws','cr-client-pilot-0cc193ac',
              'conversation','fixture-chat',3,'master.conversation.close','allowed','technical close proof');
          INSERT INTO tasks(id,project_id,source,external_id,objective,created_at,status,role_id) VALUES
            (5,'fixture-project','master','a','fixture',25,'received','test-leader'),
            (6,'fixture-project','master','b','fixture',25,'submitted','test-worker'),
            (7,'fixture-project','master','c','fixture',25,'submitted','test-auditor');
          INSERT INTO master_intakes(intake_key,app_id,corp_id,conversation_id,source_message,sender_staff_id,principal_id,workspace_id,
             project_id,source_instance,fingerprint,objective,mode,state,received_at,updated_at,original_segment_id)
             VALUES('i','fixture-app','fixture-corp','fixture-chat','m','fixture-staff','fixture-sender','system-test-ws',
                 'cr-client-pilot-0cc193ac','fixture','fingerprint','fixture','master','completed',25,26,4);
          INSERT INTO master_items VALUES('i',1,'fixture');
          INSERT INTO master_attribution_versions(intake_key,ordinal,version,proposal,digest,expires_at,proposed_by,proposed_at)
             VALUES('i',1,1,'{}','fixture',700,'fixture-sender',27);
          INSERT INTO master_planning_work VALUES(11,'i',1,1,5,1,'{}',
             'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa','fixture-sender',28,'ready');
          INSERT INTO master_planning_leases(work_id,generation,runner_id,binding_digest,manifest_digest,acquired_at,expires_at)
             VALUES(11,1,'fixture-agent','fixture','fixture',28,500);
          INSERT INTO master_planning_results VALUES(11,1,'fixture','fixture','{}',30);
          INSERT INTO conversation_messages(id,segment_id,logical_key,direction,sender_name,recorded_at,business_state,content_state)
             VALUES(41,4,'fixture-in','inbound','fixture-sender',30,'accepted','available');
          INSERT INTO master_conversation_inbound VALUES('i',0,41);
        "#).unwrap();
        let actor = AccountIdentity {
            username: "fixture-admin".into(),
            display_name: "Fixture".into(),
            principal_id: "fixture-admin".into(),
            administrator: true,
            superadministrator: true,
            password_change_required: false,
            verified_email: None,
        };
        let policy = HumanPolicy::new(false, Arc::from("fixture-intake"), None, None, None, &[]);
        let prepare = || Change::Prepare {
            work_id: 11,
            segment_id: 4,
            binding_version: 3,
            manifest_digest: "a".repeat(64),
            expires_at: Some(120),
            authority_ref: "synthetic authorized execution".into(),
        };
        store
            .db
            .execute(
                "UPDATE conversation_audience SET revocation_ref='withdrawn independently'",
                [],
            )
            .unwrap();
        assert!(
            store
                .change_master_case_resume(&actor, &policy, prepare(), 100)
                .is_err()
        );
        store
            .db
            .execute(
                "UPDATE conversation_audience SET revocation_ref='technical close proof'",
                [],
            )
            .unwrap();
        store
            .change_master_case_resume(&actor, &policy, prepare(), 100)
            .unwrap();
        assert!(execution_allowed(&store.db, Some(11), 101).unwrap());
        assert!(!execution_allowed(&store.db, Some(12), 101).unwrap());
        assert!(!execution_allowed(&store.db, None, 120).unwrap());

        store.db.execute_batch(r#"
          INSERT INTO master_planning_release_inputs VALUES(11,'fixture','fixture','refund-fixture-v1','{}',
             'fixture-admin',40,'fixture-admin',41,'fixture');
          INSERT INTO master_planning_worker_tasks VALUES(11,'fixture-child',6);
          INSERT INTO attempts(id,task_id,runner_id,generation,lease_expires_at,status) VALUES(21,6,'fixture-worker',1,500,'submitted');
          INSERT INTO reviews(id,project_id,source_task_id,source_attempt_id,source_evidence,source_outcome,
            source_workspace_id,auditor_task_id,status,created_at)
            VALUES(31,'fixture-project',6,21,'fixture','passed','worker-space',7,'archived',42);
          INSERT INTO events(id,task_id,kind,at) VALUES(51,6,'accepted',43);
          INSERT INTO outbox(id) VALUES(51);
          INSERT INTO report_snapshots VALUES(31,51,44,'{"business_outcome":"passed"}');
        "#).unwrap();
        enqueue_archive(&store.db, 6, 105).unwrap();
        assert!(!execution_allowed(&store.db, None, 106).unwrap());
        let archive = closed_case_archive(&store.db, 11, 106).unwrap();
        let token = "synthetic-dedicated-outbound-secret";
        let grant = store
            .change_master_case_resume(
                &actor,
                &policy,
                Change::GrantDelivery {
                    expires_at: Some(1007),
                    work_id: 11,
                    archive_fingerprint: archive.fingerprint,
                    replacement_sha256: digest(token.as_bytes()),
                    current_audience_evidence: "synthetic current exact recipient approval".into(),
                },
                107,
            )
            .unwrap();
        assert_eq!(grant["expires_at"], 1007);
        let id = grant["notification_id"].as_i64().unwrap();
        let caller = DingTalkCaller {
            corp_id: "fixture-corp".into(),
            conversation_id: "fixture-chat".into(),
            sender_staff_id: "fixture-staff".into(),
        };
        let foreign = DingTalkCaller {
            sender_staff_id: "other".into(),
            corp_id: caller.corp_id.clone(),
            conversation_id: caller.conversation_id.clone(),
        };
        assert!(
            store
                .closed_case_delivery("old-bridge", &caller, CaseDelivery::List, 108)
                .is_err()
        );
        assert!(
            store
                .closed_case_delivery(token, &foreign, CaseDelivery::List, 108)
                .is_err()
        );
        assert!(
            store
                .closed_case_delivery(token, &caller, CaseDelivery::List, 1007)
                .is_err()
        );
        let lease = store
            .closed_case_delivery(
                token,
                &caller,
                CaseDelivery::Claim {
                    notification_id: id,
                },
                108,
            )
            .unwrap();
        let body_sha256 = digest(lease["body"].as_str().unwrap().as_bytes());
        let author = || CaseDelivery::Authorize {
            notification_id: id,
            generation: 1,
            body_sha256: body_sha256.clone(),
        };
        store
            .closed_case_delivery(token, &caller, author(), 109)
            .unwrap();
        assert!(
            store
                .closed_case_delivery(token, &caller, author(), 109)
                .is_err()
        );
        store
            .closed_case_delivery(
                token,
                &caller,
                CaseDelivery::Report {
                    notification_id: id,
                    generation: 1,
                    result: "unknown".into(),
                    reference: None,
                },
                110,
            )
            .unwrap();
        assert!(
            store
                .closed_case_delivery(
                    token,
                    &caller,
                    CaseDelivery::Claim {
                        notification_id: id
                    },
                    111
                )
                .is_err()
        );
        assert_eq!(
            store
                .closed_case_delivery(token, &caller, CaseDelivery::List, 111)
                .unwrap()["state"],
            "unknown"
        );
        let observation: (i64, i64, i64) = store
            .db
            .query_row(
                "SELECT (SELECT count(*) FROM conversation_messages WHERE direction='outbound'),
            (SELECT retention_seconds FROM conversation_segments WHERE id=4),
            (SELECT count(*) FROM conversation_audience WHERE revoked_at IS NULL)",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(observation, (1, 15552000, 0));
    }
}
