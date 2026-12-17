use std::{
    collections::VecDeque,
    env, fs,
    io::{self, BufRead, BufReader, Read, Write},
    net::Ipv4Addr,
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc::{Receiver, sync_channel},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use reqwest::{StatusCode, Url, blocking::Client, redirect::Policy};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    GetExtendedTcpTable, MIB_TCPROW_OWNER_PID, TCP_TABLE_OWNER_PID_LISTENER,
};

use crate::execution_node_wire::{INSPECTOR_TOKEN, ProcessHandle, Result};

const FRAME_LIMIT: u64 = 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Inspection {
    attempt_id: i64,
    generation: i64,
    runner_id: String,
    host_pid: u32,
    host_generation: String,
    host_address: String,
    thread_id: String,
    turn_id: Option<String>,
}

#[derive(PartialEq)]
pub enum Stage {
    Prepare,
    Attach,
    Inspect,
}

pub fn run(stage: Stage) -> Result<()> {
    let binding_only = stage == Stage::Prepare;
    if env::var("SPECUS_SHARED_CODEX_ISOLATED").as_deref() != Ok("1") {
        return Err("shared Codex inspection is restricted to isolated trials".into());
    }
    let mut descriptor = String::new();
    io::stdin().lock().take(8192).read_line(&mut descriptor)?;
    let spec: Inspection = serde_json::from_str(&descriptor)?;
    if spec.attempt_id < 1 || spec.generation < 1 {
        return Err("invalid shared attempt".into());
    }
    if binding_only == spec.turn_id.is_some() {
        return Err("shared Inspector received an incompatible binding stage".into());
    }
    let address = Url::parse(&spec.host_address)?;
    let port = address.port().ok_or("shared host requires explicit port")?;
    if address.scheme() != "ws" || address.host_str() != Some("127.0.0.1")
        || address.path() != "/" || address.query().is_some()
        || address.fragment().is_some() || !address.username().is_empty() || address.password().is_some()
    {
        return Err("shared host must be on isolated IPv4 loopback".into());
    }
    let handle = ProcessHandle::open(spec.host_pid)?;
    let expected = env::var("SPECUS_SHARED_CODEX_HOST_SHA256")?;
    if format!("{:x}", Sha256::digest(fs::read(handle.image()?)?)) != expected {
        return Err("shared host binary does not match the configured build".into());
    }
    let identity = handle.identity(spec.host_pid)?;
    let verify_host = || -> Result<()> {
        if handle.wait(Duration::ZERO)?.is_some()
            || !owns_listener(spec.host_pid, port)?
        {
            return Err("pinned shared host no longer owns the listener".into());
        }
        Ok(())
    };
    let host_fingerprint = format!("{:x}", Sha256::digest(serde_json::to_vec(&(
        identity, address.as_str(), expected,
    ))?));
    verify_host()?;
    let mut peer = Peer::connect(&address)?;
    verify_host()?;
    let limit = Instant::now() + Duration::from_secs(10);
    peer.call(1, "initialize", json!({"clientInfo":{"name":"specus-shared-inspector","version":"1"}}), limit)?;
    peer.send(json!({"method":"initialized","params":{}}))?;
    if binding_only {
        let loaded = peer.call(2,"thread/loaded/list",json!({}),limit)?;
        if !loaded["data"].as_array().is_some_and(|items| items.iter().any(|item| item == &spec.thread_id)) {
            return Err("shared thread is absent on the pinned host".into());
        }
    } else {
        let value = peer.call(2, "thread/resume", json!({"threadId":spec.thread_id}), limit)?;
        if value["thread"]["id"] != spec.thread_id || value["thread"]["status"]["type"] != "active" {
            return Err("shared attempt is not active on the observed host".into());
        }
        let turn = spec.turn_id.as_deref().ok_or("missing shared turn")?;
        let saved = peer.call(4,"thread/read",json!({"threadId":spec.thread_id,"includeTurns":true}),limit)?;
        if saved["thread"]["id"] != spec.thread_id || !saved["thread"]["turns"].as_array().is_some_and(|entries|
            entries.iter().any(|entry| entry["id"] == turn && entry["status"] == "inProgress"))
        {
            return Err("shared host did not attest the exact running turn".into());
        }
    }

    let base = Url::parse(&env::var("COORDINATOR_URL")?)?;
    if base.scheme() != "http" || base.host_str() != Some("127.0.0.1")
        || base.path() != "/" || base.query().is_some() || base.fragment().is_some()
        || !base.username().is_empty() || base.password().is_some()
        || base.port().is_none_or(|port| (8791..=8796).contains(&port))
    {
        return Err("isolated Inspector requires a disposable coordinator origin".into());
    }
    let token = env::var(INSPECTOR_TOKEN)?;
    let client = Client::builder().timeout(Duration::from_secs(3))
        .redirect(Policy::none()).no_proxy().build()?;
    let readiness = || -> Result<()> {
        let response = client.post(base.join("v1/enrolled-inspector/readiness")?)
            .bearer_auth(&token).send().map_err(|e| e.without_url())?;
        if response.status() != StatusCode::NO_CONTENT {
            return Err(format!("shared Inspector readiness returned HTTP {}", response.status()).into());
        }
        Ok(())
    };
    let path = format!("v1/enrolled-inspector/attempts/{}", spec.attempt_id);
    let post = |suffix: &str, body: &Value| -> Result<()> {
        let response = client.post(base.join(&format!("{path}/{suffix}"))?)
            .bearer_auth(&token).json(body).send().map_err(|e| e.without_url())?;
        if response.status() != StatusCode::NO_CONTENT {
            return Err(format!("shared Inspector {suffix} returned HTTP {}", response.status()).into());
        }
        Ok(())
    };
    let binding = json!({
        "fence":{"runner_id":spec.runner_id,"generation":spec.generation,"role_id":"test-worker"},
        "inspector_id":format!("{}-inspector",spec.runner_id),
        "host_generation":spec.host_generation,"host_process_identity":host_fingerprint,
        "thread_id":spec.thread_id,"turn_id":null
    });
    if binding_only {
        post("shared-codex-binding", &binding)?;
        readiness()?;
        println!("shared-codex-prepared");
        return Ok(());
    }
    let turn_id = spec.turn_id.ok_or("missing shared terminal target")?;
    let mut binding = binding;
    binding["turn_id"] = json!(turn_id);
    post("shared-codex-binding", &binding)?;
    readiness()?;
    if stage == Stage::Attach {
        println!("shared-codex-attached");
        return Ok(());
    }
    println!("shared-codex-bound");

    let deadline = Instant::now() + Duration::from_secs(30);
    let mut next_readiness = Instant::now() + Duration::from_secs(3);
    let command_id = loop {
        if Instant::now() >= deadline {
            return Err("shared stop command did not arrive".into());
        }
        if Instant::now() >= next_readiness {
            verify_host()?;
            readiness()?;
            next_readiness = Instant::now() + Duration::from_secs(3);
        }
        let response = client.get(base.join("v1/enrolled-inspector/commands")?)
            .bearer_auth(&token).send().map_err(|e| e.without_url())?.error_for_status()
            .map_err(|e| e.without_url())?;
        let commands: Vec<Value> = serde_json::from_reader(response.take(FRAME_LIMIT))?;
        if let Some(id) = commands.iter().find(|command|
            command["attempt_id"] == spec.attempt_id && command["generation"] == spec.generation
            && command["runner_id"] == spec.runner_id && command["kind"] == "stop"
        ).and_then(|command| command["id"].as_i64()) {
            break id;
        }
        thread::sleep(Duration::from_millis(100));
    };
    verify_host()?;
    let deadline = Instant::now() + Duration::from_secs(10);
    peer.send(json!({"id":3,"method":"turn/interrupt","params":{
        "threadId":spec.thread_id,"turnId":turn_id
    }}))?;
    let (mut acknowledged, mut terminal) = (false, None);
    while !acknowledged || terminal.is_none() {
        let event = peer.frame(deadline)?;
        if event["id"] == 3 {
            if !event["result"].is_object() {
                return Err("shared host rejected exact turn stop".into());
            }
            acknowledged = true;
        } else if event["method"] == "turn/completed" && event["params"]["threadId"] == spec.thread_id
            && event["params"]["turn"]["id"] == turn_id
        {
            if !matches!(event["params"]["turn"]["status"].as_str(), Some("interrupted" | "completed" | "failed")) {
                return Err("shared host returned an invalid terminal state".into());
            }
            terminal = Some(event);
        }
    }
    verify_host()?;
    let terminal = terminal.ok_or("shared stop has no independently observed terminal event")?;
    let observed_at = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let digest = format!("{:x}", Sha256::digest(serde_json::to_vec(&terminal)?));
    post("stop-confirmed", &json!({
        "kind":"codex_turn_terminated_v1","binding":binding,"command_id":command_id,
        "terminal":terminal["params"]["turn"]["status"],"observed_at":observed_at,"event_sha256":digest
    }))?;
    readiness()?;
    println!("shared-codex-terminal-confirmed");
    Ok(())
}

