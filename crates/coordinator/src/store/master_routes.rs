use rusqlite::{OptionalExtension, TransactionBehavior, params};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::human_api::HumanPolicy;

use super::{
    Error, Store,
    conversation_recovery_fence::Fence,
    valid_text,
    workbench_accounts::AccountIdentity,
    workspace_auth::{DingTalkCaller, identity_part, new_token, require_workspace_permission},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RouteChange {
    caller: DingTalkCaller,
    app_id: String,
    expected_binding_version: i64,
    workspace_id: String,
    project_id: Option<String>,
    reason: String,
    change: RouteOperation,
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
enum RouteOperation {
    Reopen {
        principal_id: String,
        bridge_sha256: String,
        expires_at: i64,
        retention_seconds: Option<i64>,
    },
    Close,
}

impl Store {
    pub(crate) fn change_master_route(
        &mut self,
        actor: &AccountIdentity,
        policy: &HumanPolicy,
        input: RouteChange,
        now: i64,
    ) -> Result<Value, Error> {
        if !actor.superadministrator {
            return Err(Error::Forbidden(
                "superadministrator required for the Master test route",
            ));
        }
        let RouteChange {
            caller,
            app_id,
            expected_binding_version,
            workspace_id,
            project_id,
            reason,
            change,
        } = input;
        if ![
            &app_id,
            &caller.corp_id,
            &caller.conversation_id,
            &caller.sender_staff_id,
        ]
        .into_iter()
        .all(|v| identity_part(v))
            || expected_binding_version < 1
            || !valid_text(&reason, 512)
        {
            return Err(Error::BadRequest("invalid Master test route change"));
        }
        self.verify_conversation_recovery_fence()?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (old_workspace, old_project, active): (String, Option<String>, bool) = tx
            .query_row(
                "SELECT workspace_id,project_id,active FROM workspace_dingtalk_conversations
            WHERE app_id=?1 AND corp_id=?2 AND conversation_id=?3",
                params![app_id, caller.corp_id, caller.conversation_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?
            .ok_or(Error::NotFound)?;
        if old_workspace != workspace_id || old_project != project_id {
            return Err(Error::Conflict("existing route has a different scope"));
        }
        let (old_segment,version,kind,segment_workspace,segment_project,old_retention):(i64,i64,String,String,Option<String>,i64)=tx.query_row(
            "SELECT id,binding_version,kind,workspace_id,project_id,retention_seconds FROM conversation_segments WHERE app_id=?1 AND corp_id=?2 AND source_conversation=?3
              ORDER BY binding_version DESC LIMIT 1",params![app_id,caller.corp_id,caller.conversation_id],
            |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?))).optional()?.ok_or(Error::NotFound)?;
        if version != expected_binding_version
            || kind != "direct"
            || segment_workspace != workspace_id
            || segment_project != project_id
        {
            return Err(Error::Conflict(
                "conversation binding version or kind changed",
            ));
        }
        let (new_version, segment, opened, effective_retention) = match change {
            RouteOperation::Reopen {
                principal_id,
                bridge_sha256,
                expires_at,
                retention_seconds,
            } => {
                if super::dingtalk_integration::holds_managed_application(&tx,&app_id)? {
                    return Err(Error::Conflict("managed DingTalk receiver already owns the application"));
                }
                if retention_seconds.is_some_and(|seconds| !(1..=31_536_000).contains(&seconds)) {
                    return Err(Error::BadRequest("invalid Master test route retention"));
                }
                let effective_retention = super::CONVERSATION_RETENTION_SECONDS;
                if active || expires_at <= now {
                    return Err(Error::Conflict(
                        "route must be inactive and bridge credential current",
                    ));
                }
                let proof:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM workspace_identities i
                    JOIN workspace_principals p ON p.id=i.principal_id
                    JOIN workspaces w ON w.id=?5 AND w.status='active'
                    WHERE i.channel='dingtalk' AND i.issuer=?1 AND i.tenant=?2 AND i.subject=?3 AND i.principal_id=?4
                        AND i.active=1 AND p.active=1 AND p.kind='person'
                        AND NOT EXISTS(SELECT 1 FROM workbench_accounts a WHERE a.principal_id=p.id AND a.active=0)
                        AND (?6 IS NULL OR EXISTS(SELECT 1 FROM workspace_projects pr
                            WHERE pr.workspace_id=w.id AND pr.id=?6 AND pr.status='active')))",
                    params![app_id,caller.corp_id,caller.sender_staff_id,principal_id,workspace_id,project_id],|r|r.get(0))?;
                if !proof {
                    return Err(Error::Forbidden("no active verified sender in this scope"));
                }
                require_workspace_permission(
                    &tx,
                    &principal_id,
                    "task.create",
                    &workspace_id,
                    project_id.as_deref(),
                    if project_id.is_some() {
                        "project"
                    } else {
                        "workspace"
                    },
                    project_id.as_deref().unwrap_or(&workspace_id),
                )?;
                let within_sender_window:bool=tx.query_row(
                    "SELECT NOT EXISTS(SELECT 1 FROM master_pilot_sender_restorations WHERE principal_id=?1)
                      OR EXISTS(SELECT 1 FROM master_pilot_sender_active WHERE principal_id=?1 AND app_id=?2
                          AND corp_id=?3 AND conversation_id=?4 AND sender_staff_id=?5 AND (until_revoked=1 OR expires_at>=?6))",
                    params![principal_id,app_id,caller.corp_id,caller.conversation_id,caller.sender_staff_id,expires_at],
                    |r|r.get(0))?;
                if !within_sender_window {
                    return Err(Error::Conflict("route exceeds the restored pilot sender window"));
                }
                new_token(&tx, &bridge_sha256, policy)?;
                let next = version
                    .checked_add(1)
                    .ok_or(Error::Conflict("binding version exhausted"))?;
                tx.execute("UPDATE conversation_segments SET deactivated_at=?4 WHERE app_id=?1 AND corp_id=?2
                    AND source_conversation=?3 AND deactivated_at IS NULL",params![app_id,caller.corp_id,caller.conversation_id,now])?;
                tx.execute("INSERT INTO conversation_segments(app_id,corp_id,source_conversation,binding_version,workspace_id,
                    project_id,display_name,kind,robot_name,recipient_name,retention_seconds,body_allowed)
                    SELECT app_id,corp_id,source_conversation,?2,?3,?4,display_name,'direct',robot_name,recipient_name,?5,1
                    FROM conversation_segments WHERE id=?1",params![old_segment,next,workspace_id,project_id,effective_retention])?;
                let segment = tx.last_insert_rowid();
                tx.execute("INSERT INTO conversation_audience(segment_id,principal_id,eligible_from,evidence_ref)
                    VALUES(?1,?2,?3,?4)",params![segment,principal_id,now,reason])?;
                tx.execute(
                    "INSERT INTO workspace_dingtalk_bridges(token_sha256,app_id,corp_id,expires_at)
                    VALUES(?1,?2,?3,?4)",
                    params![bridge_sha256, app_id, caller.corp_id, expires_at],
                )?;
                tx.execute("INSERT INTO master_dingtalk_route_windows(segment_id,app_id,corp_id,conversation_id,binding_version,
                    principal_id,sender_staff_id,token_sha256,opened_at,expires_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                    params![segment,app_id,caller.corp_id,caller.conversation_id,next,principal_id,caller.sender_staff_id,bridge_sha256,now,expires_at])?;
                tx.execute("UPDATE workspace_dingtalk_conversations SET active=1 WHERE app_id=?1 AND corp_id=?2 AND conversation_id=?3 AND active=0",
                    params![app_id,caller.corp_id,caller.conversation_id])?;
                (next, segment, true, effective_retention)
            }
            RouteOperation::Close => {
                if !active {
                    return Err(Error::Conflict("route is not open"));
                }
                let token: String = tx
                    .query_row(
                        "SELECT token_sha256 FROM master_dingtalk_route_windows
                    WHERE segment_id=?1 AND sender_staff_id=?2 AND closed_at IS NULL",
                        params![old_segment, caller.sender_staff_id],
                        |r| r.get(0),
                    )
                    .optional()?
                    .ok_or(Error::Conflict("no current managed window for this sender"))?;
                tx.execute(
                    "UPDATE master_dingtalk_route_windows SET closed_at=?2 WHERE segment_id=?1",
                    params![old_segment, now],
                )?;
                tx.execute(
                    "UPDATE workspace_dingtalk_bridges SET active=0 WHERE token_sha256=?1",
                    [token],
                )?;
                tx.execute("UPDATE workspace_dingtalk_conversations SET active=0 WHERE app_id=?1 AND corp_id=?2 AND conversation_id=?3",
                    params![app_id,caller.corp_id,caller.conversation_id])?;
                tx.execute("UPDATE conversation_segments SET deactivated_at=?2 WHERE id=?1 AND deactivated_at IS NULL",params![old_segment,now])?;
                tx.execute("UPDATE conversation_audience SET revoked_at=?2,revocation_ref=?3 WHERE segment_id=?1 AND revoked_at IS NULL",
                    params![old_segment,now,reason])?;
                let restored: Option<String> = tx.query_row(
                    "SELECT principal_id FROM master_pilot_sender_restorations WHERE app_id=?1 AND corp_id=?2
                      AND conversation_id=?3 AND sender_staff_id=?4 AND sealed_at IS NULL",
                    params![app_id,caller.corp_id,caller.conversation_id,caller.sender_staff_id],
                    |r|r.get(0)).optional()?;
                if let Some(principal)=restored {
                    super::master_pilot_sender::seal_sender(&tx,&principal,&actor.principal_id,now)?;
                }
                (version, old_segment, false, old_retention)
            }
        };
        let audit_reason = if opened {
            format!("retention_seconds={effective_retention} | {reason}")
        } else {
            reason
        };
        tx.execute("INSERT INTO workspace_authorization_audit(at,principal_id,channel,client_id,workspace_id,project_id,
            object_kind,object_id,object_version,action,outcome,reason)
            VALUES(?1,?2,'workbench',?3,?4,?5,'conversation',?6,?7,?8,'allowed',?9)",
            params![now,actor.principal_id,app_id,workspace_id,project_id,caller.conversation_id,new_version,
                if opened {"master.conversation.reopen"}else{"master.conversation.close"},audit_reason])?;
        Fence::commit(self.conversation_fence.as_ref(), tx, true)?;
        Ok(json!({"active":opened,"binding_version":new_version,"segment_id":segment,"retention_seconds":effective_retention}))
    }
}

#[cfg(test)]
mod tests {
    use sha2::{Digest, Sha256};

    use super::*;
    use crate::store::{conversation_records::MessageQuery, workbench_accounts::BrowserAuthority};

    #[test]
    fn global_retention_applies_on_reopen_and_survives_close_until_expiry() {
        let fixture = tempfile::tempdir().unwrap();
        let db_path = fixture.path().join("records.sqlite");
        let fence_path = fixture.path().join("fence.sqlite");
        let mut store = Store::open(&db_path, fixture.path().join("evidence")).unwrap();
        store.enable_conversation_recovery_fence(&db_path, &fence_path, false).unwrap();
        store.db.execute_batch(r#"
          INSERT INTO workspaces(id,organization_id,display_name) VALUES('test-room','fixture','Fixture');
          INSERT INTO workspace_principals(id,kind) VALUES('test-sender','person'),('test-admin','person');
          INSERT INTO workbench_accounts(username,principal_id,display_name,administrator,superadministrator,created_at)
             VALUES('superadmin','test-admin','Admin',1,1,10);
          INSERT INTO workspace_identities(channel,issuer,tenant,subject,principal_id)
             VALUES('dingtalk','test-app','test-corp','test-staff','test-sender');
          INSERT INTO workspace_permissions(principal_id,workspace_id,object_kind,object_id,action,granted_at)
             VALUES('test-sender','test-room','workspace','test-room','task.create',10),
                   ('test-sender','test-room','workspace','test-room','workspace.conversation.read',10);
          INSERT INTO workspace_dingtalk_conversations(app_id,corp_id,conversation_id,workspace_id,active)
             VALUES('test-app','test-corp','test-conversation','test-room',0);
          INSERT INTO conversation_segments(app_id,corp_id,source_conversation,binding_version,workspace_id,display_name,kind,robot_name,retention_seconds,body_allowed,deactivated_at)
             VALUES('test-app','test-corp','test-conversation',2,'test-room','Fixture','direct','Robot',3600,0,10);
        "#).unwrap();
        let secret = "a".repeat(64);
        let secret_digest = format!("{:x}", Sha256::digest(secret.as_bytes()));
        store.db.execute("INSERT INTO workbench_sessions(secret_sha256,username,issued_at,idle_until,expires_at)
           VALUES(?1,'superadmin',10,1000,1000)", [&secret_digest]).unwrap();
        let _browser = BrowserAuthority::begin();
        let admin = store.workbench_identity(&secret, 100).unwrap();
        let policy = HumanPolicy::new(false, "fixture".into(), None, None, None, &[]);
        let request = |version, change| {
            serde_json::from_value(json!({
                "caller":{"corp_id":"test-corp","conversation_id":"test-conversation","sender_staff_id":"test-staff"},
                "app_id":"test-app","expected_binding_version":version,"workspace_id":"test-room",
                "project_id":null,"reason":"authorized test","change":change,
            })).unwrap()
        };
        let reopen = |token: char, seconds: Option<i64>| {
            let mut operation = json!({"operation":"reopen","principal_id":"test-sender",
                "bridge_sha256":token.to_string().repeat(64),"expires_at":500});
            if let Some(seconds) = seconds {
                operation["retention_seconds"] = json!(seconds);
            }
            operation
        };
        for invalid in [0, 31_536_001] {
            assert!(matches!(store.change_master_route(&admin,&policy,request(2,reopen('b',Some(invalid))),100),
                 Err(Error::BadRequest("invalid Master test route retention"))));
        }
        let inherited = store.change_master_route(&admin,&policy,request(2,reopen('b',None)),100).unwrap();
        assert_eq!(inherited["retention_seconds"],15_552_000);
        store.change_master_route(&admin,&policy,request(3,json!({"operation":"close"})),110).unwrap();
        let duration = 15_552_000_i64;
        let opened = store.change_master_route(&admin,&policy,request(3,reopen('c',Some(duration))),120).unwrap();
        assert_eq!(opened["retention_seconds"],duration);
        assert_eq!(opened["binding_version"],4);
        let segment = opened["segment_id"].as_i64().unwrap();
        let policies = store.db.prepare("SELECT retention_seconds FROM conversation_segments ORDER BY binding_version").unwrap()
           .query_map([],|row|row.get::<_,i64>(0)).unwrap().collect::<Result<Vec<_>,_>>().unwrap();
        assert_eq!(policies, vec![3600,duration,duration]);
        let audit: String = store.db.query_row(
           "SELECT reason FROM workspace_authorization_audit WHERE action='master.conversation.reopen' AND object_version=4",
           [],|row|row.get(0)).unwrap();
        assert_eq!(audit,"retention_seconds=15552000 | authorized test");
        store.db.execute("INSERT INTO conversation_messages(id,segment_id,logical_key,direction,sender_name,
           sent_at,recorded_at,business_state,content_state) VALUES(5,?1,'retention-fixture','inbound','Sender',130,130,'accepted','available')",
           [segment]).unwrap();
        store.db.execute("INSERT INTO conversation_message_versions VALUES(5,1,'source-fixture','approved-synthetic-body',130)",[]).unwrap();
        let closed = store.change_master_route(&admin,&policy,request(4,json!({"operation":"close"})),140).unwrap();
        assert_eq!(closed["active"],false);
        assert_eq!(closed["retention_seconds"],duration);
        let query = |search| serde_json::from_value::<MessageQuery>(json!({"workspace_id":"test-room","q":search})).unwrap();
        let kept = store.conversation_messages("test-admin",query("approved-synthetic-body"),130+duration-1).unwrap();
        assert_eq!(kept["items"][0]["body"],"approved-synthetic-body");
        assert_eq!(store.conversation_messages("test-sender",query("approved-synthetic-body"),141).unwrap()["total"],0);
        store.sweep_conversation_retention(130+duration).unwrap();
        let expired = store.conversation_messages("test-admin",query("approved-synthetic-body"),130+duration).unwrap();
        assert_eq!(expired["total"],0);
        let stored: (String,Option<String>) = store.db.query_row("SELECT m.content_state,v.body
           FROM conversation_messages m JOIN conversation_message_versions v ON v.message_id=m.id WHERE m.id=5",[],
           |row|Ok((row.get(0)?,row.get(1)?))).unwrap();
        assert_eq!(stored,("purged".to_owned(),None));
        store.verify_conversation_recovery_fence().unwrap();
    }
}
