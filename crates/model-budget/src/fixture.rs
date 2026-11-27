//! HTTP transport for the deterministic loopback budget fixture.
//!
//! The fixture's usage ceiling applies only to its local test contract.

use std::{io::Read, net::SocketAddr, time::Duration};

use reqwest::{StatusCode, Url, blocking::Client, redirect::Policy};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::{BudgetError, BudgetStore, Reconciliation, ReserveOutcome, Scope, Usage};

pub const FIXTURE_MODEL: &str = "budget-fixture-v1";
pub const FIXTURE_MAX_TOTAL_TOKENS: u64 = 12;
const FIXTURE_PATH: &str = "/v1/budget-fixture";
const MAX_REPLY_BYTES: u64 = 4_096;

#[derive(Debug, Error)]
pub enum FixtureError {
    #[error("fixture transport requires a literal loopback address and a nonzero port")]
    InvalidEndpoint,
    #[error("fixture transport only accepts the deterministic fixture model scope")]
    InvalidModel,
    #[error("could not initialize the local fixture HTTP client")]
    Client(#[source] reqwest::Error),
    #[error(transparent)]
    Budget(#[from] BudgetError),
    #[error("request is already reserved and will not be sent again")]
    AlreadyReserved,
    #[error("fixture response has no trusted final usage; the reservation remains charged")]
    UsageUnknown,
    #[error("fixture reported {tokens} tokens above the reserved ceiling; grant frozen")]
    MeasuredOverLimit { tokens: u64 },
}

pub struct FixtureTransport {
    endpoint: Url,
    client: Client,
    grant_id: String,
    scope: Scope,
}

impl FixtureTransport {
    /// `address` comes from trusted fixture startup, never from a request.
    pub fn new(address: SocketAddr, grant_id: String, scope: Scope) -> Result<Self, FixtureError> {
        if !address.ip().is_loopback() || address.port() == 0 {
            return Err(FixtureError::InvalidEndpoint);
        }
        if scope.model != FIXTURE_MODEL {
            return Err(FixtureError::InvalidModel);
        }
        let endpoint = Url::parse(&format!("http://{address}{FIXTURE_PATH}"))
            .map_err(|_| FixtureError::InvalidEndpoint)?;
        let client = Client::builder()
            .no_proxy()
            .redirect(Policy::none())
            .retry(reqwest::retry::never())
            .http1_only()
            .pool_max_idle_per_host(0)
            .timeout(Duration::from_secs(2))
            .build()
            .map_err(FixtureError::Client)?;
        Ok(Self {
            endpoint,
            client,
            grant_id,
            scope,
        })
    }

    /// Sends the fixed fixture operation at most once per scoped key. The clock
    /// is provided by the trusted caller, separately from request data.
    pub fn call(
        &self,
        store: &mut BudgetStore,
        request_key: &str,
        mut trusted_clock: impl FnMut() -> u64,
    ) -> Result<u64, FixtureError> {
        let reservation = store.reserve(
            &self.grant_id,
            &self.scope,
            request_key,
            FIXTURE_MAX_TOTAL_TOKENS,
            trusted_clock(),
        )?;
        if reservation != ReserveOutcome::Created {
            return Err(FixtureError::AlreadyReserved);
        }

        let status = store.status(&self.grant_id, &self.scope)?;
        let now = trusted_clock();
        let invalid = if status.frozen {
            Some(BudgetError::GrantFrozen)
        } else if now < status.grant.valid_from_unix_seconds
            || now >= status.grant.valid_until_unix_seconds
        {
            Some(BudgetError::GrantInactive)
        } else {
            None
        };
        if let Some(error) = invalid {
            // The transport itself knows nothing was sent. Zero usage releases
            // tokens, while the original request key and request charge remain.
            store.reconcile(&self.grant_id, &self.scope, request_key, Usage::Measured(0))?;
            return Err(error.into());
        }

        let usage = self
            .reported_usage(request_key)
            .map_or(Usage::Unknown, Usage::Measured);
        match store.reconcile(&self.grant_id, &self.scope, request_key, usage)? {
            Reconciliation::Settled { tokens } => Ok(tokens),
            Reconciliation::Pending => Err(FixtureError::UsageUnknown),
            Reconciliation::OverLimit { tokens } => Err(FixtureError::MeasuredOverLimit { tokens }),
        }
    }

    fn reported_usage(&self, request_key: &str) -> Option<u64> {
        let request = FixtureRequest {
            request_key,
            model: FIXTURE_MODEL,
            max_billable_tokens: FIXTURE_MAX_TOTAL_TOKENS,
        };
        let response = self
            .client
            .post(self.endpoint.clone())
            .json(&request)
            .send()
            .ok()?;
        if response.status() != StatusCode::OK {
            return None;
        }
        let mut body = Vec::new();
        response
            .take(MAX_REPLY_BYTES + 1)
            .read_to_end(&mut body)
            .ok()?;
        if u64::try_from(body.len()).ok()? > MAX_REPLY_BYTES {
            return None;
        }
        let report: FixtureReport = serde_json::from_slice(&body).ok()?;
        if report.request_key != request_key
            || report.model != FIXTURE_MODEL
            || i64::try_from(report.usage.total_tokens).is_err()
        {
            return None;
        }
        Some(report.usage.total_tokens)
    }
}

#[derive(Serialize)]
struct FixtureRequest<'a> {
    request_key: &'a str,
    model: &'static str,
    max_billable_tokens: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FixtureReport {
    request_key: String,
    model: String,
    usage: FixtureUsage,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FixtureUsage {
    total_tokens: u64,
}
