CREATE INDEX product_defects_repeat_source
    ON product_defects(project_id, source_task_id, source_attempt_id);

CREATE VIEW repeat_plan_defects AS
SELECT p.id AS plan_id, d.id AS defect_id, d.status,
       CASE WHEN d.status = 'closed' AND b.outcome = 'passed'
                 AND b.verification_attempt_id IS NOT NULL AND b.verification_evidence_digest IS NOT NULL
            THEN b.id END AS verified_build_id,
       d.created_at AS filed_at, d.updated_at AS status_updated_at
FROM repeat_plans p
JOIN product_defects d ON d.project_id = p.project_id AND d.source_task_id = p.source_task_id
                       AND d.source_attempt_id = p.source_attempt_id
LEFT JOIN defect_builds b ON b.id = (SELECT max(latest.id) FROM defect_builds latest WHERE latest.defect_id = d.id);

CREATE VIEW repeat_dispatch_blocks AS
SELECT o.repeat_task_id AS task_id FROM repeat_occurrences o
WHERE o.repeat_task_id IS NOT NULL AND (
    o.state != 'issued' OR EXISTS (
        SELECT 1 FROM repeat_plan_defects d WHERE d.plan_id = o.plan_id AND d.verified_build_id IS NULL
    )
);

CREATE TABLE repeat_occurrence_defects (
    plan_id INTEGER NOT NULL,
    due_at INTEGER NOT NULL,
    defect_id INTEGER NOT NULL REFERENCES product_defects(id),
    first_blocked_at INTEGER NOT NULL,
    initial_status TEXT NOT NULL,
    verified_build_id INTEGER REFERENCES defect_builds(id),
    verified_at INTEGER,
    PRIMARY KEY (plan_id, due_at, defect_id),
    FOREIGN KEY (plan_id, due_at) REFERENCES repeat_occurrences(plan_id, due_at),
    CHECK ((verified_build_id IS NULL) = (verified_at IS NULL))
);
