//! A connector finds the server, asks for access, an administrator accepts,
//! and the key it collects writes its own metrics only.

use axum::{Router, body::Body, http::Request};
use kairox_api::{Api, ApiOptions, Limits, router_with};
use kairox_auth::{AccessMode, Security};
use kairox_integration_tests::send_full;
use kairox_storage::memory::MemoryStore;
use serde_json::{Value, json};
use std::sync::Arc;

struct T {
    app: Router,
    /// `Authorization` of the administrator.
    admin: String,
}

async fn start(mode: AccessMode) -> T {
    use base64::Engine;
    let security = Arc::new(Security::in_memory(mode));
    let token = security.setup_token().unwrap_or_default();
    let made = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let password = format!("Test-{made}-{token}");
    assert!(security.setup(&token, &password).await.is_ok());
    let api = Api::new(Arc::new(MemoryStore::new()), Limits::default());
    let opts = ApiOptions { security, secure_cookie: false, ui_dir: None, admin: true, jobs: None };
    let admin = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("admin:{password}")));
    T { app: router_with(api, opts), admin }
}

async fn call(t: &T, method: &str, path: &str, auth: &str, body: Value) -> (u16, Value) {
    let mut r = Request::builder().method(method).uri(path).header("content-type", "application/json");
    if !auth.is_empty() {
        r = r.header("authorization", auth);
    }
    let body = if body.is_null() { Body::empty() } else { Body::from(body.to_string()) };
    let (s, _, v) = send_full(&t.app, r.body(body).unwrap()).await;
    (s, v)
}

fn asking(prefix: &str) -> Value {
    json!({"name": "kolkata-1", "kind": "OPC UA", "version": "0.1.0", "prefix": prefix})
}

const REQUESTS: &str = "/api/v1/connectors/requests";

#[tokio::test]
async fn ask_accept_collect_write() {
    let t = start(AccessMode::Authenticated).await;
    let (s, r) = call(&t, "POST", REQUESTS, "", asking("acme.kolkata")).await;
    assert_eq!(s, 201, "{r}");
    let (id, token) = (r["id"].as_str().unwrap(), json!({"token": r["token"]}));
    let key_path = format!("{REQUESTS}/{id}/key");

    let (s, w) = call(&t, "POST", &key_path, "", token.clone()).await;
    assert_eq!((s, w), (200, json!({"state": "waiting"})));
    assert_eq!(call(&t, "POST", &key_path, "", json!({"token": "x"})).await.0, 404);

    // Only an administrator sees and answers requests, and never the token.
    assert_eq!(call(&t, "GET", REQUESTS, "", Value::Null).await.0, 401);
    let accept = format!("{REQUESTS}/{id}/accept");
    assert_eq!(call(&t, "POST", &accept, "", Value::Null).await.0, 401);
    let (_, l) = call(&t, "GET", REQUESTS, &t.admin, Value::Null).await;
    assert_eq!((&l["requests"][0]["code"], &l["requests"][0]["metrics"]), (&r["code"], &json!("acme.kolkata.*")));
    assert!(!l.to_string().contains(r["token"].as_str().unwrap()));
    assert_eq!(call(&t, "POST", &accept, &t.admin, Value::Null).await.0, 204);

    let (s, k) = call(&t, "POST", &key_path, "", token).await;
    assert_eq!((s, &k["state"]), (200, &json!("accepted")));
    let key = format!("Bearer {}", k["key"].as_str().unwrap());
    let write = |m: &str| json!([{"name": m, "tags": {"a": "b"}, "datapoints": [[1, 2]]}]);
    assert_eq!(call(&t, "POST", "/api/v1/datapoints", &key, write("acme.kolkata.dcs1.T")).await.0, 204);
    assert_eq!(call(&t, "POST", "/api/v1/datapoints", &key, write("acme.delhi.T")).await.0, 403);
    assert_eq!(call(&t, "GET", REQUESTS, &key, Value::Null).await.0, 403);

    // Who asked, who accepted and the key are in the audit log.
    let (_, a) = call(&t, "GET", "/api/v1/audit", &t.admin, Value::Null).await;
    let of = |action: &str| {
        let e = a["events"].as_array().unwrap().iter().find(|e| e["action"] == action);
        e.unwrap_or_else(|| panic!("no {action} in {a}"))["actor"].clone()
    };
    assert_eq!(of("connector.request"), "anonymous");
    assert_eq!(of("connector.accept"), "admin");
    assert_eq!(of("apikey.create"), "admin");
}

#[tokio::test]
async fn events_are_asked_for_and_shown() {
    let t = start(AccessMode::Authenticated).await;
    let mut body = asking("acme.kolkata");
    body["events"] = true.into();
    let (s, r) = call(&t, "POST", REQUESTS, "", body).await;
    assert_eq!(s, 201, "{r}");
    let (_, l) = call(&t, "GET", REQUESTS, &t.admin, Value::Null).await;
    assert_eq!(l["requests"][0]["events"], true, "the administrator sees it");
    let path = format!("{REQUESTS}/{}", r["id"].as_str().unwrap());
    assert_eq!(call(&t, "POST", &format!("{path}/accept"), &t.admin, Value::Null).await.0, 204);
    let (_, k) = call(&t, "POST", &format!("{path}/key"), "", json!({"token": r["token"]})).await;
    let key = format!("Bearer {}", k["key"].as_str().unwrap());
    let alarm = |stream: &str| json!([{"stream": stream, "alarm": "a"}]);
    // Allowed, and only the add-on is missing here.
    assert_eq!(call(&t, "POST", "/api/v1/alarms", &key, alarm("acme.kolkata.dcs1")).await.0, 503);
    let (_, l) = call(&t, "GET", "/api/v1/apikeys", &t.admin, Value::Null).await;
    let rules = l.to_string();
    assert!(rules.contains("\"event:acme.kolkata.*\""), "{rules}");
    assert!(!rules.contains("read_write"), "{rules}");
}

#[tokio::test]
async fn refusals() {
    let t = start(AccessMode::Authenticated).await;
    assert_eq!(call(&t, "POST", REQUESTS, "", asking("acme.*")).await.0, 400);
    let (_, r) = call(&t, "POST", REQUESTS, "", asking("acme")).await;
    let path = format!("{REQUESTS}/{}", r["id"].as_str().unwrap());
    assert_eq!(call(&t, "DELETE", &path, "", Value::Null).await.0, 401);
    assert_eq!(call(&t, "DELETE", &path, &t.admin, Value::Null).await.0, 204);
    let (_, d) = call(&t, "POST", &format!("{path}/key"), "", json!({"token": r["token"]})).await;
    assert_eq!(d, json!({"state": "declined"}));
    // A web page of another site cannot ask in the name of its visitor.
    let from_page = Request::post(REQUESTS)
        .header("content-type", "application/json")
        .header("host", "kairox:8080")
        .header("origin", "https://elsewhere.example")
        .body(Body::from(asking("acme").to_string()))
        .unwrap();
    assert_eq!(send_full(&t.app, from_page).await.0, 403);
}

#[tokio::test]
async fn open_server_needs_no_request() {
    let t = start(AccessMode::Passwordless).await;
    assert_eq!(call(&t, "POST", REQUESTS, "", asking("acme")).await.0, 409);
}
