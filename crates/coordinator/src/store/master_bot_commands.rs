use super::{Error, trusted_channel_identities::Authentication, valid_text, workspace_auth};
use crate::evidence::digest;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::HashSet, env, fs::File, io::Read, path::{Path, PathBuf}};

const DEFAULT: &str = include_str!("master_bot_commands.json");
const NO_SOURCE: &str = "暂未找到当前会话可披露且能核验的依据。请说明问题涉及的测试主题或 SPECUS 功能。";

#[derive(Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct Config {
    pub version: i64,
    commands: Vec<Command>,
}

#[derive(Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct Command {
    pub id: String,
    aliases: Vec<String>,
    enabled: bool,
    contexts: Vec<String>,
    parameters: String,
    usage: String,
    example: String,
    description: String,
}

fn bounded_read(setting: &str) -> Option<Vec<u8>> {
    bounded_file(&PathBuf::from(env::var_os(setting)?))
}

fn vault_file(name: &str) -> Option<Vec<u8>> {
    let root = PathBuf::from(env::var_os("COORDINATOR_MANAGED_DINGTALK_VAULT_DIR")?);
    if !root.is_absolute() { return None; }
    bounded_file(&root.join(name))
}

fn bounded_file(path: &Path) -> Option<Vec<u8>> {
    let file = File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(65537).read_to_end(&mut bytes).ok()?;
    (bytes.len() <= 65536).then_some(bytes)
}

fn parse(bytes: &[u8]) -> Result<Config, &'static str> {
    let config: Config = serde_json::from_slice(bytes).map_err(|_| "invalid_json")?;
    if config.version < 1 || config.commands.is_empty() {
        return Err("invalid_version_or_empty_commands");
    }
    let mut ids = HashSet::new();
    let mut aliases = HashSet::new();
    for command in &config.commands {
        let expected = match command.id.as_str() {
            "test" | "chat" => "text",
            "answer" => "question_material",
            "material" => "material",
            "status" => "case",
            "assist" => "assist",
            _ => return Err("unknown_handler"),
        };
        if !ids.insert(command.id.as_str()) || command.parameters != expected || command.aliases.is_empty() || command.aliases.len() > 8
            || !valid_text(&command.usage, 200) || !valid_text(&command.example, 200)
            || !valid_text(&command.description, 200)
        {
            return Err("invalid_command");
        }
        let mut contexts = HashSet::new();
        if command.contexts.is_empty() || command.contexts.iter().any(|value| {
            !matches!(value.as_str(), "direct" | "group_mention") || !contexts.insert(value)
        }) {
            return Err("invalid_context");
        }
        for alias in &command.aliases {
            let valid = alias.strip_prefix('/').is_some_and(|value| {
                !value.is_empty() && value.len() <= 32
                    && value.as_bytes()[0].is_ascii_lowercase()
                    && value.bytes().all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == b'-')
            });
            if !valid || !aliases.insert(alias.as_str()) {
                return Err("invalid_or_duplicate_alias");
            }
        }
        let example_alias = command.example.split_whitespace().next();
        let usage_alias = command.usage.split_whitespace().next();
        if !command.aliases.iter().any(|a| Some(a.as_str()) == usage_alias)
            || !command.aliases.iter().any(|a| Some(a.as_str()) == example_alias)
            || !command.arguments_valid(split_command(&command.example).1)
        {
            return Err("invalid_usage_or_example");
        }
    }
    Ok(config)
}

