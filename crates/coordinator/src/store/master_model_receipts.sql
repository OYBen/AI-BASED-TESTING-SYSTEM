CREATE TABLE master_model_receipts (
    intake_key TEXT NOT NULL,
    generation INTEGER NOT NULL,
    model_id TEXT NOT NULL,
    server_version TEXT NOT NULL,
    started INTEGER NOT NULL CHECK(started=1),
    exited INTEGER NOT NULL CHECK(exited=1),
    recorded_at INTEGER NOT NULL,
    PRIMARY KEY(intake_key,generation),
    FOREIGN KEY(intake_key,generation) REFERENCES master_turns(intake_key,generation)
);
