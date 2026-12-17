INSERT INTO workspace_action_catalog VALUES('task.question.decide','办理业务裁决','task',0,1,1,0,0);
CREATE TABLE master_questions (
    id INTEGER PRIMARY KEY,
    work_id INTEGER NOT NULL REFERENCES master_planning_work,
    task_id INTEGER NOT NULL REFERENCES tasks,
    scope_version INTEGER NOT NULL,
    question_key TEXT NOT NULL,
    version INTEGER NOT NULL,
    generation INTEGER NOT NULL,
    content TEXT NOT NULL,
    digest TEXT NOT NULL,
    expires_at INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    UNIQUE(work_id,question_key,version)
);
CREATE TABLE master_question_decisions (
    question_id INTEGER PRIMARY KEY REFERENCES master_questions,
    actor TEXT NOT NULL,
    digest TEXT NOT NULL,
    decision TEXT NOT NULL,
    basis TEXT NOT NULL,
    received_at INTEGER NOT NULL
);
CREATE TABLE master_question_resume (
    question_id INTEGER PRIMARY KEY REFERENCES master_question_decisions,
    work_id INTEGER NOT NULL REFERENCES master_planning_work,
    created_at INTEGER NOT NULL,
    ack_generation INTEGER,
    ack_at INTEGER
);
