//! Authentication middleware, audit recording and the sign-in endpoints.
//!
//! | Endpoint                         | Needs   | Notes                                         |
//! |----------------------------------|---------|-----------------------------------------------|
//! | `GET    /api/v1/auth/status`     | -       | mode, whether setup is needed, who you are    |
//! | `POST   /api/v1/auth/setup`      | -       | `{token, password}`: first admin password     |
//! | `POST   /api/v1/auth/login`      | -       | `{username, password}`: sets session cookie   |
//! | `POST   /api/v1/auth/logout`     | -       | clears the session                            |
//! | `POST   /api/v1/auth/password`   | sign-in | `{current, new}`: change your own password    |
//! | `GET    /api/v1/apikeys`         | admin   | list (never the secret)                       |
//! | `POST   /api/v1/apikeys`         | admin   | `{name, permission, metrics?}`: key shown once |
//! | `DELETE /api/v1/apikeys/{id}`    | admin   | revoke                                        |
//!
//! Users, groups, ACL rules and the audit log are in [`crate::accounts`].
//!
//! Credentials: `Authorization: Bearer <api key>`, `Authorization: Basic`
//! (a user name and password, or any user name with an API key as the
//! password), or the `kairox_session` cookie set by login.
//!
//! The middleware checks what the route needs ([`need_for`]); handlers
//! check individual metrics with the [`Access`] it leaves in the request.
//! Afterwards it records changes (anything that is not a read) in the audit
//! log ([`audit_action`]), and refused requests at most once a minute per
//! caller and path.

