use crate::{
    Result,
    coordinator::{Coordinator, sha256},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    env, fs,
    io::{Read, Seek, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const LIMIT: usize = 8 * 1024 * 1024;
const MAX_TOTAL: usize = 64 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
struct Repository {
    source_id: i64,
    workspace_id: String,
    project_id: Option<String>,
    address: String,
    git_ref: String,
    commit: String,
    #[serde(default)]
    fallback_commits: Vec<String>,
    layout_version: i64,
}

impl Repository {
    fn same_location(&self, previous: &Self) -> bool {
        self.source_id == previous.source_id
            && self.workspace_id == previous.workspace_id
            && self.project_id == previous.project_id
            && self.address == previous.address
            && self.git_ref == previous.git_ref
            && self.layout_version == previous.layout_version
    }

    fn allows(&self, previous: &Self) -> bool {
        self.same_location(previous)
            && (self.commit == previous.commit || self.fallback_commits.contains(&previous.commit))
    }
}

#[derive(Deserialize)]
struct Manifest {
    runner_id: String,
    generation: String,
    expires_at: i64,
    repositories: Vec<Repository>,
}

#[derive(Deserialize, Serialize)]
struct FileRecord {
    path: String,
    digest: String,
}

#[derive(Deserialize, Serialize)]
struct Snapshot {
    repository: Repository,
    files: Vec<FileRecord>,
    entries: Vec<Value>,
}

#[derive(Deserialize, Serialize)]
struct Activation {
    repository: Repository,
    generation: String,
    snapshot: String,
}

fn seconds() -> Result<i64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_secs()
        .try_into()?)
}

fn key(repo: &Repository) -> Result<String> {
    Ok(sha256(&serde_json::to_vec(&(
        &repo.workspace_id,
        &repo.project_id,
        repo.source_id,
    ))?))
}

fn data_root(runner_id: &str) -> Result<PathBuf> {
    let root = PathBuf::from(
        env::var_os("RUNNER_KNOWLEDGE_ROOT").ok_or("configure RUNNER_KNOWLEDGE_ROOT")?,
    );
    fs::create_dir_all(&root)?;
    let root = root.canonicalize()?;
    let owner = root.join("runner-owner");
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&owner)
    {
        Ok(mut file) => {
            file.write_all(runner_id.as_bytes())?;
            file.sync_all()?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            if fs::read_to_string(&owner)? != runner_id {
                return Err("knowledge root belongs to another Runner".into());
            }
        }
        Err(error) => return Err(error.into()),
    }
    Ok(root)
}

fn valid_hash(value: &str) -> bool {
    matches!(value.len(), 40 | 64)
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

fn valid_component(value: &str) -> bool {
    let stem = value
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    !value.is_empty()
        && value.len() <= 100
        && value != "."
        && value != ".."
        && !value.ends_with(['.', ' '])
        && !matches!(
            stem.as_str(),
            "CON"
                | "PRN"
                | "AUX"
                | "NUL"
                | "COM1"
                | "COM2"
                | "COM3"
                | "COM4"
                | "COM5"
                | "COM6"
                | "COM7"
                | "COM8"
                | "COM9"
                | "LPT1"
                | "LPT2"
                | "LPT3"
                | "LPT4"
                | "LPT5"
                | "LPT6"
                | "LPT7"
                | "LPT8"
                | "LPT9"
        )
        && value
            .as_bytes()
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || b"._- ".contains(b))
}

enum Origin {
    Local(PathBuf),
    Https(String),
}

fn address(repo: &Repository, local_root: Option<&Path>) -> Result<Origin> {
    let url = reqwest::Url::parse(&repo.address)?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("repository address contains forbidden URL components".into());
    }
    if url.scheme() == "file" {
        let allowed = local_root
            .ok_or("local repository root is not configured")?
            .canonicalize()?;
        let target = url
            .to_file_path()
            .map_err(|_| "invalid local repository path")?
            .canonicalize()?;
        if !target.starts_with(&allowed) || target == allowed {
            return Err("repository is outside the configured local root".into());
        }
        if !target.join(".git").is_dir() && !target.join("objects").is_dir() {
            return Err("local knowledge source is not a standalone Git repository".into());
        }
        return Ok(Origin::Local(target));
    }
    let host = url
        .host_str()
        .ok_or("knowledge repository requires an allowed host")?;
    let hosts = env::var("RUNNER_KNOWLEDGE_GIT_HOSTS").unwrap_or_default();
    if url.scheme() != "https"
        || url.port().is_some()
        || !hosts.split(',').any(|name| name.trim() == host)
    {
        return Err("repository is outside the configured HTTPS hosts".into());
    }
    Ok(Origin::Https(repo.address.clone()))
}

