use std::{
    collections::BTreeMap,
    env,
    io::{self, Write},
    path::PathBuf,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    Result,
    execution_node_wire::{Endpoint, INSPECTOR_TOKEN, ProcessHandle, RUNNER_TOKEN},
    supervisor::{self, ManagedChild},
};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ProbeRequest {
    challenge: String,
    capabilities: Vec<String>,
}

pub fn validate_once() -> Result<()> {
    let endpoint = Endpoint::from_env("runner", RUNNER_TOKEN)?;
    let round = endpoint.wait_for_assignment()?;
    let deadline = Instant::now() + round.time_left();
    if round.process.is_some() {
        return Err(
            "validation process already bound; wait for it to finish or start a new round".into(),
        );
    }
    let mut child = match ManagedChild::spawn(
        Command::new(env::current_exe()?)
            .arg("enrollment-validation-child")
            .env_remove(RUNNER_TOKEN)
            .env_remove(INSPECTOR_TOKEN)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null()),
    ) {
        Ok(child) => child,
        Err(error) => {
            endpoint.report(
                &round,
                json!({"kind":"failure","reason":"process_unavailable"}),
            )?;
            return Err(error);
        }
    };
    let pid = child.process.id();
    let identity = ProcessHandle::open(pid)?.identity(pid)?;
    endpoint.report(&round, json!({"kind":"bind","process":identity}))?;
    let output = supervisor::read_frames(&mut child.process)?;
    loop {
        if Instant::now() >= deadline {
            return Err("independent Inspector did not attach before deadline".into());
        }
        let status = endpoint
            .assignment()?
            .ok_or("validation round is no longer available")?;
        if !round.same_round(&status) || status.process.as_ref() != Some(&identity) {
            return Err("validation process or round changed".into());
        }
        if status.inspector_attached {
            break;
        }
        thread::sleep(Duration::from_millis(250));
    }
    let mut input = child
        .process
        .stdin
        .take()
        .ok_or("validation child stdin unavailable")?;
    serde_json::to_writer(
        &mut input,
        &ProbeRequest {
            challenge: round.challenge.clone(),
            capabilities: round.capabilities.clone(),
        },
    )?;
    input.flush()?;
    drop(input);
    let data = output.recv_timeout(deadline.saturating_duration_since(Instant::now()))??;
    let checks: BTreeMap<String, bool> = serde_json::from_slice(&data)?;
    endpoint.report(
        &round,
        json!({"kind":"runner_result","process":identity,"checks":checks}),
    )?;
    child.wait_success(deadline.saturating_duration_since(Instant::now()))?;
    println!(
        "Runner reported validation checks for generation {}",
        round.generation
    );
    Ok(())
}

pub fn probe_child() -> Result<()> {
    let request: ProbeRequest = serde_json::from_reader(io::stdin().lock())?;
    if request.challenge.len() != 48 || !request.challenge.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("invalid validation challenge".into());
    }
    let mut checks = BTreeMap::new();
    for capability in request.capabilities {
        let passed = match capability.as_str() {
            "script" => script_probe(&request.challenge).unwrap_or(false),
            "browser" => browser_probe(&request.challenge).unwrap_or(false),
            "codex" => codex_probe().unwrap_or(false),
            _ => return Err("unknown validation capability".into()),
        };
        checks.insert(capability, passed);
    }
    serde_json::to_writer(io::stdout().lock(), &checks)?;
    println!();
    Ok(())
}

fn script_probe(challenge: &str) -> Result<bool> {
    let shell = PathBuf::from(env::var_os("SystemRoot").ok_or("Windows system root unavailable")?)
        .join("System32/WindowsPowerShell/v1.0/powershell.exe");
    let result = Command::new(shell)
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "[Console]::Write($env:SPECUS_VALIDATION_NONCE)",
        ])
        .env("SPECUS_VALIDATION_NONCE", challenge)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()?;
    Ok(result.status.success() && result.stdout == challenge.as_bytes())
}

fn browser_probe(challenge: &str) -> Result<bool> {
    let root = PathBuf::from(
        env::var_os("SPECUS_VALIDATION_SCRIPT_ROOT")
            .ok_or("trusted browser validation script directory is not set")?,
    );
    if !root.is_absolute() || !root.is_dir() {
        return Err("invalid browser validation script directory".into());
    }
    let node = env::var_os("SPECUS_VALIDATION_NODE").unwrap_or_else(|| "node.exe".into());
    let mut child = ManagedChild::spawn(
        Command::new(node)
            .current_dir(root)
            .args(["-e", BROWSER_PROBE, challenge])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null()),
    )?;
    let frames = supervisor::read_frames(&mut child.process)?;
    let result = frames.recv_timeout(Duration::from_secs(15))??;
    child.wait_success(Duration::from_secs(2))?;
    Ok(std::str::from_utf8(&result)?.trim_end() == challenge)
}

const BROWSER_PROBE: &str = r#"
const fs = require('node:fs');
const { chromium } = require('playwright-core');
(async () => {
  const challenge = process.argv[1];
  const executablePath = process.env.SPECUS_VALIDATION_BROWSER;
  const browser = await chromium.launch({
    headless: true, timeout: 10000,
    ...(executablePath ? {executablePath} : (fs.existsSync(chromium.executablePath()) ? {} : {channel: 'chrome'})),
  });
  try {
    const context = await browser.newContext({serviceWorkers:'block'});
    await context.route('**/*', route => route.abort());
    const page = await context.newPage();
    await page.setContent('<div id="result"></div>');
    await page.locator('#result').evaluate((element, value) => element.textContent = value, challenge);
    const rendered = await page.locator('#result').innerText({timeout:2000});
    if (rendered !== challenge) throw new Error('browser proof mismatch');
    console.log(rendered);
  } finally {
    await browser.close();
  }
})().catch(() => { process.exitCode = 1; });
"#;

fn codex_probe() -> Result<bool> {
    Ok(Command::new(env::current_exe()?)
        .arg("codex-probe")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?
        .success())
}
