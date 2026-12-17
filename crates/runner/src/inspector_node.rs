#[path = "app_server_relay.rs"]
mod app_server_relay;
#[path = "browser.rs"]
mod browser;
#[path = "master_planning_inspector.rs"]
mod master_planning_inspector;
#[path = "inspector_protocol.rs"]
mod protocol;
#[path = "windows_job.rs"]
mod windows_job;

use std::{
    env,
    error::Error,
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, SyncSender},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use reqwest::{StatusCode, Url, blocking::Client, redirect::Policy};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};

use protocol::{Attempt, Control};
use windows_job::Job;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const POLL: Duration = Duration::from_millis(30);
const MAX_FRAME: u64 = 1024 * 1024;

enum Event {
    Control(Control),
    RunnerClosed,
    ObserverOutput(Vec<u8>),
    ObserverRelayed,
    ObserverClosed,
    ObserverInvalid,
    StopCommand,
}

#[derive(Clone, Deserialize, Serialize)]
struct StopRecord {
    inspector_id: String,
    runner_id: String,
    attempt_id: i64,
    generation: i64,
    role_id: String,
    workspace_id: String,
    observed_at: i64,
    exit_observed: bool,
    observation: String,
    #[serde(default)]
    command_id: Option<i64>,
    #[serde(default)]
    sequence: Option<i64>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct GapRecord {
    kind: String,
    workload: String,
    inspector_id: String,
    runner_id: String,
    attempt_id: i64,
    generation: i64,
    role_id: String,
    workspace_id: String,
    observed_at: i64,
    cause: String,
}

#[derive(Deserialize)]
struct StopCommand {
    id: i64,
    attempt_id: i64,
    runner_id: String,
    generation: i64,
    role_id: String,
    workspace_id: Option<String>,
    kind: String,
}

#[derive(Deserialize)]
struct Registration {
    next_sequence: i64,
}

#[derive(Clone)]
struct Coordinator {
    client: Client,
    origin: Url,
    token: String,
}

pub fn run() -> Result<()> {
    match env::args().nth(1).as_deref() {
        Some("supervise") => supervise(),
        Some("worker-ready") if enrolled_worker() => {
            let runner=env::var("RUNNER_ID")?;
            Coordinator::from_env()?.ok_or("Inspector credential missing")?.register_worker(&runner)
        }
        Some("admit-worker"|"admit-auditor") if enrolled_worker() => {
            let args=env::args().collect::<Vec<_>>();
            if args.len()!=5 {return Err("worker admission requires runner, attempt and generation".into())}
            let c=Coordinator::from_env()?.ok_or("missing Inspector credential")?;
            c.admit_worker(&args[2],args[3].parse()?,args[4].parse()?)
        },
        Some("retry") => retry(false),
        Some("retry-gaps") => retry(true),
        Some("master-supervise") => master_planning_inspector::supervise(),
        Some("master-watch") => master_planning_inspector::watch(),
        Some("master-retry") => master_planning_inspector::retry(),
        Some("app-server-child") => app_server_relay::run_child(),
        _ => Err("usage: runner-inspector supervise | retry".into()),
    }
}

fn enrolled_worker()->bool {
    env::var("SPECUS_ENROLLED_WORKER").as_deref()==Ok("1")
}

fn supervise() -> Result<()> {
    let (events, incoming) = mpsc::sync_channel(16);
    control_pipe(events.clone());
    match incoming.recv_timeout(Duration::from_secs(8))? {
        Event::Control(Control::Start { attempt }) => supervise_observer(attempt, events, incoming),
        Event::Control(Control::StartAppServer { attempt }) => {
            app_server_relay::supervise(attempt, events, incoming)
        }
        _ => Err("Inspector did not receive a start request".into()),
    }
}

fn supervise_observer(
    attempt: Attempt,
    events: SyncSender<Event>,
    incoming: mpsc::Receiver<Event>,
) -> Result<()> {
    validate_attempt(&attempt)?;
    let mut expiry = attempt.lease_expires_at;
    let mut deadline = lease_deadline(expiry)?;
    if Instant::now() >= deadline {
        return Err("Inspector received an expired lease before observer startup".into());
    }
    let coordinator = Coordinator::from_env()?;
    if enrolled_worker() {
        coordinator.as_ref().ok_or("missing Inspector credential")?
            .admit_worker(&attempt.runner_id,attempt.attempt_id,attempt.generation)?;
    }
    let mut record = StopRecord {
        inspector_id: inspector_id(&attempt.runner_id)?,
        runner_id: attempt.runner_id.clone(),
        attempt_id: attempt.attempt_id,
        generation: attempt.generation,
        role_id: attempt.role_id.clone(),
        workspace_id: attempt.workspace_id.clone(),
        observed_at: 0,
        exit_observed: false,
        observation: String::new(),
        command_id: None,
        sequence: None,
    };
    let watcher = coordinator
        .as_ref()
        .map(|client| watch_commands(client.clone(), &record, events.clone()));
    let mut command = Command::new("node");
    browser::configure(
        &mut command,
        &attempt.observer,
        &attempt.observer_digest,
        &attempt.origin,
        &attempt.scenario,
        &attempt.workspace_id,
    );
    let mut process = ObservedJob::spawn(&mut command)?;
    let observer_output = process
        .child
        .stdout
        .take()
        .ok_or("observer output unavailable")?;
    observer_pipe(observer_output, events.clone());
    let mut startup = process
        .child
        .stdin
        .take()
        .ok_or("observer startup pipe unavailable")?;
    if Instant::now() < deadline {
        startup.write_all(b"start\n")?;
    }
    drop(startup);

    let output = relay_pipe(events);
    let mut pending_output = 0;
    let mut observer_closed = false;
    let mut child_exit = None;
    let reason = loop {
        if Instant::now() >= deadline {
            break "local_lease_expired";
        }
        if child_exit.is_none() {
            child_exit = process
                .child
                .try_wait()?
                .map(|status| (status, Instant::now()));
        }
        if let Some((status, since)) = child_exit {
            if observer_closed && pending_output == 0 && process.job.active_processes()? == 0 {
                return finish(status);
            }
            if since.elapsed() >= Duration::from_secs(3) {
                break "observer_exit_left_unconfirmed_descendants";
            }
        }
        match incoming.recv_timeout(POLL) {
            Ok(Event::Control(Control::Renew { lease_expires_at }))
                if lease_expires_at > expiry =>
            {
                expiry = lease_expires_at;
                deadline = lease_deadline(expiry)?;
            }
            Ok(Event::Control(Control::Renew { .. })) => {}
            Ok(Event::Control(_)) => break "invalid_control_message",
            Ok(Event::RunnerClosed) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                break "runner_control_pipe_closed";
            }
            Ok(Event::StopCommand) => break "coordinator_stop_command",
            Ok(Event::ObserverOutput(frame)) => {
                if output.try_send(frame).is_err() {
                    break "runner_observer_relay_blocked";
                }
                pending_output += 1;
            }
            Ok(Event::ObserverRelayed) => pending_output -= 1,
            Ok(Event::ObserverClosed) => observer_closed = true,
            Ok(Event::ObserverInvalid) => break "invalid_observer_output",
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    };
    drop(watcher);
    record.exit_observed = process.stop().unwrap_or_default();
    record.observed_at = unix_seconds()?;
    record.observation = format!(
        "{reason}; Windows Job Object active processes {}",
        if record.exit_observed {
            "0"
        } else {
            "unconfirmed"
        }
    );
    persist_stop(&attempt.outbox, &record)?;
    if let Some(coordinator) = coordinator {
        let _ = deliver_outbox(&coordinator, &attempt.outbox, Some(&record.inspector_id));
    }
    Err("observer stopped by the independent Inspector".into())
}

fn finish(status: ExitStatus) -> Result<()> {
    if !status.success() {
        return Err(format!("managed browser observer exited with {status}").into());
    }
    Ok(())
}

fn validate_attempt(attempt: &Attempt) -> Result<()> {
    let workspace = env::current_dir()?.canonicalize()?;
    let expected_outbox = workspace
        .parent()
        .ok_or("missing Runner state directory")?
        .join("inspector-outbox");
    let origin = Url::parse(&attempt.origin)?;
    if attempt.attempt_id <= 0
        || attempt.generation <= 0
        || attempt.runner_id.trim().is_empty()
        || !matches!(attempt.role_id.as_str(), "test-worker" | "test-repeator")
        || !valid_id(&attempt.workspace_id)
        || workspace.file_name().and_then(|name| name.to_str())
            != Some(attempt.workspace_id.as_str())
        || attempt.outbox != expected_outbox
        || !attempt.observer.is_absolute()
        || attempt
            .observer
            .extension()
            .and_then(|value| value.to_str())
            != Some("mjs")
        || attempt.observer_digest.len() != 64
        || !attempt
            .observer_digest
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        || origin.scheme() != "http"
        || origin.host_str() != Some("127.0.0.1")
        || origin.port().is_none()
        || origin.path() != "/"
        || !origin.username().is_empty()
        || origin.password().is_some()
        || origin.query().is_some()
        || origin.fragment().is_some()
        || !matches!(
            attempt.scenario.as_str(),
            "normal" | "violation" | "missing"
        )
    {
        return Err("invalid Inspector attempt binding".into());
    }
    Ok(())
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 96
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

fn inspector_id(runner_id: &str) -> Result<String> {
    let id = env::var("RUNNER_INSPECTOR_ID").unwrap_or_else(|_| {
        let hash = format!("{:x}", Sha256::digest(runner_id.as_bytes()));
        format!("inspector-{}", &hash[..32])
    });
    if !valid_id(&id) {
        return Err("RUNNER_INSPECTOR_ID is not a portable Inspector identifier".into());
    }
    Ok(id)
}

fn read_line(reader: &mut impl BufRead) -> Result<Option<Vec<u8>>> {
    read_bounded_line(reader, MAX_FRAME)
}

fn read_bounded_line(reader: &mut impl BufRead, limit: u64) -> Result<Option<Vec<u8>>> {
    let mut buffer = Vec::new();
    let bytes = reader.take(limit + 1).read_until(b'\n', &mut buffer)?;
    if bytes as u64 > limit || (bytes > 0 && buffer.last() != Some(&b'\n')) {
        return Err("unexpected Inspector frame size or framing".into());
    }
    Ok((bytes != 0).then_some(buffer))
}

fn control_pipe(events: SyncSender<Event>) {
    thread::spawn(move || {
        let mut input = io::stdin().lock();
        loop {
            let Ok(Some(frame)) = read_bounded_line(&mut input, MAX_FRAME + 512) else {
                break;
            };
            let Ok(message) = serde_json::from_slice(&frame) else {
                break;
            };
            if events.send(Event::Control(message)).is_err() {
                return;
            }
        }
        let _ = events.send(Event::RunnerClosed);
    });
}

fn observer_pipe(output: impl Read + Send + 'static, events: SyncSender<Event>) {
    thread::spawn(move || {
        let mut output = BufReader::new(output);
        loop {
            match read_line(&mut output) {
                Ok(Some(frame)) => {
                    if events.send(Event::ObserverOutput(frame)).is_err() {
                        return;
                    }
                }
                Ok(None) => {
                    let _ = events.send(Event::ObserverClosed);
                    return;
                }
                Err(_) => {
                    let _ = events.send(Event::ObserverInvalid);
                    return;
                }
            }
        }
    });
}

fn relay_pipe(events: SyncSender<Event>) -> SyncSender<Vec<u8>> {
    // A hung Runner may leave its stdout pipe open without reading it. Keep pipe
    // writes off the thread that enforces the deadline and owns the Job Object.
    let (frames, incoming) = mpsc::sync_channel::<Vec<u8>>(4);
    thread::spawn(move || {
        let mut output = io::stdout().lock();
        for frame in incoming {
            if output
                .write_all(&frame)
                .and_then(|_| output.flush())
                .is_err()
            {
                let _ = events.send(Event::RunnerClosed);
                return;
            }
            if events.send(Event::ObserverRelayed).is_err() {
                return;
            }
        }
    });
    frames
}

struct ObservedJob {
    child: Child,
    job: Job,
}

impl ObservedJob {
    fn spawn(command: &mut Command) -> Result<Self> {
        let mut child = command.spawn()?;
        match Job::attach(&child) {
            Ok(job) => Ok(Self { child, job }),
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                Err(error.into())
            }
        }
    }

    fn stop(&mut self) -> Result<bool> {
        if self.job.active_processes()? != 0 {
            self.job.terminate()?;
        }
        let deadline = Instant::now() + Duration::from_secs(4);
        while self.job.active_processes()? != 0 {
            if Instant::now() >= deadline {
                return Ok(false);
            }
            thread::sleep(POLL);
        }
        self.child.wait()?;
        Ok(true)
    }
}

impl Drop for ObservedJob {
    fn drop(&mut self) {
        if !matches!(self.job.active_processes(), Ok(0)) {
            let _ = self.job.terminate();
        }
        let _ = self.child.try_wait();
    }
}

struct Watcher(Arc<AtomicBool>);

impl Drop for Watcher {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

fn watch_commands(client: Coordinator, record: &StopRecord, events: SyncSender<Event>) -> Watcher {
    let record = record.clone();
    let stopped = Arc::new(AtomicBool::new(false));
    let watch = Arc::clone(&stopped);
    thread::spawn(move || {
        let mut registered = false;
        while !watch.load(Ordering::Relaxed) {
            if !registered {
                registered = client.register(&record).is_ok();
            }
            if enrolled_worker() && client.worker_ready().is_err() {
                let _ = events.send(Event::StopCommand);
                return;
            }
            if registered && client.command(&record).ok().flatten().is_some() {
                let _ = events.send(Event::StopCommand);
                return;
            }
            thread::sleep(Duration::from_secs(1));
        }
    });
    Watcher(stopped)
}

fn persist_stop(directory: &Path, record: &StopRecord) -> Result<()> {
    fs::create_dir_all(directory)?;
    if directory.canonicalize()? != directory {
        return Err("Inspector outbox does not resolve to its controlled state directory".into());
    }
    let destination = directory.join(format!("receipt-{}.json", record.workspace_id));
    write_record(&destination, record)?.persist_noclobber(&destination)?;
    Ok(())
}

fn write_record(path: &Path, record: &StopRecord) -> Result<tempfile::NamedTempFile> {
    let directory = path.parent().ok_or("missing Inspector outbox directory")?;
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    serde_json::to_writer(file.as_file_mut(), record)?;
    file.as_file().sync_all()?;
    Ok(file)
}

fn retry(gaps_only: bool) -> Result<()> {
    let coordinator = Coordinator::from_env()?.ok_or("COORDINATOR_INSPECTOR_TOKEN is required")?;
    let root = env::var_os("RUNNER_DATA_DIR")
        .map_or_else(|| PathBuf::from("artifacts/runner"), PathBuf::from);
    let directory = root.join("inspector-outbox");
    if !directory.exists() {
        return Ok(());
    }
    let expected = root.canonicalize()?.join("inspector-outbox");
    if directory.canonicalize()? != expected {
        return Err("Inspector outbox does not resolve to its controlled state directory".into());
    }
    if gaps_only {
        let _lock = lock_delivery(&expected)?;
        deliver_gaps(&coordinator, &expected, None)
    } else {
        deliver_outbox(&coordinator, &expected, None)
    }
}

fn deliver_outbox(
    coordinator: &Coordinator,
    directory: &Path,
    inspector: Option<&str>,
) -> Result<()> {
    let _lock = lock_delivery(directory)?;
    let stops = deliver_pending(coordinator, directory, inspector);
    let gaps = deliver_gaps(coordinator, directory, inspector);
    stops.and(gaps)
}

fn deliver_gaps(
    coordinator: &Coordinator,
    directory: &Path,
    inspector: Option<&str>,
) -> Result<()> {
    let mut result = Ok(());
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let filename = entry.file_name();
        let Some(workspace) = filename.to_str().and_then(|name| {
            name.strip_prefix("observation-gap-")?
                .strip_suffix(".jsonl")
        }) else {
            continue;
        };
        if !entry.file_type()?.is_file() || !valid_id(workspace) {
            continue;
        }
        result = (|| -> Result<()> {
            let record: GapRecord =
                serde_json::from_reader(fs::File::open(entry.path())?.take(4096))?;
            if record.workspace_id != workspace
                || !valid_id(&record.inspector_id)
                || record.kind != "observation_insufficient"
                || record.workload != "app_server"
                || !matches!(
                    record.cause.as_str(),
                    "report_queue_unavailable"
                        | "terminal_report_drain_unavailable"
                        | "coordinator_observation_delivery_unavailable"
                )
            {
                return Err("invalid persisted observation gap".into());
            }
            if inspector.is_some_and(|expected| record.inspector_id != expected) {
                return Ok(());
            }
            let status = coordinator
                .client
                .post(coordinator.url(&["v1", "inspector", "observations"])?)
                .bearer_auth(&coordinator.token)
                .json(&record)
                .send()
                .map_err(|error| error.without_url())?
                .status();
            if status != StatusCode::NO_CONTENT {
                return Err(format!("Inspector observation gap returned HTTP {status}").into());
            }
            fs::remove_file(entry.path())?;
            Ok(())
        })()
        .and(result);
    }
    result
}

fn lock_delivery(directory: &Path) -> Result<fs::File> {
    // Windows denies competing opens while held. A later retry handles records
    // created during delivery by another attempt on the same node.
    let lock_path = directory.join("delivery.lock");
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .open(&lock_path)
        {
            Ok(lock) => return Ok(lock),
            Err(error) if error.raw_os_error() == Some(32) && Instant::now() < deadline => {
                thread::sleep(POLL);
            }
            Err(error) => return Err(error.into()),
        }
    }
}

