//! Persisted ownership and receipt transactions for workspace-managed Stream.

#[path = "dingtalk_managed_inbox.rs"]
mod workspace_inbox;
pub(crate) use workspace_inbox::{GenericReply,CaseReply,Completion,AssistNotify};

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

use super::{Error, dingtalk_credentials as credentials};

#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Cursor {
    pub robot: i64,
    pub generation: i64,
    pub epoch: i64,
}

pub(super) struct VerifiedRobot<'a> {
    pub application: &'a str,
    pub corp: &'a str,
    pub code: &'a str,
}

#[cfg(test)]
fn save(
    db: &mut Connection,
    workspace: &str,
    expected_revision: i64,
    display_name: &str,
    identity: &VerifiedRobot<'_>,
    credential_ref: &str,
) -> Result<i64, Error> {
    save_with(
        db,
        workspace,
        expected_revision,
        display_name,
        identity,
        credential_ref,
        |_, _| Ok(()),
    )
}

fn save_with(
    db: &mut Connection,
    workspace: &str,
    expected_revision: i64,
    display_name: &str,
    identity: &VerifiedRobot<'_>,
    credential_ref: &str,
    audit: impl FnOnce(&Transaction<'_>, i64) -> Result<(), Error>,
) -> Result<i64, Error> {
    if [
        display_name,
        identity.application,
        identity.corp,
        identity.code,
        credential_ref,
    ]
    .iter()
    .any(|value| value.trim().is_empty() || value.len() > 256)
    {
        return Err(Error::BadRequest(
            "invalid verified integration configuration",
        ));
    }
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute(
        "INSERT INTO dingtalk_integration_robots(application_key,corp_id,robot_code)
         VALUES(?1,?2,?3) ON CONFLICT DO NOTHING",
        params![identity.application, identity.corp, identity.code],
    )?;
    let robot: i64 = tx
        .query_row(
            "SELECT id FROM dingtalk_integration_robots
         WHERE application_key=?1 AND corp_id=?2 AND robot_code=?3",
            params![identity.application, identity.corp, identity.code],
            |row| row.get(0),
        )
        .optional()?
        .ok_or(Error::Conflict("verified robot identity differs"))?;
    let changed = tx.execute(
        "INSERT INTO dingtalk_integration_configs(workspace_id,robot_id,display_name,credential_ref)
         SELECT ?1,?2,?3,?4 WHERE ?5=0 OR EXISTS(
             SELECT 1 FROM dingtalk_integration_configs WHERE workspace_id=?1)
         ON CONFLICT(workspace_id) DO UPDATE SET robot_id=excluded.robot_id,
          display_name=excluded.display_name,credential_ref=excluded.credential_ref,revision=revision+1
         WHERE revision=?5 AND
          ((robot_id=?2 AND credential_ref=?4) OR NOT EXISTS(
             SELECT 1 FROM dingtalk_integration_owners WHERE workspace_id=?1))",
        params![workspace, robot, display_name, credential_ref, expected_revision],
    )?;
    if changed != 1 {
        return Err(Error::Conflict(
            "configuration changed or integration holds ownership",
        ));
    }
    audit(&tx, expected_revision + 1)?;
    tx.commit()?;
    Ok(expected_revision + 1)
}

#[cfg(test)]
fn enable(
    db: &mut Connection,
    workspace: &str,
    revision: i64,
    now_ms: i64,
) -> Result<Cursor, Error> {
    enable_with(db, workspace, revision, now_ms, |_| Ok(()), |_| Ok(()))
}

fn enable_with(
    db: &mut Connection,
    workspace: &str,
    revision: i64,
    now_ms: i64,
    bind: impl FnOnce(&Transaction<'_>) -> Result<(), Error>,
    prepare: impl FnOnce(&Transaction<'_>) -> Result<(), Error>,
) -> Result<Cursor, Error> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    bind(&tx)?;
    let robot: i64 = tx
        .query_row(
            "SELECT c.robot_id FROM dingtalk_integration_configs c
         JOIN workspaces w ON w.id=c.workspace_id AND w.status='active'
         WHERE c.workspace_id=?1 AND c.revision=?2",
            params![workspace, revision],
            |row| row.get(0),
        )
        .optional()?
        .ok_or(Error::Conflict(
            "integration configuration is unavailable or changed",
        ))?;
    let occupied: bool = tx.query_row(
        "SELECT EXISTS(
           SELECT 1 FROM dingtalk_integration_owners o
           JOIN dingtalk_integration_robots held ON held.id=o.robot_id
           JOIN dingtalk_integration_robots requested ON requested.id=?1
           WHERE lower(held.application_key)=lower(requested.application_key)
         )",
        [robot],
        |row| row.get(0),
    )?;
    if occupied {
        return Err(Error::Conflict("integration ownership is occupied"));
    }
    let generation: i64 = tx.query_row(
        "UPDATE dingtalk_integration_robots SET generation=generation+1
         WHERE id=?1 RETURNING generation",
        [robot],
        |row| row.get(0),
    )?;
    let changed = tx.execute(
        "INSERT INTO dingtalk_integration_owners
         (robot_id,workspace_id,generation,epoch,effective_at_ms,state)
         VALUES(?1,?2,?3,1,?4,'starting') ON CONFLICT DO NOTHING",
        params![robot, workspace, generation, now_ms],
    )?;
    if changed != 1 {
        return Err(Error::Conflict("integration ownership is occupied"));
    }
    prepare(&tx)?;
    tx.commit()?;
    Ok(Cursor {
        robot,
        generation,
        epoch: 1,
    })
}

fn require_current(changed: usize) -> Result<(), Error> {
    if changed == 1 {
        Ok(())
    } else {
        Err(Error::Conflict("integration connection changed"))
    }
}

pub(super) fn observe(
    db: &Connection,
    cursor: Cursor,
    connected: bool,
    now_ms: i64,
) -> Result<(), Error> {
    let tx = db.unchecked_transaction()?;
    require_current(tx.execute(
        "UPDATE dingtalk_integration_owners SET state=?4,observed_at_ms=?5
         WHERE robot_id=?1 AND generation=?2 AND epoch=?3 AND state IN ('starting','connected','error')
           AND (observed_at_ms IS NULL OR observed_at_ms<?5)",
        params![cursor.robot,cursor.generation,cursor.epoch,if connected { "connected" } else { "error" },now_ms],
    )?)?;
    require_current(tx.execute(
        "UPDATE dingtalk_integration_configs
         SET last_observed_at_ms=?2,last_connected_at_ms=CASE WHEN ?3 THEN ?2 ELSE last_connected_at_ms END
         WHERE robot_id=?1 AND workspace_id=(SELECT workspace_id FROM dingtalk_integration_owners WHERE robot_id=?1)",
        params![cursor.robot,now_ms,connected],
    )?)?;
    tx.commit()?;
    Ok(())
}

/// Called by the supervisor after verifying that the superseded consumer is fenced.
pub(super) fn restart_fenced(db: &Connection, cursor: Cursor) -> Result<Cursor, Error> {
    let epoch = db.query_row(
        "UPDATE dingtalk_integration_owners SET epoch=epoch+1,state='starting',observed_at_ms=NULL,receiver_token_hash=NULL
         WHERE robot_id=?1 AND generation=?2 AND epoch=?3 AND state<>'stopping'
         RETURNING epoch",
        params![cursor.robot,cursor.generation,cursor.epoch], |row| row.get(0),
    ).optional()?.ok_or(Error::Conflict("integration connection changed"))?;
    Ok(Cursor { epoch, ..cursor })
}

pub(super) fn begin_stop(db: &Connection, workspace: &str, cursor: Cursor) -> Result<(), Error> {
    require_current(db.execute(
        "UPDATE dingtalk_integration_owners SET state='stopping'
         WHERE robot_id=?1 AND generation=?2 AND epoch=?3 AND workspace_id=?4",
        params![cursor.robot, cursor.generation, cursor.epoch, workspace],
    )?)
}

/// Called only after the supervisor verifies consumer exit or both ingress and reconnect fencing.
pub(super) fn release_fenced(db: &Connection, cursor: Cursor) -> Result<(), Error> {
    require_current(db.execute(
        "DELETE FROM dingtalk_integration_owners
         WHERE robot_id=?1 AND generation=?2 AND epoch=?3 AND state='stopping'",
        params![cursor.robot, cursor.generation, cursor.epoch],
    )?)
}

pub(super) struct VerifiedMessage<'a> {
    pub conversation: &'a str,
    pub native_id: &'a str,
    pub fingerprint: &'a str,
    pub segment: i64,
    pub occurred_at_ms: Option<i64>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Receipt {
    Captured,
    Replayed,
    Conflict,
    Unattributed,
}

pub(super) enum Disposition {
    Ordinary,
    Master,
}

impl Disposition {
    fn as_str(&self) -> &'static str {
        match self {
            Self::Ordinary => "ordinary",
            Self::Master => "master",
        }
    }
}