fn git(dir: &Path, args: &[&str], limit: usize) -> Result<Vec<u8>> {
    let mut output = tempfile::tempfile()?;
    let mut command = Command::new("git");
    command
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .env_remove("GIT_CONFIG_COUNT")
        .env_remove("GIT_CONFIG_PARAMETERS")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
        .args([
            "--no-pager",
            "--no-replace-objects",
            "-c",
            "protocol.ext.allow=never",
            "-c",
            "protocol.file.allow=always",
            "-c",
            "http.followRedirects=false",
            "-c",
            "http.lowSpeedLimit=128",
            "-c",
            "http.lowSpeedTime=15",
            "-c",
            "credential.helper=",
        ])
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::from(output.try_clone()?))
        .stderr(Stdio::null());
    let mut child = command.spawn()?;
    let until = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(status) = child.try_wait()? {
            if !status.success() {
                return Err("Git repository operation failed".into());
            }
            break;
        }
        if Instant::now() >= until || output.metadata()?.len() > limit as u64 {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Git repository operation exceeded its limits".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    if output.metadata()?.len() > limit as u64 {
        return Err("Git output exceeded its limit".into());
    }
    output.rewind()?;
    let mut bytes = Vec::new();
    output.read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn prepare(
    root: &Path,
    repo: &Repository,
    local_root: Option<&Path>,
) -> std::result::Result<PathBuf, &'static str> {
    if repo.layout_version != 1 || !valid_hash(&repo.commit) {
        return Err("invalid_commit");
    }
    let source = address(repo, local_root).map_err(|_| "fetch_failed")?;
    let remote;
    let git_dir = match source {
        Origin::Local(ref path) => path.as_path(),
        Origin::Https(ref url) => {
            remote = tempfile::tempdir_in(root).map_err(|_| "activation_failed")?;
            git(
                remote.path(),
                &["init", "--bare", "--quiet", "--template="],
                1024,
            )
            .map_err(|_| "activation_failed")?;
            git(
                remote.path(),
                &[
                    "fetch",
                    "--quiet",
                    "--depth=1",
                    "--no-tags",
                    "--",
                    url,
                    &repo.commit,
                ],
                1024,
            )
            .map_err(|_| "fetch_failed")?;
            remote.path()
        }
    };
    let target = match source {
        Origin::Local(_) => format!("{}^{{commit}}", repo.commit),
        Origin::Https(_) => "FETCH_HEAD^{commit}".to_owned(),
    };
    let actual =
        git(git_dir, &["rev-parse", "--verify", &target], 256).map_err(|_| "fetch_failed")?;
    if std::str::from_utf8(&actual)
        .map_err(|_| "invalid_commit")?
        .trim()
        != repo.commit
    {
        return Err("invalid_commit");
    }
    let tree = git(
        git_dir,
        &["ls-tree", "-rz", &repo.commit, "--", "skills", "knowledge"],
        1024 * 1024,
    )
    .map_err(|_| "invalid_layout")?;
    let stage = tempfile::tempdir_in(root).map_err(|_| "activation_failed")?;
    let mut files = Vec::new();
    let mut entries = Vec::new();
    let mut folded = HashSet::new();
    let mut size = 0usize;
    for raw in tree.split(|b| *b == 0).filter(|bytes| !bytes.is_empty()) {
        let line = std::str::from_utf8(raw).map_err(|_| "invalid_layout")?;
        let (meta, relative) = line.split_once('\t').ok_or("invalid_layout")?;
        let fields: Vec<_> = meta.split_ascii_whitespace().collect();
        let parts: Vec<_> = relative.split('/').collect();
        if fields.len() != 3
            || !matches!(fields[0], "100644" | "100755")
            || fields[1] != "blob"
            || !valid_hash(fields[2])
            || parts.len() < 2
            || !parts.iter().all(|part| valid_component(part))
            || relative.len() > 238
            || !matches!(parts[0], "skills" | "knowledge")
            || (parts[0] == "skills" && parts.len() < 3)
            || !folded.insert(relative.to_ascii_lowercase())
            || files.len() >= 1000
        {
            return Err("invalid_layout");
        }
        let bytes =
            git(git_dir, &["cat-file", "blob", fields[2]], LIMIT).map_err(|_| "invalid_layout")?;
        size += bytes.len();
        if size > MAX_TOTAL {
            return Err("invalid_layout");
        }
        let hash = sha256(&bytes);
        let file = stage.path().join(relative);
        fs::create_dir_all(file.parent().ok_or("invalid_layout")?)
            .map_err(|_| "activation_failed")?;
        let mut output = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(file)
            .map_err(|_| "invalid_layout")?;
        output
            .write_all(&bytes)
            .and_then(|_| output.sync_all())
            .map_err(|_| "activation_failed")?;
        files.push(FileRecord {
            path: relative.into(),
            digest: hash.clone(),
        });
        if (parts[0] == "skills" && parts.len() == 3 && parts[2] == "SKILL.md")
            || parts[0] == "knowledge"
        {
            entries.push(json!({"relative_path":relative,"digest":hash,
                "kind":if parts[0]=="skills" {"skill"} else {"knowledge"}}));
        }
    }
    if files.iter().any(|file| {
        file.path.starts_with("skills/")
            && !entries.iter().any(|entry| {
                entry["kind"] == "skill"
                    && entry["relative_path"]
                        .as_str()
                        .and_then(|path| path.strip_suffix("SKILL.md"))
                        .is_some_and(|prefix| file.path.starts_with(prefix))
            })
    }) || entries.is_empty()
    {
        return Err("invalid_layout");
    }
    let snapshot = Snapshot {
        repository: repo.clone(),
        files,
        entries,
    };
    let index = serde_json::to_vec(&snapshot).map_err(|_| "activation_failed")?;
    let snapshot_id = sha256(&index);
    let mut file =
        fs::File::create(stage.path().join("index.json")).map_err(|_| "activation_failed")?;
    file.write_all(&index)
        .and_then(|_| file.sync_all())
        .map_err(|_| "activation_failed")?;
    drop(file);
    let destination = root.join(snapshot_id);
    if destination.exists() {
        if !valid_snapshot(&destination, repo) {
            return Err("activation_failed");
        }
        return Ok(destination);
    }
    if let Err(_error) = fs::rename(stage.path(), &destination)
        && !valid_snapshot(&destination, repo)
    {
        #[cfg(test)]
        eprintln!("snapshot directory installation failed: {_error}");
        return Err("activation_failed");
    }
    Ok(destination)
}

