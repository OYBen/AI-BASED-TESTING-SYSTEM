#![cfg(windows)]

use std::{
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};

use serde_json::json;

#[allow(dead_code)]
#[path = "../src/execution_node_wire.rs"]
mod wire;

#[test]
fn offline_enrollment_child_runs_script_and_independent_handle_observes_exit() {
    let executable = Path::new(env!("CARGO_BIN_EXE_runner"));
    let mut child = Command::new(executable)
        .arg("enrollment-validation-child")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let pid = child.id();
    let observation = wire::ProcessHandle::open(pid).unwrap();
    let identity = observation.identity(pid).unwrap();
    assert_eq!(identity.pid, pid);
    assert!(identity.created_filetime.parse::<u64>().unwrap() > 0);
    assert!(observation.wait(Duration::ZERO).unwrap().is_none());
    let browser = std::env::var_os("SPECUS_VALIDATION_SCRIPT_ROOT").is_some();
    let codex = std::env::var_os("SPECUS_TEST_CODEX_PROBE").is_some();
    let mut capabilities = vec!["script"];
    if browser {
        capabilities.push("browser");
    }
    if codex {
        capabilities.push("codex");
    }
    let mut stdin = child.stdin.take().unwrap();
    write!(
        stdin,
        "{}",
        json!({"challenge":"2f".repeat(24),"capabilities":capabilities})
    )
    .unwrap();
    drop(stdin);
    let observed = observation.wait(Duration::from_secs(25)).unwrap();
    if observed.is_none() {
        let _ = child.kill();
    }
    assert_eq!(observed, Some(0));
    let output = BufReader::new(child.stdout.take().unwrap())
        .lines()
        .next()
        .unwrap()
        .unwrap();
    assert!(child.wait().unwrap().success());
    let proof: serde_json::Value = serde_json::from_str(&output).unwrap();
    assert_eq!(proof["script"], true);
    if browser {
        assert_eq!(proof["browser"], true);
    }
    if codex {
        assert_eq!(proof["codex"], true);
    }
}