/// The transport authenticates the caller and current source segment before calling.
/// Routing writes use the same transaction. A success ACK can only follow this return.
#[cfg(test)]
fn receive(
    db: &mut Connection,
    cursor: Cursor,
    message: &VerifiedMessage<'_>,
    now_ms: i64,
    route: impl FnOnce(&Transaction<'_>, &str) -> Result<Disposition, Error>,
) -> Result<Receipt, Error> {
    receive_with_fence(db, None, cursor, message, now_ms, |_| Ok(()), route)
}

fn receive_with_fence(
    db: &mut Connection,
    fence: Option<&super::conversation_recovery_fence::Fence>,
    cursor: Cursor,
    message: &VerifiedMessage<'_>,
    now_ms: i64,
    guard: impl FnOnce(&Transaction<'_>) -> Result<(), Error>,
    route: impl FnOnce(&Transaction<'_>, &str) -> Result<Disposition, Error>,
) -> Result<Receipt, Error> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let (workspace, since, application, corp): (String, i64, String, String) = tx
        .query_row(
            "SELECT o.workspace_id,o.effective_at_ms,r.application_key,r.corp_id FROM dingtalk_integration_owners o
         JOIN dingtalk_integration_robots r ON r.id=o.robot_id
          JOIN workspaces w ON w.id=o.workspace_id AND w.status='active'
         JOIN conversation_segments s ON s.id=?4 AND s.workspace_id=o.workspace_id
           AND s.app_id=r.application_key AND s.corp_id=r.corp_id AND s.source_conversation=?5
           AND s.deactivated_at IS NULL
         WHERE o.robot_id=?1 AND o.generation=?2 AND o.epoch=?3 AND o.state='connected'",
            params![
                cursor.robot,
                cursor.generation,
                cursor.epoch,
                message.segment,
                message.conversation
            ],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()?
        .ok_or(Error::Conflict("integration connection or source changed"))?;
    guard(&tx)?;
    let prior: Option<(i64, String)> = tx
        .query_row(
            "SELECT id,fingerprint FROM dingtalk_integration_receipts
         WHERE robot_id=?1 AND conversation_id=?2 AND source_message_id=?3",
            params![cursor.robot, message.conversation, message.native_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    if let Some((id, fingerprint)) = prior {
        if fingerprint == message.fingerprint {
            tx.commit()?;
            return Ok(Receipt::Replayed);
        }
        tx.execute(
            "UPDATE dingtalk_integration_receipts SET conflicted_at_ms=coalesce(conflicted_at_ms,?2)
             WHERE id=?1",
            params![id,now_ms],
        )?;
        tx.commit()?;
        return Ok(Receipt::Conflict);
    }
    let legacy_intake_key = crate::store::master_intake::legacy_intake_key(
        &application,
        &corp,
        message.conversation,
        message.native_id,
    )?;
    let legacy_conversation_key = crate::store::conversation_records::legacy_message_key(
        &application,
        &corp,
        message.conversation,
        message.native_id,
    )?;
    let historical: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM master_intakes WHERE intake_key=?1)
             OR EXISTS(SELECT 1 FROM conversation_messages WHERE logical_key=?2)",
        params![legacy_intake_key, legacy_conversation_key],
        |row| row.get(0),
    )?;
    if historical {
        // Historic fingerprints use different semantics. Acknowledge the key only.
        return Ok(Receipt::Replayed);
    }
    let Some(occurred_at) = message
        .occurred_at_ms
        .filter(|at| *at >= since && *at <= now_ms)
    else {
        return Ok(Receipt::Unattributed);
    };
    let disposition = route(&tx, &workspace)?;
    tx.execute(
        "INSERT INTO dingtalk_integration_receipts(robot_id,conversation_id,source_message_id,
         fingerprint,workspace_id,segment_id,generation,epoch,occurred_at_ms,received_at_ms,disposition)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
        params![cursor.robot,message.conversation,message.native_id,message.fingerprint,workspace,
            message.segment,cursor.generation,cursor.epoch,occurred_at,now_ms,disposition.as_str()],
    )?;
    super::conversation_recovery_fence::Fence::commit(fence, tx, false)?;
    Ok(Receipt::Captured)
}

impl super::Store {
    pub(crate) fn dingtalk_integration_status(
        &self,
        actor: &str,
        workspace: &str,
    ) -> Result<serde_json::Value, Error> {
        super::workspace_auth::require_workspace_permission(
            &self.db,
            actor,
            "workspace.manage",
            workspace,
            None,
            "workspace",
            workspace,
        )?;
        self.dingtalk_integration_status_inner(workspace)
    }

    pub(crate) fn ops_dingtalk_integration_status(
        &self,
        workspace: &str,
    ) -> Result<serde_json::Value, Error> {
        let exists: bool = self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM workspaces WHERE id=?1)",
            [workspace],
            |r| r.get(0),
        )?;
        if !exists {
            return Err(Error::NotFound);
        }
        self.dingtalk_integration_status_inner(workspace)
    }

    fn dingtalk_integration_status_inner(
        &self,
        workspace: &str,
    ) -> Result<serde_json::Value, Error> {
        let permitted = binding_profile().ok().filter(|(profile, formal)| {
            profile
                .workspaces
                .iter()
                .any(|allowed| allowed == workspace)
                && (!formal || assert_bound_sender(&self.db, profile).is_ok())
        });
        let mode = match permitted.as_ref().map(|(_, formal)| *formal) {
            Some(true) => "managed_stream",
            Some(false) => "synthetic_fixture",
            None => "read_only",
        };
        let credential_host_ready = permitted.is_some()
            && super::managed_credentials::Vault::available_for_input()
            && (mode != "managed_stream" || crate::dingtalk_host::available());
        let application_identity_mode = match mode {
            "managed_stream" => "verified_binding",
            "synthetic_fixture" => "trusted_binding",
            _ => "unavailable",
        };
        let stop_only = permitted.is_none();
        let preflight_window = permitted.as_ref().is_some_and(|(profile, formal)| {
            !formal || current_time_ms().is_ok_and(|now| profile.approved_until_ms.is_none_or(|end| now < end))
        });
        let available_window = permitted.as_ref().is_some_and(|(profile, _)| {
            !window_already_used(&self.db, profile, workspace).unwrap_or(true)
        });
        let formal_active = mode != "managed_stream"
            || permitted.as_ref().is_some_and(|(profile, _)| {
                current_time_ms().is_ok_and(|now| profile.approved_until_ms.is_none_or(|end| now < end))
                    && crate::dingtalk_host::stream_available()
            });
        let status = self
            .db
            .query_row(
                "SELECT c.display_name,c.revision,c.credential_ref IS NOT NULL,o.state,
                    o.generation,o.epoch,c.last_observed_at_ms,c.last_connected_at_ms,
                    (SELECT max(r.received_at_ms) FROM dingtalk_integration_receipts r
                     WHERE r.workspace_id=c.workspace_id AND r.robot_id=c.robot_id
                       AND r.disposition IN ('ordinary','master'))
             FROM dingtalk_integration_configs c LEFT JOIN dingtalk_integration_owners o
               ON o.workspace_id=c.workspace_id AND o.robot_id=c.robot_id
             WHERE c.workspace_id=?1",
                [workspace],
                |row| {
                    let state: Option<String> = row.get(3)?;
                    Ok(serde_json::json!({
                        "workspace_id": workspace, "display_name": row.get::<_, String>(0)?,
                        "revision": row.get::<_, i64>(1)?, "identity_status": "verified",
                        "secret_configured": row.get::<_, bool>(2)?,
                        "enabled": state.as_deref().is_some_and(|value| value != "stopping"),
                        "connection_status": state.as_deref().unwrap_or("closed"),
                        "binding_generation": row.get::<_, Option<i64>>(4)?,
                        "connection_epoch": row.get::<_, Option<i64>>(5)?,
                        "last_observed_at_ms": row.get::<_, Option<i64>>(6)?,
                        "last_connected_at_ms": row.get::<_, Option<i64>>(7)?,
                    "last_message_at_ms": row.get::<_, Option<i64>>(8)?, "capability_mode": mode,
                        "credential_input_enabled": credential_host_ready && formal_active && state.is_none(),
                        "application_identity_mode": application_identity_mode,
                        "application_input_enabled": mode == "managed_stream" && credential_host_ready && formal_active,
                        "stop_only": stop_only && state.as_deref().is_some_and(|s| s != "stopping"), "stream_enable_available": !stop_only && formal_active && (mode != "managed_stream" || available_window),
                        "disable_available": state.as_deref().is_some_and(|s| s != "stopping"),
                        "preflight_available": !stop_only && preflight_window && (mode == "synthetic_fixture" || credential_host_ready && row.get::<_, bool>(2)?) && state.as_deref() != Some("stopping")
                    }))
                },
            )
            .optional()?;
        let mut status = status.unwrap_or_else(|| {
            serde_json::json!({
                "workspace_id": workspace, "display_name": null, "revision": 0,
                "identity_status": "unconfigured", "secret_configured": false,
                "enabled": false, "connection_status": "closed", "binding_generation": null,
                "connection_epoch": null, "last_observed_at_ms": null, "last_connected_at_ms": null,
           "last_message_at_ms": null, "capability_mode": mode,
                "credential_input_enabled": credential_host_ready && formal_active, "application_identity_mode": application_identity_mode,
                        "application_input_enabled": mode == "managed_stream" && credential_host_ready && formal_active,
                        "stop_only": false, "stream_enable_available": !stop_only && formal_active && (mode != "managed_stream" || available_window),
                        "disable_available": false, "preflight_available": mode == "synthetic_fixture"
            })
        });
        if !credentials::in_fixture_mode() {
            let configured = credentials::load(&self.db, workspace)?;
            let can_set_secret = super::managed_credentials::Vault::available_for_input()
                && crate::dingtalk_host::available();
            let vault_ready = super::managed_credentials::Vault::configured(&self.db)?.is_some_and(|vault| {
                configured.as_ref().is_some_and(|config|vault.load(&config.reference).is_ok())
            });
            status["credential_storage_unavailable"]=serde_json::json!(configured.is_some() && !vault_ready);
            let occupied = status["binding_generation"].is_i64();
            let held_elsewhere = match configured.as_ref() {
                Some(config) if !occupied => holds_managed_application(&self.db, &config.client_id)?,
                _ => false,
            };
            let latest_check = match configured.as_ref() {
                Some(config) => credentials::latest_check(&self.db, workspace, config.revision)?,
                None => None,
            };
            status["credential_check_status"] =
                serde_json::json!(latest_check.as_ref().map(|(result, _)| result));
            status["last_credential_check_at_ms"] =
                serde_json::json!(latest_check.map(|(_, at)| at * 1_000));
            let reason = if configured.is_none() {
                "configuration_missing"
            } else if occupied {
                "connection_occupied"
            } else if held_elsewhere {
                "robot_ownership_occupied"
            } else if configured.as_ref().is_some_and(|config| config.verified_at.is_none()) {
                "application_identity_unverified"
            } else if configured.as_ref().map(|config| legacy_application_present(
                &self.db, &config.client_id, current_time_ms()? / 1000,
            )).transpose()?.unwrap_or(false) {
                "legacy_consumer_active"
            } else if !crate::dingtalk_host::stream_available() || !vault_ready {
                "stream_host_unavailable"
            } else {
                "available"
            };
            status["capability_mode"] = serde_json::json!(if configured.is_some() || can_set_secret {
                "managed_stream"
            } else {
                "read_only"
            });
            status["configuration_available"] =
                serde_json::json!(configured.is_some() || can_set_secret);
            status["credential_reveal_available"] =
                serde_json::json!(configured.is_some() && vault_ready);
            status["client_id_masked"] = serde_json::json!(
                configured
                    .as_ref()
                    .map(|config| credentials::mask(&config.client_id))
            );
            status["credential_input_enabled"] = serde_json::json!(can_set_secret && !occupied);
            status["application_input_enabled"] = serde_json::json!(can_set_secret && !occupied);
            status["preflight_available"] =
                serde_json::json!(can_set_secret && vault_ready);
            status["stop_only"] = serde_json::json!(false);
            status["stream_enable_available"] = serde_json::json!(reason == "available");
            status["stream_unavailable_reason"] = serde_json::json!(if reason == "available" {
                None
            } else {
                Some(reason)
            });
            status["application_identity_mode"] = serde_json::json!(if configured
                .as_ref()
                .is_some_and(|c| c.verified_at.is_some())
            {
                "verified_configuration"
            } else {
                "unavailable"
            });
            status["identity_status"] = serde_json::json!(if configured
                .as_ref()
                .is_some_and(|c| c.verified_at.is_some())
            {
                "verified"
            } else if configured.is_some() {
                "unverified"
            } else {
                "unconfigured"
            });
            status["revision"] = serde_json::json!(configured.as_ref().map_or(0, |c| c.revision));
            status["secret_configured"] = serde_json::json!(vault_ready);
            status["display_name"] =
                serde_json::json!(configured.as_ref().map(|c| &c.display_name));
        }
        Ok(status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ownership_and_receipts_preserve_original_binding() -> Result<(), Error> {
        let root = tempfile::tempdir().expect("temporary integration database");
        let mut store =
            super::super::Store::open(&root.path().join("test.db"), root.path().join("evidence"))?;
        let db = &mut store.db;
        assert!(
            db.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))? >= 104
        );
        db.execute_batch(
            "INSERT INTO workspaces(id,organization_id) VALUES('a','org'),('b','org');
             INSERT INTO conversation_segments
                (id,app_id,corp_id,source_conversation,binding_version,workspace_id,display_name,kind,
                robot_name,retention_seconds,body_allowed,deactivated_at)
             VALUES (1,'app','corp','conversation',1,'a','A','direct','robot',3600,1,NULL),
                    (2,'app','corp','conversation',2,'b','B','direct','robot',3600,1,0);
             CREATE TABLE routed(space TEXT NOT NULL);",
        )?;
        let identity = VerifiedRobot {
            application: "app",
            corp: "corp",
            code: "robot",
        };
        save(db, "a", 0, "A", &identity, "sealed-one")?;
        save(db, "b", 0, "B", &identity, "sealed-two")?;
        let original = enable(db, "a", 1, 1000)?;
        assert!(enable(db, "b", 1, 1001).is_err());
        assert!(save(db, "a", 1, "A", &identity, "changed").is_err());
        assert_eq!(save(db, "a", 1, "Renamed A", &identity, "sealed-one")?, 2);
        observe(db, original, false, 1002)?;
        assert!(enable(db, "b", 1, 1003).is_err());

        let a = restart_fenced(db, original)?;
        assert!(observe(db, original, true, 1004).is_err());
        observe(db, a, true, 1004)?;
        let mut msg = VerifiedMessage {
            conversation: "conversation",
            native_id: "first",
            fingerprint: "digest",
            segment: 1,
            occurred_at_ms: Some(1005),
        };
        assert!(
            receive(db, a, &msg, 1005, |tx, workspace| {
                tx.execute("INSERT INTO routed VALUES(?1)", [workspace])?;
                Err(Error::Conflict("synthetic downstream rollback"))
            })
            .is_err()
        );
        let route = |tx: &Transaction<'_>, workspace: &str| {
            tx.execute("INSERT INTO routed VALUES(?1)", [workspace])?;
            Ok(Disposition::Ordinary)
        };
        assert_eq!(receive(db, a, &msg, 1006, route)?, Receipt::Captured);
        assert_eq!(receive(db, a, &msg, 1007, route)?, Receipt::Replayed);
        assert!(begin_stop(db, "b", a).is_err());
        begin_stop(db, "a", a)?;
        assert!(receive(db, a, &msg, 1008, route).is_err());
        assert!(enable(db, "b", 1, 1008).is_err());
        release_fenced(db, a)?;
        assert_eq!(save(db, "a", 2, "A", &identity, "sealed-three")?, 3);

        db.execute_batch(
            "UPDATE conversation_segments SET deactivated_at=1 WHERE id=1;
             UPDATE conversation_segments SET deactivated_at=NULL WHERE id=2;",
        )?;
        let b = enable(db, "b", 1, 1010)?;
        assert!(b.generation > a.generation);
        observe(db, b, true, 1010)?;
        msg.segment = 2;
        assert_eq!(receive(db, b, &msg, 1011, route)?, Receipt::Replayed);
        msg.fingerprint = "different";
        assert_eq!(receive(db, b, &msg, 1011, route)?, Receipt::Conflict);
        msg.native_id = "late";
        assert_eq!(receive(db, b, &msg, 1011, route)?, Receipt::Unattributed);
        msg.occurred_at_ms = None;
        assert_eq!(receive(db, b, &msg, 1011, route)?, Receipt::Unattributed);
        msg.native_id = "new";
        msg.occurred_at_ms = Some(1011);
        assert_eq!(
            receive(db, b, &msg, 1011, |tx, workspace| {
                route(tx, workspace)?;
                Ok(Disposition::Master)
            })?,
            Receipt::Captured
        );
        let receipts: String = db.query_row(
            "SELECT group_concat(workspace_id||':'||disposition, ',')
             FROM (SELECT workspace_id,disposition FROM dingtalk_integration_receipts ORDER BY id)",
            [],
            |r| r.get(0),
        )?;
        assert_eq!(receipts, "a:ordinary,b:master");
        let writes: i64 = db.query_row("SELECT count(*) FROM routed", [], |r| r.get(0))?;
        assert_eq!(writes, 2);
        Ok(())
    }

    #[test]
    fn concurrent_enables_across_connections_have_one_owner() -> Result<(), Error> {
        let root = tempfile::tempdir().expect("temporary integration database");
        let path = root.path().join("test.db");
        let mut store = super::super::Store::open(&path, root.path().join("evidence"))?;
        store.db.execute(
            "INSERT INTO workspaces(id,organization_id) VALUES('a','org'),('b','org')",
            [],
        )?;
        let identity = VerifiedRobot {
            application: "app",
            corp: "corp",
            code: "robot",
        };
        save(&mut store.db, "a", 0, "A", &identity, "sealed-a")?;
        let alias = VerifiedRobot {
            application: "APP",
            corp: "other-corp",
            code: "other-robot",
        };
        save(&mut store.db, "b", 0, "B", &alias, "sealed-b")?;
        let barrier = std::sync::Barrier::new(2);
        let results = std::thread::scope(|scope| {
            let race = |space| {
                let mut db = Connection::open(&path).unwrap();
                db.busy_timeout(std::time::Duration::from_secs(3)).unwrap();
                barrier.wait();
                enable(&mut db, space, 1, 1000)
            };
            let first = scope.spawn(move || race("a"));
            let second = scope.spawn(move || race("b"));
            [first.join().unwrap(), second.join().unwrap()]
        });
        assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
        assert_eq!(
            results
                .iter()
                .filter(|result| matches!(result, Err(Error::Conflict("integration ownership is occupied"))))
                .count(),
            1
        );
        let generation: i64 = store.db.query_row(
            "SELECT sum(generation) FROM dingtalk_integration_robots",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(generation, 1);
        let (winner, loser, cursor) = match results {
            [Ok(cursor), Err(_)] => ("a", "b", cursor),
            [Err(_), Ok(cursor)] => ("b", "a", cursor),
            _ => unreachable!("exactly one enable succeeds"),
        };
        assert!(holds_managed_application(&store.db, "App")?);
        begin_stop(&store.db, winner, cursor)?;
        assert!(matches!(
            enable(&mut store.db, loser, 1, 1001),
            Err(Error::Conflict("integration ownership is occupied"))
        ));
        release_fenced(&store.db, cursor)?;
        assert!(!holds_managed_application(&store.db, "App")?);
        enable(&mut store.db, loser, 1, 1002)?;
        Ok(())
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FixtureProfile {
    application: String,
    corp: String,
    robot_code: String,
    #[serde(default)]
    chatbot_user_id: String,
    conversation: String,
    sender_staff_id: String,
    principal: String,
    #[serde(default)]
    project_id: Option<String>,
    #[serde(default)]
    window_id: String,
    #[serde(default)]
    approved_until_ms: Option<i64>,
    #[serde(default)]
    until_revoked: bool,
    workspaces: Vec<String>,
    token_sha256: String,
}

fn formal_binding() -> Result<FixtureProfile, Error> {
    let path = std::env::var_os("COORDINATOR_MANAGED_DINGTALK_BINDING_PATH")
        .map(std::path::PathBuf::from)
        .ok_or(Error::NotFound)?;
    if !std::env::var("COORDINATOR_ADDR")
        .ok()
        .and_then(|addr| addr.parse::<std::net::SocketAddr>().ok())
        .is_some_and(|addr| addr.ip().is_loopback())
        || !path.is_absolute()
        || !path.is_file()
        || !path.metadata().is_ok_and(|meta| meta.len() <= 16384)
    {
        return Err(Error::Unavailable(
            "managed DingTalk binding is unavailable",
        ));
    }
    let raw = std::fs::read(path)
        .map_err(|_| Error::Unavailable("managed DingTalk binding is unavailable"))?;
    let profile: FixtureProfile = serde_json::from_slice(&raw)
        .map_err(|_| Error::Unavailable("managed DingTalk binding is invalid"))?;
    if ![
        &profile.application,
        &profile.corp,
        &profile.robot_code,
        &profile.conversation,
        &profile.sender_staff_id,
        &profile.chatbot_user_id,
        &profile.principal,
        &profile.workspaces.first().cloned().unwrap_or_default(),
    ]
    .into_iter()
    .all(|value| super::workspace_auth::identity_part(value))
        || !profile
            .application
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
        || profile.workspaces.len() != 1
        || profile.approved_until_ms.is_some_and(|end| end<=0)
        || profile.until_revoked != profile.approved_until_ms.is_none()
        || !super::workspace_auth::identity_part(&profile.window_id)
        || !profile
            .project_id
            .as_deref()
            .is_some_and(super::workspace_auth::identity_part)
        || !super::valid_digest(&profile.token_sha256)
    {
        return Err(Error::Unavailable("managed DingTalk binding is invalid"));
    }
    Ok(profile)
}

fn supervisor_token(profile: &FixtureProfile) -> Result<String, Error> {
    let token = std::env::var("COORDINATOR_MANAGED_DINGTALK_DRIVER_TOKEN")
        .map_err(|_| Error::Unavailable("managed DingTalk supervisor token unavailable"))?;
    if !crate::same_token(
        &crate::evidence::digest(token.as_bytes()),
        &profile.token_sha256,
    ) {
        return Err(Error::Unavailable(
            "managed DingTalk supervisor token is invalid",
        ));
    }
    Ok(token)
}

fn binding_profile() -> Result<(FixtureProfile, bool), Error> {
    match formal_binding() {
        Ok(profile) => Ok((profile, true)),
        Err(Error::NotFound) => Ok((fixture_profile()?, false)),
        Err(error) => Err(error),
    }
}

fn assert_bound_sender(db: &Connection, profile: &FixtureProfile) -> Result<(), Error> {
    let valid:bool=db.query_row(
        "SELECT EXISTS(SELECT 1 FROM workspace_identities i JOIN workspace_principals p ON p.id=i.principal_id
         WHERE i.channel='dingtalk' AND i.issuer=?1 AND i.tenant=?2 AND i.subject=?3 AND i.principal_id=?4
           AND i.active=1 AND p.active=1 AND p.kind='person' AND EXISTS(SELECT 1 FROM workspace_projects w WHERE w.workspace_id=?5 AND w.id=?6 AND w.status='active' AND EXISTS(SELECT 1 FROM workspaces ws WHERE ws.id=w.workspace_id AND ws.status='active'))
           AND NOT EXISTS(SELECT 1 FROM workbench_accounts a WHERE a.principal_id=p.id AND a.active=0)
           AND (NOT EXISTS(SELECT 1 FROM master_pilot_sender_restorations x WHERE x.principal_id=p.id)
             OR EXISTS(SELECT 1 FROM master_pilot_sender_active x WHERE x.principal_id=p.id AND x.app_id=?1
               AND x.corp_id=?2 AND x.sender_staff_id=?3 AND x.workspace_id=?5 AND x.project_id=?6 AND x.conversation_id=?7)))",
        params![profile.application,profile.corp,profile.sender_staff_id,profile.principal,profile.workspaces[0],profile.project_id,profile.conversation],|r|r.get(0),
    )?;
    if valid {
        Ok(())
    } else {
        Err(Error::Forbidden(
            "managed DingTalk source identity is unavailable",
        ))
    }
}

fn window_already_used(
    db: &Connection,
    profile: &FixtureProfile,
    workspace: &str,
) -> Result<bool, Error> {
    let window = crate::evidence::digest(profile.window_id.as_bytes());
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM workspace_authorization_audit
         WHERE action='service_integration.test_window' AND object_id=?1 AND workspace_id=?2)",
        params![window, workspace],
        |r| r.get(0),
    )?)
}

