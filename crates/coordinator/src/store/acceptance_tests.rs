use std::sync::Arc;

use rusqlite::params;

use super::*;
use crate::human_api::{HumanAction, HumanPolicy};

const ACCEPTOR_TOKEN: &str = "fixture-authorized-acceptor-credential";
const REVIEWER_TOKEN: &str = "fixture-authorized-reviewer-credential";
const SAME_ACTOR_TOKEN: &str = "fixture-reviewer-other-acceptor-credential";

fn authorization(store: &Store) -> HumanPolicy {
    store
        .db
        .execute(
            "INSERT INTO human_projects(project_id, enforced_at) VALUES ('fixture', 1)",
            [],
        )
        .unwrap();
    for (actor, role, token) in [
        ("acceptor", "acceptor", ACCEPTOR_TOKEN),
        ("reviewer", "reviewer", REVIEWER_TOKEN),
        ("reviewer", "acceptor", SAME_ACTOR_TOKEN),
    ] {
        store
            .db
            .execute(
                "INSERT INTO human_credentials(project_id, actor_id, role, token_sha256, issued_at)
             VALUES ('fixture', ?1, ?2, ?3, 1)",
                params![actor, role, evidence::digest(token.as_bytes())],
            )
            .unwrap();
    }
    HumanPolicy::new(
        true,
        Arc::from("unused-fixture-intake"),
        None,
        None,
        None,
        &[],
    )
}

fn finished(store: &Store, suffix: &str, role: &str, body: &[u8]) -> (i64, i64, String) {
    store.db.execute(
        "INSERT INTO tasks(project_id, source, external_id, objective, status, created_at, role_id)
         VALUES ('fixture', 'local_fixture', ?1, 'Synthetic review', 'submitted', 1, ?2)",
        params![suffix, role],
    ).unwrap();
    let task = store.db.last_insert_rowid();
    let digest = evidence::digest(body);
    let proof = serde_json::json!([{ "digest": digest, "reference": format!("{digest}.json") }])
        .to_string();
    store.db.execute(
        "INSERT INTO attempts(task_id, runner_id, generation, lease_expires_at, status, role_id,
            workspace_id, outcome, manifest, evidence)
         VALUES (?1, 'fixture-node', 1, 2, 'submitted', ?2, ?3, 'passed', '{}', ?4)",
        params![task, role, suffix, proof],
    ).unwrap();
    let attempt = store.db.last_insert_rowid();
    evidence::publish(&store.evidence_dir, attempt, &digest, body).unwrap();
    store.db.execute(
        "INSERT INTO evidence_uploads(attempt_id, digest, size_bytes, uploaded_at) VALUES (?1, ?2, ?3, 2)",
        params![attempt, digest, body.len() as i64],
    ).unwrap();
    (task, attempt, proof)
}

fn awaiting(store: &Store) -> i64 {
    let (task, attempt, proof) = finished(
        store,
        "source-fixture",
        "test-worker",
        br#"{"observation":"fixture"}"#,
    );
    let (auditor, audit_attempt, _) = finished(
        store,
        "auditor-fixture",
        "test-auditor",
        br#"{"independent":"fixture"}"#,
    );
    store.db.execute(
        "INSERT INTO reviews(project_id, source_task_id, source_attempt_id, source_evidence, source_outcome,
            source_workspace_id, auditor_task_id, auditor_attempt_id, status, created_at, decision, review_note, reviewed_at)
         VALUES ('fixture', ?1, ?2, ?3, 'passed', 'source-fixture', ?4, ?5, 'awaiting_acceptance', 2,
            'approve', 'Independent synthetic approval', 3)",
        params![task, attempt, proof, auditor, audit_attempt],
    ).unwrap();
    let review = store.db.last_insert_rowid();
    store.db.execute(
        "INSERT INTO events(task_id, attempt_id, kind, at) VALUES (?1, ?2, 'awaiting_acceptance', 3)",
        params![task, attempt],
    ).unwrap();
    let event = store.db.last_insert_rowid();
    store.db.execute(
        "INSERT INTO human_action_audit(event_id, task_id, project_id, actor_id, role, credential_id, auth_mode, action, at)
         SELECT ?1, ?2, 'fixture', 'reviewer', 'reviewer', id, 'project', 'review_decision', 3
         FROM human_credentials WHERE actor_id = 'reviewer' AND role = 'reviewer'",
        params![event, task],
    ).unwrap();
    review
}

