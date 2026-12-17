CREATE TABLE master_conversation_inbound (
    intake_key TEXT NOT NULL REFERENCES master_intakes(intake_key),
    item_ordinal INTEGER NOT NULL,
    message_id INTEGER NOT NULL UNIQUE REFERENCES conversation_messages(id),
    PRIMARY KEY(intake_key,item_ordinal)
);
CREATE TABLE master_conversation_outbound (
    notification_id INTEGER PRIMARY KEY REFERENCES master_notification_outbox(id),
    message_id INTEGER NOT NULL UNIQUE REFERENCES conversation_messages(id)
);

