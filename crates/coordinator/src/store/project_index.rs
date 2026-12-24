use super::{Store, knowledge_sources::permit, project_memory::history};
use crate::{SharedStore, evidence::digest, model::Error, stored_read};
use reqwest::{Client, Method};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    time::Duration,
};
type Docs = BTreeMap<String, String>;
type Scope = (String, String, String);
#[derive(Clone, Copy, Default, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Mode {
    Native,
    Shadow,
    #[default]
    Rank,
    Withdraw,
}
#[derive(Clone, PartialEq, Deserialize)]
struct Config {
    endpoint: String,
    private_http_origin: Option<String>,
    workspace: String,
    project: String,
    subject: String,
    prefix: String,
    sources: Vec<i64>,
    #[serde(default)]
    knowledge_mode: Mode,
    #[serde(default)]
    memory_mode: Mode,
}
#[derive(Default, Serialize, Deserialize)]
struct State {
    owned: BTreeSet<String>,
    pending: BTreeSet<String>,
    known: BTreeSet<String>,
    ready: BTreeSet<String>,
    #[serde(default)]
    hashes: Docs,
    #[serde(default)]
    blocked: BTreeSet<String>,
    counts: Value,
}
struct Service {
    cfg: Config,
    http: Client,
    token: String,
    dir: PathBuf,
}
fn home() -> Option<PathBuf> {
    let root = std::env::current_exe()
        .ok()?
        .with_file_name("project-index.path");
    let p = PathBuf::from(std::fs::read_to_string(root).ok()?.trim());
    p.is_absolute().then_some(p)
}
pub(crate) fn enabled() -> bool {
    home().is_some()
}
fn cfg() -> Option<Config> {
    let c: Config =
        serde_json::from_slice(&std::fs::read(home()?.join("scope.json")).ok()?).ok()?;
    let u = reqwest::Url::parse(&c.endpoint).ok()?;
    if u.origin().ascii_serialization() != c.endpoint
        || c.prefix.len() < 16
        || !c
            .prefix
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return None;
    }
    if u.scheme() != "https"
        && !(u.scheme() == "http"
            && c.private_http_origin.as_ref() == Some(&c.endpoint)
            && u.host_str()?
                .parse::<std::net::Ipv4Addr>()
                .ok()?
                .is_private())
    {
        return None;
    }
    Some(c)
}
fn scope(c: &Config) -> Scope {
    (c.workspace.clone(), c.project.clone(), c.subject.clone())
}
fn safe(s: &str) -> bool {
    let t = s.to_lowercase();
    !s.trim().is_empty()
        && s.chars().count() <= 600
        && ![
            "token",
            "密码",
            "secret",
            "credential",
            "密钥",
            "cookie",
            "bearer",
            "@",
            "http:",
            "https:",
            "hsk_",
            "sk-",
            "password",
            "私聊",
            "验证码",
            "授权码",
            "会话原文",
            "\\",
            "api_key",
        ]
        .iter()
        .any(|v| t.contains(v))
        && !s
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|x| x.len() >= 28 || x.len() >= 11 && x.bytes().all(|b| b.is_ascii_digit()))
}
pub(super) fn catalog(db: &rusqlite::Connection, w: &str, p: &str, a: &str) -> Result<Docs, Error> {
    let mut out = Docs::new();
    let Some(c) = cfg().filter(|c| c.workspace == w && c.project == p && c.subject == a) else {
        return Ok(out);
    };
    if permit(db, a, w, Some(p), false).is_err() {
        return Ok(out);
    }
    let mut st=db.prepare("SELECT id,index_revision,name,description FROM knowledge_sources WHERE workspace_id=? AND project_id=? AND active=1 AND usage IN ('input','both')")?;
    for r in st.query_map([w, p], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, String>(3)?,
        ))
    })? {
        let (id, v, n, d) = r?;
        if !c.sources.contains(&id) || !safe(&n) {
            continue;
        }
        let excerpt = d
            .split('。')
            .filter(|s| safe(s) && !s.contains("身份") && !s.contains("账号"))
            .collect::<Vec<_>>()
            .join("。");
        let text = format!("来源 {id} 修订 {v} {n}。{excerpt}");
        out.insert(digest(text.as_bytes()), text);
    }
    Ok(out)
}
impl Store {
    pub(crate) fn index_scope(&self, work: i64) -> Result<Option<Scope>, Error> {
        let Some(c) = cfg() else { return Ok(None) };
        let (w, p, a) = scope(&c);
        let ok = self
            .db
            .prepare("SELECT 1 FROM memory_scope WHERE work=? AND ws=? AND project=? AND actor=?")?
            .exists(rusqlite::params![work, w, p, a])?;
        Ok(ok.then_some((w, p, a)))
    }
    fn sources(&self, c: &Config, now: i64) -> Result<(Docs, Docs), Error> {
        let (w, p, a) = scope(c);
        let mut docs = Docs::new();
        for (meta, r) in history(&self.db, &w, &p, &a, -1, now)? {
            let s = r["fact"].as_str().unwrap_or_default();
            if safe(s) {
                docs.insert(
                    meta["id"].as_str().unwrap().to_string(),
                    format!(
                        "任务 {} 尝试 {} 调用 {} [{}] {}",
                        meta["task"], meta["attempt"], meta["call"], meta["status"], s
                    ),
                );
            }
        }
        Ok((catalog(&self.db, &w, &p, &a)?, docs))
    }
}
impl Service {
    fn mode(&self, mem: bool) -> Mode {
        if mem {
            self.cfg.memory_mode
        } else {
            self.cfg.knowledge_mode
        }
    }
    fn open() -> Option<Self> {
        let dir = home()?;
        let cfg = cfg()?;
        let token = String::from_utf8(
            super::managed_credentials::host_protect(
                &std::fs::read(dir.join("token.dpapi")).ok()?,
                true,
            )
            .ok()?,
        )
        .ok()?;
        let http = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .timeout(Duration::from_secs(120))
            .build()
            .ok()?;
        Some(Self {
            dir,
            http,
            token,
            cfg,
        })
    }
    fn path(&self, mem: bool) -> String {
        format!(
            "{}/{}-{}",
            if mem { "banks" } else { "knowledge-banks" },
            self.cfg.prefix,
            if mem { "memory" } else { "knowledge" }
        )
    }
    async fn call(&self, method: Method, p: &str, v: Value) -> Option<Value> {
        let mut r = self
            .http
            .request(method, format!("{}/v1/default/{}", self.cfg.endpoint, p))
            .bearer_auth(self.token.trim());
        if !v.is_null() {
            r = r.json(&v)
        }
        let x = r.send().await.ok()?;
        if x.status().as_u16() == 404 {
            return Some(Value::Null);
        }
        if !x.status().is_success() {
            return None;
        }
        let v: Value = x.json().await.ok()?;
        (!v.is_null()).then_some(v)
    }
    async fn get(&self, p: &str) -> Option<Value> {
        self.call(Method::GET, p, Value::Null).await
    }
    fn file(&self) -> PathBuf {
        self.dir.join(format!(
            "{}.json",
            digest(
                json!([self.cfg.endpoint, self.cfg.prefix, scope(&self.cfg)])
                    .to_string()
                    .as_bytes()
            )
        ))
    }
    fn state(&self) -> Option<State> {
        let f = self.file();
        if !f.exists() {
            return Some(State::default());
        }
        serde_json::from_slice(&std::fs::read(f).ok()?).ok()
    }
    fn save(&self, s: &State) -> Option<()> {
        let f = self.file();
        let tmp = f.with_extension("new");
        std::fs::write(&tmp, serde_json::to_vec(s).ok()?).ok()?;
        std::fs::rename(tmp, f).ok()
    }
    async fn ensure(&self, s: &mut State, mem: bool) -> Option<()> {
        let path = self.path(mem);
        let id = path.split('/').nth(1)?;
        let check = if mem {
            format!("{path}/config")
        } else {
            path.clone()
        };
        let mut b = self.get(&check).await?;
        if !s.owned.contains(&path) {
            if !b.is_null() || s.pending.contains(&path) {
                return None;
            }
            s.pending.insert(path.clone());
            self.save(s)?;
            let response = if mem {
                self.call(Method::PUT, &path, json!({"enable_observations":true}))
                    .await?
            } else {
                self.call(Method::POST, "knowledge-banks", json!({"bank_id":id}))
                    .await?
            };
            if response["bank_id"] != id {
                return None;
            }
            s.owned.insert(path.clone());
            s.pending.remove(&path);
            self.save(s)?;
            if mem {
                self.call(
                    Method::PATCH,
                    &path,
                    json!({"enable_graph_retrieval":false}),
                )
                .await?;
            }
            b = self.get(&check).await?;
        }
        if b.is_null() || mem && b["config"]["enable_graph_retrieval"] != false {
            return None;
        }
        Some(())
    }
    async fn sync(&self, store: SharedStore) -> Option<()> {
        let mut s = self.state()?;
        for mem in [false, true] {
            let mode = self.mode(mem);
            let field = if mem { "memory" } else { "knowledge" };
            if mode == Mode::Native || mode == Mode::Withdraw && !s.owned.contains(&self.path(mem))
            {
                s.counts[field] = json!({"mode":"native","present":null});
                self.save(&s)?;
                continue;
            }
            s.blocked.insert(field.into());
            self.save(&s)?;
            self.ensure(&mut s, mem).await?;
            let c = self.cfg.clone();
            let (k, m) = stored_read(store.clone(), move |db, now| db.sources(&c, now))
                .await
                .ok()?;
            let docs = if mode == Mode::Withdraw {
                Docs::new()
            } else if mem {
                m
            } else {
                k
            };
            if cfg().as_ref() != Some(&self.cfg) {
                return None;
            }
            self.reconcile(&mut s, mem, &docs, Some(store.clone()))
                .await?;
        }
        Some(())
    }
    async fn reconcile(
        &self,
        s: &mut State,
        mem: bool,
        docs: &Docs,
        store: Option<SharedStore>,
    ) -> Option<()> {
        let mut remote = Docs::new();
        let path = self.path(mem);
        let mut seen = BTreeSet::new();
        for page in 0..100 {
            let v = self
                .get(&format!("{path}/documents?limit=100&offset={}", 100 * page))
                .await?;
            let rows = v["documents"]
                .as_array()
                .or_else(|| v["items"].as_array())?;
            let prior = seen.len();
            for r in rows {
                if mem {
                    remote.insert(r["id"].as_str()?.into(), r["content_hash"].as_str()?.into());
                }
                seen.insert(
                    r["document_id"]
                        .as_str()
                        .or_else(|| r["id"].as_str())?
                        .to_string(),
                );
            }
            if rows.len() < 100 {
                break;
            }
            if seen.len() == prior || page == 99 {
                return None;
            }
        }
        let field = if mem { "memory" } else { "knowledge" };
        let prefix = format!("{field}:");
        for id in &seen {
            let key = format!("{prefix}{id}");
            if !s.known.contains(&key) {
                return None;
            }
            if store.is_some() && cfg().as_ref() != Some(&self.cfg) {
                return None;
            }
            if !docs.contains_key(id) {
                self.call(
                    Method::DELETE,
                    &format!("{path}/documents/{id}"),
                    Value::Null,
                )
                .await?;
                if !self.get(&format!("{path}/documents/{id}")).await?.is_null() {
                    return None;
                }
                s.hashes.remove(&key);
                s.known.remove(&key);
                s.ready.remove(&key);
                s.pending.remove(&key);
            } else {
                let hash = digest(docs.get(id)?.as_bytes());
                if mem {
                    if remote.get(id) != Some(&hash) {
                        return None;
                    }
                } else {
                    let res = self
                        .http
                        .get(format!(
                            "{}/v1/default/{path}/documents/{id}/file",
                            self.cfg.endpoint
                        ))
                        .bearer_auth(self.token.trim())
                        .send()
                        .await
                        .ok()?
                        .error_for_status()
                        .ok()?;
                    if res.content_length().is_some_and(|n| n > 65536)
                        || digest(&res.bytes().await.ok()?) != hash
                    {
                        return None;
                    }
                }
                s.hashes.insert(key.clone(), hash);
                s.ready.insert(key.clone());
                s.pending.remove(&key);
            }
        }
        let mut items = vec![];
        if let Some(store) = store {
            let c = self.cfg.clone();
            let (k, m) = stored_read(store, move |db, now| db.sources(&c, now))
                .await
                .ok()?;
            if cfg().as_ref() != Some(&self.cfg)
                || self.mode(mem) != Mode::Withdraw && (if mem { &m } else { &k }) != docs
            {
                return None;
            }
        }
        s.ready
            .retain(|k| !k.starts_with(&prefix) || seen.contains(&k[prefix.len()..]));
        for (id, text) in docs {
            let key = format!("{prefix}{id}");
            if !seen.contains(id) {
                s.ready.remove(&key);
            }
            if !s.known.contains(&key) && items.len() < 32 {
                s.known.insert(key.clone());
                s.pending.insert(key);
                items.push(if mem {
                    json!({"document_id":id,"content":text})
                } else {
                    json!({"document_id":id,"text":text})
                });
            }
        }
        if s.known
            .iter()
            .filter(|k| k.starts_with(&prefix))
            .all(|k| s.ready.contains(k) && !s.pending.contains(k))
        {
            s.blocked.remove(field);
        }
        s.counts[field] = json!({"verified":!s.blocked.contains(field),"eligible":docs.len(),"present":docs.keys().filter(|id|seen.contains(*id)).count(),"pending":s.pending.iter().filter(|x|x.starts_with(&prefix)).count()});
        self.save(s)?;
        if !items.is_empty() {
            let (op, body) = if mem {
                ("memories", json!({"async":true,"items":items}))
            } else {
                ("ingest", json!({"items":items}))
            };
            let reply = self
                .call(Method::POST, &format!("{path}/{op}"), body)
                .await?;
            if reply.is_null() {
                return None;
            }
        }
        Some(())
    }
}
pub(crate) async fn watch(store: SharedStore) {
    if !enabled() {
        return;
    }
    loop {
        if let Some(r) = Service::open() {
            let ok = r.sync(store.clone()).await.is_some();
            let _=std::fs::write(r.dir.join("health.json"),json!({"at":crate::unix_seconds().ok(),"ok":ok,"counts":r.state().map(|s|s.counts)}).to_string());
        }
        tokio::time::sleep(Duration::from_secs(15)).await;
    }
}
pub(crate) struct Hits {
    identity: Scope,
    pub groups: Vec<Vec<String>>,
    pub knowledge: Vec<String>,
    pub status: String,
}
impl Hits {
    pub fn scope(&self, w: &str, p: &str, a: &str) -> bool {
        self.identity.0 == w && self.identity.1 == p && self.identity.2 == a
    }
}
fn permitted(state: &State, mem: bool, allowed: &BTreeSet<String>) -> bool {
    let field = if mem { "memory" } else { "knowledge" };
    let prefix = format!("{field}:");
    !state.blocked.contains(field)
        && state.known.iter().any(|x| x.starts_with(&prefix))
        && state
            .known
            .iter()
            .chain(&state.ready)
            .chain(&state.pending)
            .filter(|x| x.starts_with(&prefix))
            .all(|x| {
                allowed.contains(x)
                    && state.known.contains(x)
                    && state.ready.contains(x)
                    && state.hashes.contains_key(x)
                    && !state.pending.contains(x)
            })
}
async fn search(
    r: &Service,
    mem: bool,
    q: &str,
    allowed: &BTreeSet<String>,
) -> Option<Vec<Vec<String>>> {
    let path = r.path(mem);
    let state = r.state()?;
    if r.mode(mem) != Mode::Rank || !state.owned.contains(&path) || !permitted(&state, mem, allowed)
    {
        return None;
    }
    let op = if mem { "memories/recall" } else { "search" };
    let v = r
        .call(
            Method::POST,
            &format!("{path}/{op}"),
            json!({"query":q,"budget":"low","max_tokens":1000}),
        )
        .await?;
    let mut hits = vec![];
    let mut map = BTreeMap::new();
    if mem {
        for page in 0..10 {
            let v = r
                .get(&format!(
                    "{path}/memories/list?limit=100&offset={}",
                    100 * page
                ))
                .await?;
            let rows = v["items"].as_array()?;
            let old = map.len();
            for a in rows {
                map.insert(a["id"].as_str()?.to_owned(), a.clone());
            }
            if map.len() == old || rows.len() < 100 {
                break;
            }
        }
    }
    for a in v["results"].as_array()? {
        let ids = if mem && a["type"] == "observation" {
            let Some(row) = a["id"].as_str().and_then(|id| map.get(id)) else {
                continue;
            };
            let Some(ids) = row["source_memory_ids"].as_array().and_then(|xs| {
                xs.iter()
                    .map(|b| map.get(b.as_str()?)?["document_id"].as_str())
                    .collect::<Option<Vec<_>>>()
            }) else {
                continue;
            };
            ids
        } else {
            vec![a["document_id"].as_str()?]
        };
        if !ids.is_empty()
            && ids.iter().all(|id| {
                state.ready.contains(&format!(
                    "{}:{id}",
                    if mem { "memory" } else { "knowledge" }
                ))
            })
        {
            hits.push(ids.into_iter().map(str::to_owned).collect());
        }
        if hits.len() >= 6 {
            break;
        }
    }
    let after = r.state()?;
    (after.hashes == state.hashes && permitted(&after, mem, allowed)).then_some(hits)
}
pub(crate) async fn lookup(identity: Scope, q: &str, allowed: &BTreeSet<String>) -> Option<Hits> {
    let r = Service::open()?;
    if identity != scope(&r.cfg) || !safe(q) {
        return None;
    }
    let (m, k) = tokio::join!(
        tokio::time::timeout(Duration::from_secs(8), search(&r, true, q, allowed)),
        tokio::time::timeout(Duration::from_secs(8), search(&r, false, q, allowed))
    );
    let (m, k) = (m.ok().flatten(), k.ok().flatten());
    let status = format!("memory={} knowledge={}", m.is_some(), k.is_some());
    if cfg()? != r.cfg {
        return None;
    }
    Some(Hits {
        identity,
        groups: m.unwrap_or_default(),
        knowledge: k.unwrap_or_default().into_iter().flatten().collect(),
        status,
    })
}
pub(super) fn overview(ws: &str, project: Option<&str>, manager: bool) -> Option<Value> {
    let c = cfg()?;
    if !manager || c.workspace != ws || project.is_some_and(|p| p != c.project) {
        return None;
    }
    let status = std::fs::read(home()?.join("health.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok());
    Some(json!({"project":c.project,"prefix":c.prefix,"status":status}))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_secrets_in_index() {
        for t in [
            "token=xx",
            "密码 abc",
            "https://internal",
            "bearer abc",
            "a@x",
            "sk-secret",
            "12345678901",
        ] {
            assert!(!safe(t))
        }
        assert!(safe("库存核对已验证"));
    }
    #[test]
    fn scoped() {
        let h = Hits {
            identity: ("w".into(), "p".into(), "a".into()),
            groups: vec![],
            knowledge: vec![],
            status: String::new(),
        };
        assert!(h.scope("w", "p", "a"));
        assert!(!h.scope("w", "x", "a"));
        assert!(!h.scope("w", "p", "b"));
    }
}
#[cfg(all(test,windows))]
#[path="../../fixtures/project_index_remote.rs"]
mod remote;