use axum::{
    Json, Router,
    body::Bytes,
    extract::{ConnectInfo, Path, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};
use kairox_auth::acl::check_pattern;
use kairox_auth::{AuditEvent, AuthError, KeyRule, Need, Outcome, Permission, Principal, Security};
use serde::Deserialize;
use serde_json::json;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const SESSION_COOKIE: &str = "kairox_session";
/// Seconds since the web UI's user last pressed a key or clicked.
pub const IDLE_HEADER: &str = "x-kairox-idle";

/// Refused requests are audited at most this often per caller and path.
const DENIED_EVERY: Duration = Duration::from_secs(60);

#[derive(Clone)]
pub struct AuthState {
    pub security: Arc<Security>,
    /// Mark the session cookie `Secure` (HTTPS listeners).
    pub secure_cookie: bool,
    /// Last audit of a refused request, by caller and path.
    pub denied: Arc<Mutex<HashMap<String, Instant>>>,
    /// Last audit of a certificate sign-in, by certificate, principal and
    /// client address.
    pub cert_logins: Arc<Mutex<HashMap<String, Instant>>>,
}

impl AuthState {
    pub fn new(security: Arc<Security>, secure_cookie: bool) -> Self {
        AuthState { security, secure_cookie, denied: Default::default(), cert_logins: Default::default() }
    }
}

/// A certificate sign-in is audited at most this often per certificate,
/// principal and client address (every request carries the certificate).
const CERT_LOGIN_EVERY: Duration = Duration::from_secs(3600);

/// Paths that work without a client certificate in `required` mode: the
/// web UI's files, version, health and the sign-in status (so the UI can
/// say what is missing).
fn needs_no_certificate(path: &str) -> bool {
    match path.strip_prefix("/api/v1/") {
        None => path != "/metrics",
        Some(api) => {
            let api = api.trim_end_matches('/');
            api == "version" || api == "openapi.json" || api.starts_with("health/") || api == "auth/status"
        }
    }
}

/// The client certificate the TLS layer verified, if any (DER).
fn client_certificate(req: &Request) -> Option<Vec<u8>> {
    req.extensions().get::<Arc<axum_server::tls::TlsInfo>>().and_then(|i| i.peer_certificates.first().cloned())
}

fn is_loopback(src: &str) -> bool {
    src.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// What a request needs, from its method and path.
pub fn need_for(method: &Method, path: &str) -> Need {
    if path == "/metrics" {
        return Need::Read;
    }
    let Some(api) = path.strip_prefix("/api/v1/") else {
        // The web UI's static files: the UI logs in through the API.
        return Need::Nothing;
    };
    let api = api.trim_end_matches('/');
    if api == "version" || api == "openapi.json" || api.starts_with("health/") {
        return Need::Nothing;
    }
    if api.starts_with("auth/") {
        // `auth/password` checks that the caller signed in.
        return Need::Nothing;
    }
    let first = api.split('/').next().unwrap_or("");
    if matches!(
        first,
        "apikeys"
            | "users"
            | "groups"
            | "acl"
            | "audit"
            | "config"
            | "schedules"
            | "queries"
            | "settings"
            | "cluster"
            | "certauth"
            | "limits"
    ) {
        return Need::Admin;
    }
    if first == "alerts" && method != Method::GET && api.starts_with("alerts/rules") {
        return Need::Admin;
    }
    if matches!(first, "jobs" | "stats" | "alerts") {
        // Endpoints only the web UI uses: a sign-in in every access mode,
        // like the UI itself. The jobs handlers check the rest.
        return Need::SignedIn;
    }
    if first == "rollups" && method != Method::GET {
        return Need::Admin;
    }
    // Compression rules drop data at ingest: admin only. A preview changes nothing.
    if first == "compression" && method != Method::GET && api != "compression/preview" {
        return Need::Admin;
    }
    if first == "assets" && method != Method::GET {
        return Need::Write;
    }
    if let Some(m) = api.strip_prefix("metadata/")
        && (method == Method::POST || method == Method::DELETE)
    {
        // Services starting with `_` hold KairoX's own records (rollups).
        return if m.starts_with('_') { Need::Admin } else { Need::Write };
    }
    match (method, api) {
        (&Method::POST, "annotations") => Need::Write,
        (&Method::DELETE, a) if a.starts_with("annotations/") => Need::Write,
        // KairoX's own metrics (correction history) are kept from writers.
        (&Method::DELETE, a) if a.starts_with("metric/_kairox.") => Need::Admin,
        (&Method::POST, "datapoints")
        | (&Method::POST, "datapoints/delete")
        | (&Method::POST, "datapoints/corrections") => Need::Write,
        (&Method::DELETE, a) if a.starts_with("metric/") => Need::Write,
        _ => Need::Read,
    }
}

/// The audit action and target of a request, or `None` for reads and
/// ingest (not audited unless refused). Sign-ins are audited by the login
/// handler, which knows the user name.
pub fn audit_action(method: &Method, path: &str) -> Option<(String, String)> {
    if *method == Method::GET || *method == Method::HEAD || *method == Method::OPTIONS {
        return None;
    }
    let api = path.strip_prefix("/api/v1/")?.trim_end_matches('/');
    let parts: Vec<&str> = api.split('/').collect();
    let verb = match *method {
        Method::POST => "create",
        Method::PUT | Method::PATCH => "update",
        Method::DELETE => "delete",
        _ => "change",
    };
    let target = |i: usize| parts.get(i).map(|s| s.to_string()).unwrap_or_default();
    let named = |what: &str| Some((format!("{what}.{verb}"), target(1)));
    match parts.as_slice() {
        ["datapoints"] | ["datapoints", "query"] | ["datapoints", "query", "tags"] => None,
        ["auth", "login"] | ["acl", "check"] => None,
        ["auth", a] => Some((format!("auth.{a}"), String::new())),
        ["apikeys"] => Some(("apikey.create".into(), String::new())),
        ["apikeys", id] => Some(("apikey.revoke".into(), id.to_string())),
        ["users", ..] => named("user"),
        ["groups", ..] => named("group"),
        ["acl", ..] => named("acl"),
        ["certauth"] => Some(("certauth.update".into(), String::new())),
        ["limits", kind, name] => Some(("limits.update".into(), format!("{kind}:{name}"))),
        ["certauth", "inspect"] => None,
        ["certauth", "mappings"] => Some(("certauth.map".into(), String::new())),
        ["certauth", "mappings", id] => Some(("certauth.unmap".into(), id.to_string())),
        ["datapoints", "delete"] => Some(("datapoints.delete".into(), String::new())),
        ["metric", name] => Some(("metric.delete".into(), name.to_string())),
        ["metadata", ..] => None,
        ["jobs"] => Some(("job.submit".into(), String::new())),
        ["jobs", "import"] => Some(("job.import".into(), String::new())),
        ["jobs", id, "cancel"] => Some(("job.cancel".into(), id.to_string())),
        ["jobs", id] => Some(("job.delete".into(), id.to_string())),
        ["schedules", id, "run"] => Some(("schedule.run".into(), id.to_string())),
        ["schedules", ..] => named("schedule"),
        ["rollups", id, "run"] => Some(("rollup.run".into(), id.to_string())),
        ["rollups", ..] => named("rollup"),
        ["assets", ..] => named("asset"),
        ["compression", "preview"] => None,
        ["compression", "rules", m] => Some((format!("compression.{verb}"), m.to_string())),
        ["compression", ..] => Some(("compression.update".into(), String::new())),
        ["queries", id] => Some(("query.kill".into(), id.to_string())),
        ["config", "restore"] => Some(("config.restore".into(), String::new())),
        ["alerts", "rules"] => Some(("alert_rules.update".into(), String::new())),
        ["alerts", "rules", "reset"] => Some(("alert_rules.reset".into(), String::new())),
        ["alerts", id, "acknowledge"] => Some(("alert.acknowledge".into(), id.to_string())),
        // Anything else that changes something (settings and future admin
        // endpoints) is recorded with its method and path.
        _ => Some((format!("{} /api/v1/{api}", method.as_str().to_lowercase()), String::new())),
    }
}

/// Extra facts a handler adds to its audit event (a response extension).
#[derive(Clone, Debug, Default)]
pub struct AuditNote {
    /// Replaces the target taken from the path, when set.
    pub target: Option<String>,
    pub detail: String,
}

/// Attach an [`AuditNote`] to a response.
pub fn noted(mut r: Response, target: Option<String>, detail: impl Into<String>) -> Response {
    r.extensions_mut().insert(AuditNote { target, detail: detail.into() });
    r
}

fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|kv| kv.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v)
}

