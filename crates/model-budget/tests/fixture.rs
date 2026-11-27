use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpListener},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use model_budget::{
    BudgetError, BudgetStore, Grant, Reconciliation, Scope, Usage,
    fixture::{FIXTURE_MAX_TOTAL_TOKENS, FIXTURE_MODEL, FixtureError, FixtureTransport},
};
use serde_json::{Value, json};

fn authorized_fixture(max_requests: u64) -> (BudgetStore, Grant) {
    let mut store = BudgetStore::open(":memory:").unwrap();
    let grant = Grant {
        id: "fixture-grant".into(),
        scope: Scope {
            project_id: "refund-fixture".into(),
            purpose: "model-budget-test".into(),
            model: FIXTURE_MODEL.into(),
        },
        valid_from_unix_seconds: 100,
        valid_until_unix_seconds: 200,
        max_requests,
        max_tokens: 40,
    };
    store.create_grant(&grant).unwrap();
    (store, grant)
}

enum ProviderReply {
    Measured(u64),
    NoUsage,
    Redirect(SocketAddr),
}

fn provider(reply: ProviderReply) -> (SocketAddr, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();
    let server = thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(3);
        let (mut stream, peer) = loop {
            match listener.accept() {
                Ok(connection) => break connection,
                Err(error)
                    if error.kind() == std::io::ErrorKind::WouldBlock
                        && Instant::now() < deadline =>
                {
                    thread::sleep(Duration::from_millis(2));
                }
                Err(error) => panic!("fixture accept: {error}"),
            }
        };
        assert!(peer.ip().is_loopback());
        stream.set_nonblocking(false).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(2)))
            .unwrap();

        let body: Value = {
            let mut input = BufReader::new(&mut stream);
            let mut line = String::new();
            input.read_line(&mut line).unwrap();
            assert_eq!(line, "POST /v1/budget-fixture HTTP/1.1\r\n");
            let mut content_length = None;
            loop {
                line.clear();
                assert_ne!(input.read_line(&mut line).unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                let (header, value) = line.split_once(':').unwrap();
                assert!(!header.eq_ignore_ascii_case("authorization"));
                if header.eq_ignore_ascii_case("content-length") {
                    content_length = Some(value.trim().parse::<usize>().unwrap());
                }
            }
            let mut bytes = vec![0; content_length.unwrap()];
            input.read_exact(&mut bytes).unwrap();
            serde_json::from_slice(&bytes).unwrap()
        };
        assert_eq!(
            body,
            json!({
                "request_key": "request-1",
                "model": FIXTURE_MODEL,
                "max_billable_tokens": FIXTURE_MAX_TOTAL_TOKENS
            })
        );

        if let ProviderReply::Redirect(target) = reply {
            write!(stream, "HTTP/1.1 307 Temporary Redirect\r\nLocation: http://{target}/redirect\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
            return;
        }
        let mut report = json!({ "request_key": body["request_key"], "model": FIXTURE_MODEL });
        if let ProviderReply::Measured(tokens) = reply {
            report["usage"] = json!({ "total_tokens": tokens });
        }
        let bytes = serde_json::to_vec(&report).unwrap();
        write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", bytes.len()).unwrap();
        stream.write_all(&bytes).unwrap();
    });
    (address, server)
}

#[test]
fn settles_reported_usage_and_rejects_replay_exhaustion_and_expiry_before_sending() {
    let (address, server) = provider(ProviderReply::Measured(7));
    let (mut store, grant) = authorized_fixture(1);
    let transport = FixtureTransport::new(address, grant.id.clone(), grant.scope.clone()).unwrap();
    assert_eq!(transport.call(&mut store, "request-1", || 150).unwrap(), 7);
    server.join().unwrap();
    assert!(matches!(
        transport.call(&mut store, "request-1", || 150),
        Err(FixtureError::AlreadyReserved)
    ));
    assert!(matches!(
        transport.call(&mut store, "request-2", || 150),
        Err(FixtureError::Budget(BudgetError::Exhausted))
    ));
    assert!(matches!(
        transport.call(&mut store, "request-3", || 200),
        Err(FixtureError::Budget(BudgetError::GrantInactive))
    ));
    let status = store.status(&grant.id, &grant.scope).unwrap();
    assert_eq!((status.requests, status.charged_tokens), (1, 7));
}

#[test]
fn missing_usage_or_redirect_retains_the_full_reservation() {
    let redirect_target = TcpListener::bind("127.0.0.1:0").unwrap();
    redirect_target.set_nonblocking(true).unwrap();
    for reply in [
        ProviderReply::NoUsage,
        ProviderReply::Redirect(redirect_target.local_addr().unwrap()),
    ] {
        let (address, server) = provider(reply);
        let (mut store, grant) = authorized_fixture(2);
        let transport =
            FixtureTransport::new(address, grant.id.clone(), grant.scope.clone()).unwrap();
        assert!(matches!(
            transport.call(&mut store, "request-1", || 150),
            Err(FixtureError::UsageUnknown)
        ));
        server.join().unwrap();
        assert!(matches!(
            transport.call(&mut store, "request-1", || 150),
            Err(FixtureError::AlreadyReserved)
        ));
        assert_eq!(
            store
                .reconcile(&grant.id, &grant.scope, "request-1", Usage::Unknown)
                .unwrap(),
            Reconciliation::Pending
        );
        let status = store.status(&grant.id, &grant.scope).unwrap();
        assert_eq!(
            (status.requests, status.charged_tokens),
            (1, FIXTURE_MAX_TOTAL_TOKENS)
        );
    }
    assert_eq!(
        redirect_target.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
fn measured_usage_above_fixture_ceiling_freezes_new_calls() {
    let (address, server) = provider(ProviderReply::Measured(FIXTURE_MAX_TOTAL_TOKENS + 1));
    let (mut store, grant) = authorized_fixture(2);
    let transport = FixtureTransport::new(address, grant.id.clone(), grant.scope.clone()).unwrap();
    assert!(matches!(
        transport.call(&mut store, "request-1", || 150),
        Err(FixtureError::MeasuredOverLimit { tokens: 13 })
    ));
    server.join().unwrap();
    assert!(store.status(&grant.id, &grant.scope).unwrap().frozen);
    assert!(matches!(
        transport.call(&mut store, "request-2", || 150),
        Err(FixtureError::Budget(BudgetError::GrantFrozen))
    ));
}

#[test]
fn rechecks_time_after_reservation_and_limits_the_fixture_address_and_model() {
    let (mut store, grant) = authorized_fixture(2);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let transport = FixtureTransport::new(address, grant.id.clone(), grant.scope.clone()).unwrap();
    let mut times = [199, 200].into_iter();
    assert!(matches!(
        transport.call(&mut store, "request-1", || times.next().unwrap()),
        Err(FixtureError::Budget(BudgetError::GrantInactive))
    ));
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    let status = store.status(&grant.id, &grant.scope).unwrap();
    assert_eq!((status.requests, status.charged_tokens), (1, 0));

    for rejected in ["192.0.2.10:8080", "127.0.0.1:0"] {
        assert!(matches!(
            FixtureTransport::new(
                rejected.parse().unwrap(),
                grant.id.clone(),
                grant.scope.clone()
            ),
            Err(FixtureError::InvalidEndpoint)
        ));
    }
    let mismatched = Scope {
        model: "other-model".into(),
        ..grant.scope.clone()
    };
    assert!(matches!(
        FixtureTransport::new(address, grant.id, mismatched),
        Err(FixtureError::InvalidModel)
    ));
}
