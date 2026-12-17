CREATE TABLE inspector_observation_gaps (
    attempt_id INTEGER PRIMARY KEY REFERENCES inspector_app_server_bindings(attempt_id),
    observed_at INTEGER NOT NULL,
    received_at INTEGER NOT NULL,
    cause TEXT NOT NULL CHECK(cause IN (
        'report_queue_unavailable', 'terminal_report_drain_unavailable',
        'coordinator_observation_delivery_unavailable'
    ))
);
