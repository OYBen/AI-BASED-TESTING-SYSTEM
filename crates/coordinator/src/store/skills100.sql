-- The latest observation is for display. Role templates can pin older verified
-- commits of this exact source revision. Source invalidation cascades to pins.
CREATE TABLE knowledge_verified_commits (
 source_id INTEGER NOT NULL REFERENCES knowledge_git_checks(source_id) ON DELETE CASCADE,
 checked_revision INTEGER NOT NULL, observed_commit TEXT NOT NULL,
 checked_at INTEGER NOT NULL, checked_by TEXT NOT NULL,
 PRIMARY KEY(source_id,checked_revision,observed_commit)
);
INSERT INTO knowledge_verified_commits
 SELECT source_id,checked_revision,observed_commit,checked_at,checked_by FROM knowledge_git_checks
 WHERE checked_revision IS NOT NULL AND observed_commit IS NOT NULL AND checked_at IS NOT NULL AND checked_by IS NOT NULL;
CREATE TRIGGER track_verified_commit AFTER UPDATE OF observed_commit ON knowledge_git_checks
 WHEN NEW.observed_commit IS NOT NULL
 BEGIN
 INSERT OR IGNORE INTO knowledge_verified_commits VALUES
 (NEW.source_id,NEW.checked_revision,NEW.observed_commit,NEW.checked_at,NEW.checked_by);
 END;