fn valid_snapshot(path: &Path, repo: &Repository) -> bool {
    let Ok(index) = fs::read(path.join("index.json")) else {
        return false;
    };
    if path.file_name().and_then(|s| s.to_str()) != Some(sha256(&index).as_str()) {
        return false;
    }
    let Ok(snap) = serde_json::from_slice::<Snapshot>(&index) else {
        return false;
    };
    let Ok(canonical) = path.canonicalize() else {
        return false;
    };
    snap.repository.same_location(repo)
        && snap.repository.commit == repo.commit
        && !snap.entries.is_empty()
        && snap.files.iter().all(|item| {
            item.path.split('/').all(valid_component)
                && path
                    .join(&item.path)
                    .canonicalize()
                    .is_ok_and(|p| p.starts_with(&canonical))
                && fs::symlink_metadata(path.join(&item.path))
                    .is_ok_and(|meta| meta.is_file() && !meta.file_type().is_symlink())
                && fs::read(path.join(&item.path)).is_ok_and(|bytes| sha256(&bytes) == item.digest)
        })
}

fn load_activation(path: &Path, versions: &Path) -> Option<Activation> {
    let saved: Activation = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
    let snapshot = versions.join(&saved.snapshot);
    let canonical = versions.canonicalize().ok()?;
    (valid_hash(&saved.snapshot)
        && snapshot
            .canonicalize()
            .is_ok_and(|p| p.parent() == Some(canonical.as_path()))
        && valid_snapshot(&snapshot, &saved.repository))
    .then_some(saved)
}

