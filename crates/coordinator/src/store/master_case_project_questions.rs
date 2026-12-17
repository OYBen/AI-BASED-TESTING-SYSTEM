use super::{Error,master_cases,valid_text,valid_workspace_id,workbench_accounts::AccountIdentity,
    workbench_scopes,workspace_auth::require_workspace_permission};
use rusqlite::{Connection,OptionalExtension,Transaction,params};
use serde::{Deserialize,Serialize};

#[derive(Clone,Serialize,Deserialize)]
struct Project {
    id:String,
    name:String,
}

#[path="semantic.rs"]
pub(crate) mod semantic;

struct Question {
    version:i64,
    case_version:i64,
    options:Vec<Project>,
    selected:Option<String>,
    build:Option<String>,
    scope:Option<String>,
}

struct Case {
    id:i64,
    version:i64,
}

pub(super) struct Channel<'a> {
    pub principal:&'a str,
    pub workspace:&'a str,
    pub origin:(&'a str,&'a str,&'a str),
    pub receipt:i64,
    pub operation:&'a str,
    pub now:i64,
}

pub(super) enum Outcome {
    Unrelated,
    Reply(String),
    Numbered(i64),
}

fn permit(db:&Connection,principal:&str,space:&str,project:&str)->Result<bool,Error>{
    for action in ["project.read","task.create"] {
        match require_workspace_permission(db,principal,action,space,Some(project),"project",project) {
            Ok(())=>(),
            Err(Error::Forbidden(_) | Error::NotFound)=>return Ok(false),
            Err(error)=>return Err(error),
        }
    }
    Ok(true)
}

fn projects(db:&Connection,principal:&str,workspace:&str)->Result<Vec<Project>,Error>{
    let mut stmt=db.prepare("SELECT p.id,coalesce(p.display_name,p.id) FROM workspace_projects p
        JOIN workspace_legacy_projects m ON m.workspace_id=p.workspace_id AND m.delivery_project_id=p.id
        WHERE p.workspace_id=?1 AND p.status='active' ORDER BY p.id")?;
    let candidates=stmt.query_map([workspace],|r|Ok(Project{id:r.get(0)?,name:r.get(1)?}))?;
    let mut result=Vec::new();
    for candidate in candidates {
        let candidate=candidate?;
        if permit(db,principal,workspace,&candidate.id)? {result.push(candidate);}
    }
    Ok(result)
}

fn normalize(value:&str)->String{
    value.trim().trim_matches(['<','>','＜','＞','〈','〉','《','》','「','」','“','”','"'])
        .chars().filter(|ch|!ch.is_whitespace()).collect()
}

fn factual(value:&str,max:usize)->Option<String>{
    let token=value.trim();
    let cleaned=normalize(token);
    (valid_text(token,max) && !cleaned.is_empty() && !matches!(cleaned.as_str(),
        "项目"|"项目标识"|"项目名"|"目标构建"|"构建"|"构建标识"|"测试范围"|"范围"|"待确认")
        && !token.contains(" | ")).then(||token.to_string())
}

// ID suggestions accept a single edit, including an adjacent swap; they never authorize a write.
fn near(a:&str,b:&str)->bool{
    let (a,b)=(a.as_bytes(),b.as_bytes());
    if a.len().min(b.len())<5 || a.len().abs_diff(b.len())>1 {return false;}
    if a.len()==b.len(){
        let diffs:Vec<_>=a.iter().zip(b).enumerate().filter_map(|(i,(x,y))|(x!=y).then_some(i)).collect();
        return match diffs.as_slice(){
            [_]=>true,[i,j] if *j==*i+1=>a[*i]==b[*j] && a[*j]==b[*i],_=>false
        };
    }
    let (short,long)=if a.len()<b.len(){(a,b)}else{(b,a)};
    let prefix=short.iter().zip(long).take_while(|(a,b)|a==b).count();
    short[prefix..]==long[prefix+1..]
}

fn select(available:&[Project],raw:&str,limit:usize)->(Option<Project>,Vec<Project>){
    let label=normalize(raw);
    if label.is_empty() || factual(raw,128).is_none() {return (None,Vec::new());}
    if let Some(project)=available.iter().find(|project|project.id==label){
        return (Some(project.clone()),Vec::new());
    }
    let named:Vec<_>=available.iter().filter(|project|normalize(&project.name)==label).cloned().take(8).collect();
    if named.len()==1 {return (named.first().cloned(),Vec::new());}
    if !named.is_empty(){return (None,named);}
    if !label.is_ascii(){
        let mut hits=Vec::new();
        for p in available {
            let name=normalize(&p.name);
            let mut dist:Vec<_>=(0..=label.chars().count()).collect();
            for a in name.chars(){
                let mut prior=dist[0];dist[0]+=1;
                for (j,b) in label.chars().enumerate(){
                    let old=dist[j+1];
                    dist[j+1]=(prior+usize::from(a!=b)).min(old+1).min(dist[j]+1);
                    prior=old;
                }
            }
            if name.contains(&label) || dist.last()==Some(&1){hits.push(p.clone());}
        }
        hits.truncate(limit);
        return (None,hits);
    }
    (None,available.iter().filter(|project|near(&label,&project.id)).take(limit).cloned().collect())
}

fn cases(db:&Connection,channel:&Channel<'_>,exact:Option<i64>)->Result<Vec<Case>,Error>{
    let (app,corp,chat)=channel.origin;
    let mut statement=db.prepare("SELECT c.id,c.version FROM master_cases c JOIN master_intakes i USING(intake_key)
        WHERE i.app_id=?1 AND i.corp_id=?2 AND i.conversation_id=?3 AND i.workspace_id=?4 AND i.principal_id=?5
          AND i.conflicted=0 AND (?6 IS NULL OR c.id=?6)
          AND NOT EXISTS(SELECT 1 FROM checklist_case_tasks t WHERE t.case_id=c.id) ORDER BY c.id DESC")?;
    let candidates=statement.query_map(params![app,corp,chat,channel.workspace,channel.principal,exact],
        |r|Ok(Case{id:r.get(0)?,version:r.get(1)?}))?;
    let mut result=Vec::new();
    for case in candidates {
        let case=case?;
        if master_cases::query_context(db,case.id,channel.principal,channel.workspace,channel.origin)?.is_some() {
            result.push(case);
        }
    }
    Ok(result)
}

fn question(db:&Connection,case:&Case,now:i64)->Result<Option<Question>,Error>{
    let row:Option<(i64,i64,String,Option<String>,Option<String>,Option<String>)>=db.query_row(
        "SELECT version,case_version,options,selected_project,target_build,test_scope
         FROM master_case_project_questions q WHERE q.case_id=?1 AND (q.expires_at=0 OR q.expires_at>?2) AND q.consumed_receipt_id IS NULL
           AND q.version=(SELECT max(version) FROM master_case_project_questions WHERE case_id=q.case_id)",
        params![case.id,now],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?)),
    ).optional()?;
    row.filter(|row|row.1==case.version).map(|(version,case_version,options,selected,build,scope)|
        Ok(Question{version,case_version,options:serde_json::from_str(&options)?,selected,build,scope})).transpose()
}

