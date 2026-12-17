use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    Result,
    coordinator::{Claim, Coordinator, sha256},
    supervisor::AppServerContext,
};

pub(crate) const TOOL: &str = "specus_knowledge";
const MAX_ENTRIES: usize = 32;
const MAX_CALLS: usize = 64;
const MAX_TEXT: u64 = 32 * 1024;

#[derive(Clone, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
struct Selection {
    entry_id: String,
    action: Action,
}

#[derive(Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Action {
    Adopt,
    Read,
}

impl Action {
    fn action(self) -> &'static str {
        match self {
            Self::Adopt => "adopt",
            Self::Read => "read",
        }
    }
    fn state(self) -> &'static str {
        match self {
            Self::Adopt => "loaded",
            Self::Read => "used",
        }
    }
}

struct Call {
    selection: Selection,
    evidence: Option<Value>,
    confirmed: bool,
}

#[derive(Default)]
struct Session {
    entries: HashMap<String, Value>,
    calls: HashMap<String, Call>,
    adopted: HashSet<String>,
    events: Vec<Value>,
}

impl Session {
    fn from_entries(mounted: &[Value]) -> Self {
        let mut entries = HashMap::new();
        for source in mounted {
            for item in source["entries"].as_array().into_iter().flatten() {
                if entries.len() == MAX_ENTRIES {
                    return Self {
                        entries,
                        ..Self::default()
                    };
                }
                let (Some(relative), Some(digest), Some(path)) = (
                    item["relative_path"].as_str(),
                    item["digest"].as_str(),
                    item["path"].as_str(),
                ) else {
                    continue;
                };
                let Some(name) = relative.rsplit('/').next() else {
                    continue;
                };
                let value = json!({"source_id":source["source_id"],"workspace_id":source["workspace_id"],
                    "project_id":source["project_id"],"commit":source["commit"],"relative_path":relative,
                    "local_path":Path::new(".agents").join(path),"name":name,"kind":item["kind"],"digest":digest,
                    "repository_address":source["repository_address"],"git_ref":source["git_ref"]});
                let id = sha256(value.to_string().as_bytes());
                entries.insert(id, value);
            }
        }
        Self {
            entries,
            ..Self::default()
        }
    }

    fn select(
        &mut self,
        workspace: &Path,
        call_id: &str,
        selection: Selection,
        manifest: Option<&Value>,
    ) -> Option<Value> {
        if self.calls.len() >= MAX_CALLS
            || call_id.is_empty()
            || call_id.len() > 192
            || self.calls.contains_key(call_id)
        {
            return None;
        }
        let result = self.entries.get(&selection.entry_id).and_then(|entry| {
            let manifest = manifest?;
            if !manifest["repositories"]
                .as_array()?
                .iter()
                .any(|repo| crate::knowledge_sync::authorizes_mounted_revision(repo, entry))
            {
                return None;
            }
            let root = workspace.join(".agents").canonicalize().ok()?;
            let local = workspace
                .join(entry["local_path"].as_str()?)
                .canonicalize()
                .ok()?;
            if !local.starts_with(&root) || fs::metadata(&local).ok()?.len() > MAX_TEXT {
                return None;
            }
            let actual = fs::read(&local).ok()?;
            if actual.len() as u64 > MAX_TEXT || entry["digest"] != sha256(&actual) {
                return None;
            }
            let mut public = json!({"entry_id":selection.entry_id,"source_id":entry["source_id"],
                "name":entry["name"],"commit":entry["commit"],"digest":entry["digest"]});
            if selection.action == Action::Read {
                if !self.adopted.contains(&selection.entry_id) {
                    return None;
                }
                public["text"] = json!(String::from_utf8(actual).ok()?);
            }
            let mut evidence = entry.clone();
            if let Some(event) = evidence.as_object_mut() {
                event.remove("repository_address");
                event.remove("git_ref");
            }
            evidence["generation"] = manifest["generation"].clone();
            evidence["entry_id"] = json!(selection.entry_id);
            evidence["state"] = json!(selection.action.state());
            Some((public, evidence))
        });
        self.calls.insert(
            call_id.to_string(),
            Call {
                selection,
                evidence: result.as_ref().map(|(_, proof)| proof.clone()),
                confirmed: false,
            },
        );
        result.map(|(reply, _)| reply)
    }

