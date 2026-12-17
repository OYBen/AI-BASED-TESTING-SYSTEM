use rusqlite::{Connection, ToSql, params, params_from_iter};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{
    Store,
    projects::{AgentQuery, project_allowed},
    workbench_overview::{VISIBLE_TASK, documents},
    workspace_scope::task_scope,
};
use crate::{evidence::digest, model::Error};

const PAGE: usize = 50;
const INVALID: Error = Error::BadRequest("invalid agent work log search or cursor");

#[derive(Deserialize)]
pub(crate) struct LogQuery {
    task_id: Option<i64>,
    q: Option<String>,
    after: Option<String>,
}

fn check_direct_scope(db: &Connection, space: &str, task: i64) -> Result<(), Error> {
    if !task_scope(db, task)?
        .is_some_and(|scope| scope.workspace_id == space && scope.delivery_project_id.is_none())
    {
        return Err(Error::NotFound);
    }
    Ok(())
}

fn readable_decisions(
    db: &Connection,
    actor: &str,
    space: &str,
    project: Option<&str>,
    task: Option<i64>,
    now: i64,
    enabled: bool,
) -> Result<String, Error> {
    let mut visible = Vec::new();
    let mut query = db.prepare(
        "SELECT q.id FROM master_questions q JOIN master_question_decisions d ON d.question_id=q.id
         JOIN task_scopes scope ON scope.task_id=q.task_id AND scope.scope_version=q.scope_version
         WHERE scope.workspace_id=?1 AND scope.delivery_project_id IS ?2 AND (?3 IS NULL OR q.task_id=?3)"
    )?;
    let ids = query.query_map(params![space, project, task], |row| row.get::<_, i64>(0))?;
    for id in ids {
        let id = id?;
        match super::master_questions::project_question(db, actor, id, now, enabled) {
            Ok(Some(_)) => visible.push(id),
            Ok(None) | Err(Error::Forbidden(_) | Error::NotFound | Error::Conflict(_)) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(serde_json::to_string(&visible)?)
}

impl Store {
    pub(crate) fn direct_agent_view(
        &self,
        actor: &str,
        platform: bool,
        space: &str,
        task: i64,
        mut query: AgentQuery,
        now: i64,
    ) -> Result<Value, Error> {
        self.require_workspace_direct()?;
        let db = self.db.unchecked_transaction()?;
        check_direct_scope(&db, space, task)?;
        if query.task_id.is_some_and(|requested| requested != task) {
            return Err(Error::NotFound);
        }
        query.task_id = Some(task);
        self.project_agent_relations(&db, actor, platform, space, None, query, now)
    }

    pub(crate) fn agent_work_log(
        &self,
        actor: &str,
        platform: bool,
        space: &str,
        project: Option<&str>,
        direct_task: Option<i64>,
        query: LogQuery,
        now: i64,
    ) -> Result<Value, Error> {
        self.require_workspace_direct()?;
        let db = self.db.unchecked_transaction()?;
        if let Some(project) = project {
            project_allowed(&db, actor, platform, space, project)?;
        } else {
            let task = direct_task.ok_or(Error::NotFound)?;
            check_direct_scope(&db, space, task)?;
            if query.task_id.is_some_and(|requested| requested != task) {
                return Err(Error::NotFound);
            }
        }
        let task = direct_task.or(query.task_id);
        if let Some(id) = task {
            let sql = format!(
                "SELECT EXISTS(SELECT 1 FROM tasks t JOIN task_scopes s ON s.task_id=t.id
               JOIN workspaces w ON w.id=s.workspace_id WHERE t.id=?5 AND s.workspace_id=?2
                 AND s.delivery_project_id IS ?3 AND (?4 OR {VISIBLE_TASK}))"
            );
            if !db.query_row(&sql, params![actor, space, project, platform, id], |r| {
                r.get::<_, bool>(0)
            })? {
                return Err(Error::NotFound);
            }
        }
        let q = query.q.as_deref().unwrap_or_default().trim();
        if q.len() > 512 || query.after.as_ref().is_some_and(|s| s.len() > 160) {
            return Err(INVALID);
        }
        let fingerprint = digest(&serde_json::to_vec(&(actor, space, project, task, q))?);
        let cursor = query
            .after
            .as_deref()
            .map(|cursor| {
                let (time, remainder) = cursor.split_once('.').ok_or(INVALID)?;
                let (id, signature) = remainder.split_once('.').ok_or(INVALID)?;
                if id.is_empty() || signature != fingerprint {
                    return Err(INVALID);
                }
                let time = time
                    .parse::<i64>()
                    .ok()
                    .filter(|time| *time >= 0)
                    .ok_or(INVALID)?;
                Ok((time, id))
            })
            .transpose()?;
        let search_id = q.strip_prefix('#').unwrap_or(q).parse::<i64>().ok();
        let decisions = readable_decisions(
            &db,
            actor,
            space,
            project,
            task,
            now,
            self.master_fixture_app.is_some(),
        )?;
        let conversations = self.verify_conversation_recovery_fence().is_ok();
        let system = super::workbench_accounts::browser_system_authority(actor);
        let cte = include_str!("project_agent_log.sql").replace("{visible_task}", VISIBLE_TASK);
        let matching: &[&dyn ToSql] = &[
            &actor,
            &space,
            &project,
            &platform,
            &task,
            &q,
            &now,
            &decisions,
            &system,
            &conversations,
            &search_id,
        ];
        let total: i64 = db.query_row(
            &format!("{cte} SELECT count(*) FROM matched"),
            params_from_iter(matching.iter().copied()),
            |r| r.get(0),
        )?;
        let before_at = cursor.map(|(time, _)| time);
        let before_id = cursor.map(|(_, id)| id);
        let paging: &[&dyn ToSql] = &[&before_at, &before_id, &(PAGE + 1)];
        let mut items=documents(&db,&format!("{cte}
            SELECT json_object('id',id,'at',at,'task_id',task_id,'task_title',task_title,'role_id',role_id,
                'source',source,'event_type',event_type,'event_label',event_label,'summary',summary,
                'delegation_id',delegation_id,'session_id',session_id,'decision_id',decision_id,
                'attempt_id',attempt_id,'generation',generation)
              FROM matched WHERE ?12 IS NULL OR at<?12 OR (at=?12 AND id<?13)
              ORDER BY at DESC,id DESC LIMIT ?14"),params_from_iter(matching.iter().chain(paging).copied()))?;
        let more = items.len() > PAGE;
        items.truncate(PAGE);
        let next = more.then(|| {
            format!(
                "{}.{}.{}",
                items[PAGE - 1]["at"],
                items[PAGE - 1]["id"].as_str().unwrap_or_default(),
                fingerprint
            )
        });
        Ok(
            json!({"workspace_id":space,"project_id":project,"task_id":task,"total":total,
            "items":items,"next_after":next}),
        )
    }
}
