#[test]
fn shared_context_failure_notifies_once_and_preserves_other_work(){
    for parallel in [false,true] {
        let (_tmp,mut store,token)=seed_gap_d_store();
        store.db.execute_batch(r#"INSERT INTO tasks(id,project_id,source,external_id,objective,status,created_at,role_id,expectation)
            VALUES(41,'proj1','master-activity-plan','weather','weather','claimed',118,'test-worker','{"kind":"agent-exec-v1","shared_context":{"scope":"weather","revision":1}}');
            INSERT INTO master_case_activity_workers VALUES(20,'browser-followup-weather',301,41,'plan');
            INSERT INTO attempts(id,task_id,runner_id,generation,lease_expires_at,status,role_id)
            VALUES(101,41,'runner-1',1,9999,'claimed','test-worker');"#).unwrap();
        if parallel {
            store.db.execute_batch(r#"INSERT INTO tasks(id,project_id,source,external_id,objective,status,created_at,role_id,expectation)
                VALUES(42,'proj1','master-activity-plan','wind','wind','ready',119,'test-worker','{"kind":"agent-exec-v1","shared_context":{"scope":"wind","revision":2}}');
                INSERT INTO master_case_activity_workers VALUES(20,'browser-followup-wind',301,42,'plan');"#).unwrap();
        }
        let failure=|generation| crate::model::LoadFailed{fence:crate::model::Fence{runner_id:"runner-1".into(),generation,role_id:None},reason:"private loader diagnostics".into()};
        assert!(store.load_failed(101,failure(2),120).is_err());
        store.load_failed(101,failure(1),121).unwrap();
        store.load_failed(101,failure(1),122).unwrap();
        let state:String=store.db.query_row("SELECT status FROM tasks WHERE id=38",[],|r|r.get(0)).unwrap();
        assert_eq!(state,if parallel{"received"}else{"blocked"});
        assert_eq!(store.db.query_row("SELECT count(*) FROM events WHERE task_id=38 AND kind='worker_load_blocked'",[],|r|r.get::<_,i64>(0)).unwrap(),1);
        let cursor=Cursor{robot:1,generation:1,epoch:1};
        let peek=store.managed_assist_notify(&token,serde_json::from_value::<AssistNotify>(json!({"cursor":cursor})).unwrap(),130).unwrap();
        assert_eq!(peek["task"],38,"parallel={parallel}");
        let get=||serde_json::from_value::<AssistNotify>(json!({"cursor":cursor,"take":[peek["assist_id"],1]})).unwrap();
        let grant=store.managed_assist_notify(&token,get(),131).unwrap();
        let body=grant["body"].as_str().unwrap();
        assert!(body.contains("尚未执行")&&!body.contains("private"));
        assert!(store.managed_assist_notify(&token,get(),132).is_err() || store.managed_assist_notify(&token,get(),133).unwrap().is_null());
        let tx=store.db.transaction().unwrap();
        assert!(!crate::store::context_superseded(&tx,41).unwrap());
        tx.execute_batch(r#"INSERT INTO tasks(id,project_id,source,external_id,objective,status,created_at,role_id,expectation)
            VALUES(43,'proj1','master-activity-plan','weather-2','weather','ready',135,'test-worker','{"kind":"agent-exec-v1","shared_context":{"scope":"weather","revision":3}}');
            INSERT INTO master_case_activity_workers VALUES(20,'browser-followup-weather2',301,43,'plan');"#).unwrap();
        assert!(crate::store::context_superseded(&tx,41).unwrap());
        assert!(!crate::store::context_superseded(&tx,43).unwrap());
    }
}
