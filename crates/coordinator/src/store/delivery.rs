use rusqlite::{Connection, OptionalExtension, Params, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{
    Store, valid_text,
    workspace_auth::require_workspace_permission,
    workspace_business_duties::{BusinessDutyTarget, consume_business_duty, require_business_duty},
    workspace_memberships::is_authoritative,
    workspace_scope::{WorkspaceScope, task_scope},
};
use crate::model::Error;

const DELIVERY_LEASE_SECONDS: i64 = 60;

#[derive(Clone, Copy, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Channel {
    Dingtalk,
    Tapd,
}

impl Channel {
    pub(super) fn key(self) -> &'static str {
        match self {
            Self::Dingtalk => "dingtalk",
            Self::Tapd => "tapd",
        }
    }
    fn from_key(key: &str) -> Result<Self, Error> {
        match key {
            "dingtalk" => Ok(Self::Dingtalk),
            "tapd" => Ok(Self::Tapd),
            _ => Err(Error::Conflict("unsupported delivery channel")),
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
    project_id: Option<String>,
    channel: String,
    destination_ref: String,
    state: String,
    generation: i64,
    deadline: Option<i64>,
    external_reference: Option<String>,
    detail: Option<String>,
    updated_at: i64,
}

#[derive(Serialize)]
pub(crate) struct RetryPreview {
    delivery_id: i64,
    task_id: i64,
    generation: i64,
    channel: String,
    destination: String,
    state: String,
}

const SCOPED_REPORT_EVENT: &str = "SELECT o.id FROM outbox o JOIN events e ON e.id=o.id
    JOIN task_scopes s ON s.task_id=e.task_id
    WHERE EXISTS(SELECT 1 FROM report_snapshots r WHERE r.outbox_event_id=o.id)
       OR EXISTS(SELECT 1 FROM demand_delivery_decisions g
                 WHERE g.outbox_event_id=o.id AND g.decision='archive')";

fn is_scoped_report(db: &Connection, event_id: i64) -> Result<bool, Error> {
    let query = format!("SELECT EXISTS(SELECT 1 FROM ({SCOPED_REPORT_EVENT}) WHERE id=?1)");
    Ok(db.query_row(&query, [event_id], |row| row.get(0))?)
}

fn valid_destination_ref(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"-_.:".contains(&byte))
}

fn canonical_destination(channel: Channel, reference: &str) -> Result<(), Error> {
    let segment = |value: &str| !value.is_empty()
        && value.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte));
    if !valid_destination_ref(reference) {
        return Err(Error::BadRequest("invalid destination reference"));
    }
    let fields: Vec<_> = reference.split(':').collect();
    let valid = match (channel, fields.as_slice()) {
        (Channel::Dingtalk, ["document" | "panel", id]) => segment(id),
        (Channel::Tapd, ["tapd", "story", workspace, story]) => segment(workspace) && segment(story),
        _ => false,
    };
    if valid { Ok(()) } else { Err(Error::BadRequest("a canonical channel destination is required")) }
}

struct FrozenPayload {
    task_id: i64,
    snapshot_kind: String,
    snapshot_id: i64,
    digest: String,
    scope: WorkspaceScope,
}

