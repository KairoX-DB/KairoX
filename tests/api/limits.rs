//! Per-user, per-group and per-API-key limits over the REST API (ADR 0020).

use axum::{Router, body::Body, http::Request};
use kairox_api::{Api, ApiOptions, Limits, router_with};
use kairox_auth::{AccessMode, Security};
use kairox_integration_tests::send_full;
use kairox_storage::memory::MemoryStore;
use serde_json::{Value, json};
use std::sync::Arc;

const PASSWORD: &str = "correct horse battery";

fn req(method: &str, path: &str, auth: &str, body: Option<Value>) -> Request<Body> {
    let b = Request::builder().method(method).uri(path).header("authorization", auth);
    match body {
        Some(v) => b.header("content-type", "application/json").body(Body::from(v.to_string())),
        None => b.body(Body::empty()),
    }
    .unwrap()
}

fn basic(user: &str, pw: &str) -> String {
    use base64::Engine;
    format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pw}")))
}

async fn app() -> (Router, Arc<Security>) {
    let security = Arc::new(Security::in_memory(AccessMode::Authenticated));
    security.setup(&security.setup_token().unwrap(), PASSWORD).await.unwrap();
    let opts = ApiOptions { security: security.clone(), secure_cookie: false, ui_dir: None, admin: true, jobs: None };
    (router_with(Api::new(Arc::new(MemoryStore::new()), Limits::default()), opts), security)
}

fn points(n: usize, base: i64) -> Value {
    let dps: Vec<Value> = (0..n).map(|i| json!([base + i as i64, i])).collect();
    json!([{"name": "lim.m", "tags": {"h": "a"}, "datapoints": dps}])
}

#[tokio::test]
async fn limits_api_and_enforcement() {
    let (app, _) = app().await;
    let admin = basic("admin", PASSWORD);
    let call = |m: &'static str, p: String, auth: String, b: Option<Value>| {
        let app = app.clone();
        async move { send_full(&app, req(m, &p, &auth, b)).await }
    };

    let (s, _, _) = call("POST", "/api/v1/groups".into(), admin.clone(), Some(json!({"name": "line1"}))).await;
    assert_eq!(s, 201);
    let user = json!({"name": "op", "password": "a long password", "groups": ["line1"]});
    let (s, _, _) = call("POST", "/api/v1/users".into(), admin.clone(), Some(user)).await;
    assert_eq!(s, 201);
    let (s, _, k) =
        call("POST", "/api/v1/apikeys".into(), admin.clone(), Some(json!({"name": "gw", "permission": "write"}))).await;
    assert_eq!(s, 201, "{k}");
    let key = format!("Bearer {}", k["secret"].as_str().unwrap());
    let key_id = k["key"]["id"].as_str().unwrap().to_string();
    let op = basic("op", "a long password");
    let rule = json!({"subject": {"kind": "group", "name": "line1"}, "pattern": "*", "permission": "read"});
    let (s, _, e) = call("POST", "/api/v1/acl".into(), admin.clone(), Some(rule)).await;
    assert_eq!(s, 201, "{e}");

    // Unlimited by default; only administrators manage limits.
    let (s, _, v) = call("GET", "/api/v1/limits".into(), admin.clone(), None).await;
    assert_eq!((s, v["limits"].as_array().unwrap().len()), (200, 0));
    let (s, _, _) = call("GET", "/api/v1/limits".into(), op.clone(), None).await;
    assert_eq!(s, 403);
    let (s, _, _) = call("PUT", "/api/v1/limits/team/x".into(), admin.clone(), Some(json!({}))).await;
    assert_eq!(s, 400);
    let (s, _, _) =
        call("PUT", "/api/v1/limits/user/ghost".into(), admin.clone(), Some(json!({"max_query_seconds": 5}))).await;
    assert_eq!(s, 404);

    // Ingest rate on a key: 429 with Retry-After once the second is used up.
    let (s, _, _) = call(
        "PUT",
        format!("/api/v1/limits/api_key/{key_id}"),
        admin.clone(),
        Some(json!({"ingest_points_per_second": 100})),
    )
    .await;
    assert_eq!(s, 200);
    let (s, _, e) = call("POST", "/api/v1/datapoints".into(), key.clone(), Some(points(150, 1_000))).await;
    assert_eq!(s, 204, "{e}");
    let (s, h, e) = call("POST", "/api/v1/datapoints".into(), key.clone(), Some(points(10, 5_000))).await;
    assert_eq!(s, 429, "{e}");
    assert!(h["retry-after"].to_str().unwrap().parse::<u64>().unwrap() >= 1);
    assert!(e["errors"][0].as_str().unwrap().contains("100 points per second"), "{e}");
    // Others are not limited.
    let (s, _, _) = call("POST", "/api/v1/datapoints".into(), admin.clone(), Some(points(500, 10_000))).await;
    assert_eq!(s, 204);

    // Points per query, set on the group: the user inherits it.
    let (s, _, _) = call(
        "PUT",
        "/api/v1/limits/group/line1".into(),
        admin.clone(),
        Some(json!({"max_points_per_query": 100, "max_concurrent_queries": 2})),
    )
    .await;
    assert_eq!(s, 200);
    let q = json!({"start_absolute": 0, "metrics": [{"name": "lim.m"}]});
    let (s, _, e) = call("POST", "/api/v1/datapoints/query".into(), op.clone(), Some(q.clone())).await;
    assert_eq!(s, 413, "{e}");
    assert!(e["errors"][0].as_str().unwrap().contains("more than 100 points"), "{e}");
    let (s, _, _) = call("POST", "/api/v1/datapoints/query".into(), admin.clone(), Some(q.clone())).await;
    assert_eq!(s, 200, "the built-in admin is never limited");
    // The user's own value wins over the group's.
    let (s, _, _) =
        call("PUT", "/api/v1/limits/user/op".into(), admin.clone(), Some(json!({"max_points_per_query": 1_000_000})))
            .await;
    assert_eq!(s, 200);
    let (s, _, v) = call("POST", "/api/v1/datapoints/query".into(), op.clone(), Some(q.clone())).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["queries"][0]["sample_size"], 650);

    // Removing every value removes the record; changes are audited.
    let (s, _, _) = call("PUT", "/api/v1/limits/user/op".into(), admin.clone(), Some(json!({}))).await;
    assert_eq!(s, 204);
    let (_, _, v) = call("GET", "/api/v1/limits".into(), admin.clone(), None).await;
    assert_eq!(v["limits"].as_array().unwrap().len(), 2, "{v}");
    let (_, _, a) = call("GET", "/api/v1/audit?action=limits".into(), admin.clone(), None).await;
    let events = a["events"].as_array().unwrap();
    assert_eq!(events.iter().filter(|e| e["outcome"] == "ok").count(), 4, "{a}");
    assert!(events.iter().any(|e| e["target"] == "group:line1"), "{a}");

    // Every refusal is counted.
    let r = app.clone();
    let res = tower::ServiceExt::oneshot(r, req("GET", "/metrics", &admin, None)).await.unwrap();
    let body = axum::body::to_bytes(res.into_body(), 1 << 20).await.unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(
        text.contains(&format!("kairox_limit_hits_total{{limit=\"ingest_rate\",principal=\"api_key:{key_id}\"}} 1")),
        "{text}"
    );
    assert!(text.contains("kairox_limit_hits_total{limit=\"query_points\",principal=\"user:op\"} 1"), "{text}");
}
