use axum::{
    Extension, Json, Router,
    extract::{Path, Query, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header},
    middleware::Next,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::json;
use std::{
    net::{IpAddr, SocketAddr},
    sync::Arc,
};
use tokio::sync::Semaphore;

use crate::{
    SharedStore,
    evidence::{digest, valid_digest},
    human_api::bearer,
    model::Error,
    same_token,
    store::{
        Store,
        workbench_accounts::{
            EmailLink, INTERNAL_SESSION_PREFIX, PasswordMaterial, ProvisionAccount, session_secret,
            username,
        },
        workspace_auth::AccountPermission,
    },
    stored,
    workbench_mail::MailRelay,
};

#[derive(Clone)]
pub(crate) struct SessionPolicy {
    origin: String,
    cookie: String,
    secure: bool,
    idle: i64,
    absolute: i64,
    bootstrap: Arc<str>,
    kdf: Arc<Semaphore>,
    mail: Option<MailRelay>,
}

impl SessionPolicy {
    pub(crate) fn new(
        address: SocketAddr,
        configured_origin: Option<String>,
        bootstrap: Arc<str>,
        idle: i64,
        absolute: i64,
    ) -> Result<Self, &'static str> {
        let origin = configured_origin.unwrap_or_else(|| format!("http://{address}"));
        let uri: Uri = origin.parse().map_err(|_| "invalid workbench origin")?;
        let authority = uri.authority().ok_or("workbench origin requires a host")?;
        let scheme = uri
            .scheme_str()
            .ok_or("workbench origin requires a scheme")?;
        if origin != format!("{scheme}://{authority}") || authority.as_str().contains('@') {
            return Err("workbench origin must contain only scheme and authority");
        }
        let secure = scheme == "https";
        let host = authority.host().trim_matches(['[', ']']);
        if !secure
            && !(scheme == "http"
                && (host == "localhost" || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())))
        {
            return Err("a public workbench origin requires HTTPS");
        }
        if bootstrap.len() < 32 || idle < 1 || idle > absolute || !(1..=86400).contains(&absolute) {
            return Err("workbench requires a strong bootstrap token and valid session limits");
        }
        let key = digest(origin.as_bytes());
        let cookie = format!(
            "{}abts-workbench-{}",
            if secure { "__Host-" } else { "" },
            &key[..12]
        );
        Ok(Self {
            origin,
            cookie,
            secure,
            idle,
            absolute,
            bootstrap,
            kdf: Arc::new(Semaphore::new(2)),
            mail: None,
        })
    }

    pub(crate) fn with_mail(mut self, mail: Option<MailRelay>) -> Self {
        self.mail = mail;
        self
    }

    fn read_cookie(&self, headers: &HeaderMap) -> Option<String> {
        let mut matches = headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|h| h.to_str().ok())
            .flat_map(|line| line.split(';'))
            .filter_map(|entry| entry.trim().split_once('='))
            .filter_map(|(key, value)| (key == self.cookie).then_some(value));
        let value = matches.next()?;
        (matches.next().is_none() && valid_digest(value)).then(|| value.to_owned())
    }

    fn cookie_header(&self, value: &str, age: i64) -> HeaderValue {
        HeaderValue::from_str(&format!(
            "{}={}; Path=/; Max-Age={age}; HttpOnly; SameSite=Strict{}",
            self.cookie,
            value,
            if self.secure { "; Secure" } else { "" }
        ))
        .expect("validated cookie fields")
    }

    fn same_origin_write(&self, headers: &HeaderMap) -> bool {
        headers.get(header::ORIGIN).and_then(|h| h.to_str().ok()) == Some(self.origin.as_str())
            && headers
                .get("x-workbench-request")
                .and_then(|h| h.to_str().ok())
                == Some("1")
            && headers
                .get("sec-fetch-site")
                .is_none_or(|h| h == "same-origin")
    }
}