pub fn auth_error(e: AuthError) -> Response {
    match e {
        AuthError::Unauthenticated(m) => {
            let mut r = (StatusCode::UNAUTHORIZED, Json(json!({ "errors": [m] }))).into_response();
            r.headers_mut().insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Basic realm=\"KairoX\""));
            r
        }
        AuthError::Forbidden(m) => (StatusCode::FORBIDDEN, Json(json!({ "errors": [m] }))).into_response(),
    }
}

/// Whether the caller may write data; checked by routes that only
/// sometimes write (a query with `save_as`).
#[derive(Clone, Copy, Debug)]
pub struct MayWrite(pub bool);

/// The caller and the rules, for per-metric checks in handlers. Without the
/// auth layer (embedded use, tests) handlers get none and allow everything.
#[derive(Clone)]
pub struct Access {
    pub security: Arc<Security>,
    pub principal: Principal,
}

impl Access {
    /// 401 or 403 naming the first metric `perm` is refused on.
    pub fn check<'a>(&self, metrics: impl IntoIterator<Item = &'a str>, perm: Permission) -> Result<(), Response> {
        self.security.check_metrics(&self.principal, metrics, perm).map_err(auth_error)
    }

    pub fn readable(&self, names: Vec<String>) -> Vec<String> {
        self.security.readable(&self.principal, names)
    }

    pub fn unrestricted(&self, perm: Permission) -> bool {
        self.security.unrestricted(&self.principal, perm)
    }

    /// 401 or 403 naming the first series (metric and tags) `perm` is
    /// refused on: rules with tag conditions allow only some series.
    pub fn check_series<'a>(
        &self,
        series: impl IntoIterator<Item = (&'a str, &'a kairox_core::Tags)>,
        perm: Permission,
    ) -> Result<(), Response> {
        self.security.check_series(&self.principal, series, perm).map_err(auth_error)
    }

    /// Some of the caller's rules have tag conditions: reads, writes and
    /// deletes must go through [`Access::store`].
    pub fn by_series(&self) -> bool {
        self.security.has_tag_conditions(&self.principal)
    }

    /// `inner` as the caller may see it: limited to the series its rules
    /// allow when they have tag conditions, else `inner` itself.
    pub fn store(&self, inner: &crate::AppState) -> crate::AppState {
        if self.by_series() { self.scoped(inner) } else { inner.clone() }
    }

    /// `inner` limited to the series the caller may use, always (listings
    /// of tag names and values, which span every metric).
    pub fn scoped(&self, inner: &crate::AppState) -> crate::AppState {
        let acl = Arc::new(SeriesAccess { security: self.security.clone(), principal: self.principal.clone() });
        Arc::new(kairox_storage::scope::ScopedStore::new(inner.clone(), acl))
    }
}

/// A caller's rules as the storage layer applies them.
struct SeriesAccess {
    security: Arc<Security>,
    principal: Principal,
}

impl kairox_storage::scope::SeriesAcl for SeriesAccess {
    fn scope(&self, metric: &str, write: bool) -> kairox_auth::SeriesScope {
        let perm = if write { Permission::Write } else { Permission::Read };
        self.security.series_scope(&self.principal, metric, perm)
    }
}

/// [`Access::check_series`] when the auth layer is present.
pub fn check_series<'a>(
    access: &Option<axum::Extension<Access>>,
    series: impl IntoIterator<Item = (&'a str, &'a kairox_core::Tags)>,
    perm: Permission,
) -> Result<(), Response> {
    match access {
        Some(a) => a.check_series(series, perm),
        None => Ok(()),
    }
}

/// The store a handler reads and deletes through: [`Access::store`] when
/// the auth layer is present.
pub fn store_for(access: &Option<axum::Extension<Access>>, inner: &crate::AppState) -> crate::AppState {
    match access {
        Some(a) => a.store(inner),
        None => inner.clone(),
    }
}

