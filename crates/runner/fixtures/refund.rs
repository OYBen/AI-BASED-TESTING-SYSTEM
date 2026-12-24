use std::{env, io::Read, path::PathBuf, time::Duration};

use reqwest::{StatusCode, Url, blocking::Client, redirect::Policy};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Result, codex_fixture,
    coordinator::{Claim, WORKER_ROLE, verify_file},
    path_from_env,
    refund_rule::RefundAssertion as Expectation,
    supervisor,
    workspace::Workspace,
};

const MAX_API_BYTES: u64 = 16 * 1024;
const OBSERVER_ASSET_ID: &str = "refund-web-observer";

pub struct Prepared {
    origin: Url,
    web_observer: PathBuf,
    web_observer_digest: String,
    expected: Expectation,
    target_build: Option<String>,
}

pub struct Report {
    pub outcome: &'static str,
    pub observed: bool,
    pub observations: Value,
}

#[derive(Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Observation {
    build_id: String,
    refund_id: String,
    order_id: String,
    receipt: Option<Receipt>,
}

#[derive(Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Receipt {
    status: String,
    amount_minor: i64,
    currency: String,
}

impl Prepared {
    pub fn new(claim: &Claim) -> Result<Self> {
        let origin = Url::parse(&env::var("REFUND_SAMPLE_ORIGIN")?)?;
        if origin.scheme() != "http"
            || origin.host_str() != Some("127.0.0.1")
            || origin.port().is_none()
            || origin.path() != "/"
            || !origin.username().is_empty()
            || origin.password().is_some()
            || origin.query().is_some()
            || origin.fragment().is_some()
        {
            return Err(
                "REFUND_SAMPLE_ORIGIN must be an HTTP 127.0.0.1 origin with an explicit port"
                    .into(),
            );
        }
        let expected: Expectation = serde_json::from_str(&claim.expectation)?;
        if !expected.valid() {
            return Err("invalid frozen refund expectation".into());
        }
        let exact_context = match (
            &claim.defect_context,
            &claim.seal_context,
            &claim.impact_context,
        ) {
            (Some(defect), None, None) => Some((
                defect.defect_id,
                defect.source_task_id,
                defect.source_attempt_id,
                &defect.target_build_id,
                &defect.scenario,
            )),
            (None, Some(seal), None) if seal.regression_id > 0 => Some((
                seal.defect_id,
                seal.source_task_id,
                seal.source_attempt_id,
                &seal.target_build_id,
                &seal.scenario,
            )),
            (None, None, Some(impact)) if impact.assessment_build_id > 0 => Some((
                impact.defect_id,
                impact.source_task_id,
                impact.source_attempt_id,
                &impact.target_build_id,
                &impact.scenario,
            )),
            (None, None, None) => None,
            _ => return Err("invalid exact-build execution purpose".into()),
        };
        let target_build = if let Some((defect, task, attempt, build, scenario)) = exact_context {
            if claim.role_id != WORKER_ROLE
                || defect < 1
                || task < 1
                || attempt < 1
                || task == claim.task_id
                || attempt == claim.attempt_id
                || scenario != &expected.scenario
                || !valid_id(build)
            {
                return Err("invalid exact-build refund context".into());
            }
            Some(build.clone())
        } else {
            claim
                .workspace_execution
                .as_ref()
                .map(|execution| execution.target_build.clone())
        };
        let mut observers = claim
            .manifest
            .assets
            .iter()
            .filter(|asset| asset.id == OBSERVER_ASSET_ID);
        let observer = observers
            .next()
            .ok_or("frozen manifest lacks refund-web-observer")?;
        if observers.next().is_some() {
            return Err("frozen refund web observer is ambiguous".into());
        }
        if observer.kind.is_some() {
            return Err(
                "refund-web-observer must be a separate trusted executable fixture asset".into(),
            );
        }
        let web_observer = env::current_dir()?.join(path_from_env(
            "REFUND_WEB_OBSERVER",
            "scripts/observe-refund.mjs",
        ));
        if web_observer.extension().and_then(|ext| ext.to_str()) != Some("mjs") {
            return Err("REFUND_WEB_OBSERVER must be a local .mjs script".into());
        }
        verify_file(&web_observer, &observer.digest)
            .map_err(|error| format!("refund-web-observer: {error}"))?;
        Ok(Self {
            origin,
            web_observer,
            web_observer_digest: observer.digest.clone(),
            expected,
            target_build,
        })
    }

