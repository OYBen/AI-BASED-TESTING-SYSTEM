use std::{
    collections::{HashMap, HashSet},
    env,
    sync::Arc,
};

use axum::{
    extract::{Request, State},
    middleware::Next,
    response::{IntoResponse, Response},
};
use serde::Deserialize;

use crate::{
    SharedStore, evidence, human_api,
    model::{ClaimRequest, Error, RoleId},
    same_token, stored,
};

#[cfg(test)]
#[path = "runner_auth_tests.rs"]
mod tests;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RunnerBinding {
    token_sha256: String,
    runner_id: String,
    projects: Vec<String>,
    roles: Vec<RoleId>,
    expires_at: Option<i64>,
    #[serde(default)]
    master_planning_projects: Vec<MasterPlanningProject>,
    #[serde(default)]
    master_direct_planning_workspaces: Vec<String>,
    #[serde(default)]
    master_priority: i64,
    #[serde(default = "default_master_capacity")]
    master_capacity: i64,
    #[serde(skip)]
    enrolled_scope: Option<(String,String)>,
}

fn default_master_capacity() -> i64 { 1 }

#[derive(Deserialize, serde::Serialize, Eq, Hash, PartialEq)]
#[serde(deny_unknown_fields)]
struct MasterPlanningProject {
    workspace_id: String,
    project_id: String,
}

impl RunnerBinding {
    pub(crate) fn enrollment(
        token_sha256:String,runner_id:String,legacy_project:String,workspace:String,project:String,worker:bool,planner:bool,
    )->Self{
        let roles=[worker.then_some(RoleId::Worker),planner.then_some(RoleId::Leader)].into_iter().flatten().collect();
        let master_planning_projects=planner.then(||MasterPlanningProject{workspace_id:workspace.clone(),project_id:project.clone()})
            .into_iter().collect();
        Self {token_sha256,runner_id,projects:worker.then_some(legacy_project).into_iter().collect(),roles,expires_at:None,
            master_planning_projects,master_direct_planning_workspaces:Vec::new(),master_priority:0,
            master_capacity:1,enrolled_scope:Some((workspace,project))}
    }

    pub(crate) fn allow_team_auditor(&mut self) {
        if self.roles.contains(&RoleId::Worker) && !self.roles.contains(&RoleId::Auditor) { self.roles.push(RoleId::Auditor); }
    }
    pub(crate) fn set_enrolled_projects(&mut self,projects:Vec<(String,String)>,priority:i64,capacity:i64) {
        let Some((workspace,_))=&self.enrolled_scope else{return};
        self.master_capacity=capacity;
        self.master_priority=priority;
        if self.roles.contains(&RoleId::Leader) {
            self.master_planning_projects=projects.iter().map(|(project,_)|MasterPlanningProject{
                workspace_id:workspace.clone(),project_id:project.clone()}).collect();
        }
        if self.roles.contains(&RoleId::Worker){
            self.projects=projects.into_iter().map(|(_,legacy)|legacy).collect();
        }
    }

    pub(crate) fn enrolled_scope(&self)->Option<(&str,&str)>{
        self.enrolled_scope.as_ref().map(|(space,project)|(space.as_str(),project.as_str()))
    }

    pub(crate) fn enrolled_planner(&self)->bool {
        self.enrolled_scope().is_some() && self.roles.contains(&RoleId::Leader) && !self.master_planning_projects.is_empty()
    }

    pub(crate) fn master_node_config(&self) -> Result<(String,String,i64,i64), Error> {
        if self.master_planning_projects.is_empty() && self.master_direct_planning_workspaces.is_empty() {
            return Err(Error::Forbidden("runner has no Master planning scope"));
        }
        Ok((serde_json::to_string(&self.master_planning_projects)?,
            serde_json::to_string(&self.master_direct_planning_workspaces)?, self.master_priority, self.master_capacity))
    }
    pub(crate) fn can_plan_master_direct(&self, workspace: &str) -> bool {
        self.roles.contains(&RoleId::Leader)
            && self.master_direct_planning_workspaces.iter().any(|id| id == workspace)
    }
    pub(crate) fn can_plan_master(&self, workspace: &str, project: &str) -> bool {
        self.roles.contains(&RoleId::Leader)
            && self.master_planning_projects.iter().any(|scope| {
                scope.workspace_id == workspace && scope.project_id == project
            })
    }
    pub(crate) fn token_sha256(&self) -> &str {
        &self.token_sha256
    }