fn request(
    preview: &AcceptancePreview,
    decision: AcceptanceChoice,
    note: &str,
) -> VersionedAcceptance {
    VersionedAcceptance {
        expected_version: preview.acceptance_version,
        report_identity: preview.report_identity.clone(),
        decision,
        note: note.into(),
    }
}

#[test]
fn archive_reuses_the_confirmed_draft_and_rejects_scoped_legacy_or_stale_writes() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("coordinator.sqlite");
    let evidence_dir = temp.path().join("evidence");
    let mut store = Store::open(&path, evidence_dir.clone()).unwrap();
    let policy = authorization(&store);
    let review = awaiting(&store);
    let actor = store
        .authorize_human_review(review, ACCEPTOR_TOKEN, &policy, HumanAction::Acceptance)
        .unwrap();
    let same_actor = store
        .authorize_human_review(review, SAME_ACTOR_TOKEN, &policy, HumanAction::Acceptance)
        .unwrap();
    assert!(matches!(
        store.acceptance_preview(review, &same_actor),
        Err(Error::Forbidden(_))
    ));
    assert!(matches!(
        store.accept_review(
            review,
            Acceptance {
                note: "legacy bypass".into()
            },
            4,
            &actor
        ),
        Err(Error::Forbidden(_))
    ));
    let preview = store.acceptance_preview(review, &actor).unwrap();
    assert!(preview.can_archive && preview.can_return);
    assert_eq!(preview.draft["reviewer_id"], "reviewer");
    assert_eq!(preview.acceptor_id, "acceptor");
    assert_eq!(
        store
            .acceptance_preview(review, &actor)
            .unwrap()
            .report_identity,
        preview.report_identity
    );
    assert!(matches!(
        store.report_snapshot(review),
        Err(Error::NotFound)
    ));

    let mut stale = request(&preview, AcceptanceChoice::Archive, "fixture archive");
    stale.expected_version += 1;
    assert!(matches!(
        store.decide_acceptance(review, stale, 4, &actor),
        Err(Error::Conflict(_))
    ));
    let mut wrong_report = request(&preview, AcceptanceChoice::Archive, "fixture archive");
    wrong_report.report_identity = "0".repeat(64);
    assert!(matches!(
        store.decide_acceptance(review, wrong_report, 4, &actor),
        Err(Error::Conflict(_))
    ));

    let archived = store
        .decide_acceptance(
            review,
            request(&preview, AcceptanceChoice::Archive, "fixture archive"),
            4,
            &actor,
        )
        .unwrap();
    assert_eq!(archived.status, "archived");
    assert_eq!(archived.acceptance_resolution.unwrap().decision, "archive");
    let mut snapshot = store.report_snapshot(review).unwrap();
    assert_eq!(snapshot["report_identity"], preview.report_identity);
    for server_field in [
        "outbox_event_id",
        "report_identity",
        "acceptance_version",
        "acceptance_note",
        "accepted_at",
    ] {
        snapshot
            .as_object_mut()
            .unwrap()
            .remove(server_field)
            .unwrap();
    }
    assert_eq!(snapshot, preview.draft);
    drop(store);

    let mut store = Store::open(&path, evidence_dir).unwrap();
    let actor = store
        .authorize_human_review(review, ACCEPTOR_TOKEN, &policy, HumanAction::Acceptance)
        .unwrap();
    let prior = store
        .decide_acceptance(
            review,
            request(&preview, AcceptanceChoice::Archive, "fixture archive"),
            9,
            &actor,
        )
        .unwrap();
    assert_eq!(prior.acceptance_resolution.unwrap().decided_at, 4);
    let outbox: i64 = store
        .db
        .query_row("SELECT count(*) FROM outbox", [], |row| row.get(0))
        .unwrap();
    assert_eq!(outbox, 1);
}

