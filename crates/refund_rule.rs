use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RefundAssertion {
    pub(crate) scenario: String,
    pub(crate) refund_id: String,
    pub(crate) order_id: String,
    pub(crate) amount_minor: i64,
    pub(crate) currency: String,
    pub(crate) status: String,
}

impl RefundAssertion {
    pub(crate) fn valid(&self) -> bool {
        matches!(self.scenario.as_str(), "normal" | "violation" | "missing")
            && identifier(&self.refund_id)
            && identifier(&self.order_id)
            && identifier(&self.status)
            && self.amount_minor >= 0
            && self.currency.len() == 3
            && self.currency.bytes().all(|byte| byte.is_ascii_uppercase())
    }

    pub(crate) fn same_target(&self, other: &Self) -> bool {
        self.scenario == other.scenario
            && self.refund_id == other.refund_id
            && self.order_id == other.order_id
    }
}

fn identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FormalRuleBasis {
    pub(crate) version: u32,
    pub(crate) task_id: i64,
    pub(crate) change_key: String,
    pub(crate) basis_version: String,
    pub(crate) basis_reference: String,
    pub(crate) source_review_id: i64,
    pub(crate) source_task_id: i64,
    pub(crate) source_attempt_id: i64,
    pub(crate) source_demand_task_id: Option<i64>,
    pub(crate) source_plan_version: Option<i64>,
    pub(crate) source_report_digest: Option<String>,
    pub(crate) item_key: Option<String>,
    pub(crate) original_expectation: String,
    pub(crate) new_expectation: String,
    pub(crate) assertion_sha256: Option<String>,
    pub(crate) release_manifest_sha256: String,
}

// Existing untagged refund assertions and the explicit versioned API form share one Worker shape.
pub(crate) fn assertion(raw: &str) -> Result<Option<RefundAssertion>, &'static str> {
    let mut value: Value = match serde_json::from_str(raw) {
        Ok(value) => value,
        Err(_) if raw.trim_start().starts_with('{') => {
            return Err("malformed business assertion JSON");
        }
        Err(_) => return Ok(None),
    };
    let Some(object) = value.as_object_mut() else {
        return Ok(None);
    };
    if object.get("kind").and_then(Value::as_str) == Some("refund_assertion") {
        object.remove("kind");
    } else if object.contains_key("kind")
        || !["scenario", "refund_id", "order_id", "amount_minor"]
            .iter()
            .any(|field| object.contains_key(*field))
    {
        return Ok(None);
    }
    let result: RefundAssertion =
        serde_json::from_value(value).map_err(|_| "invalid refund assertion fields")?;
    if !result.valid() {
        return Err("invalid refund assertion values");
    }
    Ok(Some(result))
}
