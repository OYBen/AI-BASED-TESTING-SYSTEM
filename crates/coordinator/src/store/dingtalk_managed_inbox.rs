use super::{credentials, current_time_ms, enable_with, legacy_application_present, Cursor, DriverMessage, Error, require_current};
use crate::{evidence::digest, store::{master_intake::legacy_intake_key, conversation_records::legacy_message_key,
    workbench_accounts::session_secret, managed_credentials::Vault, master_bot_commands, valid_text}};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde_json::{json, Value};

// Provider timestamps can lead the local receive clock by a small amount.
const SOURCE_CLOCK_SKEW_MS: i64 = 5_000;

pub(super) fn enable(db: &mut Connection, actor: &str, workspace: &str, revision: i64, now: i64) -> Result<Cursor, Error> {
    enable_inner(db, actor, "workbench", true, workspace, revision, now)
}

pub(super) fn enable_ops(db: &mut Connection, actor: &str, workspace: &str, revision: i64, now: i64) -> Result<Cursor, Error> {
    enable_inner(db, actor, "ops", false, workspace, revision, now)
}

fn enable_inner(
    db: &mut Connection,
    actor: &str,
    channel: &str,
    require_user_permission: bool,
    workspace: &str,
    revision: i64,
    now: i64,
) -> Result<Cursor, Error> {
    let config = credentials::load(db, workspace)?
        .ok_or(Error::Conflict("save DingTalk application credentials first"))?;
    let client = config.client_id.clone();
    let cursor = enable_with(db, workspace, revision, now, |tx| {
        if require_user_permission {
            credentials::authorized(tx, actor, workspace)?;
        } else {
            let active: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM workspaces WHERE id=?1 AND status='active')",
                [workspace],
                |r| r.get(0),
            )?;
            if !active {
                return Err(Error::NotFound);
            }
        }
        let config = credentials::load(tx, workspace)?
            .filter(|config| config.revision == revision && config.verified_at.is_some())
            .ok_or(Error::Conflict("DingTalk configuration is unverified or changed"))?;
        if legacy_application_present(tx, &client, now / 1000)? {
            return Err(Error::Conflict("existing application receiver must be retired"));
        }
        Vault::configured(tx)?.ok_or(Error::Unavailable("managed DingTalk credential vault unavailable"))?
            .load(&config.reference)?;
        tx.execute(
            "INSERT INTO dingtalk_integration_robots(application_key,corp_id,robot_code)
             VALUES(?1,'workspace-managed',?2) ON CONFLICT(application_key) DO NOTHING",
            params![client, digest(client.as_bytes())],
        )?;
        tx.execute(
            "INSERT INTO dingtalk_integration_configs(workspace_id,robot_id,display_name,credential_ref,revision)
             SELECT ?1,id,?2,?3,?4 FROM dingtalk_integration_robots WHERE application_key=?5
             ON CONFLICT(workspace_id) DO UPDATE SET robot_id=excluded.robot_id, display_name=excluded.display_name,
             credential_ref=excluded.credential_ref,revision=excluded.revision,
             last_observed_at_ms=CASE WHEN dingtalk_integration_configs.robot_id=excluded.robot_id THEN last_observed_at_ms END,
             last_connected_at_ms=CASE WHEN dingtalk_integration_configs.robot_id=excluded.robot_id THEN last_connected_at_ms END
             WHERE NOT EXISTS(SELECT 1 FROM dingtalk_integration_owners WHERE workspace_id=?1)",
            params![workspace,config.display_name,config.reference,revision,client],
        )?;
        Ok(())
    }, |tx| {
        require_current(tx.execute(
            "UPDATE dingtalk_integration_owners SET workspace_managed=1 WHERE workspace_id=?1",
            [workspace],
        )?)?;
        tx.execute(
            "INSERT INTO workspace_authorization_audit
             (at,principal_id,channel,workspace_id,object_kind,object_id,object_version,action,outcome,reason)
             VALUES(?1,?2,?3,?4,'service_integration','dingtalk',?5,'service_integration.enable','allowed','owner_acquired')",
            params![now/1000, actor, channel, workspace, revision],
        )?;
        Ok(())
    })?;
    Ok(cursor)
}

pub(super) fn owns_mode(db: &Connection, cursor: Cursor) -> Result<bool, Error> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM dingtalk_integration_owners
         WHERE robot_id=?1 AND generation=?2 AND epoch=?3 AND workspace_managed=1)",
        params![cursor.robot,cursor.generation,cursor.epoch], |row| row.get(0),
    )?)
}

pub(super) fn authenticate(db: &Connection, cursor: Cursor, token: &str) -> Result<(), Error> {
    if token.len()!=64 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(Error::Unauthorized);
    }
    let allowed: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM dingtalk_integration_owners o
           JOIN workspaces w ON w.id=o.workspace_id AND w.status='active'
           WHERE o.robot_id=?1 AND o.generation=?2 AND o.epoch=?3
             AND o.workspace_managed=1 AND o.state IN ('starting','connected')
             AND o.receiver_token_hash=?4)",
        params![cursor.robot,cursor.generation,cursor.epoch,digest(token.as_bytes())], |r| r.get(0),
    )?;
    if !allowed { return Err(Error::Unauthorized); }
    Ok(())
}

pub(super) fn launch(db: &Connection, cursor: Cursor, origin: &str) -> Result<Vec<u8>, Error> {
    let (client, reference): (String,String) = db.query_row(
        "SELECT r.application_key,c.credential_ref FROM dingtalk_integration_owners o
         JOIN workspaces w ON w.id=o.workspace_id AND w.status='active'
         JOIN dingtalk_integration_robots r ON r.id=o.robot_id
         JOIN dingtalk_integration_configs c ON c.workspace_id=o.workspace_id AND c.robot_id=r.id
         WHERE o.robot_id=?1 AND o.generation=?2 AND o.epoch=?3 AND o.state='starting' AND o.workspace_managed=1",
        params![cursor.robot,cursor.generation,cursor.epoch], |r| Ok((r.get(0)?,r.get(1)?)),
    ).optional()?.ok_or(Error::Conflict("integration connection changed"))?;
    if legacy_application_present(db, &client, current_time_ms()? / 1000)? {
        return Err(Error::Conflict("existing application receiver must be retired"));
    }
    let sdk = crate::dingtalk_host::stream_sdk_path().ok_or(Error::Unavailable("managed DingTalk SDK unavailable"))?;
    let secret = Vault::configured(db)?.ok_or(Error::Unavailable("managed DingTalk credential vault unavailable"))?
        .load(&reference)?;
    let token = session_secret()?;
    require_current(db.execute(
        "UPDATE dingtalk_integration_owners SET receiver_token_hash=?4
         WHERE robot_id=?1 AND generation=?2 AND epoch=?3 AND state='starting' AND workspace_managed=1",
        params![cursor.robot,cursor.generation,cursor.epoch,digest(token.as_bytes())],
    )?)?;
    Ok(serde_json::to_vec(&json!({"origin":origin,"cursor":cursor,"token":token,"sdk":sdk,
        "clientId":client,"secret":secret.as_str()?,"workspaceManaged":true,
        "cardCallbacks":crate::store::master_case_project_cards::configured(&client)}))?)
}

pub(super) fn close_segments(db: &Connection, cursor: Cursor, now: i64) -> Result<(), Error> {
    db.execute(
        "UPDATE conversation_segments SET deactivated_at=?3 WHERE deactivated_at IS NULL
         AND id IN (SELECT segment_id FROM dingtalk_managed_segments WHERE robot_id=?1 AND generation=?2)",
        params![cursor.robot,cursor.generation,now],
    )?;
    Ok(())
}

fn field(value: Option<&str>) -> Result<&str, Error> {
    value.filter(|id| valid_text(id,256) && !id.chars().any(char::is_whitespace))
        .ok_or(Error::BadRequest("verified DingTalk callback identity required"))
}

