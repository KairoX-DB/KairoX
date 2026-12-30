//! Connectors that find this server and ask it for access with one request.
//!
//! | Endpoint | Who | What |
//! |---|---|---|
//! | `GET    /api/v1/connectors/about`                | anyone | this server's name and whether a connector needs a key |
//! | `POST   /api/v1/connectors/requests`             | anyone | ask to write metrics under a prefix |
//! | `POST   /api/v1/connectors/requests/{id}/key`    | the asker, with its token | how the request stands; the key once accepted |
//! | `GET    /api/v1/connectors/requests`             | admin  | requests waiting for an answer |
//! | `POST   /api/v1/connectors/requests/{id}/accept` | admin  | let the connector have its key |
//! | `DELETE /api/v1/connectors/requests/{id}`        | admin  | decline |
//!
//! Every server also answers a multicast search on [`crate::join::GROUP`]
//! with what `about` says. The setting `connectors.requests` turns all of it
//! off. Rules and storage of the requests: [`kairox_auth::connreq`].

use crate::auth::{Access, noted};
use crate::join::{bad, host_name, port_of};
use crate::{Api, auth};
use axum::extract::{ConnectInfo, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Extension, Json, Router};
use kairox_auth::connreq::{Asking, Collected, ConnectorRequest, RequestState};
use kairox_auth::{AccessMode, AuditEvent, Outcome};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::net::SocketAddr;
use std::sync::{Arc, OnceLock};
use utoipa::ToSchema;

type Ctx = State<Arc<Api>>;
type Caller = Option<Extension<Access>>;

/// What a search for servers starts with; see [`crate::join`] for the padding.
pub(crate) const SEARCH: &str = "KAIROX-SERVERS 1 ";

/// What this server tells a connector that looks for one.
#[derive(Debug, Serialize, ToSchema)]
pub struct ServerAbout {
    /// Always `kairox`.
    pub product: &'static str,
    /// Tells servers apart: one with two network addresses answers twice.
    /// New at every start.
    pub id: String,
    pub name: String,
    /// The cluster it belongs to.
    pub cluster: Option<String>,
    /// Port of its web API, on the address that answers.
    pub http_port: u16,
    pub https: bool,
    pub version: String,
    /// Writing needs an API key. Without it, a connector can start at once.
    pub needs_key: bool,
    /// The web UI is at the same address (not on a port of its own).
    pub web_ui: bool,
}