#[test]
fn return_preserves_the_auditor_approval_and_enables_rework_without_report_outbox() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = Store::open(
        &temp.path().join("coordinator.sqlite"),
        temp.path().join("evidence"),
    )
    .unwrap();
    let policy = authorization(&store);
    let review = awaiting(&store);
    let acceptor = store
        .authorize_human_review(review, ACCEPTOR_TOKEN, &policy, HumanAction::Acceptance)
        .unwrap();
    let approved = store.review(review).unwrap();
    let unavailable = store
        .evidence_dir
        .join(approved.source_attempt_id.to_string())
        .join(&approved.source_evidence[0].reference);
    std::fs::remove_file(unavailable).unwrap();
    let preview = store.acceptance_preview(review, &acceptor).unwrap();
    assert!(!preview.can_archive && preview.can_return);
    let returned = store
        .decide_acceptance(
            review,
            request(
                &preview,
                AcceptanceChoice::Return,
                "More fixture details required",
            ),
            4,
            &acceptor,
        )
        .unwrap();
    assert_eq!(returned.status, "rework_requested");
    assert_eq!(returned.decision.as_deref(), Some("approve"));
    assert_eq!(
        returned.review_note.as_deref(),
        Some("Independent synthetic approval")
    );
    assert!(returned.acceptance_note.is_none() && returned.accepted_at.is_none());
    assert_eq!(returned.acceptance_resolution.unwrap().decision, "return");
    assert!(matches!(
        store.report_snapshot(review),
        Err(Error::NotFound)
    ));
    assert!(matches!(
        store.acceptance_preview(review, &acceptor),
        Err(Error::Conflict(_))
    ));
    assert!(matches!(
        store.decide_acceptance(
            review,
            request(&preview, AcceptanceChoice::Archive, "late approval"),
            5,
            &acceptor
        ),
        Err(Error::Conflict(_))
    ));
    let auditor = store
        .authorize_human_review(review, REVIEWER_TOKEN, &policy, HumanAction::Review)
        .unwrap();
    let (rework, created) = store
        .create_rework(
            review,
            Rework {
                objective: "Synthetic rework task".into(),
            },
            5,
            &auditor,
        )
        .unwrap();
    assert!(created);
    assert_eq!(
        store.get(rework.rework_task_id.unwrap()).unwrap().status,
        "received"
    );
    let outbox: i64 = store
        .db
        .query_row("SELECT count(*) FROM outbox", [], |row| row.get(0))
        .unwrap();
    assert_eq!(outbox, 0);
}

