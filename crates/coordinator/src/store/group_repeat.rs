use std::collections::HashSet;

use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};
use serde::Deserialize;
use serde_json::Value;

use super::{Store, event, repeat, report, review};
use crate::{
    evidence::valid_digest,
    group_repeat_api::{CreateGroupRepeat, GroupRepeat, GroupRepeatMember},
    human_api::HumanActor,
    model::Error,
    repeat_api::{RepeatQuery, ReplayConclusion},
};

pub(super) struct FrozenArchive {
    pub(super) decision_id: i64,
    pub(super) demand_task_id: i64,
    pub(super) plan_version: i64,
    pub(super) report_digest: String,
    pub(super) project_id: String,
    pub(super) decided_at: i64,
    pub(super) document: Value,
}

struct FrozenMember {
    item_key: String,
    source_task_id: i64,
    review_id: i64,
    worker: repeat::FrozenSource,
    auditor_task_id: i64,
    auditor_attempt_id: i64,
    defects: Vec<i64>,
}

#[derive(Deserialize)]
struct ArchivedItem {
    item_key: String,
    source_task_id: i64,
    current_task_id: i64,
    review_id: i64,
    review: Value,
    defects: Vec<ArchivedDefect>,
}

#[derive(Deserialize)]
struct ArchivedDefect {
    id: i64,
    source_task_id: i64,
}

struct Schedule {
    id: i64,
    demand_task_id: i64,
    plan_version: i64,
    report_digest: String,
    project_id: String,
    plan_key: String,
    first_due_at: i64,
    interval_seconds: i64,
    overlap: String,
    created_at: i64,
}

