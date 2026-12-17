CREATE TABLE master_case_project_questions (
  case_id INTEGER NOT NULL REFERENCES master_cases(id),
  version INTEGER NOT NULL,
  case_version INTEGER NOT NULL,
  options TEXT NOT NULL,
  selected_project TEXT,
  target_build TEXT,
  test_scope TEXT,
  created_receipt_id INTEGER NOT NULL UNIQUE REFERENCES dingtalk_integration_receipts(id),
  expires_at INTEGER NOT NULL,
  consumed_receipt_id INTEGER UNIQUE REFERENCES dingtalk_integration_receipts(id),
  PRIMARY KEY(case_id,version)
);