fn activate(path: &Path, value: &Activation) -> Result<()> {
    let mut file =
        tempfile::NamedTempFile::new_in(path.parent().ok_or("missing activation parent")?)?;
    serde_json::to_writer(&mut file, value)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    #[cfg(unix)]
    fs::File::open(path.parent().ok_or("missing activation parent")?)?.sync_all()?;
    Ok(())
}

fn valid_manifest(manifest: &Manifest, runner_id: &str) -> Result<()> {
    if manifest.runner_id != runner_id
        || !valid_hash(&manifest.generation)
        || manifest.expires_at <= seconds()?
    {
        return Err("knowledge authorization is expired or belongs to another Runner".into());
    }
    Ok(())
}

pub(crate) fn synchronize(coordinator: &Coordinator) -> Result<()> {
    let root = data_root(coordinator.runner_id())?;
    let versions = root.join("versions");
    fs::create_dir_all(&versions)?;
    let local = env::var_os("RUNNER_KNOWLEDGE_LOCAL_REPOS").map(PathBuf::from);
    let manifest: Manifest = serde_json::from_value(coordinator.knowledge_manifest()?)?;
    valid_manifest(&manifest, coordinator.runner_id())?;
    for repo in &manifest.repositories {
        let path = root.join(format!("active-{}.json", key(repo)?));
        let initial = load_activation(&path, &versions);
        let prepared = if let Some(saved) = initial.as_ref().filter(|prev| {
            repo.same_location(&prev.repository) && repo.commit == prev.repository.commit
        }) {
            Ok(versions.join(&saved.snapshot))
        } else {
            prepare(&versions, repo, local.as_deref())
        };
        let current: Manifest = serde_json::from_value(coordinator.knowledge_manifest()?)?;
        valid_manifest(&current, coordinator.runner_id())?;
        if current.generation != manifest.generation || !current.repositories.contains(repo) {
            return Err("knowledge authorization changed before activation".into());
        }
        let event = tempfile::Builder::new()
            .prefix("event-")
            .tempfile_in(&root)?;
        let event_id = event
            .path()
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("invalid event ID")?;
        let (status, active, error) = match prepared {
            Ok(snapshot) => {
                let id = snapshot
                    .file_name()
                    .and_then(|name| name.to_str())
                    .ok_or("invalid snapshot path")?;
                activate(
                    &path,
                    &Activation {
                        repository: repo.clone(),
                        generation: current.generation.clone(),
                        snapshot: id.into(),
                    },
                )?;
                ("active", Some(repo.commit.as_str()), None)
            }
            Err(code) => (
                "failed",
                initial
                    .as_ref()
                    .filter(|prior| repo.allows(&prior.repository))
                    .map(|prior| prior.repository.commit.as_str()),
                Some(code),
            ),
        };
        coordinator.knowledge_sync_report(&json!({"event_id":event_id,"generation":current.generation,
            "source_id":repo.source_id,"workspace_id":repo.workspace_id,"project_id":repo.project_id,"commit":repo.commit,
            "active_commit":active,"status":status,"error_code":error,"data_root":root.to_str()}))?;
    }
    Ok(())
}

fn stage_snapshot(snapshot: &Path, stage: &Path, key: &str) -> Result<(usize, Vec<Value>)> {
    let index: Snapshot = serde_json::from_slice(&fs::read(snapshot.join("index.json"))?)?;
    let mut entries = Vec::new();
    for file in &index.files {
        let (directory, inner) = file
            .path
            .split_once('/')
            .ok_or("invalid knowledge snapshot path")?;
        let output = if directory == "skills" {
            let (skill, rest) = inner
                .split_once('/')
                .ok_or("invalid knowledge skill path")?;
            stage
                .join("skills")
                .join(format!("{}-{skill}", &key[..16]))
                .join(rest)
        } else {
            stage.join(directory).join(&key).join(inner)
        };
        fs::create_dir_all(output.parent().ok_or("missing knowledge target parent")?)?;
        let original = snapshot.join(&file.path);
        if !original
            .canonicalize()?
            .starts_with(snapshot.canonicalize()?)
        {
            return Err("knowledge file is outside its snapshot".into());
        }
        let bytes = fs::read(original)?;
        if sha256(&bytes) != file.digest {
            return Err("knowledge snapshot changed".into());
        }
        let mut local = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&output)?;
        local.write_all(&bytes)?;
        if let Some(entry) = index
            .entries
            .iter()
            .find(|entry| entry["relative_path"] == file.path)
        {
            entries.push(
                json!({"relative_path":file.path,"path":output.strip_prefix(stage)?,
                "digest":file.digest,"kind":entry["kind"]}),
            );
        }
    }
    Ok((index.entries.len(), entries))
}

