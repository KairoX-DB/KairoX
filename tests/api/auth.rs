//! Security: setup, login, API keys and access modes over the REST API.

use axum::{Router, body::Body, http::Request};
use kairox_api::{Api, ApiOptions, Limits, router_with};
use kairox_auth::{AccessMode, Security};
use kairox_integration_tests::send_full;
use kairox_storage::memory::MemoryStore;
use serde_json::{Value, json};
use std::sync::Arc;

fn app(mode: AccessMode) -> (Router, Arc<Security>) {
    let security = Arc::new(Security::in_memory(mode));
    let opts = ApiOptions { security: security.clone(), secure_cookie: true, ui_dir: None, admin: true, jobs: None };
    (router_with(Api::new(Arc::new(MemoryStore::new()), Limits::default()), opts), security)
}

fn req(method: &str, path: &str, auth: Option<&str>, cookie: Option<&str>, body: Option<Value>) -> Request<Body> {
    let mut b = Request::builder().method(method).uri(path);
    if let Some(a) = auth {
        b = b.header("authorization", a);
    }
    if let Some(c) = cookie {
        b = b.header("cookie", c);
    }
    match body {
        Some(v) => b.header("content-type", "application/json").body(Body::from(v.to_string())),
        None => b.body(Body::empty()),
    }
    .unwrap()
}

const PASSWORD: &str = "correct horse battery";

async fn set_up(app: &Router, security: &Security) -> String {
    let token = security.setup_token().unwrap();
    let (s, _, _) = send_full(
        app,
        req("POST", "/api/v1/auth/setup", None, None, Some(json!({"token": "nope", "password": PASSWORD}))),
    )
    .await;
    assert_eq!(s, 401);
    let (s, _, _) = send_full(
        app,
        req("POST", "/api/v1/auth/setup", None, None, Some(json!({"token": token, "password": PASSWORD}))),
    )
    .await;
    assert_eq!(s, 204);
    let (s, h, _) = send_full(
        app,
        req("POST", "/api/v1/auth/login", None, None, Some(json!({"username": "admin", "password": PASSWORD}))),
    )
    .await;
    assert_eq!(s, 204);
    let c = h["set-cookie"].to_str().unwrap();
    assert!(c.contains("HttpOnly") && c.contains("SameSite=Strict") && c.contains("Secure"), "{c}");
    c.split(';').next().unwrap().to_string()
}

