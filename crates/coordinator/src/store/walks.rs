use super::{Error, Store, workbench_accounts::AccountIdentity};
use crate::SharedStore;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value as V, json};
use std::{
    io::{BufRead, BufReader, Write},
    process::{Command, Stdio},
};

fn field<'a>(v: &'a V, key: &str) -> &'a str {
    v[key].as_str().unwrap_or("")
}
fn basis(db: &Store, space: &str) -> Result<V, Error> {
    let ver:i64=db.db.query_row("SELECT coalesce(max(version),0) FROM agent_role_guides WHERE workspace=? AND role='master'",[space],|r|r.get(0))?;
    let feedback:i64=db.db.query_row("SELECT count(*) FROM agent_observation_events WHERE workspace_id=? AND project_id IS NULL AND kind='feedback'",[space],|r|r.get(0))?;
    let evaluations: i64 = db.db.query_row(
        "SELECT count(*) FROM shadow_results WHERE space=?",
        [space],
        |r| r.get(0),
    )?;
    let mut b = vec![
        json!({"title":"主动走查设计 §13.1–13.2","scope":"平台 · 合成环境","version":"RSI v0.3","text":"对照请求、回复与业务事实。依据冲突时待核实，不自动采用。"}),
        json!({"title":"MASTER 职责","scope":space,"version":if ver==0{"内置".to_string()}else{ver.to_string()},"text":"核验身份和权限，补充资料应保持原办件及任务，登记、读取和采用分别取证。"}),
        json!({"title":"历史缺陷 MA-24","scope":"已知回归","version":"111 → 112","text":"已建单后补料不能丢失原件。仅用作回归对照，独立探索不提供操作步骤。"}),
        json!({"title":"反馈与评测记录","scope":space,"version":"当前可见统计","text":format!("空间级反馈 {feedback} 条，影子评测 {evaluations} 次。仅供提出假设，原文及独立答案不进入探索。")}),
    ];
    let mut q=db.db.prepare("SELECT name,index_revision,source_version FROM knowledge_sources WHERE workspace_id=? AND project_id IS NULL AND active=1 AND usage IN ('input','both') ORDER BY id")?;
    for x in q.query_map([space], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, Option<String>>(2)?,
        ))
    })? {
        let (name, rev, version) = x?;
        b.push(json!({"title":name,"version":format!("r{rev} {}",version.unwrap_or_default()),"scope":space,"text":"知识资产目录引用。正文未接入合成环境，适用性待核实。"}));
    }
    Ok(V::Array(b))
}
impl Store {
    pub(crate) fn walks(
        &mut self,
        user: &AccountIdentity,
        space: &str,
        input: Option<V>,
        now: i64,
    ) -> Result<(V, Option<V>), Error> {
        if !user.superadministrator {
            return Err(Error::Forbidden("仅系统管理员可执行隔离评测"));
        }
        if !super::workspace_auth::scope_exists(&self.db, space, None)? {
            return Err(Error::NotFound);
        }
        let b = basis(self, space)?;
        let tx = self.db.transaction()?;
        let mut start = None;
        if let Some(v) = input {
            let key = field(&v, "request_key");
            let goal = field(&v, "goal").trim();
            if !(8..=80).contains(&key.len())
                || !key
                    .bytes()
                    .all(|a| a.is_ascii_alphanumeric() || a == b'-' || a == b'_')
                || goal.is_empty()
                || goal.chars().count() > 500
                || !matches!(field(&v, "persona"), "brief" | "partial" | "full")
                || !matches!(field(&v, "environment"), "current" | "legacy" | "model" | "real")
                || !matches!(field(&v, "mode"), "regression" | "explore")
                || !matches!(v["budget"].as_i64(), Some(1..=1000000))
            {
                return Err(Error::BadRequest("请核对走查目标、画像、环境、模式和预算"));
            }
            let id = super::digest(
                json!([space, user.principal_id, key])
                    .to_string()
                    .as_bytes(),
            );
            let payload = json!({"id":id,"request_key":key,"goal":goal,"persona":v["persona"],"environment":v["environment"],"budget":v["budget"],"mode":v["mode"]});
            if let Some(old) = tx
                .query_row("SELECT input FROM evolution_walks WHERE id=?", [&id], |r| {
                    r.get::<_, String>(0)
                })
                .optional()?
            {
                if payload.to_string() != old {
                    return Err(Error::Conflict("该请求已提交，请刷新"));
                }
            } else {
                if tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM evolution_walks WHERE status='running')",
                    [],
                    |r| r.get::<_, bool>(0),
                )? {
                    return Err(Error::Conflict("隔离走查正在运行，请稍后重试"));
                }
                tx.execute("INSERT INTO evolution_walks(id,space,actor,request_key,input,basis,created_at,status) VALUES(?,?,?,?,?,?,?,'running')",
             params![id,space,user.principal_id,key,payload.to_string(),b.to_string(),now])?;
                start = Some(payload)
            }
        }
        let mut tasks = vec![];
        {
            let mut q=tx.prepare("SELECT id,input,created_at,status,used,basis FROM evolution_walks WHERE space=? ORDER BY rowid DESC")?;
            let mut rows = q.query([space])?;
            while let Some(r) = rows.next()? {
                let id: String = r.get(0)?;
                let mut item: V = serde_json::from_str(&r.get::<_, String>(1)?)?;
                item["created_at"] = json!(r.get::<_, i64>(2)?);
                item["status"] = json!(r.get::<_, String>(3)?);
                item["used"] = json!(r.get::<_, i64>(4)?);
                let mut frozen: Vec<V> = serde_json::from_str(&r.get::<_, String>(5)?)?;
                frozen.retain(|v| {
                    !field(v, "version").starts_with('r')
                        || b.as_array().is_some_and(|items| items.contains(v))
                });
                item["basis"] = json!(frozen);
                let mut events = vec![];
                let mut eq = tx.prepare(
                    "SELECT payload FROM evolution_walk_events WHERE walk=? ORDER BY id",
                )?;
                for row in eq.query_map([id], |r| r.get::<_, String>(0))? {
                    let mut event: V = serde_json::from_str(&row?)?;
                    if let Some(issue) = event["issue_id"].as_i64() {
                        event["occurrences"] = json!(tx.query_row(
                            "SELECT count(*) FROM evolution_walk_findings WHERE issue=?",
                            [issue],
                            |r| r.get::<_, i64>(0)
                        )?);
                    }
                    events.push(event)
                }
                item["events"] = V::Array(events);
                tasks.push(item)
            }
        }
        tx.commit()?;
        Ok((json!({"tasks":tasks,"basis":b}), start))
    }
}
fn emit(store: &SharedStore, id: &str, mut e: V) -> Result<(), Error> {
    let mut db = store
        .lock()
        .map_err(|_| Error::Unavailable("走查事件暂不可写"))?;
    let tx = db.db.transaction()?;
    let (space,left):(String,i64)=tx.query_row("SELECT space,json_extract(input,'$.budget')-used FROM evolution_walks WHERE id=? AND status='running'",[id],|r|Ok((r.get(0)?,r.get(1)?)))?;
    let cost = e["tokens"].as_i64().unwrap_or_default();
    if cost<0 || cost>0 && (left<=0 || cost>left && !tx.query_row("SELECT json_extract(input,'$.environment')='real' FROM evolution_walks WHERE id=?",[id],|r|r.get::<_,bool>(0))?) {
        return Err(Error::Conflict("走查用量异常"));
    }
    e["at"] = json!(crate::unix_seconds()?);
    let mut status = "running";
    match field(&e, "kind") {
        "finding" => {
            let code = field(&e, "code");
            if code.is_empty() {
                return Err(Error::BadRequest("发现缺少依据标识"));
            }
            tx.execute(
                "INSERT OR IGNORE INTO evolution_walk_issues(space,code) VALUES(?,?)",
                params![space, code],
            )?;
            let issue: i64 = tx.query_row(
                "SELECT id FROM evolution_walk_issues WHERE space=? AND code=?",
                params![space, code],
                |r| r.get(0),
            )?;
            tx.execute(
                "INSERT OR IGNORE INTO evolution_walk_findings VALUES(?,?)",
                params![issue, id],
            )?;
            e["issue_id"] = json!(issue);
        }
        "done" => {
            status = match field(&e, "status") {
                "completed" => "completed",
                "exhausted" => "exhausted",
                _ => "failed",
            }
        }
        "dialog" | "fact" | "coverage" | "step" | "cost" => {}
        _ => return Err(Error::BadRequest("走查事件不受支持")),
    }
    tx.execute(
        "INSERT INTO evolution_walk_events(walk,payload) VALUES(?,?)",
        params![id, e.to_string()],
    )?;
    tx.execute(
        "UPDATE evolution_walks SET used=used+?,status=? WHERE id=?",
        params![cost, status, id],
    )?;
    tx.commit()?;
    Ok(())
}