/// [`Access::check`] when the auth layer is present.
pub fn check_access<'a>(
    access: &Option<axum::Extension<Access>>,
    metrics: impl IntoIterator<Item = &'a str>,
    perm: Permission,
) -> Result<(), Response> {
    match access {
        Some(a) => a.check(metrics, perm),
        None => Ok(()),
    }
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn source(req: &Request) -> String {
    req.extensions().get::<ConnectInfo<SocketAddr>>().map(|c| c.0.ip().to_string()).unwrap_or_default()
}

impl AuthState {
    /// Sign in with a verified client certificate; audited at most once an
    /// hour per certificate, principal and address (refusals once a minute).
    async fn cert_principal(&self, der: &[u8], path: &str, src: &str) -> Principal {
        let login = match self.security.cert_login(der) {
            Ok(l) => l,
            Err(e) => {
                self.audit_denied("anonymous".into(), "auth.certificate", path, src.into(), e).await;
                return Principal::Anonymous;
            }
        };
        let who = if login.info.common_name.is_empty() { &login.info.subject } else { &login.info.common_name };
        let target: String = who.chars().take(200).collect();
        let Some(p) = login.principal else {
            let why = match &login.mapping {
                None => format!(
                    "certificate '{}' (fingerprint {}) matches no mapping",
                    login.info.subject,
                    &login.info.fingerprint[..16]
                ),
                Some(m) => format!("certificate mapped by {} to a disabled or deleted account", m.text()),
            };
            self.audit_denied("anonymous".into(), "auth.certificate", &target, src.into(), why).await;
            return Principal::Anonymous;
        };
        let key = format!("{}\0{}\0{src}", login.info.fingerprint, p.label());
        let fresh = {
            let mut m = self.cert_logins.lock().unwrap_or_else(|e| e.into_inner());
            if m.len() > 10_000 {
                m.retain(|_, t| t.elapsed() < CERT_LOGIN_EVERY);
            }
            match m.get(&key) {
                Some(t) if t.elapsed() < CERT_LOGIN_EVERY => false,
                _ => {
                    m.insert(key, Instant::now());
                    true
                }
            }
        };
        if fresh {
            let detail =
                login.mapping.map(|m| format!("client certificate, mapped by {}", m.text())).unwrap_or_default();
            self.security
                .audit(AuditEvent {
                    time: now_ms(),
                    actor: p.label(),
                    action: "auth.certificate".into(),
                    target,
                    outcome: Outcome::Ok,
                    detail,
                    source: src.into(),
                    signature: None,
                })
                .await;
        }
        p
    }

    /// Audit a refused request, at most once a minute per caller and path.
    async fn audit_denied(&self, actor: String, action: &str, path: &str, src: String, why: String) {
        let key = format!("{actor}\0{action}\0{path}\0{src}");
        {
            let mut d = self.denied.lock().unwrap_or_else(|e| e.into_inner());
            if d.get(&key).is_some_and(|t| t.elapsed() < DENIED_EVERY) {
                return;
            }
            if d.len() > 10_000 {
                d.retain(|_, t| t.elapsed() < DENIED_EVERY);
            }
            d.insert(key, Instant::now());
        }
        self.security
            .audit(AuditEvent {
                time: now_ms(),
                actor,
                action: action.into(),
                target: path.into(),
                outcome: Outcome::Denied,
                detail: why,
                source: src,
                signature: None,
            })
            .await;
    }
}

fn error_text(r: &Response) -> String {
    r.status().canonical_reason().unwrap_or("").to_string()
}

/// Identify the caller, check it may do what the route needs, store the
/// [`Principal`] and [`Access`] in the request, and audit the outcome.
pub async fn middleware(State(st): State<AuthState>, req: Request, next: Next) -> Response {
    // The web UI marks its calls with `X-Requested-With` (and downloads carry
    // its session cookie, perhaps expired); a 401 to them must
    // not carry `WWW-Authenticate: Basic`, or the browser opens its own
    // sign-in box and then sends those credentials with every request
    // (which also defeats signing out). API clients still get the header.
    let from_ui = req.headers().contains_key("x-requested-with") || cookie(req.headers(), SESSION_COOKIE).is_some();
    let mut res = authenticated(st, req, next).await;
    if from_ui {
        res.headers_mut().remove(header::WWW_AUTHENTICATE);
    }
    res
}

async fn authenticated(st: AuthState, mut req: Request, next: Next) -> Response {
    st.security.reload_if_stale().await;
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    let need = need_for(&method, &path);
    let src = source(&req);
    let authz = req.headers().get(header::AUTHORIZATION).and_then(|v| v.to_str().ok());
    let session = cookie(req.headers(), SESSION_COOKIE);
    let cert = client_certificate(&req);
    let certs = st.security.cert_auth();
    if certs.active()
        && certs.mode == kairox_auth::cert::CertMode::Required
        && cert.is_none()
        && !needs_no_certificate(&path)
        && !is_loopback(&src)
    {
        st.audit_denied("anonymous".into(), "auth.certificate", &path, src, "no client certificate".into()).await;
        return auth_error(AuthError::Unauthenticated(
            "this server requires a client certificate: install yours in the browser or client".into(),
        ));
    }
    let principal = match st.security.authenticate(authz, session).await {
        // A password, key or session names the caller; otherwise a mapped
        // client certificate does.
        Ok(Principal::Anonymous) if certs.active() && cert.is_some() => {
            st.cert_principal(cert.as_deref().unwrap_or_default(), &path, &src).await
        }
        Ok(p) => {
            // The web UI reports how long its user has been idle, so its
            // background refreshes do not keep a session alive.
            if authz.is_none()
                && let Some(s) = session
                && p != Principal::Anonymous
            {
                let idle = req.headers().get(IDLE_HEADER).and_then(|v| v.to_str().ok()).and_then(|v| v.parse().ok());
                st.security.session_activity(s, Duration::from_secs(idle.unwrap_or(0)));
            }
            p
        }
        // Open routes still work with bad credentials (login, health).
        Err(_) if need == Need::Nothing => Principal::Anonymous,
        Err(e) => {
            let why = match &e {
                AuthError::Unauthenticated(m) | AuthError::Forbidden(m) => m.clone(),
            };
            st.audit_denied("anonymous".into(), "auth.failed", &path, src, why).await;
            return auth_error(e);
        }
    };
    if let Err(e) = st.security.authorize(&principal, need) {
        if let AuthError::Forbidden(m) = &e {
            st.audit_denied(principal.label(), "access.denied", &path, src, m.clone()).await;
        }
        return auth_error(e);
    }
    // Electronic signature (ADR 0021): checked before the action runs.
    let mut signature = None;
    if let Some(action) = crate::esign::action_for(&method, &path) {
        match crate::esign::check(&st.security, &principal, action, req).await {
            crate::esign::Outcome::Go(r, s) => {
                req = *r;
                signature = s;
            }
            crate::esign::Outcome::Stop(res, failed) => {
                if let Some(why) = failed {
                    st.security
                        .audit(AuditEvent {
                            time: now_ms(),
                            actor: principal.label(),
                            action: "esign.failed".into(),
                            target: path.clone(),
                            outcome: Outcome::Denied,
                            detail: why,
                            source: src,
                            signature: None,
                        })
                        .await;
                }
                return res;
            }
        }
    }
    let may_write = st.security.authorize(&principal, Need::Write).is_ok();
    req.extensions_mut().insert(MayWrite(may_write));
    req.extensions_mut().insert(Access { security: st.security.clone(), principal: principal.clone() });
    req.extensions_mut().insert(principal.clone());
    let res = next.run(req).await;

    let status = res.status().as_u16();
    if let Some((action, target)) = audit_action(&method, &path) {
        let note = res.extensions().get::<AuditNote>().cloned().unwrap_or_default();
        let outcome = Outcome::from_status(status);
        let detail = if outcome == Outcome::Ok || !note.detail.is_empty() {
            note.detail
        } else {
            format!("{status} {}", error_text(&res))
        };
        st.security
            .audit(AuditEvent {
                time: now_ms(),
                actor: principal.label(),
                action,
                target: note.target.unwrap_or(target),
                outcome,
                detail,
                source: src,
                signature,
            })
            .await;
    } else if status == 403 || (status == 401 && principal == Principal::Anonymous && need != Need::Nothing) {
        // A metric refused by the ACL on a read or a write.
        st.audit_denied(principal.label(), "access.denied", &path, src, format!("{status} {}", error_text(&res))).await;
    }
    res
}

pub fn routes(st: AuthState) -> Router {
    Router::new()
        .route("/api/v1/auth/status", get(status))
        .route("/api/v1/auth/setup", post(setup))
        .route("/api/v1/auth/login", post(login))
        .route("/api/v1/auth/logout", post(logout))
        .route("/api/v1/auth/password", post(change_password))
        .route("/api/v1/apikeys", get(list_keys).post(create_key))
        .route("/api/v1/apikeys/{id}", delete(revoke_key))
        .with_state(st)
}

pub(crate) fn bad_request(m: String) -> Response {
    (StatusCode::BAD_REQUEST, Json(json!({ "errors": [m] }))).into_response()
}

pub(crate) fn parse<T: for<'de> Deserialize<'de>>(body: &Bytes) -> Result<T, Response> {
    serde_json::from_slice(body).map_err(|e| bad_request(format!("Invalid json: {e}")))
}

pub(crate) fn internal(e: impl std::fmt::Display) -> Response {
    tracing::error!(error = %e, "security store");
    (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "errors": [e.to_string()] }))).into_response()
}