fn manage_binding(
    db: &Connection,
    actor: &str,
    workspace: &str,
) -> Result<(FixtureProfile, bool), Error> {
    super::workspace_auth::require_workspace_permission(
        db,
        actor,
        "workspace.manage",
        workspace,
        None,
        "workspace",
        workspace,
    )?;
    let (profile, formal) = binding_profile()?;
    if !profile
        .workspaces
        .iter()
        .any(|allowed| allowed == workspace)
    {
        return Err(Error::Forbidden(
            "managed DingTalk workspace is outside the binding",
        ));
    }
    if formal {
        assert_bound_sender(db, &profile)?;
    }
    Ok((profile, formal))
}

pub(super) fn fixture_profile() -> Result<FixtureProfile, Error> {
    use std::{env, net::SocketAddr};
    if env::var("COORDINATOR_CONVERSATION_BODY_MODE").as_deref() != Ok("synthetic-fixture")
        || env::var("COORDINATOR_LISTEN_SCOPE").as_deref() != Ok("loopback")
        || !env::var("COORDINATOR_ADDR")
            .ok()
            .and_then(|addr| addr.parse::<SocketAddr>().ok())
            .is_some_and(|addr| addr.ip().is_loopback() && addr.port() == 0)
    {
        return Err(Error::NotFound);
    }
    let raw = env::var("COORDINATOR_MANAGED_DINGTALK_FIXTURE").map_err(|_| Error::NotFound)?;
    let profile: FixtureProfile = serde_json::from_str(&raw)
        .map_err(|_| Error::Internal("malformed managed DingTalk fixture configuration".into()))?;
    if ![
        &profile.application,
        &profile.corp,
        &profile.robot_code,
        &profile.conversation,
        &profile.sender_staff_id,
    ]
    .into_iter()
    .all(|value| value.starts_with("fixture-") && value.len() <= 128)
        || !super::valid_digest(&profile.token_sha256)
        || profile.workspaces.is_empty()
        || !profile
            .workspaces
            .iter()
            .all(|workspace| workspace.starts_with("fixture-"))
    {
        return Err(Error::NotFound);
    }
    Ok(profile)
}

