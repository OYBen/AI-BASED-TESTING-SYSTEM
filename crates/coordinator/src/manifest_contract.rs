use serde::{Deserialize, Serialize};

use crate::{evidence, model::Error};

pub(crate) const VERSION: u32 = 1;

#[derive(Deserialize, Serialize)]
pub(crate) struct Envelope {
    #[serde(flatten)]
    fields: Fields,
    integrity_digest: String,
}

#[derive(Deserialize, Serialize)]
struct Fields {
    schema_version: u32,
    manifest_id: String,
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
}

impl Envelope {
    pub(crate) fn issue(
        project_id: &str,
        task_id: i64,
        attempt_id: i64,
        role_id: &str,
        generation: i64,
        asset_digest: &str,
    ) -> Result<Self, Error> {
        let fields = Fields {
            schema_version: VERSION,
            manifest_id: format!("attempt-{attempt_id}-g{generation}"),
            project_id: project_id.to_owned(),
            task_id,
            attempt_id,
            role_id: role_id.to_owned(),
            policy_version: String::from("engineering-local-v1"),
            generation,
            asset_digest: asset_digest.to_owned(),
            workspace_policy: String::from("isolated_attempt_v1"),
            launch_policy: String::from("controlled_fixture_v1"),
            codex_metadata: String::from("unprobed"),
        };
        let integrity_digest = evidence::digest(&serde_json::to_vec(&fields)?);
        Ok(Self {
            fields,
            integrity_digest,
        })
    }

    pub(crate) fn matches_receipt(&self, id: Option<&str>, digest: Option<&str>) -> bool {
        id == Some(self.fields.manifest_id.as_str())
            && digest == Some(self.integrity_digest.as_str())
    }
}
