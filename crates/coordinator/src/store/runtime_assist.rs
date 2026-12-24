//! P1 Runtime Assist & Test Identity Management v1.0 (Light Delivery).
//! - Workspace test identities with DPAPI-sealed credentials (zero plaintext in SQLite/API/logs)
//! - Project-level references & default bindings (no secret duplication)
//! - Runtime login assist requests with optimistic concurrency, temporary credential destruction,
//!   and runner-authenticated single-attempt credential leasing.

use ring::rand::{SecureRandom, SystemRandom};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    Error, Store,
    managed_credentials::{HostSecret, host_protect},
};

const SECRET_PREFIX: &str = "ra-dpapi-v1:";

fn new_uuid_v4() -> Result<String, Error> {
    let mut b = [0_u8; 16];
    SystemRandom::new()
        .fill(&mut b)
        .map_err(|_| Error::Internal("random generator unavailable".into()))?;
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    Ok(format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    ))
}

fn new_secret_ref() -> Result<String, Error> {
    let mut nonce = [0_u8; 16];
    SystemRandom::new()
        .fill(&mut nonce)
        .map_err(|_| Error::Conflict("host credential storage is unavailable"))?;
    let hex: String = nonce.iter().map(|b| format!("{b:02x}")).collect();
    Ok(format!("{SECRET_PREFIX}{hex}"))
}

fn seal_credential_payload(
    db: &Connection,
    username: &str,
    password: &str,
    now: i64,
) -> Result<String, Error> {
    let u = username.trim();
    if u.is_empty()
        || u.len() > 256
        || u.chars().any(char::is_control)
        || password.is_empty()
        || password.len() > 2048
        || password.chars().any(char::is_control)
    {
        return Err(Error::BadRequest("invalid test identity credential"));
    }
    let reference = new_secret_ref()?;
    let payload = json!({"username": u, "password": password}).to_string();
    let plain = [reference.as_bytes(), b"\0", payload.as_bytes()].concat();
    let blob = host_protect(&plain, false)?;
    db.execute(
        "INSERT INTO runtime_assist_sealed_secrets(reference, ciphertext, created_at) VALUES(?1, ?2, ?3)",
        params![reference, blob, now],
    )?;
    Ok(reference)
}

fn unseal_credential_payload(db: &Connection, reference: &str) -> Result<(String, String), Error> {
    let blob: Vec<u8> = db
        .query_row(
            "SELECT ciphertext FROM runtime_assist_sealed_secrets WHERE reference = ?1",
            [reference],
            |r| r.get(0),
        )
        .optional()?
        .ok_or(Error::Conflict("sealed credential unavailable"))?;
    let plain = HostSecret::from_bytes(host_protect(&blob, true)?);
    let raw = plain
        .as_bytes()
        .strip_prefix(reference.as_bytes())
        .and_then(|v| v.strip_prefix(&[0]))
        .ok_or(Error::Conflict("sealed credential integrity mismatch"))?;
    let parsed: Value = serde_json::from_slice(raw)
        .map_err(|_| Error::Conflict("sealed credential payload corrupted"))?;
    let username = parsed["username"]
        .as_str()
        .ok_or(Error::Conflict("missing username in sealed credential"))?
        .to_owned();
    let password = parsed["password"]
        .as_str()
        .ok_or(Error::Conflict("missing password in sealed credential"))?
        .to_owned();
    Ok((username, password))
}

fn destroy_sealed_secret(db: &Connection, reference: &str) -> Result<(), Error> {
    db.execute(
        "DELETE FROM runtime_assist_sealed_secrets WHERE reference = ?1",
        [reference],
    )?;
    Ok(())
}

pub(crate) fn mask_username(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "—".to_owned();
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 2 {
        return format!("{}*", chars[0]);
    }
    if chars.len() <= 4 {
        return format!("{}**{}", chars[0], chars[chars.len() - 1]);
    }
    let prefix: String = chars.iter().take(2).collect();
    let suffix: String = chars.iter().rev().take(2).rev().collect();
    format!("{prefix}***{suffix}")
}

fn normalize_origin(raw: &str) -> Result<String, Error> {
    let parsed = reqwest::Url::parse(raw.trim())
        .map_err(|_| Error::BadRequest("invalid URL or origin"))?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err(Error::BadRequest("origin must use http or https with host"));
    }
    Ok(parsed.origin().ascii_serialization())
}

fn normalize_origins(login_url: &str, origins: &[String]) -> Result<(String, Vec<String>), Error> {
    let login_origin = normalize_origin(login_url)?;
    let mut out = Vec::new();
    for item in origins {
        let o = normalize_origin(item)?;
        if !out.contains(&o) {
            out.push(o);
        }
    }
    if !out.contains(&login_origin) {
        out.insert(0, login_origin.clone());
    }
    Ok((login_origin, out))
}

pub(crate) fn origin_allowed(allowed_origins_json: &str, target_origin: &str) -> bool {
    let Ok(target) = normalize_origin(target_origin) else {
        return false;
    };
    serde_json::from_str::<Vec<String>>(allowed_origins_json)
        .unwrap_or_default()
        .iter()
        .any(|item| item == &target)
}

#[derive(Debug, Deserialize)]
pub struct CreateIdentityInput {
    pub alias: String,
    pub target_system: String,
    pub environment: String,
    pub login_url: String,
    #[serde(default)]
    pub allowed_origins: Vec<String>,
    pub business_role: String,
    #[serde(default = "default_auth_method")]
    pub auth_method: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub password: String,
    #[serde(default)]
    pub usage_notes: String,
}

fn default_auth_method() -> String {
    "password".to_owned()
}

#[derive(Debug, Deserialize)]
pub struct UpdateIdentityInput {
    pub action: String, // "update" | "disable" | "restore" | "remove"
    pub expected_version: i64,
    pub alias: Option<String>,
    pub target_system: Option<String>,
    pub environment: Option<String>,
    pub login_url: Option<String>,
    pub allowed_origins: Option<Vec<String>>,
    pub business_role: Option<String>,
    pub username: Option<String>,
    pub password: Option<String>,
    pub usage_notes: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ProjectBindingInput {
    pub action: String, // "bind" | "set_default" | "clear_default" | "unbind"
    pub identity_id: String,
    pub environment: Option<String>,
    pub business_role: Option<String>,
    #[serde(default)]
    pub is_default: bool,
}

#[derive(Debug, Deserialize)]
pub struct CreateAssistInput {
    pub task_id: i64,
    #[serde(default = "default_activity")]
    pub activity_id: String,
    #[serde(default = "default_kind")]
    pub kind: String,
    pub target_url: String,
    #[serde(default)]
    pub required_role: String,
    #[serde(default)]
    pub affected_summary: String,
    #[serde(default)]
    pub source_attempt_id: Option<i64>,
    #[serde(default)]
    pub affinity_node_id: Option<String>,
    #[serde(default)]
    pub checkpoint_json: Option<String>,
}

fn default_activity() -> String {
    "default".to_owned()
}
fn default_kind() -> String {
    "login".to_owned()
}

#[derive(Debug, Deserialize)]
pub struct ResolveAssistInput {
    pub expected_version: i64,
    pub mode: String, // "existing_identity" | "temporary_credential" | "manual_takeover" | "provide_material" | "provide_decision" | "skip"
    pub identity_id: Option<String>,
    pub username: Option<String>,
    pub password: Option<String>,
    pub note: Option<String>,
    #[serde(default)]
    pub affinity_node_id: Option<String>,
    #[serde(default)]
    pub save_for_reuse: bool,
    #[serde(default)]
    pub alias: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct LeaseCredentialInput {
    pub task_id: i64,
    pub generation: i64,
    pub target_origin: String,
    #[allow(dead_code)]
    pub target_url: Option<String>,
    pub required_role: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct ReportAssistInput {
    pub task_id: i64,
    pub generation: i64,
    pub event: String, // "login_required" | "login_verified" | "login_failed" | "interrupted"
    pub target_url: String,
    pub assist_id: Option<String>,
    pub identity_id: Option<String>,
    pub summary: Option<String>,
}

fn root_task_id(db: &Connection, task_id: i64) -> Result<i64, Error> {
    Ok(db
        .query_row(
            "SELECT parent_task_id FROM task_lifecycle_exclusive_children WHERE child_task_id = ?1 LIMIT 1",
            [task_id],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
        .unwrap_or(task_id))
}

impl Store {
    pub fn authorize_runtime_assist_scope(
        &self,
        account: &super::workbench_accounts::AccountIdentity,
        workspace_id: &str,
        manage_identities: bool,
    ) -> Result<(), Error> {
        if account.superadministrator || account.administrator {
            return Ok(());
        }
        let allowed: bool = if manage_identities {
            self.db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM workspace_memberships
                     WHERE workspace_id=?1 AND principal_id=?2 AND status='active' AND role IN ('admin','owner','editor'))",
                    params![workspace_id, account.principal_id],
                    |r| r.get(0),
                )
                .unwrap_or(false)
        } else {
            self.db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM workspace_memberships
                     WHERE workspace_id=?1 AND principal_id=?2 AND status='active')
                     OR EXISTS(SELECT 1 FROM effective_workspace_permissions
                     WHERE workspace_id=?1 AND principal_id=?2 AND active=1)",
                    params![workspace_id, account.principal_id],
                    |r| r.get(0),
                )
                .unwrap_or(false)
        };
        if allowed {
            Ok(())
        } else {
            Err(Error::Forbidden("insufficient workspace permission for test identity or runtime assist"))
        }
    }