    fn complete(&mut self, thread: &str, turn: &str, item: &Value) -> bool {
        let Some(call_id) = item["id"].as_str() else {
            return false;
        };
        let Some(call) = self.calls.get_mut(call_id) else {
            return false;
        };
        if item["arguments"]["entry_id"] != call.selection.entry_id
            || item["arguments"]["action"] != call.selection.action.action()
        {
            return false;
        }
        if call.confirmed {
            return true;
        }
        let successful = item["success"] == true && item["status"] == "completed";
        if successful != call.evidence.is_some() {
            return false;
        }
        call.confirmed = true;
        if let Some(mut event) = call.evidence.take() {
            event["observation"] = json!({"method":"item/tool/call","thread_id":thread,
                "turn_id":turn,"call_id":call_id,"action":call.selection.action.action(),"success":true});
            if call.selection.action == Action::Adopt {
                self.adopted.insert(call.selection.entry_id.clone());
            }
            self.events.push(event);
        }
        true
    }
}

pub(crate) struct HostedKnowledge {
    coordinator: Coordinator,
    attempt: i64,
    workspace: PathBuf,
    state: Session,
}

impl HostedKnowledge {
    #[cfg(windows)]
    pub(crate) fn new(context: &AppServerContext<'_>) -> Option<Self> {
        if std::env::var("RUNNER_KNOWLEDGE_HOST_READ").as_deref() != Ok("1")
            || context.knowledge.is_empty()
        {
            return None;
        }
        let coordinator = Coordinator::from_env().ok()?;
        if coordinator.runner_id() != context.runner_id {
            return None;
        }
        let state = Session::from_entries(context.knowledge);
        (!state.entries.is_empty()).then_some(Self {
            coordinator,
            attempt: context.claim.attempt_id,
            workspace: context.workspace.path().to_owned(),
            state,
        })
    }

    pub(crate) fn spec() -> Value {
        json!({"type":"function","name":TOOL,"description":"Adopt an approved knowledge entry by its catalog ID, or read an entry already adopted in this turn.",
            "inputSchema":{"type":"object","properties":{"entry_id":{"type":"string"},"action":{"type":"string","enum":["adopt","read"]}},
                           "required":["entry_id","action"],"additionalProperties":false}})
    }

    pub(crate) fn catalog(&self) -> Vec<Value> {
        let mut values = self.state.entries.iter().map(|(id,entry)|json!({
            "entry_id":id,"name":entry["name"],"kind":entry["kind"],"source_id":entry["source_id"],
        })).collect::<Vec<_>>();
        values.sort_by(|a, b| a["entry_id"].as_str().cmp(&b["entry_id"].as_str()));
        values
    }

    pub(crate) fn invoke(&mut self, params: &Value) -> Value {
        let selected = serde_json::from_value::<Selection>(params["arguments"].clone())
            .ok()
            .zip(params["callId"].as_str());
        let data = selected.and_then(|(selection, call_id)| {
            let manifest = self.coordinator.knowledge_for_attempt_id(self.attempt).ok();
            let reply =
                self.state
                    .select(&self.workspace, call_id, selection, manifest.as_ref())?;
            let unchanged = manifest
                .and_then(|before| {
                    self.coordinator
                        .knowledge_for_attempt_id(self.attempt)
                        .ok()
                        .map(|current| current["generation"] == before["generation"])
                })
                .unwrap_or(false);
            if !unchanged {
                if let Some(call) = self.state.calls.get_mut(call_id) {
                    call.evidence = None;
                }
                return None;
            }
            Some(reply)
        });
        let text = data.as_ref().map_or_else(
            || "Knowledge entry is unavailable for this call.".to_string(),
            Value::to_string,
        );
        json!({"success":data.is_some(),"contentItems":[{"type":"inputText","text":text}]})
    }

    pub(crate) fn complete(&mut self, thread: &str, turn: &str, item: &Value) -> bool {
        self.state.complete(thread, turn, item)
    }

    pub(crate) fn events(&self) -> &[Value] {
        &self.state.events
    }
}

