CREATE TABLE master_question_followups (
    id INTEGER PRIMARY KEY,
    question_id INTEGER NOT NULL REFERENCES master_questions,
    kind TEXT NOT NULL CHECK(kind IN ('material','commitment')),
    actor TEXT NOT NULL,
    request_key TEXT NOT NULL,
    fingerprint TEXT NOT NULL,
    content TEXT NOT NULL,
    due_at INTEGER,
    recorded_at INTEGER NOT NULL,
    UNIQUE(question_id,actor,request_key)
);
CREATE TABLE master_planning_proposal_history (
    work_id INTEGER NOT NULL REFERENCES master_planning_work,
    proposal_digest TEXT NOT NULL,
    proposal TEXT NOT NULL,
    generation INTEGER NOT NULL,
    submitted_at INTEGER NOT NULL,
    PRIMARY KEY(work_id,proposal_digest)
);
INSERT INTO master_planning_proposal_history SELECT work_id,proposal_digest,proposal,generation,submitted_at FROM master_planning_results;
