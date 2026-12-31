//! `POST /mcp`: a Model Context Protocol server, so AI assistants can find
//! and read the data ([ADR 0023](../../../docs/adr/0023-embedded-mcp-server.md)).
//!
//! The tools ([`tools`]) only call the REST API: each call becomes one or
//! more requests to this server's own routes, through the same
//! authentication middleware and with the caller's credentials. Access
//! rules, limits, query slots and the audit log therefore apply exactly as
//! for any REST client. Every tool reads; none can change anything.
//!
//! Streamable HTTP without sessions or streams: one JSON answer per POST.
//! Clients of revision 2026-07-28 (no handshake, version in `_meta`) and of
//! the earlier ones that start with `initialize` are both served.

mod args;
mod events;
mod render;
mod tools;

use crate::{Ctx, VERSION, errors};
use axum::Router;
use axum::body::{Body, Bytes, to_bytes};
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{HeaderMap, HeaderName, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use base64::Engine;
use kairox_auth::Security;
use serde_json::{Value as J, json};
use std::net::SocketAddr;
use std::sync::Arc;
use tower::ServiceExt;

pub const PATH: &str = "/mcp";

/// The revision without a handshake.
const MODERN: &str = "2026-07-28";
/// Revisions that start with `initialize`, newest first.
const LEGACY: [&str; 3] = ["2025-11-25", "2025-06-18", "2025-03-26"];

const META_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
const META_CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
const META_SERVER: &str = "io.modelcontextprotocol/serverInfo";

const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;
const HEADER_MISMATCH: i64 = -32020;
const UNSUPPORTED_VERSION: i64 = -32022;

/// Largest request; tool arguments are small.
const REQUEST_LIMIT: usize = 1 << 20;
/// How long clients may keep the tool list (it only changes with a new release).
const TTL_MS: u64 = 3_600_000;

const INSTRUCTIONS: &str = "KairoX stores time series: numbers or text with a time, under a metric name and tags \
(for example metric `tank.level` with tag `tank=A`). Work in this order: list_metrics to find the metric, \
describe_metric to see its tags, units and plant equipment, then query_metric or latest_values. Never guess metric or tag names. \
Let the server do the arithmetic: ask query_metric for an average, minimum, maximum, sum or count over the slots you need \
instead of reading raw points. A metric may hold numbers, true/false, text and arrays; calculations use only the numbers. \
What happened in the plant (operator actions, messages, alarms) is in search_events, list_open_alarms and alarm_history, \
where the server has the KairoX Events add-on. State the time range, time zone and unit with every number you report, and say so when \
an answer is marked truncated or partial. All tools only read.";

#[derive(Clone)]
struct McpState {
    api: Ctx,
    security: Arc<Security>,
    /// The REST data routes behind the authentication middleware.
    rest: Router,
}

/// The `/mcp` route. `rest` is what the tools call.
pub(crate) fn routes(api: Ctx, security: Arc<Security>, rest: Router) -> Router {
    Router::new().route(PATH, post(handle)).with_state(McpState { api, security, rest })
}

/// A JSON-RPC error and the HTTP status it goes with.
struct RpcError {
    status: StatusCode,
    code: i64,
    message: String,
    data: Option<J>,
}

impl RpcError {
    fn new(status: StatusCode, code: i64, message: impl Into<String>) -> Self {
        RpcError { status, code, message: message.into(), data: None }
    }

    fn bad(code: i64, message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, code, message)
    }

    fn response(self, id: J) -> Response {
        let mut error = json!({"code": self.code, "message": self.message});
        if let Some(d) = self.data {
            error["data"] = d;
        }
        (self.status, axum::Json(json!({"jsonrpc": "2.0", "id": id, "error": error}))).into_response()
    }
}

/// A web page may only call this server from an address that cannot be
/// faked. The `Host` comparison other routes use is not enough here: with
/// DNS rebinding a hostile page has its own name in both headers, and
/// without a password nothing else would stop it. Other MCP clients send no
/// `Origin`.
fn origin_allowed(headers: &HeaderMap, trusted: &[String]) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else { return true };
    let Some(host) = origin
        .to_str()
        .ok()
        .and_then(|o| o.parse::<axum::http::Uri>().ok())
        .and_then(|u| u.host().map(|h| h.trim_matches(['[', ']']).to_string()))
    else {
        return false;
    };
    let fixed = host.eq_ignore_ascii_case("localhost") || host.parse::<std::net::IpAddr>().is_ok();
    if fixed {
        return crate::auth::same_origin(headers, trusted).is_ok();
    }
    // A name: only one the administrator listed.
    let mut unnamed = headers.clone();
    unnamed.remove(header::HOST);
    unnamed.remove("x-forwarded-host");
    crate::auth::same_origin(&unnamed, trusted).is_ok()
}

