use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde_json::{Value, json};

use super::{Error, Store, dingtalk_integration::ConfigInput, managed_credentials::Vault};

pub(super) struct Credential {
    pub client_id: String,
    pub display_name: String,
    pub reference: String,
    pub revision: i64,
    pub verified_at: Option<i64>,
}

pub(super) fn in_fixture_mode() -> bool {
    super::dingtalk_integration::fixture_profile().is_ok()
        && std::env::var_os("COORDINATOR_MANAGED_DINGTALK_BINDING_PATH").is_none()
}

pub(super) fn load(db: &Connection, workspace: &str) -> Result<Option<Credential>, Error> {
    Ok(db
        .query_row(
            "SELECT client_id,display_name,credential_ref,revision,verified_at
         FROM dingtalk_workspace_credentials WHERE workspace_id=?1",
            [workspace],
            |r| {
                Ok(Credential {
                    client_id: r.get(0)?,
                    display_name: r.get(1)?,
                    reference: r.get(2)?,
                    revision: r.get(3)?,
                    verified_at: r.get(4)?,
                })
            },
        )
        .optional()?)
}

pub(super) fn authorized(db: &Connection, actor: &str, workspace: &str) -> Result<(), Error> {
    super::workspace_auth::require_workspace_permission(
        db,
        actor,
        "workspace.manage",
        workspace,
        None,
        "workspace",
        workspace,
    )
}

fn vault(db: &Connection) -> Result<Vault<'_>, Error> {
    Vault::configured(db).ok().flatten().ok_or(Error::Unavailable(
        "managed DingTalk credential vault unavailable",
    ))
}

fn change<'a>(
    db: &Connection,
    workspace: &str,
    previous: Option<&'a Credential>,
    input: &'a ConfigInput,
) -> Result<(&'a str, Option<&'a str>), Error> {
    if previous.map_or(0, |c| c.revision) != input.expected_revision {
        return Err(Error::Conflict("DingTalk configuration changed"));
    }
    if !super::valid_text(&input.display_name, 256) {
        return Err(Error::BadRequest("invalid DingTalk display name"));
    }
    let client = input
        .client_id
        .as_deref()
        .or_else(|| previous.map(|c| c.client_id.as_str()))
        .filter(|id| {
            !id.is_empty()
                && id.len() <= 128
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        })
        .ok_or(Error::BadRequest(
            "DingTalk ClientID is required or invalid",
        ))?;
    let replacement = input
        .client_secret
        .as_deref()
        .filter(|value| !value.is_empty());
    let changing = previous.is_none_or(|c| c.client_id != client) || replacement.is_some();
    if changing {
        let occupied: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM dingtalk_integration_owners WHERE workspace_id=?1)",
            [workspace],
            |r| r.get(0),
        )?;
        if occupied {
            return Err(Error::Conflict(
                "stop DingTalk and wait for consumer release before changing credentials",
            ));
        }
        if !replacement
            .is_some_and(|v| super::valid_text(v, 4096) && !v.chars().any(char::is_control))
        {
            return Err(Error::BadRequest(
                "new DingTalk credentials require a nonempty valid secret",
            ));
        }
    }
    Ok((client, replacement))
}

fn audit(
    db: &Connection,
    actor: &str,
    workspace: &str,
    revision: i64,
    action: &str,
    allowed: bool,
    reason: &str,
) -> Result<(), Error> {
    db.execute(
        "INSERT INTO workspace_authorization_audit
         (at,principal_id,channel,workspace_id,object_kind,object_id,object_version,action,outcome,reason)
         VALUES(?1,?2,'workbench',?3,'service_integration','dingtalk',?4,?5,?6,?7)",
        params![crate::unix_seconds()?,actor,workspace,revision,action,
           if allowed {"allowed"} else {"denied"},reason],
    )?;
    Ok(())
}

pub(super) fn prepare(
    db: &Connection,
    actor: &str,
    workspace: &str,
    input: &ConfigInput,
) -> Result<Option<(String, String)>, Error> {
    authorized(db, actor, workspace)?;
    let previous = load(db, workspace)?;
    let (client, replacement) = change(db, workspace, previous.as_ref(), input)?;
    if let Some(secret) = replacement {
        vault(db)?;
        return Ok(Some((client.into(), secret.into())));
    }
    Ok(None)
}