#[derive(Clone, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ConfigInput {
    pub(super) display_name: String,
    pub(super) expected_revision: i64,
    pub(super) client_secret: Option<String>,
    pub(super) client_id: Option<String>,
}

#[derive(Clone, serde::Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum WorkbenchOperation {
    Preflight,
    Enable {
        expected_revision: i64,
    },
    Disable {
        expected_generation: i64,
        expected_epoch: i64,
    },
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DriverInput {
    cursor: Cursor,
    command: DriverCommand,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum DriverCommand {
    Connected,
    Error,
    RestartFenced,
    ReleaseFenced,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DriverMessage {
    robot: i64,
    generation: i64,
    epoch: i64,
    corp_id: String,
    conversation_id: String,
    sender_staff_id: String,
    native_message_id: String,
    source_time_ms: Option<i64>,
    #[serde(default)]
    conversation_kind: Option<String>,
    #[serde(default)]
    chatbot_user_id: Option<String>,
    #[serde(default)]
    robot_code: Option<String>,
    #[serde(default)]
    sender_org_id: Option<String>,
    #[serde(default)]
    sender_account_kind: Option<String>,
    #[serde(default)]
    sender_account_id: Option<String>,
    #[serde(default)]
    group_mentioned_bot: bool,
    #[serde(default)]
    reply_destination_digest: Option<String>,
    #[serde(default)]
    session_route: Option<(String,i64)>,
    body: String,
}

fn authenticate_receiver(token: &str, formal: bool) -> Result<FixtureProfile, Error> {
    let profile = if formal {
        formal_binding()?
    } else {
        fixture_profile()?
    };
    if !crate::same_token(
        &crate::evidence::digest(token.as_bytes()),
        &profile.token_sha256,
    ) {
        return Err(Error::Unauthorized);
    }
    Ok(profile)
}

fn configured_cursor(
    db: &Connection,
    profile: &FixtureProfile,
    cursor: Cursor,
) -> Result<(), Error> {
    let valid: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM dingtalk_integration_owners o
         JOIN dingtalk_integration_robots r ON r.id=o.robot_id
         WHERE o.robot_id=?1 AND o.generation=?2 AND o.epoch=?3
           AND r.application_key=?4 AND r.corp_id=?5 AND r.robot_code=?6 AND o.workspace_id IN (SELECT value FROM json_each(?7)))",
        params![
            cursor.robot,
            cursor.generation,
            cursor.epoch,
            profile.application,
            profile.corp,
            profile.robot_code,
            serde_json::to_string(&profile.workspaces)?
        ],
        |r| r.get(0),
    )?;
    if !valid {
        return Err(Error::Conflict("integration connection changed"));
    }
    Ok(())
}

