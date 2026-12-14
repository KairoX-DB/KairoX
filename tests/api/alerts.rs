//! In-app alerts over the REST API: rules, firing, acknowledging (audited),
//! resolving and the history.

use axum::{Router, body::Body, http::Request};
use base64::Engine;
use kairox_api::alerts::NodeReading;
use kairox_api::{Api, ApiOptions, Limits, router_with};
use kairox_auth::{AccessMode, Security};
use kairox_integration_tests::send_full;
use kairox_storage::memory::MemoryStore;
use serde_json::{Value, json};
use std::sync::Arc;

const ADMIN_PW: &str = "correct horse battery";
const USER_PW: &str = "operators password";

struct T {
    app: Router,
    api: Arc<Api>,
}

fn basic(u: &str, p: &str) -> String {
    format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{u}:{p}")))
}

impl T {
    async fn new() -> T {
        let security = Arc::new(Security::in_memory(AccessMode::Authenticated));
        let opts =
            ApiOptions { security: security.clone(), secure_cookie: false, ui_dir: None, admin: true, jobs: None };
        let api = Api::new(Arc::new(MemoryStore::new()), Limits::default());
        let app = router_with(api.clone(), opts);
        security.setup(&security.setup_token().unwrap(), ADMIN_PW).await.unwrap();
        let t = T { app, api };
        let (s, _) = t.call("POST", "/api/v1/users", "admin", Some(json!({"name": "bob", "password": USER_PW}))).await;
        assert_eq!(s, 201);
        t
    }

    async fn call(&self, method: &str, path: &str, who: &str, body: Option<Value>) -> (u16, Value) {
        let pw = if who == "admin" { ADMIN_PW } else { USER_PW };
        let b = Request::builder().method(method).uri(path).header("authorization", basic(who, pw));
        let req = match body {
            Some(v) => b.header("content-type", "application/json").body(Body::from(v.to_string())),
            None => b.body(Body::empty()),
        }
        .unwrap();
        let (s, _, v) = send_full(&self.app, req).await;
        (s, v)
    }

    async fn tick(&self, disk: f64, now: i64) {
        let r = NodeReading {
            node: "local".into(),
            alive: true,
            disk: Some(disk),
            memory: Some(20.0),
            cpu: Some(10.0),
            wal_backlog: Some(0.0),
            storage_ok: Some(true),
        };
        self.api.alerts().tick(self.api.store(), &[r], now).await;
    }
}

#[tokio::test]
async fn alerts_fire_acknowledge_and_resolve() {
    let t = T::new().await;
    let (s, r) = t.call("GET", "/api/v1/alerts/rules", "bob", None).await;
    assert_eq!(s, 200);
    assert_eq!(r["builtin"], true);
    assert!(r["rules"].as_array().unwrap().iter().any(|r| r["reading"] == "node_down"));

    // Only administrators change rules.
    let rules = json!({"rules": [{"id": "disk", "name": "Disk", "reading": "disk_percent", "threshold": 80,
        "for_secs": 0, "severity": "critical", "enabled": true}]});
    assert_eq!(t.call("PUT", "/api/v1/alerts/rules", "bob", Some(rules.clone())).await.0, 403);
    let bad = json!({"rules": [{"id": "d", "name": "D", "reading": "disk_percent", "threshold": 180, "severity": "warning"}]});
    assert_eq!(t.call("PUT", "/api/v1/alerts/rules", "admin", Some(bad)).await.0, 400);
    let (s, r) = t.call("PUT", "/api/v1/alerts/rules", "admin", Some(rules)).await;
    assert_eq!(s, 200, "{r}");
    assert_eq!(r["builtin"], false);

    t.tick(50.0, 1_000).await;
    let (_, l) = t.call("GET", "/api/v1/alerts", "bob", None).await;
    assert_eq!(l["alerts"], json!([]));
    assert_eq!(l["firing"], 0);

    t.tick(85.0, 2_000).await;
    let (_, l) = t.call("GET", "/api/v1/alerts", "bob", None).await;
    assert_eq!(l["firing"], 1, "{l}");
    let alert = &l["alerts"][0];
    assert_eq!(alert["state"], "firing");
    assert_eq!(alert["node"], "local");
    assert_eq!(alert["severity"], "critical");
    let id = alert["id"].as_str().unwrap().to_string();

    // Acknowledge needs a note; it is audited with the note.
    let path = format!("/api/v1/alerts/{id}/acknowledge");
    assert_eq!(t.call("POST", &path, "bob", Some(json!({"note": " "}))).await.0, 400);
    let (s, a) = t.call("POST", &path, "bob", Some(json!({"note": "freeing space"}))).await;
    assert_eq!(s, 200, "{a}");
    assert_eq!(a["state"], "acknowledged");
    assert_eq!(a["acknowledged_by"], "user:bob");
    assert_eq!(t.call("POST", &path, "bob", Some(json!({"note": "again"}))).await.0, 409);
    let (_, l) = t.call("GET", "/api/v1/alerts", "bob", None).await;
    assert_eq!((l["firing"].as_u64(), l["acknowledged"].as_u64()), (Some(0), Some(1)));
    let (_, audit) = t.call("GET", "/api/v1/audit?action=alert.&outcome=ok", "admin", None).await;
    let ev = &audit["events"][0];
    assert_eq!(ev["action"], "alert.acknowledge");
    assert_eq!(ev["actor"], "user:bob");
    assert!(ev["detail"].as_str().unwrap().contains("freeing space"), "{ev}");

    // The evaluator keeps the acknowledgement, then resolves it.
    t.tick(86.0, 3_000).await;
    let (_, l) = t.call("GET", "/api/v1/alerts", "bob", None).await;
    assert_eq!(l["alerts"][0]["state"], "acknowledged");
    t.tick(40.0, 4_000).await;
    let (_, l) = t.call("GET", "/api/v1/alerts", "bob", None).await;
    assert_eq!(l["alerts"], json!([]));
    let (_, h) = t.call("GET", "/api/v1/alerts?state=history", "bob", None).await;
    let a = &h["alerts"][0];
    assert_eq!(a["state"], "resolved");
    assert_eq!(a["resolved"], 4_000);
    assert_eq!(a["ack_note"], "freeing space");
    let states: Vec<&str> = a["events"].as_array().unwrap().iter().map(|e| e["state"].as_str().unwrap()).collect();
    assert_eq!(states, ["firing", "acknowledged", "resolved"]);
    assert_eq!(t.call("POST", &path, "bob", Some(json!({"note": "late"}))).await.0, 409);
    // `since` returns what changed after a time (for a later notifier).
    let (_, h) = t.call("GET", "/api/v1/alerts?state=all&since=4001", "bob", None).await;
    assert_eq!(h["alerts"], json!([]));

    // Back to the built-in rules.
    let (s, r) = t.call("POST", "/api/v1/alerts/rules/reset", "admin", Some(json!({}))).await;
    assert_eq!(s, 200);
    assert_eq!(r["builtin"], true);
    assert_eq!(t.call("GET", "/api/v1/alerts?state=bogus", "bob", None).await.0, 400);
}

#[tokio::test]
async fn alerts_need_a_sign_in() {
    let t = T::new().await;
    let req = Request::get("/api/v1/alerts").body(Body::empty()).unwrap();
    assert_eq!(send_full(&t.app, req).await.0, 401);
}