impl Store {
    pub(crate) fn create_group_repeat(
        &mut self,
        demand_task_id: i64,
        request: CreateGroupRepeat,
        now: i64,
        actor: &HumanActor,
    ) -> Result<(GroupRepeat, bool), Error> {
        if actor.is_fixture() {
            return Err(Error::Forbidden(
                "group repeat creation requires a scoped project Acceptor",
            ));
        }
        let (digest, request) = request.into_schedule();
        repeat::validate_schedule(&request)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let frozen = archive(&tx, demand_task_id, &digest)?;
        let page = RepeatQuery {
            after_due_at: None,
            limit: Some(20),
        };
        let existing = tx
            .query_row(
                "SELECT id FROM group_repeat_plans WHERE demand_decision_id = ?1 AND plan_key = ?2",
                params![frozen.decision_id, request.plan_key],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(id) = existing {
            let group = read_group(&tx, id, &page, false)?;
            if group.first_due_at != request.first_due_at
                || group.interval_seconds != request.interval_seconds
                || group.overlap != request.overlap.as_str()
            {
                return Err(Error::Conflict(
                    "group repeat plan key is already bound to a different cadence",
                ));
            }
            return Ok((group, false));
        }
        let members = frozen.members(&tx)?;
        tx.execute(
            "INSERT INTO group_repeat_plans (demand_decision_id, plan_key, first_due_at, interval_seconds, overlap, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![frozen.decision_id, request.plan_key, request.first_due_at, request.interval_seconds, request.overlap.as_str(), now],
        )?;
        let group_id = tx.last_insert_rowid();
        for (ordinal, member) in members.into_iter().enumerate() {
            let internal_key = format!("group:{group_id}:{ordinal}");
            let ledger = repeat::insert_plan(
                &tx,
                member.review_id,
                &member.worker,
                &request,
                &internal_key,
                now,
            )?;
            tx.execute(
                "INSERT INTO group_repeat_members (group_plan_id, ordinal, item_key, source_task_id, auditor_task_id,
                                                    auditor_attempt_id, repeat_plan_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![group_id, ordinal as i64, member.item_key, member.source_task_id, member.auditor_task_id,
                        member.auditor_attempt_id, ledger.id],
            )?;
            for defect in member.defects {
                tx.execute("INSERT INTO group_repeat_member_defects (repeat_plan_id, defect_id) VALUES (?1, ?2)",
                    params![ledger.id, defect])?;
            }
        }
        event(
            &tx,
            frozen.demand_task_id,
            None,
            "group_repeat_created",
            now,
        )?;
        actor.record(&tx, frozen.demand_task_id, "group_repeat_create", now)?;
        let result = read_group(&tx, group_id, &page, false)?;
        tx.commit()?;
        Ok((result, true))
    }

    pub(crate) fn group_repeats(
        &self,
        demand_task_id: i64,
        page: &RepeatQuery,
        latest: bool,
    ) -> Result<Vec<GroupRepeat>, Error> {
        repeat::occurrence_bounds(page)?;
        let archived = archived_row(&self.db, demand_task_id, None)?;
        let mut query = self.db.prepare(
            "SELECT id FROM group_repeat_plans WHERE demand_decision_id = ?1 ORDER BY id",
        )?;
        let rows = query.query_map([archived.decision_id], |row| row.get(0))?;
        rows.map(|id| read_group(&self.db, id?, page, latest))
            .collect()
    }
}

pub(super) fn archive(
    db: &Connection,
    demand_task_id: i64,
    expected_digest: &str,
) -> Result<FrozenArchive, Error> {
    if !valid_digest(expected_digest) {
        return Err(Error::BadRequest(
            "group repeat requires a valid archived report digest",
        ));
    }
    let archived = archived_row(db, demand_task_id, Some(expected_digest))?;
    if archived.document["schema_version"] != 2
        || archived.document["report_type"] != "group_demand"
        || archived.document["project_id"] != archived.project_id
        || archived.document["source_task_id"] != demand_task_id
        || archived.document["plan_version"] != archived.plan_version
        || archived.document["accepted_at"] != archived.decided_at
        || archived.document["report_digest"] != archived.report_digest
    {
        return Err(Error::Conflict(
            "archived demand report identity is inconsistent",
        ));
    }
    let mut draft = archived.document.clone();
    let fields = draft
        .as_object_mut()
        .ok_or(Error::Conflict("invalid archived demand report"))?;
    for field in [
        "outbox_event_id",
        "report_digest",
        "acceptance_version",
        "acceptance_note",
        "acceptor_id",
        "accepted_at",
    ] {
        fields.remove(field);
    }
    if report::identity(&draft)? != expected_digest {
        return Err(Error::Conflict(
            "archived demand report differs from its accepted digest",
        ));
    }
    Ok(archived)
}

fn archived_row(
    db: &Connection,
    demand_task_id: i64,
    report_digest: Option<&str>,
) -> Result<FrozenArchive, Error> {
    let row = db
        .query_row(
            "SELECT d.id, d.plan_version, d.report_digest, t.project_id, d.decided_at, d.document
         FROM demand_delivery_decisions d JOIN tasks t ON t.id = d.task_id
         WHERE d.task_id = ?1 AND d.decision = 'archive' AND (?2 IS NULL OR d.report_digest = ?2)
         ORDER BY d.plan_version DESC, d.id DESC LIMIT 1",
            params![demand_task_id, report_digest],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get::<_, String>(5)?,
                ))
            },
        )
        .optional()?
        .ok_or(Error::Conflict("an archived demand report is required"))?;
    Ok(FrozenArchive {
        decision_id: row.0,
        demand_task_id,
        plan_version: row.1,
        report_digest: row.2,
        project_id: row.3,
        decided_at: row.4,
        document: serde_json::from_str(&row.5)?,
    })
}

