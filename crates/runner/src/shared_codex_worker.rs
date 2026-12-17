use std::{
    env, fs,
    io::{self, BufRead, BufReader, Write},
    path::Path,
    sync::mpsc::RecvTimeoutError,
    time::{Duration, Instant},
};

use reqwest::Url;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{
    Result,
    coordinator::{Coordinator, WORKER_ROLE},
    execution_node_wire::ProcessHandle,
    shared_codex_inspect::{Peer, owns_listener},
    workspace::Workspace,
};

fn announce(value: Value) -> Result<()> {
    let output = io::stdout();
    let mut output = output.lock();
    writeln!(output, "{value}")?;
    output.flush()?;
    Ok(())
}

fn local(value: &str, scheme: &str) -> Result<Url> {
    let url = Url::parse(value)?;
    if url.scheme() != scheme || url.host_str() != Some("127.0.0.1")
        || url.path() != "/" || url.query().is_some() || url.fragment().is_some()
        || !url.username().is_empty() || url.password().is_some()
        || url.port().is_none_or(|port| (8791..=8796).contains(&port))
    {
        return Err("disposable loopback origin required".into());
    }
    Ok(url)
}

fn save_once(path: &Path, value: &Value) -> Result<()> {
    let mut file = fs::OpenOptions::new().create_new(true).write(true).open(path)?;
    serde_json::to_writer(&mut file, value)?;
    file.sync_all()?;
    Ok(())
}

