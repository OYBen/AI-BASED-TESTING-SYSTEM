use crate::{
    Result,
    coordinator::{Coordinator, sha256},
    supervisor::AppServerContext,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    thread,
    time::{Duration, Instant},
};
pub(crate) const TOOL: &str = "specus_fixture_key_value";
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Call {
    value: i64,
}
pub(crate) struct HostedFixture {
    coordinator: Coordinator,
    attempt: i64,
    generation: i64,
    resource: i64,
    calls: HashMap<String, (Value, bool)>,
}
impl HostedFixture {
    pub(crate) fn new(context: &AppServerContext<'_>) -> Option<Self> {
        if !context.claim.runtime_fixture_tool || context.claim.role_id != "test-worker" {
            return None;
        }
        let scope = context.claim.tool_scope.as_ref()?;
        if scope.tool_id != "fixture-key-value" || scope.tool_version != "1" {
            return None;
        }
        let coordinator = Coordinator::from_env().ok()?;
        if coordinator.runner_id() != context.runner_id {
            return None;
        }
        Some(Self {
            coordinator,
            attempt: context.claim.attempt_id,
            generation: context.claim.generation,
            resource: scope.resource_id,
            calls: HashMap::new(),
        })
    }
    pub(crate) fn spec() -> Value {
        json!({"type":"function","name":TOOL,"description":"Request one value write against the already frozen local key-value fixture. Requires its original project approval.",
            "inputSchema":{"type":"object","required":["value"],"additionalProperties":false,"properties":{"value":{"type":"integer"}}}})
    }
    pub(crate) fn invoke(
        &mut self,
        params: &Value,
        lease: &mut impl FnMut() -> Result<i64>,
    ) -> (Value, Value) {
        let call = params["callId"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 256);
        let args = &params["arguments"];
        let receipt = call
            .zip(serde_json::from_value::<Call>(args.clone()).ok())
            .map(|(call, request)| {
                let key = sha256(
                    &serde_json::to_vec(&(&params["threadId"], &params["turnId"], call))
                        .unwrap_or_default(),
                );
                self.run(&key, request.value, lease)
                    .unwrap_or_else(|_| json!({"outcome":"unknown","operation_id":key}))
            })
            .unwrap_or_else(|| json!({"outcome":"rejected"}));
        let success = receipt["outcome"] == "succeeded";
        if let Some(call) = call {
            self.calls.insert(call.to_owned(), (args.clone(), success));
        }
        (
            json!({"success":success,"contentItems":[{"type":"inputText","text":receipt.to_string()}]}),
            json!({"call_id":call,"receipt":receipt}),
        )
    }
    fn run(&self, key: &str, value: i64, lease: &mut impl FnMut() -> Result<i64>) -> Result<Value> {
        let fence = json!({"runner_id":self.coordinator.runner_id(),"generation":self.generation,"role_id":"test-worker"});
        let mut payload = fence.clone();
        for (name, value) in [
            ("operation_id", json!(key)),
            ("tool_id", json!("fixture-key-value")),
            ("tool_version", json!("1")),
            ("resource_id", json!(self.resource)),
            ("value", json!(value)),
        ] {
            payload[name] = value;
        }
        let mut receipt = self
            .coordinator
            .runtime_fixture(self.attempt, None, &payload)?;
        let cutoff = Instant::now() + Duration::from_secs(50);
        while matches!(
            receipt["state"].as_str(),
            Some("awaiting_decision" | "approved")
        ) {
            if Instant::now() >= cutoff {
                return Ok(json!({"outcome":"unknown","request_id":receipt["request_id"]}));
            }
            lease()?;
            thread::sleep(Duration::from_millis(200));
            receipt = self
                .coordinator
                .runtime_fixture(self.attempt, Some(key), &fence)?;
        }
        Ok(receipt)
    }
    pub(crate) fn complete(&self, item: &Value) -> bool {
        item["id"]
            .as_str()
            .and_then(|id| self.calls.get(id))
            .is_some_and(|(args, success)| {
                args == &item["arguments"]
                    && *success == (item["status"] == "completed" && item["success"] == true)
            })
    }
}
