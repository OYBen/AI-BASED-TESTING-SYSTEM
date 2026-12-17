use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};

use super::{Case,accept_case};
use crate::store::{Error,digest,valid_text,workspace_scope::task_scope,workspace_auth::require_workspace_permission};

#[derive(Deserialize, Serialize)]
#[serde(tag="operation",rename_all="snake_case",deny_unknown_fields)]
pub(crate) enum Proposal {
    ContinueDefect {case_number:i64,expected_version:i64,defect_id:i64,target_build:String},
    NewRegression {source_case_number:i64,defect_id:i64,target_build:String,test_scope:String},
    Material {title:Option<String>,expected_version:i64,target_build:String,test_scope:String},
}

fn source_case(db:&Connection,id:i64,actor:&str,workspace:&str) -> Result<Case,Error> {
    let case=Case::load(db,id)?;
    if case.principal!=actor || case.workspace!=workspace {
        return Err(Error::NotFound);
    }
    require_workspace_permission(db,actor,"task.create",workspace,None,"workspace",workspace)?;
    Ok(case)
}

fn defect_source(db:&Connection,case:&Case,defect:i64) -> Result<(i64,String,String),Error> {
    let data:Option<(i64,String,String)>=db.query_row(
        "SELECT d.source_task_id,d.source_evidence_digest,d.source_build_id
         FROM product_defects d JOIN checklist_case_tasks l ON l.case_id=?1
         WHERE d.id=?2 AND d.source_workspace_id=?3 AND (l.task_id=d.source_task_id OR EXISTS(
           SELECT 1 FROM task_lifecycle_exclusive_children relation
            WHERE relation.parent_task_id=l.task_id AND relation.child_task_id=d.source_task_id
         ))",
        params![case.id,defect,case.workspace],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)),
    ).optional()?;
    let data=data.ok_or(Error::NotFound)?;
    let scope=task_scope(db,data.0)?.ok_or(Error::NotFound)?;
    if scope.workspace_id!=case.workspace {return Err(Error::NotFound);}
    require_workspace_permission(db,&case.principal,"task.read",&case.workspace,
        scope.delivery_project_id.as_deref(),"task",&data.0.to_string())?;
    Ok(data)
}

struct Intake<'a> {
    key:&'a str,
    item:&'a str,
    actor:&'a str,
    workspace:&'a str,
    content:&'a str,
    original:&'a str,
    now:i64,
}