fn deliver_pending(
    coordinator: &Coordinator,
    directory: &Path,
    inspector: Option<&str>,
) -> Result<()> {
    let mut pending = Vec::new();
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        if !entry.file_type()?.is_file()
            || entry.path().extension().and_then(|ext| ext.to_str()) != Some("json")
        {
            continue;
        }
        let file = fs::File::open(entry.path())?;
        let record: StopRecord = serde_json::from_reader(file.take(64 * 1024))?;
        if inspector.is_some_and(|expected| record.inspector_id != expected) {
            continue;
        }
        if !valid_id(&record.inspector_id)
            || !valid_id(&record.workspace_id)
            || entry.file_name().to_str()
                != Some(format!("receipt-{}.json", record.workspace_id).as_str())
        {
            return Err("corrupt Inspector outbox binding".into());
        }
        pending.push((entry.path(), record));
    }
    pending.sort_by_key(|(_, record)| (record.sequence.unwrap_or(i64::MAX), record.observed_at));
    for (path, mut record) in pending {
        try_deliver(coordinator, &path, &mut record)?;
    }
    Ok(())
}

fn try_deliver(coordinator: &Coordinator, path: &Path, record: &mut StopRecord) -> Result<()> {
    if !record.exit_observed {
        return Ok(());
    }
    let registration = coordinator.register(record)?;
    let (command_id, sequence) = match (record.command_id, record.sequence) {
        (Some(id), Some(sequence)) => (id, sequence),
        (None, None) => {
            let Some(command) = coordinator.command(record)? else {
                return Ok(());
            };
            record.command_id = Some(command.id);
            record.sequence = Some(registration.next_sequence);
            write_record(path, record)?.persist(path)?;
            (command.id, registration.next_sequence)
        }
        _ => return Err("Inspector outbox has an incomplete dispatch binding".into()),
    };
    coordinator.receipt(command_id, sequence, record)?;
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

fn lease_deadline(expires: i64) -> Result<Instant> {
    let now_ms = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
    let expiry_ms = u128::try_from(expires)?.saturating_mul(1000);
    let millis = expiry_ms.saturating_sub(now_ms).min(30_000) as u64;
    Ok(Instant::now() + Duration::from_millis(millis))
}

fn unix_seconds() -> Result<i64> {
    Ok(i64::try_from(
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs(),
    )?)
}

impl Coordinator {
    fn from_env() -> Result<Option<Self>> {
        let Some(token) = env::var_os("COORDINATOR_INSPECTOR_TOKEN") else {
            return Ok(None);
        };
        let token = token.into_string().map_err(|_| "invalid Inspector token")?;
        if token.is_empty() || !token.bytes().all(|byte| byte.is_ascii_graphic()) {
            return Err("invalid Inspector token".into());
        }
        let configured = env::var("COORDINATOR_URL").unwrap_or_else(|_| {
            format!(
                "http://{}",
                env::var("COORDINATOR_ADDR").unwrap_or_else(|_| "127.0.0.1:8787".into())
            )
        });
        let origin = Url::parse(&configured)?;
        let local = origin.host_str().is_some_and(|host| {
            host.eq_ignore_ascii_case("localhost")
                || host
                    .trim_matches(['[', ']'])
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|address| address.is_loopback())
        });
        if !(origin.scheme() == "https" || (origin.scheme() == "http" && local))
            || !origin.username().is_empty()
            || origin.password().is_some()
            || origin.query().is_some()
            || origin.fragment().is_some()
            || origin.path() != "/"
        {
            return Err("invalid Inspector coordinator origin".into());
        }
        let client = Client::builder()
            .timeout(Duration::from_millis(1200))
            .redirect(Policy::none())
            .no_proxy()
            .build()?;
        Ok(Some(Self {
            client,
            origin,
            token,
        }))
    }

    fn worker_ready(&self)->Result<()> {
        let response=master_planning_inspector::workspace_proof(self.client.post(self.url(&["v1","enrolled-inspector","readiness"])?))
            .bearer_auth(&self.token).send().map_err(|e|e.without_url())?;
        if response.status()!=StatusCode::NO_CONTENT {return Err("Inspector readiness rejected".into())}
        Ok(())
    }
    fn register_worker(&self, runner:&str)->Result<()> {
        let registration=self.client.post(self.url(&["v1","enrolled-inspector","register"])?)
            .bearer_auth(&self.token).send().map_err(|e|e.without_url())?;
        if !registration.status().is_success(){return Err("Inspector registration refused".into())}
        let identity:serde_json::Value=serde_json::from_reader(registration.take(4096))?;
        if identity["runner_id"]!=runner || identity["inspector_id"]!=inspector_id(runner)? {
            return Err("Inspector binding mismatch".into())
        }
        self.worker_ready()
    }
    fn admit_worker(&self, runner:&str, attempt:i64, generation:i64)->Result<()> {
        self.register_worker(runner)?;
        let r=self.client.post(self.url(&["v1","enrolled-inspector","attempts",&attempt.to_string(),"admit"])?)
            .bearer_auth(&self.token).json(&json!({"runner_id":runner,"generation":generation,"role_id":if env::args().nth(1).as_deref()==Some("admit-auditor"){"test-auditor"}else{"test-worker"}}))
            .send().map_err(|e|e.without_url())?;
        if r.status()!=StatusCode::NO_CONTENT {return Err(format!("Worker admission HTTP {}",r.status()).into())}
        Ok(())
    }
    fn url(&self, path: &[&str]) -> Result<Url> {
        if enrolled_worker() {
            match path {
                ["v1","inspector","nodes"] => return self.url(&["v1","enrolled-inspector","register"]),
                ["v1","inspector","nodes",_,"commands"] => return self.url(&["v1","enrolled-inspector","commands"]),
                ["v1","inspector","commands",id,"receipt"] => return self.url(&["v1","enrolled-inspector","commands",id,"receipt"]),
                _=>()
            }
        }
        let mut url = self.origin.clone();
        url.path_segments_mut()
            .map_err(|_| "invalid Inspector coordinator path")?
            .clear()
            .extend(path.iter().copied());
        Ok(url)
    }

    fn register(&self, record: &StopRecord) -> Result<Registration> {
        let response = self
            .client
            .post(self.url(&["v1", "inspector", "nodes"])?)
            .bearer_auth(&self.token)
            .json(&json!({ "inspector_id": record.inspector_id, "runner_id": record.runner_id }))
            .send()
            .map_err(|error| error.without_url())?;
        let status = response.status();
        if !matches!(status, StatusCode::OK | StatusCode::CREATED) {
            return Err(format!("Inspector registration returned HTTP {status}").into());
        }
        let registration: Registration = serde_json::from_reader(response.take(4096))?;
        if registration.next_sequence <= 0 {
            return Err("Inspector registration returned an invalid report sequence".into());
        }
        Ok(registration)
    }

    fn command(&self, record: &StopRecord) -> Result<Option<StopCommand>> {
        let response = self
            .client
            .get(self.url(&["v1", "inspector", "nodes", &record.inspector_id, "commands"])?)
            .bearer_auth(&self.token)
            .send()
            .map_err(|error| error.without_url())?;
        if response.status() != StatusCode::OK {
            return Err(
                format!("Inspector command read returned HTTP {}", response.status()).into(),
            );
        }
        let mut bytes = Vec::new();
        response.take(MAX_FRAME + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_FRAME {
            return Err("Inspector commands exceeded size limit".into());
        }
        let commands: Vec<StopCommand> = serde_json::from_slice(&bytes)?;
        Ok(commands.into_iter().find(|command| {
            command.kind == "stop"
                && command.attempt_id == record.attempt_id
                && command.runner_id == record.runner_id
                && command.generation == record.generation
                && command.role_id == record.role_id
                && command
                    .workspace_id
                    .as_ref()
                    .is_none_or(|workspace| workspace == &record.workspace_id)
        }))
    }

    fn receipt(&self, command_id: i64, sequence: i64, record: &StopRecord) -> Result<()> {
        let status = self
            .client
            .post(self.url(&[
                "v1",
                "inspector",
                "commands",
                &command_id.to_string(),
                "receipt",
            ])?)
            .bearer_auth(&self.token)
            .json(&json!({
                "inspector_id": record.inspector_id,
                "runner_id": record.runner_id,
                "attempt_id": record.attempt_id,
                "generation": record.generation,
                "sequence": sequence,
                "observed_at": record.observed_at,
                "exit_observed": record.exit_observed,
                "observation": record.observation,
                "role_id": record.role_id,
                "workspace_id": record.workspace_id,
            }))
            .send()
            .map_err(|error| error.without_url())?
            .status();
        if status != StatusCode::NO_CONTENT {
            return Err(format!("Inspector stop receipt returned HTTP {status}").into());
        }
        Ok(())
    }
}
