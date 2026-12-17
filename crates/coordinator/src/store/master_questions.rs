use super::{
    Error, Store, digest, event,
    human::HumanActor,
    master_project_planning::{PlanningLane, accepted_manifest},
    valid_digest, valid_text,
    workbench_accounts::AccountIdentity,
    workspace_auth::require_workspace_permission,
    workspace_business_duties::{
        BusinessDutyTarget, DutyAuthority, consume_business_duty, require_business_duty,
    },
    workspace_scope::{WorkspaceScope, task_scope},
};
use crate::runner_auth::RunnerPrincipal;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;

const STALE: Error = Error::Conflict("Master question or responsibility changed");
const DENIED: Error = Error::Forbidden("a current independent question authority is required");

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Proposal {
    generation: i64,
    manifest_digest: String,
    question_key: String,
    expected_version: i64,
    expires_in_seconds: Option<i64>,
    question: Question,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Question {
    prompt: String,
    affected_story_ids: Vec<String>,
    choices: Vec<String>,
    #[serde(default)]
    kind: QuestionKind,
}

#[derive(Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum QuestionKind {
    #[default]
    BusinessDecision,
    Material,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Followup {
    expected_version: i64,
    expected_digest: String,
    request_key: String,
    content: FollowupContent,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum FollowupContent {
    Material { body: String },
    Commitment { note: String, due_at: i64 },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Decision {
    expected_version: i64,
    expected_digest: String,
    choice: String,
    basis: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Resume {
    generation: i64,
    manifest_digest: String,
}

struct Saved {
    id: i64,
    work: i64,
    task: i64,
    scope_version: i64,
    version: i64,
    generation: i64,
    content: Question,
    digest: String,
    expires: i64,
}

impl Saved {
    fn get(db: &Connection, id: i64) -> Result<Self, Error> {
        let fields: (i64, i64, i64, i64, i64, String, String, i64) = db
            .query_row(
                "SELECT work_id,task_id,scope_version,version,generation,content,digest,expires_at
            FROM master_questions WHERE id=?1",
                [id],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        r.get(7)?,
                    ))
                },
            )
            .optional()?
            .ok_or(Error::NotFound)?;
        Ok(Self {
            id,
            work: fields.0,
            task: fields.1,
            scope_version: fields.2,
            version: fields.3,
            generation: fields.4,
            content: serde_json::from_str(&fields.5)?,
            digest: fields.6,
            expires: fields.7,
        })
    }
    fn scope(&self, db: &Connection) -> Result<WorkspaceScope, Error> {
        let scope = task_scope(db, self.task)?.ok_or(Error::NotFound)?;
        let current:Option<(String,i64,i64)>=db.query_row("SELECT w.intake_key,w.ordinal,w.attribution_version FROM master_questions q JOIN master_planning_work w ON w.id=q.work_id
            WHERE q.id=?1 AND w.state='ready' AND w.scope_version=q.scope_version
             AND q.version=(SELECT max(v.version) FROM master_questions v WHERE v.work_id=q.work_id AND v.question_key=q.question_key)",
             [self.id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;
        let (key, ordinal, version) = current.ok_or(STALE)?;
        if scope.scope_version != self.scope_version {
            return Err(STALE);
        }
        super::master_attribution::validate_planning_work(
            db,
            &key,
            ordinal,
            version,
            self.task,
            self.scope_version,
            &scope.workspace_id,
            scope.delivery_project_id.as_deref(),
        )?;
        Ok(scope)
    }
    fn snapshot(&self, db: &Connection, can_decide: bool, now: i64) -> Result<Value, Error> {
        let decision: Option<(String, i64)> = db
            .query_row(
                "SELECT decision,received_at FROM master_question_decisions WHERE question_id=?1",
                [self.id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let resume: Option<(Option<i64>, Option<i64>)> = db
            .query_row(
                "SELECT ack_generation,ack_at FROM master_question_resume WHERE question_id=?1",
                [self.id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let mut notes = db.prepare(
            "SELECT id,kind,actor,content,due_at,recorded_at FROM master_question_followups
            WHERE question_id=?1 ORDER BY id LIMIT 100",
        )?;
        let followups=notes.query_map([self.id],|r|Ok(json!({"id":r.get::<_,i64>(0)?,"kind":r.get::<_,String>(1)?,
            "actor":r.get::<_,String>(2)?,"content":r.get::<_,String>(3)?,"due_at":r.get::<_,Option<i64>>(4)?,
            "recorded_at":r.get::<_,i64>(5)?})))?.collect::<Result<Vec<_>,_>>()?;
        Ok(
            json!({"id":self.id,"work_id":self.work,"task_id":self.task,"version":self.version,
            "generation":self.generation,"expires_at":(self.expires!=0).then_some(self.expires),"question":self.content,"digest":self.digest,
            "can_decide":can_decide&&decision.is_none()&&(self.expires==0 || self.expires>now),
            "state":if decision.is_some(){"decided"}else if self.expires!=0 && self.expires<=now{"expired"}else{"awaiting_decision"},
            "decision":decision.map(|(choice,at)|json!({"choice":choice,"decided_at":at})),
            "resume":resume.map(|(generation,at)|json!({"id":self.id,"state":if at.is_some(){"acknowledged"}else{"pending"},
                "generation":generation,"acknowledged_at":at})),
            "notification":super::master_notifications::for_question(db,self.id,now)?,
            "followups":followups}),
        )
    }
}

pub(super) fn project_question(
    db: &Connection, actor: &str, id: i64, now: i64, workbench_enabled: bool,
) -> Result<Option<Value>,Error> {
    let question=Saved::get(db,id)?;
    if question.content.kind!=QuestionKind::BusinessDecision { return Ok(None); }
    let scope=question.scope(db)?;
    require_workspace_permission(db,actor,"task.read",&scope.workspace_id,
        scope.delivery_project_id.as_deref(),"task",&question.task.to_string())?;
    let decision: Option<(String,String,i64)> = db.query_row(
        "SELECT actor,decision,received_at FROM master_question_decisions WHERE question_id=?1",
        [id], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?)),
    ).optional()?;
    let can_decide = if workbench_enabled && decision.is_none() && (question.expires==0 || question.expires>now) {
        let target=duty_target(db,id,question.version)?;
        match question_authority(db,actor,&target,now) {
            Ok(_) => true,
            Err(Error::Forbidden(_) | Error::NotFound) => false,
            Err(error) => return Err(error),
        }
    } else {
        false
    };
    let prior_actor = decision.as_ref().is_some_and(|(owner,_,_)| owner==actor);
    if !can_decide && !prior_actor && !(decision.is_some() && super::workbench_accounts::browser_system_authority(actor)) {
        return Ok(None);
    }
    Ok(Some(json!({"id":id,"task_id":question.task,"delegation_id":question.work,
        "version":question.version,"expires_at":(question.expires!=0).then_some(question.expires),"can_decide":can_decide,
        "state":if decision.is_some() {"decided"} else {"awaiting_decision"},
        "choice":decision.as_ref().map(|(_,choice,_)| choice),
        "received_at":decision.map(|(_,_,at)| at),
        "detail_path":workbench_enabled.then(|| format!("/v1/workbench/master-tasks/{}/questions/{id}",question.task))})))
}

pub(super) fn duty_target(
    db: &Connection,
    id: i64,
    version: i64,
) -> Result<BusinessDutyTarget, Error> {
    let question = Saved::get(db, id)?;
    question.scope(db)?;
    if question.version != version || question.content.kind != QuestionKind::BusinessDecision {
        return Err(STALE);
    }
    Ok(BusinessDutyTarget {
        task_id: question.task,
        object_kind: "master_question",
        object_id: id,
        binding_digest: question.digest,
    })
}

pub(super) fn blocked_stories(db: &Connection, work: i64) -> Result<HashSet<String>, Error> {
    let mut stmt = db.prepare(
        "SELECT DISTINCT story.value FROM master_questions q
        JOIN json_each(json_extract(q.content,'$.affected_story_ids')) story
        WHERE q.work_id=?1 AND q.version=(SELECT max(v.version) FROM master_questions v
          WHERE v.work_id=q.work_id AND v.question_key=q.question_key)
        AND NOT EXISTS(SELECT 1 FROM master_question_decisions d WHERE d.question_id=q.id)",
    )?;
    Ok(stmt
        .query_map([work], |r| r.get(0))?
        .collect::<Result<_, _>>()?)
}

fn question_authority(
    db: &Connection,
    actor: &str,
    target: &BusinessDutyTarget,
    now: i64,
) -> Result<DutyAuthority, Error> {
    match require_business_duty(db, actor, "task.question.decide", target, now)? {
        authority @ DutyAuthority::Appointment(_) => Ok(authority),
        DutyAuthority::System => Err(DENIED),
    }
}

impl Store {
    pub(crate) fn propose_master_question(
        &mut self,
        runner: &RunnerPrincipal,
        work: i64,
        input: Proposal,
        lane: PlanningLane,
        now: i64,
    ) -> Result<Value, Error> {
        if self.master_fixture_app.is_none() {
            return Err(Error::NotFound);
        }
        let binding = runner.binding().ok_or(DENIED)?;
        self.require_runner_valid(binding, now)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let manifest = accepted_manifest(
            &tx,
            binding,
            work,
            input.generation,
            &input.manifest_digest,
            lane,
            now,
        )?;
        let stories: HashSet<&str> = manifest["stories"]
            .as_array()
            .ok_or(STALE)?
            .iter()
            .filter_map(|s| s["id"].as_str())
            .collect();
        let q = &input.question;
        if !valid_text(&input.question_key, 128)
            || !valid_text(&q.prompt, 4096)
            || q.affected_story_ids.is_empty()
            || q.affected_story_ids.len() > 32
            || q.affected_story_ids.iter().collect::<HashSet<_>>().len()
                != q.affected_story_ids.len()
            || q.affected_story_ids
                .iter()
                .any(|s| !stories.contains(s.as_str()))
            || match q.kind {
                QuestionKind::BusinessDecision => !(2..=8).contains(&q.choices.len()),
                QuestionKind::Material => !q.choices.is_empty(),
            }
            || q.choices.iter().collect::<HashSet<_>>().len() != q.choices.len()
            || q.choices.iter().any(|s| !valid_text(s, 256))
        {
            return Err(Error::BadRequest("invalid bounded decision question"));
        }
        let content = serde_json::to_string(q)?;
        let task = manifest["task_id"].as_i64().ok_or(STALE)?;
        let scope_version = manifest["scope_version"].as_i64().ok_or(STALE)?;
        let prior:Option<(i64,i64,i64,String)>=tx.query_row(
            "SELECT id,version,generation,content FROM master_questions WHERE work_id=?1 AND question_key=?2 ORDER BY version DESC LIMIT 1",
            params![work,input.question_key],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?;
        if let Some((id, version, generation, previous)) = prior.as_ref() {
            if Some(*version) == input.expected_version.checked_add(1)
                && *generation == input.generation
                && previous == &content
            {
                return Saved::get(&tx, *id)?.snapshot(&tx, false, now);
            }
        }
        if prior.as_ref().map_or(0, |(_, v, _, _)| *v) != input.expected_version {
            return Err(STALE);
        }
        let version = input.expected_version.checked_add(1).ok_or(STALE)?;
        let expires = super::master_intake::business_deadline(now,input.expires_in_seconds)?;
        let fingerprint = digest(&serde_json::to_vec(&(
            work,
            task,
            scope_version,
            version,
            input.generation,
            &input.question_key,
            &content,
            expires,
        ))?);
        tx.execute("INSERT INTO master_questions(work_id,task_id,scope_version,question_key,version,generation,content,digest,expires_at,created_at)
            VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",params![work,task,scope_version,input.question_key,version,input.generation,content,fingerprint,expires,now])?;
        let question = tx.last_insert_rowid();
        super::master_notifications::enqueue(&tx, question, work, now)?;
        let response = Saved::get(&tx, question)?.snapshot(&tx, false, now)?;
        tx.commit()?;
        Ok(response)
    }

    pub(crate) fn list_master_questions(
        &self,
        actor: &AccountIdentity,
        task: i64,
        now: i64,
    ) -> Result<Value, Error> {
        if self.master_fixture_app.is_none() {
            return Err(Error::NotFound);
        }
        let scope = task_scope(&self.db, task)?.ok_or(Error::NotFound)?;
        require_workspace_permission(
            &self.db,
            &actor.principal_id,
            "task.read",
            &scope.workspace_id,
            scope.delivery_project_id.as_deref(),
            "task",
            &task.to_string(),
        )?;
        let mut statement=self.db.prepare("SELECT q.id FROM master_questions q JOIN master_planning_work w ON w.id=q.work_id
            WHERE q.task_id=?1 AND q.scope_version=?2 AND w.state='ready'
              AND q.version=(SELECT max(v.version) FROM master_questions v WHERE v.work_id=q.work_id AND v.question_key=q.question_key)
            ORDER BY q.id DESC")?;
        let mut rows = statement.query(params![task, scope.scope_version])?;
        let mut items = Vec::new();
        while let Some(row) = rows.next()? {
            match self.master_question(actor, task, row.get(0)?, now) {
                Ok(view) => items.push(view),
                Err(Error::NotFound | Error::Conflict(_) | Error::Forbidden(_)) => {}
                Err(error) => return Err(error),
            }
            if items.len() == 100 {
                break;
            }
        }
        Ok(json!({"items":items}))
    }

    pub(crate) fn master_question(
        &self,
        actor: &AccountIdentity,
        task: i64,
        id: i64,
        now: i64,
    ) -> Result<Value, Error> {
        if self.master_fixture_app.is_none() {
            return Err(Error::NotFound);
        }
        let question = Saved::get(&self.db, id)?;
        if question.task != task {
            return Err(Error::NotFound);
        }
        let scope = question.scope(&self.db)?;
        require_workspace_permission(
            &self.db,
            &actor.principal_id,
            "task.read",
            &scope.workspace_id,
            scope.delivery_project_id.as_deref(),
            "task",
            &task.to_string(),
        )?;
        let can_decide = if question.content.kind == QuestionKind::BusinessDecision {
            let target = duty_target(&self.db, id, question.version)?;
            match question_authority(&self.db, &actor.principal_id, &target, now) {
                Ok(_) => true,
                Err(Error::Forbidden(_)) => false,
                Err(error) => return Err(error),
            }
        } else {
            false
        };
        let mut view = question.snapshot(&self.db, can_decide, now)?;
        let can_follow_up = match require_workspace_permission(
            &self.db,
            &actor.principal_id,
            "task.clarify",
            &scope.workspace_id,
            scope.delivery_project_id.as_deref(),
            "task",
            &task.to_string(),
        ) {
            Ok(()) => true,
            Err(Error::Forbidden(_) | Error::NotFound) => false,
            Err(error) => return Err(error),
        };
        view["can_follow_up"] = json!(can_follow_up && view["state"] == "awaiting_decision");
        Ok(view)
    }

    pub(crate) fn decide_master_question(
        &mut self,
        actor: &AccountIdentity,
        task: i64,
        id: i64,
        input: Decision,
        now: i64,
    ) -> Result<Value, Error> {
        if self.master_fixture_app.is_none() {
            return Err(Error::NotFound);
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let q = Saved::get(&tx, id)?;
        if q.task != task {
            return Err(Error::NotFound);
        }
        let scope = q.scope(&tx)?;
        require_workspace_permission(
            &tx,
            &actor.principal_id,
            "task.read",
            &scope.workspace_id,
            scope.delivery_project_id.as_deref(),
            "task",
            &task.to_string(),
        )?;
        if q.version != input.expected_version
            || q.digest != input.expected_digest
            || !valid_digest(&input.expected_digest)
            || (q.expires != 0 && q.expires <= now)
        {
            return Err(STALE);
        }
        if !valid_text(&input.basis, 4096) || !q.content.choices.contains(&input.choice) {
            return Err(Error::BadRequest("exact choice and basis required"));
        }
        let fingerprint = digest(&serde_json::to_vec(&(&input.choice, &input.basis))?);
        let previous: Option<(String, String)> = tx
            .query_row(
                "SELECT actor,digest FROM master_question_decisions WHERE question_id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((who, old)) = previous {
            if who != actor.principal_id || old != fingerprint {
                return Err(STALE);
            }
            return q.snapshot(&tx, false, now);
        }
        let target = duty_target(&tx, id, q.version)?;
        if q.content.kind != QuestionKind::BusinessDecision {
            return Err(STALE);
        }
        let permission = question_authority(&tx, &actor.principal_id, &target, now)?;
        tx.execute(
            "INSERT INTO master_question_decisions VALUES(?1,?2,?3,?4,?5,?6)",
            params![
                id,
                actor.principal_id,
                fingerprint,
                input.choice,
                input.basis,
                now
            ],
        )?;
        tx.execute(
            "INSERT INTO master_question_resume(question_id,work_id,created_at) VALUES(?1,?2,?3)",
            params![id, q.work, now],
        )?;
        event(&tx, task, None, "master_question_decided", now)?;
        HumanActor::workspace(&actor.principal_id, "business_decider", scope.scope_version)
            .record(&tx, task, "master_question_decide", now)?;
        consume_business_duty(&tx, permission, now)?;
        let view = q.snapshot(&tx, false, now)?;
        tx.commit()?;
        Ok(view)
    }

    pub(crate) fn submit_master_followup(
        &mut self,
        actor: &AccountIdentity,
        task: i64,
        id: i64,
        input: Followup,
        now: i64,
    ) -> Result<Value, Error> {
        if self.master_fixture_app.is_none() {
            return Err(Error::NotFound);
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let result=Self::record_master_followup(&tx,&actor.principal_id,task,id,input,now)?;
        tx.commit()?;
        Ok(result)
    }

    pub(super) fn managed_channel_material(
        db: &rusqlite::Transaction<'_>, principal: &str, workspace: &str, question: i64,
        expected_version: i64, expected_digest: &str, request_key: &str, material: &str, now: i64,
    ) -> Result<Value, Error> {
        let q=Saved::get(db,question)?;
        if q.scope(db)?.workspace_id!=workspace { return Err(Error::NotFound); }
        Self::record_master_followup(db,principal,q.task,question,Followup{
            expected_version,expected_digest:expected_digest.into(),request_key:request_key.into(),
            content:FollowupContent::Material {body:material.into()},
        },now)
    }

    fn record_master_followup(
        db: &rusqlite::Transaction<'_>, principal: &str, task: i64, id: i64, input: Followup, now: i64,
    ) -> Result<Value, Error> {
        let q = Saved::get(db, id)?;
        if q.task != task {
            return Err(Error::NotFound);
        }
        let scope = q.scope(db)?;
        require_workspace_permission(
            db,
            principal,
            "task.clarify",
            &scope.workspace_id,
            scope.delivery_project_id.as_deref(),
            "task",
            &task.to_string(),
        )?;
        if q.version != input.expected_version
            || q.digest != input.expected_digest
            || (q.expires != 0 && q.expires <= now)
        {
            return Err(STALE);
        }
        if !valid_text(&input.request_key, 128) {
            return Err(Error::BadRequest("invalid followup key"));
        }
        let (kind, body, due) = match &input.content {
            FollowupContent::Material { body }
                if q.content.kind == QuestionKind::Material && valid_text(body, 4096) =>
            {
                ("material", body.as_str(), None)
            }
            FollowupContent::Commitment { note, due_at }
                if valid_text(note, 2048) && *due_at > now && *due_at <= now + 30 * 86400 =>
            {
                ("commitment", note.as_str(), Some(*due_at))
            }
            _ => {
                return Err(Error::BadRequest(
                    "material or commitment does not match the current question",
                ));
            }
        };
        let fingerprint = digest(&serde_json::to_vec(&input.content)?);
        let previous: Option<(i64, String)> = db
            .query_row(
                "SELECT id,fingerprint FROM master_question_followups
            WHERE question_id=?1 AND actor=?2 AND request_key=?3",
                params![id, principal, input.request_key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((key, old)) = previous {
            if old != fingerprint {
                return Err(STALE);
            }
            return Ok(
                json!({"followup_id":key,"kind":kind,"state":if kind=="material"{"material_supplied"}else{"recorded"}}),
            );
        }
        let decided: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM master_question_decisions WHERE question_id=?1)",
            [id],
            |r| r.get(0),
        )?;
        if decided {
            return Err(STALE);
        }
        db.execute("INSERT INTO master_question_followups(question_id,kind,actor,request_key,fingerprint,content,due_at,recorded_at)
            VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",params![id,kind,principal,input.request_key,fingerprint,body,due,now])?;
        let key = db.last_insert_rowid();
        if kind == "material" {
            db.execute(
                "INSERT INTO master_question_decisions VALUES(?1,?2,?3,'material_supplied',?4,?5)",
                params![id, principal, fingerprint, body, now],
            )?;
            db.execute("INSERT INTO master_question_resume(question_id,work_id,created_at) VALUES(?1,?2,?3)",params![id,q.work,now])?;
        }
        event(db, task, None, "master_question_followup", now)?;
        HumanActor::workspace(principal, "collaborator", scope.scope_version).record(
            db,
            task,
            "master_question_followup",
            now,
        )?;
        Ok(
            json!({"followup_id":key,"kind":kind,"state":if kind=="material"{"material_supplied"}else{"recorded"}}),
        )
    }

    pub(crate) fn resume_master_questions(
        &self,
        runner: &RunnerPrincipal,
        work: i64,
        input: Resume,
        lane: PlanningLane,
        now: i64,
    ) -> Result<Value, Error> {
        if self.master_fixture_app.is_none() {
            return Err(Error::NotFound);
        }
        let binding = runner.binding().ok_or(DENIED)?;
        self.require_runner_valid(binding, now)?;
        accepted_manifest(
            &self.db,
            binding,
            work,
            input.generation,
            &input.manifest_digest,
            lane,
            now,
        )?;
        let mut query=self.db.prepare("SELECT q.id,q.version,d.decision,d.basis FROM master_question_resume r
            JOIN master_questions q ON q.id=r.question_id JOIN master_question_decisions d ON d.question_id=q.id
            WHERE q.work_id=?1 AND r.ack_at IS NULL
              AND q.version=(SELECT max(v.version) FROM master_questions v WHERE v.work_id=q.work_id AND v.question_key=q.question_key)
            ORDER BY q.id LIMIT 100")?;
        let items = query
            .query_map([work], |r| {
                let choice:String=r.get(2)?;
                let mut item=json!({"resume_id":r.get::<_,i64>(0)?,"version":r.get::<_,i64>(1)?,"choice":choice});
                if choice=="material_supplied" {item["material"]=json!(r.get::<_,String>(3)?);}
                Ok(item)
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(json!({"items":items}))
    }

    pub(crate) fn acknowledge_master_resume(
        &mut self,
        runner: &RunnerPrincipal,
        work: i64,
        id: i64,
        input: Resume,
        lane: PlanningLane,
        now: i64,
    ) -> Result<(), Error> {
        if self.master_fixture_app.is_none() {
            return Err(Error::NotFound);
        }
        let binding = runner.binding().ok_or(DENIED)?;
        self.require_runner_valid(binding, now)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        accepted_manifest(
            &tx,
            binding,
            work,
            input.generation,
            &input.manifest_digest,
            lane,
            now,
        )?;
        let q = Saved::get(&tx, id)?;
        if q.work != work {
            return Err(Error::NotFound);
        }
        q.scope(&tx)?;
        let changed = tx.execute(
            "UPDATE master_question_resume SET ack_at=COALESCE(ack_at,?2),
            ack_generation=COALESCE(ack_generation,?3) WHERE question_id=?1
              AND (ack_generation IS NULL OR ack_generation=?3)",
            params![id, now, input.generation],
        )?;
        if changed != 1 {
            return Err(STALE);
        }
        tx.commit()?;
        Ok(())
    }
}
