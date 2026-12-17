#[cfg(windows)]
#[path = "../inspector_node.rs"]
mod node;
#[cfg(windows)]
#[allow(dead_code)]
#[path = "../execution_node_wire.rs"]
mod execution_node_wire;
#[cfg(windows)]
#[path = "../shared_codex_inspect.rs"]
mod shared_codex_inspect;

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    let result = if std::env::args().skip(1).eq(["enrollment-validate-once"]) {
        execution_node_wire::inspect_once().map_err(|error| error.to_string())
    } else if std::env::args().skip(1).eq(["shared-codex-inspect-once"]) {
        shared_codex_inspect::run(shared_codex_inspect::Stage::Inspect).map_err(|error| error.to_string())
    } else if std::env::args().skip(1).eq(["shared-codex-prepare-once"]) {
        shared_codex_inspect::run(shared_codex_inspect::Stage::Prepare).map_err(|error| error.to_string())
    } else if std::env::args().skip(1).eq(["shared-codex-attach-once"]) {
        shared_codex_inspect::run(shared_codex_inspect::Stage::Attach).map_err(|error| error.to_string())
    } else {
        node::run().map_err(|error| error.to_string())
    };
    match result {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("runner-inspector: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    eprintln!("runner-inspector requires the Windows Job Object backend");
    std::process::ExitCode::FAILURE
}
