//! Observes the local App Server relay without recording message contents.

use std::{
    collections::HashSet,
    time::{Duration, Instant},
};

use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

const POLICY_VERSION: &str = "app-server-turn-v1";
const MODEL_WAIT: Duration = Duration::from_secs(5);
const NO_PROGRESS_AFTER: Duration = Duration::from_secs(8);
const SAMPLE_INTERVAL: Duration = Duration::from_secs(2);
const TURN_LIMIT: Duration = Duration::from_secs(45);
const MAX_EARLY_EVENTS: usize = 64;

#[derive(Clone, Serialize)]
pub(crate) struct AppServerEvidence {
    policy_version: &'static str,
    phase: &'static str,
    marker: String,
    step: &'static str,
    last_progress_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    wait_until: Option<i64>,
}

pub(crate) struct ProgressObservation {
    pub(crate) kind: &'static str,
    pub(crate) detail: &'static str,
    pub(crate) observed_at: i64,
    pub(crate) app_server: AppServerEvidence,
}

struct TurnEvent {
    turn_id: String,
    marker: String,
    step: &'static str,
}

struct LastProgress {
    at: Instant,
    evidence: AppServerEvidence,
}

struct Turn {
    request_id: Value,
    requested_at: Instant,
    id: Option<String>,
    pending: Vec<TurnEvent>,
    markers: HashSet<String>,
    last: Option<LastProgress>,
    last_sample: Option<(Instant, i64)>,
    ended: bool,
}

/// One Inspector-managed App Server process runs one bounded task turn.
#[derive(Default)]
pub(crate) struct ProgressTracker {
    thread_request: Option<Value>,
    thread: Option<String>,
    turn: Option<Turn>,
}

impl ProgressTracker {
    pub(crate) fn observe_input(
        &mut self,
        frame: &Value,
        now: Instant,
        _observed_at: i64,
    ) -> Vec<ProgressObservation> {
        let Some(id) = request_id(frame) else {
            return Vec::new();
        };
        match frame["method"].as_str() {
            Some("thread/start") if self.thread_request.is_none() && self.thread.is_none() => {
                self.thread_request = Some(id.clone());
            }
            Some("turn/start")
                if self.turn.is_none()
                    && self.thread.as_deref().is_some_and(|thread| {
                        frame["params"]["threadId"].as_str() == Some(thread)
                    }) =>
            {
                self.turn = Some(Turn {
                    request_id: id.clone(),
                    requested_at: now,
                    id: None,
                    pending: Vec::new(),
                    markers: HashSet::new(),
                    last: None,
                    last_sample: None,
                    ended: false,
                });
            }
            _ => {}
        }
        Vec::new()
    }

    pub(crate) fn observe_output(
        &mut self,
        frame: &Value,
        now: Instant,
        observed_at: i64,
    ) -> Vec<ProgressObservation> {
        if let Some(id) = request_id(frame) {
            // A server-initiated RPC with a colliding ID is not a response.
            if frame.get("method").is_some() {
                return Vec::new();
            }
            if self.thread_request.as_ref() == Some(id) {
                self.thread_request = None;
                self.thread = protocol_id(&frame["result"]["thread"]["id"]).map(str::to_owned);
                return Vec::new();
            }
        }
        let (Some(thread), Some(turn)) = (self.thread.as_deref(), self.turn.as_mut()) else {
            return Vec::new();
        };
        if turn.ended {
            return Vec::new();
        }

        let mut observations = Vec::new();
        if request_id(frame) == Some(&turn.request_id) {
            if turn.id.is_some() {
                return observations;
            }
            let Some(turn_id) = protocol_id(&frame["result"]["turn"]["id"]) else {
                turn.ended = true;
                turn.pending.clear();
                return observations;
            };
            turn.id = Some(turn_id.to_owned());
            turn.advance(
                turn_event(thread, turn_id, "turn_started", ""),
                now,
                observed_at,
                &mut observations,
            );
            for early in std::mem::take(&mut turn.pending) {
                turn.advance(early, now, observed_at, &mut observations);
            }
        } else if let Some(event) = notification(thread, frame) {
            if turn.id.is_some() {
                turn.advance(event, now, observed_at, &mut observations);
            } else if turn.pending.len() < MAX_EARLY_EVENTS
                && !turn.pending.iter().any(|seen| seen.marker == event.marker)
            {
                turn.pending.push(event);
            }
        }
        observations
    }

