use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

use tempfile::{Builder, TempDir};

use crate::{Result, coordinator::Claim, path_from_env};

pub struct Workspace {
    directory: TempDir,
    temp: PathBuf,
    id: String,
}

impl Workspace {
    pub fn new(claim: &Claim) -> Result<Self> {
        let root = path_from_env("RUNNER_DATA_DIR", "artifacts/runner");
        fs::create_dir_all(&root)?;
        let root = root.canonicalize()?;
        if root.parent().is_none() {
            return Err("RUNNER_DATA_DIR cannot be a filesystem root".into());
        }
        let directory = Builder::new()
            .prefix(&format!(
                "attempt-{}-{}-",
                claim.attempt_id, claim.generation
            ))
            .tempdir_in(&root)?;
        let location = directory.path().canonicalize()?;
        if location.parent() != Some(root.as_path()) || location != directory.path() {
            return Err("created workspace is outside the controlled Runner directory".into());
        }
        let id = location
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("created workspace has no portable identifier")?
            .to_owned();
        let temp = location.join("tmp");
        fs::create_dir(&temp)?;
        Ok(Self {
            directory,
            temp,
            id,
        })
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    #[cfg(windows)]
    pub fn inspector_outbox(&self) -> Result<PathBuf> {
        self.directory
            .path()
            .parent()
            .map(|root| root.join("inspector-outbox"))
            .ok_or_else(|| "attempt workspace has no Runner directory".into())
    }

    pub(crate) fn path(&self) -> &Path {
        self.directory.path()
    }

    pub fn configure_process(&self, command: &mut Command) {
        command
            .current_dir(self.path())
            .env_clear()
            // Preserve browser discovery and platform startup. Task credentials and
            // arbitrary Node preload variables stay out of the managed process.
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
                    "PLAYWRIGHT_BROWSERS_PATH",
                    "DISPLAY",
                    "WAYLAND_DISPLAY",
                ]
                .into_iter()
                .filter_map(|name| env::var_os(name).map(|value| (name, value))),
            )
            .env("TEMP", &self.temp)
            .env("TMP", &self.temp)
            .env("TMPDIR", &self.temp);
    }
}