fn response(status: StatusCode) -> Response {
    let mut response = status.into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn browser_path(path: &str, method: &Method) -> bool {
    if path.starts_with("/v1/asset-catalog/projects/") {
        return true;
    }
    if path.starts_with("/v1/workbench/") || path.starts_with("/v1/workspaces/") {
        return true;
    }
    if path == "/v1/tasks" {
        return method == Method::POST;
    }
    if let Some(suffix) = path.strip_prefix("/v1/tasks/") {
        let mut parts = suffix.split('/');
        return parts.next().is_some_and(|id| id.parse::<i64>().is_ok())
            && match parts.next() {
                None => method == Method::GET,
                Some("scope-transfers" | "report-snapshots") => true,
                _ => false,
            };
    }
    path.starts_with("/v1/mcp/delegations/") && method == Method::POST
}

pub(crate) async fn reject_internal_session(req: Request, next: Next) -> Response {
    if req
        .headers()
        .get_all(header::AUTHORIZATION)
        .iter()
        .any(|h| {
            h.to_str().is_ok_and(|s| {
                s.strip_prefix("Bearer ")
                    .is_some_and(|v| v.starts_with(INTERNAL_SESSION_PREFIX))
            })
        })
    {
        return response(StatusCode::UNAUTHORIZED);
    }
    next.run(req).await
}

pub(crate) async fn attach_session(
    State((store, policy)): State<(SharedStore, SessionPolicy)>,
    mut req: Request,
    next: Next,
) -> Response {
    let path = req.uri().path();
    if !browser_path(path, req.method()) {
        return next.run(req).await;
    }

    if path.starts_with("/v1/workbench/auth/") {
        return next.run(req).await;
    }
    // The infrastructure bootstrap route keeps its own authenticator. Browser
    // account administrators use the same endpoints with their cookie.
    let account_admin = path.starts_with("/v1/workbench/account-admin/");
    if account_admin
        && bearer(req.headers()).is_ok_and(|token| same_token(&token, &policy.bootstrap))
    {
        return next.run(req).await;
    }
    if req.headers().contains_key(header::AUTHORIZATION) {
        // Preserve older protocol clients on shared endpoints. Product browser
        // routes use only the authenticated browser session.
        return if path.starts_with("/v1/workbench/") {
            response(StatusCode::UNAUTHORIZED)
        } else {
            next.run(req).await
        };
    }
    let Some(secret) = policy.read_cookie(req.headers()) else {
        return if path.starts_with("/v1/workbench/") {
            response(StatusCode::UNAUTHORIZED)
        } else {
            next.run(req).await
        };
    };
    if !matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS)
        && !policy.same_origin_write(req.headers())
    {
        return response(StatusCode::FORBIDDEN);
    }
    let for_touch = secret.clone();
    let idle = policy.idle;
    if let Err(error) = stored(store, move |db, now| {
        let actor = db.workbench_identity(&for_touch, now)?;
        if actor.password_change_required {
            return Err(Error::Forbidden(
                "change temporary password before continuing",
            ));
        }
        db.touch_workbench_session(&for_touch, now, idle)
    })
    .await
    {
        let mut result = error.into_response();
        result
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        return result;
    }
    req.headers_mut().insert(
        header::AUTHORIZATION,
        HeaderValue::from_str(&format!("Bearer {INTERNAL_SESSION_PREFIX}{secret}"))
            .expect("validated session"),
    );
    let mut result = next.run(req).await;
    result
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    result
}