pub(crate) fn materialize(
    coordinator: &Coordinator,
    claim: &crate::coordinator::Claim,
    workspace: &crate::workspace::Workspace,
) -> Result<Vec<Value>> {
    if env::var_os("RUNNER_KNOWLEDGE_ROOT").is_none() {
        return Ok(vec![]);
    }
    let root = data_root(coordinator.runner_id())?;
    let versions = root.join("versions");
    let manifest: Manifest = serde_json::from_value(coordinator.knowledge_for_attempt(claim)?)?;
    valid_manifest(&manifest, coordinator.runner_id())?;
    let stage = tempfile::tempdir_in(workspace.path())?;
    let mut mounted = Vec::new();
    for repo in &manifest.repositories {
        let key = key(repo)?;
        let pointer = root.join(format!("active-{key}.json"));
        let Some(active) =
            load_activation(&pointer, &versions).filter(|active| repo.allows(&active.repository))
        else {
            continue;
        };
        let snapshot = versions.join(&active.snapshot);
        let (entry_count, entries) = stage_snapshot(&snapshot, stage.path(), &key)?;
        mounted.push(json!({"source_id":repo.source_id,"commit":active.repository.commit,"snapshot":active.snapshot,
            "workspace_id":repo.workspace_id,"project_id":repo.project_id,
            "entry_count":entry_count,"basis":".agents","scope_key":key,"generation":manifest.generation,
            "repository_address":repo.address,"git_ref":repo.git_ref,"entries":entries}));
    }
    if mounted.is_empty() {
        return Ok(mounted);
    }
    let current: Manifest = serde_json::from_value(coordinator.knowledge_for_attempt(claim)?)?;
    valid_manifest(&current, coordinator.runner_id())?;
    if current.generation != manifest.generation || current.repositories != manifest.repositories {
        return Err("knowledge authorization changed before materialization".into());
    }
    fs::rename(stage.path(), workspace.path().join(".agents"))?;
    Ok(mounted)
}

pub(crate) fn discovered_skills(workspace: &Path, response: &Value) -> Vec<Value> {
    let root = workspace.join(".agents").join("skills");
    let (Ok(workspace), Ok(root)) = (workspace.canonicalize(), root.canonicalize()) else {
        return vec![];
    };
    let Some([scope]) = response["data"].as_array().map(Vec::as_slice) else {
        return vec![];
    };
    if !scope["cwd"]
        .as_str()
        .is_some_and(|cwd| Path::new(cwd).canonicalize().is_ok_and(|p| p == workspace))
        || !scope["errors"].as_array().is_some_and(Vec::is_empty)
    {
        return vec![];
    }
    let Ok(observed_at) = seconds() else {
        return vec![];
    };
    scope["skills"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|skill| {
            if skill["scope"] != "repo" || skill["enabled"] != true {
                return None;
            }
            let path = Path::new(skill["path"].as_str()?).canonicalize().ok()?;
            let path = path.strip_prefix(&root).ok()?;
            if path.components().count() != 2 || path.file_name()?.to_str()? != "SKILL.md" {
                return None;
            }
            let name = skill["name"].as_str()?;
            if name.is_empty() || name.len() > 128 || name.chars().any(char::is_control) {
                return None;
            }
            Some(json!({"name":name,"path":path.to_str()?,"observed_at":observed_at}))
        })
        .take(32)
        .collect()
}

pub(crate) fn authorizes_mounted_revision(repository: &Value, entry: &Value) -> bool {
    repository["source_id"] == entry["source_id"]
        && repository["workspace_id"] == entry["workspace_id"]
        && repository["project_id"] == entry["project_id"]
        && repository["address"] == entry["repository_address"]
        && entry["repository_address"].is_string()
        && repository["git_ref"] == entry["git_ref"]
        && entry["git_ref"].is_string()
        && (repository["commit"] == entry["commit"]
            || repository["fallback_commits"]
                .as_array()
                .is_some_and(|values| values.contains(&entry["commit"])))
}

