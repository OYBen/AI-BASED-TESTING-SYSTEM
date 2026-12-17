use std::{fs, io::Read, path::Path};

use axum::body::Bytes;
use serde::Deserialize;
use serde_json::Value;

use crate::evidence::{digest, valid_digest};

const MAX_MANIFEST: u64 = 64 * 1024;
const MAX_BUNDLE: u64 = 128 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Catalog {
    package: String,
    size_bytes: u64,
    sha256: String,
    manifest: Value,
}

pub(crate) struct ExecutionNodeRelease {
    pub(crate) catalog: Value,
    pub(crate) name: String,
    pub(crate) sha256: String,
    pub(crate) zip: Bytes,
}

impl ExecutionNodeRelease {
    pub(crate) fn dual(&self)->bool{
        self.catalog["manifest"]["supportedModes"].as_array().is_some_and(|m|m.iter().any(|v|v=="isolated-worker-pair"))
    }
    pub(crate) fn matches_pair(&self,headers:&axum::http::HeaderMap)->bool{
        self.dual() && [("runner.exe","x-specus-runner"),("runner-inspector.exe","x-specus-inspector")].iter().all(|(name,key)|{
            headers.get(*key).and_then(|v|v.to_str().ok()).is_some_and(|hash|self.catalog["manifest"]["files"].as_array().is_some_and(|files|
                files.iter().any(|f|f["name"]==*name && f["sha256"]==hash)))
        })
    }

    pub(crate) fn production_supported(&self)->bool {
        let manifest=&self.catalog["manifest"];
        manifest["supportedModes"].as_array().is_some_and(|modes|
                modes.iter().any(|mode|mode=="enrolled-supervised-worker"))
    }

    pub(crate) fn planner_supported(&self)->bool {
        let manifest=&self.catalog["manifest"];
        manifest["supportedModes"].as_array().is_some_and(|modes|
                modes.iter().any(|mode|mode=="enrolled-supervised-planner"))
    }

    pub(crate) fn load() -> Result<Option<Self>, String> {
        let directory = std::env::var_os("COORDINATOR_EXECUTION_NODE_RELEASE_DIR");
        let name = std::env::var_os("COORDINATOR_EXECUTION_NODE_RELEASE_MANIFEST");
        let (directory, name) = match (directory, name) {
            (None, None) => return Ok(None),
            (Some(directory), Some(name)) => (directory, name),
            _ => return Err("execution node release requires directory and catalog".into()),
        };
        let name = name
            .to_str()
            .ok_or("invalid execution node catalog basename")?;
        let directory = Path::new(&directory)
            .canonicalize()
            .map_err(|_| "cannot resolve execution node release directory")?;
        let raw = read(&directory, name, ".json", MAX_MANIFEST)?;
        let catalog: Catalog =
            serde_json::from_slice(&raw).map_err(|_| "invalid execution node catalog")?;
        if !valid_digest(&catalog.sha256)
            || !catalog.manifest.is_object()
            || catalog.size_bytes == 0
            || catalog.size_bytes > MAX_BUNDLE
            || !name
                .strip_suffix(".json")
                .is_some_and(|stem| catalog.package.strip_suffix(".zip") == Some(stem))
        {
            return Err("execution node catalog and package identity do not match".into());
        }
        let zip = read(&directory, &catalog.package, ".zip", catalog.size_bytes)?;
        if !zip.starts_with(b"PK\x03\x04")
            || zip.len() as u64 != catalog.size_bytes
            || digest(&zip) != catalog.sha256
        {
            return Err("execution node release file does not match its catalog".into());
        }
        Ok(Some(Self {
            catalog: serde_json::from_slice(&raw).map_err(|_| "invalid execution node catalog")?,
            name: catalog.package,
            sha256: catalog.sha256,
            zip: Bytes::from(zip),
        }))
    }
}

fn read(directory: &Path, name: &str, suffix: &str, limit: u64) -> Result<Vec<u8>, String> {
    if name.len() > 160
        || !name.ends_with(suffix)
        || !name
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err("invalid execution node release basename".into());
    }
    let file = directory.join(name);
    let resolved = file
        .canonicalize()
        .map_err(|_| "cannot resolve execution node release file")?;
    if resolved.parent() != Some(directory) || !resolved.is_file() {
        return Err("execution node release must be a file in the configured directory".into());
    }
    let mut data = Vec::new();
    fs::File::open(&resolved)
        .and_then(|file| file.take(limit + 1).read_to_end(&mut data))
        .map_err(|_| "cannot read execution node release file")?;
    if data.len() as u64 > limit {
        return Err("execution node release exceeds its configured size".into());
    }
    Ok(data)
}