async fn status(State(st): State<AuthState>, req: Request) -> Response {
    let principal = req.extensions().get::<Principal>().cloned().unwrap_or(Principal::Anonymous);
    let who = match principal {
        Principal::Anonymous => json!({ "kind": "anonymous" }),
        Principal::Admin => json!({ "kind": "admin" }),
        Principal::User { name, admin } => {
            let groups = st.security.get_user(&name).map(|u| u.groups).unwrap_or_default();
            let full_name = st.security.full_name(&name);
            json!({ "kind": "user", "name": name, "admin": admin, "groups": groups, "full_name": full_name })
        }
        Principal::ApiKey { id, rules } => {
            let (permission, metrics) = kairox_auth::security::summarize_rules(&rules);
            json!({ "kind": "api_key", "id": id, "permission": permission, "metrics": metrics, "rules": rules })
        }
    };
    Json(json!({
        "access_mode": st.security.mode(),
        "setup_required": st.security.ready() && !st.security.admin_set(),
        "ready": st.security.ready(),
        "principal": who,
        "policy": policy(&st.security),
    }))
    .into_response()
}

/// Sign-in and signature rules, for the UI.
fn policy(s: &Security) -> serde_json::Value {
    let (max, idle) = s.session_limits();
    json!({
        "password_min_length": s.min_password_len(),
        "session_max_hours": max.as_secs() / 3600,
        "session_idle_minutes": idle.as_secs() / 60,
        "signatures_required": s.signature_policy().list(),
        "signature_meanings": kairox_auth::esign::MEANINGS,
    })
}

