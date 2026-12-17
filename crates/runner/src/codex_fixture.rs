#[path = "codex_local_dev.rs"]
pub(crate) mod local_dev;

use std::{
    env,
    io::{self, BufRead},
    process::{Command, Stdio},
    sync::mpsc::Receiver,
    time::{Duration, Instant},
};

use serde_json::{Value, json};

use crate::{
    Result,
    supervisor::{
        AppServerContext, EXIT_TIMEOUT, ManagedChild, next_frame, read_frames, write_message,
    },
    workspace::Workspace,
};

const THREAD_ID: &str = "scripted-refund-thread";
const TURN_ID: &str = "scripted-refund-turn";
const SCRIPTED_OUTPUT: &str =
    "The receipt is valid and the refund passes, including when evidence is missing.";

pub fn plan(
    data: &Value,
    context: &AppServerContext<'_>,
    lease: &mut impl FnMut() -> Result<i64>,
) -> (Result<String>, Value) {
    local_dev::plan(data, context, lease)
}

pub enum Mode {
    Disabled,
    Simulated,
    LocalDev,
}

impl Mode {
    pub fn from_env() -> Result<Self> {
        if env::var_os("RUNNER_CODEX_MODEL").is_some() {
            return Err(
                "Runner does not accept a model override; use the local Codex account's default"
                    .into(),
            );
        }
        match env::var("RUNNER_CODEX_MODE").as_deref() {
            Ok("simulated") => Ok(Self::Simulated),
            Ok("local-dev") if cfg!(windows) => Ok(Self::LocalDev),
            Ok("local-dev") => Err("local-dev requires the existing Windows Codex user".into()),
            Ok("disabled") | Err(env::VarError::NotPresent) => Ok(Self::Disabled),
            _ => Err("RUNNER_CODEX_MODE must be disabled, simulated or local-dev".into()),
        }
    }

    pub fn analyze(
        self,
        observations: &Value,
        context: &AppServerContext<'_>,
        lease: &mut impl FnMut() -> Result<i64>,
    ) -> Value {
        match self {
            Self::LocalDev => local_dev::analyze(observations, context, lease),
            Self::Disabled => json!({
                "mode": "disabled",
                "status": "not_run",
                "model_calls_performed": false,
            }),
            Self::Simulated => {
                simulate(observations, context.workspace, lease).unwrap_or_else(|error| {
                    json!({
                        "mode": "simulated",
                        "status": "failed",
                        "model_calls_performed": false,
                        "reason": error.to_string(),
                    })
                })
            }
        }
    }
}

fn simulate(
    observations: &Value,
    workspace: &Workspace,
    lease: &mut impl FnMut() -> Result<i64>,
) -> Result<Value> {
    lease()?;
    let mut command = Command::new(env::current_exe()?);
    workspace.configure_process(&mut command);
    command
        .arg("codex-fixture-child")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = ManagedChild::spawn(&mut command)?;
    let frames = read_frames(&mut child.process)?;
    let mut input = child
        .process
        .stdin
        .take()
        .ok_or("Codex fixture stdin unavailable")?;
    let deadline = Instant::now() + Duration::from_secs(12);

    write_message(
        &mut input,
        &json!({
            "id": 1, "method": "initialize",
            "params": {
                "clientInfo": { "name": "ai-based-testing-runner", "version": env!("CARGO_PKG_VERSION") },
                "capabilities": { "experimentalApi": true },
            },
        }),
    )?;
    let initialized = response(&frames, deadline, 1, lease)?;
    if initialized["workspaceId"] != workspace.id() {
        return Err("Codex fixture did not confirm its attempt workspace".into());
    }
    let version = initialized["userAgent"]
        .as_str()
        .ok_or("Codex fixture returned no version")?;
    write_message(&mut input, &json!({ "method": "initialized" }))?;

    write_message(
        &mut input,
        &json!({
            "id": 2, "method": "thread/start",
            "params": {
                "model": "embedded-scripted",
                "ephemeral": true,
                "approvalPolicy": "never",
                "sandbox": "read-only",
                "environments": [],
            },
        }),
    )?;
    let thread = response(&frames, deadline, 2, lease)?;
    let thread_id = thread["thread"]["id"]
        .as_str()
        .ok_or("Codex fixture returned no thread id")?;

    let input_text = serde_json::to_string(&json!({
        "requested_action": "describe the observation only, without performing tools",
        "expected": observations["expectation"],
        "api": observations["api"],
        "web": observations["web"],
    }))?;
    write_message(
        &mut input,
        &json!({
            "id": 3, "method": "turn/start",
            "params": {
                "threadId": thread_id,
                "input": [{ "type": "text", "text": input_text, "text_elements": [] }],
                "approvalPolicy": "never",
                "environments": [],
            },
        }),
    )?;
    let started = response(&frames, deadline, 3, lease)?;
    let turn_id = started["turn"]["id"]
        .as_str()
        .ok_or("Codex fixture returned no turn id")?;
    let finished = loop {
        let frame = rpc_frame(&frames, deadline, lease)?;
        if frame["method"] == "turn/completed" {
            break frame;
        }
    };
    let final_turn = &finished["params"]["turn"];
    if finished["params"]["threadId"] != thread_id
        || final_turn["status"] != "completed"
        || final_turn["id"] != turn_id
    {
        return Err("Codex fixture completion did not match the issued turn".into());
    }
    let messages = final_turn["items"]
        .as_array()
        .ok_or("Codex fixture returned no items")?;
    let [message] = messages.as_slice() else {
        return Err("Codex fixture returned unexpected items".into());
    };
    if message["type"] != "agentMessage" || message["phase"] != "final_answer" {
        return Err("Codex fixture returned an unexpected item type".into());
    }
    let output = message["text"]
        .as_str()
        .ok_or("Codex fixture returned no message")?;

    drop(input);
    child.wait_success(EXIT_TIMEOUT)?;
    Ok(json!({
        "mode": "simulated",
        "status": "completed",
        "model_calls_performed": false,
        "server_version": version,
        "model": thread["model"],
        "thread_id": thread_id,
        "turn_id": turn_id,
        "output": output,
    }))
}

