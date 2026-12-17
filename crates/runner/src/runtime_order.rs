use std::{
    collections::HashMap,
    io::{Read, Write},
    path::PathBuf,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    coordinator::{Coordinator, sha256},
    supervisor::AppServerContext,
};

pub(crate) const TOOL: &str = "specus_synthetic_order";
const FIXTURE: &str = include_str!("../fixtures/runtime-synthetic-order.py");
const LOOKUP: &str = r#"
import json, pathlib, sqlite3, sys
path = pathlib.Path(sys.argv[1]).resolve() / "synthetic-orders.sqlite3"
operation = sys.argv[2]
try:
    con = sqlite3.connect(path.as_uri() + "?mode=ro", uri=True, timeout=2)
    with con:
        row = con.execute("SELECT effect_reference FROM operations WHERE operation_id=?", (operation,)).fetchone()
    con.close()
    print(json.dumps({"outcome":"succeeded","operation_id":operation,"effect_reference":row[0]} if row else {"outcome":"unknown"}))
except sqlite3.Error:
    print('{"outcome":"unknown"}')
"#;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    resource_ref: i64,
    quantity: i64,
}

pub(crate) struct HostedOrder {
    coordinator: Coordinator,
    attempt: i64,
    generation: i64,
    resources: Vec<i64>,
    python: PathBuf,
    state_dir: PathBuf,
    calls: HashMap<String, (Value, bool)>,
}

impl HostedOrder {
    pub(crate) fn new(context: &AppServerContext<'_>) -> Option<Self> {
        if context.claim.role_id != "test-worker"
            || context.claim.runtime_order_resources.is_empty()
        {
            return None;
        }
        let coordinator = Coordinator::from_env().ok()?;
        if coordinator.runner_id() != context.runner_id {
            return None;
        }
        let python = PathBuf::from(std::env::var_os("RUNNER_RUNTIME_ORDER_PYTHON")?);
        let state_dir = PathBuf::from(std::env::var_os("RUNNER_RUNTIME_ORDER_STATE_DIR")?);
        if !python.is_absolute()
            || !python.is_file()
            || !state_dir.is_absolute()
            || !state_dir.is_dir()
        {
            return None;
        }
        Some(Self {
            coordinator,
            attempt: context.claim.attempt_id,
            generation: context.claim.generation,
            resources: context.claim.runtime_order_resources.clone(),
            python,
            state_dir,
            calls: HashMap::new(),
        })
    }

    pub(crate) fn catalog(&self) -> Value {
        json!(self.resources)
    }

    pub(crate) fn spec() -> Value {
        json!({"type":"function","name":TOOL,"description":"Create orders in an approved synthetic-only fixture resource.",
            "inputSchema":{"type":"object","required":["resource_ref","quantity"],"additionalProperties":false,
                "properties":{"resource_ref":{"type":"integer","minimum":1},"quantity":{"type":"integer","minimum":1,"maximum":50}}}})
    }

    fn order(&self, selection: Selection, operation: &str) -> crate::Result<Value> {
        let fence = json!({"runner_id":self.coordinator.runner_id(),"generation":self.generation,"role_id":"test-worker"});
        let decision=self.coordinator.runtime_order(self.attempt,"order",&json!({"schema_version":1,
            "fence":fence,"operation_id":operation,"host_request_ref":operation,"resource_ref":selection.resource_ref,
            "parameters":{"quantity":selection.quantity}}))?;
        if decision["decision"] != "allowed" {
            return Ok(decision);
        }
        let result = if decision["replayed"] == true {
            if !decision["outcome"].is_null() && decision["outcome"] != "unknown" {
                return Ok(decision);
            }
            let source_id = format!("attempt-{}-{operation}", self.attempt);
            let result = lookup_fixture(&self.python, &self.state_dir, &source_id)
                .unwrap_or_else(|_| json!({"outcome":"unknown"}));
            if result["outcome"] != "succeeded" {
                return Ok(
                    json!({"decision":decision["decision"],"outcome":"unknown","replayed":true,
                    "operation_id":operation}),
                );
            }
            result
        } else {
            self.execute(&decision["dispatch"])
                .unwrap_or_else(|_| json!({"outcome":"unknown"}))
        };
        self.coordinator.runtime_order(self.attempt,"order-report",&json!({"schema_version":1,
            "fence":fence,"operation_id":operation,"host_request_ref":operation,"event_id":operation,
            "outcome":result["outcome"],"effect_reference":result["effect_reference"]}))
    }

    fn execute(&self, dispatch: &Value) -> crate::Result<Value> {
        execute_fixture(&self.python, &self.state_dir, dispatch)
    }

    pub(crate) fn invoke(&mut self, params: &Value) -> (Value, Value) {
        let args = &params["arguments"];
        let call = params["callId"]
            .as_str()
            .filter(|id| !id.is_empty() && id.len() <= 256);
        let proof = call.map(|id| {
            sha256(
                serde_json::to_vec(&(&params["threadId"], &params["turnId"], id))
                    .expect("protocol references serialize")
                    .as_slice(),
            )
        });
        let result = match (
            serde_json::from_value::<Selection>(args.clone()),
            proof.as_deref(),
        ) {
            (Ok(s), Some(operation))
                if self.resources.contains(&s.resource_ref) && (1..=50).contains(&s.quantity) =>
            {
                self.order(s, operation)
                    .unwrap_or_else(|_| json!({"outcome":"unknown","operation_id":operation}))
            }
            _ => {
                json!({"outcome":"rejected","reason":"outside_registered_fixture_or_invalid_parameters"})
            }
        };
        let succeeded = result["outcome"] == "succeeded";
        if let Some(call) = call {
            self.calls
                .insert(call.to_string(), (args.clone(), succeeded));
        }
        let text = result.to_string();
        (
            json!({"success":succeeded,"contentItems":[{"type":"inputText","text":text}]}),
            json!({"host_request_ref":proof,"reply_sent":true,"receipt":result}),
        )
    }

