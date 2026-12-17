use crate::model::Error;
use std::{
    env,
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const UNAVAILABLE: Error =
    Error::Unavailable("managed DingTalk application verification unavailable");

fn runtime_path(key: &str) -> Option<PathBuf> {
    let path = PathBuf::from(env::var_os(key)?);
    (path.is_absolute() && path.is_file()).then_some(path)
}

pub(crate) fn available() -> bool {
    runtime_path("COORDINATOR_MANAGED_DINGTALK_NODE").is_some()
        && runtime_path("COORDINATOR_MANAGED_DINGTALK_VERIFY_SCRIPT").is_some()
}

fn isolate_child(cmd: &mut Command) {
    cmd.env_clear();
    for name in [
        "SystemRoot",
        "WINDIR",
        "TEMP",
        "TMP",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
    ] {
        if let Some(value) = env::var_os(name) {
            cmd.env(name, value);
        }
    }
    // Offline protocol peers use only these per-run inputs. Fixed-port hosts do not inherit them.
    if env::var("COORDINATOR_ADDR")
        .ok()
        .and_then(|addr| addr.parse::<std::net::SocketAddr>().ok())
        .is_some_and(|addr| addr.ip().is_loopback() && addr.port() == 0)
    {
        for name in [
            "SPECUS_OFFLINE_APPLICATION_SECRET",
            "SPECUS_OFFLINE_DINGTALK_PEER",
        ] {
            if let Some(value) = env::var_os(name) {
                cmd.env(name, value);
            }
        }
    }
}

pub(crate) fn authenticate(client_id: &str, secret: &str) -> Result<(), Error> {
    let node = runtime_path("COORDINATOR_MANAGED_DINGTALK_NODE").ok_or(UNAVAILABLE)?;
    let entry = runtime_path("COORDINATOR_MANAGED_DINGTALK_VERIFY_SCRIPT").ok_or(UNAVAILABLE)?;
    let mut cmd = Command::new(node);
    isolate_child(&mut cmd);
    cmd.arg(entry)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd.env_remove("NODE_OPTIONS").env_remove("NODE_PATH");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let wire = serde_json::to_vec(&serde_json::json!({"clientId":client_id,"secret":secret}))?;
    let mut child = cmd.spawn().map_err(|_| UNAVAILABLE)?;
    let result = (|| {
        child
            .stdin
            .take()
            .ok_or(UNAVAILABLE)?
            .write_all(&wire)
            .map_err(|_| UNAVAILABLE)?;
        let deadline = Instant::now() + Duration::from_secs(8);
        while Instant::now() < deadline {
            if let Some(status) = child.try_wait().map_err(|_| UNAVAILABLE)? {
                return match status.code() {
                    Some(0) => Ok(()),
                    Some(10) => Err(Error::BadRequest(
                        "DingTalk application credentials were not accepted",
                    )),
                    _ => Err(UNAVAILABLE),
                };
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Err(UNAVAILABLE)
    })();
    let _ = child.kill();
    let _ = child.wait();
    result
}

pub(crate) struct Slot {
    pub cursor: crate::store::dingtalk_integration::Cursor,
    pub state: String,
    pub deadline_ms: Option<i64>,
}

pub(crate) fn stream_sdk_path() -> Option<PathBuf> {
    runtime_path("COORDINATOR_MANAGED_DINGTALK_STREAM_SDK")
}

pub(crate) fn stream_available() -> bool {
    cfg!(windows)
        && available()
        && stream_sdk_path().is_some()
        && runtime_path("COORDINATOR_MANAGED_DINGTALK_STREAM_SCRIPT").is_some()
}

#[cfg(windows)]
#[path = "../../runner/src/windows_job.rs"]
mod windows_job;

#[cfg(windows)]
struct ManagedJob(windows_job::Job);
// The owned Windows kernel handle is process-scoped. This wrapper transfers exclusive
// ownership between executor threads and never shares the handle concurrently.
#[cfg(windows)]
unsafe impl Send for ManagedJob {}

#[cfg(windows)]
struct Consumer {
    cursor: crate::store::dingtalk_integration::Cursor,
    child: std::process::Child,
    job: ManagedJob,
    stopped_at: Option<Instant>,
}

#[cfg(windows)]
impl Consumer {
    fn start(
        cursor: crate::store::dingtalk_integration::Cursor,
        mut wire: Vec<u8>,
    ) -> Result<Self, Error> {
        use std::os::windows::process::CommandExt;
        let node = runtime_path("COORDINATOR_MANAGED_DINGTALK_NODE").ok_or(UNAVAILABLE)?;
        let script =
            runtime_path("COORDINATOR_MANAGED_DINGTALK_STREAM_SCRIPT").ok_or(UNAVAILABLE)?;
        let mut cmd = Command::new(node);
        isolate_child(&mut cmd);
        if let Some(path) = env::var_os("COORDINATOR_MANAGED_DINGTALK_TIMING_PATH").map(PathBuf::from) {
            if path.is_absolute() {
                cmd.env("SPECUS_DINGTALK_TIMING_PATH", path);
            }
        }
        let mut child = cmd
            .arg(script)
            .creation_flags(0x08000000)
            .env_remove("NODE_OPTIONS")
            .env_remove("NODE_PATH")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| UNAVAILABLE)?;
        // Before attachment the child is blocked waiting for its first input frame.
        let job = match windows_job::Job::attach(&child) {
            Ok(job) => ManagedJob(job),
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(UNAVAILABLE);
            }
        };
        let sent = child.stdin.as_mut().ok_or(UNAVAILABLE).and_then(|pipe| {
            pipe.write_all(&wire)
                .and_then(|_| pipe.write_all(b"\n"))
                .map_err(|_| UNAVAILABLE)
        });
        for byte in &mut wire {
            unsafe { std::ptr::write_volatile(byte, 0) };
        }
        if let Err(error) = sent {
            let _ = job.0.terminate();
            let _ = child.wait();
            return Err(error);
        }
        Ok(Self {
            cursor,
            child,
            job,
            stopped_at: None,
        })
    }

    fn request_stop(&mut self) {
        self.child.stdin.take();
        let stopped = self.stopped_at.get_or_insert_with(Instant::now);
        if stopped.elapsed() >= Duration::from_secs(3) {
            let _ = self.job.0.terminate();
        }
    }

    fn exited(&mut self) -> bool {
        self.child.try_wait().is_ok_and(|result| result.is_some())
            && self.job.0.active_processes().is_ok_and(|count| count == 0)
    }
}

#[cfg(windows)]
pub(crate) async fn supervise(store: crate::SharedStore, origin: String) {
    use std::collections::BTreeMap;
    let mut consumers: BTreeMap<i64, Consumer> = BTreeMap::new();
    let mut retry_after = BTreeMap::new();
    loop {
        let slots = crate::stored(store.clone(), |db, _| db.managed_host_slots()).await;
        let mut finished = Vec::new();
        for child in consumers.values_mut() {
            if !slots.as_ref().is_ok_and(|slots| slots.iter().any(|slot| {
                slot.cursor == child.cursor && slot.state != "stopping"
            })) {
                child.request_stop();
            }
            if child.exited() {
                finished.push(child.cursor);
            }
        }
        for cursor in finished {
            consumers.remove(&cursor.robot);
            retry_after.insert(cursor.robot, Instant::now() + Duration::from_secs(2));
            let _ = crate::stored(store.clone(), move |db, _| db.managed_host_finished(cursor)).await;
        }
        if let Ok(slots) = slots {
            for slot in slots {
                let cursor = slot.cursor;
                let running = consumers.contains_key(&cursor.robot);
                let expired = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(true, |now| slot.deadline_ms.is_some_and(|end| end <= 0 || now.as_millis() >= end as u128));
                if slot.state == "stopping" {
                    if !running {
                        let _ = crate::stored(store.clone(), move |db, _| db.managed_host_finished(cursor)).await;
                    }
                    continue;
                }
                if expired {
                    let _ = crate::stored(store.clone(), move |db, _| db.managed_host_expire(cursor)).await;
                    continue;
                }
                if running || retry_after.get(&cursor.robot).is_some_and(|retry| Instant::now() < *retry) {
                    continue;
                }
                if matches!(slot.state.as_str(), "recovering" | "error") {
                    let _ = crate::stored(store.clone(), move |db, _| db.managed_host_restart(cursor)).await;
                } else if slot.state == "starting" {
                    let origin = origin.clone();
                    let wire = crate::stored(store.clone(), move |db, _| db.managed_host_launch(&slot, &origin)).await;
                    match wire.and_then(|wire| Consumer::start(cursor, wire)) {
                        Ok(child) => {
                            consumers.insert(cursor.robot, child);
                            retry_after.remove(&cursor.robot);
                        }
                        Err(_) => {
                            let _ = crate::stored(store.clone(), move |db, _| db.managed_host_finished(cursor)).await;
                            retry_after.insert(cursor.robot, Instant::now() + Duration::from_secs(2));
                        }
                    }
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}