pub(super) fn current_time_ms() -> Result<i64, Error> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
        .ok_or_else(|| Error::Internal("invalid coordinator clock".into()))
}

pub(super) fn holds_managed_application(db: &Connection, app: &str) -> Result<bool, Error> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM dingtalk_integration_owners o JOIN dingtalk_integration_robots r
         ON r.id=o.robot_id WHERE lower(r.application_key)=lower(?1))",
        [app],
        |row| row.get(0),
    )?)
}

fn bind_verified_configuration(
    db: &Connection,
    workspace: &str,
    revision: i64,
    profile: &FixtureProfile,
) -> Result<(), Error> {
    let config = credentials::load(db, workspace)?.ok_or(Error::Conflict(
        "save DingTalk application credentials first",
    ))?;
    if config.revision != revision {
        return Err(Error::Conflict("DingTalk configuration changed"));
    }
    if config.client_id != profile.application || config.verified_at.is_none() {
        return Err(Error::Forbidden(
            "saved application does not match the approved DingTalk source",
        ));
    }
    db.execute(
        "INSERT INTO dingtalk_integration_robots(application_key,corp_id,robot_code)
         VALUES(?1,?2,?3) ON CONFLICT DO NOTHING",
        params![profile.application, profile.corp, profile.robot_code],
    )?;
    let robot:i64=db.query_row(
        "SELECT id FROM dingtalk_integration_robots WHERE application_key=?1 AND corp_id=?2 AND robot_code=?3",
        params![profile.application,profile.corp,profile.robot_code],|r|r.get(0),
    ).optional()?.ok_or(Error::Conflict("verified robot identity differs"))?;
    let changed=db.execute(
        "INSERT INTO dingtalk_integration_configs(workspace_id,robot_id,display_name,credential_ref,revision)
            VALUES(?1,?2,?3,?4,?5)
         ON CONFLICT(workspace_id) DO UPDATE SET robot_id=excluded.robot_id,display_name=excluded.display_name,
            credential_ref=excluded.credential_ref,revision=excluded.revision
         WHERE NOT EXISTS (SELECT 1 FROM dingtalk_integration_owners WHERE workspace_id=?1)",
        params![workspace,robot,config.display_name,config.reference,revision],
    )?;
    if changed != 1 {
        return Err(Error::Conflict("integration ownership is occupied"));
    }
    Ok(())
}

fn legacy_receiver_present(
    db: &Connection,
    profile: &FixtureProfile,
    now: i64,
) -> Result<bool, Error> {
    legacy_application_present(db, &profile.application, now)
}

fn legacy_application_present(db: &Connection, app: &str, now: i64) -> Result<bool, Error> {
    let existing_legacy: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM workspace_dingtalk_conversations WHERE lower(app_id)=lower(?1) AND active=1)
             OR EXISTS(SELECT 1 FROM workspace_dingtalk_bridges WHERE lower(app_id)=lower(?1) AND active=1 AND expires_at>?2)",
        params![app,now], |r|r.get(0),
    )?;
    Ok(existing_legacy)
}

fn fixture_segment(
    db: &Connection,
    profile: &FixtureProfile,
    workspace: &str,
    now: i64,
) -> Result<(), Error> {
    let existing_legacy = legacy_receiver_present(db, profile, now)?;
    if existing_legacy {
        return Err(Error::Conflict(
            "existing application receiver must be retired",
        ));
    }
    let principal_active: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM workspace_principals WHERE id=?1 AND kind='person' AND active=1)",
        [&profile.principal], |r| r.get(0),
    )?;
    if !principal_active {
        return Err(Error::Forbidden("fixture sender is unavailable"));
    }
    db.execute(
        "INSERT INTO conversation_segments
         (app_id,corp_id,source_conversation,binding_version,workspace_id,project_id,display_name,kind,robot_name,retention_seconds,body_allowed)
         SELECT ?1,?2,?3,COALESCE(MAX(binding_version),0)+1,?4,?5,?6,'direct',?7,?8,1
         FROM conversation_segments WHERE app_id=?1 AND corp_id=?2 AND source_conversation=?3",
        params![profile.application,profile.corp,profile.conversation,workspace,profile.project_id,
            if profile.project_id.is_some() {"受管钉钉单聊"} else {"合成验收样本"},
            if profile.project_id.is_some() {"钉钉机器人"} else {"合成机器人"},
            super::CONVERSATION_RETENTION_SECONDS],
    )?;
    db.execute(
        "INSERT INTO conversation_audience(segment_id,principal_id,eligible_from,evidence_ref) VALUES(?1,?2,?3,?4)",
        params![db.last_insert_rowid(),profile.principal,now,if profile.project_id.is_some() {"managed-dingtalk-verified"} else {"managed-local-fixture"}],
    )?;
    Ok(())
}

impl super::Store {
    pub(crate) fn prepare_managed_dingtalk_restart(&self) -> Result<(), Error> {
        self.db.execute(
            "UPDATE dingtalk_integration_owners SET state='recovering',observed_at_ms=NULL,receiver_token_hash=NULL
             WHERE workspace_managed=1 AND state<>'stopping'", [],
        )?;
        let profile = match binding_profile() {
            Ok((profile, _)) => profile,
            Err(Error::NotFound) => return Ok(()),
            Err(error) => return Err(error),
        };
        self.db.execute(
            "UPDATE dingtalk_integration_owners SET state='recovering',observed_at_ms=NULL
             WHERE workspace_managed=0 AND state<>'stopping' AND robot_id IN (
               SELECT id FROM dingtalk_integration_robots WHERE application_key=?1 AND corp_id=?2 AND robot_code=?3)",
            params![profile.application,profile.corp,profile.robot_code],
        )?;
        Ok(())
    }

    pub(crate) fn dingtalk_application_verification(
        &self,
        actor: &str,
        workspace: &str,
        input: &ConfigInput,
    ) -> Result<Option<(String, String)>, Error> {
        if !credentials::in_fixture_mode() {
            return credentials::prepare(&self.db, actor, workspace, input);
        }
        let (profile, formal) = manage_binding(&self.db, actor, workspace)?;
        if !formal {
            if input.client_id.is_some() {
                return Err(Error::BadRequest(
                    "ClientID is supplied by the fixture binding",
                ));
            }
            return Ok(None);
        }
        if input
            .client_id
            .as_ref()
            .is_some_and(|id| id != &profile.application)
        {
            return Err(Error::Forbidden(
                "ClientID does not match the trusted DingTalk binding",
            ));
        }
        let state: Option<(i64,bool)> = self.db.query_row(
            "SELECT c.revision,EXISTS(SELECT 1 FROM dingtalk_integration_owners o WHERE o.workspace_id=c.workspace_id)
             FROM dingtalk_integration_configs c WHERE c.workspace_id=?1",
            [workspace], |r| Ok((r.get(0)?,r.get(1)?)),
        ).optional()?;
        let replacement = input
            .client_secret
            .as_deref()
            .filter(|secret| !secret.is_empty());
        if state.as_ref().map_or(0, |row| row.0) != input.expected_revision
            || (replacement.is_some() && state.is_some_and(|row| row.1))
        {
            return Err(Error::Conflict(
                "configuration changed or integration holds ownership",
            ));
        }
        super::managed_credentials::Vault::configured(&self.db)?.ok_or(Error::Unavailable(
            "managed DingTalk credential vault unavailable",
        ))?;
        if let Some(secret) = replacement {
            if !super::valid_text(secret, 4096) || secret.chars().any(char::is_control) {
                return Err(Error::BadRequest("invalid DingTalk credential"));
            }
            return Ok(Some((profile.application, secret.into())));
        }
        Ok(None)
    }