fn workspace_review_fixture(store: &Store) -> (i64, i64) {
    authorization(store);
    let review = awaiting(store);
    let current = store.review(review).unwrap();
    let auditor_attempt = current.auditor_attempt_id.unwrap();
    store.db.execute_batch(
        "INSERT INTO workspaces(id,organization_id) VALUES ('synthetic-review','synthetic-org');
         UPDATE workspace_membership_authority SET mode='members';",
    ).unwrap();
    for (task, attempt) in [
        (current.source_task_id, current.source_attempt_id),
        (current.auditor_task_id, auditor_attempt),
    ] {
        store.db.execute(
            "INSERT INTO task_scopes(task_id,workspace_id,origin_workspace_id) VALUES (?1,'synthetic-review','synthetic-review')",
            [task],
        ).unwrap();
        store.db.execute(
            "INSERT INTO attempt_delivery_scopes(attempt_id,workspace_id,scope_version) VALUES (?1,'synthetic-review',1)",
            [attempt],
        ).unwrap();
    }
    // Keep the source and independent Auditor submissions, but start the human review unprocessed.
    store.db.execute(
        "UPDATE reviews SET status='review_pending',auditor_attempt_id=NULL,decision=NULL,reviewed_at=NULL,review_note=NULL WHERE id=?1",
        [review],
    ).unwrap();
    for principal in [
        "duty-approver",
        "duty-issuer",
        "assigned-reviewer",
        "assigned-acceptor",
        "ordinary-editor",
    ] {
        store
            .db
            .execute(
                "INSERT INTO workspace_principals(id,kind) VALUES (?1,'person')",
                [principal],
            )
            .unwrap();
        store.db.execute(
            "INSERT INTO workbench_accounts(username,principal_id,display_name,password_salt,password_hash,password_rounds,created_at)
             VALUES (?1,?1,?1,zeroblob(16),zeroblob(32),1,1)",
            [principal],
        ).unwrap();
        store.db.execute(
            "INSERT INTO workspace_memberships(workspace_id,principal_id,base_role,joined_at,changed_by)
             VALUES ('synthetic-review',?1,'editor',1,'duty-issuer')",
            [principal],
        ).unwrap();
    }
    (review, auditor_attempt)
}

fn seed_issued_business_duty(
    store: &Store,
    action: &str,
    target: &BusinessDutyTarget,
    recipient: &str,
    now: i64,
) -> i64 {
    let source_key = evidence::digest(
        format!("synthetic-review-source:{action}:{}", target.binding_digest).as_bytes(),
    );
    super::super::workspace_duty_authority_sources::register(
        &store.db,
        &source_key,
        "task",
        "duty-approver",
        "duty-issuer",
        &evidence::digest(b"synthetic review authority"),
        Some(now + 3600),
        now,
    )
    .unwrap();
    store.db.execute(
        "INSERT INTO workspace_business_duty_appointments(action,task_id,workspace_id,scope_version,business_version,
          object_kind,object_id,binding_digest,selector,approval_source,issuer_id,approver_id,grantee_id,
          grantee_membership_id,membership_version,registered_by,registered_at,request_key,expires_at,approved_at,issued_at,source_key)
         SELECT ?1,?2,m.workspace_id,1,(SELECT coalesce(max(id),0) FROM events WHERE task_id=?2),
          ?3,?4,?5,'{}','synthetic-issued-input','duty-issuer','duty-approver',m.principal_id,
          m.id,m.version,'duty-issuer',?7,?1||':'||?6,?7+60,?7,?7,?8
         FROM workspace_memberships m WHERE m.principal_id=?6",
        params![action, target.task_id, target.object_kind, target.object_id, target.binding_digest, recipient, now, source_key],
    ).unwrap();
    store.db.last_insert_rowid()
}