#[derive(Deserialize)]
struct SetupBody {
    token: String,
    password: String,
}

async fn setup(State(st): State<AuthState>, body: Bytes) -> Response {
    let b: SetupBody = match parse(&body) {
        Ok(b) => b,
        Err(r) => return r,
    };
    match st.security.setup(b.token.trim(), &b.password).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => auth_error(e),
    }
}

#[derive(Deserialize)]
struct LoginBody {
    #[serde(default = "admin")]
    username: String,
    password: String,
}

fn admin() -> String {
    kairox_auth::security::ADMIN_USER.to_string()
}

fn session_cookie(st: &AuthState, value: &str, max_age: u64) -> HeaderValue {
    let secure = if st.secure_cookie { "; Secure" } else { "" };
    let c = format!("{SESSION_COOKIE}={value}; Path=/; HttpOnly; SameSite=Strict; Max-Age={max_age}{secure}");
    HeaderValue::from_str(&c).unwrap_or_else(|_| HeaderValue::from_static(""))
}

async fn login(State(st): State<AuthState>, req: Request) -> Response {
    let src = source(&req);
    let body = match axum::body::to_bytes(req.into_body(), 64 << 10).await {
        Ok(b) => b,
        Err(e) => return bad_request(e.to_string()),
    };
    let b: LoginBody = match parse(&body) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let user = b.username.trim().to_string();
    let r = st.security.login(&user, &b.password).await;
    let (outcome, detail) = match &r {
        Ok(_) => (Outcome::Ok, String::new()),
        Err(_) => (Outcome::Denied, "wrong user name or password, or the account is disabled".to_string()),
    };
    // The user name, cut short in case a password was typed into it.
    let target: String = user.chars().take(64).collect();
    let actor = if r.is_ok() && user != kairox_auth::security::ADMIN_USER {
        format!("user:{user}")
    } else if r.is_ok() {
        "admin".into()
    } else {
        "anonymous".into()
    };
    st.security
        .audit(AuditEvent {
            time: now_ms(),
            actor,
            action: "auth.login".into(),
            target,
            outcome,
            detail,
            source: src,
            signature: None,
        })
        .await;
    match r {
        Ok(token) => {
            let mut r = StatusCode::NO_CONTENT.into_response();
            let ttl = kairox_auth::security::SESSION_TTL.as_secs();
            r.headers_mut().insert(header::SET_COOKIE, session_cookie(&st, &token, ttl));
            r
        }
        Err(e) => auth_error(e),
    }
}

async fn logout(State(st): State<AuthState>, headers: HeaderMap) -> Response {
    if let Some(s) = cookie(&headers, SESSION_COOKIE) {
        st.security.logout(s);
    }
    let mut r = StatusCode::NO_CONTENT.into_response();
    r.headers_mut().insert(header::SET_COOKIE, session_cookie(&st, "", 0));
    r
}

#[derive(Deserialize)]
struct PasswordBody {
    current: String,
    new: String,
}

async fn change_password(State(st): State<AuthState>, req: Request) -> Response {
    let principal = req.extensions().get::<Principal>().cloned().unwrap_or(Principal::Anonymous);
    if !matches!(principal, Principal::Admin | Principal::User { .. }) {
        return auth_error(AuthError::Unauthenticated("sign in with your user name and password first".into()));
    }
    let body = match axum::body::to_bytes(req.into_body(), 64 << 10).await {
        Ok(b) => b,
        Err(e) => return bad_request(e.to_string()),
    };
    let b: PasswordBody = match parse(&body) {
        Ok(b) => b,
        Err(r) => return r,
    };
    match st.security.change_password(&principal, &b.current, &b.new).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => auth_error(e),
    }
}

async fn list_keys(State(st): State<AuthState>) -> Response {
    Json(json!({ "keys": st.security.list_keys() })).into_response()
}

#[derive(Deserialize)]
struct CreateKeyBody {
    name: String,
    /// With `metrics`: one permission for every pattern. Not needed with
    /// `rules`.
    #[serde(default)]
    permission: Option<Permission>,
    /// Metric patterns the key is limited to; empty or absent: every metric.
    #[serde(default)]
    metrics: Vec<String>,
    /// Pattern and permission pairs (`metric1` read, `metric2` write),
    /// each optionally limited to tag values; replaces `permission` and
    /// `metrics`.
    #[serde(default)]
    rules: Vec<KeyRule>,
}

