use super::{digest,Error};
use rusqlite::{Connection, params,OptionalExtension};
use serde::{Deserialize,Serialize};
use serde_json::json;

// Only non-secret behavioral presets. Authorization, tools and dispatch limits
// are compiled invariants; the deployment file cannot introduce new actions.
#[derive(Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    version:String,
    prompt:String,
    skill:String,
    sop:String,
    template:String,
    policy:u8,
    dictionary:String,
}
fn read(raw:&str)->Option<Config>{
    let c:Config=serde_json::from_str(raw).ok()?;
    if !(1..=64).contains(&c.version.len()) ||
       !c.version.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)) ||
       !matches!(c.prompt.as_str(),"single-v1"|"target-v2") ||
       c.skill!="none" || c.sop!="exact-before-near-v1" ||
       !matches!(c.template.as_str(),"project-v1"|"project-v2") ||
       !(1..=5).contains(&c.policy) || !matches!(c.dictionary.as_str(),"base-v1"|"extended-v2") {return None;}
    Some(c)
}
pub(super) fn activate(db:&Connection,now:i64)->Result<(),Error>{
    let current:Option<String>=db.query_row("SELECT version FROM agent_observation_active",[],|r|r.get(0)).optional()?;
    let external=std::env::var_os("SPECUS_MASTER_CONFIG_PATH");
    let selected=external.as_ref().and_then(|path|{
        use std::io::Read;
        let mut bytes=Vec::new();
        std::fs::File::open(path).ok()?.take(4097).read_to_end(&mut bytes).ok()?;
        if bytes.len()>4096{return None;}
        read(std::str::from_utf8(&bytes).ok()?)
    });
    if external.is_some() && selected.is_none(){
        eprintln!("Invalid Master configuration; retaining previous snapshot");
        if current.is_some(){return Ok(());}
    }
    let c=selected.unwrap_or_else(||read(include_str!("master-default.json")).expect("checked embedded config"));
    let mut manifest=serde_json::to_value(&c)?;
    manifest["versions"]=json!({"prompt":c.prompt,"skill":c.skill,"sop":c.sop,"template":c.template,
        "policy":format!("near-limit-{}",c.policy),"dictionary":c.dictionary});
    manifest["protected"]=json!(["permissions","execution","tools","delivery","retention"]);
    let raw=manifest.to_string();
    let hash=digest(raw.as_bytes());
    db.execute("INSERT INTO agent_observation_configs VALUES(?1,?2,?3,?4,?5) ON CONFLICT(version) DO NOTHING",
        params![c.version,current,hash,raw,now])?;
    if db.execute("INSERT INTO agent_observation_active SELECT 1,version FROM agent_observation_configs WHERE version=?1 AND digest=?2
        ON CONFLICT(id) DO UPDATE SET version=excluded.version",params![c.version,hash])?==0 {
        eprintln!("Conflicting immutable Master configuration version; retaining previous snapshot");
    }
    Ok(())
}
pub(super) fn active(db:&Connection)->Result<serde_json::Value,Error>{
    let raw:String=db.query_row("SELECT manifest_json FROM agent_observation_active JOIN agent_observation_configs USING(version)",[],|r|r.get(0))?;
    Ok(serde_json::from_str(&raw)?)
}
