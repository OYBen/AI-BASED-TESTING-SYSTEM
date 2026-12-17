#[cfg(windows)]
#[path = "windows_job.rs"]
mod windows_job;

use std::{
    env,
    io::{self, BufRead, BufReader, Read, Write},
    path::Path,
    process::{Child, ChildStdout, Command, Stdio},
    sync::mpsc::{self, Receiver},
    thread,
    time::{Duration, Instant},
};

use serde_json::{Value, json};

use crate::{Result, coordinator::Claim, workspace::Workspace};

#[cfg(windows)]
use crate::inspector_protocol::{AppServerAttempt, Attempt, Control};

#[cfg(windows)]
use std::{
    cell::{Cell, RefCell},
    process::ChildStdin,
};

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
pub const EXIT_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_FRAME_BYTES: u64 = 1024 * 1024;

pub struct AppServerContext<'a> {
    pub workspace: &'a Workspace,
    pub claim: &'a Claim,
    pub runner_id: &'a str,
    pub knowledge: &'a [Value],
}

#[cfg(windows)]
pub fn start_inspector_replay() -> Result<()> {
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

    if env::var_os("COORDINATOR_INSPECTOR_TOKEN").is_none() {
        return Ok(());
    }
    let mut inspector = env::current_exe()?;
    inspector.set_file_name("runner-inspector.exe");
    thread::Builder::new()
        .name("inspector-replay".into())
        .spawn(move || {
            loop {
                let _ = Command::new(&inspector)
                .arg("retry-gaps")
                    .creation_flags(CREATE_NO_WINDOW)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
                thread::sleep(Duration::from_secs(5));
            }
        })?;
    Ok(())
}

#[cfg(windows)]
pub struct ManagedAppServer {
    child: Child,
    control: Option<RefCell<ChildStdin>>,
    expires_at: Cell<i64>,
}

#[cfg(windows)]
impl ManagedAppServer {
    pub fn start(
        context: &AppServerContext<'_>,
        executable: std::ffi::OsString,
        expires_at: i64,
    ) -> Result<(Self, Receiver<io::Result<Vec<u8>>>)> {
        let mut inspector = env::current_exe()?;
        inspector.set_file_name("runner-inspector.exe");
        let mut command = Command::new(inspector);
        context.workspace.configure_process(&mut command);
        command
            .arg("supervise")
            .envs(
                [
                    "COORDINATOR_URL",
                    "COORDINATOR_ADDR",
                    "COORDINATOR_INSPECTOR_TOKEN",
                    "RUNNER_INSPECTOR_ID",
                ]
                .into_iter()
                .filter_map(|name| env::var_os(name).map(|value| (name, value))),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = command.spawn()?;
        let control = child
            .stdin
            .take()
            .ok_or("Inspector control pipe unavailable")?;
        let mut supervised = Self {
            child,
            control: Some(RefCell::new(control)),
            expires_at: Cell::new(expires_at),
        };
        let frames = read_frames(&mut supervised.child)?;
        let claim = context.claim;
        supervised.send(&Control::StartAppServer {
            attempt: AppServerAttempt {
                attempt_id: claim.attempt_id,
                generation: claim.generation,
                runner_id: context.runner_id.into(),
                role_id: claim.role_id.clone(),
                workspace_id: context.workspace.id().into(),
                lease_expires_at: expires_at,
                executable: executable.into(),
                outbox: context.workspace.inspector_outbox()?,
            },
        })?;
        let ready: Value = serde_json::from_slice(&frames.recv_timeout(Duration::from_secs(8))??)?;
        if ready["type"] != "managed_ready"
            || ready["attempt_id"] != claim.attempt_id
            || ready["generation"] != claim.generation
            || ready["workspace_id"] != context.workspace.id()
        {
            return Err("independent Inspector did not admit this App Server attempt".into());
        }
        Ok((supervised, frames))
    }

    fn send(&self, frame: &Control) -> Result<()> {
        let control = self
            .control
            .as_ref()
            .ok_or("Inspector control pipe closed")?;
        write_control(&mut *control.borrow_mut(), frame)
    }

    pub fn input(&self) -> impl Write + '_ {
        RelayedInput {
            inspector: self,
            pending: Vec::new(),
        }
    }