fn frozen_payload(db: &Connection, outbox_id: i64) -> Result<FrozenPayload, Error> {
    let (task_id, snapshot_kind, snapshot_id, document, attempt): (i64, String, i64, String, Option<i64>) =
        db.query_row(
            "SELECT e.task_id,'review',s.review_id,s.document,r.source_attempt_id
             FROM outbox o JOIN events e ON e.id=o.id
             JOIN report_snapshots s ON s.outbox_event_id=o.id
             JOIN reviews r ON r.id=s.review_id AND r.source_task_id=e.task_id AND r.status='archived'
             WHERE o.id=?1
             UNION ALL
             SELECT e.task_id,'group',g.id,g.document,NULL
             FROM outbox o JOIN events e ON e.id=o.id
             JOIN demand_delivery_decisions g ON g.outbox_event_id=o.id AND g.task_id=e.task_id AND g.decision='archive'
             WHERE o.id=?1",
            [outbox_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
        ).optional()?.ok_or(Error::NotFound)?;
    let scope = task_scope(db, task_id)?.ok_or(Error::NotFound)?;
    if let Some(attempt) = attempt {
        if super::workspace_direct::evidence_scope(db, task_id, attempt)? != scope {
            return Err(Error::Conflict("the archived report belongs to a historical scope"));
        }
    } else if scope.scope_version != 1 {
        return Err(Error::Conflict("the group report has no matching frozen scope"));
    }
    let digest = crate::evidence::digest(document.as_bytes());
    Ok(FrozenPayload {task_id, snapshot_kind, snapshot_id, digest, scope})
}

pub(super) fn delivery_duty_target(
    db: &Connection, outbox_id: i64, channel: Channel, destination: &str,
) -> Result<BusinessDutyTarget, Error> {
    canonical_destination(channel,destination)?;
    let payload = frozen_payload(db,outbox_id)?;
    let already_queued: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM outbox_deliveries WHERE event_id=?1 AND channel=?2 AND destination_ref=?3)",
        params![outbox_id,channel.key(),destination], |row| row.get(0),
    )?;
    if already_queued {
        return Err(Error::Conflict("this report is already queued for the destination"));
    }
    let binding = json!({"outbox":outbox_id,"task":payload.task_id,"snapshot_kind":payload.snapshot_kind,
        "snapshot_id":payload.snapshot_id,"payload_digest":payload.digest,"scope":payload.scope,
        "channel":channel.key(),"destination":destination,"generation":0,"state":"not_queued"});
    Ok(BusinessDutyTarget {
        task_id:payload.task_id, object_kind:"delivery_outbox",object_id:outbox_id,
        binding_digest:crate::evidence::digest(&serde_json::to_vec(&binding)?),
    })
}