pub(super) fn receive(db: &mut Connection, fence: Option<&crate::store::conversation_recovery_fence::Fence>, token: &str, cursor: Cursor, input: DriverMessage, now: i64) -> Result<Value, Error> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    authenticate(&tx,cursor,token)?;
    let (workspace, start, application, name): (String,i64,String,String) = tx.query_row(
        "SELECT o.workspace_id,o.effective_at_ms,r.application_key,c.display_name
         FROM dingtalk_integration_owners o JOIN dingtalk_integration_robots r ON r.id=o.robot_id
         JOIN dingtalk_integration_configs c ON c.workspace_id=o.workspace_id
         WHERE o.robot_id=?1 AND o.generation=?2 AND o.epoch=?3 AND o.state='connected'",
        params![cursor.robot,cursor.generation,cursor.epoch], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)),
    ).optional()?.ok_or(Error::Conflict("integration connection changed"))?;
    let bot=field(input.chatbot_user_id.as_deref())?;
    let corp=field(Some(&input.corp_id))?;
    let chat=field(Some(&input.conversation_id))?;
    let sender=field(Some(&input.sender_staff_id))?;
    let native=field(Some(&input.native_message_id))?;
    if let Some(code)=input.robot_code.as_deref() { field(Some(code))?; }
    let kind=match input.conversation_kind.as_deref() {
        Some("direct") => "direct",
        Some("group") => "group",
        _ => return Err(Error::BadRequest("verified DingTalk conversation kind required")),
    };
    if !valid_text(&input.body,8192) { return Err(Error::BadRequest("invalid DingTalk callback body")); }
    tx.execute(
        "INSERT INTO dingtalk_managed_robot_identities VALUES(?1,?2,?3)
         ON CONFLICT(corp_id,chatbot_user_id) DO NOTHING",
        params![corp,bot,application],
    )?;
    let matches:bool=tx.query_row(
        "SELECT application_key=?3 FROM dingtalk_managed_robot_identities WHERE corp_id=?1 AND chatbot_user_id=?2",
        params![corp,bot,application],|r|r.get(0),
    )?;
    if !matches { return Err(Error::Forbidden("DingTalk chatbot identity differs")); }
    let fingerprint=digest(&serde_json::to_vec(&(corp,bot,sender,kind,&input.body,input.source_time_ms))?);
    let prior:Option<(i64,String)> = tx.query_row(
        "SELECT x.id,x.fingerprint FROM dingtalk_integration_receipts x
         JOIN dingtalk_integration_robots r ON r.id=x.robot_id
         JOIN conversation_segments s ON s.id=x.segment_id
         WHERE lower(r.application_key)=lower(?1) AND s.corp_id=?2
         AND x.conversation_id=?3 AND x.source_message_id=?4 ORDER BY x.id LIMIT 1",
        params![application,corp,chat,native], |r| Ok((r.get(0)?,r.get(1)?)),
    ).optional()?;
    let intake=legacy_intake_key(&application,corp,chat,native)?;
    let message=legacy_message_key(&application,corp,chat,native)?;
    let historical:bool=tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM master_intakes WHERE intake_key=?1)
             OR EXISTS(SELECT 1 FROM conversation_messages WHERE logical_key=?2)",
        params![intake,message], |r| r.get(0),
    )?;
    if let Some((id, original))=prior {
        if fingerprint==original && input.sender_account_id.as_deref()==Some(sender) {
            if let Some(identity)=crate::store::trusted_channel_identities::authenticate(&tx,
                input.sender_org_id.as_deref(),input.sender_account_kind.as_deref(),input.sender_account_id.as_deref())?
            {
                let from: Option<String>=tx.query_row(
                    "SELECT c.intake_key FROM master_case_delivery_intents d JOIN master_cases c ON c.id=d.case_id
                     WHERE d.origin_receipt_id=?1 AND d.event='task_numbered'",[id],|row|row.get(0),
                ).optional()?;
                let cases=crate::store::master_cases::replay_cases(&tx,from.as_deref().unwrap_or(&intake),&workspace,&identity)?;
                let mut result=master_bot_commands::replay(&tx,id,&workspace)?;
                if !cases.is_empty() { result["cases"]=json!(cases); }
                // Re-attest an unsent receipt only on a verified redelivery. Never mutate the original epoch.
                let rebound=tx.execute("INSERT INTO master_reply_replays(receipt_id,epoch,observed_ms)
                    SELECT r.id,?5,?7 FROM dingtalk_integration_receipts r
                    JOIN master_case_reply_destinations d ON d.receipt_id=r.id
                    JOIN trusted_channel_request_decisions a ON a.receipt_id=r.id AND a.result='accepted'
                    JOIN conversation_segments s ON s.id=r.segment_id AND s.kind='direct' AND s.deactivated_at IS NULL
                    WHERE r.id=?1 AND r.workspace_id=?2 AND r.robot_id=?3 AND r.generation=?4 AND r.epoch<?5
                      AND d.destination_digest=?6 AND r.conflicted_at_ms IS NULL AND a.identity_id=?8 AND a.identity_revision=?9
                      AND a.principal_id=?10 AND EXISTS(SELECT 1 FROM master_case_delivery_intents i
                       WHERE i.origin_receipt_id=r.id AND i.event IN ('accepted','task_numbered')
                       AND NOT EXISTS(SELECT 1 FROM master_case_delivery_attempts x WHERE x.delivery_key=i.delivery_key))
                    ON CONFLICT(receipt_id) DO UPDATE SET epoch=excluded.epoch,observed_ms=excluded.observed_ms
                      WHERE master_reply_replays.epoch<excluded.epoch",
                    params![id,workspace,cursor.robot,cursor.generation,cursor.epoch,input.reply_destination_digest,now,
                    identity.identity_id,identity.revision,identity.principal])?;
                let resumable:bool=tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM master_case_reply_destinations d
                     JOIN dingtalk_integration_receipts r ON r.id=d.receipt_id
                     WHERE r.id=?1 AND r.workspace_id=?2 AND r.robot_id=?3 AND r.generation=?4 AND (r.epoch=?5 OR EXISTS(SELECT 1 FROM master_reply_replays z WHERE z.receipt_id=r.id AND z.epoch=?5))
                       AND d.destination_digest=?6 AND r.conflicted_at_ms IS NULL
                       AND (EXISTS(SELECT 1 FROM master_case_delivery_intents i
                              WHERE i.origin_receipt_id=r.id AND NOT EXISTS(SELECT 1 FROM master_case_delivery_attempts a
                                WHERE a.delivery_key=i.delivery_key))
                         OR EXISTS(SELECT 1 FROM trusted_channel_intake_authority a JOIN master_intakes i USING(intake_key)
                            WHERE a.receipt_id=r.id AND i.state IN ('received','running','reconcile'))))",
                    params![id,workspace,cursor.robot,cursor.generation,cursor.epoch,input.reply_destination_digest],
                    |row|row.get(0),
                )?;
                if resumable { result["case_reply_receipt_id"]=json!(id); }
                // Resume an unsent `delivery='pending'` bot reply on verified redelivery (at-most-once guarded by `bot_reply`).
                let pending_bot_reply: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM master_bot_command_receipts c
                     JOIN dingtalk_integration_receipts r ON r.id=c.receipt_id
                     WHERE c.receipt_id=?1 AND r.workspace_id=?2 AND r.robot_id=?3
                       AND r.generation=?4 AND r.epoch=?5 AND r.conflicted_at_ms IS NULL
                       AND c.destination_digest=?6 AND c.delivery='pending'
                       AND (c.principal_id IS NULL OR c.principal_id=?7))",
                    params![id,workspace,cursor.robot,cursor.generation,cursor.epoch,input.reply_destination_digest,identity.principal],
                    |row| row.get(0),
                )?;
                if pending_bot_reply { result["bot_reply_id"]=json!(id); }
                if rebound>0{tx.commit()?;}
                return Ok(result);
            }
        }
        if fingerprint==original || historical && !tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM dingtalk_integration_receipts x JOIN dingtalk_managed_segments m
                 ON m.segment_id=x.segment_id WHERE x.id=?1)",[id],|r|r.get::<_,bool>(0),
        )? {
            return master_bot_commands::replay(&tx,id,&workspace);
        }
        tx.execute("UPDATE dingtalk_integration_receipts SET conflicted_at_ms=coalesce(conflicted_at_ms,?2) WHERE id=?1",
                   params![id,now])?;
        tx.commit()?;
        return Ok(json!({"status":"conflict"}));
    }
    if historical { return Ok(json!({"status":"replayed"})); }
    let Some(occurred)=input.source_time_ms.filter(|at| *at>=start && *at<=now.saturating_add(SOURCE_CLOCK_SKEW_MS)) else {
        return Ok(json!({"status":"unattributed"}));
    };
    let current:Option<i64>=tx.query_row(
        "SELECT s.id FROM conversation_segments s JOIN dingtalk_managed_segments m ON m.segment_id=s.id
         WHERE m.robot_id=?1 AND m.generation=?2 AND s.corp_id=?3 AND s.source_conversation=?4
           AND s.kind=?5 AND s.workspace_id=?6 AND s.deactivated_at IS NULL",
        params![cursor.robot,cursor.generation,corp,chat,kind,workspace], |r|r.get(0),
    ).optional()?;
    let segment=match current {
        Some(segment)=>segment,
        None=>{
            tx.execute(
                "INSERT INTO conversation_segments(app_id,corp_id,source_conversation,binding_version,workspace_id,
                  display_name,kind,robot_name,retention_seconds,body_allowed)
                 SELECT ?1,?2,?3,coalesce(max(binding_version),0)+1,?4,?5,?6,?7,?8,1
                 FROM conversation_segments WHERE app_id=?1 AND corp_id=?2 AND source_conversation=?3",
                params![application,corp,chat,workspace,if kind=="direct"{"钉钉单聊"}else{"钉钉群聊"},
                    kind,name,super::super::CONVERSATION_RETENTION_SECONDS],
            )?;
            let segment=tx.last_insert_rowid();
            tx.execute("INSERT INTO dingtalk_managed_segments VALUES(?1,?2,?3)",
                       params![cursor.robot,cursor.generation,segment])?;
            segment
        }
    };
    let config = master_bot_commands::load(&tx,now)?;
    let context = if kind == "direct" { "direct" }
        else if input.group_mentioned_bot && input.robot_code.is_some() { "group_mention" }
        else { "silent" };
    let mut command_body=if input.body.split_whitespace().next()==Some("/material") {
        input.body.split_whitespace().collect::<Vec<_>>().join(" ")
    }else{input.body.clone()};
    let mut continuation=false;
    if context=="direct" {
        let raw=command_body.trim();
        let text=raw.strip_prefix("/test ").unwrap_or(raw).trim_start();
        if let Some(rest)=text.strip_prefix("受理单").or_else(||text.strip_prefix("受理"))
            && rest.starts_with(['：',':',' ','#'])
        {
            let rest=rest.trim_start_matches(['：',':',' ','　','#']);
            let key=rest.split([' ',',','，','；',';']).next().unwrap_or("");
            if key.len()==36 || (!key.is_empty() && key.bytes().all(|b|b.is_ascii_digit())) {
                command_body=format!("受理 {rest}");
                continuation=true;
            }
        } else if raw == "协助" {
            command_body = "/assist".to_owned();
        } else if let Some(rest) = raw.strip_prefix("协助")
            && rest.starts_with([' ', '\t', '　', ':', '：', '#'])
        {
            let cleaned = rest.trim_start_matches([' ', '\t', '　', ':', '：']);
            command_body = if cleaned.is_empty() {
                "/assist".to_owned()
            } else {
                format!("/assist {cleaned}")
            };
        }
    }
    for prefix in ["/material case ","/material 资料 #","受理 ","受理"] {
        if let Some(tail)=command_body.strip_prefix(prefix) {
            let trimmed=tail.trim_start_matches(['#',' ','　',':','：']);
            let key=trimmed.split([' ',',','，','；',';']).next().unwrap_or("");
            if key.len()==36 {
                let id:Option<i64>=tx.query_row("SELECT local_id FROM master_public_ids WHERE kind='case' AND public_id=lower(?)",[key],|r|r.get(0)).optional()?;
                let prefix=prefix.trim_end_matches('#');
                command_body=format!("{prefix}#{}{}",id.unwrap_or(0),&trimmed[36..]);
            }
            break;
        }
    }
    let (verb,argument) = master_bot_commands::split_command(&command_body);
    let sender_identity = if input.sender_account_id.as_deref() == Some(sender) {
        crate::store::trusted_channel_identities::authenticate(&tx,input.sender_org_id.as_deref(),
            input.sender_account_kind.as_deref(), input.sender_account_id.as_deref())?
    } else { None };
    // Route authenticated free text through Master. Keep deterministic commands separate.
    let attachment=context=="direct" && sender_identity.is_some() && verb=="/material"
        && input.body.contains("://");
    let semantic=context=="direct" && sender_identity.is_some() && (attachment || !verb.starts_with('/'))
        && !matches!(input.body.trim(),"帮助"|"help"|"菜单"|"?"|"？");
    let parts=if !semantic && !continuation && context=="direct" && config.natural_test(context).is_some(){
        crate::store::master_intents::split(&input.body)
    }else{None};
    let natural=if semantic {config.natural_test(context).map(|c|(c,input.body.as_str()))}else{None};
    let selected=if context=="silent"{None}else{natural.map(|(c,_)|c).or_else(||config.find(verb))};
    let argument=natural.map(|(_,o)|o).or(argument);
    let command=selected.filter(|c|c.applies(context));
    let valid=command.is_some_and(|c|c.arguments_valid(argument));
    let intent=command.filter(|_|valid).and_then(|c|c.intent());
    let chat_request = valid && command.is_some_and(|command| command.id == "chat");
    let natural_project=kind=="direct" && !verb.starts_with('/') && natural.is_none();
    let identity = sender_identity.as_ref().filter(|_| intent.is_some() || chat_request || natural_project);
    let (mut command_disposition,mut reply_body,answer_digest) = match (context,command,valid) {
        ("silent",_,_) => ("silent",None,None),
        (_,None,_) if !verb.starts_with('/') => ("default_help",Some(config.help(context,false)),None),
        (_,None,_) => ("help",Some(config.help(context,verb.starts_with('/'))),None),
        ("direct",Some(command),false) if command.id=="material" =>
            ("usage",Some("补料格式未识别，本次未修改办件。请核对受理号，直接回复「受理单：受理号；项目是 项目名，被测版本 版本号，测试范围 测试内容」，只填要补充的项。".to_string()),None),
        (_,Some(command),false) => ("usage",Some(command.usage()),None),
        (_,Some(_),true) if chat_request => {
            let answer = master_bot_commands::answer(&tx,&workspace,chat,kind,identity,argument.unwrap_or(""))?;
            ("answer",None,Some(digest(answer.as_bytes())))
        }
        _ => ("business",None,None),
    };
    let authorized_test = if let ("test",Some(_),Some(identity)) =
        (intent.unwrap_or(""),argument,identity)
    {
        match crate::store::workspace_auth::require_workspace_permission(
            &tx,&identity.principal,"task.create",&workspace,None,"workspace",&workspace,
        ) {
            Ok(()) => true,
            Err(Error::Forbidden(_) | Error::NotFound) => false,
            Err(error) => return Err(error),
        }
    } else { false };
    let project_material = intent==Some("material") && kind=="direct" && (argument.is_some_and(|v|v.starts_with("资料 ")) ||
        argument.is_some_and(|value|value.split_whitespace().nth(3)==Some("project")));
    // The same exact-version material handler also handles material-type answers.
    let mut wrote_followup = if !project_material && let (Some("material" | "clarify"),Some(argument),Some(identity)) =
        (intent,argument,identity)
    {
        if intent==Some("material") && argument.starts_with("case ") {
            crate::store::master_cases::channel_case_material(
                &tx,&identity.principal,&workspace,(application.as_str(),corp,chat),argument,&intake,now/1000,
            )?
        } else {
        let mut fields=argument.splitn(4,' ');
        let question=fields.next().and_then(|field|field.parse::<i64>().ok()).filter(|id|*id>0);
        let version=fields.next().and_then(|field|field.parse::<i64>().ok()).filter(|version|*version>0);
        match (question,version,fields.next(),fields.next()) {
            (Some(question),Some(version),Some(basis),Some(material)) => {
                tx.execute_batch("SAVEPOINT managed_material")?;
                match crate::store::Store::managed_channel_material(
                    &tx,&identity.principal,&workspace,question,version,basis,&intake,material,now/1000,
                ) {
                    Ok(_)=>{
                        tx.execute_batch("RELEASE managed_material")?;
                        true
                    }
                    Err(Error::Forbidden(_) | Error::NotFound | Error::Conflict(_) | Error::BadRequest(_))=>{
                        tx.execute_batch("ROLLBACK TO managed_material; RELEASE managed_material")?;
                        false
                    }
                    Err(error)=>return Err(error),
                }
            }
            _=>false,
        }
        }
    } else { false };
    // v1.2 Gaps A & B: Deterministic fast path for `/status` using shared `master_status_query`
    // (sub-100ms, no Codex cold start, supports bare `/status`, UUIDs, REQ-/TSK-, `# id`, projects, pending decisions).
    let fast_status = if let (Some("query"), Some(identity)) = (intent, identity) {
        Some(crate::store::master_status_query::query_status(
            &tx,
            &workspace,
            &identity.principal,
            (application.as_str(), corp, chat),
            argument.unwrap_or(""),
            now / 1000,
        )?)
    } else {
        None
    };
    let had_fast_status = fast_status.is_some();
    // v1.2 Gap D: Deterministic fast path for `/assist` and direct-chat `协助 ...`
    // using shared `master_assist_bridge` (sub-100ms, plaintext-password guard, W6 Leader wakeup).
    let fast_assist = if let (Some("assist"), Some(identity)) = (intent, identity) {
        let req = crate::store::master_assist_bridge::parse_fast_assist_command(
            &input.body,
            argument.unwrap_or(""),
        );
        Some(crate::store::master_assist_bridge::resolve_from_channel(
            &tx,
            &workspace,
            &identity.principal,
            &req,
            now / 1000,
        )?)
    } else {
        None
    };
    let had_fast_assist = fast_assist.is_some();
    let authorized_master=authorized_test;
    let mut accepted=authorized_master || wrote_followup || had_fast_status || had_fast_assist;
    let disposition=if authorized_master {
        let identity=identity.ok_or(Error::Unauthorized)?;
        let source=format!("managed-dingtalk:{}",digest(&serde_json::to_vec(&(corp,bot))?));
        tx.execute(
            "INSERT INTO master_intakes(intake_key,app_id,corp_id,conversation_id,source_message,sender_staff_id,
             principal_id,workspace_id,project_id,source_instance,fingerprint,objective,mode,state,received_at,updated_at,original_segment_id)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,NULL,?9,?10,?11,'master','received',?12,?12,?13)",
            params![intake,application,corp,chat,native,sender,identity.principal,workspace,source,fingerprint,
                natural.map(|(_,objective)|objective),now/1000,segment],
        )?;
        "master"
    } else { "ordinary" };
    let principal=sender_identity.as_ref().map(|i|i.principal.as_str());
    let display: Option<String> = if let Some(principal)=principal {
        tx.query_row("SELECT display_name FROM workbench_accounts WHERE principal_id=?1",
            [principal],|r|r.get(0)).optional()?
    } else { None };
    tx.execute(
        "INSERT INTO conversation_messages(segment_id,logical_key,source_message_id,source_fingerprint,direction,
         sender_principal_id,sender_name,recipient_name,sent_at,recorded_at,business_state,content_state,sender_name_source)
         VALUES(?1,?2,?3,?4,'inbound',?5,?6,?7,?8,?9,?10,'available',?11)",
        params![segment,message,native,fingerprint,principal,display.as_deref().unwrap_or("未确认"),
            name,occurred/1000,now/1000,if accepted && !authorized_test{"accepted"}else{"not_accepted"},
            if display.is_some(){"workbench_name"}else{"unknown"}],
    )?;
    let message_id=tx.last_insert_rowid();
    tx.execute("INSERT INTO conversation_message_versions VALUES(?1,1,'recorded',?2,?3)",
               params![message_id,input.body,now/1000])?;
    if disposition=="master" {
        tx.execute("INSERT INTO master_conversation_inbound VALUES(?1,0,?2)",params![intake,message_id])?;
    }
    tx.execute(
        "INSERT INTO dingtalk_integration_receipts(robot_id,conversation_id,source_message_id,fingerprint,workspace_id,
         segment_id,generation,epoch,occurred_at_ms,received_at_ms,disposition) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
        params![cursor.robot,chat,native,fingerprint,workspace,segment,cursor.generation,cursor.epoch,occurred,now,disposition],
    )?;
    let receipt_id=tx.last_insert_rowid();
    let destination=input.reply_destination_digest.as_deref().filter(|value| {
        value.len()==64 && value.bytes().all(|byte|byte.is_ascii_hexdigit())
    });
    let mut project_prompt=false;
    let batch=authorized_test && parts.is_some();
    if batch && let (Some(parts),Some(user))=(parts.as_deref(),identity) {
        tx.execute("INSERT INTO trusted_channel_request_decisions
            (receipt_id,identity_id,identity_revision,principal_id,occurred_at,intent,result,reason)
            VALUES(?1,?2,?3,?4,?5,'test','accepted','master_received')",
            params![receipt_id,user.identity_id,user.revision,user.principal,occurred/1000])?;
        tx.execute("INSERT INTO trusted_channel_intake_authority VALUES(?1,?2)",params![intake,receipt_id])?;
        reply_body=Some(crate::store::master_intents::handle(&tx,crate::store::master_intents::Route{
            user:&user.principal,workspace:&workspace,origin:(application.as_str(),corp,chat),
            sender,key:&intake,receipt:receipt_id,now:now/1000,
        },parts)?);
        tx.execute("UPDATE conversation_messages SET business_state='accepted' WHERE id=?",[message_id])?;
        command_disposition="intent_summary";
        project_prompt=true;
    }
    let mut numbered_project=false;
    let mut checklist_written=false;
    if let Some(status_res) = fast_status {
        project_prompt = true;
        command_disposition = "intent_summary";
        if let Some(task) = status_res.task_id {
            tx.execute(
                "UPDATE conversation_messages SET business_state='accepted',task_id=?2 WHERE id=?1",
                params![message_id, task],
            )?;
        } else {
            tx.execute(
                "UPDATE conversation_messages SET business_state='accepted' WHERE id=?1",
                [message_id],
            )?;
        }
        reply_body = Some(status_res.reply);
    }
    if let Some(assist_res) = fast_assist {
        project_prompt = true;
        command_disposition = "intent_summary";
        if let Some(task) = assist_res.task_id {
            tx.execute(
                "UPDATE conversation_messages SET business_state='accepted',task_id=?2 WHERE id=?1",
                params![message_id, task],
            )?;
        } else {
            tx.execute(
                "UPDATE conversation_messages SET business_state='accepted' WHERE id=?1",
                [message_id],
            )?;
        }
        reply_body = Some(assist_res.reply);
    }
    if !continuation && natural_project && let Some(identity)=identity && let Some(body)=crate::store::shared_case_actions::channel(
        &tx,&identity.principal,&workspace,(application.as_str(),corp,chat),&input.body,&intake,now/1000)? {
        if !body.starts_with("无法") && let Some(case)=input.body.trim().strip_prefix("受理 #").and_then(|s|s.split_once(['，',','])).and_then(|(n,_)|n.trim().parse::<i64>().ok()) {
            let view=crate::store::shared_case_actions::projection(&tx,case,&identity.principal,now/1000)?;
            tx.execute("INSERT INTO master_shared_reply_guard VALUES(?,?,?)",params![receipt_id,case,digest(&serde_json::to_vec(&view)?)])?;
            tx.execute("UPDATE conversation_messages SET business_state='accepted' WHERE id=?",[message_id])?;
            wrote_followup=true;
            accepted=true;
        }
        checklist_written=true;
        project_prompt=true;
        command_disposition="case_project_clarification";
        reply_body=Some(body);
    }
    if !continuation && !checklist_written && natural_project && let Some(identity)=identity && let Some((task,body))=crate::store::checklist_reply::answer(
        &tx,crate::store::master_case_project_questions::Channel{principal:&identity.principal,workspace:&workspace,
        origin:(application.as_str(),corp,chat),receipt:receipt_id,operation:&intake,now:now/1000},sender,identity,&input.body)? {
        tx.execute("UPDATE conversation_messages SET business_state='accepted',task_id=?2 WHERE id=?1",params![message_id,task])?;
        accepted=true;
        wrote_followup=true;
        checklist_written=true;
        project_prompt=true;
        command_disposition="case_project_clarification";
        reply_body=Some(body);
    }
    if !checklist_written && (project_material || natural_project) && let Some(identity)=identity {
        use crate::store::master_case_project_questions::{Channel,Outcome,apply};
        tx.execute_batch("SAVEPOINT managed_case_project")?;
        match apply(&tx,Channel{principal:&identity.principal,workspace:&workspace,origin:(application.as_str(),corp,chat),
            receipt:receipt_id,operation:&intake,now:now/1000},
            if project_material {argument.unwrap_or("")} else {&command_body},project_material) {
            Ok(outcome) => {
                match outcome {
                    Outcome::Numbered(task_id)=>{
                        tx.execute("UPDATE conversation_messages SET business_state='accepted',task_id=?2 WHERE id=?1",
                            params![message_id,task_id])?;
                        wrote_followup=true;
                        accepted=true;
                        numbered_project=true;
                        command_disposition="business";
                        reply_body=None;
                    }
                    Outcome::Reply(body)=>{
                        project_prompt=true;
                        command_disposition="case_project_clarification";
                        reply_body=Some(body);
                    }
                    Outcome::Unrelated=>(),
                }
                tx.execute_batch("RELEASE managed_case_project")?;
            }
            Err(Error::Forbidden(_) | Error::NotFound | Error::Conflict(_) | Error::BadRequest(_)) => {
                tx.execute_batch("ROLLBACK TO managed_case_project; RELEASE managed_case_project")?;
            }
            Err(error) => return Err(error),
        }
    }
    if continuation && !authorized_master && identity.is_some() && !project_prompt && !wrote_followup {
        project_prompt=true;
        command_disposition="case_project_clarification";
        reply_body=Some("本次未修改办件。请核对原会话中待补充的受理号，回复「受理单：受理号；项目是 项目ID」。".into());
    }
    let case_channel=!batch && kind=="direct" && (authorized_test || numbered_project);
    // Bind static usage to the verified sender only for reply. Never infer business intent.
    let direct_usage=context=="direct" && command_disposition=="usage" && !valid
        && intent.is_none() && command.is_some() && reply_body.is_some() && answer_digest.is_none();
    if direct_usage && verb=="/material" && let Some(actor)=sender_identity.as_ref()
        && let Some(args)=argument && let Some(("cae"|"case",rest))=args.split_once(' ')
        && let Some((key,fields))=rest.split_once(' ')
        && let Some(case)=key.trim_start_matches('#').parse::<i64>().ok()
        && crate::store::master_cases::query_context(&tx,case,&actor.principal,&workspace,(application.as_str(),corp,chat))?.is_some() {
        let candidate=fields.split_once("project ").map(|(_,s)|s.split([',','，']).next().unwrap_or("").trim())
            .filter(|s|!s.is_empty() && s.chars().count()<=128 && !s.contains(['<','>','\n','\r']));
        let uuid=crate::store::public_id(&tx,"case",case)?;
        let hint=candidate.map(|s|format!("如确认项目，请直接回复「受理单：{uuid}；项目是 {s}」。"))
            .unwrap_or_else(||format!("请直接回复「受理单：{uuid}；项目是 项目名」。"));
        reply_body=Some(format!("受理单号：{uuid}\n补料格式未识别，本次未修改办件。{hint}被测版本和测试范围可分别补充。"));
    }
    let answer_identity=if direct_usage {sender_identity.as_ref()} else {identity.filter(|_|chat_request || project_prompt || (authorized_test && kind=="direct"))};
    let needs_bot_reply=reply_body.is_some() || answer_digest.is_some();
    let default_help=command_disposition=="default_help" && destination.is_some();
    let denied_test=intent==Some("test") && !accepted;
    let scope=if !default_help && (needs_bot_reply || denied_test || case_channel) && destination.is_some() {
        match (input.sender_org_id.as_deref(),input.sender_account_id.as_deref(),input.sender_account_kind.as_deref()) {
            (Some(sender_org),Some(account),Some("staff_id")) if account==sender => {
                master_bot_commands::reply_scope(master_bot_commands::ReplyOrigin {
                    workspace:&workspace,application:&application,corp,conversation:chat,kind,sender_org,sender,
                },occurred,now)?
            }
            _ => None,
        }
    } else { None };
    // Prefer the exact conversation fence for a denied test; never dispatch both reply paths.
    let direct_origin=kind=="direct" && (identity.is_some() || (direct_usage && answer_identity.is_some())) && destination.is_some()
        && input.sender_account_kind.as_deref()==Some("staff_id") && input.sender_account_id.as_deref()==Some(sender)
        && input.sender_org_id.as_deref().is_some_and(|org|!org.trim().is_empty())
        && master_bot_commands::direct_policy_default(occurred.min(now));
    let scope=scope.or_else(||(direct_origin && (project_prompt || direct_usage) && !denied_test).then(||format!("direct:{receipt_id}")));
    let scope=if authorized_test && direct_origin && !batch {Some(format!("direct:{receipt_id}"))}else{scope};
    let scoped_test_denial=denied_test && scope.is_some();
    let reply_body=if scoped_test_denial {Some(GENERIC_REPLY.to_owned())} else {reply_body};
    let bot_delivery=(needs_bot_reply || scoped_test_denial)
        .then_some(if default_help || scope.is_some() { "pending" } else { "destination_unverified" });
    tx.execute(
        "INSERT INTO master_bot_command_receipts(receipt_id,version,command_id,disposition,message_id,
         reply_body,answer_digest,principal_id,identity_id,identity_revision,destination_digest,reply_scope_digest,delivery)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)",
        params![receipt_id,config.version,selected.map(|command|command.id.as_str()),command_disposition,message_id,
            reply_body,answer_digest,answer_identity.map(|value|&value.principal),
            answer_identity.map(|value|value.identity_id),answer_identity.map(|value|value.revision),
            destination,scope,bot_delivery],
    )?;
    let mut prompt=None;
    let mut case_reply_receipt=None;
    if !batch && let Some(intent)=intent.or_else(||(numbered_project || checklist_written).then_some("material")) {
        let reason=if had_fast_status {"case_result_issued"} else if had_fast_assist {"assist_handled"} else if authorized_test {"master_received"} else if wrote_followup {"material_supplied"}
            else if identity.is_none() {"identity_unverified"}
            else if matches!(intent,"test" | "material" | "clarify") {"scope_or_command_denied"}
            else {"normal_handler_unavailable"};
        tx.execute("INSERT INTO trusted_channel_request_decisions
            (receipt_id,identity_id,identity_revision,principal_id,occurred_at,intent,result,reason)
            VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
            params![receipt_id,identity.as_ref().map(|i|i.identity_id),identity.as_ref().map(|i|i.revision),
                principal,occurred/1000,intent,if accepted {"accepted"}else{"denied"},reason])?;
        if authorized_master {
            tx.execute("INSERT INTO trusted_channel_intake_authority VALUES(?1,?2)",params![intake,receipt_id])?;
        } else if !accepted && !scoped_test_denial && !project_prompt {
            let destination=input.reply_destination_digest.as_deref().filter(|value| {
                value.len()==64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
            });
            let allowed=destination.is_some() && generic_reply_enabled(&workspace);
            tx.execute("INSERT INTO trusted_channel_generic_replies(receipt_id,state,created_at,destination_digest)
                VALUES(?1,?2,?3,?4)",params![receipt_id,if allowed {"pending"}else{"destination_unverified"},now/1000,destination])?;
            if allowed { prompt=Some(receipt_id); }
        }
    }
    if case_channel && ((direct_origin && accepted) || scope.is_some() || case_reply_fixture() && application=="local-managed-test-app")
        && let Some(destination)=destination
    {
        tx.execute("INSERT INTO master_case_reply_destinations VALUES(?1,?2)",params![receipt_id,destination])?;
        // Bind the provider route to this receipt inside the host-protected payload.
        tx.execute("DELETE FROM master_session_routes WHERE deadline<=?",[now])?;
        if direct_origin && accepted && let Some((url,deadline))=&input.session_route
            && *deadline>now && url.len()<=4096 && url.starts_with("https://oapi.dingtalk.com/robot/sendBySession?")
            && digest(url.as_bytes())==destination
            && let Ok(blob)=crate::store::managed_credentials::host_protect(&serde_json::to_vec(&(receipt_id,deadline,url))?,false){
            tx.execute("INSERT INTO master_session_routes VALUES(?,?,?)",params![receipt_id,deadline,blob])?;
        }
        case_reply_receipt=Some(receipt_id);
    }
    crate::store::conversation_recovery_fence::Fence::commit(fence, tx, false)?;
    Ok(json!({"status":"captured","generic_reply_id":prompt,"case_reply_receipt_id":case_reply_receipt,
        "bot_reply_id":(bot_delivery==Some("pending")).then_some(receipt_id),
        "command":{"version":config.version,"command_id":selected.map(|command|command.id.as_str()),
            "disposition":command_disposition,"delivery":bot_delivery}}))
}

