#[path = "app_server_progress.rs"]
mod app_server_progress;

use std::{
    env, fs,
    io::{self, Write},
    process::{Command, Stdio},
    sync::{
        Arc, OnceLock,
        mpsc::{self, Receiver, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};

use reqwest::StatusCode;
use serde_json::{Value, json};

use self::app_server_progress::{ProgressObservation, ProgressTracker};
use super::{
    Coordinator, Event, MAX_FRAME, ObservedJob, POLL, Result, StopRecord, deliver_outbox,
    deliver_pending, inspector_id, lease_deadline, lock_delivery, observer_pipe, persist_stop,
    protocol::{AppServerAttempt, Control},
    read_line, relay_pipe, unix_seconds, valid_id, watch_commands,
};

pub(super) fn run_child() -> Result<()> {
    let executable = env::args_os()
        .nth(2)
        .ok_or("missing controlled App Server executable")?;
    let signal = read_line(&mut io::stdin().lock())?;
    if signal.as_deref() != Some(b"start\n") {
        return Err("App Server launch gate was not opened".into());
    }
    // The Inspector waits for this frame before allowing RPC input. The gated
    // read therefore cannot consume any bytes intended for the App Server.
    {
        let mut stdout = io::stdout().lock();
        stdout.write_all(SHIM_READY)?;
        stdout.write_all(b"\n")?;
        stdout.flush()?;
    }
    let status = app_server_command(&executable)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::null())
        .status()?;
    if !status.success() {
        return Err("controlled App Server process exited unsuccessfully".into());
    }
    Ok(())
}

fn validate(attempt: &AppServerAttempt) -> Result<()> {
    let workspace = env::current_dir()?.canonicalize()?;
    let expected = workspace
        .parent()
        .ok_or("missing Runner state directory")?
        .join("inspector-outbox");
    if attempt.attempt_id <= 0
        || attempt.generation <= 0
        || attempt.runner_id.is_empty()
        || attempt.runner_id.len() > 128
        || !matches!(
            attempt.role_id.as_str(),
            "test-leader" | "test-worker" | "test-repeator"
        )
        || !valid_id(&attempt.workspace_id)
        || workspace.file_name().and_then(|name| name.to_str())
            != Some(attempt.workspace_id.as_str())
        || attempt.outbox != expected
        || attempt.executable.as_os_str().is_empty()
    {
        return Err("invalid App Server attempt binding".into());
    }
    fs::create_dir_all(&expected)?;
    if expected.canonicalize()? != expected {
        return Err("App Server outbox does not resolve to its controlled state directory".into());
    }
    Ok(())
}

pub(super) fn supervise(
    attempt: AppServerAttempt,
    events: SyncSender<Event>,
    incoming: Receiver<Event>,
) -> Result<()> {
    validate(&attempt)?;
    let mut expiry = attempt.lease_expires_at;
    let mut deadline = lease_deadline(expiry)?;
    let coordinator = Coordinator::from_env()?
        .ok_or("App Server requires an independent Inspector credential")?;
    let mut record = StopRecord {
        inspector_id: inspector_id(&attempt.runner_id)?,
        runner_id: attempt.runner_id,
        attempt_id: attempt.attempt_id,
        generation: attempt.generation,
        role_id: attempt.role_id,
        workspace_id: attempt.workspace_id,
        observed_at: 0,
        exit_observed: false,
        observation: String::new(),
        command_id: None,
        sequence: None,
    };
    coordinator.register(&record)?;
    coordinator.bind_app_server(&record)?;
    if Instant::now() >= deadline {
        return Err("App Server lease expired before Inspector admission".into());
    }
    let watcher = watch_commands(coordinator.clone(), &record, events.clone());
    let mut command = Command::new(env::current_exe()?);
    command
        .arg("app-server-child")
        .arg(attempt.executable)
        .env_remove("COORDINATOR_INSPECTOR_TOKEN")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut process = ObservedJob::spawn(&mut command)?;
    let stdin = process
        .child
        .stdin
        .take()
        .ok_or("App Server input unavailable")?;
    let stdout = process
        .child
        .stdout
        .take()
        .ok_or("App Server output unavailable")?;
    observer_pipe(stdout, events.clone());
    let mut input = Some(app_server_pipe(stdin, events.clone()));
    let gate = input.as_ref().ok_or("App Server launch gate unavailable")?;
    gate.try_send(b"start\n".to_vec())?;
    let output = relay_pipe(events);
    let observation_gap = Arc::new(OnceLock::new());
    let (report_writer, report_completion) = observation_worker(
        coordinator.clone(),
        record.clone(),
        attempt.outbox.clone(),
        Arc::clone(&observation_gap),
    );
    let mut observation = Some(report_writer);
    let mut tracker = ProgressTracker::default();
    let mut ready = false;
    let mut pending_output = 0;
    let mut observer_closed = false;
    let mut child_exit = None;
    let mut natural_success = false;
    let failure = loop {
        let now = Instant::now();
        if now >= deadline {
            break "local_lease_expired";
        }
        if let Some(writer) = &observation {
            let reports = tracker.tick(now, unix_seconds()?);
            if reports
                .into_iter()
                .any(|report| writer.try_send(report).is_err())
            {
                note_observation_gap(&observation_gap, "report_queue_unavailable");
                observation = None;
            }
        }
        if child_exit.is_none() {
            child_exit = process.child.try_wait()?.map(|status| (status, now));
        }
        if let Some((status, since)) = child_exit {
            if observer_closed && pending_output == 0 && process.job.active_processes()? == 0 {
                natural_success = ready && status.success();
                break "app_server_terminal_exit";
            }
            if since.elapsed() >= Duration::from_secs(3) {
                break "app_server_exit_left_unconfirmed_descendants";
            }
        }
        let mut reports = Vec::new();
        match incoming.recv_timeout(POLL) {
            Ok(Event::Control(Control::Renew { lease_expires_at })) => {
                if lease_expires_at > expiry {
                    expiry = lease_expires_at;
                    deadline = lease_deadline(expiry)?;
                }
            }
            Ok(Event::Control(Control::AppServerInput { frame })) if ready => {
                let Some(writer) = &input else {
                    break "app_server_input_closed";
                };
                let mut line = serde_json::to_vec(&frame)?;
                line.push(b'\n');
                reports = tracker.observe_input(&frame, Instant::now(), unix_seconds()?);
                if line.len() as u64 > MAX_FRAME || writer.try_send(line).is_err() {
                    break "app_server_input_relay_blocked";
                }
            }
            Ok(Event::Control(Control::CloseAppServerInput)) if ready => {
                input = None;
            }
            Ok(Event::Control(_)) => break "invalid_app_server_control",
            Ok(Event::RunnerClosed) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                break "runner_control_pipe_closed";
            }
            Ok(Event::StopCommand) => break "coordinator_stop_command",
            Ok(Event::ObserverOutput(frame)) if !ready => {
                if frame.strip_suffix(b"\n") != Some(SHIM_READY) {
                    break "invalid_app_server_gate_confirmation";
                }
                let mut admission = serde_json::to_vec(&json!({
                    "type":"managed_ready", "attempt_id": record.attempt_id,
                    "generation": record.generation, "workspace_id": record.workspace_id,
                }))?;
                admission.push(b'\n');
                if output.try_send(admission).is_err() {
                    break "runner_app_server_relay_blocked";
                }
                pending_output += 1;
                ready = true;
            }
            Ok(Event::ObserverOutput(frame)) => {
                let Ok(message) = serde_json::from_slice::<Value>(&frame) else {
                    break "invalid_app_server_output";
                };
                reports = tracker.observe_output(&message, Instant::now(), unix_seconds()?);
                if output.try_send(frame).is_err() {
                    break "runner_app_server_relay_blocked";
                }
                pending_output += 1;
            }
            Ok(Event::ObserverRelayed) => pending_output -= 1,
            Ok(Event::ObserverClosed) => observer_closed = true,
            Ok(Event::ObserverInvalid) => break "invalid_app_server_output",
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        if let Some(writer) = &observation
            && reports
                .into_iter()
                .any(|report| writer.try_send(report).is_err())
        {
            note_observation_gap(&observation_gap, "report_queue_unavailable");
            observation = None;
        }
    };
    drop(input);
    drop(watcher);
    record.exit_observed = process.stop().unwrap_or_default();
    record.observed_at = unix_seconds()?;
    record.observation = format!(
        "{failure}; Windows Job Object active processes {}",
        if record.exit_observed {
            "0"
        } else {
            "unconfirmed"
        }
    );
    // Even a clean exit can race with revocation. Keep the independently
    // observed result until we can link it to a command or the task submits.
    persist_stop(&attempt.outbox, &record)?;
    drop(observation);
    if natural_success && record.exit_observed {
        // Let the terminal turn milestone reach the coordinator before the
        // Runner submits. Job exit has already been independently confirmed.
        if report_completion
            .recv_timeout(Duration::from_secs(2))
            .is_err()
        {
            note_observation_gap(&observation_gap, "terminal_report_drain_unavailable");
        }
    }
    let persisted_gap = observation_gap.get().map_or(Ok(()), |gap| {
        persist_observation_gap(&attempt.outbox, &record, gap)
    });
    let _ = deliver_outbox(&coordinator, &attempt.outbox, Some(&record.inspector_id));
    persisted_gap?;
    if natural_success && record.exit_observed {
        Ok(())
    } else {
        Err("App Server did not complete under the independent Inspector".into())
    }
}

fn app_server_pipe(
    mut input: impl Write + Send + 'static,
    events: SyncSender<Event>,
) -> SyncSender<Vec<u8>> {
    let (tx, rx) = mpsc::sync_channel::<Vec<u8>>(4);
    thread::spawn(move || {
        for frame in rx {
            if input.write_all(&frame).and_then(|_| input.flush()).is_err() {
                let _ = events.send(Event::ObserverInvalid);
                return;
            }
        }
    });
    tx
}

fn observation_worker(
    coordinator: Coordinator,
    record: StopRecord,
    outbox: std::path::PathBuf,
    observation_gap: Arc<OnceLock<ObservationGap>>,
) -> (SyncSender<ProgressObservation>, Receiver<()>) {
    let (tx, rx) = mpsc::sync_channel::<ProgressObservation>(16);
    let (completion_tx, completion_rx) = mpsc::channel();
    thread::spawn(move || {
        for observation in rx {
            let delivery = (|| -> Result<()> {
                // Receipt replay and progress reports share one sequence space.
                let _lock = lock_delivery(&outbox)?;
                deliver_pending(&coordinator, &outbox, Some(&record.inspector_id))?;
                let sequence = coordinator.register(&record)?.next_sequence;
                coordinator.report_app_server(&record, sequence, &observation)
            })();
            if delivery.is_err() {
                note_observation_gap(
                    &observation_gap,
                    "coordinator_observation_delivery_unavailable",
                );
                if let Some(gap) = observation_gap.get() {
                    let _ = persist_observation_gap(&outbox, &record, gap);
                }
                break;
            }
        }
        let _ = completion_tx.send(());
    });
    (tx, completion_rx)
}

struct ObservationGap {
    observed_at: i64,
    cause: &'static str,
}

fn note_observation_gap(first: &OnceLock<ObservationGap>, cause: &'static str) {
    if let Ok(observed_at) = unix_seconds() {
        let _ = first.set(ObservationGap { observed_at, cause });
    }
}

fn persist_observation_gap(
    outbox: &std::path::Path,
    record: &StopRecord,
    gap: &ObservationGap,
) -> Result<()> {
    if outbox.canonicalize()? != outbox {
        return Err("observation gap outbox is outside its controlled state directory".into());
    }
    // v55 files use the same name and payload, and are eligible for replay.
    let target = outbox.join(format!("observation-gap-{}.jsonl", record.workspace_id));
    let mut file = tempfile::NamedTempFile::new_in(outbox)?;
    serde_json::to_writer(
        file.as_file_mut(),
        &json!({
            "kind": "observation_insufficient", "workload": "app_server",
            "inspector_id": record.inspector_id, "runner_id": record.runner_id,
            "attempt_id": record.attempt_id, "generation": record.generation,
            "role_id": record.role_id, "workspace_id": record.workspace_id,
            "observed_at": gap.observed_at, "cause": gap.cause,
        }),
    )?;
    file.write_all(b"\n")?;
    file.as_file().sync_all()?;
    match file.persist_noclobber(target) {
        Ok(_) => Ok(()),
        Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error.error.into()),
    }
}

