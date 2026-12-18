//! Generic AI Worker Agent host (`agent-exec-v1`) for `Prepared::AgentWorker`.
//!
//! Architecture boundaries (2026-12-18 Anti-Hardcoding Iron Rules):
//! - Runner is a PURE HOST: zero hardcoded page routes, DOM selectors, business assertions,
//!   or login form interactions inside Runner code.
//! - Stages workspace-level skills (`workspace_skill_manifest`) into `<attempt_workspace>/.agents/skills/`
//!   so Worker loads relevant skills on demand.
//! - Transports authorized platform credential leases via an ephemeral workspace file wiped
//!   unconditionally on exit (never logged, never placed in prompts or reports).
//! - Records UNFORGEABLE host-side provenance directly from Codex CLI's `--json` event stream
//!   (`tool_calls`, exit codes, actual skill file reads, token usage).

use crate::{
    Result,
    coordinator::{Claim, Coordinator},
    supervisor::{ManagedChild, read_frames},
    workspace::Workspace,
    workspace_skills,
};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
    sync::mpsc::RecvTimeoutError,
    time::{Duration, Instant},
};

const DEFAULT_MAX_DURATION_SECS: u64 = 240;
const HARD_CAP_DURATION_SECS: u64 = 360;

struct EphemeralFileGuard(Option<PathBuf>);
impl Drop for EphemeralFileGuard {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = fs::remove_file(path);
        }
    }
}

pub fn matches(c: &Claim) -> bool {
    serde_json::from_str::<Value>(&c.expectation).is_ok_and(|v| v["kind"] == "agent-exec-v1")
}

pub fn prepare(c: &Claim) -> Result<Value> {
    let v: Value = serde_json::from_str(&c.expectation)?;
    let workspace = v["workspace"].as_str().ok_or("missing workspace in agent-exec-v1")?;
    let target = v["target"].as_str().ok_or("missing target in agent-exec-v1")?;
    let parsed_target = reqwest::Url::parse(target)?;
    if !matches!(parsed_target.scheme(), "http" | "https")
        || workspace.is_empty()
        || !workspace
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        || !v["plan_digest"]
            .as_str()
            .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        || c.defect_context.is_some()
        || c.seal_context.is_some()
        || c.impact_context.is_some()
        || c.repeat_context.is_some()
    {
        return Err("invalid agent-exec-v1 contract".into());
    }
    Ok(v)
}

fn resolve_codex_bin() -> Result<PathBuf> {
    for var in ["RUNNER_MASTER_LEADER_CODEX_BIN", "CODEX_BIN"] {
        if let Some(val) = env::var_os(var) {
            let p = PathBuf::from(&val);
            if p.is_file() {
                return Ok(p);
            }
        }
    }
    if let Some(local) = env::var_os("LOCALAPPDATA") {
        let cand = PathBuf::from(local)
            .join("Programs")
            .join("OpenAI")
            .join("Codex")
            .join("bin")
            .join("codex.exe");
        if cand.is_file() {
            return Ok(cand);
        }
    }
    Ok(PathBuf::from("codex.exe"))
}

fn worker_output_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "observed": { "type": "boolean" },
            "authenticated": { "type": "boolean" },
            "login_required": { "type": "boolean" },
            "login_verified": { "type": "boolean" },
            "login_failed": { "type": "boolean" },
            "reason": { "type": "string" },
            "summary": { "type": "string" },
            "checks": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "key": { "type": "string" },
                        "title": { "type": "string" },
                        "status": { "type": "string", "enum": ["passed", "failed", "inconclusive", "skipped"] },
                        "evidence": { "type": "string" }
                    },
                    "required": ["key", "title", "status", "evidence"],
                    "additionalProperties": false
                }
            },
            "findings": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "severity": { "type": "string", "enum": ["info", "low", "medium", "high", "critical"] },
                        "title": { "type": "string" },
                        "detail": { "type": "string" }
                    },
                    "required": ["severity", "title", "detail"],
                    "additionalProperties": false
                }
            },
            "skills_used": {
                "type": "array",
                "items": { "type": "string" }
            },
            "uncovered": {
                "type": "array",
                "items": { "type": "string" }
            }
        },
        "required": [
            "observed",
            "authenticated",
            "login_required",
            "login_verified",
            "login_failed",
            "reason",
            "summary",
            "checks",
            "findings",
            "skills_used",
            "uncovered"
        ],
        "additionalProperties": false
    })
}

