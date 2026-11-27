CREATE TABLE outbox_deliveries (
    id INTEGER PRIMARY KEY,
    event_id INTEGER NOT NULL REFERENCES outbox(id),
    channel TEXT NOT NULL CHECK (channel IN ('dingtalk', 'tapd')),
    destination_ref TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('pending', 'dispatching', 'unknown', 'delivered', 'failed')),
    generation INTEGER NOT NULL DEFAULT 0,
    deadline INTEGER,
    external_reference TEXT,
    detail TEXT,
    updated_at INTEGER NOT NULL,
    UNIQUE (event_id, channel, destination_ref)
);

CREATE TABLE outbox_delivery_events (
    id INTEGER PRIMARY KEY,
    delivery_id INTEGER NOT NULL REFERENCES outbox_deliveries(id),
    generation INTEGER NOT NULL,
    state TEXT NOT NULL,
    detail TEXT,
    external_reference TEXT,
    at INTEGER NOT NULL
);
