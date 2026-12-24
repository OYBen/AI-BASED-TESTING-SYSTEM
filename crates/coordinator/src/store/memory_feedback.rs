// Read-only evidence for the existing administrator evolution view.
// Never promote a declaration of use into a proven action or a measured benefit.
use super::{Store, project_memory::history, workspace_auth::require_workspace_permission};
use crate::model::Error;
use rusqlite::params;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
struct Counts {
    synced: BTreeSet<i64>,
    queried: BTreeSet<i64>,
    read: BTreeSet<(i64, String)>,
    adopted: BTreeSet<(i64, String)>,
    rejected: BTreeSet<(i64, String)>,
    corrections: BTreeSet<(i64, String, i64, i64)>,
    reviewed: BTreeSet<(i64, String, i64, i64)>,
}
impl Counts {
    fn add(
        &mut self,
        work: i64,
        action: &str,
        p: &Value,
        visible: &BTreeMap<String, i64>,
        proof: &BTreeSet<(i64, i64)>,
        task: i64,
    ) {
        if action == "ack" {
            self.synced.insert(work);
            return;
        }
        if action == "query" {
            self.queried.insert(work);
            return;
        }
        let Some(id) = p["id"].as_str() else { return };
        if !visible.get(id).is_some_and(|source| *source != task) {
            return;
        }
        let key = (work, id.to_owned());
        if action == "read" {
            self.read.insert(key);
            return;
        }
        if !self.read.contains(&key) {
            return;
        }
        match action {
            "adopt" => {
                self.adopted.insert(key);
            }
            "reject" => {
                self.rejected.insert(key);
            }
            "correct" => {
                if let (Some(attempt), Some(call)) =
                    (p["current_attempt"].as_i64(), p["current_call"].as_i64())
                {
                    let key = (work, id.to_owned(), attempt, call);
                    self.corrections.insert(key.clone());
                    if proof.contains(&(attempt, call)) {
                        self.reviewed.insert(key);
                    }
                }
            }
            _ => {}
        }
    }
    fn summary(self) -> Value {
        json!({"acknowledged_work":self.synced.len(),"queried_work":self.queried.len(),
            "read":self.read.len(),
            "adopt_intent":self.adopted.difference(&self.rejected).count(),
            "reject_intent":self.rejected.difference(&self.adopted).count(),
            "mixed_intent":self.adopted.intersection(&self.rejected).count(),
            "proposed_corrections":self.corrections.len(),"linked_observations":self.reviewed.len()})
    }
}
impl Store {
    pub(super) fn memory_feedback(&self, space: &str, now: i64) -> Result<Option<Value>, Error> {
        if !super::project_index::enabled() {
            return Ok(None);
        }
        let mut q=self.db.prepare("SELECT DISTINCT s.work,s.task FROM memory_scope s JOIN memory_events e ON e.work=s.work WHERE s.ws=? AND e.at<=? ORDER BY s.work DESC")?;
        let mut counts = Counts::default();
        let mut facts = None;
        let mut rows=self.db.prepare("SELECT action,CASE WHEN action IN ('ack','query') THEN '{}' ELSE payload END FROM memory_events WHERE work=? AND at<=? AND action IN ('ack','query','read','adopt','reject','correct') ORDER BY id")?;
        for row in q.query_map(params![space, now], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
        })? {
            let (work, task) = row?;
            let Some((ws, project, actor)) = self.index_scope(work)? else {
                continue;
            };
            if ws != space
                || require_workspace_permission(
                    &self.db,
                    &actor,
                    "task.read",
                    space,
                    Some(&project),
                    "task",
                    &task.to_string(),
                )
                .is_err()
            {
                continue;
            }
            if facts.is_none() {
                let mut visible = BTreeMap::new();
                let mut checks = BTreeMap::<i64, BTreeSet<(i64, i64)>>::new();
                for (m, _) in history(&self.db, &ws, &project, &actor, -1, now)? {
                    if let (Some(id), Some(t)) = (m["id"].as_str(), m["task"].as_i64()) {
                        visible.insert(id.to_owned(), t);
                        if matches!(m["status"].as_str(), Some("met" | "defect"))
                            && let (Some(a), Some(c)) = (m["attempt"].as_i64(), m["call"].as_i64())
                        {
                            checks.entry(t).or_default().insert((a, c));
                        }
                    }
                }
                facts = Some((project.clone(), actor.clone(), visible, checks));
            }
            let Some((p, a, visible, checks)) = &facts else {
                continue;
            };
            if p != &project || a != &actor {
                return Ok(None);
            }
            let empty = BTreeSet::new();
            for event in rows.query_map(params![work, now], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })? {
                let (action, raw) = event?;
                counts.add(
                    work,
                    &action,
                    &serde_json::from_str(&raw)?,
                    visible,
                    checks.get(&task).unwrap_or(&empty),
                    task,
                );
            }
        }
        Ok(facts.map(|_| counts.summary()))
    }
}
#[cfg(test)]
#[path = "../../fixtures/memory_feedback.rs"]
mod tests;