    pub(crate) fn runner_id(&self) -> &str {
        &self.runner_id
    }

    pub(crate) fn expires_at(&self) -> Option<i64> {
        self.expires_at
    }

    pub(crate) fn owns_knowledge_project(&self, project: &str) -> bool {
        self.projects.iter().any(|id| id == project)
    }
    pub(crate) fn owns_attempt(&self, runner_id: &str, project_id: &str, role_id: &str) -> bool {
        self.runner_id == runner_id
            && self.projects.iter().any(|project| project == project_id)
            && self.roles.iter().any(|role| role.as_str() == role_id)
    }
}

#[derive(Clone)]
pub(crate) enum RunnerPrincipal {
    Fixture,
    Scoped(Arc<RunnerBinding>),
}

impl RunnerPrincipal {
    pub(crate) fn binding(&self) -> Option<&RunnerBinding> {
        match self {
            Self::Fixture => None,
            Self::Scoped(binding) => Some(binding),
        }
    }

    pub(crate) fn claim_projects(
        &self,
        request: &ClaimRequest,
    ) -> Result<Option<&[String]>, Error> {
        let Self::Scoped(binding) = self else {
            return Ok(None);
        };
        if binding.projects.is_empty() {
            return Err(Error::Forbidden("planning-only credential cannot claim execution work"));
        }
        if request.runner_id != binding.runner_id
            || request
                .role_ids
                .iter()
                .any(|role| !binding.roles.contains(role) || binding.enrolled_scope().is_some() && !matches!(*role,RoleId::Worker|RoleId::Auditor))
        {
            return Err(Error::Forbidden(
                "runner claim does not match the credential binding",
            ));
        }
        if request.manifest_envelope_version != Some(crate::manifest_contract::VERSION) {
            return Err(Error::BadRequest(
                "a scoped runner must support the issued manifest envelope",
            ));
        }
        Ok(Some(&binding.projects))
    }
}

pub(crate) struct RunnerPolicy {
    fixture_token: Option<Arc<str>>,
    scoped: HashMap<String, Arc<RunnerBinding>>,
}

impl RunnerPolicy {
    pub(crate) fn knowledge_binding(&self, runner_id: &str) -> Option<&RunnerBinding> {
        let mut matches = self.scoped.values().filter(|binding| binding.runner_id() == runner_id);
        let binding = matches.next()?;
        matches.next().is_none().then_some(binding.as_ref())
    }

    pub(crate) fn from_env(
        is_loopback: bool,
        fixture_token: Option<Arc<str>>,
        reserved_tokens: &[Option<&Arc<str>>],
    ) -> Result<Self, String> {
        let read = |name| match env::var(name) {
            Ok(value) => Ok(Some(value)),
            Err(env::VarError::NotPresent) => Ok(None),
            Err(_) => Err(format!("{name} is not valid Unicode")),
        };
        let mode = read("COORDINATOR_RUNNER_AUTH_MODE")?;
        let bindings = read("COORDINATOR_RUNNER_BINDINGS")?;
        Self::parse_config(
            is_loopback,
            mode.as_deref(),
            bindings.as_deref(),
            fixture_token,
            reserved_tokens,
        )
    }

