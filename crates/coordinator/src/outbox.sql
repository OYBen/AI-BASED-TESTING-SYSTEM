CREATE TABLE outbox (
    id INTEGER PRIMARY KEY REFERENCES events(id),
    status TEXT NOT NULL DEFAULT 'pending' CHECK (status = 'pending')
);

INSERT INTO outbox (id)
SELECT id FROM events WHERE kind IN ('received', 'submitted');
