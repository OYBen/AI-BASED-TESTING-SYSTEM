use super::{CONFLICT, INVALID, commit_id, decorate, item, permit};
use crate::{SharedStore, model::Error, stored, workbench_api::account};
use ring::{
    rand::{SecureRandom, SystemRandom},
    signature::{ED25519, UnparsedPublicKey},
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const UNAVAILABLE: Error = Error::Unavailable("受管 Git 只读核验不可用");
#[derive(Clone, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    workspace_id: String,
    project_id: Option<String>,
    id: i64,
    expected_revision: i64,
}
#[derive(PartialEq)]
struct Bridge {
    github: Option<String>,
    port: u16,
    key: Vec<u8>,
    handle: String,
    reference: String,
    actor: String,
}
fn resolve(db: &Connection, actor: String, req: &Input) -> Result<(Bridge, Value), Error> {
    let space = &req.workspace_id;
    let project = req.project_id.as_deref();
    permit(db, &actor, space, project, true)?;
    permit(db, &actor, space, project, false)?;
    let mut row = item(db, space, project, req.id)?;
    if row["index_revision"] != req.expected_revision || row["active"] != true {
        return Err(CONFLICT);
    }
    if row["source_type"] != "git" || row["usage"] == "output" {
        return Err(INVALID);
    }
    decorate(db, &actor, space, project, &mut row)?;
    if row["status"] != "active" {
        return Err(UNAVAILABLE);
    }
    let reference = row["git_ref"].as_str().ok_or(INVALID)?.to_owned();
    let address = row["address"].as_str().ok_or(INVALID)?;
    let handle = format!("verify:{:x}", Sha256::digest(address.as_bytes()));
    let (port,key):(u16,Vec<u8>)=db.query_row(
        "SELECT port,public_key FROM checklist_read_bridges WHERE workspace=? AND project=? AND kind='git' AND handle=?",
        params![space,project.unwrap_or(""),handle], |r|Ok((r.get(0)?,r.get(1)?))
    ).optional()?.unwrap_or_default();
    let github=if port==0 && key.is_empty() {
        Some(public_repo(address,&reference).ok_or(UNAVAILABLE)?)
    } else {None};
    Ok((
        Bridge {
            github,
            port,
            key,
            reference,
            actor,
            handle,
        },
        row,
    ))
}

// Public GitHub only. No user-supplied host, redirect, local profile or credential.
fn public_repo(address:&str,reference:&str)->Option<String>{
    let raw=address.strip_prefix("https://github.com/")?;
    let repo=raw.strip_suffix(".git").unwrap_or(raw);
    let branch=reference.strip_prefix("refs/heads/")?;
    let valid=|v:&str| !v.is_empty() && !v.starts_with('.') && !v.contains("..") &&
        v.bytes().all(|x|x.is_ascii_alphanumeric()||b"-_.".contains(&x));
    (repo.split('/').count()==2 && repo.split('/').all(valid) && branch.split('/').all(valid)).then(||repo.to_string())
}
fn public_json(url:String)->Result<Value,Error>{
    let out=std::process::Command::new(r"C:\Windows\System32\curl.exe")
        .args(["-q","--silent","--fail","--proto","=https","--noproxy","*","--max-time","12",
            "--max-filesize","65536","--user-agent","SPECUS-knowledge","--write-out","\n%{http_code}","--",&url])
        .stdin(std::process::Stdio::null()).output().map_err(|_|UNAVAILABLE)?;
    if !out.status.success(){return Err(UNAVAILABLE)}
    serde_json::from_slice(out.stdout.strip_suffix(b"\n200").ok_or(UNAVAILABLE)?).map_err(|_|UNAVAILABLE)
}
fn offers(doc:Value)->Vec<(String,String)>{
    let mut result=Vec::new();
    if doc["schema_version"]!=1{return result}
    for package in doc["packages"].as_array().into_iter().flatten(){
        for entry in package["entries"].as_array().into_iter().flatten(){
            let Some(id)=entry["id"].as_str() else {continue};
            if id.is_empty() || !id.bytes().all(|c|c.is_ascii_alphanumeric()||b"-_".contains(&c))
                || entry["path"]!=format!("skills/{id}/SKILL.md"){continue}
            for a in entry["capabilities"].as_array().into_iter().flatten().filter_map(Value::as_str){
                if a.ends_with(".read") && a.len()<=128 && a.bytes().all(|c|c.is_ascii_alphanumeric()||b"-_.".contains(&c)){
                    result.push((id.to_owned(),a.to_owned()));
                }
            }
        }
    }
    result
}
// A bridge receives no URL, path, command or credentials from the workbench.
async fn lookup(b: &Bridge, req: &Input, nonce: &str) -> Result<String, Error> {
    let request = json!({"workspace":req.workspace_id,"project":req.project_id.as_deref().unwrap_or(""),
        "source_id":req.id,"source_revision":req.expected_revision,"handle":b.handle,"git_ref":b.reference,"nonce":nonce});
    let mut response = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .timeout(std::time::Duration::from_secs(3))
        .build()
        .map_err(|_| UNAVAILABLE)?
        .post(format!("http://127.0.0.1:{}/verify-git", b.port))
        .json(&request)
        .send()
        .await
        .map_err(|_| UNAVAILABLE)?;
    if response.status().as_u16() != 200 {
        return Err(UNAVAILABLE);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| UNAVAILABLE)? {
        if bytes.len() + chunk.len() > 8192 {
            return Err(UNAVAILABLE);
        }
        bytes.extend_from_slice(&chunk);
    }
    #[derive(serde::Deserialize)]
    struct Envelope {
        payload: String,
        signature: Vec<u8>,
    }
    let env: Envelope = serde_json::from_slice(&bytes).map_err(|_| UNAVAILABLE)?;
    UnparsedPublicKey::new(&ED25519, &b.key)
        .verify(env.payload.as_bytes(), &env.signature)
        .map_err(|_| UNAVAILABLE)?;
    let doc: Value = serde_json::from_str(&env.payload).map_err(|_| UNAVAILABLE)?;
    if doc["request"] != request {
        return Err(UNAVAILABLE);
    }
    doc["commit"]
        .as_str()
        .filter(|s| commit_id(s) && !s.bytes().all(|v| v == b'0'))
        .map(str::to_owned)
        .ok_or(UNAVAILABLE)
}