impl FrozenArchive {
    fn members(&self, db: &Connection) -> Result<Vec<FrozenMember>, Error> {
        let items: Vec<ArchivedItem> = serde_json::from_value(self.document["items"].clone())
            .map_err(|_| {
                Error::Conflict("archived demand does not contain a valid ordered work recipe")
            })?;
        let mut query = db.prepare(
            "SELECT item_key, worker_task_id FROM leader_plan_items
             WHERE task_id = ?1 AND version = ?2 ORDER BY ordinal",
        )?;
        let rows = query.query_map(params![self.demand_task_id, self.plan_version], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })?;
        let expected = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        if items.is_empty() || items.len() != expected.len() {
            return Err(Error::Conflict(
                "archived recipe does not contain the complete accepted plan",
            ));
        }
        let mut seen = HashSet::new();
        items
            .into_iter()
            .zip(expected)
            .map(|(item, (key, task_id))| {
                if item.item_key != key
                    || item.source_task_id != task_id
                    || !seen.insert(item.review_id)
                {
                    return Err(Error::Conflict(
                        "archived repeat recipe does not match the ordered accepted plan",
                    ));
                }
                self.member(db, item)
            })
            .collect()
    }

    fn member(&self, db: &Connection, item: ArchivedItem) -> Result<FrozenMember, Error> {
        let retained = review::read_review(db, item.review_id)?;
        if retained.source_task_id != item.current_task_id
            || retained.project_id != self.project_id
            || retained.decision.as_deref() != Some("approve")
            || !same_branch(
                db,
                &self.project_id,
                item.current_task_id,
                item.source_task_id,
            )?
        {
            return Err(Error::Conflict(
                "archived repeat review does not match the project and work branch",
            ));
        }
        let worker = &item.review["worker"];
        let objective = worker["objective"]
            .as_str()
            .ok_or(Error::Conflict("archive predates frozen repeat objective"))?;
        let expectation = worker["expectation"].as_str().ok_or(Error::Conflict(
            "archive predates frozen repeat expectation",
        ))?;
        let (runner_id, retained_objective, retained_expectation): (String, String, String) = db
            .query_row(
                "SELECT a.runner_id, t.objective, t.expectation
             FROM attempts a JOIN tasks t ON t.id = a.task_id WHERE a.id = ?1 AND t.id = ?2",
                params![retained.source_attempt_id, retained.source_task_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?;
        let mut expected = report::draft(db, &retained)?;
        expected["worker"]["objective"] = Value::String(retained_objective);
        expected["worker"]["expectation"] = Value::String(retained_expectation);
        if item.review != expected
            || worker["role_id"] != "test-worker"
            || item.review["auditor"]["role_id"] != "test-auditor"
            || item.review["auditor"]["task_id"] != retained.auditor_task_id
        {
            return Err(Error::Conflict(
                "archived Worker or Auditor evidence references have changed",
            ));
        }
        let auditor_attempt_id = retained
            .auditor_attempt_id
            .ok_or(Error::Conflict("archived review lacks an Auditor attempt"))?;
        let mut defects = Vec::with_capacity(item.defects.len());
        for defect in item.defects {
            let matches = db.query_row(
                "SELECT EXISTS (SELECT 1 FROM product_defects WHERE id = ?1 AND source_task_id = ?2 AND project_id = ?3)",
                params![defect.id, defect.source_task_id, self.project_id],
                |row| row.get::<_, bool>(0),
            )?;
            if !matches
                || !same_branch(
                    db,
                    &self.project_id,
                    item.current_task_id,
                    defect.source_task_id,
                )?
            {
                return Err(Error::Conflict(
                    "archived defect is outside its repeat branch and project",
                ));
            }
            defects.push(defect.id);
        }
        Ok(FrozenMember {
            item_key: item.item_key,
            source_task_id: item.source_task_id,
            review_id: item.review_id,
            auditor_task_id: retained.auditor_task_id,
            auditor_attempt_id,
            defects,
            worker: repeat::FrozenSource {
                project_id: self.project_id.clone(),
                task_id: retained.source_task_id,
                attempt_id: retained.source_attempt_id,
                runner_id,
                workspace_id: retained.source_workspace_id,
                outcome: retained.source_outcome,
                accepted_at: self.decided_at,
                objective: objective.to_owned(),
                expectation: expectation.to_owned(),
                manifest: serde_json::to_string(&worker["manifest"])?,
            },
        })
    }
}

pub(super) fn same_branch(
    db: &Connection,
    project: &str,
    leaf: i64,
    ancestor: i64,
) -> Result<bool, Error> {
    Ok(db.query_row(
        "WITH RECURSIVE ancestry(id) AS (
             SELECT ?1 UNION SELECT r.source_task_id FROM reviews r JOIN ancestry a ON a.id = r.rework_task_id
             WHERE r.project_id = ?3
         ) SELECT EXISTS (SELECT 1 FROM ancestry WHERE id = ?2)",
        params![leaf, ancestor, project],
        |row| row.get(0),
    )?)
}

