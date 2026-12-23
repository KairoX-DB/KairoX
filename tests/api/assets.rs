//! ISA-95 assets and ingest compression, end to end through the REST API.

use axum::body::Body;
use axum::http::Request;
use kairox_api::router;
use kairox_integration_tests::{delete, get, post_json, send_full};
use kairox_storage::memory::MemoryStore;
use serde_json::{Value, json};
use std::sync::Arc;

fn app() -> axum::Router {
    router(Arc::new(MemoryStore::new()))
}

async fn put_json(app: &axum::Router, path: &str, body: Value) -> (u16, Value) {
    let req = Request::builder()
        .method("PUT")
        .uri(path)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let (s, _, v) = send_full(app, req).await;
    (s, v)
}

async fn create(app: &axum::Router, body: Value) -> String {
    let (s, r) = post_json(app, "/api/v1/assets", body).await;
    assert_eq!(s, 201, "{r}");
    r["id"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn asset_tree() {
    let app = app();
    let (s, l) = get(&app, "/api/v1/assets/levels").await;
    assert_eq!(s, 200);
    assert_eq!(l["levels"].as_array().unwrap().len(), 12);
    assert_eq!(l["levels"][0]["id"], "enterprise");

    let ent = create(&app, json!({"name": "Acme", "level": "enterprise"})).await;
    let site = create(&app, json!({"name": "Pune", "level": "site", "parent": ent})).await;
    let line = create(
        &app,
        json!({"name": "Line 1", "level": "production_line", "parent": site, "attributes": {"vendor": "Bosch"}}),
    )
    .await;
    let oven = create(
        &app,
        json!({"name": "Oven", "level": "work_cell", "parent": line, "bindings": [
            {"name": "temperature", "metric": "oven.temp", "tags": {"zone": "1"}, "unit": "°C"},
            {"name": "power", "metric": "oven.power"}
        ]}),
    )
    .await;

    let (s, r) = post_json(&app, "/api/v1/assets", json!({"name": "R1", "level": "unit", "parent": line})).await;
    assert_eq!(s, 400, "a unit does not belong on a production line: {r}");
    let (s, _) = post_json(&app, "/api/v1/assets", json!({"name": "Oven", "level": "work_cell", "parent": line})).await;
    assert_eq!(s, 409, "duplicate sibling name");

    let (s, r) = get(&app, "/api/v1/assets").await;
    assert_eq!(s, 200);
    let paths: Vec<&str> = r["assets"].as_array().unwrap().iter().map(|a| a["path"].as_str().unwrap()).collect();
    assert_eq!(paths, ["Acme", "Acme/Pune", "Acme/Pune/Line 1", "Acme/Pune/Line 1/Oven"]);
    let (_, r) = get(&app, "/api/v1/assets?q=bosch").await;
    assert_eq!(r["assets"].as_array().unwrap().len(), 1);
    let (_, r) = get(&app, "/api/v1/assets?metric=oven.temp").await;
    assert_eq!(r["assets"][0]["id"], json!(oven));

    let (s, r) = get(&app, &format!("/api/v1/assets/{line}")).await;
    assert_eq!(s, 200);
    assert_eq!(r["children"][0]["name"], "Oven");
    assert_eq!(r["path"], "Acme/Pune/Line 1");

    // Latest values of the bound series.
    let w = json!([
        {"name": "oven.temp", "tags": {"zone": "1"}, "datapoints": [[now() - 5000, 180], [now() - 1000, 182.5]]},
        {"name": "oven.temp", "tags": {"zone": "2"}, "datapoints": [[now() - 500, 999]]}
    ]);
    assert_eq!(post_json(&app, "/api/v1/datapoints", w).await.0, 204);
    let (s, r) = get(&app, &format!("/api/v1/assets/{site}/values?descendants=true")).await;
    assert_eq!(s, 200, "{r}");
    let v = r["values"].as_array().unwrap();
    assert_eq!(v.len(), 2);
    assert_eq!(v[0]["binding"], "temperature");
    assert_eq!(v[0]["latest"]["value"], 182.5);
    assert_eq!(v[1]["latest"], Value::Null, "no power values");

    // Move the line under the enterprise; rename it.
    let (s, r) = put_json(
        &app,
        &format!("/api/v1/assets/{line}"),
        json!({"name": "Line A", "level": "production_line", "parent": ent}),
    )
    .await;
    assert_eq!(s, 200, "{r}");
    let (_, r) = get(&app, &format!("/api/v1/assets/{oven}")).await;
    assert_eq!(r["path"], "Acme/Line A/Oven");
    let (s, _) = put_json(
        &app,
        &format!("/api/v1/assets/{ent}"),
        json!({"name": "Acme", "level": "enterprise", "parent": oven}),
    )
    .await;
    assert_eq!(s, 400, "an asset cannot move below its own child");

    assert_eq!(delete(&app, &format!("/api/v1/assets/{ent}")).await, 409);
    assert_eq!(delete(&app, &format!("/api/v1/assets/{line}?recursive=true")).await, 200);
    let (_, r) = get(&app, "/api/v1/assets").await;
    assert_eq!(r["assets"].as_array().unwrap().len(), 2);
    assert_eq!(delete(&app, "/api/v1/assets/nope").await, 404);
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64
}

async fn raw(app: &axum::Router, metric: &str) -> Vec<Value> {
    let (s, r) =
        post_json(app, "/api/v1/datapoints/query", json!({"start_absolute": 0, "metrics": [{"name": metric}]})).await;
    assert_eq!(s, 200, "{r}");
    r["queries"][0]["results"][0]["values"].as_array().cloned().unwrap_or_default()
}

const PASS: &str = "assets-test-pass";

/// An app with the admin set up, and a way to call it as the admin.
async fn admin_app() -> axum::Router {
    use kairox_api::{Api, ApiOptions, Limits, router_with};
    use kairox_auth::{AccessMode, Security};
    let security = Arc::new(Security::in_memory(AccessMode::Passwordless));
    security.setup(&security.setup_token().unwrap(), PASS).await.unwrap();
    router_with(
        Api::new(Arc::new(MemoryStore::new()), Limits::default()),
        ApiOptions { security, secure_cookie: false, ui_dir: None, admin: true, jobs: None },
    )
}

async fn as_admin(app: &axum::Router, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
    use base64::Engine;
    let auth = base64::engine::general_purpose::STANDARD.encode(format!("admin:{PASS}"));
    let b = Request::builder().method(method).uri(path).header("authorization", format!("Basic {auth}"));
    let req = match body {
        Some(v) => b.header("content-type", "application/json").body(Body::from(v.to_string())),
        None => b.body(Body::empty()),
    }
    .unwrap();
    let (s, _, v) = send_full(app, req).await;
    (s, v)
}

async fn put_rule(app: &axum::Router, rule: Value) -> (u16, Value) {
    as_admin(app, "POST", "/api/v1/compression/rules", Some(rule)).await
}

#[tokio::test]
async fn compression_rules_apply_at_ingest() {
    let app = admin_app().await;
    assert_eq!(
        post_json(&app, "/api/v1/compression/rules", json!({"metric": "m", "mode": "deadband", "deviation": 1}))
            .await
            .0,
        401,
        "rules need the admin"
    );
    let (s, r) = put_rule(&app, json!({"metric": "flow", "mode": "deadband", "deviation": 0.5})).await;
    assert_eq!(s, 200, "{r}");
    let (s, _) = put_rule(&app, json!({"metric": "a*b", "mode": "deadband", "deviation": 1})).await;
    assert_eq!(s, 400);
    let (s, _) = put_rule(&app, json!({"metric": "x", "mode": "deadband", "deviation": -1})).await;
    assert_eq!(s, 400);
    put_rule(&app, json!({"metric": "line.*", "mode": "swinging_door", "deviation": 0.1})).await;
    let (_, r) = get(&app, "/api/v1/compression").await;
    assert_eq!(r["enabled"], true);
    assert_eq!(r["rules"].as_array().unwrap().len(), 2);

    let flow: Vec<Value> =
        [10.0, 10.2, 10.4, 11.0, 11.1, 9.0].iter().enumerate().map(|(i, v)| json!([1000 + i as i64, v])).collect();
    let ramp: Vec<Value> = (0..50).map(|i| json!([1000 + i, i * 2])).collect();
    let w = json!([{"name": "flow", "tags": {"p": "1"}, "datapoints": flow},
                   {"name": "line.speed", "tags": {"p": "1"}, "datapoints": ramp},
                   {"name": "other", "tags": {"p": "1"}, "datapoints": [[1000, 1], [1001, 1]]}]);
    assert_eq!(post_json(&app, "/api/v1/datapoints", w).await.0, 204);
    assert_eq!(raw(&app, "flow").await, [json!([1000, 10.0]), json!([1003, 11.0]), json!([1005, 9.0])]);
    let ramp_ends = [json!([1000, 0]), json!([1049, 98])];
    assert_eq!(raw(&app, "line.speed").await, ramp_ends, "queries show the end of the ramp while it is held");
    assert_eq!(raw(&app, "other").await.len(), 2, "no rule: unchanged");

    let (_, st) = get(&app, "/api/v1/compression/stats").await;
    assert_eq!(st["received"], 56);
    assert_eq!(st["stored"], 4);
    assert_eq!(st["held"], 1);
    assert_eq!(st["metrics"][0]["metric"], "flow");
    assert_eq!(st["metrics"][1]["rule"], "line.*");

    // Removing the rule stores the held value.
    assert_eq!(as_admin(&app, "DELETE", "/api/v1/compression/rules/line.*", None).await.0, 204);
    let (_, st) = get(&app, "/api/v1/compression/stats").await;
    assert_eq!((&st["stored"], &st["held"]), (&json!(5), &json!(0)));
    assert_eq!(raw(&app, "line.speed").await, ramp_ends, "stored once");
    assert_eq!(as_admin(&app, "DELETE", "/api/v1/compression/rules/line.*", None).await.0, 404);

    // Preview on stored data changes nothing.
    let pts: Vec<Value> = (0..100).map(|i| json!([2000 + i, (i as f64 / 10.0).sin()])).collect();
    post_json(&app, "/api/v1/datapoints", json!([{"name": "wave", "tags": {"p": "1"}, "datapoints": pts}])).await;
    let (s, p) = post_json(
        &app,
        "/api/v1/compression/preview",
        json!({"metric": "wave", "mode": "swinging_door", "deviation": 0.05, "start_absolute": 0}),
    )
    .await;
    assert_eq!(s, 200, "{p}");
    assert_eq!(p["received"], 100);
    let kept = p["stored"].as_u64().unwrap();
    assert!(kept > 2 && kept < 50, "{p}");
    assert_eq!(p["sample"]["original"].as_array().unwrap().len(), 100);
    assert_eq!(p["sample"]["kept"].as_array().unwrap().len() as u64, kept);
    assert_eq!(raw(&app, "wave").await.len(), 100);
}

#[tokio::test]
async fn compression_needs_admin_and_assets_need_write() {
    use kairox_api::{Api, ApiOptions, Limits, router_with};
    use kairox_auth::{AccessMode, Security};
    let security = Arc::new(Security::in_memory(AccessMode::Mixed));
    let app = router_with(
        Api::new(Arc::new(MemoryStore::new()), Limits::default()),
        ApiOptions { security, secure_cookie: false, ui_dir: None, admin: true, jobs: None },
    );
    // Mixed mode: anonymous callers read and write data, but admin pages
    // need the admin.
    let (s, _) =
        post_json(&app, "/api/v1/compression/rules", json!({"metric": "m", "mode": "deadband", "deviation": 1})).await;
    assert!(s == 401 || s == 403, "{s}");
    let (s, _) = get(&app, "/api/v1/compression/stats").await;
    assert_eq!(s, 200);
    let (s, r) = post_json(&app, "/api/v1/assets", json!({"name": "Site", "level": "site"})).await;
    assert_eq!(s, 201, "{r}");
}
