-- Schema 121: Refine task_effective_projection so submitted child tasks and archived/completed tasks
-- converge to completed while keeping quality_verdict decoupled (W2-02 / W2-03 / M4).

DROP VIEW IF EXISTS task_effective_projection;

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
        WHEN EXISTS (
            SELECT 1 FROM reviews r
            WHERE (r.source_task_id = t.id OR r.auditor_task_id = t.id)
              AND r.status = 'archived'
        ) THEN 'completed'
        WHEN EXISTS (
            SELECT 1 FROM reviews r
            WHERE r.source_task_id = t.id
              AND r.status IN ('review_pending', 'awaiting_acceptance', 'rework_requested')
        ) THEN 'in_progress'
        WHEN t.status = 'submitted' THEN 'completed'
        WHEN t.status IN ('blocked', 'waiting') THEN 'waiting'
        WHEN t.status IN ('running', 'claimed', 'loaded', 'stop_pending') THEN 'in_progress'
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
