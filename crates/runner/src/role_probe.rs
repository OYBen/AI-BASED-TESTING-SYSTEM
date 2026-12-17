use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process::{ChildStdin, Command, Stdio},
    sync::mpsc::Receiver,
    time::{Duration, Instant},
};

use serde_json::{Value, json};

use crate::{
    DISPATCH_ROLES, Result,
    coordinator::{Asset, Claim, Manifest, sha256, verify_file},
    role_load::{self, ArtifactKind},
    supervisor::{EXIT_TIMEOUT, ManagedChild, read_frames, write_message},
    workspace::Workspace,
};

const SERVER_VERSION: &str = "0.146.0";
const DEADLINE: Duration = Duration::from_secs(15);
const PROJECT_MARKER: &str = ".role-probe-root";

pub fn run() -> Result<()> {
    let store = tempfile::tempdir()?;
    let mut roles = Vec::new();
    for (index, role) in DISPATCH_ROLES.into_iter().enumerate() {
        roles.push(
            probe_role(store.path(), role, index as i64 + 1)
                .map_err(|error| format!("{role} role preflight: {error}"))?,
        );
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "schema_version": 1,
            "mode": "local_synthetic_discovery",
            "app_server_version": SERVER_VERSION,
            "model_calls_performed": false,
            "roles": roles,
        }))?
    );
    Ok(())
}

