use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params};

use crate::model::Error;

use super::{Store, workbench_accounts::session_secret};

pub(super) const CREATE_STATE: &str = "CREATE TABLE conversation_recovery_state (
    singleton INTEGER PRIMARY KEY CHECK(singleton=1),
    family TEXT NOT NULL,
    watermark INTEGER NOT NULL CHECK(watermark>=0)
)";

const UNAVAILABLE: Error = Error::Forbidden("conversation recovery fence is unavailable or does not match this database");

pub(super) struct Fence {
    external: Connection,
    path: PathBuf,
}

fn state(db: &Connection) -> Result<Option<(String, i64)>, Error> {
    Ok(db.query_row(
        "SELECT family,watermark FROM conversation_recovery_state WHERE singleton=1",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    ).optional()?)
}

impl Fence {
    pub(super) fn verify(&self, db: &Connection) -> Result<(String, i64), Error> {
        if !self.path.is_file() {
            return Err(UNAVAILABLE);
        }
        let business = state(db).map_err(|_| UNAVAILABLE)?.ok_or(UNAVAILABLE)?;
        let external = state(&self.external).map_err(|_| UNAVAILABLE)?.ok_or(UNAVAILABLE)?;
        if business != external {
            return Err(UNAVAILABLE);
        }
        Ok(business)
    }

    pub(super) fn commit(fence: Option<&Self>, tx: Transaction<'_>, privacy_changed: bool) -> Result<(), Error> {
        if let Some(fence) = fence {
            let (family, watermark) = fence.verify(&tx)?;
            if privacy_changed {
                let next = watermark.checked_add(1).ok_or(UNAVAILABLE)?;
                tx.execute(
                    "UPDATE conversation_recovery_state SET watermark=?1 WHERE singleton=1",
                    [next],
                )?;
                // The independent fence commits before the business change. If the
                // business commit fails, the resulting mismatch closes the conversation paths.
                let updated = fence.external.execute(
                    "UPDATE conversation_recovery_state SET watermark=?1
                     WHERE singleton=1 AND family=?2 AND watermark=?3",
                    params![next, family, watermark],
                ).map_err(|_| UNAVAILABLE)?;
                if updated != 1 {
                    return Err(UNAVAILABLE);
                }
            }
        }
        tx.commit()?;
        Ok(())
    }
}

impl Store {
    pub(crate) fn enable_conversation_recovery_fence(
        &mut self,
        database: &Path,
        independent_path: &Path,
        allow_adoption: bool,
    ) -> Result<(), Error> {
        let db_path = database.canonicalize().map_err(|_| UNAVAILABLE)?;
        let db_state = state(&self.db)?;
        let independent = if independent_path.exists() {
            let independent_path = independent_path.canonicalize().map_err(|_| UNAVAILABLE)?;
            if independent_path == db_path || db_state.is_none() {
                return Err(UNAVAILABLE);
            }
            Connection::open_with_flags(independent_path, OpenFlags::SQLITE_OPEN_READ_WRITE)
                .map_err(|_| UNAVAILABLE)?
        } else {
            if db_state.is_some() {
                return Err(UNAVAILABLE);
            }
            let historic: bool = self.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM conversation_segments)
                    OR EXISTS(SELECT 1 FROM workspace_dingtalk_conversations)
                    OR EXISTS(SELECT 1 FROM conversation_messages)",
                [],
                |row| row.get(0),
            )?;
            if historic && !allow_adoption {
                return Err(UNAVAILABLE);
            }
            // Reserve the ledger name exclusively. A concurrent initializer must not
            // replace a ledger or turn a mismatched database into a new family.
            std::fs::OpenOptions::new().write(true).create_new(true)
                .open(independent_path).map_err(|_| UNAVAILABLE)?;
            let mut independent = Connection::open_with_flags(independent_path, OpenFlags::SQLITE_OPEN_READ_WRITE)
                .map_err(|_| UNAVAILABLE)?;
            independent.pragma_update(None, "synchronous", "FULL")?;
            let family = session_secret()?;
            let external = independent.transaction_with_behavior(TransactionBehavior::Immediate)?;
            external.execute_batch(CREATE_STATE)?;
            external.execute(
                "INSERT INTO conversation_recovery_state VALUES (1,?1,0)", [&family],
            )?;
            external.commit()?;
            self.db.execute(
                "INSERT INTO conversation_recovery_state VALUES (1,?1,0)", [&family],
            )?;
            independent
        };
        independent.busy_timeout(Duration::from_secs(5))?;
        independent.pragma_update(None, "synchronous", "FULL")?;
        let fence = Fence { external: independent, path: independent_path.canonicalize().map_err(|_| UNAVAILABLE)? };
        fence.verify(&self.db)?;
        self.conversation_fence = Some(fence);
        Ok(())
    }

    pub(super) fn verify_conversation_recovery_fence(&self) -> Result<(), Error> {
        if let Some(fence) = &self.conversation_fence {
            fence.verify(&self.db)?;
        }
        Ok(())
    }
}