    pub fn assist_workspace_id(&self, assist_id: &str) -> Result<String, Error> {
        self.db
            .query_row(
                "SELECT workspace_id FROM runtime_assist_requests WHERE id=?1",
                [assist_id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(Error::NotFound)
    }

    pub fn task_workspace_id(&self, task_id: i64) -> Result<String, Error> {
        let root = root_task_id(&self.db, task_id)?;
        self.db
            .query_row(
                "SELECT workspace_id FROM task_scopes WHERE task_id=?1",
                [root],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(Error::NotFound)
    }

    pub fn list_workspace_test_identities(&self, workspace_id: &str) -> Result<Value, Error> {
        let mut stmt = self.db.prepare(
            "SELECT i.id, i.workspace_id, i.alias, i.target_system, i.environment, i.login_url,
                    i.allowed_origins, i.business_role, i.auth_method, i.username_masked,
                    i.usage_notes, i.status, i.verification_state, i.verified_at,
                    i.verification_note, i.version, i.created_by, i.created_at, i.updated_at,
                    (SELECT COUNT(*) FROM project_test_identity_bindings b WHERE b.identity_id = i.id) AS ref_count
             FROM workspace_test_identities i
             WHERE i.workspace_id = ?1 AND i.status <> 'removed'
             ORDER BY (i.status <> 'active'), i.updated_at DESC, i.alias ASC",
        )?;
        let items = stmt
            .query_map([workspace_id], |r| {
                let origins_raw: String = r.get(6)?;
                let origins: Value =
                    serde_json::from_str(&origins_raw).unwrap_or_else(|_| json!([]));
                Ok(json!({
                    "id": r.get::<_, String>(0)?,
                    "workspace_id": r.get::<_, String>(1)?,
                    "alias": r.get::<_, String>(2)?,
                    "target_system": r.get::<_, String>(3)?,
                    "environment": r.get::<_, String>(4)?,
                    "login_url": r.get::<_, String>(5)?,
                    "allowed_origins": origins,
                    "business_role": r.get::<_, String>(7)?,
                    "auth_method": r.get::<_, String>(8)?,
                    "username_masked": r.get::<_, String>(9)?,
                    "usage_notes": r.get::<_, String>(10)?,
                    "status": r.get::<_, String>(11)?,
                    "verification_state": r.get::<_, String>(12)?,
                    "verified_at": r.get::<_, Option<i64>>(13)?,
                    "verification_note": r.get::<_, Option<String>>(14)?,
                    "version": r.get::<_, i64>(15)?,
                    "created_by": r.get::<_, String>(16)?,
                    "created_at": r.get::<_, i64>(17)?,
                    "updated_at": r.get::<_, i64>(18)?,
                    "reference_count": r.get::<_, i64>(19)?,
                }))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(json!({"workspace_id": workspace_id, "items": items}))
    }

    pub fn create_workspace_test_identity(
        &mut self,
        workspace_id: &str,
        actor: &str,
        input: CreateIdentityInput,
        now: i64,
    ) -> Result<Value, Error> {
        let alias = input.alias.trim();
        let target_system = input.target_system.trim();
        let environment = input.environment.trim();
        let business_role = input.business_role.trim();
        if alias.is_empty()
            || target_system.is_empty()
            || environment.is_empty()
            || business_role.is_empty()
        {
            return Err(Error::BadRequest(
                "alias, target_system, environment, and business_role are required",
            ));
        }
        if !matches!(input.auth_method.as_str(), "password" | "manual_takeover") {
            return Err(Error::BadRequest("unsupported auth_method"));
        }
        let (_, allowed_origins) = normalize_origins(&input.login_url, &input.allowed_origins)?;
        let tx = self.db.transaction()?;
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM workspace_test_identities WHERE workspace_id=?1 AND alias=?2 AND status<>'removed')",
            params![workspace_id, alias],
            |r| r.get(0),
        )?;
        if exists {
            return Err(Error::Conflict("identity alias already exists in workspace"));
        }
        let (username_masked, secret_ref) = if input.auth_method == "password" {
            let sref = seal_credential_payload(&tx, &input.username, &input.password, now)?;
            (mask_username(&input.username), Some(sref))
        } else {
            ("人工接管".to_owned(), None)
        };
        let id = new_uuid_v4()?;
        tx.execute(
            "INSERT INTO workspace_test_identities(
                id, workspace_id, alias, target_system, environment, login_url, allowed_origins,
                business_role, auth_method, username_masked, secret_ref, usage_notes,
                status, verification_state, version, created_by, created_at, updated_at
            ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,'active','unverified',1,?13,?14,?14)",
            params![
                id,
                workspace_id,
                alias,
                target_system,
                environment,
                input.login_url.trim(),
                serde_json::to_string(&allowed_origins)?,
                business_role,
                input.auth_method,
                username_masked,
                secret_ref,
                input.usage_notes.trim(),
                actor,
                now
            ],
        )?;
        tx.commit()?;
        Ok(json!({
            "id": id,
            "workspace_id": workspace_id,
            "alias": alias,
            "username_masked": username_masked,
            "status": "active",
            "verification_state": "unverified",
            "version": 1,
        }))
    }

    pub fn update_workspace_test_identity(
        &mut self,
        workspace_id: &str,
        identity_id: &str,
        _actor: &str,
        input: UpdateIdentityInput,
        now: i64,
    ) -> Result<Value, Error> {
        let tx = self.db.transaction()?;
        let row: Option<(String, String, String, String, String, String, String, Option<String>, i64)> = tx
            .query_row(
                "SELECT alias, target_system, environment, login_url, allowed_origins, business_role, auth_method, secret_ref, version
                 FROM workspace_test_identities
                 WHERE id = ?1 AND workspace_id = ?2 AND status <> 'removed'",
                params![identity_id, workspace_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?)),
            )
            .optional()?;
        let Some((cur_alias, cur_sys, cur_env, cur_url, cur_origins, cur_role, auth_method, cur_secret, cur_ver)) = row else {
            return Err(Error::NotFound);
        };
        if cur_ver != input.expected_version {
            return Err(Error::Conflict("identity version conflict, refresh and retry"));
        }
        match input.action.as_str() {
            "disable" => {
                tx.execute(
                    "UPDATE workspace_test_identities SET status='disabled', version=version+1, updated_at=?1 WHERE id=?2",
                    params![now, identity_id],
                )?;
            }
            "restore" => {
                tx.execute(
                    "UPDATE workspace_test_identities SET status='active', version=version+1, updated_at=?1 WHERE id=?2",
                    params![now, identity_id],
                )?;
            }
            "remove" => {
                let refs: i64 = tx.query_row(
                    "SELECT COUNT(*) FROM project_test_identity_bindings WHERE identity_id=?1",
                    [identity_id],
                    |r| r.get(0),
                )?;
                if refs > 0 {
                    return Err(Error::Conflict("identity is still referenced by projects; unbind first"));
                }
                tx.execute(
                    "UPDATE workspace_test_identities SET status='removed', secret_ref=NULL, version=version+1, updated_at=?1 WHERE id=?2",
                    params![now, identity_id],
                )?;
                if let Some(sref) = cur_secret {
                    destroy_sealed_secret(&tx, &sref)?;
                }
            }
            "update" => {
                let alias = input.alias.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(&cur_alias);
                let target_system = input.target_system.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(&cur_sys);
                let environment = input.environment.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(&cur_env);
                let login_url = input.login_url.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(&cur_url);
                let business_role = input.business_role.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(&cur_role);
                let existing_origins: Vec<String> = serde_json::from_str(&cur_origins).unwrap_or_default();
                let (_, origins) = normalize_origins(login_url, input.allowed_origins.as_deref().unwrap_or(&existing_origins))?;
                let mut new_secret = cur_secret.clone();
                let mut new_masked: Option<String> = None;
                let mut rotated = false;
                if auth_method == "password" {
                    let supplied_u = input.username.as_deref().map(str::trim).filter(|s| !s.is_empty());
                    let supplied_p = input.password.as_deref().filter(|s| !s.is_empty());
                    if supplied_u.is_some() || supplied_p.is_some() {
                        let (old_u, old_p) = match cur_secret.as_deref() {
                            Some(r) => unseal_credential_payload(&tx, r)?,
                            None => (String::new(), String::new()),
                        };
                        let next_u = supplied_u.unwrap_or(&old_u);
                        let next_p = supplied_p.unwrap_or(&old_p);
                        let sref = seal_credential_payload(&tx, next_u, next_p, now)?;
                        new_secret = Some(sref);
                        new_masked = Some(mask_username(next_u));
                        rotated = true;
                    }
                }
                tx.execute(
                    "UPDATE workspace_test_identities
                     SET alias=?1, target_system=?2, environment=?3, login_url=?4, allowed_origins=?5,
                         business_role=?6, secret_ref=?7, username_masked=COALESCE(?8, username_masked),
                         usage_notes=COALESCE(?9, usage_notes),
                         verification_state=CASE WHEN ?10 THEN 'unverified' ELSE verification_state END,
                         version=version+1, updated_at=?11
                     WHERE id=?12",
                    params![
                        alias,
                        target_system,
                        environment,
                        login_url,
                        serde_json::to_string(&origins)?,
                        business_role,
                        new_secret,
                        new_masked,
                        input.usage_notes.as_deref().map(str::trim),
                        rotated,
                        now,
                        identity_id
                    ],
                )?;
                if rotated {
                    if let Some(old_ref) = cur_secret {
                        destroy_sealed_secret(&tx, &old_ref)?;
                    }
                }
            }
            _ => return Err(Error::BadRequest("unsupported identity action")),
        }
        tx.commit()?;
        Ok(json!({"id": identity_id, "version": cur_ver + 1, "action": input.action}))
    }

    pub fn list_project_test_identities(
        &self,
        workspace_id: &str,
        project_id: &str,
    ) -> Result<Value, Error> {
        let mut stmt = self.db.prepare(
            "SELECT b.identity_id, b.environment, b.business_role, b.is_default, b.bound_by, b.bound_at,
                    i.alias, i.target_system, i.login_url, i.allowed_origins, i.auth_method,
                    i.username_masked, i.status, i.verification_state, i.verified_at
             FROM project_test_identity_bindings b
             JOIN workspace_test_identities i ON i.id = b.identity_id
             WHERE b.workspace_id = ?1 AND b.project_id = ?2
             ORDER BY b.is_default DESC, i.alias ASC",
        )?;
        let items = stmt
            .query_map(params![workspace_id, project_id], |r| {
                let origins_raw: String = r.get(9)?;
                let origins: Value =
                    serde_json::from_str(&origins_raw).unwrap_or_else(|_| json!([]));
                Ok(json!({
                    "identity_id": r.get::<_, String>(0)?,
                    "environment": r.get::<_, String>(1)?,
                    "business_role": r.get::<_, String>(2)?,
                    "is_default": r.get::<_, i64>(3)? != 0,
                    "bound_by": r.get::<_, String>(4)?,
                    "bound_at": r.get::<_, i64>(5)?,
                    "alias": r.get::<_, String>(6)?,
                    "target_system": r.get::<_, String>(7)?,
                    "login_url": r.get::<_, String>(8)?,
                    "allowed_origins": origins,
                    "auth_method": r.get::<_, String>(10)?,
                    "username_masked": r.get::<_, String>(11)?,
                    "status": r.get::<_, String>(12)?,
                    "verification_state": r.get::<_, String>(13)?,
                    "verified_at": r.get::<_, Option<i64>>(14)?,
                }))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(json!({"workspace_id": workspace_id, "project_id": project_id, "items": items}))
    }

    pub fn update_project_test_identity(
        &mut self,
        workspace_id: &str,
        project_id: &str,
        actor: &str,
        input: ProjectBindingInput,
        now: i64,
    ) -> Result<Value, Error> {
        let tx = self.db.transaction()?;
        let identity: Option<(String, String, String)> = tx
            .query_row(
                "SELECT environment, business_role, status FROM workspace_test_identities WHERE id=?1 AND workspace_id=?2 AND status<>'removed'",
                params![input.identity_id, workspace_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((id_env, id_role, id_status)) = identity else {
            return Err(Error::NotFound);
        };
        let env_val = input.environment.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(&id_env);
        let role_val = input.business_role.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(&id_role);
        match input.action.as_str() {
            "bind" | "set_default" => {
                if id_status != "active" {
                    return Err(Error::Conflict("disabled identity cannot be bound"));
                }
                let make_default = input.action == "set_default" || input.is_default;
                if make_default {
                    tx.execute(
                        "UPDATE project_test_identity_bindings SET is_default = 0
                         WHERE workspace_id = ?1 AND project_id = ?2 AND environment = ?3 AND business_role = ?4",
                        params![workspace_id, project_id, env_val, role_val],
                    )?;
                }
                tx.execute(
                    "INSERT INTO project_test_identity_bindings(workspace_id, project_id, identity_id, environment, business_role, is_default, bound_by, bound_at)
                     VALUES(?1,?2,?3,?4,?5,?6,?7,?8)
                     ON CONFLICT(workspace_id, project_id, identity_id) DO UPDATE SET
                       environment = excluded.environment,
                       business_role = excluded.business_role,
                       is_default = CASE WHEN excluded.is_default = 1 THEN 1 ELSE project_test_identity_bindings.is_default END,
                       bound_by = excluded.bound_by,
                       bound_at = excluded.bound_at",
                    params![workspace_id, project_id, input.identity_id, env_val, role_val, if make_default { 1 } else { 0 }, actor, now],
                )?;
            }
            "clear_default" => {
                tx.execute(
                    "UPDATE project_test_identity_bindings SET is_default = 0
                     WHERE workspace_id = ?1 AND project_id = ?2 AND identity_id = ?3",
                    params![workspace_id, project_id, input.identity_id],
                )?;
            }
            "unbind" => {
                tx.execute(
                    "DELETE FROM project_test_identity_bindings
                     WHERE workspace_id = ?1 AND project_id = ?2 AND identity_id = ?3",
                    params![workspace_id, project_id, input.identity_id],
                )?;
            }
            _ => return Err(Error::BadRequest("unsupported binding action")),
        }
        tx.commit()?;
        Ok(json!({"workspace_id": workspace_id, "project_id": project_id, "identity_id": input.identity_id, "action": input.action}))
    }

    pub fn list_runtime_assists(
        &self,
        workspace_id: Option<&str>,
        task_id: Option<i64>,
    ) -> Result<Vec<Value>, Error> {
        let mut stmt = self.db.prepare(
            "SELECT r.id, r.workspace_id, r.project_id, r.task_id, r.activity_id, r.kind,
                    r.target_origin, r.target_url, r.required_role, r.affected_summary,
                    r.state, r.resolution_mode, r.identity_id, i.alias, i.username_masked,
                    r.claimed_by, r.claimed_at, r.version, r.verification_summary,
                    r.closed_reason, r.created_at, r.updated_at,
                    p.task_display_code, r.source_attempt_id, r.affinity_node_id, r.resumed_work_generation
             FROM runtime_assist_requests r
             LEFT JOIN workspace_test_identities i ON i.id = r.identity_id
             LEFT JOIN task_effective_projection p ON p.task_id = r.task_id
             WHERE (?1 IS NULL OR r.workspace_id = ?1)
               AND (?2 IS NULL OR r.task_id = ?2)
             ORDER BY (r.state IN ('resolved','resumed','closed')), r.updated_at DESC
             LIMIT 100",
        )?;
        let rows = stmt
            .query_map(params![workspace_id, task_id], |r| {
                Ok(json!({
                    "id": r.get::<_, String>(0)?,
                    "workspace_id": r.get::<_, String>(1)?,
                    "project_id": r.get::<_, Option<String>>(2)?,
                    "task_id": r.get::<_, i64>(3)?,
                    "activity_id": r.get::<_, String>(4)?,
                    "kind": r.get::<_, String>(5)?,
                    "target_origin": r.get::<_, String>(6)?,
                    "target_url": r.get::<_, String>(7)?,
                    "required_role": r.get::<_, String>(8)?,
                    "affected_summary": r.get::<_, String>(9)?,
                    "state": r.get::<_, String>(10)?,
                    "resolution_mode": r.get::<_, Option<String>>(11)?,
                    "identity_id": r.get::<_, Option<String>>(12)?,
                    "identity_alias": r.get::<_, Option<String>>(13)?,
                    "identity_username_masked": r.get::<_, Option<String>>(14)?,
                    "claimed_by": r.get::<_, Option<String>>(15)?,
                    "claimed_at": r.get::<_, Option<i64>>(16)?,
                    "version": r.get::<_, i64>(17)?,
                    "verification_summary": r.get::<_, Option<String>>(18)?,
                    "closed_reason": r.get::<_, Option<String>>(19)?,
                    "created_at": r.get::<_, i64>(20)?,
                    "updated_at": r.get::<_, i64>(21)?,
                    "task_display_code": r.get::<_, Option<String>>(22)?,
                    "source_attempt_id": r.get::<_, Option<i64>>(23)?,
                    "affinity_node_id": r.get::<_, Option<String>>(24)?,
                    "resumed_work_generation": r.get::<_, Option<i64>>(25)?,
                }))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn open_or_merge_runtime_assist(
        &mut self,
        actor: &str,
        input: CreateAssistInput,
        now: i64,
    ) -> Result<Value, Error> {
        let target_origin = normalize_origin(&input.target_url)?;
        let tx = self.db.transaction()?;
        let root = root_task_id(&tx, input.task_id)?;
        let scope: Option<(String, Option<String>)> = tx
            .query_row(
                "SELECT workspace_id, delivery_project_id FROM task_scopes WHERE task_id = ?1",
                [root],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((workspace_id, project_id)) = scope else {
            return Err(Error::NotFound);
        };
        let existing: Option<(String, String, i64)> = tx
            .query_row(
                "SELECT id, state, version FROM runtime_assist_requests
                 WHERE task_id = ?1 AND activity_id = ?2 AND target_origin = ?3
                   AND state IN ('pending', 'in_progress', 'verifying', 'interrupted', 'resolved')
                 ORDER BY updated_at DESC LIMIT 1",
                params![root, input.activity_id, target_origin],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        if let Some((id, state, version)) = existing {
            tx.execute(
                "UPDATE runtime_assist_requests
                 SET updated_at = ?1,
                     affected_summary = CASE WHEN ?2 <> '' THEN ?2 ELSE affected_summary END,
                     source_attempt_id = COALESCE(?3, source_attempt_id),
                     checkpoint_json = COALESCE(?4, checkpoint_json)
                 WHERE id = ?5",
                params![
                    now,
                    input.affected_summary.trim(),
                    input.source_attempt_id,
                    input.checkpoint_json,
                    id
                ],
            )?;
            tx.commit()?;
            return Ok(json!({"id": id, "task_id": root, "state": state, "version": version, "merged": true}));
        }
        let id = new_uuid_v4()?;
        tx.execute(
            "INSERT INTO runtime_assist_requests(
                id, workspace_id, project_id, task_id, activity_id, kind, target_origin, target_url,
                required_role, affected_summary, state, source_attempt_id, affinity_node_id, checkpoint_json,
                version, created_at, updated_at
             ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,'pending',?11,?12,?13,1,?14,?14)",
            params![
                id,
                workspace_id,
                project_id,
                root,
                input.activity_id,
                input.kind,
                target_origin,
                input.target_url.trim(),
                input.required_role.trim(),
                input.affected_summary.trim(),
                input.source_attempt_id,
                input.affinity_node_id,
                input.checkpoint_json,
                now
            ],
        )?;
        tx.execute(
            "INSERT INTO runtime_assist_events(assist_id, event, actor_id, detail, created_at) VALUES(?1,'opened',?2,?3,?4)",
            params![
                id,
                actor,
                json!({"target_origin": target_origin, "source_attempt_id": input.source_attempt_id}).to_string(),
                now
            ],
        )?;
        tx.commit()?;
        Ok(json!({"id": id, "task_id": root, "state": "pending", "version": 1, "merged": false}))
    }

    /// Cold-recovery helper: if a non-terminal task has a latest submitted `login_required`
    /// attempt with no runtime_assist_requests record yet (e.g., pre-Schema-122 tasks like TSK-0022),
    /// materialize an `interrupted` assist request anchored to that source attempt.
    pub fn backfill_interrupted_login_assist(
        &mut self,
        task_id: i64,
        actor: &str,
        now: i64,
    ) -> Result<Option<Value>, Error> {
        let tx = self.db.transaction()?;
        let root = root_task_id(&tx, task_id)?;
        let already: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM runtime_assist_requests WHERE task_id = ?1 AND kind = 'login')",
            [root],
            |r| r.get(0),
        )?;
        if already {
            return Ok(None);
        }
        // Avoid creating a second login when an older review has already opened
        // an assistance thread for the latest attempt. Never derive the origin from a PRD URL.
        if tx.query_row("SELECT EXISTS(SELECT 1 FROM runtime_assist_requests r JOIN attempts a ON a.id=r.source_attempt_id
            JOIN tasks t ON t.id=a.task_id WHERE r.task_id=? AND r.state IN ('pending','interrupted','in_progress')
            AND a.status='submitted' AND json_extract(a.checkpoint,'$.browser_observation')='login_required'
            AND CASE WHEN json_valid(t.expectation) THEN json_extract(t.expectation,'$.kind')='agent-exec-v1' ELSE 0 END)",
            [root],|r|r.get::<_,bool>(0))? {return Ok(None)}
        let proj: Option<(String, i64)> = tx
            .query_row(
                "SELECT effective_status, draining FROM task_effective_projection WHERE task_id = ?1",
                [root],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((eff_status, draining)) = proj else {
            return Ok(None);
        };
        if matches!(eff_status.as_str(), "completed" | "failed" | "cancelled") || draining != 0 {
            return Ok(None);
        }
        let blocked: Option<(i64, String, String, Option<String>)> = tx
            .query_row(
                "SELECT e.id, e.runner_id, COALESCE(a.activity_id, 'browser_exploration'), e.checkpoint
                 FROM master_case_activity_workers a
                 JOIN master_planning_work w ON w.id = a.work_id
                 JOIN attempts e ON e.task_id = a.task_id
                 WHERE w.task_id = ?1
                   AND e.status = 'submitted'
                   AND e.outcome = 'inconclusive'
                   AND json_extract(e.checkpoint, '$.browser_observation') = 'login_required'
                 ORDER BY e.id DESC
                 LIMIT 1",
                [root],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let Some((attempt_id, runner_id, activity_id, checkpoint_json)) = blocked else {
            return Ok(None);
        };
        let scope: Option<(String, Option<String>, String)> = tx
            .query_row(
                "SELECT s.workspace_id, s.delivery_project_id, t.objective
                 FROM task_scopes s JOIN tasks t ON t.id = s.task_id
                 WHERE s.task_id = ?1",
                [root],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((workspace_id, project_id, objective)) = scope else {
            return Ok(None);
        };
        let execution_target:Option<String>=tx.query_row("SELECT CASE WHEN json_valid(t.expectation) THEN json_extract(t.expectation,'$.target') END FROM attempts a JOIN tasks t ON t.id=a.task_id WHERE a.id=?",[attempt_id],|r|r.get(0))?;
        let target_url = execution_target.as_deref().into_iter().chain(objective
            .split_whitespace())
            .find(|tok| tok.starts_with("http://") || tok.starts_with("https://"))
            .unwrap_or("http://127.0.0.1:8791/workbench")
            .trim_end_matches(|c: char| matches!(c, ',' | ';' | ')' | ']' | '。' | '，'));
        let target_origin = normalize_origin(target_url)?;
        let id = new_uuid_v4()?;
        tx.execute(
            "INSERT INTO runtime_assist_requests(
                id, workspace_id, project_id, task_id, activity_id, kind, target_origin, target_url,
                required_role, affected_summary, state, source_attempt_id, affinity_node_id, checkpoint_json,
                version, created_at, updated_at
             ) VALUES(?1,?2,?3,?4,?5,'login',?6,?7,'','历史尝试命中登录页后已终态提交，协作中断待冷恢复','interrupted',?8,?9,?10,1,?11,?11)",
            params![
                id,
                workspace_id,
                project_id,
                root,
                activity_id,
                target_origin,
                target_url,
                attempt_id,
                runner_id,
                checkpoint_json,
                now
            ],
        )?;
        tx.execute(
            "INSERT INTO runtime_assist_events(assist_id, event, actor_id, detail, created_at) VALUES(?1,'backfilled_interrupted',?2,?3,?4)",
            params![id, actor, json!({"source_attempt_id": attempt_id}).to_string(), now],
        )?;
        tx.commit()?;
        Ok(Some(json!({
            "id": id,
            "task_id": root,
            "state": "interrupted",
            "source_attempt_id": attempt_id,
            "target_origin": target_origin,
            "version": 1
        })))
    }

    pub fn mark_runtime_assist_interrupted(
        &mut self,
        assist_id: &str,
        actor: &str,
        reason: &str,
        now: i64,
    ) -> Result<Value, Error> {
        let tx = self.db.transaction()?;
        let cur: Option<(i64, String, i64)> = tx
            .query_row(
                "SELECT task_id, state, version FROM runtime_assist_requests WHERE id = ?1",
                [assist_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((task_id, state, version)) = cur else {
            return Err(Error::NotFound);
        };
        if matches!(state.as_str(), "closed" | "resumed") {
            return Err(Error::Conflict("assist request cannot be marked interrupted in current state"));
        }
        tx.execute(
            "UPDATE runtime_assist_requests
             SET state = 'interrupted', verification_summary = ?1, version = version + 1, updated_at = ?2
             WHERE id = ?3",
            params![reason, now, assist_id],
        )?;
        tx.execute(
            "INSERT INTO runtime_assist_events(assist_id, event, actor_id, detail, created_at) VALUES(?1,'interrupted',?2,?3,?4)",
            params![assist_id, actor, json!({"previous_state": state, "reason": reason}).to_string(), now],
        )?;
        tx.commit()?;
        Ok(json!({
            "id": assist_id,
            "task_id": task_id,
            "state": "interrupted",
            "version": version + 1
        }))
    }

    pub fn resolve_runtime_assist(
        &mut self,
        assist_id: &str,
        actor: &str,
        input: ResolveAssistInput,
        now: i64,
    ) -> Result<Value, Error> {
        let tx = self.db.transaction()?;
        let out = resolve_runtime_assist_in_tx(&tx, assist_id, actor, input, now)?;
        tx.commit()?;
        Ok(out)
    }

    /// Runner-authenticated single-attempt credential lease.
    /// Priority: (1) resolved runtime assist for this task/origin -> (2) project default -> (3) sole project binding.
    pub fn lease_attempt_login_credential(
        &self,
        runner_id: &str,
        attempt_id: i64,
        input: LeaseCredentialInput,
        now: i64,
    ) -> Result<Value, Error> {
        let target_origin = normalize_origin(&input.target_origin)?;
        let valid_attempt: bool = self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM attempts WHERE id=?1 AND task_id=?2 AND generation=?3 AND runner_id=?4 AND status IN ('claimed','loaded','running') AND lease_expires_at>?5)",
            params![attempt_id, input.task_id, input.generation, runner_id, now],
            |r| r.get(0),
        )?;
        if !valid_attempt {
            return Err(Error::Forbidden("attempt lease is not active for this runner"));
        }
        let root = root_task_id(&self.db, input.task_id)?;
        let scope: Option<(String, Option<String>)> = self
            .db
            .query_row(
                "SELECT workspace_id, delivery_project_id FROM task_scopes WHERE task_id = ?1",
                [root],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some((workspace_id, project_id)) = scope else {
            return Ok(json!({"mode": "none", "reason": "task_unscoped"}));
        };

        // Priority 1: Explicit runtime assist resolution on this task & origin.
        // Carry over already-verified `existing_identity` / `manual_takeover` across follow-up
        // rounds of the same root task (while keeping `temporary_credential` strictly one-time).
        let assist: Option<(String, String, Option<String>, Option<String>, Option<String>)> = self
            .db
            .query_row(
                "SELECT id, resolution_mode, identity_id, temporary_secret_ref, affinity_node_id
                 FROM runtime_assist_requests
                 WHERE task_id = ?1 AND kind = 'login' AND target_origin = ?2
                   AND (
                       state IN ('resolved', 'in_progress')
                       OR (state = 'resumed' AND resolution_mode IN ('existing_identity', 'manual_takeover'))
                   )
                   AND resolution_mode IS NOT NULL
                 ORDER BY updated_at DESC LIMIT 1",
                params![root, target_origin],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?;
        if let Some((assist_id, mode, identity_id, temp_ref, affinity_node)) = assist {
            match mode.as_str() {
                "manual_takeover" => {
                    if let Some(expected_node) = affinity_node.as_deref()
                        && expected_node != runner_id
                    {
                        return Ok(json!({
                            "mode": "affinity_mismatch",
                            "assist_id": assist_id,
                            "affinity_node_id": expected_node,
                            "reason": "manual takeover session is bound to another execution node"
                        }));
                    }
                    return Ok(json!({
                        "mode": "manual_takeover",
                        "assist_id": assist_id,
                        "root_task_id": root,
                        "affinity_node_id": affinity_node
                    }));
                }
                "temporary_credential" => {
                    if let Some(sref) = temp_ref {
                        let (username, password) = unseal_credential_payload(&self.db, &sref)?;
                        return Ok(json!({
                            "mode": "password",
                            "source": "temporary_credential",
                            "handoff_chain": "platform->runner->leader->worker",
                            "assist_id": assist_id,
                            "root_task_id": root,
                            "username": username,
                            "password": password,
                        }));
                    }
                }
                "existing_identity" => {
                    if let Some(iid) = identity_id {
                        let id_row: Option<(String, String, Option<String>, String)> = self
                            .db
                            .query_row(
                                "SELECT alias, allowed_origins, secret_ref, status FROM workspace_test_identities WHERE id=?1 AND workspace_id=?2",
                                params![iid, workspace_id],
                                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                            )
                            .optional()?;
                        if let Some((alias, origins, Some(sref), status)) = id_row
                            && status == "active"
                            && origin_allowed(&origins, &target_origin)
                        {
                            let (username, password) = unseal_credential_payload(&self.db, &sref)?;
                            return Ok(json!({
                                "mode": "password",
                                "source": "assist_identity",
                                "handoff_chain": "platform->runner->leader->worker",
                                "assist_id": assist_id,
                                "root_task_id": root,
                                "identity_id": iid,
                                "alias": alias,
                                "username": username,
                                "password": password,
                            }));
                        }
                    }
                }
                _ => {}
            }
        }

        // Priority 2 & 3: Project default -> sole eligible project binding (never traverse workspace without project binding!)
        let Some(pid) = project_id else {
            return Ok(json!({"mode": "none", "reason": "no_project_binding"}));
        };
        let req_role = input.required_role.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let mut stmt = self.db.prepare(
            "SELECT i.id, i.alias, i.allowed_origins, i.secret_ref, b.is_default, b.business_role
             FROM project_test_identity_bindings b
             JOIN workspace_test_identities i ON i.id = b.identity_id
             WHERE b.workspace_id = ?1 AND b.project_id = ?2
               AND i.status = 'active' AND i.auth_method = 'password' AND i.secret_ref IS NOT NULL
             ORDER BY b.is_default DESC, i.alias ASC",
        )?;
        let candidates: Vec<(String, String, String, bool)> = stmt
            .query_map(params![workspace_id, pid], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)? != 0,
                    r.get::<_, String>(5)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
            .into_iter()
            .filter(|(_, _, origins, _, _, role)| {
                origin_allowed(origins, &target_origin)
                    && req_role.is_none_or(|wanted| wanted.eq_ignore_ascii_case(role))
            })
            .map(|(id, alias, _, sref, is_def, _)| (id, alias, sref, is_def))
            .collect();

        let chosen = candidates
            .iter()
            .find(|(_, _, _, is_def)| *is_def)
            .or_else(|| (candidates.len() == 1).then(|| &candidates[0]));

        if let Some((iid, alias, sref, is_def)) = chosen {
            let (username, password) = unseal_credential_payload(&self.db, sref)?;
            return Ok(json!({
                "mode": "password",
                "source": if *is_def { "project_default" } else { "sole_project_binding" },
                "identity_id": iid,
                "alias": alias,
                "username": username,
                "password": password,
            }));
        }

        let reason = if candidates.len() > 1 {
            "multiple_identities_no_default"
        } else {
            "no_matching_identity"
        };
        Ok(json!({"mode": "none", "reason": reason}))
    }

    pub fn report_attempt_login_outcome(
        &mut self,
        runner_id: &str,
        attempt_id: i64,
        input: ReportAssistInput,
        now: i64,
    ) -> Result<Value, Error> {
        let valid_attempt: bool = self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM attempts WHERE id=?1 AND task_id=?2 AND generation=?3 AND runner_id=?4)",
            params![attempt_id, input.task_id, input.generation, runner_id],
            |r| r.get(0),
        )?;
        if !valid_attempt {
            return Err(Error::Forbidden("attempt does not belong to runner"));
        }
        match input.event.as_str() {
            "login_required" => self.open_or_merge_runtime_assist(
                runner_id,
                CreateAssistInput {
                    task_id: input.task_id,
                    activity_id: "browser_exploration".to_owned(),
                    kind: "login".to_owned(),
                    target_url: input.target_url,
                    required_role: String::new(),
                    affected_summary: input
                        .summary
                        .unwrap_or_else(|| "浏览器探索命中登录页，需要已授权测试身份或本机人工登录接管".to_owned()),
                    source_attempt_id: Some(attempt_id),
                    affinity_node_id: None,
                    checkpoint_json: None,
                },
                now,
            ),
            "interrupted" => {
                let aid = input
                    .assist_id
                    .as_deref()
                    .ok_or(Error::BadRequest("assist_id required for interrupted event"))?;
                let reason = input
                    .summary
                    .as_deref()
                    .unwrap_or("执行机协作会话中断或租约到期，等待冷恢复");
                self.mark_runtime_assist_interrupted(aid, runner_id, reason, now)
            }
            "login_verified" => {
                let tx = self.db.transaction()?;
                if let Some(aid) = input.assist_id.as_deref() {
                    let root=root_task_id(&tx,input.task_id)?;
                    let origin=normalize_origin(&input.target_url)?;
                    if tx.query_row("SELECT EXISTS(SELECT 1 FROM runtime_assist_requests r
                        WHERE r.id=? AND r.task_id=? AND r.target_origin=? AND r.kind='login'
                        AND r.state='resumed' AND r.identity_id=?)",
                        params![aid,root,origin,input.identity_id],|r|r.get::<_,bool>(0))? {
                        return Ok(json!({"recorded":true,"event":"login_verified","duplicate":true}));
                    }
                    if !tx.query_row("SELECT EXISTS(SELECT 1 FROM runtime_assist_requests r JOIN attempts a ON a.id=?1
                        WHERE r.id=?2 AND r.task_id=?3 AND r.kind='login' AND r.target_origin=?4
                        AND r.state IN ('resolved','in_progress','verifying') AND a.status='running'
                        AND a.lease_expires_at>?5 AND (r.identity_id IS NULL OR r.identity_id=?6))",
                        params![attempt_id,aid,root,origin,now,input.identity_id],|r|r.get::<_,bool>(0))? {
                        return Err(Error::Conflict("stale login confirmation"));
                    }
                    let temp_ref: Option<String> = tx
                        .query_row(
                            "SELECT temporary_secret_ref FROM runtime_assist_requests WHERE id=?1",
                            [aid],
                            |r| r.get(0),
                        )
                        .optional()?
                        .flatten();
                    tx.execute(
                        "UPDATE runtime_assist_requests
                         SET state='resumed', temporary_secret_ref=NULL,
                             verification_summary=?1, version=version+1, updated_at=?2
                         WHERE id=?3",
                        params![
                            input.summary.as_deref().unwrap_or("登录验证通过，已恢复执行"),
                            now,
                            aid
                        ],
                    )?;
                    if let Some(sref) = temp_ref {
                        destroy_sealed_secret(&tx, &sref)?;
                    }
                    tx.execute(
                        "INSERT INTO runtime_assist_events(assist_id, event, actor_id, detail, created_at) VALUES(?1,'verified_resumed',?2,?3,?4)",
                        params![aid, runner_id, json!({"attempt_id": attempt_id}).to_string(), now],
                    )?;
                }
                if let Some(iid) = input.identity_id.as_deref() {
                    tx.execute(
                        "UPDATE workspace_test_identities
                         SET verification_state='verified', verified_at=?1, verification_note=?2, updated_at=?1
                         WHERE id=?3",
                        params![now, input.summary.as_deref().unwrap_or("Runner 登录复核通过"), iid],
                    )?;
                }
                tx.commit()?;
                Ok(json!({"recorded": true, "event": "login_verified"}))
            }
            "login_failed" => {
                let tx = self.db.transaction()?;
                if let Some(aid) = input.assist_id.as_deref() {
                    tx.execute(
                        "UPDATE runtime_assist_requests
                         SET state='pending', verification_summary=?1, version=version+1, updated_at=?2
                         WHERE id=?3 AND state <> 'closed'",
                        params![
                            input.summary.as_deref().unwrap_or("登录复核未通过（页面仍停留在登录态或权限不足），请改选身份或重新接管"),
                            now,
                            aid
                        ],
                    )?;
                    tx.execute(
                        "INSERT INTO runtime_assist_events(assist_id, event, actor_id, detail, created_at) VALUES(?1,'verify_failed',?2,?3,?4)",
                        params![aid, runner_id, json!({"attempt_id": attempt_id}).to_string(), now],
                    )?;
                }
                if let Some(iid) = input.identity_id.as_deref() {
                    tx.execute(
                        "UPDATE workspace_test_identities
                         SET verification_state='failed', verified_at=?1, verification_note=?2, updated_at=?1
                         WHERE id=?3",
                        params![now, input.summary.as_deref().unwrap_or("登录复核未通过，请核对目标站点与权限"), iid],
                    )?;
                }
                tx.commit()?;
                Ok(json!({"recorded": true, "event": "login_failed"}))
            }
            _ => Err(Error::BadRequest("unsupported runtime assist report event")),
        }
    }
}

/// ARCH-01: Opens (or refreshes) a `decision` runtime assist request inside an active transaction
/// when Leader review settles a task to `blocked`, ensuring Workbench & DingTalk surface the
/// blockage cleanly instead of falling into a silent stall black-hole.
pub(super) fn emit_load_diagnostic(tx:&rusqlite::Transaction<'_>,parent:i64,attempt:i64,now:i64)->Result<(),Error>{
    // Informational and terminal from creation. It cannot wake a planner or require an answer.
    let id=new_uuid_v4()?;
    tx.execute("INSERT INTO runtime_assist_requests(id,workspace_id,project_id,task_id,activity_id,kind,target_origin,target_url,
       required_role,affected_summary,state,source_attempt_id,version,created_at,updated_at,closed_reason)
       SELECT ?1,workspace_id,delivery_project_id,task_id,'worker_load_diagnostic','material','specus://worker-load','','',
       ?2,'closed',?3,1,?4,?4,'技术进度通知，无需用户裁决' FROM task_scopes WHERE task_id=?5",
       params![id,format!("Worker 尝试 {attempt} 未能装载执行信息，该活动尚未执行，未判为测试失败。请在任务详情核对装载原因及授权。"),attempt,now,parent])?;
    Ok(())
}

pub(super) fn open_or_merge_decision_assist_in_tx(
    tx: &rusqlite::Transaction<'_>,
    task_id: i64,
    source_attempt_id: Option<i64>,
    summary: &str,
    now: i64,
) -> Result<Option<String>, Error> {
    let scope: Option<(String, Option<String>)> = tx
        .query_row(
            "SELECT workspace_id, delivery_project_id FROM task_scopes WHERE task_id = ?1",
            [task_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((workspace_id, project_id)) = scope else {
        return Ok(None);
    };
    let existing: Option<(String, i64)> = tx
        .query_row(
            "SELECT id, version FROM runtime_assist_requests
             WHERE task_id = ?1 AND activity_id = 'leader_review_blocked'
               AND target_origin = 'specus://leader-review'
               AND state IN ('pending', 'in_progress', 'verifying', 'interrupted')
             LIMIT 1",
            [task_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((aid, _ver)) = existing {
        tx.execute(
            "UPDATE runtime_assist_requests
             SET affected_summary = ?1, source_attempt_id = COALESCE(?2, source_attempt_id),
                 version = version + 1, updated_at = ?3
             WHERE id = ?4",
            params![summary, source_attempt_id, now, aid],
        )?;
        tx.execute(
            "INSERT INTO runtime_assist_events(assist_id, event, actor_id, detail, created_at)
             VALUES(?1, 'leader_blocked_refreshed', 'test-leader', ?2, ?3)",
            params![aid, json!({"summary": summary, "attempt_id": source_attempt_id}).to_string(), now],
        )?;
        return Ok(Some(aid));
    }
    let id = new_uuid_v4()?;
    tx.execute(
        "INSERT INTO runtime_assist_requests(
            id, workspace_id, project_id, task_id, activity_id, kind, target_origin, target_url,
            required_role, affected_summary, state, source_attempt_id, version, created_at, updated_at
         ) VALUES(?1,?2,?3,?4,'leader_review_blocked','material','specus://leader-review','',
                  '',?5,'pending',?6,1,?7,?7)",
        params![id, workspace_id, project_id, task_id, summary, source_attempt_id, now],
    )?;
    tx.execute(
        "INSERT INTO runtime_assist_events(assist_id, event, actor_id, detail, created_at)
         VALUES(?1, 'leader_blocked_opened', 'test-leader', ?2, ?3)",
        params![id, json!({"summary": summary, "attempt_id": source_attempt_id}).to_string(), now],
    )?;
    reconcile_login_context(tx,None,Some(&id),now)?;
    Ok(Some(id))
}

// A confirmed login barrier is an identity dependency, never a request to repeat
// material. Reconcile only untouched requests after an older host restarts.
pub(super) fn reconcile_login_context(tx:&rusqlite::Transaction<'_>,owner:Option<&str>,one:Option<&str>,now:i64)->Result<(),Error>{
    // Old releases could open a second, generic material request for one authentication barrier.
    // Keep the entire history and settle only the duplicate proved by a verified login.
    if let Some(node)=owner {
        let mut stale=tx.prepare("SELECT m.id,m.version,l.id FROM runtime_assist_requests m
            JOIN runtime_assist_requests l ON l.task_id=m.task_id AND l.source_attempt_id=m.source_attempt_id
                AND l.workspace_id=m.workspace_id AND l.project_id IS m.project_id AND l.kind='login' AND l.state='resumed'
            JOIN attempts a ON a.id=m.source_attempt_id AND a.runner_id=? AND a.status='submitted'
            JOIN tasks t ON t.id=a.task_id
            WHERE m.kind='material' AND m.activity_id='leader_review_blocked' AND m.state='pending'
            AND m.target_origin='specus://leader-review' AND m.claimed_by IS NULL AND m.resolution_mode IS NULL
            AND json_extract(a.checkpoint,'$.browser_observation')='login_required'
            AND CASE WHEN json_valid(t.expectation) THEN json_extract(t.expectation,'$.kind')='agent-exec-v1' ELSE 0 END
            AND EXISTS(SELECT 1 FROM runtime_assist_events e WHERE e.assist_id=l.id AND e.event='verified_resumed')
            AND NOT EXISTS(SELECT 1 FROM assist_dialog d WHERE d.assist_id=m.id)
            AND NOT EXISTS(SELECT 1 FROM runtime_assist_dingtalk_deliveries x WHERE x.assist_id=m.id AND x.state IN ('unknown','dispatching'))")?;
        let pairs=stale.query_map([node],|r|Ok((r.get::<_,String>(0)?,r.get::<_,i64>(1)?,r.get::<_,String>(2)?)))?.collect::<Result<Vec<_>,_>>()?;
        for (mid,v,lid) in pairs {
            if tx.execute("UPDATE runtime_assist_requests SET state='closed',closed_reason='同一尝试的登录协助已验证，无需重复补料',version=version+1,updated_at=? WHERE id=? AND version=? AND state='pending'",params![now,mid,v])?==1 {
                tx.execute("INSERT INTO runtime_assist_events(assist_id,event,actor_id,detail,created_at) VALUES(?,'merged_verified_login','test-leader',?,?)",
                    params![mid,json!({"login_assist":lid,"from_version":v}).to_string(),now])?;
            }
        }
    }
    let mut stmt=tx.prepare("SELECT r.id,r.version,json_extract(t.expectation,'$.target'),a.id FROM runtime_assist_requests r
        JOIN attempts a ON a.id=r.source_attempt_id AND a.status='submitted'
        JOIN master_case_activity_workers x ON x.task_id=a.task_id
        JOIN master_planning_work w ON w.id=x.work_id AND w.task_id=r.task_id AND w.state='ready'
        JOIN team_owners o ON o.task_id=w.task_id AND o.runner_id=a.runner_id
        JOIN tasks t ON t.id=x.task_id AND t.status='submitted'
        JOIN tasks parent ON parent.id=w.task_id AND parent.status='blocked'
        JOIN task_scopes sc ON sc.task_id=w.task_id AND sc.scope_version=w.scope_version
             AND sc.workspace_id=r.workspace_id AND sc.delivery_project_id=r.project_id
        WHERE (?1 IS NULL OR o.runner_id=?1) AND (?2 IS NULL OR r.id=?2)
        AND r.kind='material' AND r.state='pending' AND r.activity_id='leader_review_blocked'
        AND r.target_origin='specus://leader-review' AND r.resolution_mode IS NULL
        AND json_extract(a.checkpoint,'$.browser_observation')='login_required'
        AND json_extract(t.expectation,'$.kind')='agent-exec-v1'
        AND json_extract(t.expectation,'$.shared_context.target')=json_extract(t.expectation,'$.target')
        AND NOT EXISTS(SELECT 1 FROM task_lifecycle_holds WHERE task_id=r.task_id)
        AND NOT EXISTS(SELECT 1 FROM master_case_activity_workers y WHERE y.work_id=x.work_id AND y.task_id>x.task_id)
        AND NOT EXISTS(SELECT 1 FROM assist_dialog d WHERE d.assist_id=r.id)
        AND NOT EXISTS(SELECT 1 FROM runtime_assist_requests u WHERE u.task_id=r.task_id AND u.kind='login'
            AND u.state IN ('pending','interrupted','verifying','in_progress','resolved'))
        AND NOT EXISTS(SELECT 1 FROM runtime_assist_dingtalk_deliveries n WHERE n.assist_id=r.id AND n.state IN ('dispatching','unknown'))")?;
    let rows=stmt.query_map(params![owner,one],|r|Ok((r.get::<_,String>(0)?,r.get::<_,i64>(1)?,r.get::<_,String>(2)?,r.get::<_,i64>(3)?)))?.collect::<Result<Vec<_>,_>>()?;
    for (id,v,url,attempt) in rows {
        let Ok(origin)=normalize_origin(&url) else{continue};
        if tx.execute("UPDATE runtime_assist_requests SET kind='login',target_origin=?,target_url=?,version=version+1,updated_at=?
            WHERE id=? AND version=? AND state='pending'",params![origin,url,now,id,v])?==1 {
            tx.execute("INSERT INTO runtime_assist_events(assist_id,event,actor_id,detail,created_at) VALUES(?,'login_dependency_identified','test-leader',?,?)",
                params![id,json!({"attempt":attempt,"from_version":v}).to_string(),now])?;
        }
    }
    Ok(())
}

/// Shared transactional implementation for `Store::resolve_runtime_assist` (used by both
/// Workbench HTTP API and Master v1.2 Gap D channel assist resolution).
pub(crate) fn resolve_runtime_assist_in_tx(
    tx: &rusqlite::Transaction<'_>,
    assist_id: &str,
    actor: &str,
    input: ResolveAssistInput,
    now: i64,
) -> Result<Value, Error> {
    let row: Option<(String, Option<String>, i64, String, String, String, i64, Option<String>, Option<i64>, Option<String>)> = tx
        .query_row(
            "SELECT workspace_id, project_id, task_id, target_origin, target_url, state, version, temporary_secret_ref, source_attempt_id, affinity_node_id
             FROM runtime_assist_requests WHERE id = ?1",
            [assist_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?, r.get(9)?)),
        )
        .optional()?;
    let Some((workspace_id, project_id, task_id, target_origin, target_url, cur_state, cur_ver, old_temp_ref, source_attempt_id, cur_affinity)) = row else {
        return Err(Error::NotFound);
    };
    if cur_state == "closed" {
        return Err(Error::Conflict("assist request is already closed"));
    }
    if cur_ver != input.expected_version {
        return Err(Error::Conflict("assist request version conflict, refresh and retry"));
    }
    // Safety redlines (RA-06): block recovery on terminal tasks or unconfirmed exit (draining=1)
    let task_guard: Option<(String, i64)> = tx
        .query_row(
            "SELECT effective_status, draining FROM task_effective_projection WHERE task_id = ?1",
            [task_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let mut task_is_paused = false;
    if let Some((eff_status, draining)) = task_guard {
        if matches!(eff_status.as_str(), "completed" | "failed" | "cancelled") {
            return Err(Error::Conflict("terminal task cannot be recovered via runtime assist"));
        }
        if draining != 0 {
            return Err(Error::Conflict("task exit is unconfirmed; reconcile before resuming"));
        }
        task_is_paused = eff_status == "paused";
    }
    let mut next_affinity = cur_affinity;
    let (next_state, next_identity, next_temp_ref, closed_reason, verification_note): (&str, Option<String>, Option<String>, Option<String>, Option<String>) =
        match input.mode.as_str() {
            "existing_identity" => {
                let iid = input
                    .identity_id
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .ok_or(Error::BadRequest("identity_id required"))?;
                let id_row: Option<(String, String)> = tx
                    .query_row(
                        "SELECT allowed_origins, status FROM workspace_test_identities WHERE id=?1 AND workspace_id=?2",
                        params![iid, workspace_id],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?;
                let Some((origins, status)) = id_row else {
                    return Err(Error::NotFound);
                };
                if status != "active" {
                    return Err(Error::Conflict("selected test identity is disabled"));
                }
                if !origin_allowed(&origins, &target_origin) {
                    return Err(Error::Forbidden("selected test identity is not allowed for target origin"));
                }
                next_affinity = None;
                ("resolved", Some(iid.to_owned()), None, None, None)
            }
            "temporary_credential" => {
                let u = input.username.as_deref().unwrap_or("");
                let p = input.password.as_deref().unwrap_or("");
                let sref = seal_credential_payload(tx, u, p, now)?;
                next_affinity = None;
                if input.save_for_reuse {
                    let host = reqwest::Url::parse(&target_origin)
                        .ok()
                        .and_then(|url| url.host_str().map(str::to_owned))
                        .unwrap_or_else(|| "site".to_owned());
                    let masked = mask_username(u);
                    let base_alias = input
                        .alias
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("{host}-{masked}"));
                    let mut final_alias = base_alias.clone();
                    for suffix in 2..=99 {
                        let exists: bool = tx.query_row(
                            "SELECT EXISTS(SELECT 1 FROM workspace_test_identities WHERE workspace_id=?1 AND alias=?2)",
                            params![workspace_id, final_alias],
                            |r| r.get(0),
                        )?;
                        if !exists {
                            break;
                        }
                        final_alias = format!("{base_alias}-{suffix}");
                    }
                    let new_iid = new_uuid_v4()?;
                    let origins_json = json!([target_origin]).to_string();
                    tx.execute(
                        "INSERT INTO workspace_test_identities(
                            id, workspace_id, alias, target_system, environment, login_url, allowed_origins,
                            business_role, auth_method, username_masked, secret_ref, usage_notes,
                            status, verification_state, version, created_by, created_at, updated_at
                         ) VALUES(?1,?2,?3,?4,'default',?5,?6,'tester','password',?7,?8,'由恢复弹窗快捷保存','active','unverified',1,?9,?10,?10)",
                        params![
                            new_iid,
                            workspace_id,
                            final_alias,
                            host,
                            target_url,
                            origins_json,
                            masked,
                            sref,
                            actor,
                            now
                        ],
                    )?;
                    if let Some(pid) = project_id.as_deref() {
                        let has_default: bool = tx.query_row(
                            "SELECT EXISTS(SELECT 1 FROM project_test_identity_bindings WHERE workspace_id=?1 AND project_id=?2 AND is_default=1)",
                            params![workspace_id, pid],
                            |r| r.get(0),
                        )?;
                        let _ = tx.execute(
                            "INSERT OR IGNORE INTO project_test_identity_bindings(
                                workspace_id, project_id, identity_id, environment, business_role, is_default, bound_by, bound_at
                             ) VALUES(?1,?2,?3,'default','tester',?4,?5,?6)",
                            params![workspace_id, pid, new_iid, i64::from(!has_default), actor, now],
                        );
                    }
                    ("resolved", Some(new_iid), None, None, Some(format!("已保存并选用账号 {final_alias}")))
                } else {
                    ("resolved", None, Some(sref), None, None)
                }
            }
            "manual_takeover" => {
                if let Some(node) = input.affinity_node_id.as_deref().filter(|s| !s.trim().is_empty()) {
                    next_affinity = Some(node.trim().to_owned());
                } else if next_affinity.is_none()
                    && let Some(att_id) = source_attempt_id
                {
                    next_affinity = tx
                        .query_row("SELECT runner_id FROM attempts WHERE id = ?1", [att_id], |r| r.get(0))
                        .optional()?;
                }
                ("in_progress", None, None, None, None)
            }
            "provide_material" | "provide_decision" => {
                let summary = input
                    .note
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or(Error::BadRequest("note required for material or decision resolution"))?
                    .to_owned();
                next_affinity = None;
                ("resolved", None, None, None, Some(summary))
            }
            "skip" | "skipped" => (
                "closed",
                None,
                None,
                Some(
                    input
                        .note
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("经办人裁决跳过需登录项，保留未覆盖说明")
                        .to_owned(),
                ),
                None,
            ),
            _ => return Err(Error::BadRequest("unsupported resolution mode")),
        };

    let effective_mode = if input.mode == "temporary_credential" && input.save_for_reuse {
        "existing_identity"
    } else {
        input.mode.as_str()
    };

    if matches!(effective_mode,"provide_decision"|"provide_material") {
        let note=verification_note.as_deref().ok_or(Error::BadRequest("note required"))?;
        if note.len()>4096 || super::master_assist_bridge::looks_like_plaintext_credential(note){return Err(Error::BadRequest("sensitive or oversized note"))}
        if effective_mode=="provide_decision" && super::master_assist_bridge::is_discussion(note){return Err(Error::BadRequest("追问未提交决定，请说明明确选择"))}
        tx.execute("INSERT INTO assist_dialog VALUES(?,?,?,?,?,?)",params![assist_id,cur_ver,actor,if effective_mode=="provide_decision"{"decision"}else{"material"},note,now])?;
    }
    // W6 Architecture Alignment: NEVER bypass Leader Agent!
    let mut wakeup_triggered = false;
    let mut resumed_work_generation: Option<i64> = None;
    let spawned_child_task_id: Option<i64> = None;
    let mut drifted = false;
    let target_node_idle = super::project_execution_nodes::workspace_has_idle_node(tx, &workspace_id, now)
        .unwrap_or(false);
    if matches!(next_state, "resolved" | "in_progress" | "closed") && !task_is_paused {
        let work_row: Option<(i64, i64, i64)> = tx
            .query_row(
                "SELECT w.id,
                        COALESCE((SELECT MAX(generation) FROM master_planning_leases WHERE work_id = w.id), 0),
                        w.scope_version
                 FROM master_planning_work w
                 WHERE w.task_id = ?1 AND w.state = 'ready'
                 ORDER BY w.id DESC LIMIT 1",
                [task_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        if let Some((work_id, latest_gen, work_scope_ver)) = work_row {
            let current_scope: Option<(i64, Option<String>)> = tx
                .query_row(
                    "SELECT scope_version, delivery_project_id FROM task_scopes WHERE task_id = ?1",
                    [task_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let scope_changed = current_scope.as_ref().is_some_and(|(sv, _)| *sv != work_scope_ver);
            let project_revoked = if let Some((_, Some(pid))) = current_scope.as_ref() {
                !tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM workspace_projects WHERE workspace_id=?1 AND id=?2 AND status='active')",
                    params![workspace_id, pid],
                    |r| r.get::<_, bool>(0),
                )?
            } else {
                false
            };
            if project_revoked {
                return Err(Error::Forbidden("project is inactive or revoked; cannot resume task"));
            }
            drifted = scope_changed;

            let next_gen = latest_gen + 1;
            let updated = tx.execute(
                "UPDATE master_planning_dispatch
                 SET version = version + 1, opened_at = ?1, deadline = ?2, reason = ?3
                 WHERE work_id = ?4",
                params![
                    now,
                    now + 60,
                    if drifted {
                        format!("runtime_assist_drifted:{effective_mode}")
                    } else {
                        format!("runtime_assist:{effective_mode}")
                    },
                    work_id
                ],
            )?;
            if updated > 0 {
                // ARCH-01: Reopen tasks previously settled as `blocked` so Leader can resume cleanly.
                tx.execute(
                    "UPDATE tasks SET status = 'received', blocked_reason = NULL WHERE id = ?1 AND status = 'blocked'",
                    [task_id],
                )?;
                wakeup_triggered = true;
                resumed_work_generation = Some(next_gen);
            }
        }
    }

    let final_verification_note = if let Some(gen_no) = resumed_work_generation {
        Some(if drifted {
            format!("检测到任务范围/版本已变更，已唤醒 Leader Agent（第 {gen_no} 代）重新规划")
        } else {
            match effective_mode {
                "manual_takeover" => format!(
                    "已切换为本机手动登录并唤醒 Leader Agent（第 {gen_no} 代），将由 Leader 下发委派给 Worker 打开隔离登录窗口"
                ),
                "existing_identity" | "temporary_credential" => format!(
                    "已提交测试账号并唤醒 Leader Agent（第 {gen_no} 代），将由 Leader 统筹并把账号交接契约下发给 Worker 执行登录与测试"
                ),
                "skip" => format!(
                    "已提交跳过说明并唤醒 Leader Agent（第 {gen_no} 代）基于已有证据收口"
                ),
                _ => format!("已提交协助内容并唤醒 Leader Agent（第 {gen_no} 代）继续推进"),
            }
        })
    } else {
        verification_note
    };

    tx.execute(
        "UPDATE runtime_assist_requests
         SET state=?1, resolution_mode=?2, identity_id=?3, temporary_secret_ref=?4,
             claimed_by=?5, claimed_at=?6, closed_reason=?7, affinity_node_id=?8,
             resumed_work_generation=COALESCE(?9, resumed_work_generation),
             verification_summary=COALESCE(?10, verification_summary),
             version=version+1, updated_at=?6
         WHERE id=?11",
        params![
            next_state,
            effective_mode,
            next_identity,
            next_temp_ref,
            actor,
            now,
            closed_reason,
            next_affinity,
            resumed_work_generation,
            final_verification_note,
            assist_id
        ],
    )?;
    if let Some(old_ref) = old_temp_ref {
        destroy_sealed_secret(tx, &old_ref)?;
    }
    tx.execute(
        "INSERT INTO runtime_assist_events(assist_id, event, actor_id, detail, created_at) VALUES(?1,?2,?3,?4,?5)",
        params![
            assist_id,
            format!("resolved:{effective_mode}"),
            actor,
            json!({
                "state": next_state,
                "mode": effective_mode,
                "wakeup_triggered": wakeup_triggered,
                "resumed_work_generation": resumed_work_generation,
                "spawned_child_task_id": spawned_child_task_id,
                "target_node_idle": target_node_idle,
                "drifted": drifted,
                "task_paused": task_is_paused
            })
            .to_string(),
            now
        ],
    )?;
    Ok(json!({
        "id": assist_id,
        "task_id": task_id,
        "state": next_state,
        "resolution_mode": effective_mode,
        "identity_id": next_identity,
        "affinity_node_id": next_affinity,
        "wakeup_triggered": wakeup_triggered,
        "resumed_work_generation": resumed_work_generation,
        "spawned_child_task_id": spawned_child_task_id,
        "target_node_idle": target_node_idle,
        "drifted": drifted,
        "wakeup_deferred_reason": if task_is_paused { Some("task_paused") } else { None },
        "version": cur_ver + 1,
    }))
}

/// Returns pending runtime-assist recovery context for Leader Agent to review and dispatch.
pub(super) fn pending_leader_assist_recovery(
    tx: &rusqlite::Transaction<'_>,
    task_id: i64,
    work_id: i64,
) -> Result<Option<Value>, Error> {
    let task_open: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM tasks WHERE id = ?1 AND status = 'received')",
            [task_id],
            |r| r.get(0),
        )
        .unwrap_or(false);
    if !task_open {
        return Ok(None);
    }
    let has_active_child: bool = tx
        .query_row(
            "SELECT EXISTS(
                SELECT 1 FROM master_case_activity_workers a
                JOIN tasks t ON t.id = a.task_id
                WHERE a.work_id = ?1 AND t.status IN ('received','ready','claimed','loaded','running')
             )",
            [work_id],
            |r| r.get(0),
        )
        .unwrap_or(false);
    if has_active_child {
        return Ok(None);
    }
    let row = tx
        .query_row(
            "SELECT r.id, r.version, r.kind, r.state, r.resolution_mode, r.target_origin, r.target_url,
                    r.identity_id, i.alias, i.username_masked, r.affected_summary, r.verification_summary,
                    r.closed_reason, r.resumed_work_generation
             FROM runtime_assist_requests r
             LEFT JOIN workspace_test_identities i ON i.id = r.identity_id
             WHERE r.task_id = ?1
               AND (r.state IN ('resolved', 'in_progress') OR (r.state = 'closed' AND r.resolution_mode = 'skip'))
             ORDER BY r.updated_at DESC LIMIT 1",
            [task_id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, Option<String>>(7)?,
                    r.get::<_, Option<String>>(8)?,
                    r.get::<_, Option<String>>(9)?,
                    r.get::<_, String>(10)?,
                    r.get::<_, Option<String>>(11)?,
                    r.get::<_, Option<String>>(12)?,
                    r.get::<_, Option<i64>>(13)?,
                ))
            },
        )
        .optional()?;
    let Some((
        assist_id,
        version,
        kind,
        state,
        resolution_mode,
        target_origin,
        target_url,
        identity_id,
        identity_alias,
        username_masked,
        affected_summary,
        verification_summary,
        closed_reason,
        resumed_gen,
    )) = row
    else {
        return Ok(None);
    };
    let already_handled: bool = tx
        .query_row(
            "SELECT EXISTS(
                SELECT 1 FROM runtime_assist_events
                WHERE assist_id = ?1
                  AND event IN ('leader_dispatched_worker', 'leader_completed_skipped', 'leader_blocked_recovery')
                  AND json_extract(detail, '$.assist_version') = ?2
             )",
            params![assist_id, version],
            |r| r.get(0),
        )
        .unwrap_or(false);
    if already_handled {
        return Ok(None);
    }
    let mut evt_stmt = tx.prepare(
        "SELECT event, actor_id, detail, created_at FROM runtime_assist_events
         WHERE assist_id = ?1 ORDER BY id DESC LIMIT 8",
    )?;
    let recent_events: Vec<Value> = evt_stmt
        .query_map([&assist_id], |r| {
            let raw_detail: String = r.get(2)?;
            Ok(json!({
                "event": r.get::<_, String>(0)?,
                "actor": r.get::<_, String>(1)?,
                "detail": serde_json::from_str::<Value>(&raw_detail).unwrap_or(Value::String(raw_detail)),
                "created_at": r.get::<_, i64>(3)?,
            }))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut dialogue=Vec::new();
    if matches!(resolution_mode.as_deref(),Some("provide_decision"|"provide_material")) {
        let mut stmt=tx.prepare("SELECT kind,body,version FROM assist_dialog WHERE assist_id=? AND version=? ORDER BY rowid")?;
        for row in stmt.query_map(params![assist_id,version-1],|r|Ok(json!({"type":r.get::<_,String>(0)?,"original":r.get::<_,String>(1)?,"version":r.get::<_,i64>(2)?})))? {dialogue.push(row?)}
    }
    let technical=recent_events.iter().any(|e|e["event"]=="host_capability_available" && e["actor"]=="system") && resolution_mode.is_none();
    let current:Value=if technical {
        let s:Option<String>=tx.query_row("SELECT json_extract(t.expectation,'$.leader_guidance') FROM master_case_activity_workers x JOIN tasks t ON t.id=x.task_id WHERE x.work_id=? ORDER BY t.id DESC LIMIT 1",[work_id],|r|r.get(0)).optional()?.flatten();
        serde_json::from_str(s.as_deref().unwrap_or("null"))?
    } else {Value::Null};
    let verify_fail_count = recent_events
        .iter()
        .filter(|e| e["event"] == "verify_failed")
        .count();
    Ok(Some(json!({
        "planning_kind": "assist_recovery","technical_recovery":technical,"current_instructions":current,"dialogue":dialogue,
        "task_id": task_id,
        "work_id": work_id,
        "assist_id": assist_id,
        "assist_version": version,
        "kind": kind,
        "state": state,
        "resolution_mode": resolution_mode,
        "target_origin": target_origin,
        "target_url": target_url,
        "identity": {
            "id": identity_id,
            "alias": identity_alias,
            "username_masked": username_masked,
        },
        "affected_summary": affected_summary,
        "verification_summary": verification_summary,
        "closed_reason": closed_reason,
        "resumed_work_generation": resumed_gen,
        "verify_fail_count": verify_fail_count,
        "recent_events": recent_events,
    })))
}

/// Applies Leader Agent's structured decision for a runtime assist recovery,
/// issuing a Worker subtask with Leader's explicit `auth_handoff` contract.
pub(super) fn apply_leader_assist_decision(
    tx: &rusqlite::Transaction<'_>,
    manifest: &Value,
    work_id: i64,
    task_id: i64,
    generation: i64,
    answer: Value,
    now: i64,
) -> Result<Value, Error> {
    let Some(pending) = pending_leader_assist_recovery(tx, task_id, work_id)? else {
        return Err(Error::Conflict("no pending assist recovery for Leader"));
    };
    let assist_id = pending["assist_id"]
        .as_str()
        .ok_or(Error::Conflict("missing assist_id"))?;
    let assist_version = pending["assist_version"]
        .as_i64()
        .ok_or(Error::Conflict("missing assist_version"))?;
    if answer["assist_id"].as_str() != Some(assist_id)
        || answer["assist_version"].as_i64() != Some(assist_version)
    {
        return Err(Error::Conflict("assist recovery version changed"));
    }
    let decision = &answer["decision"];
    let choice = decision["choice"]
        .as_str()
        .ok_or(Error::BadRequest("missing Leader assist decision choice"))?;
    let reason = decision["reason"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.chars().count() <= 800)
        .unwrap_or("Leader 已评估协助状态并作出恢复安排");
    let objective = decision["objective"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.chars().count() <= 1024)
        .unwrap_or("按原授权范围继续验证未完成检查");

    if pending["technical_recovery"]==true && choice=="complete_skipped"{return Err(Error::Conflict("no authorized skip"))}
    let mut effective=manifest.clone();
    let address_gap=pending["resolution_mode"]=="provide_material" && pending["target_url"].as_str().unwrap_or("").is_empty()
        && tx.query_row("SELECT EXISTS(SELECT 1 FROM agent_block_events WHERE task_id=? AND work_id=? AND code='target_unresolved')",params![task_id,work_id],|r|r.get::<_,bool>(0))?;
    if address_gap {
        let urls:Vec<_>=pending["dialogue"].as_array().into_iter().flatten().filter(|v|v["type"]=="material")
            .filter_map(|v|v["original"].as_str()).map(str::trim).filter(|s|!s.contains(char::is_whitespace) && reqwest::Url::parse(s).is_ok_and(|u|matches!(u.scheme(),"http"|"https"))).collect();
        if let [url]=urls.as_slice(){
            let old=manifest["case_basis"]["basis_detail"]["target_object"].as_str().unwrap_or("");
            if old.is_empty() || old==*url {effective["case_basis"]["basis_detail"]["target_object"]=json!(url)}
        }
    }
    let targets=super::master_case_planning::agent_exec_targets(&effective);
    let (choice,reason)=if choice=="dispatch_worker" && address_gap && targets.is_none(){
        ("blocked","入口缺失、冲突或范围不匹配，已保留计划，请确认唯一测试地址。")
    }else{(choice,reason)};
    match choice {
        "dispatch_worker" => {
            let mode = pending["resolution_mode"].as_str().unwrap_or("");
            let handoff_mode = match mode {
                "manual_takeover" => "manual_takeover",
                "existing_identity" | "temporary_credential" => "password",
                _ => "none",
            };
            let prev_child: Option<(String, String, Option<String>)> = tx
                .query_row(
                    "SELECT a.proposal_digest, t.objective, t.expectation
                     FROM master_case_activity_workers a
                     JOIN tasks t ON t.id = a.task_id
                     WHERE a.work_id = ?1
                     ORDER BY t.id DESC LIMIT 1",
                    [work_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            let (proposal_digest, mut contract) = if let Some((p_digest, _, prev_exp)) = prev_child {
                let parsed = prev_exp
                    .as_deref()
                    .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                    .unwrap_or_else(|| json!({}));
                (p_digest, parsed)
            } else {
                let p_digest: String = tx
                    .query_row(
                        "SELECT proposal_digest FROM master_planning_results WHERE work_id = ?1 ORDER BY generation DESC LIMIT 1",
                        [work_id],
                        |r| r.get(0),
                    )
                    .optional()?
                    .unwrap_or_else(|| manifest["basis_digest"].as_str().unwrap_or("").to_owned());
                let target_url = pending["target_url"].as_str().unwrap_or("");
                (
                    p_digest.clone(),
                    json!({
                        "kind": "agent-exec-v1",
                        "target": target_url,
                        "work_id": work_id,
                        "generation": generation,
                        "plan_digest": p_digest,
                        "workspace": manifest["workspace_id"],
                    }),
                )
            };
            if contract["kind"]!="agent-exec-v1" || contract["schema_version"].is_null(){
                contract["kind"]=json!("agent-exec-v1");
                contract["schema_version"]=json!(1);
            contract["project_id"]=manifest["project_id"].clone();
            contract["workspace"]=manifest["workspace_id"].clone();
                contract["objective"]=manifest["case_basis"]["objective"].clone();
                contract["test_scope"]=manifest["case_basis"]["test_scope"].clone();
                contract["requirements"]=json!([]);
                contract["reference_urls"]=json!(super::master_case_planning::agent_exec_targets(&manifest).map(|x|x.1).unwrap_or_default());
            }
            if contract["target"].as_str().unwrap_or("").is_empty() && let Some((url,refs,_))=targets {
                contract["target"]=json!(url);
                contract["target_urls"]=json!([url]);
                contract["reference_urls"]=json!(refs);
            }
            contract["parent_task"] = json!(task_id);
            contract["previously_verified"]=json!(super::shared_case_actions::prior_checks(tx,work_id,&contract)?);
            if pending["technical_recovery"]==true || matches!(mode, "provide_decision" | "provide_material") {
                let conditions=if pending["technical_recovery"]==true {pending["current_instructions"]["conditions"].clone()} else {
                    json!(pending["dialogue"].as_array().into_iter().flatten().filter(|r|r["type"]!="discussion").collect::<Vec<_>>())
                };
                if !conditions.as_array().is_none_or(Vec::is_empty) || pending["technical_recovery"]!=true {
                    contract["focus"]=Value::Null;
                }
                contract["leader_guidance"] = json!({
                    "prior_assist":pending["current_instructions"]["assist_id"],
                    "assist_id": assist_id,
                    "assist_version": assist_version,
                    "resolution_mode": mode,
                    "note": pending["verification_summary"],
                    "conditions":conditions,
                    "issued_by_role": "test-leader",
                    "leader_generation": generation,
                    "leader_instruction": objective,
                });
            } else {
                contract["auth_handoff"] = json!({
                    "assist_id": assist_id,
                    "assist_version": assist_version,
                    "mode": handoff_mode,
                    "identity_id": pending["identity"]["id"],
                    "identity_alias": pending["identity"]["alias"],
                    "target_origin": pending["target_origin"],
                    "issued_by_role": "test-leader",
                    "leader_generation": generation,
                    "leader_instruction": objective,
                });
            }
            if contract["kind"] == "agent-exec-v1"
                && let Some(ws) = manifest["workspace_id"].as_str()
                && let Ok(skill_manifest) = super::workspace_skills::resolve_workspace_skills(tx, ws)
            {
                contract["workspace_skill_manifest"] = skill_manifest;
            }
            if pending["technical_recovery"]==true && contract["leader_guidance"]["conditions"].as_array().is_none_or(Vec::is_empty) {
                if let Some(e)=pending["recent_events"].as_array().into_iter().flatten().find(|e|e["event"]=="host_capability_available" && matches!(e["detail"]["capability"].as_str(),Some("focused_followup"|"settled_actions"))){
                    contract["focus"]=e["detail"]["focus"].clone();
                }
            }
            let activity_key = format!("browser-followup-leader-assist-{work_id}-v{assist_version}-g{generation}");
            super::master_case_planning::issue_activity_worker(
                tx,
                work_id,
                manifest,
                &activity_key,
                objective,
                &contract.to_string(),
                &proposal_digest,
                now,
            )?;
            let child_task_id: i64 = tx.query_row(
                "SELECT task_id FROM master_case_activity_workers
                 WHERE work_id = ?1 AND activity_id = ?2
                 ORDER BY rowid DESC LIMIT 1",
                params![work_id, activity_key],
                |r| r.get(0),
            )?;
            if pending["technical_recovery"]==true {
                tx.execute("UPDATE runtime_assist_requests SET state='resumed' WHERE id=? AND state='in_progress'",[assist_id])?;
            }
            let summary = format!(
                "Leader（第 {generation} 代）已评估并派发子任务 TSK-{child_task_id:04}，等待 Worker 回报装载与执行结果"
            );
            tx.execute(
                "UPDATE runtime_assist_requests SET verification_summary = ?1, updated_at = ?2, state=CASE WHEN state='resolved' AND resolution_mode IN ('provide_decision','provide_material') AND resumed_work_generation=?4 THEN 'resumed' ELSE state END WHERE id = ?3",
                params![summary, now, assist_id, generation],
            )?;
            tx.execute(
                "INSERT INTO runtime_assist_events(assist_id, event, actor_id, detail, created_at)
                 VALUES(?1, 'leader_dispatched_worker', 'test-leader', ?2, ?3)",
                params![
                    assist_id,
                    json!({
                        "assist_version": assist_version,
                        "leader_generation": generation,
                        "child_task_id": child_task_id,
                        "handoff_mode": handoff_mode,
                        "reason": reason,
                        "objective": objective,
                    })
                    .to_string(),
                    now
                ],
            )?;
            super::event(tx, task_id, None, "leader_assist_recovery_dispatched", now)?;
            Ok(json!({
                "assist_id": assist_id,
                "choice": choice,
                "child_task_id": child_task_id,
                "leader_generation": generation,
            }))
        }
        "complete_skipped" => {
            tx.execute(
                "UPDATE tasks SET status='submitted', outcome='inconclusive' WHERE id=?1 AND status='received'",
                [task_id],
            )?;
            tx.execute(
                "INSERT INTO runtime_assist_events(assist_id, event, actor_id, detail, created_at)
                 VALUES(?1, 'leader_completed_skipped', 'test-leader', ?2, ?3)",
                params![
                    assist_id,
                    json!({"assist_version": assist_version, "leader_generation": generation, "reason": reason}).to_string(),
                    now
                ],
            )?;
            super::event(tx, task_id, None, "leader_assist_skipped_completed", now)?;
            Ok(json!({"assist_id": assist_id, "choice": choice, "outcome": "inconclusive"}))
        }
        "blocked" => {
            tx.execute(
                "UPDATE runtime_assist_requests
                 SET state='pending', verification_summary=?1, version=version+1, updated_at=?2
                 WHERE id=?3 AND state <> 'closed'",
                params![reason, now, assist_id],
            )?;
            tx.execute(
                "INSERT INTO runtime_assist_events(assist_id, event, actor_id, detail, created_at)
                 VALUES(?1, 'leader_blocked_recovery', 'test-leader', ?2, ?3)",
                params![
                    assist_id,
                    json!({"assist_version": assist_version, "leader_generation": generation, "reason": reason}).to_string(),
                    now
                ],
            )?;
            Ok(json!({"assist_id": assist_id, "choice": choice, "reason": reason}))
        }
        _ => Err(Error::BadRequest("unsupported Leader assist decision choice")),
    }
}

/// Aggregates desensitized collaboration events, Leader reviews, and Worker execution step logs
/// for the Task Detail `#task` timeline view. Never exposes credential secrets.
pub(crate) fn collect_task_timeline(
    db: &Connection,
    evidence_dir: &std::path::Path,
    task_id: i64,
) -> Result<Vec<Value>, Error> {
    collect_task_timeline_opt(db, Some(evidence_dir), task_id)
}

pub(crate) fn collect_task_timeline_opt(
    db: &Connection,
    evidence_dir: Option<&std::path::Path>,
    task_id: i64,
) -> Result<Vec<Value>, Error> {
    let mut entries: Vec<(i64, i64, Value)> = Vec::new();
    let mut seq = 0_i64;

    // 1. Runtime assist events (collaboration timeline)
    let mut assist_stmt = db.prepare(
        "SELECT e.id, e.event, e.actor_id, e.detail, e.created_at, r.target_origin, i.alias
         FROM runtime_assist_events e
         JOIN runtime_assist_requests r ON r.id = e.assist_id
         LEFT JOIN workspace_test_identities i ON i.id = r.identity_id
         WHERE r.task_id = ?1
         ORDER BY e.created_at DESC, e.id DESC
         LIMIT 30",
    )?;
    for row in assist_stmt.query_map([task_id], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, i64>(4)?,
            r.get::<_, String>(5)?,
            r.get::<_, Option<String>>(6)?,
        ))
    })? {
        let (_eid, evt, actor, detail_raw, ts, origin, alias) = row?;
        let d: Value = serde_json::from_str(&detail_raw).unwrap_or(Value::Null);
        let (role, title, detail, task_code, status) = match evt.as_str() {
            "opened" => (
                "Worker / 平台",
                "发起运行时登录协助",
                format!("目标站点 {origin} 需要登录态，等待选择测试身份或接管登录"),
                None,
                "warning",
            ),
            "leader_dispatched_worker" => {
                let cid = d["child_task_id"].as_i64();
                let gen_no = d["leader_generation"].as_i64().unwrap_or(0);
                let reason = d["reason"].as_str().unwrap_or("");
                (
                    "Leader Agent",
                    "Leader 决策并交接账号给 Worker",
                    format!(
                        "第 {gen_no} 代规划完成评估并派发子任务执行登录与测试{}",
                        if reason.is_empty() { String::new() } else { format!("：{reason}") }
                    ),
                    cid.map(|id| format!("TSK-{id:04}")),
                    "info",
                )
            }
            "leader_completed_skipped" => (
                "Leader Agent",
                "Leader 跳过受阻项并收口",
                d["reason"].as_str().unwrap_or("已保留未覆盖说明并收口").to_owned(),
                None,
                "neutral",
            ),
            "leader_blocked_recovery" => (
                "Leader Agent",
                "Leader 诊断协助阻塞",
                d["reason"].as_str().unwrap_or("当前条件无法继续自动恢复，请核对后重试").to_owned(),
                None,
                "danger",
            ),
            "verified_resumed" => (
                "Worker Agent",
                "登录复核通过，已恢复执行",
                format!("目标站点 {origin} 已确认登录成功，继续执行业务检查"),
                None,
                "success",
            ),
            "verify_failed" => {
                let att = d["attempt_id"].as_i64();
                (
                    "Worker Agent",
                    "登录复核未通过",
                    format!(
                        "目标站点 {origin} 仍停留在登录态或复核失败{}",
                        att.map(|a| format!("（尝试 #{a}）")).unwrap_or_default()
                    ),
                    None,
                    "danger",
                )
            }
            s if s.starts_with("resolved:") => {
                let mode = s.trim_start_matches("resolved:");
                let mode_zh = match mode {
                    "existing_identity" => format!("选用已保存账号{}", alias.as_deref().map(|a| format!("「{a}」")).unwrap_or_default()),
                    "temporary_credential" => "提交临时测试账号".to_owned(),
                    "manual_takeover" => "选择本机手动登录".to_owned(),
                    "skip" => "选择跳过此项".to_owned(),
                    "provide_material" => "补充缺失材料".to_owned(),
                    "provide_decision" => "提交澄清裁决".to_owned(),
                    _ => mode.to_owned(),
                };
                let cid = d["spawned_child_task_id"].as_i64();
                let gen_no = d["resumed_work_generation"].as_i64();
                let extra = if let Some(g) = gen_no {
                    format!("，已唤醒 Leader 第 {g} 代规划接续")
                } else if let Some(c) = cid {
                    format!("，已派发子任务 TSK-{c:04}")
                } else {
                    String::new()
                };
                (
                    "用户协作",
                    "提交协助恢复方案",
                    format!("{mode_zh}{extra}"),
                    cid.map(|id| format!("TSK-{id:04}")),
                    "info",
                )
            }
            "interrupted" | "backfilled_interrupted" => (
                "平台",
                "协作中断，等待恢复",
                format!("执行中断或冷恢复回填（{actor}），请重新选择恢复方式"),
                None,
                "warning",
            ),
            _ => ("协作", "协助状态更新", detail_raw, None, "neutral"),
        };
        seq += 1;
        entries.push((
            ts,
            seq,
            json!({
                "ts": ts,
                "role": role,
                "category": "assist",
                "title": title,
                "detail": detail,
                "task_code": task_code,
                "status": status,
            }),
        ));
    }

    // 2. Leader browser fact reviews
    let mut rev_stmt = db.prepare(
        "SELECT r.generation, r.attempt_id, r.decision, r.report, r.submitted_at
         FROM browser_assessments r
         JOIN master_planning_work w ON w.id = r.work_id
         WHERE w.task_id = ?1
         ORDER BY r.submitted_at DESC LIMIT 15",
    )?;
    for row in rev_stmt.query_map([task_id], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
            r.get::<_, i64>(4)?,
        ))
    })? {
        let (gen_no, att, action, raw_rep, ts) = row?;
        let rep: Value = serde_json::from_str(&raw_rep).unwrap_or(Value::Null);
        let summary = rep["decision"]["summary"]
            .as_str()
            .unwrap_or("Leader 已完成本轮观测证据复核");
        let gaps = rep["decision"]["gaps"].as_str().unwrap_or("");
        let detail = if gaps.is_empty() {
            format!("第 {gen_no} 代复核尝试 #{att}（动作：{action}）：{summary}")
        } else {
            format!("第 {gen_no} 代复核尝试 #{att}（动作：{action}）：{summary}；缺口：{gaps}")
        };
        seq += 1;
        entries.push((
            ts,
            seq,
            json!({
                "ts": ts,
                "role": "Leader Agent",
                "category": "leader_review",
                "title": "Leader 评估 Worker 观测证据",
                "detail": detail,
                "task_code": format!("TSK-{task_id:04}"),
                "status": if action == "report" { "success" } else if action == "blocked" { "warning" } else { "info" },
            }),
        ));
    }

    // 3. Worker attempts & structured step_logs (for root task and all exclusive child tasks)
    let mut att_stmt = db.prepare(
        "SELECT a.id, a.task_id, a.status, a.outcome, a.runner_id, a.checkpoint, a.evidence, t.created_at
         FROM attempts a
         JOIN tasks t ON t.id = a.task_id
         WHERE a.task_id = ?1
            OR a.task_id IN (SELECT child_task_id FROM task_lifecycle_exclusive_children WHERE parent_task_id = ?1)
            OR a.task_id IN (
                SELECT w.task_id FROM master_case_activity_workers w
                JOIN master_planning_work pw ON pw.id = w.work_id
                WHERE pw.task_id = ?1
            )
         ORDER BY a.id DESC LIMIT 20",
    )?;
    for row in att_stmt.query_map([task_id], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, Option<String>>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, Option<String>>(5)?,
            r.get::<_, Option<String>>(6)?,
            r.get::<_, i64>(7)?,
        ))
    })? {
        let (att_id, tid, status, outcome, runner, ckpt_raw, ev_raw, created_at) = row?;
        let ckpt: Value = ckpt_raw
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or(Value::Null);
        let obs_reason = ckpt["browser_observation"]
            .as_str()
            .or_else(|| ckpt["phase"].as_str())
            .unwrap_or("");
        let mut step_summary = String::new();
        if let Some(ev_dir) = evidence_dir
            && let Some(ev_str) = ev_raw.as_deref()
            && let Ok(files) = serde_json::from_str::<Vec<crate::model::Evidence>>(ev_str)
            && let Some(first) = files.first()
        {
            let ev_path = ev_dir.join(att_id.to_string()).join(&first.reference);
            if let Ok(bytes) = std::fs::read(&ev_path)
                && let Ok(doc) = serde_json::from_slice::<Value>(&bytes)
                && let Some(steps) = doc["observations"]["step_logs"].as_array()
            {
                let lines: Vec<String> = steps
                    .iter()
                    .take(8)
                    .filter_map(|s| {
                        let d = s["detail"].as_str()?;
                        let mark = if s["ok"].as_bool().unwrap_or(true) { "✓" } else { "✗" };
                        Some(format!("{mark} {d}"))
                    })
                    .collect();
                if !lines.is_empty() {
                    step_summary = format!("｜步骤：{}", lines.join(" → "));
                }
            }
        }
        let reason_zh = match obs_reason {
            "login_required" => "命中登录页（等待登录态）",
            "read_only_partial" => "已完成只读业务观测",
            "task_list_not_visible" => "目标列表未可见",
            "browser_error" => "浏览器执行异常",
            other => other,
        };
        let detail = format!(
            "尝试 #{att_id}（节点 {}）：状态 {} / 结论 {}{}{}",
            runner.chars().take(18).collect::<String>(),
            status,
            outcome.as_deref().unwrap_or("执行中"),
            if reason_zh.is_empty() { String::new() } else { format!(" · {reason_zh}") },
            step_summary
        );
        seq += 1;
        entries.push((
            created_at,
            seq,
            json!({
                "ts": created_at,
                "role": "Worker Agent",
                "category": "worker_attempt",
                "title": format!("子任务 TSK-{tid:04} 执行记录"),
                "detail": detail,
                "task_code": format!("TSK-{tid:04}"),
                "status": match outcome.as_deref() {
                    Some("passed") => "success",
                    Some("failed") => "danger",
                    Some("inconclusive") => "warning",
                    _ => "info",
                },
            }),
        ));
    }