pub(crate) fn report_discovery(
    coordinator: &Coordinator,
    claim: &crate::coordinator::Claim,
    workspace: &crate::workspace::Workspace,
    mounted: &[Value],
    proofs: &Value,
) -> Result<()> {
    let Some(observations) = proofs.as_array().filter(|items| !items.is_empty()) else {
        return Ok(());
    };
    let current = coordinator.knowledge_for_attempt(claim)?;
    let repositories = current["repositories"]
        .as_array()
        .ok_or("invalid attempt knowledge repositories")?;
    let generation = current["generation"]
        .as_str()
        .filter(|value| valid_hash(value))
        .ok_or("invalid attempt knowledge authorization generation")?;
    for observed in observations {
        let Some(path) = observed["path"].as_str() else {
            continue;
        };
        let local = Path::new("skills").join(path);
        for source in mounted.iter().filter(|source| {
            repositories
                .iter()
                .any(|repo| authorizes_mounted_revision(repo, source))
        }) {
            let matched = source["entries"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|skill| {
                    skill["path"]
                        .as_str()
                        .is_some_and(|p| Path::new(p) == local)
                });
            let Some(skill) = matched else {
                continue;
            };
            let local_path = Path::new(".agents").join(&local);
            let bytes = fs::read(workspace.path().join(&local_path))?;
            let digest = sha256(&bytes);
            if skill["digest"] != digest {
                continue;
            }
            let agent = format!("{}:{}", coordinator.runner_id(), claim.role_id);
            let observation = json!({"method":"skills/list","scope":"repo","enabled":true,"name":observed["name"]});
            let proof = json!({"kind":"codex_discovery","runner_id":coordinator.runner_id(),"attempt_id":claim.attempt_id,
                "source_id":source["source_id"],"commit":source["commit"],"relative_path":skill["relative_path"],
                "digest":digest,"local_path":local_path,"agent_id":agent,"observation":observation,
                "frozen_authorization_generation":source["generation"],"observed_at":observed["observed_at"]});
            let evidence = coordinator.upload(claim, &proof.to_string())?;
            let event_id = sha256(format!("codex-discovery:{}", evidence.digest).as_bytes());
            coordinator.knowledge_evidence_report(&json!({"event_id":event_id,"generation":generation,
                "source_id":source["source_id"],"workspace_id":source["workspace_id"],"project_id":source["project_id"],
                "commit":source["commit"],"relative_path":skill["relative_path"],"local_path":local_path,
                "digest":digest,"name":observed["name"],"kind":"skill","state":"discovered",
                "agent_id":agent,"attempt_id":claim.attempt_id,"evidence_ref":evidence.digest}))?;
        }
    }
    Ok(())
}