    pub(crate) fn tick(&mut self, now: Instant, observed_at: i64) -> Vec<ProgressObservation> {
        let Some(turn) = self.turn.as_mut() else {
            return Vec::new();
        };
        let Some(last) = turn.last.as_ref() else {
            return Vec::new();
        };
        if turn.ended
            || !now
                .checked_duration_since(turn.requested_at)
                .is_some_and(|elapsed| elapsed < TURN_LIMIT)
            || !elapsed(
                now,
                observed_at,
                last.at,
                last.evidence.last_progress_at,
                NO_PROGRESS_AFTER,
            )
            || turn
                .last_sample
                .is_some_and(|(at, wall)| !elapsed(now, observed_at, at, wall, SAMPLE_INTERVAL))
        {
            return Vec::new();
        }
        turn.last_sample = Some((now, observed_at));
        vec![ProgressObservation {
            kind: "no_progress",
            detail: "App Server turn has no new observed progress",
            observed_at,
            app_server: last.evidence.clone(),
        }]
    }
}

impl Turn {
    fn advance(
        &mut self,
        event: TurnEvent,
        now: Instant,
        observed_at: i64,
        observations: &mut Vec<ProgressObservation>,
    ) {
        if self.ended
            || self.id.as_deref() != Some(event.turn_id.as_str())
            || self
                .last
                .as_ref()
                .is_some_and(|last| now < last.at || observed_at < last.evidence.last_progress_at)
            || !self.markers.insert(event.marker.clone())
        {
            return;
        }
        let evidence = AppServerEvidence {
            policy_version: POLICY_VERSION,
            phase: "turn",
            marker: event.marker,
            step: event.step,
            last_progress_at: observed_at,
            wait_until: None,
        };
        self.last = Some(LastProgress {
            at: now,
            evidence: evidence.clone(),
        });
        self.last_sample = None;
        self.ended = event.step == "turn_completed";
        observations.push(ProgressObservation {
            kind: "progress",
            detail: match event.step {
                "turn_started" => "App Server turn started",
                "item_completed" => "App Server advisory item completed",
                _ => "App Server turn ended",
            },
            observed_at,
            app_server: evidence.clone(),
        });
        if event.step == "turn_started" {
            observations.push(ProgressObservation {
                kind: "business_wait",
                detail: "App Server waiting for initial model response",
                observed_at,
                app_server: AppServerEvidence {
                    wait_until: Some(observed_at.saturating_add(MODEL_WAIT.as_secs() as i64)),
                    ..evidence
                },
            });
        }
    }
}

fn request_id(frame: &Value) -> Option<&Value> {
    frame
        .get("id")
        .filter(|id| id.as_u64().is_some() || id.as_i64().is_some() || protocol_id(id).is_some())
}

fn protocol_id(value: &Value) -> Option<&str> {
    value
        .as_str()
        .filter(|id| !id.is_empty() && id.len() <= 128 && !id.chars().any(char::is_control))
}

fn notification(thread: &str, frame: &Value) -> Option<TurnEvent> {
    // Notifications with IDs are RPC requests, even if their method is familiar.
    let params = &frame["params"];
    if frame.get("id").is_some() || params["threadId"].as_str() != Some(thread) {
        return None;
    }
    match frame["method"].as_str() {
        Some("item/completed")
            if matches!(
                params["item"]["type"].as_str(),
                Some("agentMessage" | "reasoning")
            ) =>
        {
            Some(turn_event(
                thread,
                protocol_id(&params["turnId"])?,
                "item_completed",
                protocol_id(&params["item"]["id"])?,
            ))
        }
        Some("turn/completed")
            if matches!(
                params["turn"]["status"].as_str(),
                Some("completed" | "failed" | "interrupted")
            ) =>
        {
            Some(turn_event(
                thread,
                protocol_id(&params["turn"]["id"])?,
                "turn_completed",
                "",
            ))
        }
        _ => None,
    }
}

fn turn_event(thread: &str, turn: &str, step: &'static str, item: &str) -> TurnEvent {
    let mut marker = Sha256::new();
    for field in [thread, turn, step, item] {
        marker.update(field.as_bytes());
        marker.update([0]);
    }
    TurnEvent {
        turn_id: turn.to_owned(),
        marker: format!("{:x}", marker.finalize()),
        step,
    }
}