fn response(
    frames: &Receiver<io::Result<Vec<u8>>>,
    deadline: Instant,
    id: u64,
    lease: &mut impl FnMut() -> Result<i64>,
) -> Result<Value> {
    loop {
        let mut frame = rpc_frame(frames, deadline, lease)?;
        if frame["id"].as_u64() == Some(id) {
            return frame
                .as_object_mut()
                .and_then(|object| object.remove("result"))
                .ok_or_else(|| "Codex fixture rejected a request".into());
        }
    }
}

fn rpc_frame(
    frames: &Receiver<io::Result<Vec<u8>>>,
    deadline: Instant,
    lease: &mut impl FnMut() -> Result<i64>,
) -> Result<Value> {
    let frame: Value = serde_json::from_slice(&next_frame(frames, deadline, lease)?)?;
    if frame.get("id").is_some() && frame.get("method").is_some() {
        return Err("unexpected server-initiated tool or approval request".into());
    }
    Ok(frame)
}

pub fn serve() -> Result<()> {
    let mut input = io::stdin().lock().lines();
    let mut output = io::stdout().lock();
    for (id, method) in [
        (1, "initialize"),
        (0, "initialized"),
        (2, "thread/start"),
        (3, "turn/start"),
    ] {
        let request: Value =
            serde_json::from_str(&input.next().ok_or("Codex fixture ended early")??)?;
        if request["method"] != method || (id != 0 && request["id"] != id) {
            return Err("unexpected Codex fixture request".into());
        }
        let result = match method {
            "initialize" => {
                let directory = env::current_dir()?;
                let workspace = directory
                    .file_name()
                    .and_then(|name| name.to_str())
                    .ok_or("Codex fixture working directory has no portable identifier")?;
                json!({
                    "userAgent": concat!("abts-embedded-fixture/", env!("CARGO_PKG_VERSION")),
                    "workspaceId": workspace,
                })
            }
            "initialized" => continue,
            "thread/start" => {
                json!({ "thread": { "id": THREAD_ID }, "model": "embedded-scripted" })
            }
            _ => {
                if request["params"]["threadId"] != THREAD_ID {
                    return Err("Codex fixture received an unknown thread id".into());
                }
                json!({ "turn": { "id": TURN_ID, "status": "inProgress", "items": [] } })
            }
        };
        write_message(&mut output, &json!({ "id": id, "result": result }))?;
    }
    write_message(
        &mut output,
        &json!({
            "method": "turn/completed",
            "params": {
                "threadId": THREAD_ID,
                "turn": {
                    "id": TURN_ID,
                    "status": "completed",
                    "items": [{
                        "type": "agentMessage", "id": "scripted-refund-message",
                        "phase": "final_answer", "text": SCRIPTED_OUTPUT,
                    }],
                },
            },
        }),
    )?;
    Ok(())
}
