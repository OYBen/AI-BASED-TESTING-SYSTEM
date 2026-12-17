use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::Value;

use super::Store;
use crate::{
    evidence,
    group_delivery_api::Progress,
    human_api::{AuditEntry, HumanAction, HumanActor},
    inspector::SoftAlert,
    model::{AttemptHistory, Error, Evidence, StopReceipt, Task},
    plan_api::Plan,
    repeat_api::RepeatQuality,
    review_api::Review,
    store::{defects::Defect, delivery::Delivery},
    work_control_api::Current,
};

#[derive(Serialize)]
pub(crate) struct Workbench {
    actor: Actor,
    source: Source,
    task: TaskView,
    plan: Option<Plan>,
    children: Vec<TaskView>,
    demand_delivery: Option<Progress>,
    demand_deliveries: Vec<Delivery>,
    projection: Value,
    origin_intake: Option<Value>,
    evidence_drawer: Value,
}

#[derive(Serialize)]
struct Actor {
    id: String,
    role: String,
    can_control: bool,
    can_clarify: bool,
    can_accept: bool,
}

#[derive(Serialize)]
struct Source {
    task_id: i64,
    channel: String,
    external_id: String,
}

#[derive(Serialize)]
struct TaskView {
    task: Task,
    expectation: Option<String>,
    control: Current,
    stop_receipt: Option<StopReceipt>,
    inspector_alerts: Vec<SoftAlert>,
    repeat_quality: Option<RepeatQuality>,
    attempts: Vec<AttemptHistory>,
    reviews: Vec<ReviewView>,
    defects: Vec<Defect>,
    deliveries: Vec<Delivery>,
    audit: Vec<AuditEntry>,
}

#[derive(Serialize)]
struct ReviewView {
    review: Review,
    auditor_attempt: Option<AttemptHistory>,
    report: Option<ReportView>,
}

#[derive(Serialize)]
struct ReportView {
    outbox_event_id: i64,
    document: Option<Value>,
}

