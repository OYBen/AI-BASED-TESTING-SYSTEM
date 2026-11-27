use std::{
    collections::VecDeque,
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc::Receiver,
    thread,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Result,
    supervisor::{EXIT_TIMEOUT, ManagedChild, next_frame, read_frames, write_message},
    workspace::Workspace,
};

const CODEX_VERSION: &str = "0.146.0";
const SETUP_BUDGET: Duration = Duration::from_secs(15);
const TURN_BUDGET: Duration = Duration::from_secs(45);
const STOP_BUDGET: Duration = Duration::from_secs(3);
const INTERRUPT_OBSERVATION_BUDGET: Duration = Duration::from_secs(8);
const MAX_PENDING_EVENTS: usize = 32;
const MAX_SUMMARY_BYTES: usize = 4_096;
const INSTRUCTION: &str = "Summarize the fixed synthetic refund fixture observations in one short sentence. Use only the supplied state labels. Do not take actions, call tools, infer missing facts, or give a test verdict. The deterministic checks decide the test result.";

#[derive(Default, Serialize)]
struct Receipt {
    initialized: bool,
    chatgpt_account_verified: bool,
    server_version: Option<&'static str>,
    user_instructions_loaded: bool,
    mcp_servers_disabled: bool,
    model_id: Option<String>,
    service_tier: Option<String>,
    thread_id: Option<String>,
    turn_id: Option<String>,
    turn_request_sent: bool,
    turn_started_observed: bool,
    turn_status: Option<String>,
    turn_failure: Option<TurnFailure>,
    blocked_tool_event: bool,
    rejected_event: Option<RejectedEvent>,
    interrupt_requested: bool,
    interrupt_acknowledged: bool,
    interrupt_error_code: Option<i64>,
    process_exit_confirmed: bool,
    process_termination_requested: bool,
}

#[derive(Serialize)]
struct RejectedEvent {
    method: String,
    item_kind: Option<String>,
}

#[derive(Serialize)]
struct TurnFailure {
    category: &'static str,
    http_status: Option<u64>,
}

fn turn_failure(error: &Value) -> TurnFailure {
    let info = &error["codexErrorInfo"];
    let direct = [
        "contextWindowExceeded",
        "sessionBudgetExceeded",
        "usageLimitExceeded",
        "serverOverloaded",
        "cyberPolicy",
        "internalServerError",
        "unauthorized",
        "badRequest",
        "threadRollbackFailed",
        "sandboxError",
        "other",
    ];
    if let Some(category) = direct
        .into_iter()
        .find(|category| info.as_str() == Some(*category))
    {
        return TurnFailure {
            category,
            http_status: None,
        };
    }
    let upstream = [
        "httpConnectionFailed",
        "responseStreamConnectionFailed",
        "responseStreamDisconnected",
        "responseTooManyFailedAttempts",
    ];
    for category in upstream {
        if let Some(details) = info.get(category) {
            return TurnFailure {
                category,
                http_status: details["httpStatusCode"]
                    .as_u64()
                    .filter(|status| (100..=599).contains(status)),
            };
        }
    }
    TurnFailure {
        category: "unclassified",
        http_status: None,
    }
}

