use std::{
    env, io,
    mem::zeroed,
    path::PathBuf,
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use reqwest::{StatusCode, Url, blocking::Client, redirect::Policy};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use windows_sys::Win32::{
    Foundation::{CloseHandle, FILETIME, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::Threading::{
        GetExitCodeProcess, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        PROCESS_SYNCHRONIZE, QueryFullProcessImageNameW, WaitForSingleObject,
    },
};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub const RUNNER_TOKEN: &str = "SPECUS_ENROLLMENT_RUNNER_TOKEN";
pub const INSPECTOR_TOKEN: &str = "SPECUS_ENROLLMENT_INSPECTOR_TOKEN";

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct ProcessIdentity {
    pub pid: u32,
    pub created_filetime: String,
}

#[derive(Deserialize)]
pub struct Assignment {
    node_id: String,
    pub generation: i64,
    pub challenge: String,
    pub expires_at: u64,
    pub capabilities: Vec<String>,
    pub process: Option<ProcessIdentity>,
    pub inspector_attached: bool,
}

impl Assignment {
    pub fn same_round(&self, other: &Self) -> bool {
        self.node_id == other.node_id
            && self.generation == other.generation
            && self.challenge == other.challenge
    }

    pub fn time_left(&self) -> Duration {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        Duration::from_secs(self.expires_at.saturating_sub(now).min(300))
    }
}

pub struct Endpoint {
    http: Client,
    url: Url,
    credential: String,
}

impl Endpoint {
    pub fn from_env(component: &str, variable: &str) -> Result<Self> {
        let mut url = Url::parse(&env::var("COORDINATOR_URL")?)?;
        let loopback = matches!(url.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"));
        if !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || url.path() != "/"
            || !(url.scheme() == "https" || (loopback && url.scheme() == "http"))
        {
            return Err("use an HTTPS platform origin or an HTTP loopback origin".into());
        }
        url.set_path(&format!("/v1/execution-node-validation/{component}"));
        let credential = env::var(variable)?;
        if credential.len() < 32 || !credential.bytes().all(|b| b.is_ascii_graphic()) {
            return Err("validation credential invalid".into());
        }
        let http = Client::builder()
            .timeout(Duration::from_secs(5))
            .redirect(Policy::none())
            .build()?;
        Ok(Self {
            http,
            url,
            credential,
        })
    }

    pub fn assignment(&self) -> Result<Option<Assignment>> {
        let response = self
            .http
            .get(self.url.clone())
            .bearer_auth(&self.credential)
            .send()?;
        match response.status() {
            StatusCode::NO_CONTENT => Ok(None),
            StatusCode::OK => Ok(Some(response.json()?)),
            status => Err(format!("validation assignment rejected ({status})").into()),
        }
    }

    pub fn wait_for_assignment(&self) -> Result<Assignment> {
        let deadline = Instant::now() + Duration::from_secs(300);
        while Instant::now() < deadline {
            if let Some(assignment) = self.assignment()? {
                return Ok(assignment);
            }
            thread::sleep(Duration::from_millis(500));
        }
        Err("no validation assignment before deadline".into())
    }

    pub fn report(&self, round: &Assignment, event: Value) -> Result<()> {
        let payload = json!({"node_id":round.node_id,"generation":round.generation,
            "challenge":round.challenge,"event":event});
        for attempt in 0..3 {
            match self
                .http
                .post(self.url.clone())
                .bearer_auth(&self.credential)
                .json(&payload)
                .send()
            {
                Ok(response) if response.status() == StatusCode::OK => return Ok(()),
                Ok(response) if !response.status().is_server_error() => {
                    return Err(
                        format!("validation report rejected ({})", response.status()).into(),
                    );
                }
                _ if attempt < 2 => thread::sleep(Duration::from_millis(500)),
                _ => break,
            }
        }
        Err("validation report delivery not confirmed".into())
    }
}

pub struct ProcessHandle(HANDLE);

impl ProcessHandle {
    pub fn open(pid: u32) -> io::Result<Self> {
        // A fixed access mask only permits observation of the selected process.
        let handle = unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                0,
                pid,
            )
        };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(handle))
    }

    pub fn identity(&self, pid: u32) -> io::Result<ProcessIdentity> {
        let mut times: [FILETIME; 4] = unsafe { zeroed() };
        let [created, exit, kernel, user] = &mut times;
        if unsafe { GetProcessTimes(self.0, created, exit, kernel, user) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let ticks = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
        Ok(ProcessIdentity {
            pid,
            created_filetime: ticks.to_string(),
        })
    }

    pub(crate) fn image(&self) -> io::Result<PathBuf> {
        let mut buffer = vec![0u16; 32768];
        let mut length = buffer.len() as u32;
        if unsafe { QueryFullProcessImageNameW(self.0, 0, buffer.as_mut_ptr(), &mut length) } == 0 {
            return Err(io::Error::last_os_error());
        }
        use std::os::windows::ffi::OsStringExt;
        Ok(std::ffi::OsString::from_wide(&buffer[..length as usize]).into())
    }

    fn matches_executable(&self, expected: &std::path::Path) -> io::Result<bool> {
        Ok(self.image()?.canonicalize()? == expected.canonicalize()?)
    }

    pub fn wait(&self, duration: Duration) -> io::Result<Option<u32>> {
        let ms = duration.as_millis().min(u128::from(u32::MAX - 1)) as u32;
        match unsafe { WaitForSingleObject(self.0, ms) } {
            WAIT_TIMEOUT => Ok(None),
            WAIT_OBJECT_0 => {
                let mut status = 0;
                if unsafe { GetExitCodeProcess(self.0, &mut status) } == 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(Some(status))
            }
            _ => Err(io::Error::last_os_error()),
        }
    }
}

impl Drop for ProcessHandle {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}

pub fn inspect_once() -> Result<()> {
    let endpoint = Endpoint::from_env("inspector", INSPECTOR_TOKEN)?;
    let mut round = endpoint.wait_for_assignment()?;
    let deadline = Instant::now() + round.time_left();
    while round.process.is_none() {
        if Instant::now() >= deadline {
            return Err("runner did not bind a validation process".into());
        }
        thread::sleep(Duration::from_millis(250));
        let new = endpoint
            .assignment()?
            .ok_or("validation round is no longer available")?;
        if !round.same_round(&new) {
            return Err("validation round changed".into());
        }
        round = new;
    }
    let process = round
        .process
        .as_ref()
        .ok_or("validation process unavailable")?;
    let handle = match ProcessHandle::open(process.pid) {
        Ok(handle) => handle,
        Err(error) => {
            endpoint.report(
                &round,
                json!({"kind":"failure","reason":"process_unavailable"}),
            )?;
            return Err(error.into());
        }
    };
    let expected = env::current_exe()?.with_file_name("runner.exe");
    if handle.identity(process.pid)? != *process
        || !handle.matches_executable(&expected)?
        || handle.wait(Duration::ZERO)?.is_some()
    {
        endpoint.report(
            &round,
            json!({"kind":"failure","reason":"process_mismatch"}),
        )?;
        return Err("validation child identity does not match a live installed Runner".into());
    }
    endpoint.report(&round, json!({"kind":"attach","process":process}))?;
    let Some(exit_code) = handle.wait(deadline.saturating_duration_since(Instant::now()))? else {
        return Err("validation child exit not observed before deadline".into());
    };
    endpoint.report(
        &round,
        json!({"kind":"inspector_exit","process":process,"exit_code":exit_code}),
    )?;
    println!(
        "Inspector recorded validation process exit for generation {}",
        round.generation
    );
    Ok(())
}
