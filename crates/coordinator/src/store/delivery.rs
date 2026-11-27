use rusqlite::{OptionalExtension, Params, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use super::{Store, valid_text};
use crate::model::Error;

const DELIVERY_LEASE_SECONDS: i64 = 60;

#[derive(Clone, Copy, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Channel {
    Dingtalk,
    Tapd,
}

impl Channel {
    fn as_str(self) -> &'static str {
        match self {
            Self::Dingtalk => "dingtalk",
            Self::Tapd => "tapd",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Enqueue {
    channel: Channel,
    destination_ref: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Claim {
    channel: Channel,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Queue {
    channel: Channel,
    after: Option<i64>,
    limit: Option<u16>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ResultState {
    Unknown,
    Delivered,
    Failed,
}

impl ResultState {
    fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Delivered => "delivered",
            Self::Failed => "failed",
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Report {
    channel: Channel,
    generation: i64,
    state: ResultState,
    detail: String,
    external_reference: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct Delivery {
    id: i64,
    event_id: i64,
    pub(crate) task_id: i64,
    project_id: String,
    channel: String,
    destination_ref: String,
    state: String,
    generation: i64,
    deadline: Option<i64>,
    external_reference: Option<String>,
    detail: Option<String>,
    updated_at: i64,
}

fn find(tx: &Transaction<'_>, predicate: &str, parameters: impl Params) -> Result<Delivery, Error> {
    let query = format!(
        "SELECT d.id, d.event_id, e.task_id, t.project_id, d.channel, d.destination_ref,
                d.state, d.generation, d.deadline, d.external_reference, d.detail, d.updated_at
         FROM outbox_deliveries d JOIN events e ON e.id = d.event_id
         JOIN tasks t ON t.id = e.task_id WHERE {predicate}"
    );
    tx.query_row(&query, parameters, |row| {
        Ok(Delivery {
            id: row.get(0)?,
            event_id: row.get(1)?,
            task_id: row.get(2)?,
            project_id: row.get(3)?,
            channel: row.get(4)?,
            destination_ref: row.get(5)?,
            state: row.get(6)?,
            generation: row.get(7)?,
            deadline: row.get(8)?,
            external_reference: row.get(9)?,
            detail: row.get(10)?,
            updated_at: row.get(11)?,
        })
    })
    .optional()?
    .ok_or(Error::NotFound)
}

fn record(tx: &Transaction<'_>, delivery: &Delivery) -> Result<(), Error> {
    tx.execute(
        "INSERT INTO outbox_delivery_events
         (delivery_id, generation, state, detail, external_reference, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            delivery.id, delivery.generation, delivery.state, delivery.detail,
            delivery.external_reference, delivery.updated_at,
        ],
    )?;
    Ok(())
}

fn expire(tx: &Transaction<'_>, now: i64) -> Result<(), Error> {
    let reason = "dispatch lease expired without a receipt";
    tx.execute(
        "INSERT INTO outbox_delivery_events (delivery_id, generation, state, detail, at)
         SELECT id, generation, 'unknown', ?1, ?2 FROM outbox_deliveries
         WHERE state = 'dispatching' AND deadline <= ?2",
        params![reason, now],
    )?;
    tx.execute(
        "UPDATE outbox_deliveries SET state = 'unknown', deadline = NULL, detail = ?1, updated_at = ?2
         WHERE state = 'dispatching' AND deadline <= ?2",
        params![reason, now],
    )?;
    Ok(())
}

impl Store {
    pub(crate) fn request_delivery_retry(
        &mut self,
        id: i64,
        expected_generation: i64,
        now: i64,
        actor: &crate::human_api::HumanActor,
    ) -> Result<Delivery, Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        expire(&tx, now)?;
        let current = find(&tx, "d.id = ?1", [id])?;
        if current.generation != expected_generation {
            return Err(Error::Conflict("delivery generation changed"));
        }
        if current.state == "pending"
            && current.detail.as_deref() == Some("project retry requested")
        {
            return Ok(current);
        }
        if current.state != "failed" {
            return Err(Error::Conflict(
                "retry requires a known failed delivery; reconcile unknown outcomes first",
            ));
        }
        tx.execute("UPDATE outbox_deliveries SET state = 'pending', detail = 'project retry requested', updated_at = ?1 WHERE id = ?2",
            params![now, id])?;
        let queued = find(&tx, "d.id = ?1", [id])?;
        record(&tx, &queued)?;
        super::event(&tx, current.task_id, None, "delivery_retry_requested", now)?;
        actor.record(&tx, current.task_id, "delivery_retry_requested", now)?;
        tx.commit()?;
        Ok(queued)
    }

    pub(crate) fn schedule_delivery(
        &mut self,
        event_id: i64,
        request: Enqueue,
        now: i64,
    ) -> Result<(Delivery, bool), Error> {
        if request.destination_ref.is_empty()
            || request.destination_ref.len() > 128
            || !request
                .destination_ref
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_.:".contains(&byte))
        {
            return Err(Error::BadRequest("invalid destination reference"));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let key = params![event_id, request.channel.as_str(), request.destination_ref];
        let created = tx.execute(
            "INSERT INTO outbox_deliveries (event_id, channel, destination_ref, state, updated_at)
             SELECT id, ?2, ?3, 'pending', ?4 FROM outbox WHERE id = ?1
             ON CONFLICT (event_id, channel, destination_ref) DO NOTHING",
            params![
                event_id,
                request.channel.as_str(),
                request.destination_ref,
                now
            ],
        )? == 1;
        let delivery = find(
            &tx,
            "d.event_id = ?1 AND d.channel = ?2 AND d.destination_ref = ?3",
            key,
        )?;
        if created {
            record(&tx, &delivery)?;
        }
        tx.commit()?;
        Ok((delivery, created))
    }

    pub(crate) fn delivery(&mut self, id: i64, now: i64) -> Result<Delivery, Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        expire(&tx, now)?;
        let found = find(&tx, "d.id = ?1", [id])?;
        tx.commit()?;
        Ok(found)
    }

    pub(crate) fn delivery_queue(
        &mut self,
        queue: Queue,
        now: i64,
    ) -> Result<Vec<Delivery>, Error> {
        let after = queue.after.unwrap_or(0);
        let limit = queue.limit.unwrap_or(50);
        if after < 0 || !(1..=100).contains(&limit) {
            return Err(Error::BadRequest("invalid delivery queue page"));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        expire(&tx, now)?;
        let ids = {
            let mut statement = tx.prepare(
                "SELECT id FROM outbox_deliveries WHERE channel = ?1 AND id > ?2
                 AND state IN ('pending', 'failed') ORDER BY id LIMIT ?3",
            )?;
            statement
                .query_map(params![queue.channel.as_str(), after, limit], |row| {
                    row.get::<_, i64>(0)
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        let deliveries = ids
            .into_iter()
            .map(|id| find(&tx, "d.id = ?1", [id]))
            .collect::<Result<Vec<_>, _>>()?;
        tx.commit()?;
        Ok(deliveries)
    }

    pub(crate) fn claim_delivery(
        &mut self,
        id: i64,
        request: Claim,
        now: i64,
    ) -> Result<Delivery, Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        expire(&tx, now)?;
        let changed = tx.execute(
            "UPDATE outbox_deliveries SET state = 'dispatching', generation = generation + 1,
                    deadline = ?3, detail = NULL, external_reference = NULL, updated_at = ?4
             WHERE id = ?1 AND channel = ?2 AND state IN ('pending', 'failed')",
            params![
                id,
                request.channel.as_str(),
                now + DELIVERY_LEASE_SECONDS,
                now
            ],
        )?;
        let found = find(&tx, "d.id = ?1", [id])?;
        if changed == 0 {
            tx.commit()?;
            return Err(Error::Conflict(
                "delivery cannot be claimed in its current state or channel",
            ));
        }
        record(&tx, &found)?;
        tx.commit()?;
        Ok(found)
    }

    pub(crate) fn report_delivery(
        &mut self,
        id: i64,
        request: Report,
        reconcile: bool,
        now: i64,
    ) -> Result<Delivery, Error> {
        if request.generation < 1
            || !valid_text(&request.detail, 2_048)
            || match (&request.state, &request.external_reference) {
                (ResultState::Delivered, Some(reference)) => !valid_text(reference, 512),
                (ResultState::Delivered, None) | (_, Some(_)) => true,
                _ => false,
            }
        {
            return Err(Error::BadRequest("invalid delivery receipt"));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        expire(&tx, now)?;
        let current = find(&tx, "d.id = ?1", [id])?;
        if current.generation != request.generation || current.channel != request.channel.as_str() {
            tx.commit()?;
            return Err(Error::Conflict(
                "delivery receipt belongs to a stale generation or wrong channel",
            ));
        }
        let state = request.state.as_str();
        if current.state == state
            && current.detail.as_deref() == Some(request.detail.as_str())
            && current.external_reference == request.external_reference
        {
            tx.commit()?;
            return Ok(current);
        }
        let accepted = if reconcile {
            current.state == "unknown" && !matches!(request.state, ResultState::Unknown)
        } else {
            current.state == "dispatching"
        };
        if !accepted {
            tx.commit()?;
            return Err(Error::Conflict(
                "delivery receipt requires an active claim or explicit reconciliation",
            ));
        }
        tx.execute(
            "UPDATE outbox_deliveries SET state = ?2, deadline = NULL, external_reference = ?3,
                    detail = ?4, updated_at = ?5 WHERE id = ?1",
            params![id, state, request.external_reference, request.detail, now],
        )?;
        let found = find(&tx, "d.id = ?1", [id])?;
        record(&tx, &found)?;
        tx.commit()?;
        Ok(found)
    }
}