#[derive(Default)]
struct Input {
    case:Option<i64>,
    version:Option<i64>,
    project:Option<String>,
    build:Option<String>,
    scope:Option<String>,
    action:Option<&'static str>,
    creation_id:Option<String>,
    creation_name:Option<String>,
    creation_space:Option<String>,
    creation_version:Option<i64>,
}

pub(super) fn exploration(title:&str)->bool{
    title.contains("探索") && ["https://","http://","www."].iter().any(|prefix|title.contains(prefix))
}

fn test_kind(value:&str)->bool{
    matches!(value.trim_matches(['，',',',' ']),"冒烟测试"|"功能测试"|"性能测试"|"回归测试"|"探索测试"|"冒烟"|"回归"|"功能"|"性能")
}

fn parse_explicit(raw:&str,available:&[Project])->Option<Input>{
    let mut words=raw.split_whitespace();
    if words.next()!=Some("case"){return None;}
    let case=words.next()?.strip_prefix('#')?.parse::<i64>().ok()?;
    let version=words.next()?.parse::<i64>().ok()?;
    if words.next()!=Some("project"){return None;}
    let body=words.collect::<Vec<_>>().join(" ");
    let sep=[' ',',','，'];
    let end=body.match_indices(sep).map(|(i,_)|i).chain(std::iter::once(body.len()))
        .filter(|&i|available.iter().any(|p|p.id==body[..i] || normalize(&p.name)==normalize(&body[..i])))
        .last().unwrap_or_else(||body.find(sep).unwrap_or(body.len()));
    let tail=body[end..].trim_start_matches(sep);
    let first=tail.split(sep).next()?;
    let (build,scope)=if test_kind(first) {(None,factual(tail,2048))}else{
        (factual(first,256),factual(tail[first.len()..].trim_start_matches(sep),2048))
    };
    Some(Input{case:Some(case),version:Some(version),project:Some(body[..end].into()),build,scope,..Input::default()})
}

