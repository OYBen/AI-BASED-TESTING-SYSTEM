use std::sync::Arc;

use serde_json::{Value, json};

use super::*;
use crate::{
    human_api::{HumanAction, HumanPolicy},
    model::{Claim, ClaimRequest, EvidenceUpload, Fence, Outcome, Submission},
    runner_auth::RunnerPrincipal,
};

const PROJECT: &str = "local-refund";
const TOKEN: &str = "local-control-token";
const VERSION: &str = "release-1";
const TARGET: &str = "sealed-build-a";
const SOURCE_DIGEST: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn expectation(scenario: &str) -> Value {
    json!({
        "scenario":scenario,"refund_id":"refund-a","order_id":"order-a",
        "status":"refunded","amount_minor":100,"currency":"CNY"
    })
}

fn manifest() -> String {
    json!({"digest": evidence::digest(b"[]"),"assets":[]}).to_string()
}

fn seed_attempt(
    store: &Store,
    project: &str,
    id: &str,
    scenario: &str,
    outcome: &str,
) -> (i64, i64) {
    store.db.execute(
        "INSERT INTO tasks (project_id,source,external_id,objective,created_at,status,expectation,manifest)
         VALUES (?1,'seal-fixture',?2,'refund fixture',1,'submitted',?3,?4)",
        params![project, id, expectation(scenario).to_string(), manifest()],
    ).unwrap();
    let task = store.db.last_insert_rowid();
    store.db.execute(
        "INSERT INTO attempts (task_id,runner_id,generation,lease_expires_at,status,outcome,manifest,workspace_id,evidence)
         VALUES (?1,'prior-runner',1,2,'submitted',?2,?3,?4,'[]')",
        params![task, outcome, manifest(), id],
    ).unwrap();
    (task, store.db.last_insert_rowid())
}

fn seed_defect(store: &Store, project: &str, name: &str, scenario: &str, status: &str) -> i64 {
    let (task, attempt) = seed_attempt(store, project, name, scenario, "failed");
    store
        .db
        .execute(
            "INSERT INTO evidence_uploads VALUES (?1,?2,1,1)",
            params![attempt, SOURCE_DIGEST],
        )
        .unwrap();
    store
        .db
        .execute(
            "INSERT INTO tasks (project_id,source,external_id,objective,created_at,status,role_id)
         VALUES (?1,'seal-fixture-review',?2,'audit refund fixture',1,'submitted','test-auditor')",
            params![project, name],
        )
        .unwrap();
    let auditor = store.db.last_insert_rowid();
    store.db.execute(
        "INSERT INTO reviews (project_id,source_task_id,source_attempt_id,source_evidence,source_outcome,
                source_workspace_id,auditor_task_id,status,created_at,accepted_at)
         VALUES (?1,?2,?3,'[]','failed',?4,?5,'archived',1,2)",
        params![project, task, attempt, name, auditor],
    ).unwrap();
    let review = store.db.last_insert_rowid();
    store.db.execute(
        "INSERT INTO product_defects (project_id,external_id,source_review_id,source_task_id,source_attempt_id,
            source_evidence_digest,source_build_id,source_workspace_id,expectation,manifest,status,created_at,updated_at)
         VALUES (?1,?2,?3,?4,?5,?6,'previous-build',?2,?7,?8,?9,2,2)",
        params![project, name, review, task, attempt, SOURCE_DIGEST, expectation(scenario).to_string(), manifest(), status],
    ).unwrap();
    store.db.last_insert_rowid()
}

fn observations(scenario: &str, build: &str, amount_minor: i64) -> Value {
    let reading = json!({
        "state":"observed","record":{
            "build_id":build,"refund_id":"refund-a","order_id":"order-a",
            "receipt":{"status":"refunded","amount_minor":amount_minor,"currency":"CNY"}
        }
    });
    json!({"expectation":expectation(scenario),"api":reading,"web":reading})
}

fn probe(store: &Store, project: &str, name: &str) -> (i64, i64, String) {
    let (task, attempt) = seed_attempt(store, project, name, "normal", "passed");
    let content = json!({
        "schema_version":1,"execution_kind":"controlled_refund","task_id":task,"project_id":project,
        "attempt_id":attempt,"role_id":"test-worker","workspace_id":name,"outcome":"passed",
        "business_execution_performed":true,"observations":observations("normal", TARGET, 100)
    })
    .to_string();
    let digest = evidence::digest(content.as_bytes());
    evidence::publish(&store.evidence_dir, attempt, &digest, content.as_bytes()).unwrap();
    store
        .db
        .execute(
            "INSERT INTO evidence_uploads VALUES (?1,?2,?3,1)",
            params![attempt, digest, content.len() as i64],
        )
        .unwrap();
    let items = json!([{"reference":format!("{digest}.json"),"digest":digest}]).to_string();
    store
        .db
        .execute(
            "UPDATE attempts SET evidence=?2 WHERE id=?1",
            params![attempt, items],
        )
        .unwrap();
    (task, attempt, digest)
}