const GENERIC_REPLY: &str = "暂时无法处理这条测试请求。请在 SPECUS 工作台查看可用办理方式，或私聊机器人获取帮助。";

fn generic_reply_enabled(workspace: &str) -> bool {
    std::env::var("COORDINATOR_TRUSTED_DINGTALK_PROMPT_WORKSPACES")
        .is_ok_and(|workspaces| workspaces.split(',').any(|entry| entry == workspace))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct GenericReply {
    cursor: Cursor,
    receipt_id: i64,
    destination_digest: String,
    result: Option<String>,
    #[serde(default)]
    card_supported: bool,
}

pub(crate) fn generic_reply(db: &mut Connection, token: &str, input: GenericReply, now: i64) -> Result<Value, Error> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    authenticate(&tx,input.cursor,token)?;
    let found: Option<(String,String,i64)> = tx.query_row(
        "SELECT g.state,r.workspace_id,g.created_at FROM trusted_channel_generic_replies g
         JOIN dingtalk_integration_receipts r ON r.id=g.receipt_id
         JOIN dingtalk_integration_owners o ON o.robot_id=r.robot_id AND o.generation=r.generation
          AND o.epoch=r.epoch AND o.workspace_id=r.workspace_id AND o.state='connected'
         WHERE r.id=?1 AND r.robot_id=?2 AND r.generation=?3 AND r.epoch=?4 AND g.destination_digest=?5",
        params![input.receipt_id,input.cursor.robot,input.cursor.generation,input.cursor.epoch,input.destination_digest],
        |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)),
    ).optional()?;
    let (state,workspace,created)=found.ok_or(Error::NotFound)?;
    if let Some(result)=input.result {
        if !matches!(result.as_str(),"channel_accepted" | "failed" | "unknown") || state!="dispatching" {
            return Err(Error::Conflict("generic reply delivery state changed"));
        }
        tx.execute("UPDATE trusted_channel_generic_replies SET state=?2 WHERE receipt_id=?1",
            params![input.receipt_id,result])?;
        tx.commit()?;
        return Ok(json!({"state":result}));
    }
    if !generic_reply_enabled(&workspace) || now.saturating_sub(created)>60 {
        tx.execute("UPDATE trusted_channel_generic_replies SET state='revoked' WHERE receipt_id=?1 AND state='pending'",
            [input.receipt_id])?;
        tx.commit()?;
        return Err(Error::Forbidden("generic reply destination is unavailable"));
    }
    if state!="pending" { return Err(Error::Conflict("generic reply already claimed")); }
    let rate_limited:bool=tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM trusted_channel_generic_replies g
          JOIN dingtalk_integration_receipts r ON r.id=g.receipt_id
          JOIN dingtalk_integration_receipts current ON current.id=?1
          WHERE r.id<>?1 AND r.robot_id=current.robot_id AND r.conversation_id=current.conversation_id
            AND g.state IN ('dispatching','channel_accepted','failed','unknown') AND g.attempted_at>?2)",
        params![input.receipt_id,now-10],|r|r.get(0),
    )?;
    if rate_limited {
        tx.execute("UPDATE trusted_channel_generic_replies SET state='revoked' WHERE receipt_id=?1",
            [input.receipt_id])?;
        tx.commit()?;
        return Err(Error::Conflict("generic reply rate limit reached"));
    }
    tx.execute("UPDATE trusted_channel_generic_replies SET state='dispatching',attempted_at=?2 WHERE receipt_id=?1",
        params![input.receipt_id,now])?;
    tx.commit()?;
    Ok(json!({"body":GENERIC_REPLY}))
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CaseReply {
    cursor: Cursor,
    receipt_id: i64,
    destination_digest: String,
    result: Option<(String,String)>,
    authorize: Option<String>,
}

