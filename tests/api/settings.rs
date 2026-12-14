//! Settings API: admin only, masked secrets, per-field errors, live apply.

use axum::{Router, body::Body, http::Request};
use kairox_api::settings::{Layers, SettingsService};
use kairox_api::{Api, ApiOptions, Limits, router_with};
use kairox_auth::{AccessMode, Security};
use kairox_core::settings::{Registry, Setting};
use kairox_integration_tests::send_full;
use kairox_storage::memory::MemoryStore;
use serde_json::{Value, json};
use std::sync::Arc;

const PASSWORD: &str = "correct horse battery";

fn registry() -> Registry {
    let mut r = Registry::new();
    r.section("http", "Web and API", "")
        .add(Setting::int("http.query_queue_timeout_secs", "Query wait", 1, 3600).default(10).live().help("h"))
        .add(Setting::int("http.query_cache_points", "Cache", 0, 1000).default(100).help("h"));
    r.section("cassandra", "Cassandra", "")
        .add(Setting::text("storage.cassandra.password", "Password").optional().secret().help("h"));
    r
}

async fn app(dir: &std::path::Path) -> (Router, Arc<Api>, String) {
    let security = Arc::new(Security::in_memory(AccessMode::Passwordless));
    let api = Api::new(Arc::new(MemoryStore::new()), Limits::default());
    let layers = Layers { file: json!({"storage": {"cassandra": {"password": "hunter2"}}}), ..Default::default() };
    let svc = SettingsService::new(registry(), layers, dir.join("settings.json"), Default::default());
    let a = api.clone();
    svc.on_change("http.query_queue_timeout_secs", move |v| {
        a.set_query_queue_timeout(std::time::Duration::from_secs(v.as_u64().unwrap()));
        Ok(())
    });
    api.set_settings(Arc::new(svc));
    let opts = ApiOptions { security: security.clone(), secure_cookie: false, ui_dir: None, admin: true, jobs: None };
    let app = router_with(api.clone(), opts);
    let token = security.setup_token().unwrap();
    let (s, _, _) =
        send_full(&app, req("POST", "/api/v1/auth/setup", None, Some(json!({"token": token, "password": PASSWORD}))))
            .await;
    assert_eq!(s, 204);
    let (s, h, _) = send_full(
        &app,
        req("POST", "/api/v1/auth/login", None, Some(json!({"username": "admin", "password": PASSWORD}))),
    )
    .await;
    assert_eq!(s, 204);
    let cookie = h["set-cookie"].to_str().unwrap().split(';').next().unwrap().to_string();
    (app, api, cookie)
}

fn req(method: &str, path: &str, cookie: Option<&str>, body: Option<Value>) -> Request<Body> {
    let mut b = Request::builder().method(method).uri(path);
    if let Some(c) = cookie {
        b = b.header("cookie", c);
    }
    match body {
        Some(v) => b.header("content-type", "application/json").body(Body::from(v.to_string())),
        None => b.body(Body::empty()),
    }
    .unwrap()
}

fn entry<'a>(view: &'a Value, key: &str) -> &'a Value {
    view["settings"].as_array().unwrap().iter().find(|s| s["key"] == key).unwrap()
}

#[tokio::test]
async fn settings_api() {
    let dir = tempfile::tempdir().unwrap();
    let (app, _api, cookie) = app(dir.path()).await;
    let c = Some(cookie.as_str());

    // Admin only, even in passwordless mode.
    let (s, _, _) = send_full(&app, req("GET", "/api/v1/settings", None, None)).await;
    assert_eq!(s, 401);

    let (s, _, v) = send_full(&app, req("GET", "/api/v1/settings", c, None)).await;
    assert_eq!(s, 200);
    assert!(!v.to_string().contains("hunter2"), "secret leaked");
    assert_eq!(entry(&v, "storage.cassandra.password")["is_set"], true);
    assert_eq!(entry(&v, "http.query_queue_timeout_secs")["type"], "integer");
    assert_eq!(entry(&v, "http.query_queue_timeout_secs")["max"], 3600);

    // Bad values: 400 with per-field errors, nothing saved.
    let body = json!({"values": {"http.query_queue_timeout_secs": 0, "http.query_cache_points": 5, "x.y": 1}});
    let (s, _, e) = send_full(&app, req("PATCH", "/api/v1/settings", c, Some(body))).await;
    assert_eq!(s, 400);
    assert_eq!(e["field_errors"]["http.query_queue_timeout_secs"], "Must be at least 1.");
    assert_eq!(e["field_errors"]["x.y"], "Unknown setting.");
    assert!(!dir.path().join("settings.json").exists());

    // A live and a restart setting.
    let body = json!({"values": {"http.query_queue_timeout_secs": 30, "http.query_cache_points": 5}});
    let (s, _, v) = send_full(&app, req("PATCH", "/api/v1/settings", c, Some(body))).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["applied"], json!(["http.query_queue_timeout_secs"]));
    assert_eq!(v["restart_required"], true);
    assert_eq!(entry(&v, "http.query_cache_points")["pending_restart"], true);
    assert_eq!(entry(&v, "http.query_queue_timeout_secs")["source"], "ui");

    let (s, _, v) =
        send_full(&app, req("POST", "/api/v1/settings/reset", c, Some(json!({"keys": ["http.query_cache_points"]}))))
            .await;
    assert_eq!(s, 200);
    assert_eq!(v["restart_required"], false);
    assert_eq!(entry(&v, "http.query_cache_points")["value"], 100);

    let (s, _, _) = send_full(&app, req("PATCH", "/api/v1/settings", c, Some(json!({"values": {}})))).await;
    assert_eq!(s, 400);
}