/// A connector asking for access.
#[derive(Debug, Deserialize, ToSchema)]
pub struct AccessRequestBody {
    /// The connector's name.
    #[schema(example = "kolkata-1")]
    pub name: String,
    /// What it reads.
    #[schema(example = "OPC UA")]
    pub kind: String,
    #[schema(example = "0.1.0")]
    pub version: String,
    /// It will write metrics that start with this and a dot.
    #[schema(example = "acme.kolkata")]
    pub prefix: String,
    /// It will also write events and alarms, to streams that start with the
    /// prefix and a dot.
    #[serde(default)]
    pub events: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AccessRequested {
    pub id: String,
    /// Collects the key; keep it secret.
    pub token: String,
    /// Show it to the person: the administrator sees the same code.
    #[schema(example = "K7M-2QX")]
    pub code: String,
    /// When the request ends without an answer, ms since the epoch.
    pub expires: i64,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct CollectBody {
    /// The token from the request.
    pub token: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Collection {
    /// `waiting`, `accepted` or `declined`.
    pub state: &'static str,
    /// The API key, once accepted. Asking again makes another and revokes this one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// When the key stops working (ms since the epoch), if it does.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key_expires: Option<i64>,
}

/// A request as an administrator sees it.
#[derive(Debug, Serialize, ToSchema)]
pub struct WaitingConnector {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub version: String,
    /// What the key will allow writing.
    #[schema(example = "acme.kolkata.*")]
    pub metrics: String,
    /// The key will also allow writing events and alarms under that name.
    pub events: bool,
    /// The connector shows the same code.
    pub code: String,
    /// Network address it asked from.
    pub source: String,
    pub created: i64,
    pub expires: i64,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct WaitingConnectors {
    pub requests: Vec<WaitingConnector>,
}

impl From<ConnectorRequest> for WaitingConnector {
    fn from(r: ConnectorRequest) -> Self {
        WaitingConnector {
            id: r.id,
            name: r.from.name,
            kind: r.from.kind,
            version: r.from.version,
            metrics: format!("{}.*", r.from.prefix),
            events: r.from.events,
            code: r.code,
            source: r.source,
            created: r.created,
            expires: r.expires,
        }
    }
}

static ID: OnceLock<String> = OnceLock::new();

fn enabled(api: &Api) -> bool {
    api.setting("connectors.requests") != Value::Bool(false)
}

fn off() -> Response {
    bad(
        StatusCode::NOT_FOUND,
        "This server does not take requests from connectors (Settings, Connectors). Use an API key.",
    )
}

/// This server's answer to a search; none when requests are turned off.
pub(crate) fn about_here(api: &Api) -> Option<ServerAbout> {
    enabled(api).then(|| ServerAbout {
        product: "kairox",
        id: ID.get_or_init(kairox_auth::security::random_id).clone(),
        name: host_name(api),
        cluster: api.cluster().map(|c| c.config().cluster_id.clone()),
        http_port: port_of(&api.setting_str("http.listen"), 8080),
        https: crate::join::serves_https(api),
        version: env!("CARGO_PKG_VERSION").into(),
        needs_key: api.setting_str("security.access_mode") != "passwordless",
        web_ui: api.setting_str("http.admin_listen").is_empty(),
    })
}

#[utoipa::path(get, path = "/api/v1/connectors/about", tag = "connectors",
    responses((status = 200, description = "What a connector needs to know to connect", body = ServerAbout),
        (status = 404, description = "Requests from connectors are turned off")))]
pub async fn about(State(api): Ctx) -> Response {
    about_here(&api).map_or_else(off, |a| Json(a).into_response())
}

/// Ask for an API key that may write metrics, and events and alarms if asked
/// for, under a prefix. An administrator
/// accepts it under Security, API keys within 15 minutes.
#[utoipa::path(post, path = "/api/v1/connectors/requests", tag = "connectors", request_body = AccessRequestBody,
    responses((status = 201, description = "Waiting for an administrator", body = AccessRequested),
        (status = 400, description = "A name or prefix that is not plain text"),
        (status = 404, description = "Requests from connectors are turned off"),
        (status = 409, description = "This server needs no key"),
        (status = 429, description = "Too many requests are waiting")))]
pub async fn ask(
    State(api): Ctx,
    from: Option<Extension<ConnectInfo<SocketAddr>>>,
    caller: Caller,
    Json(b): Json<AccessRequestBody>,
) -> Response {
    let (true, Some(Extension(a))) = (enabled(&api), caller) else { return off() };
    if a.security.mode() == AccessMode::Passwordless {
        return bad(StatusCode::CONFLICT, "This server works without API keys: connect without one.");
    }
    let asking = Asking { name: b.name, kind: b.kind, version: b.version, prefix: b.prefix, events: b.events };
    let asking = match asking.checked() {
        Ok(a) => a,
        Err(e) => return bad(StatusCode::BAD_REQUEST, e),
    };
    let source = from.map(|f| f.0.0.ip().to_canonical().to_string()).unwrap_or_default();
    match a.security.ask_access(asking, &source).await {
        Ok(Ok((r, token))) => {
            let detail =
                format!("{} connector, write {}, code {}", r.from.kind, r.from.patterns().join(" and "), r.code);
            let body = AccessRequested { id: r.id, token, code: r.code, expires: r.expires };
            noted((StatusCode::CREATED, Json(body)).into_response(), Some(r.from.name), detail)
        }
        Ok(Err(m)) => bad(StatusCode::TOO_MANY_REQUESTS, m),
        Err(e) => auth::internal(e),
    }
}