async fn create_key(State(st): State<AuthState>, body: Bytes) -> Response {
    let b: CreateKeyBody = match parse(&body) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let name = b.name.trim();
    if name.is_empty() || name.len() > 100 {
        return bad_request("name must be 1 to 100 characters".into());
    }
    let mut rules: Vec<KeyRule> = if b.rules.is_empty() {
        let Some(permission) = b.permission else {
            return bad_request("give rules, or a permission (and optionally metrics)".into());
        };
        let metrics: Vec<String> = b.metrics.iter().map(|m| m.trim().to_string()).filter(|m| !m.is_empty()).collect();
        if metrics.is_empty() {
            vec![KeyRule::new("*", permission)]
        } else {
            metrics.into_iter().map(|pattern| KeyRule::new(pattern, permission)).collect()
        }
    } else {
        b.rules
            .into_iter()
            .map(|r| KeyRule { pattern: r.pattern.trim().to_string(), permission: r.permission, tags: r.tags })
            .collect()
    };
    for r in &mut rules {
        match kairox_auth::acl::check_tags(&r.tags) {
            Ok(t) => r.tags = t,
            Err(e) => return bad_request(e),
        }
    }
    let mut seen = std::collections::HashSet::new();
    rules.retain(|r| seen.insert((r.pattern.clone(), r.permission, r.tags.clone())));
    if rules.len() > 100 {
        return bad_request("a key may have at most 100 rules".into());
    }
    if let Some(e) = rules.iter().find_map(|r| check_pattern(&r.pattern).err()) {
        return bad_request(e);
    }
    match st.security.create_key_with_rules(name, rules).await {
        Ok((key, secret)) => {
            let detail = format!("name '{}', {}", key.name, kairox_auth::security::key_rules_text(&key.rules));
            let id = key.id.clone();
            noted(
                (StatusCode::CREATED, Json(json!({ "key": key, "secret": secret }))).into_response(),
                Some(id),
                detail,
            )
        }
        Err(e) => internal(e),
    }
}

