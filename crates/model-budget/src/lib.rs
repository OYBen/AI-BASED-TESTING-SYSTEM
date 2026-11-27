pub mod fixture;

use std::{path::Path, time::Duration};

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scope {
    pub project_id: String,
    pub purpose: String,
    pub model: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    pub id: String,
    pub scope: Scope,
    pub valid_from_unix_seconds: u64,
    pub valid_until_unix_seconds: u64,
    pub max_requests: u64,
    pub max_tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BudgetStatus {
    pub grant: Grant,
    pub requests: u64,
    /// Pending reservations count at their maximum. Settled ones count at measured usage.
    /// If frozen, an overrun is recorded separately and this amount stays capped.
    pub charged_tokens: u64,
    pub frozen: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReserveOutcome {
    /// After this commit, the caller may send once while the authorization remains valid.
    Created,
    /// The request key was previously reserved. Do not send again.
    Existing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Usage {
    Unknown,
    Measured(u64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reconciliation {
    Pending,
    Settled { tokens: u64 },
    OverLimit { tokens: u64 },
}

#[derive(Debug, Error)]
pub enum BudgetError {
    #[error("invalid budget input: {0}")]
    Invalid(&'static str),
    #[error("budget grant not found")]
    GrantNotFound,
    #[error("budget grant does not match this scope")]
    ScopeMismatch,
    #[error("grant ID is bound to a different grant specification")]
    GrantConflict,
    #[error("grant is inactive at the supplied time")]
    GrantInactive,
    #[error("grant is frozen after a measured overrun")]
    GrantFrozen,
    #[error("grant request or token capacity is exhausted")]
    Exhausted,
    #[error("request key is bound to a different grant or maximum")]
    ReservationConflict,
    #[error("reservation not found")]
    ReservationNotFound,
    #[error("reservation has a different measured usage")]
    UsageConflict,
    #[error("file-backed budget ledger could not enable SQLite WAL")]
    WalUnavailable,
    #[error("budget persistence failed")]
    Storage(#[from] rusqlite::Error),
}

pub struct BudgetStore {
    connection: Connection,
}

impl BudgetStore {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, BudgetError> {
        let path = path.as_ref();
        let connection = Connection::open(path)?;
        connection.busy_timeout(Duration::from_secs(5))?;
        connection.pragma_update(None, "foreign_keys", true)?;
        let mode: String =
            connection.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
        if path != Path::new(":memory:") && mode != "wal" {
            return Err(BudgetError::WalUnavailable);
        }
        connection.pragma_update(None, "synchronous", "FULL")?;
        connection.execute_batch(include_str!("schema.sql"))?;
        Ok(Self { connection })
    }

    /// Persist a previously authorized grant. An identical replay leaves counters untouched.
    pub fn create_grant(&mut self, grant: &Grant) -> Result<(), BudgetError> {
        validate_grant(grant)?;
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(existing) = load_grant(&transaction, &grant.id)? {
            if existing.grant != *grant {
                return Err(BudgetError::GrantConflict);
            }
            transaction.commit()?;
            return Ok(());
        }
        transaction.execute(
            "INSERT INTO model_budget_grants (
                id, project_id, purpose, model, valid_from, valid_until, max_requests, max_tokens
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                grant.id,
                grant.scope.project_id,
                grant.scope.purpose,
                grant.scope.model,
                grant.valid_from_unix_seconds,
                grant.valid_until_unix_seconds,
                grant.max_requests,
                grant.max_tokens,
            ],
        )?;
        transaction.commit()?;
        Ok(())
    }

    pub fn status(&self, grant_id: &str, scope: &Scope) -> Result<BudgetStatus, BudgetError> {
        scoped_grant(&self.connection, grant_id, scope)
    }

    /// `maximum_tokens` is a trusted upper bound on all billable tokens for one request.
    /// The transport supplies a stable request key and trusted time for the validity window.
    pub fn reserve(
        &mut self,
        grant_id: &str,
        scope: &Scope,
        request_key: &str,
        maximum_tokens: u64,
        now_unix_seconds: u64,
    ) -> Result<ReserveOutcome, BudgetError> {
        validate_key(request_key)?;
        validate_quantity(maximum_tokens, "maximum_tokens", false)?;
        validate_quantity(now_unix_seconds, "now_unix_seconds", true)?;
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let budget = scoped_grant(&transaction, grant_id, scope)?;
        if let Some(existing) = load_reservation(&transaction, scope, request_key)? {
            if existing.grant_id != grant_id || existing.reserved_tokens != maximum_tokens {
                return Err(BudgetError::ReservationConflict);
            }
            transaction.commit()?;
            return Ok(ReserveOutcome::Existing);
        }
        let grant = budget.grant;
        if now_unix_seconds < grant.valid_from_unix_seconds
            || now_unix_seconds >= grant.valid_until_unix_seconds
        {
            return Err(BudgetError::GrantInactive);
        }
        if budget.frozen {
            return Err(BudgetError::GrantFrozen);
        }
        if budget.requests >= grant.max_requests
            || maximum_tokens > grant.max_tokens - budget.charged_tokens
        {
            return Err(BudgetError::Exhausted);
        }
        transaction.execute(
            "INSERT INTO model_budget_reservations (
                project_id, purpose, model, request_key, grant_id, reserved_tokens
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                scope.project_id,
                scope.purpose,
                scope.model,
                request_key,
                grant_id,
                maximum_tokens,
            ],
        )?;
        transaction.execute(
            "UPDATE model_budget_grants
             SET requests = requests + 1, charged_tokens = charged_tokens + ?1 WHERE id = ?2",
            params![maximum_tokens, grant_id],
        )?;
        transaction.commit()?;
        Ok(ReserveOutcome::Created)
    }

    /// An unknown outcome leaves the original reservation charged. A trusted final measurement
    /// releases only unused tokens. The provider request count is never refunded.
    pub fn reconcile(
        &mut self,
        grant_id: &str,
        scope: &Scope,
        request_key: &str,
        usage: Usage,
    ) -> Result<Reconciliation, BudgetError> {
        validate_key(request_key)?;
        let transaction = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        scoped_grant(&transaction, grant_id, scope)?;
        let reservation = load_reservation(&transaction, scope, request_key)?
            .ok_or(BudgetError::ReservationNotFound)?;
        if reservation.grant_id != grant_id {
            return Err(BudgetError::ReservationConflict);
        }
        let Usage::Measured(tokens) = usage else {
            transaction.commit()?;
            return Ok(reservation.reconciliation());
        };
        validate_quantity(tokens, "measured_tokens", true)?;
        if let Some(known) = reservation.actual_tokens {
            if known != tokens {
                return Err(BudgetError::UsageConflict);
            }
            transaction.commit()?;
            return Ok(reservation.reconciliation());
        }
        transaction.execute(
            "UPDATE model_budget_reservations SET actual_tokens = ?1
             WHERE project_id = ?2 AND purpose = ?3 AND model = ?4 AND request_key = ?5",
            params![
                tokens,
                scope.project_id,
                scope.purpose,
                scope.model,
                request_key
            ],
        )?;
        let result = if tokens > reservation.reserved_tokens {
            transaction.execute(
                "UPDATE model_budget_grants SET frozen = 1 WHERE id = ?1",
                [grant_id],
            )?;
            Reconciliation::OverLimit { tokens }
        } else {
            transaction.execute(
                "UPDATE model_budget_grants SET charged_tokens = charged_tokens - ?1 WHERE id = ?2",
                params![reservation.reserved_tokens - tokens, grant_id],
            )?;
            Reconciliation::Settled { tokens }
        };
        transaction.commit()?;
        Ok(result)
    }
}

struct Reservation {
    grant_id: String,
    reserved_tokens: u64,
    actual_tokens: Option<u64>,
}

impl Reservation {
    fn reconciliation(&self) -> Reconciliation {
        match self.actual_tokens {
            Some(tokens) if tokens > self.reserved_tokens => Reconciliation::OverLimit { tokens },
            Some(tokens) => Reconciliation::Settled { tokens },
            None => Reconciliation::Pending,
        }
    }
}

fn validate_grant(grant: &Grant) -> Result<(), BudgetError> {
    for value in [
        &grant.id,
        &grant.scope.project_id,
        &grant.scope.purpose,
        &grant.scope.model,
    ] {
        validate_key(value)?;
    }
    validate_quantity(grant.valid_from_unix_seconds, "valid_from", true)?;
    validate_quantity(grant.valid_until_unix_seconds, "valid_until", false)?;
    validate_quantity(grant.max_requests, "max_requests", false)?;
    validate_quantity(grant.max_tokens, "max_tokens", false)?;
    if grant.valid_from_unix_seconds >= grant.valid_until_unix_seconds {
        return Err(BudgetError::Invalid("validity window"));
    }
    Ok(())
}

fn validate_key(value: &str) -> Result<(), BudgetError> {
    if value.is_empty()
        || value.len() > 256
        || value.trim() != value
        || value.chars().any(char::is_control)
    {
        return Err(BudgetError::Invalid("identifier"));
    }
    Ok(())
}

fn validate_quantity(
    value: u64,
    field: &'static str,
    zero_allowed: bool,
) -> Result<(), BudgetError> {
    if i64::try_from(value).is_err() || (!zero_allowed && value == 0) {
        return Err(BudgetError::Invalid(field));
    }
    Ok(())
}

fn scoped_grant(
    connection: &Connection,
    id: &str,
    scope: &Scope,
) -> Result<BudgetStatus, BudgetError> {
    let budget = load_grant(connection, id)?.ok_or(BudgetError::GrantNotFound)?;
    if budget.grant.scope != *scope {
        return Err(BudgetError::ScopeMismatch);
    }
    Ok(budget)
}

fn load_grant(connection: &Connection, id: &str) -> rusqlite::Result<Option<BudgetStatus>> {
    connection
        .query_row(
            "SELECT project_id, purpose, model, valid_from, valid_until, max_requests, max_tokens,
                    requests, charged_tokens, frozen FROM model_budget_grants WHERE id = ?1",
            [id],
            |row| {
                Ok(BudgetStatus {
                    grant: Grant {
                        id: id.into(),
                        scope: Scope {
                            project_id: row.get(0)?,
                            purpose: row.get(1)?,
                            model: row.get(2)?,
                        },
                        valid_from_unix_seconds: row.get(3)?,
                        valid_until_unix_seconds: row.get(4)?,
                        max_requests: row.get(5)?,
                        max_tokens: row.get(6)?,
                    },
                    requests: row.get(7)?,
                    charged_tokens: row.get(8)?,
                    frozen: row.get(9)?,
                })
            },
        )
        .optional()
}

fn load_reservation(
    connection: &Connection,
    scope: &Scope,
    request_key: &str,
) -> rusqlite::Result<Option<Reservation>> {
    connection
        .query_row(
            "SELECT grant_id, reserved_tokens, actual_tokens FROM model_budget_reservations
             WHERE project_id = ?1 AND purpose = ?2 AND model = ?3 AND request_key = ?4",
            params![scope.project_id, scope.purpose, scope.model, request_key],
            |row| {
                Ok(Reservation {
                    grant_id: row.get(0)?,
                    reserved_tokens: row.get(1)?,
                    actual_tokens: row.get(2)?,
                })
            },
        )
        .optional()
}