/// How a request stands. Once accepted, the answer has the API key.
#[utoipa::path(post, path = "/api/v1/connectors/requests/{id}/key", tag = "connectors", request_body = CollectBody,
    params(("id" = String, Path, description = "Request id")),
    responses((status = 200, description = "How it stands", body = Collection),
        (status = 404, description = "No such request, another token, or it expired")))]
pub async fn collect(
    State(api): Ctx,
    from: Option<Extension<ConnectInfo<SocketAddr>>>,
    caller: Caller,
    Path(id): Path<String>,
    Json(b): Json<CollectBody>,
) -> Response {
    let (true, Some(Extension(a))) = (enabled(&api), caller) else { return off() };
    let answer = |state| Json(Collection { state, key: None, key_expires: None }).into_response();
    match a.security.collect_access(&id, &b.token).await {
        Ok(Collected::Waiting) => answer("waiting"),
        Ok(Collected::Declined) => answer("declined"),
        Ok(Collected::Unknown) => bad(StatusCode::NOT_FOUND, "This request has expired. Ask again."),
        Ok(Collected::Key(key, secret, by)) => {
            let rules = kairox_auth::security::key_rules_text(&key.rules);
            a.security
                .audit(AuditEvent {
                    id: String::new(),
                    time: key.created,
                    actor: by,
                    action: "apikey.create".into(),
                    target: key.id,
                    outcome: Outcome::Ok,
                    detail: format!("name '{}', {rules}, collected by the connector it was accepted for", key.name),
                    source: from.map(|f| f.0.0.ip().to_canonical().to_string()).unwrap_or_default(),
                    signature: None,
                })
                .await;
            Json(Collection { state: "accepted", key: Some(secret), key_expires: key.expires }).into_response()
        }
        Err(e) => auth::internal(e),
    }
}

/// What administrators do: only on the listener that serves the web UI.
pub(crate) fn admin_routes() -> Router {
    Router::new()
        .route("/api/v1/connectors/requests", get(list))
        .route("/api/v1/connectors/requests/{id}", delete(decline))
        .route("/api/v1/connectors/requests/{id}/accept", post(accept))
}

/// Connectors waiting for an administrator.
#[utoipa::path(get, path = "/api/v1/connectors/requests", tag = "connectors",
    responses((status = 200, body = WaitingConnectors)), security(("basic" = [])))]
pub async fn list(caller: Caller) -> Response {
    let Some(Extension(a)) = caller else { return off() };
    match a.security.access_requests().await {
        Ok(r) => Json(WaitingConnectors { requests: r.into_iter().map(Into::into).collect() }).into_response(),
        Err(e) => auth::internal(e),
    }
}

/// Accept a connector: it collects an API key limited to its prefix.
#[utoipa::path(post, path = "/api/v1/connectors/requests/{id}/accept", tag = "connectors",
    params(("id" = String, Path, description = "Request id")),
    responses((status = 204, description = "Accepted"), (status = 404, description = "No such request, or it expired")),
    security(("basic" = [])))]
pub async fn accept(caller: Caller, Path(id): Path<String>) -> Response {
    answer(caller, &id, true).await
}

/// Decline a connector.
#[utoipa::path(delete, path = "/api/v1/connectors/requests/{id}", tag = "connectors",
    params(("id" = String, Path, description = "Request id")),
    responses((status = 204, description = "Declined"), (status = 404, description = "No such request, or it expired")),
    security(("basic" = [])))]
pub async fn decline(caller: Caller, Path(id): Path<String>) -> Response {
    answer(caller, &id, false).await
}

async fn answer(caller: Caller, id: &str, yes: bool) -> Response {
    let Some(Extension(a)) = caller else { return off() };
    match a.security.answer_access(id, yes, &a.principal.label()).await {
        Ok(Some(r)) => {
            debug_assert_ne!(r.state, RequestState::Waiting);
            let detail =
                format!("{} connector from {}, write {}", r.from.kind, r.source, r.from.patterns().join(" and "));
            noted(StatusCode::NO_CONTENT.into_response(), Some(r.from.name), detail)
        }
        Ok(None) => bad(StatusCode::NOT_FOUND, "This request has expired or was answered already."),
        Err(e) => auth::internal(e),
    }
}
