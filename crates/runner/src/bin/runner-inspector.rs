#[cfg(windows)]
#[path = "../inspector_node.rs"]
mod node;

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    match node::run() {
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
