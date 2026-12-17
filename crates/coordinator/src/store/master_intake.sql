CREATE TABLE master_intakes (
  intake_key TEXT PRIMARY KEY,
  app_id TEXT NOT NULL,
  corp_id TEXT NOT NULL,
  conversation_id TEXT NOT NULL,
  source_message TEXT NOT NULL,
  sender_staff_id TEXT NOT NULL,
  principal_id TEXT NOT NULL,
  workspace_id TEXT NOT NULL,
  project_id TEXT,
  source_instance TEXT NOT NULL,
  fingerprint TEXT NOT NULL,
  objective TEXT,
  mode TEXT NOT NULL CHECK(mode IN ('legacy','master')),
  state TEXT NOT NULL CHECK(state IN ('received','running','applying','completed','failed','reconcile')),
  conflicted INTEGER NOT NULL DEFAULT 0 CHECK(conflicted IN (0,1)),
  generation INTEGER NOT NULL DEFAULT 0,
  received_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);
CREATE INDEX master_pending ON master_intakes(mode,state,conflicted,received_at);
CREATE TABLE master_turns (
  intake_key TEXT NOT NULL REFERENCES master_intakes,
  generation INTEGER NOT NULL,
  input_digest TEXT NOT NULL,
  deadline INTEGER NOT NULL,
  state TEXT NOT NULL CHECK(state IN ('running','reaping','accepted','failed','reconcile')),
  reason TEXT,
  diagnostics_truncated INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY(intake_key,generation)
);
CREATE TABLE master_items (
  intake_key TEXT NOT NULL REFERENCES master_intakes,
  ordinal INTEGER NOT NULL,
  item_ref TEXT NOT NULL,
  PRIMARY KEY(intake_key,ordinal),
  UNIQUE(intake_key,item_ref)
);
CREATE TABLE master_actions (
  intake_key TEXT NOT NULL,
  item_ordinal INTEGER NOT NULL,
  action_key TEXT NOT NULL UNIQUE,
  parameter_digest TEXT NOT NULL,
  proposal TEXT NOT NULL,
  state TEXT NOT NULL CHECK(state IN ('pending','applied','rejected')),
  task_id INTEGER REFERENCES tasks,
  reason TEXT,
  PRIMARY KEY(intake_key,item_ordinal),
  FOREIGN KEY(intake_key,item_ordinal) REFERENCES master_items(intake_key,ordinal)
);
