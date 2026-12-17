use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    Store, Error, valid_text, conversation_recovery_fence::Fence,
    workbench_accounts::{AccountIdentity, record, revoke_account_auth},
};

const USER: &str = "cr-dingtalk-sender-0cc193ac";
pub(super) const SPACE: &str = "system-test-ws";
pub(super) const PROJECT: &str = "cr-client-pilot-0cc193ac";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SenderChange {
    reason: String,
    change: SenderOperation,
}

#[derive(Deserialize)]
#[serde(tag="operation", rename_all="snake_case", deny_unknown_fields)]
enum SenderOperation {
    Restore { expires_at: Option<i64> },
    Seal,
}

pub(super) fn seal_sender(
    db: &Connection, principal: &str, actor: &str, now: i64,
) -> Result<bool, Error> {
    let account: Option<(String,String,String,String)> = db.query_row(
        "SELECT username,app_id,corp_id,sender_staff_id FROM master_pilot_sender_restorations
         WHERE principal_id=?1 AND sealed_at IS NULL", [principal],
        |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)),
    ).optional()?;
    let Some((username, app, corp, staff)) = account else { return Ok(false) };
    db.execute("UPDATE master_pilot_sender_restorations SET sealed_at=?2 WHERE principal_id=?1",params![principal,now])?;
    db.execute("UPDATE workbench_accounts SET active=0 WHERE username=?1 AND principal_id=?2",params![username,principal])?;
    db.execute("UPDATE workspace_identities SET active=0 WHERE channel='dingtalk' AND issuer=?1 AND tenant=?2
         AND subject=?3 AND principal_id=?4",params![app,corp,staff,principal])?;
    revoke_account_auth(db,&username)?;
    record(db,actor,&username,"pilot_sender_seal",now)?;
    Ok(true)
}

