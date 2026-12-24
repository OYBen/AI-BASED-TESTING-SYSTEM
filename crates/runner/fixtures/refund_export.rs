use crate::{
    Result,
    coordinator::{Claim, sha256, verify_file},
    supervisor,
    workspace::Workspace,
};
use serde_json::{Value, json};
use std::{env, path::PathBuf};

pub struct Probe {
    script: PathBuf,
    digest: String,
    origin: String,
}

impl Probe {
    pub fn prepare(claim: &Claim) -> Result<Self> {
        let spec: Value = serde_json::from_str(&claim.expectation)?;
        if !cfg!(windows)
            || env::var("SPECUS_ENROLLED_WORKER").as_deref() != Ok("1")
            || claim.defect_context.is_some()
            || claim.seal_context.is_some()
            || claim.impact_context.is_some()
            || claim.repeat_context.is_some()
            || claim.manifest.assets.len() != 1
            || claim
                .workspace_execution
                .as_ref()
                .is_none_or(|c| c.target_build != "O-241")
            || spec != json!({"kind":"refund_export_v1","target_build":"O-241"})
        {
            return Err("export probe requires an enrolled synthetic O-241 test".into());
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
        if asset.id != "refund-export-observer"
            || asset.version != "1"
            || asset.kind.is_some()
            || asset.digest != sha256(include_bytes!("../../../scripts/observe-refund-export.mjs"))
        {
            return Err("untrusted export observer".into());
        }
        let script =
            PathBuf::from(env::var_os("REFUND_EXPORT_OBSERVER").ok_or("observer missing")?);
        if !script.is_absolute() || script.extension().is_none_or(|x| x != "mjs") {
            return Err("invalid observer path".into());
        }
        verify_file(&script, &asset.digest)?;
        Ok(Self {
            script,
            digest: asset.digest.clone(),
            origin: url.to_string(),
        })
    }
    pub fn check(
        self,
        workspace: &Workspace,
        claim: &Claim,
        runner: &str,
        lease: &mut impl FnMut() -> Result<i64>,
    ) -> Result<(&'static str, Value)> {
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
        let mut data: Value = serde_json::from_slice(&output)?;
        let outcome = if data["allowed"]["status"] == 0 || data["denied"]["status"] == 0 {
            "inconclusive"
        } else if data["allowed"]["status"] == 200
            && data["denied"]["status"] == 403
            && data["allowed"]["matched"] == true
            && data["denied"]["matched"] == true
        {
            "passed"
        } else {
            "failed"
        };
        data["target_build"] = json!("O-241");
        Ok((outcome, data))
    }
}