async fn revoke_key(State(st): State<AuthState>, Path(id): Path<String>) -> Response {
    match st.security.revoke_key(&id).await {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => (StatusCode::NOT_FOUND, Json(json!({ "errors": ["no such api key"] }))).into_response(),
        Err(e) => internal(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn no_basic_challenge_for_the_ui() {
        use tower::ServiceExt;
        let security = Arc::new(Security::in_memory(kairox_auth::AccessMode::Authenticated));
        let st = AuthState::new(security, false);
        let app = Router::new()
            .route("/api/v1/datapoints/query", post(|| async { "ok" }))
            .layer(axum::middleware::from_fn_with_state(st.clone(), middleware));
        let call = |ui: bool| {
            let mut b = Request::builder().method("POST").uri("/api/v1/datapoints/query");
            if ui {
                b = b.header("X-Requested-With", "KairoX-UI");
            }
            app.clone().oneshot(b.body(axum::body::Body::empty()).unwrap())
        };
        let api = call(false).await.unwrap();
        assert_eq!(api.status(), StatusCode::UNAUTHORIZED);
        assert!(api.headers().contains_key(header::WWW_AUTHENTICATE), "API clients get the Basic challenge");
        let ui = call(true).await.unwrap();
        assert_eq!(ui.status(), StatusCode::UNAUTHORIZED);
        assert!(!ui.headers().contains_key(header::WWW_AUTHENTICATE), "the UI must not trigger the browser's box");
    }

    #[test]
    fn route_needs() {
        assert_eq!(need_for(&Method::GET, "/api/v1/version"), Need::Nothing);
        assert_eq!(need_for(&Method::GET, "/api/v1/health/check"), Need::Nothing);
        assert_eq!(need_for(&Method::POST, "/api/v1/auth/login"), Need::Nothing);
        assert_eq!(need_for(&Method::POST, "/api/v1/auth/password"), Need::Nothing);
        assert_eq!(need_for(&Method::GET, "/api/v1/apikeys"), Need::Admin);
        assert_eq!(need_for(&Method::DELETE, "/api/v1/apikeys/abc"), Need::Admin);
        assert_eq!(need_for(&Method::GET, "/api/v1/users"), Need::Admin);
        assert_eq!(need_for(&Method::PUT, "/api/v1/users/bob"), Need::Admin);
        assert_eq!(need_for(&Method::POST, "/api/v1/groups"), Need::Admin);
        assert_eq!(need_for(&Method::POST, "/api/v1/acl/check"), Need::Admin);
        assert_eq!(need_for(&Method::POST, "/api/v1/compression/rules"), Need::Admin);
        assert_eq!(need_for(&Method::POST, "/api/v1/compression/preview"), Need::Read);
        assert_eq!(need_for(&Method::GET, "/api/v1/compression/stats"), Need::Read);
        assert_eq!(need_for(&Method::PUT, "/api/v1/assets/x"), Need::Write);
        assert_eq!(need_for(&Method::GET, "/api/v1/assets"), Need::Read);
        assert_eq!(need_for(&Method::GET, "/api/v1/audit"), Need::Admin);
        assert_eq!(need_for(&Method::POST, "/api/v1/datapoints"), Need::Write);
        assert_eq!(need_for(&Method::POST, "/api/v1/datapoints/delete"), Need::Write);
        assert_eq!(need_for(&Method::DELETE, "/api/v1/metric/x"), Need::Write);
        assert_eq!(need_for(&Method::GET, "/api/v1/metadata/s/k/n"), Need::Read);
        assert_eq!(need_for(&Method::POST, "/api/v1/metadata/s/k/n"), Need::Write);
        assert_eq!(need_for(&Method::DELETE, "/api/v1/metadata/_rollups/k/n"), Need::Admin);
        assert_eq!(need_for(&Method::GET, "/api/v1/features/aggregators"), Need::Read);
        assert_eq!(need_for(&Method::GET, "/api/v1/rollups"), Need::Read);
        assert_eq!(need_for(&Method::POST, "/api/v1/rollups"), Need::Admin);
        assert_eq!(need_for(&Method::POST, "/api/v1/rollups/x/run"), Need::Admin);
        assert_eq!(need_for(&Method::POST, "/api/v1/datapoints/query"), Need::Read);
        assert_eq!(need_for(&Method::GET, "/api/v1/metricnames"), Need::Read);
        assert_eq!(need_for(&Method::GET, "/index.html"), Need::Nothing);
        assert_eq!(need_for(&Method::GET, "/api/v1/settings"), Need::Admin);
        assert_eq!(need_for(&Method::POST, "/api/v1/settings/reset"), Need::Admin);
        assert_eq!(need_for(&Method::GET, "/api/v1/stats"), Need::SignedIn);
        assert_eq!(need_for(&Method::GET, "/api/v1/jobs"), Need::SignedIn);
        assert_eq!(need_for(&Method::GET, "/api/v1/alerts"), Need::SignedIn);
        assert_eq!(need_for(&Method::POST, "/api/v1/alerts/x/acknowledge"), Need::SignedIn);
        assert_eq!(need_for(&Method::GET, "/api/v1/alerts/rules"), Need::SignedIn);
        assert_eq!(need_for(&Method::PUT, "/api/v1/alerts/rules"), Need::Admin);
        assert_eq!(need_for(&Method::POST, "/api/v1/alerts/rules/reset"), Need::Admin);
        assert_eq!(need_for(&Method::POST, "/api/v1/jobs/import"), Need::SignedIn);
    }

    #[test]
    fn audit_actions() {
        let a = |m: Method, p: &str| audit_action(&m, p).map(|(a, t)| format!("{a} {t}").trim().to_string());
        assert_eq!(a(Method::GET, "/api/v1/users"), None);
        assert_eq!(a(Method::POST, "/api/v1/datapoints"), None);
        assert_eq!(a(Method::POST, "/api/v1/datapoints/query"), None);
        assert_eq!(a(Method::POST, "/api/v1/auth/login"), None);
        assert_eq!(a(Method::POST, "/api/v1/auth/password").as_deref(), Some("auth.password"));
        assert_eq!(a(Method::POST, "/api/v1/users").as_deref(), Some("user.create"));
        assert_eq!(a(Method::PUT, "/api/v1/users/bob").as_deref(), Some("user.update bob"));
        assert_eq!(a(Method::DELETE, "/api/v1/groups/ops").as_deref(), Some("group.delete ops"));
        assert_eq!(a(Method::DELETE, "/api/v1/apikeys/ab12").as_deref(), Some("apikey.revoke ab12"));
        assert_eq!(a(Method::POST, "/api/v1/acl/check"), None);
        assert_eq!(a(Method::DELETE, "/api/v1/metric/cpu").as_deref(), Some("metric.delete cpu"));
        assert_eq!(a(Method::POST, "/api/v1/jobs/j1/cancel").as_deref(), Some("job.cancel j1"));
        assert_eq!(a(Method::POST, "/api/v1/rollups/r1/run").as_deref(), Some("rollup.run r1"));
        assert_eq!(a(Method::PUT, "/api/v1/settings").as_deref(), Some("put /api/v1/settings"));
        assert_eq!(a(Method::POST, "/api/v1/assets").as_deref(), Some("asset.create"));
        assert_eq!(a(Method::PUT, "/api/v1/assets/ab").as_deref(), Some("asset.update ab"));
        assert_eq!(a(Method::DELETE, "/api/v1/compression/rules/m").as_deref(), Some("compression.delete m"));
        assert_eq!(a(Method::POST, "/api/v1/compression/preview"), None);
        assert_eq!(a(Method::POST, "/api/v1/alerts/a1/acknowledge").as_deref(), Some("alert.acknowledge a1"));
        assert_eq!(a(Method::PUT, "/api/v1/alerts/rules").as_deref(), Some("alert_rules.update"));
    }

    #[test]
    fn cookies() {
        let mut h = HeaderMap::new();
        h.insert(header::COOKIE, HeaderValue::from_static("a=1; kairox_session=xyz; b=2"));
        assert_eq!(cookie(&h, SESSION_COOKIE), Some("xyz"));
        assert_eq!(cookie(&h, "c"), None);
    }
}
