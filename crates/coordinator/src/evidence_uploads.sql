CREATE TABLE evidence_uploads (
    attempt_id INTEGER NOT NULL REFERENCES attempts(id),
    digest TEXT NOT NULL,
    size_bytes INTEGER NOT NULL CHECK (size_bytes > 0),
    uploaded_at INTEGER NOT NULL,
    PRIMARY KEY (attempt_id, digest)
);
