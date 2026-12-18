//! Workspace-level skill synchronization, staging, catalog generation, and host-side receipt
//! tracking for `agent-exec-v1`.
//!
//! Scope constraint (2026-12-18 user ruling):
//! Synchronizes and stages ONLY workspace-level skill sources provided in
//! `contract["workspace_skill_manifest"]` (`scope == "workspace"`). System-level and
//! project-level skill layers are deferred until designed.

use crate::{Result, coordinator::sha256};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const MAX_SKILL_FILE_BYTES: u64 = 4 * 1024 * 1024;
const GIT_TIMEOUT_SECS: u64 = 45;

pub(crate) struct StagedWorkspaceSkills {
    pub receipts: Vec<Value>,
    pub catalog_text: String,
    pub sync_errors: Vec<Value>,
}

fn cache_root() -> Result<PathBuf> {
    if let Some(dir) = env::var_os("RUNNER_DATA_DIR") {
        let p = PathBuf::from(dir).join("workspace-skills");
        fs::create_dir_all(&p)?;
        return Ok(p);
    }
    let p = env::temp_dir().join("specus-workspace-skills");
    fs::create_dir_all(&p)?;
    Ok(p)
}

fn safe_segment(raw: &str) -> String {
    raw.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect()
}

fn valid_git_address(addr: &str) -> Result<()> {
    let url = reqwest::Url::parse(addr)?;
    if !matches!(url.scheme(), "https" | "http" | "file")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("unsupported or unsafe workspace skill repository URL".into());
    }
    Ok(())
}

