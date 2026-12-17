use std::num::NonZeroU32;

use ring::{
    pbkdf2,
    rand::{SecureRandom, SystemRandom},
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use super::{Store, valid_text};
use crate::{
    evidence::{digest, valid_digest},
    model::Error,
};

const SUPERADMIN: &str = "superadmin";

// The authenticated browser operation carries the system identity separately
// from the principal preserved in audit, channel bindings and MCP delegations.
thread_local! {
    static BROWSER_SYSTEM_ACTOR: std::cell::RefCell<Option<Option<String>>> = const { std::cell::RefCell::new(None) };
}

pub(crate) struct BrowserAuthority(Option<Option<String>>);

impl BrowserAuthority {
    pub(crate) fn begin() -> Self {
        Self(BROWSER_SYSTEM_ACTOR.with(|state| state.replace(Some(None))))
    }
    pub(crate) fn delegated_only() -> Self {
        Self(BROWSER_SYSTEM_ACTOR.with(|state| state.replace(None)))
    }
}

impl Drop for BrowserAuthority {
    fn drop(&mut self) {
        BROWSER_SYSTEM_ACTOR.with(|state| state.replace(self.0.take()));
    }
}

pub(crate) fn browser_system_authority(principal: &str) -> bool {
    BROWSER_SYSTEM_ACTOR.with(|state| state.borrow().as_ref()
        .and_then(|actor| actor.as_deref()).is_some_and(|actor| actor == principal))
}

pub(crate) const INTERNAL_SESSION_PREFIX: &str = "workbench-session:";
const PASSWORD_ROUNDS: NonZeroU32 = NonZeroU32::new(600_000).unwrap();

#[derive(Serialize)]
pub(crate) struct AccountIdentity {
    pub username: String,
    pub display_name: String,
    pub principal_id: String,
    pub administrator: bool,
    pub superadministrator: bool,
    pub password_change_required: bool,
    pub verified_email: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProvisionAccount {
    pub username: String,
    pub display_name: String,
    pub principal_id: String,
    #[serde(default)]
    pub administrator: bool,
}

#[derive(Serialize)]
pub(crate) struct AccountInvitation {
    pub username: String,
    pub activation_code: String,
    pub expires_at: i64,
}

#[derive(Serialize)]
pub(crate) struct TemporaryPassword {
    username: String,
    temporary_password: String,
    expires_at: i64,
}

pub(crate) struct EmailLink {
    pub email: String,
    pub token: String,
}

pub(super) fn revoke_account_auth(db: &Connection, user: &str) -> Result<(), Error> {
    db.execute("DELETE FROM workbench_sessions WHERE username=?1", [user])?;
    db.execute(
        "DELETE FROM workbench_email_links WHERE username=?1",
        [user],
    )?;
    db.execute(
        "DELETE FROM workbench_login_throttle WHERE bucket=?1",
        [format!("login:{user}")],
    )?;
    Ok(())
}

fn issue_email_link(
    db: &Connection,
    user: &str,
    email: String,
    purpose: &str,
    now: i64,
) -> Result<Option<EmailLink>, Error> {
    db.execute(
        "DELETE FROM workbench_email_links WHERE expires_at<=?1",
        [now],
    )?;
    let token = session_secret()?;
    if db.execute(
        "INSERT INTO workbench_email_links(digest,username,purpose,email,expires_at)
        VALUES(?1,?2,?3,?4,?5) ON CONFLICT(username,purpose) DO NOTHING",
        params![digest(token.as_bytes()), user, purpose, email, now + 900],
    )? == 0
    {
        return Ok(None);
    }
    Ok(Some(EmailLink { email, token }))
}

fn email_link_user(
    db: &Connection,
    token: &str,
    purpose: &str,
    now: i64,
) -> Result<(String, String, String), Error> {
    if !valid_digest(token) {
        return Err(Error::Unauthorized);
    }
    db.query_row("SELECT a.username,a.principal_id,l.email FROM workbench_email_links l
        JOIN workbench_accounts a ON a.username=l.username JOIN workspace_principals p ON p.id=a.principal_id
        WHERE l.digest=?1 AND l.purpose=?2 AND l.expires_at>?3 AND a.active=1 AND p.active=1 AND a.password_hash IS NOT NULL
          AND ((?2='verify' AND a.temporary_until IS NULL) OR (?2='reset' AND a.verified_email=l.email))",
        params![digest(token.as_bytes()),purpose,now],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))
        .optional()?.ok_or(Error::Unauthorized)
}

pub(crate) struct PasswordMaterial {
    salt: Vec<u8>,
    hash: Vec<u8>,
    rounds: NonZeroU32,
}

impl PasswordMaterial {
    pub fn make(password: &str) -> Result<Self, Error> {
        if password.chars().count() < 15 || password.len() > 1024 || password.contains('\0') {
            return Err(Error::BadRequest(
                "password must contain 15 or more characters and at most 1024 bytes",
            ));
        }
        let mut salt = vec![0; 16];
        random_fill(&mut salt)?;
        let mut hash = vec![0; 32];
        pbkdf2::derive(
            pbkdf2::PBKDF2_HMAC_SHA256,
            PASSWORD_ROUNDS,
            &salt,
            password.as_bytes(),
            &mut hash,
        );
        Ok(Self {
            salt,
            hash,
            rounds: PASSWORD_ROUNDS,
        })
    }

    pub fn verify(password: &str, material: Option<Self>) -> Option<Self> {
        let dummy_hash = [0_u8; 32];
        let dummy_salt = [0_u8; 16];
        let (salt, hash, rounds) = material
            .as_ref()
            .map_or((&dummy_salt[..], &dummy_hash[..], PASSWORD_ROUNDS), |key| {
                (&key.salt[..], &key.hash[..], key.rounds)
            });
        pbkdf2::verify(
            pbkdf2::PBKDF2_HMAC_SHA256,
            rounds,
            salt,
            password.as_bytes(),
            hash,
        )
        .ok()?;
        material
    }
}

fn random_fill(bytes: &mut [u8]) -> Result<(), Error> {
    SystemRandom::new()
        .fill(bytes)
        .map_err(|_| Error::Internal("system randomness unavailable".into()))
}

pub(crate) fn session_secret() -> Result<String, Error> {
    let mut bytes = [0_u8; 32];
    random_fill(&mut bytes)?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

pub(crate) fn username(value: &str) -> Result<String, Error> {
    let candidate = value.trim().to_ascii_lowercase();
    if candidate.len() < 3
        || candidate.len() > 64
        || !candidate
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    {
        return Err(Error::BadRequest("invalid account name"));
    }
    Ok(candidate)
}

pub(super) fn record(
    db: &Connection,
    actor: &str,
    account: &str,
    action: &str,
    now: i64,
) -> Result<(), Error> {
    db.execute(
        "INSERT INTO workbench_account_events(actor_id,username,action,at) VALUES(?1,?2,?3,?4)",
        params![actor, account, action, now],
    )?;
    Ok(())
}

fn write_invitation(
    db: &Connection,
    user: String,
    now: i64,
    ttl: i64,
) -> Result<AccountInvitation, Error> {
    let activation_code = session_secret()?;
    let expires_at = now + ttl;
    db.execute(
        "UPDATE workbench_accounts SET invitation_sha256=?2,invitation_expires_at=?3
                WHERE username=?1",
        params![user, digest(activation_code.as_bytes()), expires_at],
    )?;
    Ok(AccountInvitation {
        username: user,
        activation_code,
        expires_at,
    })
}

fn account_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<AccountIdentity> {
    Ok(AccountIdentity {
        username: row.get(0)?,
        display_name: row.get(1)?,
        principal_id: row.get(2)?,
        administrator: row.get(3)?,
        superadministrator: row.get(4)?,
        password_change_required: row.get(5)?,
        verified_email: if row.get::<_, bool>(5)? {
            None
        } else {
            row.get(6)?
        },
    })
}

pub(crate) fn identify_session(
    db: &Connection,
    secret: &str,
    now: i64,
) -> Result<AccountIdentity, Error> {
    if !valid_digest(secret) {
        return Err(Error::Unauthorized);
    }
    let role_mode = super::workspace_roles::role_authority(db)?;
    db.query_row(
        "SELECT a.username,a.display_name,a.principal_id,
          (a.superadministrator=1 OR CASE WHEN ?3 THEN EXISTS(SELECT 1 FROM workspace_role_permissions r WHERE r.principal_id=a.principal_id
            AND r.workspace_id IS NULL AND r.action='platform.access.manage') ELSE a.administrator END),
          a.superadministrator,a.temporary_until IS NOT NULL,a.verified_email FROM workbench_sessions s
         JOIN workbench_accounts a ON a.username=s.username
         JOIN workspace_principals p ON p.id=a.principal_id
         WHERE s.secret_sha256=?1 AND s.idle_until>?2 AND s.expires_at>?2
           AND a.active=1 AND p.active=1 AND p.kind='person' AND (a.temporary_until IS NULL OR a.temporary_until>?2)
           AND (NOT EXISTS(SELECT 1 FROM master_pilot_sender_restorations x WHERE x.principal_id=a.principal_id)
                OR EXISTS(SELECT 1 FROM master_pilot_sender_active x WHERE x.principal_id=a.principal_id AND (x.until_revoked=1 OR x.expires_at>?2)))",
        params![digest(secret.as_bytes()), now,role_mode],
        account_row,
    )
    .optional()?
    .ok_or(Error::Unauthorized)
}

impl Store {
    pub(crate) fn set_workspace_product_session(&mut self, enabled: bool) {
        self.workspace_product_session = enabled;
    }

    pub(crate) fn ensure_workbench_superadmin(&mut self, now: i64) -> Result<(), Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM workbench_accounts WHERE superadministrator=1)",
            [],
            |row| row.get::<_, bool>(0),
        )? {
            return Ok(());
        }
        let collision: Option<String> = tx
            .query_row(
                "SELECT principal_id FROM workbench_accounts WHERE username=?1",
                [SUPERADMIN],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(principal) = collision {
            // Preserve the original account, credentials, sessions and subject.
            let replacement = format!("legacy-superadmin-{}", &session_secret()?[..24]);
            tx.pragma_update(None, "defer_foreign_keys", true)?;
            tx.execute(
                "UPDATE workbench_accounts SET username=?2 WHERE username=?1",
                params![SUPERADMIN, replacement],
            )?;
            tx.execute(
                "UPDATE workbench_sessions SET username=?2 WHERE username=?1",
                params![SUPERADMIN, replacement],
            )?;
            tx.execute(
                "UPDATE workbench_login_throttle SET bucket=?2 WHERE bucket=?1",
                params!["login:superadmin", format!("login:{replacement}")],
            )?;
            record(
                &tx,
                &principal,
                &replacement,
                "reserved_name_migration",
                now,
            )?;
        }
        let principal = format!("platform-superadmin-{}", &session_secret()?[..24]);
        tx.execute(
            "INSERT INTO workspace_principals(id,kind) VALUES(?1,'person')",
            [&principal],
        )?;
        tx.execute("INSERT INTO workbench_accounts(username,principal_id,display_name,administrator,created_at,superadministrator)
                    VALUES(?1,?2,'平台超级管理员',1,?3,1)", params![SUPERADMIN,principal,now])?;
        record(
            &tx,
            "infrastructure-bootstrap",
            SUPERADMIN,
            "reserve_superadmin",
            now,
        )?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn initialize_workbench_superadmin(
        &mut self,
        material: PasswordMaterial,
        now: i64,
    ) -> Result<(), Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let changed = tx.execute(
            "UPDATE workbench_accounts SET password_salt=?1,password_hash=?2,password_rounds=?3
             WHERE superadministrator=1 AND password_hash IS NULL",
            params![material.salt, material.hash, material.rounds.get()],
        )?;
        if changed != 1 {
            return Err(Error::Conflict(
                "built-in superadmin was already initialized",
            ));
        }
        record(
            &tx,
            "infrastructure-bootstrap",
            SUPERADMIN,
            "initialize_superadmin",
            now,
        )?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn set_workbench_admin_role(
        &mut self,
        actor: &str,
        user: &str,
        admin: bool,
        now: i64,
    ) -> Result<(), Error> {
        self.check_account_administration(user, true)?;
        let user = username(user)?;
        if super::workspace_memberships::is_authoritative(&self.db)? {
            return Err(Error::Conflict("platform appointments use the membership authority"));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if tx.execute("UPDATE workbench_accounts SET administrator=?2 WHERE username=?1 AND administrator<>?2",
              params![user,admin])? == 1 {
            if super::workspace_roles::role_authority(&tx)? {
                if admin {
                    tx.execute("INSERT OR IGNORE INTO workspace_role_assignments(role_id,principal_id,assigned_by,assigned_at)
                      SELECT 'builtin:platform-admin',principal_id,?2,?3 FROM workbench_accounts WHERE username=?1",
                      params![user,actor,now])?;
                } else {
                    tx.execute("UPDATE workspace_role_assignments SET revoked_at=?2,version=version+1
                      WHERE role_id='builtin:platform-admin' AND revoked_at IS NULL
                        AND principal_id=(SELECT principal_id FROM workbench_accounts WHERE username=?1)",params![user,now])?;
                }
            }
            tx.execute("DELETE FROM workbench_sessions WHERE username=?1", [&user])?;
            record(&tx, actor, &user, if admin { "grant_admin" } else { "revoke_admin" }, now)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn check_account_administration(
        &self,
        user: &str,
        bootstrap: bool,
    ) -> Result<(), Error> {
        let user = username(user)?;
        let (protected, superadministrator): (bool, bool) = self
            .db
            .query_row(
                "SELECT administrator,superadministrator FROM workbench_accounts
                 WHERE username=?1 AND deleted_at IS NULL",
                [&user],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .ok_or(Error::NotFound)?;
        if superadministrator {
            return Err(Error::Forbidden("built-in superadmin is protected"));
        }
        if protected && !bootstrap {
            return Err(Error::Forbidden(
                "administrator changes require a superadmin",
            ));
        }
        Ok(())
    }

    pub(crate) fn workbench_identity(
        &self,
        secret: &str,
        now: i64,
    ) -> Result<AccountIdentity, Error> {
        let identity=identify_session(&self.db, secret, now)?;
        BROWSER_SYSTEM_ACTOR.with(|state| {
            if let Some(actor)=state.borrow_mut().as_mut(){
                *actor=(identity.superadministrator && !identity.password_change_required)
                    .then(||identity.principal_id.clone());
            }
        });
        Ok(identity)
    }

    pub(crate) fn touch_workbench_session(
        &self,
        secret: &str,
        now: i64,
        idle: i64,
    ) -> Result<(), Error> {
        if !valid_digest(secret) {
            return Err(Error::Unauthorized);
        }
        let changed=self.db.execute(
            "UPDATE workbench_sessions SET idle_until=MIN(expires_at,?2+?3)
             WHERE secret_sha256=?1 AND idle_until>?2 AND expires_at>?2 AND EXISTS(
               SELECT 1 FROM workbench_accounts a JOIN workspace_principals p ON p.id=a.principal_id
               WHERE a.username=workbench_sessions.username AND a.active=1 AND p.active=1 AND p.kind='person')",
            params![digest(secret.as_bytes()),now,idle],
        )?;
        if changed == 1 {
            Ok(())
        } else {
            Err(Error::Unauthorized)
        }
    }

    pub(crate) fn provision_workbench_account(
        &mut self,
        admin: &str,
        input: ProvisionAccount,
        now: i64,
    ) -> Result<AccountInvitation, Error> {
        let user = username(&input.username)?;
        if user == SUPERADMIN {
            return Err(Error::Conflict("built-in superadmin name is reserved"));
        }
        if !valid_text(&input.display_name, 128)
            || !valid_text(&input.principal_id, 128)
            || input.display_name.chars().any(char::is_control)
        {
            return Err(Error::BadRequest(
                "a verified name and principal are required",
            ));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if input.administrator && super::workspace_roles::role_authority(&tx)? {
            return Err(Error::BadRequest("invite first, then assign the administrator role"));
        }
        let kind: Option<String> = tx
            .query_row(
                "SELECT kind FROM workspace_principals WHERE id=?1",
                [&input.principal_id],
                |r| r.get(0),
            )
            .optional()?;
        if kind.as_deref().is_some_and(|kind| kind != "person") {
            return Err(Error::Conflict("account requires a person principal"));
        }
        if tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM workbench_accounts WHERE username=?1 OR principal_id=?2)",
            params![user, input.principal_id],
            |r| r.get::<_, bool>(0),
        )? {
            return Err(Error::Conflict(
                "account or principal is already registered",
            ));
        }
        tx.execute("INSERT INTO workspace_principals(id,kind) VALUES(?1,'person') ON CONFLICT(id) DO NOTHING",
            [&input.principal_id])?;
        tx.execute("INSERT INTO workbench_accounts(username,principal_id,display_name,administrator,created_at)
            VALUES(?1,?2,?3,?4,?5)",params![user,input.principal_id,input.display_name,input.administrator,now])?;
        let invitation = write_invitation(&tx, user, now, 24 * 3600)?;
        record(&tx, admin, &invitation.username, "provision", now)?;
        tx.commit()?;
        Ok(invitation)
    }

    pub(crate) fn allow_workbench_entry(
        &mut self,
        purpose: &str,
        user: &str,
        now: i64,
    ) -> Result<bool, Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "DELETE FROM workbench_login_throttle WHERE until<=?1",
            [now],
        )?;
        let service_limit = if purpose == "login" { 120 } else { 60 };
        let admitted = !throttle(&tx, &format!("{purpose}:*"), service_limit, now + 60)?
            && !throttle(&tx, &format!("{purpose}:{user}"), 5, now + 900)?;
        tx.commit()?;
        Ok(admitted)
    }

    pub(crate) fn request_email_binding(
        &mut self,
        secret: &str,
        material: PasswordMaterial,
        email: String,
        now: i64,
    ) -> Result<Option<EmailLink>, Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let actor = identify_session(&tx, secret, now)?;
        let unchanged: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM workbench_accounts
            WHERE username=?1 AND password_salt=?2 AND password_hash=?3 AND password_rounds=?4)",
            params![
                actor.username,
                material.salt,
                material.hash,
                material.rounds.get()
            ],
            |r| r.get(0),
        )?;
        if !unchanged || actor.password_change_required {
            return Err(Error::Unauthorized);
        }
        let result = issue_email_link(&tx, &actor.username, email, "verify", now)?;
        tx.commit()?;
        Ok(result)
    }

    pub(crate) fn confirm_email_binding(&mut self, token: &str, now: i64) -> Result<(), Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (user, principal, email) = email_link_user(&tx, token, "verify", now)?;
        if tx.execute(
            "UPDATE workbench_accounts SET verified_email=?2 WHERE username=?1 AND NOT EXISTS(
            SELECT 1 FROM workbench_accounts WHERE verified_email=?2 AND username<>?1)",
            params![user, email],
        )? != 1
        {
            return Err(Error::Unauthorized);
        }
        tx.execute(
            "DELETE FROM workbench_email_links WHERE username=?1",
            [&user],
        )?;
        record(&tx, &principal, &user, "verify_email", now)?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn request_email_reset(
        &mut self,
        email: String,
        now: i64,
    ) -> Result<Option<EmailLink>, Error> {
        let bucket = digest(email.as_bytes());
        if !self.allow_workbench_entry("email-reset", &bucket, now)? {
            return Ok(None);
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let user:Option<String>=tx.query_row("SELECT a.username FROM workbench_accounts a
            JOIN workspace_principals p ON p.id=a.principal_id WHERE a.verified_email=?1 AND a.active=1 AND p.active=1
            AND a.password_hash IS NOT NULL",[&email],|r|r.get(0)).optional()?;
        let link = match user {
            Some(user) => issue_email_link(&tx, &user, email, "reset", now)?,
            None => None,
        };
        tx.commit()?;
        Ok(link)
    }

    pub(crate) fn email_reset_material(
        &self,
        token: &str,
        now: i64,
    ) -> Result<Option<PasswordMaterial>, Error> {
        let (user, _, _) = email_link_user(&self.db, token, "reset", now)?;
        self.workbench_password_material(&user)
    }

    pub(crate) fn discard_email_link(&self, token: &str) -> Result<(), Error> {
        self.db.execute(
            "DELETE FROM workbench_email_links WHERE digest=?1",
            [digest(token.as_bytes())],
        )?;
        Ok(())
    }

    pub(crate) fn change_workbench_password(
        &mut self,
        token: &str,
        material: PasswordMaterial,
        now: i64,
        temporary: bool,
    ) -> Result<(), Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (user, principal, action) = if temporary {
            let actor = identify_session(&tx, token, now)?;
            if !actor.password_change_required {
                return Err(Error::Unauthorized);
            }
            (
                actor.username,
                actor.principal_id,
                "change_temporary_password",
            )
        } else {
            let (user, principal, _) = email_link_user(&tx, token, "reset", now)?;
            (user, principal, "reset_password_by_email")
        };
        tx.execute("UPDATE workbench_accounts SET password_salt=?2,password_hash=?3,password_rounds=?4,
            temporary_until=NULL,temporary_used=0,invitation_sha256=NULL,invitation_expires_at=NULL WHERE username=?1",
            params![user,material.salt,material.hash,material.rounds.get()])?;
        revoke_account_auth(&tx, &user)?;
        record(&tx, &principal, &user, action, now)?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn workbench_accounts(&self, search: &str) -> Result<Vec<serde_json::Value>, Error> {
        self.workbench_account_rows(search, false)
    }

    pub(crate) fn workbench_account_detail(&self, user: &str) -> Result<serde_json::Value, Error> {
        self.workbench_account_rows(&username(user)?, true)?.pop().ok_or(Error::NotFound)
    }

    fn workbench_account_rows(&self, search: &str, exact: bool) -> Result<Vec<serde_json::Value>, Error> {
        let role_mode = super::workspace_roles::role_authority(&self.db)?;
        let mut q=self.db.prepare("SELECT a.username,a.display_name,a.principal_id,a.administrator,a.active,
            a.password_hash IS NOT NULL,a.superadministrator,
            CASE WHEN ?1 THEN EXISTS(SELECT 1 FROM workspace_role_permissions r
                WHERE r.principal_id=a.principal_id AND r.workspace_id IS NULL AND r.action='platform.access.manage')
                ELSE a.administrator END,
            CASE WHEN ?3 THEN a.verified_email END, CASE WHEN ?3 THEN a.created_at END
            FROM workbench_accounts a WHERE a.deleted_at IS NULL AND
                ((?3 AND a.username=?2) OR (NOT ?3 AND
                (?2='' OR instr(lower(a.username),lower(?2))>0
                OR instr(lower(a.display_name),lower(?2))>0 OR instr(lower(COALESCE(a.verified_email,'')),lower(?2))>0)))
            ORDER BY a.username LIMIT 500")?;
        let rows=q.query_map(params![role_mode,search,exact],|r|{
            let mut account=serde_json::json!({
                "username":r.get::<_,String>(0)?,"display_name":r.get::<_,String>(1)?,"principal_id":r.get::<_,String>(2)?,
                "administrator":r.get::<_,bool>(3)?,"active":r.get::<_,bool>(4)?,"activated":r.get::<_,bool>(5)?,
                "superadministrator":r.get::<_,bool>(6)?,"effective_administrator":r.get::<_,bool>(7)?
            });
            if exact {
                account["verified_email"]=serde_json::json!(r.get::<_,Option<String>>(8)?);
                account["created_at"]=serde_json::json!(r.get::<_,i64>(9)?);
            }
            Ok(account)
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub(crate) fn reset_workbench_account(
        &mut self,
        admin: &str,
        user: &str,
        now: i64,
        material: PasswordMaterial,
        temporary_password: String,
    ) -> Result<TemporaryPassword, Error> {
        let user = username(user)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let expires_at = now + 1800;
        if tx.execute(
            "UPDATE workbench_accounts SET password_salt=?2,password_hash=?3,password_rounds=?4,
            temporary_until=?5,temporary_used=0,invitation_sha256=NULL,invitation_expires_at=NULL
            WHERE username=?1 AND active=1 AND superadministrator=0 AND password_hash IS NOT NULL",
            params![
                user,
                material.salt,
                material.hash,
                material.rounds.get(),
                expires_at
            ],
        )? != 1
        {
            return Err(Error::Conflict(
                "only active opened accounts can use a temporary password",
            ));
        }
        revoke_account_auth(&tx, &user)?;
        record(&tx, admin, &user, "reset_to_temporary_password", now)?;
        tx.commit()?;
        Ok(TemporaryPassword {
            username: user,
            temporary_password,
            expires_at,
        })
    }

    pub(crate) fn reissue_workbench_invitation(
        &mut self,
        admin: &str,
        user: &str,
        now: i64,
    ) -> Result<AccountInvitation, Error> {
        let user = username(user)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let pending: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM workbench_accounts
            WHERE username=?1 AND active=1 AND password_hash IS NULL AND superadministrator=0)",
            [&user],
            |r| r.get(0),
        )?;
        if !pending {
            return Err(Error::Conflict("only pending invitations can be reissued"));
        }
        let invitation = write_invitation(&tx, user, now, 86400)?;
        record(&tx, admin, &invitation.username, "reissue_invitation", now)?;
        tx.commit()?;
        Ok(invitation)
    }

    pub(crate) fn set_workbench_account_active(
        &mut self,
        admin: &str,
        user: &str,
        active: bool,
        now: i64,
    ) -> Result<(), Error> {
        let user = username(user)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !active {
            let principal: String=tx.query_row("SELECT principal_id FROM workbench_accounts WHERE username=?1",[&user],|r|r.get(0))
                .optional()?.ok_or(Error::NotFound)?;
            super::workspace_memberships::guard_account_disablement(&tx,&principal)?;
        }
        if tx.execute(
            "UPDATE workbench_accounts SET active=?2,
              invitation_sha256=CASE WHEN ?2 THEN invitation_sha256 END,
              invitation_expires_at=CASE WHEN ?2 THEN invitation_expires_at END
              WHERE username=?1 AND deleted_at IS NULL",
            params![user, active],
        )? != 1
        {
            return Err(Error::NotFound);
        }
        if !active {
            revoke_account_auth(&tx, &user)?;
            let principal: String=tx.query_row("SELECT principal_id FROM workbench_accounts WHERE username=?1",[&user],|row|row.get(0))?;
            super::workspace_delegation::invalidate_user_mcp(&tx,&principal,now)?;
            tx.execute("UPDATE workbench_accounts SET temporary_used=1 WHERE username=?1 AND temporary_until IS NOT NULL",[&user])?;
        }
        record(
            &tx,
            admin,
            &user,
            if active { "enable" } else { "disable" },
            now,
        )?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn delete_workbench_account(
        &mut self,
        actor: &str,
        user: &str,
        expected_active: bool,
        now: i64,
    ) -> Result<(), Error> {
        let user = username(user)?;
        let tx = self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (principal, protected, active, deleted): (String, bool, bool, bool) = tx.query_row(
            "SELECT principal_id,superadministrator,active,deleted_at IS NOT NULL
             FROM workbench_accounts WHERE username=?1",
            [&user],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        ).optional()?.ok_or(Error::NotFound)?;
        if protected || principal == actor {
            return Err(Error::Forbidden("this account cannot be deleted"));
        }
        if deleted {
            return Ok(());
        }
        if active != expected_active {
            return Err(Error::Conflict("account status changed"));
        }
        super::workspace_memberships::guard_account_disablement(&tx, &principal)?;
        tx.execute(
            "UPDATE workbench_accounts SET active=0,deleted_at=?2,invitation_sha256=NULL,
             invitation_expires_at=NULL,password_salt=NULL,password_hash=NULL,password_rounds=NULL,
             temporary_until=NULL,temporary_used=1 WHERE username=?1",
            params![user, now],
        )?;
        revoke_account_auth(&tx, &user)?;
        super::workspace_delegation::invalidate_user_mcp(&tx, &principal, now)?;
        tx.execute(
            "UPDATE workspace_access_tokens SET active=0 WHERE active=1 AND EXISTS(
             SELECT 1 FROM workspace_identities i WHERE i.principal_id=?1
             AND (i.channel,i.issuer,i.tenant,i.subject)=
                 (workspace_access_tokens.channel,workspace_access_tokens.issuer,workspace_access_tokens.tenant,workspace_access_tokens.subject))",
            [&principal],
        )?;
        tx.execute("UPDATE workspace_principals SET active=0 WHERE id=?1", [&principal])?;
        tx.execute("UPDATE workspace_identities SET active=0 WHERE principal_id=?1 AND active=1", [&principal])?;
        super::trusted_channel_identities::unlink_account_identities(&tx, &principal, actor, now)?;
        record(&tx, actor, &user, "delete", now)?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn check_workbench_activation(&self, code: &str, now: i64) -> Result<(), Error> {
        if !valid_digest(code) {
            return Err(Error::Unauthorized);
        }
        if self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM workbench_accounts a JOIN workspace_principals p ON p.id=a.principal_id
              WHERE a.invitation_sha256=?1 AND a.invitation_expires_at>?2 AND a.active=1 AND p.active=1)",
            params![digest(code.as_bytes()),now],|r|r.get::<_,bool>(0),
        )? {Ok(())} else {Err(Error::Unauthorized)}
    }

    pub(crate) fn activate_workbench_account(
        &mut self,
        code: &str,
        material: PasswordMaterial,
        now: i64,
    ) -> Result<(), Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let hash = digest(code.as_bytes());
        let (user,principal):(String,String)=tx.query_row(
            "SELECT a.username,a.principal_id FROM workbench_accounts a JOIN workspace_principals p ON p.id=a.principal_id
             WHERE invitation_sha256=?1 AND invitation_expires_at>?2 AND a.active=1 AND p.active=1",
            params![hash,now],|r|Ok((r.get(0)?,r.get(1)?)),
        ).optional()?.ok_or(Error::Unauthorized)?;
        tx.execute(
            "UPDATE workbench_accounts SET password_salt=?2,password_hash=?3,password_rounds=?4,
             invitation_sha256=NULL,invitation_expires_at=NULL WHERE username=?1",
            params![user, material.salt, material.hash, material.rounds.get()],
        )?;
        tx.execute("DELETE FROM workbench_sessions WHERE username=?1", [&user])?;
        record(&tx, &principal, &user, "activate", now)?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn workbench_login_material(
        &mut self,
        user: &str,
        now: i64,
    ) -> Result<Option<PasswordMaterial>, Error> {
        if !self.allow_workbench_entry("login", user, now)? {
            return Err(Error::Unauthorized);
        }
        self.workbench_password_material(user)
    }

    pub(crate) fn workbench_password_material(
        &self,
        user: &str,
    ) -> Result<Option<PasswordMaterial>, Error> {
        let raw: Option<(Vec<u8>, Vec<u8>, u32)> = self
            .db
            .query_row(
                "SELECT a.password_salt,a.password_hash,a.password_rounds FROM workbench_accounts a
              JOIN workspace_principals p ON p.id=a.principal_id WHERE a.username=?1
              AND a.active=1 AND p.active=1 AND a.password_hash IS NOT NULL",
                [user],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        Ok(raw.and_then(|(salt, hash, rounds)| {
            Some(PasswordMaterial {
                salt,
                hash,
                rounds: NonZeroU32::new(rounds)?,
            })
        }))
    }

    pub(crate) fn issue_workbench_session(
        &mut self,
        user: &str,
        material: PasswordMaterial,
        previous: Option<&str>,
        now: i64,
        idle: i64,
        absolute: i64,
    ) -> Result<(String, AccountIdentity), Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let actor=tx.query_row(
            "SELECT a.username,a.display_name,a.principal_id,a.administrator,a.superadministrator,a.temporary_until IS NOT NULL,a.verified_email FROM workbench_accounts a
             JOIN workspace_principals p ON p.id=a.principal_id WHERE a.username=?1
             AND a.password_hash=?2 AND a.password_salt=?3 AND a.password_rounds=?4 AND a.active=1 AND p.active=1
             AND (a.temporary_until IS NULL OR (a.temporary_until>?5 AND a.temporary_used=0))
             AND (NOT EXISTS(SELECT 1 FROM master_pilot_sender_restorations x WHERE x.principal_id=a.principal_id)
                  OR EXISTS(SELECT 1 FROM master_pilot_sender_active x WHERE x.principal_id=a.principal_id AND (x.until_revoked=1 OR x.expires_at>?5)))",
            params![user,material.hash,material.salt,material.rounds.get(),now],account_row,
        ).optional()?.ok_or(Error::Unauthorized)?;
        if actor.password_change_required {
            tx.execute(
                "UPDATE workbench_accounts SET temporary_used=1 WHERE username=?1",
                [user],
            )?;
        }
        let secret = session_secret()?;
        if let Some(previous) = previous {
            tx.execute(
                "DELETE FROM workbench_sessions WHERE secret_sha256=?1",
                [digest(previous.as_bytes())],
            )?;
        }
        tx.execute(
            "DELETE FROM workbench_sessions WHERE expires_at<=?1 OR idle_until<=?1",
            [now],
        )?;
        tx.execute(
            "INSERT INTO workbench_sessions VALUES(?1,?2,?3,?4,?5)",
            params![
                digest(secret.as_bytes()),
                user,
                now,
                now + idle.min(absolute),
                now + absolute
            ],
        )?;
        tx.execute(
            "DELETE FROM workbench_login_throttle WHERE bucket=?1",
            [format!("login:{user}")],
        )?;
        record(&tx, &actor.principal_id, user, "login", now)?;
        let actor = identify_session(&tx, &secret, now)?;
        tx.commit()?;
        Ok((secret, actor))
    }

    pub(crate) fn end_workbench_session(&mut self, secret: &str, now: i64) -> Result<(), Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Ok(actor) = identify_session(&tx, secret, now) {
            record(&tx, &actor.principal_id, &actor.username, "logout", now)?;
        }
        tx.execute(
            "DELETE FROM workbench_sessions WHERE secret_sha256=?1",
            [digest(secret.as_bytes())],
        )?;
        tx.commit()?;
        Ok(())
    }
}

fn throttle(db: &Connection, bucket: &str, maximum: i64, until: i64) -> Result<bool, Error> {
    let hits: i64 = db.query_row(
        "INSERT INTO workbench_login_throttle(bucket,hits,until) VALUES(?1,1,?2)
         ON CONFLICT(bucket) DO UPDATE SET hits=MIN(hits+1,?3) RETURNING hits",
        params![bucket, until, maximum + 1],
        |r| r.get(0),
    )?;
    Ok(hits > maximum)
}
