use std::process::Command;

pub(crate) fn app_server_command(executable: &std::ffi::OsStr) -> Command {
    configured_server(executable, false)
}

pub(crate) fn configured_server(executable: &std::ffi::OsStr, isolated: bool) -> Command {
    let mut command = Command::new(executable);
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