pub(crate) fn periodic(next: &mut Instant) {
    if env::var_os("RUNNER_KNOWLEDGE_ROOT").is_none() || Instant::now() < *next {
        return;
    }
    let period = env::var("RUNNER_KNOWLEDGE_SYNC_SECONDS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(60)
        .clamp(10, 3600);
    if Coordinator::from_env()
        .and_then(|coordinator| synchronize(&coordinator))
        .is_err()
    {
        eprintln!("knowledge synchronization did not complete");
    }
    *next = Instant::now() + Duration::from_secs(period);
}
#[cfg(test)]
mod tests {
    use super::*;

    fn commit(source: &Path, label: &str) -> String {
        git(source, &["add", "."], 1024).unwrap();
        git(
            source,
            &[
                "-c",
                "user.name=SPECUS fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "commit",
                "-qm",
                label,
            ],
            1024,
        )
        .unwrap();
        String::from_utf8(git(source, &["rev-parse", "HEAD"], 128).unwrap())
            .unwrap()
            .trim()
            .into()
    }

    #[test]
    fn knowledge_sync_two_roots_reload_and_preserve_last_complete_version() {
        let root = tempfile::tempdir().unwrap();
        let repos = root.path().join("repos");
        let source = repos.join("fixture");
        fs::create_dir_all(source.join("skills/one")).unwrap();
        fs::create_dir_all(source.join("knowledge")).unwrap();
        git(
            &source,
            &["init", "-b", "main", "--quiet", "--template="],
            1024,
        )
        .unwrap();
        fs::write(source.join("skills/one/SKILL.md"), "# Synthetic skill").unwrap();
        fs::write(source.join("knowledge/note.md"), "version one").unwrap();
        let original = commit(&source, "one");
        let a = root.path().join("runner-a");
        let b = root.path().join("runner-b");
        fs::create_dir(&a).unwrap();
        fs::create_dir(&b).unwrap();
        let url = reqwest::Url::from_file_path(&source).unwrap().to_string();
        let mut repo = Repository {
            source_id: 1,
            workspace_id: "local".into(),
            project_id: Some("a".into()),
            address: url,
            git_ref: "refs/heads/main".into(),
            commit: original.clone(),
            fallback_commits: vec![],
            layout_version: 1,
        };
        let installed_a = prepare(&a, &repo, Some(&repos)).unwrap();
        let installed_b = prepare(&b, &repo, Some(&repos)).unwrap();
        for (root, installed) in [(&a, installed_a), (&b, installed_b)] {
            let index: Snapshot =
                serde_json::from_slice(&fs::read(installed.join("index.json")).unwrap()).unwrap();
            assert_eq!(index.entries.len(), 2);
            let state = Activation {
                repository: repo.clone(),
                generation: "first".into(),
                snapshot: installed.file_name().unwrap().to_str().unwrap().into(),
            };
            activate(&root.join("active.json"), &state).unwrap();
            assert_eq!(
                load_activation(&root.join("active.json"), root)
                    .unwrap()
                    .repository
                    .commit,
                original
            );
        }
        fs::write(source.join("knowledge/note.md"), "version two").unwrap();
        let current = commit(&source, "two");
        repo.commit = current.clone();
        let installed = prepare(&a, &repo, Some(&repos)).unwrap();
        activate(
            &a.join("active.json"),
            &Activation {
                repository: repo.clone(),
                generation: "second".into(),
                snapshot: installed.file_name().unwrap().to_str().unwrap().into(),
            },
        )
        .unwrap();
        repo.commit = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into();
        assert_eq!(
            prepare(&b, &repo, Some(&repos)).unwrap_err(),
            "fetch_failed"
        );
        assert_eq!(
            load_activation(&a.join("active.json"), &a)
                .unwrap()
                .repository
                .commit,
            current
        );
        assert_eq!(
            load_activation(&b.join("active.json"), &b)
                .unwrap()
                .repository
                .commit,
            original
        );
        let previous = load_activation(&b.join("active.json"), &b)
            .unwrap()
            .repository;
        assert!(!repo.allows(&previous));
        repo.fallback_commits.push(original.clone());
        assert!(repo.allows(&previous));
        let frozen = load_activation(&b.join("active.json"), &b).unwrap();
        let stage = tempfile::tempdir_in(root.path()).unwrap();
        let key = key(&repo).unwrap();
        let (entries, assets) =
            stage_snapshot(&b.join(&frozen.snapshot), stage.path(), &key).unwrap();
        assert_eq!(entries, 2);
        assert_eq!(assets.len(), 2);
        assert_eq!(
            fs::read_to_string(stage.path().join("knowledge").join(&key).join("note.md")).unwrap(),
            "version one"
        );
        let workspace = tempfile::tempdir_in(root.path()).unwrap();
        fs::rename(stage.path(), workspace.path().join(".agents")).unwrap();
        let advertised = workspace.path().join(".agents").join(
            assets.iter().find(|item| item["kind"] == "skill").unwrap()["path"]
                .as_str()
                .unwrap(),
        );
        let response = json!({"data":[{"cwd":workspace.path(),"errors":[],"skills":[
            {"scope":"repo","enabled":true,"name":"one","path":advertised},
            {"scope":"system","enabled":true,"name":"ambient","path":advertised},
            {"scope":"repo","enabled":false,"name":"disabled","path":advertised}
        ]}]});
        assert_eq!(discovered_skills(workspace.path(), &response).len(), 1);
        assert!(discovered_skills(b.as_path(), &response).is_empty());
        repo.fallback_commits.clear();
        assert!(!repo.allows(&previous));
        assert!(valid_snapshot(
            &b.join(
                load_activation(&b.join("active.json"), &b)
                    .unwrap()
                    .snapshot
            ),
            &previous
        ));
    }
}
