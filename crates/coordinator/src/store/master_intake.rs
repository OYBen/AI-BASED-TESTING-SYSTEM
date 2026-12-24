use super::workspace_auth::{DingTalkCaller, DingTalkIdentity};
use super::workspace_scope::{INTAKE_SOURCE_PREFIX, WorkspaceIntake};
use super::{Error, Store, digest, valid_text};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;

pub(crate) enum Ingress {
    Legacy,
    AlreadyRecorded,
    Master {
        key: String,
        state: String,
        created: bool,
    },
}

#[derive(Serialize)]
pub(crate) struct Turn {
    schema_version: u32,
    pub(crate) intake_key: String,
    pub(crate) turn_generation: i64,
    principal_id: String,
    workspace_id: String,
    project_id: Option<String>,
    objective: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    runtime_clarification_controlled: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    managed_intake: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    managed_case_accept_available: bool,
    #[serde(skip_serializing_if="Option::is_none")]
    case_context: Option<Value>,
    #[serde(skip_serializing_if="Option::is_none")]
    assessment_profile: Option<String>,
    #[serde(skip_serializing_if="Option::is_none")]
    role_skill:Option<Value>,
    #[serde(default,skip_serializing_if="Option::is_none")]
    dialog:Option<Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TurnOutput {
    schema_version: u32,
    intake_key: String,
    turn_generation: i64,
    items: Vec<Proposal>,
    decision:Option<Value>,
    model_receipt:Option<ModelReceipt>,
}

#[derive(Deserialize)]
struct ModelReceipt {
    thread_id:Option<String>,turn_id:Option<String>,
    evidence_read:Option<Value>,
    skill_use:Option<Value>,
    model_id:Option<String>,server_version:Option<String>,chatgpt_account_verified:bool,
    turn_started_observed:bool,turn_status:Option<String>,process_exit_confirmed:bool,
    blocked_tool_event:bool,mcp_servers_disabled:bool,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Proposal {
    item_ref: String,
    action: Action,
    #[serde(default,skip_serializing_if="Option::is_none")]
    case_followup: Option<super::master_cases::followup::Proposal>,
    workspace_id: String,
    project_id: Option<String>,
    objective: String,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    AcceptCase,
    CaseFollowup,
    CreateTask,
    AskClarification,
    AskAuthorizedClarification,
    NoAction,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TrialScope {
    app_id:String,corp_id:String,conversation_id:String,sender_staff_id:String,
    principal_id:String,workspace_id:String,project_id:Option<String>,expires_at:Option<i64>,
    #[serde(default)]
    until_revoked:bool,
    objective_sha256:String,
}

impl TrialScope {
    pub(super) fn key(&self) -> Result<String,Error> {
        Ok(digest(&serde_json::to_vec(&(&self.app_id,&self.corp_id,&self.conversation_id,&self.sender_staff_id,
            &self.principal_id,&self.workspace_id,&self.project_id,self.expires_at,&self.objective_sha256))?))
    }

    fn allows(&self,caller:&DingTalkCaller,identity:&DingTalkIdentity,now:i64)->bool{
        self.expires_at.is_none_or(|end|end>now) && self.app_id==identity.app_id && self.corp_id==caller.corp_id
            && self.conversation_id==caller.conversation_id && self.sender_staff_id==caller.sender_staff_id
            && self.principal_id==identity.principal_id && self.workspace_id==identity.workspace_id
            && self.project_id==identity.project_id
    }
}

impl Store {
    pub(crate) fn pilot_refund_target_available(&self, now: i64) -> Result<bool, Error> {
        if super::master_case_resume::execution_allowed(&self.db, None, now)? {
            self.verify_conversation_recovery_fence()?;
            return Ok(true);
        }
        let Some(scope) = self.master_trial.as_ref() else { return Ok(false) };
        if scope.expires_at.is_some_and(|end|end<=now) || scope.workspace_id != "system-test-ws"
            || scope.project_id.as_deref() != Some("cr-client-pilot-0cc193ac")
        {
            return Ok(false);
        }
        self.verify_conversation_recovery_fence()?;
        self.db.query_row(
            r#"SELECT EXISTS(
                SELECT 1 FROM master_dingtalk_route_windows w
                JOIN workspace_dingtalk_conversations c ON c.app_id=w.app_id AND c.corp_id=w.corp_id
                    AND c.conversation_id=w.conversation_id
                JOIN workspace_dingtalk_bridges b ON b.token_sha256=w.token_sha256
                JOIN conversation_segments s ON s.id=w.segment_id
                WHERE w.app_id=?1 AND w.corp_id=?2 AND w.conversation_id=?3 AND w.sender_staff_id=?4
                    AND w.principal_id=?5 AND c.workspace_id=?6 AND c.project_id IS ?7
                    AND s.workspace_id=?6 AND s.project_id IS ?7
                    AND w.closed_at IS NULL AND w.expires_at>?8 AND b.active=1 AND b.expires_at>?8
                    AND c.active=1 AND s.deactivated_at IS NULL AND s.body_allowed=1
                    AND s.retention_seconds=15552000)"#,
            params![scope.app_id,scope.corp_id,scope.conversation_id,scope.sender_staff_id,
                scope.principal_id,scope.workspace_id,scope.project_id,now],
            |row| row.get(0),
        ).map_err(Into::into)
    }

    pub(crate) fn master_intake_ready(&self,caller:&DingTalkCaller,identity:&DingTalkIdentity,now:i64)->bool {
        self.master_fixture_app.as_deref()==Some(identity.app_id.as_str())
            && self.master_trial.as_ref().is_none_or(|scope|scope.allows(caller,identity,now))
    }

    pub(crate) fn enable_master_trial(&mut self,scope:TrialScope,now:i64)->Result<(),Error>{
        if scope.until_revoked != scope.expires_at.is_none() || scope.expires_at.is_some_and(|end|end<=now) || !super::valid_digest(&scope.objective_sha256) ||
           ![&scope.app_id,&scope.corp_id,&scope.conversation_id,&scope.sender_staff_id,
             &scope.principal_id,&scope.workspace_id].into_iter().all(|value|valid_text(value,256))
           || scope.project_id.as_ref().is_some_and(|project|!valid_text(project,128))
           || !super::workspace_auth::scope_exists(&self.db,&scope.workspace_id,scope.project_id.as_deref())?
        {
            return Err(Error::BadRequest("Master trial requires verified exact scope"));
        }
        self.resume_master_supervision()?;
        self.master_fixture_app=Some(scope.app_id.clone());
        self.master_trial=Some(scope);
        Ok(())
    }

    pub(crate) fn enable_master_fixture(&mut self, app: String) -> Result<(), Error> {
        if !app.starts_with("fixture-") || !valid_text(&app, 128) || !self.conversation_body_enabled
        {
            return Err(Error::BadRequest(
                "Master WP1 requires a synthetic app and loopback fixture mode",
            ));
        }
        self.resume_master_supervision()?;
        self.master_fixture_app = Some(app);
        Ok(())
    }

    fn resume_master_supervision(&mut self)->Result<(),Error>{
        // A service restart cannot prove what happened to a previously running process.
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "UPDATE master_turns SET state='reconcile',reason='supervisor_restarted'
                    WHERE state IN ('running','reaping')",
            [],
        )?;
        tx.execute(
            "UPDATE master_intakes SET state='reconcile' WHERE state='running'",
            [],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn resume_managed_master_supervision(&mut self) -> Result<(), Error> {
        let tx = self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "UPDATE master_turns SET state='reconcile',reason='supervisor_restarted'
             WHERE state IN ('running','reaping') AND EXISTS (
               SELECT 1 FROM trusted_channel_intake_authority a WHERE a.intake_key=master_turns.intake_key
             )", [],
        )?;
        tx.execute(
            "UPDATE master_intakes SET state='reconcile' WHERE state='running' AND EXISTS (
               SELECT 1 FROM trusted_channel_intake_authority a WHERE a.intake_key=master_intakes.intake_key
             )", [],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn master_ingress(
        &mut self,
        caller: &DingTalkCaller,
        identity: &DingTalkIdentity,
        message: &str,
        objective: &str,
        capture: Option<(&str, Option<i64>)>,
        require_master: bool,
        now: i64,
    ) -> Result<Ingress, Error> {
        let master_enabled = self.master_intake_ready(caller,identity,now);
        if identity.managed_segment.is_some() { self.verify_conversation_recovery_fence()?; }
        let key = legacy_intake_key(&identity.app_id, &caller.corp_id, &caller.conversation_id, message)?;
        let fingerprint = digest(&serde_json::to_vec(&(
            &identity.principal_id,
            objective,
            capture,
        ))?);
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let prior: Option<(String,String,String,String,Option<String>,bool,Option<i64>)> = tx.query_row(
            "SELECT mode,state,fingerprint,workspace_id,project_id,conflicted,original_segment_id FROM master_intakes WHERE intake_key=?1", [&key],
            |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?))
        ).optional()?;
        if let Some((mode, state, previous, space, project, conflicted, original_segment)) = prior {
            if space != identity.workspace_id || project != identity.project_id ||
                (identity.managed_segment.is_some() && identity.managed_segment != original_segment) {
                return Ok(Ingress::AlreadyRecorded);
            }
            if conflicted || previous != fingerprint {
                tx.execute(
                    "UPDATE master_intakes SET conflicted=1,updated_at=?2 WHERE intake_key=?1",
                    params![key, now],
                )?;
                tx.commit()?;
                return Err(Error::Conflict(
                    "channel message differs from the accepted receipt",
                ));
            }
            return if mode == "legacy" {
                Ok(if require_master {Ingress::AlreadyRecorded} else {Ingress::Legacy})
            } else {
                Ok(Ingress::Master {
                    key,
                    state,
                    created: false,
                })
            };
        }
        if master_enabled && self.master_trial.as_ref().is_some_and(|trial|
            !objective.starts_with("synthetic-master ")||digest(objective.as_bytes())!=trial.objective_sha256) {
            return Err(Error::BadRequest("Master trial requires the approved synthetic request"));
        }
        if master_enabled && !valid_text(objective, 8192) {
            return Err(Error::BadRequest("invalid Master source objective"));
        }
        let external = digest(&serde_json::to_vec(&[
            &caller.conversation_id,
            &message.to_string(),
        ])?);
        let old_source = format!(
            "{INTAKE_SOURCE_PREFIX}{}",
            digest(&serde_json::to_vec(&(
                &identity.workspace_id,
                &identity.source_instance
            ))?)
        );
        let known_legacy = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM tasks WHERE source=?1 AND external_id=?2)",
            params![old_source, external],
            |r| r.get::<_, bool>(0),
        )?;
        if require_master && known_legacy { return Ok(Ingress::AlreadyRecorded); }
        if require_master && !master_enabled {
            return Err(Error::Conflict("Master intake is not enabled for this source"));
        }
        if !identity.app_id.starts_with("fixture-") && !master_enabled {return Ok(Ingress::Legacy);}
        let ambiguous_legacy = master_enabled && !known_legacy && tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM tasks WHERE source LIKE 'workspace-intake:%' AND external_id=?1)",
            [&external], |r| r.get::<_,bool>(0)
        )?;
        let master = master_enabled && !known_legacy;
        let trial_scope_key=if master {self.master_trial.as_ref().map(TrialScope::key).transpose()?}else{None};
        if let Some(trial)=trial_scope_key.as_deref() {
            let entered:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM master_intakes WHERE trial_scope_key=?1)",[trial],|row|row.get(0))?;
            if entered {return Err(Error::Conflict("Master trial already accepted its one original request"));}
        }
        let state = if ambiguous_legacy {
            "reconcile"
        } else if master {
            "received"
        } else {
            "completed"
        };
        tx.execute("INSERT INTO master_intakes(
            intake_key,app_id,corp_id,conversation_id,source_message,sender_staff_id,principal_id,workspace_id,
            project_id,source_instance,fingerprint,objective,mode,state,received_at,updated_at,trial_scope_key)
            VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?15,?16)",
            params![key,identity.app_id,caller.corp_id,caller.conversation_id,message,caller.sender_staff_id,
                identity.principal_id,identity.workspace_id,identity.project_id,identity.source_instance,
                fingerprint,master.then_some(objective),if master {"master"}else{"legacy"},state,now,trial_scope_key])?;
        if master {
            tx.execute("UPDATE master_intakes SET original_segment_id=(
                SELECT s.id FROM conversation_segments s JOIN conversation_audience a ON a.segment_id=s.id
                WHERE s.app_id=?2 AND s.corp_id=?3 AND s.source_conversation=?4 AND s.workspace_id=?5
                  AND s.project_id IS ?6 AND s.kind='direct' AND s.deactivated_at IS NULL AND s.body_allowed=1
                  AND a.principal_id=?7 AND a.revoked_at IS NULL AND a.eligible_from<=?8)
                WHERE intake_key=?1",params![key,identity.app_id,caller.corp_id,caller.conversation_id,
                    identity.workspace_id,identity.project_id,identity.principal_id,now])?;
        }
        if master && identity.managed_segment.is_some() {
            let (body,time)=capture.ok_or(Error::BadRequest("managed Master intake requires original channel capture"))?;
            super::master_conversation_records::inbound(&tx,identity,&key,0,message,body,time,&fingerprint,now)?;
        }
        super::conversation_recovery_fence::Fence::commit(self.conversation_fence.as_ref(),tx,false)?;
        Ok(if master {
            Ingress::Master {
                key,
                state: state.into(),
                created: true,
            }
        } else {
            Ingress::Legacy
        })
    }

    #[cfg(test)]
    pub(crate) fn claim_master_turn(
        &mut self,
        now: i64,
        timeout: i64,
    ) -> Result<Option<Turn>, Error> {
        self.claim_master_turn_for_mode(now, timeout, false)
    }

    pub(crate) fn claim_master_turn_for_mode(
        &mut self, now: i64, timeout: i64, managed: bool,
    ) -> Result<Option<Turn>, Error> {
        if managed {
            self.verify_conversation_recovery_fence()?;
        }
        let app = if managed { None } else { self.master_fixture_app.as_deref() };
        if self.master_trial.as_ref().is_some_and(|trial|trial.expires_at.is_some_and(|end|end<=now)){return Ok(None);}
        let trial_scope_key = self.master_trial.as_ref().map(TrialScope::key).transpose()?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        // Recheck the durable channel binding before releasing any input to the process.
        tx.execute("UPDATE master_intakes SET state='failed',updated_at=?2
            WHERE mode='master' AND state='received' AND app_id=?1 AND trial_scope_key IS ?3 AND source_instance NOT LIKE 'managed-dingtalk:%' AND NOT EXISTS(
                SELECT 1 FROM workspace_dingtalk_conversations c
                JOIN workspace_identities i ON i.channel='dingtalk' AND i.issuer=c.app_id AND i.tenant=c.corp_id
                JOIN workspace_principals p ON p.id=i.principal_id
                WHERE c.app_id=master_intakes.app_id AND c.corp_id=master_intakes.corp_id
                  AND c.conversation_id=master_intakes.conversation_id AND c.active=1
                  AND c.workspace_id=master_intakes.workspace_id AND c.project_id IS master_intakes.project_id
                  AND i.subject=master_intakes.sender_staff_id AND i.active=1 AND p.id=master_intakes.principal_id
                  AND p.active=1 AND p.kind='person'
                  AND NOT EXISTS(SELECT 1 FROM workbench_accounts w WHERE w.principal_id=p.id AND w.active=0)
                  AND EXISTS(SELECT 1 FROM workspace_dingtalk_bridges b WHERE b.app_id=c.app_id
                    AND b.corp_id=c.corp_id AND b.active=1 AND b.expires_at>?2))",params![app,now,&trial_scope_key])?;
        let mut turn = tx.query_row("SELECT i.intake_key,i.generation+1,i.principal_id,i.workspace_id,i.project_id,
            CASE WHEN i.generation=0 THEN i.objective ELSE i.objective || char(10) || '已校验补充（目标构建）：' || (
                SELECT group_concat(answer,', ') FROM master_intake_replies r WHERE r.intake_key=i.intake_key
            ) END
            FROM master_intakes i WHERE i.mode='master' AND i.state='received' AND i.conflicted=0 AND i.app_id=?1
            AND i.trial_scope_key IS ?2 AND i.source_instance NOT LIKE 'managed-dingtalk:%'
            AND (i.generation=0 OR EXISTS(SELECT 1 FROM conversation_segments s
                JOIN conversation_audience a ON a.segment_id=s.id AND a.principal_id=i.principal_id
                WHERE s.id=i.original_segment_id AND s.deactivated_at IS NULL AND s.body_allowed=1
                    AND a.eligible_from<=i.received_at AND a.revoked_at IS NULL))
            ORDER BY i.received_at,i.intake_key LIMIT 1", params![app,&trial_scope_key], |r| Ok(Turn {

                schema_version: 1,intake_key:r.get(0)?,turn_generation:r.get(1)?,principal_id:r.get(2)?,
                workspace_id:r.get(3)?,project_id:r.get(4)?,objective:r.get(5)?,runtime_clarification_controlled:false,managed_intake:false,managed_case_accept_available:false,case_context:None,dialog:None,role_skill:None,assessment_profile:None,
            })).optional()?;
        if turn.is_none() && self.master_trial.is_none() {
            let candidate: Option<(String,i64,String,String,String,String,bool,Option<String>)> = tx.query_row(
                "SELECT i.intake_key,i.generation+1,i.principal_id,i.workspace_id,v.body,d.intent,s.kind='direct',i.objective
                 FROM master_intakes i JOIN trusted_channel_intake_authority t ON t.intake_key=i.intake_key
                 JOIN trusted_channel_request_decisions d ON d.receipt_id=t.receipt_id
                 JOIN conversation_segments s ON s.id=i.original_segment_id
                 JOIN master_conversation_inbound inbound ON inbound.intake_key=i.intake_key AND inbound.item_ordinal=0
                 JOIN conversation_message_versions v ON v.message_id=inbound.message_id AND v.revision=1
                 WHERE i.mode='master' AND i.state='received' AND i.conflicted=0 AND v.body IS NOT NULL
                 ORDER BY i.received_at,i.intake_key LIMIT 1",
                [],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?,r.get(7)?)),
            ).optional()?;
            if let Some((key,generation,principal,workspace,body,intent,direct,stored_objective))=candidate {
                if super::trusted_channel_identities::intake_authorized(&tx,&key,now)? {
                    let objective=stored_objective.as_deref()
                        .or_else(|| super::master_bot_commands::split_command(&body).1)
                        .unwrap_or("");
                    let query = (intent == "query").then(|| super::master_cases::case_status_argument(objective)).flatten();
                    let case_context=if let Some(case)=query {
                        super::master_cases::query_context_from_intake(&tx,case,&principal,&workspace,&key)?
                    } else {None};
                    if query.is_some() && case_context.is_none() {
                        tx.execute("UPDATE master_intakes SET state='failed',updated_at=?2 WHERE intake_key=?1",
                            params![key,now])?;
                    } else if !objective.is_empty() {
                        turn=Some(Turn{schema_version:1,intake_key:key,turn_generation:generation,principal_id:principal,
                            workspace_id:workspace,project_id:None,objective:objective.to_owned(),runtime_clarification_controlled:false,managed_intake:managed,managed_case_accept_available:managed && direct && intent=="test",dialog:None,role_skill:None,assessment_profile:None,case_context});
                    }
                } else {
                    tx.execute("UPDATE master_intakes SET state='failed',updated_at=?2
                        WHERE intake_key=?1 AND state='received'",params![key,now])?;
                }
            }
        }
        if let Some(ref mut turn) = turn {
            if !managed && turn.case_context.is_none() && self.master_trial.is_none() {
                turn.runtime_clarification_controlled=super::runtime_authorization::capture_master(&tx,
                    &turn.intake_key,turn.turn_generation,&turn.workspace_id,turn.project_id.as_deref(),now)?;
            }
            if managed {
                super::agent_config::activate(&tx,now)?;
                if turn.managed_case_accept_available {
                    turn.dialog=Some(super::master_case_project_questions::semantic::context(&tx,&turn.intake_key,now)?);
                    if let Some(input)=super::master_case_project_questions::semantic::material_input(&tx,&turn.intake_key,now)? {
                        turn.objective=input;
                    }
                }
                if (!turn.dialog.as_ref().is_some_and(|v|v["attachment_candidate"]==true)
                    || super::master_case_project_questions::semantic::read_target(&tx,&turn.intake_key,now)?.is_some()) && super::native_read::matches(&turn.principal_id,&turn.workspace_id,&turn.objective,turn.managed_case_accept_available,now){
                turn.role_skill=super::role_skills::issue(&tx,&turn.workspace_id,None,"master",&format!("{}:{}",turn.intake_key,turn.turn_generation),now);
                }
                turn.assessment_profile=super::agent_config::active(&tx)?["prompt"].as_str().map(str::to_owned);
            }
            let input_digest = digest(&serde_json::to_vec(turn)?);
            tx.execute("UPDATE master_intakes SET state='running',generation=?2,updated_at=?3 WHERE intake_key=?1",
                params![turn.intake_key,turn.turn_generation,now])?;
            tx.execute(
                "INSERT INTO master_turns(intake_key,generation,input_digest,deadline,state)
                VALUES(?1,?2,?3,?4,'running')",
                params![
                    turn.intake_key,
                    turn.turn_generation,
                    input_digest,
                    now + timeout
                ],
            )?;
        }
        tx.commit()?;
        Ok(turn)
    }

    pub(crate) fn fence_master_turn(&mut self, turn: &Turn) -> Result<(), Error> {
        self.db.execute("UPDATE master_turns SET state='reaping' WHERE intake_key=?1 AND generation=?2 AND state='running'",
            params![turn.intake_key,turn.turn_generation])?;
        Ok(())
    }

    pub(crate) fn retry_reclaimed_case_turn(&mut self, turn:&Turn, now:i64, reason:&str) -> Result<bool,Error> {
        if turn.turn_generation!=1 || turn.runtime_clarification_controlled {return Ok(false);}
        let tx=self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if !super::trusted_channel_identities::intake_authorized(&tx,&turn.intake_key,now)? {
            return Ok(false);
        }
        if turn.case_context.is_none() {
            let eligible:bool=tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM trusted_channel_intake_authority a
                 JOIN trusted_channel_request_decisions d ON d.receipt_id=a.receipt_id
                 JOIN master_intakes i USING(intake_key)
                 WHERE a.intake_key=?1 AND d.intent='test' AND d.result='accepted'
                   AND i.mode='master' AND i.source_instance LIKE 'managed-dingtalk:%'
                   AND i.project_id IS NULL)",
                [&turn.intake_key],|r|r.get(0),
            )?;
            if !eligible {return Ok(false);}
        }
        let changed=tx.execute(
            "UPDATE master_turns SET state='failed',reason='confirmed_exit_retry:'||?4
             WHERE intake_key=?1 AND generation=?2 AND input_digest=?3 AND state IN ('running','reaping')
               AND EXISTS(SELECT 1 FROM master_intakes i WHERE i.intake_key=?1 AND i.state='running'
                  AND i.generation=?2 AND i.conflicted=0)
               AND NOT EXISTS(SELECT 1 FROM master_items m WHERE m.intake_key=?1)
               AND NOT EXISTS(SELECT 1 FROM master_cases c WHERE c.intake_key=?1)
               AND NOT EXISTS(SELECT 1 FROM master_case_channel_updates u WHERE u.intake_key=?1)
               AND NOT EXISTS(SELECT 1 FROM master_case_material_updates m WHERE m.operation_id=?1)
               AND NOT EXISTS(SELECT 1 FROM master_model_receipts m WHERE m.intake_key=?1)",
            params![turn.intake_key,turn.turn_generation,digest(&serde_json::to_vec(turn)?),reason],
        )?;
        if changed!=1 {return Ok(false);}
        tx.execute("UPDATE master_intakes SET state='received',updated_at=?2 WHERE intake_key=?1",
            params![turn.intake_key,now])?;
        tx.commit()?;
        Ok(true)
    }

    pub(crate) fn fail_master_turn(
        &mut self,
        turn: &Turn,
        reason: &str,
        reclaimed: bool,
        truncated: bool,
        now: i64,
    ) -> Result<(), Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let state = if reclaimed { "failed" } else { "reconcile" };
        if tx.execute(
            "UPDATE master_turns SET state=?3,reason=?4,diagnostics_truncated=?5
                       WHERE intake_key=?1 AND generation=?2 AND state IN ('running','reaping')",
            params![
                turn.intake_key,
                turn.turn_generation,
                state,
                reason,
                truncated
            ],
        )? == 1
        {
            tx.execute(
                "UPDATE master_intakes SET state=?3,updated_at=?4
                WHERE intake_key=?1 AND generation=?2 AND state='running'",
                params![turn.intake_key, turn.turn_generation, state, now],
            )?;
            if turn.dialog.is_some() && super::trusted_channel_identities::intake_authorized(&tx,&turn.intake_key,now)? {
                super::master_case_project_questions::semantic::feedback(&tx,&turn.intake_key,"本次未能完成评估，未确认办理结果。请先查询原办件，避免重复提交。",false)?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn accept_master_result(
        &mut self,
        turn: &Turn,
        output: &[u8],
        now: i64,
    ) -> Result<bool, Error> {
        let Ok(result) = serde_json::from_slice::<TurnOutput>(output) else {
            return Ok(false);
        };
        let unique = result
            .items
            .iter()
            .map(|item| &item.item_ref)
            .collect::<HashSet<_>>();
        if result.schema_version != 1
            || result.intake_key != turn.intake_key
            || result.turn_generation != turn.turn_generation
            || result.items.is_empty()
            || result.items.len() > 16
            || unique.len() != result.items.len()
            || result
                .items
                .iter()
                .any(|item| !valid_text(&item.item_ref, 128) || !valid_text(&item.objective, 8192)
                    || (matches!(item.action,Action::AskAuthorizedClarification) && !turn.runtime_clarification_controlled)
                    || (matches!(item.action,Action::AskClarification) && turn.runtime_clarification_controlled))
        {
            return Ok(false);
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let eligible = tx.query_row("SELECT EXISTS(SELECT 1 FROM master_turns t
           JOIN master_intakes i USING(intake_key) WHERE i.intake_key=?1 AND i.mode='master' AND i.state='running'
           AND i.conflicted=0 AND i.generation=?2 AND t.generation=?2 AND t.state='running' AND t.deadline>?3 AND t.input_digest=?4)",
           params![turn.intake_key,turn.turn_generation,now,digest(&serde_json::to_vec(turn)?)], |r|r.get::<_,bool>(0))?;
        if !eligible {
            return Ok(false);
        }
        let managed:bool=tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM trusted_channel_intake_authority WHERE intake_key=?1)",
            [&turn.intake_key],|row|row.get(0),
        )?;
        if managed && !super::trusted_channel_identities::intake_authorized(&tx,&turn.intake_key,now)? {
            return Ok(false);
        }
        let accepts_case=result.items.iter().any(|item|matches!(item.action,Action::AcceptCase | Action::CaseFollowup));
        if result.items.iter().any(|item| matches!(item.action,Action::CaseFollowup)!=item.case_followup.is_some()) {
            return Ok(false);
        }
        let recovered_case_turn=if managed && turn.turn_generation==2 {
            tx.query_row("SELECT EXISTS(SELECT 1 FROM master_turns WHERE intake_key=?1 AND generation=1
                AND state='failed' AND (reason='confirmed_exit_retry' OR reason GLOB 'confirmed_exit_retry:*'))",
                [&turn.intake_key],|r|r.get::<_,bool>(0))?
        } else {false};
        if recovered_case_turn && turn.case_context.is_none() {
            let [item] = result.items.as_slice() else {
                return Ok(false);
            };
            let same_request = turn.managed_case_accept_available
                && item.item_ref == "master-primary"
                && item.case_followup.is_none()
                && (matches!(item.action, Action::NoAction)
                    || matches!(item.action, Action::AcceptCase) && item.objective == turn.objective);
            let material_update = matches!(
                &item.case_followup, Some(super::master_cases::followup::Proposal::Material { .. })
            );
            if !same_request && !material_update {
                return Ok(false);
            }
        }
        if accepts_case && (!managed || (turn.turn_generation!=1 && !recovered_case_turn)
            || result.items.iter().any(|item| !matches!(item.action,Action::AcceptCase | Action::CaseFollowup)
                || item.workspace_id!=turn.workspace_id || item.project_id.is_some()))
        {
            return Ok(false);
        }
        if turn.managed_intake && (!managed || result.model_receipt.is_none()
            || result.items.iter().any(|item| !matches!(item.action,Action::NoAction | Action::AcceptCase | Action::CaseFollowup)
                || item.workspace_id!=turn.workspace_id || item.project_id!=turn.project_id))
        {
            return Ok(false);
        }
        if turn.case_context.is_some() && (!managed || result.items.iter().any(|item|
            !matches!(item.action,Action::NoAction) || item.workspace_id!=turn.workspace_id || item.project_id.is_some()))
        {
            return Ok(false);
        }
        let mut evidence=None;
        if let Some(receipt)=result.model_receipt {
            evidence=receipt.evidence_read;
            let (Some(model),Some(version))=(receipt.model_id,receipt.server_version) else{return Ok(false);};
            if !valid_text(&model,128)||!matches!(version.as_str(),"0.146.0"|"0.179.0-alpha.5.1")||!receipt.chatgpt_account_verified
                ||!receipt.turn_started_observed||receipt.turn_status.as_deref()!=Some("completed")
                ||!receipt.process_exit_confirmed||receipt.blocked_tool_event||!receipt.mcp_servers_disabled {
                return Ok(false);
            }
            if let (Some(thread),Some(id))=(receipt.thread_id.as_deref(),receipt.turn_id.as_deref())
                && valid_text(thread,128) && valid_text(id,128) {
                tx.execute("INSERT INTO master_dialog_runs VALUES(?,?,?,?)",params![turn.intake_key,turn.turn_generation,thread,id])?;
            }
            if let Some(skill)=turn.role_skill.as_ref(){
                super::role_skills::trace(&tx,&turn.intake_key,"master",turn.turn_generation,None,skill,&receipt.skill_use.unwrap_or(Value::Null),now);
            }
            tx.execute("INSERT INTO master_model_receipts VALUES(?1,?2,?3,?4,1,1,?5)",
                params![turn.intake_key,turn.turn_generation,model,version,now])?;
        }
        if let Some(dialog)=turn.dialog.as_ref() {
            let decision=result.decision.as_ref();
            let needs_basis=dialog["cases"].as_array().is_some_and(|v|!v.is_empty());
            let basis=decision.is_some_and(|d|{
                let quote=|k:&str| d[k].as_str().unwrap_or("").trim();
                let (target,request)=(quote("target_quote"),quote("request_quote"));
                !target.is_empty() && !request.is_empty() && target!=request && turn.objective.contains(target) && turn.objective.contains(request)
                    && !matches!(target.to_ascii_lowercase().as_str(),"url"|"链接"|"页面"|"版本")
            });
            let reject_new=accepts_case && ((needs_basis && !basis) || dialog["explicit"]!=Value::Null || dialog["command"]=="material" || dialog["attachment_candidate"]==true
                || dialog["projects"].as_array().is_some_and(|all|all.iter().any(|p|p["id"]==turn.objective.trim() || p["name"]==turn.objective.trim())));
            if (decision.is_some() && !accepts_case) || reject_new {
                let decision=decision.cloned().unwrap_or_else(||json!({"action":"clarify"}));
                super::master_case_project_questions::semantic::finish(&tx,&turn.intake_key,turn.turn_generation,now,dialog,&decision,turn.role_skill.as_ref(),evidence.as_ref())?;
                tx.commit()?;
                return Ok(true);
            }
        }
        if accepts_case {
            for item in result.items {
                if let Some(update)=item.case_followup {
                    super::master_cases::followup::record(&tx,&turn.intake_key,&item.item_ref,
                        &turn.principal_id,&turn.workspace_id,&item.objective,&turn.objective,update,now)?;
                } else {
                    // The real managed driver may propose a single case. Its title comes from the
                    // received objective, while project and execution decisions stay outside this turn.
                    if turn.managed_intake && (!turn.managed_case_accept_available || item.item_ref!="master-primary" || item.objective!=turn.objective) {
                        return Ok(false);
                    }
                    let id=super::master_cases::accept_case(&tx,&turn.intake_key,&item.item_ref,&item.objective,now)?;
                    if turn.managed_intake && turn.dialog.is_some() {
                        super::master_case_project_questions::semantic::initial_project(&tx,&turn.intake_key,id,&item.objective,now)?;
                    }
                }
            }
            tx.execute("UPDATE conversation_messages SET business_state='accepted'
                WHERE id IN (SELECT message_id FROM master_conversation_inbound WHERE intake_key=?1)
                    AND EXISTS(SELECT 1 FROM master_cases WHERE intake_key=?1)",[&turn.intake_key])?;
            tx.execute(
                "UPDATE master_turns SET state='accepted',reason='cases_accepted'
                 WHERE intake_key=?1 AND generation=?2",params![turn.intake_key,turn.turn_generation],
            )?;
            if turn.role_skill.is_some() && std::env::var_os("SPECUS_NATIVE_POLICY").is_some() && evidence.is_none(){
                if !turn.role_skill.as_ref().is_some_and(|s|s["state"]=="unavailable"){return Err(Error::NotFound)}
                tx.execute("UPDATE master_turns SET reason='cases_accepted_skill_unavailable' WHERE intake_key=? AND generation=?",params![turn.intake_key,turn.turn_generation])?;
            }
            if let Some(read)=evidence.as_ref() {
                let case:i64=tx.query_row("SELECT id FROM master_cases WHERE intake_key=? AND item_ref='master-primary'",[&turn.intake_key],|r|r.get(0))?;
                super::native_read::save(&tx,case,turn.turn_generation,turn.role_skill.as_ref().ok_or(Error::NotFound)?,read,None,now)?;
            }
            tx.execute("UPDATE master_intakes SET state='completed',updated_at=?2 WHERE intake_key=?1",
                params![turn.intake_key,now])?;
            tx.commit()?;
            return Ok(true);
        }
        if turn.case_context.is_some() {
            tx.execute("UPDATE master_turns SET state='accepted',reason='case_query_read'
                WHERE intake_key=?1 AND generation=?2",params![turn.intake_key,turn.turn_generation])?;
            tx.execute("UPDATE master_intakes SET state='completed',updated_at=?2 WHERE intake_key=?1",
                params![turn.intake_key,now])?;
            tx.commit()?;
            return Ok(true);
        }
        if turn.managed_intake {
            tx.execute(
                "UPDATE master_turns SET state='accepted',reason='assessed_without_business_write'
                 WHERE intake_key=?1 AND generation=?2",
                params![turn.intake_key,turn.turn_generation],
            )?;
            tx.execute(
                "UPDATE master_intakes SET state='completed',updated_at=?2 WHERE intake_key=?1",
                params![turn.intake_key,now],
            )?;
            tx.execute("UPDATE master_bot_command_receipts SET disposition='no_action_feedback',
                reply_body='本次提测未生成办件或任务。请说明要测试的对象和预期结果。若要补充已有办件，请回复「受理单：受理号；项目是 项目ID」。',
                delivery=CASE WHEN destination_digest IS NOT NULL AND reply_scope_digest='direct:'||receipt_id THEN 'pending' ELSE 'destination_unverified' END
                WHERE receipt_id IN (SELECT receipt_id FROM trusted_channel_intake_authority WHERE intake_key=?1)
                AND identity_id IS NOT NULL AND delivery IS NULL AND reply_body IS NULL
                AND NOT EXISTS(SELECT 1 FROM master_cases WHERE intake_key=?1)",[&turn.intake_key])?;
            tx.commit()?;
            return Ok(true);
        }
        let previous_ordinal:i64=tx.query_row("SELECT coalesce(max(ordinal),0) FROM master_items WHERE intake_key=?1",

            [&turn.intake_key],|row|row.get(0))?;
        for (ordinal, item) in result.items.iter().enumerate() {
            if turn.turn_generation>1 && matches!(item.action,Action::NoAction){continue;}
            let ordinal = previous_ordinal + ordinal as i64 + 1;
            let proposal = serde_json::to_string(item)?;
            let action_key = digest(&serde_json::to_vec(&(&turn.intake_key, ordinal, 1))?);
            tx.execute(
                "INSERT INTO master_items VALUES(?1,?2,?3)",
                params![turn.intake_key, ordinal, format!("{}:{}",turn.turn_generation,item.item_ref)],
            )?;
            tx.execute("INSERT INTO master_actions(intake_key,item_ordinal,action_key,parameter_digest,proposal,state)
                 VALUES(?1,?2,?3,?4,?5,'pending')",params![turn.intake_key,ordinal,action_key,digest(proposal.as_bytes()),proposal])?;
        }
        super::master_conversation_records::link_task(&tx,&turn.intake_key)?;
        tx.execute(
            "UPDATE master_turns SET state='accepted' WHERE intake_key=?1 AND generation=?2",
            params![turn.intake_key, turn.turn_generation],
        )?;
        tx.execute(
            "UPDATE master_intakes SET state=CASE WHEN EXISTS(SELECT 1 FROM master_actions a WHERE a.intake_key=?1 AND a.state='pending') THEN 'applying' ELSE 'completed' END,updated_at=?2 WHERE intake_key=?1",
            params![turn.intake_key, now],
        )?;
        tx.commit()?;
        Ok(true)
    }

    pub(crate) fn apply_one_master_action(&mut self, now: i64) -> Result<bool, Error> {
        let app = self.master_fixture_app.as_deref();
        if self.master_trial.as_ref().is_some_and(|trial|trial.expires_at.is_some_and(|end|end<=now)){return Ok(false);}
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let pending=tx.query_row("SELECT a.intake_key,a.item_ordinal,a.action_key,a.parameter_digest,a.proposal,
            i.principal_id,i.workspace_id,i.project_id,i.source_instance,i.corp_id,i.conversation_id,i.sender_staff_id
            FROM master_actions a JOIN master_intakes i USING(intake_key)
            WHERE a.state='pending' AND i.state='applying' AND i.mode='master' AND i.conflicted=0 AND (
              (i.app_id=?1 AND i.trial_scope_key IS ?2 AND i.source_instance NOT LIKE 'managed-dingtalk:%')
              OR (?2 IS NULL AND EXISTS(SELECT 1 FROM trusted_channel_intake_authority t WHERE t.intake_key=i.intake_key))
            )
            ORDER BY i.received_at,i.intake_key,a.item_ordinal LIMIT 1",params![app,self.master_trial.as_ref().map(TrialScope::key).transpose()?],|r|Ok((
            r.get::<_,String>(0)?,r.get::<_,i64>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?,
            r.get::<_,String>(4)?,r.get::<_,String>(5)?,r.get::<_,String>(6)?,r.get::<_,Option<String>>(7)?,
            r.get::<_,String>(8)?,r.get::<_,String>(9)?,r.get::<_,String>(10)?,r.get::<_,String>(11)?
        ))).optional()?;
        let Some((
            key,
            ordinal,
            action_key,
            fingerprint,
            encoded,
            actor,
            space,
            project,
            source,
            corp,
            conversation,
            staff,
        )) = pending
        else {
            return Ok(false);
        };
        let proposal: Proposal = serde_json::from_str(&encoded)?;
        let authority = if source.starts_with("managed-dingtalk:") {
            super::trusted_channel_identities::intake_authorized(&tx,&key,now)?
        } else { tx.query_row("SELECT EXISTS(SELECT 1 FROM workspace_dingtalk_conversations c
            JOIN workspace_identities i ON i.channel='dingtalk' AND i.issuer=c.app_id AND i.tenant=c.corp_id
            JOIN workspace_principals p ON p.id=i.principal_id
            WHERE c.app_id=?1 AND c.corp_id=?2 AND c.conversation_id=?3 AND c.active=1
              AND c.workspace_id=?4 AND c.project_id IS ?5 AND i.subject=?6 AND i.active=1 AND p.id=?7 AND p.active=1 AND p.kind='person'
              AND NOT EXISTS(SELECT 1 FROM workbench_accounts w WHERE w.principal_id=p.id AND w.active=0)
              AND EXISTS(SELECT 1 FROM workspace_dingtalk_bridges b WHERE b.app_id=c.app_id AND b.corp_id=c.corp_id AND b.active=1 AND b.expires_at>?8))",
            params![app,corp,conversation,space,project,staff,actor,now],|r|r.get::<_,bool>(0))? };
        let (state, task_id, reason) = if !authority
            || proposal.workspace_id != space
            || proposal.project_id != project
        {
            ("rejected", None, "scope_or_authority_changed")
        } else if digest(encoded.as_bytes()) != fingerprint {
            ("rejected", None, "parameter_digest_changed")
        } else {
            match proposal.action {
                Action::CreateTask if project.is_some() => {
                    tx.execute_batch("SAVEPOINT master_business_action")?;
                    // This slice gives a task number. Leader dispatch belongs to the work that owns the frozen handoff.
                    let result = Self::intake_workspace_in_transaction(
                        &tx,
                        None,
                        false,
                        &actor,
                        &source,
                        WorkspaceIntake {
                            workspace_id: space,
                            project_id: project,
                            external_id: action_key,
                            objective: proposal.objective,
                            role_id: Some(crate::model::RoleId::Leader),
                        },
                        now,
                    );
                    match result {
                        Ok((task, _)) => {
                            tx.execute_batch("RELEASE master_business_action")?;
                            ("applied", Some(task.id), "task_created")
                        }
                        Err(
                            Error::Forbidden(_)
                            | Error::BadRequest(_)
                            | Error::Conflict(_)
                            | Error::NotFound,
                        ) => {
                            tx.execute_batch("ROLLBACK TO master_business_action; RELEASE master_business_action")?;
                            ("rejected", None, "workspace_intake_denied")
                        }
                        Err(e) => return Err(e),
                    }
                }
                Action::CreateTask => ("rejected", None, "pending_direct_leader_contract"),
                Action::AskClarification => {
                    super::master_notifications::enqueue_intake_question(&tx,&key,ordinal,now)?;
                    ("applied", None, "clarification_suggested")
                }
                Action::AskAuthorizedClarification => {
                    let generation:i64=tx.query_row("SELECT generation FROM master_intakes WHERE intake_key=?1",
                        [&key],|row|row.get(0))?;
                    let run=super::runtime_authorization::Run {host:"master",id:&key,generation,
                        space:&space,project:project.as_deref()};
                    if let Some(id)=super::runtime_authorization::authorize_master_clarification(&tx,&run,&action_key,&fingerprint,now)? {
                        super::master_notifications::enqueue_intake_question(&tx,&key,ordinal,now)?;
                        super::runtime_authorization::record_result(&tx,id,"host_applied","queued",
                            Some(&format!("master-intake:{key}:{ordinal}")),now)?;
                        ("applied", None, "clarification_suggested")
                    } else {
                        ("rejected", None, "runtime_authorization_unavailable")
                    }
                }
                Action::AcceptCase | Action::CaseFollowup => ("rejected", None, "case_requires_atomic_intake"),
                Action::NoAction => ("applied", None, "no_business_write"),
            }
        };
        tx.execute("UPDATE master_actions SET state=?3,task_id=?4,reason=?5 WHERE intake_key=?1 AND item_ordinal=?2",
            params![key,ordinal,state,task_id,reason])?;
        super::master_conversation_records::link_task(&tx,&key)?;
        tx.execute("UPDATE master_intakes SET state=CASE WHEN EXISTS(
            SELECT 1 FROM master_actions WHERE intake_key=?1 AND state='pending') THEN 'applying' ELSE 'completed' END,
            updated_at=?2 WHERE intake_key=?1",params![key,now])?;
        tx.commit()?;
        Ok(true)
    }
}