fn case_reply_fixture() -> bool {
    std::env::var("COORDINATOR_MASTER_CASE_REPLY_FIXTURE").as_deref()==Ok("1")
        && std::env::var_os("COORDINATOR_MANAGED_DINGTALK_STREAM_SDK")
            .and_then(|path|std::path::Path::new(&path).file_name().map(|name|name.to_owned()))
            .is_some_and(|name|name=="managed-offline-case-sdk.mjs")
}

pub(super) fn pending_routes(db:&mut Connection,token:&str,cursor:Cursor,now:i64)->Result<Value,Error>{
    let tx=db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    authenticate(&tx,cursor,token)?;
    tx.execute("DELETE FROM master_session_routes WHERE deadline<=?",[now])?;
    let mut items=vec![];
    {
        let mut q=tx.prepare("SELECT p.receipt_id,p.sealed,d.destination_digest,p.deadline
          FROM master_session_routes p JOIN master_case_reply_destinations d USING(receipt_id)
          JOIN dingtalk_integration_receipts r ON r.id=p.receipt_id
          JOIN dingtalk_integration_owners o ON o.robot_id=r.robot_id AND o.workspace_id=r.workspace_id
            AND o.generation=r.generation AND o.epoch=?3 AND o.state='connected'
          JOIN conversation_segments s ON s.id=r.segment_id AND s.deactivated_at IS NULL AND s.kind='direct' AND s.body_allowed=1
          JOIN master_bot_command_receipts b ON b.receipt_id=r.id AND b.destination_digest=d.destination_digest
          JOIN trusted_channel_identities a ON a.id=b.identity_id AND a.revision=b.identity_revision AND a.status='active'
          WHERE r.robot_id=?1 AND r.generation=?2 AND r.epoch<?3 AND r.conflicted_at_ms IS NULL
          AND EXISTS(SELECT 1 FROM master_case_delivery_intents i WHERE i.origin_receipt_id=r.id
            AND i.event IN ('accepted','task_numbered') AND NOT EXISTS(SELECT 1 FROM master_case_delivery_attempts t WHERE t.delivery_key=i.delivery_key))
          ORDER BY p.deadline LIMIT 64")?;
        let mut rows=q.query(params![cursor.robot,cursor.generation,cursor.epoch])?;
        while let Some(row)=rows.next()?{
            let (id,blob,target,until):(i64,Vec<u8>,String,i64)=(row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?);
            let Ok(plain)=crate::store::managed_credentials::host_protect(&blob,true) else{continue};
            let Ok((source,expiry,url))=serde_json::from_slice::<(i64,i64,String)>(&plain) else{continue};
            if id!=source || expiry!=until || expiry<=now || digest(url.as_bytes())!=target{continue}
            tx.execute("INSERT INTO master_reply_replays VALUES(?,?,?) ON CONFLICT(receipt_id) DO UPDATE SET epoch=excluded.epoch,observed_ms=excluded.observed_ms WHERE master_reply_replays.epoch<excluded.epoch",params![id,cursor.epoch,now])?;
            items.push(json!({"id":id,"sessionWebhook":url,"sessionWebhookExpiredTime":expiry,"digest":target}));
        }
    }
    tx.commit()?;
    Ok(json!(items))
}
pub(crate) fn case_reply(
    db: &mut Connection, fence: Option<&crate::store::conversation_recovery_fence::Fence>,
    token: &str, input: CaseReply, now: i64,
) -> Result<Value, Error> {
    let tx=db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    authenticate(&tx,input.cursor,token)?;
    let target: Option<(i64,i64,Option<String>,bool)> = tx.query_row(
        "SELECT b.message_id,r.received_at_ms,b.reply_scope_digest,v.application_key='local-managed-test-app'
         FROM master_case_reply_destinations d
         JOIN dingtalk_integration_receipts r ON r.id=d.receipt_id
         JOIN master_bot_command_receipts b ON b.receipt_id=r.id
         JOIN conversation_segments s ON s.id=r.segment_id AND s.deactivated_at IS NULL
         JOIN dingtalk_integration_owners o ON o.robot_id=r.robot_id AND o.generation=r.generation
             AND o.epoch=?4 AND o.workspace_id=r.workspace_id
         JOIN dingtalk_integration_robots v ON v.id=r.robot_id
         WHERE r.id=?1 AND r.robot_id=?2 AND r.generation=?3
           AND (r.epoch=?4 OR EXISTS(SELECT 1 FROM master_reply_replays z WHERE z.receipt_id=r.id AND z.epoch=?4))
           AND d.destination_digest=?5 AND b.destination_digest=d.destination_digest AND s.kind='direct' AND r.conflicted_at_ms IS NULL AND o.state='connected'",
        params![input.receipt_id,input.cursor.robot,input.cursor.generation,input.cursor.epoch,input.destination_digest],
        |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)),
    ).optional()?;
    let (original_message,_received,scope,local_fixture)=target.ok_or(Error::NotFound)?;
    if let Some((key,result))=input.result {
        if !matches!(result.as_str(),"channel_accepted" | "unknown" | "failed") || input.authorize.is_some() {
            return Err(Error::BadRequest("invalid case delivery result"));
        }
        let changed=tx.execute(
            "UPDATE master_case_delivery_attempts SET state=?3,finished_at=?4
             WHERE delivery_key=?1 AND state='dispatching' AND EXISTS (
               SELECT 1 FROM master_case_delivery_intents WHERE delivery_key=?1 AND origin_receipt_id=?2)",
            params![key,input.receipt_id,if result=="failed"{"unknown"}else{result.as_str()},now],
        )?;
        if changed!=1 {return Err(Error::Conflict("case delivery is no longer dispatching"));}
        let logical=format!("managed-bot:reply:case:{key}");
        tx.execute("UPDATE conversation_messages SET transmission=?2
            WHERE logical_key=?1 AND transmission='dispatching'",params![logical,(result!="failed").then_some(result.as_str())])?;
        tx.execute("INSERT INTO conversation_send_observations(message_id,generation,result,recorded_at)
            SELECT id,attempt_generation,?2,?3 FROM conversation_messages WHERE logical_key=?1",
            params![logical,result,now])?;
        crate::store::conversation_recovery_fence::Fence::commit(fence,tx,false)?;
        return Ok(json!({"state":result}));
    }
    let fixture=local_fixture && case_reply_fixture();
    let time=super::current_time_ms()?;
    if !fixture && !match scope {
        Some(scope)=>master_bot_commands::reply_scope_active(&tx,input.receipt_id,&scope,time)?,
        None=>master_bot_commands::direct_policy_default(time),
    } {
        return Err(Error::Forbidden("case reply audience is no longer authorized"));
    }
    let next: Option<(String,String,i64,String,String,Option<i64>)> = tx.query_row(
        "SELECT d.delivery_key,c.title,c.id,c.intake_key,d.event,t.task_id
         FROM master_case_delivery_intents d JOIN master_cases c ON c.id=d.case_id
         LEFT JOIN master_case_delivery_attempts a ON a.delivery_key=d.delivery_key
         LEFT JOIN checklist_case_tasks t ON t.case_id=c.id
         WHERE d.origin_receipt_id=?1 AND d.event IN ('accepted','task_numbered')
          -- Independent historical follow-ups already answer the current request.
          -- Never send a new receipt through the old request's callback.
          AND NOT EXISTS(SELECT 1 FROM shared_history_followups h WHERE h.case_id=d.case_id)
          AND ((?2 IS NULL AND a.delivery_key IS NULL) OR (d.delivery_key=?2 AND a.state='dispatching'))
          AND NOT EXISTS(SELECT 1 FROM master_case_delivery_intents prev
            LEFT JOIN master_case_delivery_attempts ack ON ack.delivery_key=prev.delivery_key
            WHERE prev.origin_receipt_id=d.origin_receipt_id AND prev.case_id=d.case_id
              AND prev.event='accepted' AND d.event='task_numbered' AND coalesce(ack.state,'')!='channel_accepted')
         ORDER BY c.id,CASE d.event WHEN 'accepted' THEN 0 ELSE 1 END LIMIT 1",
        params![input.receipt_id,input.authorize],
        |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?)),
    ).optional()?;
    let Some((key,title,id,intake,event,task_id))=next else {
        if input.authorize.is_none() && tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM master_bot_command_receipts WHERE receipt_id=?1 AND disposition IN ('no_action_feedback','case_project_clarification') AND delivery='pending')",
            [input.receipt_id],|r|r.get::<_,bool>(0))? {
            return Ok(json!({"state":"feedback"}));
        }
        let waiting:bool=tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM trusted_channel_intake_authority a JOIN master_intakes i USING(intake_key)
             WHERE a.receipt_id=?1 AND i.state IN ('received','running','reconcile'))",
            [input.receipt_id],|row|row.get(0),
        )?;
        return Ok(json!({"state":if waiting {"idle"} else {"settled"}}));
    };
    let actor: Option<(String,String)>=tx.query_row(
        "SELECT i.principal_id,i.workspace_id FROM master_intakes i
         JOIN trusted_channel_request_decisions d ON d.receipt_id=?1 AND d.result='accepted'
         JOIN trusted_channel_identities b ON b.id=d.identity_id AND b.revision=d.identity_revision
             AND b.principal_id=i.principal_id AND b.status='active'
         JOIN workspace_principals p ON p.id=b.principal_id AND p.active=1 AND p.kind='person'
         JOIN workbench_accounts a ON a.principal_id=p.id AND a.active=1
         JOIN dingtalk_integration_receipts r ON r.id=d.receipt_id
         JOIN conversation_segments s ON s.id=r.segment_id
          AND s.source_conversation=i.conversation_id AND s.app_id=i.app_id AND s.corp_id=i.corp_id
         JOIN conversation_messages m ON m.id=?2 AND m.sender_principal_id=i.principal_id AND m.segment_id=s.id AND m.content_state='available'
         WHERE i.intake_key=?3 AND i.workspace_id=r.workspace_id AND i.conflicted=0
           AND ?4<m.recorded_at+s.retention_seconds",
        params![input.receipt_id,original_message,intake,now],
        |r|Ok((r.get(0)?,r.get(1)?)),
    ).optional()?;
    let (actor,workspace)=actor.ok_or(Error::Forbidden("case reply audience is no longer authorized"))?;
    use crate::store::workspace_auth::require_workspace_permission as permit;
    permit(&tx,&actor,"task.create",&workspace,None,"workspace",&workspace)?;
    let uuid=crate::store::public_id(&tx,"case",id)?;
    let body = if event=="accepted" {
        if !crate::store::trusted_channel_identities::intake_authorized(&tx,&intake,now)? {
            return Err(Error::Forbidden("original intake is no longer authorized"));
        }
        if fixture { format!("已受理 #{id}｜{title}") } else {
            let rules=crate::store::intake_profiles::active(&tx,now)?;
            let inferred=crate::store::intake_profiles::infer_explicit_profile_from_text(&title)
                .and_then(|pid|rules.profile(&pid).map(|p|(pid,p.display_name.clone())));
            let known=if tx.query_row("SELECT EXISTS(SELECT 1 FROM master_turns WHERE intake_key=? AND reason='cases_accepted_skill_unavailable')",[&intake],|r|r.get::<_,bool>(0))?{
                "文档读取技能当前不可用，尚未读取正文。配置或授权恢复后，请沿此受理单补充原链接，无需重新提测。\n".to_owned()
            }else if let Some((_,ref name))=inferred {
                format!("已识别为「{name}」。")
            }else{String::new()};
            let ask=if task_id.is_some() {
                "已按本次指定项目建单。"
            } else if tx.query_row("SELECT EXISTS(SELECT 1 FROM master_case_project_questions WHERE case_id=? AND created_receipt_id=? AND selected_project IS NOT NULL)",params![id,input.receipt_id],|r|r.get::<_,bool>(0))? {
                "已记录指定项目，请补充测试目的和范围。"
            } else if inferred.is_some() {
                "请回复项目名称、关键词或项目 ID。"
            } else {
                "请回复归属项目，并说明本次测试目的（例如：快速探索走查、专项功能/缺陷验证、迭代系统回归或线上异常排查）。"
            };
            format!("受理单号：{uuid}\n{title}\n{known}{ask}\n补充材料可发 /material 资料 材料内容。")
        }
    } else {
        let task=task_id.ok_or(Error::NotFound)?;
        let task_uuid=crate::store::public_id(&tx,"task",task)?;
        let scope=crate::store::workspace_scope::task_scope(&tx,task)?.ok_or(Error::NotFound)?;
        let project=scope.delivery_project_id.as_deref().ok_or(Error::NotFound)?;
        if scope.workspace_id!=workspace {return Err(Error::NotFound);}
        permit(&tx,&actor,"task.create",&workspace,Some(project),"project",project)?;
        permit(&tx,&actor,"task.read",&workspace,Some(project),"task",&task.to_string())?;
        if tx.query_row("SELECT EXISTS(SELECT 1 FROM checklist_shared_tasks WHERE case_id=?1)",[id],|r|r.get::<_,bool>(0))? {
            format!("受理单号：{uuid}\n已关联任务 {task_uuid}，沿原派发继续。")
        }else{
            let rules=crate::store::intake_profiles::active(&tx,now)?;
            let basis=crate::store::intake_profiles::load_basis(&tx,id,&rules.rules_version)?;
            let vr=crate::store::intake_profiles::project_has_credentials(&tx,&workspace,project)?;
            let readiness=crate::store::intake_profiles::evaluate_readiness(&rules,&basis,vr);
            let hint=crate::store::intake_profiles::non_blocking_post_submit_hint(&readiness)
                .map(|h|format!("\n{h}")).unwrap_or_default();
            format!("受理单号：{uuid}\n已生成任务 {task_uuid}。{}{hint}",crate::store::delegation::summary(&tx,task,None,now)?)
        }
    };
    if input.authorize.is_some() { return Ok(json!({"state":"authorized"})); }
    tx.execute("INSERT INTO master_case_delivery_attempts VALUES(?1,'dispatching',?2,NULL)",params![key,now])?;
    let logical=format!("managed-bot:reply:case:{key}");
    tx.execute("INSERT INTO conversation_messages(segment_id,logical_key,direction,sender_name,recipient_name,
        recorded_at,business_state,reply_to,task_id,content_state,transmission,attempt_generation,sender_name_source)
        SELECT s.id,?2,'outbound',s.robot_name,m.sender_name,?3,'reply',m.id,?4,
             CASE WHEN s.body_allowed=1 THEN 'available' ELSE 'unavailable' END,'dispatching',1,'registered_robot'
        FROM conversation_messages m JOIN conversation_segments s ON s.id=m.segment_id WHERE m.id=?1",
        params![original_message,logical,now,if event=="task_numbered"{task_id}else{None}])?;
    tx.execute("INSERT INTO conversation_message_versions(message_id,revision,source_event,body,recorded_at)
        SELECT id,1,'recorded',?2,?3 FROM conversation_messages WHERE logical_key=?1 AND content_state='available'",
        params![logical,body,now])?;
    crate::store::conversation_recovery_fence::Fence::commit(fence,tx,false)?;
    Ok(json!({"key":key,"body":body}))
}
pub(crate) fn bot_reply(
    db: &mut Connection,
    fence: Option<&crate::store::conversation_recovery_fence::Fence>,
    token: &str,
    input: GenericReply,
    now: i64,
) -> Result<Value, Error> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    authenticate(&tx,input.cursor,token)?;
    struct Reply {
        workspace: String,
        conversation: String,
        kind: String,
        _received: i64,
        state: String,
        reply_body: Option<String>,
        answer_digest: Option<String>,
        question: Option<String>,
        identity_id: Option<i64>,
        identity_revision: Option<i64>,
        principal: Option<String>,
        scope: Option<String>,
        default_help: bool,
        project_prompt: bool,
        original_message: i64,
    }
    let reply = tx.query_row(
        "SELECT r.workspace_id,r.conversation_id,s.kind,r.received_at_ms,c.delivery,c.reply_body,c.answer_digest,
                CASE WHEN s.body_allowed=1 AND s.deactivated_at IS NULL AND m.content_state='available'
                    AND m.recorded_at+s.retention_seconds>?6 THEN v.body END,
                c.identity_id,c.identity_revision,c.principal_id,c.reply_scope_digest,
                c.disposition='default_help' AND s.deactivated_at IS NULL,c.message_id,c.disposition IN ('case_project_clarification','intent_summary')
         FROM master_bot_command_receipts c JOIN dingtalk_integration_receipts r ON r.id=c.receipt_id
         JOIN conversation_segments s ON s.id=r.segment_id
         JOIN conversation_messages m ON m.id=c.message_id AND m.segment_id=s.id
         JOIN dingtalk_integration_owners o ON o.robot_id=r.robot_id AND o.generation=r.generation
              AND o.epoch=r.epoch AND o.workspace_id=r.workspace_id AND o.state='connected'
         LEFT JOIN conversation_message_versions v ON v.message_id=m.id AND v.revision=1
         WHERE r.id=?1 AND r.robot_id=?2 AND r.generation=?3 AND r.epoch=?4 AND c.destination_digest=?5
           AND c.delivery IS NOT NULL AND r.conflicted_at_ms IS NULL",
        params![input.receipt_id,input.cursor.robot,input.cursor.generation,input.cursor.epoch,input.destination_digest,now],
        |r| Ok(Reply{workspace:r.get(0)?,conversation:r.get(1)?,kind:r.get(2)?,_received:r.get(3)?,
            state:r.get(4)?,reply_body:r.get(5)?,answer_digest:r.get(6)?,question:r.get(7)?,
            identity_id:r.get(8)?,identity_revision:r.get(9)?,principal:r.get(10)?,scope:r.get(11)?,
            default_help:r.get(12)?,original_message:r.get(13)?,project_prompt:r.get(14)?}),
    ).optional()?.ok_or(Error::NotFound)?;
    let reply_key=format!("managed-bot:reply:{}",input.receipt_id);
    if let Some(result)=input.result {
        if !matches!(result.as_str(),"channel_accepted" | "failed" | "unknown") || reply.state!="dispatching" {
            return Err(Error::Conflict("bot reply delivery state changed"));
        }
        tx.execute("UPDATE master_bot_command_receipts SET delivery=?2 WHERE receipt_id=?1",
            params![input.receipt_id,result])?;
        let transmission=(result!="failed").then_some(result.as_str());
        let observed=tx.execute(
            "UPDATE conversation_messages SET transmission=?2
             WHERE logical_key=?1 AND transmission='dispatching'",
            params![reply_key,transmission],
        )?;
        if observed==1 {
            tx.execute(
                "INSERT INTO conversation_send_observations(message_id,generation,result,recorded_at)
                 SELECT id,attempt_generation,?2,?3 FROM conversation_messages WHERE logical_key=?1",
                params![reply_key,result,now],
            )?;
        }
        crate::store::conversation_recovery_fence::Fence::commit(fence,tx,false)?;
        return Ok(json!({"state":result}));
    }
    if reply.state != "pending" { return Err(Error::Conflict("bot reply already claimed")); }
    let mut body = None;
    let scoped = match reply.scope {
        Some(scope) => master_bot_commands::reply_scope_active(&tx,input.receipt_id,&scope,super::current_time_ms()?)?,
        None => false,
    };
    if reply.default_help {
        body=reply.reply_body;
    } else if scoped {
        if let Some(question) = reply.question {
            if let Some(expected) = reply.answer_digest {
                let identity = tx.query_row(
                    "SELECT i.principal_id,i.id,i.revision FROM trusted_channel_identities i
                     JOIN workspace_principals p ON p.id=i.principal_id AND p.kind='person' AND p.active=1
                     JOIN workbench_accounts a ON a.principal_id=p.id AND a.active=1
                     WHERE i.id=?1 AND i.revision=?2 AND i.principal_id=?3 AND i.status='active' AND i.channel='dingtalk'",
                    params![reply.identity_id,reply.identity_revision,reply.principal],
                    |row| Ok(crate::store::trusted_channel_identities::Authentication {
                        principal:row.get(0)?,identity_id:row.get(1)?,revision:row.get(2)?,
                    }),
                ).optional()?;
                if reply.identity_id.is_none() || identity.is_some() {
                    let answer = master_bot_commands::answer(&tx,&reply.workspace,&reply.conversation,&reply.kind,
                        identity.as_ref(),master_bot_commands::split_command(&question).1.unwrap_or(""))?;
                    if digest(answer.as_bytes()) == expected { body=Some(answer); }
                }
            } else if reply.project_prompt {
                let current:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM trusted_channel_identities i
                    JOIN workbench_accounts a ON a.principal_id=i.principal_id AND a.active=1
                    JOIN workspace_principals p ON p.id=i.principal_id AND p.active=1
                    WHERE i.id=?1 AND i.revision=?2 AND i.principal_id=?3 AND i.status='active')",
                    params![reply.identity_id,reply.identity_revision,reply.principal],|row|row.get(0))?;
                let linked:Option<i64>=tx.query_row("SELECT task_id FROM conversation_messages WHERE id=?",[reply.original_message],|r|r.get(0))?;
                let allowed=if let Some(task)=linked && crate::store::master_case_planning::summary(&tx,task)?.is_some(){
                    crate::store::workspace_scope::task_scope(&tx,task)?.is_some_and(|scope|scope.workspace_id==reply.workspace &&
                      crate::store::workspace_auth::require_workspace_permission(&tx,reply.principal.as_deref().unwrap_or_default(),
                        "task.read",&reply.workspace,scope.delivery_project_id.as_deref(),"task",&task.to_string()).is_ok())
                }else{true};
                if current && allowed && let Some(principal)=reply.principal.as_deref()
                    && crate::store::master_intents::disclose(&tx,input.receipt_id,principal,&reply.workspace,now)?
                    && crate::store::checklist_reply::disclose(&tx,input.receipt_id,principal,&reply.workspace,now)?
                    && crate::store::master_case_project_questions::can_disclose(&tx,input.receipt_id,principal,&reply.workspace,now)?
                {
                    body=reply.reply_body;
                }
            } else { body=reply.reply_body; }
        }
    }
    let Some(body) = body else {
        tx.execute("UPDATE master_bot_command_receipts SET delivery='revoked' WHERE receipt_id=?1",[input.receipt_id])?;
        tx.commit()?;
        return Err(Error::Forbidden("bot reply is no longer authorized"));
    };
    let archived=tx.execute(
        "INSERT INTO conversation_messages(segment_id,logical_key,direction,sender_name,recipient_name,
         recorded_at,business_state,reply_to,task_id,content_state,transmission,attempt_generation,sender_name_source)
         SELECT s.id,?2,'outbound',s.robot_name,m.sender_name,?3,'reply',m.id,m.task_id,
                CASE WHEN s.body_allowed=1 THEN 'available' ELSE 'unavailable' END,'dispatching',1,'registered_robot'
         FROM conversation_messages m JOIN conversation_segments s ON s.id=m.segment_id WHERE m.id=?1",
        params![reply.original_message,reply_key,now],
    )?;
    if archived!=1 { return Err(Error::Conflict("original reply conversation changed")); }
    tx.execute(
        "INSERT INTO conversation_message_versions(message_id,revision,source_event,body,recorded_at)
         SELECT id,1,'recorded',?2,?3 FROM conversation_messages WHERE logical_key=?1 AND content_state='available'",
        params![reply_key,body,now],
    )?;
    let card=if reply.project_prompt && input.card_supported {
        crate::store::master_case_project_cards::issue(&tx,input.receipt_id,&body)?
    } else {None};
    tx.execute("UPDATE master_bot_command_receipts SET delivery='dispatching' WHERE receipt_id=?1",[input.receipt_id])?;
    crate::store::conversation_recovery_fence::Fence::commit(fence,tx,false)?;
    Ok(json!({"body":body,"card":card}))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Completion {
    cursor:Cursor,
    take:Option<i64>,
    outcome:Option<(i64,String,Option<String>)>,
}
pub(super) fn completion(db:&mut Connection,fence:Option<&crate::store::conversation_recovery_fence::Fence>,
    token:&str,request:Completion,now:i64)->Result<Value,Error>{
    let cursor=request.cursor;
    let tx=db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    authenticate(&tx,cursor,token)?;
    if let Some((task,state,reference))=request.outcome {
        if !matches!(state.as_str(),"channel_accepted"|"unknown"|"failed") ||
             (state=="channel_accepted" && !reference.as_deref().is_some_and(|s|valid_text(s,512))){return Err(Error::BadRequest("invalid notification result"))}
        let id:i64=tx.query_row("UPDATE browser_report_deliveries SET state=?5,finished=?6,reference_digest=?7
            WHERE task_id=?1 AND robot=?2 AND generation=?3 AND epoch=?4 AND state='dispatching' RETURNING message_id",
            params![task,cursor.robot,cursor.generation,cursor.epoch,state,now,reference.map(|r|digest(r.as_bytes()))],|r|r.get(0))
            .optional()?.ok_or(Error::Conflict("delivery already recorded"))?;
        tx.execute("UPDATE conversation_messages SET transmission=?2 WHERE id=?1 AND transmission='dispatching'",
            params![id,(state!="failed").then_some(state.as_str())])?;
        tx.execute("INSERT INTO conversation_send_observations(message_id,generation,result,recorded_at) VALUES(?1,1,?2,?3)",params![id,state,now])?;
        crate::store::conversation_recovery_fence::Fence::commit(fence,tx,false)?;
        return Ok(json!({"state":state}))
    }
    // Rebind a durable direct-channel identity to the currently connected owner.
    // Never reuse an old session URL, inbound epoch or a conversation supplied by a model.
    let row=tx.query_row("SELECT e.task_id,e.case_id,i.workspace_id,i.principal_id,i.sender_staff_id,i.conversation_id,
         i.app_id,i.corp_id,cfg.display_name,m.sender_name,e.summary
      FROM master_case_completions e JOIN master_cases c ON c.id=e.case_id AND c.version=e.case_version
      JOIN browser_assessments v ON v.attempt_id=e.attempt_id AND v.decision='report' AND v.report=e.summary
      JOIN master_intakes i ON i.intake_key=c.intake_key AND i.conflicted=0
      JOIN trusted_channel_intake_authority ia ON ia.intake_key=i.intake_key
      JOIN trusted_channel_request_decisions d ON d.receipt_id=ia.receipt_id AND d.result='accepted' AND d.intent='test' AND d.principal_id=i.principal_id
      JOIN trusted_channel_identities a ON a.id=d.identity_id AND a.revision=d.identity_revision AND a.status='active' AND a.principal_id=i.principal_id
      JOIN workspace_principals p ON p.id=i.principal_id AND p.active=1 AND p.kind='person'
      JOIN workbench_accounts u ON u.principal_id=p.id AND u.active=1
      JOIN dingtalk_integration_receipts r ON r.id=d.receipt_id AND r.conflicted_at_ms IS NULL AND r.workspace_id=i.workspace_id
      JOIN dingtalk_integration_owners o ON o.robot_id=r.robot_id AND o.workspace_id=i.workspace_id AND o.state='connected'
      JOIN dingtalk_integration_configs cfg ON cfg.workspace_id=i.workspace_id AND cfg.robot_id=o.robot_id
      JOIN dingtalk_integration_robots z ON z.id=o.robot_id AND z.application_key=i.app_id
         AND ((z.robot_code=i.app_id AND z.corp_id=i.corp_id) OR z.corp_id='workspace-managed')
         AND EXISTS(SELECT 1 FROM dingtalk_managed_robot_identities ri WHERE ri.application_key=i.app_id AND ri.corp_id=i.corp_id)
      JOIN conversation_segments s ON s.id=i.original_segment_id AND s.id=r.segment_id AND s.workspace_id=i.workspace_id
         AND s.source_conversation=i.conversation_id AND s.kind='direct' AND s.body_allowed=1 AND s.app_id=i.app_id AND s.corp_id=i.corp_id
      JOIN master_bot_command_receipts b ON b.receipt_id=r.id AND b.identity_id=a.id AND b.identity_revision=a.revision
      JOIN conversation_messages m ON m.id=b.message_id AND m.segment_id=s.id AND m.sender_principal_id=i.principal_id AND m.content_state='available'
      WHERE o.robot_id=?1 AND o.generation=?2 AND o.epoch=?3 AND ?4<m.recorded_at+s.retention_seconds
        AND (?5 IS NULL OR e.task_id=?5)
        AND NOT EXISTS(SELECT 1 FROM browser_report_deliveries WHERE task_id=e.task_id)
      ORDER BY e.created_at LIMIT 1",params![cursor.robot,cursor.generation,cursor.epoch,now,request.take],
      |r|Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?,r.get::<_,String>(4)?,
           r.get::<_,String>(5)?,r.get::<_,String>(6)?,r.get::<_,String>(7)?,r.get::<_,String>(8)?,r.get::<_,String>(9)?,r.get::<_,String>(10)?))).optional()?;
    let Some((task,case,ws,actor,staff,chat,app,corp,robot,sender,raw))=row else{return Ok(Value::Null)};
    let scope=crate::store::workspace_scope::task_scope(&tx,task)?.ok_or(Error::NotFound)?;
    let project=scope.delivery_project_id.as_deref().ok_or(Error::NotFound)?;
    if scope.workspace_id!=ws || !valid_text(&staff,128){return Err(Error::Forbidden("recipient unavailable"))}
    use crate::store::workspace_auth::require_workspace_permission as permit;
    permit(&tx,&actor,"task.read",&ws,Some(project),"task",&task.to_string())?;
    permit(&tx,&actor,"task.create",&ws,Some(project),"project",project)?;
    if request.take.is_none(){return Ok(json!({"task":task}))}
    let current:Option<i64>=tx.query_row("SELECT s.id FROM conversation_segments s JOIN dingtalk_managed_segments m ON m.segment_id=s.id
         WHERE m.robot_id=?1 AND m.generation=?2 AND s.corp_id=?3 AND s.source_conversation=?4 AND s.app_id=?5
           AND s.kind='direct' AND s.workspace_id=?6 AND s.deactivated_at IS NULL AND s.body_allowed=1",
        params![cursor.robot,cursor.generation,corp,chat,app,ws],|r|r.get(0)).optional()?;
    let segment=if let Some(id)=current{id}else{
        tx.execute("INSERT INTO conversation_segments(app_id,corp_id,source_conversation,binding_version,workspace_id,
                  display_name,kind,robot_name,retention_seconds,body_allowed)
                 SELECT ?1,?2,?3,coalesce(max(binding_version),0)+1,?4,'钉钉单聊','direct',?5,?6,1
                 FROM conversation_segments WHERE app_id=?1 AND corp_id=?2 AND source_conversation=?3",
            params![app,corp,chat,ws,robot,super::super::CONVERSATION_RETENTION_SECONDS])?;
        let id=tx.last_insert_rowid();
        tx.execute("INSERT INTO dingtalk_managed_segments VALUES(?1,?2,?3)",params![cursor.robot,cursor.generation,id])?;
        id
    };
    let report:Value=serde_json::from_str(&raw)?;
    let body=format!("受理单号：{}\n任务 {} 已结案。\n只读探索已核对 {} 项，{}。未执行写操作或跨角色验证。详细报告见工作台任务详情。",crate::store::public_id(&tx,"case",case)?,crate::store::public_id(&tx,"task",task)?,report["verified"],match report["outcome"].as_str(){Some("passed")=>"本次范围通过",Some("failed")=>"发现缺陷",_=>"结论不确定"});
    tx.execute("INSERT INTO conversation_messages(segment_id,logical_key,direction,sender_name,recipient_name,
         recorded_at,business_state,task_id,content_state,transmission,attempt_generation,sender_name_source)
         VALUES(?1,?2,'outbound',?3,?4,?5,'reply',?6,'available','dispatching',1,'registered_robot')",
         params![segment,format!("managed-bot:reply:browser:{task}"),robot,sender,now,task])?;
    let message=tx.last_insert_rowid();
    tx.execute("INSERT INTO conversation_message_versions(message_id,revision,source_event,body,recorded_at) VALUES(?,1,'recorded',?,?)",params![message,body,now])?;
    tx.execute("INSERT INTO browser_report_deliveries VALUES(?,?,?,?,?,'dispatching',?,NULL,NULL)",params![task,message,cursor.robot,cursor.generation,cursor.epoch,now])?;
    crate::store::conversation_recovery_fence::Fence::commit(fence,tx,false)?;
    Ok(json!({"task":task,"body":body,"recipient":staff,"app":app}))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AssistNotify {
    cursor: Cursor,
    take: Option<(String, i64)>,
    outcome: Option<(String, i64, String, Option<String>)>,
}