/// Field report: e-signature settings were saved per server. The
/// security policy is now kept in the shared security store: a change on
/// one server applies on the others once they read the store again, and a
/// server's own values are copied there on the first start after an upgrade.
#[tokio::test]
async fn security_policy_is_cluster_wide() {
    use kairox_auth::{MemorySecretStore, SecretStore, SignedAction};
    let shared: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::default());
    let reg = || {
        let mut r = Registry::new();
        r.section("security", "Security", "")
            .add(Setting::int("security.password_min_length", "Shortest", 8, 128).default(12).live().help("h"))
            .add(Setting::bool("security.signatures.deletes", "Sign deletions").default(false).live().help("h"))
            .add(Setting::int("http.query_cache_points", "Cache", 0, 1000).default(100).help("h"));
        r
    };
    let keys = || ["security.password_min_length", "security.signatures.deletes"].map(String::from);
    let node = |dir: &std::path::Path, overrides: Vec<(&str, Value)>, sec: Arc<Security>| {
        let o = overrides.into_iter().map(|(k, v)| (k.to_string(), v)).collect();
        let svc = Arc::new(SettingsService::new(reg(), Layers::default(), dir.join("settings.json"), o));
        let s = sec.clone();
        svc.on_change("security.password_min_length", move |v| {
            s.set_min_password_len(v.as_u64().unwrap() as usize);
            Ok(())
        });
        let s = sec.clone();
        svc.on_change("security.signatures.deletes", move |v| {
            s.signature_policy().set(SignedAction::Deletes, v.as_bool().unwrap());
            Ok(())
        });
        svc.set_shared(keys(), sec);
        svc
    };
    let (da, db) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let sec_a = Arc::new(Security::open(AccessMode::Authenticated, shared.clone()).await);
    let sec_b = Arc::new(Security::open(AccessMode::Authenticated, shared.clone()).await);
    // Server A was upgraded with a password length saved on it alone.
    let a = node(da.path(), vec![("security.password_min_length", json!(16))], sec_a.clone());
    let b = node(db.path(), vec![], sec_b.clone());
    assert_eq!(a.migrate_to_shared().await.unwrap(), vec!["security.password_min_length".to_string()]);
    sec_b.reload().await.unwrap();
    assert_eq!(b.refresh_shared(), vec!["security.password_min_length".to_string()]);
    assert_eq!(sec_b.min_password_len(), 16, "B applies A's value");

    // Signatures turned on on A apply on B; A's settings file is not used.
    let v = a.update_async([("security.signatures.deletes".to_string(), json!(true))].into()).await.unwrap();
    assert!(v.applied.contains(&"security.signatures.deletes".to_string()));
    assert!(sec_a.signature_policy().required(SignedAction::Deletes));
    assert!(!sec_b.signature_policy().required(SignedAction::Deletes));
    sec_b.reload().await.unwrap();
    assert_eq!(b.refresh_shared(), vec!["security.signatures.deletes".to_string()]);
    assert!(sec_b.signature_policy().required(SignedAction::Deletes));
    let view = serde_json::to_value(b.view()).unwrap();
    let e = entry(&view, "security.signatures.deletes");
    assert_eq!(
        (e["value"].clone(), e["source"].clone(), e["cluster_wide"].clone()),
        (json!(true), json!("cluster"), json!(true))
    );
    assert!(entry(&view, "http.query_cache_points").get("cluster_wide").is_none(), "per-server setting");

    // Reset on B turns it off everywhere; a new server starts with the shared policy.
    b.reset_async(vec!["security.signatures.deletes".into()]).await.unwrap();
    assert!(!sec_b.signature_policy().required(SignedAction::Deletes));
    let dc = tempfile::tempdir().unwrap();
    let sec_c = Arc::new(Security::open(AccessMode::Authenticated, shared.clone()).await);
    let _c = node(dc.path(), vec![], sec_c.clone());
    assert_eq!(sec_c.min_password_len(), 16);
    assert!(!sec_c.signature_policy().required(SignedAction::Deletes));
    let saved = std::fs::read_to_string(da.path().join("settings.json")).unwrap_or_default();
    assert!(!saved.contains("security."), "cluster-wide values are not kept per server: {saved}");
}