#[tokio::test]
async fn authenticated_mode() {
    let (app, security) = app(AccessMode::Authenticated);
    let points = json!([{"name": "m", "tags": {"h": "a"}, "datapoints": [[1000, 1]]}]);
    let query = json!({"start_absolute": 0, "metrics": [{"name": "m"}]});

    // Open routes.
    let (s, _, st) = send_full(&app, req("GET", "/api/v1/auth/status", None, None, None)).await;
    assert_eq!(s, 200);
    assert_eq!(st["setup_required"], true);
    assert_eq!(st["access_mode"], "authenticated");
    assert_eq!(send_full(&app, req("GET", "/api/v1/version", None, None, None)).await.0, 200);

    // Anonymous data access is refused with a Basic challenge.
    let (s, h, _) = send_full(&app, req("POST", "/api/v1/datapoints", None, None, Some(points.clone()))).await;
    assert_eq!(s, 401);
    assert!(h.contains_key("www-authenticate"));
    assert_eq!(send_full(&app, req("GET", "/api/v1/apikeys", None, None, None)).await.0, 401);

    let cookie = set_up(&app, &security).await;
    let (_, _, st) = send_full(&app, req("GET", "/api/v1/auth/status", None, Some(&cookie), None)).await;
    assert_eq!(st["principal"]["kind"], "admin");
    assert_eq!(st["setup_required"], false);

    // Keys.
    let (s, _, w) = send_full(
        &app,
        req("POST", "/api/v1/apikeys", None, Some(&cookie), Some(json!({"name": "collector", "permission": "write"}))),
    )
    .await;
    assert_eq!(s, 201);
    let write_key = w["secret"].as_str().unwrap().to_string();
    assert!(write_key.starts_with("kx_"));
    assert!(w["key"].get("sha256").is_none());
    let (_, _, r) = send_full(
        &app,
        req("POST", "/api/v1/apikeys", None, Some(&cookie), Some(json!({"name": "dash", "permission": "read"}))),
    )
    .await;
    let read_key = r["secret"].as_str().unwrap().to_string();
    let (_, _, list) = send_full(&app, req("GET", "/api/v1/apikeys", None, Some(&cookie), None)).await;
    assert_eq!(list["keys"].as_array().unwrap().len(), 2);

    let bearer_w = format!("Bearer {write_key}");
    let bearer_r = format!("Bearer {read_key}");
    assert_eq!(
        send_full(&app, req("POST", "/api/v1/datapoints", Some(&bearer_w), None, Some(points.clone()))).await.0,
        204
    );
    assert_eq!(
        send_full(&app, req("POST", "/api/v1/datapoints", Some(&bearer_r), None, Some(points.clone()))).await.0,
        403
    );
    assert_eq!(
        send_full(&app, req("POST", "/api/v1/datapoints/query", Some(&bearer_w), None, Some(query.clone()))).await.0,
        403
    );
    let (s, _, q) =
        send_full(&app, req("POST", "/api/v1/datapoints/query", Some(&bearer_r), None, Some(query.clone()))).await;
    assert_eq!(s, 200);
    assert_eq!(q["queries"][0]["sample_size"], 1);
    // save_as writes, so a read-only key may not use it; the admin may.
    let save = json!({"start_absolute": 0, "metrics": [{"name": "m", "aggregators": [
        {"name": "save_as", "metric_name": "m.copy"}]}]});
    assert_eq!(
        send_full(&app, req("POST", "/api/v1/datapoints/query", Some(&bearer_r), None, Some(save.clone()))).await.0,
        403
    );
    assert_eq!(send_full(&app, req("POST", "/api/v1/datapoints/query", None, Some(&cookie), Some(save))).await.0, 200);
    let copy = json!({"start_absolute": 0, "metrics": [{"name": "m.copy"}]});
    let (_, _, q) = send_full(&app, req("POST", "/api/v1/datapoints/query", Some(&bearer_r), None, Some(copy))).await;
    assert_eq!(q["queries"][0]["results"][0]["tags"]["saved_from"], json!(["m"]));
    assert_eq!(send_full(&app, req("GET", "/api/v1/apikeys", Some(&bearer_r), None, None)).await.0, 403);
    assert_eq!(send_full(&app, req("GET", "/api/v1/queries", Some(&bearer_r), None, None)).await.0, 403);
    // Corrections write: the write key may, the read key may not; both read the history.
    let fix = json!({"name": "m", "tags": {"host": "a"}, "datapoints": [[1, 2]], "reason": "test"});
    assert_eq!(
        send_full(&app, req("POST", "/api/v1/datapoints/corrections", Some(&bearer_r), None, Some(fix.clone())))
            .await
            .0,
        403
    );
    let (s, _, c) =
        send_full(&app, req("POST", "/api/v1/datapoints/corrections", Some(&bearer_w), None, Some(fix))).await;
    assert_eq!((s, c["corrected"].as_i64()), (200, Some(1)), "{c}");
    let hq = json!({"metric": "m"});
    let (s, _, h) =
        send_full(&app, req("POST", "/api/v1/datapoints/corrections/query", Some(&bearer_r), None, Some(hq))).await;
    assert_eq!(s, 200);
    assert!(h["results"][0]["corrections"][0]["history"][0]["by"].as_str().unwrap().starts_with("api_key:"), "{h}");
    // Only the admin may delete the history.
    assert_eq!(
        send_full(&app, req("DELETE", "/api/v1/metric/_kairox.corrections", Some(&bearer_w), None, None)).await.0,
        403
    );
    assert_eq!(send_full(&app, req("GET", "/api/v1/metricnames", Some("Bearer kx_bad"), None, None)).await.0, 401);

    // Basic with the admin password.
    let basic = "Basic Y29ycmVjdCBob3JzZSBiYXR0ZXJ5"; // "correct horse battery" without user: malformed
    assert_eq!(send_full(&app, req("GET", "/api/v1/metricnames", Some(basic), None, None)).await.0, 401);
    let basic = "Basic YWRtaW46Y29ycmVjdCBob3JzZSBiYXR0ZXJ5"; // admin:correct horse battery
    assert_eq!(send_full(&app, req("GET", "/api/v1/metricnames", Some(basic), None, None)).await.0, 200);

    // Revoke, password change, logout.
    let keys = list["keys"].as_array().unwrap();
    let id = keys.iter().find(|k| k["name"] == "dash").unwrap()["id"].as_str().unwrap().to_string();
    assert_eq!(
        send_full(&app, req("DELETE", &format!("/api/v1/apikeys/{id}"), None, Some(&cookie), None)).await.0,
        204
    );
    assert_eq!(
        send_full(&app, req("DELETE", &format!("/api/v1/apikeys/{id}"), None, Some(&cookie), None)).await.0,
        404
    );
    assert_eq!(send_full(&app, req("GET", "/api/v1/metricnames", Some(&bearer_r), None, None)).await.0, 401);
    let body = json!({"current": PASSWORD, "new": "short"});
    assert_eq!(send_full(&app, req("POST", "/api/v1/auth/password", None, Some(&cookie), Some(body))).await.0, 403);
    assert_eq!(send_full(&app, req("POST", "/api/v1/auth/logout", None, Some(&cookie), None)).await.0, 204);
    assert_eq!(send_full(&app, req("GET", "/api/v1/apikeys", None, Some(&cookie), None)).await.0, 401);
}

