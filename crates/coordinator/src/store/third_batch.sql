CREATE TABLE knowledge_categories (
    id INTEGER PRIMARY KEY,
    workspace_id TEXT NOT NULL REFERENCES workspaces(id),
    name TEXT NOT NULL,
    name_key TEXT NOT NULL,
    active INTEGER NOT NULL DEFAULT 1 CHECK(active IN (0,1)),
    index_revision INTEGER NOT NULL DEFAULT 1 CHECK(index_revision>0),
    UNIQUE(workspace_id,name_key)
);
ALTER TABLE knowledge_sources ADD COLUMN category_id INTEGER REFERENCES knowledge_categories(id);

CREATE TABLE task_agent_assignment_names (
    task_id INTEGER NOT NULL REFERENCES tasks(id),
    source TEXT NOT NULL CHECK(source IN ('attempt','planning_lease')),
    source_id INTEGER NOT NULL,
    generation INTEGER NOT NULL,
    instance_id TEXT NOT NULL,
    name TEXT NOT NULL,
    PRIMARY KEY(task_id,source,source_id,generation)
);