pub(super) fn load(db: &Connection, now: i64) -> Result<Config, Error> {
    let stored: Option<String> = db.query_row(
        "SELECT payload FROM master_bot_command_config WHERE singleton=1",
        [], |row| row.get(0),
    ).optional()?;
    let default_config = parse(DEFAULT.as_bytes()).map_err(Error::Conflict)?;
    let (previous_owned, config) = match stored {
        Some(raw) => match parse(raw.as_bytes()) {
            Ok(parsed) if parsed.version >= default_config.version => (raw, parsed),
            _ => {
                save(db, default_config.version, DEFAULT, now)?;
                (DEFAULT.to_owned(), default_config)
            }
        },
        None => {
            save(db, default_config.version, DEFAULT, now)?;
            (DEFAULT.to_owned(), default_config)
        }
    };
    let previous = previous_owned.as_str();
    const SETTING: &str = "COORDINATOR_BOT_COMMAND_CONFIG";
    let bytes = if env::var_os(SETTING).is_some() { bounded_read(SETTING) }
        else { vault_file("master-bot-commands.json") };
    if bytes.is_none() && env::var_os(SETTING).is_none() { return Ok(config); }
    if bytes.as_deref() == Some(previous.as_bytes()) { return Ok(config); }
    let candidate = bytes.as_deref().ok_or("config_unreadable_or_oversized").and_then(|bytes| {
        let next = parse(bytes)?;
        if next != config && next.version <= config.version { return Err("config_version_not_newer"); }
        Ok(next)
    });
    match candidate {
        Ok(next) if next == config => Ok(config),
        Ok(next) => {
            let bytes = bytes.as_deref().ok_or(Error::Conflict("missing validated config"))?;
            let payload = std::str::from_utf8(bytes).map_err(|_| Error::Conflict("invalid config encoding"))?;
            save(db, next.version, payload, now)?;
            Ok(next)
        }
        Err(reason) => {
            let fingerprint = digest(bytes.as_deref().unwrap_or(b"unreadable"));
            db.execute(
                "INSERT OR IGNORE INTO master_bot_command_errors VALUES(?1,?2,?3)",
                params![fingerprint, reason, now],
            )?;
            Ok(config)
        }
    }
}

fn save(db: &Connection, version: i64, payload: &str, now: i64) -> Result<(), Error> {
    db.execute(
        "INSERT INTO master_bot_command_config VALUES(1,?1,?2,?3)
         ON CONFLICT(singleton) DO UPDATE SET version=excluded.version,
           payload=excluded.payload,applied_at_ms=excluded.applied_at_ms",
        params![version, payload, now],
    )?;
    Ok(())
}

pub(super) fn split_command(body: &str) -> (&str, Option<&str>) {
    let mut pieces = body.trim().splitn(2, char::is_whitespace);
    (pieces.next().unwrap_or(""), pieces.next().map(str::trim).filter(|value| !value.is_empty()))
}

pub(super) fn natural_test_objective(body: &str) -> Option<&str> {
    let body = body.trim();
    // Only recognize direct requests with one apparent objective. Leave continuations
    // and messages that require splitting to their existing routes.
    // Keep the exploration intent and URL query/fragment in the original objective.
    if let Some(target)=body.strip_prefix("请探索测试 ") {
        let target=target.trim();
        let url=target.strip_prefix("https://").or_else(||target.strip_prefix("http://"));
        let single_url=url.is_some_and(|rest|!rest.starts_with(['/', '?', '#']) && !rest.is_empty()
            && !rest.contains(char::is_whitespace) && !rest.contains("://"));
        return (!target.is_empty() && body.len()<=8192 && !body.contains(['\n','\r','；',';','？','，'])
            && !["继续","续办","补充","以及","另外","同时"].iter().any(|word|target.contains(word))
            && (single_url || !target.contains(['?','#']))).then_some(body);
    }
    if body.contains(['\n', '\r', '；', ';', '?', '？', '#'])
        || ["继续", "续办", "补充", "以及", "另外", "同时"].iter().any(|word| body.contains(word))
    {
        return None;
    }
    [
        "请帮我测试", "请帮我测一下", "帮我测试", "帮我测一下", "请测试", "请测一下",
        "请验证",
    ]
    .iter()
    .find_map(|prefix| body.strip_prefix(prefix))
    .map(|objective| objective.trim().trim_end_matches(['。', '！', '!']).trim())
    .filter(|objective| {
        !objective.is_empty() && objective.len() <= 8192
            && !["一下", "一下吧", "吧", "下"].contains(objective)
    })
}

impl Config {
    pub fn find(&self, token: &str) -> Option<&Command> {
        self.commands.iter().find(|command| command.aliases.iter().any(|alias| alias == token))
    }