pub(crate) fn routes(policy: SessionPolicy) -> Router<SharedStore> {
    Router::new()
        .route("/v1/workbench/auth/session", get(session))
        .route("/v1/workbench/auth/login", post(login))
        .route("/v1/workbench/auth/logout", post(logout))
        .route("/v1/workbench/auth/activate", post(activate))
        .route("/v1/workbench/auth/mail-status", get(mail_status))
        .route(
            "/v1/workbench/auth/email/request-reset",
            post(request_email_reset),
        )
        .route("/v1/workbench/auth/email/reset", post(reset_by_email))
        .route("/v1/workbench/auth/email/bind", post(bind_email))
        .route("/v1/workbench/auth/email/verify", post(verify_email))
        .route(
            "/v1/workbench/auth/change-temporary-password",
            post(change_temporary_password),
        )
        .route(
            "/v1/workbench/account-admin/accounts/{username}/invitation",
            post(reissue_invitation),
        )
        .route(
            "/v1/workbench/account-admin/accounts",
            get(accounts).post(provision),
        )
        .route(
            "/v1/workbench/account-admin/accounts/{username}",
            get(account_detail),
        )
        .route(
            "/v1/workbench/account-admin/accounts/{username}/recovery",
            post(recover),
        )
        .route(
            "/v1/workbench/account-admin/accounts/{username}/status",
            post(account_status),
        )
        .route(
            "/v1/workbench/account-admin/accounts/{username}/delete",
            post(delete_account),
        )
        .route(
            "/v1/workbench/account-admin/superadmin/initialize",
            post(initialize_superadmin),
        )
        .route(
            "/v1/workbench/account-admin/accounts/{username}/role",
            post(account_role),
        )
        .route(
            "/v1/workbench/account-admin/accounts/{username}/permissions",
            post(account_permission),
        )
        .route("/v1/workbench/account-admin/channel-identities/directory",get(channel_directory))
        .route("/v1/workbench/account-admin/accounts/{username}/channel-identities",
               get(channel_identities).post(change_channel_identity))
        .route("/v1/workbench/account-admin/accounts/{username}/channel-identities/{id}/history",
               get(channel_identity_history))
        .layer(Extension(policy))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Login {
    username: String,
    password: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Activate {
    activation_code: String,
    password: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Active {
    active: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeleteAccount {
    expected_active: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfirmPassword {
    password: String,
}

async fn make_password(password: String) -> Result<PasswordMaterial, Error> {
    tokio::task::spawn_blocking(move || PasswordMaterial::make(&password))
        .await
        .map_err(|_| Error::Internal("password setup failed".into()))?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MailAddress {
    email: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BindEmail {
    email: String,
    password: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EmailToken {
    token: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EmailReset {
    token: String,
    password: String,
}

fn normalized_email(raw: &str) -> Option<String> {
    let email = raw.trim().to_ascii_lowercase();
    let (local, domain) = email.split_once('@')?;
    let valid_local = !local.is_empty()
        && local.len() <= 64
        && !local.starts_with('.')
        && !local.ends_with('.')
        && !local.contains("..")
        && local
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-' | b'+' | b'%'));
    let valid_domain = domain.contains('.')
        && domain.split('.').all(|part| {
            !part.is_empty()
                && part.len() <= 63
                && !part.starts_with('-')
                && !part.ends_with('-')
                && part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        });
    (email.len() <= 254 && valid_local && valid_domain).then_some(email)
}

async fn mail_status(Extension(policy): Extension<SessionPolicy>) -> impl IntoResponse {
    (
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({"email_available":policy.mail.is_some()})),
    )
}

async fn deliver_mail(
    store: SharedStore,
    policy: SessionPolicy,
    purpose: &'static str,
    link: EmailLink,
) -> bool {
    if let Some(mail) = policy.mail {
        if mail.deliver(&policy.origin, purpose, &link).await {
            return true;
        }
    }
    let _ = stored(store, move |db, _| db.discard_email_link(&link.token)).await;
    false
}

async fn request_email_reset(
    State(store): State<SharedStore>,
    Extension(policy): Extension<SessionPolicy>,
    headers: HeaderMap,
    Json(input): Json<MailAddress>,
) -> Result<Response, Error> {
    check_write(&policy, &headers)?;
    if policy.mail.is_some() {
        if let Some(email) = normalized_email(&input.email) {
            if let Some(link) = stored(Arc::clone(&store), move |db, now| {
                db.request_email_reset(email, now)
            })
            .await?
            {
                tokio::spawn(deliver_mail(store, policy, "reset-email", link));
            }
        }
    }
    Ok(response(StatusCode::ACCEPTED))
}

async fn bind_email(
    State(store): State<SharedStore>,
    Extension(policy): Extension<SessionPolicy>,
    headers: HeaderMap,
    Json(input): Json<BindEmail>,
) -> Result<Response, Error> {
    check_write(&policy, &headers)?;
    let secret = policy.read_cookie(&headers).ok_or(Error::Unauthorized)?;
    if policy.mail.is_none() {
        return Ok(response(StatusCode::SERVICE_UNAVAILABLE));
    }
    let email = normalized_email(&input.email).ok_or(Error::BadRequest("invalid email"))?;
    if input.password.len() > 1024 {
        return Err(Error::Unauthorized);
    }
    let Ok(_permit) = Arc::clone(&policy.kdf).try_acquire_owned() else {
        return Ok(response(StatusCode::TOO_MANY_REQUESTS));
    };
    let cookie = secret.clone();
    let material = stored(Arc::clone(&store), move |db, now| {
        let actor = db.workbench_identity(&cookie, now)?;
        if actor.password_change_required
            || !db.allow_workbench_entry("email-bind", &actor.username, now)?
        {
            return Err(Error::Unauthorized);
        }
        db.workbench_password_material(&actor.username)
    })
    .await?;
    let verified =
        tokio::task::spawn_blocking(move || PasswordMaterial::verify(&input.password, material))
            .await
            .map_err(|_| Error::Internal("password verification failed".into()))?
            .ok_or(Error::Unauthorized)?;
    let link = stored(Arc::clone(&store), move |db, now| {
        db.request_email_binding(&secret, verified, email, now)
    })
    .await?;
    if let Some(link) = link {
        if !deliver_mail(store, policy, "verify-email", link).await {
            return Ok(response(StatusCode::SERVICE_UNAVAILABLE));
        }
    }
    Ok(response(StatusCode::ACCEPTED))
}

async fn verify_email(
    State(store): State<SharedStore>,
    Extension(policy): Extension<SessionPolicy>,
    headers: HeaderMap,
    Json(input): Json<EmailToken>,
) -> Result<Response, Error> {
    check_write(&policy, &headers)?;
    stored(store, move |db, now| {
        db.confirm_email_binding(&input.token, now)
    })
    .await?;
    Ok(response(StatusCode::NO_CONTENT))
}

async fn apply_password_change(
    store: SharedStore,
    policy: SessionPolicy,
    token: String,
    password: String,
    temporary: bool,
) -> Result<Response, Error> {
    let Ok(_permit) = Arc::clone(&policy.kdf).try_acquire_owned() else {
        return Ok(response(StatusCode::TOO_MANY_REQUESTS));
    };
    if password.len() > 1024 {
        return Err(Error::BadRequest("password too long"));
    }
    let probe = token.clone();
    let material = stored(Arc::clone(&store), move |db, now| {
        if temporary {
            let actor = db.workbench_identity(&probe, now)?;
            if !actor.password_change_required {
                return Err(Error::Unauthorized);
            }
            db.workbench_password_material(&actor.username)
        } else {
            db.email_reset_material(&probe, now)
        }
    })
    .await?;
    let replacement = tokio::task::spawn_blocking(move || {
        if PasswordMaterial::verify(&password, material).is_some() {
            return Err(Error::BadRequest(
                "new password must differ from the current password",
            ));
        }
        PasswordMaterial::make(&password)
    })
    .await
    .map_err(|_| Error::Internal("password setup failed".into()))??;
    stored(store, move |db, now| {
        db.change_workbench_password(&token, replacement, now, temporary)
    })
    .await?;
    let mut result = response(StatusCode::NO_CONTENT);
    if temporary {
        result
            .headers_mut()
            .insert(header::SET_COOKIE, policy.cookie_header("", 0));
    }
    Ok(result)
}

async fn reset_by_email(
    State(store): State<SharedStore>,
    Extension(policy): Extension<SessionPolicy>,
    headers: HeaderMap,
    Json(input): Json<EmailReset>,
) -> Result<Response, Error> {
    check_write(&policy, &headers)?;
    apply_password_change(store, policy, input.token, input.password, false).await
}

async fn change_temporary_password(
    State(store): State<SharedStore>,
    Extension(policy): Extension<SessionPolicy>,
    headers: HeaderMap,
    Json(input): Json<ConfirmPassword>,
) -> Result<Response, Error> {
    check_write(&policy, &headers)?;
    let secret = policy.read_cookie(&headers).ok_or(Error::Unauthorized)?;
    apply_password_change(store, policy, secret, input.password, true).await
}

async fn session(
    State(store): State<SharedStore>,
    Extension(policy): Extension<SessionPolicy>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, Error> {
    let secret = policy.read_cookie(&headers).ok_or(Error::Unauthorized)?;
    let actor = stored(store, move |db, now| {
        db.touch_workbench_session(&secret, now, policy.idle)?;
        db.workbench_identity(&secret, now)
    })
    .await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(actor)))
}

async fn login(
    State(store): State<SharedStore>,
    Extension(policy): Extension<SessionPolicy>,
    headers: HeaderMap,
    Json(input): Json<Login>,
) -> Result<Response, Error> {
    check_write(&policy, &headers)?;
    let user = username(&input.username).map_err(|_| Error::Unauthorized)?;
    if input.password.len() > 1024 {
        return Err(Error::Unauthorized);
    }
    let Ok(_permit) = policy.kdf.try_acquire() else {
        return Ok(response(StatusCode::TOO_MANY_REQUESTS));
    };
    let name = user.clone();
    let material = stored(Arc::clone(&store), move |db, now| {
        db.workbench_login_material(&name, now)
    })
    .await?;
    let verified =
        tokio::task::spawn_blocking(move || PasswordMaterial::verify(&input.password, material))
            .await
            .map_err(|_| Error::Internal("password verification failed".into()))?
            .ok_or(Error::Unauthorized)?;
    let previous = policy.read_cookie(&headers);
    let (idle, absolute) = (policy.idle, policy.absolute);
    let (secret, actor) = stored(store, move |db, now| {
        db.issue_workbench_session(&user, verified, previous.as_deref(), now, idle, absolute)
    })
    .await?;
    Ok((
        [
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
            (header::SET_COOKIE, policy.cookie_header(&secret, absolute)),
        ],
        Json(actor),
    )
        .into_response())
}

async fn activate(
    State(store): State<SharedStore>,
    Extension(policy): Extension<SessionPolicy>,
    headers: HeaderMap,
    Json(input): Json<Activate>,
) -> Result<Response, Error> {
    check_write(&policy, &headers)?;
    let Ok(_permit) = policy.kdf.try_acquire() else {
        return Ok(response(StatusCode::TOO_MANY_REQUESTS));
    };
    let code = input.activation_code.trim().to_owned();
    let probe = code.clone();
    stored(Arc::clone(&store), move |db, now| {
        db.check_workbench_activation(&probe, now)
    })
    .await?;
    let material = tokio::task::spawn_blocking(move || PasswordMaterial::make(&input.password))
        .await
        .map_err(|_| Error::Internal("password setup failed".into()))??;
    stored(store, move |db, now| {
        db.activate_workbench_account(&code, material, now)
    })
    .await?;
    Ok(response(StatusCode::NO_CONTENT))
}

async fn logout(
    State(store): State<SharedStore>,
    Extension(policy): Extension<SessionPolicy>,
    headers: HeaderMap,
) -> Result<Response, Error> {
    check_write(&policy, &headers)?;
    if let Some(secret) = policy.read_cookie(&headers) {
        stored(store, move |db, now| db.end_workbench_session(&secret, now)).await?;
    }
    let mut result = response(StatusCode::NO_CONTENT);
    result
        .headers_mut()
        .insert(header::SET_COOKIE, policy.cookie_header("", 0));
    Ok(result)
}

fn check_write(policy: &SessionPolicy, headers: &HeaderMap) -> Result<(), Error> {
    if policy.same_origin_write(headers) {
        Ok(())
    } else {
        Err(Error::Forbidden(
            "workbench request must come from the configured origin",
        ))
    }
}

fn administrator(
    db: &Store,
    auth: &str,
    policy: &SessionPolicy,
    now: i64,
) -> Result<(String, bool), Error> {
    if same_token(auth, &policy.bootstrap) {
        return Ok(("infrastructure-bootstrap".into(), true));
    }
    let secret = auth
        .strip_prefix(INTERNAL_SESSION_PREFIX)
        .ok_or(Error::Unauthorized)?;
    let actor = db.workbench_identity(secret, now)?;
    if actor.administrator && !actor.password_change_required {
        Ok((actor.principal_id, actor.superadministrator))
    } else {
        Err(Error::Forbidden(
            "account administration requires an administrator",
        ))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChannelDirectoryQuery {
    organization_id: Option<String>,
    q: Option<String>,
}

async fn channel_directory(
    State(store): State<SharedStore>,
    Extension(policy): Extension<SessionPolicy>,
    headers: HeaderMap,
    Query(query): Query<ChannelDirectoryQuery>,
) -> Result<impl IntoResponse, Error> {
    let auth = bearer(&headers)?;
    let result = stored(store, move |db, now| {
        channel_identity_administrator(db, &auth, &policy, now)?;
        db.trusted_channel_directory(query.organization_id.as_deref(), query.q.as_deref().unwrap_or(""))
    }).await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(result)))
}

fn channel_identity_administrator(db: &Store, auth: &str, policy: &SessionPolicy, now: i64)
    -> Result<(String,bool), Error> {
    if !auth.starts_with(INTERNAL_SESSION_PREFIX) {
        return Err(Error::Unauthorized);
    }
    administrator(db, auth, policy, now)
}

async fn channel_identities(
    State(store): State<SharedStore>,
    Extension(policy): Extension<SessionPolicy>,
    Path(user): Path<String>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, Error> {
    let auth=bearer(&headers)?;
    let result=stored(store,move |db,now| {
        channel_identity_administrator(db,&auth,&policy,now)?;
        let user=username(&user)?;
        db.trusted_channel_identities(&user)
    }).await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(result)))
}

async fn channel_identity_history(
    State(store): State<SharedStore>,
    Extension(policy): Extension<SessionPolicy>,
    Path((user,id)): Path<(String,i64)>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, Error> {
    let auth=bearer(&headers)?;
    let result=stored(store,move |db,now| {
        channel_identity_administrator(db,&auth,&policy,now)?;
        let user=username(&user)?;
        db.trusted_channel_history(&user,id)
    }).await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(result)))
}

async fn change_channel_identity(
    State(store): State<SharedStore>,
    Extension(policy): Extension<SessionPolicy>,
    Path(user): Path<String>,
    headers: HeaderMap,
    Json(input): Json<crate::store::trusted_channel_identities::IdentityWrite>,
) -> Result<impl IntoResponse, Error> {
    check_write(&policy,&headers)?;
    let auth=bearer(&headers)?;
    let result=stored(store,move |db,now| {
        let (actor,privileged)=channel_identity_administrator(db,&auth,&policy,now)?;
        let user=username(&user)?;
        db.check_account_administration(&user,privileged)?;
        db.trusted_channel_change(&user,&actor,input,now)
    }).await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(result)))
}

async fn initialize_superadmin(
    State(store): State<SharedStore>,
    Extension(policy): Extension<SessionPolicy>,
    headers: HeaderMap,
    Json(input): Json<ConfirmPassword>,
) -> Result<StatusCode, Error> {
    if !same_token(&bearer(&headers)?, &policy.bootstrap) {
        return Err(Error::Forbidden(
            "superadmin initialization requires infrastructure bootstrap",
        ));
    }
    let Ok(_permit) = policy.kdf.try_acquire_owned() else {
        return Ok(StatusCode::TOO_MANY_REQUESTS);
    };
    let material = make_password(input.password).await?;
    stored(store, move |db, now| {
        db.initialize_workbench_superadmin(material, now)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AdministratorRole {
    administrator: bool,
}

async fn account_role(
    State(store): State<SharedStore>,
    Extension(policy): Extension<SessionPolicy>,
    headers: HeaderMap,
    Path(user): Path<String>,
    Json(input): Json<AdministratorRole>,
) -> Result<StatusCode, Error> {
    let auth = bearer(&headers)?;
    stored(store, move |db, now| {
        let (actor, privileged) = administrator(db, &auth, &policy, now)?;
        if !privileged {
            return Err(Error::Forbidden(
                "administrator role management requires a superadmin",
            ));
        }
        db.set_workbench_admin_role(&actor, &user, input.administrator, now)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn account_permission(
    State(store): State<SharedStore>,
    Extension(policy): Extension<SessionPolicy>,
    headers: HeaderMap,
    Path(user): Path<String>,
    Json(input): Json<AccountPermission>,
) -> Result<StatusCode, Error> {
    let auth = bearer(&headers)?;
    stored(store, move |db, now| {
        let (actor, privileged) = administrator(db, &auth, &policy, now)?;
        if !privileged {
            return Err(Error::Forbidden(
                "object permission management requires a superadmin",
            ));
        }
        db.change_workbench_account_permission(&actor, &user, input, now)
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct AccountListQuery {
    q: Option<String>,
}

async fn accounts(
    State(store): State<SharedStore>,
    Extension(policy): Extension<SessionPolicy>,
    headers: HeaderMap,
    Query(query): Query<AccountListQuery>,
) -> Result<impl IntoResponse, Error> {
    let auth = bearer(&headers)?;
    let data = stored(store, move |db, now| {
        administrator(db, &auth, &policy, now)?;
        let search = query.q.as_deref().unwrap_or("").trim();
        if search.chars().count() > 160 {
            return Err(Error::BadRequest("account search exceeds 160 characters"));
        }
        db.workbench_accounts(search)
    })
    .await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(data)))
}

async fn account_detail(
    State(store): State<SharedStore>,
    Extension(policy): Extension<SessionPolicy>,
    Path(user): Path<String>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, Error> {
    let auth = bearer(&headers)?;
    let detail = stored(store, move |db, now| {
        channel_identity_administrator(db, &auth, &policy, now)?;
        db.workbench_account_detail(&user)
    }).await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(detail)))
}

async fn provision(
    State(store): State<SharedStore>,
    Extension(policy): Extension<SessionPolicy>,
    headers: HeaderMap,
    Json(input): Json<ProvisionAccount>,
) -> Result<impl IntoResponse, Error> {
    let auth = bearer(&headers)?;
    let result = stored(store, move |db, now| {
        let (actor, bootstrap) = administrator(db, &auth, &policy, now)?;
        if input.administrator && !bootstrap {
            return Err(Error::Forbidden(
                "only a superadmin may create administrators",
            ));
        }
        db.provision_workbench_account(&actor, input, now)
    })
    .await?;
    Ok((
        StatusCode::CREATED,
        [(header::CACHE_CONTROL, "no-store")],
        Json(result),
    ))
}

async fn recover(
    State(store): State<SharedStore>,
    Extension(policy): Extension<SessionPolicy>,
    Path(user): Path<String>,
    headers: HeaderMap,
) -> Result<Response, Error> {
    let auth = bearer(&headers)?;
    let probe = user.clone();
    let permissions = policy.clone();
    stored(Arc::clone(&store), move |db, now| {
        let (_, privileged) = administrator(db, &auth, &permissions, now)?;
        db.check_account_administration(&probe, privileged)
    })
    .await?;
    let auth = bearer(&headers)?;
    let Ok(_permit) = Arc::clone(&policy.kdf).try_acquire_owned() else {
        return Ok(response(StatusCode::TOO_MANY_REQUESTS));
    };
    let temporary = session_secret()?;
    let material = make_password(temporary.clone()).await?;
    let result = stored(store, move |db, now| {
        let (actor, privileged) = administrator(db, &auth, &policy, now)?;
        db.check_account_administration(&user, privileged)?;
        db.reset_workbench_account(&actor, &user, now, material, temporary)
    })
    .await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(result)).into_response())
}

async fn reissue_invitation(
    State(store): State<SharedStore>,
    Extension(policy): Extension<SessionPolicy>,
    Path(user): Path<String>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, Error> {
    let auth = bearer(&headers)?;
    let result = stored(store, move |db, now| {
        let (actor, privileged) = administrator(db, &auth, &policy, now)?;
        db.check_account_administration(&user, privileged)?;
        db.reissue_workbench_invitation(&actor, &user, now)
    })
    .await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(result)))
}

async fn delete_account(
    State(store): State<SharedStore>,
    Extension(policy): Extension<SessionPolicy>,
    Path(user): Path<String>,
    headers: HeaderMap,
    Json(input): Json<DeleteAccount>,
) -> Result<impl IntoResponse, Error> {
    check_write(&policy, &headers)?;
    let auth = bearer(&headers)?;
    stored(store, move |db, now| {
        let secret = auth.strip_prefix(INTERNAL_SESSION_PREFIX).ok_or(Error::Unauthorized)?;
        let actor = db.workbench_identity(secret, now)?;
        if !actor.superadministrator || actor.password_change_required {
            return Err(Error::Forbidden("deleting users requires the built-in superadmin"));
        }
        db.delete_workbench_account(&actor.principal_id, &user, input.expected_active, now)
    }).await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(json!({"deleted":true}))))
}

async fn account_status(
    State(store): State<SharedStore>,
    Extension(policy): Extension<SessionPolicy>,
    Path(user): Path<String>,
    headers: HeaderMap,
    Json(input): Json<Active>,
) -> Result<impl IntoResponse, Error> {
    let auth = bearer(&headers)?;
    stored(store, move |db, now| {
        let (actor, bootstrap) = administrator(db, &auth, &policy, now)?;
        db.check_account_administration(&user, bootstrap)?;
        db.set_workbench_account_active(&actor, &user, input.active, now)
    })
    .await?;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({"active":input.active})),
    ))
}
