CREATE TABLE master_case_planning_basis_by_version (
    work_id INTEGER PRIMARY KEY REFERENCES master_planning_work(id),
    case_id INTEGER NOT NULL REFERENCES master_cases(id),
    case_version INTEGER NOT NULL,
    material_version INTEGER NOT NULL,
    basis_digest TEXT NOT NULL,
    UNIQUE(case_id,case_version)
);
INSERT INTO master_case_planning_basis_by_version SELECT * FROM master_case_planning_basis;
DROP TABLE master_case_planning_basis;
ALTER TABLE master_case_planning_basis_by_version RENAME TO master_case_planning_basis;
CREATE TABLE master_case_activity_workers (
    case_id INTEGER NOT NULL REFERENCES master_cases(id),
    activity_id TEXT NOT NULL,
    work_id INTEGER NOT NULL REFERENCES master_planning_work(id),
    task_id INTEGER NOT NULL UNIQUE REFERENCES tasks(id),
    proposal_digest TEXT NOT NULL,
    PRIMARY KEY(case_id,activity_id)
);
