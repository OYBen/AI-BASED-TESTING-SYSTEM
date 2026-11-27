use std::{sync::Barrier, thread};

use model_budget::{BudgetError, BudgetStore, Grant, Reconciliation, ReserveOutcome, Scope, Usage};

fn grant() -> Grant {
    Grant {
        id: "authorization-1".into(),
        scope: Scope {
            project_id: "refund-fixture".into(),
            purpose: "functional-test".into(),
            model: "deterministic-fixture".into(),
        },
        valid_from_unix_seconds: 100,
        valid_until_unix_seconds: 200,
        max_requests: 2,
        max_tokens: 100,
    }
}

#[test]
fn scopes_and_validity_are_checked_before_a_new_reservation() {
    let mut store = BudgetStore::open(":memory:").unwrap();
    let mut grant = grant();
    store.create_grant(&grant).unwrap();
    let original_scope = grant.scope.clone();
    for scope in [
        Scope {
            project_id: "other-project".into(),
            ..original_scope.clone()
        },
        Scope {
            purpose: "other-purpose".into(),
            ..original_scope.clone()
        },
        Scope {
            model: "other-model".into(),
            ..original_scope.clone()
        },
    ] {
        assert!(matches!(
            store.reserve(&grant.id, &scope, "request-1", 70, 150),
            Err(BudgetError::ScopeMismatch)
        ));
    }
    for now in [99, 200] {
        assert!(matches!(
            store.reserve(&grant.id, &original_scope, "request-1", 70, now),
            Err(BudgetError::GrantInactive)
        ));
    }
    assert_eq!(
        store
            .reserve(&grant.id, &original_scope, "request-1", 70, 100)
            .unwrap(),
        ReserveOutcome::Created
    );
    store.create_grant(&grant).unwrap();
    grant.max_tokens += 1;
    assert!(matches!(
        store.create_grant(&grant),
        Err(BudgetError::GrantConflict)
    ));
    assert!(matches!(
        store.reserve(&grant.id, &original_scope, "request-1", 69, 150),
        Err(BudgetError::ReservationConflict)
    ));

    let other_grant = Grant {
        id: "another-authorization".into(),
        ..grant.clone()
    };
    store.create_grant(&other_grant).unwrap();
    assert!(matches!(
        store.reserve(&other_grant.id, &original_scope, "request-1", 70, 150),
        Err(BudgetError::ReservationConflict)
    ));
    let other_project_grant = Grant {
        id: "other-project-authorization".into(),
        scope: Scope {
            project_id: "other-project".into(),
            ..original_scope.clone()
        },
        ..grant.clone()
    };
    store.create_grant(&other_project_grant).unwrap();
    assert_eq!(
        store
            .reserve(
                &other_project_grant.id,
                &other_project_grant.scope,
                "request-1",
                70,
                150
            )
            .unwrap(),
        ReserveOutcome::Created
    );
    assert_eq!(
        store.status(&grant.id, &original_scope).unwrap().requests,
        1
    );
}

#[test]
fn retains_unknown_usage_across_restart_and_reconciles_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("budget.sqlite");
    let grant = grant();
    let scope = &grant.scope;
    {
        let mut store = BudgetStore::open(&path).unwrap();
        store.create_grant(&grant).unwrap();
        assert_eq!(
            store
                .reserve(&grant.id, scope, "request-1", 70, 150)
                .unwrap(),
            ReserveOutcome::Created
        );
        assert_eq!(
            store
                .reconcile(&grant.id, scope, "request-1", Usage::Unknown)
                .unwrap(),
            Reconciliation::Pending
        );
        assert!(matches!(
            store.reserve(&grant.id, scope, "request-2", 31, 150),
            Err(BudgetError::Exhausted)
        ));
    }

    let mut store = BudgetStore::open(&path).unwrap();
    let status = store.status(&grant.id, scope).unwrap();
    assert_eq!((status.requests, status.charged_tokens), (1, 70));
    assert_eq!(
        store
            .reserve(&grant.id, scope, "request-1", 70, 200)
            .unwrap(),
        ReserveOutcome::Existing
    );
    for usage in [Usage::Measured(45), Usage::Measured(45), Usage::Unknown] {
        assert_eq!(
            store
                .reconcile(&grant.id, scope, "request-1", usage)
                .unwrap(),
            Reconciliation::Settled { tokens: 45 }
        );
    }
    assert!(matches!(
        store.reconcile(&grant.id, scope, "request-1", Usage::Measured(44)),
        Err(BudgetError::UsageConflict)
    ));
    assert_eq!(
        store
            .reserve(&grant.id, scope, "request-2", 55, 150)
            .unwrap(),
        ReserveOutcome::Created
    );
    let status = store.status(&grant.id, scope).unwrap();
    assert_eq!((status.requests, status.charged_tokens), (2, 100));
    assert_eq!(
        store
            .reconcile(&grant.id, scope, "request-2", Usage::Measured(0))
            .unwrap(),
        Reconciliation::Settled { tokens: 0 }
    );
    assert!(matches!(
        store.reserve(&grant.id, scope, "request-3", 1, 150),
        Err(BudgetError::Exhausted)
    ));
}

#[test]
fn a_measured_overrun_freezes_the_grant_and_survives_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("budget.sqlite");
    let grant = grant();
    let scope = &grant.scope;
    let mut store = BudgetStore::open(&path).unwrap();
    store.create_grant(&grant).unwrap();
    assert_eq!(
        store
            .reserve(&grant.id, scope, "request-1", 60, 150)
            .unwrap(),
        ReserveOutcome::Created
    );
    assert_eq!(
        store
            .reconcile(&grant.id, scope, "request-1", Usage::Measured(61))
            .unwrap(),
        Reconciliation::OverLimit { tokens: 61 }
    );
    drop(store);

    let mut store = BudgetStore::open(&path).unwrap();
    assert!(store.status(&grant.id, scope).unwrap().frozen);
    assert_eq!(
        store
            .reconcile(&grant.id, scope, "request-1", Usage::Unknown)
            .unwrap(),
        Reconciliation::OverLimit { tokens: 61 }
    );
    assert!(matches!(
        store.reserve(&grant.id, scope, "request-2", 1, 150),
        Err(BudgetError::GrantFrozen)
    ));
}

#[test]
fn competing_connections_cannot_exceed_the_grant() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("budget.sqlite");
    let mut store = BudgetStore::open(&path).unwrap();
    let grant = Grant {
        max_requests: 4,
        max_tokens: 35,
        ..grant()
    };
    store.create_grant(&grant).unwrap();
    let workers: Vec<_> = (0..8).map(|_| BudgetStore::open(&path).unwrap()).collect();
    let barrier = Barrier::new(workers.len());
    let mut created = 0;
    let mut exhausted = 0;
    thread::scope(|threads| {
        let pending: Vec<_> = workers
            .into_iter()
            .enumerate()
            .map(|(n, mut worker)| {
                let barrier = &barrier;
                let grant = &grant;
                threads.spawn(move || {
                    barrier.wait();
                    worker.reserve(&grant.id, &grant.scope, &format!("parallel-{n}"), 10, 150)
                })
            })
            .collect();
        for thread in pending {
            match thread.join().unwrap() {
                Ok(ReserveOutcome::Created) => created += 1,
                Err(BudgetError::Exhausted) => exhausted += 1,
                result => panic!("unexpected reserve result: {result:?}"),
            }
        }
    });
    assert_eq!((created, exhausted), (3, 5));
    let status = store.status(&grant.id, &grant.scope).unwrap();
    assert_eq!((status.requests, status.charged_tokens), (3, 30));
}
