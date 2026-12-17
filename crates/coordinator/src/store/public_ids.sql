CREATE TABLE master_public_ids(kind TEXT NOT NULL,local_id INTEGER NOT NULL,
 public_id TEXT UNIQUE NOT NULL DEFAULT (lower(hex(randomblob(4))||'-'||hex(randomblob(2))||'-4'||substr(hex(randomblob(2)),2)||'-'||substr('89ab',1+(random() & 3),1)||substr(hex(randomblob(2)),2)||'-'||hex(randomblob(6)))),
 PRIMARY KEY(kind,local_id));
CREATE TABLE master_material_refs(receipt_id INTEGER PRIMARY KEY REFERENCES dingtalk_integration_receipts(id),case_id INTEGER NOT NULL REFERENCES master_cases(id));
INSERT INTO master_public_ids(kind,local_id) SELECT 'case',id FROM master_cases;
CREATE TRIGGER assign_case_uuid AFTER INSERT ON master_cases BEGIN
 INSERT INTO master_public_ids(kind,local_id) VALUES('case',NEW.id);
END;
INSERT INTO master_public_ids(kind,local_id) SELECT 'task',id FROM tasks;
CREATE TRIGGER assign_task_uuid AFTER INSERT ON tasks BEGIN
 INSERT INTO master_public_ids(kind,local_id) VALUES('task',NEW.id);
END;