fn probe_role(store: &Path, role: &str, id: i64) -> Result<Value> {
    let skill_id = format!("{role}-synthetic-skill");
    let skill_name = format!("artifact-{skill_id}");
    let claim = fixture_manifest(store, role, id, &skill_id, &skill_name)?;
    let workspace = Workspace::new(&claim)?;
    claim.verify_manifest(store, role)?;
    let receipts = role_load::materialize(&claim, &workspace, store)?;
    let directory = workspace.path().join("roles").join(role);
    let expected_instruction = directory.join("AGENTS.md");
    let skill_suffix = format!("skills/{skill_name}/SKILL.md");
    let relative_skill = format!(".agents/{skill_suffix}");
    let expected_skill = directory.join(&relative_skill);
    fs::create_dir_all(
        expected_skill
            .parent()
            .ok_or("fixture skill has no parent")?,
    )?;
    fs::copy(directory.join(&skill_suffix), &expected_skill)?;
    let skill = &claim.manifest.assets[1];
    verify_file(&expected_skill, &skill.digest)?;
    fs::write(directory.join(PROJECT_MARKER), "")?;
    let cwd = directory
        .to_str()
        .ok_or("fixture workspace path is not UTF-8")?;

    // Trust only the generated role in an empty Codex home. No user auth is copied.
    let home = workspace.path().join("probe-codex-home");
    fs::create_dir(&home)?;
    fs::write(
        home.join("config.toml"),
        format!(
            "[projects.{}]\ntrust_level = \"trusted\"\n",
            serde_json::to_string(cwd)?,
        ),
    )?;
    let mut command = Command::new(env::var_os("CODEX_BIN").unwrap_or_else(|| "codex".into()));
    workspace.configure_process(&mut command);
    command
        .current_dir(&directory)
        .env("CODEX_HOME", &home)
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .args([
            "app-server",
            "--listen",
            "stdio://",
            "-c",
            "approval_policy=\"never\"",
            "-c",
            "sandbox_mode=\"read-only\"",
            "-c",
            "project_root_markers=[\".role-probe-root\"]",
            "-c",
            "project_doc_max_bytes=32768",
            "-c",
            "mcp_servers={}",
            "-c",
            "orchestrator.mcp.enabled=false",
            "-c",
            "features.hooks=false",
            "-c",
            "features.apps=false",
            "-c",
            "features.plugins=false",
            "-c",
            "features.remote_plugin=false",
            "-c",
            "features.remote_control=false",
            "-c",
            "features.memories=false",
            "-c",
            "check_for_update_on_startup=false",
            "-c",
            "web_search=\"disabled\"",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = ManagedChild::spawn(&mut command)?;
    let mut app = ProbeClient {
        deadline: Instant::now() + DEADLINE,
        frames: read_frames(&mut child.process)?,
        input: child
            .process
            .stdin
            .take()
            .ok_or("App Server stdin missing")?,
    };
    let initialized = app.request(
        1,
        "initialize",
        json!({
            "clientInfo": {"name": "abts-role-probe", "version": env!("CARGO_PKG_VERSION")},
            "capabilities": {"experimentalApi": true},
        }),
    )?;
    let version = initialized["userAgent"]
        .as_str()
        .and_then(|agent| agent.split_ascii_whitespace().next())
        .and_then(|agent| agent.rsplit_once('/'))
        .map(|(_, version)| version);
    if version != Some(SERVER_VERSION) {
        return Err("App Server version differs from the validated protocol".into());
    }
    if canonical(&initialized["codexHome"])? != home.canonicalize()? {
        return Err("App Server did not confirm the generated Codex home".into());
    }
    write_message(&mut app.input, &json!({"method":"initialized"}))?;
    let config = app.request(2, "config/read", json!({"cwd":cwd, "includeLayers":false}))?;
    if !config["config"]["mcp_servers"]
        .as_object()
        .is_some_and(|servers| servers.is_empty())
        || config["config"]["features"]["hooks"] != false
    {
        return Err("App Server did not confirm empty MCP and disabled Hooks".into());
    }
    let thread = app.request(
        3,
        "thread/start",
        json!({
            "cwd": cwd, "ephemeral": true, "runtimeWorkspaceRoots": [cwd],
            "permissions": ":read-only", "approvalPolicy": "never",
            "dynamicTools": [], "selectedCapabilityRoots": [],
        }),
    )?;
    verify_thread(&thread, &directory, &expected_instruction)?;
    verify_file(&expected_instruction, &claim.manifest.assets[0].digest)?;
    let skills = app.request(4, "skills/list", json!({"cwds":[cwd], "forceReload":true}))?;
    let background_skills = verify_skills(&skills, &directory, &expected_skill, &skill_name)?;
    verify_file(&expected_skill, &skill.digest)?;
    let hooks = app.request(5, "hooks/list", json!({"cwds":[cwd]}))?;
    let hook_list = discovered_for(&hooks, &directory)?;
    if !hook_list["hooks"].as_array().is_some_and(Vec::is_empty) {
        return Err("the role probe unexpectedly discovered Hook definitions".into());
    }
    drop(app);
    child.wait_success(EXIT_TIMEOUT)?;
    Ok(json!({
        "role_id":role,
        "workspace_id":workspace.id(),
        "cwd":format!("roles/{role}"),
        "ephemeral":true,
        "runtime_workspace_roots":[format!("roles/{role}")],
        "instruction_sources":[{"path":"AGENTS.md","digest":claim.manifest.assets[0].digest}],
        "project_skill":{"name":skill_name,"path":relative_skill,"scope":"repo","enabled":true,"digest":skill.digest},
        "ambient_skill_metadata_count":background_skills,
        "skill_discovery_error_count":0,
        "hooks":{"state":"disabled_unobserved","discovered_count":0,"trust":null},
        "mcp_servers_disabled":true,
        "materialized_artifacts":receipts,
        "process_exit_confirmed":true,
    }))
}

fn fixture_manifest(
    store: &Path,
    role: &str,
    id: i64,
    skill_id: &str,
    skill_name: &str,
) -> Result<Claim> {
    let mut assets = Vec::new();
    for (artifact, kind, body) in [
        (
            format!("{role}-agents"),
            ArtifactKind::Agents,
            format!("# {role} fixture\nInstructions for this generated discovery fixture only.\n"),
        ),
        (
            skill_id.into(),
            ArtifactKind::Skill,
            format!(
                "---\nname: {skill_name}\ndescription: Synthetic discovery fixture for {role}.\n---\n# Local fixture\n"
            ),
        ),
        (
            format!("{role}-hook"),
            ArtifactKind::Hook,
            format!("Disabled Hook record for {role}.\n"),
        ),
        (
            format!("{role}-rules"),
            ArtifactKind::Rules,
            format!("Frozen fixture rules for {role}.\n"),
        ),
        (
            format!("{role}-knowledge"),
            ArtifactKind::Knowledge,
            format!("Synthetic knowledge for {role}.\n"),
        ),
    ] {
        let digest = sha256(body.as_bytes());
        fs::write(store.join(&digest), body)?;
        assets.push(Asset {
            id: artifact,
            version: "1".into(),
            digest,
            kind: Some(kind),
        });
    }
    let digest = sha256(&serde_json::to_vec(&assets)?);
    Ok(Claim {
        runtime_order_resources: Vec::new(),
        runtime_fixture_tool:false,
        tool_scope:None,
        workspace_execution: None,
        task_id: id,
        project_id: "synthetic-role-discovery".into(),
        objective: String::new(),
        expectation: String::new(),
        attempt_id: id,
        generation: 1,
        lease_expires_at: 0,
        role_id: role.into(),
        manifest: Manifest {
            digest,
            assets,
            role_id: role.into(),
            envelope: None,
        },
        repeat_context: None,
        defect_context: None,
        seal_context: None,
        impact_context: None,
    })
}

fn canonical(path: &Value) -> Result<PathBuf> {
    let path = Path::new(
        path.as_str()
            .ok_or("App Server discovery path is missing")?,
    );
    if !path.is_absolute() {
        return Err("App Server discovery path is not absolute".into());
    }
    path.canonicalize()
        .map_err(|_| "App Server discovery path cannot be verified".into())
}

fn verify_thread(thread: &Value, directory: &Path, instruction: &Path) -> Result<()> {
    let Some([root]) = thread["runtimeWorkspaceRoots"]
        .as_array()
        .map(Vec::as_slice)
    else {
        return Err("App Server did not confirm exactly one runtime workspace root".into());
    };
    if canonical(root)? != directory
        || canonical(&thread["cwd"])? != directory
        || thread["thread"]["ephemeral"] != true
        || !thread["thread"]["path"].is_null()
        || !thread["thread"]["turns"]
            .as_array()
            .is_some_and(Vec::is_empty)
        || thread["approvalPolicy"] != "never"
        || thread["sandbox"]["type"] != "readOnly"
        || thread["sandbox"]["networkAccess"] != false
        || thread["activePermissionProfile"]["id"] != ":read-only"
    {
        return Err("App Server did not confirm isolated ephemeral thread settings".into());
    }
    let Some([observed]) = thread["instructionSources"].as_array().map(Vec::as_slice) else {
        return Err("App Server must discover exactly the allowlisted role AGENTS.md".into());
    };
    if canonical(observed)? != instruction {
        return Err("App Server discovered a non-allowlisted instruction source".into());
    }
    Ok(())
}

fn discovered_for<'a>(response: &'a Value, directory: &Path) -> Result<&'a Value> {
    let Some([entry]) = response["data"].as_array().map(Vec::as_slice) else {
        return Err("App Server did not return exactly one discovery scope".into());
    };
    if canonical(&entry["cwd"])? != directory
        || !entry["errors"].as_array().is_some_and(Vec::is_empty)
    {
        return Err("App Server discovery scope or error list did not pass validation".into());
    }
    Ok(entry)
}

