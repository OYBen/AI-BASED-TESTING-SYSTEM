use std::collections::HashSet;

use crate::model::{Asset, Error, LoadProvenance, RoleArtifactDisposition, RoleArtifactKind};

pub(crate) fn validate_manifest(assets: &[Asset]) -> Result<(), Error> {
    use RoleArtifactKind::{Agents, Hook, Knowledge, Rules, Skill};

    if !assets.iter().any(|asset| asset.kind.is_some()) {
        return Ok(());
    }
    let mut identifiers = HashSet::new();
    for asset in assets.iter().filter(|asset| asset.kind.is_some()) {
        if !portable_key(&asset.id)
            || !portable_key(&asset.version)
            || !identifiers.insert(asset.id.to_ascii_lowercase())
        {
            return Err(Error::BadRequest(
                "invalid or duplicate role artifact identifier",
            ));
        }
    }
    if assets
        .iter()
        .filter(|asset| asset.kind == Some(Agents))
        .count()
        != 1
        || [Skill, Hook, Rules, Knowledge]
            .iter()
            .any(|kind| !assets.iter().any(|asset| asset.kind == Some(*kind)))
    {
        return Err(Error::BadRequest(
            "role artifact set is incomplete or ambiguous",
        ));
    }
    Ok(())
}

fn portable_key(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && !value.ends_with('.')
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.+".contains(&byte))
}

pub(crate) fn validate_loaded(
    assets: &[Asset],
    role: &str,
    workspace_id: Option<&str>,
    provenance: &[LoadProvenance],
) -> Result<(), Error> {
    use RoleArtifactDisposition::{Materialized, VerifiedDisabled};
    use RoleArtifactKind::{Agents, Hook, Knowledge, Rules, Skill};

    let mut artifacts = assets
        .iter()
        .filter_map(|asset| asset.kind.map(|kind| (asset, kind)));
    if artifacts.clone().count() != provenance.len()
        || (!provenance.is_empty() && workspace_id.is_none())
    {
        return Err(Error::Conflict(
            "role artifact receipt does not match the frozen manifest",
        ));
    }
    if !artifacts
        .by_ref()
        .zip(provenance)
        .all(|((asset, kind), proof)| {
            let artifact = &asset.id;
            let path = match kind {
                Agents => String::from("AGENTS.md"),
                Skill => format!("skills/artifact-{artifact}/SKILL.md"),
                Hook => format!("hooks/artifact-{artifact}.disabled.txt"),
                Rules => format!("rules/artifact-{artifact}.txt"),
                Knowledge => format!("knowledge/artifact-{artifact}.md"),
            };
            let disposition = if kind == Hook {
                VerifiedDisabled
            } else {
                Materialized
            };
            proof.id == asset.id
                && proof.version == asset.version
                && proof.digest == asset.digest
                && proof.kind == kind
                && proof.path == format!("roles/{role}/{path}")
                && proof.disposition == disposition
        })
    {
        return Err(Error::Conflict(
            "role artifact receipt does not match the frozen manifest",
        ));
    }
    Ok(())
}
