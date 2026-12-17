use super::*;
use crate::{
    inspector::{CommandReceipt, InspectorReportIdentity, RegisterNode},
    model::{Fence, RoleId},
};

fn seeded_fixture(store: &Store, now: i64) -> (i64, i64) {
    store.db.execute_batch(
        "INSERT INTO workspaces(id,organization_id) VALUES ('synthetic-control','synthetic-org');
         UPDATE workspace_membership_authority SET mode='members';",
    ).unwrap();
    for principal in ["control-operator", "control-approver", "control-issuer"] {
        store
            .db
            .execute(
                "INSERT INTO workspace_principals(id,kind) VALUES (?1,'person')",
                [principal],
            )
            .unwrap();
        store.db.execute(
            "INSERT INTO workbench_accounts(username,principal_id,display_name,password_salt,password_hash,password_rounds,created_at)
             VALUES (?1,?1,?1,zeroblob(16),zeroblob(32),1,?2)",
            params![principal, now],
        ).unwrap();
        store.db.execute(
            "INSERT INTO workspace_memberships(workspace_id,principal_id,base_role,joined_at,changed_by)
             VALUES ('synthetic-control',?1,'editor',?2,'control-issuer')",
            params![principal, now],
        ).unwrap();
    }
    store.db.execute(
        "INSERT INTO tasks(source,external_id,objective,status,created_at,role_id)
         VALUES ('fixture','control-task','Synthetic execution-control path','running',?1,'test-worker')",
        [now],
    ).unwrap();
    let task = store.db.last_insert_rowid();
    store.db.execute(
        "INSERT INTO task_scopes(task_id,workspace_id,origin_workspace_id) VALUES (?1,'synthetic-control','synthetic-control')",
        [task],
    ).unwrap();
    store.db.execute(
        "INSERT INTO attempts(task_id,runner_id,generation,lease_expires_at,status,role_id,workspace_id,checkpoint)
         VALUES (?1,'control-runner',1,?2,'running','test-worker','isolated-runner-workdir','fixture-checkpoint')",
        params![task, now + 3600],
    ).unwrap();
    let attempt = store.db.last_insert_rowid();
    store.db.execute(
        "INSERT INTO events(task_id,attempt_id,kind,at) VALUES (?1,?2,'claimed',?3),(?1,?2,'running',?3)",
        params![task, attempt, now],
    ).unwrap();
    (task, attempt)
}

fn seed_issued(store: &Store, task: i64, action: ControlDutyAction, now: i64) -> i64 {
    let target = control_duty_target(&store.db, task, action).unwrap();
    let source_key = digest(
        format!(
            "synthetic-control-source:{}:{}",
            action.action_key(),
            target.binding_digest
        )
        .as_bytes(),
    );
    super::super::workspace_duty_authority_sources::register(
        &store.db,
        &source_key,
        "task",
        "control-approver",
        "control-issuer",
        &digest(b"synthetic control authority"),
        Some(now + 3600),
        now,
    )
    .unwrap();
    store.db.execute(
        "INSERT INTO workspace_business_duty_appointments(action,task_id,workspace_id,scope_version,business_version,
          object_kind,object_id,binding_digest,selector,approval_source,issuer_id,approver_id,grantee_id,
          grantee_membership_id,membership_version,registered_by,registered_at,request_key,expires_at,approved_at,issued_at,source_key)
         SELECT ?1,?2,m.workspace_id,1,(SELECT coalesce(max(id),0) FROM events WHERE task_id=?2),
          ?3,?4,?5,'{}','synthetic upstream duty','control-issuer','control-approver',m.principal_id,
          m.id,m.version,'control-issuer',?6,?1,?6+3600,?6,?6,?7
         FROM workspace_memberships m WHERE m.principal_id='control-operator'",
        params![action.action_key(), task, target.object_kind, target.object_id, target.binding_digest, now, source_key],
    ).unwrap();
    store.db.last_insert_rowid()
}

fn consumption(store: &Store, id: i64) -> bool {
    store
        .db
        .query_row(
            "SELECT consumed_at IS NOT NULL FROM workspace_business_duty_appointments WHERE id=?1",
            [id],
            |row| row.get(0),
        )
        .unwrap()
}

fn receipt(attempt: i64, sequence: i64, now: i64, exit: bool) -> CommandReceipt {
    CommandReceipt {
        identity: InspectorReportIdentity {
            inspector_id: "control-inspector".into(),
            attempt_id: attempt,
            sequence,
            observed_at: now,
            fence: Fence {
                runner_id: "control-runner".into(),
                generation: 1,
                role_id: Some(RoleId::Worker),
            },
            workspace_id: Some("isolated-runner-workdir".into()),
        },
        exit_observed: exit,
        observation: if exit {
            "synthetic process exited".into()
        } else {
            "synthetic exit still unobserved".into()
        },
    }
}

