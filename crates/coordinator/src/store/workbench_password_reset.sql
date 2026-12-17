ALTER TABLE workbench_accounts DROP COLUMN recovery_expires_at;
ALTER TABLE workbench_accounts DROP COLUMN recovery_sha256;
ALTER TABLE workbench_accounts ADD COLUMN temporary_until INTEGER;
ALTER TABLE workbench_accounts ADD COLUMN temporary_used INTEGER NOT NULL DEFAULT 0 CHECK(temporary_used IN (0,1));
ALTER TABLE workbench_accounts ADD COLUMN verified_email TEXT;
CREATE UNIQUE INDEX workbench_verified_email ON workbench_accounts(verified_email) WHERE verified_email IS NOT NULL;
CREATE TABLE workbench_email_links (
    digest TEXT PRIMARY KEY NOT NULL,
    username TEXT NOT NULL REFERENCES workbench_accounts(username),
    purpose TEXT NOT NULL CHECK(purpose IN ('verify','reset')),
    email TEXT NOT NULL,
    expires_at INTEGER NOT NULL,
    UNIQUE(username,purpose)
);