impl Store {
    pub(crate) fn change_master_pilot_sender(
        &mut self, actor: &AccountIdentity, input: SenderChange, now: i64,
    ) -> Result<Value, Error> {
        if !actor.superadministrator {
            return Err(Error::Forbidden("superadministrator required for pilot sender restoration"));
        }
        if !valid_text(&input.reason,512) {
            return Err(Error::BadRequest("authorized restoration reason required"));
        }
        self.verify_conversation_recovery_fence()?;
        let tx=self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !super::workspace_memberships::is_authoritative(&tx)? {
            return Err(Error::Conflict("current membership authority required"));
        }
        let mut found=tx.prepare(
            "SELECT a.principal_id,i.issuer,i.tenant,i.subject,c.conversation_id,a.active,i.active,c.active
             FROM workbench_accounts a JOIN workspace_principals p ON p.id=a.principal_id AND p.active=1 AND p.kind='person'
             JOIN workspace_identities i ON i.principal_id=p.id AND i.channel='dingtalk'
             JOIN workspace_dingtalk_conversations c ON c.app_id=i.issuer AND c.corp_id=i.tenant
             JOIN workspace_projects j ON j.workspace_id=c.workspace_id AND j.id=c.project_id AND j.status='active'
             JOIN workspaces w ON w.id=c.workspace_id AND w.status='active'
             WHERE a.username=?1 AND a.principal_id=a.username AND a.administrator=0 AND a.superadministrator=0
               AND a.password_hash IS NOT NULL AND a.temporary_until IS NULL AND c.workspace_id=?2 AND c.project_id=?3
               AND EXISTS(SELECT 1 FROM conversation_segments s JOIN conversation_audience x ON x.segment_id=s.id
                    WHERE s.app_id=c.app_id AND s.corp_id=c.corp_id AND s.source_conversation=c.conversation_id
                      AND s.workspace_id=c.workspace_id AND s.project_id=c.project_id
                      AND s.kind='direct' AND x.principal_id=a.principal_id)
             LIMIT 2")?;
        let candidates=found.query_map(params![USER,SPACE,PROJECT],|r| Ok((
            r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,
            r.get::<_,String>(3)?,r.get::<_,String>(4)?,r.get::<_,bool>(5)?,r.get::<_,bool>(6)?,r.get::<_,bool>(7)?
        )))?.collect::<Result<Vec<_>,_>>()?;
        drop(found);
        let [(principal,app,corp,staff,conversation,account_active,identity_active,binding_active)] = candidates.as_slice()
        else { return Err(Error::Conflict("exact historical pilot sender and direct conversation required")); };
        if *binding_active {
            return Err(Error::Conflict("close the managed conversation first"));
        }
        let (restored, expiry) = match input.change {
            SenderOperation::Restore {expires_at} => {
                if expires_at.is_some_and(|end|end<=now) {
                    return Err(Error::BadRequest("sender authorization expired"));
                }
                if *account_active || *identity_active {
                    return Err(Error::Conflict("pilot account and source must both be inactive before restoration"));
                }
                let source_count:i64=tx.query_row(
                    "SELECT count(*) FROM workspace_identities WHERE principal_id=?1 AND channel='dingtalk'",
                    [principal],|r|r.get(0))?;
                if source_count!=1 {
                    return Err(Error::Conflict("exactly one historical DingTalk identity required"));
                }
                let count=tx.execute(
                    "INSERT INTO master_pilot_sender_restorations VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,COALESCE(?10,?9+1),NULL,?10 IS NULL)
                     ON CONFLICT(principal_id) DO UPDATE SET activated_at=excluded.activated_at,
                       expires_at=excluded.expires_at,sealed_at=NULL,until_revoked=excluded.until_revoked
                     WHERE master_pilot_sender_restorations.sealed_at IS NOT NULL
                       AND master_pilot_sender_restorations.app_id=excluded.app_id
                       AND master_pilot_sender_restorations.corp_id=excluded.corp_id
                       AND master_pilot_sender_restorations.conversation_id=excluded.conversation_id
                       AND master_pilot_sender_restorations.sender_staff_id=excluded.sender_staff_id",
                    params![principal,USER,app,corp,conversation,staff,SPACE,PROJECT,now,expires_at])?;
                if count!=1 { return Err(Error::Conflict("existing pilot restoration must be sealed")); }
                revoke_account_auth(&tx,USER)?;
                tx.execute("UPDATE workbench_accounts SET active=1 WHERE username=?1 AND principal_id=?2",params![USER,principal])?;
                tx.execute("UPDATE workspace_identities SET active=1 WHERE channel='dingtalk' AND issuer=?1 AND tenant=?2
                    AND subject=?3 AND principal_id=?4",params![app,corp,staff,principal])?;
                record(&tx,&actor.principal_id,USER,"pilot_sender_restore",now)?;
                (true,expires_at)
            }
            SenderOperation::Seal => {
                if !seal_sender(&tx,principal,&actor.principal_id,now)? {
                    return Err(Error::Conflict("no current pilot restoration"));
                }
                (false,None)
            }
        };
        tx.execute("INSERT INTO workspace_authorization_audit(at,principal_id,channel,client_id,workspace_id,
            project_id,object_kind,object_id,action,outcome,reason)
            VALUES(?1,?2,'workbench',?3,?4,?5,'principal',?6,?7,'allowed',?8)",
           params![now,actor.principal_id,app,SPACE,PROJECT,principal,
             if restored{"master.pilot_sender.restore"} else {"master.pilot_sender.seal"},
             match expiry {Some(at)=>format!("expires_at={at} | {}",input.reason),None=>input.reason}])?;
        Fence::commit(self.conversation_fence.as_ref(),tx,true)?;
        Ok(json!({"active":restored,"username":USER,"workspace_id":SPACE,"project_id":PROJECT,"expires_at":expiry}))
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::{human_api::HumanPolicy, store::workspace_auth::require_workspace_permission};

    #[test]
    fn original_sender_gets_only_approved_scope_until_audited_close() {
        let home=tempfile::tempdir().unwrap();
        let database=home.path().join("fixture.sqlite");
        let fence=home.path().join("fence.sqlite");
        let mut store=Store::open(&database,home.path().join("evidence")).unwrap();
        store.enable_conversation_recovery_fence(&database,&fence,false).unwrap();
        store.db.execute_batch(r#"
            UPDATE workspace_role_authority SET mode='roles';
            UPDATE workspace_membership_authority SET mode='members';
            INSERT INTO workspaces(id,organization_id,display_name) VALUES('system-test-ws','fixture','Fixture');
            INSERT INTO workspace_projects(workspace_id,id,display_name,delivery_type) VALUES
                ('system-test-ws','cr-client-pilot-0cc193ac','Approved','other'),
                ('system-test-ws','cr-retained-samples','Other','other');
            INSERT INTO workspace_principals(id,kind) VALUES('cr-dingtalk-sender-0cc193ac','person'),('fixture-admin','person');
            INSERT INTO workbench_accounts(username,principal_id,display_name,active,password_salt,password_hash,password_rounds,created_at)
                VALUES('cr-dingtalk-sender-0cc193ac','cr-dingtalk-sender-0cc193ac','Sender',0,zeroblob(32),zeroblob(32),600000,10);
            INSERT INTO workspace_memberships(workspace_id,principal_id,base_role,joined_at,changed_by)
                VALUES('system-test-ws','cr-dingtalk-sender-0cc193ac','editor',10,'fixture-admin');
            INSERT INTO workspace_identities VALUES('dingtalk','fixture-app','fixture-corp','fixture-staff','cr-dingtalk-sender-0cc193ac',0);
            INSERT INTO workspace_dingtalk_conversations(app_id,corp_id,conversation_id,workspace_id,project_id,active)
                VALUES('fixture-app','fixture-corp','fixture-chat','system-test-ws','cr-client-pilot-0cc193ac',0);
            INSERT INTO conversation_segments(id,app_id,corp_id,source_conversation,binding_version,workspace_id,
                project_id,display_name,kind,robot_name,retention_seconds,body_allowed,deactivated_at)
                VALUES(1,'fixture-app','fixture-corp','fixture-chat',2,'system-test-ws',
                'cr-client-pilot-0cc193ac','Fixture','direct','Fixture',3600,0,20);
            INSERT INTO conversation_audience(segment_id,principal_id,eligible_from,revoked_at,evidence_ref)
                VALUES(1,'cr-dingtalk-sender-0cc193ac',10,20,'historical fixture');
        "#).unwrap();
        let admin=AccountIdentity{username:"superadmin".into(),display_name:"Fixture admin".into(),
            principal_id:"fixture-admin".into(),administrator:true,superadministrator:true,
            password_change_required:false,verified_email:None};
        let now=crate::unix_seconds().unwrap();
        let activate=|expires_at|SenderChange{reason:"approved scoped fixture".into(),change:SenderOperation::Restore{expires_at:Some(expires_at)}};
        let check=|db:&Connection,action,project,kind,object|
            require_workspace_permission(db,USER,action,SPACE,project,kind,object).is_ok();
        assert!(!check(&store.db,"task.create",Some(PROJECT),"project",PROJECT));
        assert!(store.change_master_pilot_sender(&admin,activate(now),now).is_err());
        let opened=store.change_master_pilot_sender(&admin,activate(now+120),now).unwrap();
        assert_eq!(opened["project_id"],PROJECT);
        for (action,kind,object) in [("project.read","project",PROJECT),("task.list","project",PROJECT),
            ("task.create","project",PROJECT),("task.read","task","12"),("task.clarify","task","12")] {
            assert!(check(&store.db,action,Some(PROJECT),kind,object),"{action}");
        }
        for (action,project,kind,object) in [
            ("task.create",None,"workspace",SPACE),("task.read",None,"task","12"),
            ("task.create",Some("cr-retained-samples"),"project","cr-retained-samples"),
            ("task.read",Some("cr-retained-samples"),"task","12"),
            ("workspace.task.edit",Some(PROJECT),"task","12"),
            ("workspace.execution.submit",Some(PROJECT),"task","12"),
            ("task.release",Some(PROJECT),"task","12")] {
            assert!(!check(&store.db,action,project,kind,object),"{action} escaped");
        }
        assert_eq!(store.db.query_row("SELECT base_role FROM workspace_memberships WHERE principal_id=?1",[USER],
            |r| r.get::<_,String>(0)).unwrap(),"editor");
        assert_eq!(store.db.query_row("SELECT active FROM workspace_identities WHERE principal_id=?1",[USER],
            |r| r.get::<_,bool>(0)).unwrap(),true);

        store.db.execute_batch(r#"
            INSERT INTO workspace_principals(id,kind) VALUES('fixture-owner','person');
            INSERT INTO workbench_accounts(username,principal_id,display_name,active,password_salt,password_hash,password_rounds,created_at)
                VALUES('fixture-owner','fixture-owner','Fixture Project Manager',1,zeroblob(32),zeroblob(32),600000,10);
            INSERT INTO workspace_memberships(workspace_id,principal_id,base_role,joined_at,changed_by)
                VALUES('system-test-ws','fixture-owner','editor',10,'fixture-admin');
            INSERT INTO workspace_management_appointments(membership_id,appointed_by,appointed_at)
                SELECT id,'fixture-admin',10 FROM workspace_memberships WHERE principal_id='fixture-owner';
            INSERT INTO workspace_legacy_projects(legacy_project_id,workspace_id,delivery_project_id)
                VALUES('legacy-pilot','system-test-ws','cr-client-pilot-0cc193ac');
        "#).unwrap();
        let owner=AccountIdentity{username:"fixture-owner".into(),display_name:"Project manager".into(),
            principal_id:"fixture-owner".into(),administrator:false,superadministrator:false,
            password_change_required:false,verified_email:None};
        let sender=AccountIdentity{username:USER.into(),display_name:"Original sender".into(),
            principal_id:USER.into(),administrator:false,superadministrator:false,
            password_change_required:false,verified_email:None};
        store.set_conversation_body_enabled(true);
        store.enable_master_fixture("fixture-app".into()).unwrap();
        let instance="fixture-specus-8791-refund-test";
        let source=json!({"source_instance":instance,"external_project":PROJECT,"iteration":"v1"});
        let binding=|space,project,version,expires_at,digest: String|json!({
            "workspace_id":space,"project_id":project,"source":source,"expected_source_version":version,
            "expected_story":{"id":"S1","version":"1","received_digest":digest,"read_state":"verified"},
            "register_if_absent":true,"expires_at":expires_at,"reason":"approved fixture project binding"
        });
        let bind=|space,project,version,expires_at|serde_json::from_value(
            binding(space,project,version,expires_at,"a".repeat(64))).unwrap();
        assert!(store.bind_master_pilot_source(&sender,bind(SPACE,PROJECT,1,now+60),now).is_err());
        assert!(store.bind_master_pilot_source(&owner,bind("other-space",PROJECT,1,now+60),now).is_err());
        assert!(store.bind_master_pilot_source(&owner,bind(SPACE,"cr-retained-samples",1,now+60),now).is_err());
        assert!(store.bind_master_pilot_source(&owner,bind(SPACE,PROJECT,2,now+60),now).is_err());
        assert!(store.bind_master_pilot_source(&owner,bind(SPACE,PROJECT,1,now+60),now).is_err());
        assert!(store.bind_master_pilot_source(&owner,bind(SPACE,PROJECT,1,now),now).is_err());

        let key="e".repeat(64);
        store.db.execute("INSERT INTO master_intakes(intake_key,app_id,corp_id,conversation_id,source_message,
            sender_staff_id,principal_id,workspace_id,project_id,source_instance,fingerprint,objective,
            mode,state,received_at,updated_at)
            VALUES(?1,'fixture-app','fixture-corp','fixture-chat','test-message','fixture-staff',?2,?3,?4,
                'fixture-intake','fingerprint','Refund fixture','master','completed',?5,?5)",
            params![key,USER,SPACE,PROJECT,now]).unwrap();
        store.db.execute("INSERT INTO master_items VALUES(?1,1,'refund-fixture')",[&key]).unwrap();
        store.db.execute("INSERT INTO master_actions(intake_key,item_ordinal,action_key,parameter_digest,proposal,state)
            VALUES(?1,1,'fixture-action','fixture-digest','{}','applied')",[&key]).unwrap();
        let propose=||serde_json::from_value(json!({"operation":"propose","kind":"existing","project_id":PROJECT,
            "source_instance":instance,"external_project":PROJECT,"iteration":"v1","story_ids":["S1"],
            "expires_in_seconds":90})).unwrap();
        assert!(store.change_master_attribution(&owner,&key,1,propose(),now).is_err());
        assert!(store.change_master_attribution(&sender,&key,1,propose(),now).is_err());
        store.change_master_pilot_sender(&admin,SenderChange{
            reason:"leave capture closed before Story preparation".into(),change:SenderOperation::Seal
        },now).unwrap();
        let created=store.bind_master_pilot_source(&owner,bind(SPACE,PROJECT,1,now+60),now).unwrap();
        assert_eq!(created["created"],true);
        assert_eq!(created["registered"],true);
        assert!(store.bind_master_pilot_source(&owner,bind(SPACE,PROJECT,2,now+60),now).is_err());
        assert!(store.bind_master_pilot_source(&owner,serde_json::from_value(
            binding(SPACE,PROJECT,1,now+60,"b".repeat(64))).unwrap(),now).is_err());
        let replay=store.bind_master_pilot_source(&owner,bind(SPACE,PROJECT,1,now+60),now+1).unwrap();
        assert_eq!(replay["created"],false);
        assert_eq!(replay["registered"],false);
        assert_eq!(replay["source_id"],created["source_id"]);
        assert_eq!(store.bind_master_pilot_source(&admin,bind(SPACE,PROJECT,1,now+60),now+1)
            .unwrap()["created"],false);
        assert!(store.bind_master_pilot_source(&owner,bind(SPACE,PROJECT,1,now+60),now+60).is_err());
        let audit_count=store.db.query_row("SELECT count(*) FROM workspace_authorization_audit
            WHERE action='master.pilot_source.bind' AND principal_id='fixture-owner' AND project_id=?1",
            [PROJECT],|r|r.get::<_,i64>(0)).unwrap();
        assert_eq!(audit_count,1);
        store.change_master_pilot_sender(&admin,activate(now+120),now+1).unwrap();
        let proposed=store.change_master_attribution(&sender,&key,1,propose(),now+1).unwrap();
        let version=&proposed["version"];
        let digest=&proposed["digest"];
        store.change_master_attribution(&sender,&key,1,serde_json::from_value(json!({
            "operation":"confirm","expected_version":version,"expected_digest":digest,"message_id":"confirm-fixture"
        })).unwrap(),now+1).unwrap();
        let commit=||serde_json::from_value(json!({"operation":"commit","expected_version":version,
            "expected_digest":digest,"action_key":"commit-fixture","expected_scope_version":null})).unwrap();
        let committed=store.change_master_attribution(&sender,&key,1,commit(),now+1).unwrap();
        assert_eq!(committed["project_id"],PROJECT);
        assert!(committed["task_id"].is_number());
        let frozen=store.change_master_attribution(&sender,&key,1,serde_json::from_value(json!({
            "operation":"freeze","expected_version":version,"expected_digest":digest,"action_key":"freeze-fixture",
            "expected_scope_version":committed["scope_version"],"target_environment":"synthetic-local"
        })).unwrap(),now+2).unwrap();
        assert!(frozen["manifest_digest"].as_str().is_some_and(super::super::valid_digest));
        assert!(!check(&store.db,"project.manage",Some(PROJECT),"project",PROJECT));

        let policy=HumanPolicy::new(false,"fixture".into(),None,None,None,&[]);
        let route=|version,change| serde_json::from_value(json!({"caller":{
                "corp_id":"fixture-corp","conversation_id":"fixture-chat","sender_staff_id":"fixture-staff"},
            "app_id":"fixture-app","workspace_id":SPACE,"project_id":PROJECT,"expected_binding_version":version,
            "reason":"fixture authorized window","change":change})).unwrap();
        let reopen=|expires_at|json!({"operation":"reopen","principal_id":USER,"bridge_sha256":"b".repeat(64),
            "expires_at":expires_at,"retention_seconds":15552000});
        assert!(store.change_master_route(&admin,&policy,route(2,reopen(now+121)),now).is_err());
        assert!(store.change_master_route(&admin,&policy,route(2,reopen(now+110)),now).is_ok());
        assert!(store.change_master_pilot_sender(&admin,SenderChange{reason:"seal".into(),change:SenderOperation::Seal},now+1).is_err());
        assert!(store.change_master_route(&admin,&policy,route(3,json!({"operation":"close"})),now+2).is_ok());
        assert!(!check(&store.db,"task.create",Some(PROJECT),"project",PROJECT));
        assert_eq!(store.db.query_row("SELECT active FROM workbench_accounts WHERE username=?1",[USER],
            |r| r.get::<_,bool>(0)).unwrap(),false);
        assert_eq!(store.db.query_row("SELECT active FROM workspace_identities WHERE principal_id=?1",[USER],
            |r| r.get::<_,bool>(0)).unwrap(),false);
        let unbounded = SenderChange{reason:"approved scoped fixture".into(),change:SenderOperation::Restore{expires_at:None}};
        assert!(store.change_master_pilot_sender(&admin,unbounded,now+3).unwrap()["expires_at"].is_null());
        store.db.execute("UPDATE master_pilot_sender_restorations SET until_revoked=0,activated_at=unixepoch()-2,
            expires_at=unixepoch()-1 WHERE principal_id=?1",[USER]).unwrap();
        assert!(!check(&store.db,"task.create",Some(PROJECT),"project",PROJECT));
        assert!(!check(&store.db,"task.create",Some("cr-retained-samples"),"project","cr-retained-samples"));
        assert!(store.change_master_pilot_sender(&admin,SenderChange{reason:"seal expired".into(),change:SenderOperation::Seal},now+4).is_ok());
        assert_eq!(store.db.query_row("SELECT count(*) FROM workbench_account_events WHERE username=?1
            AND action IN ('pilot_sender_restore','pilot_sender_seal')",[USER],|r|r.get::<_,i64>(0)).unwrap(),6);

        assert!(!check(&store.db,"task.create",None,"workspace",SPACE));
        // An account re-enabled independently of the pilot uses its current membership.
        store.db.execute("UPDATE workbench_accounts SET active=1 WHERE principal_id=?1",[USER]).unwrap();
        assert!(check(&store.db,"task.create",None,"workspace",SPACE));
        assert_eq!(store.db.query_row("SELECT count(*) FROM master_pilot_sender_active WHERE principal_id=?1",
            [USER],|r|r.get::<_,i64>(0)).unwrap(),0);

        store.db.execute("UPDATE workspace_memberships SET base_role='reader'
            WHERE principal_id=?1 AND workspace_id=?2",params![USER,SPACE]).unwrap();
        assert!(check(&store.db,"workspace.read",None,"workspace",SPACE));
        assert!(!check(&store.db,"task.create",None,"workspace",SPACE));
    }
}
