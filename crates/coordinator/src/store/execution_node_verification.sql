ALTER TABLE execution_node_validation ADD COLUMN target_process TEXT;
ALTER TABLE execution_node_validation ADD COLUMN inspector_attached_at INTEGER;
ALTER TABLE execution_nodes ADD COLUMN enabled_at INTEGER;
