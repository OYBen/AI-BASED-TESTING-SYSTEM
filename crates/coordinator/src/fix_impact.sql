CREATE TABLE fix_impact_assessments (
    build_id INTEGER PRIMARY KEY REFERENCES defect_builds(id),
    scope TEXT NOT NULL,
    rationale TEXT NOT NULL,
    residual_risk TEXT NOT NULL,
    decision TEXT NOT NULL CHECK (decision IN ('replay_required', 'no_neighbors')),
    recorded_by TEXT NOT NULL,
    recorded_at INTEGER NOT NULL
);

CREATE TABLE fix_impact_cases (
    build_id INTEGER NOT NULL REFERENCES fix_impact_assessments(build_id),
    scenario TEXT NOT NULL,
    task_id INTEGER NOT NULL UNIQUE REFERENCES tasks(id),
    expectation TEXT NOT NULL,
    manifest TEXT NOT NULL,
    result TEXT CHECK (result IN ('passed', 'failed', 'inconclusive')),
    attempt_id INTEGER REFERENCES attempts(id),
    evidence_digest TEXT,
    recorded_at INTEGER,
    PRIMARY KEY (build_id, scenario),
    FOREIGN KEY (attempt_id, evidence_digest) REFERENCES evidence_uploads(attempt_id, digest),
    CHECK ((result IS NULL) = (attempt_id IS NULL)),
    CHECK ((result IS NULL) = (evidence_digest IS NULL)),
    CHECK ((result IS NULL) = (recorded_at IS NULL))
);
