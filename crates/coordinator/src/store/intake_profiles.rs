use super::{Error, digest};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(crate) const FIELD_ORDER: [&str; 9] = [
    "project_scope",
    "target_object",
    "test_level_type",
    "test_scope",
    "version_policy",
    "authoritative_basis",
    "investigation_clues",
    "credentials_env",
    "acceptance_criteria",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum FieldLevel {
    Required,
    SoftCollect,
    Deferrable,
    NotApplicable,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProfileDefaults {
    #[serde(default)]
    pub(crate) version_policy: Option<String>,
    #[serde(default)]
    pub(crate) url_version_policy: Option<String>,
    #[serde(default)]
    pub(crate) scope_fallback: Option<String>,
    #[serde(default)]
    pub(crate) deferrable_version_policies: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ProfileRule {
    pub(crate) id: String,
    pub(crate) display_name: String,
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) defaults: ProfileDefaults,
    pub(crate) fields: BTreeMap<String, FieldLevel>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RuleSet {
    pub(crate) rules_version: String,
    pub(crate) profiles: Vec<ProfileRule>,
}

impl RuleSet {
    pub(crate) fn profile(&self, id: &str) -> Option<&ProfileRule> {
        self.profiles.iter().find(|p| p.id == id)
    }

    pub(crate) fn prompt_summary(&self) -> Value {
        let profiles: Vec<Value> = self
            .profiles
            .iter()
            .map(|p| {
                let mut required = Vec::new();
                let mut soft = Vec::new();
                let mut deferrable = Vec::new();
                let mut skip = Vec::new();
                for key in FIELD_ORDER {
                    match p.fields.get(key).copied().unwrap_or(FieldLevel::NotApplicable) {
                        FieldLevel::Required => required.push(key),
                        FieldLevel::SoftCollect => soft.push(key),
                        FieldLevel::Deferrable => deferrable.push(key),
                        FieldLevel::NotApplicable => skip.push(key),
                    }
                }
                json!({
                    "id": p.id,
                    "name": p.display_name,
                    "description": p.description,
                    "required": required,
                    "soft_collect": soft,
                    "deferrable": deferrable,
                    "not_applicable": skip,
                    "defaults": p.defaults,
                })
            })
            .collect();
        json!({
            "rules_version": self.rules_version,
            "profiles": profiles,
        })
    }
}

fn valid_id(value: &str) -> bool {
    (1..=64).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

pub(crate) fn parse_rules(raw: &str) -> Option<RuleSet> {
    let parsed: RuleSet = serde_json::from_str(raw).ok()?;
    if !valid_id(&parsed.rules_version) || parsed.profiles.is_empty() || parsed.profiles.len() > 32 {
        return None;
    }
    let mut seen = std::collections::BTreeSet::new();
    for p in &parsed.profiles {
        if !valid_id(&p.id)
            || !seen.insert(p.id.as_str())
            || p.display_name.trim().is_empty()
            || p.description.trim().is_empty()
        {
            return None;
        }
        for key in p.fields.keys() {
            if !FIELD_ORDER.contains(&key.as_str()) {
                return None;
            }
        }
    }
    Some(parsed)
}

pub(crate) fn default_rules() -> RuleSet {
    parse_rules(include_str!("intake-profiles-v1.json"))
        .expect("embedded intake-profiles-v1.json must be valid")
}

pub(crate) fn activate(db: &Connection, now: i64) -> Result<RuleSet, Error> {
    let current: Option<String> = db
        .query_row(
            "SELECT v.manifest_json FROM intake_profile_rule_active a
             JOIN intake_profile_rule_versions v USING(version) WHERE a.id = 1",
            [],
            |r| r.get(0),
        )
        .optional()?;
    let external = std::env::var_os("SPECUS_INTAKE_RULES_PATH");
    let selected = external.as_ref().and_then(|path| {
        use std::io::Read;
        let mut bytes = Vec::new();
        std::fs::File::open(path)
            .ok()?
            .take(65537)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() > 65536 {
            return None;
        }
        parse_rules(std::str::from_utf8(&bytes).ok()?)
    });
    if external.is_some() && selected.is_none() {
        eprintln!("Invalid SPECUS_INTAKE_RULES_PATH configuration; retaining previous snapshot");
        if let Some(raw) = current.as_deref().and_then(parse_rules) {
            return Ok(raw);
        }
    }
    let rules = selected.unwrap_or_else(default_rules);
    let raw = serde_json::to_string(&rules)?;
    let hash = digest(raw.as_bytes());
    db.execute(
        "INSERT INTO intake_profile_rule_versions(version, digest, manifest_json, created_at)
         VALUES(?1, ?2, ?3, ?4) ON CONFLICT(version) DO NOTHING",
        params![rules.rules_version, hash, raw, now],
    )?;
    let updated = db.execute(
        "INSERT INTO intake_profile_rule_active(id, version)
         SELECT 1, version FROM intake_profile_rule_versions WHERE version = ?1 AND digest = ?2
         ON CONFLICT(id) DO UPDATE SET version = excluded.version",
        params![rules.rules_version, hash],
    )?;
    if updated == 0 {
        if let Some(existing) = current.as_deref().and_then(parse_rules) {
            return Ok(existing);
        }
    }
    Ok(rules)
}

pub(crate) fn active(db: &Connection, now: i64) -> Result<RuleSet, Error> {
    if std::env::var_os("SPECUS_INTAKE_RULES_PATH").is_some() {
        return activate(db, now);
    }
    if let Some(raw) = db
        .query_row(
            "SELECT v.manifest_json FROM intake_profile_rule_active a
             JOIN intake_profile_rule_versions v USING(version) WHERE a.id = 1",
            [],
            |r| r.get::<_, String>(0),
        )
        .optional()?
        && let Some(parsed) = parse_rules(&raw)
    {
        return Ok(parsed);
    }
    activate(db, now)
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct CaseBasis {
    pub(crate) case_id: i64,
    pub(crate) profile_id: Option<String>,
    pub(crate) rules_version: String,
    pub(crate) project_id: Option<String>,
    pub(crate) target_object: Option<String>,
    pub(crate) test_level_type: Option<String>,
    pub(crate) version_policy: Option<String>,
    pub(crate) target_build: Option<String>,
    pub(crate) test_scope: Option<String>,
    pub(crate) authoritative_basis: Option<String>,
    pub(crate) investigation_clues: Option<String>,
    pub(crate) credentials_env: Option<String>,
    pub(crate) acceptance_criteria: Option<String>,
}

impl CaseBasis {
    pub(crate) fn has_url_target(&self) -> bool {
        self.target_object
            .as_deref()
            .is_some_and(|t| t.contains("http://") || t.contains("https://"))
    }

    pub(crate) fn effective_version_policy(&self, profile: &ProfileRule) -> Option<String> {
        if let Some(p) = self.version_policy.as_deref().filter(|s| !s.is_empty()) {
            return Some(p.to_owned());
        }
        if self.target_build.is_some() {
            return Some("specific".to_owned());
        }
        if self.has_url_target()
            && let Some(p) = profile.defaults.url_version_policy.as_deref()
        {
            return Some(p.to_owned());
        }
        profile.defaults.version_policy.clone()
    }

    pub(crate) fn effective_scope(&self, profile: &ProfileRule) -> Option<String> {
        if let Some(s) = self.test_scope.as_deref().filter(|s| !s.trim().is_empty()) {
            return Some(s.to_owned());
        }
        if profile.defaults.scope_fallback.as_deref() == Some("inherit_objective") {
            return self.target_object.clone();
        }
        None
    }

    pub(crate) fn to_summary_json(&self) -> Value {
        json!({
            "profile_id": self.profile_id,
            "rules_version": self.rules_version,
            "project_id": self.project_id,
            "target_object": self.target_object,
            "test_level_type": self.test_level_type,
            "version_policy": self.version_policy,
            "target_build": self.target_build,
            "test_scope": self.test_scope,
            "authoritative_basis": self.authoritative_basis,
            "investigation_clues": self.investigation_clues,
            "credentials_env": self.credentials_env,
            "acceptance_criteria": self.acceptance_criteria,
        })
    }
}

pub(crate) fn load_basis(db: &Connection, case_id: i64, default_version: &str) -> Result<CaseBasis, Error> {
    let row = db
        .query_row(
            "SELECT profile_id, rules_version, project_id, target_object, test_level_type,
                    version_policy, target_build, test_scope, authoritative_basis,
                    investigation_clues, credentials_env, acceptance_criteria
             FROM master_case_basis WHERE case_id = ?1",
            [case_id],
            |r| {
                Ok(CaseBasis {
                    case_id,
                    profile_id: r.get(0)?,
                    rules_version: r.get(1)?,
                    project_id: r.get(2)?,
                    target_object: r.get(3)?,
                    test_level_type: r.get(4)?,
                    version_policy: r.get(5)?,
                    target_build: r.get(6)?,
                    test_scope: r.get(7)?,
                    authoritative_basis: r.get(8)?,
                    investigation_clues: r.get(9)?,
                    credentials_env: r.get(10)?,
                    acceptance_criteria: r.get(11)?,
                })
            },
        )
        .optional()?;
    if let Some(mut basis) = row {
        if basis.target_object.is_none() {
            basis.target_object = db
                .query_row("SELECT title FROM master_cases WHERE id = ?1", [case_id], |r| {
                    r.get::<_, String>(0)
                })
                .optional()?
                .filter(|t| !t.trim().is_empty());
        }
        return Ok(basis);
    }
    let title: Option<String> = db
        .query_row("SELECT title FROM master_cases WHERE id = ?1", [case_id], |r| r.get(0))
        .optional()?;
    let version_policy: Option<String> = db
        .query_row(
            "SELECT policy FROM master_version_intent WHERE case_id = ?1",
            [case_id],
            |r| r.get(0),
        )
        .optional()?;
    let (selected, build, scope): (Option<String>, Option<String>, Option<String>) = db
        .query_row(
            "SELECT selected_project, target_build, test_scope
             FROM master_case_project_questions
             WHERE case_id = ?1 ORDER BY version DESC LIMIT 1",
            [case_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?
        .unwrap_or_default();
    let inferred_profile = title
        .as_deref()
        .and_then(infer_explicit_profile_from_text);
    let has_material: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM master_material_refs WHERE case_id = ?1)
             OR EXISTS(SELECT 1 FROM master_link_reviews WHERE case_id = ?1)",
            [case_id],
            |r| r.get(0),
        )
        .unwrap_or(false);
    Ok(CaseBasis {
        case_id,
        profile_id: inferred_profile,
        rules_version: default_version.to_owned(),
        project_id: selected,
        target_object: title.filter(|t| !t.trim().is_empty()),
        test_level_type: None,
        version_policy,
        target_build: build,
        test_scope: scope,
        authoritative_basis: has_material.then(|| "已关联材料链接".to_owned()),
        investigation_clues: None,
        credentials_env: None,
        acceptance_criteria: None,
    })
}

pub(crate) fn save_basis(
    tx: &Transaction<'_>,
    basis: &CaseBasis,
    receipt_id: Option<i64>,
    now: i64,
) -> Result<(), Error> {
    tx.execute(
        "INSERT INTO master_case_basis(
            case_id, profile_id, rules_version, project_id, target_object, test_level_type,
            version_policy, target_build, test_scope, authoritative_basis,
            investigation_clues, credentials_env, acceptance_criteria, updated_receipt_id, updated_at
         ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)
         ON CONFLICT(case_id) DO UPDATE SET
            profile_id = excluded.profile_id,
            rules_version = excluded.rules_version,
            project_id = excluded.project_id,
            target_object = excluded.target_object,
            test_level_type = excluded.test_level_type,
            version_policy = excluded.version_policy,
            target_build = excluded.target_build,
            test_scope = excluded.test_scope,
            authoritative_basis = excluded.authoritative_basis,
            investigation_clues = excluded.investigation_clues,
            credentials_env = excluded.credentials_env,
            acceptance_criteria = excluded.acceptance_criteria,
            updated_receipt_id = excluded.updated_receipt_id,
            updated_at = excluded.updated_at",
        params![
            basis.case_id,
            basis.profile_id,
            basis.rules_version,
            basis.project_id,
            basis.target_object,
            basis.test_level_type,
            basis.version_policy,
            basis.target_build,
            basis.test_scope,
            basis.authoritative_basis,
            basis.investigation_clues,
            basis.credentials_env,
            basis.acceptance_criteria,
            receipt_id,
            now
        ],
    )?;
    Ok(())
}

pub(crate) fn project_has_credentials(
    db: &Connection,
    workspace_id: &str,
    project_id: &str,
) -> Result<bool, Error> {
    Ok(db
        .query_row(
            "SELECT EXISTS(
                SELECT 1 FROM project_test_identity_bindings b
                JOIN workspace_test_identities i ON i.id = b.identity_id
                WHERE b.workspace_id = ?1 AND b.project_id = ?2 AND i.status = 'active'
            )",
            params![workspace_id, project_id],
            |r| r.get(0),
        )
        .unwrap_or(false))
}

pub(crate) fn infer_explicit_profile_from_text(text: &str) -> Option<String> {
    let t = text.trim();
    if t.contains("探索测试") || (t.contains("探索") && (t.contains("http://") || t.contains("https://") || t.contains("页面"))) || t.contains("快速走查") {
        return Some("exploratory".to_owned());
    }
    if t.contains("系统测试") || t.contains("迭代回归") || t.contains("全量回归") || t.contains("发布验收") {
        return Some("system_regression".to_owned());
    }
    if t.contains("生产异常") || t.contains("线上异常") || t.contains("异常排查") || t.contains("线上报障") {
        return Some("incident_investigation".to_owned());
    }
    if t.contains("缺陷验证") || t.contains("缺陷回归") || t.contains("修复验证") || t.contains("专项功能") {
        return Some("targeted_verification".to_owned());
    }
    None
}

#[derive(Clone, Debug, Serialize)]
pub(crate) struct Readiness {
    pub(crate) rules_version: String,
    pub(crate) profile_id: Option<String>,
    pub(crate) profile_name: Option<String>,
    pub(crate) ready_to_submit: bool,
    pub(crate) missing_required: Vec<String>,
    pub(crate) soft_collect_hints: Vec<String>,
    pub(crate) deferred_items: Vec<String>,
    pub(crate) effective_version_policy: Option<String>,
    pub(crate) effective_scope: Option<String>,
    pub(crate) vault_ready: bool,
}

fn field_satisfied(
    field: &str,
    basis: &CaseBasis,
    profile: &ProfileRule,
    vault_ready: bool,
) -> bool {
    match field {
        "project_scope" => basis.project_id.as_deref().is_some_and(|v| !v.is_empty()),
        "target_object" => basis.target_object.as_deref().is_some_and(|v| !v.trim().is_empty()),
        "test_level_type" => basis.test_level_type.as_deref().is_some_and(|v| !v.trim().is_empty()),
        "test_scope" => basis.effective_scope(profile).is_some(),
        "version_policy" => {
            if basis.target_build.as_deref().is_some_and(|v| !v.trim().is_empty()) {
                return true;
            }
            let Some(policy) = basis.effective_version_policy(profile) else {
                return false;
            };
            matches!(policy.as_str(), "any" | "deployed" | "url")
                || profile
                    .defaults
                    .deferrable_version_policies
                    .iter()
                    .any(|p| p == &policy)
        }
        "authoritative_basis" => basis
            .authoritative_basis
            .as_deref()
            .is_some_and(|v| !v.trim().is_empty()),
        "investigation_clues" => basis
            .investigation_clues
            .as_deref()
            .is_some_and(|v| !v.trim().is_empty()),
        "credentials_env" => {
            vault_ready
                || basis
                    .credentials_env
                    .as_deref()
                    .is_some_and(|v| !v.trim().is_empty())
        }
        "acceptance_criteria" => basis
            .acceptance_criteria
            .as_deref()
            .is_some_and(|v| !v.trim().is_empty()),
        _ => true,
    }
}

pub(crate) fn evaluate_readiness(
    rules: &RuleSet,
    basis: &CaseBasis,
    vault_ready: bool,
) -> Readiness {
    let Some(pid) = basis.profile_id.as_deref() else {
        let mut missing = vec!["intent_profile".to_owned()];
        if basis.project_id.is_none() {
            missing.push("project_scope".to_owned());
        }
        return Readiness {
            rules_version: rules.rules_version.clone(),
            profile_id: None,
            profile_name: None,
            ready_to_submit: false,
            missing_required: missing,
            soft_collect_hints: Vec::new(),
            deferred_items: Vec::new(),
            effective_version_policy: basis.version_policy.clone(),
            effective_scope: basis.test_scope.clone(),
            vault_ready,
        };
    };
    let Some(profile) = rules.profile(pid) else {
        return Readiness {
            rules_version: rules.rules_version.clone(),
            profile_id: None,
            profile_name: None,
            ready_to_submit: false,
            missing_required: vec!["intent_profile".to_owned()],
            soft_collect_hints: Vec::new(),
            deferred_items: Vec::new(),
            effective_version_policy: basis.version_policy.clone(),
            effective_scope: basis.test_scope.clone(),
            vault_ready,
        };
    };

    let mut missing_required = Vec::new();
    let mut soft_collect_hints = Vec::new();
    let mut deferred_items = Vec::new();

    for key in FIELD_ORDER {
        let level = profile
            .fields
            .get(key)
            .copied()
            .unwrap_or(FieldLevel::NotApplicable);
        let ok = field_satisfied(key, basis, profile, vault_ready);
        match level {
            FieldLevel::Required if !ok => missing_required.push(key.to_owned()),
            FieldLevel::SoftCollect if !ok => soft_collect_hints.push(key.to_owned()),
            FieldLevel::Deferrable if !ok => deferred_items.push(key.to_owned()),
            _ => {}
        }
    }

    let eff_policy = basis.effective_version_policy(profile);
    if let Some(ref p) = eff_policy
        && matches!(p.as_str(), "future" | "fix_pending")
        && basis.target_build.is_none()
        && !deferred_items.iter().any(|x| x == "version_policy")
    {
        deferred_items.push("version_policy".to_owned());
    }

    Readiness {
        rules_version: rules.rules_version.clone(),
        profile_id: Some(profile.id.clone()),
        profile_name: Some(profile.display_name.clone()),
        ready_to_submit: missing_required.is_empty(),
        missing_required,
        soft_collect_hints,
        deferred_items,
        effective_version_policy: eff_policy,
        effective_scope: basis.effective_scope(profile),
        vault_ready,
    }
}

pub(crate) fn field_label_zh(field: &str) -> &'static str {
    match field {
        "intent_profile" => "测试类型（快速探索、专项功能/缺陷验证、系统回归或异常排查）",
        "project_scope" => "归属项目",
        "target_object" => "被测对象（页面、URL 或功能目标）",
        "test_level_type" => "测试级别或类型",
        "test_scope" => "测试范围",
        "version_policy" => "被测版本或版本策略",
        "authoritative_basis" => "测试依据（需求文档链接、Story 或预期规则说明）",
        "investigation_clues" => "可核查线索（订单号、工单号或异常时间窗）",
        "credentials_env" => "测试账号或环境信息",
        "acceptance_criteria" => "验收标准",
        _ => "补充信息",
    }
}

pub(crate) fn format_state_projection(
    case_uuid: &str,
    basis: &CaseBasis,
    project_name: Option<&str>,
    readiness: &Readiness,
) -> String {
    let mut confirmed = Vec::new();
    if let Some(name) = project_name {
        confirmed.push(format!("项目「{name}」"));
    }
    if let Some(name) = readiness.profile_name.as_deref() {
        confirmed.push(format!("类型「{name}」"));
    }
    if let Some(build) = basis.target_build.as_deref() {
        confirmed.push(format!("版本「{build}」"));
    } else if let Some(policy) = readiness.effective_version_policy.as_deref() {
        let label = match policy {
            "any" => "不限定版本",
            "deployed" | "url" => "沿用目标当前部署版",
            "future" => "目标构建待提测",
            "fix_pending" => "修复构建待部署",
            _ => "",
        };
        if !label.is_empty() {
            confirmed.push(label.to_owned());
        }
    }
    if let Some(scope) = basis.test_scope.as_deref() {
        let short: String = scope.chars().take(48).collect();
        confirmed.push(format!("范围「{short}」"));
    }

    let head = if confirmed.is_empty() {
        format!("受理单号：{case_uuid}")
    } else {
        format!("受理单号：{case_uuid}\n已记录：{}。", confirmed.join("、"))
    };

    if readiness.profile_id.is_none() {
        let ask_project = if basis.project_id.is_none() {
            "归属项目，以及"
        } else {
            ""
        };
        return format!(
            "{head}\n请确认{ask_project}本次测试目的：是做当前目标的快速探索测试，还是按版本/需求做专项验证、系统回归或异常排查？"
        );
    }

    let missing: Vec<&str> = readiness
        .missing_required
        .iter()
        .map(|k| field_label_zh(k))
        .collect();
    if missing.is_empty() {
        format!("{head}\n当前必要条件已齐备，请回复确认或补充说明即可推进建单。")
    } else {
        format!(
            "{head}\n尚未建单，还需明确：{}。",
            missing.join("、")
        )
    }
}

pub(crate) fn non_blocking_post_submit_hint(readiness: &Readiness) -> Option<String> {
    let mut notes = Vec::new();
    if !readiness.vault_ready
        && (readiness.soft_collect_hints.iter().any(|k| k == "credentials_env")
            || readiness.deferred_items.iter().any(|k| k == "credentials_env"))
    {
        notes.push("该项目暂未绑定测试账号，如页面需要登录，您可直接回复补充或待执行触发登录协助时提供");
    }
    if readiness.deferred_items.iter().any(|k| k == "version_policy") {
        notes.push("目标构建待就绪，测试负责人可先开展需求审阅与设计，构建就绪后可随时回复补充");
    }
    if notes.is_empty() {
        None
    } else {
        Some(format!("提示：{}。", notes.join("；")))
    }
}

/// Reply Grounding guardrail for LLM-generated clarification messages.
/// Rejects hallucinated task creation claims, internal jargon, oversized replies,
/// or unauthorized project disclosure.
pub(crate) fn validate_clarify_reply(
    reply: &str,
    authorized_project_names: &[&str],
    all_workspace_project_names: &[&str],
) -> Option<String> {
    let trimmed = reply.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 300 {
        return None;
    }
    for forbidden in [
        "已建单",
        "已生成任务",
        "任务已创建",
        "已启动执行",
        "TSK-",
        "Intake Profile",
        "intake_profile",
        "soft_collect",
        "required_for_task",
        "deferrable",
        "not_applicable",
    ] {
        if trimmed.contains(forbidden) {
            return None;
        }
    }
    for name in all_workspace_project_names {
        if name.chars().count() >= 2
            && trimmed.contains(name)
            && !authorized_project_names.contains(name)
        {
            return None;
        }
    }
    Some(trimmed.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::master_case_planning::browser_target;

    #[test]
    fn s1_ambiguous_intent_blocks_and_guides() {
        let rules = default_rules();
        let basis = CaseBasis {
            case_id: 19,
            profile_id: None,
            rules_version: rules.rules_version.clone(),
            project_id: None,
            target_object: Some("测试任务详情页面 http://127.0.0.1:8791/workbench?workspace=system-test-ws&task=31#task".into()),
            ..Default::default()
        };
        let r = evaluate_readiness(&rules, &basis, false);
        assert!(!r.ready_to_submit);
        assert!(r.missing_required.contains(&"intent_profile".to_string()));
        assert!(r.missing_required.contains(&"project_scope".to_string()));
        let msg = format_state_projection("8aa4ab03-911a-427a-a9dc-4a14b0a5da42", &basis, None, &r);
        assert!(msg.contains("8aa4ab03-911a-427a-a9dc-4a14b0a5da42"));
        assert!(msg.contains("快速探索测试"));
    }

    #[test]
    fn s2_exploratory_ready_without_credentials_or_build() {
        let rules = default_rules();
        let basis = CaseBasis {
            case_id: 19,
            profile_id: Some("exploratory".into()),
            rules_version: rules.rules_version.clone(),
            project_id: Some("cr-client-pilot-0cc193ac".into()),
            target_object: Some("测试任务详情页面 http://127.0.0.1:8791/workbench?workspace=system-test-ws&task=31#task".into()),
            version_policy: Some("any".into()),
            ..Default::default()
        };
        let r = evaluate_readiness(&rules, &basis, false);
        assert!(r.ready_to_submit);
        assert!(r.missing_required.is_empty());
        assert!(r.soft_collect_hints.contains(&"credentials_env".to_string()));
        let hint = non_blocking_post_submit_hint(&r).expect("should emit non-blocking credential hint");
        assert!(hint.contains("暂未绑定测试账号"));
    }

    #[test]
    fn s3_system_regression_hard_floor_blocks_incomplete_request() {
        let rules = default_rules();
        let basis = CaseBasis {
            case_id: 20,
            profile_id: Some("system_regression".into()),
            rules_version: rules.rules_version.clone(),
            project_id: Some("proj-a".into()),
            target_object: Some("给项目 A 做系统测试".into()),
            ..Default::default()
        };
        let r = evaluate_readiness(&rules, &basis, true);
        assert!(!r.ready_to_submit);
        assert!(r.missing_required.contains(&"test_level_type".to_string()));
        assert!(r.missing_required.contains(&"test_scope".to_string()));
        assert!(r.missing_required.contains(&"version_policy".to_string()));
        assert!(r.missing_required.contains(&"authoritative_basis".to_string()));
    }

    #[test]
    fn s4_long_running_system_regression_allows_future_build_deferral() {
        let rules = default_rules();
        let basis = CaseBasis {
            case_id: 21,
            profile_id: Some("system_regression".into()),
            rules_version: rules.rules_version.clone(),
            project_id: Some("proj-a".into()),
            test_level_type: Some("系统回归".into()),
            test_scope: Some("订单与退款全链路".into()),
            version_policy: Some("future".into()),
            authoritative_basis: Some("https://alidocs.dingtalk.com/i/nodes/abc123".into()),
            ..Default::default()
        };
        let r = evaluate_readiness(&rules, &basis, true);
        assert!(r.ready_to_submit);
        assert!(r.deferred_items.contains(&"version_policy".to_string()));
        let hint = non_blocking_post_submit_hint(&r).expect("should note deferred build");
        assert!(hint.contains("目标构建待就绪"));
    }

    #[test]
    fn s5_reply_grounding_rejects_hallucinations_and_leaks() {
        assert!(validate_clarify_reply("已生成任务 TSK-0099", &["项目A"], &["项目A", "秘密项目B"]).is_none());
        assert!(validate_clarify_reply("请选择 Intake Profile", &["项目A"], &["项目A"]).is_none());
        assert!(validate_clarify_reply("您是想查秘密项目B吗？", &["项目A"], &["项目A", "秘密项目B"]).is_none());
        assert!(validate_clarify_reply("已记录目标页面，请问是做快速探索还是系统回归？", &["项目A"], &["项目A", "秘密项目B"]).is_some());
    }

    #[test]
    fn s6_extensible_declarative_rule_pack_works_without_code_changes() {
        let custom = r#"{
          "rules_version": "intake-profiles-v2-custom",
          "profiles": [
            {
              "id": "api_smoke",
              "display_name": "接口冒烟",
              "description": "针对后端接口的快速冒烟测试",
              "defaults": { "scope_fallback": "inherit_objective" },
              "fields": {
                "project_scope": "required",
                "target_object": "required",
                "credentials_env": "required"
              }
            }
          ]
        }"#;
        let rules = parse_rules(custom).expect("custom rule pack should parse");
        let basis = CaseBasis {
            case_id: 22,
            profile_id: Some("api_smoke".into()),
            rules_version: rules.rules_version.clone(),
            project_id: Some("proj-api".into()),
            target_object: Some("POST /api/v1/orders".into()),
            ..Default::default()
        };
        let blocked = evaluate_readiness(&rules, &basis, false);
        assert!(!blocked.ready_to_submit);
        assert_eq!(blocked.missing_required, vec!["credentials_env".to_string()]);
        let ready = evaluate_readiness(&rules, &basis, true);
        assert!(ready.ready_to_submit);
    }

    #[test]
    fn browser_target_accepts_real_workbench_task_detail_url() {
        let url = "http://127.0.0.1:8791/workbench?workspace=system-test-ws&task=31&task_list_space=system-test-ws&task_list_rows=20&task_list_focus=31#task";
        let manifest = json!({
            "target_environment": "synthetic-local",
            "activities": [{"id": "case-scope", "state": "ready"}],
            "case_basis": {
                "workspace_id": "system-test-ws",
                "version_policy": "any",
                "execution_dependency": "observe_at_runtime",
                "objective": format!("测试任务详情页面 {url}")
            }
        });
        assert_eq!(browser_target(&manifest).as_deref(), Some(url));

        // Reject mismatched workspace or unknown query keys
        let bad = json!({
            "target_environment": "synthetic-local",
            "activities": [{"id": "case-scope", "state": "ready"}],
            "case_basis": {
                "workspace_id": "system-test-ws",
                "version_policy": "any",
                "execution_dependency": "observe_at_runtime",
                "objective": "http://127.0.0.1:8791/workbench?workspace=other-ws&task=31#task"
            }
        });
        assert!(browser_target(&bad).is_none());
    }

    #[test]
    fn schema_126_migration_activates_rules_and_persists_basis() {
        let dir = std::env::temp_dir().join(format!(
            "specus-s126-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let store = crate::store::Store::open(&dir.join("test.sqlite"), dir.join("ev")).unwrap();
        let ver: i64 = store
            .db
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        // Store::open applies all migrations, including project memory after the v126 profiles.
        assert_eq!(ver, 132);
        let rules = active(&store.db, 1_700_000_000).unwrap();
        assert_eq!(rules.rules_version, "intake-profiles-v1");
        assert!(rules.profile("exploratory").is_some());
        assert!(rules.profile("targeted_verification").is_some());
        assert!(rules.profile("system_regression").is_some());
        assert!(rules.profile("incident_investigation").is_some());
        drop(store);
        let reopened = crate::store::Store::open(&dir.join("test.sqlite"), dir.join("ev")).unwrap();
        let persisted = active(&reopened.db, 1_700_000_000).unwrap();
        assert_eq!(persisted.rules_version, rules.rules_version);
        reopened.db.prepare("SELECT work, revision, withdrawn FROM memory_versions").unwrap();
        drop(reopened);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