pub(super) fn retry_delivery_duty_target(
    db: &Connection, delivery_id: i64,
) -> Result<BusinessDutyTarget, Error> {
    let (outbox_id, channel, destination, state, generation): (i64, String, String, String, i64) =
        db.query_row(
            "SELECT event_id,channel,destination_ref,state,generation FROM outbox_deliveries WHERE id=?1",
            [delivery_id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
        ).optional()?.ok_or(Error::NotFound)?;
    canonical_destination(Channel::from_key(&channel)?,&destination)?;
    if state != "failed" || generation < 1 {
        return Err(Error::Conflict("retry requires a known failed delivery; reconcile unknown outcomes first"));
    }
    let receipt: (i64, String) = db.query_row(
        "SELECT id,detail FROM outbox_delivery_events
         WHERE delivery_id=?1 AND generation=?2 AND state='failed' AND detail IS NOT NULL
         ORDER BY id DESC LIMIT 1",
        params![delivery_id,generation], |row| Ok((row.get(0)?,row.get(1)?)),
    ).optional()?.ok_or(Error::Conflict("there is no confirmed failure receipt for this generation"))?;
    let payload = frozen_payload(db,outbox_id)?;
    let binding = json!({"delivery":delivery_id,"outbox":outbox_id,"task":payload.task_id,
        "snapshot_kind":payload.snapshot_kind,"snapshot_id":payload.snapshot_id,"payload_digest":payload.digest,
        "scope":payload.scope,"channel":channel,"destination":destination,"generation":generation,
        "state":state,"receipt_id":receipt.0,"receipt_digest":crate::evidence::digest(receipt.1.as_bytes())});
    Ok(BusinessDutyTarget {
        task_id:payload.task_id,object_kind:"delivery",object_id:delivery_id,
        binding_digest:crate::evidence::digest(&serde_json::to_vec(&binding)?),
    })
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

fn queued_retry(tx: &Transaction<'_>, id: i64, now: i64) -> Result<Delivery, Error> {
    tx.execute("UPDATE outbox_deliveries SET state='pending', detail='project retry requested', updated_at=?1 WHERE id=?2",
        params![now,id])?;
    let queued = find(tx, "d.id=?1", [id])?;
    record(tx,&queued)?;
    Ok(queued)
}

fn enqueue_delivery(
    tx: &Transaction<'_>, event_id: i64, request: &Enqueue, now: i64,
) -> Result<(Delivery,bool), Error> {
    let created = tx.execute(
        "INSERT INTO outbox_deliveries (event_id, channel, destination_ref, state, updated_at)
         SELECT id, ?2, ?3, 'pending', ?4 FROM outbox WHERE id=?1
         ON CONFLICT (event_id, channel, destination_ref) DO NOTHING",
        params![event_id,request.channel.key(),request.destination_ref,now],
    )? == 1;
    let delivery = find(tx, "d.event_id=?1 AND d.channel=?2 AND d.destination_ref=?3",
        params![event_id,request.channel.key(),request.destination_ref])?;
    if created { record(tx,&delivery)?; }
    Ok((delivery,created))
}

fn require_payload_read(db: &Connection, actor: &str, task: i64) -> Result<(), Error> {
    let scope = task_scope(db, task)?.ok_or(Error::NotFound)?;
    require_workspace_permission(
        db, actor, "workspace.report.archived.read", &scope.workspace_id,
        scope.delivery_project_id.as_deref(), "task", &task.to_string(),
    )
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
        if is_authoritative(&tx)? && is_scoped_report(&tx,current.event_id)? {
            return Err(Error::Forbidden("a named workspace duty must authorize this report retry"));
        }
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
        let queued = queued_retry(&tx,id,now)?;
        super::event(&tx, current.task_id, None, "delivery_retry_requested", now)?;
        actor.record(&tx, current.task_id, "delivery_retry_requested", now)?;
        tx.commit()?;
        Ok(queued)
    }

    pub(crate) fn authorized_report_retry_preview(
        &mut self, id: i64, principal: &str, now: i64,
    ) -> Result<RetryPreview, Error> {
        let tx = self.db.transaction_with_behavior(TransactionBehavior::Deferred)?;
        if !is_authoritative(&tx)? {
            return Err(Error::Forbidden("workspace authority is required"));
        }
        let current = find(&tx, "d.id=?1", [id])?;
        require_payload_read(&tx, principal, current.task_id)?;
        let target = retry_delivery_duty_target(&tx, id)?;
        require_business_duty(&tx, principal, "workspace.delivery.retry", &target, now)?;
        Ok(RetryPreview {
            delivery_id: current.id,
            task_id: current.task_id,
            generation: current.generation,
            channel: current.channel,
            destination: current.destination_ref,
            state: current.state,
        })
    }

    pub(crate) fn retry_authorized_report_delivery(
        &mut self, id: i64, expected_generation: i64, principal: &str, now: i64,
    ) -> Result<Delivery, Error> {
        let tx = self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !is_authoritative(&tx)? {
            return Err(Error::Forbidden("workspace authority is required"));
        }
        expire(&tx,now)?;
        let current = find(&tx,"d.id=?1",[id])?;
        require_payload_read(&tx, principal, current.task_id)?;
        if current.generation != expected_generation {
            return Err(Error::Conflict("delivery generation changed"));
        }
        let target = retry_delivery_duty_target(&tx,id)?;
        let duty = require_business_duty(&tx,principal,"workspace.delivery.retry",&target,now)?;
        let queued = queued_retry(&tx,id,now)?;
        consume_business_duty(&tx,duty,now)?;
        tx.commit()?;
        Ok(queued)
    }

    pub(crate) fn schedule_authorized_report_delivery(
        &mut self, event_id: i64, request: Enqueue, principal: &str, now: i64,
    ) -> Result<Delivery, Error> {
        let tx = self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !is_authoritative(&tx)? {
            return Err(Error::Forbidden("workspace authority is required"));
        }
        let task: i64 = tx.query_row(
            "SELECT e.task_id FROM outbox o JOIN events e ON e.id=o.id WHERE o.id=?1",
            [event_id], |row| row.get(0),
        ).optional()?.ok_or(Error::NotFound)?;
        require_payload_read(&tx, principal, task)?;
        let target = delivery_duty_target(&tx,event_id,request.channel,&request.destination_ref)?;
        let duty = require_business_duty(&tx,principal,"workspace.delivery.send",&target,now)?;
        let (delivery,created) = enqueue_delivery(&tx,event_id,&request,now)?;
        if !created { return Err(Error::Conflict("this report is already queued for the destination")); }
        consume_business_duty(&tx,duty,now)?;
        tx.commit()?;
        Ok(delivery)
    }

    pub(crate) fn schedule_delivery(
        &mut self, event_id: i64, request: Enqueue, now: i64,
    ) -> Result<(Delivery, bool), Error> {
        if !valid_destination_ref(&request.destination_ref) {
            return Err(Error::BadRequest("invalid destination reference"));
        }
        let tx = self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if is_authoritative(&tx)? && is_scoped_report(&tx,event_id)? {
            let delivery = find(&tx,
                "d.event_id=?1 AND d.channel=?2 AND d.destination_ref=?3",
                params![event_id,request.channel.key(),request.destination_ref],
            ).map_err(|error| match error {
                Error::NotFound => Error::Forbidden("a named workspace duty must authorize this report destination"),
                other => other,
            })?;
            // Existing adapter prerequisite checks revisit the idempotency key to read it.
            // Only the authenticated Workbench action may create this row.
            tx.commit()?;
            return Ok((delivery,false));
        }
        let scheduled = enqueue_delivery(&tx,event_id,&request,now)?;
        tx.commit()?;
        Ok(scheduled)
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
        let scoped = is_authoritative(&tx)?;
        let ids = {
            let query = format!(
                "SELECT id FROM outbox_deliveries WHERE channel=?1 AND id>?2
                 AND (state='pending' OR (state='failed' AND (NOT ?4 OR event_id NOT IN ({SCOPED_REPORT_EVENT}))))
                 ORDER BY id LIMIT ?3",
            );
            let mut statement = tx.prepare(&query)?;
            statement
                .query_map(params![queue.channel.key(),after,limit,scoped], |row| {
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
        let scoped = is_authoritative(&tx)?;
        let query = format!(
            "UPDATE outbox_deliveries SET state='dispatching', generation=generation+1,
                    deadline=?3, detail=NULL, external_reference=NULL, updated_at=?4
             WHERE id=?1 AND channel=?2
               AND NOT EXISTS(SELECT 1 FROM events e JOIN task_lifecycle_holds h ON h.task_id=e.task_id
                              WHERE e.id=outbox_deliveries.event_id)
               AND (state='pending' OR (state='failed' AND (NOT ?5 OR event_id NOT IN ({SCOPED_REPORT_EVENT}))))",
        );
        let changed = tx.execute(&query,
            params![id,request.channel.key(),now+DELIVERY_LEASE_SECONDS,now,scoped],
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

    pub(crate) fn record_human_reconciliation(
        &mut self,
        id: i64,
        mut request: Report,
        actor_id: &str,
        now: i64,
    ) -> Result<Delivery, Error> {
        if !valid_text(&request.detail, 1_500) || matches!(request.state, ResultState::Unknown) {
            return Err(Error::BadRequest(
                "a confirmed result and reconciliation evidence are required",
            ));
        }
        request.detail = format!("[{actor_id}] {}", request.detail);
        self.report_delivery(id, request, true, now)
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
        if current.generation != request.generation || current.channel != request.channel.key() {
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