pub(crate) fn acknowledgement(key: String, state: String) -> Value {
    json!({"status":"received","intake_key":key,"work_state":state})
}

#[cfg(test)]
mod queue_scope_tests {
    use super::*;

    #[test]
    fn trial_retires_only_its_invalid_received_intakes_and_keeps_legacy_cleanup() {
        let directory = tempfile::tempdir().unwrap();
        let mut store = Store::open(
            &directory.path().join("master.sqlite"),
            directory.path().join("evidence"),
        ).unwrap();
        store.db.execute_batch("
            INSERT INTO workspaces(id,organization_id) VALUES('room','org');
            INSERT INTO workspace_projects(workspace_id,id) VALUES('room','project');
            INSERT INTO workspace_principals(id,kind) VALUES('sender','person');
            INSERT INTO workspace_identities(channel,issuer,tenant,subject,principal_id)
                VALUES('dingtalk','fixture-app','org','staff','sender');
            INSERT INTO workspace_dingtalk_conversations(app_id,corp_id,conversation_id,workspace_id,project_id,active)
                VALUES('fixture-app','org','open','room','project',1);
            INSERT INTO workspace_dingtalk_bridges(token_sha256,app_id,corp_id,expires_at)
                VALUES('fixture-digest','fixture-app','org',1000);
        ").unwrap();
        let trial = TrialScope {
            app_id: "fixture-app".into(), corp_id: "org".into(), conversation_id: "open".into(),
            sender_staff_id: "staff".into(), principal_id: "sender".into(),
            workspace_id: "room".into(), project_id: Some("project".into()), expires_at: Some(200), until_revoked:false,
            objective_sha256: digest(b"synthetic scope"),
        };
        let current = trial.key().unwrap();
        store.enable_master_trial(trial, 100).unwrap();
        let another = digest(b"another independent trial");
        for (key, conversation, scope) in [
            ("historical_no_scope", "closed", None),
            ("other_trial", "closed", Some(another.as_str())),
            ("this_trial_invalid", "closed", Some(current.as_str())),
        ] {
            store.db.execute(
                "INSERT INTO master_intakes(intake_key,app_id,corp_id,conversation_id,source_message,
                    sender_staff_id,principal_id,workspace_id,project_id,source_instance,fingerprint,
                    objective,mode,state,received_at,updated_at,trial_scope_key)
                    VALUES(?1,'fixture-app','org',?2,?1,'staff','sender','room','project','fixture',
                            'fingerprint','synthetic','master','received',10,10,?3)",
                params![key, conversation, scope],
            ).unwrap();
        }
        assert!(store.claim_master_turn(101, 60).unwrap().is_none());
        let snapshot = |store: &Store, key: &str| {
            store.db.query_row("SELECT state,updated_at FROM master_intakes WHERE intake_key=?1", [key],
                |row| Ok((row.get::<_,String>(0)?,row.get::<_,i64>(1)?)),
            ).unwrap()
        };
        assert_eq!(snapshot(&store,"this_trial_invalid"), ("failed".into(),101));
        assert_eq!(snapshot(&store,"historical_no_scope"), ("received".into(),10));
        assert_eq!(snapshot(&store,"other_trial"), ("received".into(),10));

        let next_trial = TrialScope {
            app_id: "fixture-app".into(), corp_id: "org".into(), conversation_id: "open".into(),
            sender_staff_id: "staff".into(), principal_id: "sender".into(), workspace_id: "room".into(),
            project_id: Some("project".into()), expires_at: Some(200), until_revoked:false, objective_sha256: digest(b"next scope"),
        };
        let next_key = next_trial.key().unwrap();
        store.enable_master_trial(next_trial, 101).unwrap();
        store.db.execute(
            "INSERT INTO master_intakes(intake_key,app_id,corp_id,conversation_id,source_message,
                sender_staff_id,principal_id,workspace_id,project_id,source_instance,fingerprint,
                objective,mode,state,received_at,updated_at,trial_scope_key)
             VALUES('valid','fixture-app','org','open','fresh','staff','sender','room','project',
                    'fixture','fingerprint','synthetic','master','received',101,101,?1)",
            [next_key],
        ).unwrap();
        let turn = store.claim_master_turn(102, 60).unwrap().unwrap();
        assert_eq!(turn.intake_key, "valid");

