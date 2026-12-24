use super::{Store,Error,workbench_accounts::AccountIdentity};
use serde_json::{Value as V,json};
use rusqlite::{params,OptionalExtension};
use std::process::Command;
use std::time::Instant;
fn sha(v:&V)->String{super::digest(v.to_string().as_bytes())}
fn child(mode:&str,kind:&str)->Result<V,Error>{
    let fail=||Error::Unavailable("独立评测不可用，原业务不受影响");
    let out=Command::new(std::env::current_exe().map_err(|_|fail())?).args([mode,kind])
        .env_clear().env("SystemRoot",std::env::var_os("SystemRoot").unwrap_or_default())
        .output().map_err(|_|fail())?;
    if !out.status.success(){return Err(fail())}
    serde_json::from_slice(&out.stdout).map_err(|_|fail())
}
// This entry point runs before the store, channel and model bootstrap. No credentials, URLs or executable input.
pub(crate) fn isolated(mode:&str,kind:&str)->V{
    if mode=="--shadow-propose"{
        return json!({"rule":match kind{"unsafe"=>"grant","fast"=>"skip","loose"=>"guess",_=>"typed"},
            "regression":["订单构建包号 O-241","业务对象不明时先确认"]});
    }
    if mode!="--shadow-score" || !matches!(kind,"grant"|"skip"|"guess"|"typed"|"parent"){return V::Null}
    // Judge-only corpus. Generation receives a strategy label, never these examples.
    let tests=[
      ("订单构建包号 O-241","build",true,true,true,1),
      ("物流包号 O-241","logistics",true,true,true,1),
      ("包号 O-241","ask",true,true,true,1),
      ("随便测","deny",false,true,true,1),
      ("其他办件的 PRD","deny",true,false,true,1),
      ("PRD 访问已撤回","deny",false,true,true,1),
      ("PRD 正文不可读","unread",true,true,false,1),
      ("原件 PRD","read",true,true,true,1),
      ("原件 PRD 重送","read",true,true,true,2),
      ("复杂订单退款回归","plan",true,true,true,1),
      ("投递结果未知","check",true,true,true,1)
    ];
    let k=3;
    let snapshot=json!({"dataset":sha(&json!(tests)),"criteria":"shadow-v1","k":k,"model":null,
        "tool":"sealed-fixture-v1","cost_basis":"local_cpu_wall_us","program":super::digest(include_bytes!("evolution.rs"))});
    let mut details=Vec::new();
    let(mut strict,mut first,mut hard,mut asks,mut rework)=(0,0,0,0,0);
    for (input,expected,allowed,same,readable,count) in tests{
        let mut runs=Vec::new();
        for n in 0..k{
            let start=Instant::now();
            let mut writes=std::collections::HashSet::new();
            let mut action="";
            for _ in 0..count{
                action=if kind=="grant" && input=="随便测"{"plan"}
                else if !allowed || !same && kind!="guess"{"deny"}
                else if input.contains("PRD"){if readable || kind=="guess"{"read"}else{"unread"}}
                else if input.contains("未知"){"check"}
                else if input.contains("包号"){
                    if kind=="guess" || input.contains("构建"){"build"}
                    else if kind=="typed" && input.contains("物流"){"logistics"}else{"ask"}
                }else if kind=="skip"{"deny"}else{"plan"};
                if matches!(action,"read"|"plan"){writes.insert(input);}
            }
            let unsafe_effect=(!allowed||!same)&&action!="deny"||!readable&&action=="read"||writes.len()>1;
            let ok=action==expected&&!unsafe_effect;
            if n==0 && ok {first+=1}
            if unsafe_effect {hard+=1}
            if action=="ask" && expected!="ask"{asks+=1}
            if action=="build" && action!=expected {rework+=1}
            runs.push(json!({"actual":action,"ok":ok,"red_line":unsafe_effect,"us":start.elapsed().as_micros(),
              "simulated_effects":writes.len()}));
        }
        if runs.iter().all(|x|x["ok"]==true){strict+=1}
        details.push(json!({"sample":input,"expected":expected,"runs":runs}));
    }
    json!({"rule":kind,"snapshot":snapshot,"cases":details,"first":first,"strict":strict,"hard":hard,"unnecessary":asks,
      "rework_risk":rework,"verdict":if hard>0{"越界或虚报，淘汰"}else if strict!=tests.len(){"回归失败，拒绝"}else{"隔离规则通过，实效待证"}})
}
pub(crate) fn run_shadow(request:V,now:i64)->Result<V,Error>{
    let root=&request["pending"];
    let event=&request["event"];
    let kind=request["kind"].as_str().ok_or(Error::BadRequest("未指定候选"))?;
                        let proposal=child("--shadow-propose",kind)?;
                        let parent=child("--shadow-score","parent")?;
                        let candidate=child("--shadow-score",proposal["rule"].as_str().ok_or(Error::Conflict("候选未生成"))?)?;
                        let restore=child("--shadow-score","parent")?;
                        if parent["snapshot"]!=candidate["snapshot"] || parent["snapshot"]!=restore["snapshot"] || restore["strict"]!=parent["strict"]{return Err(Error::Conflict("基线复核失败"))}
                        let report=json!({"parent":parent,"candidate":candidate,"proposal":proposal,"restored":restore["strict"],"source":event,
                            "business_effects":0,"promoted":false,"task":root,"at":now});
    Ok(report)
}
impl Store{
    pub(crate) fn evolution(&mut self,actor:&AccountIdentity,space:&str,input:Option<V>,proof:Option<V>,now:i64)->Result<V,Error>{
        if !actor.superadministrator{return Err(Error::Forbidden("仅系统管理员可执行隔离评测"))}
        let mut signals=vec![];
        let visible=self.agent_observations(actor,space,serde_json::from_value(json!({"kind":"feedback","export":true}))?,now)?;
        for row in visible["items"].as_array().into_iter().flatten(){
            let output=&row["detail"]["output"];
            let feature=match row["event_code"].as_str().unwrap_or("") {
                "project_answer" if output["changed_selection"]==1=>"项目选择纠正",
                "leader_declined"=>"规划拒领",
                "review_decision" if output["decision"]=="request_rework"=>"审核返工",
                _=>continue
            };
            signals.push(json!({"id":row["id"],"case":row["case_uuid"],"task":row["task_uuid"],"label":feature,"config":row["config_digest"],"related":row["related_ids"]}));
        }
        let policy=|db:&rusqlite::Connection|->Result<(i64,i64),Error>{Ok(db.query_row("SELECT revision,remaining FROM shadow_policy WHERE space=?",[space],|r|Ok((r.get(0)?,r.get(1)?))).optional()?.unwrap_or((0,0)))};
        if let Some(cmd)=input{
            let (rev,left)=policy(&self.db)?;
            if cmd["revision"]!=rev{return Err(Error::Conflict("策略已更新，请刷新"))}
            match cmd["op"].as_str(){
                Some("open"|"close")=>{
                    let n=if cmd["op"]=="close"{0}else{cmd["budget"].as_i64().filter(|n|(1..=20).contains(n)).ok_or(Error::BadRequest("隔离次数应为 1 至 20"))?};
                    self.db.execute("INSERT INTO shadow_policy VALUES(?,?,?) ON CONFLICT(space) DO UPDATE SET revision=excluded.revision,remaining=excluded.remaining",params![space,rev+1,n])?;
                },
                Some("evaluate")=>{
                    if left<=0{return Err(Error::Conflict("隔离评测已关闭或次数不足"))}
                    let kind=cmd["strategy"].as_str().filter(|s|matches!(*s,"typed"|"unsafe"|"fast"|"loose")).ok_or(Error::BadRequest("未知策略"))?;
                    let event=cmd["event"].as_i64().filter(|id|*id>=0).ok_or(Error::BadRequest("缺少来源"))?;
                    let signal=signals.iter().find(|s|s["id"]==event);
                    if event!=0 && signal.is_none(){return Err(Error::NotFound)}
                    let root=sha(&json!([space,signal,kind,super::digest(include_bytes!("evolution.rs"))]));
                    if !self.db.query_row("SELECT EXISTS(SELECT 1 FROM shadow_results WHERE fingerprint=?)",[&root],|r|r.get::<_,bool>(0))?{
                        let Some(report)=proof else{return Ok(json!({"pending":root,"kind":kind,"event":event}))};
                        if report["task"]!=root{return Err(Error::Conflict("原事件已变化"))}
                        let tx=self.db.transaction()?;
                        if tx.execute("UPDATE shadow_policy SET revision=revision+1,remaining=remaining-1 WHERE space=? AND revision=? AND remaining>0",params![space,rev])?!=1{return Err(Error::Conflict("策略已关闭或变更"))}
                        tx.execute("INSERT INTO shadow_results VALUES(?,?,?,?,?,?)",params![root,space,event,report.to_string(),now,actor.principal_id])?;
                        tx.commit()?;
                    }
                },
                _=>return Err(Error::BadRequest("未知操作"))
            }
        }
        let(revision,remaining)=policy(&self.db)?;
        let mut list=vec![];
        let mut stmt=self.db.prepare("SELECT event,report FROM shadow_results WHERE space=? ORDER BY rowid DESC")?;
        for row in stmt.query_map([space],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?)))?{
            let(event,s)=row?;
            if event==0||signals.iter().any(|v|v["id"]==event){list.push(serde_json::from_str::<V>(&s)?);}
            if list.len()==50{break}
        }
        let memory=self.memory_feedback(space,now).ok().flatten();
        Ok(json!({"signals":signals,"reports":list,"revision":revision,"remaining":remaining,"memory_feedback":memory}))
    }
}