    pub fn natural_test(&self, context: &str) -> Option<&Command> {
        self.commands.iter().find(|command| command.id == "test" && command.applies(context))
    }

    pub fn help(&self, context: &str, unknown: bool) -> String {
        let mut lines = vec![if unknown { "该命令当前不可用。".to_owned() } else { "机器人命令".to_owned() }];
        for command in self.commands.iter().filter(|command| command.applies(context)) {
            lines.push(format!("{} · {} · {}", command.aliases.join("、"), command.usage, command.description));
        }
        if lines.len() == 1 { lines.push("当前会话没有已启用命令。".to_owned()); }
        lines.join("\n")
    }
}

impl Command {
    pub fn applies(&self, context: &str) -> bool {
        self.enabled && self.contexts.iter().any(|value| value == context)
    }

    pub fn usage(&self) -> String {
        format!("用法 {}\n例如 {}", self.usage, self.example)
    }

    pub fn intent(&self) -> Option<&'static str> {
        match self.id.as_str() {
            "test" => Some("test"),
            "answer" => Some("clarify"),
            "material" => Some("material"),
            "status" => Some("query"),
            "assist" => Some("assist"),
            _ => None,
        }
    }

    pub fn arguments_valid(&self, argument: Option<&str>) -> bool {
        if self.parameters == "case" {
            // v1.2 Gap A: `/status` accepts omitted arg (recent items) or any bounded query token/ref.
            return argument.is_none_or(|a| a.chars().count() <= 200);
        }
        if self.parameters == "assist" {
            // v1.2 Gap D: `/assist` accepts omitted arg (list pending) or bounded task/action instructions.
            return argument.is_none_or(|a| a.chars().count() <= 1000);
        }
        let Some(argument) = argument else { return false; };
        match self.parameters.as_str() {
            "text" => true,
            "material" if argument.starts_with("资料 ") => !argument.trim_start_matches("资料 ").trim().is_empty(),
            "material" if argument.starts_with("case ") => {
                let mut fields = argument.splitn(5, ' ');
                fields.next();
                fields.next().and_then(|value| value.strip_prefix('#')).is_some_and(positive)
                    && fields.next().is_some_and(positive)
                    && fields.next().is_some_and(|value| !value.is_empty())
                    && fields.next().is_some_and(|value| !value.trim().is_empty())
            }
            "material" | "question_material" => {
                let mut fields = argument.splitn(4, ' ');
                fields.next().is_some_and(positive) && fields.next().is_some_and(positive)
                    && fields.next().is_some_and(|value| !value.is_empty())
                    && fields.next().is_some_and(|value| !value.trim().is_empty())
            }
            _ => false,
        }
    }
}

