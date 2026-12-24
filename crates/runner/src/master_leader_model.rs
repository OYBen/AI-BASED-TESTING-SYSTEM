use crate::{Result, codex_fixture::local_dev, master_planning_process::PlanningProcess};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::HashSet, env, ffi::OsStr, fs, path::PathBuf};

pub(super) struct Proposal {
    pub items: Vec<Value>,
    pub receipt: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    items: Vec<Item>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Item {
    target: String,
    objective: String,
    wait_reason: Option<String>,
}

pub(super) fn plan(
    work: &PlanningProcess,
    manifest: &Value,
    executable: &OsStr,
) -> Result<Option<Proposal>> {
    let selected = env::var("RUNNER_MASTER_LEADER_WORK_ID")
        .ok()
        .and_then(|id| id.parse::<i64>().ok());
    if selected != Some(work.work_id) {
        return Ok(None);
    }
    let request = manifest["objective"]
        .as_str()
        .map(|value| value.strip_prefix("synthetic-master ").unwrap_or(value))
        .and_then(|value| value.strip_prefix("synthetic-leader-plan "))
        .ok_or("model planning requires an explicitly marked synthetic objective")?;
    if manifest["verified_build"] != "refund-fixture-v1"
        || manifest["target_environment"] != "synthetic-local"
        || manifest["limits"]["planning_only"] != true
        || manifest["limits"]["execution_authority"] != false
        || request.len() > 2048
    {
        return Err("model planning is outside the approved synthetic scope".into());
    }
    let approved: Value = serde_json::from_str(request)?;
    let fixed_oracle = json!({"scenario":"normal","refund_id":"RF-DEMO-001","order_id":"ORD-DEMO-001",
        "status":"settled","currency":"CNY","amount_minor":1999});
    if approved["oracle"] != fixed_oracle
        || !approved["goal"]
            .as_str()
            .is_some_and(|goal| !goal.trim().is_empty())
    {
        return Err("approved synthetic business expectation is missing or changed".into());
    }
    let targets = manifest["stories"]
        .as_array()
        .ok_or("missing frozen Stories")?
        .iter()
        .filter(|story| story["read_state"] == "verified")
        .map(|story| story["id"].as_str().ok_or("invalid verified Story id"))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    if targets.is_empty() || targets.len() > 32 {
        return Err("no eligible frozen Story for model planning".into());
    }
    let directory = tempfile::Builder::new()
        .prefix("specus-leader-")
        .tempdir()?;
    let input = json!({"requirement":approved["goal"],"approved_targets":targets,
        "approved_expected_observation":fixed_oracle, "verified_target_build":manifest["verified_build"],

        "recorded_human_answers":[{"question":"哪个构建需要验收？","answer":manifest["verified_build"],"source":"已核验的原会话答复"}]});
    let (output, receipt) =
        local_dev::master_leader_plan(&input, &fs::canonicalize(directory.path())?, executable)?;
    let plan: Plan = serde_json::from_str(&output)?;
    let mut seen = HashSet::new();
    if plan.items.is_empty()
        || plan.items.len() > targets.len()
        || plan.items.iter().any(|item| {
            !targets.contains(&item.target.as_str())
                || !seen.insert(item.target.as_str())
                || item.objective.trim().is_empty()
                || item.objective.len() > 4096
                || item.wait_reason.is_some()
        })
    {
        return Err(
            "Leader plan contains no usable item or a target outside the frozen Stories".into(),
        );
    }
    let expectation = serde_json::to_string(&fixed_oracle)?;
    let items=plan.items.into_iter().enumerate().map(|(index,item)|json!({
        "key":format!("leader-{}",index+1),"story_ids":[item.target],"objective":item.objective,"expectation":expectation
    })).collect();
    Ok(Some(Proposal { items, receipt }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FormalPlan {
    items: Vec<FormalItem>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FormalItem {
    #[serde(default)] checks:Vec<String>,
    activity_id: String,
    objective: String,
    expectation: String,
}

pub(super) fn formal_plan(manifest:&Value,executable:&OsStr,work:&PlanningProcess)->Result<Proposal>{
    let activities=manifest["activities"].as_array().ok_or("missing formal planning activities")?;
    let ready:Vec<_>=activities.iter().filter(|activity|activity["state"]=="ready").collect();
    let allowed:HashSet<_>=ready.iter().filter_map(|activity|activity["id"].as_str()).collect();
    if allowed.is_empty() || allowed.len()!=ready.len() || allowed.len()>32 {
        return Err("invalid ready formal planning activities".into());
    }
    let mut input=json!({"_session":{"space":manifest["workspace_id"],"project":manifest["project_id"],"parent":manifest["task_id"],"instance":"leader","node":work.runner_id,"scope":manifest["scope_version"],"assets":crate::coordinator::sha256(manifest["assets"].to_string().as_bytes()),"task":manifest["task_id"],"digest":work.manifest_digest,"work":work.work_id,"generation":work.generation},"planning_kind":"formal_project","version_policy":manifest["case_basis"]["version_policy"],"execution_dependency":manifest["case_basis"]["execution_dependency"],"target_build":manifest["case_basis"]["target_build"],
        "objective":manifest["objective"],"ready_activities":ready});
    let directory=tempfile::Builder::new().prefix("specus-formal-leader-").tempdir()?;
    let range=manifest["case_basis"]["test_scope"].as_str().unwrap_or_default();
    if manifest["target_environment"]=="synthetic-local" && allowed.contains("case-scope") && range.contains("海外店铺") && range.contains("订单"){
        input["available_order_checks"]=json!(["bound/all","bound/presale","bound/regular","unbound/all","unselected/all"]);
    }
    input["role_guidance"]=manifest["role_guidance"].clone();
    input["linked_story"]=manifest["linked_story"].clone();
    if let Some(skill)=manifest.get("role_skill"){
        input["role_skill"]=crate::role_skills::load(skill,manifest["workspace_id"].as_str().unwrap_or(""),manifest["project_id"].as_str(),&format!("{}:{}",manifest["task_id"],manifest["attribution_version"]),directory.path(),&work.runner_id,work.generation);
    }
    let (output,receipt)=local_dev::formal_project_leader_plan(
        &input,&fs::canonicalize(directory.path())?,executable)?;
    let proposal:FormalPlan=serde_json::from_str(&output)?;
    let mut seen=HashSet::new();
    if proposal.items.is_empty() || proposal.items.len()>allowed.len() || proposal.items.iter().any(|item|
        !allowed.contains(item.activity_id.as_str()) || !seen.insert(item.activity_id.as_str())
        || item.objective.trim().is_empty() || item.objective.len()>4096
        || item.expectation.trim().is_empty() || item.expectation.len()>4096) {
        return Err("formal Leader proposal exceeds the ready frozen activities".into());
    }
    let items=proposal.items.into_iter().map(|item|json!({
        "key":item.activity_id,"activity_id":item.activity_id,"objective":item.objective,
        "expectation":item.expectation,"checks":item.checks
    })).collect();
    Ok(Proposal{items,receipt})
}

pub(super) fn record(work: &PlanningProcess, result: &Value, receipt: &Value) -> Result<()> {
    let root = env::var_os("RUNNER_DATA_DIR")
        .map(PathBuf::from)
        .ok_or("model planning requires a durable state directory")?;
    let dir = root.join("master-leader-results");
    fs::create_dir_all(&dir)?;
    let mut file = tempfile::NamedTempFile::new_in(&dir)?;
    serde_json::to_writer(
        file.as_file_mut(),
        &json!({"work_id":work.work_id,"generation":work.generation,
        "manifest_digest":work.manifest_digest,"proposal_digest":result["proposal_digest"],"model_receipt":receipt}),
    )?;
    file.as_file().sync_all()?;
    file.persist_noclobber(dir.join(format!("{}-{}.json", work.work_id, work.generation)))?;
    Ok(())
}
