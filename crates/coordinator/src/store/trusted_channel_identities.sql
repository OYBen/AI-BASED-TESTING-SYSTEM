CREATE TABLE trusted_channel_identities (
    id INTEGER PRIMARY KEY,
    principal_id TEXT NOT NULL REFERENCES workspace_principals(id),
    channel TEXT NOT NULL CHECK(channel='dingtalk'),
    organization_id TEXT,
    account_kind TEXT CHECK(account_kind='staff_id'),
    account_digest TEXT,
    account_mask TEXT,
    directory_key TEXT,
    evidence_ref TEXT,
    display_name TEXT NOT NULL,
    organization_label TEXT NOT NULL,
    status TEXT NOT NULL CHECK(status IN ('pending','active','disabled','unlinked')),
    revision INTEGER NOT NULL CHECK(revision>0),
    created_at INTEGER NOT NULL,
    CHECK(status<>'active' OR (organization_id IS NOT NULL AND account_kind IS NOT NULL
        AND account_digest IS NOT NULL AND directory_key IS NOT NULL AND evidence_ref IS NOT NULL))
);
CREATE UNIQUE INDEX trusted_channel_effective_account
    ON trusted_channel_identities(channel,organization_id,account_kind,account_digest) WHERE status='active';
CREATE INDEX trusted_channel_owner ON trusted_channel_identities(principal_id,id);
CREATE TABLE trusted_channel_identity_history (
    identity_id INTEGER NOT NULL REFERENCES trusted_channel_identities(id),
    revision INTEGER NOT NULL,
    status TEXT NOT NULL,
    actor_id TEXT NOT NULL,
    recorded_at INTEGER NOT NULL,
    PRIMARY KEY(identity_id,revision)
);
CREATE TABLE trusted_channel_request_decisions (
    receipt_id INTEGER PRIMARY KEY REFERENCES dingtalk_integration_receipts(id),
    identity_id INTEGER REFERENCES trusted_channel_identities(id),
    identity_revision INTEGER,
    principal_id TEXT,
    occurred_at INTEGER NOT NULL,
    intent TEXT NOT NULL,
    result TEXT NOT NULL,
    reason TEXT NOT NULL
);
CREATE INDEX trusted_channel_identity_observation
    ON trusted_channel_request_decisions(identity_id,receipt_id DESC);
CREATE TABLE trusted_channel_generic_replies (
    receipt_id INTEGER PRIMARY KEY REFERENCES trusted_channel_request_decisions(receipt_id),
    state TEXT NOT NULL CHECK(state IN ('destination_unverified','pending','dispatching','channel_accepted','failed','unknown','revoked')),
    created_at INTEGER NOT NULL,
    destination_digest TEXT,
    attempted_at INTEGER
);
CREATE TABLE trusted_channel_intake_authority (
    intake_key TEXT PRIMARY KEY REFERENCES master_intakes(intake_key),
    receipt_id INTEGER NOT NULL UNIQUE REFERENCES trusted_channel_request_decisions(receipt_id)
);