fn read_group(
    db: &Connection,
    id: i64,
    page: &RepeatQuery,
    latest: bool,
) -> Result<GroupRepeat, Error> {
    let schedule = db.query_row(
        "SELECT p.id, d.task_id, d.plan_version, d.report_digest, t.project_id, p.plan_key, p.first_due_at,
                p.interval_seconds, p.overlap, p.created_at
         FROM group_repeat_plans p JOIN demand_delivery_decisions d ON d.id = p.demand_decision_id
         JOIN tasks t ON t.id = d.task_id WHERE p.id = ?1",
        [id],
        |row| Ok(Schedule {
            id: row.get(0)?, demand_task_id: row.get(1)?, plan_version: row.get(2)?, report_digest: row.get(3)?,
            project_id: row.get(4)?, plan_key: row.get(5)?, first_due_at: row.get(6)?, interval_seconds: row.get(7)?,
            overlap: row.get(8)?, created_at: row.get(9)?,
        }),
    )?;
    let mut query = db.prepare(
        "SELECT item_key, source_task_id, auditor_task_id, auditor_attempt_id, repeat_plan_id
         FROM group_repeat_members WHERE group_plan_id = ?1 ORDER BY ordinal",
    )?;
    let members = query
        .query_and_then([id], |row| read_member(db, row, page, latest))?
        .collect::<Result<Vec<_>, Error>>()?;
    Ok(GroupRepeat {
        id: schedule.id,
        demand_task_id: schedule.demand_task_id,
        plan_version: schedule.plan_version,
        report_digest: schedule.report_digest,
        project_id: schedule.project_id,
        plan_key: schedule.plan_key,
        first_due_at: schedule.first_due_at,
        interval_seconds: schedule.interval_seconds,
        overlap: schedule.overlap,
        created_at: schedule.created_at,
        members,
    })
}

fn read_member(
    db: &Connection,
    row: &Row<'_>,
    page: &RepeatQuery,
    latest: bool,
) -> Result<GroupRepeatMember, Error> {
    let plan_id = row.get(4)?;
    let latest_replay = db.query_row(
        "SELECT a.task_id, a.id, o.due_at, a.outcome
         FROM repeat_occurrences o JOIN attempts a ON a.task_id = o.repeat_task_id
         WHERE o.plan_id = ?1 AND o.state = 'issued' AND a.status = 'submitted' AND a.outcome IS NOT NULL
         ORDER BY o.due_at DESC, a.generation DESC LIMIT 1",
        [plan_id],
        |row| Ok(ReplayConclusion { task_id: row.get(0)?, attempt_id: row.get(1)?, due_at: row.get(2)?, outcome: row.get(3)? }),
    ).optional()?;
    Ok(GroupRepeatMember {
        item_key: row.get(0)?,
        source_task_id: row.get(1)?,
        auditor_task_id: row.get(2)?,
        auditor_attempt_id: row.get(3)?,
        repeat_plan: repeat::read_plan(db, plan_id)?,
        occurrences: repeat::read_occurrences(db, plan_id, page, latest)?,
        latest_replay,
    })
}
