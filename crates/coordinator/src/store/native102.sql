-- Server-owned receipts only. Persist digests, not model input, tools' output or login material.
CREATE TABLE native_skill_reads (
 id INTEGER PRIMARY KEY,
 case_id INTEGER NOT NULL REFERENCES master_cases(id),
 linked_story TEXT NOT NULL CHECK(length(linked_story) BETWEEN 1 AND 32 AND linked_story NOT GLOB '*[^0-9]*'),
 role TEXT NOT NULL CHECK(role IN ('master','test-leader')),
 generation INTEGER NOT NULL CHECK(generation>0),
 intake_key TEXT, work_id INTEGER, proposal_digest TEXT,
 manifest TEXT NOT NULL CHECK(length(manifest)=64),
 source_id INTEGER NOT NULL, source_revision INTEGER NOT NULL, commit_id TEXT NOT NULL,
 tool TEXT NOT NULL, object_digest TEXT NOT NULL CHECK(length(object_digest)=64),
 result_digest TEXT NOT NULL CHECK(length(result_digest)=64),
 thread_id TEXT NOT NULL CHECK(length(thread_id) BETWEEN 1 AND 128),
 turn_id TEXT NOT NULL CHECK(length(turn_id) BETWEEN 1 AND 128),
 call_id TEXT NOT NULL CHECK(length(call_id) BETWEEN 1 AND 128),
 started_ms INTEGER NOT NULL, finished_ms INTEGER NOT NULL CHECK(finished_ms>=started_ms),
 CHECK((role='master' AND intake_key IS NOT NULL AND work_id IS NULL AND proposal_digest IS NULL)
 OR (role='test-leader' AND intake_key IS NULL AND work_id IS NOT NULL AND proposal_digest IS NOT NULL)),
 FOREIGN KEY(intake_key,generation) REFERENCES master_turns(intake_key,generation),
 FOREIGN KEY(work_id,generation) REFERENCES master_planning_leases(work_id,generation),
 FOREIGN KEY(work_id,proposal_digest) REFERENCES master_planning_proposal_history(work_id,proposal_digest),
 UNIQUE(thread_id,turn_id,call_id)
);
CREATE INDEX native_skill_case ON native_skill_reads(case_id,role,generation);
CREATE TRIGGER native_skill_validate BEFORE INSERT ON native_skill_reads
BEGIN
 SELECT CASE WHEN NOT EXISTS(
 SELECT 1 FROM master_cases c
 JOIN master_intakes i ON i.intake_key=c.intake_key
 JOIN knowledge_sources s ON s.workspace_id=i.workspace_id AND s.id=NEW.source_id
 JOIN knowledge_verified_commits g ON g.source_id=s.id AND g.checked_revision=s.index_revision
 WHERE c.id=NEW.case_id AND s.active=1 AND s.usage<>'output' AND s.source_type='git'
 AND s.index_revision=NEW.source_revision AND g.observed_commit=NEW.commit_id
 AND ((NEW.role='master' AND c.intake_key=NEW.intake_key AND i.generation=NEW.generation AND EXISTS(
 SELECT 1 FROM master_turns t WHERE t.intake_key=c.intake_key AND t.generation=NEW.generation AND t.state='accepted'))
 OR (NEW.role='test-leader' AND EXISTS(
 SELECT 1 FROM master_case_planning_basis b JOIN master_planning_work w ON w.id=b.work_id
 JOIN master_planning_results r ON r.work_id=w.id AND r.generation=NEW.generation
 WHERE b.work_id=NEW.work_id AND b.case_id=c.id AND b.case_version=c.version
 AND r.proposal_digest=NEW.proposal_digest AND json_extract(w.manifest,'$.role_skill.manifest_id')=NEW.manifest
 AND json_extract(w.manifest,'$.role_skill.source_id')=s.id
 AND json_extract(w.manifest,'$.role_skill.commit_sha')=g.observed_commit))))
 THEN RAISE(ABORT,'native receipt scope changed') END;
END;
