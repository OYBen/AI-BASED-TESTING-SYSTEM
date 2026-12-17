use crate::{Result,coordinator::Claim,workspace::Workspace,supervisor::{ManagedChild,read_frames}};
use serde_json::{Value,json};
use std::{env,process::{Command,Stdio},time::{Instant,Duration},sync::mpsc::RecvTimeoutError};
pub fn matches(c:&Claim)->bool{
    serde_json::from_str::<Value>(&c.expectation).is_ok_and(|v|v["kind"]=="workbench-explore-v1")
}
pub fn prepare(c:&Claim)->Result<Value>{
    let v:Value=serde_json::from_str(&c.expectation)?;
    let base=reqwest::Url::parse(&env::var("COORDINATOR_URL")?)?;
    let workspace=v["workspace"].as_str().ok_or("missing scope")?;
    let target=v["target"].as_str().ok_or("missing target")?;
    let route=target.split_once('#').ok_or("missing route")?.1;
    if base.host_str()!=Some("127.0.0.1") || base.scheme()!="http"
        || workspace.is_empty() || !workspace.bytes().all(|b|b.is_ascii_alphanumeric()||b"-_.".contains(&b))
        || route.is_empty() || route.len()>64 || !route.bytes().all(|b|b.is_ascii_alphanumeric()||b"_-".contains(&b))
        || target!=format!("{}/workbench?workspace={workspace}#{route}",base.origin().ascii_serialization())
        || env::var("SPECUS_ENROLLED_WORKER").as_deref()!=Ok("1")
        || !c.manifest.assets.is_empty() || c.workspace_execution.is_none()
        || c.defect_context.is_some() || c.seal_context.is_some() || c.impact_context.is_some() || c.repeat_context.is_some()
        || !v["plan_digest"].as_str().is_some_and(|s|s.len()==64 && s.bytes().all(|b|b.is_ascii_hexdigit()))
        {return Err("invalid workbench exploration target".into())}
    Ok(v)
}
pub fn observe(workspace:&Workspace,spec:&Value,renew:&mut impl FnMut()->Result<i64>,mut progress:impl FnMut(&str)->Result<()>)->Result<Value>{
    let mut cmd=Command::new("python.exe");
    workspace.configure_process(&mut cmd);
    cmd.envs(["ProgramFiles","ProgramFiles(x86)","ProgramW6432"].into_iter()
        .filter_map(|k|env::var_os(k).map(|v|(k,v))));
    // The grant comes from the trusted host. Never take credentials from the task or model.
    if let Ok(raw)=env::var("SPECUS_BROWSER_INTERACTIVE") {
        let grant:Value=serde_json::from_str(&raw)?;
        if grant["target"]==spec["target"] && grant["work_id"]==spec["work_id"]
             && grant["plan_digest"]==spec["plan_digest"] && grant["task_id"].as_i64().is_some_and(|id|id>0) {
            cmd.env("SPECUS_BROWSER_INTERACTIVE",json!({"task_id":grant["task_id"]}).to_string());
        }
    }
    if let Some(reqs)=spec["requirements"].as_array(){
        let steps:Vec<_>=reqs.iter().map(|r|json!({"key":r["key"],"actions":r["actions"]})).collect();
        cmd.env("SPECUS_BROWSER_STEPS",serde_json::to_string(&steps)?);
    }
    if spec["retest_of"].as_i64().is_some_and(|id|id>0) {cmd.env("SPECUS_BROWSER_RETEST","1");}
    cmd.args(["-I","-X","utf8","-c",include_str!("explore.py"),spec["target"].as_str().ok_or("target")?])
       .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    let failed=|reason:&str|json!({"observed":false,"reason":reason,"plan_digest":spec["plan_digest"]});
    let Ok(mut child)=ManagedChild::spawn(&mut cmd) else{return Ok(failed("python_unavailable"))};
    let rx=read_frames(&mut child.process)?;
    let interactive=cmd.get_envs().any(|(key,_)|key=="SPECUS_BROWSER_INTERACTIVE");
    let deadline=Instant::now()+Duration::from_secs(75);
    loop{
        renew()?;
        match rx.recv_timeout(Duration::from_secs(1)){
            Ok(Ok(line))=>{
                let mut result:Value=serde_json::from_slice(&line)?;
                if interactive {
                    if let Some(phase @ ("login_required"|"login_complete"))=result["phase"].as_str(){
                        progress(phase)?;
                        continue;
                    }
                }
                child.wait_success(Duration::from_secs(5))?;
                result["plan_digest"]=spec["plan_digest"].clone();
                return Ok(result)
            },
            Err(RecvTimeoutError::Timeout) if interactive || Instant::now()<deadline=>continue,
            _=>return Ok(failed("browser_observation_unavailable"))
        }
    }
}