#[test]
fn member_review_and_acceptance_consume_only_the_bound_duties() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = Store::open(
        &temp.path().join("coordinator.sqlite"),
        temp.path().join("evidence"),
    )
    .unwrap();
    let (review, auditor_attempt) = workspace_review_fixture(&store);
    let reviewer = HumanActor::workspace("assigned-reviewer", "reviewer", 1);
    let acceptor = HumanActor::workspace("assigned-acceptor", "acceptor", 1);
    let outsider = HumanActor::workspace("ordinary-editor", "reviewer", 1);
    let review_as_acceptor = HumanActor::workspace("assigned-reviewer", "acceptor", 1);
    let now = crate::unix_seconds().unwrap();
    let decision = |attempt| ReviewDecision {
        auditor_attempt_id: attempt,
        decision: Decision::Approve,
        note: "Independent synthetic human decision".into(),
    };

    let target = review_duty_target(&store.db, review, "task.review.decide").unwrap();
    assert_eq!(target.object_kind, "review");
    assert!(matches!(
        store.decide_review(review, decision(auditor_attempt), now, &reviewer),
        Err(Error::Forbidden(_))
    ));
    let audit_duty = seed_issued_business_duty(
        &store,
        "task.review.decide",
        &target,
        reviewer.actor_id(),
        now,
    );
    assert!(matches!(
        store.decide_review(review, decision(auditor_attempt), now, &outsider),
        Err(Error::Forbidden(_))
    ));
    assert!(matches!(
        store.decide_review(review, decision(auditor_attempt + 1), now, &reviewer),
        Err(Error::Conflict(_))
    ));
    let is_consumed = |store: &Store, duty| {
        store.db.query_row(
        "SELECT consumed_at IS NOT NULL FROM workspace_business_duty_appointments WHERE id=?1",
        [duty],
        |row| row.get::<_,bool>(0),
    ).unwrap()
    };
    assert!(!is_consumed(&store, audit_duty));
    let state = store
        .decide_review(review, decision(auditor_attempt), now, &reviewer)
        .unwrap();
    assert_eq!(state.status, "awaiting_acceptance");
    assert!(is_consumed(&store, audit_duty));
    assert_eq!(
        store
            .decide_review(review, decision(auditor_attempt), now, &reviewer)
            .unwrap()
            .status,
        state.status
    );
    assert!(matches!(
        store.decide_review(review, decision(auditor_attempt), now, &outsider),
        Err(Error::Conflict(_))
    ));

    let target = review_duty_target(&store.db, review, "task.accept").unwrap();
    assert_eq!(target.object_kind, "acceptance_report");
    assert!(matches!(
        store.acceptance_preview(review, &acceptor),
        Err(Error::Forbidden(_))
    ));
    seed_issued_business_duty(
        &store,
        "task.accept",
        &target,
        review_as_acceptor.actor_id(),
        now,
    );
    assert!(matches!(
        store.acceptance_preview(review, &review_as_acceptor),
        Err(Error::Forbidden(_))
    ));
    let acceptance_duty =
        seed_issued_business_duty(&store, "task.accept", &target, acceptor.actor_id(), now);
    let preview = store.acceptance_preview(review, &acceptor).unwrap();
    assert!(!is_consumed(&store, acceptance_duty));
    let mut wrong = request(
        &preview,
        AcceptanceChoice::Archive,
        "Confirm synthetic report",
    );
    wrong.report_identity = "0".repeat(64);
    assert!(matches!(
        store.decide_acceptance(review, wrong, now, &acceptor),
        Err(Error::Conflict(_))
    ));
    assert!(!is_consumed(&store, acceptance_duty));
    store
        .db
        .execute_batch(
            "CREATE TEMP TRIGGER fail_acceptance_audit BEFORE INSERT ON workspace_task_decisions
         WHEN NEW.action='review_acceptance'
         BEGIN SELECT RAISE(ABORT,'synthetic audit write failure'); END;",
        )
        .unwrap();
    assert!(
        store
            .decide_acceptance(
                review,
                request(
                    &preview,
                    AcceptanceChoice::Archive,
                    "Confirm synthetic report"
                ),
                now,
                &acceptor
            )
            .is_err()
    );
    assert!(!is_consumed(&store, acceptance_duty));
    assert_eq!(store.review(review).unwrap().status, "awaiting_acceptance");
    assert!(matches!(
        store.report_snapshot(review),
        Err(Error::NotFound)
    ));
    store
        .db
        .execute_batch("DROP TRIGGER fail_acceptance_audit;")
        .unwrap();

    let accepted = store
        .decide_acceptance(
            review,
            request(
                &preview,
                AcceptanceChoice::Archive,
                "Confirm synthetic report",
            ),
            now,
            &acceptor,
        )
        .unwrap();
    assert_eq!(accepted.status, "archived");
    assert!(is_consumed(&store, acceptance_duty));
    assert_eq!(
        store.report_snapshot(review).unwrap()["report_identity"],
        preview.report_identity
    );
}
