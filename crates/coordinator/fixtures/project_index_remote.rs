use super::*;
use axum::{Json, Router, routing::post};
use std::sync::{Arc, Mutex};

#[test]
fn ledger_fails_closed() {
    let mut s = State::default();
    let key = "memory:one".to_string();
    let allowed = BTreeSet::from([key.clone()]);
    s.known = allowed.clone();
    s.ready = allowed.clone();
    assert!(!permitted(&s, true, &allowed));
    s.hashes.insert(key.clone(), "verified".into());
    assert!(permitted(&s, true, &allowed));
    assert!(!permitted(&s, true, &BTreeSet::new()));
    s.pending.insert("memory:foreign".into());
    assert!(!permitted(&s, true, &allowed));
    s.pending.clear();
    s.blocked.insert("memory".into());
    assert!(!permitted(&s, true, &allowed));
}
#[tokio::test]
#[ignore = "requires operator-provided Hindsight profile, isolated banks and real CLI"]
async fn remote_roles() {
    let root = PathBuf::from(std::env::var_os("SPECUS_TEST_PROFILE").unwrap());
    let token = String::from_utf8(
        super::super::managed_credentials::host_protect(
            &std::fs::read(root.join("token.dpapi")).unwrap(),
            true,
        )
        .unwrap(),
    )
    .unwrap();
    let mut cfg: Config =
        serde_json::from_slice(&std::fs::read(root.join("scope.json")).unwrap()).unwrap();
    assert_eq!(cfg.endpoint, std::env::var("SPECUS_TEST_ORIGIN").unwrap());
    let dir = tempfile::tempdir().unwrap();
    cfg.prefix = format!(
        "specus-fixture-{}",
        &digest(dir.path().to_string_lossy().as_bytes())[..20]
    );
    cfg.workspace = "qa".into();
    cfg.project = "plain".into();
    cfg.subject = "fixture".into();
    cfg.sources.clear();
    println!("isolated prefix {}", cfg.prefix);
    let r = Arc::new(Service {
        dir: dir.path().into(),
        cfg,
        token,
        http: Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(45))
            .build()
            .unwrap(),
    });
    let mut s = State::default();
    let k = "冷藏装卸时钟标准：重新联网后的交接时刻只采信远端校时源，须显示时区偏移。";
    let m =
        "冷藏装卸历史观察：交接时刻有偏移标记仍可能取自本机。查校时历史里的来源字段能排除误判。";
    let mid = digest(m.as_bytes());
    let kid = digest(k.as_bytes());
    let allow = BTreeSet::from([format!("memory:{mid}"), format!("knowledge:{kid}")]);
    for (mem, text) in [(false, k), (true, m)] {
        let docs = Docs::from([(digest(text.as_bytes()), text.to_string())]);
        r.ensure(&mut s, mem).await.unwrap();
        for _ in 0..40 {
            r.reconcile(&mut s, mem, &docs, None).await.unwrap();
            if permitted(&s, mem, &allow)
                && search(&r, mem, "冷藏装卸交接时刻", &allow)
                    .await
                    .is_some_and(|v| !v.is_empty())
            {
                break;
            }
            tokio::time::sleep(Duration::from_secs(3)).await;
        }
        assert!(
            search(&r, mem, "冷藏装卸交接时刻", &allow)
                .await
                .is_some_and(|v| !v.is_empty())
        );
        assert!(
            search(&r, mem, "冷藏装卸交接时刻", &BTreeSet::new())
                .await
                .is_none()
        );
        println!("mem={mem} verified remote recall + denied empty scope");
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let actions = Arc::new(Mutex::new(vec![]));
    let (service, log) = (r.clone(), actions.clone());
    let grants = allow.clone();
    let route = post(move |Json(body): Json<Value>| {
        let (r, log, allow, mid, kid) = (
            service.clone(),
            log.clone(),
            grants.clone(),
            mid.clone(),
            kid.clone(),
        );
        async move {
            let a = body["action"].as_str().unwrap();
            let mut v = json!({"references":[{"id":mid}],"snapshot":"fixture"});
            if a == "query" {
                let q = body["query"].as_str().unwrap();
                let (x, y) =
                    tokio::join!(search(&r, true, q, &allow), search(&r, false, q, &allow));
                let hit = x.unwrap().iter().flatten().any(|i| i == &mid);
                let doc = y.unwrap().iter().flatten().any(|i| i == &kid);
                println!("matched memory={hit} knowledge={doc}");
                v["hits"] = if hit {
                    json!([{"reference":{"id":mid},"subject":"交接时刻"}])
                } else {
                    json!([])
                };
                v["project_knowledge"] = if doc { json!([k]) } else { json!([]) };
            } else if a != "sync" {
                assert_eq!(body["id"], mid);
                v["historical_check"] = json!({"key":"交接时刻","fact":m,"status":"defect"});
                v["reference"] = json!({"id":mid});
            }
            let role = body["attempt"].as_i64().unwrap_or(0);
            println!("role {role} {a}");
            log.lock().unwrap().push((role, a.to_string()));
            Json(v)
        }
    });
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            Router::new().route("/v1/runner-knowledge/memory", route),
        )
        .await
        .unwrap()
    });
    let path = dir.path().to_owned();
    let out = tokio::task::spawn_blocking(move || {
        std::process::Command::new(std::env::var_os("SPECUS_TEST_RUNNER").unwrap())
            .args(["project_index_role", "--ignored", "--nocapture"])
            .env("LOCALAPPDATA", path)
            .env("COORDINATOR_URL", format!("http://{addr}"))
            .env("COORDINATOR_RUNNER_TOKEN", "fixture")
            .env("SPECUS_TEST_WORK", "701")
            .status()
            .unwrap()
    })
    .await
    .unwrap();
    server.abort();
    for mem in [false, true] {
        r.reconcile(&mut s, mem, &Docs::new(), None).await.unwrap();
        assert!(!permitted(&s, mem, &allow));
        println!("withdrawn mem={mem}");
        assert!(
            r.call(Method::DELETE, &r.path(mem), Value::Null)
                .await
                .is_some()
        );
    }
    assert!(out.success());
    for role in [0, 1] {
        let calls: Vec<_> = actions
            .lock()
            .unwrap()
            .iter()
            .filter(|(r, _)| *r == role)
            .map(|(_, a)| a.clone())
            .collect();
        assert!(
            !calls.iter().any(|a| a == "reject"),
            "mixed or rejected evidence for {role}"
        );
        assert!(
            calls.iter().position(|a| a == "query") < calls.iter().position(|a| a == "read")
                && calls.iter().position(|a| a == "read") < calls.iter().position(|a| a == "adopt")
        );
        for action in ["query", "read", "adopt"] {
            assert!(
                actions
                    .lock()
                    .unwrap()
                    .contains(&(role, action.to_string())),
                "missing {role} {action}"
            );
        }
    }
}
