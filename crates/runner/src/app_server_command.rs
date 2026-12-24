use std::process::Command;

pub(crate) fn app_server_command(executable: &std::ffi::OsStr) -> Command {
    configured_server(executable, false)
}

// Platform-local intake retains its normal private Codex process even on a Runner machine.
fn desktop_scope(command:Option<&str>)->bool { command!=Some("master-codex-turn") }
#[test]
fn session_name_host_scope(){
    assert!(!desktop_scope(Some("master-codex-turn")));
    assert!(desktop_scope(Some("dispatch-watch")));
    assert!(desktop_scope(Some("master-planning-watch")));
}

pub(crate) fn configured_server(executable: &std::ffi::OsStr, isolated: bool) -> Command {
    // Bind only real local Codex runs. Fixtures and other executables retain their own transport.
    let state=std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from)
        .map(|p|p.join("SPECUS").join("SessionHost"));
    let cli=std::path::Path::new(executable).file_name().unwrap_or_default().to_string_lossy().to_ascii_lowercase();
    let mut command=if let Some(dir)=state.filter(|p|desktop_scope(std::env::args_os().nth(1).as_deref().and_then(std::ffi::OsStr::to_str)) && p.join("link.bin").is_file() && matches!(cli.as_str(),"codex"|"codex.exe"|"codex.cmd")){
        let mut client=Command::new("python.exe");
        client.args(["-I","-B","-u","-c",include_str!("session_client.py")]).arg(dir).arg(executable);
        client
    }else{Command::new(executable)};
    command
        .env_clear()
        .envs(
            [
                "PATH",
                "SystemRoot",
                "WINDIR",
                "LOCALAPPDATA",
                "USERPROFILE",
                "HOME",
                "XDG_CACHE_HOME",
                "XDG_RUNTIME_DIR",
                "TEMP",
                "TMP",
                "TMPDIR",
            ]
            .into_iter()
            .filter_map(|name| std::env::var_os(name).map(|value| (name, value))),
        )
        .args([
            "app-server",
            "--listen",
            "stdio://",
            "-c",
            "model_provider=\"openai\"",
            "-c",
            "chatgpt_base_url=\"https://chatgpt.com/backend-api\"",
            "-c",
            "approval_policy=\"never\"",
            "-c",
            "sandbox_mode=\"read-only\"",
            "-c",
            "mcp_servers={}",
            "-c",
            "features.apps=false",
            "-c",
            "features.plugins=false",
            "-c",
            "features.hooks=false",
            "-c",
            "features.memories=false",
            "-c",
            "features.multi_agent=false",
            "-c",
            "features.goals=false",
            "-c",
            "orchestrator.skills.enabled=false",
            "-c",
            "orchestrator.mcp.enabled=false",
            "-c",
            "include_environment_context=false",
            "-c",
            "include_apps_instructions=false",
            "-c",
            "allow_login_shell=false",
            "-c",
            "forced_login_method=\"chatgpt\"",
            "-c",
            "web_search=\"disabled\"",
            "-c",
            "project_doc_max_bytes=0",
            "-c",
            "notify=[]",
        ]);
    // A fresh CODEX_HOME has no node_repl transport. Creating a partial MCP
    // stanza on that path prevents the server from parsing its configuration.
    if !isolated {
        command.args(["-c", "mcp_servers.node_repl.enabled=false"]);
    }
    command
}
