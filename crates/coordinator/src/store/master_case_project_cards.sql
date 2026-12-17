CREATE TABLE master_case_project_cards (
    track_id TEXT PRIMARY KEY,
    receipt_id INTEGER NOT NULL UNIQUE REFERENCES master_bot_command_receipts(receipt_id),
    case_id INTEGER NOT NULL,
    question_version INTEGER NOT NULL,
    application TEXT NOT NULL,
    corp TEXT NOT NULL,
    sender TEXT NOT NULL,
    template_id TEXT NOT NULL,
    FOREIGN KEY(case_id,question_version) REFERENCES master_case_project_questions(case_id,version)
);
CREATE TABLE master_case_card_actions (
    track_id TEXT NOT NULL REFERENCES master_case_project_cards(track_id),
    event_id TEXT NOT NULL,
    action TEXT NOT NULL,
    result TEXT NOT NULL,
    PRIMARY KEY(track_id,event_id)
);
CREATE TABLE master_case_project_creation (
    case_id INTEGER NOT NULL,
    question_version INTEGER NOT NULL,
    project_id TEXT,
    project_name TEXT,
    completed_receipt_id INTEGER REFERENCES dingtalk_integration_receipts(id),
    created_by TEXT REFERENCES workspace_principals(id),
    PRIMARY KEY(case_id,question_version),
    FOREIGN KEY(case_id,question_version) REFERENCES master_case_project_questions(case_id,version)
);
