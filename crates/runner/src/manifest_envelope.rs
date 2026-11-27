use serde::{Deserialize, Serialize};

use crate::{
    Result,
    coordinator::{Claim, sha256},
};

pub const VERSION: u32 = 1;

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Envelope {
    schema_version: u32,
    pub manifest_id: String,
    project_id: String,
    task_id: i64,
    attempt_id: i64,
    role_id: String,
    policy_version: String,
    generation: i64,
    asset_digest: String,
    workspace_policy: String,
    launch_policy: String,
    codex_metadata: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub integrity_digest: Option<String>,
}

impl Envelope {
    pub fn verify(&self, claim: &Claim) -> Result<()> {
        if self.schema_version != VERSION {
            return Err("unsupported issued manifest envelope version".into());
        }
        if self.project_id != claim.project_id
            || self.task_id != claim.task_id
            || self.attempt_id != claim.attempt_id
            || self.generation != claim.generation
            || self.role_id != claim.role_id
            || self.asset_digest != claim.manifest.digest
            || self.manifest_id != format!("attempt-{}-g{}", claim.attempt_id, claim.generation)
        {
            return Err("issued manifest envelope does not match the dispatch identity".into());
        }
        if self.policy_version != "engineering-local-v1"
            || self.workspace_policy != "isolated_attempt_v1"
            || self.launch_policy != "controlled_fixture_v1"
            || self.codex_metadata != "unprobed"
        {
            return Err("issued manifest envelope requests an unsupported execution policy".into());
        }
        let declared = self
            .integrity_digest
            .as_deref()
            .ok_or("issued manifest envelope has no integrity digest")?;
        let mut payload = self.clone();
        payload.integrity_digest = None;
        if sha256(&serde_json::to_vec(&payload)?) != declared {
            return Err("issued manifest envelope integrity digest mismatch".into());
        }
        Ok(())
    }
}
