CREATE TABLE group_repeat_plans (
    id INTEGER PRIMARY KEY,
    demand_decision_id INTEGER NOT NULL REFERENCES demand_delivery_decisions(id),
    plan_key TEXT NOT NULL,
    first_due_at INTEGER NOT NULL CHECK (first_due_at >= 0),
    interval_seconds INTEGER NOT NULL CHECK (interval_seconds > 0),
    overlap TEXT NOT NULL CHECK (overlap IN ('queue', 'merge_waiting')),
    created_at INTEGER NOT NULL,
    UNIQUE (demand_decision_id, plan_key)
);

CREATE TABLE group_repeat_members (
    group_plan_id INTEGER NOT NULL REFERENCES group_repeat_plans(id),
    ordinal INTEGER NOT NULL CHECK (ordinal >= 0),
    item_key TEXT NOT NULL,
    source_task_id INTEGER NOT NULL REFERENCES tasks(id),
    auditor_task_id INTEGER NOT NULL REFERENCES tasks(id),
    auditor_attempt_id INTEGER NOT NULL REFERENCES attempts(id),
    repeat_plan_id INTEGER NOT NULL UNIQUE REFERENCES repeat_plans(id),
    PRIMARY KEY (group_plan_id, ordinal),
    UNIQUE (group_plan_id, item_key)
);

CREATE TABLE group_repeat_member_defects (
    repeat_plan_id INTEGER NOT NULL REFERENCES group_repeat_members(repeat_plan_id),
    defect_id INTEGER NOT NULL REFERENCES product_defects(id),
    PRIMARY KEY (repeat_plan_id, defect_id)
);

DROP VIEW repeat_plan_defects;

CREATE VIEW repeat_plan_defects AS
WITH relevant(plan_id, defect_id) AS (
    SELECT p.id, d.id
    FROM repeat_plans p
    JOIN product_defects d ON d.project_id = p.project_id AND d.source_task_id = p.source_task_id
                          AND d.source_attempt_id = p.source_attempt_id
    UNION
    SELECT repeat_plan_id, defect_id FROM group_repeat_member_defects
)
SELECT relevant.plan_id, d.id AS defect_id, d.status,
       CASE WHEN d.status = 'closed' AND b.outcome = 'passed'
                 AND b.verification_attempt_id IS NOT NULL AND b.verification_evidence_digest IS NOT NULL
            THEN b.id END AS verified_build_id,
       d.created_at AS filed_at, d.updated_at AS status_updated_at
FROM relevant
JOIN product_defects d ON d.id = relevant.defect_id
LEFT JOIN defect_builds b ON b.id = (SELECT max(latest.id) FROM defect_builds latest WHERE latest.defect_id = d.id);
