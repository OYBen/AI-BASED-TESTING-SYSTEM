use crate::{Result, codex_fixture::local_dev};
use serde::Deserialize;
use serde_json::json;
use std::{
    env, fs,
    io::{self, Read},
    path::PathBuf,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Turn {
    #[serde(default)] dialog:Option<serde_json::Value>,
    #[serde(default)] role_skill:Option<serde_json::Value>,
    schema_version: u32,
    intake_key: String,
    turn_generation: i64,
    #[serde(rename = "principal_id")]
    _principal_id: String,
    workspace_id: String,
    project_id: Option<String>,
    objective: String,
    #[serde(default)]
    runtime_clarification_controlled: bool,
    #[serde(default)]
    managed_intake: bool,
    #[serde(default)]
    managed_case_accept_available: bool,
    #[serde(default)]
    assessment_profile: Option<String>,
    #[serde(default,rename="case_context")]
    case_context: Option<serde_json::Value>,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Choice {
    AskClarification { question: String },
    NoAction,
    AcceptCase,
}

pub(crate) fn run(path: PathBuf) -> Result<()> {
    let executable = env::var_os("SPECUS_MASTER_CODEX_BIN")
        .ok_or("Master Codex executable is not configured")?;
    let directory = fs::canonicalize(env::current_dir()?)?;
    let result = directory.join("result.json");
    if fs::canonicalize(path.parent().ok_or("Master result directory missing")?)? != directory
        || path.file_name() != result.file_name()
    {
        return Err("Master result path is outside the isolated directory".into());
    }
    let mut input = Vec::new();
    io::stdin().take(262145).read_to_end(&mut input)?;
    if input.len() > 262144 {
        return Err("Master turn exceeds the input limit".into());
    }
    let turn: Turn = serde_json::from_slice(&input)?;
    let managed = env::var("SPECUS_MASTER_MANAGED_INTAKE").as_deref() == Ok("1");
    if managed != turn.managed_intake || (managed && (turn.project_id.is_some() || turn.runtime_clarification_controlled)) {
        return Err("Master intake does not match the configured driver scope".into());
    }
    let objective = if managed {
        turn.objective.trim()
    } else {
        turn.objective.strip_prefix("synthetic-master ")
            .ok_or("Master real model trial accepts synthetic input only")?
    };
    if turn.schema_version != 1
        || turn.turn_generation < 1
        || objective.is_empty()
        || objective.len() > 2048
        || turn.intake_key.len() != 64
        || !turn.intake_key.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err("invalid isolated Master turn input".into());
    }
    let confirmed = objective.ends_with("\n已校验补充（目标构建）：refund-fixture-v1");
    let data = json!({"synthetic_test_objective":objective,"verified_build":confirmed.then_some("refund-fixture-v1")});
    let (answer, receipt) = if managed {
        let mut request=json!({"_session":{"intake":turn.intake_key,"generation":turn.turn_generation},"assessment_profile":turn.assessment_profile,"test_objective":objective,"existing_case_query":turn.case_context.is_some(),"new_case_allowed":turn.managed_case_accept_available});
        if let Some(dialog)=turn.dialog.as_ref(){request["dialog"]=dialog.clone();}
        if let Some(skill)=turn.role_skill.as_ref(){
            request["role_skill"]=crate::role_skills::load(skill,&turn.workspace_id,None,&format!("{}:{}",turn.intake_key,turn.turn_generation),&directory,"master-host",turn.turn_generation);
        }
        match local_dev::managed_master_assessment(&request, &directory, &executable) {
            Ok(r)=>r,
            Err(e)=>{
                let code=match e.to_string().as_str(){
                    "master_transport"|"Codex frame unavailable within the attempt or time limit"=>"master_transport",
                    "master_upstream"=>"master_upstream",
                    "master_rejected"=>"master_rejected",
                    "master_setup"=>"master_setup",
                    "Master App Server exit is unconfirmed"=>"master_shutdown",
                    "Codex completed without an advisory answer"=>"master_missing_final",
                    "Codex advisory output did not match the requested JSON schema"=>"master_invalid_final",
                    "master_incomplete"|"Codex turn did not complete"=>"master_incomplete",
                    _=>"master_driver",
                };
                fs::write(&result,serde_json::to_vec(&json!({"managed_failure":code}))?)?;
                return Ok(())
            }
        }
    } else {
        local_dev::master_choice(&data, &directory, &executable)?
    };
    let mut decision=None;
    let parsed:serde_json::Value=match serde_json::from_str(&answer){
        Ok(value)=>value,
        Err(_) if managed=>{
            fs::write(&result,br#"{"managed_failure":"master_invalid_final"}"#)?;
            return Ok(())
        }
        Err(e)=>return Err(e.into())
    };
    let choice=if managed && turn.dialog.is_some() && parsed["action"]=="accept_case" {
        decision=Some(parsed);
        Choice::AcceptCase
    }else if managed && turn.dialog.is_some() && !matches!(parsed["action"].as_str(),Some("accept_case"|"no_action")){
        decision=Some(parsed);
        Choice::NoAction
    }else{serde_json::from_value::<Choice>(parsed)?};
    let (action, question) = match choice {
        Choice::AcceptCase if managed && turn.managed_case_accept_available && turn.case_context.is_none() => ("accept_case",objective.to_owned()),
        Choice::AcceptCase => return Err("case acceptance is unavailable for this turn".into()),
        Choice::NoAction if managed => ("no_action", "Managed intake assessed without business writes".into()),
        Choice::AskClarification { .. } if managed => {
            return Err("managed Master assessment cannot initiate a clarification".into());
        }
        Choice::AskClarification { question }
            if !confirmed && !question.trim().is_empty() && question.len() <= 1024 =>
        {
            (if turn.runtime_clarification_controlled {"ask_authorized_clarification"} else {"ask_clarification"}, question)
        }
        Choice::AskClarification { .. } => {
            return Err("Master clarification result exceeds the allowed scope".into());
        }
        Choice::NoAction => ("no_action", "Synthetic intake needs no new action".into()),
    };
    fs::write(
        &result,
        serde_json::to_vec(&json!({"schema_version":1,"intake_key":turn.intake_key,
        "turn_generation":turn.turn_generation,"model_receipt":receipt,"decision":decision,"items":[{"item_ref":"master-primary","action":action,
            "workspace_id":turn.workspace_id,"project_id":turn.project_id,"objective":question}]}))?,
    )?;
    Ok(())
}
