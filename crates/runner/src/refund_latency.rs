use crate::{
    Result,
    coordinator::{Claim, verify_file},
    supervisor,
    workspace::Workspace,
};
use serde_json::{Value, json};
use std::{env, path::PathBuf};

pub struct Probe {
    script: PathBuf,
    digest: String,
    origin: String,
    target: String,
    order: String,
    refund: String,
}

impl Probe {
    pub fn prepare(claim: &Claim) -> Result<Self> {
        let spec: Value = serde_json::from_str(&claim.expectation)?;
        let target = &claim
            .workspace_execution
            .as_ref()
            .ok_or("missing frozen target")?
            .target_build;
        let order = spec["order_id"].as_str().ok_or("missing order")?;
        let refund = spec["refund_id"].as_str().ok_or("missing refund")?;
        if !cfg!(windows)
            || env::var("SPECUS_ENROLLED_WORKER").as_deref() != Ok("1")
            || claim.defect_context.is_some()
            || claim.seal_context.is_some()
            || claim.impact_context.is_some()
            || claim.repeat_context.is_some()
            || claim.manifest.assets.len() != 1
            || spec
                != json!({"kind":"refund_latency_probe_v1","target_build":target,"order_id":order,"refund_id":refund})
        {
            return Err("latency probe requires an enrolled, scoped local test".into());
        }
        let origin = env::var("REFUND_SAMPLE_ORIGIN")?;
        let url = reqwest::Url::parse(&origin)?;
        let port = url.port().ok_or("missing fixture port")?;
        if port < 1024
            || (8791..=8796).contains(&port)
            || origin != format!("http://127.0.0.1:{port}")
        {
            return Err("invalid isolated workload origin".into());
        }
        let asset = &claim.manifest.assets[0];
        if asset.id != "refund-latency-observer"
            || asset.kind.is_some()
            || asset.digest
                != crate::coordinator::sha256(include_bytes!(
                    "../../../scripts/observe-refund-latency.mjs"
                ))
        {
            return Err("untrusted probe".into());
        }
        let script =
            PathBuf::from(env::var_os("REFUND_LATENCY_OBSERVER").ok_or("observer missing")?);
        if !script.is_absolute() || script.extension().is_none_or(|x| x != "mjs") {
            return Err("invalid observer path".into());
        }
        verify_file(&script, &asset.digest)?;
        Ok(Self {
            script,
            digest: asset.digest.clone(),
            origin: url.to_string(),
            target: target.clone(),
            order: order.into(),
            refund: refund.into(),
        })
    }
    pub fn measure(
        self,
        workspace: &Workspace,
        claim: &Claim,
        runner: &str,
        lease: &mut impl FnMut() -> Result<i64>,
    ) -> Result<Value> {
        let output = supervisor::run_web_observer(
            &self.script,
            &self.digest,
            &self.origin,
            "normal",
            workspace,
            claim,
            runner,
            lease,
        )?;
        let raw: Vec<Value> = serde_json::from_slice(&output)?;
        if raw.len() != 3 {
            return Err("invalid probe stages".into());
        }
        let mut stages = Vec::new();
        let mut durations = Vec::new();
        for (row, width) in raw.iter().zip([1usize, 2, 4]) {
            let samples = row["samples"].as_array().ok_or("missing samples")?;
            if row["concurrency"] != width || samples.len() != width * 3 {
                return Err("invalid probe size".into());
            }
            let values: Vec<_> = samples
                .iter()
                .map(|v| {
                    if v["build_id"] == self.target
                        && v["order_id"] == self.order
                        && v["refund_id"] == self.refund
                    {
                        v["us"].as_u64()
                    } else {
                        None
                    }
                })
                .collect();
            durations.extend(values.iter().flatten().copied());
            stages.push(json!({"concurrency":width,"durations_us":values}));
        }
        durations.sort_unstable();
        let p95 = durations
            .len()
            .checked_sub(1)
            .map(|_| durations[(95 * durations.len()).div_ceil(100) - 1]);
        Ok(
            json!({"stages":stages,"target_build":self.target,"order_id":self.order,"refund_id":self.refund,
            "requests":21,"valid":durations.len(),"invalid":21-durations.len(),"p95_us":p95,
            "method":"nearest rank over valid responses; fresh local HTTP connections, complete response body",
            "threshold":null,"decision":"synthetic probe only; no approved performance gate in this plan"}),
        )
    }
}
