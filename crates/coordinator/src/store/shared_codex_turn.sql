CREATE TABLE inspector_shared_codex_turns (
    attempt_id INTEGER PRIMARY KEY REFERENCES attempts(id),
    inspector_id TEXT NOT NULL REFERENCES inspector_nodes(inspector_id),
    host_generation TEXT NOT NULL,
    host_process_identity TEXT NOT NULL,
    thread_id TEXT NOT NULL,
    turn_id TEXT,
    bound_at INTEGER NOT NULL,
    UNIQUE(host_generation, thread_id)
);

CREATE TABLE inspector_shared_codex_stops (
    command_id INTEGER PRIMARY KEY REFERENCES inspector_commands(id),
    attempt_id INTEGER NOT NULL UNIQUE REFERENCES inspector_shared_codex_turns(attempt_id),
    received_at INTEGER NOT NULL,
    receipt TEXT NOT NULL CHECK (json_valid(receipt))
);
