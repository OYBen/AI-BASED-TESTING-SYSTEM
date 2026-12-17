use std::{collections::HashSet, env, fs};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Result, codex_fixture,
    coordinator::{Asset, Claim, sha256},
    refund_rule::{FormalRuleBasis, assertion},
    supervisor::AppServerContext,
};

pub const ROLE: &str = "test-leader";

pub enum Work {
    Automatic(Value),
    Manual(Proposal),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Target {
    id: String,
    description: String,
    worker_expectation: String,
    manifest: Manifest,
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Decision {
    Clarify {
        question: String,
        wait_reason: WaitReason,
    },
    Plan {
        items: Vec<Selection>,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    target: String,
    objective: String,
    wait_reason: Option<WaitReason>,
}

impl Work {
    pub fn parse(claim: &Claim) -> Result<Self> {
        let input: Value = serde_json::from_str(&claim.expectation)?;
        if input["kind"] == "leader_input" {
            Ok(Self::Automatic(input))
        } else {
            Ok(Self::Manual(Proposal::validate(serde_json::from_value(
                input,
            )?)?))
        }
    }

    pub fn run(
        self,
        project: &str,
        context: &AppServerContext<'_>,
        lease: &mut impl FnMut() -> Result<i64>,
    ) -> Result<(&'static str, Value)> {
        let input = match self {
            Self::Manual(proposal) => return proposal.evidence(),
            Self::Automatic(input) => input,
        };
        let formal = input
            .get("formal_rule")
            .cloned()
            .map(serde_json::from_value::<FormalRuleBasis>)
            .transpose()?;
        let frozen_expectation = if let Some(basis) = &formal {
            if basis.version != 1 || input["root_task_id"].as_i64() != Some(basis.task_id) {
                return blocked("formal_rule_target_unsupported");
            }
            let Some(new) = assertion(&basis.new_expectation)? else {
                if serde_json::from_str::<Value>(&basis.new_expectation)
                    .is_ok_and(|value| value.is_object())
                {
                    return blocked("formal_rule_target_unsupported");
                }
                return clarify(
                    "请确认新版退款预期，给出退款场景、退款与订单编号、金额（分）、币种和状态，并审批后重新登记规则变更。",
                    WaitReason::MissingExpectation,
                );
            };
            let old = assertion(&basis.original_expectation).ok().flatten();
            if !old.is_some_and(|old| old.same_target(&new)) {
                return clarify(
                    "新版规则未对应原归档的同一退款与订单。请确认要变更的归档测试项和退款场景。",
                    WaitReason::MissingTarget,
                );
            }
            let canonical = serde_json::to_string(&new)?;
            if basis.assertion_sha256.as_deref() != Some(sha256(canonical.as_bytes()).as_str()) {
                return blocked("formal_rule_target_unsupported");
            }
            Some((new, canonical))
        } else {
            None
        };
        let mut targets = match approved_targets(project) {
            Ok(targets) => targets,
            Err(_) => return blocked("planner_unavailable"),
        };
        if let (Some(basis), Some((new, _))) = (&formal, &frozen_expectation) {
            targets.retain(|target| {
                target.manifest.digest == basis.release_manifest_sha256
                    && target
                        .manifest
                        .assets
                        .iter()
                        .any(|asset| asset.id == "refund-web-observer")
                    && assertion(&target.worker_expectation)
                        .ok()
                        .flatten()
                        .is_some_and(|approved| approved.same_target(new))
            });
            if targets.is_empty() {
                return blocked("formal_rule_target_unsupported");
            }
        }
        let descriptions = targets
            .iter()
            .map(|target| {
                json!({
                    "id": target.id, "description": target.description,
                })
            })
            .collect::<Vec<_>>();
        let mut prompt = json!({
            "requirement": input["objective"],
            "recorded_human_answers": input["clarifications"],
            "approved_targets": descriptions,
        });
        if let Some(basis) = formal {
            prompt["approved_formal_rule"] = serde_json::to_value(basis)?;
        }
        let (answer, receipt) = codex_fixture::plan(&prompt, context, lease);
        let (outcome, mut evidence) = match answer {
            Ok(answer) => match resolve_answer(
                &answer,
                targets,
                frozen_expectation
                    .as_ref()
                    .map(|(_, canonical)| canonical.as_str()),
            ) {
                Ok(proposal) => proposal.evidence(),
                Err(_) => blocked("planner_output_invalid"),
            },
            Err(_) => blocked("planner_unavailable"),
        }?;
        evidence["planner_receipt"] = receipt;
        Ok((outcome, evidence))
    }
}

fn clarify(question: &str, wait_reason: WaitReason) -> Result<(&'static str, Value)> {
    Proposal::validate(Proposal {
        kind: "leader_plan".into(),
        disposition: Disposition::NeedsClarification,
        items: Vec::new(),
        question: Some(question.into()),
        wait_reason: Some(wait_reason),
    })?
    .evidence()
}

fn approved_targets(project: &str) -> Result<Vec<Target>> {
    if !matches!(
        codex_fixture::Mode::from_env()?,
        codex_fixture::Mode::LocalDev
    ) || env::var("RUNNER_LEADER_LOCAL_DEV_PROJECT").as_deref() != Ok(project)
    {
        return Err("automatic Leader requires an admitted local Codex project".into());
    }
    let config = fs::read(env::var("RUNNER_LEADER_TARGETS_FILE")?)?;
    if config.len() > 65_536 {
        return Err("Leader target configuration exceeds size limit".into());
    }
    let targets: Vec<Target> = serde_json::from_slice(&config)?;
    let unique: HashSet<_> = targets.iter().map(|target| &target.id).collect();
    if targets.is_empty()
        || targets.len() > 20
        || targets.len() != unique.len()
        || targets
            .iter()
            .any(|target| target.description.trim().is_empty())
    {
        return Err("Leader needs a bounded list of unique approved targets".into());
    }
    Ok(targets)
}

fn blocked(reason: &'static str) -> Result<(&'static str, Value)> {
    Ok((
        "inconclusive",
        json!({"kind":"leader_planning_error", "reason":reason}),
    ))
}

fn resolve_answer(
    answer: &str,
    mut targets: Vec<Target>,
    frozen_expectation: Option<&str>,
) -> Result<Proposal> {
    let mut proposal = Proposal {
        kind: "leader_plan".into(),
        disposition: Disposition::Ready,
        items: Vec::new(),
        question: None,
        wait_reason: None,
    };
    match serde_json::from_str(answer)? {
        Decision::Clarify {
            question,
            wait_reason,
        } => {
            proposal.disposition = Disposition::NeedsClarification;
            proposal.question = Some(question);
            proposal.wait_reason = Some(wait_reason);
        }
        Decision::Plan { items } => {
            if frozen_expectation.is_some() && (items.len() != 1 || items[0].wait_reason.is_some())
            {
                return Err(
                    "formal rule planning requires one runnable authorized case or a clarification"
                        .into(),
                );
            }
            for item in items {
                let index = targets
                    .iter()
                    .position(|target| target.id == item.target)
                    .ok_or("Leader selected an unavailable or duplicate target")?;
                let target = targets.swap_remove(index);
                let expectation = if item.wait_reason.is_some() {
                    String::new()
                } else {
                    frozen_expectation.map_or(target.worker_expectation, str::to_owned)
                };
                proposal.items.push(Item {
                    key: target.id,
                    objective: item.objective,
                    expectation,
                    manifest: target.manifest,
                    wait_reason: item.wait_reason,
                });
            }
            if proposal.items.iter().all(|item| item.wait_reason.is_some()) {
                return Err("Leader must ask a question when all items need clarification".into());
            }
        }
    }
    Proposal::validate(proposal)
}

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
    fn validate(proposal: Self) -> Result<Self> {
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
