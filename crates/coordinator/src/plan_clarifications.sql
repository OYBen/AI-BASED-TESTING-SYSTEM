ALTER TABLE leader_plans ADD COLUMN wait_reason TEXT CHECK (wait_reason IN (
    'missing_expectation', 'conflicting_basis', 'missing_target', 'policy_decision'
));

ALTER TABLE leader_plan_clarifications RENAME TO earlier_plan_clarifications;

CREATE TABLE leader_plan_clarifications (
    task_id INTEGER NOT NULL,
    version INTEGER NOT NULL,
    project_id TEXT NOT NULL,
    reply_key TEXT,
    resolver_id TEXT,
    decision TEXT NOT NULL CHECK (decision IN ('legacy', 'provide_basis', 'decline')),
    basis_reference TEXT,
    note TEXT NOT NULL,
    followup_leader_task_id INTEGER UNIQUE REFERENCES tasks(id),
    created_at INTEGER NOT NULL,
    PRIMARY KEY (task_id, version),
    UNIQUE (project_id, reply_key),
    FOREIGN KEY (task_id, version) REFERENCES leader_plans(task_id, version),
    CHECK (
        (decision = 'legacy' AND reply_key IS NULL AND resolver_id IS NULL
            AND basis_reference IS NULL AND followup_leader_task_id IS NOT NULL)
        OR (decision = 'provide_basis' AND reply_key IS NOT NULL AND resolver_id IS NOT NULL
            AND basis_reference IS NOT NULL AND followup_leader_task_id IS NOT NULL)
        OR (decision = 'decline' AND reply_key IS NOT NULL AND resolver_id IS NOT NULL
            AND basis_reference IS NULL AND followup_leader_task_id IS NULL)
    )
);

INSERT INTO leader_plan_clarifications (
    task_id, version, project_id, decision, note, followup_leader_task_id, created_at
)
SELECT prior.task_id, prior.version, p.project_id, 'legacy', prior.note,
       prior.followup_leader_task_id, prior.created_at
FROM earlier_plan_clarifications prior
JOIN leader_plans p ON p.task_id = prior.task_id AND p.version = prior.version;

DROP TABLE earlier_plan_clarifications;