#[test]
fn scoped_pause_takeover_and_handback_require_distinct_duties_and_actual_exit() {
    let temp = tempfile::tempdir().unwrap();
    let mut store = Store::open(
        &temp.path().join("coordinator.sqlite"),
        temp.path().join("evidence"),
    )
    .unwrap();
    let now = crate::unix_seconds().unwrap();
    let (task, attempt) = seeded_fixture(&store, now);
    let operator = HumanActor::workspace("control-operator", "leader", 1);
    let create_decision = |key: &str, version, action| Decision {
        request_key: key.into(),
        expected_version: version,
        attempt_id: attempt,
        generation: 1,
        action,
    };
    let pause = create_decision(
        "pause",
        0,
        Action::Pause {
            reason: "Pause the synthetic attempt".into(),
        },
    );
    let unapproved_takeover = create_decision(
        "unapproved",
        0,
        Action::TakeOver {
            reason: "Unapproved change of control".into(),
        },
    );
    assert!(matches!(
        store.decide_execution_control(task, &pause, now, &operator),
        Err(Error::Forbidden(_))
    ));
    let pause_duty = seed_issued(&store, task, ControlDutyAction::Pause, now);
    assert!(matches!(
        store.decide_execution_control(task, &unapproved_takeover, now, &operator),
        Err(Error::Forbidden(_))
    ));
    assert!(!consumption(&store, pause_duty));
    let paused = store
        .decide_execution_control(task, &pause, now, &operator)
        .unwrap();
    assert_eq!(paused.state, "stop_pending");
    assert!(consumption(&store, pause_duty));

    store
        .register_inspector(
            RegisterNode {
                inspector_id: "control-inspector".into(),
                runner_id: "control-runner".into(),
            },
            now,
        )
        .unwrap();
    let command = store
        .inspector_commands("control-inspector")
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(command.attempt_id, attempt);
    store
        .inspector_receipt(command.id, receipt(attempt, 1, now + 1, false), now + 1)
        .unwrap();
    assert_eq!(store.execution_control(task).unwrap().state, "stop_pending");
    assert!(matches!(
        control_duty_target(&store.db, task, ControlDutyAction::HandBack),
        Err(Error::Conflict(_))
    ));

    let takeover_duty = seed_issued(&store, task, ControlDutyAction::TakeOver, now + 1);
    let mut stale_takeover = create_decision(
        "takeover-stale",
        1,
        Action::TakeOver {
            reason: "Stale generation".into(),
        },
    );
    stale_takeover.generation += 1;
    assert!(matches!(
        store.decide_execution_control(task, &stale_takeover, now + 1, &operator),
        Err(Error::Conflict(_))
    ));
    assert!(!consumption(&store, takeover_duty));
    let takeover = create_decision(
        "takeover",
        1,
        Action::TakeOver {
            reason: "Request manual control".into(),
        },
    );
    let pending = store
        .decide_execution_control(task, &takeover, now + 1, &operator)
        .unwrap();
    assert_eq!(pending.state, "stop_pending");
    assert!(
        pending
            .recovery_blockers
            .contains(&"physical_stop_unconfirmed")
    );
    assert!(consumption(&store, takeover_duty));

    store
        .inspector_receipt(command.id, receipt(attempt, 2, now + 2, true), now + 2)
        .unwrap();
    let manual = store.execution_control(task).unwrap();
    assert_eq!(manual.state, "manual");
    assert_eq!(manual.version, 2);
    let handback_duty = seed_issued(&store, task, ControlDutyAction::HandBack, now + 2);
    let checkpoint_digest = manual.attempt.unwrap().checkpoint_digest;
    let request_handback = |key: &str, checkpoint_digest| {
        create_decision(
            key,
            2,
            Action::HandBack {
                reconciliation_reference: "synthetic side effects reconciled".into(),
                recovery: Recovery::RestartFromFrozenManifest { checkpoint_digest },
            },
        )
    };
    let wrong_checkpoint = request_handback("wrong-checkpoint", None);
    assert!(matches!(
        store.decide_execution_control(task, &wrong_checkpoint, now + 2, &operator),
        Err(Error::Conflict(_))
    ));
    assert!(!consumption(&store, handback_duty));

    store.db.execute("INSERT INTO fixture_tool_resources(project_id,resource_key) VALUES ('fixture','control-resource')", []).unwrap();
    let resource = store.db.last_insert_rowid();
    store.db.execute(
        "INSERT INTO tool_operations(task_id,operation_id,attempt_id,generation,resource_id,parameter_digest,
         value,state,created_at,updated_at) VALUES (?1,'unknown-effect',?2,1,?3,'synthetic',1,'unknown',?4,?4)",
        params![task, attempt, resource, now + 3],
    ).unwrap();
    let handback = request_handback("handback", checkpoint_digest);
    assert!(matches!(
        store.decide_execution_control(task, &handback, now + 3, &operator),
        Err(Error::Conflict(_))
    ));
    assert!(!consumption(&store, handback_duty));
    assert_eq!(store.execution_control(task).unwrap().state, "manual");
    store
        .db
        .execute(
            "UPDATE tool_operations SET state='no_effect' WHERE operation_id='unknown-effect'",
            [],
        )
        .unwrap();

    let returned = store
        .decide_execution_control(task, &handback, now + 4, &operator)
        .unwrap();
    assert_eq!(returned.state, "automation");
    assert_eq!(returned.task_status, "ready");
    assert_eq!(returned.version, 3);
    assert!(consumption(&store, handback_duty));
    assert_eq!(
        store
            .decide_execution_control(task, &handback, now + 4, &operator)
            .unwrap()
            .version,
        3
    );
    let controls: i64 = store
        .db
        .query_row("SELECT count(*) FROM task_control_decisions", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(controls, 3);
}