pub(crate) fn owns_listener(pid: u32, port: u16) -> Result<bool> {
    let mut size = 0;
    // AF_INET, with the buffer provided on subsequent calls.
    unsafe { GetExtendedTcpTable(std::ptr::null_mut(), &mut size, 0, 2, TCP_TABLE_OWNER_PID_LISTENER, 0) };
    let mut words = vec![0u32; (size as usize).div_ceil(4)];
    let status = unsafe {
        GetExtendedTcpTable(words.as_mut_ptr().cast(), &mut size, 0, 2, TCP_TABLE_OWNER_PID_LISTENER, 0)
    };
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status as i32).into());
    }
    let count = *words.first().ok_or("missing listener table")? as usize;
    if count > (size as usize).saturating_sub(4) / std::mem::size_of::<MIB_TCPROW_OWNER_PID>() {
        return Err("invalid listener table row count".into());
    }
    let rows = unsafe { std::slice::from_raw_parts(words.as_ptr().add(1).cast::<MIB_TCPROW_OWNER_PID>(), count) };
    Ok(rows.iter().any(|row| row.dwOwningPid == pid
        && Ipv4Addr::from(row.dwLocalAddr.to_ne_bytes()) == Ipv4Addr::LOCALHOST
        && u16::from_be(row.dwLocalPort as u16) == port))
}