impl Store {
    pub(crate) fn workbench_evidence(
        &self,
        task: i64,
        attempt: i64,
        digest: &str,
    ) -> Result<Vec<u8>, Error> {
        if !evidence::valid_digest(digest) {
            return Err(Error::BadRequest("evidence digest is invalid"));
        }
        let (references, size): (String, i64) = self
            .db
            .query_row(
                "SELECT a.evidence, u.size_bytes FROM attempts a JOIN evidence_uploads u
             ON u.attempt_id = a.id AND u.digest = ?3
             WHERE a.id = ?2 AND a.task_id = ?1 AND a.status = 'submitted'",
                params![task, attempt, digest],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .ok_or(Error::NotFound)?;
        let references: Vec<Evidence> = serde_json::from_str(&references)?;
        let selected = references
            .iter()
            .find(|entry| entry.digest == digest)
            .ok_or(Error::NotFound)?;
        let size = usize::try_from(size)
            .map_err(|_| Error::Internal("invalid registered evidence size".into()))?;
        evidence::read(&self.evidence_dir, attempt, selected, size)
    }

    pub(crate) fn workbench(
        &mut self,
        id: i64,
        actor: &HumanActor,
        now: i64,
    ) -> Result<Workbench, Error> {
        let task = self.get(id)?;
        let project = task.project_id.clone();
        let source = source(&self.db, id, &project)?;
        let plan = present(self.plan(source.task_id, None))?;
        let child_ids = plan.iter().flat_map(|plan| {
            plan.items
                .iter()
                .filter_map(|item| item.worker_task_id)
                .chain(plan.followup_leader_task_id)
                .filter(|child| *child != id)
        });
        let role = actor.role();
        let can_read_report = HumanAction::ReviewRead.allows(role);
        let demand_delivery = present(self.demand_progress(source.task_id))?;
        let additional = demand_delivery.iter().flat_map(|group| {
            group.items.iter().filter_map(|item| {
                (item.current_task_id != item.source_task_id && item.current_task_id != id)
                    .then_some(item.current_task_id)
            })
        });
        let children = child_ids
            .chain(additional)
            .map(|child| {
                let child = self.get(child)?;
                same_project(&child, &project)?;
                self.workbench_task(child, can_read_report, now)
            })
            .collect::<Result<_, Error>>()?;
        let demand_deliveries = if id != source.task_id && demand_delivery.is_some() {
            self.workbench_deliveries(source.task_id, &project, now)?
        } else {
            Vec::new()
        };
        let task_objective = task.objective.clone();
        let task_view = self.workbench_task(task, can_read_report, now)?;
        let raw_assignee = (task_view.control.state == "manual")
            .then_some(task_view.control.decided_by.as_deref())
            .flatten();
        let projection = super::object_projection::project_task_summary(
            &self.db,
            id,
            &task_objective,
            raw_assignee,
            now,
        )?;
        let actor_id = actor.actor_id();
        let superadmin = super::workbench_accounts::browser_system_authority(actor_id);
        let origin_intake = super::object_projection::project_origin_intake(
            &self.db,
            id,
            actor_id,
            superadmin,
            self.conversation_body_enabled,
            now,
        )?;
        let latest_generation = task_view.attempts.iter().map(|a| a.generation).max();
        let evidence_drawer = serde_json::json!({
            "attempts_count": task_view.attempts.len(),
            "latest_generation": latest_generation,
            "deliveries_count": task_view.deliveries.len(),
            "inspector_alerts_count": task_view.inspector_alerts.len(),
            "reviews_count": task_view.reviews.len(),
            "defects_count": task_view.defects.len(),
            "public_id": projection["public_id"],
            "display_code": projection["display_code"],
            "origin_case": projection["origin_case"],
        });
        Ok(Workbench {
            actor: Actor {
                id: actor_id.into(),
                role: role.into(),
                can_control: HumanAction::Control.allows(role),
                can_clarify: HumanAction::Plan.allows(role),
                can_accept: HumanAction::Acceptance.allows(role),
            },
            source,
            task: task_view,
            plan,
            children,
            demand_delivery,
            demand_deliveries,
            projection,
            origin_intake,
            evidence_drawer,
        })
    }

    fn workbench_task(
        &mut self,
        task: Task,
        can_read_report: bool,
        now: i64,
    ) -> Result<TaskView, Error> {
        let id = task.id;
        let project = task.project_id.as_str();
        let expectation =
            self.db
                .query_row("SELECT expectation FROM tasks WHERE id = ?1", [id], |row| {
                    row.get(0)
                })?;
        let review_ids = scoped_ids(
            &self.db,
            "SELECT id FROM reviews WHERE source_task_id = ?1 AND project_id = ?2 ORDER BY id",
            id,
            project,
        )?;
        let reviews = review_ids
            .into_iter()
            .map(|review| self.workbench_review(review, project, can_read_report))
            .collect::<Result<_, Error>>()?;
        let defect_ids = scoped_ids(
            &self.db,
            "SELECT id FROM product_defects WHERE source_task_id = ?1 AND project_id = ?2 ORDER BY id",
            id,
            project,
        )?;
        let defects = defect_ids
            .into_iter()
            .map(|defect| self.defect(defect))
            .collect::<Result<_, Error>>()?;
        let deliveries = self.workbench_deliveries(id, project, now)?;
        let control = self.execution_control(id)?;
        let stop_receipt = if let Some(attempt) = &control.attempt {
            let encoded: Option<String> = self.db.query_row(
                "SELECT stop_receipt FROM attempts WHERE id = ?1 AND task_id = ?2",
                params![attempt.attempt_id, id],
                |row| row.get(0),
            )?;
            encoded
                .map(|receipt| serde_json::from_str(&receipt))
                .transpose()?
        } else {
            None
        };
        Ok(TaskView {
            inspector_alerts: self.inspector_alerts(task.id)?,
            repeat_quality: present(self.repeat_quality(id))?,
            task,
            expectation,
            control,
            stop_receipt,
            attempts: self.history(id)?,
            reviews,
            defects,
            deliveries,
            audit: self.human_audit(id)?,
        })
    }

    fn workbench_review(
        &self,
        id: i64,
        project: &str,
        can_read_report: bool,
    ) -> Result<ReviewView, Error> {
        let review = self.review(id)?;
        same_project(&self.get(review.auditor_task_id)?, project)?;
        let auditor_attempt = if let Some(attempt) = review.auditor_attempt_id {
            self.history(review.auditor_task_id)?
                .into_iter()
                .find(|candidate| candidate.id == attempt)
        } else {
            None
        };
        let outbox_event_id = self
            .db
            .query_row(
                "SELECT outbox_event_id FROM report_snapshots WHERE review_id = ?1",
                [id],
                |row| row.get(0),
            )
            .optional()?;
        let report = if let Some(outbox_event_id) = outbox_event_id {
            let document = if can_read_report {
                Some(self.report_snapshot(id)?)
            } else {
                None
            };
            Some(ReportView {
                outbox_event_id,
                document,
            })
        } else {
            None
        };
        Ok(ReviewView {
            review,
            auditor_attempt,
            report,
        })
    }

    fn workbench_deliveries(
        &mut self,
        id: i64,
        project: &str,
        now: i64,
    ) -> Result<Vec<Delivery>, Error> {
        scoped_ids(
            &self.db,
            "SELECT d.id FROM outbox_deliveries d JOIN events e ON e.id = d.event_id
             JOIN tasks t ON t.id = e.task_id WHERE t.id = ?1 AND t.project_id = ?2 ORDER BY d.id",
            id,
            project,
        )?
        .into_iter()
        .map(|delivery| self.delivery(delivery, now))
        .collect()
    }
}

fn scoped_ids(db: &Connection, sql: &str, id: i64, project: &str) -> Result<Vec<i64>, Error> {
    let mut statement = db.prepare(sql)?;
    let rows = statement.query_map(params![id, project], |row| row.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn source(db: &Connection, id: i64, project: &str) -> Result<Source, Error> {
    Ok(db.query_row(
        "WITH RECURSIVE links(child_id, parent_id) AS (
             SELECT worker_task_id, task_id FROM leader_plan_items
             UNION SELECT leader_task_id, task_id FROM leader_plans WHERE leader_task_id != task_id
             UNION SELECT auditor_task_id, source_task_id FROM reviews
             UNION SELECT rework_task_id, source_task_id FROM reviews
             UNION SELECT followup_leader_task_id, task_id FROM leader_plan_clarifications
         ), lineage(id) AS (
             SELECT ?1 UNION SELECT parent.id FROM links l JOIN lineage ON l.child_id = lineage.id
             JOIN tasks parent ON parent.id = l.parent_id AND parent.project_id = ?2
         )
         SELECT t.id, t.source, t.external_id FROM tasks t JOIN lineage ON lineage.id = t.id
         WHERE t.project_id = ?2 ORDER BY t.id LIMIT 1",
        params![id, project],
        |row| {
            Ok(Source {
                task_id: row.get(0)?,
                channel: row.get(1)?,
                external_id: row.get(2)?,
            })
        },
    )?)
}

fn present<T>(result: Result<T, Error>) -> Result<Option<T>, Error> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(Error::NotFound) => Ok(None),
        Err(error) => Err(error),
    }
}

fn same_project(task: &Task, project: &str) -> Result<(), Error> {
    if task.project_id != project {
        return Err(Error::Forbidden(
            "workbench relationship is outside the authorized project",
        ));
    }
    Ok(())
}
