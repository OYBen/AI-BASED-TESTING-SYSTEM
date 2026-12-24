use crate::{Result,coordinator::{Claim,Coordinator},workspace::Workspace,supervisor::{ManagedChild,read_frames}};
use serde_json::{Value,json};
use std::{env,io::Write,process::{Command,Stdio},time::{Instant,Duration},sync::mpsc::RecvTimeoutError};
pub fn matches(c:&Claim)->bool{
    serde_json::from_str::<Value>(&c.expectation).is_ok_and(|v|v["kind"]=="workbench-explore-v1")
}
pub fn prepare(c:&Claim)->Result<Value>{
    let v:Value=serde_json::from_str(&c.expectation)?;
    let base=reqwest::Url::parse(&env::var("COORDINATOR_URL")?)?;
    let workspace=v["workspace"].as_str().ok_or("missing scope")?;
    let target=v["target"].as_str().ok_or("missing target")?;
    let parsed_target=reqwest::Url::parse(target)?;
    let route=parsed_target.fragment().ok_or("missing route")?;
    let mut has_ws=false;
    for (k,val) in parsed_target.query_pairs() {
        let ok=(1..=64).contains(&val.len()) && val.bytes().all(|b|b.is_ascii_alphanumeric()||b"_-.".contains(&b));
        if !ok {return Err("invalid workbench exploration target".into())}
        match k.as_ref() {
            "workspace" if val==workspace && !has_ws => has_ws=true,
            "task"|"task_list_space"|"task_list_rows"|"task_list_focus"|"project"|"view"|"tab"|"case"|"subtask"|"panel" => {},
            _ => return Err("invalid workbench exploration target".into()),
        }
    }
    if base.host_str()!=Some("127.0.0.1") || base.scheme()!="http"
        || workspace.is_empty() || !workspace.bytes().all(|b|b.is_ascii_alphanumeric()||b"-_.".contains(&b))
        || route.is_empty() || route.len()>64 || !route.bytes().all(|b|b.is_ascii_alphanumeric()||b"_-".contains(&b))
        || parsed_target.origin()!=base.origin() || parsed_target.path()!="/workbench" || !has_ws
        || env::var("SPECUS_ENROLLED_WORKER").as_deref()!=Ok("1")
        || !c.manifest.assets.is_empty() || c.workspace_execution.is_none()
        || c.defect_context.is_some() || c.seal_context.is_some() || c.impact_context.is_some() || c.repeat_context.is_some()
        || !v["plan_digest"].as_str().is_some_and(|s|s.len()==64 && s.bytes().all(|b|b.is_ascii_hexdigit()))
        {return Err("invalid workbench exploration target".into())}
    Ok(v)
}
/// Pure Runner host bridge: transports Leader's `auth_handoff` / platform credential lease into
/// the isolated Worker Browser Skill sandbox (`worker_browser_skill.py`). Runner performs ZERO
/// login or test execution actions itself.
pub fn observe(
    coordinator:&Coordinator,
    claim:&Claim,
    workspace:&Workspace,
    spec:&Value,
    renew:&mut impl FnMut()->Result<i64>,
    mut progress:impl FnMut(&str)->Result<()>,
)->Result<Value>{
    let target = spec["target"].as_str().ok_or("target")?;
    let target_origin = reqwest::Url::parse(target)?.origin().ascii_serialization();
    let leader_handoff = spec.get("auth_handoff").filter(|h| h["issued_by_role"] == "test-leader");
    let lease = if leader_handoff.is_some() || spec.get("auth_handoff").is_none() {
        coordinator
            .lease_runtime_assist_credential(claim, &target_origin, target)
            .unwrap_or_else(|_| json!({"mode":"none"}))
    } else {
        json!({"mode":"none"})
    };
    let lease_mode = lease["mode"].as_str().unwrap_or("none").to_owned();
    let assist_id = leader_handoff
        .and_then(|h| h["assist_id"].as_str())
        .or_else(|| lease["assist_id"].as_str())
        .map(str::to_owned);
    let identity_id = leader_handoff
        .and_then(|h| h["identity_id"].as_str())
        .or_else(|| lease["identity_id"].as_str())
        .map(str::to_owned);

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
    let needs_stdin = matches!(lease_mode.as_str(), "password" | "manual_takeover");
    cmd.args(["-I","-X","utf8","-c",include_str!("worker_browser_skill.py"),target])
       .stdin(if needs_stdin { Stdio::piped() } else { Stdio::null() })
       .stdout(Stdio::piped()).stderr(Stdio::null());
    let failed=|reason:&str|json!({"observed":false,"reason":reason,"plan_digest":spec["plan_digest"]});
    let Ok(mut child)=ManagedChild::spawn(&mut cmd) else{return Ok(failed("python_unavailable"))};
    if needs_stdin {
        if let Some(mut stdin) = child.process.stdin.take() {
            let _ = stdin.write_all(lease.to_string().as_bytes());
            let _ = stdin.flush();
        }
    }
    let rx=read_frames(&mut child.process)?;
    let interactive=cmd.get_envs().any(|(key,_)|key=="SPECUS_BROWSER_INTERACTIVE") || lease_mode=="manual_takeover";
    let deadline=Instant::now()+Duration::from_secs(75);
    loop{
        renew()?;
        match rx.recv_timeout(Duration::from_secs(1)){
            Ok(Ok(line))=>{
                let mut result:Value=serde_json::from_slice(&line)?;
                if let Some(phase)=result["phase"].as_str(){
                    match phase {
                        "login_required" if interactive => { progress(phase)?; continue; }
                        "login_complete" | "login_verified" => {
                            let _ = coordinator.report_runtime_assist_outcome(
                                claim, "login_verified", target, assist_id.as_deref(), identity_id.as_deref(),
                                Some("隔离浏览器已确认完成登录并进入目标工作台"),
                            );
                            if interactive { progress("login_complete")?; }
                            continue;
                        }
                        "login_failed" => {
                            let _ = coordinator.report_runtime_assist_outcome(
                                claim, "login_failed", target, assist_id.as_deref(), identity_id.as_deref(),
                                Some("Worker 技能登录前置复核未通过，请核对目标站点与账号权限或改选人工接管"),
                            );
                            continue;
                        }
                        _ => {}
                    }
                }
                child.wait_success(Duration::from_secs(5))?;
                if result["reason"].as_str() == Some("login_required") {
                    let _ = coordinator.report_runtime_assist_outcome(
                        claim, "login_required", target, assist_id.as_deref(), identity_id.as_deref(),
                        Some("浏览器探索命中登录页，请选用测试身份、提供临时凭据或本机接管登录"),
                    );
                }
                result["plan_digest"]=spec["plan_digest"].clone();
                return Ok(result)
            },
            Err(RecvTimeoutError::Timeout) if interactive || Instant::now()<deadline=>continue,
            _=>return Ok(failed("browser_observation_unavailable"))
        }
    }
}