    pub fn renew(&self, expires_at: i64) -> Result<i64> {
        if expires_at > self.expires_at.get() {
            self.send(&Control::Renew {
                lease_expires_at: expires_at,
            })?;
            self.expires_at.set(expires_at);
        }
        Ok(expires_at)
    }

    pub fn wait_for_job_exit(&mut self) -> Result<()> {
        self.send(&Control::CloseAppServerInput)?;
        if !wait_for_exit(&mut self.child, EXIT_TIMEOUT)?.success() {
            return Err("independent Inspector reported unsuccessful App Server exit".into());
        }
        Ok(())
    }

    pub fn request_stop(&mut self) {
        // EOF is the local stop request. Only Inspector can confirm the Job discharged.
        self.control = None;
    }
}

#[cfg(windows)]
impl Drop for ManagedAppServer {
    fn drop(&mut self) {
        self.request_stop();
    }
}

#[cfg(windows)]
struct RelayedInput<'a> {
    inspector: &'a ManagedAppServer,
    pending: Vec<u8>,
}

#[cfg(windows)]
impl Write for RelayedInput<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.pending.len().saturating_add(bytes.len()) as u64 > MAX_FRAME_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "App Server request exceeded 1 MiB",
            ));
        }
        self.pending.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let frame = serde_json::from_slice(&self.pending)?;
        self.pending.clear();
        self.inspector
            .send(&Control::AppServerInput { frame })
            .map_err(|error| io::Error::other(error.to_string()))
    }
}

pub fn codex_probe() -> Result<()> {
    let executable = env::var_os("CODEX_BIN").unwrap_or_else(|| "codex".into());
    let mut child = ManagedChild::spawn(
        Command::new(executable)
            .args(["app-server", "--listen", "stdio://"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null()),
    )?;

    let frames = read_frames(&mut child.process)?;
    let mut input = child
        .process
        .stdin
        .take()
        .ok_or("Codex stdin pipe unavailable")?;
    let request = json!({
        "id": 1,
        "method": "initialize",
        "params": {
            "clientInfo": {
                "name": "ai-based-testing-runner",
                "version": env!("CARGO_PKG_VERSION"),
            },
            "capabilities": { "experimentalApi": false },
        },
    });
    write_message(&mut input, &request)?;
    let deadline = Instant::now() + HANDSHAKE_TIMEOUT;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let frame = frames
            .recv_timeout(remaining)
            .map_err(|error| match error {
                mpsc::RecvTimeoutError::Timeout => "Codex initialize timed out",
                mpsc::RecvTimeoutError::Disconnected => {
                    "Codex closed stdout before replying to initialize"
                }
            })??;
        let message: Value = serde_json::from_slice(&frame)?;
        if message.get("id").and_then(Value::as_u64) != Some(1) {
            continue;
        }
        if message.get("result").is_none() || message.get("error").is_some() {
            return Err("Codex rejected initialize".into());
        }
        break;
    }
    write_message(&mut input, &json!({ "method": "initialized" }))?;
    drop(input);
    child.wait_success(EXIT_TIMEOUT)?;
    println!("Codex App Server stdio initialize succeeded (probe only)");
    Ok(())
}

pub fn write_message(input: &mut impl Write, message: &Value) -> Result<()> {
    serde_json::to_writer(&mut *input, message)?;
    input.write_all(b"\n")?;
    input.flush()?;
    Ok(())
}

pub fn read_frames(child: &mut Child) -> Result<Receiver<io::Result<Vec<u8>>>> {
    let stdout = child.stdout.take().ok_or("child stdout pipe unavailable")?;
    let (sender, receiver) = mpsc::sync_channel(8);
    thread::spawn(move || {
        let mut stdout = BufReader::<ChildStdout>::new(stdout);
        loop {
            let mut frame = Vec::new();
            match (&mut stdout)
                .take(MAX_FRAME_BYTES + 1)
                .read_until(b'\n', &mut frame)
            {
                Ok(0) => break,
                Ok(bytes) if bytes as u64 > MAX_FRAME_BYTES => {
                    let _ = sender.send(Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "child frame exceeds 1 MiB",
                    )));
                    break;
                }
                Ok(_) => {
                    if sender.send(Ok(frame)).is_err() {
                        break;
                    }
                }
                Err(error) => {
                    let _ = sender.send(Err(error));
                    break;
                }
            }
        }
    });
    Ok(receiver)
}