fn claim(store: &mut Store, now: i64, capable: bool) -> Option<Claim> {
    store
        .claim(
            ClaimRequest {
                runner_id: "seal-runner".into(),
                role_ids: vec![RoleId::Worker],
                manifest_envelope_version: None,
                defect_verification: true,
                seal_verification: capable,
                impact_verification: false,
            },
            now,
            &RunnerPrincipal::Fixture,
        )
        .unwrap()
}

fn submit(
    store: &mut Store,
    claim: &Claim,
    fence: Fence,
    now: i64,
    build: &str,
    outcome: Outcome,
) -> Result<(), Error> {
    let context = claim.seal_context.as_ref().unwrap();
    let amount = if outcome.as_str() == "passed" {
        100
    } else {
        90
    };
    let content = json!({
        "schema_version":1,"execution_kind":"controlled_refund_seal_regression","task_id":claim.task_id,
        "project_id":PROJECT,"attempt_id":claim.attempt_id,"role_id":"test-worker","workspace_id":"sealed-workspace",
        "outcome":outcome.as_str(),"business_execution_performed":true,"seal_context":context,
        "observations":observations(&context.scenario, build, amount)
    }).to_string();
    let digest = evidence::digest(content.as_bytes());
    store.upload_evidence(
        claim.attempt_id,
        EvidenceUpload {
            fence: fence.clone(),
            digest: digest.clone(),
            content,
        },
        now,
    )?;
    store.submit(
        claim.attempt_id,
        Submission {
            fence,
            outcome,
            evidence: vec![Evidence {
                reference: format!("{digest}.json"),
                digest,
            }],
        },
        now,
    )?;
    Ok(())
}