fn parse_natural(raw:&str)->Option<Input>{
    let mut result=Input::default();
    let mut recognized=false;
    for (i,part) in raw.trim().trim_end_matches(['。','！','!']).split(['，',',','；',';']).enumerate() {
        let mut part=part.trim();
        if i==0 {
            if let Some(index)=part.strip_prefix("受理 #").or_else(||part.strip_prefix("受理#")) {
                let end=index.find(|c:char|!c.is_ascii_digit()).unwrap_or(index.len());
                if end==0 || !index[end..].is_empty() && !index[end..].starts_with(char::is_whitespace){return None;}
                result.case=Some(index[..end].parse::<i64>().ok()?);
                part=index[end..].trim();
            }
        }
        if part.is_empty(){continue;}
        match part {
            "是"|"是的"|"确认"|"就用这个"|"用这个"|"选用这个" => {result.action=Some("confirm");recognized=true;}
            "稍后"|"稍后补充"|"稍后回复"|"稍后再说" => {result.action=Some("later");recognized=true;}
            "其他项目"|"选择其他项目"|"选择其他已有项目" => {result.action=Some("other");recognized=true;}
            "新建项目"|"创建项目" => {result.action=Some("new");recognized=true;}
            _ => {
                if let Some(value)=part.strip_prefix("确认新建 ") {
                    let (version,id)=value.trim().split_once(' ')?;
                    result.creation_version=Some(version.parse().ok()?);
                    result.creation_id=Some(id.trim().to_owned());
                    result.action=Some("confirm_create");recognized=true;
                } else if let Some(value)=part.strip_prefix("新建项目 ") {
                    if result.creation_id.is_some(){return None;}
                    result.creation_id=Some(value.trim().to_owned());
                    result.action=Some("draft_create");recognized=true;
                } else if let Some(value)=part.strip_prefix("名称 ") {
                    if result.creation_name.is_some(){return None;}
                    result.creation_name=factual(value,128);recognized=true;
                } else if let Some(value)=part.strip_prefix("工作空间 ") {
                    if result.creation_space.is_some(){return None;}
                    result.creation_space=Some(value.trim().to_owned());recognized=true;
                } else if let Some(value)=part.strip_prefix("使用项目").or_else(||part.strip_prefix("选用项目"))
                    .or_else(||part.strip_prefix("项目是")).or_else(||part.strip_prefix("项目")) {
                    let value=value.trim_start_matches([' ','：',':','为']).trim();
                    if result.project.is_some() || !valid_text(value,128) {return None;}
                    result.project=Some(value.to_owned());recognized=true;
                } else if let Some(value)=part.strip_prefix("被测版本").or_else(||part.strip_prefix("目标构建")).or_else(||part.strip_prefix("构建"))
                    .or_else(||part.strip_prefix("版本为")).or_else(||part.strip_prefix("测当前线上版").filter(|tail|tail.is_empty()).map(|_|"当前线上版")) {
                    if result.build.is_some(){return None;}
                    result.build=factual(value.trim_start_matches([' ','：',':','为']),256);recognized=true;
                } else if let Some(value)=part.strip_prefix("测试范围").or_else(||part.strip_prefix("范围"))
                    .or_else(||part.strip_prefix("只看")) {
                    if result.scope.is_some(){return None;}
                    result.scope=factual(value.trim_start_matches([' ','：',':','为']),2048);recognized=true;
                } else if test_kind(part) {
                    let old=result.scope.take();
                    result.scope=Some(old.map(|s|format!("{s}，{part}")).unwrap_or_else(||part.to_owned()));
                    recognized=true;
                } else {return None;}
            }
        }
    }
    recognized.then_some(result)
}

fn revise_question(tx:&Transaction<'_>,channel:&Channel<'_>,case:&Case,active:&Question,
    selected:Option<&str>,clear_options:bool)->Result<i64,Error>{
    let version=active.version+1;
    tx.execute("INSERT INTO master_case_project_questions VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,NULL)",
        params![case.id,version,case.version,if clear_options {"[]".to_owned()}else{serde_json::to_string(&active.options)?},
            selected,active.build,active.scope,channel.receipt,0_i64])?;
    Ok(version)
}

fn manage_actor(db:&Connection,channel:&Channel<'_>)->Result<Option<AccountIdentity>,Error>{
    let actor=db.query_row(
        "SELECT a.username,a.display_name,a.principal_id,a.administrator,a.superadministrator,a.verified_email
         FROM workbench_accounts a JOIN workspace_principals p ON p.id=a.principal_id AND p.active=1 AND p.kind='person'
         WHERE a.principal_id=?1 AND a.active=1 AND a.temporary_until IS NULL",
        [channel.principal],|r| Ok(AccountIdentity{username:r.get(0)?,display_name:r.get(1)?,principal_id:r.get(2)?,
            administrator:r.get(3)?,superadministrator:r.get(4)?,password_change_required:false,verified_email:r.get(5)?}),
    ).optional()?;
    Ok(actor.filter(|a|workbench_scopes::can_manage_project_scope(db,a,channel.workspace,None)))
}