pub struct ManagedChild {
    pub process: Child,
    #[cfg(windows)]
    job: windows_job::Job,
}

impl ManagedChild {
    pub fn spawn(command: &mut Command) -> Result<Self> {
        #[allow(unused_mut)]
        let mut process = command.spawn()?;
        #[cfg(windows)]
        let job = match windows_job::Job::attach(&process) {
            Ok(job) => job,
            Err(error) => {
                let _ = process.kill();
                let _ = process.wait();
                return Err(
                    format!("could not attach child to a Windows Job Object: {error}").into(),
                );
            }
        };
        Ok(Self {
            process,
            #[cfg(windows)]
            job,
        })
    }

    pub fn wait_success(&mut self, timeout: Duration) -> Result<()> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = self.process.try_wait()? {
                return if status.success() {
                    Ok(())
                } else {
                    Err(format!("child exited with {status}").into())
                };
            }
            if Instant::now() >= deadline {
                return Err("child did not exit after its stdin closed".into());
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
}

pub fn next_frame(
    frames: &Receiver<io::Result<Vec<u8>>>,
    deadline: Instant,
    lease: &mut impl FnMut() -> Result<i64>,
) -> Result<Vec<u8>> {
    loop {
        lease()?;
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("managed observer timed out before returning a frame".into());
        }
        match frames.recv_timeout(remaining.min(Duration::from_millis(250))) {
            Ok(frame) => return Ok(frame?),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err("managed observer closed stdout before returning a frame".into());
            }
        }
    }
}

