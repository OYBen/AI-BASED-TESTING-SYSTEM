-- Schema 120: Core object dual-track identity & unified effective task status projection (Wave 1 · W1-B1)

CREATE VIEW public_identity_projection AS
SELECT
    kind,
    local_id,
    public_id,
    CASE kind
        WHEN 'case' THEN printf('REQ-%04d', local_id)
        WHEN 'task' THEN printf('TSK-%04d', local_id)
        ELSE printf('%s-%04d', upper(kind), local_id)
    END AS display_code
FROM master_public_ids;

CREATE VIEW task_effective_projection AS
SELECT
    t.id AS task_id,
    tp.public_id AS task_public_id,
    tp.display_code AS task_display_code,
    cct.case_id AS origin_case_id,
    cp.public_id AS case_public_id,
    cp.display_code AS case_display_code,
    mc.title AS origin_case_title,
    COALESCE(le.draining, 0) AS draining,
    own.runner_id AS owner_runner_id,
    CASE
        WHEN le.state = 'cancelling' THEN 'cancelling'
        WHEN le.state = 'cancelled' THEN 'cancelled'
        WHEN le.state = 'pausing' THEN 'pausing'
        WHEN le.state = 'suspended' THEN 'suspended'
        WHEN le.state = 'stopping' THEN 'stopping'
        WHEN EXISTS (SELECT 1 FROM team_resume_pending rp WHERE rp.task_id = t.id) THEN 'pending_dispatch'
        WHEN le.state = 'execution_stopped' THEN 'waiting'
        WHEN EXISTS (SELECT 1 FROM master_case_completions mcc WHERE mcc.task_id = t.id) THEN 'completed'
        WHEN t.status IN ('closed') THEN 'closed'
        WHEN t.status IN ('cancelled') THEN 'cancelled'
        WHEN t.status IN ('completed', 'done') THEN 'completed'
        WHEN t.status IN ('blocked', 'waiting') THEN 'waiting'
        WHEN t.status IN ('running', 'claimed', 'loaded', 'stop_pending', 'submitted') THEN 'in_progress'
        WHEN own.runner_id IS NOT NULL THEN 'in_progress'
        ELSE 'pending_dispatch'
    END AS effective_status,
    CASE
        WHEN t.outcome IN ('passed', 'pass') THEN 'passed'
        WHEN t.outcome IN ('failed', 'fail') THEN 'failed'
        WHEN t.outcome IN ('inconclusive', 'unverified', 'unknown') THEN 'unverified'
        WHEN t.status IN ('submitted', 'completed', 'done', 'closed') THEN 'unverified'
        ELSE 'not_executed'
    END AS quality_verdict
FROM tasks t
LEFT JOIN public_identity_projection tp ON tp.kind = 'task' AND tp.local_id = t.id
LEFT JOIN lifecycle_effective le ON le.task_id = t.id
LEFT JOIN team_owners own ON own.task_id = t.id
LEFT JOIN checklist_case_tasks cct ON cct.task_id = t.id
LEFT JOIN master_cases mc ON mc.id = cct.case_id
LEFT JOIN public_identity_projection cp ON cp.kind = 'case' AND cp.local_id = cct.case_id;

CREATE INDEX IF NOT EXISTS idx_tasks_created_desc ON tasks(created_at DESC, id DESC);
CREATE INDEX IF NOT EXISTS idx_master_cases_created_desc ON master_cases(created_at DESC, id DESC);