pub(crate) struct Peer {
    child: Child,
    input: ChildStdin,
    frames: Receiver<io::Result<Value>>,
    pending: VecDeque<Value>,
}

impl Peer {
    pub(crate) fn connect(address: &Url) -> Result<Self> {
        let node = env::var_os("SPECUS_SHARED_CODEX_NODE").unwrap_or_else(|| "node.exe".into());
        let mut command = Command::new(node);
        command.args(["--input-type=module", "-e", include_str!("shared_codex_ws.mjs"), address.as_str()])
            .env_clear().stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        if let Some(root) = env::var_os("SYSTEMROOT") {
            command.env("SYSTEMROOT", root);
        }
        let mut child = command.spawn()?;
        let input = child.stdin.take().ok_or("shared transport has no input")?;
        let output = child.stdout.take().ok_or("shared transport has no output")?;
        let (send, frames) = sync_channel(32);
        thread::spawn(move || {
            let mut output = BufReader::new(output);
            loop {
                let mut raw = Vec::new();
                let result = match output.by_ref().take(FRAME_LIMIT + 1).read_until(b'\n', &mut raw) {
                    Ok(0) => break,
                    Ok(size) if size as u64 <= FRAME_LIMIT =>
                        serde_json::from_slice(&raw).map_err(io::Error::other),
                    Ok(_) => Err(io::Error::other("shared protocol frame exceeds limit")),
                    Err(error) => Err(error),
                };
                let failed = result.is_err();
                if send.send(result).is_err() || failed {
                    break;
                }
            }
        });
        let mut peer = Self { child, input, frames, pending: VecDeque::new() };
        if peer.frame(Instant::now() + Duration::from_secs(5))?["transport_ready"] != true {
            return Err("shared transport not ready".into());
        }
        Ok(peer)
    }

    pub(crate) fn send(&mut self, value: Value) -> Result<()> {
        serde_json::to_writer(&mut self.input, &value)?;
        self.input.write_all(b"\n")?;
        self.input.flush()?;
        Ok(())
    }

    fn wire_frame(&self, deadline: Instant) -> Result<Value> {
        Ok(self.frames.recv_timeout(deadline.saturating_duration_since(Instant::now()))??)
    }

    pub(crate) fn frame(&mut self, deadline: Instant) -> Result<Value> {
        if let Some(event) = self.pending.pop_front() {
            return Ok(event);
        }
        self.wire_frame(deadline)
    }

    pub(crate) fn call(&mut self, id: u64, method: &str, params: Value, deadline: Instant) -> Result<Value> {
        self.send(json!({"id":id,"method":method,"params":params}))?;
        loop {
            let frame = self.wire_frame(deadline)?;
            if frame["id"] == id {
                return frame.get("result").cloned().ok_or_else(|| format!("{method} rejected by shared host").into());
            }
            if self.pending.len() >= 64 {
                return Err("too many queued shared protocol events".into());
            }
            self.pending.push_back(frame);
        }
    }
}

impl Drop for Peer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
