CREATE TABLE master_cases (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    intake_key TEXT NOT NULL REFERENCES master_intakes(intake_key),
    item_ordinal INTEGER NOT NULL,
    item_ref TEXT NOT NULL,
    item_digest TEXT NOT NULL,
    title TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    version INTEGER NOT NULL DEFAULT 1,
    UNIQUE (intake_key,item_ref),
    FOREIGN KEY (intake_key,item_ordinal) REFERENCES master_items(intake_key,ordinal)
);
CREATE TABLE master_case_material_updates (
    case_id INTEGER NOT NULL REFERENCES master_cases(id),
    operation_id TEXT NOT NULL,
    operation_digest TEXT NOT NULL,
    version INTEGER NOT NULL,
    actor TEXT NOT NULL,
    target_build TEXT NOT NULL,
    test_scope TEXT NOT NULL,
    source_ref TEXT,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (case_id,operation_id),
    UNIQUE (case_id,version)
);
CREATE TABLE master_case_main_tasks (
    case_id INTEGER PRIMARY KEY REFERENCES master_cases(id),
    task_id INTEGER NOT NULL UNIQUE REFERENCES tasks(id),
    request_digest TEXT NOT NULL,
    actor TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE TABLE master_case_delivery_intents (
    case_id INTEGER NOT NULL REFERENCES master_cases(id),
    event TEXT NOT NULL CHECK(event IN ('accepted','task_numbered')),
    delivery_key TEXT NOT NULL UNIQUE,
    origin_receipt_id INTEGER NOT NULL REFERENCES dingtalk_integration_receipts(id),
    payload TEXT NOT NULL,
    state TEXT NOT NULL DEFAULT 'pending' CHECK(state='pending'),
    created_at INTEGER NOT NULL,
    PRIMARY KEY (case_id,event)
);
