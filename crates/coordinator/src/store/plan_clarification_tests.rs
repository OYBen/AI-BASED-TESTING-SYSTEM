use std::sync::Arc;

use rusqlite::params;
use serde_json::json;

use crate::{
    evidence::digest,
    human_api::{HumanAction, HumanPolicy},
    model::{
        Claim, ClaimRequest, Error, Evidence, EvidenceUpload, Fence, Intake, Loaded, Outcome,
        RoleId, Submission,
    },
    plan_api::{Approve, ClarificationDecision, Clarify, Propose},
    runner_auth::RunnerPrincipal,
    store::Store,
};

const RESOLVER_TOKEN: &str = "authorized-fixture-resolver-token-001";
const WRONG_ROLE_TOKEN: &str = "reviewer-for-synthetic-fixture-token-002";
const OTHER_PROJECT_TOKEN: &str = "resolver-for-other-fixture-project-token-003";

fn seed_resolution_subject(store: &Store, external_id: &str) -> (i64, i64) {
    store.db.execute(
        "INSERT INTO tasks(project_id, source, external_id, objective, status, created_at, role_id)
         VALUES ('synthetic-refunds', 'fixture', ?1, 'Clarify the refund expectation', 'submitted', 1, 'test-leader')",
        [external_id],
    ).unwrap();
    let task = store.db.last_insert_rowid();
    store.db.execute(
        "INSERT INTO attempts(task_id, runner_id, generation, lease_expires_at, status, role_id)
         VALUES (?1, 'fixture-runner', 1, 2, 'submitted', 'test-leader')", [task],
    ).unwrap();
    let attempt = store.db.last_insert_rowid();
    seed_wait(store, task, attempt, 1);
    (task, attempt)
}

fn seed_wait(store: &Store, task: i64, attempt: i64, version: i64) {
    store.db.execute(
        "INSERT INTO leader_plans(task_id, version, project_id, leader_task_id, leader_attempt_id,
            proposal_digest, status, question, created_at, wait_reason)
         VALUES (?1, ?3, 'synthetic-refunds', ?1, ?2, ?4, 'needs_clarification',
             'Which approved fixture rule governs this refund?', 2, 'missing_expectation')",
        params![task, attempt, version, "1".repeat(64)],
    ).unwrap();
}

fn seed_resolver(store: &Store) -> HumanPolicy {
    store.db.execute("INSERT INTO human_projects(project_id, enforced_at) VALUES ('synthetic-refunds', 1), ('other-project', 1)", []).unwrap();
    for (project, role, token) in [
        ("synthetic-refunds", "leader", RESOLVER_TOKEN),
        ("synthetic-refunds", "reviewer", WRONG_ROLE_TOKEN),
        ("other-project", "leader", OTHER_PROJECT_TOKEN),
    ] {
        store
            .db
            .execute(
                "INSERT INTO human_credentials(project_id, actor_id, role, token_sha256, issued_at)
             VALUES (?1, 'fixture-resolver', ?2, ?3, 1)",
                params![project, role, digest(token.as_bytes())],
            )
            .unwrap();
    }
    HumanPolicy::new(
        true,
        Arc::from("fixture-release-disabled"),
        None,
        None,
        None,
        &[],
    )
}

fn supplement(version: i64, key: &str) -> Clarify {
    Clarify {
        expected_version: version,
        reply_key: key.into(),
        decision: ClarificationDecision::ProvideBasis {
            basis_reference: "fixture-rule:refund-r2".into(),
            note: "Use rule r2 for the synthetic refund only.".into(),
        },
    }
}

#[test]
fn structured_reply_cannot_supply_its_own_resolver_or_skip_the_basis() {
    let valid = json!({
        "expected_version": 1, "reply_key": "fixture-message-key",
        "decision": {"kind": "provide_basis", "basis_reference": "fixture-r2", "note": "fixture fact"}
    });
    assert!(serde_json::from_value::<Clarify>(valid.clone()).is_ok());
    let mut forged = valid;
    forged["resolver_id"] = json!("claimed-resolver");
    assert!(serde_json::from_value::<Clarify>(forged).is_err());
    assert!(
        serde_json::from_value::<Clarify>(json!({
            "expected_version": 1, "reply_key": "missing-basis",
            "decision": {"kind": "provide_basis", "note": "not enough"}
        }))
        .is_err()
    );
    assert!(
        serde_json::from_value::<Clarify>(json!({"expected_version": 1, "note": "old format"}))
            .is_err()
    );
}

