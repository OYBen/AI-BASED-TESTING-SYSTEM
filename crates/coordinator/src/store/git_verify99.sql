-- A manual ref observation is neither a Runner sync nor an active knowledge pin.
CREATE TABLE knowledge_git_checks (
 source_id INTEGER PRIMARY KEY REFERENCES knowledge_sources(id) ON DELETE CASCADE,
 nonce TEXT NOT NULL,
 observed_commit TEXT, checked_at INTEGER, checked_by TEXT, checked_revision INTEGER
);
CREATE TRIGGER knowledge_git_invalidate AFTER UPDATE OF address,git_ref,source_type,active,workspace_id,project_id,usage ON knowledge_sources
WHEN NEW.address IS NOT OLD.address OR NEW.git_ref IS NOT OLD.git_ref OR NEW.source_type IS NOT OLD.source_type
 OR NEW.active IS NOT OLD.active OR NEW.workspace_id IS NOT OLD.workspace_id OR NEW.project_id IS NOT OLD.project_id
 OR NEW.usage IS NOT OLD.usage
BEGIN DELETE FROM knowledge_git_checks WHERE source_id=OLD.id; END;