async fn handle(State(st): State<McpState>, req: Request) -> Response {
    if !st.api.mcp_enabled() {
        return errors(StatusCode::NOT_FOUND, vec!["the MCP server is turned off (Settings, Web and API)".into()]);
    }
    let (parts, body) = req.into_parts();
    if !origin_allowed(&parts.headers, &st.security.trusted_origins()) {
        return errors(
            StatusCode::FORBIDDEN,
            vec!["refused: sent by a web page at an address that is not listed under Settings, Security, Trusted web addresses".into()],
        );
    }
    let Ok(body) = to_bytes(body, REQUEST_LIMIT).await else {
        return errors(StatusCode::PAYLOAD_TOO_LARGE, vec![format!("a request may be at most {REQUEST_LIMIT} bytes")]);
    };
    let msg: J = match serde_json::from_slice(&body) {
        Ok(m) => m,
        Err(e) => return RpcError::bad(PARSE_ERROR, format!("Parse error: {e}")).response(J::Null),
    };
    let Some(method) = msg["method"].as_str() else {
        return RpcError::bad(INVALID_REQUEST, "expected one JSON-RPC request with a method").response(J::Null);
    };
    let id = match msg.get("id") {
        // A notification (`notifications/initialized`): nothing to do.
        None => return StatusCode::ACCEPTED.into_response(),
        Some(id) if id.is_string() || id.is_number() => id.clone(),
        Some(_) => return RpcError::bad(INVALID_REQUEST, "id must be a string or a number").response(J::Null),
    };
    let rest = Rest::new(&st.rest, &parts);
    let result = match era(&parts.headers, method, &msg["params"]) {
        Ok(modern) => call(&rest, method, &msg["params"], modern).await.map(|r| finish(r, method, modern)),
        Err(e) => Err(e),
    };
    match result {
        Ok(r) => axum::Json(json!({"jsonrpc": "2.0", "id": id, "result": r})).into_response(),
        Err(e) => e.response(id),
    }
}

/// Whether the request is of the revision without a handshake; checks what
/// that revision requires of a request.
fn era(headers: &HeaderMap, method: &str, params: &J) -> Result<bool, RpcError> {
    let text = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    let in_header = text("mcp-protocol-version");
    let meta = &params["_meta"];
    let in_body = meta[META_VERSION].as_str();
    if let Some(v) = in_body.or(in_header)
        && v != MODERN
        && !LEGACY.contains(&v)
    {
        let mut e = RpcError::bad(UNSUPPORTED_VERSION, "Unsupported protocol version");
        e.data = Some(json!({"supported": versions(), "requested": v}));
        return Err(e);
    }
    if in_body != Some(MODERN) && in_header != Some(MODERN) {
        return Ok(false);
    }
    if in_body.is_none() || !meta[META_CAPABILITIES].is_object() {
        return Err(RpcError::bad(
            INVALID_PARAMS,
            format!("params._meta needs {META_VERSION} and {META_CAPABILITIES}"),
        ));
    }
    let same = |name: &str, body: Option<&str>| {
        let sent = text(name).and_then(decoded);
        if sent.is_some() && sent.as_deref() == body {
            Ok(())
        } else {
            Err(RpcError::bad(HEADER_MISMATCH, format!("Header mismatch: {name} is missing or differs from the body")))
        }
    };
    same("mcp-protocol-version", in_body)?;
    same("mcp-method", Some(method))?;
    if method == "tools/call" {
        same("mcp-name", params["name"].as_str())?;
    }
    Ok(true)
}

/// A header value, decoded when it is written as `=?base64?...?=`.
fn decoded(v: &str) -> Option<String> {
    match v.strip_prefix("=?base64?").and_then(|v| v.strip_suffix("?=")) {
        Some(b) => String::from_utf8(base64::engine::general_purpose::STANDARD.decode(b).ok()?).ok(),
        None => Some(v.to_string()),
    }
}

fn versions() -> Vec<&'static str> {
    std::iter::once(MODERN).chain(LEGACY).collect()
}

fn server_info() -> J {
    json!({"name": "kairox", "title": "KairoX Historian", "version": VERSION.trim_start_matches("KairoX ")})
}

async fn call(rest: &Rest, method: &str, params: &J, modern: bool) -> Result<J, RpcError> {
    match (method, modern) {
        ("server/discover", true) => Ok(json!({
            "supportedVersions": versions(),
            "capabilities": {"tools": {}},
            "instructions": INSTRUCTIONS,
        })),
        ("initialize", false) => {
            let asked = params["protocolVersion"].as_str().unwrap_or_default();
            let version = LEGACY.iter().find(|v| **v == asked).unwrap_or(&LEGACY[0]);
            Ok(json!({
                "protocolVersion": version,
                "capabilities": {"tools": {}},
                "serverInfo": server_info(),
                "instructions": INSTRUCTIONS,
            }))
        }
        ("ping", false) => Ok(json!({})),
        ("tools/list", _) => Ok(json!({"tools": tools::list()})),
        ("tools/call", _) => {
            let name = params["name"].as_str().unwrap_or_default();
            let args = params.get("arguments").filter(|a| !a.is_null()).cloned().unwrap_or_else(|| json!({}));
            let (text, failed) = match tools::run(rest, name, args).await {
                None => return Err(RpcError::bad(INVALID_PARAMS, format!("Unknown tool: {name}"))),
                Some(Ok(v)) => (v.to_string(), false),
                Some(Err(e)) => (e, true),
            };
            Ok(json!({"content": [{"type": "text", "text": text}], "isError": failed}))
        }
        // Earlier revisions carry this error in an ordinary answer.
        _ => Err(RpcError::new(
            if modern { StatusCode::NOT_FOUND } else { StatusCode::OK },
            METHOD_NOT_FOUND,
            format!("Method not found: {method}"),
        )),
    }
}