    entries.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    entries.truncate(60);
    Ok(entries.into_iter().map(|(_, _, v)| v).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open_store() -> (tempfile::TempDir, Store) {
        let tmp = tempfile::tempdir().unwrap();
        let store = Store::open(&tmp.path().join("ra122.sqlite"), tmp.path().join("evidence")).unwrap();
        store
            .db
            .execute_batch(
                "INSERT INTO workspaces(id,organization_id) VALUES('ws1','org1');
                 INSERT INTO workspace_projects(workspace_id,id,display_name) VALUES('ws1','p1','项目一');
                 INSERT INTO tasks(id,project_id,source,external_id,objective,status,created_at,role_id)
                 VALUES(21,'p1','master','ext-21','探索工作台','received',100,'test-leader'),
                       (29,'p1','master','ext-29','浏览器子任务','running',110,'test-worker');
                 INSERT INTO task_scopes(task_id,workspace_id,delivery_project_id,origin_workspace_id,origin_delivery_project_id,scope_version)
                 VALUES(21,'ws1','p1','ws1','p1',1),(29,'ws1','p1','ws1','p1',1);
                 INSERT INTO task_lifecycle_exclusive_children(child_task_id,parent_task_id,registered_at) VALUES(29,21,110);
                 INSERT INTO attempts(id,task_id,runner_id,generation,lease_expires_at,status,checkpoint,role_id)
                 VALUES(101,29,'runner-1',1,9999,'running','{}','test-worker');",
            )
            .unwrap();
        (tmp, store)
    }

    #[test]
    fn identity_dpapi_vault_project_default_and_cross_origin_guard() {
        let (_tmp, mut store) = open_store();
        let created = store
            .create_workspace_test_identity(
                "ws1",
                "admin-1",
                CreateIdentityInput {
                    alias: "workbench-readonly".into(),
                    target_system: "SPECUS".into(),
                    environment: "local".into(),
                    login_url: "http://127.0.0.1:8791/workbench".into(),
                    allowed_origins: vec![],
                    business_role: "tester".into(),
                    auth_method: "password".into(),
                    username: "superadmin".into(),
                    password: "secret-pass-123".into(),
                    usage_notes: "仅限本地只读验收".into(),
                },
                200,
            )
            .unwrap();
        assert_eq!(created["verification_state"], "unverified");
        assert_eq!(created["username_masked"], "su***in");
        let iid = created["id"].as_str().unwrap().to_owned();

        // Without project binding, runner MUST NOT traverse workspace identities
        let unbound = store
            .lease_attempt_login_credential(
                "runner-1",
                101,
                LeaseCredentialInput {
                    task_id: 29,
                    generation: 1,
                    target_origin: "http://127.0.0.1:8791".into(),
                    target_url: None,
                    required_role: None,
                },
                210,
            )
            .unwrap();
        assert_eq!(unbound["mode"], "none");

        // Bind to project p1 as default
        store
            .update_project_test_identity(
                "ws1",
                "p1",
                "admin-1",
                ProjectBindingInput {
                    action: "set_default".into(),
                    identity_id: iid.clone(),
                    environment: None,
                    business_role: None,
                    is_default: true,
                },
                215,
            )
            .unwrap();

        // Matching origin leases DPAPI-unsealed credential
        let leased = store
            .lease_attempt_login_credential(
                "runner-1",
                101,
                LeaseCredentialInput {
                    task_id: 29,
                    generation: 1,
                    target_origin: "http://127.0.0.1:8791".into(),
                    target_url: None,
                    required_role: None,
                },
                220,
            )
            .unwrap();
        assert_eq!(leased["mode"], "password");
        assert_eq!(leased["source"], "project_default");
        assert_eq!(leased["username"], "superadmin");
        assert_eq!(leased["password"], "secret-pass-123");

        // Cross-origin MUST be rejected
        let cross = store
            .lease_attempt_login_credential(
                "runner-1",
                101,
                LeaseCredentialInput {
                    task_id: 29,
                    generation: 1,
                    target_origin: "https://evil.example.com".into(),
                    target_url: None,
                    required_role: None,
                },
                225,
            )
            .unwrap();
        assert_eq!(cross["mode"], "none");

        // Disabling immediately stops future leases
        store
            .update_workspace_test_identity(
                "ws1",
                &iid,
                "admin-1",
                UpdateIdentityInput {
                    action: "disable".into(),
                    expected_version: 1,
                    alias: None,
                    target_system: None,
                    environment: None,
                    login_url: None,
                    allowed_origins: None,
                    business_role: None,
                    username: None,
                    password: None,
                    usage_notes: None,
                },
                230,
            )
            .unwrap();
        let after_disable = store
            .lease_attempt_login_credential(
                "runner-1",
                101,
                LeaseCredentialInput {
                    task_id: 29,
                    generation: 1,
                    target_origin: "http://127.0.0.1:8791".into(),
                    target_url: None,
                    required_role: None,
                },
                235,
            )
            .unwrap();
        assert_eq!(after_disable["mode"], "none");
    }

    #[test]
    fn runtime_assist_merge_temporary_secret_destruction_and_conflict_guard() {
        let (_tmp, mut store) = open_store();
        let a1 = store
            .report_attempt_login_outcome(
                "runner-1",
                101,
                ReportAssistInput {
                    task_id: 29,
                    generation: 1,
                    event: "login_required".into(),
                    target_url: "http://127.0.0.1:8791/workbench?workspace=ws1#tasks".into(),
                    assist_id: None,
                    identity_id: None,
                    summary: None,
                },
                300,
            )
            .unwrap();
        assert_eq!(a1["task_id"], 21); // Anchored to parent task
        assert_eq!(a1["merged"], false);
        let aid = a1["id"].as_str().unwrap().to_owned();

        // Repeated report merges into same assist UUID
        let a2 = store
            .report_attempt_login_outcome(
                "runner-1",
                101,
                ReportAssistInput {
                    task_id: 29,
                    generation: 1,
                    event: "login_required".into(),
                    target_url: "http://127.0.0.1:8791/workbench?workspace=ws1#tasks".into(),
                    assist_id: None,
                    identity_id: None,
                    summary: None,
                },
                305,
            )
            .unwrap();
        assert_eq!(a2["id"], aid);
        assert_eq!(a2["merged"], true);

        // Resolve with temporary credential
        let res = store
            .resolve_runtime_assist(
                &aid,
                "operator-1",
                ResolveAssistInput {
                    expected_version: 1,
                    mode: "temporary_credential".into(),
                    identity_id: None,
                    username: Some("tempuser".into()),
                    password: Some("temppass".into()),
                    note: None,
                    affinity_node_id: None,
                    save_for_reuse: false,
                    alias: None,
                },
                310,
            )
            .unwrap();
        assert_eq!(res["state"], "resolved");

        // Stale version conflict rejected
        assert!(
            store
                .resolve_runtime_assist(
                    &aid,
                    "operator-2",
                    ResolveAssistInput {
                        expected_version: 1,
                        mode: "manual_takeover".into(),
                        identity_id: None,
                        username: None,
                        password: None,
                        note: None,
                        affinity_node_id: None,
                        save_for_reuse: false,
                        alias: None,
                    },
                    312,
                )
                .is_err()
        );

        // Runner leases temporary credential
        let leased = store
            .lease_attempt_login_credential(
                "runner-1",
                101,
                LeaseCredentialInput {
                    task_id: 29,
                    generation: 1,
                    target_origin: "http://127.0.0.1:8791".into(),
                    target_url: None,
                    required_role: None,
                },
                315,
            )
            .unwrap();
        assert_eq!(leased["source"], "temporary_credential");
        assert_eq!(leased["username"], "tempuser");

        // Verification destroys temporary sealed secret
        store
            .report_attempt_login_outcome(
                "runner-1",
                101,
                ReportAssistInput {
                    task_id: 29,
                    generation: 1,
                    event: "login_verified".into(),
                    target_url: "http://127.0.0.1:8791/workbench".into(),
                    assist_id: Some(aid),
                    identity_id: None,
                    summary: Some("已确认登录进入任务列表".into()),
                },
                320,
            )
            .unwrap();
        let remaining: i64 = store
            .db
            .query_row("SELECT COUNT(*) FROM runtime_assist_sealed_secrets", [], |r| r.get(0))
            .unwrap();
        assert_eq!(remaining, 0);
    }

    #[test]
    fn cold_recovery_backfill_planning_wakeup_and_projection_destick_ra02_ra04() {
        let (_tmp, mut store) = open_store();
        // Simulate TSK-0022: parent task 21 with master_planning_work + dispatch + submitted login_required attempt
        store
            .db
            .execute_batch(
                "PRAGMA foreign_keys = OFF;
                 INSERT INTO master_planning_work(id,intake_key,ordinal,attribution_version,task_id,scope_version,manifest,digest,created_by,created_at,state)
                 VALUES(14,'ik-21',1,1,21,1,'{}','dig-14','u1',100,'ready');
                 INSERT INTO master_planning_leases(work_id,generation,runner_id,binding_digest,manifest_digest,acquired_at,expires_at,loaded_at,accepted_at)
                 VALUES(14,3,'runner-1','bd','dig-14',110,230,110,110);
                 INSERT INTO master_planning_dispatch(work_id,version,tier,priority,opened_at,deadline,skipped,reason,eligible_fingerprint)
                 VALUES(14,3,0,0,110,170,'[]','lease_replacement','fp');
                 INSERT INTO master_case_activity_workers(case_id,activity_id,work_id,task_id,proposal_digest)
                 VALUES(17,'browser-followup-14',14,29,'pdig');
                 UPDATE attempts SET status='submitted', outcome='inconclusive',
                        checkpoint='{\"execution_kind\":\"browser_exploration\",\"browser_observation\":\"login_required\"}'
                 WHERE id=101;
                 UPDATE tasks SET objective='请探索测试 http://127.0.0.1:8791/workbench?workspace=ws1#tasks' WHERE id=21;
                 PRAGMA foreign_keys = ON;",
            )
            .unwrap();

        // 1. Backfill materializes an `interrupted` assist anchored to source_attempt_id=101
        let backfilled = store
            .backfill_interrupted_login_assist(21, "admin-1", 400)
            .unwrap()
            .expect("should backfill interrupted assist");
        assert_eq!(backfilled["state"], "interrupted");
        assert_eq!(backfilled["source_attempt_id"], 101);
        let aid = backfilled["id"].as_str().unwrap().to_owned();

        // Projection reflects interrupted state before recovery
        let before = crate::store::object_projection::project_task_summary(
            &store.db,
            21,
            "请探索测试 http://127.0.0.1:8791/workbench?workspace=ws1#tasks",
            None,
            405,
        )
        .unwrap();
        assert_eq!(before["effective_status"], "waiting");
        assert_eq!(before["action_badge"]["code"], "awaiting_assist");
        assert_eq!(before["action_badge"]["interrupted"], true);

        // 2. Resolve with temporary credential -> wakes up master_planning_dispatch (version 3 -> 4, gen 4)
        let resolved = store
            .resolve_runtime_assist(
                &aid,
                "admin-1",
                ResolveAssistInput {
                    expected_version: 1,
                    mode: "temporary_credential".into(),
                    identity_id: None,
                    username: Some("qa-admin".into()),
                    password: Some("qa-pass-999".into()),
                    note: None,
                    affinity_node_id: None,
                    save_for_reuse: true,
                    alias: None,
                },
                410,
            )
            .unwrap();
        assert_eq!(resolved["state"], "resolved");
        assert_eq!(resolved["wakeup_triggered"], true);
        assert_eq!(resolved["resumed_work_generation"], 4);

        let disp_ver: i64 = store
            .db
            .query_row("SELECT version FROM master_planning_dispatch WHERE work_id=14", [], |r| r.get(0))
            .unwrap();
        assert_eq!(disp_ver, 4);

        // 3. Projection de-sticking: old submitted attempt #101 no longer glues task 21 to awaiting_assist!
        let after = crate::store::object_projection::project_task_summary(
            &store.db,
            21,
            "请探索测试 http://127.0.0.1:8791/workbench?workspace=ws1#tasks",
            None,
            415,
        )
        .unwrap();
        assert_ne!(after["action_badge"]["code"], "awaiting_assist");
    }

    #[test]
    fn manual_takeover_affinity_and_safety_redlines_ra05_ra06() {
        let (_tmp, mut store) = open_store();
        // Open login assist on task 21 with source attempt 101 (runner-1)
        let opened = store
            .open_or_merge_runtime_assist(
                "runner-1",
                CreateAssistInput {
                    task_id: 29,
                    activity_id: "browser_exploration".into(),
                    kind: "login".into(),
                    target_url: "http://127.0.0.1:8791/workbench".into(),
                    required_role: String::new(),
                    affected_summary: "需要本机接管".into(),
                    source_attempt_id: Some(101),
                    affinity_node_id: None,
                    checkpoint_json: None,
                },
                500,
            )
            .unwrap();
        let aid = opened["id"].as_str().unwrap().to_owned();

        // Mark interrupted then reopen via manual_takeover -> binds affinity_node_id = runner-1
        let inter = store
            .mark_runtime_assist_interrupted(&aid, "system", "node_disconnected", 505)
            .unwrap();
        assert_eq!(inter["state"], "interrupted");
        assert_eq!(inter["version"], 2);

        let takeover = store
            .resolve_runtime_assist(
                &aid,
                "admin-1",
                ResolveAssistInput {
                    expected_version: 2,
                    mode: "manual_takeover".into(),
                    identity_id: None,
                    username: None,
                    password: None,
                    note: None,
                    affinity_node_id: None,
                    save_for_reuse: false,
                    alias: None,
                },
                510,
            )
            .unwrap();
        assert_eq!(takeover["state"], "in_progress");
        assert_eq!(takeover["affinity_node_id"], "runner-1");

        // Another runner (runner-2) MUST get affinity_mismatch, not steal the takeover session
        store
            .db
            .execute_batch(
                "UPDATE attempts SET status='submitted', outcome='inconclusive' WHERE id=101;
                 INSERT INTO attempts(id,task_id,runner_id,generation,lease_expires_at,status,checkpoint,role_id)
                 VALUES(102,29,'runner-2',2,9999,'running','{}','test-worker');",
            )
            .unwrap();
        let mismatch = store
            .lease_attempt_login_credential(
                "runner-2",
                102,
                LeaseCredentialInput {
                    task_id: 29,
                    generation: 2,
                    target_origin: "http://127.0.0.1:8791".into(),
                    target_url: None,
                    required_role: None,
                },
                515,
            )
            .unwrap();
        assert_eq!(mismatch["mode"], "affinity_mismatch");
        assert_eq!(mismatch["affinity_node_id"], "runner-1");

        // Safety redline RA-06: terminal task refuses recovery
        store
            .db
            .execute("UPDATE tasks SET status='submitted', outcome='passed' WHERE id=21", [])
            .unwrap();
        let err = store.resolve_runtime_assist(
            &aid,
            "admin-1",
            ResolveAssistInput {
                expected_version: 3,
                mode: "skip".into(),
                identity_id: None,
                username: None,
                password: None,
                note: Some("try on completed".into()),
                affinity_node_id: None,
                save_for_reuse: false,
                alias: None,
            },
            520,
        );
        assert!(err.is_err());
    }

    #[test]
    fn leader_mediated_assist_recovery_and_task_timeline_w6() {
        let (_tmp, mut store) = open_store();
        store
            .db
            .execute_batch(
                "PRAGMA foreign_keys = OFF;
                 UPDATE tasks SET status='submitted', outcome='inconclusive' WHERE id=29;
                 INSERT INTO master_planning_work(id,intake_key,ordinal,attribution_version,task_id,scope_version,manifest,digest,created_by,created_at,state)
                 VALUES(50,'ik-21',1,1,21,1,'{\"workspace_id\":\"ws1\",\"project_id\":\"p1\",\"task_id\":21,\"case_basis\":{\"case_id\":18,\"task_id\":21,\"workspace_id\":\"ws1\",\"project_id\":\"p1\"}}','d50','u1',100,'ready');
                 INSERT INTO master_planning_leases(work_id,generation,runner_id,binding_digest,manifest_digest,acquired_at,expires_at,loaded_at,accepted_at)
                 VALUES(50,1,'runner-1','b1','d50',100,160,101,105);
                 INSERT INTO master_planning_dispatch(work_id,version,tier,priority,opened_at,deadline,skipped,reason,eligible_fingerprint)
                 VALUES(50,1,0,0,100,160,'[]','initial','fp');
                 PRAGMA foreign_keys = ON;",
            )
            .unwrap();
        let id = store
            .create_workspace_test_identity(
                "ws1",
                "admin-1",
                CreateIdentityInput {
                    alias: "超管".into(),
                    target_system: "SPECUS".into(),
                    environment: "local".into(),
                    login_url: "http://127.0.0.1:8791/workbench".into(),
                    allowed_origins: vec!["http://127.0.0.1:8791".into()],
                    business_role: "admin".into(),
                    auth_method: "password".into(),
                    username: "superadmin".into(),
                    password: "SecretPass123!".into(),
                    usage_notes: "".into(),
                },
                110,
            )
            .unwrap();
        let opened = store
            .open_or_merge_runtime_assist(
                "runner-1",
                CreateAssistInput {
                    task_id: 21,
                    activity_id: "browser_exploration".into(),
                    kind: "login".into(),
                    target_url: "http://127.0.0.1:8791/workbench?workspace=ws1#tasks".into(),
                    required_role: "".into(),
                    affected_summary: "命中登录页".into(),
                    source_attempt_id: Some(101),
                    affinity_node_id: None,
                    checkpoint_json: None,
                },
                120,
            )
            .unwrap();
        let aid = opened["id"].as_str().unwrap().to_owned();

        // Resolving assist MUST wake Leader (no direct Worker bypass)
        let resolved = store
            .resolve_runtime_assist(
                &aid,
                "admin-1",
                ResolveAssistInput {
                    expected_version: 1,
                    mode: "existing_identity".into(),
                    identity_id: Some(id["id"].as_str().unwrap().to_owned()),
                    username: None,
                    password: None,
                    note: None,
                    affinity_node_id: None,
                    save_for_reuse: false,
                    alias: None,
                },
                130,
            )
            .unwrap();
        assert_eq!(resolved["wakeup_triggered"], true);
        assert_eq!(resolved["resumed_work_generation"], 2);
        assert!(resolved["spawned_child_task_id"].is_null());

        // Leader receives pending assist recovery context (with masked username only, zero password)
        let tx = store.db.transaction().unwrap();
        let ctx = pending_leader_assist_recovery(&tx, 21, 50)
            .unwrap()
            .expect("Leader must see pending assist recovery");
        assert_eq!(ctx["assist_id"], aid);
        assert_eq!(ctx["identity"]["alias"], "超管");
        assert!(!ctx.to_string().contains("SecretPass123!"));
        tx.commit().unwrap();

        // Task Detail timeline exposes desensitized collaboration events
        let timeline = collect_task_timeline(&store.db, &store.evidence_dir, 21).unwrap();
        assert!(timeline.len() >= 2);
        let serialized = serde_json::to_string(&timeline).unwrap();
        assert!(serialized.contains("提交协助恢复方案"));
        assert!(serialized.contains("发起运行时登录协助"));
        assert!(!serialized.contains("SecretPass123!"));

        // Follow-up round after `login_verified` (`state='resumed'`) MUST still lease active `existing_identity`
        store
            .report_attempt_login_outcome(
                "runner-1",
                101,
                ReportAssistInput {
                    task_id: 29,
                    generation: 1,
                    event: "login_verified".into(),
                    target_url: "http://127.0.0.1:8791/workbench?workspace=ws1#tasks".into(),
                    assist_id: Some(aid.clone()),
                    identity_id: Some(id["id"].as_str().unwrap().to_owned()),
                    summary: Some("ok".into()),
                },
                140,
            )
            .unwrap();
        let carried = store
            .lease_attempt_login_credential(
                "runner-1",
                101,
                LeaseCredentialInput {
                    task_id: 29,
                    generation: 1,
                    target_origin: "http://127.0.0.1:8791".into(),
                    target_url: Some("http://127.0.0.1:8791/workbench?workspace=ws1#tasks".into()),
                    required_role: None,
                },
                145,
            )
            .unwrap();
        assert_eq!(carried["mode"], "password");
        assert_eq!(carried["source"], "assist_identity");
        assert_eq!(carried["alias"], "超管");

        // Disabled/revoked identity must NOT be leased even after `resumed`
        store
            .db
            .execute(
                "UPDATE workspace_test_identities SET status='disabled' WHERE id=?1",
                [id["id"].as_str().unwrap()],
            )
            .unwrap();
        let revoked = store
            .lease_attempt_login_credential(
                "runner-1",
                101,
                LeaseCredentialInput {
                    task_id: 29,
                    generation: 1,
                    target_origin: "http://127.0.0.1:8791".into(),
                    target_url: Some("http://127.0.0.1:8791/workbench?workspace=ws1#tasks".into()),
                    required_role: None,
                },
                146,
            )
            .unwrap();
        assert_eq!(revoked["mode"], "none");
    }
}
