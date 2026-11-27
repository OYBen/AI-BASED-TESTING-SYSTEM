use std::{
    collections::{HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::Path,
};

use serde::{Deserialize, Serialize};

use crate::{
    Result,
    coordinator::{Claim, sha256},
    workspace::Workspace,
};

const MAX_ARTIFACT_BYTES: usize = 256 * 1024;
const MAX_ROLE_PACK_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum ArtifactKind {
    Agents,
    Skill,
    Hook,
    Rules,
    Knowledge,
}

#[derive(Serialize)]
pub struct Receipt {
    id: String,
    version: String,
    digest: String,
    kind: ArtifactKind,
    path: String,
    disposition: &'static str,
}

pub fn materialize(claim: &Claim, workspace: &Workspace, store: &Path) -> Result<Vec<Receipt>> {
    let typed: Vec<_> = claim
        .manifest
        .assets
        .iter()
        .filter_map(|asset| asset.kind.map(|kind| (asset, kind)))
        .collect();
    if typed.is_empty() {
        return Ok(Vec::new());
    }
    if !matches!(
        claim.role_id.as_str(),
        "test-leader" | "test-worker" | "test-auditor" | "test-asset" | "test-repeator"
    ) {
        return Err("typed artifact manifest is not assigned to an implemented role".into());
    }

    let mut counts = HashMap::new();
    let mut used_ids = HashSet::new();
    for (asset, kind) in &typed {
        if !valid_key(&asset.id) || !valid_key(&asset.version) {
            return Err("typed artifact id and version must be portable identifiers".into());
        }
        if !used_ids.insert(asset.id.to_ascii_lowercase()) {
            return Err("typed artifact ids must be unique within a role pack".into());
        }
        *counts.entry(*kind).or_insert(0) += 1;
    }
    for kind in ArtifactKind::REQUIRED {
        if !counts.contains_key(&kind) {
            return Err(
                format!("required typed artifact kind {} is missing", kind.as_str()).into(),
            );
        }
    }
    if counts[&ArtifactKind::Agents] != 1 {
        return Err("typed role pack requires exactly one AGENTS instruction artifact".into());
    }

    let role_dir = workspace.path().join("roles").join(&claim.role_id);
    fs::create_dir_all(&role_dir)?;
    let root = role_dir.canonicalize()?;
    if root != role_dir {
        return Err("typed role pack is outside its attempt workspace".into());
    }

    let mut receipts = Vec::with_capacity(typed.len());
    let mut total_bytes = 0;
    for (asset, kind) in typed {
        let bytes = read_artifact(&store.join(&asset.digest), &asset.id)?;
        if sha256(&bytes) != asset.digest {
            return Err(
                format!("typed artifact {} has a content digest mismatch", asset.id).into(),
            );
        }
        total_bytes += bytes.len();
        if total_bytes > MAX_ROLE_PACK_BYTES {
            return Err("typed role pack exceeds 4 MiB of text".into());
        }
        let within_role = kind.location(&asset.id);
        let target = root.join(&within_role);
        let parent = target.parent().ok_or("typed artifact path has no parent")?;
        fs::create_dir_all(parent)?;
        if !parent.canonicalize()?.starts_with(&root) {
            return Err("typed artifact path is outside its role directory".into());
        }
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&target)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        let written = read_artifact(&target, &asset.id)?;
        if sha256(&written) != asset.digest {
            return Err(format!(
                "materialized artifact {} does not match its digest",
                asset.id
            )
            .into());
        }
        receipts.push(Receipt {
            id: asset.id.clone(),
            version: asset.version.clone(),
            digest: asset.digest.clone(),
            kind,
            path: format!("roles/{}/{within_role}", claim.role_id),
            disposition: if kind == ArtifactKind::Hook {
                "verified_disabled"
            } else {
                "materialized"
            },
        });
    }
    Ok(receipts)
}

impl ArtifactKind {
    const REQUIRED: [Self; 5] = [
        Self::Agents,
        Self::Skill,
        Self::Hook,
        Self::Rules,
        Self::Knowledge,
    ];

    fn as_str(self) -> &'static str {
        match self {
            Self::Agents => "agents",
            Self::Skill => "skill",
            Self::Hook => "hook",
            Self::Rules => "rules",
            Self::Knowledge => "knowledge",
        }
    }

    fn location(self, id: &str) -> String {
        match self {
            Self::Agents => "AGENTS.md".into(),
            Self::Skill => format!("skills/artifact-{id}/SKILL.md"),
            Self::Hook => format!("hooks/artifact-{id}.disabled.txt"),
            Self::Rules => format!("rules/artifact-{id}.txt"),
            Self::Knowledge => format!("knowledge/artifact-{id}.md"),
        }
    }
}

fn valid_key(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && !value.ends_with('.')
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'+'))
}

fn read_artifact(path: &Path, id: &str) -> Result<Vec<u8>> {
    if !fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file()) {
        return Err(
            format!("required typed artifact {id} is missing or is not a regular file").into(),
        );
    }
    let mut bytes = Vec::new();
    File::open(path)?
        .take((MAX_ARTIFACT_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_ARTIFACT_BYTES {
        return Err(format!("typed artifact {id} exceeds 256 KiB").into());
    }
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| format!("typed artifact {id} must be UTF-8 text"))?;
    if text.trim().is_empty() || text.contains('\0') {
        return Err(format!("typed artifact {id} has no valid text").into());
    }
    Ok(bytes)
}
