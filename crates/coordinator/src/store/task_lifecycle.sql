INSERT INTO workspace_action_catalog VALUES
 ('workspace.task.lifecycle.control','暂停、恢复、停止和取消任务','task',0,1,1,0,0);
INSERT INTO workspace_membership_role_actions VALUES ('editor','workspace.task.lifecycle.control');

CREATE TABLE task_lifecycle_requests (
 task_id INTEGER NOT NULL REFERENCES tasks(id),
 version INTEGER NOT NULL,
 scope_version INTEGER NOT NULL,
 request_key TEXT NOT NULL,
 action TEXT NOT NULL CHECK(action IN ('pause','resume','stop','restart','cancel')),
 previous_status TEXT NOT NULL,
 actor_id TEXT NOT NULL,
 authority TEXT NOT NULL CHECK(authority IN ('editor','system_superadministrator')),
 parent_task_id INTEGER REFERENCES tasks(id),
 requested_at INTEGER NOT NULL,
 request TEXT NOT NULL,
 manifest_digest TEXT,
 PRIMARY KEY(task_id,version),
 UNIQUE(task_id,request_key)
);
CREATE TABLE task_lifecycle_worker_targets (
 task_id INTEGER NOT NULL,
 version INTEGER NOT NULL,
 attempt_id INTEGER NOT NULL REFERENCES attempts(id),
 PRIMARY KEY(task_id,version,attempt_id),
 FOREIGN KEY(task_id,version) REFERENCES task_lifecycle_requests(task_id,version)
);
CREATE TABLE task_lifecycle_planner_targets (
 task_id INTEGER NOT NULL,
 version INTEGER NOT NULL,
 work_id INTEGER NOT NULL,
 generation INTEGER NOT NULL,
 PRIMARY KEY(task_id,version,work_id,generation),
 FOREIGN KEY(task_id,version) REFERENCES task_lifecycle_requests(task_id,version),
 FOREIGN KEY(work_id,generation) REFERENCES master_planning_leases(work_id,generation)
);
CREATE VIEW task_lifecycle_current AS
 SELECT r.* FROM task_lifecycle_requests r
 WHERE r.version=(SELECT max(v.version) FROM task_lifecycle_requests v WHERE v.task_id=r.task_id);
CREATE VIEW task_lifecycle_holds AS
 SELECT task_id FROM task_lifecycle_current WHERE action IN ('pause','stop','cancel');
CREATE TABLE task_lifecycle_late_worker_results (
 attempt_id INTEGER PRIMARY KEY REFERENCES attempts(id),
 task_id INTEGER NOT NULL REFERENCES tasks(id),
 outcome TEXT NOT NULL,
 evidence TEXT NOT NULL,
 recorded_at INTEGER NOT NULL
);
CREATE TABLE task_lifecycle_exclusive_children (
 child_task_id INTEGER PRIMARY KEY REFERENCES tasks(id),
 parent_task_id INTEGER NOT NULL REFERENCES tasks(id),
 registered_at INTEGER NOT NULL,
 CHECK(child_task_id<>parent_task_id)
);
CREATE INDEX task_lifecycle_exclusive_parent ON task_lifecycle_exclusive_children(parent_task_id,child_task_id);
CREATE TABLE task_lifecycle_late_planner_results (
 work_id INTEGER NOT NULL,
 generation INTEGER NOT NULL,
 proposal_digest TEXT NOT NULL,
 proposal TEXT NOT NULL,
 recorded_at INTEGER NOT NULL,
 PRIMARY KEY(work_id,generation),
 FOREIGN KEY(work_id,generation) REFERENCES master_planning_leases(work_id,generation)
);
CREATE TABLE task_lifecycle_deferred_reviews (
 review_id INTEGER PRIMARY KEY REFERENCES reviews(id),
 source_task_id INTEGER NOT NULL REFERENCES tasks(id),
 auditor_task_id INTEGER NOT NULL REFERENCES tasks(id),
 auditor_attempt_id INTEGER NOT NULL REFERENCES attempts(id),
 recorded_at INTEGER NOT NULL
);