pub fn run() -> Result<()> {
    if env::var("SPECUS_SHARED_CODEX_ISOLATED").as_deref() != Ok("1") {
        return Err("shared Codex Runner is restricted to isolated trials".into());
    }
    local(&env::var("COORDINATOR_URL")?, "http")?;
    let host = local(&env::var("SPECUS_SHARED_CODEX_HOST_URL")?, "ws")?;
    let pid = env::var("SPECUS_SHARED_CODEX_HOST_PID")?.parse()?;
    let port = host.port().ok_or("shared host has no port")?;
    let process = ProcessHandle::open(pid)?;
    let expected = env::var("SPECUS_SHARED_CODEX_HOST_SHA256")?;
    if format!("{:x}",Sha256::digest(fs::read(process.image()?)?)) != expected {
        return Err("shared host build does not match the pinned binary".into());
    }
    let verify_host = || -> Result<()> {
        if process.wait(Duration::ZERO)?.is_some() || !owns_listener(pid, port)? {
            return Err("pinned shared host no longer owns the listener".into());
        }
        Ok(())
    };
    verify_host()?;
    let mut peer = Peer::connect(&host)?;
    verify_host()?;
    let setup = Instant::now() + Duration::from_secs(8);
    peer.call(1, "initialize", json!({"clientInfo":{"name":"specus-isolated-worker","version":"1"},
        "capabilities":{"experimentalApi":true}}), setup)?;
    peer.send(json!({"method":"initialized","params":{}}))?;
    let config = peer.call(2,"config/read",json!({"includeLayers":false}),setup)?;
    if config["config"]["model_provider"] != "specus_probe"
        || config["config"]["mcp_servers"].as_object().is_some_and(|servers| !servers.is_empty())
    {
        return Err("shared Runner probe requires the synthetic no-tool configuration".into());
    }

    let coordinator = Coordinator::from_env()?;
    let claim = coordinator.claim(WORKER_ROLE, false)?.ok_or("no isolated shared fixture task")?;
    if claim.project_id != "legacy-shared-fixture"
        || !matches!(claim.expectation.as_str(), "SPECUS-ISOLATION-WORKER-A" | "SPECUS-ISOLATION-WORKER-B")
        || !claim.manifest.assets.is_empty() || claim.runtime_fixture_tool
        || !claim.runtime_order_resources.is_empty() || claim.tool_scope.is_some()
    {
        return Err("claimed task is outside this isolated shared Worker fixture".into());
    }
    let data = std::path::PathBuf::from(env::var_os("RUNNER_DATA_DIR").ok_or("missing local state root")?);
    let workspace = Workspace::new(&claim)?;
    coordinator.loaded(&claim, workspace.id(), &[])?;
    announce(json!({"event":"loaded","attempt_id":claim.attempt_id,"generation":claim.generation,"task_id":claim.task_id}))?;
    let input = io::stdin();
    let mut input = BufReader::new(input.lock());
    let mut line = String::new();
    input.read_line(&mut line)?;
    if line.trim() != "admitted" {
        return Err("shared fixture did not receive enrolled Inspector admission signal".into());
    }
    coordinator.start(&claim)?;
    let intent_path = data.join(format!("shared-{}-{}.intent.json",claim.attempt_id,claim.generation));
    save_once(&intent_path,&json!({"host_pid":pid,"host_address":host.as_str(),"state":"start_intent"}))?;
    let setup = Instant::now() + Duration::from_secs(8);
    let opened = peer.call(3,"thread/start",json!({
        "cwd":workspace.path(),"ephemeral":false,"modelProvider":"specus_probe","approvalPolicy":"never",
        "sandbox":"read-only","dynamicTools":[],"environments":[]
    }),setup)?;
    if opened["thread"]["ephemeral"] != false || opened["approvalPolicy"] != "never"
        || opened["sandbox"]["type"] != "readOnly" || opened["modelProvider"] != "specus_probe"
    {
        return Err("shared host did not confirm synthetic read-only policy".into());
    }
    let id = opened["thread"]["id"].as_str().ok_or("missing shared thread id")?;
    let bind_path = data.join(format!("shared-{}-{}.thread.json",claim.attempt_id,claim.generation));
    save_once(&bind_path,&json!({"thread_id":id,"host_pid":pid,"host_address":host.as_str()}))?;
    announce(json!({"event":"thread_prepared","task_id":claim.task_id,"attempt_id":claim.attempt_id,
        "generation":claim.generation,"thread_id":id}))?;
    line.clear();
    input.read_line(&mut line)?;
    if line.trim() != "bound" {
        return Err("shared Worker thread was not independently bound before starting".into());
    }
    verify_host()?;
    coordinator.renew(&claim)?;
    let setup = Instant::now() + Duration::from_secs(8);
    let started = peer.call(4,"turn/start",json!({
        "threadId":id,"cwd":workspace.path(),"input":[{"type":"text","text":claim.expectation}],
        "approvalPolicy":"never","sandboxPolicy":{"type":"readOnly","networkAccess":false},
        "environments":[]
    }),setup)?;
    let turn = started["turn"]["id"].as_str().ok_or("missing shared turn id")?;
    let turn_path = data.join(format!("shared-{}-{}.turn.json",claim.attempt_id,claim.generation));
    save_once(&turn_path,&json!({"thread_id":id,"turn_id":turn,"host_pid":pid,"generation":claim.generation}))?;
    announce(json!({"event":"turn_started","task_id":claim.task_id,"attempt_id":claim.attempt_id,
        "generation":claim.generation,"thread_id":id,"turn_id":turn}))?;

    let deadline = Instant::now() + Duration::from_secs(35);
    let mut deltas = 0;
    let mut hash = Sha256::new();
    let mut read_id = 10;
    let (terminal, terminal_source) = loop {
        let event = match peer.frame(deadline.min(Instant::now() + Duration::from_secs(5))) {
            Ok(event) => event,
            Err(error) if error.downcast_ref::<RecvTimeoutError>() == Some(&RecvTimeoutError::Timeout)
                && Instant::now() < deadline =>
            {
                verify_host()?;
                let saved = peer.call(read_id,"thread/read",json!({"threadId":id,"includeTurns":true}),deadline)?;
                read_id += 1;
                if saved["thread"]["id"] != id {
                    return Err("shared readback did not return the original thread".into());
                }
                if let Some(found)=saved["thread"]["turns"].as_array().into_iter().flatten().find(|entry|
                    entry["id"] == turn && matches!(entry["status"].as_str(),Some("interrupted" | "completed" | "failed"))) {
                    break (found.clone(),"same_host_thread_read");
                }
                continue;
            }
            Err(error) => return Err(error),
        };
        if event.get("method").is_some() && event.get("id").is_some() {
            return Err("isolated shared Worker received an unexpected tool or approval request".into());
        }
        let params = &event["params"];
        if params["threadId"] != id {
            continue;
        }
        match event["method"].as_str() {
            Some("item/agentMessage/delta") if params["turnId"] == turn => {
                if let Some(delta) = params["delta"].as_str() {
                    deltas += 1;
                    hash.update(delta.as_bytes());
                }
            }
            Some("turn/completed") if params["turn"]["id"] == turn => break (params["turn"].clone(),"turn_completed_event"),
            _ => {}
        }
    };
    verify_host()?;
    let status = terminal["status"].as_str().ok_or("missing shared terminal status")?;
    let receipt = json!({"task_id":claim.task_id,"attempt_id":claim.attempt_id,"generation":claim.generation,
        "thread_id":id,"turn_id":turn,"host_pid":pid,"terminal":status,"delta_count":deltas,
        "delta_sha256":format!("{:x}",hash.finalize()),"terminal_source":terminal_source,
        "terminal_event_sha256":format!("{:x}",Sha256::digest(serde_json::to_vec(&terminal)?))});
    let terminal_path = data.join(format!("shared-{}-{}.terminal.json",claim.attempt_id,claim.generation));
    save_once(&terminal_path,&receipt)?;
    if status == "interrupted" {
        announce(json!({"event":"interrupted","receipt":receipt}))?;
        return Ok(());
    }
    if status != "completed" || deltas == 0 {
        return Err("shared Worker did not complete an observable synthetic turn".into());
    }
    coordinator.renew(&claim)?;
    coordinator.checkpoint(&claim,json!({"phase":"observation_completed","shared_codex":receipt}))?;
    let evidence = coordinator.upload(&claim,&serde_json::to_string(&receipt)?)?;
    coordinator.submit(&claim,"inconclusive",&evidence)?;
    announce(json!({"event":"submitted","receipt":receipt,"evidence":evidence}))
}