fn run_git(dir: &Path, args: &[&str]) -> Result<String> {
    let mut cmd = Command::new("git");
    cmd.current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .args([
            "--no-pager",
            "-c",
            "protocol.ext.allow=never",
            "-c",
            "credential.helper=",
        ])
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn()?;
    let deadline = Instant::now() + Duration::from_secs(GIT_TIMEOUT_SECS);
    loop {
        if let Some(status) = child.try_wait()? {
            let output = child.wait_with_output()?;
            if !status.success() {
                let err = String::from_utf8_lossy(&output.stderr);
                return Err(format!("git {:?} failed: {}", args, err.trim()).into());
            }
            return Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned());
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err("git sync timed out".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn sync_repo_snapshot(
    root: &Path,
    workspace_id: &str,
    source_id: i64,
    address: &str,
    git_ref: &str,
    verified_commit: Option<&str>,
) -> Result<(PathBuf, String)> {
    valid_git_address(address)?;
    let target_ref = verified_commit
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(git_ref);
    let key = sha256(format!("{workspace_id}:{source_id}:{address}:{target_ref}").as_bytes());
    let dest = root
        .join(safe_segment(workspace_id))
        .join(format!("source-{source_id}-{}", &key[..16]));
    let marker = dest.join(".specus-synced-commit");

    if marker.is_file()
        && let Ok(cached_commit) = fs::read_to_string(&marker)
    {
        let cached = cached_commit.trim();
        if !cached.is_empty() && verified_commit.is_none_or(|want| want == cached) {
            return Ok((dest, cached.to_owned()));
        }
    }

    if dest.exists() {
        let _ = fs::remove_dir_all(&dest);
    }
    fs::create_dir_all(&dest)?;
    run_git(&dest, &["init", "--quiet"])?;
    // Try fetching pinned commit first; if remote disallows fetching raw SHA, fall back to git_ref.
    if let Some(pin) = verified_commit.filter(|s| !s.trim().is_empty()) {
        if run_git(&dest, &["fetch", "--quiet", "--depth=1", "--no-tags", address, pin]).is_err() {
            run_git(&dest, &["fetch", "--quiet", "--depth=1", "--no-tags", address, git_ref])?;
        }
    } else {
        run_git(&dest, &["fetch", "--quiet", "--depth=1", "--no-tags", address, git_ref])?;
    }
    run_git(&dest, &["checkout", "--quiet", "FETCH_HEAD"])?;
    let observed = run_git(&dest, &["rev-parse", "HEAD"])?;
    if let Some(pin) = verified_commit.filter(|s| !s.trim().is_empty())
        && observed != pin
    {
        let _ = fs::remove_dir_all(&dest);
        return Err(format!("workspace skill commit mismatch: expected {pin}, got {observed}").into());
    }
    fs::write(&marker, format!("{observed}\n"))?;
    Ok((dest, observed))
}

fn copy_skill_dir(src_dir: &Path, dst_dir: &Path) -> Result<()> {
    fs::create_dir_all(dst_dir)?;
    for entry in fs::read_dir(src_dir)? {
        let entry = entry?;
        let ft = entry.file_type()?;
        if ft.is_symlink() {
            continue;
        }
        let src_path = entry.path();
        let name = entry.file_name();
        let dst_path = dst_dir.join(&name);
        if ft.is_dir() {
            if name == ".git" {
                continue;
            }
            copy_skill_dir(&src_path, &dst_path)?;
        } else if ft.is_file() {
            if entry.metadata()?.len() > MAX_SKILL_FILE_BYTES {
                continue;
            }
            fs::copy(&src_path, &dst_path)?;
        }
    }
    Ok(())
}

fn extract_skill_summary(skill_md: &str) -> String {
    let mut in_frontmatter = false;
    let mut desc = None;
    let mut heading = None;
    for (idx, line) in skill_md.lines().enumerate() {
        let t = line.trim();
        if idx == 0 && t == "---" {
            in_frontmatter = true;
            continue;
        }
        if in_frontmatter {
            if t == "---" {
                in_frontmatter = false;
                continue;
            }
            if let Some(rest) = t.strip_prefix("description:") {
                let cleaned = rest.trim().trim_matches('"').trim_matches('\'').trim();
                if !cleaned.is_empty() {
                    desc = Some(cleaned.to_owned());
                }
            }
            continue;
        }
        if heading.is_none() && t.starts_with('#') {
            heading = Some(t.trim_start_matches('#').trim().to_owned());
        } else if desc.is_none() && !t.is_empty() && !t.starts_with('#') {
            desc = Some(t.to_owned());
            break;
        }
    }
    let text = desc
        .or(heading)
        .unwrap_or_else(|| "工作空间技能包".to_owned());
    text.chars().take(180).collect()
}

fn discover_skill_files(repo_root: &Path) -> Vec<(String, PathBuf, String)> {
    let mut seen = HashSet::new();
    let mut found = Vec::new();

    // 1. Discover declared entries from `specus-skills.json` if present.
    let manifest_path = repo_root.join("specus-skills.json");
    if manifest_path.is_file()
        && let Ok(raw) = fs::read_to_string(&manifest_path)
        && let Ok(parsed) = serde_json::from_str::<Value>(&raw)
        && let Some(pkgs) = parsed["packages"].as_array()
    {
        for pkg in pkgs {
            if let Some(entries) = pkg["entries"].as_array() {
                for entry in entries {
                    if let Some(rel) = entry["path"].as_str() {
                        let clean_rel = rel.trim().replace('\\', "/");
                        let full = repo_root.join(&clean_rel);
                        if full.is_file()
                            && full
                                .canonicalize()
                                .ok()
                                .zip(repo_root.canonicalize().ok())
                                .is_some_and(|(a, b)| a.starts_with(b))
                            && seen.insert(clean_rel.clone())
                        {
                            let id = entry["id"]
                                .as_str()
                                .map(safe_segment)
                                .filter(|s| !s.is_empty())
                                .unwrap_or_else(|| {
                                    full.parent()
                                        .and_then(|p| p.file_name())
                                        .and_then(|n| n.to_str())
                                        .map(safe_segment)
                                        .unwrap_or_else(|| "skill".to_owned())
                                });
                            found.push((id, full, clean_rel));
                        }
                    }
                }
            }
        }
    }

    // 2. Scan standard `skills/*/SKILL.md` directories.
    let skills_dir = repo_root.join("skills");
    if skills_dir.is_dir()
        && let Ok(entries) = fs::read_dir(&skills_dir)
    {
        for entry in entries.flatten() {
            if entry.file_type().is_ok_and(|ft| ft.is_dir()) {
                let candidate = entry.path().join("SKILL.md");
                if candidate.is_file() {
                    let name = entry.file_name().to_string_lossy().to_string();
                    let rel = format!("skills/{name}/SKILL.md");
                    if seen.insert(rel.clone()) {
                        found.push((safe_segment(&name), candidate, rel));
                    }
                }
            }
        }
    }

    // 3. Scan top-level `*/SKILL.md` fallback.
    if let Ok(entries) = fs::read_dir(repo_root) {
        for entry in entries.flatten() {
            if entry.file_type().is_ok_and(|ft| ft.is_dir()) {
                let name = entry.file_name().to_string_lossy().to_string();
                if name == ".git" || name == "skills" {
                    continue;
                }
                let candidate = entry.path().join("SKILL.md");
                if candidate.is_file() {
                    let rel = format!("{name}/SKILL.md");
                    if seen.insert(rel.clone()) {
                        found.push((safe_segment(&name), candidate, rel));
                    }
                }
            }
        }
    }

    found
}

/// Synchronizes verified workspace-level skill repositories and stages discovered skills into
/// `<attempt_workspace>/.agents/skills/<skill_name>/` for on-demand Worker Agent reading.
pub(crate) fn stage_workspace_skills(
    manifest: &Value,
    attempt_workspace: &Path,
) -> Result<StagedWorkspaceSkills> {
    if manifest["scope"].as_str() != Some("workspace") {
        return Ok(StagedWorkspaceSkills {
            receipts: vec![],
            catalog_text: String::new(),
            sync_errors: vec![],
        });
    }
    let workspace_id = manifest["workspace_id"].as_str().unwrap_or("default");
    let sources = manifest["sources"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    if sources.is_empty() {
        return Ok(StagedWorkspaceSkills {
            receipts: vec![],
            catalog_text: String::new(),
            sync_errors: vec![],
        });
    }

    let root = cache_root()?;
    let skills_stage_root = attempt_workspace.join(".agents").join("skills");
    fs::create_dir_all(&skills_stage_root)?;

    let mut receipts = Vec::new();
    let mut sync_errors = Vec::new();
    let mut catalog_lines = Vec::new();
    let mut used_names = HashSet::new();

    for src in sources {
        let source_id = src["source_id"].as_i64().unwrap_or(0);
        let source_name = src["name"].as_str().unwrap_or("workspace-skill").to_owned();
        let Some(address) = src["address"].as_str() else {
            continue;
        };
        let git_ref = src["git_ref"].as_str().unwrap_or("refs/heads/main");
        let verified_commit = src["verified_commit"].as_str();

        let (repo_dir, commit) = match sync_repo_snapshot(
            &root,
            workspace_id,
            source_id,
            address,
            git_ref,
            verified_commit,
        ) {
            Ok(pair) => pair,
            Err(err) => {
                sync_errors.push(json!({
                    "source_id": source_id,
                    "source_name": source_name,
                    "address": address,
                    "error": err.to_string(),
                }));
                continue;
            }
        };

        for (raw_name, skill_md_path, rel_path) in discover_skill_files(&repo_dir) {
            let mut skill_name = raw_name;
            if !used_names.insert(skill_name.clone()) {
                skill_name = format!("{skill_name}-s{source_id}");
                used_names.insert(skill_name.clone());
            }
            let Some(skill_src_dir) = skill_md_path.parent() else {
                continue;
            };
            let dst_dir = skills_stage_root.join(&skill_name);
            if copy_skill_dir(skill_src_dir, &dst_dir).is_err() {
                continue;
            }
            let bytes = match fs::read(dst_dir.join("SKILL.md")) {
                Ok(b) => b,
                Err(_) => continue,
            };
            let digest = sha256(&bytes);
            let summary = extract_skill_summary(&String::from_utf8_lossy(&bytes));
            let staged_rel = format!(".agents/skills/{skill_name}/SKILL.md");
            catalog_lines.push(format!(
                "- `{skill_name}`（路径：`{staged_rel}`，来源：`{source_name}` #{source_id}@{short_commit}）：{summary}",
                short_commit = &commit[..commit.len().min(8)]
            ));
            receipts.push(json!({
                "scope": "workspace",
                "source_id": source_id,
                "source_name": source_name,
                "commit": commit,
                "skill_name": skill_name,
                "relative_path": rel_path,
                "staged_path": staged_rel,
                "sha256": digest,
                "stage": "loaded",
            }));
        }
    }

    let catalog_text = if catalog_lines.is_empty() {
        String::new()
    } else {
        format!(
            "当前工作空间已挂载以下按需技能（位于工作目录 `.agents/skills/` 下，遇到相关任务或文档时请先读取对应 `SKILL.md` 按规范执行）：\n{}",
            catalog_lines.join("\n")
        )
    };

    Ok(StagedWorkspaceSkills {
        receipts,
        catalog_text,
        sync_errors,
    })
}

/// Upgrades skill receipts from `loaded` -> `used` strictly based on host-observed tool calls
/// (never trusting Worker self-claims alone).
pub(crate) fn mark_skills_used_from_provenance(receipts: &mut [Value], tool_calls: &[Value]) {
    for receipt in receipts.iter_mut() {
        let skill_name = receipt["skill_name"].as_str().unwrap_or("");
        let staged_path = receipt["staged_path"].as_str().unwrap_or("");
        if skill_name.is_empty() {
            continue;
        }
        let needle_unix = staged_path.to_ascii_lowercase();
        let needle_win = needle_unix.replace('/', "\\");
        let needle_dir = format!(".agents/skills/{}", skill_name.to_ascii_lowercase());
        let needle_dir_win = needle_dir.replace('/', "\\");
        for (idx, call) in tool_calls.iter().enumerate() {
            let text = call.to_string().to_ascii_lowercase();
            if text.contains(&needle_unix)
                || text.contains(&needle_win)
                || text.contains(&needle_dir)
                || text.contains(&needle_dir_win)
            {
                receipt["stage"] = json!("used");
                receipt["used_by_tool_call_index"] = json!(idx);
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upgrades_loaded_skill_receipt_to_used_only_on_host_observed_read() {
        let mut receipts = vec![
            json!({"skill_name": "dingtalk-evidence", "staged_path": ".agents/skills/dingtalk-evidence/SKILL.md", "stage": "loaded"}),
            json!({"skill_name": "tapd-test-basis", "staged_path": ".agents/skills/tapd-test-basis/SKILL.md", "stage": "loaded"}),
        ];
        let tool_calls = vec![
            json!({"type": "command_execution", "command": "Get-Content .agents/skills/dingtalk-evidence/SKILL.md", "exit_code": 0}),
        ];
        mark_skills_used_from_provenance(&mut receipts, &tool_calls);
        assert_eq!(receipts[0]["stage"], "used");
        assert_eq!(receipts[0]["used_by_tool_call_index"], 0);
        assert_eq!(receipts[1]["stage"], "loaded");
    }
}
