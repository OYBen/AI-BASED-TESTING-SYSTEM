CREATE TABLE master_planning_release_inputs (
    work_id INTEGER PRIMARY KEY REFERENCES master_planning_results,
    proposal_digest TEXT NOT NULL,
    release_digest TEXT NOT NULL,
    target_build TEXT NOT NULL,
    assets TEXT NOT NULL,
    prepared_by TEXT NOT NULL,
    prepared_at INTEGER NOT NULL,
    released_by TEXT,
    released_at INTEGER,
    release_note TEXT
);
CREATE TABLE master_planning_worker_tasks (
    work_id INTEGER NOT NULL REFERENCES master_planning_release_inputs,
    item_key TEXT NOT NULL,
    task_id INTEGER NOT NULL UNIQUE REFERENCES tasks,
    PRIMARY KEY(work_id,item_key)
);
