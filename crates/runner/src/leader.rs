use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    Result,
    coordinator::{Asset, Claim, sha256},
};

pub const ROLE: &str = "test-leader";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Proposal {
    kind: String,
    disposition: Disposition,
    items: Vec<Item>,
    #[serde(skip_serializing_if = "Option::is_none")]
    question: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    wait_reason: Option<WaitReason>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Disposition {
    Ready,
    NeedsClarification,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum WaitReason {
    MissingExpectation,
    ConflictingBasis,
    MissingTarget,
    PolicyDecision,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Item {
    key: String,
    objective: String,
    expectation: String,
    manifest: Manifest,
    #[serde(skip_serializing_if = "Option::is_none")]
    wait_reason: Option<WaitReason>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    digest: String,
    assets: Vec<Asset>,
}

impl Proposal {
    pub fn parse(claim: &Claim) -> Result<Self> {
        let proposal: Self = serde_json::from_str(&claim.expectation)?;
        if proposal.kind != "leader_plan" {
            return Err("unrecognized leader evidence kind".into());
        }
        match proposal.disposition {
            Disposition::NeedsClarification
                if proposal.items.is_empty()
                    && proposal.question.as_ref().is_some_and(|question| {
                        !question.trim().is_empty() && question.len() <= 4096
                    }) => {}
            Disposition::Ready
                if proposal.question.is_none()
                    && proposal.wait_reason.is_none()
                    && (1..=20).contains(&proposal.items.len()) =>
            {
                let mut seen = HashSet::new();
                for item in &proposal.items {
                    if !item.key.is_empty()
                        && item.key.len() <= 64
                        && item.key.bytes().all(|byte| {
                            byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_'
                        })
                        && seen.insert(&item.key)
                        && !item.objective.trim().is_empty()
                        && item.objective.len() <= 4096
                        && (!item.expectation.trim().is_empty() || item.wait_reason.is_some())
                        && item.expectation.len() <= 16384
                        && item.manifest.digest
                            == sha256(&serde_json::to_vec(&item.manifest.assets)?)
                    {
                        continue;
                    }
                    return Err("invalid or duplicate worker item in leader proposal".into());
                }
            }
            _ => {
                return Err(
                    "leader proposal is missing its work items or clarification question".into(),
                );
            }
        }
        Ok(proposal)
    }

    pub fn evidence(self) -> Result<(&'static str, Value)> {
        let outcome = match self.disposition {
            Disposition::Ready => "passed",
            Disposition::NeedsClarification => "inconclusive",
        };
        Ok((outcome, serde_json::to_value(self)?))
    }
}
