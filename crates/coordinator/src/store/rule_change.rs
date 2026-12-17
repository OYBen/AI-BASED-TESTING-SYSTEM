use rusqlite::{Connection, OptionalExtension, Row, Transaction, TransactionBehavior, params};

use crate::{
    human_api::HumanActor,
    model::{Error, RoleId},
    refund_rule::{FormalRuleBasis, assertion},
    rule_change_api::{CreateRuleChange, RuleChange},
};

use super::{Store, event, valid_text};

#[path = "grouped_rule_change.rs"]
mod grouped;

pub(super) const INTERNAL_SOURCE: &str = "coordinator-formal-rule-change";

const SELECT_CHANGE: &str =
    "SELECT r.id, r.source_task_id, r.source_attempt_id, c.change_key, c.new_basis_version,
            c.new_basis_reference, c.original_expectation, c.new_expectation, c.reason,
            c.authorized_by, c.authorized_at, c.new_task_id, t.status
     FROM formal_rule_changes c JOIN reviews r ON r.id = c.source_review_id
     JOIN tasks t ON t.id = c.new_task_id AND t.project_id = r.project_id";

impl Store {
    pub(crate) fn create_rule_change(
        &mut self,
        review_id: i64,
        input: CreateRuleChange,
        now: i64,
        actor: &HumanActor,
    ) -> Result<(RuleChange, bool), Error> {
        validate_terms(&input)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (project_id, original_expectation): (String, String) = tx
            .query_row(
                "SELECT r.project_id, t.expectation
                 FROM reviews r JOIN tasks t ON t.id = r.source_task_id AND t.project_id = r.project_id
                 JOIN attempts a ON a.id = r.source_attempt_id AND a.task_id = t.id
                 WHERE r.id = ?1 AND r.status = 'archived' AND r.accepted_at IS NOT NULL
                   AND t.role_id = 'test-worker' AND a.role_id = 'test-worker' AND a.status = 'submitted'
                   AND t.expectation IS NOT NULL",
                [review_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .ok_or(Error::Conflict("formal rule change requires an archived Worker result"))?;

        let known = tx
            .query_row(
                &format!(
                    "{SELECT_CHANGE}
                    WHERE r.id = ?1 AND (c.change_key = ?2 OR c.new_basis_version = ?3)
                    ORDER BY c.change_key = ?2 DESC LIMIT 1"
                ),
                params![review_id, input.change_key, input.new_basis_version],
                read_change,
            )
            .optional()?;
        if let Some(known) = known {
            require_identical_terms(&input, &known, actor)?;
            return Ok((known, false));
        }
        require_changed_expectation(&original_expectation, &input.new_expectation)?;
        let task = insert_linked_task(
            &tx,
            &project_id,
            &format!("{review_id}:{}", input.change_key),
            &format!("archived review {review_id}"),
            &input,
            now,
        )?;
        tx.execute(
            "INSERT INTO formal_rule_changes (source_review_id, change_key, new_basis_version, new_basis_reference,
                   original_expectation, new_expectation, reason, new_task_id, authorized_by, authorized_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![review_id, input.change_key, input.new_basis_version, input.new_basis_reference,
                    original_expectation, input.new_expectation, input.reason, task, actor.actor_id(), now],
        )?;
        record_registration(&tx, task, actor, now)?;
        let change = tx.query_row(
            &format!("{SELECT_CHANGE} WHERE c.new_task_id = ?1"),
            [task],
            read_change,
        )?;
        tx.commit()?;
        Ok((change, true))
    }

    pub(crate) fn rule_changes(&self, review_id: i64) -> Result<Vec<RuleChange>, Error> {
        let mut query = self.db.prepare(&format!(
            "{SELECT_CHANGE} WHERE r.id = ?1 ORDER BY c.new_task_id"
        ))?;
        let rows = query.query_map([review_id], read_change)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

pub(super) fn require_frozen_expectation(
    db: &Connection,
    task: i64,
    expectation: &str,
) -> Result<(), Error> {
    let conflicts: bool = db.query_row(
        "SELECT EXISTS (
            SELECT 1 FROM formal_rule_changes WHERE new_task_id = ?1 AND new_expectation != ?2
            UNION ALL SELECT 1 FROM grouped_formal_rule_changes WHERE new_task_id = ?1 AND new_expectation != ?2
        )",
        params![task, expectation],
        |row| row.get(0),
    )?;
    if conflicts {
        return Err(Error::Conflict(
            "release expectation differs from the authorized rule change",
        ));
    }
    Ok(())
}

fn validate_terms(input: &CreateRuleChange) -> Result<(), Error> {
    if !valid_text(&input.change_key, 128)
        || !valid_text(&input.new_basis_version, 128)
        || !valid_text(&input.new_basis_reference, 1024)
        || !valid_text(&input.new_expectation, 16_384)
        || !valid_text(&input.reason, 4096)
    {
        return Err(Error::BadRequest("invalid formal rule change fields"));
    }
    if serde_json::from_str::<serde_json::Value>(&input.new_expectation)
        .is_ok_and(|v| v["kind"] == "leader_input")
    {
        return Err(Error::BadRequest(
            "automatic Leader input must be issued by the coordinator",
        ));
    }
    assertion(&input.new_expectation).map_err(Error::BadRequest)?;
    Ok(())
}

pub(super) fn planning_basis(
    db: &Connection,
    task: i64,
    manifest: &str,
) -> Result<Option<FormalRuleBasis>, Error> {
    let mut basis = db.query_row(
        "SELECT c.change_key,c.new_basis_version,c.new_basis_reference,c.source_review_id,r.source_task_id,
            r.source_attempt_id,NULL,NULL,NULL,NULL,c.original_expectation,c.new_expectation
         FROM formal_rule_changes c JOIN reviews r ON r.id=c.source_review_id WHERE c.new_task_id=?1
         UNION ALL
         SELECT c.change_key,c.new_basis_version,c.new_basis_reference,c.source_review_id,c.source_task_id,
            c.source_attempt_id,d.task_id,d.plan_version,d.report_digest,c.item_key,c.original_expectation,c.new_expectation
         FROM grouped_formal_rule_changes c JOIN demand_delivery_decisions d ON d.id=c.source_decision_id WHERE c.new_task_id=?1",
        [task], |row|Ok(FormalRuleBasis{
            version:1,task_id:task,change_key:row.get(0)?,basis_version:row.get(1)?,basis_reference:row.get(2)?,
            source_review_id:row.get(3)?,source_task_id:row.get(4)?,source_attempt_id:row.get(5)?,
            source_demand_task_id:row.get(6)?,source_plan_version:row.get(7)?,source_report_digest:row.get(8)?,
            item_key:row.get(9)?,original_expectation:row.get(10)?,new_expectation:row.get(11)?,
            assertion_sha256:None,release_manifest_sha256:manifest.into(),
        }),
    ).optional()?;
    if let Some(input) = basis.as_mut() {
        if serde_json::from_str::<serde_json::Value>(&input.new_expectation)
            .is_ok_and(|v| v["kind"] == "leader_plan")
        {
            return Ok(None);
        }
        // Historical rows can lack a structured assertion. The planner will ask for the missing basis.
        if let Ok(Some(assertion)) = assertion(&input.new_expectation) {
            input.assertion_sha256 =
                Some(crate::evidence::digest(&serde_json::to_vec(&assertion)?));
        }
    }
    Ok(basis)
}

fn require_identical_terms(
    input: &CreateRuleChange,
    known: &RuleChange,
    actor: &HumanActor,
) -> Result<(), Error> {
    if known.change_key != input.change_key
        || known.new_basis_version != input.new_basis_version
        || known.new_basis_reference != input.new_basis_reference
        || known.new_expectation != input.new_expectation
        || known.reason != input.reason
        || known.authorized_by != actor.actor_id()
    {
        return Err(Error::Conflict(
            "formal rule change key or basis version is already bound",
        ));
    }
    Ok(())
}

fn require_changed_expectation(original: &str, new: &str) -> Result<(), Error> {
    if original.trim() == new.trim() {
        return Err(Error::BadRequest(
            "formal rule change requires a changed expectation",
        ));
    }
    Ok(())
}

fn insert_linked_task(
    tx: &Transaction<'_>,
    project: &str,
    external_id: &str,
    source: &str,
    input: &CreateRuleChange,
    now: i64,
) -> Result<i64, Error> {
    let objective = format!(
        "Plan verification of the formal rule change following {source}.\nNew basis version: {}\nBasis reference: {}\nChange reason: {}",
        input.new_basis_version, input.new_basis_reference, input.reason,
    );
    tx.execute(
        "INSERT INTO tasks (project_id, source, external_id, objective, status, created_at, role_id)
         VALUES (?1, ?2, ?3, ?4, 'received', ?5, ?6)",
        params![project, INTERNAL_SOURCE, external_id, objective, now, RoleId::Leader.as_str()],
    )?;
    Ok(tx.last_insert_rowid())
}

fn record_registration(
    tx: &Transaction<'_>,
    task: i64,
    actor: &HumanActor,
    now: i64,
) -> Result<(), Error> {
    event(tx, task, None, "formal_rule_change_registered", now)?;
    actor.record(tx, task, "formal_rule_change_registered", now)
}

fn read_change(row: &Row<'_>) -> rusqlite::Result<RuleChange> {
    Ok(RuleChange {
        source_review_id: row.get(0)?,
        source_task_id: row.get(1)?,
        source_attempt_id: row.get(2)?,
        change_key: row.get(3)?,
        new_basis_version: row.get(4)?,
        new_basis_reference: row.get(5)?,
        original_expectation: row.get(6)?,
        new_expectation: row.get(7)?,
        reason: row.get(8)?,
        authorized_by: row.get(9)?,
        authorized_at: row.get(10)?,
        new_task_id: row.get(11)?,
        new_task_status: row.get(12)?,
    })
}

#[cfg(test)]
mod tests {
    use std::{
        path::Path,
        sync::{Arc, Mutex},
    };

    use axum::{
        Extension, Router,
        body::{Body, to_bytes},
        http::{Request, StatusCode},
    };
    use serde_json::{Value, json};
    use tower::ServiceExt;

    use super::*;
    use crate::{
        evidence::digest,
        human_api::{HumanAction, HumanPolicy, HumanRole, RegisterCredential},
        model::{Manifest, Release},
        rule_change_api,
    };

    const LEADER: &str = "owner-local-project-credential-001";
    const OTHER_LEADER: &str = "other-local-project-credential-002";
    const REVIEWER: &str = "reviewer-local-project-credential-003";
    const CROSS_PROJECT: &str = "cross-local-project-credential-004";

    fn seed_review(db: &Store, suffix: &str, status: &str) -> (i64, i64, i64) {
        db.db.execute(
            "INSERT INTO tasks (project_id,source,external_id,objective,status,created_at,expectation)
             VALUES ('fixture','worker',?1,'refund','submitted',1,'previous expectation')",
            [suffix],
        ).unwrap();
        let worker = db.db.last_insert_rowid();
        db.db.execute(
            "INSERT INTO attempts (task_id,runner_id,generation,lease_expires_at,status,outcome,manifest,workspace_id)
             VALUES (?1,'fixture-runner',1,3,'submitted','passed','{}','fixture-worker')",
            [worker],
        ).unwrap();
        let attempt = db.db.last_insert_rowid();
        db.db.execute(
            "INSERT INTO tasks (project_id,source,external_id,objective,status,created_at,role_id)
             VALUES ('fixture','auditor',?1,'refund audit','submitted',1,'test-auditor')",
            [suffix],
        ).unwrap();
        let auditor = db.db.last_insert_rowid();
        db.db.execute(
            "INSERT INTO reviews (project_id,source_task_id,source_attempt_id,source_evidence,source_outcome,
                source_workspace_id,auditor_task_id,status,created_at,accepted_at)
             VALUES ('fixture',?1,?2,'[]','passed','fixture-worker',?3,?4,2,3)",
            params![worker, attempt, auditor, status],
        ).unwrap();
        (db.db.last_insert_rowid(), worker, attempt)
    }

    async fn request(
        app: &Router,
        method: &str,
        review: i64,
        token: &str,
        input: Value,
    ) -> (StatusCode, Value) {
        request_path(
            app,
            method,
            &format!("/v1/reviews/{review}/formal-rule-changes"),
            token,
            input,
        )
        .await
    }

    async fn request_path(
        app: &Router,
        method: &str,
        path: &str,
        token: &str,
        input: Value,
    ) -> (StatusCode, Value) {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(path)
                    .header("authorization", format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(input.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let body = to_bytes(response.into_body(), 65536).await.unwrap();
        (status, serde_json::from_slice(&body).unwrap())
    }

    fn seed_group_archive(
        db: &Store,
        suffix: &str,
        embedded: bool,
        planned_expectation: &str,
    ) -> (i64, i64, i64, i64, String, String) {
        let (review, worker, worker_attempt) = seed_review(db, suffix, "awaiting_acceptance");
        db.db
            .execute(
                "UPDATE reviews SET decision='approve', accepted_at=NULL WHERE id=?1",
                [review],
            )
            .unwrap();
        db.db
            .execute(
                "UPDATE attempts SET evidence='[]' WHERE id=?1",
                [worker_attempt],
            )
            .unwrap();
        db.db.execute(
            "INSERT INTO tasks (project_id,source,external_id,objective,status,created_at,role_id)
             VALUES ('fixture','group-demand',?1,'group refund','submitted',1,'test-leader')", [suffix],
        ).unwrap();
        let demand = db.db.last_insert_rowid();
        db.db.execute(
            "INSERT INTO attempts (task_id,runner_id,generation,lease_expires_at,status,outcome,manifest,workspace_id,role_id)
             VALUES (?1,'fixture-leader',1,3,'submitted','passed','{}','fixture-leader','test-leader')", [demand],
        ).unwrap();
        let leader_attempt = db.db.last_insert_rowid();
        db.db.execute(
            "INSERT INTO leader_plans (task_id,version,project_id,leader_task_id,leader_attempt_id,proposal_digest,status,created_at)
             VALUES (?1,2,'fixture',?1,?2,?3,'accepted',1)",
            params![demand, leader_attempt, digest(suffix.as_bytes())],
        ).unwrap();
        db.db.execute(
            "INSERT INTO leader_plan_items (task_id,version,item_key,ordinal,objective,expectation,manifest,worker_task_id)
             VALUES (?1,2,'refund-case',0,'refund',?2,'{}',?3)", params![demand, planned_expectation, worker],
        ).unwrap();
        db.db
            .execute(
                "INSERT INTO demand_deliveries(task_id,plan_version) VALUES(?1,2)",
                [demand],
            )
            .unwrap();
        let mut execution = json!({
            "task_id":worker, "attempt_id":worker_attempt, "role_id":"test-worker",
            "outcome":"passed", "workspace_id":"fixture-worker", "manifest":{}, "evidence":[]
        });
        if embedded {
            execution["expectation"] = json!("previous expectation");
        }
        let mut document = json!({
            "schema_version":2, "report_type":"group_demand", "report_id":demand,
            "source_task_id":demand, "project_id":"fixture", "plan_version":2, "business_outcome":"passed",
            "items":[{
                "item_key":"refund-case", "source_task_id":worker, "current_task_id":worker,
                "state":"approved", "review_id":review,
                "review":{"report_id":review, "source_task_id":worker, "project_id":"fixture", "worker":execution}
            }]
        });
        let archived_digest = super::super::report::identity(&document).unwrap();
        db.db
            .execute(
                "INSERT INTO events(task_id,kind,at) VALUES(?1,'group_report_ready',3)",
                [demand],
            )
            .unwrap();
        let outbox = db.db.last_insert_rowid();
        db.db
            .execute("INSERT INTO outbox(id) VALUES(?1)", [outbox])
            .unwrap();
        document["outbox_event_id"] = json!(outbox);
        document["report_digest"] = json!(archived_digest);
        document["acceptance_version"] = json!(2);
        document["acceptance_note"] = json!("accepted grouped result");
        document["acceptor_id"] = json!("fixture-acceptor");
        document["accepted_at"] = json!(3);
        let serialized = document.to_string();
        db.db.execute(
            "INSERT INTO demand_delivery_decisions(task_id,plan_version,report_digest,decision,note,actor_id,outbox_event_id,document,decided_at)
             VALUES(?1,2,?2,'archive','accepted grouped result','fixture-acceptor',?3,?4,3)",
            params![demand, archived_digest, outbox, serialized],
        ).unwrap();
        (
            demand,
            worker,
            worker_attempt,
            review,
            archived_digest,
            serialized,
        )
    }

    #[tokio::test]
    async fn grouped_rule_changes_lock_archived_item_and_keep_legacy_v2_basis_fenced() {
        let mut db = Store::open(Path::new(":memory:"), Default::default()).unwrap();
        let (demand, worker, worker_attempt, review, digest_value, before) =
            seed_group_archive(&db, "modern-v2", true, "previous expectation");
        let (legacy, _, _, _, legacy_digest, _) =
            seed_group_archive(&db, "legacy-v2", false, "previous expectation");
        let (ambiguous, _, _, _, ambiguous_digest, _) =
            seed_group_archive(&db, "ambiguous-v2", false, "unmatched planned basis");
        let policy = Arc::new(HumanPolicy::new(
            true,
            Arc::from("fixture"),
            None,
            None,
            None,
            &[],
        ));
        for (project, actor, role, token) in [
            ("fixture", "owner", HumanRole::Leader, LEADER),
            ("fixture", "other-leader", HumanRole::Leader, OTHER_LEADER),
            ("fixture", "reviewer", HumanRole::Reviewer, REVIEWER),
            ("other", "cross", HumanRole::Leader, CROSS_PROJECT),
        ] {
            db.register_human_credential(
                project.into(),
                RegisterCredential {
                    actor_id: actor.into(),
                    role,
                    token_sha256: digest(token.as_bytes()),
                },
                &policy,
                1,
            )
            .unwrap();
        }
        let store = Arc::new(Mutex::new(db));
        let app = rule_change_api::routes()
            .layer(Extension(policy.clone()))
            .with_state(store.clone());
        let path = |id| format!("/v1/tasks/{id}/formal-rule-changes");
        let input = |archive: &str| {
            json!({
                "expected_plan_version":2, "report_digest":archive, "item_key":"refund-case",
                "change_key":"refund-rule-update", "new_basis_version":"new-v3",
                "new_basis_reference":"fixture:change-v3", "new_expectation":"changed amount rule",
                "reason":"approved scope and basis"
            })
        };
        let exact = input(&digest_value);
        assert_eq!(
            request_path(&app, "POST", &path(demand), CROSS_PROJECT, exact.clone())
                .await
                .0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            request_path(&app, "GET", &path(demand), CROSS_PROJECT, Value::Null)
                .await
                .0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            request_path(&app, "POST", &path(demand), REVIEWER, exact.clone())
                .await
                .0,
            StatusCode::FORBIDDEN
        );
        let mut stale_version = exact.clone();
        stale_version["expected_plan_version"] = json!(1);
        assert_eq!(
            request_path(&app, "POST", &path(demand), LEADER, stale_version)
                .await
                .0,
            StatusCode::CONFLICT
        );
        assert_eq!(
            request_path(&app, "POST", &path(demand), LEADER, input(&legacy_digest))
                .await
                .0,
            StatusCode::CONFLICT
        );
        let mut wrong_item = exact.clone();
        wrong_item["item_key"] = json!("different-group-item");
        assert_eq!(
            request_path(&app, "POST", &path(demand), LEADER, wrong_item.clone())
                .await
                .0,
            StatusCode::NOT_FOUND
        );
        let (status, first) =
            request_path(&app, "POST", &path(demand), LEADER, exact.clone()).await;
        assert_eq!(status, StatusCode::CREATED, "{first}");
        assert_eq!(first["source_demand_task_id"], demand);
        assert_eq!(first["source_plan_version"], 2);
        assert_eq!(first["source_report_digest"], digest_value);
        assert_eq!(first["source_task_id"], worker);
        assert_eq!(first["source_attempt_id"], worker_attempt);
        assert_eq!(first["source_review_id"], review);
        assert_eq!(first["new_task_status"], "received");
        assert_eq!(
            request_path(&app, "POST", &path(demand), LEADER, exact.clone()).await,
            (StatusCode::OK, first.clone())
        );
        assert_eq!(
            request_path(&app, "POST", &path(demand), LEADER, wrong_item)
                .await
                .0,
            StatusCode::CONFLICT
        );
        assert_eq!(
            request_path(&app, "POST", &path(demand), OTHER_LEADER, exact.clone())
                .await
                .0,
            StatusCode::CONFLICT
        );
        let mut changed_terms = exact;
        changed_terms["new_expectation"] = json!("unexpected replacement basis");
        assert_eq!(
            request_path(&app, "POST", &path(demand), LEADER, changed_terms)
                .await
                .0,
            StatusCode::CONFLICT
        );
        assert_eq!(
            request_path(&app, "GET", &path(demand), REVIEWER, Value::Null).await,
            (StatusCode::OK, json!([first.clone()]))
        );
        assert_eq!(
            request_path(&app, "POST", &path(legacy), LEADER, input(&legacy_digest))
                .await
                .0,
            StatusCode::CREATED
        );
        assert_eq!(
            request_path(
                &app,
                "POST",
                &path(ambiguous),
                LEADER,
                input(&ambiguous_digest)
            )
            .await
            .0,
            StatusCode::CONFLICT
        );

        let mut db = store.lock().unwrap();
        let (after, state, outcome): (String, String, String) = db.db.query_row(
            "SELECT d.document, r.status, a.outcome
             FROM demand_delivery_decisions d JOIN reviews r ON r.id=?2 JOIN attempts a ON a.id=r.source_attempt_id
             WHERE d.task_id=?1 AND d.decision='archive'",
            params![demand, review],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        ).unwrap();
        assert_eq!(before, after);
        assert_eq!(state, "awaiting_acceptance");
        assert_eq!(outcome, "passed");
        let new_task = first["new_task_id"].as_i64().unwrap();
        assert_eq!(db.human_audit(new_task).unwrap().len(), 1);
        assert_eq!(db.get(new_task).unwrap().role_id, RoleId::Leader.as_str());
        let release = |expectation: &str| Release {
            expectation: expectation.into(),
            manifest: Manifest {
                digest: digest(b"[]"),
                assets: Vec::new(),
            },
        };
        let owner = db
            .authorize_human_task(new_task, LEADER, &policy, HumanAction::Release)
            .unwrap();
        assert!(matches!(
            db.release(new_task, release("changed without approval"), 10, &owner),
            Err(Error::Conflict(_))
        ));
        assert_eq!(
            db.release(new_task, release("changed amount rule"), 10, &owner)
                .unwrap()
                .status,
            "ready"
        );
    }

    #[tokio::test]
    async fn authorized_rule_change_forks_received_work_and_preserves_old_quality() {
        let mut db = Store::open(Path::new(":memory:"), Default::default()).unwrap();
        let (review, old_task, old_attempt) = seed_review(&db, "archived", "archived");
        let (draft, _, _) = seed_review(&db, "draft", "awaiting_acceptance");
        let policy = Arc::new(HumanPolicy::new(
            true,
            Arc::from("fixture"),
            None,
            None,
            None,
            &[],
        ));
        for (project, actor, role, token) in [
            ("fixture", "owner", HumanRole::Leader, LEADER),
            ("fixture", "other-leader", HumanRole::Leader, OTHER_LEADER),
            ("fixture", "reviewer", HumanRole::Reviewer, REVIEWER),
            ("other", "cross", HumanRole::Leader, CROSS_PROJECT),
        ] {
            db.register_human_credential(
                project.into(),
                RegisterCredential {
                    actor_id: actor.into(),
                    role,
                    token_sha256: digest(token.as_bytes()),
                },
                &policy,
                1,
            )
            .unwrap();
        }
        let store = Arc::new(Mutex::new(db));
        let app = rule_change_api::routes()
            .layer(Extension(policy.clone()))
            .with_state(store.clone());
        let input = json!({
            "change_key": "story-1-revision",
            "new_basis_version": "story-1-v2",
            "new_basis_reference": "fixture:story-1:v2",
            "new_expectation": "authorized changed expectation",
            "reason": "approved change to the refund rule"
        });
        assert_eq!(
            request(&app, "POST", review, CROSS_PROJECT, input.clone())
                .await
                .0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            request(&app, "POST", review, REVIEWER, input.clone())
                .await
                .0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            request(&app, "POST", draft, LEADER, input.clone()).await.0,
            StatusCode::CONFLICT
        );
        let (status, created) = request(&app, "POST", review, LEADER, input.clone()).await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(created["source_task_id"], old_task);
        assert_eq!(created["source_attempt_id"], old_attempt);
        assert_eq!(created["authorized_by"], "owner");
        assert_eq!(created["original_expectation"], "previous expectation");
        assert_eq!(created["new_task_status"], "received");
        assert_eq!(
            request(&app, "POST", review, LEADER, input.clone()).await,
            (StatusCode::OK, created.clone())
        );
        assert_eq!(
            request(&app, "POST", review, OTHER_LEADER, input.clone())
                .await
                .0,
            StatusCode::CONFLICT
        );
        let mut changed = input.clone();
        changed["reason"] = json!("altered");
        assert_eq!(
            request(&app, "POST", review, LEADER, changed).await.0,
            StatusCode::CONFLICT
        );
        let mut different_key = input;
        different_key["change_key"] = json!("second-key-same-version");
        assert_eq!(
            request(&app, "POST", review, LEADER, different_key).await.0,
            StatusCode::CONFLICT
        );
        let (status, listing) = request(&app, "GET", review, REVIEWER, Value::Null).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(listing, json!([created.clone()]));

        let new_task = created["new_task_id"].as_i64().unwrap();
        let mut db = store.lock().unwrap();
        let snapshot = db.repeat_quality(old_task).unwrap();
        assert_eq!(snapshot.original_outcome, "passed");
        assert_eq!(snapshot.current_outcome, "passed");
        assert!(snapshot.latest_replay.is_none());
        assert_eq!(db.human_audit(new_task).unwrap().len(), 1);
        assert_eq!(db.get(new_task).unwrap().role_id, "test-leader");
        let release = |expectation: &str| Release {
            expectation: expectation.into(),
            manifest: Manifest {
                digest: digest(b"[]"),
                assets: Vec::new(),
            },
        };
        let owner = db
            .authorize_human_task(new_task, LEADER, &policy, HumanAction::Release)
            .unwrap();
        assert!(matches!(
            db.release(new_task, release("wrong expectation"), 10, &owner),
            Err(Error::Conflict(_))
        ));
        assert_eq!(
            db.release(
                new_task,
                release("authorized changed expectation"),
                10,
                &owner
            )
            .unwrap()
            .status,
            "ready"
        );
    }
}
