//! Server-side, opt-in ranking of already-authorized references.
//! The provider never supplies statements, paths, permissions or tools to a runner.
use crate::evidence::{digest, valid_digest};
use reqwest::{Client, Method, Url};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    time::Duration,
};

const MAX_DOC: usize = 256 * 1024;
const MAX_RESPONSE: usize = 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    endpoint: String,
    grants: Vec<Grant>,
}
#[derive(Deserialize, Serialize, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
struct Grant {
    bank: String,
    epoch: u64,
    domain: Domain,
    workspace: String,
    project: String,
    subject: String,
    mode: Mode,
    allow_copy: bool,
    allow_external_storage: bool,
    allow_index: bool,
    allow_model: bool,
    query_terms: Vec<String>,
    documents: Vec<Document>,
}
#[derive(Deserialize, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Mode {
    Shadow,
    Rank,
    Withdraw,
}
#[derive(Deserialize, Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Domain {
    Memory,
    Knowledge,
}
#[derive(Deserialize, Serialize, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
struct Document {
    id: String,
    revision: String,
    sha256: String,
    #[serde(default)]
    path: String,
    #[serde(default)]
    index_revision: Option<i64>,
}
impl Document {
    fn key(&self) -> String {
        digest(&serde_json::to_vec(self).expect("document metadata"))
    }
    fn reference(&self) -> Value {
        if self.path.is_empty() {
            json!(self.id)
        } else {
            json!({"source_id":self.id,"commit":self.revision,"relative_path":self.path,"digest":self.sha256})
        }
    }
}
fn slug(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 96
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}

#[derive(Clone)]
pub(crate) struct Plan {
    root: PathBuf,
    endpoint: String,
    grant: Grant,
    snapshot: String,
    query: String,
}
#[derive(Default)]
pub(crate) struct Ranking {
    pub(crate) hits: Vec<Value>,
    pub(crate) audit: Value,
}
fn root() -> Option<PathBuf> {
    let p = PathBuf::from(std::env::var_os("SPECUS_HINDSIGHT_HOME")?);
    p.is_absolute().then_some(p)
}
pub(crate) fn configured() -> bool {
    root().is_some_and(|p| p.join("policy.json").is_file())
}

impl Config {
    fn load(root: &Path) -> Option<Self> {
        let bytes = std::fs::read(root.join("policy.json")).ok()?;
        let config: Self = serde_json::from_slice(&bytes).ok()?;
        let url = Url::parse(&config.endpoint).ok()?;
        if config.endpoint != url.origin().ascii_serialization()
            || !(url.scheme() == "https"
                || (url.scheme() == "http"
                    && matches!(url.host_str(), Some("127.0.0.1" | "[::1]"))))
        {
            return None;
        }
        let mut banks = BTreeSet::new();
        for g in &config.grants {
            if !slug(&g.bank)
                || !banks.insert(g.bank.to_lowercase())
                || g.epoch == 0
                || [&g.workspace, &g.project, &g.subject]
                    .iter()
                    .any(|v| v.trim().is_empty())
                || g.documents.is_empty()
                || g.documents.len() > 100
                || g.documents
                    .iter()
                    .any(|d| !valid_digest(&d.sha256) || d.id.is_empty() || d.revision.is_empty())
                || g.documents
                    .iter()
                    .map(Document::key)
                    .collect::<BTreeSet<_>>()
                    .len()
                    != g.documents.len()
            {
                return None;
            }
        }
        Some(config)
    }
}

