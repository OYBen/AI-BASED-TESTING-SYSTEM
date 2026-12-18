-- Schema 126: Declarative Intake Profiles & Full Master Case Basis storage.

CREATE TABLE intake_profile_rule_versions (
    version TEXT PRIMARY KEY NOT NULL,
    digest TEXT NOT NULL,
    manifest_json TEXT NOT NULL,
    created_at INTEGER NOT NULL
) WITHOUT ROWID;

CREATE TABLE intake_profile_rule_active (
    id INTEGER PRIMARY KEY CHECK(id = 1),
    version TEXT NOT NULL REFERENCES intake_profile_rule_versions(version)
) WITHOUT ROWID;

CREATE TABLE master_case_basis (
    case_id INTEGER PRIMARY KEY REFERENCES master_cases(id),
    profile_id TEXT,
    rules_version TEXT NOT NULL DEFAULT 'intake-profiles-v1',
    project_id TEXT,
    target_object TEXT,
    test_level_type TEXT,
    version_policy TEXT,
    target_build TEXT,
    test_scope TEXT,
    authoritative_basis TEXT,
    investigation_clues TEXT,
    credentials_env TEXT,
    acceptance_criteria TEXT,
    updated_receipt_id INTEGER,
    updated_at INTEGER NOT NULL
);

CREATE INDEX idx_master_case_basis_profile ON master_case_basis(profile_id, updated_at);