impl Coordinator {
    fn bind_app_server(&self, record: &StopRecord) -> Result<()> {
        let status = self.client.post(self.url(&["v1", "inspector", "attempts", &record.attempt_id.to_string(), "binding"])?)
            .bearer_auth(&self.token)
            .json(&json!({
                "inspector_id": record.inspector_id, "runner_id": record.runner_id,
                "generation": record.generation, "role_id": record.role_id, "workspace_id": record.workspace_id,
            }))
            .send().map_err(|error| error.without_url())?.status();
        if status != StatusCode::NO_CONTENT {
            return Err(format!("Inspector App Server binding returned HTTP {status}").into());
        }
        Ok(())
    }

    fn report_app_server(
        &self,
        record: &StopRecord,
        sequence: i64,
        report: &ProgressObservation,
    ) -> Result<()> {
        let body = json!({
            "inspector_id": record.inspector_id, "runner_id": record.runner_id,
            "attempt_id": record.attempt_id, "generation": record.generation,
            "role_id": record.role_id, "workspace_id": record.workspace_id,
            "sequence": sequence, "observed_at": report.observed_at,
            "kind": report.kind, "detail": report.detail, "app_server": report.app_server,
        });
        let url = self.url(&["v1", "inspector", "observations"])?;
        let send = || {
            self.client
                .post(url.clone())
                .bearer_auth(&self.token)
                .json(&body)
                .send()
        };
        let response = send()
            .or_else(|_| send())
            .map_err(|error| error.without_url())?;
        if response.status() != StatusCode::NO_CONTENT {
            return Err(format!(
                "Inspector App Server observation returned HTTP {}",
                response.status()
            )
            .into());
        }
        Ok(())
    }
}

const SHIM_READY: &[u8] = b"app-server-shim-admitted";

#[path = "app_server_command.rs"]
mod app_server_command;
use app_server_command::app_server_command;
