use crate::{SharedStore, master_process::ProcessConfig, model::Error, stored, unix_seconds};
use std::{sync::Arc, time::Duration};

pub(crate) async fn run(store: SharedStore, process: ProcessConfig, tick: Duration) {
    let process = Arc::new(process);
    loop {
        tokio::time::sleep(tick).await;
        if let Err(error) = step(Arc::clone(&store), Arc::clone(&process)).await {
            let (kind, raw_detail) = match &error {
                Error::Internal(msg) => ("internal", msg.as_str()),
                Error::Conflict(msg) => ("conflict", *msg),
                Error::BadRequest(msg) => ("bad_request", *msg),
                Error::Forbidden(msg) => ("forbidden", *msg),
                Error::Unavailable(msg) => ("unavailable", *msg),
                Error::Unauthorized => ("unauthorized", "unauthorized"),
                Error::NotFound => ("not_found", "not_found"),
            };
            let detail: String = raw_detail.chars().take(256).collect();
            let ts = unix_seconds().unwrap_or(0);
            let event = serde_json::json!({
                "ts": ts,
                "component": "master_worker",
                "event": "step_failed",
                "kind": kind,
                "detail": detail,
            });
            eprintln!("{event}");
        }
    }
}

async fn step(store: SharedStore, process: Arc<ProcessConfig>) -> Result<(), Error> {
    let managed = process.is_managed();
    if !managed && stored(Arc::clone(&store), |db, now| {
        db.apply_one_master_action(now)
    })
    .await?
    {
        return Ok(());
    }
    let timeout = i64::try_from(process.timeout().as_millis().div_ceil(1000) + 1).unwrap_or(121);
    let Some(turn) = stored(Arc::clone(&store), move |db, now| {
        db.claim_master_turn_for_mode(now, timeout, managed)
    })
    .await?
    else {
        return Ok(());
    };
    let input = serde_json::to_vec(&turn)?;
    tokio::task::spawn_blocking(move || {
        let output = process.output(&input, || {
            if let Ok(mut db) = store.lock() {
                let _ = db.fence_master_turn(&turn);
            }
        });
        let now = unix_seconds()?;
        let mut db = store
            .lock()
            .map_err(|_| Error::Internal("Master store poisoned".into()))?;
        match output {
            Ok(bytes) if db.accept_master_result(&turn, &bytes, now)? => Ok(()),
            Ok(_) => db.fail_master_turn(&turn, "invalid_result", true, false, now),
            Err(failure) if failure.reclaimed && matches!(failure.code,"process_exit_nonzero" | "process_exit_signal" | "master_transport" | "master_setup" | "master_upstream" | "master_incomplete" | "master_shutdown" | "master_missing_final" | "master_invalid_final" | "master_driver") && db.retry_reclaimed_case_turn(&turn,now,failure.code)? => Ok(()),
            Err(failure) => db.fail_master_turn(
                &turn,
                failure.code,
                failure.reclaimed,
                failure.diagnostics_truncated,
                now,
            ),
        }
    })
    .await
    .map_err(|_| Error::Internal("Master worker join failed".into()))?
}
