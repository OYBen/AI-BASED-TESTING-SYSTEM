CREATE TABLE checklist_seed(id INTEGER PRIMARY KEY CHECK(id=1),body TEXT NOT NULL CHECK(json_valid(body)));
CREATE TABLE checklist_change(
 id INTEGER PRIMARY KEY,workspace TEXT NOT NULL,project TEXT NOT NULL,
 action TEXT NOT NULL,target TEXT NOT NULL,body TEXT NOT NULL CHECK(json_valid(body)),
 base TEXT NOT NULL CHECK(json_valid(base)),actor TEXT NOT NULL,created_at INTEGER NOT NULL);
CREATE INDEX checklist_scope ON checklist_change(workspace,project,action,target,id);
-- Existing credential owners project approved, read-only handles here.
-- No credential or endpoint stored, no user-facing grant API.
CREATE TABLE checklist_capabilities(
 workspace TEXT NOT NULL,project TEXT NOT NULL,kind TEXT NOT NULL CHECK(kind IN ('skill','mcp','service')),
 reference TEXT NOT NULL,name TEXT NOT NULL,active INTEGER NOT NULL CHECK(active IN(0,1)),
 PRIMARY KEY(workspace,project,kind,reference));
CREATE TABLE checklist_source_binding(
 source_id INTEGER NOT NULL REFERENCES knowledge_sources(id),revision INTEGER NOT NULL,
 mode TEXT NOT NULL CHECK(mode IN('dynamic','reference','git')),
 capability_kind TEXT,capability_ref TEXT,repository_id INTEGER REFERENCES knowledge_sources(id),
 repository_revision INTEGER,
 PRIMARY KEY(source_id,revision));
-- Metadata-only knowledge edits preserve declarations. Moving a source invalidates
-- its binding. Source declaration updates themselves insert the new revision first.
CREATE TRIGGER checklist_preserve_binding AFTER UPDATE OF index_revision ON knowledge_sources
 WHEN NEW.active=1 AND OLD.active=1 AND NEW.address=OLD.address AND NEW.git_ref IS OLD.git_ref
 AND NEW.usage=OLD.usage AND NEW.source_type=OLD.source_type
 AND NOT EXISTS(SELECT 1 FROM checklist_source_binding WHERE source_id=NEW.id AND revision=NEW.index_revision)
BEGIN
 INSERT INTO checklist_source_binding
 SELECT source_id,NEW.index_revision,mode,capability_kind,capability_ref,repository_id,repository_revision
 FROM checklist_source_binding WHERE source_id=OLD.id AND revision=OLD.index_revision;
 INSERT INTO info_source_offer
 SELECT source_id,field_id,dictionary_rev,NEW.index_revision,capability_kind,capability_ref
 FROM info_source_offer WHERE source_id=OLD.id AND source_revision=OLD.index_revision;
END;
