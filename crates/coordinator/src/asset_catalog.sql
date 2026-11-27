CREATE TABLE asset_catalog_projects (
    project_id TEXT PRIMARY KEY,
    organization_id TEXT NOT NULL,
    access_digest TEXT NOT NULL UNIQUE,
    registered_at INTEGER NOT NULL
);

CREATE TABLE asset_catalog_revisions (
    id INTEGER PRIMARY KEY,
    source_project_id TEXT NOT NULL REFERENCES asset_catalog_projects(project_id),
    asset_id TEXT NOT NULL,
    version TEXT NOT NULL,
    digest TEXT NOT NULL,
    parent_revision_id INTEGER REFERENCES asset_catalog_revisions(id),
    source_attempt_id INTEGER NOT NULL,
    source_evidence_digest TEXT NOT NULL,
    applicable_scope TEXT NOT NULL,
    content TEXT,
    created_at INTEGER NOT NULL,
    validation_reference TEXT,
    validated_at INTEGER,
    withdrawal_reason TEXT,
    withdrawn_at INTEGER,
    FOREIGN KEY (source_attempt_id, source_evidence_digest)
        REFERENCES evidence_uploads(attempt_id, digest),
    UNIQUE (source_project_id, asset_id, version),
    CHECK ((validation_reference IS NULL) = (validated_at IS NULL)),
    CHECK ((withdrawal_reason IS NULL) = (withdrawn_at IS NULL))
);
CREATE INDEX asset_catalog_revision_lookup ON asset_catalog_revisions(asset_id, version, digest);
CREATE INDEX asset_catalog_revision_digest ON asset_catalog_revisions(digest);

CREATE TABLE asset_catalog_grants (
    revision_id INTEGER NOT NULL REFERENCES asset_catalog_revisions(id),
    target_project_id TEXT NOT NULL REFERENCES asset_catalog_projects(project_id),
    authorization_reference TEXT NOT NULL,
    published_at INTEGER NOT NULL,
    PRIMARY KEY (revision_id, target_project_id)
);

CREATE TABLE asset_catalog_verifications (
    id INTEGER PRIMARY KEY,
    revision_id INTEGER NOT NULL,
    target_project_id TEXT NOT NULL,
    applicable INTEGER NOT NULL CHECK (applicable IN (0, 1)),
    reference TEXT NOT NULL,
    verified_at INTEGER NOT NULL,
    FOREIGN KEY (revision_id, target_project_id)
        REFERENCES asset_catalog_grants(revision_id, target_project_id),
    UNIQUE (revision_id, target_project_id, applicable, reference)
);
CREATE INDEX asset_catalog_latest_verification
    ON asset_catalog_verifications(revision_id, target_project_id, id DESC);

CREATE TABLE asset_catalog_selections (
    id INTEGER PRIMARY KEY,
    project_id TEXT NOT NULL REFERENCES asset_catalog_projects(project_id),
    revision_id INTEGER NOT NULL REFERENCES asset_catalog_revisions(id),
    verification_id INTEGER REFERENCES asset_catalog_verifications(id),
    selection_key TEXT NOT NULL,
    selected_at INTEGER NOT NULL,
    UNIQUE (project_id, selection_key)
);

CREATE VIEW asset_catalog_usable AS
SELECT r.source_project_id AS project_id, r.id AS revision_id, r.asset_id, r.version, r.digest
FROM asset_catalog_revisions r
WHERE r.validated_at IS NOT NULL AND r.withdrawn_at IS NULL
UNION ALL
SELECT g.target_project_id, r.id, r.asset_id, r.version, r.digest
FROM asset_catalog_grants g
JOIN asset_catalog_revisions r ON r.id = g.revision_id
WHERE r.validated_at IS NOT NULL AND r.withdrawn_at IS NULL
    AND 1 = (
        SELECT v.applicable FROM asset_catalog_verifications v
        WHERE v.revision_id = g.revision_id AND v.target_project_id = g.target_project_id
        ORDER BY v.id DESC LIMIT 1
    );

CREATE VIEW asset_catalog_assignable AS
SELECT u.project_id, u.revision_id, u.asset_id, u.version, u.digest FROM asset_catalog_usable u
JOIN asset_catalog_revisions r ON r.id = u.revision_id
WHERE u.project_id = r.source_project_id OR EXISTS (
    SELECT 1 FROM asset_catalog_selections s
    WHERE s.project_id = u.project_id AND s.revision_id = u.revision_id
        AND s.verification_id = (
            SELECT v.id FROM asset_catalog_verifications v
            WHERE v.revision_id = u.revision_id AND v.target_project_id = u.project_id
            ORDER BY v.id DESC LIMIT 1
        )
);

CREATE VIEW tasks_with_unavailable_catalog_assets AS
SELECT t.id FROM tasks t
WHERE EXISTS (
    SELECT 1 FROM json_each(t.manifest, '$.assets') asset
    WHERE EXISTS (
        SELECT 1 FROM asset_catalog_revisions r
        WHERE (r.asset_id = json_extract(asset.value, '$.id')
            AND r.version = json_extract(asset.value, '$.version'))
            OR r.digest = json_extract(asset.value, '$.digest')
    )
    AND NOT EXISTS (
        SELECT 1 FROM asset_catalog_assignable u
        WHERE u.project_id = t.project_id
            AND u.asset_id = json_extract(asset.value, '$.id')
            AND u.version = json_extract(asset.value, '$.version')
            AND u.digest = json_extract(asset.value, '$.digest')
    )
);