fn create_project(tx:&Transaction<'_>,channel:&Channel<'_>,case:&Case,current:Option<&Question>,
    input:&Input)->Result<Outcome,Error>{
    let reply=|text:String|Ok(Outcome::Reply(format!("受理 #{}。{text}",case.id)));
    let Some(active)=current else{return reply("当前没有项目待答。".into());};
    let Some(actor)=manage_actor(tx,channel)? else{return reply("当前账号没有此工作空间的新建项目权限，可选择已有项目。".into());};
    let draft:Option<(Option<String>,Option<String>)>=tx.query_row(
        "SELECT project_id,project_name FROM master_case_project_creation
         WHERE case_id=?1 AND question_version=?2 AND completed_receipt_id IS NULL",
        params![case.id,active.version],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
    match input.action {
        Some("new")=>{
            if draft.is_none(){
                let version=revise_question(tx,channel,case,active,None,true)?;
                tx.execute("INSERT INTO master_case_project_creation(case_id,question_version) VALUES(?1,?2)",
                    params![case.id,version])?;
            }
            reply(format!("请回复「受理单：{}，新建项目 项目标识，名称 项目名称，工作空间 {}」。确认前不会创建项目。",super::public_id(tx,"case",case.id)?,channel.workspace))
        }
        Some("draft_create")=>{
            if draft.is_none(){return reply("请先回复「新建项目」选择办理方式。".into());}
            let (Some(id),Some(name),Some(space))=(&input.creation_id,&input.creation_name,&input.creation_space)
            else{return reply("请同时提供项目标识、项目名称和工作空间。".into());};
            if space!=channel.workspace || !valid_workspace_id(id) || name.chars().any(char::is_control) {
                return reply("请核对原工作空间和项目标识。".into());
            }
            let version=revise_question(tx,channel,case,active,None,true)?;
            tx.execute("INSERT INTO master_case_project_creation(case_id,question_version,project_id,project_name) VALUES(?1,?2,?3,?4)",
                params![case.id,version,id,name])?;
            reply(format!("准备在工作空间「{space}」新建项目「{name}」（{id}）。确认请回复「受理单：{}，确认新建 {version} {id}」。",super::public_id(tx,"case",case.id)?))
        }
        Some("confirm_create")=>{
            let Some((Some(id),Some(name)))=draft else{return reply("当前没有待确认的新建项目资料。".into());};
            if input.creation_version!=Some(active.version) || input.creation_id.as_deref()!=Some(id.as_str()){
                return reply("新建项目资料已更新，请使用最新的确认内容。".into());
            }
            match workbench_scopes::create_project_in_transaction(tx,&actor,channel.workspace,&id,&name,None,"other",true,channel.now){
                Ok(())=>(),
                Err(Error::Conflict(_))=>return reply("项目标识已存在。请选择已有项目或提供其他标识。".into()),
                Err(Error::Forbidden(_) | Error::NotFound)=>return reply("当前已无权在原工作空间创建项目。".into()),
                Err(error)=>return Err(error),
            }
            tx.execute("UPDATE master_case_project_creation SET completed_receipt_id=?3,created_by=?4
                WHERE case_id=?1 AND question_version=?2",params![case.id,active.version,channel.receipt,channel.principal])?;
            tx.execute("UPDATE master_case_project_questions SET consumed_receipt_id=?3 WHERE case_id=?1 AND version=?2",
                params![case.id,active.version,channel.receipt])?;
            if permit(tx,channel.principal,channel.workspace,&id)?{
                if let (Some(build),Some(scope))=(active.build.as_deref(),active.scope.as_deref()){
                    let task=master_cases::complete_channel_case(tx,channel.principal,channel.workspace,channel.origin,
                        master_cases::ChannelCaseProject{id:case.id,version:case.version,project:&id,build,scope},
                        channel.operation,channel.receipt,channel.now)?;
                    return Ok(Outcome::Numbered(task));
                }
                revise_question(tx,channel,case,active,Some(&id),true)?;
                return reply(format!("项目「{name}」（{id}）已创建并选入本受理。请补齐目标构建与测试范围。"));
            }
            reply(format!("项目「{name}」（{id}）已创建。当前账号无权在该项目建单，原受理仍待归属。"))
        }
        _=>Ok(Outcome::Unrelated),
    }
}


fn record_round(tx:&Transaction<'_>,channel:&Channel<'_>,case:&Case,version:Option<i64>,
    state:&str,questions:i64,progress:bool)->Result<(),Error>{
    tx.execute("INSERT INTO master_clarification_rounds VALUES(?,?,?,?,?,?,?,?)",
        params![channel.receipt,case.id,version,case.version,state,questions,progress,channel.now])?;
    Ok(())
}

pub(super) fn apply(tx:&Transaction<'_>,channel:Channel<'_>,raw:&str,explicit:bool)->Result<Outcome,Error>{
    super::agent_config::activate(tx,channel.now)?;
    let config=super::agent_config::active(tx)?;
    let raw=if !explicit && config["dictionary"]=="extended-v2" && raw.trim()=="就选此项目" {"确认"} else {raw};
    let available=projects(tx,channel.principal,channel.workspace)?;
    let mut supplied=None;
    if explicit && raw.starts_with("资料 ") {
        let text=raw.trim_start_matches("资料 ").trim();
        let exact=if let Some(rest)=text.strip_prefix('#') {
            let Some((number,content))=rest.split_once(' ') else{return Ok(Outcome::Reply("请在受理号后补充材料正文。".into()));};
            let Ok(number)=number.parse::<i64>() else{return Ok(Outcome::Reply("受理号未识别，未关联材料。".into()));};
            if content.trim().is_empty(){return Ok(Outcome::Reply("请补充材料正文。".into()));}
            Some(number)
        }else{None};
        if let Some(id)=exact && let Some((_,body))=text.split_once(' ')
            && let Some(fields)=parse_natural(body)
            && fields.action.is_none() && fields.scope.is_none() && fields.project.is_none()
            && let Some(build)=fields.build && valid_text(&build,256) && !test_kind(&build)
            && !available.iter().any(|p|normalize(&build)==normalize(&p.name)||normalize(&build)==p.id)
            && let Some((version,task,scope))=tx.query_row("SELECT c.version,t.task_id,u.test_scope FROM master_cases c
                 JOIN master_case_main_tasks t ON t.case_id=c.id JOIN master_case_material_updates u ON u.case_id=c.id
                 WHERE c.id=? AND u.target_build='' AND u.version=(SELECT max(version) FROM master_case_material_updates WHERE case_id=c.id)",
                 [id],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?,r.get::<_,String>(2)?))).optional()?
            && master_cases::query_context(tx,id,channel.principal,channel.workspace,channel.origin)?.is_some()
            && super::master_case_planning::supplement(tx,id,channel.principal,task,version,&build,&scope,None,channel.operation,channel.now)? {
               tx.execute("INSERT INTO master_material_refs(receipt_id,case_id) VALUES(?1,?2)",params![channel.receipt,id])?;
               return Ok(Outcome::Reply(format!("受理单号：{}\n已补充被测版本，原任务 {} 将继续规划。",super::public_id(tx,"case",id)?,super::public_id(tx,"task",task)?)))
        }
        let candidates=cases(tx,&channel,exact)?;
        let [case]=candidates.as_slice() else{return Ok(Outcome::Reply("未关联材料。请回复 /material 资料 #受理号 材料正文。".into()));};
        tx.execute("INSERT INTO master_material_refs(receipt_id,case_id) VALUES(?1,?2)",params![channel.receipt,case.id])?;
        let content=if exact.is_some(){text.split_once(' ').unwrap().1}else{text};
        if let Some(mut fields)=parse_natural(content)
            && fields.action.is_none() && fields.case.is_none() && fields.project.is_none()
            && (fields.scope.is_some() || fields.build.is_some()) {
            fields.case=Some(case.id);
            supplied=Some(fields);
        }else{
            let active=question(tx,case,channel.now)?;
            let next=match active.as_ref(){
                Some(q) if q.selected.is_some() && q.build.is_none()=>"请直接回复被测版本。",
                Some(q) if q.selected.is_some()=>"请直接回复测试范围。",
                _=>"请直接回复项目名称或标识。",
            };
            return Ok(Outcome::Reply(format!("受理 {} 已关联本条材料，项目与版本未变。{next}",super::public_id(tx,"case",case.id)?)));
        }
    }
    let Some(input)=(if explicit{supplied.or_else(||parse_explicit(raw,&available))}else{parse_natural(raw).or_else(||
        select(&available,raw,1).0.map(|p|Input{project:Some(p.id),..Input::default()}))}) else{return Ok(Outcome::Unrelated);};
    let case=input.case;
    let result=apply_input(tx,channel,input,explicit,&config,available)?;
    if let (Some(id),Outcome::Reply(body))=(case,&result)
        && let Some(rest)=body.strip_prefix(&format!("受理 #{id}")) {
        return Ok(Outcome::Reply(format!("受理单号：{}\n{}",super::public_id(tx,"case",id)?,rest.trim_start_matches([' ','的','。','，']))))
    }
    Ok(result)
}
fn apply_input(tx:&Transaction<'_>,channel:Channel<'_>,input:Input,explicit:bool,config:&serde_json::Value,available:Vec<Project>)->Result<Outcome,Error>{
    let mut matches=cases(tx,&channel,input.case)?;
    if !explicit && input.case.is_none() && input.project.is_none() {
        let mut awaiting=Vec::new();
        for case in matches {
            if question(tx,&case,channel.now)?.is_some(){awaiting.push(case);}
        }
        matches=awaiting;
    }
    if input.case.is_none() && input.project.is_some() && matches.len()>1 && matches.len()<8 {
        let mut pending=Vec::new();
        for c in matches {
            if question(tx,&c,channel.now)?.and_then(|q|q.selected).is_none(){pending.push(c);}
        }
        matches=pending;
    }
    let [case]=matches.as_slice() else {
        return Ok(if matches.len()>1 {
            Outcome::Reply("有多笔尚未建单的受理。请先回复受理单号和项目名称或项目 ID。".into())
        } else {Outcome::Unrelated});
    };
    if input.version.is_some_and(|version|version!=case.version) {
        return Ok(Outcome::Reply(format!("受理 #{} 的版本已更新，请按工作台当前材料继续。",case.id)));
    }
    let mut current=question(tx,case,channel.now)?;
    // Expiry invalidates choices and confirmations. Previously supplied build and scope
    // remain available to the original authorized author for a new, explicit answer.
    if current.is_none() && input.case==Some(case.id)
        && let Some(mut prior)=question(tx,case,0)? {
        let key:String=tx.query_row("SELECT intake_key FROM master_cases WHERE id=?",[case.id],|r|r.get(0))?;
        if !super::trusted_channel_identities::intake_authorized(tx,&key,channel.now)? {
            return Err(Error::Forbidden("original case is no longer authorized"));
        }
        if input.action==Some("confirm") || matches!(input.action,Some("new"|"draft_create"|"confirm_create")){
            record_round(tx,&channel,case,Some(prior.version),"expired",0,false)?;
            return Ok(Outcome::Reply(format!("受理 #{} 的原选项已过期。已保留材料，回复项目名称或标识即可继续。",case.id)));
        }
        prior.options.clear();
        current=Some(prior);
    }
    if !explicit && input.case.is_none() && input.project.is_none() && current.is_none() {
        return Ok(Outcome::Unrelated);
    }
    if matches!(input.action,Some("new"|"draft_create"|"confirm_create")) {
        return create_project(tx,&channel,case,current.as_ref(),&input);
    }
    if input.action==Some("later") && input.build.is_none() && input.scope.is_none() && input.project.is_none() {
        record_round(tx,&channel,case,current.as_ref().map(|q|q.version),"deferred",0,false)?;
        return Ok(Outcome::Reply(format!("受理 #{} 已保留现有材料，稍后可按原号继续。",case.id)));
    }
    if input.action==Some("other") {
        return Ok(Outcome::Reply(format!("受理 #{}。请回复要选择的已有项目名称或项目标识。",case.id)));
    }
    let candidate_limit=config["policy"].as_u64().unwrap_or(5) as usize;
    let (chosen,options)=if let Some(project)=input.project.as_deref(){
        select(&available,project,candidate_limit)
    }else if let Some(active)=current.as_ref(){
        let selected=active.selected.as_deref().or_else(||if input.action==Some("confirm") && active.options.len()==1{
            active.options.first().map(|option|option.id.as_str())
        }else{None});
        let chosen=available.iter().find(|project|Some(project.id.as_str())==selected).cloned();
        let options=available.iter().filter(|p|active.options.iter().any(|old|p.id==old.id)).cloned().collect();
        (chosen,options)
    }else{(None,Vec::new())};
    let previous:(Option<String>,Option<String>)=tx.query_row(
        "SELECT target_build,test_scope FROM master_case_material_updates WHERE case_id=?1 ORDER BY version DESC LIMIT 1",
        [case.id],|r|Ok((r.get(0)?,r.get(1)?)),
    ).optional()?.unwrap_or_default();
    let intent:Option<String>=tx.query_row("SELECT policy FROM master_version_intent WHERE case_id=?",[case.id],|r|r.get(0)).optional()?;
    let policy=intent.as_deref().unwrap_or("");
    let plan_first=matches!(policy,"any"|"deployed"|"future"|"fix_pending"|"url");
    let build=if input.action==Some("unknown") || (input.build.is_none() && (plan_first || policy=="comparison")){None}else{input.build.or_else(||current.as_ref().and_then(|q|q.build.clone())).or(previous.0)}
        .filter(|v|!test_kind(v) && !v.ends_with([',','，']) &&
            !available.iter().any(|p|normalize(v)==normalize(&p.name)||normalize(v)==p.id));
    let original:String=tx.query_row("SELECT title FROM master_cases WHERE id=?",[case.id],|r|r.get(0))?;
    let plan_first=plan_first || (policy=="unknown" && exploration(&original));
    let earlier=current.as_ref().and_then(|q|q.scope.clone()).or(previous.1)
        .or_else(||exploration(&original).then_some(original));
    let scope=match (input.scope,earlier){
        (Some(new),Some(old)) if new.split([',','，']).all(test_kind) && !old.contains(&new)=>Some(format!("{old}，{new}")),
        (new,old)=>new.or(old),
    };
    let slots=serde_json::json!({"version_policy":policy,"project":chosen.is_some(),"build":build.is_some(),"scope":scope.is_some(),
        "candidates":options.len(),"candidate_limit":candidate_limit,"authorized_count":available.len(),"case_version":case.version,"question_version":current.as_ref().map(|q|q.version)});
    for (stage,event,used,reason) in [
        ("S1","template_selected","template","选择项目、构建与范围收集模板"),
        ("S2","project_lookup","sop","在已授权项目中核对项目标识与名称"),
        ("S3","gap_check","required-fields-v1","检查项目、构建和范围缺口")] {
        tx.execute("INSERT INTO agent_observation_events(event_key,workspace_id,intake_key,item_ordinal,case_id,
            agent_id,stage,kind,event_type,input_json,output_json,context_json,reason,config_version,created_at)
            SELECT ?1,i.workspace_id,c.intake_key,c.item_ordinal,c.id,'master',?2,'decision',?3,
                json_object('receipt_id',?4),?5,json_object('used',?6,'knowledge',NULL,'memory',NULL,'skill',NULL),
                ?7,a.version,?8 FROM master_cases c JOIN master_intakes i USING(intake_key)
                CROSS JOIN agent_observation_active a WHERE c.id=?9 ON CONFLICT(event_key) DO NOTHING",
            params![format!("{event}:{}",channel.receipt),stage,event,channel.receipt,slots.to_string(),used,reason,channel.now,case.id])?;
    }
    if let (Some(chosen),Some(build),Some(scope))=(chosen.as_ref(),build.as_deref().or(plan_first.then_some("")),scope.as_deref()){
        let task=master_cases::complete_channel_case(tx,channel.principal,channel.workspace,channel.origin,
            master_cases::ChannelCaseProject{id:case.id,version:case.version,project:&chosen.id,build,scope},
            channel.operation,channel.receipt,channel.now)?;
        if let Some(ref active)=current{
            if tx.execute("UPDATE master_case_project_questions SET consumed_receipt_id=?3
                WHERE case_id=?1 AND version=?2 AND consumed_receipt_id IS NULL AND case_version=?4",
                params![case.id,active.version,channel.receipt,active.case_version])?!=1{
                return Err(Error::Conflict("project question version changed"));
            }
        }
        record_round(tx,&channel,case,current.as_ref().map(|q|q.version),"completed",0,true)?;
        return Ok(Outcome::Numbered(task));
    }
    let progress=tx.query_row("SELECT EXISTS(SELECT 1 FROM master_version_intent WHERE case_id=? AND receipt_id=?)",params![case.id,channel.receipt],|r|r.get::<_,bool>(0))? || if let Some(q)=current.as_ref() {
        build!=q.build || scope!=q.scope || chosen.as_ref().is_some_and(|p|Some(p.id.as_str())!=q.selected.as_deref())
    } else { build.is_some() || scope.is_some() || chosen.is_some() };
    if let Some(q)=current.as_ref() && !progress
        && chosen.as_ref().map(|p|p.id.as_str())==q.selected.as_deref()
        && options.iter().map(|p|&p.id).eq(q.options.iter().map(|p|&p.id)) {
        let last:Option<String>=tx.query_row(
            "SELECT state FROM master_clarification_rounds WHERE case_id=? AND case_version=? ORDER BY receipt_id DESC LIMIT 1",
            params![case.id,case.version],|r|r.get(0)).optional()?;
        let paused=matches!(last.as_deref(),Some("rephrased"|"paused"|"deferred"|"expired")) || input.action==Some("later");
        record_round(tx,&channel,case,Some(q.version),if paused {"paused"}else{"rephrased"},if paused {0}else{1},false)?;
        let message=if paused {"材料未变化，已暂停追问。可在有新信息时按原号继续。"}
            else if chosen.is_none() {"项目归属仍不明确，暂不能交单。请提供准确项目标识。"}
            else if build.is_none() {"还不能定位测试版本，请直接回复「被测版本 …」。"}
            else {"尚不清楚需要验证的内容，请提供测试范围。"};
        return Ok(Outcome::Reply(format!("受理 #{}。{message}",case.id)));
    }
    let sequence:i64=tx.query_row("SELECT coalesce(max(version),0)+1 FROM master_case_project_questions WHERE case_id=?1",
        [case.id],|r|r.get(0))?;
    tx.execute("INSERT INTO master_case_project_questions VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,NULL)",
        params![case.id,sequence,case.version,serde_json::to_string(&options)?,chosen.as_ref().map(|p|&p.id),
            build,scope,channel.receipt,0_i64])?;
    if input.action==Some("later"){
        record_round(tx,&channel,case,Some(sequence),"deferred",0,progress)?;
        return Ok(Outcome::Reply(format!("受理 #{} 已保留现有材料，稍后可按原号继续。",case.id)));
    }
    let question_count=if chosen.is_none(){1}else{i64::from(build.is_none())+i64::from(scope.is_none())};
    record_round(tx,&channel,case,Some(sequence),"asking",question_count,progress)?;
    let missing=match (build.is_none() && !plan_first,scope.is_none()) {
        _ if policy=="comparison"=>"另一侧对比对象或版本",
        (true,true)=>"被测版本和测试范围",(true,false)=>"被测版本",(false,true)=>"测试范围",(false,false)=>"正确项目",
    };
    let text=if let Some(project)=chosen {
        format!("受理 #{} 的项目已选为「{}」。{}{}尚未建单，请直接回复{}。",case.id,project.name,
            build.as_ref().map(|v|format!("被测版本「{v}」。")).unwrap_or_default(),
            scope.as_ref().map(|v|format!("测试要求「{v}」。")).unwrap_or_default(),missing)
    } else if let [option]=options.as_slice(){
        if config["template"]=="project-v2" {
            format!("受理 #{}，请核对项目「{}」（{}），回复「是」或提供正确项目。",case.id,option.name,option.id)
        } else { format!("受理 #{}，你是指「{}」（{}）吗？请回复「是」或提供正确项目。",case.id,option.name,option.id) }
    } else if !options.is_empty() {
        let choices=options.iter().map(|p|format!("{}（{}）",p.name,p.id)).collect::<Vec<_>>().join("、");
        format!("受理 #{} 有多个可能项目。请回复项目标识：{}。",case.id,choices)
    } else {
        let mut known=Vec::new();
        if build.is_some(){known.push("被测版本");}
        if scope.is_some(){known.push("测试范围");}
        match policy {"deployed"=>known.push("沿用 URL 当前部署版"),"any"=>known.push("不限定版本"),"future"=>known.push("目标构建待产生"),"fix_pending"=>known.push("修复待部署"),_=>{}}
        let summary=if known.is_empty(){"本次未确认项目或版本。".to_string()}else{format!("已记录{}。",known.join("和"))};
        format!("受理 #{}，{summary}尚未确认项目归属。请回复「项目是 项目名称或标识」。",case.id)
    };
    let text=if input.action==Some("unknown"){format!("{text} 已记录版本暂不明确。")}else{text};
    Ok(Outcome::Reply(text))
}

