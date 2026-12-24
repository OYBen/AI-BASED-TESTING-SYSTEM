fn issue_export(
    tx: &Transaction<'_>,
    id: i64,
    user: &str,
    d: &Current,
    work: i64,
    generation: i64,
    now: i64,
) -> Res<()> {
    let (legacy,policy):(String,i64)=tx.query_row(
        "SELECT m.legacy_project_id,p.policy_version FROM workspace_legacy_projects m
         JOIN workspace_projects p ON p.workspace_id=m.workspace_id AND p.id=m.delivery_project_id AND p.status='active'
         WHERE m.workspace_id=? AND m.delivery_project_id=?",
        params![d.workspace,d.project],|r|Ok((r.get(0)?,r.get(1)?))).optional()?.ok_or(STALE)?;
    let assets = vec![crate::model::Asset {
        id: "refund-export-observer".into(),
        version: "1".into(),
        kind: None,
        digest: digest(include_bytes!(
            "../../../scripts/observe-refund-export.mjs"
        )),
    }];
    if !super::asset_catalog::catalog_manifest_usable(tx, &legacy, &assets)? {
        return Err(STALE);
    }
    let manifest = serde_json::to_string(&crate::model::Manifest {
        digest: digest(&serde_json::to_vec(&assets)?),
        assets,
    })?;
    let expected = json!({"kind":"refund_export_v1","target_build":"O-241"}).to_string();
    let hash = digest(&serde_json::to_vec(&(
        id, d.revision, d.task, work, generation, &expected, &manifest,
    ))?);
    tx.execute("INSERT INTO tasks(project_id,source,external_id,objective,status,created_at,role_id,expectation,manifest)
        VALUES(?1,'master-activity-plan',?2,'核对 O-241 本地合成退款记录导出权限','ready',?3,'test-worker',?4,?5)",
        params![legacy,format!("case:{id}:activity:refund-export"),now,expected,manifest])?;
    let child = tx.last_insert_rowid();
    super::workspace_scope::ensure_new_task_scope(tx, child, &d.workspace, Some(&d.project))?;
    tx.execute("INSERT INTO workspace_task_baselines VALUES(?1,1,?2,?3,?4,'O-241','synthetic-local',?5,?6,?7,?8)",
        params![child,d.workspace,d.project,policy,expected,manifest,user,now])?;
    tx.execute(
        "INSERT INTO shared_export_workers VALUES(?,?,?,?,?,?,?)",
        params![id, d.revision, child, work, generation, d.task, now],
    )?;
    tx.execute(
        "INSERT INTO master_case_activity_workers VALUES(?,'refund-export',?,?,?)",
        params![id, work, child, hash],
    )?;
    tx.execute(
        "INSERT INTO task_lifecycle_exclusive_children VALUES(?,?,?)",
        params![child, d.task, now],
    )?;
    super::event(tx, child, None, "master_activity_work_ready", now)?;
    Ok(())
}

// The dispatch decision did not transfer the requester's authority to the
// worker. Recheck it in the same transaction as each effectful transition.