#[test]
fn authorized_supplement_replays_once_after_restart_and_never_dispatches_worker() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("coordinator.sqlite");
    let evidence = tmp.path().join("evidence");
    let mut store = Store::open(&db, evidence.clone()).unwrap();
    let policy = seed_resolver(&store);
    let (task, attempt) = seed_resolution_subject(&store, "synthetic-case-a");
    for invalid in [OTHER_PROJECT_TOKEN, WRONG_ROLE_TOKEN] {
        assert!(
            store
                .authorize_human_task(task, invalid, &policy, HumanAction::Plan)
                .is_err()
        );
    }
    let actor = store
        .authorize_human_task(task, RESOLVER_TOKEN, &policy, HumanAction::Plan)
        .unwrap();
    let open = store.plan(task, None).unwrap();
    assert_eq!(open.wait_reason.as_deref(), Some("missing_expectation"));
    assert_eq!(open.clarification_state.as_deref(), Some("open"));
    let (updated, created) = store
        .clarify_plan(task, supplement(1, "fixture-message-a"), 3, &actor)
        .unwrap();
    assert!(created);
    let followup = updated.followup_leader_task_id.unwrap();
    assert_eq!(updated.clarification_state.as_deref(), Some("supplemented"));
    assert_eq!(
        updated.clarification.unwrap().resolver_id.as_deref(),
        Some("fixture-resolver")
    );
    drop(store);

    let mut store = Store::open(&db, evidence).unwrap();
    let actor = store
        .authorize_human_task(task, RESOLVER_TOKEN, &policy, HumanAction::Plan)
        .unwrap();
    seed_wait(&store, task, attempt, 2);
    let (replayed, created) = store
        .clarify_plan(task, supplement(1, "fixture-message-a"), 4, &actor)
        .unwrap();
    assert!(!created);
    assert_eq!(replayed.followup_leader_task_id, Some(followup));
    assert!(matches!(
        store.clarify_plan(task, supplement(1, "different-message"), 4, &actor),
        Err(Error::Conflict(_))
    ));
    assert!(matches!(
        store.clarify_plan(task, supplement(2, "fixture-message-a"), 4, &actor),
        Err(Error::Conflict(_))
    ));
    let (status, role, expectation): (String, String, Option<String>) = store
        .db
        .query_row(
            "SELECT status, role_id, expectation FROM tasks WHERE id = ?1",
            [followup],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(
        (status.as_str(), role.as_str(), expectation),
        ("received", "test-leader", None)
    );
    let count: i64 = store
        .db
        .query_row(
            "SELECT count(*) FROM tasks WHERE role_id = 'test-worker'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(count, 0);
    let audit = store.human_audit(task).unwrap();
    assert_eq!(audit.len(), 1);
    assert_eq!(audit[0].actor_id, "fixture-resolver");
}

#[test]
fn decline_closes_a_wait_without_issuing_a_task_or_authorizing_a_new_plan() {
    let mut store =
        Store::open(std::path::Path::new(":memory:"), std::path::PathBuf::new()).unwrap();
    let policy = seed_resolver(&store);
    let (task, attempt) = seed_resolution_subject(&store, "synthetic-case-b");
    let actor = store
        .authorize_human_task(task, RESOLVER_TOKEN, &policy, HumanAction::Plan)
        .unwrap();
    let request = Clarify {
        expected_version: 1,
        reply_key: "fixture-decline".into(),
        decision: ClarificationDecision::Decline {
            note: "No approved synthetic rule".into(),
        },
    };
    let (declined, created) = store.clarify_plan(task, request, 3, &actor).unwrap();
    assert!(created);
    assert_eq!(declined.status, "needs_clarification");
    assert_eq!(declined.clarification_state.as_deref(), Some("declined"));
    assert!(declined.followup_leader_task_id.is_none());
    assert!(matches!(
        store.clarify_plan(task, supplement(1, "cannot-override"), 4, &actor),
        Err(Error::Conflict(_))
    ));
    assert!(matches!(
        store.propose_plan(
            task,
            Propose {
                expected_version: 1,
                leader_attempt_id: attempt,
                proposal_digest: "1".repeat(64),
            },
            4,
            &actor
        ),
        Err(Error::Conflict(_))
    ));
    let count: i64 = store
        .db
        .query_row("SELECT count(*) FROM tasks", [], |row| row.get(0))
        .unwrap();
    assert_eq!(count, 1);
}

fn claim_leader(store: &mut Store, now: i64) -> Option<Claim> {
    store
        .claim(
            ClaimRequest {
                runner_id: "planning-runner".into(),
                role_ids: vec![RoleId::Leader],
                manifest_envelope_version: None,
                defect_verification: false,
                seal_verification: false,
                impact_verification: false,
            },
            now,
            &RunnerPrincipal::Fixture,
        )
        .unwrap()
}

fn submit_leader(
    store: &mut Store,
    claim: &Claim,
    now: i64,
    content: serde_json::Value,
    outcome: Outcome,
) {
    let fence = Fence {
        runner_id: "planning-runner".into(),
        generation: claim.generation,
        role_id: Some(RoleId::Leader),
    };
    store
        .loaded(
            claim.attempt_id,
            Loaded {
                fence: fence.clone(),
                manifest_digest: digest(b"[]"),
                assets: Vec::new(),
                workspace_id: Some(format!("planning-{}", claim.attempt_id)),
                load_provenance: Vec::new(),
                manifest_id: None,
                manifest_envelope_digest: None,
            },
            now,
        )
        .unwrap();
    store.start(claim.attempt_id, fence.clone(), now).unwrap();
    let content = content.to_string();
    let hash = digest(content.as_bytes());
    store
        .upload_evidence(
            claim.attempt_id,
            EvidenceUpload {
                fence: fence.clone(),
                digest: hash.clone(),
                content,
            },
            now,
        )
        .unwrap();
    let submission = Submission {
        fence,
        outcome,
        evidence: vec![Evidence {
            reference: format!("{hash}.json"),
            digest: hash,
        }],
    };
    store.submit(claim.attempt_id, submission, now).unwrap();
}

#[test]
fn automatic_leader_schedules_initial_and_answered_rounds_without_releasing_worker() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("auto-planning.sqlite");
    let proof = tmp.path().join("evidence");
    let now = crate::unix_seconds().unwrap();
    let mut store = Store::open(&db, proof.clone()).unwrap();
    store
        .set_automatic_leader_project("synthetic-refunds".into())
        .unwrap();
    let policy = seed_resolver(&store);
    let intake = |project: &str, key: &str| Intake {
        project_id: project.into(),
        source: "direct-intake".into(),
        external_id: key.into(),
        objective: "Check the refund record against the approved rule".into(),
        role_id: RoleId::Leader,
    };
    let (outside, _) = store
        .intake(intake("other-project", "outside"), now)
        .unwrap();
    assert_eq!(outside.status, "received");
    let (root, created) = store
        .intake(intake("synthetic-refunds", "first"), now)
        .unwrap();
    assert!(created);
    assert_eq!(root.status, "ready");
    let (replay, created) = store
        .intake(intake("synthetic-refunds", "first"), now)
        .unwrap();
    assert_eq!((replay.id, created), (root.id, false));
    let round = claim_leader(&mut store, now).unwrap();
    assert_eq!(round.task_id, root.id);
    let input = serde_json::from_str::<serde_json::Value>(&round.expectation).unwrap();
    assert_eq!(input["objective"], root.objective);
    assert_eq!(input["clarifications"], json!([]));
    submit_leader(
        &mut store,
        &round,
        now,
        json!({"kind":"leader_plan","disposition":"needs_clarification",
        "question":"Which approved rule applies?", "wait_reason":"missing_expectation", "items":[]}),
        Outcome::Inconclusive,
    );
    let waiting = store.plan(root.id, None).unwrap();
    assert_eq!(waiting.clarification_state.as_deref(), Some("open"));
    assert!(claim_leader(&mut store, now).is_none());
    assert!(
        store
            .authorize_human_task(root.id, WRONG_ROLE_TOKEN, &policy, HumanAction::Plan)
            .is_err()
    );
    let actor = store
        .authorize_human_task(root.id, RESOLVER_TOKEN, &policy, HumanAction::Plan)
        .unwrap();
    let (answered, created) = store
        .clarify_plan(root.id, supplement(1, "actual-answer"), now, &actor)
        .unwrap();
    assert!(created);
    let child = answered.followup_leader_task_id.unwrap();
    drop(store);

    let mut store = Store::open(&db, proof).unwrap();
    let (replayed, created) = store
        .clarify_plan(root.id, supplement(1, "actual-answer"), now, &actor)
        .unwrap();
    assert_eq!(
        (replayed.followup_leader_task_id, created),
        (Some(child), false)
    );
    let round = claim_leader(&mut store, now).unwrap();
    assert_eq!(round.task_id, child);
    let input = serde_json::from_str::<serde_json::Value>(&round.expectation).unwrap();
    assert_eq!(input["objective"], root.objective);
    assert_eq!(
        input["clarifications"][0]["basis_reference"],
        "fixture-rule:refund-r2"
    );
    submit_leader(
        &mut store,
        &round,
        now,
        json!({"kind":"leader_plan","disposition":"ready",
        "items":[{"key":"verify-r2", "objective":"Check rule r2", "expectation":"Record matches the approved amount",
            "manifest":{"assets":[],"digest":digest(b"[]")}}]}),
        Outcome::Passed,
    );
    let candidate = store.plan(root.id, None).unwrap();
    assert_eq!(
        (candidate.version, candidate.status.as_str()),
        (2, "proposed")
    );
    assert!(candidate.items[0].worker_task_id.is_none());
    assert_eq!(
        store
            .plan(root.id, Some(1))
            .unwrap()
            .clarification_state
            .as_deref(),
        Some("supplemented")
    );
    let approved = store
        .approve_plan(
            root.id,
            Approve {
                expected_version: 2,
                leader_attempt_id: candidate.leader_attempt_id,
                proposal_digest: candidate.proposal_digest,
                note: "Approve the new plan explicitly".into(),
                demand_delivery: false,
            },
            now,
            &actor,
        )
        .unwrap();
    assert!(approved.items[0].worker_task_id.is_some());
}