/// Master v1.2 Gap D: Proactive DingTalk original-conversation delivery for active runtime assists
/// (`pending` / `interrupted`), rebinding durable direct-channel identity with at-most-once
/// deduplication per `(assist_id, assist_version)` and full conversation archival.
pub(super) fn assist_notify(
    db: &mut Connection,
    fence: Option<&crate::store::conversation_recovery_fence::Fence>,
    token: &str,
    request: AssistNotify,
    now: i64,
) -> Result<Value, Error> {
    let cursor = request.cursor;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    authenticate(&tx, cursor, token)?;
    if let Some((assist_id, assist_version, state, reference)) = request.outcome {
        if !matches!(state.as_str(), "channel_accepted" | "unknown" | "failed")
            || (state == "channel_accepted"
                && !reference.as_deref().is_some_and(|s| valid_text(s, 512)))
        {
            return Err(Error::BadRequest("invalid assist notification result"));
        }
        let id: i64 = tx
            .query_row(
                "UPDATE runtime_assist_dingtalk_deliveries
                 SET state=?6, finished=?7, reference_digest=?8
                 WHERE assist_id=?1 AND assist_version=?2 AND robot=?3 AND generation=?4 AND epoch=?5
                   AND state='dispatching'
                 RETURNING message_id",
                params![
                    assist_id,
                    assist_version,
                    cursor.robot,
                    cursor.generation,
                    cursor.epoch,
                    state,
                    now,
                    reference.map(|r| digest(r.as_bytes()))
                ],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(Error::Conflict("assist notification delivery already recorded"))?;
        tx.execute(
            "UPDATE conversation_messages SET transmission=?2 WHERE id=?1 AND transmission='dispatching'",
            params![id, (state != "failed").then_some(state.as_str())],
        )?;
        tx.execute(
            "INSERT INTO conversation_send_observations(message_id,generation,result,recorded_at) VALUES(?1,1,?2,?3)",
            params![id, state, now],
        )?;
        crate::store::conversation_recovery_fence::Fence::commit(fence, tx, false)?;
        return Ok(json!({"state": state}));
    }

    let (take_id, take_ver) = match request.take.as_ref() {
        Some((aid, ver)) => (Some(aid.as_str()), Some(*ver)),
        None => (None, None),
    };
    let row = tx
        .query_row(
            "SELECT ra.id, ra.version, ra.task_id, i.workspace_id, i.principal_id, i.sender_staff_id,
                    i.conversation_id, i.app_id, i.corp_id, cfg.display_name, m.sender_name
             FROM runtime_assist_requests ra
             JOIN task_effective_projection ep ON ep.task_id = ra.task_id
               AND ep.effective_status NOT IN ('completed','cancelled','closed','failed','suspended')
             JOIN master_case_main_tasks mct ON mct.task_id = ra.task_id
             JOIN master_cases c ON c.id = mct.case_id
             JOIN master_intakes i ON i.intake_key = c.intake_key AND i.conflicted = 0
             JOIN trusted_channel_intake_authority ia ON ia.intake_key = i.intake_key
             JOIN trusted_channel_request_decisions d ON d.receipt_id = ia.receipt_id
               AND d.result = 'accepted' AND d.intent = 'test' AND d.principal_id = i.principal_id
             JOIN trusted_channel_identities a ON a.id = d.identity_id AND a.revision = d.identity_revision
               AND a.status = 'active' AND a.principal_id = i.principal_id
             JOIN workspace_principals p ON p.id = i.principal_id AND p.active = 1 AND p.kind = 'person'
             JOIN workbench_accounts u ON u.principal_id = p.id AND u.active = 1
             JOIN dingtalk_integration_receipts r ON r.id = d.receipt_id AND r.conflicted_at_ms IS NULL
               AND r.workspace_id = i.workspace_id
             JOIN dingtalk_integration_owners o ON o.robot_id = r.robot_id AND o.workspace_id = i.workspace_id
               AND o.state = 'connected'
             JOIN dingtalk_integration_configs cfg ON cfg.workspace_id = i.workspace_id AND cfg.robot_id = o.robot_id
             JOIN dingtalk_integration_robots z ON z.id = o.robot_id AND z.application_key = i.app_id
               AND ((z.robot_code = i.app_id AND z.corp_id = i.corp_id) OR z.corp_id = 'workspace-managed')
               AND EXISTS(SELECT 1 FROM dingtalk_managed_robot_identities ri WHERE ri.application_key = i.app_id AND ri.corp_id = i.corp_id)
             JOIN conversation_segments s ON s.id = i.original_segment_id AND s.id = r.segment_id
               AND s.workspace_id = i.workspace_id AND s.source_conversation = i.conversation_id
               AND s.kind = 'direct' AND s.body_allowed = 1 AND s.app_id = i.app_id AND s.corp_id = i.corp_id
             JOIN master_bot_command_receipts b ON b.receipt_id = r.id
               AND b.identity_id = a.id AND b.identity_revision = a.revision
             JOIN conversation_messages m ON m.id = b.message_id AND m.segment_id = s.id
               AND m.sender_principal_id = i.principal_id AND m.content_state = 'available'
             WHERE o.robot_id = ?1 AND o.generation = ?2 AND o.epoch = ?3
               AND ?4 < m.recorded_at + s.retention_seconds
               AND ra.workspace_id = i.workspace_id
               AND (ra.state IN ('pending', 'interrupted') OR (ra.state='closed' AND ra.activity_id='worker_load_diagnostic'
                    AND ra.target_origin='specus://worker-load' AND EXISTS(
                      SELECT 1 FROM attempts a JOIN tasks t ON t.id=a.task_id
                      JOIN master_case_activity_workers x ON x.task_id=t.id JOIN master_planning_work w ON w.id=x.work_id
                      WHERE a.id=ra.source_attempt_id AND a.load_failure IS NOT NULL AND a.status='blocked'
                      AND t.status='blocked' AND w.task_id=ra.task_id
                      AND NOT EXISTS(SELECT 1 FROM master_case_activity_workers y JOIN tasks newer ON newer.id=y.task_id
                        WHERE y.work_id=x.work_id AND y.task_id>t.id AND CASE WHEN json_valid(newer.expectation) AND json_valid(t.expectation)
                        THEN json_extract(newer.expectation,'$.shared_context.scope')=json_extract(t.expectation,'$.shared_context.scope')
                        ELSE 0 END))))
               AND (?5 IS NULL OR (ra.id = ?5 AND ra.version = ?6))
               AND NOT EXISTS(
                   SELECT 1 FROM runtime_assist_dingtalk_deliveries del
                   WHERE del.assist_id = ra.id AND del.assist_version = ra.version
               )
             ORDER BY ra.updated_at ASC
             LIMIT 1",
            params![cursor.robot, cursor.generation, cursor.epoch, now, take_id, take_ver],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, String>(7)?,
                    r.get::<_, String>(8)?,
                    r.get::<_, String>(9)?,
                    r.get::<_, String>(10)?,
                ))
            },
        )
        .optional()?;
    let Some((assist_id, assist_version, task_id, ws, actor, staff, chat, app, corp, robot, sender)) =
        row
    else {
        return Ok(Value::Null);
    };
    let scope = crate::store::workspace_scope::task_scope(&tx, task_id)?.ok_or(Error::NotFound)?;
    if scope.workspace_id != ws || !valid_text(&staff, 128) {
        return Err(Error::Forbidden("recipient unavailable"));
    }
    crate::store::workspace_auth::require_workspace_permission(
        &tx,
        &actor,
        "task.read",
        &ws,
        scope.delivery_project_id.as_deref(),
        "task",
        &task_id.to_string(),
    )?;
    if request.take.is_none() {
        return Ok(json!({
            "assist_id": assist_id,
            "assist_version": assist_version,
            "task": task_id,
        }));
    }

    let current: Option<i64> = tx
        .query_row(
            "SELECT s.id FROM conversation_segments s JOIN dingtalk_managed_segments m ON m.segment_id = s.id
             WHERE m.robot_id = ?1 AND m.generation = ?2 AND s.corp_id = ?3 AND s.source_conversation = ?4
               AND s.app_id = ?5 AND s.kind = 'direct' AND s.workspace_id = ?6
               AND s.deactivated_at IS NULL AND s.body_allowed = 1",
            params![cursor.robot, cursor.generation, corp, chat, app, ws],
            |r| r.get(0),
        )
        .optional()?;
    let segment = if let Some(id) = current {
        id
    } else {
        tx.execute(
            "INSERT INTO conversation_segments(app_id,corp_id,source_conversation,binding_version,workspace_id,
              display_name,kind,robot_name,retention_seconds,body_allowed)
             SELECT ?1,?2,?3,coalesce(max(binding_version),0)+1,?4,'钉钉单聊','direct',?5,?6,1
             FROM conversation_segments WHERE app_id=?1 AND corp_id=?2 AND source_conversation=?3",
            params![
                app,
                corp,
                chat,
                ws,
                robot,
                super::super::CONVERSATION_RETENTION_SECONDS
            ],
        )?;
        let id = tx.last_insert_rowid();
        tx.execute(
            "INSERT INTO dingtalk_managed_segments VALUES(?1,?2,?3)",
            params![cursor.robot, cursor.generation, id],
        )?;
        id
    };

    let item = crate::store::master_assist_bridge::load_assist_item(&tx, &assist_id)?
        .ok_or(Error::NotFound)?;
    let body = crate::store::master_assist_bridge::format_assist_notification_body(&item);

    tx.execute(
        "INSERT INTO conversation_messages(segment_id,logical_key,direction,sender_name,recipient_name,
          recorded_at,business_state,task_id,content_state,transmission,attempt_generation,sender_name_source)
         VALUES(?1,?2,'outbound',?3,?4,?5,'reply',?6,'available','dispatching',1,'registered_robot')",
        params![
            segment,
            format!("managed-bot:assist:{assist_id}:v{assist_version}"),
            robot,
            sender,
            now,
            task_id
        ],
    )?;
    let message = tx.last_insert_rowid();
    tx.execute(
        "INSERT INTO conversation_message_versions(message_id,revision,source_event,body,recorded_at)
         VALUES(?1,1,'recorded',?2,?3)",
        params![message, body, now],
    )?;
    tx.execute(
        "INSERT INTO runtime_assist_dingtalk_deliveries(
            assist_id, assist_version, task_id, message_id, robot, generation, epoch, state, started
         ) VALUES(?1,?2,?3,?4,?5,?6,?7,'dispatching',?8)",
        params![
            assist_id,
            assist_version,
            task_id,
            message,
            cursor.robot,
            cursor.generation,
            cursor.epoch,
            now
        ],
    )?;
    crate::store::conversation_recovery_fence::Fence::commit(fence, tx, false)?;
    Ok(json!({
        "assist_id": assist_id,
        "assist_version": assist_version,
        "task": task_id,
        "body": body,
        "recipient": staff,
        "app": app,
    }))
}