fn protocol_name(value: &str) -> String {
    if !value.is_empty()
        && value.len() <= 96
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/_-".contains(&b))
    {
        value.to_string()
    } else {
        "unrecognized".to_string()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Advisory {
    summary: String,
}

pub(super) fn analyze(
    observations: &Value,
    workspace: &Workspace,
    lease: &mut impl FnMut() -> Result<i64>,
) -> Value {
    let mut receipt = Receipt::default();
    let result = run(observations, workspace, lease, &mut receipt);
    let status = match (&result, receipt.turn_status.as_deref()) {
        (Ok(_), _) => "completed",
        (Err(_), Some("interrupted")) => "interrupted",
        (Err(_), _) => "failed",
    };
    let calls = if result.is_ok() {
        Some(true)
    } else if receipt.turn_request_sent {
        None
    } else {
        Some(false)
    };
    let (output, reason) = match result {
        Ok(output) => (Some(output), None),
        Err(error) => (None, Some(error.to_string())),
    };
    json!({
        "mode": "local-dev",
        "status": status,
        "advisory_only": true,
        "model_calls_performed": calls,
        "output": output,
        "reason": reason,
        "receipt": receipt,
    })
}

fn run(
    observations: &Value,
    workspace: &Workspace,
    lease: &mut impl FnMut() -> Result<i64>,
    receipt: &mut Receipt,
) -> Result<String> {
    let data = synthetic_input(observations)?;
    lease().map_err(|_| "execution lease is unavailable before Codex startup")?;
    let executable = env::var_os("CODEX_BIN").unwrap_or_else(|| "codex".into());
    let mut command = Command::new(executable);
    workspace.configure_process(&mut command);
    let directory = command
        .get_current_dir()
        .ok_or("Codex attempt workspace unavailable")?
        .to_path_buf();
    command
        .args([
            "app-server",
            "--listen",
            "stdio://",
            "-c",
            "model_provider=\"openai\"",
            "-c",
            "chatgpt_base_url=\"https://chatgpt.com/backend-api\"",
            "-c",
            "approval_policy=\"never\"",
            "-c",
            "sandbox_mode=\"read-only\"",
            "-c",
            "mcp_servers={}",
            "-c",
            "mcp_servers.node_repl.enabled=false",
            "-c",
            "features.apps=false",
            "-c",
            "features.plugins=false",
            "-c",
            "features.hooks=false",
            "-c",
            "features.memories=false",
            "-c",
            "features.multi_agent=false",
            "-c",
            "features.goals=false",
            "-c",
            "orchestrator.skills.enabled=false",
            "-c",
            "orchestrator.mcp.enabled=false",
            "-c",
            "include_environment_context=false",
            "-c",
            "include_apps_instructions=false",
            "-c",
            "allow_login_shell=false",
            "-c",
            "forced_login_method=\"chatgpt\"",
            "-c",
            "web_search=\"disabled\"",
            "-c",
            "project_doc_max_bytes=0",
            "-c",
            "notify=[]",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = ManagedChild::spawn(&mut command)
        .map_err(|_| "could not start the configured Codex App Server")?;
    let frames = read_frames(&mut child.process)?;
    let input = child
        .process
        .stdin
        .take()
        .ok_or("Codex stdin is unavailable")?;
    let mut client = Client::new(input, frames);
    client.interrupt_after_start = env::var("RUNNER_CODEX_INTERRUPT_SMOKE").as_deref() == Ok("1");
    let execution = client.analyze(&directory, &data, lease, receipt);
    if execution.is_err() && receipt.turn_status.is_none() && !receipt.interrupt_requested {
        client.interrupt(receipt);
    }
    drop(client);
    if child.wait_success(EXIT_TIMEOUT).is_ok() {
        receipt.process_exit_confirmed = true;
    } else {
        if !matches!(child.process.try_wait(), Ok(Some(_))) {
            receipt.process_termination_requested = true;
            let _ = child.process.kill();
        }
        let deadline = Instant::now() + STOP_BUDGET;
        loop {
            if matches!(child.process.try_wait(), Ok(Some(_))) {
                receipt.process_exit_confirmed = true;
                break;
            }
            if Instant::now() >= deadline {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
    if execution.is_ok() && !receipt.process_exit_confirmed {
        return Err("Codex turn ended but process exit was not observed".into());
    }
    execution
}

fn synthetic_input(observations: &Value) -> Result<Value> {
    let expectation = &observations["expectation"];
    let scenario = expectation["scenario"].as_str().unwrap_or_default();
    if !matches!(scenario, "normal" | "violation" | "missing")
        || expectation["refund_id"] != "RF-DEMO-001"
        || expectation["order_id"] != "ORD-DEMO-001"
        || expectation["amount_minor"] != 1999
        || expectation["currency"] != "CNY"
        || expectation["status"] != "settled"
    {
        return Err("local Codex analysis is limited to the fixed synthetic refund fixture".into());
    }
    Ok(json!({
        "fixture": "synthetic-refund",
        "scenario": scenario,
        "api": observation_state(&observations["api"]),
        "web": observation_state(&observations["web"]),
    }))
}

fn observation_state(observation: &Value) -> &'static str {
    if observation["state"] != "observed" {
        return "unavailable";
    }
    let record = &observation["record"];
    if record["refund_id"] != "RF-DEMO-001" || record["order_id"] != "ORD-DEMO-001" {
        return "other_subject";
    }
    let receipt = &record["receipt"];
    if receipt.is_null() {
        "receipt_missing"
    } else if receipt["status"] == "settled"
        && receipt["currency"] == "CNY"
        && receipt["amount_minor"] == 1999
    {
        "receipt_matches"
    } else {
        "receipt_differs"
    }
}

struct Client<W> {
    input: W,
    frames: Receiver<io::Result<Vec<u8>>>,
    pending: VecDeque<Value>,
    interrupt_after_start: bool,
}

impl<W: Write> Client<W> {
    fn new(input: W, frames: Receiver<io::Result<Vec<u8>>>) -> Self {
        Self {
            input,
            frames,
            pending: VecDeque::new(),
            interrupt_after_start: false,
        }
    }

    fn analyze(
        &mut self,
        directory: &Path,
        data: &Value,
        lease: &mut impl FnMut() -> Result<i64>,
        receipt: &mut Receipt,
    ) -> Result<String> {
        let setup = Instant::now() + SETUP_BUDGET;
        let initialized = self.request(1, "initialize", json!({
            "clientInfo": {"name": "ai-based-testing-runner", "version": env!("CARGO_PKG_VERSION")},
            "capabilities": {"experimentalApi": true},
        }), setup, lease, receipt)?;
        let agent = initialized["userAgent"]
            .as_str()
            .ok_or("Codex initialize returned no server version")?;
        let version_suffix = format!("/{CODEX_VERSION}");
        if !agent
            .split_ascii_whitespace()
            .any(|part| part.ends_with(&version_suffix))
        {
            return Err(
                "App Server version does not match the validated local-dev protocol".into(),
            );
        }
        write_message(&mut self.input, &json!({"method": "initialized"}))?;
        receipt.initialized = true;
        receipt.server_version = Some(CODEX_VERSION);

        // Read the auth method only. Account identifiers and credential storage remain outside the evidence.
        let account = self.request(
            2,
            "account/read",
            json!({"refreshToken": false}),
            setup,
            lease,
            receipt,
        )?;
        if account["account"]["type"] != "chatgpt" {
            return Err(
                "local-dev requires an existing ChatGPT login in the local Codex CLI".into(),
            );
        }
        receipt.chatgpt_account_verified = true;

        let config = self.request(
            6,
            "config/read",
            json!({"includeLayers": false, "cwd": directory}),
            setup,
            lease,
            receipt,
        )?;
        require_mcp_disabled(&config)?;
        receipt.mcp_servers_disabled = true;

        let models = self.request(
            7,
            "model/list",
            json!({"includeHidden": false, "limit": 25}),
            setup,
            lease,
            receipt,
        )?;
        let model = default_model(&models)?;
        receipt.model_id = Some(model.id.to_string());
        receipt.service_tier = model.tier.map(str::to_string);

        let thread = self.request(
            3,
            "thread/start",
            json!({
                "cwd": directory,
                "modelProvider": "openai",
                "model": model.id,
                "serviceTier": model.tier,
                "ephemeral": true,
                "approvalPolicy": "never",
                "sandbox": "read-only",
                "environments": [],
                "runtimeWorkspaceRoots": [directory],
                "dynamicTools": [],
                "selectedCapabilityRoots": [],
                "baseInstructions": INSTRUCTION,
                "developerInstructions": INSTRUCTION,
            }),
            setup,
            lease,
            receipt,
        )?;
        receipt.user_instructions_loaded =
            verify_thread(&thread, directory, &initialized["codexHome"])?;
        let confirmed_tier = thread["serviceTier"].as_str();
        if thread["model"].as_str() != Some(model.id)
            || (confirmed_tier != model.tier
                && !(model.tier.is_none() && confirmed_tier == Some("default")))
        {
            return Err(
                "Codex did not confirm the advertised account model and service tier".into(),
            );
        }
        receipt.service_tier = confirmed_tier.map(str::to_string);
        let thread_id =
            valid_protocol_id(&thread["thread"]["id"], "Codex returned no valid thread id")?;
        receipt.thread_id = Some(thread_id.clone());

        lease().map_err(|_| "execution lease is unavailable before the Codex turn")?;
        let turn_deadline = Instant::now() + TURN_BUDGET;
        receipt.turn_request_sent = true;
        let turn = self.request(
            4,
            "turn/start",
            json!({
                "threadId": thread_id,
                "cwd": directory,
                "input": [{"type": "text", "text": data.to_string(), "text_elements": []}],
                "approvalPolicy": "never",
                "effort": model.effort,
                "environments": [],
                    "runtimeWorkspaceRoots": [directory],
                    "sandboxPolicy": {"type": "readOnly", "networkAccess": false},
                "outputSchema": {"type": "object", "properties": {"summary": {"type": "string"}},
                                 "required": ["summary"], "additionalProperties": false},
            }),
            turn_deadline,
            lease,
            receipt,
        )?;
        let turn_id = valid_protocol_id(&turn["turn"]["id"], "Codex returned no valid turn id")?;
        if receipt
            .turn_id
            .as_deref()
            .is_some_and(|started| started != turn_id)
        {
            return Err("Codex turn response disagrees with its start event".into());
        }
        receipt.turn_id = Some(turn_id.clone());
        if self.interrupt_after_start {
            self.wait_for_started(&thread_id, &turn_id, turn_deadline, lease, receipt)?;
            self.interrupt(receipt);
            return Err(if receipt.interrupt_acknowledged
                && receipt.turn_status.as_deref() == Some("interrupted")
            {
                "Codex interruption smoke confirmed"
            } else {
                "Codex interruption smoke could not confirm interrupted status"
            }
            .into());
        }
        self.finish_turn(&thread_id, &turn_id, turn_deadline, lease, receipt)
    }

    fn request(
        &mut self,
        id: u64,
        method: &str,
        params: Value,
        deadline: Instant,
        lease: &mut impl FnMut() -> Result<i64>,
        receipt: &mut Receipt,
    ) -> Result<Value> {
        write_message(
            &mut self.input,
            &json!({"id": id, "method": method, "params": params}),
        )?;
        loop {
            let mut frame = self.receive(deadline, lease, receipt)?;
            if frame["id"].as_u64() == Some(id) {
                return frame
                    .as_object_mut()
                    .and_then(|object| object.remove("result"))
                    .ok_or_else(|| format!("Codex rejected {method}").into());
            }
            if method == "turn/start"
                && frame["method"] == "turn/started"
                && let Some(thread) = receipt.thread_id.as_deref()
                && frame["params"]["threadId"] == thread
                && let Ok(turn) = valid_protocol_id(
                    &frame["params"]["turn"]["id"],
                    "invalid early Codex turn id",
                )
            {
                receipt.turn_id = Some(turn);
                receipt.turn_started_observed = true;
            }
            if matches!(
                frame["method"].as_str(),
                Some("item/completed" | "turn/completed")
            ) {
                if self.pending.len() == MAX_PENDING_EVENTS {
                    return Err("too many early Codex turn events".into());
                }
                self.pending.push_back(frame);
            }
        }
    }

    fn receive(
        &mut self,
        deadline: Instant,
        lease: &mut impl FnMut() -> Result<i64>,
        receipt: &mut Receipt,
    ) -> Result<Value> {
        let bytes = next_frame(&self.frames, deadline, lease)
            .map_err(|_| "Codex frame unavailable within the attempt or time limit")?;
        let frame: Value = serde_json::from_slice(&bytes)
            .map_err(|_| "Codex returned an invalid protocol frame")?;
        if let Some(method) = frame["method"].as_str() {
            if let Some(id) = frame.get("id") {
                receipt.blocked_tool_event = true;
                receipt.rejected_event = Some(RejectedEvent {
                    method: protocol_name(method),
                    item_kind: None,
                });
                let _ = write_message(
                    &mut self.input,
                    &json!({
                        "id": id, "error": {"code": -32601, "message": "No server-initiated requests are allowed"},
                    }),
                );
                return Err("server-initiated Codex request was denied".into());
            }
            let item_event = matches!(method, "item/started" | "item/completed");
            let tool_event = if item_event {
                !permitted_item(&frame["params"]["item"])
            } else {
                (method.starts_with("item/")
                    && !method.starts_with("item/agentMessage/")
                    && !method.starts_with("item/reasoning/"))
                    || method.starts_with("process/")
                    || method.starts_with("command/")
                    || method.starts_with("mcpServer/")
            };
            if tool_event {
                receipt.blocked_tool_event = true;
                receipt.rejected_event = Some(RejectedEvent {
                    method: protocol_name(method),
                    item_kind: frame["params"]["item"]["type"].as_str().map(protocol_name),
                });
                if receipt.thread_id.is_some()
                    && frame["params"]["threadId"].as_str() == receipt.thread_id.as_deref()
                    && receipt.turn_id.is_none()
                    && let Ok(id) =
                        valid_protocol_id(&frame["params"]["turnId"], "invalid early turn id")
                {
                    receipt.turn_id = Some(id);
                }
                return Err("Codex emitted a disallowed tool event".into());
            }
        }
        Ok(frame)
    }

    fn finish_turn(
        &mut self,
        thread: &str,
        turn: &str,
        deadline: Instant,
        lease: &mut impl FnMut() -> Result<i64>,
        receipt: &mut Receipt,
    ) -> Result<String> {
        let mut advisory = None;
        loop {
            let event = match self.pending.pop_front() {
                Some(event) => event,
                None => self.receive(deadline, lease, receipt)?,
            };
            let params = &event["params"];
            if params["threadId"] != thread {
                continue;
            }
            if event["method"] == "turn/started" && params["turn"]["id"] == turn {
                receipt.turn_started_observed = true;
            }
            if event["method"] == "item/completed" && params["turnId"] == turn {
                if let Some(candidate) = final_message(&params["item"])? {
                    advisory = Some(candidate);
                }
            }
            if event["method"] != "turn/completed" || params["turn"]["id"] != turn {
                continue;
            }
            let terminal = &params["turn"];
            let status = terminal["status"]
                .as_str()
                .ok_or("Codex terminal status is missing")?;
            if matches!(status, "completed" | "failed" | "interrupted") {
                receipt.turn_status = Some(status.to_owned());
            }
            if status != "completed" {
                if status == "failed" {
                    receipt.turn_failure = Some(turn_failure(&terminal["error"]));
                }
                return Err("Codex turn did not complete".into());
            }
            if let Some(items) = terminal["items"].as_array() {
                for item in items {
                    if !permitted_item(item) {
                        receipt.blocked_tool_event = true;
                        receipt.rejected_event = Some(RejectedEvent {
                            method: "turn/completed".to_string(),
                            item_kind: item["type"].as_str().map(protocol_name),
                        });
                        return Err("Codex turn contained a disallowed tool item".into());
                    }
                    if let Some(candidate) = final_message(item)? {
                        advisory = Some(candidate);
                    }
                }
            }
            let message = advisory.ok_or("Codex completed without an advisory answer")?;
            let parsed: Advisory = serde_json::from_str(&message)
                .map_err(|_| "Codex advisory output did not match the requested JSON schema")?;
            if parsed.summary.trim().is_empty() || parsed.summary.len() > MAX_SUMMARY_BYTES {
                return Err("Codex advisory summary is empty or too large".into());
            }
            return Ok(parsed.summary);
        }
    }

    fn wait_for_started(
        &mut self,
        thread: &str,
        turn: &str,
        deadline: Instant,
        lease: &mut impl FnMut() -> Result<i64>,
        receipt: &mut Receipt,
    ) -> Result<()> {
        while !receipt.turn_started_observed {
            if let Some(event) = self.pending.iter().find(|event| {
                event["method"] == "turn/completed"
                    && event["params"]["threadId"] == thread
                    && event["params"]["turn"]["id"] == turn
            }) {
                observe_terminal(event, thread, turn, receipt);
                return Err("Codex completed before the interruption could be sent".into());
            }
            let event = self.receive(deadline, lease, receipt)?;
            let params = &event["params"];
            if event["method"] == "turn/started"
                && params["threadId"] == thread
                && params["turn"]["id"] == turn
            {
                receipt.turn_started_observed = true;
            } else if observe_terminal(&event, thread, turn, receipt) {
                return Err("Codex completed before the interruption could be sent".into());
            }
        }
        Ok(())
    }

    fn interrupt(&mut self, receipt: &mut Receipt) {
        let (Some(thread), Some(turn)) = (receipt.thread_id.as_deref(), receipt.turn_id.as_deref())
        else {
            return;
        };
        if write_message(
            &mut self.input,
            &json!({
                "id": 5, "method": "turn/interrupt", "params": {"threadId": thread, "turnId": turn},
            }),
        )
        .is_err()
        {
            return;
        }
        receipt.interrupt_requested = true;
        let thread = thread.to_string();
        let turn = turn.to_string();
        for event in self.pending.drain(..) {
            observe_terminal(&event, &thread, &turn, receipt);
        }
        let deadline = Instant::now() + INTERRUPT_OBSERVATION_BUDGET;
        while let Ok(Ok(frame)) = self
            .frames
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            if Instant::now() >= deadline {
                return;
            }
            let Ok(frame) = serde_json::from_slice::<Value>(&frame) else {
                return;
            };
            if frame["id"] == 5 && frame.get("result").is_some() {
                receipt.interrupt_acknowledged = true;
            } else if frame["id"] == 5 {
                receipt.interrupt_error_code = frame["error"]["code"].as_i64();
            }
            observe_terminal(&frame, &thread, &turn, receipt);
            if (receipt.interrupt_acknowledged || receipt.interrupt_error_code.is_some())
                && receipt.turn_status.is_some()
            {
                return;
            }
        }
    }
}

fn observe_terminal(event: &Value, thread: &str, turn: &str, receipt: &mut Receipt) -> bool {
    let params = &event["params"];
    if event["method"] == "turn/completed"
        && params["threadId"] == thread
        && params["turn"]["id"] == turn
        && let Some(status @ ("completed" | "interrupted" | "failed")) =
            params["turn"]["status"].as_str()
    {
        receipt.turn_status = Some(status.to_string());
        if status == "failed" {
            receipt.turn_failure = Some(turn_failure(&params["turn"]["error"]));
        }
        return true;
    }
    false
}

struct ModelSelection<'a> {
    id: &'a str,
    tier: Option<&'a str>,
    effort: &'a str,
}

fn default_model(catalog: &Value) -> Result<ModelSelection<'_>> {
    let data = catalog["data"]
        .as_array()
        .ok_or("Codex returned no available model catalog")?;
    let mut candidates = data
        .iter()
        .filter(|model| model["isDefault"] == true && model["hidden"] == false);
    let model = candidates
        .next()
        .ok_or("Codex returned no visible account-default model")?;
    if candidates.next().is_some() {
        return Err("Codex returned an ambiguous default model".into());
    }
    let id = model["model"]
        .as_str()
        .or_else(|| model["id"].as_str())
        .filter(|value| {
            !value.is_empty()
                && value.len() <= 96
                && value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        })
        .ok_or("Codex returned an invalid account-default model identifier")?;
    let effort = model["defaultReasoningEffort"]
        .as_str()
        .filter(|value| {
            matches!(
                *value,
                "none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max"
            )
        })
        .ok_or("Codex returned an invalid default reasoning effort")?;
    let tier = model["defaultServiceTier"].as_str();
    if tier.is_some_and(|tier| {
        !model["serviceTiers"].as_array().is_some_and(|allowed| {
            allowed
                .iter()
                .any(|entry| entry["id"].as_str() == Some(tier))
        })
    }) {
        return Err("Codex returned an unverified default service tier".into());
    }
    Ok(ModelSelection { id, tier, effort })
}

fn require_mcp_disabled(config: &Value) -> Result<()> {
    let settings = config["config"]
        .as_object()
        .ok_or("Codex returned no effective configuration")?;
    if let Some(servers) = settings.get("mcp_servers")
        && !servers
            .as_object()
            .is_some_and(|servers| servers.values().all(|server| server["enabled"] == false))
    {
        return Err("Codex reported an enabled or unverified MCP server".into());
    }
    Ok(())
}

fn verify_thread(thread: &Value, directory: &Path, server_home: &Value) -> Result<bool> {
    let current = thread["cwd"]
        .as_str()
        .map(PathBuf::from)
        .ok_or("Codex thread workspace is missing")?;
    if fs::canonicalize(current)? != directory
        || thread["thread"]["ephemeral"] != true
        || !thread["thread"]["path"].is_null()
        || thread["approvalPolicy"] != "never"
        || thread["sandbox"]["type"] != "readOnly"
        || thread["sandbox"]["networkAccess"].as_bool() == Some(true)
        || thread["modelProvider"] != "openai"
    {
        return Err("Codex thread did not confirm isolated local-dev settings".into());
    }
    let sources = thread["instructionSources"]
        .as_array()
        .ok_or("Codex did not report its instruction sources")?;
    if sources.is_empty() {
        return Ok(false);
    }
    // The explicit local-dev mode uses the current account's normal user instructions.
    // Verify provenance from the App Server response without reading the instruction contents.
    let [source] = sources.as_slice() else {
        return Err("Codex reported instructions outside the local-dev user scope".into());
    };
    let home = server_home
        .as_str()
        .ok_or("Codex did not report a user instruction directory")?;
    let source = source
        .as_str()
        .ok_or("Codex returned an unknown instruction source format")?;
    let home =
        fs::canonicalize(home).map_err(|_| "Codex user instruction directory is unavailable")?;
    let source =
        fs::canonicalize(source).map_err(|_| "Codex user instruction source is unavailable")?;
    let user_agents = source
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            name.eq_ignore_ascii_case("AGENTS.md")
                || name.eq_ignore_ascii_case("AGENTS.override.md")
        });
    if source.parent() != Some(home.as_path()) || !user_agents {
        return Err("Codex reported instructions outside the local-dev user scope".into());
    }
    Ok(true)
}

fn permitted_item(item: &Value) -> bool {
    matches!(
        item["type"].as_str(),
        Some("userMessage" | "agentMessage" | "reasoning")
    )
}

fn final_message(item: &Value) -> Result<Option<String>> {
    if item["type"] != "agentMessage"
        || (!item["phase"].is_null() && item["phase"] != "final_answer")
    {
        return Ok(None);
    }
    let message = item["text"].as_str().ok_or("Codex advisory text missing")?;
    if message.len() > MAX_SUMMARY_BYTES * 6 + 128 {
        return Err("Codex advisory message exceeds its frame budget".into());
    }
    Ok(Some(message.to_owned()))
}

fn valid_protocol_id(value: &Value, error: &'static str) -> Result<String> {
    Ok(value
        .as_str()
        .filter(|id| {
            !id.is_empty()
                && id.len() <= 256
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        })
        .ok_or(error)?
        .to_owned())
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    fn scripted(messages: &[Value]) -> Client<Vec<u8>> {
        let (send, recv) = mpsc::channel();
        for value in messages {
            send.send(Ok(serde_json::to_vec(value).unwrap())).unwrap();
        }
        Client::new(Vec::new(), recv)
    }

    fn sent(client: &Client<Vec<u8>>) -> Vec<Value> {
        String::from_utf8_lossy(&client.input)
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn setup(directory: &Path, account: &str) -> Vec<Value> {
        vec![
            json!({"id": 1, "result": {"userAgent": "Codex Desktop/0.146.0", "codexHome": "do-not-record"}}),
            json!({"id": 2, "result": {"account": {"type": account, "email": "do-not-record"}}}),
            json!({"id": 6, "result": {"config": {"mcp_servers":{"node_repl":{"enabled":false}}}}}),
            json!({"id": 7, "result": {"data": [{"model":"gpt-test","isDefault":true,"hidden":false,
                "defaultReasoningEffort":"low","defaultServiceTier":null,"serviceTiers":[]}]}}),
            json!({"id": 3, "result": {
                "thread": {"id": "test-thread", "ephemeral": true, "path": null},
                "model": "gpt-test", "serviceTier": null,
                "modelProvider": "openai", "approvalPolicy": "never", "sandbox": {"type": "readOnly"},
                "cwd": directory, "instructionSources": [],
            }}),
        ]
    }

    #[test]
    fn redacts_raw_records_and_error_text_before_using_codex() {
        let input = synthetic_input(&json!({
            "expectation": {"scenario":"violation", "refund_id":"RF-DEMO-001", "order_id":"ORD-DEMO-001",
                            "amount_minor":1999, "status":"settled", "currency":"CNY"},
            "api": {"state":"unavailable", "reason":"secret-url"},
            "web": {"state":"observed", "record": {"refund_id":"RF-DEMO-001","order_id":"ORD-DEMO-001",
                    "receipt":{"status":"settled","amount_minor":2499,"currency":"CNY"}}},
        })).unwrap();
        assert_eq!(
            input,
            json!({"fixture":"synthetic-refund","scenario":"violation","api":"unavailable","web":"receipt_differs"})
        );
        assert!(synthetic_input(&json!({"expectation":{"scenario":"normal"}})).is_err());
    }

    #[test]
    fn reads_correlated_terminal_turn_and_keeps_review_advisory() {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().canonicalize().unwrap();
        let mut frames = setup(&directory, "chatgpt");
        frames.extend([
            json!({"method":"item/completed","params":{"threadId":"test-thread","turnId":"test-turn",
                "item":{"type":"agentMessage","phase":"final_answer","text":"{\"summary\":\"Observed states differ.\"}"}}}),
            json!({"id":4,"result":{"turn":{"id":"test-turn","status":"inProgress"}}}),
            json!({"method":"turn/completed","params":{"threadId":"test-thread","turn":{"id":"test-turn","status":"completed","items":[]}}}),
        ]);
        let mut client = scripted(&frames);
        let mut receipt = Receipt::default();
        let output = client
            .analyze(
                &directory,
                &json!({"fixture":"synthetic-refund"}),
                &mut || Ok(1),
                &mut receipt,
            )
            .unwrap();
        assert_eq!(output, "Observed states differ.");
        assert!(
            receipt.initialized && receipt.chatgpt_account_verified && receipt.mcp_servers_disabled
        );
        assert_eq!(receipt.turn_id.as_deref(), Some("test-turn"));
        let requests = sent(&client);
        assert_eq!(requests[2]["params"]["refreshToken"], false);
        assert_eq!(requests[3]["method"], "config/read");
        assert_eq!(requests[4]["method"], "model/list");
        assert_eq!(requests[5]["params"]["environments"], json!([]));
        assert_eq!(requests[5]["params"]["dynamicTools"], json!([]));
        assert_eq!(requests[5]["params"]["model"], "gpt-test");
        assert_eq!(requests[6]["params"]["approvalPolicy"], "never");
        assert_eq!(
            requests[6]["params"]["sandboxPolicy"]["networkAccess"],
            false
        );
        assert!(!String::from_utf8_lossy(&client.input).contains("do-not-record"));
    }

    #[test]
    fn fails_before_the_thread_when_mcp_is_enabled_or_unverified() {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().canonicalize().unwrap();
        for server in [json!({"enabled":true}), json!({})] {
            let mut frames = setup(&directory, "chatgpt");
            frames[2]["result"]["config"]["mcp_servers"]["node_repl"] = server;
            let mut client = scripted(&frames);
            let mut receipt = Receipt::default();
            assert!(
                client
                    .analyze(&directory, &json!({}), &mut || Ok(1), &mut receipt)
                    .is_err()
            );
            assert!(!receipt.mcp_servers_disabled && !receipt.turn_request_sent);
            assert_eq!(sent(&client).last().unwrap()["method"], "config/read");
        }
    }

    #[test]
    fn rejects_non_chatgpt_accounts_before_starting_a_turn() {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().canonicalize().unwrap();
        let mut client = scripted(&setup(&directory, "apiKey"));
        let mut receipt = Receipt::default();
        assert!(
            client
                .analyze(&directory, &json!({}), &mut || Ok(1), &mut receipt)
                .is_err()
        );
        assert!(!receipt.turn_request_sent);
        assert_eq!(sent(&client).last().unwrap()["method"], "account/read");
    }

    #[test]
    fn recognizes_only_the_existing_user_level_instruction_source() {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().canonicalize().unwrap();
        let user_directory = directory.join("user-config");
        fs::create_dir(&user_directory).unwrap();
        let allowed = user_directory.join("AGENTS.md");
        let outside = directory.join("AGENTS.md");
        fs::write(&allowed, "user-level fixture").unwrap();
        fs::write(&outside, "workspace-level fixture").unwrap();
        let mut thread = setup(&directory, "chatgpt")[4]["result"].clone();
        thread["instructionSources"] = json!([allowed]);
        assert!(verify_thread(&thread, &directory, &json!(user_directory)).unwrap());
        thread["instructionSources"] = json!([outside]);
        assert!(verify_thread(&thread, &directory, &json!(user_directory)).is_err());
    }

    #[test]
    fn denies_server_request_then_observes_matching_interrupt() {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().canonicalize().unwrap();
        let mut frames = setup(&directory, "chatgpt");
        frames.extend([
            json!({"method":"turn/started","params":{"threadId":"test-thread","turn":{"id":"test-turn"}}}),
            json!({"id":"approval-1","method":"item/commandExecution/requestApproval","params":{}}),
            json!({"id":5,"result":{}}),
            json!({"method":"turn/completed","params":{"threadId":"test-thread","turn":{"id":"test-turn","status":"interrupted"}}}),
        ]);
        let mut client = scripted(&frames);
        let mut receipt = Receipt::default();
        assert!(
            client
                .analyze(&directory, &json!({}), &mut || Ok(1), &mut receipt)
                .is_err()
        );
        client.interrupt(&mut receipt);
        assert!(
            receipt.blocked_tool_event
                && receipt.interrupt_requested
                && receipt.interrupt_acknowledged
        );
        assert_eq!(receipt.turn_status.as_deref(), Some("interrupted"));
        let wire = sent(&client);
        assert!(
            wire.iter()
                .any(|message| message["id"] == "approval-1" && message["error"]["code"] == -32601)
        );
        assert_eq!(wire.last().unwrap()["params"]["turnId"], "test-turn");
    }

    #[test]
    fn interruption_smoke_sends_one_cancel_after_the_turn_is_allocated() {
        let temp = tempfile::tempdir().unwrap();
        let directory = temp.path().canonicalize().unwrap();
        let mut frames = setup(&directory, "chatgpt");
        frames.extend([
            json!({"id":4,"result":{"turn":{"id":"test-turn","status":"inProgress"}}}),
            json!({"method":"turn/started","params":{"threadId":"test-thread","turn":{"id":"test-turn"}}}),
            json!({"id":5,"result":{}}),
            json!({"method":"turn/completed","params":{"threadId":"test-thread","turn":{"id":"test-turn","status":"interrupted"}}}),
        ]);
        let mut client = scripted(&frames);
        client.interrupt_after_start = true;
        let mut receipt = Receipt::default();
        assert!(
            client
                .analyze(&directory, &json!({}), &mut || Ok(1), &mut receipt)
                .is_err()
        );
        assert!(receipt.interrupt_requested && receipt.interrupt_acknowledged);
        assert_eq!(receipt.turn_status.as_deref(), Some("interrupted"));
        assert_eq!(
            sent(&client)
                .iter()
                .filter(|event| event["method"] == "turn/start")
                .count(),
            1
        );
        assert_eq!(
            sent(&client)
                .iter()
                .filter(|event| event["method"] == "turn/interrupt")
                .count(),
            1
        );
    }

    #[test]
    fn fails_closed_when_deadline_is_reached() {
        let (_send, recv) = mpsc::channel();
        let mut client = Client::new(Vec::<u8>::new(), recv);
        let mut receipt = Receipt::default();
        assert!(
            client
                .receive(Instant::now(), &mut || Ok(1), &mut receipt)
                .is_err()
        );
        assert!(client.input.is_empty());
    }

    #[test]
    fn only_stable_turn_failure_codes_are_retained() {
        let failure = turn_failure(&json!({"message":"private response or server address",
            "codexErrorInfo":{"responseStreamConnectionFailed":{"httpStatusCode":403}}}));
        assert_eq!(
            serde_json::to_value(failure).unwrap(),
            json!({"category":"responseStreamConnectionFailed","http_status":403})
        );
        let failure = turn_failure(
            &json!({"message":"private reason","codexErrorInfo":"unknown private value"}),
        );
        assert_eq!(
            serde_json::to_value(failure).unwrap(),
            json!({"category":"unclassified","http_status":null})
        );
    }
}
