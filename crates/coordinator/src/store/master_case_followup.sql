CREATE TABLE master_case_source_defects (
    case_id INTEGER PRIMARY KEY REFERENCES master_cases(id),
    source_case_id INTEGER NOT NULL REFERENCES master_cases(id),
    defect_id INTEGER NOT NULL REFERENCES product_defects(id),
    source_task_id INTEGER NOT NULL REFERENCES tasks(id),
    source_evidence_digest TEXT NOT NULL,
    target_build TEXT NOT NULL
);
CREATE TABLE master_case_channel_updates (
    intake_key TEXT NOT NULL REFERENCES master_intakes(intake_key),
    item_ref TEXT NOT NULL,
    case_id INTEGER REFERENCES master_cases(id),
    verification_task_id INTEGER REFERENCES tasks(id),
    result TEXT NOT NULL CHECK(result IN ('continued','new_regression','material_added','ambiguous','rejected')),
    PRIMARY KEY (intake_key,item_ref)
);
CREATE TABLE master_case_verification_material (
    intake_key TEXT NOT NULL REFERENCES master_intakes(intake_key),
    item_ref TEXT NOT NULL,
    case_id INTEGER NOT NULL REFERENCES master_cases(id),
    verification_task_id INTEGER NOT NULL REFERENCES tasks(id),
    defect_build_id INTEGER NOT NULL REFERENCES defect_builds(id),
    material TEXT NOT NULL,
    recorded_at INTEGER NOT NULL,
    PRIMARY KEY (intake_key,item_ref)
);