#[cfg(windows)]
#[path = "../../../runner/src/windows_job.rs"]
mod windows_job;

fn execute(store: &SharedStore, job: &V) -> Result<(), Box<dyn std::error::Error>> {
    let id = field(job, "id");
    let exe = std::env::current_exe()?;
    let dir = exe.parent().ok_or("missing bin")?;
    let pins: V = serde_json::from_str(include_str!("walk-pins.json"))?;
    for (name, sum) in pins.as_object().ok_or("missing release pins")? {
        if super::digest(&std::fs::read(dir.join(name))?) != sum.as_str().ok_or("pin")? {
            return Err("runtime revision changed".into());
        }
    }
    let mut command =
        Command::new(r"C:\Users\apoll\AppData\Local\Programs\Python\Python313\python.exe");
    command
        .current_dir(dir)
        .env_clear()
        .args(["-I", "-B", "-X", "utf8", "-u", "walk.py"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for k in [
        "SystemRoot",
        "WINDIR",
        "SystemDrive",
        "TEMP",
        "TMP",
        "COMSPEC",
        "PATHEXT",
        "PROGRAMFILES",
        "PROGRAMDATA",
    ] {
        if let Some(value) = std::env::var_os(k) {
            command.env(k, value);
        }
    }
    if job["environment"]=="real" {
        for (to,from) in [("WALK_CODEX","COORDINATOR_MANAGED_MASTER_CODEX_BIN"), ("WALK_PROFILE","USERPROFILE")] {
            if let Some(value)=std::env::var_os(from){command.env(to,value);}
        }
    }
    command.env(
        "PATH",
        r"C:\Program Files\nodejs;C:\Windows\System32;C:\Windows;C:\Program Files\Git\cmd",
    );
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let mut child = command.spawn()?;
    #[cfg(windows)]
    let _job = match windows_job::Job::attach(&child) {
        Ok(j) => j,
        Err(err) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(err.into());
        }
    };
    let result = (|| -> Result<V, Box<dyn std::error::Error>> {
        writeln!(child.stdin.take().ok_or("stdin")?, "{}", job)?;
        let mut end = None;
        for line in BufReader::new(child.stdout.take().ok_or("stdout")?).lines() {
            let line = line?;
            if line.len() > 65536 || end.is_some() {
                return Err("invalid stream".into());
            }
            let msg: V = serde_json::from_str(&line)?;
            if msg["kind"] == "done" {
                end = Some(msg)
            } else {
                emit(store, id, msg).map_err(|_| "event write")?
            }
        }
        end.ok_or("incomplete stream".into())
    })();
    if result.is_err() {
        let _ = child.kill();
    }
    let exit = child.wait()?;
    let end = result?;
    if !exit.success() && end["status"] != "failed" {
        return Err("unexpected exit".into());
    }
    if end["status"] == "failed" {
        emit(store,id,json!({"kind":"coverage","status":"uncovered","title":"尚未完成","text":"未结束的验证仍待处理。"})).map_err(|_|"coverage")?;
    }
    emit(store, id, end).map_err(|_| "finish")?;
    Ok(())
}
pub(crate) fn run(store: SharedStore, job: V) {
    if execute(&store, &job).is_err() {
        let id = field(&job, "id");
        let _ = emit(
            &store,
            id,
            json!({"kind":"coverage","status":"uncovered","title":"隔离执行未完成","text":"其余路径未覆盖，归因和建议待处理。"}),
        );
        let _ = emit(
            &store,
            id,
            json!({"kind":"done","status":"failed","title":"执行中断","text":"请核对隔离宿主版本和可用性，已得证据保留。"}),
        );
    }
}