    pub(crate) fn parse_config(
        is_loopback: bool,
        mode: Option<&str>,
        bindings: Option<&str>,
        fixture_token: Option<Arc<str>>,
        reserved_tokens: &[Option<&Arc<str>>],
    ) -> Result<Self, String> {
        let scoped = match mode {
            Some("local-fixture") if is_loopback => false,
            Some("project-required") => true,
            None => !is_loopback,
            _ => {
                return Err(
                    "runner auth mode must be project-required or loopback local-fixture".into(),
                );
            }
        };
        if !scoped {
            if bindings.is_some() {
                return Err("runner bindings require project-required mode".into());
            }
            let fixture_token = fixture_token
                .ok_or("local-fixture runner auth requires COORDINATOR_RUNNER_TOKEN")?;
            return Ok(Self {
                fixture_token: Some(fixture_token),
                scoped: HashMap::new(),
            });
        }

        let bindings = bindings.ok_or("scoped runner auth requires COORDINATOR_RUNNER_BINDINGS")?;
        let configured: Vec<RunnerBinding> = serde_json::from_str(bindings)
            .map_err(|_| "invalid COORDINATOR_RUNNER_BINDINGS JSON")?;
        if configured.is_empty() {
            return Err("scoped runner auth requires at least one binding".into());
        }
        let mut nodes = HashMap::new();
        let mut runner_ids = HashSet::new();
        let mut reserved: HashSet<_> = reserved_tokens
            .iter()
            .flatten()
            .map(|token| evidence::digest(token.as_bytes()))
            .collect();
        if let Some(token) = fixture_token {
            reserved.insert(evidence::digest(token.as_bytes()));
        }
        for binding in configured {
            let projects: HashSet<_> = binding.projects.iter().collect();
            let roles: HashSet<_> = binding.roles.iter().collect();
            if !evidence::valid_digest(&binding.token_sha256)
                || !(1..=32).contains(&binding.master_capacity)
                || !(-1_000_000..=1_000_000).contains(&binding.master_priority)
                || !valid_identity(&binding.runner_id)
                || binding.expires_at.is_some_and(|expires_at| expires_at <= 0)
                || (binding.projects.is_empty() && binding.master_planning_projects.is_empty()
                    && binding.master_direct_planning_workspaces.is_empty())
                || (!binding.master_direct_planning_workspaces.is_empty()
                    && (!binding.projects.is_empty() || !binding.roles.contains(&RoleId::Leader)))
                || binding.master_direct_planning_workspaces.iter().collect::<HashSet<_>>().len()
                    != binding.master_direct_planning_workspaces.len()
                || !binding.master_direct_planning_workspaces.iter().all(|id| valid_identity(id))
                || (!binding.master_planning_projects.is_empty() && !binding.roles.contains(&RoleId::Leader))
                || binding.master_planning_projects.iter().collect::<HashSet<_>>().len() != binding.master_planning_projects.len()
                || !binding.master_planning_projects.iter().all(|scope|
                    valid_identity(&scope.workspace_id) && valid_identity(&scope.project_id))
                || projects.len() != binding.projects.len()
                || !binding
                    .projects
                    .iter()
                    .all(|project| valid_identity(project))
                || binding.roles.is_empty()
                || roles.len() != binding.roles.len()
            {
                return Err(
                    "invalid runner node, token digest, expiry, project set or role set".into(),
                );
            }
            if reserved.contains(&binding.token_sha256) {
                return Err("a scoped runner credential overlaps a service token".into());
            }
            if !runner_ids.insert(binding.runner_id.clone())
                || nodes.contains_key(&binding.token_sha256)
            {
                return Err("duplicate runner ID or scoped token digest".into());
            }
            nodes.insert(binding.token_sha256.clone(), Arc::new(binding));
        }
        Ok(Self {
            fixture_token: None,
            scoped: nodes,
        })
    }

    pub(crate) fn digests(&self) -> impl Iterator<Item = &String> {
        self.scoped.keys()
    }

    pub(crate) fn credential(&self, digest: &str) -> Option<Arc<RunnerBinding>> {
        self.scoped.get(digest).cloned()
    }

    fn authenticate(&self, bearer: &str) -> Result<RunnerPrincipal, Error> {
        if let Some(token) = &self.fixture_token {
            return same_token(bearer, token)
                .then_some(RunnerPrincipal::Fixture)
                .ok_or(Error::Unauthorized);
        }
        if !(32..=256).contains(&bearer.len())
            || !bearer
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        {
            return Err(Error::Unauthorized);
        }
        self.scoped
            .get(&evidence::digest(bearer.as_bytes()))
            .cloned()
            .map(RunnerPrincipal::Scoped)
            .ok_or(Error::Unauthorized)
    }
}

fn valid_identity(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && id.trim() == id && !id.chars().any(char::is_control)
}

#[derive(Clone)]
pub(crate) struct RunnerRequestGate {
    store: SharedStore,
    policy: Arc<RunnerPolicy>,
}

fn knowledge_route(path:&str)->bool {
    matches!(path,"/v1/runner-knowledge/manifest"|"/v1/runner-knowledge/sync"|"/v1/runner-knowledge/receipts"|"/v1/runner-knowledge/memory")
}

