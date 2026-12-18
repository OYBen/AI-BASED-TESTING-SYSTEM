//! Workspace-level skill source resolution for `agent-exec-v1`.
//!
//! Scope constraint (2026-12-18 user ruling):
//! Currently resolves ONLY workspace-level skill repositories (`project_id IS NULL`,
//! `category = 'skill'`, `source_type = 'git'`, `active = 1`). System-level and
//! project-level skill layering are explicitly deferred until designed.

use rusqlite::{Transaction, params};
use serde_json::{Value, json};

use crate::model::Error;

pub(super) fn resolve_workspace_skills(
    tx: &Transaction<'_>,
    workspace_id: &str,
) -> Result<Value, Error> {
    let mut stmt = tx.prepare(
        "SELECT s.id, s.name, s.address, s.git_ref, s.index_revision,
                (SELECT v.observed_commit
                 FROM knowledge_verified_commits v
                 WHERE v.source_id = s.id AND v.checked_revision = s.index_revision
                 ORDER BY v.checked_at DESC LIMIT 1) AS observed_commit
         FROM knowledge_sources s
         WHERE s.workspace_id = ?1
           AND s.project_id IS NULL
           AND s.active = 1
           AND s.category = 'skill'
           AND s.source_type = 'git'
           AND s.usage IN ('input', 'both')
         ORDER BY s.id ASC",
    )?;
    let rows = stmt
        .query_map(params![workspace_id], |r| {
            Ok(json!({
                "source_id": r.get::<_, i64>(0)?,
                "name": r.get::<_, String>(1)?,
                "address": r.get::<_, String>(2)?,
                "git_ref": r.get::<_, String>(3)?,
                "index_revision": r.get::<_, i64>(4)?,
                "verified_commit": r.get::<_, Option<String>>(5)?,
            }))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    Ok(json!({
        "schema_version": 1,
        "scope": "workspace",
        "workspace_id": workspace_id,
        "sources": rows,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;

    #[test]
    fn resolves_only_workspace_level_active_skill_git_sources() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(&dir.path().join("db.sqlite"), dir.path().join("ev")).unwrap();
        let now = 1_760_000_000;
        let tx = store.db.transaction().unwrap();
        tx.execute(
            "INSERT INTO workspaces(id,organization_id) VALUES('ws-a','org1')",
            [],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO workspace_projects(workspace_id,id,display_name) VALUES('ws-a','p1','P1')",
            [],
        )
        .unwrap();
        // Workspace-level active skill git source (MUST include)
        tx.execute(
            "INSERT INTO knowledge_sources(id,workspace_id,project_id,name,description,address,category,usage,source_type,git_ref,index_revision,active,updated_at)
             VALUES(13,'ws-a',NULL,'SPECUS 统一技能仓库','工作空间技能','https://github.com/OYBen/AI-BASED-TESTING-SYSTEM-SKILLS.git','skill','input','git','refs/heads/main',2,1,?1)",
            [now],
        )
        .unwrap();
        tx.execute(
            "INSERT INTO knowledge_git_checks(source_id,nonce,observed_commit,checked_at,checked_by,checked_revision)
             VALUES(13,'n1','e457059517aec9be21853be479690edc3d3b61df',?1,'u1',2)",
            [now],
        )
        .unwrap();
        tx.execute(
            "INSERT OR IGNORE INTO knowledge_verified_commits(source_id,checked_revision,observed_commit,checked_at,checked_by)
             VALUES(13,2,'e457059517aec9be21853be479690edc3d3b61df',?1,'u1')",
            [now],
        )
        .unwrap();
        // Project-level skill source (MUST exclude per workspace-only scope)
        tx.execute(
            "INSERT INTO knowledge_sources(id,workspace_id,project_id,name,description,address,category,usage,source_type,git_ref,index_revision,active,updated_at)
             VALUES(14,'ws-a','p1','Project Skill','项目技能','https://github.com/example/proj-skill.git','skill','input','git','refs/heads/main',1,1,?1)",
            [now],
        )
        .unwrap();
        // Workspace-level non-skill knowledge source (MUST exclude)
        tx.execute(
            "INSERT INTO knowledge_sources(id,workspace_id,project_id,name,description,address,category,usage,source_type,git_ref,index_revision,active,updated_at)
             VALUES(15,'ws-a',NULL,'Docs','文档','https://github.com/example/docs.git','knowledge','input','git','refs/heads/main',1,1,?1)",
            [now],
        )
        .unwrap();

        let manifest = resolve_workspace_skills(&tx, "ws-a").unwrap();
        assert_eq!(manifest["scope"], "workspace");
        assert_eq!(manifest["workspace_id"], "ws-a");
        let sources = manifest["sources"].as_array().unwrap();
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0]["source_id"], 13);
        assert_eq!(
            sources[0]["verified_commit"],
            "e457059517aec9be21853be479690edc3d3b61df"
        );
    }
}
