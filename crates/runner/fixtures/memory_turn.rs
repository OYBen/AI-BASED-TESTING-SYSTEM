use super::*;

#[test]
#[ignore = "requires explicit loopback fixture and signed-in Codex CLI"]
fn project_index_role() {
    let addr = std::env::var("COORDINATOR_URL").unwrap();
    assert!(addr.starts_with("http://127.0.0.1:") && addr[17..].parse::<u16>().is_ok());
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().canonicalize().unwrap();
    let bin = std::env::var_os("SPECUS_TEST_CLI").unwrap();
    let work = std::env::var("SPECUS_TEST_WORK")
        .unwrap()
        .parse::<i64>()
        .unwrap();
    let mut data = json!({"_session":{"space":"qa","project":"plain","parent":work,"instance":"leader","work":work,"generation":1,"digest":"isolated","assets":"stable","task":work},"planning_kind":"formal_project","objective":"冷藏装卸时钟重新联网后，核对交接时刻与偏移标记。结合获准项目资料和前次核对经验，选取可证实的检查。","activities":[{"activity_id":"timeline","state":"ready"}]});
    let (plan, _) = formal_project_leader_plan(&data, &dir, &bin).unwrap();
    println!("plan={plan}");
    data["plan"] = serde_json::from_str(&plan).unwrap();
    data["_session"]["instance"] = json!("worker-2");
    data["_session"]["attempt"] = json!(1);
    data["planning_kind"] = json!("worker_observe");
    data["finalize"] = json!(true);
    data["valid_current_call_ids"] = json!([1]);
    data["observations"] = json!([{"call":1,"view":"冷藏装卸，网络恢复，交接时刻 08:12 +08。校时历史显示最近修正前是 08:10 +08，来源为本机。"}]);
    let (result, _) =
        free_planning_turn(&data, &dir, &bin, crate::agent_worker::WORKER_INSTRUCTION).unwrap();
    println!("observation={result}");
}