    pub(crate) fn dingtalk_integration_save(
        &mut self,
        actor: &str,
        workspace: &str,
        input: ConfigInput,
        verified_application: Option<&str>,
    ) -> Result<serde_json::Value, Error> {
        if !credentials::in_fixture_mode() {
            credentials::save(&mut self.db, actor, workspace, &input, verified_application)?;
            return self.dingtalk_integration_status(actor, workspace);
        }
        let (profile, formal) = manage_binding(&self.db, actor, workspace)?;
        if formal
            && input
                .client_secret
                .as_deref()
                .is_some_and(|secret| !secret.is_empty())
            && verified_application != Some(profile.application.as_str())
        {
            return Err(Error::BadRequest("DingTalk application proof required"));
        }
        let credential_ref = if let Some(vault) = super::managed_credentials::Vault::configured(&self.db)? {
            let previous: Option<(i64,String,bool)> = self.db.query_row(
                "SELECT c.revision,c.credential_ref,EXISTS(SELECT 1 FROM dingtalk_integration_owners o WHERE o.workspace_id=c.workspace_id)
                 FROM dingtalk_integration_configs c WHERE c.workspace_id=?1",
                [workspace], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)),
            ).optional()?;
            let replacing = input
                .client_secret
                .as_deref()
                .is_some_and(|secret| !secret.is_empty());
            if previous.as_ref().map_or(0, |row| row.0) != input.expected_revision
                || previous.as_ref().is_some_and(|row| row.2 && replacing)
            {
                return Err(Error::Conflict(
                    "configuration changed or integration holds ownership",
                ));
            }
            vault.for_save(
                previous.as_ref().map(|row| row.1.as_str()),
                input.client_secret.as_deref(),
            )?
        } else {
            if input
                .client_secret
                .as_deref()
                .is_some_and(|secret| !secret.is_empty())
            {
                return Err(Error::Conflict("host credential storage is unavailable"));
            }
            self.db
                .query_row(
                    "SELECT credential_ref FROM dingtalk_integration_configs WHERE workspace_id=?1",
                    [workspace],
                    |r| r.get(0),
                )
                .optional()?
                .unwrap_or_else(|| "managed-local-fixture".into())
        };
        save_with(
            &mut self.db,
            workspace,
            input.expected_revision,
            &input.display_name,
            &VerifiedRobot {
                application: &profile.application,
                corp: &profile.corp,
                code: &profile.robot_code,
            },
            &credential_ref,
            |tx, revision| {
                let action = if input
                    .client_secret
                    .as_deref()
                    .is_some_and(|value| !value.is_empty())
                {
                    "service_integration.credential.write"
                } else {
                    "service_integration.configuration.save"
                };
                tx.execute(
                    "INSERT INTO workspace_authorization_audit
                     (at,principal_id,channel,workspace_id,object_kind,object_id,object_version,action,outcome,reason)
                     VALUES(?1,?2,'workbench',?3,'service_integration','dingtalk',?4,?5,'allowed','configuration_saved')",
                    params![crate::unix_seconds()?,actor,workspace,revision,action],
                )?;
                Ok(())
            },
        )?;
        self.dingtalk_integration_status(actor, workspace)
    }

    pub(crate) fn dingtalk_preflight_verification(
        &self,
        actor: &str,
        workspace: &str,
        input: &WorkbenchOperation,
    ) -> Result<Option<(String, String, i64)>, Error> {
        if !matches!(input, WorkbenchOperation::Preflight) {
            return Ok(None);
        }
        if !credentials::in_fixture_mode() {
            return credentials::preflight(&self.db, actor, workspace);
        }
        let (profile, formal) = manage_binding(&self.db, actor, workspace)?;
        if !formal {
            return Ok(None);
        }
        if profile.approved_until_ms.is_some_and(|end| current_time_ms().map_or(true, |now| now>=end)) {
            return Err(Error::Forbidden("managed DingTalk approval window expired"));
        }
        let (revision,reference):(i64,String)=self.db.query_row(
            "SELECT revision,credential_ref FROM dingtalk_integration_configs WHERE workspace_id=?1",
            [workspace], |r| Ok((r.get(0)?,r.get(1)?)),
        ).optional()?.ok_or(Error::Conflict("save the DingTalk application credentials first"))?;
        let vault = super::managed_credentials::Vault::configured(&self.db)?.ok_or(Error::Unavailable(
            "managed DingTalk credential vault unavailable",
        ))?;
        let secret = vault.load(&reference)?;
        Ok(Some((
            profile.application,
            secret.as_str()?.to_owned(),
            revision,
        )))
    }

    pub(crate) fn ops_dingtalk_integration_operation(
        &mut self,
        workspace: &str,
        input: WorkbenchOperation,
    ) -> Result<serde_json::Value, Error> {
        const OPS_ACTOR: &str = "system:ops-publisher";
        match input {
            WorkbenchOperation::Disable {
                expected_generation,
                expected_epoch,
            } => {
                let robot = self
                    .db
                    .query_row(
                        "SELECT robot_id FROM dingtalk_integration_owners WHERE workspace_id=?1",
                        [workspace],
                        |r| r.get(0),
                    )
                    .optional()?
                    .ok_or(Error::NotFound)?;
                begin_stop(
                    &self.db,
                    workspace,
                    Cursor {
                        robot,
                        generation: expected_generation,
                        epoch: expected_epoch,
                    },
                )?;
                let _ = self.db.execute(
                    "INSERT INTO workspace_authorization_audit
                     (at,principal_id,channel,workspace_id,object_kind,object_id,object_version,action,outcome,reason)
                     VALUES(?1,?2,'ops',?3,'service_integration','dingtalk',?4,'service_integration.disable','allowed','ops_stop_requested')",
                    params![crate::unix_seconds()?, OPS_ACTOR, workspace, expected_generation],
                );
                self.ops_dingtalk_integration_status(workspace)
            }
            WorkbenchOperation::Enable { expected_revision } => {
                if credentials::in_fixture_mode() {
                    return Err(Error::Conflict(
                        "ops enable is unavailable in synthetic fixture mode",
                    ));
                }
                if !crate::dingtalk_host::stream_available() {
                    return Err(Error::Unavailable(
                        "managed DingTalk Stream host unavailable",
                    ));
                }
                workspace_inbox::enable_ops(
                    &mut self.db,
                    OPS_ACTOR,
                    workspace,
                    expected_revision,
                    current_time_ms()?,
                )?;
                self.ops_dingtalk_integration_status(workspace)
            }
            WorkbenchOperation::Preflight => Err(Error::BadRequest(
                "ops channel only supports disable and enable operations",
            )),
        }
    }

    pub(crate) fn dingtalk_integration_operation(
        &mut self,
        actor: &str,
        workspace: &str,
        input: WorkbenchOperation,
        verified_revision: Option<i64>,
    ) -> Result<serde_json::Value, Error> {
        if let WorkbenchOperation::Disable {
            expected_generation,
            expected_epoch,
        } = input
        {
            credentials::authorized(&self.db, actor, workspace)?;
            let robot = self
                .db
                .query_row(
                    "SELECT robot_id FROM dingtalk_integration_owners WHERE workspace_id=?1",
                    [workspace],
                    |r| r.get(0),
                )
                .optional()?
                .ok_or(Error::NotFound)?;
            begin_stop(
                &self.db,
                workspace,
                Cursor {
                    robot,
                    generation: expected_generation,
                    epoch: expected_epoch,
                },
            )?;
            return self.dingtalk_integration_status(actor, workspace);
        }
        if let WorkbenchOperation::Enable { expected_revision } = input
            && !credentials::in_fixture_mode()
        {
            credentials::authorized(&self.db, actor, workspace)?;
            if !crate::dingtalk_host::stream_available() {
                return Err(Error::Unavailable("managed DingTalk Stream host unavailable"));
            }
            workspace_inbox::enable(&mut self.db, actor, workspace, expected_revision, current_time_ms()?)?;
            return self.dingtalk_integration_status(actor, workspace);
        }
        let (profile, formal) = manage_binding(&self.db, actor, workspace)?;
        match input {
            WorkbenchOperation::Preflight => {
                if formal {
                    let current: Option<i64> = self.db.query_row(
                        "SELECT revision FROM dingtalk_integration_configs WHERE workspace_id=?1",
                        [workspace], |r|r.get(0),
                    ).optional()?;
                    if current.is_none() || current != verified_revision {
                        return Err(Error::Conflict(
                            "DingTalk configuration changed during verification",
                        ));
                    }
                }
            }
            WorkbenchOperation::Enable { expected_revision } => {
                if formal && !crate::dingtalk_host::stream_available() {
                    return Err(Error::Unavailable(
                        "managed DingTalk Stream host unavailable",
                    ));
                }
                if formal {
                    supervisor_token(&profile)?;
                }
                let now = current_time_ms()?;
                if formal && profile.approved_until_ms.is_some_and(|end| now>=end) {
                    return Err(Error::Forbidden("managed DingTalk approval window expired"));
                }
                enable_with(
                    &mut self.db,
                    workspace,
                    expected_revision,
                    now,
                    |tx| {
                        if formal {
                            bind_verified_configuration(
                                tx,
                                workspace,
                                expected_revision,
                                &profile,
                            )?;
                        }
                        Ok(())
                    },
                    |tx| {
                        let reference: String = tx.query_row(
                        "SELECT credential_ref FROM dingtalk_integration_configs WHERE workspace_id=?1",
                        [workspace], |r|r.get(0),
                    )?;
                        match super::managed_credentials::Vault::configured(tx)? {
                            Some(vault) => {
                                vault.load(&reference)?;
                            }
                            None if reference != "managed-local-fixture" => {
                                return Err(Error::Conflict(
                                    "host credential storage is unavailable",
                                ));
                            }
                            None => (),
                        }
                        if formal {
                            let window = crate::evidence::digest(profile.window_id.as_bytes());
                            if window_already_used(tx, &profile, workspace)? {
                                return Err(Error::Conflict(
                                    "managed DingTalk approval window has already been used",
                                ));
                            }
                            tx.execute(
                            "INSERT INTO workspace_authorization_audit
                             (at,principal_id,channel,workspace_id,project_id,object_kind,object_id,action,outcome,reason)
                             VALUES(?1,?2,'workbench',?3,?4,'service_integration',?5,'service_integration.test_window','allowed','window_opened')",
                            params![now/1000,actor,workspace,profile.project_id,window],
                        )?;
                        }
                        fixture_segment(tx, &profile, workspace, now / 1000)
                    },
                )?;
            }
            WorkbenchOperation::Disable { .. } => unreachable!("handled before source checks"),
        }
        self.dingtalk_integration_status(actor, workspace)
    }

    pub(crate) fn dingtalk_driver_state(
        &mut self,
        token: &str,
        input: DriverInput,
        formal: bool,
    ) -> Result<serde_json::Value, Error> {
        if formal && workspace_inbox::owns_mode(&self.db, input.cursor)? {
            workspace_inbox::authenticate(&self.db, input.cursor, token)?;
            if !matches!(input.command, DriverCommand::Connected) {
                return Err(Error::Forbidden("lifecycle is managed by the coordinator"));
            }
            observe(&self.db, input.cursor, true, current_time_ms()?)?;
            return Ok(serde_json::to_value(input.cursor)?);
        }
        let profile = authenticate_receiver(token, formal)?;
        if formal && !matches!(input.command, DriverCommand::Connected) {
            return Err(Error::Forbidden("lifecycle is managed by the coordinator"));
        }
        let cursor = input.cursor;
        configured_cursor(&self.db, &profile, cursor)?;
        let now = current_time_ms()?;
        let cursor = match input.command {
            DriverCommand::Connected => {
                observe(&self.db, cursor, true, now)?;
                cursor
            }
            DriverCommand::Error => {
                observe(&self.db, cursor, false, now)?;
                cursor
            }
            DriverCommand::RestartFenced => restart_fenced(&self.db, cursor)?,
            DriverCommand::ReleaseFenced => {
                self.release_managed_receiver(&profile, cursor, now)?;
                cursor
            }
        };
        Ok(serde_json::to_value(cursor)?)
    }

    pub(crate) fn managed_completion(&mut self,token:&str,input:Completion,now:i64)->Result<serde_json::Value,Error>{
        self.verify_conversation_recovery_fence()?;
        workspace_inbox::completion(&mut self.db,self.conversation_fence.as_ref(),token,input,now)
    }
    pub(crate) fn managed_assist_notify(&mut self,token:&str,input:AssistNotify,now:i64)->Result<serde_json::Value,Error>{
        self.verify_conversation_recovery_fence()?;
        workspace_inbox::assist_notify(&mut self.db,self.conversation_fence.as_ref(),token,input,now)
    }
    pub(crate) fn pending_routes(&mut self,token:&str,cursor:Cursor)->Result<serde_json::Value,Error>{
        self.verify_conversation_recovery_fence()?;
        workspace_inbox::pending_routes(&mut self.db,token,cursor,current_time_ms()?)
    }
    pub(crate) fn managed_case_reply(&mut self,token:&str,input:CaseReply,now:i64)->Result<serde_json::Value,Error>{
        self.verify_conversation_recovery_fence()?;
        workspace_inbox::case_reply(&mut self.db,self.conversation_fence.as_ref(),token,input,now)
    }

    pub(crate) fn dingtalk_bot_reply(&mut self, token: &str, input: GenericReply, now: i64)
        -> Result<serde_json::Value, Error> {
        workspace_inbox::bot_reply(&mut self.db,self.conversation_fence.as_ref(),token,input,now)
    }

    pub(crate) fn trusted_dingtalk_generic_reply(&mut self, token: &str, input: GenericReply, now: i64)
        -> Result<serde_json::Value, Error> {
        workspace_inbox::generic_reply(&mut self.db,token,input,now)
    }

    pub(crate) fn dingtalk_driver_receive(
        &mut self,
        token: &str,
        input: DriverMessage,
        formal: bool,
    ) -> Result<serde_json::Value, Error> {
        let cursor = Cursor { robot: input.robot, generation: input.generation, epoch: input.epoch };
        if formal && workspace_inbox::owns_mode(&self.db, cursor)? {
            self.verify_conversation_recovery_fence()?;
            return workspace_inbox::receive(&mut self.db, self.conversation_fence.as_ref(), token, cursor, input, current_time_ms()?);
        }
        let profile = authenticate_receiver(token, formal)?;
        if input.corp_id != profile.corp
            || input.conversation_id != profile.conversation
            || input.sender_staff_id != profile.sender_staff_id
            || !super::valid_text(&input.native_message_id, 256)
            || !super::valid_text(&input.body, 8192)
        {
            return Err(Error::Forbidden("managed fixture source mismatch"));
        }
        let cursor = Cursor {
            robot: input.robot,
            generation: input.generation,
            epoch: input.epoch,
        };
        configured_cursor(&self.db, &profile, cursor)?;
        self.verify_conversation_recovery_fence()?;
        let now = current_time_ms()?;
        if formal {
            assert_bound_sender(&self.db, &profile)?;
            if !self
                .managed_host_slots()?
                .iter().any(|slot| slot.cursor == cursor && slot.deadline_ms.is_none_or(|end|now<end))
            {
                return Err(Error::Forbidden("managed DingTalk window expired"));
            }
        }
        let segment: i64 = self.db.query_row(
            "SELECT s.id FROM conversation_segments s JOIN dingtalk_integration_owners o
             ON o.workspace_id=s.workspace_id AND o.robot_id=?4
             WHERE s.app_id=?1 AND s.corp_id=?2 AND s.source_conversation=?3 AND s.deactivated_at IS NULL AND s.body_allowed=1 AND s.project_id IS ?5",
            params![profile.application,profile.corp,profile.conversation,cursor.robot,profile.project_id], |r|r.get(0),
        ).optional()?.ok_or(Error::Forbidden("managed source segment unavailable"))?;
        let fingerprint = crate::evidence::digest(&serde_json::to_vec(&(
            &input.sender_staff_id,
            &input.body,
            input.source_time_ms,
        ))?);
        let message = VerifiedMessage {
            conversation: &input.conversation_id,
            native_id: &input.native_message_id,
            fingerprint: &fingerprint,
            segment,
            occurred_at_ms: input.source_time_ms,
        };
        let receipt = receive_with_fence(
            &mut self.db,
            self.conversation_fence.as_ref(),
            cursor,
            &message,
            now,
            |tx| {
                if formal {
                    assert_bound_sender(tx, &profile)?;
                }
                let authorized: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM conversation_audience a JOIN workspace_principals p ON p.id=a.principal_id
                 WHERE a.segment_id=?1 AND a.principal_id=?2 AND a.revoked_at IS NULL AND a.eligible_from<=?3
                 AND p.active=1 AND p.kind='person'
                 AND NOT EXISTS(SELECT 1 FROM workbench_accounts w WHERE w.principal_id=p.id AND w.active=0))",
                params![segment,profile.principal,now/1000], |r|r.get(0),
            )?;
                if !authorized {
                    return Err(Error::Forbidden("current sender audience is unavailable"));
                }
                Ok(())
            },
            |tx, workspace| {
                let occurred_sec = input.source_time_ms.map(|ms| ms / 1000);
                let identity = super::workspace_auth::DingTalkIdentity {
                    managed_segment: Some(segment),
                    principal_id: profile.principal.clone(),
                    workspace_id: workspace.into(),
                    project_id: profile.project_id.clone(),
                    app_id: profile.application.clone(),
                    source_instance: format!(
                        "{}:{}",
                        if formal {
                            "managed-dingtalk"
                        } else {
                            "dingtalk"
                        },
                        crate::evidence::digest(&serde_json::to_vec(&[
                            &profile.corp,
                            &profile.robot_code
                        ])?)
                    ),
                };
                let objective = input
                    .body
                    .strip_prefix("/test ")
                    .map(str::trim)
                    .filter(|objective| !objective.is_empty());
                if formal {
                    let disposition = if objective.is_some() {
                        "master"
                    } else {
                        "ordinary"
                    };
                    let spent: bool = tx.query_row(
                        "SELECT EXISTS(SELECT 1 FROM dingtalk_integration_receipts
                             WHERE robot_id=?1 AND generation=?2 AND disposition=?3)",
                        params![cursor.robot, cursor.generation, disposition],
                        |r| r.get(0),
                    )?;
                    if spent {
                        return Err(Error::Forbidden(
                            "approved DingTalk test message allocation is used",
                        ));
                    }
                }
                if let Some(objective) = objective {
                    super::workspace_auth::require_workspace_permission(
                        tx,
                        &identity.principal_id,
                        "task.create",
                        workspace,
                        identity.project_id.as_deref(),
                        if formal { "project" } else { "workspace" },
                        identity.project_id.as_deref().unwrap_or(workspace),
                    )?;
                    let key = super::master_intake::legacy_intake_key(
                        &identity.app_id,
                        &profile.corp,
                        &input.conversation_id,
                        &input.native_message_id,
                    )?;
                    tx.execute(
                    "INSERT INTO master_intakes(intake_key,app_id,corp_id,conversation_id,source_message,sender_staff_id,
                     principal_id,workspace_id,project_id,source_instance,fingerprint,objective,mode,state,received_at,updated_at,original_segment_id)
                     VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,'master','received',?13,?13,?14)",
                    params![key,identity.app_id,profile.corp,input.conversation_id,input.native_message_id,input.sender_staff_id,
                        identity.principal_id,workspace,identity.project_id,identity.source_instance,fingerprint,objective,now/1000,segment],
                )?;
                    super::master_conversation_records::inbound(
                        tx,
                        &identity,
                        &key,
                        0,
                        &input.native_message_id,
                        &input.body,
                        occurred_sec,
                        &fingerprint,
                        now / 1000,
                    )?;
                    return Ok(Disposition::Master);
                }
                let key = super::conversation_records::legacy_message_key(
                    &identity.app_id,
                    &profile.corp,
                    &input.conversation_id,
                    &input.native_message_id,
                )?;
                super::master_conversation_records::record_inbound(
                    tx,
                    &identity,
                    segment,
                    &key,
                    &input.native_message_id,
                    &input.body,
                    occurred_sec,
                    &fingerprint,
                    now / 1000,
                    "not_accepted",
                )?;
                Ok(Disposition::Ordinary)
            },
        )?;
        Ok(serde_json::json!({"status": match receipt {
            Receipt::Captured => "captured", Receipt::Replayed => "replayed",
            Receipt::Conflict => "conflict", Receipt::Unattributed => "unattributed",
        }}))
    }
}