    pub fn observe(
        self,
        codex_mode: codex_fixture::Mode,
        workspace: &Workspace,
        claim: &Claim,
        runner_id: &str,
        knowledge: &[Value],
        lease: &mut impl FnMut() -> Result<i64>,
    ) -> Report {
        let api = self.observe_api();
        let web = self.observe_web(workspace, claim, runner_id, lease);
        let (outcome, reason) = self.judge(api.as_ref().ok(), web.as_ref().ok());
        let observed = api.is_ok() || web.is_ok();
        let mut observations = json!({
            "expectation": self.expected,
            "api": observation_evidence(api),
            "web": observation_evidence(web),
            "browser_observer_digest": self.web_observer_digest,
            "decision": { "outcome": outcome, "reason": reason },
        });
        observations["codex_analysis"] = codex_mode.analyze(
            &observations,
            &supervisor::AppServerContext {
                workspace,
                claim,
                runner_id,
                knowledge,
            },
            lease,
        );
        Report {
            outcome,
            observed,
            observations,
        }
    }

    fn observe_api(&self) -> Result<Observation> {
        let url = self
            .origin
            .join(&format!("refunds/{}", self.expected.scenario))?;
        let response = Client::builder()
            .timeout(Duration::from_secs(5))
            .redirect(Policy::none())
            .no_proxy()
            .build()?
            .get(url)
            .send()
            .map_err(|error| error.without_url())?;
        if response.status() != StatusCode::OK {
            return Err(format!("refund API returned HTTP {}", response.status()).into());
        }
        let mut bytes = Vec::new();
        response.take(MAX_API_BYTES + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_API_BYTES {
            return Err("refund API response exceeds 16 KiB".into());
        }
        Ok(serde_json::from_slice(&bytes)?)
    }

    fn observe_web(
        &self,
        workspace: &Workspace,
        claim: &Claim,
        runner_id: &str,
        lease: &mut impl FnMut() -> Result<i64>,
    ) -> Result<Observation> {
        // Check the bytes immediately before invoking the operator-provisioned script.
        verify_file(&self.web_observer, &self.web_observer_digest)?;
        let output = supervisor::run_web_observer(
            &self.web_observer,
            &self.web_observer_digest,
            self.origin.as_str(),
            &self.expected.scenario,
            workspace,
            claim,
            runner_id,
            lease,
        )?;
        Ok(serde_json::from_slice(&output)?)
    }

    fn judge(
        &self,
        api: Option<&Observation>,
        web: Option<&Observation>,
    ) -> (&'static str, &'static str) {
        let (Some(api), Some(web)) = (api, web) else {
            return ("inconclusive", "observation unavailable or invalid");
        };
        if api != web {
            return ("inconclusive", "web and API observations disagree");
        }
        if self
            .target_build
            .as_ref()
            .is_some_and(|target| target != &api.build_id)
        {
            return (
                "inconclusive",
                "observed environment does not match the pinned target build",
            );
        }
        if !valid_build_id(&api.build_id)
            || api.refund_id != self.expected.refund_id
            || api.order_id != self.expected.order_id
        {
            return (
                "inconclusive",
                "observations do not identify the expected refund and order",
            );
        }
        let Some(receipt) = &api.receipt else {
            return ("inconclusive", "refund receipt is missing");
        };
        if !valid_id(&receipt.status)
            || receipt.amount_minor < 0
            || receipt.currency.len() != 3
            || !receipt
                .currency
                .bytes()
                .all(|byte| byte.is_ascii_uppercase())
        {
            return ("inconclusive", "receipt fields are invalid");
        }
        if receipt.status != self.expected.status
            || receipt.amount_minor != self.expected.amount_minor
            || receipt.currency != self.expected.currency
        {
            return (
                "failed",
                "confirmed receipt differs from the frozen expectation",
            );
        }
        (
            "passed",
            "both channels matched the frozen refund expectation",
        )
    }
}

fn valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

fn valid_build_id(value: &str) -> bool {
    valid_id(value)
        || (!value.is_empty()
            && value.len() <= 128
            && value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.')))
}

fn observation_evidence(observation: Result<Observation>) -> Value {
    match observation {
        Ok(observation) => json!({ "state": "observed", "record": observation }),
        Err(error) => json!({ "state": "unavailable", "reason": error.to_string() }),
    }
}