fn scrub_secret(text: &str, secret: Option<&str>) -> String {
    let mut out = text.to_owned();
    if let Some(s) = secret.filter(|s| s.len() >= 4) {
        out = out.replace(s, "[REDACTED]");
    }
    out
}

fn clip_chars(text: &str, max_chars: usize) -> String {
    let mut s: String = text.chars().take(max_chars).collect();
    if text.chars().count() > max_chars {
        s.push_str("…");
    }
    s
}

fn build_worker_prompt(
    spec: &Value,
    skill_catalog: &str,
    has_auth_lease_file: bool,
    auth_mode: &str,
    auth_alias: Option<&str>,
) -> String {
    let target = spec["target"].as_str().unwrap_or("");
    let objective = spec["objective"].as_str().unwrap_or("");
    let test_scope = spec["test_scope"].as_str().unwrap_or("");
    let plan_objective = spec["plan_objective"].as_str().unwrap_or("");
    let expectation = spec["expectation"].as_str().unwrap_or("");
    let read_only = spec["execution_constraints"]["read_only"]
        .as_bool()
        .unwrap_or(true);
    let ref_urls: Vec<&str> = spec["reference_urls"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();
    let reqs = spec["requirements"]
        .as_array()
        .cloned()
        .unwrap_or_default();

    let mut lines = Vec::new();
    lines.push("你是 SPECUS 通用测试执行智能体（Worker Agent）。请严格基于客观观测事实完成本次测试任务，严禁臆造、猜测或伪造结果。".to_owned());
    lines.push(format!("主测试目标 URL：{target}"));
    if !ref_urls.is_empty() {
        lines.push(format!("参考资料/文档链接：{}", ref_urls.join(" , ")));
    }
    if !objective.trim().is_empty() {
        lines.push(format!("用户测试目标：{objective}"));
    }
    if !test_scope.trim().is_empty() && test_scope.trim() != objective.trim() {
        lines.push(format!("测试范围：{test_scope}"));
    }
    if !plan_objective.trim().is_empty() {
        lines.push(format!("Leader 规划目标：{plan_objective}"));
    }
    if !expectation.trim().is_empty() {
        lines.push(format!("预期验证要点：{expectation}"));
    }
    if let Some(guidance) = spec.get("leader_guidance").filter(|v| v.is_object()) {
        lines.push(format!(
            "Leader/用户补充指导（resolution_mode={}）：指令={}；补充说明={}",
            guidance["resolution_mode"].as_str().unwrap_or(""),
            guidance["leader_instruction"].as_str().unwrap_or(""),
            guidance["note"].as_str().unwrap_or("")
        ));
    }
    if !reqs.is_empty() {
        lines.push("本轮 Leader 指定的重点核验清单（请逐项验证并在 checks 中用相同 key 回报客观证据）：".to_owned());
        for r in &reqs {
            lines.push(format!(
                "- key=`{}` | 验证目标：{} | 执行建议：{}",
                r["key"].as_str().unwrap_or("check"),
                r["aim"].as_str().unwrap_or(""),
                r["guidance"].as_str().unwrap_or("")
            ));
        }
    }
    if !skill_catalog.is_empty() {
        lines.push(String::new());
        lines.push(skill_catalog.to_owned());
        lines.push("注意：若任务涉及上述技能对应的文档或系统能力，请先实际读取对应的 `.agents/skills/<name>/SKILL.md` 再按需使用；未涉及则无需强行调用。".to_owned());
    }

    lines.push(String::new());
    lines.push("执行方式与安全红线：".to_owned());
    if read_only {
        lines.push("1. 本次为【只读探索/验证】任务：严禁对目标系统执行删除、修改、创建破坏性变更操作；可使用 Python（如 `playwright.sync_api` 无头浏览器、或标准库 `urllib.request`）实际访问并检查目标页面 DOM、渲染状态、接口返回码与可见业务内容。".to_owned());
    }
    if has_auth_lease_file {
        lines.push(format!(
            "2. 登录凭据交接：当前工作目录已放置本轮平台授权的一次性凭据文件 `.specus-auth-lease.json`（模式：{auth_mode}{}）。如目标页面要求登录，请通过脚本读取该 JSON 文件中的 `username`/`password` 完成登录并继续访问目标页面；登录成功请置 `authenticated=true, login_verified=true, login_required=false`，若登录失败请置 `login_failed=true, login_required=true`。严禁在任何终端输出、日志、JSON 响应或 evidence 中打印明文密码或凭据内容！",
            auth_alias
                .map(|a| format!("，账号别名：{a}"))
                .unwrap_or_default()
        ));
    } else {
        lines.push("2. 当前未提供预置登录凭据：若访问目标页面命中登录墙且无法查看目标业务内容，请立即停止进一步猜测，返回 `login_required=true, authenticated=false, reason=\"login_required\"` 并在 checks 中如实记录所见登录页特征，等待平台走登录协助流程。".to_owned());
    }
    lines.push("3. 必须通过真实工具/命令执行获取可核验事实（HTTP 状态码、页面标题、关键区域可见性、列表/统计/按钮元素、控制台错误或接口异常等），在 `checks` 中逐项给出客观、具体的中文证据；如发现功能异常或接口报错，请在 `findings` 中客观记录。".to_owned());
    lines.push("4. 若参考文档无法在当前环境直接读取（如权限受限或工具未就绪），请在 `uncovered` 中如实声明未覆盖部分，并继续完成可访问目标页面的完整实测，不要编造未读取文档的内容。".to_owned());
    lines.push("5. 最终只输出符合指定 JSON Schema 的结构化结果。".to_owned());
    lines.join("\n")
}

/// Pure host execution of `agent-exec-v1`: stages workspace skills, hands off ephemeral
/// credential lease if authorized, launches controlled Codex Worker, streams host-side
/// provenance from `--json`, bridges login assist outcomes, and returns structured observations.
pub fn execute(
    coordinator: &Coordinator,
    claim: &Claim,
    workspace: &Workspace,
    spec: &Value,
    renew: &mut impl FnMut() -> Result<i64>,
    mut progress: impl FnMut(&str) -> Result<()>,
) -> Result<(&'static str, Value)> {
    let started = Instant::now();
    let target = spec["target"].as_str().ok_or("missing target")?;
    let target_origin = reqwest::Url::parse(target)?.origin().ascii_serialization();
    let work_dir = workspace.path();

    // 1. Stage workspace-level skills ONLY into `<attempt_workspace>/.agents/skills/`
    let staged = workspace_skills::stage_workspace_skills(
        &spec["workspace_skill_manifest"],
        work_dir,
    )
    .unwrap_or(workspace_skills::StagedWorkspaceSkills {
        receipts: vec![],
        catalog_text: String::new(),
        sync_errors: vec![json!({"error": "workspace skill staging failed"})],
    });
    let mut skill_receipts = staged.receipts;

    // 2. Acquire authorized platform credential lease (never executing login inside Runner!)
    let leader_handoff = spec
        .get("auth_handoff")
        .filter(|h| h["issued_by_role"] == "test-leader");
    let lease = if leader_handoff.is_some() || spec.get("auth_handoff").is_none() {
        coordinator
            .lease_runtime_assist_credential(claim, &target_origin, target)
            .unwrap_or_else(|_| json!({"mode": "none"}))
    } else {
        json!({"mode": "none"})
    };
    let lease_mode = lease["mode"].as_str().unwrap_or("none").to_owned();
    let assist_id = leader_handoff
        .and_then(|h| h["assist_id"].as_str())
        .or_else(|| lease["assist_id"].as_str())
        .map(str::to_owned);
    let identity_id = leader_handoff
        .and_then(|h| h["identity_id"].as_str())
        .or_else(|| lease["identity_id"].as_str())
        .map(str::to_owned);
    let auth_alias = leader_handoff
        .and_then(|h| h["identity_alias"].as_str())
        .or_else(|| lease["alias"].as_str())
        .map(str::to_owned);
    let secret_password = lease["password"].as_str().map(str::to_owned);

    // Ephemeral auth lease file wiped unconditionally via Drop guard!
    let mut _lease_guard = EphemeralFileGuard(None);
    let has_auth_lease_file = if lease_mode == "password" {
        let lease_path = work_dir.join(".specus-auth-lease.json");
        let payload = json!({
            "mode": "password",
            "target_origin": target_origin,
            "alias": auth_alias,
            "username": lease["username"],
            "password": lease["password"],
        });
        fs::write(&lease_path, serde_json::to_vec(&payload)?)?;
        _lease_guard = EphemeralFileGuard(Some(lease_path));
        true
    } else {
        false
    };

    // 3. Write schema & prepare Codex Worker subprocess
    let schema_path = work_dir.join(".specus-worker-schema.json");
    let out_path = work_dir.join(".specus-worker-output.json");
    fs::write(&schema_path, serde_json::to_vec(&worker_output_schema())?)?;
    let _schema_guard = EphemeralFileGuard(Some(schema_path.clone()));
    let _out_guard = EphemeralFileGuard(Some(out_path.clone()));

    let codex_bin = resolve_codex_bin()?;
    let prompt = build_worker_prompt(
        spec,
        &staged.catalog_text,
        has_auth_lease_file,
        &lease_mode,
        auth_alias.as_deref(),
    );

    let max_secs = spec["execution_constraints"]["max_duration_secs"]
        .as_u64()
        .unwrap_or(DEFAULT_MAX_DURATION_SECS)
        .clamp(60, HARD_CAP_DURATION_SECS);

    let mut cmd = Command::new(&codex_bin);
    cmd.current_dir(work_dir)
        .env_remove("COORDINATOR_RUNNER_TOKEN")
        .env_remove("COORDINATOR_INSPECTOR_TOKEN")
        .args([
            "exec",
            "--json",
            "--ephemeral",
            "--skip-git-repo-check",
            "--ignore-user-config",
            "-C",
        ])
        .arg(work_dir)
        .args(["-s", "danger-full-access", "--output-schema"])
        .arg(&schema_path)
        .arg("-o")
        .arg(&out_path)
        .arg("-")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());

    let _ = progress("worker_running");
    let mut child = match ManagedChild::spawn(&mut cmd) {
        Ok(c) => c,
        Err(err) => {
            return Ok((
                "inconclusive",
                json!({
                    "plan_digest": spec["plan_digest"],
                    "contract_kind": "agent-exec-v1",
                    "target": target,
                    "observed": false,
                    "authenticated": false,
                    "login_required": false,
                    "reason": format!("worker_spawn_failed: {err}"),
                    "summary": "通用 Worker 智能体启动失败",
                    "checks": [],
                    "findings": [],
                    "skill_receipts": skill_receipts,
                    "skill_sync_errors": staged.sync_errors,
                    "provenance": {"tool_calls": [], "tool_call_count": 0, "exit_ok": false},
                }),
            ));
        }
    };

    if let Some(mut stdin) = child.process.stdin.take() {
        let _ = stdin.write_all(prompt.as_bytes());
        let _ = stdin.flush();
    }

    let rx = read_frames(&mut child.process)?;
    let deadline = Instant::now() + Duration::from_secs(max_secs);
    let mut thread_id: Option<String> = None;
    let mut usage: Value = Value::Null;
    let mut tool_calls: Vec<Value> = Vec::new();
    let mut stream_errors: Vec<String> = Vec::new();
    let mut timed_out = false;

    loop {
        renew()?;
        if Instant::now() >= deadline {
            timed_out = true;
            break;
        }
        match rx.recv_timeout(Duration::from_secs(1)) {
            Ok(Ok(line)) => {
                if let Ok(evt) = serde_json::from_slice::<Value>(&line) {
                    match evt["type"].as_str() {
                        Some("thread.started") => {
                            thread_id = evt["thread_id"].as_str().map(str::to_owned);
                        }
                        Some("turn.completed") => {
                            usage = evt["usage"].clone();
                        }
                        Some("error" | "turn.failed") => {
                            let msg = evt["message"]
                                .as_str()
                                .or_else(|| evt["error"]["message"].as_str())
                                .unwrap_or("worker_turn_error");
                            stream_errors.push(clip_chars(
                                &scrub_secret(msg, secret_password.as_deref()),
                                400,
                            ));
                        }
                        Some("item.completed") => {
                            let item = &evt["item"];
                            let item_type = item["type"].as_str().unwrap_or("");
                            if item_type == "command_execution" {
                                let command = scrub_secret(
                                    item["command"].as_str().unwrap_or(""),
                                    secret_password.as_deref(),
                                );
                                let out_preview = clip_chars(
                                    &scrub_secret(
                                        item["aggregated_output"].as_str().unwrap_or(""),
                                        secret_password.as_deref(),
                                    ),
                                    600,
                                );
                                tool_calls.push(json!({
                                    "type": "command_execution",
                                    "command": clip_chars(&command, 400),
                                    "exit_code": item["exit_code"],
                                    "status": item["status"],
                                    "output_preview": out_preview,
                                }));
                            } else if matches!(item_type, "mcp_tool_call" | "file_change" | "web_search") {
                                let scrubbed = scrub_secret(&item.to_string(), secret_password.as_deref());
                                tool_calls.push(json!({
                                    "type": item_type,
                                    "detail": clip_chars(&scrubbed, 400),
                                }));
                            }
                        }
                        _ => {}
                    }
                }
            }
            Ok(Err(_)) | Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => continue,
        }
    }

    let exit_ok = if timed_out {
        false
    } else {
        child.wait_success(Duration::from_secs(10)).is_ok()
    };
    // Drop ephemeral lease immediately after worker exits!
    drop(_lease_guard);

    // 4. Upgrade workspace skill receipts strictly from host-observed tool_calls
    workspace_skills::mark_skills_used_from_provenance(&mut skill_receipts, &tool_calls);

    // 5. Parse Worker's schema-validated output JSON
    let parsed_output: Option<Value> = fs::read_to_string(&out_path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&scrub_secret(&raw, secret_password.as_deref())).ok());

    let duration_secs = started.elapsed().as_secs();
    let provenance = json!({
        "thread_id": thread_id,
        "tool_calls": tool_calls,
        "tool_call_count": tool_calls.len(),
        "usage": usage,
        "duration_secs": duration_secs,
        "exit_ok": exit_ok,
        "timed_out": timed_out,
        "stream_errors": stream_errors,
    });

    let Some(worker_json) = parsed_output else {
        let reason = if timed_out {
            "worker_timeout"
        } else if !stream_errors.is_empty() {
            "worker_stream_error"
        } else {
            "worker_output_missing"
        };
        return Ok((
            "inconclusive",
            json!({
                "plan_digest": spec["plan_digest"],
                "contract_kind": "agent-exec-v1",
                "target": target,
                "observed": false,
                "authenticated": false,
                "login_required": false,
                "reason": reason,
                "summary": format!("Worker 未产出有效结构化报告（{reason}）"),
                "checks": [],
                "findings": [],
                "uncovered": [],
                "skills_used": [],
                "skill_receipts": skill_receipts,
                "skill_sync_errors": staged.sync_errors,
                "provenance": provenance,
            }),
        ));
    };

    // 6. Bridge runtime login assist outcomes cleanly to Coordinator
    let login_required = worker_json["login_required"] == true;
    let login_verified = worker_json["login_verified"] == true;
    let login_failed = worker_json["login_failed"] == true;
    let authenticated = worker_json["authenticated"] == true;

    if login_verified && (assist_id.is_some() || identity_id.is_some()) {
        let _ = coordinator.report_runtime_assist_outcome(
            claim,
            "login_verified",
            target,
            assist_id.as_deref(),
            identity_id.as_deref(),
            Some("通用 Worker Agent 已凭授权凭据完成登录验证并开展实测"),
        );
    } else if login_failed {
        let _ = coordinator.report_runtime_assist_outcome(
            claim,
            "login_failed",
            target,
            assist_id.as_deref(),
            identity_id.as_deref(),
            Some("通用 Worker Agent 登录复核未通过，请核对目标站点与账号权限或改选其他身份"),
        );
    } else if login_required {
        let _ = coordinator.report_runtime_assist_outcome(
            claim,
            "login_required",
            target,
            assist_id.as_deref(),
            identity_id.as_deref(),
            Some("通用 Worker Agent 命中登录墙，需要选用已授权测试身份、提供临时凭据或本机接管登录"),
        );
    }

    let checks = worker_json["checks"].as_array().cloned().unwrap_or_default();
    let has_tool_calls = !tool_calls.is_empty();
    let any_failed = checks.iter().any(|c| c["status"] == "failed");
    let observed = worker_json["observed"] == true && has_tool_calls;

    let outcome = if login_required || login_failed || !has_tool_calls || !observed {
        "inconclusive"
    } else if any_failed {
        "failed"
    } else if !checks.is_empty() {
        "passed"
    } else {
        "inconclusive"
    };

    let reason = if login_required {
        "login_required".to_owned()
    } else if !has_tool_calls {
        "no_host_provenance_tool_calls".to_owned()
    } else {
        worker_json["reason"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("completed")
            .to_owned()
    };

    Ok((
        outcome,
        json!({
            "plan_digest": spec["plan_digest"],
            "contract_kind": "agent-exec-v1",
            "target": target,
            "observed": observed,
            "authenticated": authenticated,
            "login_required": login_required,
            "login_verified": login_verified,
            "login_failed": login_failed,
            "reason": reason,
            "summary": worker_json["summary"],
            "checks": checks,
            "findings": worker_json["findings"],
            "uncovered": worker_json["uncovered"],
            "skills_used": worker_json["skills_used"],
            "skill_receipts": skill_receipts,
            "skill_sync_errors": staged.sync_errors,
            "provenance": provenance,
        }),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrubs_passwords_from_provenance_strings() {
        let scrubbed = scrub_secret(
            "python -c 'login(\"superadmin\", \"MySecretPass123!\")'",
            Some("MySecretPass123!"),
        );
        assert!(!scrubbed.contains("MySecretPass123!"));
        assert!(scrubbed.contains("[REDACTED]"));
    }

    #[test]
    fn builds_prompt_with_workspace_skill_catalog_and_without_plaintext_secret() {
        let spec = json!({
            "kind": "agent-exec-v1",
            "target": "http://127.0.0.1:8791/workbench?workspace=system-test-ws#evolution",
            "reference_urls": ["https://alidocs.dingtalk.com/i/nodes/abc"],
            "objective": "测试持续改进特性",
            "test_scope": "功能验证",
            "execution_constraints": {"read_only": true}
        });
        let prompt = build_worker_prompt(
            &spec,
            "当前工作空间已挂载以下按需技能：\n- `dingtalk-evidence`",
            true,
            "password",
            Some("超管"),
        );
        assert!(prompt.contains("dingtalk-evidence"));
        assert!(prompt.contains(".specus-auth-lease.json"));
        assert!(prompt.contains("超管"));
    }
}