pub(crate) fn report_use(coordinator: &Coordinator, claim: &Claim, events: &Value) -> Result<()> {
    for event in events.as_array().into_iter().flatten() {
        let agent = format!("{}:{}", coordinator.runner_id(), claim.role_id);
        let mut proof = event.clone();
        proof["proof_type"] = json!("codex_hosted_knowledge");
        proof["agent_id"] = json!(agent);
        proof["attempt_id"] = json!(claim.attempt_id);
        proof["runner_id"] = json!(coordinator.runner_id());
        let evidence = coordinator.upload(claim, &proof.to_string())?;
        let mut report = event.clone();
        report
            .as_object_mut()
            .ok_or("invalid knowledge event")?
            .remove("observation");
        report
            .as_object_mut()
            .ok_or("invalid knowledge event")?
            .remove("entry_id");
        report["event_id"] = json!(sha256(
            format!("codex-knowledge:{}", evidence.digest).as_bytes()
        ));
        report["evidence_ref"] = json!(evidence.digest);
        report["agent_id"] = json!(agent);
        report["attempt_id"] = json!(claim.attempt_id);
        coordinator.knowledge_evidence_report(&report)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knowledge_host_tracks_only_acknowledged_adoption_and_reading() {
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path();
        let path = root.join(".agents").join("knowledge").join("note.txt");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"Synthetic knowledge").unwrap();
        let digest = sha256(b"Synthetic knowledge");
        let version = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let current = json!({"generation":"initial","repositories":[
            {"source_id":2,"workspace_id":"one","project_id":"p","commit":version,"fallback_commits":[],"address":"file:///synthetic","git_ref":"refs/heads/main"}
        ]});
        let no_access = json!({"generation":"revoked","repositories":[]});
        let mounted = json!([{"source_id":2,"workspace_id":"one","project_id":"p","commit":version,"repository_address":"file:///synthetic","git_ref":"refs/heads/main","entries":[
            {"relative_path":"knowledge/note.txt","path":"knowledge/note.txt","digest":digest,"kind":"knowledge"}
        ]}]);
        let mut session = Session::from_entries(mounted.as_array().unwrap());
        let id = session.entries.keys().next().unwrap().clone();
        let select = |action| Selection {
            entry_id: id.clone(),
            action,
        };
        let item = |call_id, action, success| {
            json!({"id":call_id,"status":"completed","success":success,
            "arguments":{"entry_id":id,"action":action}})
        };
        assert!(
            session
                .select(root, "early", select(Action::Read), Some(&current))
                .is_none()
        );
        assert!(session.complete("th", "turn", &item("early", "read", false)));
        let adoption = session
            .select(root, "adopt", select(Action::Adopt), Some(&current))
            .unwrap();
        assert_eq!(adoption["digest"], digest);
        assert!(adoption["text"].is_null());
        assert!(session.events.is_empty());
        assert!(!session.complete("th", "turn", &item("adopt", "read", true)));
        assert!(session.complete("th", "turn", &item("adopt", "adopt", true)));
        assert_eq!(session.events[0]["state"], "loaded");
        assert!(
            session
                .select(root, "revoked", select(Action::Read), Some(&no_access))
                .is_none()
        );
        assert!(session.complete("th", "turn", &item("revoked", "read", false)));
        assert_eq!(session.events.len(), 1);
        let used = session
            .select(root, "read", select(Action::Read), Some(&current))
            .unwrap();
        assert_eq!(used["text"], "Synthetic knowledge");
        assert_eq!(session.events.len(), 1);
        assert!(session.complete("th", "turn", &item("read", "read", true)));
        assert!(session.complete("th", "turn", &item("read", "read", true)));
        assert_eq!(session.events.len(), 2);
        assert_eq!(session.events[1]["state"], "used");
        assert!(session.events[1].get("text").is_none());
        fs::write(path, b"Different file").unwrap();
        assert!(
            session
                .select(root, "tampered", select(Action::Read), Some(&current))
                .is_none()
        );
        assert!(
            serde_json::from_value::<Selection>(
                json!({"entry_id":id,"action":"read","path":"../x"})
            )
            .is_err()
        );
    }
}
