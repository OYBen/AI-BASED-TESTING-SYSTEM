use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Result,
    coordinator::{Claim, Coordinator, sha256},
};

pub const ROLE: &str = "test-auditor";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Specification {
    source_task_id: i64,
    source_attempt_id: i64,
    evidence_digest: String,
    expected: RefundExpectation,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RefundExpectation {
    refund_id: String,
    order_id: String,
    status: String,
    amount_minor: u64,
    currency: String,
}

#[derive(Deserialize)]
struct WorkerEvidence {
    execution_kind: String,
    task_id: i64,
    project_id: String,
    attempt_id: i64,
    role_id: String,
    workspace_id: String,
    outcome: String,
    observations: Observations,
}

#[derive(Deserialize)]
struct Observations {
    api: Reading,
    web: Reading,
}

#[derive(Deserialize)]
struct Reading {
    state: String,
    record: Option<RefundRecord>,
}

#[derive(Deserialize, Serialize, PartialEq, Eq)]
struct RefundRecord {
    build_id: Option<String>,
    refund_id: String,
    order_id: String,
    receipt: Option<Receipt>,
}

#[derive(Deserialize, Serialize, PartialEq, Eq)]
struct Receipt {
    status: String,
    amount_minor: u64,
    currency: String,
}

impl Specification {
    pub fn parse(claim: &Claim) -> Result<Self> {
        let spec: Self = serde_json::from_str(&claim.expectation)?;
        if spec.source_task_id < 1
            || spec.source_attempt_id < 1
            || spec.evidence_digest.len() != 64
            || !spec
                .evidence_digest
                .bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
            || spec.expected.refund_id.trim().is_empty()
            || spec.expected.order_id.trim().is_empty()
            || spec.expected.status.trim().is_empty()
            || spec.expected.currency.len() != 3
        {
            return Err("invalid frozen refund audit specification".into());
        }
        Ok(spec)
    }

    pub fn inspect(
        self,
        coordinator: &Coordinator,
        claim: &Claim,
        workspace_id: &str,
    ) -> (&'static str, Value) {
        match self.inspect_evidence(coordinator, claim, workspace_id) {
            Ok((audit_result, source_outcome, verified_outcome, observation)) => (
                audit_result,
                json!({
                    "source_task_id": self.source_task_id,
                    "source_attempt_id": self.source_attempt_id,
                    "source_evidence_digest": self.evidence_digest,
                    "source_outcome": source_outcome,
                    "verified_outcome": verified_outcome,
                    "expectation": self.expected,
                    "observed_record": observation,
                }),
            ),
            Err(reason) => (
                "inconclusive",
                json!({
                    "source_task_id": self.source_task_id,
                    "source_attempt_id": self.source_attempt_id,
                    "source_evidence_digest": self.evidence_digest,
                    "reason": reason.to_string(),
                }),
            ),
        }
    }

    fn inspect_evidence(
        &self,
        coordinator: &Coordinator,
        claim: &Claim,
        workspace_id: &str,
    ) -> Result<(&'static str, String, &'static str, Option<RefundRecord>)> {
        let contents = coordinator.review_input(claim, &self.evidence_digest)?;
        if sha256(&contents) != self.evidence_digest {
            return Err("source evidence digest mismatch".into());
        }
        let evidence: WorkerEvidence = serde_json::from_slice(&contents)?;
        if evidence.execution_kind != "controlled_refund"
            || evidence.task_id != self.source_task_id
            || evidence.attempt_id != self.source_attempt_id
            || evidence.project_id != claim.project_id
            || evidence.role_id != "test-worker"
            || evidence.workspace_id.is_empty()
            || evidence.workspace_id == workspace_id
        {
            return Err("source evidence is outside the authorized refund audit scope".into());
        }
        let Observations { api, web } = evidence.observations;
        let observation =
            if api.state == "observed" && web.state == "observed" && api.record == web.record {
                api.record
            } else {
                None
            };
        let verified = match &observation {
            Some(record)
                if record.refund_id == self.expected.refund_id
                    && record.order_id == self.expected.order_id =>
            {
                match &record.receipt {
                    Some(receipt)
                        if receipt.status == self.expected.status
                            && receipt.amount_minor == self.expected.amount_minor
                            && receipt.currency == self.expected.currency =>
                    {
                        "passed"
                    }
                    Some(receipt)
                        if !receipt.status.trim().is_empty() && receipt.currency.len() == 3 =>
                    {
                        "failed"
                    }
                    _ => "inconclusive",
                }
            }
            _ => "inconclusive",
        };
        let audit_result = if verified == "inconclusive" {
            "inconclusive"
        } else if evidence.outcome == verified {
            "passed"
        } else {
            "failed"
        };
        Ok((audit_result, evidence.outcome, verified, observation))
    }
}