    pub(crate) fn completed(&self, item: &Value) -> bool {
        item["id"]
            .as_str()
            .and_then(|id| self.calls.get(id))
            .is_some_and(|(args, success)| {
                args == &item["arguments"]
                    && *success == (item["success"] == true && item["status"] == "completed")
            })
    }
}

fn execute_fixture(
    python: &std::path::Path,
    state_dir: &std::path::Path,
    dispatch: &Value,
) -> crate::Result<Value> {
    let resource = dispatch["resource_ref"]
        .as_str()
        .filter(|s| s.starts_with("synthetic-"))
        .ok_or("missing synthetic dispatch resource")?;
    let project = dispatch["project_marker"]
        .as_str()
        .filter(|s| s.starts_with("synthetic-"))
        .ok_or("missing synthetic dispatch project")?;
    if dispatch["action_id"] != "fixture.order.create"
        || dispatch["environment_id"] != "local_synthetic"
    {
        return Err("invalid synthetic dispatch target".into());
    }
    let bytes = serde_json::to_vec(dispatch)?;
    let mut child = Command::new(python)
        .arg("-I")
        .arg("-c")
        .arg(FIXTURE)
        .arg("--state-dir")
        .arg(state_dir)
        .arg("--resource-ref")
        .arg(resource)
        .arg("--project-marker")
        .arg(project)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let sent = (|| -> crate::Result<()> {
        let mut input = child.stdin.take().ok_or("fixture stdin unavailable")?;
        input.write_all(&bytes)?;
        input.write_all(b"\n")?;
        Ok(())
    })();
    if let Err(error) = sent {
        let _ = child.kill();
        let _ = child.wait();
        return Err(error);
    }
    let result = finish_fixture(child)?;
    match result["outcome"].as_str() {
        Some("succeeded") if result["operation_id"] == dispatch["operation_id"] => Ok(result),
        Some("rejected" | "unknown") => Ok(result),
        _ => Err("synthetic fixture did not confirm the original operation".into()),
    }
}

fn lookup_fixture(
    python: &std::path::Path,
    state_dir: &std::path::Path,
    operation: &str,
) -> crate::Result<Value> {
    let child = Command::new(python)
        .arg("-I")
        .arg("-c")
        .arg(LOOKUP)
        .arg(state_dir)
        .arg(operation)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let result = finish_fixture(child)?;
    if result["outcome"] == "succeeded" && result["operation_id"] != operation {
        return Err("synthetic fixture lookup returned an unrelated operation".into());
    }
    Ok(result)
}

fn finish_fixture(mut child: std::process::Child) -> crate::Result<Value> {
    let result = (|| -> crate::Result<Value> {
        let deadline = Instant::now() + Duration::from_secs(8);
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if Instant::now() >= deadline {
                return Err("synthetic fixture response timed out".into());
            }
            thread::sleep(Duration::from_millis(20));
        };
        if !status.success() {
            return Err("synthetic fixture exited unsuccessfully".into());
        }
        let mut bytes = Vec::new();
        child
            .stdout
            .take()
            .ok_or("fixture stdout unavailable")?
            .take(4096)
            .read_to_end(&mut bytes)?;
        Ok(serde_json::from_slice(&bytes)?)
    })();
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires a configured local Python executable for the synthetic fixture"]
    fn runtime_order_fixture_has_read_only_reconciliation() {
        let python = PathBuf::from(std::env::var_os("RUNNER_RUNTIME_ORDER_PYTHON").unwrap());
        let root = tempfile::tempdir().unwrap();
        let request = json!({"action_id":"fixture.order.create","environment_id":"local_synthetic",
            "resource_ref":"synthetic-orders","project_marker":"synthetic-project","operation_id":"attempt-fixture-1","quantity":2});
        assert_eq!(
            lookup_fixture(&python, root.path(), "attempt-fixture-1").unwrap()["outcome"],
            "unknown"
        );
        let first = execute_fixture(&python, root.path(), &request).unwrap();
        assert_eq!(first["outcome"], "succeeded");
        let read = lookup_fixture(&python, root.path(), "attempt-fixture-1").unwrap();
        assert_eq!(read["effect_reference"], first["effect_reference"]);
        let mut altered = request.clone();
        altered["quantity"] = json!(3);
        assert_eq!(
            execute_fixture(&python, root.path(), &altered).unwrap()["outcome"],
            "rejected"
        );
        assert_eq!(
            execute_fixture(&python, root.path(), &request).unwrap()["replayed"],
            true
        );
        assert_eq!(
            lookup_fixture(&python, root.path(), "other").unwrap()["outcome"],
            "unknown"
        );
    }
}