/// Add the fields every result of the newer revision has.
fn finish(mut r: J, method: &str, modern: bool) -> J {
    if modern {
        r["resultType"] = json!("complete");
        r["_meta"] = json!({META_SERVER: server_info()});
        if method != "tools/call" {
            r["ttlMs"] = json!(TTL_MS);
            r["cacheScope"] = json!("public");
        }
    }
    r
}

/// This server's REST API, called as the MCP client's user.
struct Rest {
    app: Router,
    /// The caller's credentials, and what says that a proxy sent the
    /// request: its clients do not count as local.
    headers: HeaderMap,
    source: Option<ConnectInfo<SocketAddr>>,
    certificate: Option<Arc<axum_server::tls::TlsInfo>>,
}

/// A REST answer: its JSON, and whether part of the data was missing.
struct Answer {
    body: J,
    partial: bool,
}

impl Rest {
    fn new(app: &Router, parts: &axum::http::request::Parts) -> Self {
        Rest {
            app: app.clone(),
            headers: std::iter::once("authorization")
                .chain(crate::auth::PROXY_HEADERS)
                .filter_map(|h| Some((HeaderName::from_static(h), parts.headers.get(h)?.clone())))
                .collect(),
            source: parts.extensions.get().cloned(),
            certificate: parts.extensions.get().cloned(),
        }
    }

    async fn get(&self, path: &str) -> Result<Answer, String> {
        self.send(Method::GET, path, Bytes::new()).await
    }

    async fn post(&self, path: &str, body: &J) -> Result<Answer, String> {
        self.send(Method::POST, path, body.to_string().into()).await
    }

    /// The error is text for the model: what the REST API said.
    async fn send(&self, method: Method, path: &str, body: Bytes) -> Result<Answer, String> {
        let mut req = Request::builder()
            .method(method)
            .uri(path)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body))
            .map_err(|e| e.to_string())?;
        req.headers_mut().extend(self.headers.clone());
        if let Some(s) = &self.source {
            req.extensions_mut().insert(*s);
        }
        if let Some(c) = &self.certificate {
            req.extensions_mut().insert(c.clone());
        }
        let Ok(res) = self.app.clone().oneshot(req).await;
        let status = res.status();
        let partial = res.headers().contains_key(crate::PARTIAL_HEADER);
        let bytes = to_bytes(res.into_body(), usize::MAX).await.map_err(|e| e.to_string())?;
        let body: J = serde_json::from_slice(&bytes).unwrap_or(J::Null);
        if status.is_success() {
            return Ok(Answer { body, partial });
        }
        let why: Vec<&str> = body["errors"].as_array().into_iter().flatten().filter_map(J::as_str).collect();
        Err(format!("KairoX answered {status}: {}", why.join("; ")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_pages_need_an_address_that_cannot_be_faked() {
        let h = |origin: &str, host: &str| {
            let mut h = HeaderMap::new();
            h.insert(header::ORIGIN, origin.parse().unwrap());
            h.insert(header::HOST, host.parse().unwrap());
            h
        };
        let trusted = vec!["https://ai.example.com".to_string()];
        assert!(origin_allowed(&HeaderMap::new(), &[]), "not a web page");
        assert!(origin_allowed(&h("http://localhost:8080", "localhost:8080"), &[]));
        assert!(origin_allowed(&h("http://10.0.0.5:8080", "10.0.0.5:8080"), &[]));
        assert!(!origin_allowed(&h("http://10.0.0.6:8080", "10.0.0.5:8080"), &[]));
        assert!(!origin_allowed(&h("http://evil.example:8080", "evil.example:8080"), &trusted), "DNS rebinding");
        assert!(origin_allowed(&h("https://ai.example.com", "kairox:8080"), &trusted));
        assert!(!origin_allowed(&h("null", "localhost:8080"), &trusted));
    }

    #[test]
    fn encoded_header_values() {
        assert_eq!(decoded("query_metric").as_deref(), Some("query_metric"));
        assert_eq!(decoded("=?base64?SGVsbG8=?=").as_deref(), Some("Hello"));
        assert_eq!(decoded("=?base64?*?="), None);
    }
}
