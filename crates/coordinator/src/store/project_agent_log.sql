WITH visible AS (
    SELECT t.id,t.objective,t.role_id,s.workspace_id,s.delivery_project_id,s.scope_version
    FROM tasks t JOIN task_scopes s ON s.task_id=t.id JOIN workspaces w ON w.id=s.workspace_id
    WHERE s.workspace_id=?2 AND s.delivery_project_id IS ?3 AND (?4 OR {visible_task})
      AND (?5 IS NULL OR t.id=?5)
), planning AS (
    SELECT p.* FROM master_planning_work p JOIN visible t ON t.id=p.task_id AND t.scope_version=p.scope_version
), raw AS (
    SELECT 'event:'||e.id AS id,e.at,t.id AS task_id,coalesce(a.role_id,t.role_id) AS role_id,
      CASE WHEN a.id IS NULL THEN '平台' ELSE '执行机' END AS source,e.kind AS event_type,
      CASE e.kind WHEN 'claimed' THEN '执行领取' WHEN 'loaded' THEN '执行环境装载'
       WHEN 'running' THEN '实际开始执行' WHEN 'submitted' THEN '执行提交'
       WHEN 'blocked' THEN '执行受阻' WHEN 'stop_pending' THEN '等待停止回执'
       WHEN 'stopped' THEN '执行已停止' WHEN 'requeued_after_reconciliation' THEN '对账后重新排队'
       WHEN 'review_created' THEN '独立审核已登记' WHEN 'master_review_auto_scheduled' THEN '独立审核已排队'
       WHEN 'workspace_review_auto_scheduled' THEN '独立审核已排队'
       WHEN 'report_ready' THEN '报告已归档' WHEN 'group_report_ready' THEN '整单报告已归档'
       WHEN 'group_member_report_archived' THEN '工作项报告已归档'
       WHEN 'workspace_task_released' THEN '任务已放行'
       WHEN 'leader_plan_work_released' THEN '任务已放行'
       WHEN 'workspace_transfer_completed' THEN '任务归属已变更'
      END AS event_label,
      CASE WHEN e.kind='submitted' THEN CASE a.outcome
         WHEN 'passed' THEN '本次提交结论：通过' WHEN 'failed' THEN '本次提交结论：失败'
         WHEN 'inconclusive' THEN '本次提交结论：无法确认' ELSE '已保存提交回执' END
        ELSE NULL END AS summary,
      NULL AS delegation_id,NULL AS session_id,NULL AS decision_id,a.id AS attempt_id,a.generation
    FROM visible t JOIN events e ON e.task_id=t.id
    LEFT JOIN attempts a ON a.id=e.attempt_id AND a.task_id=t.id
    LEFT JOIN attempt_delivery_scopes f ON f.attempt_id=a.id
    WHERE e.kind IN ('claimed','loaded','running','submitted','blocked','stop_pending','stopped',
      'requeued_after_reconciliation','review_created','master_review_auto_scheduled','workspace_review_auto_scheduled',
      'report_ready','group_report_ready','group_member_report_archived','workspace_task_released',
      'leader_plan_work_released','workspace_transfer_completed')
      AND CASE WHEN e.attempt_id IS NULL THEN (
          EXISTS(SELECT 1 FROM workspace_task_decisions d WHERE d.event_id=e.id AND d.task_id=t.id
             AND d.scope_version=t.scope_version)
          OR (t.scope_version=1 AND NOT EXISTS(SELECT 1 FROM workspace_task_decisions d WHERE d.event_id=e.id))
        ) ELSE a.id IS NOT NULL AND (
          (f.attempt_id IS NULL AND t.scope_version=1)
          OR (f.workspace_id=t.workspace_id AND f.project_id IS t.delivery_project_id)) END
    UNION ALL
    SELECT 'planning:'||p.id,p.created_at,p.task_id,'test-leader','规划系统',
      'planning_delegated','规划委派','冻结的规划工作已登记',p.id,NULL,NULL,NULL,NULL
    FROM planning p
    UNION ALL
    SELECT 'planning-claim:'||p.id||':'||l.generation,l.acquired_at,p.task_id,'test-leader','规划系统',
      'planning_claimed','规划领取','已登记本代次的领取',p.id,NULL,NULL,NULL,l.generation
    FROM planning p JOIN master_planning_leases l ON l.work_id=p.id
    UNION ALL
    SELECT 'planning-accept:'||p.id||':'||l.generation,l.accepted_at,p.task_id,'test-leader','规划系统',
      'planning_accepted','规划承接','已确认接收本代次冻结清单',p.id,NULL,NULL,NULL,l.generation
    FROM planning p JOIN master_planning_leases l ON l.work_id=p.id WHERE l.accepted_at IS NOT NULL
    UNION ALL
    SELECT 'planning-result:'||p.id,r.submitted_at,p.task_id,'test-leader','规划系统',
      'planning_submitted','规划结果已提交','已保存规划结果和提交代次',p.id,NULL,NULL,NULL,r.generation
    FROM planning p JOIN master_planning_results r ON r.work_id=p.id
    UNION ALL
    SELECT 'planning-stop:'||e.command_id,e.observed_at,p.task_id,'test-leader','运行监督',
      'planning_exit_confirmed','规划退出已核对','运行监督已记录该代次的退出证据',p.id,NULL,NULL,NULL,c.generation
    FROM planning p JOIN master_planning_stop_commands c ON c.work_id=p.id
    JOIN master_planning_exit_receipts e ON e.command_id=c.id
    UNION ALL
    SELECT 'dispatch:'||p.id||':'||e.version,e.at,p.task_id,'test-leader','调度',
      'planning_dispatch',CASE WHEN e.tier IS NULL THEN '规划等待调度' ELSE '规划候选组开放' END,
      CASE e.reason WHEN 'no_eligible_runner' THEN '当前没有合格执行机'
        WHEN 'all_groups_exhausted' THEN '本轮候选组已用尽'
        WHEN 'exit_reconciled' THEN '上一代次退出已核对'
        ELSE '已记录本轮调度决定' END,p.id,NULL,NULL,NULL,NULL
    FROM planning p JOIN master_planning_dispatch_events e ON e.work_id=p.id
    UNION ALL
    SELECT 'decision:'||q.id,d.received_at,p.task_id,'test-leader','裁决',
      'decision_recorded','裁决已记录','已保存该版本的有效裁决',p.id,NULL,q.id,NULL,q.generation
    FROM planning p JOIN master_questions q ON q.work_id=p.id AND q.task_id=p.task_id AND q.scope_version=p.scope_version
    JOIN master_question_decisions d ON d.question_id=q.id
    WHERE q.id IN(SELECT value FROM json_each(?8))
    UNION ALL
    SELECT 'conversation:'||m.id,coalesce(m.sent_at,m.recorded_at),t.id,t.role_id,'钉钉',
      CASE WHEN m.direction='inbound' THEN 'conversation_received' ELSE 'conversation_reported' END,
      CASE WHEN m.direction='inbound' THEN '原会话入站' ELSE '原会话出站' END,
      CASE WHEN m.direction='inbound' THEN '已保存关联的入站记录'
        WHEN notice.status='failed' THEN '渠道发送未完成'
        WHEN m.transmission='channel_accepted' THEN '渠道已受理，送达未确认'
        WHEN m.transmission='unknown' OR (m.transmission='dispatching' AND m.attempt_deadline<=?7) THEN '发送结果待查证'
        ELSE '已保存关联的出站记录' END,
      (SELECT CASE WHEN count(*)=1 THEN min(p.id) END FROM planning p JOIN master_intakes i ON i.intake_key=p.intake_key
       JOIN master_conversation_inbound inbound ON inbound.intake_key=i.intake_key AND inbound.item_ordinal=0
       JOIN conversation_messages origin ON origin.id=inbound.message_id AND origin.segment_id=s.id
       WHERE p.task_id=t.id AND i.original_segment_id=s.id AND (?9 OR EXISTS(
         SELECT 1 FROM conversation_audience a WHERE a.segment_id=s.id AND a.principal_id=?1
         AND a.revoked_at IS NULL AND a.eligible_from<=?7 AND a.eligible_from<=CASE WHEN s.kind='group'
            THEN origin.sent_at ELSE coalesce(origin.sent_at,origin.recorded_at) END))
       ),
      s.id,NULL,NULL,NULL
    FROM visible t JOIN conversation_messages m ON m.task_id=t.id
    JOIN conversation_segments s ON s.id=m.segment_id AND s.workspace_id=t.workspace_id AND s.project_id IS t.delivery_project_id
    LEFT JOIN conversation_messages parent ON parent.id=m.reply_to
    LEFT JOIN master_conversation_outbound submitted ON submitted.message_id=m.id
    LEFT JOIN master_notification_outbox notice ON notice.id=submitted.notification_id
    WHERE ?10 AND (m.direction='inbound' OR m.attempt_generation>0) AND (?9 OR (
        EXISTS(SELECT 1 FROM conversation_audience a WHERE a.segment_id=s.id AND a.principal_id=?1
          AND a.revoked_at IS NULL AND a.eligible_from<=?7 AND a.eligible_from<=CASE WHEN s.kind='group'
            THEN coalesce(m.sent_at,parent.sent_at) ELSE coalesce(m.sent_at,m.recorded_at) END)
        AND EXISTS(SELECT 1 FROM effective_workspace_permissions read WHERE read.principal_id=?1
          AND read.workspace_id=s.workspace_id AND read.project_id IS NULL AND read.object_kind='workspace'
          AND read.object_id=s.workspace_id AND read.active=1 AND read.action='workspace.conversation.read')))
), matched AS (
    SELECT e.id,e.at,e.task_id,t.objective AS task_title,e.role_id,e.source,e.event_type,e.event_label,
       coalesce(e.summary,e.event_label) AS summary,e.delegation_id,
       CASE WHEN e.delegation_id IS NOT NULL THEN e.session_id END AS session_id,e.decision_id,e.attempt_id,e.generation
    FROM raw e JOIN visible t ON t.id=e.task_id
    WHERE (?6='' OR (?11 IS NOT NULL AND e.task_id=?11) OR (?11 IS NULL AND EXISTS(
      SELECT 1 FROM json_each(json_array(t.objective,e.role_id,e.source,e.event_type,e.event_label,e.summary,
        CASE e.role_id WHEN 'test-leader' THEN 'Tester Leader' WHEN 'test-worker' THEN 'Tester Worker'
          WHEN 'test-auditor' THEN 'Auditor' ELSE e.role_id END))
      WHERE instr(lower(CAST(value AS TEXT)),lower(?6))>0)))
)