pub(super) fn save(
    db: &mut Connection,
    actor: &str,
    workspace: &str,
    input: &ConfigInput,
    verified: Option<&str>,
) -> Result<(), Error> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    authorized(&tx, actor, workspace)?;
    let previous = load(&tx, workspace)?;
    let (client, replacement) = change(&tx, workspace, previous.as_ref(), input)?;
    let (reference, verified_at) = if let Some(secret) = replacement {
        if verified != Some(client) {
            return Err(Error::BadRequest("DingTalk application proof required"));
        }
        (
            vault(&tx)?.for_save(None, Some(secret))?,
            Some(crate::unix_seconds()?),
        )
    } else {
        let old = previous.as_ref().ok_or(Error::NotFound)?;
        (old.reference.clone(), old.verified_at)
    };
    let revision = input.expected_revision + 1;
    tx.execute(
        "INSERT INTO dingtalk_workspace_credentials VALUES(?1,?2,?3,?4,?5,?6)
         ON CONFLICT(workspace_id) DO UPDATE SET client_id=excluded.client_id,display_name=excluded.display_name,
         credential_ref=excluded.credential_ref,revision=excluded.revision,verified_at=excluded.verified_at",
        params![workspace,client,input.display_name,reference,revision,verified_at],
    )?;
    audit(
        &tx,
        actor,
        workspace,
        revision,
        if replacement.is_some() {
            "service_integration.credential.write"
        } else {
            "service_integration.configuration.save"
        },
        true,
        "configuration_saved",
    )?;
    tx.commit()?;
    Ok(())
}

pub(super) fn preflight(
    db: &Connection,
    actor: &str,
    workspace: &str,
) -> Result<Option<(String, String, i64)>, Error> {
    authorized(db, actor, workspace)?;
    let config = load(db, workspace)?.ok_or(Error::Conflict(
        "save DingTalk application credentials first",
    ))?;
    let secret = vault(db)?
        .load(&config.reference)
        .map_err(|_| Error::Unavailable("managed DingTalk credential vault unavailable"))?;
    Ok(Some((
        config.client_id,
        secret.as_str()?.into(),
        config.revision,
    )))
}

pub(super) fn latest_check(
    db: &Connection,
    workspace: &str,
    revision: i64,
) -> Result<Option<(String, i64)>, Error> {
    Ok(db.query_row(
        "SELECT reason,at FROM workspace_authorization_audit
         WHERE workspace_id=?1 AND object_kind='service_integration' AND object_id='dingtalk'
           AND object_version=?2 AND action='service_integration.credential.check'
         ORDER BY id DESC LIMIT 1",
        params![workspace, revision],
        |row| Ok((row.get(0)?, row.get(1)?)),
    ).optional()?)
}

impl Store {
    pub(crate) fn record_managed_dingtalk_credential_check(
        &mut self,
        actor: &str,
        workspace: &str,
        revision: i64,
        result: Option<&Error>,
    ) -> Result<Value, Error> {
        let tx = self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        authorized(&tx, actor, workspace)?;
        if load(&tx, workspace)?.map(|config| config.revision) != Some(revision) {
            return Err(Error::Conflict("DingTalk configuration changed during verification"));
        }
        let reason = match result {
            None => "passed",
            Some(Error::BadRequest(_)) => "rejected",
            Some(_) => "unavailable",
        };
        audit(&tx, actor, workspace, revision, "service_integration.credential.check",
              result.is_none(), reason)?;
        tx.commit()?;
        self.dingtalk_integration_status(actor, workspace)
    }

    pub(crate) fn reveal_managed_dingtalk_credentials(
        &mut self,
        actor: &str,
        workspace: &str,
        expected_revision: i64,
    ) -> Result<Value, Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let result = (|| {
            authorized(&tx, actor, workspace)?;
            let config = load(&tx, workspace)?.ok_or(Error::NotFound)?;
            if config.revision != expected_revision {
                return Err(Error::Conflict("DingTalk configuration changed"));
            }
            let secret = vault(&tx)?
                .load(&config.reference)
                .map_err(|_| Error::Unavailable("managed DingTalk credential vault unavailable"))?;
            Ok(
                json!({"client_id":config.client_id,"client_secret":secret.as_str()?,"revision":config.revision}),
            )
        })();
        let reason = match &result {
            Ok(_) => "credential_revealed",
            Err(Error::Forbidden(_) | Error::Unauthorized) => "scope_denied",
            Err(Error::Conflict(_)) => "revision_changed",
            Err(Error::NotFound) => "configuration_missing",
            _ => "credential_unavailable",
        };
        audit(
            &tx,
            actor,
            workspace,
            expected_revision,
            "service_integration.credential.reveal",
            result.is_ok(),
            reason,
        )?;
        tx.commit()?;
        result
    }
}

pub(super) fn mask(value: &str) -> String {
    let chars: Vec<char> = value.chars().collect();
    if chars.len() <= 6 {
        return "••••".into();
    }
    format!(
        "••••{}",
        chars[chars.len() - 4..].iter().collect::<String>()
    )
}
