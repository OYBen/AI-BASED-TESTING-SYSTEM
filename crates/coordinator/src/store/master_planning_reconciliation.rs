use super::{Error, Store, valid_digest};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ExitReceipt {
    inspector_id: String,
    runner_id: String,
    work_id: i64,
    generation: i64,
    manifest_digest: String,
    state: ExitState,
    exit_evidence_digest: String,
    observed_at: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum ExitState {
    ExitObserved,
}

impl Store {
    pub(crate) fn pending_master_stops(
        &mut self,
        inspector: &str,
        now: i64,
    ) -> Result<Vec<Value>, Error> {
        self.master_stops_for_inspector(inspector,now,false)
    }

    pub(crate) fn master_stops_for_inspector(
        &mut self, inspector:&str, now:i64, formal:bool,
    ) -> Result<Vec<Value>,Error> {
        if !formal && self.master_fixture_app.is_none() {
            return Err(Error::NotFound);
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let runner: String = tx
            .query_row(
                "SELECT runner_id FROM inspector_nodes WHERE inspector_id=?1",
                [inspector],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(Error::NotFound)?;
        tx.execute("INSERT OR IGNORE INTO master_planning_stop_commands
            (work_id,generation,runner_id,inspector_id,manifest_digest,requested_at)
            SELECT l.work_id,l.generation,l.runner_id,?1,l.manifest_digest,?2 FROM master_planning_unreconciled_leases l
            WHERE l.runner_id=?3 AND l.loaded_at IS NOT NULL AND (l.expires_at<=?2
               OR (?4 AND EXISTS(SELECT 1 FROM master_planning_work w JOIN master_planning_results r ON r.work_id=w.id
                   AND r.generation=l.generation WHERE w.id=l.work_id AND (w.state='superseded'
                   OR (w.state='ready' AND EXISTS(SELECT 1 FROM shared_current_delivery d
                       WHERE d.task_id=w.task_id AND d.state='OPEN' AND d.reason='scope_change_pending_leader')))
                   AND json_type(w.manifest,'$.activities')='array')))
             AND ?4=EXISTS(SELECT 1 FROM master_case_planning_basis b WHERE b.work_id=l.work_id)",
            params![inspector,now,runner,formal])?;
        let values = {
            let mut stmt=tx.prepare("SELECT c.id,c.work_id,c.generation,c.manifest_digest,c.requested_at
                FROM master_planning_stop_commands c LEFT JOIN master_planning_exit_receipts e ON e.command_id=c.id
                WHERE c.inspector_id=?1 AND e.command_id IS NULL
                  AND ?2=EXISTS(SELECT 1 FROM master_case_planning_basis b WHERE b.work_id=c.work_id) ORDER BY c.id LIMIT 100")?;
            stmt.query_map(params![inspector,formal], |r| {
                Ok(
                    json!({"command_id":r.get::<_,i64>(0)?,"work_id":r.get::<_,i64>(1)?,
                "generation":r.get::<_,i64>(2)?,"manifest_digest":r.get::<_,String>(3)?,
                "requested_at":r.get::<_,i64>(4)?,"runner_id":runner,"inspector_id":inspector}),
                )
            })?
            .collect::<Result<Vec<_>, _>>()?
        };
        tx.commit()?;
        Ok(values)
    }

    pub(crate) fn confirm_master_planning_exit(
        &mut self,
        id: i64,
        input: ExitReceipt,
        now: i64,
    ) -> Result<(), Error> {
        self.planning_exit_for_inspector(id,input,now,None)
    }

    pub(crate) fn planning_exit_for_inspector(&mut self,id:i64,input:ExitReceipt,now:i64,
        identity:Option<&super::enrolled_inspector::EnrolledInspector>,
    )->Result<(),Error>{
        if identity.is_none() && self.master_fixture_app.is_none() {
            return Err(Error::NotFound);
        }
        if !valid_digest(&input.exit_evidence_digest) || input.observed_at > now {
            return Err(Error::BadRequest("invalid Inspector exit observation"));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let command: (i64, i64, String, String, String, i64) = tx
            .query_row(
                "SELECT work_id,generation,runner_id,inspector_id,manifest_digest,requested_at
             FROM master_planning_stop_commands WHERE id=?1",
                [id],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                    ))
                },
            )
            .optional()?
            .ok_or(Error::NotFound)?;
        let formal:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM master_case_planning_basis WHERE work_id=?1)",
            [command.0],|r|r.get(0))?;
        if formal!=identity.is_some() || identity.is_some_and(|actor|
            actor.runner_id!=input.runner_id || actor.inspector_id!=input.inspector_id)
            || command.2 != input.runner_id || command.3 != input.inspector_id {
            return Err(Error::Forbidden(
                "exit receipt does not match the registered Inspector",
            ));
        }
        if command.0 != input.work_id
            || command.1 != input.generation
            || command.4 != input.manifest_digest
            || input.observed_at < command.5
            || !matches!(input.state, ExitState::ExitObserved)
        {
            return Err(Error::Conflict(
                "exit receipt does not match the observed stop command",
            ));
        }
        let previous: Option<(String, i64)> = tx
            .query_row(
                "SELECT exit_evidence_digest,observed_at
            FROM master_planning_exit_receipts WHERE command_id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((digest, observed)) = previous {
            return if digest == input.exit_evidence_digest && observed == input.observed_at {
                Ok(())
            } else {
                Err(Error::Conflict("exit receipt already recorded"))
            };
        }
        tx.execute(
            "INSERT INTO master_planning_exit_receipts VALUES(?1,?2,?3,?4)",
            params![id, input.exit_evidence_digest, input.observed_at, now],
        )?;
        super::master_scheduler::resume_after_reconciliation(&tx, input.work_id, now)?;
        tx.commit()?;
        Ok(())
    }
}
