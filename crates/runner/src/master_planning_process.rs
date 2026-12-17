use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanningProcess {
    pub runner_id: String,
    pub work_id: i64,
    pub generation: i64,
    pub manifest_digest: String,
    pub lease_expires_at: i64,
    pub direct: bool,
}

impl PlanningProcess {
    pub fn valid(&self) -> bool {
        self.work_id > 0
            && self.generation > 0
            && self.lease_expires_at > 0
            && !self.runner_id.is_empty()
            && self.runner_id.len() <= 96
            && self
                .runner_id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
            && self.manifest_digest.len() == 64
            && self
                .manifest_digest
                .bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManagedPlanningInput {
    pub process: PlanningProcess,
    pub manifest_json: String,
    #[serde(default)]
    pub scope_only: bool,
}
