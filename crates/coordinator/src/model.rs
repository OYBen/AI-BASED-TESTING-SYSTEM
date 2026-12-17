use serde::{Deserialize, Serialize};

#[derive(Debug)]
pub(crate) enum Error {
    BadRequest(&'static str),
    Unauthorized,
    Forbidden(&'static str),
    NotFound,
    Conflict(&'static str),
    Unavailable(&'static str),
    Internal(String),
}

impl From<rusqlite::Error> for Error {
    fn from(error: rusqlite::Error) -> Self {
        Self::Internal(error.to_string())
    }
}

impl From<serde_json::Error> for Error {
    fn from(error: serde_json::Error) -> Self {
        Self::Internal(error.to_string())
    }
}

#[derive(Clone, Copy, Default, Deserialize, Eq, Hash, PartialEq, Serialize)]
pub(crate) enum RoleId {
    #[serde(rename = "test-leader")]
    Leader,
    #[default]
    #[serde(rename = "test-worker")]
    Worker,
    #[serde(rename = "test-auditor")]
    Auditor,
    #[serde(rename = "test-asset")]
    Asset,
    #[serde(rename = "test-repeator")]
    Repeator,
}

impl RoleId {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Leader => "test-leader",
            Self::Worker => "test-worker",
            Self::Auditor => "test-auditor",
            Self::Asset => "test-asset",
            Self::Repeator => "test-repeator",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Intake {
    pub(crate) project_id: String,
    pub(crate) source: String,
    pub(crate) external_id: String,
    pub(crate) objective: String,
    #[serde(default)]
    pub(crate) role_id: RoleId,
}

#[derive(Serialize)]
pub(crate) struct Task {
    pub(crate) id: i64,
    pub(crate) project_id: String,
    pub(crate) objective: String,
    pub(crate) role_id: String,
    pub(crate) status: String,
    pub(crate) created_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) outcome: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) blocked_reason: Option<String>,
}

#[derive(Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Asset {
    pub(crate) id: String,
    pub(crate) version: String,
    pub(crate) digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) kind: Option<RoleArtifactKind>,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RoleArtifactKind {
    Agents,
    Skill,
    Hook,
    Rules,
    Knowledge,
}

#[derive(Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RoleArtifactDisposition {
    Materialized,
    VerifiedDisabled,
}

#[derive(Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LoadProvenance {
    pub(crate) id: String,
    pub(crate) version: String,
    pub(crate) digest: String,
    pub(crate) kind: RoleArtifactKind,
    pub(crate) path: String,
    pub(crate) disposition: RoleArtifactDisposition,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Manifest {
    pub(crate) digest: String,
    pub(crate) assets: Vec<Asset>,
}

#[derive(Serialize)]
pub(crate) struct IssuedManifest {
    #[serde(flatten)]
    pub(crate) assets_manifest: Manifest,
    pub(crate) role_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) envelope: Option<crate::manifest_contract::Envelope>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Release {
    pub(crate) expectation: String,
    pub(crate) manifest: Manifest,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AssetRevision {
    pub(crate) project_id: String,
    pub(crate) asset_id: String,
    pub(crate) version: String,
    pub(crate) digest: String,
}

#[derive(Serialize)]
pub(crate) struct AssetWithdrawal {
    #[serde(flatten)]
    pub(crate) asset: AssetRevision,
    pub(crate) withdrawn_at: i64,
}

#[derive(Serialize)]
pub(crate) struct Claim {
    pub(crate) task_id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) workspace_execution: Option<serde_json::Value>,
    pub(crate) project_id: String,
    pub(crate) objective: String,
    pub(crate) expectation: String,
    pub(crate) attempt_id: i64,
    pub(crate) generation: i64,
    pub(crate) lease_expires_at: i64,
    pub(crate) role_id: String,
    pub(crate) manifest: IssuedManifest,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) review_source: Option<crate::review_api::ReviewSource>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) repeat_context: Option<crate::repeat_api::RepeatContext>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) defect_context: Option<crate::defect_api::DefectContext>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) seal_context: Option<crate::seal_api::SealContext>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) impact_context: Option<crate::fix_impact_api::ImpactContext>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) tool_scope: Option<crate::tool_broker_api::Scope>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) runtime_order_resources: Vec<i64>,
    pub(crate) runtime_fixture_tool: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ClaimRequest {
    pub(crate) runner_id: String,
    #[serde(default = "default_role_ids")]
    pub(crate) role_ids: Vec<RoleId>,
    pub(crate) manifest_envelope_version: Option<u32>,
    #[serde(default)]
    pub(crate) defect_verification: bool,
    #[serde(default)]
    pub(crate) seal_verification: bool,
    #[serde(default)]
    pub(crate) impact_verification: bool,
}

