CREATE TABLE repeat_plans (
    id INTEGER PRIMARY KEY,
    source_review_id INTEGER NOT NULL REFERENCES reviews(id),
    source_task_id INTEGER NOT NULL REFERENCES tasks(id),
    source_attempt_id INTEGER NOT NULL REFERENCES attempts(id),
    source_runner_id TEXT NOT NULL,
    source_workspace_id TEXT NOT NULL,
    source_outcome TEXT NOT NULL CHECK (source_outcome IN ('passed', 'failed', 'inconclusive')),
    project_id TEXT NOT NULL,
    plan_key TEXT NOT NULL,
    objective TEXT NOT NULL,
    expectation TEXT NOT NULL,
    manifest TEXT NOT NULL,
    first_due_at INTEGER NOT NULL CHECK (first_due_at >= 0),
    next_due_at INTEGER NOT NULL CHECK (next_due_at >= first_due_at),
    interval_seconds INTEGER NOT NULL CHECK (interval_seconds > 0),
    overlap TEXT NOT NULL CHECK (overlap IN ('queue', 'merge_waiting')),
    created_at INTEGER NOT NULL,
    retired_at INTEGER,
    UNIQUE (source_review_id, plan_key)
);

CREATE INDEX repeat_plans_due ON repeat_plans(next_due_at, id) WHERE retired_at IS NULL;

CREATE TABLE repeat_occurrences (
    plan_id INTEGER NOT NULL REFERENCES repeat_plans(id),
    due_at INTEGER NOT NULL,
    recorded_at INTEGER NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('waiting', 'issued', 'coalesced', 'invalidated')),
    reason TEXT,
    repeat_task_id INTEGER UNIQUE REFERENCES tasks(id),
    coalesced_into_due_at INTEGER,
    PRIMARY KEY (plan_id, due_at),
    FOREIGN KEY (plan_id, coalesced_into_due_at) REFERENCES repeat_occurrences(plan_id, due_at),
    CHECK (coalesced_into_due_at IS NULL OR coalesced_into_due_at < due_at),
    CHECK ((state = 'coalesced') = (coalesced_into_due_at IS NOT NULL)),
    CHECK (state != 'issued' OR repeat_task_id IS NOT NULL)
);

CREATE INDEX waiting_repeats ON repeat_occurrences(plan_id, due_at) WHERE state = 'waiting';