fn enrolled_planning_route(path:&str)->bool {
    matches!(path,"/v1/master-planning/heartbeat"|"/v1/master-planning/available"|"/v1/master-planning/claims")
        || path.strip_prefix("/v1/master-planning/").and_then(|tail|tail.split_once('/'))
            .is_some_and(|(id,operation)|id.parse::<i64>().is_ok_and(|value|value>0)
                && matches!(operation,"loaded"|"accepted"|"declined"|"result"|"scope-changes"))
}

impl RunnerRequestGate {
    pub(crate) fn new(store: SharedStore, policy: Arc<RunnerPolicy>) -> Self {
        Self { store, policy }
    }

    async fn resolve(&self, path:&str,bearer:String) -> Result<(RunnerPrincipal, Option<i64>), Error> {
        let principal = match self.policy.authenticate(&bearer){
            Ok(principal)=>principal,
            Err(Error::Unauthorized) if path=="/v1/claims" || path.starts_with("/v1/attempts/") || knowledge_route(path) || enrolled_planning_route(path)=>{
                let hash=evidence::digest(bearer.as_bytes());
                let enrolled=stored(Arc::clone(&self.store),move |db,_|db.enrolled_runner_binding(&hash)).await?;
                RunnerPrincipal::Scoped(Arc::new(enrolled))
            }
            Err(error)=>return Err(error),
        };
        if knowledge_route(path) || path == "/v1/claims" || matches!(path, "/v1/master-planning/heartbeat" | "/v1/master-planning/available" | "/v1/master-planning/claims" | "/v1/master-direct-planning/claims")
            || path.strip_prefix("/v1/master-planning/").or_else(|| path.strip_prefix("/v1/master-direct-planning/"))
                .and_then(|tail| tail.split_once('/'))
                .is_some_and(|(id, operation)| id.parse::<i64>().is_ok_and(|id| id > 0)
                    && matches!(operation, "loaded" | "accepted" | "declined" | "result" | "scope-changes"))
            || path.strip_prefix("/v1/master-planning/").or_else(||path.strip_prefix("/v1/master-direct-planning/"))
                .and_then(|tail|tail.split_once('/')).is_some_and(|(id,operation)|
                    id.parse::<i64>().is_ok_and(|id|id>0)
                    && (matches!(operation,"questions"|"resumptions") ||
                        operation.strip_prefix("resumptions/").and_then(|tail|tail.strip_suffix("/ack"))
                            .is_some_and(|id|id.parse::<i64>().is_ok_and(|id|id>0))))
        {
            return Ok((principal, None));
        }
        let attempt_id = path
            .strip_prefix("/v1/attempts/")
            .and_then(|rest| rest.split_once('/'))
            .filter(|(id, tail)| !tail.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()))
            .and_then(|(id, _)| id.parse::<i64>().ok())
            .filter(|id| *id > 0)
            .ok_or(Error::Forbidden("unknown runner route"))?;
        Ok((principal, Some(attempt_id)))
    }
}

pub(crate) async fn authorize(
    State(gate): State<RunnerRequestGate>,
    mut request: Request,
    next: Next,
) -> Response {
    let token=match human_api::bearer(request.headers()){
        Ok(token)=>token,
        Err(error)=>return error.into_response(),
    };
    let path=request.uri().path().to_owned();
    let (principal, attempt_id) = match gate.resolve(&path,token).await {
        Ok(value) => value,
        Err(error) => return error.into_response(),
    };
    if principal.binding().is_some() {
        if let Err(error) =
            stored_runner(gate.store, principal.clone(), attempt_id, |_, _| Ok(())).await
        {
            return error.into_response();
        }
    }
    request.extensions_mut().insert(principal);
    next.run(request).await
}

pub(crate) async fn stored_runner<T: Send + 'static>(
    store: SharedStore,
    principal: RunnerPrincipal,
    attempt_id: Option<i64>,
    operation: impl FnOnce(&mut crate::store::Store, i64) -> Result<T, Error> + Send + 'static,
) -> Result<T, Error> {
    stored(store, move |db, now| {
        if let Some(binding) = principal.binding() {
            db.require_runner_valid(binding, now)?;
            if let Some(id) = attempt_id {
                db.authorize_runner_attempt(id, binding)?;
            }
        }
        operation(db, now)
    })
    .await
}
