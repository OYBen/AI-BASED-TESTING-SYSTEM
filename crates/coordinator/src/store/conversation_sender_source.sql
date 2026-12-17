-- NULL denotes a legacy snapshot whose name source was not stored.
ALTER TABLE conversation_messages ADD COLUMN sender_name_source TEXT
    CHECK(sender_name_source IN ('workbench_name', 'registered_robot', 'unknown'));