fn positive(value: &str) -> bool {
    value.parse::<i64>().is_ok_and(|value| value > 0)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Excerpt {
    workspace: String,
    principal: String,
    conversation: String,
    source_id: i64,
    index_revision: i64,
    source_version: String,
    topic: String,
    phrases: Vec<String>,
    body: String,
    sha256: String,
}

pub(super) fn answer(
    db: &Connection, workspace: &str, conversation: &str, kind: &str,
    actor: Option<&Authentication>, question: &str,
) -> Result<String, Error> {
    let Some(actor) = actor.filter(|_| kind == "direct") else { return Ok(NO_SOURCE.to_owned()); };
    let Some(mut excerpts) = bounded_read("COORDINATOR_BOT_KNOWLEDGE_EXCERPTS")
        .or_else(|| vault_file("master-bot-knowledge-excerpts.json"))
        .and_then(|bytes| serde_json::from_slice::<Vec<Excerpt>>(&bytes).ok())
    else { return Ok(NO_SOURCE.to_owned()); };
    let question = question.to_lowercase();
    let preferred = if question.contains("specus") { "specus" } else { "testing" };
    excerpts.sort_by_key(|entry| entry.topic != preferred);
    let mut answers = Vec::new();
    for entry in excerpts.iter().filter(|entry| {
        entry.workspace == workspace && entry.principal == actor.principal && entry.conversation == conversation
            && matches!(entry.topic.as_str(), "testing" | "specus")
            && entry.phrases.iter().any(|phrase| valid_text(phrase, 128) && question.contains(&phrase.to_lowercase()))
            && valid_text(&entry.body, 1200) && digest(entry.body.as_bytes()) == entry.sha256
    }) {
        let source: Option<(String, Option<String>)> = db.query_row(
            "SELECT name,project_id FROM knowledge_sources
             WHERE id=?1 AND workspace_id=?2 AND index_revision=?3 AND source_version=?4
               AND active=1 AND usage IN ('input','both') AND category IN ('basis','knowledge')",
            params![entry.source_id,workspace,entry.index_revision,entry.source_version],
            |row| Ok((row.get(0)?,row.get(1)?)),
        ).optional()?;
        let Some((name,project)) = source else { continue; };
        let (action, kind, object) = match project.as_deref() {
            Some(id) => ("project.read","project",id),
            None => ("workspace.read","workspace",workspace),
        };
        match workspace_auth::require_workspace_permission(db,&actor.principal,action,workspace,project.as_deref(),kind,object) {
            Ok(()) => (),
            Err(Error::Forbidden(_) | Error::NotFound) => continue,
            Err(error) => return Err(error),
        }
        let answer = format!("{}\n依据：{}（版本 {}）", entry.body, name, entry.source_version);
        if !answers.contains(&answer) { answers.push(answer); }
        if answers.len() == 2 { break; }
    }
    Ok(if answers.is_empty() { NO_SOURCE.to_owned() } else { answers.join("\n\n") })
}

pub(super) fn replay(db: &Connection, receipt_id: i64, workspace: &str) -> Result<Value, Error> {
    let data = db.query_row(
        "SELECT c.version,c.command_id,c.disposition,c.delivery FROM master_bot_command_receipts c
         JOIN dingtalk_integration_receipts r ON r.id=c.receipt_id AND r.workspace_id=?2
         WHERE r.id=?1",
        params![receipt_id,workspace],
        |row| Ok(json!({"version":row.get::<_,i64>(0)?,"command_id":row.get::<_,Option<String>>(1)?,
            "disposition":row.get::<_,String>(2)?,"delivery":row.get::<_,Option<String>>(3)?})),
    ).optional()?;
    Ok(json!({"status":"replayed","command":data}))
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ReplyScope {
    workspace: String,
    application: String,
    corp: String,
    conversation: String,
    kind: String,
    sender_org: String,
    sender: String,
    #[serde(default,skip_serializing_if="Option::is_none")]
    opens_at_ms: Option<i64>,
    #[serde(default,skip_serializing_if="Option::is_none")]
    expires_at_ms: Option<i64>,
    #[serde(default,skip_serializing_if="Option::is_none")]
    enabled: Option<bool>,
}

pub(super) struct ReplyOrigin<'a> {
    pub workspace: &'a str,
    pub application: &'a str,
    pub corp: &'a str,
    pub conversation: &'a str,
    pub kind: &'a str,
    pub sender_org: &'a str,
    pub sender: &'a str,
}

impl ReplyScope {
    fn active(&self, now: i64) -> bool {
        matches!(self.kind.as_str(), "direct" | "group") && match (self.enabled,self.opens_at_ms,self.expires_at_ms) {
            (Some(true),None,None)=>true,
            (None,Some(start),Some(end))=>start>0 && start<=now && now<end,
            _=>false,
        }
    }

    fn fingerprint(&self) -> Result<String, Error> {
        Ok(digest(&serde_json::to_vec(self)?))
    }
}

// A retired trial file grants nothing. It also cannot veto a fresh direct
// callback independently authorized by the current identity and workspace.
// Existing replies carrying old fingerprints still use their exact old scope.
pub(super) fn direct_policy_default(at_ms:i64) -> bool {
    let Some(root)=env::var_os("COORDINATOR_MANAGED_DINGTALK_VAULT_DIR").map(PathBuf::from) else{return false};
    if !root.is_absolute() || !root.is_dir(){return false}
    let path=root.join("master-bot-reply-scopes.json");
    match std::fs::symlink_metadata(&path) {
        Err(err)=>err.kind()==std::io::ErrorKind::NotFound,
        Ok(meta) if meta.is_file()=> {
            let scopes=reply_scopes();
            !scopes.is_empty() && scopes.iter().all(|v|matches!((v.enabled,v.opens_at_ms,v.expires_at_ms),
                (None,Some(start),Some(end)) if start>0 && end>start && end<=at_ms))
        }
        _=>false,
    }
}

fn reply_scopes() -> Vec<ReplyScope> {
    vault_file("master-bot-reply-scopes.json")
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

pub(super) fn reply_scope(origin: ReplyOrigin<'_>, occurred: i64, now: i64) -> Result<Option<String>, Error> {
    let scopes = reply_scopes();
    let mut matches = scopes.iter().filter(|scope| scope.active(now) && scope.opens_at_ms.is_none_or(|start|occurred >= start)
        && scope.workspace == origin.workspace && scope.application == origin.application && scope.corp == origin.corp
        && scope.conversation == origin.conversation && scope.kind == origin.kind
        && scope.sender_org == origin.sender_org && scope.sender == origin.sender);
    match (matches.next(), matches.next()) {
        (Some(scope), None) => Ok(Some(scope.fingerprint()?)),
        _ => Ok(None),
    }
}

pub(super) fn reply_scope_active(db:&Connection,receipt:i64,expected: &str, now: i64) -> Result<bool, Error> {
    if expected==format!("direct:{receipt}") {
        if !direct_policy_default(now){return Ok(false)}
        let actor:Option<(String,String)>=db.query_row(
            "SELECT b.principal_id,r.workspace_id FROM master_bot_command_receipts b
             JOIN dingtalk_integration_receipts r ON r.id=b.receipt_id
             JOIN conversation_segments s ON s.id=r.segment_id AND s.kind='direct' AND s.deactivated_at IS NULL
             JOIN conversation_messages m ON m.id=b.message_id AND m.segment_id=s.id AND m.sender_principal_id=b.principal_id
             JOIN trusted_channel_identities i ON i.id=b.identity_id AND i.revision=b.identity_revision
                AND i.principal_id=b.principal_id AND i.status='active' AND i.channel='dingtalk'
             JOIN workbench_accounts a ON a.principal_id=b.principal_id AND a.active=1
             JOIN workspace_principals p ON p.id=b.principal_id AND p.active=1
             WHERE b.receipt_id=? AND r.conflicted_at_ms IS NULL AND b.destination_digest IS NOT NULL",
            [receipt],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
        let Some((actor,workspace))=actor else{return Ok(false)};
        return Ok(workspace_auth::require_workspace_permission(db,&actor,"task.create",&workspace,None,"workspace",&workspace).is_ok())
    }
    for scope in reply_scopes().iter().filter(|scope| scope.active(now)) {
        if scope.fingerprint()? == expected { return Ok(true); }
    }
    Ok(false)
}

#[cfg(test)]
mod authorization_tests{
    use super::*;
    #[test]
    fn sustained_scope_restart_and_revocation(){
        let mut config=json!({"workspace":"ws","application":"app","corp":"corp","conversation":"c",
            "kind":"direct","sender_org":"org","sender":"user","enabled":true});
        let before:ReplyScope=serde_json::from_value(config.clone()).unwrap();
        let restored:ReplyScope=serde_json::from_slice(&serde_json::to_vec(&before).unwrap()).unwrap();
        assert!(before.active(1000) && restored.active(172801000));
        assert_eq!(before.fingerprint().unwrap(),restored.fingerprint().unwrap());
        config["enabled"]=json!(false);
        assert!(!serde_json::from_value::<ReplyScope>(config.clone()).unwrap().active(2000));
        config.as_object_mut().unwrap().remove("enabled");
        config["opens_at_ms"]=json!(100);
        config["expires_at_ms"]=json!(200);
        let legacy:ReplyScope=serde_json::from_value(config).unwrap();
        assert!(!legacy.active(99) && legacy.active(199) && !legacy.active(200));
    }
}