#[tokio::test]
async fn passwordless_mode_keeps_data_open_but_admin_closed() {
    let (app, security) = app(AccessMode::Passwordless);
    let points = json!([{"name": "m", "tags": {"h": "a"}, "datapoints": [[1000, 1]]}]);
    assert_eq!(send_full(&app, req("POST", "/api/v1/datapoints", None, None, Some(points))).await.0, 204);
    assert_eq!(send_full(&app, req("GET", "/api/v1/metricnames", None, None, None)).await.0, 200);
    assert_eq!(send_full(&app, req("GET", "/api/v1/apikeys", None, None, None)).await.0, 401);
    // A bad key is refused even where anonymous access would work.
    assert_eq!(send_full(&app, req("GET", "/api/v1/metricnames", Some("Bearer kx_bad"), None, None)).await.0, 401);
    // The UI's own endpoints need a sign-in in every mode, like the UI.
    assert_eq!(send_full(&app, req("GET", "/api/v1/stats", None, None, None)).await.0, 401);
    let cookie = set_up(&app, &security).await;
    assert_eq!(send_full(&app, req("GET", "/api/v1/apikeys", None, Some(&cookie), None)).await.0, 200);
    assert_eq!(send_full(&app, req("GET", "/api/v1/stats", None, Some(&cookie), None)).await.0, 200);
}

#[tokio::test]
async fn ui_is_served_but_unknown_api_paths_are_404() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("index.html"), "<html>ui</html>").unwrap();
    let security = Arc::new(Security::in_memory(AccessMode::Passwordless));
    let opts =
        ApiOptions { security, secure_cookie: false, ui_dir: Some(dir.path().to_path_buf()), admin: true, jobs: None };
    let app = router_with(Api::new(Arc::new(MemoryStore::new()), Limits::default()), opts);
    let res =
        tower::ServiceExt::oneshot(app.clone(), req("GET", "/explorer/deep/link", None, None, None)).await.unwrap();
    assert_eq!(res.status(), 200, "client-side routes fall back to index.html");
    assert_eq!(res.headers()["x-frame-options"], "DENY");
    assert_eq!(res.headers()["x-content-type-options"], "nosniff");
    let (s, _, body) = send_full(&app, req("GET", "/api/v1/nope", None, None, None)).await;
    assert_eq!(s, 404);
    assert!(body["errors"][0].as_str().unwrap().contains("/api/v1/nope"));
    assert_eq!(send_full(&app, req("GET", "/api/v1/version", None, None, None)).await.0, 200);
}
