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

fn origin_allowed(allowed_origins_json: &str, target_origin: &str) -> bool {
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
        let target_url = objective
            .split_whitespace()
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
                    let sref = seal_credential_payload(&tx, u, p, now)?;
                    next_affinity = None;
                    if input.save_for_reuse {
                        // RA-UX-05: Lightweight inline save — auto-generate alias & bind to project without heavy form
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

        // W3-R2: Cold-recovery drift check + direct browser followup subtask spawn (no redundant Leader wakeup!)
        let mut wakeup_triggered = false;
        let mut resumed_work_generation: Option<i64> = None;
        let mut spawned_child_task_id: Option<i64> = None;
        let mut drifted = false;
        let target_node_idle = super::project_execution_nodes::workspace_has_idle_node(&tx, &workspace_id, now)
            .unwrap_or(false);
        if matches!(next_state, "resolved" | "in_progress" | "closed") && !task_is_paused {
            let work_row: Option<(i64, i64, String, i64)> = tx
                .query_row(
                    "SELECT w.id,
                            COALESCE((SELECT MAX(generation) FROM master_planning_leases WHERE work_id = w.id), 0),
                            w.manifest,
                            w.scope_version
                     FROM master_planning_work w
                     WHERE w.task_id = ?1 AND w.state = 'ready'
                     ORDER BY w.id DESC LIMIT 1",
                    [task_id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()?;
            if let Some((work_id, latest_gen, work_manifest_raw, work_scope_ver)) = work_row {
                // Check scope_version & project active status before direct-spawning Worker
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

                // Path B (fast-path): For login/credential recovery without drift, directly spawn Worker subtask
                // and DO NOT simultaneously wake Leader (avoids empty 120s Leader lease contention).
                if !drifted
                    && matches!(
                        effective_mode,
                        "existing_identity" | "temporary_credential" | "manual_takeover"
                    )
                {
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
                    if !has_active_child
                        && let Ok(manifest_val) = serde_json::from_str::<Value>(&work_manifest_raw)
                    {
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
                        if let Some((proposal_digest, prev_objective, prev_expectation)) = prev_child {
                            let activity_key = format!("browser-followup-assist-{}-v{}", now, cur_ver + 1);
                            let exp_str = prev_expectation.unwrap_or_default();
                            let _ = tx.execute_batch("SAVEPOINT ra_spawn_child");
                            match super::master_case_planning::issue_activity_worker(
                                &tx,
                                work_id,
                                &manifest_val,
                                &activity_key,
                                &prev_objective,
                                &exp_str,
                                &proposal_digest,
                                now,
                            ) {
                                Ok(()) => {
                                    let _ = tx.execute_batch("RELEASE ra_spawn_child");
                                    spawned_child_task_id = tx
                                        .query_row(
                                            "SELECT task_id FROM master_case_activity_workers
                                             WHERE work_id = ?1 AND activity_id = ?2
                                             ORDER BY rowid DESC LIMIT 1",
                                            params![work_id, activity_key],
                                            |r| r.get(0),
                                        )
                                        .optional()?;
                                }
                                Err(_) => {
                                    let _ = tx.execute_batch("ROLLBACK TO ra_spawn_child; RELEASE ra_spawn_child");
                                }
                            }
                        }
                    }
                }

                // Path A (skip / material / decision / drift / fallback when no child spawned): wake Leader!
                if spawned_child_task_id.is_none() {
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
                        wakeup_triggered = true;
                        resumed_work_generation = Some(next_gen);
                    }
                } else {
                    wakeup_triggered = true;
                }
            }
        }

        let final_verification_note = if let Some(cid) = spawned_child_task_id {
            Some(format!(
                "已派发续跑子任务 TSK-{cid:04}，{}{}",
                if target_node_idle {
                    "执行机空闲，预计数秒内开始执行"
                } else {
                    "当前节点正忙，已入队等待空闲后自动接续"
                },
                if effective_mode == "manual_takeover" {
                    "（同机节点将弹出隔离 Chrome 登录窗口）"
                } else {
                    "（将自动代填账号并复核）"
                }
            ))
        } else if drifted {
            Some("检测到任务范围/版本已变更，已自动唤醒 Leader 重编规划".to_owned())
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
            destroy_sealed_secret(&tx, &old_ref)?;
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
        tx.commit()?;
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

        // Priority 1: Explicit runtime assist resolution on this task & origin
        let assist: Option<(String, String, Option<String>, Option<String>, Option<String>)> = self
            .db
            .query_row(
                "SELECT id, resolution_mode, identity_id, temporary_secret_ref, affinity_node_id
                 FROM runtime_assist_requests
                 WHERE task_id = ?1 AND kind = 'login' AND target_origin = ?2
                   AND state IN ('resolved', 'in_progress') AND resolution_mode IS NOT NULL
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
                            "assist_id": assist_id,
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
                                "assist_id": assist_id,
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
}