#[test]
fn sealed_regression_freezes_legacy_and_regular_members_then_records_pinned_replays() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("coordinator.db");
    let evidence = directory.path().join("evidence");
    let mut store = Store::open(&path, evidence.clone()).unwrap();
    let now = crate::unix_seconds().unwrap();
    let (authority, deployment, digest) = probe(&store, PROJECT, "local-probe");
    let (_, foreign_deployment, foreign_digest) = probe(&store, "foreign", "foreign-probe");
    let legacy = seed_defect(&store, PROJECT, "legacy", "violation", "legacy_handoff");
    let regular = seed_defect(&store, PROJECT, "regular", "normal", "closed");
    let foreign = seed_defect(&store, "foreign", "foreign-defect", "normal", "reopened");
    store
        .db
        .execute(
            "INSERT INTO defect_handoffs VALUES (?1,?2,'fixture-team',9999,'handed off',2)",
            params![legacy, VERSION],
        )
        .unwrap();
    let policy = HumanPolicy::new(false, Arc::from(TOKEN), None, None, None, &[]);
    let actor = store
        .authorize_human_task(authority, TOKEN, &policy, HumanAction::Control)
        .unwrap();
    let membership = |revision, ids| Membership {
        expected_revision: revision,
        defect_ids: ids,
    };
    let target = |revision, build: &str, attempt, digest: &str| SealBuild {
        membership_revision: revision,
        target_build_id: build.into(),
        deployment_attempt_id: attempt,
        deployment_evidence_digest: digest.into(),
    };
    assert!(matches!(
        store.set_seal_membership(PROJECT, VERSION, membership(0, vec![legacy]), now, &actor),
        Err(Error::NotFound)
    ));
    assert!(matches!(
        store.set_seal_policy(
            "foreign",
            SealPolicyInput {
                authority_task_id: authority,
                enabled: true
            },
            now,
            &actor
        ),
        Err(Error::NotFound)
    ));
    store
        .set_seal_policy(
            PROJECT,
            SealPolicyInput {
                authority_task_id: authority,
                enabled: true,
            },
            now,
            &actor,
        )
        .unwrap();
    assert!(matches!(
        store.set_seal_membership(PROJECT, VERSION, membership(0, vec![regular]), now, &actor),
        Err(Error::Conflict(_))
    ));
    assert!(matches!(
        store.set_seal_membership(
            PROJECT,
            VERSION,
            membership(0, vec![legacy, foreign]),
            now,
            &actor
        ),
        Err(Error::NotFound)
    ));
    let draft = store
        .set_seal_membership(
            PROJECT,
            VERSION,
            membership(0, vec![regular, legacy]),
            now,
            &actor,
        )
        .unwrap();
    assert_eq!(draft.membership_revision, 1);
    assert_eq!(draft.status, "membership_draft");
    assert!(matches!(
        store.seal_build(
            PROJECT,
            VERSION,
            target(1, TARGET, foreign_deployment, &foreign_digest),
            now,
            &actor
        ),
        Err(Error::Conflict(_))
    ));
    assert!(matches!(
        store.seal_build(
            PROJECT,
            VERSION,
            target(1, "wrong-build", deployment, &digest),
            now,
            &actor
        ),
        Err(Error::Conflict(_))
    ));
    assert!(matches!(
        store.seal_build(
            PROJECT,
            VERSION,
            target(2, TARGET, deployment, &digest),
            now,
            &actor
        ),
        Err(Error::Conflict(_))
    ));
    let (sealed, created) = store
        .seal_build(
            PROJECT,
            VERSION,
            target(1, TARGET, deployment, &digest),
            now,
            &actor,
        )
        .unwrap();
    assert!(created);
    assert_eq!(sealed.status, "pending");
    assert!(sealed.members[0].legacy_handoff.is_some());
    assert!(sealed.members[1].legacy_handoff.is_none());
    assert!(
        sealed
            .members
            .iter()
            .all(|m| m.result.is_none() && m.verification_task_id.is_some())
    );
    assert!(
        !store
            .seal_build(
                PROJECT,
                VERSION,
                target(1, TARGET, deployment, &digest),
                now,
                &actor
            )
            .unwrap()
            .1
    );
    assert!(matches!(
        store.set_seal_membership(PROJECT, VERSION, membership(1, vec![legacy]), now, &actor),
        Err(Error::Conflict(_))
    ));
    assert!(matches!(
        require_open_release(&store.db, PROJECT, VERSION),
        Err(Error::Conflict(_))
    ));
    assert!(claim(&mut store, now, false).is_none());
    drop(store);

    let mut store = Store::open(&path, evidence).unwrap();
    for (member, outcome) in [(legacy, Outcome::Failed), (regular, Outcome::Passed)] {
        let work = claim(&mut store, now, true).unwrap();
        let context = work.seal_context.as_ref().unwrap();
        assert_eq!(context.regression_id, sealed.id);
        assert_eq!(context.defect_id, member);
        assert_eq!(context.target_build_id, TARGET);
        assert!(work.defect_context.is_none());
        let fence = Fence {
            runner_id: "seal-runner".into(),
            generation: work.generation,
            role_id: Some(RoleId::Worker),
        };
        store
            .db
            .execute(
                "UPDATE attempts SET status='loaded', workspace_id='sealed-workspace' WHERE id=?1",
                [work.attempt_id],
            )
            .unwrap();
        store
            .db
            .execute(
                "UPDATE tasks SET status='loaded' WHERE id=?1",
                [work.task_id],
            )
            .unwrap();
        if member == legacy {
            store
                .set_seal_policy(
                    PROJECT,
                    SealPolicyInput {
                        authority_task_id: authority,
                        enabled: false,
                    },
                    now,
                    &actor,
                )
                .unwrap();
            assert!(matches!(
                store.start(work.attempt_id, fence.clone(), now),
                Err(Error::Conflict(_))
            ));
            assert!(claim(&mut store, now, true).is_none());
            store
                .set_seal_policy(
                    PROJECT,
                    SealPolicyInput {
                        authority_task_id: authority,
                        enabled: true,
                    },
                    now,
                    &actor,
                )
                .unwrap();
        }
        store.start(work.attempt_id, fence.clone(), now).unwrap();
        assert!(matches!(
            submit(
                &mut store,
                &work,
                fence.clone(),
                now,
                "wrong-build",
                if member == legacy {
                    Outcome::Failed
                } else {
                    Outcome::Passed
                }
            ),
            Err(Error::Conflict(_))
        ));
        submit(&mut store, &work, fence, now, TARGET, outcome).unwrap();
    }
    let report = store.seal_regression(PROJECT, VERSION).unwrap();
    assert_eq!(report.status, "completed");
    assert_eq!(report.conclusion, Some("still_reproduces"));
    assert_eq!(
        report.members[0].result.as_deref(),
        Some("still_reproduces")
    );
    assert!(report.members[0].requires_legacy_review);
    assert_eq!(report.members[1].result.as_deref(), Some("passed"));
    assert!(
        report.members.iter().all(
            |m| m.verification_attempt_id.is_some() && m.verification_evidence_digest.is_some()
        )
    );
    for (member, original_status) in [(legacy, "legacy_handoff"), (regular, "closed")] {
        let status: String = store
            .db
            .query_row(
                "SELECT status FROM product_defects WHERE id=?1",
                [member],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(status, original_status);
    }
}
