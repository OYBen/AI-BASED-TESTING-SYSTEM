CREATE TABLE master_dialog_choices(
  receipt_id INTEGER PRIMARY KEY REFERENCES dingtalk_integration_receipts(id),
  thread_key TEXT NOT NULL, candidates TEXT NOT NULL, project TEXT NOT NULL,
  closed INTEGER NOT NULL DEFAULT 0);
CREATE UNIQUE INDEX dialog_open ON master_dialog_choices(thread_key) WHERE closed=0;
CREATE TABLE master_dialog_events(
  receipt_id INTEGER PRIMARY KEY REFERENCES dingtalk_integration_receipts(id),
  thread_key TEXT NOT NULL, case_id INTEGER REFERENCES master_cases(id), decision TEXT NOT NULL,
  version_mode TEXT NOT NULL, generation INTEGER NOT NULL, created_at INTEGER NOT NULL);
CREATE INDEX dialog_by_thread ON master_dialog_events(thread_key,receipt_id);
CREATE TABLE master_dialog_runs(intake_key TEXT NOT NULL,generation INTEGER NOT NULL,thread_id TEXT NOT NULL,turn_id TEXT NOT NULL,PRIMARY KEY(intake_key,generation));

CREATE TABLE IF NOT EXISTS master_version_intent(
 case_id INTEGER PRIMARY KEY REFERENCES master_cases(id),
 policy TEXT NOT NULL CHECK(policy IN ('any','deployed','unknown','specific','future','comparison','fix_pending','url')),
 receipt_id INTEGER NOT NULL, updated_at INTEGER NOT NULL);
