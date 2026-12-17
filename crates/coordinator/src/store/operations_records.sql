SELECT 'attempt:'||a.id AS key,a.task_id,COALESCE(f.workspace_id,s.workspace_id) AS workspace,
    CASE WHEN f.attempt_id IS NULL THEN s.delivery_project_id ELSE f.project_id END AS project,
    'attempt' AS kind,a.status,COALESCE((SELECT MAX(e.at) FROM events e WHERE e.attempt_id=a.id),t.created_at) AS at,
    a.runner_id AS source,NULL AS detail,NULL AS reference,a.id AS attempt_id,a.generation
FROM attempts a JOIN tasks t ON t.id=a.task_id JOIN task_scopes s ON s.task_id=t.id
LEFT JOIN attempt_delivery_scopes f ON f.attempt_id=a.id WHERE f.attempt_id IS NOT NULL OR s.scope_version=1
UNION ALL SELECT 'task:'||t.id,t.id,s.workspace_id,s.delivery_project_id,'task',t.status,t.created_at,t.role_id,t.blocked_reason,NULL,NULL,NULL
FROM tasks t JOIN task_scopes s ON s.task_id=t.id WHERE t.status IN ('received','ready','blocked','stop_pending','stopped')
UNION ALL SELECT 'alert:'||l.id,a.task_id,COALESCE(f.workspace_id,s.workspace_id),
    CASE WHEN f.attempt_id IS NULL THEN s.delivery_project_id ELSE f.project_id END,
    'alert',l.kind,l.created_at,l.inspector_id,l.detail,NULL,a.id,a.generation
FROM inspector_alerts l JOIN attempts a ON a.id=l.attempt_id JOIN task_scopes s ON s.task_id=a.task_id
LEFT JOIN attempt_delivery_scopes f ON f.attempt_id=a.id WHERE f.attempt_id IS NOT NULL OR s.scope_version=1
UNION ALL SELECT 'inspector:'||i.inspector_id||':'||i.sequence,a.task_id,COALESCE(f.workspace_id,s.workspace_id),
    CASE WHEN f.attempt_id IS NULL THEN s.delivery_project_id ELSE f.project_id END,
    'inspector',CASE WHEN i.kind='receipt' AND json_extract(i.payload,'$.receipt_state')='exit_timeout' THEN 'timeout'
        WHEN i.kind='receipt' AND json_extract(i.payload,'$.receipt_state')='node_rejected' THEN 'rejected' ELSE i.kind END,
    i.received_at,i.inspector_id,NULL,NULL,a.id,a.generation
FROM inspector_reports i JOIN attempts a ON a.id=i.attempt_id JOIN task_scopes s ON s.task_id=a.task_id
LEFT JOIN attempt_delivery_scopes f ON f.attempt_id=a.id WHERE (f.attempt_id IS NOT NULL OR s.scope_version=1)
AND i.kind IN ('receipt','progress','business_wait','no_progress','failure')
UNION ALL SELECT 'observation-gap:'||a.id,a.task_id,COALESCE(f.workspace_id,s.workspace_id),
    CASE WHEN f.attempt_id IS NULL THEN s.delivery_project_id ELSE f.project_id END,
    'observation_gap','observation_insufficient',g.observed_at,b.inspector_id,g.cause,NULL,a.id,a.generation
FROM inspector_observation_gaps g JOIN inspector_app_server_bindings b ON b.attempt_id=g.attempt_id
JOIN attempts a ON a.id=g.attempt_id JOIN task_scopes s ON s.task_id=a.task_id
LEFT JOIN attempt_delivery_scopes f ON f.attempt_id=a.id WHERE f.attempt_id IS NOT NULL OR s.scope_version=1
UNION ALL SELECT 'stop-command:'||c.id,a.task_id,COALESCE(f.workspace_id,s.workspace_id),
    CASE WHEN f.attempt_id IS NULL THEN s.delivery_project_id ELSE f.project_id END,
    'stop_command',CASE WHEN c.confirmed_at IS NULL THEN 'stop_pending' ELSE 'stopped' END,
    c.issued_at,a.runner_id,NULL,NULL,a.id,a.generation
FROM inspector_commands c JOIN attempts a ON a.id=c.attempt_id JOIN task_scopes s ON s.task_id=a.task_id
LEFT JOIN attempt_delivery_scopes f ON f.attempt_id=a.id WHERE f.attempt_id IS NOT NULL OR s.scope_version=1
UNION ALL SELECT 'control:'||d.task_id||':'||d.version,a.task_id,COALESCE(f.workspace_id,s.workspace_id),
    CASE WHEN f.attempt_id IS NULL THEN s.delivery_project_id ELSE f.project_id END,
    'control_decision',CASE WHEN d.desired='automation' THEN 'handback_confirmed' ELSE 'stop_requested' END,
    d.at,a.runner_id,NULL,NULL,a.id,a.generation
FROM task_control_decisions d JOIN attempts a ON a.id=d.attempt_id AND a.task_id=d.task_id
    AND a.generation=d.generation JOIN task_scopes s ON s.task_id=a.task_id
LEFT JOIN attempt_delivery_scopes f ON f.attempt_id=a.id WHERE f.attempt_id IS NOT NULL OR s.scope_version=1
UNION ALL SELECT 'receipt-exception:'||x.id,a.task_id,COALESCE(f.workspace_id,s.workspace_id),
    CASE WHEN f.attempt_id IS NULL THEN s.delivery_project_id ELSE f.project_id END,
    'receipt_exception',x.outcome,x.received_at,x.inspector_id,x.reason,NULL,a.id,a.generation
FROM inspector_receipt_exceptions x JOIN attempts a ON a.id=x.attempt_id JOIN task_scopes s ON s.task_id=a.task_id
LEFT JOIN attempt_delivery_scopes f ON f.attempt_id=a.id WHERE f.attempt_id IS NOT NULL OR s.scope_version=1