pub(crate) async fn verify(store: SharedStore, token: String, body: Value) -> Result<Value, Error> {
    let input: Input = serde_json::from_value(body).map_err(|_| INVALID)?;
    let (tok, req) = (token.clone(), input.clone());
    let (bridge, nonce) = stored(store.clone(), move |db, now| {
        let actor = account(db, &tok, now)?.principal_id;
        let tx = db
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (bridge, _) = resolve(&tx, actor, &req)?;
        let mut salt = [0u8; 32];
        SystemRandom::new()
            .fill(&mut salt)
            .map_err(|_| UNAVAILABLE)?;
        let nonce = format!("{:x}", Sha256::digest(salt));
        // Supersede older requests but retain the last verified observation on failures.
        tx.execute(
            "INSERT INTO knowledge_git_checks(source_id,nonce) VALUES(?,?)
            ON CONFLICT(source_id) DO UPDATE SET nonce=excluded.nonce",
            params![req.id, nonce],
        )?;
        tx.commit()?;
        Ok((bridge, nonce))
    })
    .await?;
    let (commit,skills)=if let Some(repo)=bridge.github.clone(){
        let reference=bridge.reference.clone();
        tokio::task::spawn_blocking(move||{
            let doc=public_json(format!("https://api.github.com/repos/{repo}/git/ref/{}",&reference[5..]))?;
            if doc["ref"]!=reference || doc["object"]["type"]!="commit"{return Err(UNAVAILABLE)}
            let sha=doc["object"]["sha"].as_str().filter(|x|commit_id(x)&&x.len()==40&&!x.bytes().all(|b|b==b'0')).ok_or(UNAVAILABLE)?;
            let entries=public_json(format!("https://raw.githubusercontent.com/{repo}/{sha}/specus-skills.json")).map(offers).unwrap_or_default();
            Ok((sha.to_owned(),entries))
        }).await.map_err(|_|UNAVAILABLE)??
    }else{(lookup(&bridge, &input, &nonce).await?,vec![])};
    stored(store,move|db,now|{
        let actor=account(db,&token,now)?.principal_id;
        let tx=db.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (latest,mut row)=resolve(&tx,actor,&input)?;
        if latest!=bridge || tx.execute("UPDATE knowledge_git_checks SET observed_commit=?,checked_at=?,checked_by=?,checked_revision=? WHERE source_id=? AND nonce=?",
            params![commit,now,latest.actor,input.expected_revision,input.id,nonce])?!=1 {return Err(CONFLICT)}
        tx.execute("DELETE FROM verified_skill_offers WHERE source_id=?",[input.id])?;
        for (entry,action) in skills {
            tx.execute("INSERT OR IGNORE INTO verified_skill_offers VALUES(?,?,?,?,?)",
                params![input.id,input.expected_revision,commit,entry,action])?;
        }
        decorate(&tx,&latest.actor,&input.workspace_id,input.project_id.as_deref(),&mut row)?;
        tx.commit()?;
        Ok(json!({"item":row}))
    }).await
}
