use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Error, Store, valid_text};
use crate::evidence::digest;

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct DirectoryAccount {
    key: String,
    organization_id: String,
    organization_label: String,
    staff_id: String,
    display_name: String,
    evidence_ref: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Directory {
    accounts: Vec<DirectoryAccount>,
}

fn directory() -> Result<Option<Directory>, Error> {
    let Some(path) = std::env::var_os("COORDINATOR_TRUSTED_DINGTALK_DIRECTORY_PATH") else {
        return Ok(None);
    };
    let path = std::path::PathBuf::from(path);
    if !path.is_absolute() {
        return Err(Error::Unavailable("trusted DingTalk directory unavailable"));
    }
    let bytes = std::fs::read(path).map_err(|_| Error::Unavailable("trusted DingTalk directory unavailable"))?;
    if bytes.len() > 2_000_000 {
        return Err(Error::Unavailable("trusted DingTalk directory is invalid"));
    }
    let directory: Directory = serde_json::from_slice(&bytes)
        .map_err(|_| Error::Unavailable("trusted DingTalk directory is invalid"))?;
    let mut keys = std::collections::HashSet::new();
    let mut subjects = std::collections::HashSet::new();
    if !directory.accounts.iter().all(|record| {
        identity_part(&record.key) && identity_part(&record.organization_id)
            && identity_part(&record.staff_id) && valid_text(&record.organization_label,160)
            && valid_text(&record.display_name,160) && valid_text(&record.evidence_ref,256)
            && keys.insert(record.key.as_str())
            && subjects.insert((record.organization_id.as_str(),record.staff_id.as_str()))
    }) {
        return Err(Error::Unavailable("trusted DingTalk directory is invalid"));
    }
    Ok(Some(directory))
}

fn identity_part(value: &str) -> bool {
    valid_text(value,256) && !value.chars().any(char::is_whitespace)
}

fn redact(value: &str) -> String {
    let length = value.chars().count();
    if length <= 4 { return "••••".into(); }
    format!("••••{}",value.chars().skip(length-4).collect::<String>())
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum IdentityWrite {
    AddPending { organization_label: String, display_name: String, account_hint: Option<String> },
    BindVerified { directory_key: String },
    Verify { identity_id: i64, expected_revision: i64, directory_key: String },
    Restore { identity_id: i64, expected_revision: i64 },
    Disable { identity_id: i64, expected_revision: i64 },
    Unlink { identity_id: i64, expected_revision: i64 },
    Delete { identity_id: i64, expected_revision: i64 },
}

#[derive(Serialize)]
struct History {
    revision: i64,
    status: String,
    actor_id: String,
    recorded_at: i64,
}

pub(super) struct Authentication {
    pub principal: String,
    pub identity_id: i64,
    pub revision: i64,
}

pub(super) fn authenticate(
    db: &Connection, organization: Option<&str>, kind: Option<&str>, account: Option<&str>,
) -> Result<Option<Authentication>, Error> {
    let (Some(organization), Some("staff_id"), Some(account)) = (organization,kind,account) else {
        return Ok(None);
    };
    if !identity_part(organization) || !identity_part(account) {
        return Ok(None);
    }
    Ok(db.query_row(
        "SELECT i.principal_id,i.id,i.revision FROM trusted_channel_identities i
         JOIN workspace_principals p ON p.id=i.principal_id AND p.kind='person' AND p.active=1
         JOIN workbench_accounts a ON a.principal_id=p.id AND a.active=1
         WHERE i.channel='dingtalk' AND i.organization_id=?1 AND i.account_kind='staff_id'
           AND i.account_digest=?2 AND i.status='active'",
        params![organization,digest(account.as_bytes())],
        |row|Ok(Authentication {principal:row.get(0)?,identity_id:row.get(1)?,revision:row.get(2)?}),
    ).optional()?)
}

#[cfg(test)]
mod binding_history_tests {
    use super::*;

    #[test]
    fn a_deleted_binding_restores_only_the_original_unoccupied_account() -> Result<(), Error> {
        let root=tempfile::tempdir().expect("isolated identity store");
        let mut store=Store::open(&root.path().join("test.db"),root.path().join("evidence"))?;
        store.db.execute_batch("
            INSERT INTO workspace_principals(id,kind) VALUES('holder-a','person'),('holder-b','person');
            INSERT INTO workbench_accounts(username,principal_id,display_name,created_at)
            VALUES('holder-a','holder-a','First',1),('holder-b','holder-b','Second',1);
        ")?;
        let original=DirectoryAccount{
            key:"verified".into(),organization_id:"org".into(),organization_label:"Organization".into(),
            staff_id:"staff-1".into(),display_name:"Fixture".into(),evidence_ref:"fixture verification".into(),
        };
        let bind=||IdentityWrite::BindVerified{directory_key:original.key.clone()};
        let first=store.apply_trusted_channel_change("holder-a","admin",bind(),Some(original.clone()),10)?;
        let id=first["id"].as_i64().unwrap();
        let unlink=|id,expected_revision|IdentityWrite::Unlink{identity_id:id,expected_revision};
        let delete=|expected_revision|IdentityWrite::Delete{identity_id:id,expected_revision};
        let restore=||IdentityWrite::Restore{identity_id:id,expected_revision:3};
        assert!(matches!(store.trusted_channel_change("holder-a","admin",delete(1),11),Err(Error::Conflict(_))));
        store.trusted_channel_change("holder-a","admin",unlink(id,1),12)?;
        assert!(matches!(store.trusted_channel_change("holder-b","admin",delete(2),13),Err(Error::Conflict(_))));
        let deleted=store.trusted_channel_change("holder-a","admin",delete(2),14)?;
        assert_eq!(deleted["items"][0]["status"],"deleted");
        assert!(authenticate(&store.db,Some("org"),Some("staff_id"),Some("staff-1"))?.is_none());
        assert!(serde_json::from_value::<IdentityWrite>(json!({
            "operation":"restore","identity_id":id,"expected_revision":3,"directory_key":"different"
        })).is_err());
        let second=store.apply_trusted_channel_change("holder-b","admin",bind(),Some(original.clone()),16)?;
        let second_id=second["id"].as_i64().unwrap();
        store.trusted_channel_change("holder-b","admin",IdentityWrite::Disable{
            identity_id:second_id,expected_revision:1
        },17)?;
        assert!(matches!(store.trusted_channel_change("holder-a","admin",restore(),18),Err(Error::Conflict(_))));
        store.trusted_channel_change("holder-b","admin",unlink(second_id,2),19)?;
        let restored=store.trusted_channel_change("holder-a","admin",restore(),20)?;
        assert_eq!(restored["id"],id);
        assert_eq!(restored["items"][0]["status"],"active");
        assert_eq!(restored["items"][0]["revision"],4);
        assert_eq!(authenticate(&store.db,Some("org"),Some("staff_id"),Some("staff-1"))?.unwrap().principal,"holder-a");
        let history=store.trusted_channel_history("holder-a",id)?;
        assert_eq!(history["items"][1]["status"],"deleted");
        assert_eq!(history["items"][2]["status"],"unlinked");
        Ok(())
    }
}

fn target(db: &Connection, username: &str) -> Result<String, Error> {
    db.query_row("SELECT principal_id FROM workbench_accounts WHERE username=?1", [username], |r|r.get(0))
        .optional()?.ok_or(Error::NotFound)
}

pub(super) fn unlink_account_identities(
    db: &Connection,
    principal: &str,
    actor: &str,
    now: i64,
) -> Result<(), Error> {
    db.execute(
        "INSERT INTO trusted_channel_identity_history(identity_id,revision,status,actor_id,recorded_at)
         SELECT id,revision+1,'unlinked',?2,?3 FROM trusted_channel_identities
         WHERE principal_id=?1 AND status<>'unlinked'",
        params![principal, actor, now],
    )?;
    db.execute(
        "UPDATE trusted_channel_identities SET status='unlinked',revision=revision+1
         WHERE principal_id=?1 AND status<>'unlinked'",
        [principal],
    )?;
    Ok(())
}

fn selected(key: &str) -> Result<DirectoryAccount,Error> {
    if !identity_part(key) { return Err(Error::BadRequest("invalid directory key")); }
    directory()?.and_then(|d| d.accounts.into_iter().find(|a|a.key==key))
        .ok_or(Error::NotFound)
}

// A disabled binding stops authentication but still belongs to its current owner.
fn require_unlinked_before_binding(
    db: &Connection, organization: &str, account_digest: &str, except_identity: Option<i64>,
) -> Result<(), Error> {
    let reserved: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM trusted_channel_identities
         WHERE channel='dingtalk' AND organization_id=?1 AND account_kind='staff_id'
           AND account_digest=?2 AND status IN ('active','disabled') AND id IS NOT ?3)",
        params![organization, account_digest, except_identity],
        |row| row.get(0),
    )?;
    if reserved {
        return Err(Error::Conflict("this channel account must be unlinked before rebinding"));
    }
    Ok(())
}

fn conflict(error: rusqlite::Error) -> Error {
    if matches!(error, rusqlite::Error::SqliteFailure(inner, _) if inner.extended_code == 2067) {
        Error::Conflict("this channel account already has an active binding")
    } else { error.into() }
}

impl Store {
    pub(crate) fn trusted_channel_directory(&self, organization: Option<&str>, q: &str) -> Result<Value,Error> {
        if q.chars().count()>160 || organization.is_some_and(|id| !identity_part(id)) {
            return Err(Error::BadRequest("invalid directory query"));
        }
        let Some(directory)=directory()? else {
            return Ok(json!({"available":false,"organizations":[],"accounts":[]}));
        };
        let mut organizations=std::collections::BTreeMap::new();
        for a in &directory.accounts {
            organizations.entry(&a.organization_id).or_insert(&a.organization_label);
        }
        let organizations:Vec<_>=organizations.into_iter()
            .map(|(id,label)| json!({"id":id,"label":label})).collect();
        let needle=q.to_lowercase();
        let accounts:Vec<_>=directory.accounts.iter()
            .filter(|a| organization==Some(a.organization_id.as_str()))
            .filter(|a| needle.is_empty() || a.display_name.to_lowercase().contains(&needle)
                || a.staff_id.to_lowercase()==needle)
            .take(50)
            .map(|a|json!({"directory_key":a.key,"display_name":a.display_name,"account_mask":redact(&a.staff_id)}))
            .collect();
        Ok(json!({"available":true,"organizations":organizations,"accounts":accounts}))
    }

    pub(crate) fn trusted_channel_identities(&self, username: &str) -> Result<Value,Error> {
        let principal=target(&self.db,username)?;
        let mut query=self.db.prepare(
          "SELECT i.id,CASE WHEN h.status='deleted' THEN 'deleted' ELSE i.status END,
                  i.revision,i.display_name,i.organization_label,i.account_mask,i.account_kind,
                  d.occurred_at,d.result,COALESCE(i.account_kind='staff_id'
                    AND length(i.organization_id)>0 AND length(i.account_digest)>0
                    AND length(i.directory_key)>0 AND length(i.evidence_ref)>0,0)
           FROM trusted_channel_identities i
           LEFT JOIN trusted_channel_identity_history h ON h.identity_id=i.id AND h.revision=i.revision
           LEFT JOIN trusted_channel_request_decisions d ON d.receipt_id=
                (SELECT x.receipt_id FROM trusted_channel_request_decisions x WHERE x.identity_id=i.id ORDER BY x.receipt_id DESC LIMIT 1)
           WHERE i.principal_id=?1 ORDER BY i.id")?;
        let items=query.query_map([principal],|r|Ok(json!({
            "id":r.get::<_,i64>(0)?,"channel":"dingtalk","status":r.get::<_,String>(1)?,
            "revision":r.get::<_,i64>(2)?,"display_name":r.get::<_,String>(3)?,
            "organization_label":r.get::<_,String>(4)?,"account_mask":r.get::<_,Option<String>>(5)?,
            "account_kind":r.get::<_,Option<String>>(6)?,
            "last_authenticated_at":r.get::<_,Option<i64>>(7)?,
            "last_authentication_result":r.get::<_,Option<String>>(8)?.map(|_| "authenticated"),
            "can_restore":r.get::<_,bool>(9)?
        })))?.collect::<Result<Vec<_>,_>>()?;
        Ok(json!({"items":items}))
    }

    pub(crate) fn trusted_channel_history(&self, username: &str, id: i64) -> Result<Value,Error> {
        let principal=target(&self.db,username)?;
        self.db.query_row("SELECT id FROM trusted_channel_identities WHERE id=?1 AND principal_id=?2",
            params![id,principal],|row|row.get::<_,i64>(0)).optional()?.ok_or(Error::NotFound)?;
        let mut query=self.db.prepare("SELECT revision,status,actor_id,recorded_at FROM trusted_channel_identity_history
            WHERE identity_id=?1 ORDER BY revision DESC")?;
        let history=query.query_map([id],|r|Ok(History { revision:r.get(0)?,status:r.get(1)?,actor_id:r.get(2)?,recorded_at:r.get(3)? }))?
            .collect::<Result<Vec<_>,_>>()?;
        Ok(json!({"items":history}))
    }

    pub(crate) fn trusted_channel_change(&mut self, username: &str, actor: &str, input: IdentityWrite, now: i64) -> Result<Value,Error> {
        let record=match &input {
            IdentityWrite::BindVerified {directory_key} | IdentityWrite::Verify {directory_key,..} => Some(selected(directory_key)?),
            _=>None,
        };
        self.apply_trusted_channel_change(username, actor, input, record, now)
    }

    fn apply_trusted_channel_change(&mut self, username: &str, actor: &str, input: IdentityWrite,
        record: Option<DirectoryAccount>, now: i64) -> Result<Value,Error> {
        let deleting=matches!(&input, IdentityWrite::Delete{..});
        let tx=self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let principal: String = tx.query_row(
            "SELECT principal_id FROM workbench_accounts WHERE username=?1 AND deleted_at IS NULL",
            [username],
            |row| row.get(0),
        ).optional()?.ok_or(Error::NotFound)?;
        let id=match input {
            IdentityWrite::AddPending {organization_label,display_name,account_hint} => {
                if !valid_text(&organization_label,160) || !valid_text(&display_name,160)
                    || account_hint.as_deref().is_some_and(|s| !valid_text(s,256)) {
                    return Err(Error::BadRequest("invalid pending channel identity"));
                }
                tx.execute("INSERT INTO trusted_channel_identities(principal_id,channel,status,revision,created_at,
                    organization_label,display_name,account_mask) VALUES(?1,'dingtalk','pending',1,?2,?3,?4,?5)",
                    params![principal,now,organization_label,display_name,account_hint.as_deref().map(redact)])?;
                tx.last_insert_rowid()
            }
            IdentityWrite::BindVerified {..} => {
                let a=record.ok_or(Error::NotFound)?;
                let account_digest=digest(a.staff_id.as_bytes());
                require_unlinked_before_binding(&tx,&a.organization_id,&account_digest,None)?;
                tx.execute("INSERT INTO trusted_channel_identities(principal_id,channel,status,revision,created_at,
                    organization_label,display_name,organization_id,account_kind,account_digest,account_mask,directory_key,evidence_ref)
                    VALUES(?1,'dingtalk','active',1,?2,?3,?4,?5,'staff_id',?6,?7,?8,?9)",
                    params![principal,now,a.organization_label,a.display_name,a.organization_id,account_digest,
                    redact(&a.staff_id),a.key,a.evidence_ref]).map_err(conflict)?;
                tx.last_insert_rowid()
            }
            IdentityWrite::Verify {identity_id,expected_revision,..} => {
                let a=record.ok_or(Error::NotFound)?;
                let account_digest=digest(a.staff_id.as_bytes());
                require_unlinked_before_binding(&tx,&a.organization_id,&account_digest,Some(identity_id))?;
                let changed=tx.execute("UPDATE trusted_channel_identities SET status='active',revision=revision+1,
                    organization_label=?4,display_name=?5,organization_id=?6,account_kind='staff_id',account_digest=?7,
                    account_mask=?8,directory_key=?9,evidence_ref=?10
                    WHERE id=?1 AND principal_id=?2 AND revision=?3 AND
                    (status='pending' OR (status='disabled' AND organization_id=?6
                      AND account_kind='staff_id' AND account_digest=?7))",
                    params![identity_id,principal,expected_revision,a.organization_label,a.display_name,a.organization_id,
                    account_digest,redact(&a.staff_id),a.key,a.evidence_ref]).map_err(conflict)?;
                if changed!=1 { return Err(Error::Conflict("channel identity changed or cannot be verified")); }
                identity_id
            }
            IdentityWrite::Restore {identity_id,expected_revision} => {
                let (organization,account_digest):(String,String)=tx.query_row(
                    "SELECT organization_id,account_digest FROM trusted_channel_identities
                     WHERE id=?1 AND principal_id=?2 AND revision=?3 AND status='unlinked'
                       AND account_kind='staff_id' AND length(organization_id)>0 AND length(account_digest)>0
                       AND length(directory_key)>0 AND length(evidence_ref)>0",
                    params![identity_id,principal,expected_revision],
                    |row| Ok((row.get(0)?,row.get(1)?)),
                ).optional()?.ok_or(Error::Conflict("channel identity changed or was never verified"))?;
                require_unlinked_before_binding(&tx,&organization,&account_digest,Some(identity_id))?;
                tx.execute("UPDATE trusted_channel_identities SET status='active',revision=revision+1 WHERE id=?1",
                    [identity_id]).map_err(conflict)?;
                identity_id
            }
            IdentityWrite::Delete {identity_id,expected_revision} => {
                // Keep the inactive identity and its references. The current audit revision marks it as deleted.
                let changed=tx.execute(
                    "UPDATE trusted_channel_identities SET revision=revision+1
                    WHERE id=?1 AND principal_id=?2 AND revision=?3 AND status='unlinked'
                    AND NOT EXISTS(SELECT 1 FROM trusted_channel_identity_history h
                        WHERE h.identity_id=?1 AND h.revision=?3 AND h.status='deleted')",
                    params![identity_id,principal,expected_revision],
                )?;
                if changed!=1 { return Err(Error::Conflict("only unlinked channel identities can be deleted")); }
                identity_id
            }
            IdentityWrite::Disable {identity_id,expected_revision} | IdentityWrite::Unlink {identity_id,expected_revision} => {
                let state=if matches!(input, IdentityWrite::Disable {..}) {"disabled"} else {"unlinked"};
                let changed=tx.execute("UPDATE trusted_channel_identities SET status=?4,revision=revision+1
                    WHERE id=?1 AND principal_id=?2 AND revision=?3
                    AND ((?4='disabled' AND status='active') OR (?4='unlinked' AND status<>'unlinked'))",
                    params![identity_id,principal,expected_revision,state])?;
                if changed!=1 { return Err(Error::Conflict("channel identity changed or cannot be disabled")); }
                identity_id
            }
        };
        tx.execute("INSERT INTO trusted_channel_identity_history
            SELECT id,revision,CASE WHEN ?4 THEN 'deleted' ELSE status END,?2,?3
            FROM trusted_channel_identities WHERE id=?1",params![id,actor,now,deleting])?;
        tx.commit()?;
        Ok(json!({"id":id,"items":self.trusted_channel_identities(username)?["items"]}))
    }
}


// The intake must still belong to the originally authenticated account revision and active workspace.
pub(super) fn intake_authorized(db: &Connection, key: &str, now: i64) -> Result<bool,Error> {
    let identity: Option<(String,String)> = db.query_row(
        "SELECT i.principal_id,i.workspace_id FROM master_intakes i
         JOIN trusted_channel_intake_authority t ON t.intake_key=i.intake_key
         JOIN trusted_channel_request_decisions d ON d.receipt_id=t.receipt_id AND d.result='accepted'
         JOIN trusted_channel_identities b ON b.id=d.identity_id AND b.revision=d.identity_revision
             AND b.principal_id=i.principal_id AND b.status='active'
         JOIN workspace_principals p ON p.id=b.principal_id AND p.active=1 AND p.kind='person'
         JOIN workbench_accounts a ON a.principal_id=p.id AND a.active=1
         JOIN dingtalk_integration_receipts r ON r.id=t.receipt_id
         JOIN dingtalk_integration_owners owner ON owner.robot_id=r.robot_id AND owner.generation=r.generation
             AND owner.workspace_id=i.workspace_id AND owner.state IN ('connected','recovering','starting','error')
         JOIN conversation_segments s ON s.id=r.segment_id AND s.deactivated_at IS NULL
         JOIN master_conversation_inbound inbound ON inbound.intake_key=i.intake_key AND inbound.item_ordinal=0
         JOIN conversation_messages m ON m.id=inbound.message_id AND m.content_state='available'
         WHERE i.intake_key=?1 AND i.project_id IS NULL AND ?2<m.recorded_at+s.retention_seconds",
        params![key,now],|r|Ok((r.get(0)?,r.get(1)?)),
    ).optional()?;
    let Some((principal,workspace))=identity else {return Ok(false);};
    match super::workspace_auth::require_workspace_permission(
        db,&principal,"task.create",&workspace,None,"workspace",&workspace,
    ) {
        Ok(())=>Ok(true),
        Err(Error::Forbidden(_) | Error::NotFound)=>Ok(false),
        Err(error)=>Err(error),
    }
}
// Read-only history can predate receiver restarts. Never authorizes delivery.
pub(super) fn history_visible(db:&Connection,key:&str,now:i64)->Result<bool,Error>{
    intake_access(db,key,now,true)
}
fn intake_access(db:&Connection,key:&str,now:i64,history:bool)->Result<bool,Error>{
    let identity: Option<(String,String)> = db.query_row(
        "SELECT i.principal_id,i.workspace_id FROM master_intakes i
         JOIN trusted_channel_intake_authority t ON t.intake_key=i.intake_key
         JOIN trusted_channel_request_decisions d ON d.receipt_id=t.receipt_id AND d.result='accepted'
         JOIN trusted_channel_identities b ON b.id=d.identity_id AND b.revision=d.identity_revision
             AND b.principal_id=i.principal_id AND b.status='active'
         JOIN workspace_principals p ON p.id=b.principal_id AND p.active=1 AND p.kind='person'
         JOIN workbench_accounts a ON a.principal_id=p.id AND a.active=1
         JOIN dingtalk_integration_receipts r ON r.id=t.receipt_id
         JOIN dingtalk_integration_owners owner ON owner.robot_id=r.robot_id AND (owner.generation=r.generation OR (?3 AND owner.generation>r.generation))
             AND owner.workspace_id=i.workspace_id AND owner.state IN ('connected','recovering','starting','error')
         JOIN conversation_segments s ON s.id=r.segment_id AND (s.deactivated_at IS NULL OR
           (?3 AND owner.state='connected' AND owner.workspace_managed=1 AND owner.generation>r.generation AND s.body_allowed=1
            AND s.workspace_id=i.workspace_id AND EXISTS(SELECT 1 FROM dingtalk_managed_segments z
               WHERE z.segment_id=s.id AND z.robot_id=r.robot_id AND z.generation=r.generation)
            AND NOT EXISTS(SELECT 1 FROM conversation_segments n WHERE n.app_id=s.app_id AND n.corp_id=s.corp_id
               AND n.source_conversation=s.source_conversation AND n.id>s.id AND (n.workspace_id<>s.workspace_id OR n.body_allowed=0))))
         JOIN master_conversation_inbound inbound ON inbound.intake_key=i.intake_key AND inbound.item_ordinal=0
         JOIN conversation_messages m ON m.id=inbound.message_id AND m.content_state='available'
         WHERE i.intake_key=?1 AND i.project_id IS NULL AND ?2<m.recorded_at+s.retention_seconds",
        params![key,now,history],|r|Ok((r.get(0)?,r.get(1)?)),
    ).optional()?;
    let Some((principal,workspace))=identity else {return Ok(false);};
    match super::workspace_auth::require_workspace_permission(
        db,&principal,"task.create",&workspace,None,"workspace",&workspace,
    ) {
        Ok(())=>Ok(true),
        Err(Error::Forbidden(_) | Error::NotFound)=>Ok(false),
        Err(error)=>Err(error),
    }
}