fn elapsed(
    now: Instant,
    observed_at: i64,
    since: Instant,
    wall_since: i64,
    period: Duration,
) -> bool {
    now.checked_duration_since(since)
        .is_some_and(|actual| actual >= period)
        && observed_at.saturating_sub(wall_since) >= period.as_secs() as i64
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const WALL: i64 = 1_800_000_000;

    fn requested(now: Instant) -> ProgressTracker {
        let mut tracker = ProgressTracker::default();
        tracker.observe_input(&json!({"id":3,"method":"thread/start"}), now, WALL);
        tracker.observe_output(&json!({"id":3,"result":{"thread":{"id":"t"}}}), now, WALL);
        tracker.observe_input(
            &json!({"id":4,"method":"turn/start","params":{"threadId":"t"}}),
            now,
            WALL,
        );
        tracker
    }

    fn started(tracker: &mut ProgressTracker, now: Instant) -> Vec<ProgressObservation> {
        tracker.observe_output(&json!({"id":4,"result":{"turn":{"id":"v"}}}), now, WALL)
    }

    fn item(thread: &str, turn: &str, item_type: &str, id: &str) -> Value {
        json!({"method":"item/completed","params":{
            "threadId":thread,"turnId":turn,"item":{"id":id,"type":item_type,"text":"private text"}
        }})
    }

    #[test]
    fn model_wait_is_bounded_and_samples_follow_progress() {
        let now = Instant::now();
        let mut tracker = requested(now);
        let first = started(&mut tracker, now);
        assert_eq!(first.len(), 2);
        assert_eq!(first[0].kind, "progress");
        assert_eq!(first[0].app_server.step, "turn_started");
        assert_eq!(first[1].kind, "business_wait");
        assert_eq!(first[1].app_server.wait_until, Some(WALL + 5));
        assert_eq!(first[0].app_server.marker.len(), 64);
        assert!(tracker.tick(now + MODEL_WAIT, WALL + 5).is_empty());
        assert!(
            tracker
                .tick(now + Duration::from_secs(7), WALL + 8)
                .is_empty()
        );
        let sample = tracker.tick(now + NO_PROGRESS_AFTER, WALL + 8);
        assert_eq!(sample.len(), 1);
        assert_eq!(sample[0].kind, "no_progress");
        assert_eq!(sample[0].app_server.marker, first[0].app_server.marker);
        assert_eq!(sample[0].app_server.last_progress_at, WALL);
        assert!(
            tracker
                .tick(now + Duration::from_secs(9), WALL + 9)
                .is_empty()
        );
        assert_eq!(
            tracker.tick(now + Duration::from_secs(10), WALL + 10).len(),
            1
        );

        let event = item("t", "v", "agentMessage", "one");
        let evidence = tracker.observe_output(&event, now + Duration::from_secs(11), WALL + 11);
        assert_eq!(evidence.len(), 1);
        assert_eq!(evidence[0].app_server.step, "item_completed");
        assert_ne!(evidence[0].app_server.marker, sample[0].app_server.marker);
        assert_eq!(
            evidence[0].observed_at,
            evidence[0].app_server.last_progress_at
        );
        assert!(
            tracker
                .observe_output(&event, now + Duration::from_secs(15), WALL + 15)
                .is_empty()
        );
        assert!(
            tracker
                .tick(now + Duration::from_secs(18), WALL + 18)
                .is_empty()
        );
        let later = tracker.tick(now + Duration::from_secs(19), WALL + 19);
        assert_eq!(later[0].app_server.marker, evidence[0].app_server.marker);
        assert!(tracker.tick(now + TURN_LIMIT, WALL + 45).is_empty());
        assert!(
            !serde_json::to_string(&later[0].app_server)
                .unwrap()
                .contains("private text")
        );
    }

    #[test]
    fn waits_for_bound_turn_and_ignores_unrelated_or_duplicate_notifications() {
        let now = Instant::now();
        let mut tracker = requested(now);
        let early = item("t", "v", "reasoning", "early");
        for event in [
            json!({"method":"turn/started","params":{"threadId":"t","turn":{"id":"v"}}}),
            json!({"id":4,"method":"unexpected/request","result":{"turn":{"id":"v"}}}),
            item("different", "v", "agentMessage", "other-thread"),
            item("t", "other", "agentMessage", "other-turn"),
            item("t", "v", "commandExecution", "disallowed"),
            early.clone(),
            early.clone(),
        ] {
            assert!(tracker.observe_output(&event, now, WALL).is_empty());
        }
        assert!(tracker.tick(now + NO_PROGRESS_AFTER, WALL + 8).is_empty());
        let bound = started(&mut tracker, now);
        assert_eq!(
            bound
                .iter()
                .map(|event| event.app_server.step)
                .collect::<Vec<_>>(),
            vec!["turn_started", "turn_started", "item_completed"]
        );
        assert!(started(&mut tracker, now).is_empty());
        let terminal = json!({"method":"turn/completed","params":{
            "threadId":"t","turn":{"id":"v","status":"interrupted"}
        }});
        let last = tracker.observe_output(&terminal, now + Duration::from_secs(2), WALL + 2);
        assert_eq!(last[0].app_server.step, "turn_completed");
        assert!(
            tracker
                .tick(now + Duration::from_secs(15), WALL + 15)
                .is_empty()
        );
        assert!(
            tracker
                .observe_output(&early, now + Duration::from_secs(16), WALL + 16)
                .is_empty()
        );
    }
}
