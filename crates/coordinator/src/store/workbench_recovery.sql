ALTER TABLE workbench_accounts ADD COLUMN recovery_sha256 TEXT;
ALTER TABLE workbench_accounts ADD COLUMN recovery_expires_at INTEGER
    CHECK((recovery_sha256 IS NULL)=(recovery_expires_at IS NULL));