        // A separate no-profile start keeps normal cleaning of unscoped work.
        store.master_trial = None;
        store.enable_master_fixture("fixture-app".into()).unwrap();
        assert!(store.claim_master_turn(103, 60).unwrap().is_none());
        assert_eq!(snapshot(&store,"historical_no_scope"), ("failed".into(),103));
        assert_eq!(snapshot(&store,"other_trial"), ("received".into(),10));
    }
}


pub(super) fn legacy_intake_key(app: &str, corp: &str, conversation: &str, message: &str) -> Result<String, Error> {
    Ok(digest(&serde_json::to_vec(&("dingtalk", app, corp, conversation, message))?))
}


// Zero denotes no deadline in legacy NOT NULL question/version columns.
#[cfg(test)]
#[test]
fn business_deadlines_are_optional_and_checked(){
    assert_eq!(business_deadline(100,None).unwrap(),0);
    assert_eq!(business_deadline(100,Some(86400)).unwrap(),86500);
    assert!(business_deadline(100,Some(0)).is_err());
    assert!(business_deadline(100,Some(i64::MAX)).is_err());
}

pub(super) fn business_deadline(now:i64, duration:Option<i64>)->Result<i64,Error>{
    match duration {
        None => Ok(0),
        Some(s) if s > 0 => now.checked_add(s).ok_or(Error::BadRequest("deadline overflow")),
        _ => Err(Error::BadRequest("invalid duration")),
    }
}