impl super::Store {
    pub(crate) fn managed_host_slots(&self) -> Result<Vec<crate::dingtalk_host::Slot>, Error> {
        if credentials::in_fixture_mode() {
            return Ok(Vec::new());
        }
        let preferred = formal_binding().ok();
        let mut query = self.db.prepare(
            "SELECT o.robot_id,o.generation,o.epoch,o.state,EXISTS(SELECT 1 FROM retired_trial_grants t
                      WHERE t.kind='owner' AND t.object_id=o.robot_id AND t.generation=o.generation),
                    r.application_key,r.corp_id,r.robot_code,o.workspace_id,o.workspace_managed
             FROM dingtalk_integration_owners o JOIN dingtalk_integration_robots r ON r.id=o.robot_id
             JOIN dingtalk_integration_configs c ON c.workspace_id=o.workspace_id AND c.robot_id=o.robot_id
             JOIN dingtalk_workspace_credentials d ON d.workspace_id=c.workspace_id AND d.credential_ref=c.credential_ref
             ORDER BY o.effective_at_ms,o.robot_id"
        )?;
        let rows = query.query_map([], |r| Ok((
            Cursor {robot:r.get(0)?,generation:r.get(1)?,epoch:r.get(2)?},
            r.get::<_,String>(3)?,r.get::<_,i64>(4)?,r.get::<_,String>(5)?,
            r.get::<_,String>(6)?,r.get::<_,String>(7)?,r.get::<_,String>(8)?,r.get::<_,bool>(9)?,
        )))?.collect::<Result<Vec<_>,_>>()?;
        Ok(rows.into_iter().map(|(cursor,state,retired,app,corp,robot,workspace,standard)| {
                if standard {
                    return crate::dingtalk_host::Slot { cursor,state,deadline_ms:None };
                }
                let bound_until = preferred
                    .as_ref()
                    .filter(|profile| {
                        profile.application == app
                            && profile.corp == corp
                            && profile.robot_code == robot
                            && profile.workspaces[0] == workspace
                            && assert_bound_sender(&self.db, profile).is_ok()
                    })
                    .map_or(Some(0), |profile| profile.approved_until_ms);
                crate::dingtalk_host::Slot {
                    cursor,
                    state,
                    deadline_ms: if retired != 0 { Some(0) } else { bound_until },
                }
            }).collect())
    }

    pub(crate) fn managed_host_launch(
        &mut self,
        slot: &crate::dingtalk_host::Slot,
        origin: &str,
    ) -> Result<Vec<u8>, Error> {
        if workspace_inbox::owns_mode(&self.db, slot.cursor)? {
            return workspace_inbox::launch(&self.db, slot.cursor, origin);
        }
        let profile = formal_binding()?;
        assert_bound_sender(&self.db, &profile)?;
        if legacy_receiver_present(&self.db, &profile, current_time_ms()? / 1000)? {
            return Err(Error::Conflict(
                "existing application receiver must be retired",
            ));
        }
        let token = supervisor_token(&profile)?;
        let sdk = crate::dingtalk_host::stream_sdk_path()
            .ok_or(Error::Unavailable("managed DingTalk SDK unavailable"))?;
        let reference: String = self.db.query_row(
            "SELECT credential_ref FROM dingtalk_integration_configs WHERE workspace_id=?1",
            [&profile.workspaces[0]],
            |r| r.get(0),
        )?;
        let vault = super::managed_credentials::Vault::configured(&self.db)?.ok_or(Error::Unavailable(
            "managed DingTalk credential vault unavailable",
        ))?;
        let secret = vault.load(&reference)?;
        Ok(serde_json::to_vec(&serde_json::json!({
            "origin":origin,"cursor":slot.cursor,"token":token,"deadline_ms":slot.deadline_ms,"untilRevoked":profile.until_revoked,
            "sdk":sdk,"clientId":profile.application,"secret":secret.as_str()?,
            "identity":{"chatbotUserId":profile.chatbot_user_id,"robotCode":profile.robot_code,"corpId":profile.corp}
        }))?)
    }

    pub(crate) fn managed_host_restart(&self, cursor: Cursor) -> Result<(), Error> {
        restart_fenced(&self.db, cursor)?;
        Ok(())
    }

    pub(crate) fn managed_host_finished(&mut self, cursor: Cursor) -> Result<(), Error> {
        let Some(slot) = self.managed_host_slots()?.into_iter().find(|slot| slot.cursor == cursor) else {
            return Ok(());
        };
        if slot.state == "stopping" {
            let tx = self
                .db
                .transaction_with_behavior(TransactionBehavior::Immediate)?;
            tx.execute(
                "UPDATE conversation_segments AS s SET deactivated_at=?4 WHERE s.deactivated_at IS NULL
                 AND EXISTS(SELECT 1 FROM conversation_audience a WHERE a.segment_id=s.id AND a.evidence_ref='managed-dingtalk-verified')
                 AND EXISTS(SELECT 1 FROM dingtalk_integration_owners o JOIN dingtalk_integration_robots r ON r.id=o.robot_id
                    WHERE o.robot_id=?1 AND o.generation=?2 AND o.epoch=?3 AND o.state='stopping'
                      AND o.workspace_id=s.workspace_id AND r.application_key=s.app_id AND r.corp_id=s.corp_id)",
                params![cursor.robot,cursor.generation,cursor.epoch,current_time_ms()?/1000],
            )?;
            workspace_inbox::close_segments(&tx, cursor, current_time_ms()? / 1000)?;
            release_fenced(&tx, cursor)?;
            tx.commit()?;
            return Ok(());
        }
        observe(&self.db, cursor, false, current_time_ms()?)
    }

    pub(crate) fn managed_host_expire(&self, cursor: Cursor) -> Result<(), Error> {
        let workspace:String=self.db.query_row(
            "SELECT workspace_id FROM dingtalk_integration_owners WHERE robot_id=?1 AND generation=?2 AND epoch=?3",
            params![cursor.robot,cursor.generation,cursor.epoch],|r|r.get(0),
        ).optional()?.ok_or(Error::NotFound)?;
        begin_stop(&self.db, &workspace, cursor)
    }

    fn release_managed_receiver(
        &mut self,
        profile: &FixtureProfile,
        cursor: Cursor,
        now: i64,
    ) -> Result<(), Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "UPDATE conversation_segments SET deactivated_at=?4
             WHERE app_id=?1 AND corp_id=?2 AND source_conversation=?3 AND deactivated_at IS NULL
             AND workspace_id=(SELECT workspace_id FROM dingtalk_integration_owners
                 WHERE robot_id=?5 AND generation=?6 AND epoch=?7 AND state='stopping')",
            params![
                profile.application,
                profile.corp,
                profile.conversation,
                now / 1000,
                cursor.robot,
                cursor.generation,
                cursor.epoch
            ],
        )?;
        release_fenced(&tx, cursor)?;
        tx.commit()?;
        Ok(())
    }
}

pub(super) fn authenticate_card(db:&Connection,cursor:Cursor,token:&str)->Result<(),Error>{
    workspace_inbox::authenticate(db,cursor,token)
}
