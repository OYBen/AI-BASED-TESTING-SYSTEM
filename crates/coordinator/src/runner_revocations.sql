ALTER TABLE attempts ADD COLUMN runner_token_sha256 TEXT;
ALTER TABLE attempts ADD COLUMN runner_credential_expires_at INTEGER;

CREATE INDEX attempts_runner_token ON attempts(runner_token_sha256)
WHERE runner_token_sha256 IS NOT NULL;

CREATE TABLE runner_credential_revocations (
    token_sha256 TEXT PRIMARY KEY,
    runner_id TEXT NOT NULL,
    revoked_at INTEGER NOT NULL,
    reason TEXT NOT NULL
);

CREATE TABLE runner_credential_revoked_attempts (
    token_sha256 TEXT NOT NULL REFERENCES runner_credential_revocations(token_sha256),
    attempt_id INTEGER NOT NULL REFERENCES attempts(id),
    PRIMARY KEY (token_sha256, attempt_id)
);
