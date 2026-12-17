ALTER TABLE workbench_accounts ADD COLUMN deleted_at INTEGER
    CHECK(deleted_at IS NULL OR (active=0 AND invitation_sha256 IS NULL));
