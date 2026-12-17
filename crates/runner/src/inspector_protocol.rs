use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Control {
    Start { attempt: Attempt },
    StartAppServer { attempt: AppServerAttempt },
    Renew { lease_expires_at: i64 },
    AppServerInput { frame: Value },
    CloseAppServerInput,
}

#[derive(Deserialize, Serialize)]
pub struct AppServerAttempt {
    pub attempt_id: i64,
    pub generation: i64,
    pub runner_id: String,
    pub role_id: String,
    pub workspace_id: String,
    pub lease_expires_at: i64,
    pub executable: PathBuf,
    pub outbox: PathBuf,
}

#[derive(Deserialize, Serialize)]
pub struct Attempt {
    pub attempt_id: i64,
    pub generation: i64,
    pub runner_id: String,
    pub role_id: String,
    pub workspace_id: String,
    pub lease_expires_at: i64,
    pub observer: PathBuf,
    pub observer_digest: String,
    pub origin: String,
    pub scenario: String,
    pub outbox: PathBuf,
}