pub(super) fn can_disclose(db:&Connection,receipt:i64,principal:&str,workspace:&str,now:i64)->Result<bool,Error>{
    if !semantic::choice_visible(db,receipt,principal,workspace,now)?{return Ok(false)}
    let q:Option<(i64,i64,String,Option<String>)>=db.query_row(
        "SELECT q.case_version,c.version,q.options,q.selected_project FROM master_case_project_questions q
         JOIN master_cases c ON c.id=q.case_id JOIN master_intakes i USING(intake_key)
         WHERE q.created_receipt_id=?1 AND (q.expires_at=0 OR q.expires_at>?2) AND q.consumed_receipt_id IS NULL
         AND q.version=(SELECT max(version) FROM master_case_project_questions WHERE case_id=q.case_id)
         AND i.principal_id=?3 AND i.workspace_id=?4",
        params![receipt,now,principal,workspace],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)),
    ).optional()?;
    let Some((expected,current,options,selected))=q else {
        // A plain disambiguation or instruction carries no project details.
        return Ok(!db.query_row("SELECT EXISTS(SELECT 1 FROM master_case_project_questions WHERE created_receipt_id=?1)",
            [receipt],|r|r.get::<_,bool>(0))?);
    };
    if expected!=current {return Ok(false);}
    let case:i64=db.query_row("SELECT case_id FROM master_case_project_questions WHERE created_receipt_id=?1",
        [receipt],|row|row.get(0))?;
    match super::master_case_project_cards::existing_task(db,case,principal,workspace) {
        Ok(Some(_))=>return Ok(true),
        Err(Error::Forbidden(_) | Error::NotFound)=>return Ok(false),
        Err(error)=>return Err(error),
        Ok(None)=>(),
    }
    for id in serde_json::from_str::<Vec<Project>>(&options)?.into_iter().map(|p|p.id).chain(selected) {
        if !permit(db,principal,workspace,&id)? {return Ok(false);}
    }
    Ok(true)
}
