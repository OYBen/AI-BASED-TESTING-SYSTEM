CREATE TABLE asset_withdrawals (
    project_id TEXT NOT NULL,
    asset_id TEXT NOT NULL,
    version TEXT NOT NULL,
    digest TEXT NOT NULL,
    withdrawn_at INTEGER NOT NULL,
    PRIMARY KEY (project_id, asset_id, version, digest)
);

ALTER TABLE tasks ADD COLUMN blocked_reason TEXT;
ALTER TABLE attempts ADD COLUMN manifest TEXT;

-- Earlier versions never changed a task's release after its first assignment.
UPDATE attempts SET manifest = (SELECT t.manifest FROM tasks t WHERE t.id = attempts.task_id);

CREATE VIEW tasks_with_withdrawn_assets AS
SELECT t.id FROM tasks t
WHERE EXISTS (
    SELECT 1 FROM json_each(t.manifest, '$.assets') asset
    JOIN asset_withdrawals w ON w.project_id = t.project_id
        AND w.asset_id = json_extract(asset.value, '$.id')
        AND w.version = json_extract(asset.value, '$.version')
        AND w.digest = json_extract(asset.value, '$.digest')
);