impl Plan {
    fn select(
        root: PathBuf,
        domain: Domain,
        ws: &str,
        project: &str,
        subject: &str,
        snapshot: &str,
        query: &str,
    ) -> Option<Self> {
        let config = Config::load(&root)?;
        let mut gs = config.grants.into_iter().filter(|g| {
            g.domain == domain
                && g.workspace == ws
                && g.project == project
                && g.subject == subject
                && g.mode != Mode::Withdraw
        });
        let grant = gs.next()?;
        if gs.next().is_some()
            || !grant.allow_copy
            || !grant.allow_external_storage
            || !grant.allow_index
            || !grant.allow_model
        {
            return None;
        }
        // Never send raw model/user queries. Only configured public search terms can leave the host.
        let s = query.to_lowercase();
        let terms = grant
            .query_terms
            .iter()
            .filter(|t| {
                !t.trim().is_empty() && t.chars().count() <= 64 && s.contains(&t.to_lowercase())
            })
            .take(8)
            .cloned()
            .collect::<Vec<_>>();
        if terms.is_empty() {
            return None;
        }
        Some(Self {
            root,
            endpoint: config.endpoint,
            grant,
            snapshot: snapshot.into(),
            query: terms.join(" "),
        })
    }
    pub(crate) fn memory(
        ws: &str,
        p: &str,
        actor: &str,
        snapshot: &str,
        q: &str,
        entries: &[(Value, Value)],
    ) -> Option<Self> {
        let plan = Self::select(root()?, Domain::Memory, ws, p, actor, snapshot, q)?;
        plan.memory_visible(entries).then_some(plan)
    }
    fn memory_visible(&self, entries: &[(Value, Value)]) -> bool {
        self.grant.documents.iter().all(|d| {
            d.path.is_empty()
                && d.index_revision.is_none()
                && entries.iter().any(|(m, c)| {
                    m["id"] == d.id
                        && m["revision"] == d.revision
                        && c["fact"]
                            .as_str()
                            .is_some_and(|s| digest(s.as_bytes()) == d.sha256)
                })
        })
    }
    pub(crate) fn knowledge(
        manifest: &Value,
        ws: &str,
        p: &str,
        actor: &str,
        q: &str,
    ) -> Option<Self> {
        let plan = Self::select(
            root()?,
            Domain::Knowledge,
            ws,
            p,
            actor,
            manifest["generation"].as_str()?,
            q,
        )?;
        plan.files_visible(manifest).then_some(plan)
    }
    fn files_visible(&self, m: &Value) -> bool {
        self.grant.documents.iter().all(|d| {
            !d.path.is_empty()
                && d.index_revision.is_some()
                && m["repositories"].as_array().is_some_and(|rs| {
                    rs.iter().any(|r| {
                        r["workspace_id"] == self.grant.workspace
                            && r["project_id"] == self.grant.project
                            && r["source_id"].as_i64().map(|n| n.to_string()) == Some(d.id.clone())
                            && r["commit"] == d.revision
                            && r["index_revision"].as_i64() == d.index_revision
                    })
                })
        })
    }
    fn current(&self) -> bool {
        Config::load(&self.root)
            .is_some_and(|c| c.endpoint == self.endpoint && c.grants.contains(&self.grant))
    }
    fn mapping(&self) -> String {
        let g = &self.grant;
        digest(
            json!([
                self.endpoint,
                g.bank,
                g.domain,
                g.epoch,
                g.workspace,
                g.project,
                g.subject,
                g.documents
            ])
            .to_string()
            .as_bytes(),
        )
    }
    pub(crate) fn matches(&self, other: &Plan) -> bool {
        self.snapshot == other.snapshot
            && self.endpoint == other.endpoint
            && self.grant == other.grant
            && self.query == other.query
            && self.current()
    }
    fn db(&self) -> Option<Connection> {
        let db = Connection::open(self.root.join("receipts.sqlite")).ok()?;
        db.busy_timeout(Duration::from_millis(100)).ok()?;
        db.execute_batch("CREATE TABLE IF NOT EXISTS banks(bank TEXT PRIMARY KEY, mapping TEXT NOT NULL, retired INTEGER NOT NULL DEFAULT 0);
        CREATE TABLE IF NOT EXISTS queries(id INTEGER PRIMARY KEY, mapping TEXT, snapshot TEXT, metadata TEXT, at INTEGER);
        CREATE TABLE IF NOT EXISTS documents(mapping TEXT, doc TEXT, state TEXT NOT NULL, operation TEXT, updated INTEGER NOT NULL, PRIMARY KEY(mapping,doc));").ok()?;
        let mapping = self.mapping();
        db.execute(
            "INSERT OR IGNORE INTO banks(bank,mapping) VALUES(?,?)",
            params![self.grant.bank, mapping],
        )
        .ok()?;
        let retired: bool = db
            .query_row(
                "SELECT retired FROM banks WHERE bank=? AND mapping=?",
                params![self.grant.bank, mapping],
                |r| r.get(0),
            )
            .ok()?;
        if retired && self.grant.mode != Mode::Withdraw {
            return None;
        }
        Some(db)
    }
    fn state(&self, doc: &Document) -> Option<Option<(String, Option<String>)>> {
        self.db()?
            .query_row(
                "SELECT state,operation FROM documents WHERE mapping=? AND doc=?",
                params![self.mapping(), doc.key()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .ok()
    }
    fn claim(&self, d: &Document) -> bool {
        self.current() && self.db().is_some_and(|db|db.execute("INSERT OR IGNORE INTO documents(mapping,doc,state,updated) SELECT ?,?,'unknown',unixepoch() WHERE EXISTS(SELECT 1 FROM banks WHERE mapping=? AND retired=0)",params![self.mapping(),d.key(),self.mapping()]).ok()==Some(1))
    }
    fn mark(&self, d: &Document, state: &str, op: Option<&str>) -> Option<()> {
        let n=self.db()?.execute("UPDATE documents SET state=?,operation=coalesce(?,operation),updated=unixepoch() WHERE mapping=? AND doc=? AND state!='withdrawn'",params![state,op,self.mapping(),d.key()]).ok()?;
        (n == 1).then_some(())
    }
    fn url(&self, suffix: &str) -> String {
        let base = match self.grant.domain {
            Domain::Memory => "banks",
            Domain::Knowledge => "knowledge-banks",
        };
        format!(
            "{}/v1/default/{}/{}/{}",
            self.endpoint, base, self.grant.bank, suffix
        )
    }
}

static JOBS: std::sync::Mutex<BTreeSet<String>> = std::sync::Mutex::new(BTreeSet::new());
struct Ticket(String);
impl Ticket {
    fn reserve(key: String) -> Option<Self> {
        let mut jobs = JOBS.lock().ok()?;
        if jobs.len() >= 4 || !jobs.insert(key.clone()) {
            return None;
        }
        Some(Self(key))
    }
}
impl Drop for Ticket {
    fn drop(&mut self) {
        if let Ok(mut jobs) = JOBS.lock() {
            jobs.remove(&self.0);
        }
    }
}

struct Remote {
    client: Client,
    token: String,
}
impl Remote {
    fn open(root: &Path) -> Option<Self> {
        let token = std::fs::read_to_string(root.join("token"))
            .ok()?
            .trim()
            .to_owned();
        if token.is_empty() {
            return None;
        }
        let client = Client::builder()
            .no_proxy()
            .retry(reqwest::retry::never())
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(4))
            .build()
            .ok()?;
        Some(Self { client, token })
    }
    async fn send(
        &self,
        url: String,
        method: Method,
        body: Option<Value>,
    ) -> Option<(u16, Vec<u8>)> {
        let mut req = self.client.request(method, url).bearer_auth(&self.token);
        if let Some(v) = body {
            req = req.json(&v)
        }
        let mut response = req.send().await.ok()?;
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.ok()? {
            if bytes.len() + chunk.len() > MAX_RESPONSE {
                return None;
            }
            bytes.extend_from_slice(&chunk);
        }
        Some((response.status().as_u16(), bytes))
    }
    async fn json(&self, url: String, body: Option<Value>) -> Option<Value> {
        let (code, b) = self
            .send(
                url,
                if body.is_some() {
                    Method::POST
                } else {
                    Method::GET
                },
                body,
            )
            .await?;
        if !(200..300).contains(&code) {
            return None;
        }
        serde_json::from_slice(&b).ok()
    }
}

#[derive(Clone)]
pub(crate) enum Access {
    Active {
        store: crate::SharedStore,
        runner: crate::runner_auth::RunnerPrincipal,
        attempt: Option<i64>,
        input: Value,
    },
    #[cfg(test)]
    Fixture(bool),
}
impl Access {
    pub(crate) async fn plan(&self) -> Result<Option<Plan>, crate::model::Error> {
        match self.clone() {
            Self::Active {
                store,
                runner,
                attempt,
                input,
            } => {
                crate::stored(store, move |db, now| {
                    let b = runner.binding().ok_or(crate::model::Error::Unauthorized)?;
                    if let Some(id) = attempt {
                        return db.knowledge_search_plan(
                            b,
                            id,
                            input["query"].as_str().unwrap_or_default(),
                            now,
                        );
                    }
                    let mut plan = None;
                    db.project_memory(b, input, now, Some(&mut plan), None,None)?;
                    Ok(plan)
                })
                .await
            }
            #[cfg(test)]
            Self::Fixture(_) => unreachable!(),
        }
    }
    async fn allowed(&self, plan: &Plan) -> bool {
        #[cfg(test)]
        if let Self::Fixture(valid) = self {
            return *valid && plan.current();
        }
        self.plan()
            .await
            .ok()
            .flatten()
            .is_some_and(|p| p.matches(plan))
    }
}

impl Plan {
    async fn verify(&self, r: &Remote, d: &Document) -> Option<bool> {
        let file = self.grant.domain == Domain::Knowledge;
        let path = format!("documents/{}{}", d.key(), if file { "/file" } else { "" });
        let (code, bytes) = r.send(self.url(&path), Method::GET, None).await?;
        match code {
            404 => Some(false),
            200 => {
                let got = if file {
                    digest(&bytes)
                } else {
                    let obj: Value = serde_json::from_slice(&bytes).ok()?;
                    digest(obj["original_text"].as_str()?.as_bytes())
                };
                (got == d.sha256).then_some(true)
            }
            _ => None,
        }
    }
    // Stage only an exact content-addressed, separately approved UTF-8 copy. No request body is an upload.
    async fn reconcile(&self, r: &Remote, d: &Document, access: &Access) -> Option<()> {
        let prior = self.state(d)?;
        if let Some((state, op)) = &prior {
            if state == "conflict" || state == "withdrawn" {
                return None;
            }
            if let Some(id) = op {
                if state != "verified"
                    && (!slug(id)
                        || r.json(self.url(&format!("operations/{id}")), None).await?["status"]
                            != "completed")
                {
                    return None;
                }
            }
        }
        if self.verify(r, d).await? {
            prior?;
            return self.mark(d, "verified", None);
        }
        // 404 alone cannot resolve a missing POST acknowledgement, especially for async retain.
        if prior.is_some() {
            return None;
        }
        let bytes = std::fs::read(self.root.join("content").join(&d.sha256)).ok()?;
        if bytes.is_empty() || bytes.len() > MAX_DOC || digest(&bytes) != d.sha256 {
            return None;
        }
        let content = String::from_utf8(bytes).ok()?;
        let key = d.key();
        let (path, body) = match self.grant.domain {
            Domain::Memory => (
                "memories",
                json!({"async":true,"items":[{"document_id":key,"content":content}]}),
            ),
            Domain::Knowledge => (
                "ingest",
                json!({"items":[{"document_id":key,"text":content}]}),
            ),
        };
        if !access.allowed(self).await || !self.claim(d) {
            return None;
        }
        let reply = r.json(self.url(path), Some(body)).await?;
        if self.grant.domain == Domain::Knowledge {
            if reply["document_ids"] != json!([key])
                && reply["unchanged_document_ids"] != json!([key])
            {
                self.mark(d, "conflict", None)?;
                return None;
            }
        } else if reply["success"] != true || reply["bank_id"] != self.grant.bank {
            return None;
        }
        let op = reply["operation_id"]
            .as_str()
            .or_else(|| reply["operation_ids"][0].as_str());
        self.mark(d, "accepted", op)?;
        if op.is_some() || !self.verify(r, d).await? {
            return None;
        }
        self.mark(d, "verified", None)
    }
    async fn try_search(&self, access: &Access) -> Option<Ranking> {
        let r = Remote::open(&self.root)?;
        if !self.current() {
            return None;
        }
        let mem = self.grant.domain == Domain::Memory;
        if mem
            && r.json(self.url("config"), None).await?["config"]["enable_graph_retrieval"] != false
        {
            return None;
        }
        if !access.allowed(self).await || !self.ready() {
            return None;
        }
        let path = if mem { "memories/recall" } else { "search" };
        let json = r
            .json(
                self.url(path),
                Some(
                    json!({"query":self.query,"budget":"low","max_tokens":if mem{1000}else{1500}}),
                ),
            )
            .await?;
        let results = json["results"].as_array()?;
        let facts = if mem && results.iter().any(|x| x["type"] == "observation") {
            r.json(self.url("memories/list?limit=100"), None).await?
        } else {
            Value::Null
        };
        let (hits, ranks) = self.resolve(results, &facts);
        // Do not let stale, overwritten or restored provider documents affect ranking.
        let mut checked = BTreeSet::new();
        for source in ranks
            .iter()
            .flat_map(|v| v["sources"].as_array().into_iter().flatten())
        {
            let key = source.as_str()?;
            if !checked.insert(key) {
                continue;
            }
            let doc = self.grant.documents.iter().find(|d| d.key() == key)?;
            if !self.verify(&r, doc).await? {
                return None;
            }
        }
        if !access.allowed(self).await || !self.ready() {
            return None;
        }
        let audit = json!({"domain":self.grant.domain,"mode":self.grant.mode,"mapping":self.mapping(),"ranks":ranks,"status":"queried"});
        Some(Ranking {
            hits: if self.grant.mode == Mode::Rank {
                hits
            } else {
                vec![]
            },
            audit,
        })
    }
    pub(crate) async fn search(&self, access: &Access) -> Ranking {
        let clock = std::time::Instant::now();
        let mut result = if !self.ready() {
            self.schedule(access);
            Ranking {
                hits: Vec::new(),
                audit: json!({"status":"native_index_pending","mapping":self.mapping()}),
            }
        } else {
            tokio::time::timeout(Duration::from_millis(2200), self.try_search(access))
                .await
                .ok()
                .flatten()
                .unwrap_or_else(|| Ranking {
                    hits: vec![],
                    audit: json!({"status":"native_fallback","mapping":self.mapping()}),
                })
        };
        result.audit["elapsed_ms"] = json!(clock.elapsed().as_millis() as u64);
        if let Some(db) = self.db() {
            let _ = db.execute(
                "INSERT INTO queries(mapping,snapshot,metadata,at) VALUES(?,?,?,unixepoch())",
                params![self.mapping(), self.snapshot, result.audit.to_string()],
            );
        }
        result
    }
    fn ready(&self) -> bool {
        self.db().is_some_and(|db| {
            db.query_row(
                "SELECT count(*) FROM documents WHERE mapping=? AND state='verified'",
                [self.mapping()],
                |r| r.get::<_, usize>(0),
            )
            .ok()
                == Some(self.grant.documents.len())
        })
    }
    // One demand-driven indexing job per immutable scope. Never wait for indexing on a user turn.
    fn schedule(&self, access: &Access) {
        let Some(ticket) = Ticket::reserve(self.mapping()) else {
            return;
        };
        let p = self.clone();
        let a = access.clone();
        tokio::spawn(async move {
            let _ticket = ticket;
            let _ = p.sync(&a).await;
        });
    }
    async fn sync(&self, access: &Access) -> Option<()> {
        let r = Remote::open(&self.root)?;
        if !access.allowed(self).await || self.db().is_none() {
            return None;
        }
        if self.grant.domain == Domain::Memory
            && r.json(self.url("config"), None).await?["config"]["enable_graph_retrieval"] != false
        {
            return None;
        }
        for d in &self.grant.documents {
            if self.state(d)?.is_none_or(|x| x.0 != "verified") {
                // Pending async retain for one document must not starve the others.
                if !access.allowed(self).await {
                    return None;
                }
                let _ = self.reconcile(&r, d, access).await;
            }
        }
        self.ready().then_some(())
    }
    fn resolve(&self, rows: &[Value], facts: &Value) -> (Vec<Value>, Vec<Value>) {
        let known: BTreeMap<_, _> = self.grant.documents.iter().map(|d| (d.key(), d)).collect();
        let mut seen = BTreeSet::new();
        let mut hits = vec![];
        let mut ranks = vec![];
        for (i, row) in rows.iter().take(100).enumerate() {
            let sources = if self.grant.domain == Domain::Memory && row["type"] == "observation" {
                let Some(all) = facts["items"].as_array() else {
                    continue;
                };
                let Some(ids) = all
                    .iter()
                    .find(|f| row["id"].is_string() && f["id"] == row["id"])
                    .and_then(|f| f["source_memory_ids"].as_array())
                else {
                    continue;
                };
                let Some(sources) = ids
                    .iter()
                    .map(|id| {
                        all.iter()
                            .find(|f| {
                                id.is_string() && f["id"] == *id && f["type"] != "observation"
                            })
                            .and_then(|f| f["document_id"].as_str())
                    })
                    .collect::<Option<Vec<_>>>()
                else {
                    continue;
                };
                sources
            } else if let Some(key) = row["document_id"].as_str() {
                vec![key]
            } else {
                continue;
            };
            if sources.is_empty() || sources.iter().any(|id| !known.contains_key(*id)) {
                continue;
            }
            ranks.push(json!({"rank":i+1,"sources":sources}));
            for key in sources {
                if seen.insert(key) {
                    hits.push(known[key].reference())
                }
            }
        }
        (hits, ranks)
    }
    async fn withdraw(&self) -> Option<()> {
        if self.grant.mode != Mode::Withdraw || !self.current() {
            return None;
        }
        let mapping = self.mapping();
        let n = self
            .db()?
            .execute("UPDATE banks SET retired=1 WHERE mapping=?", [&mapping])
            .ok()?;
        if n != 1 {
            return None;
        }
        let r = Remote::open(&self.root)?;
        for d in &self.grant.documents {
            let Some((state, op)) = self.state(d)? else {
                // Lost receipts cannot justify deleting a document of unknown ownership.
                if self.verify(&r, d).await? {
                    return None;
                }
                continue;
            };
            if state == "conflict" {
                return None;
            }
            if let Some(id) = op {
                if !slug(&id)
                    || r.json(self.url(&format!("operations/{id}")), None).await?["status"]
                        != "completed"
                {
                    return None;
                }
            }
            if self.verify(&r, d).await? {
                let (code, _) = r
                    .send(
                        self.url(&format!("documents/{}", d.key())),
                        Method::DELETE,
                        None,
                    )
                    .await?;
                if !(200..300).contains(&code) || self.verify(&r, d).await? {
                    return None;
                }
            } else if matches!(state.as_str(), "unknown" | "accepted" | "conflict") {
                return None;
            }
            if state != "withdrawn" {
                self.mark(d, "withdrawn", None)?;
            }
        }
        Some(())
    }
}
pub(crate) async fn withdraw_retired() -> Option<()> {
    let root = root()?;
    let config = Config::load(&root)?;
    let mut found = false;
    for grant in config
        .grants
        .into_iter()
        .filter(|g| g.mode == Mode::Withdraw)
    {
        found = true;
        Plan {
            root: root.clone(),
            grant,
            endpoint: config.endpoint.clone(),
            snapshot: String::new(),
            query: String::new(),
        }
        .withdraw()
        .await?;
    }
    found.then_some(())
}
#[cfg(test)]
#[path = "../fixtures/hindsight.rs"]
mod tests;
