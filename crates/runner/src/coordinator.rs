use std::{env, fs, io::Read, path::Path, time::Duration};

use reqwest::{
    StatusCode, Url,
    blocking::{Client, Response},
    redirect::Policy,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{
    Result,
    manifest_envelope::{Envelope, VERSION as MANIFEST_ENVELOPE_VERSION},
    role_load::{ArtifactKind, Receipt},
};

const MAX_RESPONSE_BYTES: u64 = 1024 * 1024;
pub const WORKER_ROLE: &str = "test-worker";
pub const REPEAT_ROLE: &str = "test-repeator";

pub struct Coordinator {
    client: Client,
    base_url: Url,
    token: String,
    runner_id: String,
}

#[derive(Deserialize)]
pub struct Claim {
    pub task_id: i64,
    pub project_id: String,
    pub objective: String,
    pub expectation: String,
    pub attempt_id: i64,
    pub generation: i64,
    pub lease_expires_at: i64,
    #[serde(default = "default_role")]
    pub role_id: String,
    pub manifest: Manifest,
    #[serde(default)]
    pub repeat_context: Option<RepeatContext>,
    pub defect_context: Option<DefectContext>,
    pub seal_context: Option<SealContext>,
    pub impact_context: Option<ImpactContext>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DefectContext {
    pub defect_id: i64,
    pub source_task_id: i64,
    pub source_attempt_id: i64,
    pub target_build_id: String,
    pub scenario: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SealContext {
    pub regression_id: i64,
    pub defect_id: i64,
    pub source_task_id: i64,
    pub source_attempt_id: i64,
    pub target_build_id: String,
    pub scenario: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ImpactContext {
    pub assessment_build_id: i64,
    pub defect_id: i64,
    pub source_task_id: i64,
    pub source_attempt_id: i64,
    pub target_build_id: String,
    pub scenario: String,
}

#[derive(Deserialize, Serialize)]
pub struct RepeatContext {
    pub source_task_id: i64,
    pub source_attempt_id: i64,
    pub period_due_at: i64,
}

#[derive(Deserialize)]
pub struct Manifest {
    pub digest: String,
    pub assets: Vec<Asset>,
    #[serde(default = "default_role")]
    pub role_id: String,
    pub envelope: Option<Envelope>,
}

#[derive(Deserialize, Serialize)]
pub struct Asset {
    pub id: String,
    pub version: String,
    pub digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ArtifactKind>,
}

#[derive(Serialize)]
pub struct Evidence {
    pub reference: String,
    pub digest: String,
}

impl Coordinator {
    pub fn from_env() -> Result<Self> {
        let configured_url = env::var("COORDINATOR_URL").unwrap_or_else(|_| {
            let address = env::var("COORDINATOR_ADDR").unwrap_or_else(|_| "127.0.0.1:8787".into());
            format!("http://{address}")
        });
        let base_url = Url::parse(&configured_url)?;
        let local = base_url.host_str().is_some_and(|host| {
            host.eq_ignore_ascii_case("localhost")
                || host
                    .trim_matches(&['[', ']'][..])
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|address| address.is_loopback())
        });
        if !(base_url.scheme() == "https" || (base_url.scheme() == "http" && local))
            || !base_url.username().is_empty()
            || base_url.password().is_some()
            || base_url.query().is_some()
            || base_url.fragment().is_some()
            || base_url.path() != "/"
        {
            return Err(
                "COORDINATOR_URL must be a plain HTTPS origin or a loopback HTTP origin".into(),
            );
        }
        let token = env::var("COORDINATOR_RUNNER_TOKEN")?;
        let runner_id = env::var("RUNNER_ID").unwrap_or_else(|_| "local-runner".into());
        if token.trim().is_empty() || runner_id.trim().is_empty() {
            return Err("COORDINATOR_RUNNER_TOKEN and RUNNER_ID must be nonempty".into());
        }
        let client = Client::builder()
            .timeout(Duration::from_secs(8))
            .redirect(Policy::none())
            .no_proxy()
            .build()?;
        Ok(Self {
            client,
            base_url,
            token,
            runner_id,
        })
    }

    pub fn runner_id(&self) -> &str {
        &self.runner_id
    }

    pub fn claim(&self, role_id: &str, defect_verification: bool) -> Result<Option<Claim>> {
        self.claim_roles(&[role_id], defect_verification)
    }

    pub fn claim_roles(
        &self,
        role_ids: &[&str],
        defect_verification: bool,
    ) -> Result<Option<Claim>> {
        let mut request = json!({
            "runner_id": self.runner_id,
            "role_ids": role_ids,
            "manifest_envelope_version": MANIFEST_ENVELOPE_VERSION,
        });
        if defect_verification {
            request["defect_verification"] = json!(true);
            request["seal_verification"] = json!(true);
            request["impact_verification"] = json!(true);
        }
        let response = self.post(&["v1", "claims"], &request)?;
        match response.status() {
            StatusCode::NO_CONTENT => Ok(None),
            StatusCode::OK => {
                let claim: Claim = read_json(response)?;
                if claim.lease_expires_at <= 0
                    || claim.task_id <= 0
                    || claim.attempt_id <= 0
                    || claim.generation <= 0
                    || !role_ids.contains(&claim.role_id.as_str())
                {
                    return Err("coordinator returned an invalid claim".into());
                }
                Ok(Some(claim))
            }
            status => Err(format!("claim returned HTTP {status}").into()),
        }
    }

    pub fn loaded(
        &self,
        claim: &Claim,
        workspace_id: &str,
        load_provenance: &[Receipt],
    ) -> Result<()> {
        let mut receipt = json!({
            "manifest_digest": claim.manifest.digest,
            "assets": claim.manifest.assets,
            "workspace_id": workspace_id,
        });
        if !load_provenance.is_empty() {
            receipt["load_provenance"] = json!(load_provenance);
        }
        if let Some(envelope) = &claim.manifest.envelope {
            receipt["manifest_id"] = json!(&envelope.manifest_id);
            receipt["manifest_envelope_digest"] = json!(&envelope.integrity_digest);
        }
        self.attempt_no_content(claim, "loaded", receipt)
    }

    pub fn load_failed(&self, claim: &Claim, reason: &str) -> Result<()> {
        self.attempt_no_content(claim, "load-failed", json!({ "reason": reason }))
    }

    pub fn renew(&self, claim: &Claim) -> Result<i64> {
        #[derive(Deserialize)]
        struct Lease {
            lease_expires_at: i64,
        }
        let response = self.attempt(claim, "renew", json!({}))?;
        check_status(&response, StatusCode::OK, "renew")?;
        Ok(read_json::<Lease>(response)?.lease_expires_at)
    }

    pub fn start(&self, claim: &Claim) -> Result<()> {
        self.attempt_no_content(claim, "start", json!({}))
    }

    pub fn checkpoint(&self, claim: &Claim, checkpoint: Value) -> Result<()> {
        self.attempt_no_content(claim, "checkpoint", json!({ "checkpoint": checkpoint }))
    }

    pub fn upload(&self, claim: &Claim, content: &str) -> Result<Evidence> {
        let digest = sha256(content.as_bytes());
        self.attempt_no_content(
            claim,
            "evidence",
            json!({
                "digest": digest,
                "content": content,
            }),
        )?;
        Ok(Evidence {
            reference: format!("{digest}.json"),
            digest,
        })
    }

    pub fn review_input(&self, claim: &Claim, digest: &str) -> Result<Vec<u8>> {
        let response = self.post(
            &["v1", "attempts", &claim.attempt_id.to_string(), "review-inputs", digest],
            &json!({
                "runner_id": self.runner_id, "generation": claim.generation, "role_id": claim.role_id,
            }),
        )?;
        check_status(&response, StatusCode::OK, "review-inputs")?;
        read_bytes(response, 2 * MAX_RESPONSE_BYTES)
    }

    pub fn asset_input(&self, claim: &Claim, digest: &str, workspace_id: &str) -> Result<Vec<u8>> {
        let response = self.post(
            &[
                "v1",
                "attempts",
                &claim.attempt_id.to_string(),
                "asset-inputs",
                digest,
            ],
            &json!({
                "runner_id": self.runner_id, "generation": claim.generation,
                "role_id": claim.role_id, "workspace_id": workspace_id,
            }),
        )?;
        check_status(&response, StatusCode::OK, "asset-inputs")?;
        read_bytes(response, 2 * MAX_RESPONSE_BYTES)
    }

    pub fn submit(&self, claim: &Claim, outcome: &str, evidence: &Evidence) -> Result<()> {
        let response = self.attempt(
            claim,
            "submit",
            json!({
                "outcome": outcome,
                "evidence": [evidence],
            }),
        )?;
        check_status(&response, StatusCode::OK, "submit")
    }

    fn attempt_no_content(&self, claim: &Claim, operation: &str, fields: Value) -> Result<()> {
        let response = self.attempt(claim, operation, fields)?;
        check_status(&response, StatusCode::NO_CONTENT, operation)
    }

    fn attempt(&self, claim: &Claim, operation: &str, mut fields: Value) -> Result<Response> {
        fields["runner_id"] = json!(self.runner_id);
        fields["generation"] = json!(claim.generation);
        fields["role_id"] = json!(claim.role_id);
        self.post(
            &["v1", "attempts", &claim.attempt_id.to_string(), operation],
            &fields,
        )
    }

    fn post(&self, path: &[&str], body: &Value) -> Result<Response> {
        let mut url = self.base_url.clone();
        url.path_segments_mut()
            .map_err(|_| "coordinator URL cannot contain path segments")?
            .clear()
            .extend(path.iter().copied());
        self.client
            .post(url)
            .bearer_auth(&self.token)
            .json(body)
            .send()
            .map_err(|error| error.without_url().into())
    }
}

impl Claim {
    pub fn verify_manifest(&self, asset_dir: &Path, expected_role: &str) -> Result<()> {
        if self.role_id != expected_role {
            return Err("Runner does not implement the issued role".into());
        }
        if self.manifest.role_id != self.role_id {
            return Err("frozen manifest role does not match the assigned role".into());
        }
        if let Some(envelope) = &self.manifest.envelope {
            envelope.verify(self)?;
        }
        let expected_digest = sha256(&serde_json::to_vec(&self.manifest.assets)?);
        if self.manifest.digest != expected_digest {
            return Err("frozen manifest digest mismatch".into());
        }
        for asset in &self.manifest.assets {
            verify_asset(asset_dir, asset)?;
        }
        Ok(())
    }
}

fn default_role() -> String {
    WORKER_ROLE.into()
}

fn verify_asset(directory: &Path, asset: &Asset) -> Result<()> {
    if asset.digest.len() != 64
        || !asset
            .digest
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err("frozen manifest contains an invalid asset digest".into());
    }

    if asset.kind.is_none() {
        verify_file(&directory.join(&asset.digest), &asset.digest)?;
    }
    Ok(())
}

pub fn verify_file(path: &Path, expected_digest: &str) -> Result<()> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|_| format!("asset {expected_digest} is unavailable on the Runner"))?;
    if !metadata.file_type().is_file() {
        return Err(format!("asset {expected_digest} is not a regular file").into());
    }
    let mut file =
        fs::File::open(path).map_err(|_| format!("asset {expected_digest} could not be opened"))?;
    let mut hash = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hash.update(&buffer[..read]);
    }
    if format!("{:x}", hash.finalize()) != expected_digest {
        return Err(format!("asset {expected_digest} content digest mismatch").into());
    }
    Ok(())
}

pub fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn read_json<T: DeserializeOwned>(response: Response) -> Result<T> {
    Ok(serde_json::from_slice(&read_bytes(
        response,
        MAX_RESPONSE_BYTES,
    )?)?)
}

fn read_bytes(response: Response, limit: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    response.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err("coordinator response exceeds the configured byte limit".into());
    }
    Ok(bytes)
}

fn check_status(response: &Response, expected: StatusCode, operation: &str) -> Result<()> {
    let status = response.status();
    if status != expected {
        return Err(format!("{operation} returned HTTP {status}").into());
    }
    Ok(())
}