fn default_role_ids() -> Vec<RoleId> {
    vec![RoleId::Worker]
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct Fence {
    pub(crate) runner_id: String,
    pub(crate) generation: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) role_id: Option<RoleId>,
}

#[derive(Deserialize)]
pub(crate) struct Loaded {
    #[serde(flatten)]
    pub(crate) fence: Fence,
    pub(crate) manifest_digest: String,
    pub(crate) assets: Vec<Asset>,
    pub(crate) workspace_id: Option<String>,
    #[serde(default)]
    pub(crate) load_provenance: Vec<LoadProvenance>,
    pub(crate) manifest_id: Option<String>,
    pub(crate) manifest_envelope_digest: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct LoadFailed {
    #[serde(flatten)]
    pub(crate) fence: Fence,
    pub(crate) reason: String,
}

#[derive(Deserialize)]
pub(crate) struct Checkpoint {
    #[serde(flatten)]
    pub(crate) fence: Fence,
    pub(crate) checkpoint: serde_json::Value,
}

#[derive(Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Outcome {
    Passed,
    Failed,
    Inconclusive,
}

impl Outcome {
    pub(crate) fn as_str(&self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::Failed => "failed",
            Self::Inconclusive => "inconclusive",
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Evidence {
    pub(crate) reference: String,
    pub(crate) digest: String,
}

#[derive(Deserialize)]
pub(crate) struct EvidenceUpload {
    #[serde(flatten)]
    pub(crate) fence: Fence,
    pub(crate) digest: String,
    pub(crate) content: String,
}

#[derive(Deserialize)]
pub(crate) struct Submission {
    #[serde(flatten)]
    pub(crate) fence: Fence,
    pub(crate) outcome: Outcome,
    pub(crate) evidence: Vec<Evidence>,
}

#[derive(Serialize)]
pub(crate) struct AttemptHistory {
    pub(crate) id: i64,
    pub(crate) runner_id: String,
    pub(crate) generation: i64,
    pub(crate) role_id: String,
    pub(crate) status: String,
    pub(crate) lease_expires_at: i64,
    pub(crate) outcome: Option<String>,
    pub(crate) evidence: Vec<Evidence>,
    pub(crate) load_failure: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) workspace_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) manifest: Option<IssuedManifest>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) load_provenance: Vec<LoadProvenance>,
}

#[derive(Deserialize, Serialize)]
pub(crate) struct StopReceipt {
    #[serde(flatten)]
    pub(crate) fence: Fence,
    pub(crate) inspector_id: String,
    pub(crate) observed_at: i64,
    pub(crate) observation: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Revoke {
    pub(crate) attempt_id: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Requeue {
    pub(crate) attempt_id: i64,
    pub(crate) reconciliation_reference: String,
    pub(crate) side_effects_confirmed: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct OutboxQuery {
    pub(crate) after: Option<i64>,
    pub(crate) limit: Option<i64>,
}

#[derive(Serialize)]
pub(crate) struct OutboxEntry {
    pub(crate) id: i64,
    pub(crate) kind: String,
    pub(crate) task_id: i64,
    pub(crate) project_id: String,
    pub(crate) attempt_id: Option<i64>,
    pub(crate) created_at: i64,
    pub(crate) status: String,
}
