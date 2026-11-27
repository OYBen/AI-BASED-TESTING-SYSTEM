use std::{fs::OpenOptions, io::Write};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Result,
    coordinator::{Claim, Coordinator, sha256},
    workspace::Workspace,
};

pub const ROLE: &str = "test-asset";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Specification {
    review_id: i64,
    source_task_id: i64,
    source_attempt_id: i64,
    source_evidence_digest: String,
    source_outcome: String,
    asset_id: String,
    version: String,
    parent_version: Option<String>,
    applicable_scope: String,
}

#[derive(Deserialize)]
struct WorkerEvidence {
    execution_kind: String,
    task_id: i64,
    attempt_id: i64,
    project_id: String,
    workspace_id: String,
    role_id: String,
    outcome: String,
    observations: Observations,
}

#[derive(Deserialize)]
struct Observations {
    expectation: Expectation,
    api: Reading,
    web: Reading,
}

#[derive(Deserialize)]
struct Expectation {
    refund_id: String,
    order_id: String,
    status: String,
    amount_minor: u64,
    currency: String,
}

#[derive(Deserialize)]
struct Reading {
    state: String,
    record: Option<Observation>,
}

#[derive(Deserialize, PartialEq, Eq)]
struct Observation {
    build_id: String,
    refund_id: String,
    order_id: String,
    receipt: Option<Receipt>,
}

#[derive(Deserialize, PartialEq, Eq)]
struct Receipt {
    status: String,
    amount_minor: u64,
    currency: String,
}

impl Specification {
    pub fn parse(claim: &Claim) -> Result<Self> {
        let specification: Self = serde_json::from_str(&claim.expectation)?;
        if claim.role_id != ROLE
            || specification.review_id <= 0
            || specification.source_task_id <= 0
            || specification.source_attempt_id <= 0
            || specification.source_task_id == claim.task_id
            || specification.source_attempt_id == claim.attempt_id
            || !valid_digest(&specification.source_evidence_digest)
            || !matches!(
                specification.source_outcome.as_str(),
                "passed" | "failed" | "inconclusive"
            )
            || !valid_identity(&specification.asset_id)
            || !valid_identity(&specification.version)
            || specification
                .parent_version
                .as_ref()
                .is_some_and(|version| !valid_identity(version))
            || specification.applicable_scope.trim().is_empty()
            || specification.applicable_scope.len() > 4096
        {
            return Err("invalid archived asset extraction specification".into());
        }
        Ok(specification)
    }

    pub fn extract(
        &self,
        coordinator: &Coordinator,
        claim: &Claim,
        workspace: &Workspace,
    ) -> (&'static str, Value) {
        match self.extract_candidate(coordinator, claim, workspace) {
            Ok(candidate) => (
                "passed",
                json!({"specification": self, "candidate": candidate}),
            ),
            Err(error) => (
                "inconclusive",
                json!({"specification": self, "reason": error.to_string()}),
            ),
        }
    }

    fn extract_candidate(
        &self,
        coordinator: &Coordinator,
        claim: &Claim,
        workspace: &Workspace,
    ) -> Result<Value> {
        let evidence =
            coordinator.asset_input(claim, &self.source_evidence_digest, workspace.id())?;
        if sha256(&evidence) != self.source_evidence_digest {
            return Err("archived evidence digest mismatch".into());
        }
        let source: WorkerEvidence = serde_json::from_slice(&evidence)?;
        if source.execution_kind != "controlled_refund"
            || source.task_id != self.source_task_id
            || source.attempt_id != self.source_attempt_id
            || source.project_id != claim.project_id
            || source.role_id != "test-worker"
            || source.outcome != self.source_outcome
            || source.workspace_id.is_empty()
            || source.workspace_id == workspace.id()
        {
            return Err("archived worker evidence is outside this asset extraction scope".into());
        }
        let observation = source.observations.qualified(&self.source_outcome)?;
        let content = self.markdown();
        let content_digest = sha256(content.as_bytes());
        let path = workspace.path().join("candidate.md");
        let mut artifact = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&path)?;
        artifact.write_all(content.as_bytes())?;
        artifact.sync_all()?;
        drop(artifact);
        let actual = std::fs::read_to_string(path)?;
        if sha256(actual.as_bytes()) != content_digest {
            return Err("written Markdown candidate does not match its digest".into());
        }
        Ok(json!({
            "format": "text/markdown",
            "review_status": "pending_review",
            "content": actual,
            "digest": content_digest,
            "source_build_id": observation.build_id,
            "source_observation": self.source_outcome,
        }))
    }

    fn markdown(&self) -> String {
        let use_case = match self.source_outcome.as_str() {
            "passed" => "Matching complete observations support comparison with a frozen receipt.",
            "failed" => "A common observed discrepancy supports an explicit receipt comparison.",
            _ => {
                "A consistently missing receipt supports an explicit insufficient-evidence branch."
            }
        };
        format!(
            "# Refund receipt observation\n\nAsset: {}\nRevision: {}\n\n\
             ## Applicability\n\nControlled refund observations where a page and API expose the same receipt shape. \
             Verify both channels use the same build, refund, and order.\n\n\
             ## Procedure\n\n\
             1. Freeze the expected receipt status, amount in minor units, and currency for the authorized refund.\n\
             2. Capture the page receipt and API receipt independently with source evidence.\n\
             3. Use an inconclusive result for missing evidence or mismatched identities or observations.\n\
             4. For a complete matching observation, compare status, amount, and currency against the frozen expectation.\n\n\
             ## Extraction note\n\n{}\n",
            self.asset_id, self.version, use_case
        )
    }
}

impl Observations {
    fn qualified(&self, recorded_outcome: &str) -> Result<&Observation> {
        let api = self
            .api
            .record
            .as_ref()
            .filter(|record| {
                self.api.state == "observed"
                    && self.web.state == "observed"
                    && self.web.record.as_ref() == Some(*record)
            })
            .ok_or("matching API and web observations are required for this asset")?;
        let expected = &self.expectation;
        if !valid_identity(&api.build_id)
            || !valid_identity(&api.refund_id)
            || !valid_identity(&api.order_id)
            || !valid_identity(&expected.status)
            || !valid_currency(&expected.currency)
            || api.refund_id != expected.refund_id
            || api.order_id != expected.order_id
        {
            return Err("refund identity, build, or expected receipt fields are incomplete".into());
        }
        let verified_outcome = match &api.receipt {
            Some(receipt)
                if !valid_identity(&receipt.status) || !valid_currency(&receipt.currency) =>
            {
                return Err("recorded receipt fields are invalid".into());
            }
            Some(receipt)
                if receipt.status == expected.status
                    && receipt.amount_minor == expected.amount_minor
                    && receipt.currency == expected.currency =>
            {
                "passed"
            }
            Some(_) => "failed",
            None => "inconclusive",
        };
        if verified_outcome != recorded_outcome {
            return Err("archived conclusion does not match the frozen observations".into());
        }
        Ok(api)
    }
}

fn valid_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn valid_identity(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'+'))
}

fn valid_currency(value: &str) -> bool {
    value.len() == 3 && value.bytes().all(|byte| byte.is_ascii_uppercase())
}