pub fn run_web_observer(
    script: &Path,
    script_digest: &str,
    origin: &str,
    scenario: &str,
    workspace: &Workspace,
    claim: &Claim,
    runner_id: &str,
    lease: &mut impl FnMut() -> Result<i64>,
) -> Result<Vec<u8>> {
    #[cfg(windows)]
    {
        let mut executable = env::current_exe()?;
        executable.set_file_name("runner-inspector.exe");
        let mut command = Command::new(executable);
        workspace.configure_process(&mut command);
        command
            .arg("supervise")
            .envs(
                [
                    "COORDINATOR_URL",
                    "COORDINATOR_ADDR",
                    "COORDINATOR_INSPECTOR_TOKEN",
                    "SPECUS_ENROLLED_WORKER", "RUNNER_INSPECTOR_ID",
                ]
                .into_iter()
                .filter_map(|key| env::var_os(key).map(|value| (key, value))),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = command.spawn()?;
        let mut control = child
            .stdin
            .take()
            .ok_or("Inspector control pipe unavailable")?;
        let result = (|| {
            let frames = read_frames(&mut child)?;
            let mut previous = lease()?;
            write_control(
                &mut control,
                &Control::Start {
                    attempt: Attempt {
                        attempt_id: claim.attempt_id,
                        generation: claim.generation,
                        runner_id: runner_id.into(),
                        role_id: claim.role_id.clone(),
                        workspace_id: workspace.id().into(),
                        lease_expires_at: previous,
                        observer: script.into(),
                        observer_digest: script_digest.into(),
                        origin: origin.into(),
                        scenario: scenario.into(),
                        outbox: workspace.inspector_outbox()?,
                    },
                },
            )?;
            let mut relay_lease = || {
                let granted = lease()?;
                if granted > previous {
                    write_control(
                        &mut control,
                        &Control::Renew {
                            lease_expires_at: granted,
                        },
                    )?;
                    previous = granted;
                }
                Ok(granted)
            };
            observer_frame(&frames, workspace, &mut relay_lease)
        })();
        if result.is_err() {
            // The independent process owns its job. EOF requests local stop even if
            // the Runner cannot reach the coordinator or no remote command exists.
            drop(control);
            return result;
        }
        let status = wait_for_exit(&mut child, EXIT_TIMEOUT)?;
        drop(control);
        if !status.success() {
            return Err("independent Inspector stopped the browser observer".into());
        }
        result
    }
    #[cfg(not(windows))]
    {
        let _ = (claim, runner_id);
        lease()?;
        let mut command = Command::new("node");
        workspace.configure_process(&mut command);
        crate::browser::configure(
            &mut command,
            script,
            script_digest,
            origin,
            scenario,
            workspace.id(),
        );
        let mut child = ManagedChild::spawn(&mut command)?;
        let frames = read_frames(&mut child.process)?;
        child
            .process
            .stdin
            .take()
            .ok_or("observer stdin pipe unavailable")?
            .write_all(b"start\n")?;
        let frame = observer_frame(&frames, workspace, lease)?;
        child.wait_success(EXIT_TIMEOUT)?;
        Ok(frame)
    }
}

#[cfg(windows)]
fn write_control(input: &mut impl Write, message: &Control) -> Result<()> {
    serde_json::to_writer(&mut *input, message)?;
    input.write_all(b"\n")?;
    input.flush()?;
    Ok(())
}

#[cfg(windows)]
fn wait_for_exit(child: &mut Child, timeout: Duration) -> Result<std::process::ExitStatus> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if Instant::now() >= deadline {
            return Err("independent Inspector did not confirm browser exit in time".into());
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn observer_frame(
    frames: &Receiver<io::Result<Vec<u8>>>,
    workspace: &Workspace,
    lease: &mut impl FnMut() -> Result<i64>,
) -> Result<Vec<u8>> {
    let deadline = Instant::now() + Duration::from_secs(45);
    let started: Value = serde_json::from_slice(&next_frame(frames, deadline, lease)?)?;
    if started["event"] != "workspace_ready" || started["workspace_id"] != workspace.id() {
        return Err("browser observer did not confirm its attempt workspace".into());
    }
    next_frame(frames, deadline, lease)
}

impl Drop for ManagedChild {
    fn drop(&mut self) {
        #[cfg(windows)]
        let _ = self.job.terminate();
        if !matches!(self.process.try_wait(), Ok(Some(_))) {
            let _ = self.process.kill();
        }
        let _ = self.process.wait();
    }
}

#[cfg(windows)]
pub fn job_probe() -> Result<()> {
    let mut child = ManagedChild::spawn(
        Command::new(env::current_exe()?)
            .arg("job-probe-child")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null()),
    )?;
    let frames = read_frames(&mut child.process)?;
    // Keep the controlled child from spawning its descendant until the job is attached.
    child
        .process
        .stdin
        .take()
        .ok_or("job probe stdin unavailable")?
        .write_all(b"start\n")?;
    let ready = frames.recv_timeout(EXIT_TIMEOUT)??;
    if ready != b"ready\n" && ready != b"ready\r\n" {
        return Err("job probe did not spawn a descendant".into());
    }
    if child.job.active_processes()? != 2 {
        return Err("job object did not contain the expected process tree".into());
    }
    child.job.terminate()?;
    let deadline = Instant::now() + EXIT_TIMEOUT;
    while child.job.active_processes()? != 0 {
        if Instant::now() >= deadline {
            return Err("process tree still active after job termination".into());
        }
        thread::sleep(Duration::from_millis(20));
    }
    println!("Windows Job Object process-tree stop succeeded (probe only)");
    Ok(())
}

#[cfg(windows)]
pub fn job_probe_child() -> Result<()> {
    let mut input = String::new();
    io::stdin().lock().read_line(&mut input)?;
    if input.trim_end() != "start" {
        return Err("job probe child expected a start signal".into());
    }
    let mut leaf = Command::new(env::current_exe()?)
        .arg("job-probe-leaf")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    println!("ready");
    io::stdout().flush()?;
    leaf.wait()?;
    Ok(())
}

#[cfg(windows)]
pub fn job_probe_leaf() -> Result<()> {
    thread::sleep(Duration::from_secs(15));
    Ok(())
}