fn verify_skills(response: &Value, directory: &Path, skill: &Path, name: &str) -> Result<usize> {
    let entry = discovered_for(response, directory)?;
    let skills = entry["skills"]
        .as_array()
        .ok_or("App Server skill list missing")?;
    let mut found = false;
    let mut ambient = 0;
    for item in skills {
        match item["scope"].as_str() {
            Some("repo")
                if !found
                    && item["name"] == name
                    && item["enabled"] == true
                    && canonical(&item["path"])? == skill =>
            {
                found = true
            }
            Some("user" | "system" | "admin") if item["name"] != name => ambient += 1,
            _ => return Err("App Server discovered an unexpected or disabled role skill".into()),
        }
    }
    if found {
        Ok(ambient)
    } else {
        Err("App Server did not discover the required role skill".into())
    }
}

struct ProbeClient {
    deadline: Instant,
    frames: Receiver<io::Result<Vec<u8>>>,
    input: ChildStdin,
}

impl ProbeClient {
    fn request(&mut self, id: u64, method: &'static str, params: Value) -> Result<Value> {
        write_message(
            &mut self.input,
            &json!({"id":id,"method":method,"params":params}),
        )?;
        loop {
            let raw = self
                .frames
                .recv_timeout(self.deadline.saturating_duration_since(Instant::now()))
                .map_err(|_| {
                    format!("App Server did not reply to {method} before the deadline")
                })??;
            let frame: Value = serde_json::from_slice(&raw)?;
            if let Some(notification) = frame["method"].as_str() {
                if frame.get("id").is_some()
                    || notification.starts_with("turn/")
                    || notification.starts_with("hook/")
                {
                    return Err("unexpected App Server approval, turn, or Hook event".into());
                }
            }
            if frame["id"] == id {
                if frame.get("error").is_some() {
                    return Err(format!("App Server rejected {method}").into());
                }
                return frame
                    .get("result")
                    .cloned()
                    .ok_or_else(|| format!("App Server {method} result missing").into());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thread_discovery_rejects_extra_or_substituted_instruction_sources() {
        let temp = tempfile::tempdir().unwrap();
        let cwd = temp.path().canonicalize().unwrap();
        let allowed = cwd.join("AGENTS.md");
        let extra = cwd.join("AGENTS.override.md");
        fs::write(&allowed, "# fixture").unwrap();
        fs::write(&extra, "# unrelated instructions").unwrap();
        let mut response = json!({
            "cwd":cwd, "runtimeWorkspaceRoots":[cwd],
            "thread":{"ephemeral":true,"path":null,"turns":[]},
            "approvalPolicy":"never", "sandbox":{"type":"readOnly","networkAccess":false},
            "activePermissionProfile":{"id":":read-only"},
            "instructionSources":[allowed],
        });
        assert!(verify_thread(&response, &cwd, &allowed).is_ok());
        response["instructionSources"] = json!([allowed, extra]);
        assert!(verify_thread(&response, &cwd, &allowed).is_err());
        response["instructionSources"] = json!([extra]);
        assert!(verify_thread(&response, &cwd, &allowed).is_err());
    }

    #[test]
    fn skill_discovery_rejects_missing_disabled_or_cross_role_skill() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let cwd = root.join("test-leader");
        let sibling = root.join("test-worker");
        fs::create_dir(&cwd).unwrap();
        fs::create_dir(&sibling).unwrap();
        let allowed = cwd.join("SKILL.md");
        let foreign = sibling.join("SKILL.md");
        fs::write(&allowed, "# current role").unwrap();
        fs::write(&foreign, "# other role").unwrap();
        let allowed_entry =
            json!({"name":"role-fixture","scope":"repo","enabled":true,"path":allowed});
        let mut response = json!({"data":[{"cwd":cwd,"errors":[],"skills":[allowed_entry]}]});
        assert_eq!(
            verify_skills(&response, &cwd, &allowed, "role-fixture").unwrap(),
            0
        );
        response["data"][0]["skills"] = json!([]);
        assert!(verify_skills(&response, &cwd, &allowed, "role-fixture").is_err());
        response["data"][0]["skills"] = json!([allowed_entry]);
        response["data"][0]["skills"][0]["path"] = json!(foreign);
        assert!(verify_skills(&response, &cwd, &allowed, "role-fixture").is_err());
        response["data"][0]["skills"] = json!([allowed_entry]);
        response["data"][0]["skills"][0]["enabled"] = json!(false);
        assert!(verify_skills(&response, &cwd, &allowed, "role-fixture").is_err());
    }
}