impl Intake<'_> {
    fn add_material(&self,tx:&Transaction<'_>,case:&Case,build:&str,scope:&str) -> Result<(),Error> {
        if !valid_text(build,256) || !valid_text(scope,2048) || !self.original.contains(build) || !self.original.contains(scope) {
            return Err(Error::BadRequest("case target build or scope is invalid"));
        }
        let source_key=digest(&serde_json::to_vec(&(self.key,self.item))?);
        tx.execute("INSERT INTO master_case_material_updates VALUES(?1,?2,?3,?4,?5,?6,?7,NULL,?8)",
            params![case.id,source_key,source_key,case.version+1,self.actor,build,scope,self.now])?;
        tx.execute("UPDATE master_cases SET version=version+1 WHERE id=?1",[case.id])?;
        Ok(())
    }

    fn apply(&self,tx:&Transaction<'_>,proposal:Proposal) -> Result<(&'static str,Option<i64>,Option<i64>),Error>{
        match proposal {
            Proposal::ContinueDefect{case_number,expected_version,defect_id,target_build}=>{
                let case=source_case(tx,case_number,self.actor,self.workspace)?;
                let _=defect_source(tx,&case,defect_id)?;
                if case.version!=expected_version {return Err(Error::Conflict("case version changed"));}
                if !self.original.contains(&target_build) || !self.original.contains(self.content) {
                    return Err(Error::BadRequest("defect material is not in the source message"));
                }
                let (build,task):(i64,i64)=tx.query_row(
                    "SELECT b.id,b.verification_task_id FROM defect_builds b JOIN tasks t ON t.id=b.verification_task_id
                     WHERE b.defect_id=?1 AND b.target_build_id=?2 AND b.outcome IS NULL
                     AND t.status NOT IN ('submitted','stopped','cancelled')",
                    params![defect_id,target_build],|r|Ok((r.get(0)?,r.get(1)?)),
                ).optional()?.ok_or(Error::NotFound)?;
                let scope=task_scope(tx,task)?.ok_or(Error::NotFound)?;
                if scope.workspace_id!=self.workspace {return Err(Error::NotFound);}
                require_workspace_permission(tx,self.actor,"task.clarify",self.workspace,
                    scope.delivery_project_id.as_deref(),"task",&task.to_string())?;
                tx.execute("INSERT INTO master_case_verification_material VALUES(?1,?2,?3,?4,?5,?6,?7)",
                    params![self.key,self.item,case.id,task,build,self.content,self.now])?;
                tx.execute("UPDATE master_cases SET version=version+1 WHERE id=?1",[case.id])?;
                Ok(("continued",Some(case.id),Some(task)))
            }
            Proposal::NewRegression{source_case_number,defect_id,target_build,test_scope}=>{
                let origin=source_case(tx,source_case_number,self.actor,self.workspace)?;
                let (task,evidence,source_build)=defect_source(tx,&origin,defect_id)?;
                let same:bool=tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM defect_builds WHERE defect_id=?1 AND target_build_id=?2)",
                    params![defect_id,target_build],|r|r.get(0),
                )?;
                if target_build==source_build || same {
                    return Err(Error::Conflict("independent regression requires a new target"));
                }
                let id=accept_case(tx,self.key,self.item,self.content,self.now)?;
                let new_case=Case::load(tx,id)?;
                self.add_material(tx,&new_case,&target_build,&test_scope)?;
                tx.execute("INSERT INTO master_case_source_defects VALUES(?1,?2,?3,?4,?5,?6)",
                    params![id,origin.id,defect_id,task,evidence,target_build])?;
                Ok(("new_regression",Some(id),None))
            }
            Proposal::Material{title,expected_version,target_build,test_scope}=>{
                let mut query=tx.prepare(
                    "SELECT c.id FROM master_cases c JOIN master_intakes i USING(intake_key)
                     WHERE i.workspace_id=?1 AND i.principal_id=?2 AND (?3 IS NULL OR c.title=?3)
                     AND NOT EXISTS(SELECT 1 FROM checklist_case_tasks t WHERE t.case_id=c.id)
                     AND NOT EXISTS(SELECT 1 FROM master_case_material_updates m WHERE m.case_id=c.id)
                     ORDER BY c.id LIMIT 2",
                )?;
                let ids=query.query_map(params![self.workspace,self.actor,title],|r|r.get::<_,i64>(0))?
                    .collect::<Result<Vec<_>,_>>()?;
                let [id]=ids.as_slice() else {return Ok(("ambiguous",None,None));};
                let case=source_case(tx,*id,self.actor,self.workspace)?;
                if case.version!=expected_version {return Err(Error::Conflict("case version changed"));}
                self.add_material(tx,&case,&target_build,&test_scope)?;
                Ok(("material_added",Some(case.id),None))
            }
        }
    }
}

pub(crate) fn record(
    tx:&Transaction<'_>,key:&str,item:&str,actor:&str,workspace:&str,content:&str,original:&str,proposal:Proposal,now:i64,
) -> Result<(),Error> {
    let input=Intake{key,item,actor,workspace,content,original,now};
    tx.execute_batch("SAVEPOINT case_channel_item")?;
    let (result,case,task)=match input.apply(tx,proposal) {
        Ok(result)=>{tx.execute_batch("RELEASE case_channel_item")?; result}
        Err(Error::BadRequest(_) | Error::Forbidden(_) | Error::NotFound | Error::Conflict(_))=>{
            tx.execute_batch("ROLLBACK TO case_channel_item; RELEASE case_channel_item")?;
            ("rejected",None,None)
        }
        Err(error)=>return Err(error),
    };
    tx.execute("INSERT INTO master_case_channel_updates VALUES(?1,?2,?3,?4,?5)",params![key,item,case,task,result])?;
    Ok(())
}

pub(super) fn source_projection(db:&Connection,id:i64,actor:&str,workspace:&str) -> Result<Option<serde_json::Value>,Error>{
    let source:Option<(i64,i64,i64)>=db.query_row(
        "SELECT source_case_id,defect_id,source_task_id FROM master_case_source_defects WHERE case_id=?1",
        [id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)),
    ).optional()?;
    let Some((case,defect,task))=source else {return Ok(None);};
    let Some(scope)=task_scope(db,task)? else {return Ok(None);};
    if scope.workspace_id!=workspace {return Ok(None);}
    match require_workspace_permission(db,actor,"task.read",workspace,scope.delivery_project_id.as_deref(),"task",&task.to_string()) {
        Ok(())=>Ok(Some(serde_json::json!({"source_case_number":case,"defect_id":defect,"source_task_id":task}))),
        Err(Error::NotFound | Error::Forbidden(_))=>Ok(None),
        Err(error)=>Err(error),
    }
}
