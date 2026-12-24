use std::{
    env, fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

#[cfg(windows)]
#[path = "../../runner/src/windows_job.rs"]
mod windows_job;

const INPUT_LIMIT: usize = 256 * 1024;
const RESULT_LIMIT: usize = 256 * 1024;
const DIAGNOSTIC_LIMIT: usize = 64 * 1024;
const RECOVERY_LIMIT: Duration = Duration::from_secs(5);
const POLL_INTERVAL: Duration = Duration::from_millis(10);

pub(crate) struct ProcessConfig {
    program: PathBuf,
    driver: Driver,
    deadline: Duration,
}

enum Driver {
    Fixture(PathBuf),
    ManagedCodex(PathBuf),
    Codex {
        executable: PathBuf,
        remaining: std::sync::atomic::AtomicU8,
    },
}

#[derive(Debug)]
pub(crate) struct ProcessFailure {
    pub(crate) code: &'static str,
    pub(crate) reclaimed: bool,
    pub(crate) diagnostics_truncated: bool,
}

impl ProcessFailure {
    fn reclaimed(code: &'static str) -> Self {
        Self {
            code,
            reclaimed: true,
            diagnostics_truncated: false,
        }
    }
}

impl ProcessConfig {
    pub(crate) fn from_env(loopback: bool) -> Result<Option<Self>, String> {
        let Some(program) = env::var_os("COORDINATOR_MASTER_PROGRAM") else {
            if env::var_os("COORDINATOR_MASTER_SCRIPT").is_some()
                || env::var_os("COORDINATOR_MASTER_CODEX_BIN").is_some()
                || env::var_os("COORDINATOR_MASTER_DEADLINE_MS").is_some()
            {
                return Err("the Master process requires a configured program".into());
            }
            return Ok(None);
        };
        if !loopback {
            return Err("the Master simulator requires a loopback listener".into());
        }
        let driver = match (
            env::var_os("COORDINATOR_MASTER_SCRIPT"),
            env::var_os("COORDINATOR_MASTER_CODEX_BIN"),
        ) {
            (Some(script), None) => {
                Driver::Fixture(fixed_file(Path::new(&script), "Master simulator script")?)
            }
            (None, Some(executable)) if cfg!(windows) => Driver::Codex {
                executable: fixed_file(Path::new(&executable), "Master Codex executable")?,
                remaining: std::sync::atomic::AtomicU8::new(2),
            },
            _ => return Err("choose exactly one supported Master process driver".into()),
        };
        let millis = match env::var("COORDINATOR_MASTER_DEADLINE_MS") {
            Ok(value) => value
                .parse::<u64>()
                .ok()
                .filter(|value| (1..=120_000).contains(value))
                .ok_or("invalid Master process deadline in milliseconds")?,
            Err(env::VarError::NotPresent) => {
                if matches!(driver, Driver::Codex { .. }) {
                    90_000
                } else {
                    45_000
                }
            }
            Err(_) => return Err("invalid Master process deadline in milliseconds".into()),
        };
        Ok(Some(Self {
            program: fixed_file(Path::new(&program), "Master program")?,
            driver,
            deadline: Duration::from_millis(millis),
        }))
    }

    pub(crate) fn managed_from_env() -> Result<Option<Self>, String> {
        if option_env!("SPECUS_SHARED_CODEX_RECOVERY_ONLY").is_some() {
            return Ok(None);
        }
        match (
            env::var_os("COORDINATOR_MANAGED_MASTER_RUNNER"),
            env::var_os("COORDINATOR_MANAGED_MASTER_CODEX_BIN"),
        ) {
            (None, None) => Ok(None),
            (Some(runner), Some(codex)) if cfg!(windows) => Ok(Some(Self {
                program: fixed_file(Path::new(&runner), "managed Master Runner")?,
                driver: Driver::ManagedCodex(fixed_file(Path::new(&codex), "managed Master Codex")?),
                deadline: Duration::from_secs(90),
            })),
            _ => Err("managed Master requires both Windows executable paths".into()),
        }
    }

    pub(crate) fn is_managed(&self) -> bool {
        matches!(&self.driver, Driver::ManagedCodex(_))
    }

    pub(crate) fn timeout(&self) -> Duration {
        self.deadline
    }

    pub(crate) fn uses_model(&self) -> bool {
        matches!(self.driver, Driver::Codex { .. })
    }

    pub(crate) fn output(
        &self,
        input: &[u8],
        fence: impl FnOnce(),
    ) -> Result<Vec<u8>, ProcessFailure> {
        if input.len() > INPUT_LIMIT {
            return Err(ProcessFailure::reclaimed("input_too_large"));
        }
        let deadline = Instant::now() + self.deadline;
        let directory = tempfile::Builder::new()
            .prefix("specus-master-")
            .tempdir()
            .map_err(|_| ProcessFailure::reclaimed("turn_directory_unavailable"))?;
        let result = directory.path().join("result.json");
        let mut command = Command::new(&self.program);
        command.env_clear();
        match &self.driver {
            Driver::ManagedCodex(executable) => {
                command
                    .arg("master-codex-turn")
                    .env("SPECUS_MASTER_MANAGED_INTAKE", "1")
                    .env("SPECUS_MASTER_CODEX_BIN", executable)
                    .envs(["PATH", "LOCALAPPDATA", "USERPROFILE", "HOME","SPECUS_WALK_METER","SPECUS_NATIVE_POLICY","SystemRoot","TEMP","TMP"]
                        .into_iter()
                        .filter_map(|key| env::var_os(key).map(|value| (key, value))));
            }
            Driver::Fixture(script) => {
                command.arg(script);
            }
            Driver::Codex {
                executable,
                remaining,
            } => {
                if remaining
                    .try_update(
                        std::sync::atomic::Ordering::AcqRel,
                        std::sync::atomic::Ordering::Acquire,
                        |n| n.checked_sub(1),
                    )
                    .is_err()
                {
                    return Err(ProcessFailure::reclaimed("model_trial_budget_exhausted"));
                }
                command
                    .arg("master-codex-turn")
                    .env("SPECUS_MASTER_CODEX_BIN", executable)
                    .envs(
                        [
                            "PATH",
                            "LOCALAPPDATA",
                            "USERPROFILE",
                            "HOME",
                            "XDG_CACHE_HOME",
                            "XDG_RUNTIME_DIR",
                        ]
                        .into_iter()
                        .filter_map(|key| env::var_os(key).map(|value| (key, value))),
                    );
            }
        }
        command
            .arg(&result)
            .current_dir(directory.path())
            .env("TMPDIR", directory.path())
            .env("TMP", directory.path())
            .env("TEMP", directory.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        prepare_command(&mut command);
        let mut child = command
            .spawn()
            .map_err(|_| ProcessFailure::reclaimed("process_spawn_failed"))?;
        // The trusted simulator begins by reading stdin to EOF, which gives the
        // supervisor time to attach the process tree before the simulator acts.
        let tree = match ProcessTree::attach(&child) {
            Ok(tree) => tree,
            Err(_) => {
                fence();
                let _ = child.kill();
                let _ = wait_reclaimed(&mut child, None);
                let _ = directory.keep();
                return Err(ProcessFailure {
                    code: "process_guard_failed",
                    reclaimed: false,
                    diagnostics_truncated: false,
                });
            }
        };

        let workers = match Pipes::start(&mut child, input.to_vec()) {
            Ok(workers) => workers,
            Err(_) => {
                fence();
                let reclaimed = terminate_and_wait(&mut child, &tree);
                if !reclaimed {
                    let _ = directory.keep();
                }
                return Err(ProcessFailure {
                    code: "process_pipes_failed",
                    reclaimed,
                    diagnostics_truncated: false,
                });
            }
        };

        let status = loop {
            if Instant::now() >= deadline {
                fence();
                let reclaimed = terminate_and_wait(&mut child, &tree);
                let diagnostics_truncated = workers.diagnostics_truncated();
                if !reclaimed {
                    let _ = directory.keep();
                }
                return Err(ProcessFailure {
                    code: "process_timeout",
                    reclaimed,
                    diagnostics_truncated,
                });
            }
            match (child.try_wait(), tree.is_empty()) {
                (Ok(Some(status)), Ok(true)) if workers.finished() => break status,
                (Err(_), _) | (_, Err(_)) => {
                    fence();
                    let reclaimed = terminate_and_wait(&mut child, &tree);
                    let diagnostics_truncated = workers.diagnostics_truncated();
                    if !reclaimed {
                        let _ = directory.keep();
                    }
                    return Err(ProcessFailure {
                        code: "process_observation_failed",
                        reclaimed,
                        diagnostics_truncated,
                    });
                }
                _ => thread::sleep(
                    POLL_INTERVAL.min(deadline.saturating_duration_since(Instant::now())),
                ),
            }
        };
        let (input_ok, diagnostics_ok, diagnostics_truncated) = workers.finish();
        let failure = |code| ProcessFailure {
            code,
            reclaimed: true,
            diagnostics_truncated,
        };
        if !status.success() {
            return Err(failure(if status.code().is_some() {
                "process_exit_nonzero"
            } else {
                "process_exit_signal"
            }));
        }
        if !input_ok || !diagnostics_ok {
            return Err(failure("process_pipe_io_failed"));
        }
        let output = read_result(directory.path(), &result).map_err(failure)?;
        if Instant::now() >= deadline {
            fence();
            return Err(failure("process_timeout"));
        }
        if let Some(code)=managed_failure(&output){return Err(failure(code))}
        Ok(output)
    }
}

fn managed_failure(output:&[u8])->Option<&'static str>{
    let v:serde_json::Value=serde_json::from_slice(output).ok()?;
    let code=v.get("managed_failure")?.as_str()?;
    ["master_transport","master_setup","master_upstream","master_incomplete","master_shutdown",
     "master_rejected","master_missing_final","master_invalid_final","master_driver"]
        .into_iter().find(|s|*s==code)
}
#[test]
fn master_failure_closed_codes(){
    assert_eq!(managed_failure(br#"{"managed_failure":"master_transport"}"#),Some("master_transport"));
    assert_eq!(managed_failure(br#"{"managed_failure":"untrusted details"}"#),None);
    assert_eq!(managed_failure(br#"{"items":[]}"#),None);
}

fn fixed_file(path: &Path, label: &str) -> Result<PathBuf, String> {
    if !path.is_absolute() {
        return Err(format!("{label} must be an absolute path"));
    }
    let path = path
        .canonicalize()
        .map_err(|_| format!("{label} not available"))?;
    if !path.is_file() {
        return Err(format!("{label} is not a regular file"));
    }
    #[cfg(windows)]
    {
        use std::{
            ffi::OsString,
            os::windows::ffi::{OsStrExt, OsStringExt},
            path::{Component, Prefix},
        };
        // Node interprets the Windows extended path prefix differently when
        // locating its main script. Keep the canonical local path without it.
        match path.components().next() {
            Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::VerbatimDisk(_)) => {
                return Ok(OsString::from_wide(
                    &path.as_os_str().encode_wide().skip(4).collect::<Vec<_>>(),
                )
                .into());
            }
            Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_)) => {}
            _ => return Err(format!("{label} must be on a local drive")),
        }
    }
    Ok(path)
}

fn read_result(directory: &Path, path: &Path) -> Result<Vec<u8>, &'static str> {
    let metadata = path.symlink_metadata().map_err(|_| "result_missing")?;
    if !ordinary_file(&metadata) {
        return Err("result_not_regular");
    }
    let directory = directory.canonicalize().map_err(|_| "result_unreadable")?;
    let actual = path.canonicalize().map_err(|_| "result_unreadable")?;
    if actual.parent() != Some(directory.as_path()) {
        return Err("result_outside_turn");
    }
    if metadata.len() > RESULT_LIMIT as u64 {
        return Err("result_too_large");
    }
    let file = fs::File::open(actual).map_err(|_| "result_unreadable")?;
    let mut output = Vec::new();
    file.take(RESULT_LIMIT as u64 + 1)
        .read_to_end(&mut output)
        .map_err(|_| "result_unreadable")?;
    if output.len() > RESULT_LIMIT {
        return Err("result_too_large");
    }
    if output.is_empty() {
        return Err("result_missing");
    }
    Ok(output)
}

#[cfg(windows)]
fn ordinary_file(metadata: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const REPARSE_POINT: u32 = 0x400;
    metadata.file_type().is_file() && metadata.file_attributes() & REPARSE_POINT == 0
}

#[cfg(unix)]
fn ordinary_file(metadata: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    metadata.file_type().is_file() && metadata.nlink() == 1
}

struct Pipes {
    input: JoinHandle<io::Result<()>>,
    stdout: JoinHandle<io::Result<bool>>,
    stderr: JoinHandle<io::Result<bool>>,
}

impl Pipes {
    fn start(child: &mut Child, input: Vec<u8>) -> io::Result<Self> {
        let mut stdin = child.stdin.take().ok_or(io::ErrorKind::BrokenPipe)?;
        let stdout = child.stdout.take().ok_or(io::ErrorKind::BrokenPipe)?;
        let stderr = child.stderr.take().ok_or(io::ErrorKind::BrokenPipe)?;
        let stdout = thread::Builder::new().spawn(move || drain(stdout))?;
        let stderr = thread::Builder::new().spawn(move || drain(stderr))?;
        let input = thread::Builder::new().spawn(move || stdin.write_all(&input))?;
        Ok(Self {
            input,
            stdout,
            stderr,
        })
    }

    fn finished(&self) -> bool {
        self.input.is_finished() && self.stdout.is_finished() && self.stderr.is_finished()
    }

    fn diagnostics_truncated(self) -> bool {
        let stdout = self.stdout.is_finished() && matches!(self.stdout.join(), Ok(Ok(true)));
        let stderr = self.stderr.is_finished() && matches!(self.stderr.join(), Ok(Ok(true)));
        stdout || stderr
    }

    fn finish(self) -> (bool, bool, bool) {
        let input_ok = matches!(self.input.join(), Ok(Ok(())));
        let (stdout, stderr) = (self.stdout.join(), self.stderr.join());
        let diagnostics_ok = matches!(stdout, Ok(Ok(_))) && matches!(stderr, Ok(Ok(_)));
        let truncated = matches!(stdout, Ok(Ok(true))) || matches!(stderr, Ok(Ok(true)));
        (input_ok, diagnostics_ok, truncated)
    }
}

fn drain(mut pipe: impl Read) -> io::Result<bool> {
    // Only retain whether the stream crossed the cap. Child text can contain
    // the original message, so the coordinator never writes raw diagnostics.
    let mut total = 0;
    let mut buffer = [0; 8192];
    loop {
        let read = pipe.read(&mut buffer)?;
        if read == 0 {
            return Ok(total > DIAGNOSTIC_LIMIT);
        }
        total = (total + read).min(DIAGNOSTIC_LIMIT + 1);
    }
}

fn terminate_and_wait(child: &mut Child, tree: &ProcessTree) -> bool {
    let _ = tree.terminate();
    wait_reclaimed(child, Some(tree))
}

fn wait_reclaimed(child: &mut Child, tree: Option<&ProcessTree>) -> bool {
    let deadline = Instant::now() + RECOVERY_LIMIT;
    while Instant::now() < deadline {
        if child.try_wait().is_ok_and(|status| status.is_some())
            && tree.is_none_or(|tree| tree.is_empty().unwrap_or(false))
        {
            return true;
        }
        thread::sleep(POLL_INTERVAL);
    }
    false
}

#[cfg(windows)]
type ProcessTree = windows_job::Job;

#[cfg(windows)]
impl ProcessTree {
    fn is_empty(&self) -> io::Result<bool> {
        self.active_processes().map(|count| count == 0)
    }
}

#[cfg(windows)]
fn prepare_command(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
    command.creation_flags(CREATE_NO_WINDOW);
    for key in ["SystemRoot", "WINDIR"] {
        if let Some(value) = env::var_os(key) {
            command.env(key, value);
        }
    }
}

#[cfg(unix)]
struct ProcessTree(libc::pid_t);

#[cfg(unix)]
impl ProcessTree {
    fn attach(child: &Child) -> io::Result<Self> {
        let pid = libc::pid_t::try_from(child.id()).map_err(|_| io::ErrorKind::InvalidData)?;
        Ok(Self(pid))
    }

    fn terminate(&self) -> io::Result<()> {
        self.signal_group(libc::SIGKILL).map(drop)
    }

    fn is_empty(&self) -> io::Result<bool> {
        self.signal_group(0).map(|present| !present)
    }

    fn signal_group(&self, signal: libc::c_int) -> io::Result<bool> {
        // The child was started as the leader of its own process group.
        if unsafe { libc::kill(-self.0, signal) } == 0 {
            return Ok(true);
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ESRCH) {
            Ok(false)
        } else {
            Err(error)
        }
    }
}

#[cfg(unix)]
fn prepare_command(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    command.process_group(0);
}
