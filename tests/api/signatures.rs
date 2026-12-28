//! Electronic signatures (ADR 0021) for each kind of signable action, and
//! the Part 11 sign-in controls: password length and idle sessions.

use axum::{Router, body::Body, http::Request};
use base64::Engine;
use http_body_util::BodyExt;
use kairox_api::settings::{Layers, SettingsService};
use kairox_api::{Api, ApiOptions, Limits, router_with};
use kairox_auth::esign::change_hash;
use kairox_auth::{AccessMode, MemorySecretStore, Permission, SecretStore, Security, SignedAction};
use kairox_core::settings::{Registry, Setting};
use kairox_integration_tests::send_full;
use kairox_jobs::{Jobs, JobsConfig};
use kairox_storage::memory::MemoryStore;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

const ADMIN_PW: &str = "correct horse battery";
const BOB_PW: &str = "bob's long password";

struct Node {
    app: Router,
    security: Arc<Security>,
    _dir: tempfile::TempDir,
}

fn basic(user: &str, pass: &str) -> String {
    format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}")))
}

fn sig(pw: &str) -> Value {
    json!({"password": pw, "meaning": "Approved", "reason": "batch 42 review"})
}

async fn node() -> Node {
    let dir = tempfile::tempdir().unwrap();
    let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::default());
    let security = Arc::new(Security::open(AccessMode::Authenticated, secrets.clone()).await);
    let store: Arc<dyn kairox_storage::Storage> = Arc::new(MemoryStore::new());
    let mut cfg = JobsConfig::new(dir.path());
    cfg.points_per_sec = 0;
    let jobs = Jobs::open(store.clone(), Arc::new(MemorySecretStore::default()), secrets, None, cfg).await.unwrap();
    let api = Api::new(store, Limits::default());
    let mut reg = Registry::new();
    reg.section("http", "Web and API", "")
        .add(Setting::int("http.query_queue_timeout_secs", "Query wait", 1, 3600).default(10).live().help("h"));
    let svc = SettingsService::new(reg, Layers::default(), dir.path().join("settings.json"), Default::default());
    svc.on_change("http.query_queue_timeout_secs", |_| Ok(()));
    api.set_settings(Arc::new(svc));
    let opts =
        ApiOptions { security: security.clone(), secure_cookie: false, ui_dir: None, admin: true, jobs: Some(jobs) };
    let n = Node { app: router_with(api, opts), security, _dir: dir };
    n.security.setup(&n.security.setup_token().unwrap(), ADMIN_PW).await.unwrap();
    let bob = json!({"name": "bob", "full_name": "Bob Builder", "password": BOB_PW, "admin": true});
    assert_eq!(n.call("POST", "/api/v1/users", &admin(), Some(bob), None).await.0, 201);
    n
}

fn admin() -> String {
    basic("admin", ADMIN_PW)
}

fn bob() -> String {
    basic("bob", BOB_PW)
}

impl Node {
    async fn call(
        &self,
        method: &str,
        path: &str,
        auth: &str,
        body: Option<Value>,
        header: Option<Value>,
    ) -> (u16, Value) {
        let mut b = Request::builder().method(method).uri(path).header("authorization", auth);
        if let Some(h) = header {
            let enc = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(h.to_string());
            b = b.header("x-kairox-signature", enc);
        }
        let req = match body {
            Some(v) => b.header("content-type", "application/json").body(Body::from(v.to_string())),
            None => b.body(Body::empty()),
        }
        .unwrap();
        let (s, _, v) = send_full(&self.app, req).await;
        (s, v)
    }

    async fn audit(&self, action: &str) -> Value {
        let (s, a) = self.call("GET", &format!("/api/v1/audit?action={action}"), &admin(), None, None).await;
        assert_eq!(s, 200);
        a["events"][0].clone()
    }

    async fn write(&self, metric: &str) {
        let points = json!([{"name": metric, "tags": {"h": "a"}, "datapoints": [[1000, 1], [2000, 2]]}]);
        assert_eq!(self.call("POST", "/api/v1/datapoints", &admin(), Some(points), None).await.0, 204);
    }
}

#[tokio::test]
async fn corrections_need_a_signature() {
    let n = node().await;
    n.security.signature_policy().set(SignedAction::Corrections, true);
    n.write("line.temp").await;
    let fix = json!({"name": "line.temp", "tags": {"h": "a"}, "datapoints": [[1000, 5]], "reason": "sensor fault"});

    // No signature: 428 tells the client what to ask for.
    let (s, e) = n.call("POST", "/api/v1/datapoints/corrections", &bob(), Some(fix.clone()), None).await;
    assert_eq!(s, 428, "{e}");
    assert_eq!(e["signature_required"]["action"], "corrections");
    assert!(e["signature_required"]["meanings"].as_array().unwrap().contains(&json!("Reviewed")));

    // API keys cannot sign; a wrong password is refused and audited.
    let (_, key) = n.security.create_key("k", Permission::ReadWrite, vec![]).await.unwrap();
    let mut signed = fix.clone();
    signed["signature"] = sig("whatever");
    let (s, e) =
        n.call("POST", "/api/v1/datapoints/corrections", &format!("Bearer {key}"), Some(signed.clone()), None).await;
    assert_eq!(s, 403, "{e}");
    assert!(e["errors"][0].as_str().unwrap().contains("person"));
    let (s, _) = n.call("POST", "/api/v1/datapoints/corrections", &bob(), Some(signed.clone()), None).await;
    assert_eq!(s, 403);
    let failed = n.audit("esign.failed").await;
    assert_eq!(failed["actor"], "user:bob");
    assert_eq!(failed["outcome"], "denied");

    // Signed: done, and the signature is on the audit event and the correction.
    signed["signature"] = sig(BOB_PW);
    let (s, r) = n.call("POST", "/api/v1/datapoints/corrections", &bob(), Some(signed), None).await;
    assert_eq!(s, 200, "{r}");
    let ev = n.audit("post%20/api/v1/datapoints/corrections").await;
    let sg = &ev["signature"];
    assert_eq!(sg["full_name"], "Bob Builder", "{ev}");
    assert_eq!(sg["user"], "bob");
    assert_eq!(sg["meaning"], "Approved");
    assert_eq!(sg["reason"], "batch 42 review");
    assert_eq!(sg["action"], "corrections");
    assert_eq!(sg["intact"], true);
    // The hash covers the request as the handler saw it (without the block).
    let expect = change_hash("POST", "/api/v1/datapoints/corrections", serde_json::to_vec(&fix).unwrap().as_slice());
    assert_eq!(sg["change_sha256"], expect.as_str());
    let q = json!({"metric": "line.temp", "start_absolute": 0});
    let (_, h) = n.call("POST", "/api/v1/datapoints/corrections/query", &bob(), Some(q), None).await;
    let entry = &h["results"][0]["corrections"][0]["history"][0];
    assert_eq!(entry["signature"]["full_name"], "Bob Builder", "{h}");
    assert_eq!(entry["signature"]["seal"], sg["seal"]);
}

#[tokio::test]
async fn deletes_need_a_signature() {
    let n = node().await;
    n.security.signature_policy().set(SignedAction::Deletes, true);
    n.write("old.metric").await;
    n.write("other.metric").await;
    let del = json!({"start_absolute": 0, "metrics": [{"name": "old.metric"}]});
    assert_eq!(n.call("POST", "/api/v1/datapoints/delete", &admin(), Some(del.clone()), None).await.0, 428);
    let mut signed = del.clone();
    signed["signature"] = sig(ADMIN_PW);
    assert_eq!(n.call("POST", "/api/v1/datapoints/delete", &admin(), Some(signed), None).await.0, 204);
    let ev = n.audit("datapoints.delete").await;
    assert_eq!(ev["signature"]["full_name"], "Built-in administrator");

    // A DELETE has no body: the block goes in the header.
    assert_eq!(n.call("DELETE", "/api/v1/metric/other.metric", &bob(), None, None).await.0, 428);
    let (s, _) = n.call("DELETE", "/api/v1/metric/other.metric", &bob(), None, Some(sig(BOB_PW))).await;
    assert_eq!(s, 204);
    let ev = n.audit("metric.delete").await;
    assert_eq!(ev["target"], "other.metric");
    assert_eq!(ev["signature"]["signer"], "user:bob");
    assert_eq!(ev["signature"]["change_sha256"], change_hash("DELETE", "/api/v1/metric/other.metric", b"").as_str());
    // Other actions are not affected.
    assert_eq!(n.call("POST", "/api/v1/groups", &bob(), Some(json!({"name": "ops"})), None).await.0, 201);
}

#[tokio::test]
async fn compressing_stored_data_is_a_deletion() {
    let n = node().await;
    n.security.signature_policy().set(SignedAction::Deletes, true);
    let job = |dry: bool| {
        Some(json!({"type": "compress", "metrics": ["m"], "start": 0, "dry_run": dry,
            "rule": {"metric": "m", "mode": "deadband", "deviation": 1}}))
    };
    assert_eq!(n.call("POST", "/api/v1/jobs", &admin(), job(true), None).await.0, 202);
    let (s, e) = n.call("POST", "/api/v1/jobs", &admin(), job(false), None).await;
    assert_eq!((s, &e["signature_required"]["action"]), (428, &json!("deletes")), "{e}");
    assert_eq!(n.call("POST", "/api/v1/jobs", &admin(), job(false), Some(sig(ADMIN_PW))).await.0, 202);
}

#[tokio::test]
async fn setting_changes_need_a_signature() {
    let n = node().await;
    n.security.signature_policy().set(SignedAction::Settings, true);
    let change = json!({"values": {"http.query_queue_timeout_secs": 30}});
    assert_eq!(n.call("PATCH", "/api/v1/settings", &admin(), Some(change.clone()), None).await.0, 428);
    let mut signed = change;
    signed["signature"] = json!({"password": ADMIN_PW, "meaning": "performed", "reason": "change CR-7"});
    let (s, r) = n.call("PATCH", "/api/v1/settings", &admin(), Some(signed), None).await;
    assert_eq!(s, 200, "{r}");
    let ev = n.audit("patch").await;
    assert_eq!(ev["signature"]["meaning"], "Performed");
    assert_eq!(ev["signature"]["action"], "settings");
    // Alert rules are settings too.
    assert_eq!(n.call("POST", "/api/v1/alerts/rules/reset", &admin(), Some(json!({})), None).await.0, 428);
}

#[tokio::test]
async fn user_and_access_changes_need_a_signature() {
    let n = node().await;
    n.security.signature_policy().set(SignedAction::Accounts, true);
    let carol = json!({"name": "carol", "password": "carol's long password"});
    assert_eq!(n.call("POST", "/api/v1/users", &bob(), Some(carol.clone()), None).await.0, 428);
    let mut signed = carol;
    signed["signature"] = sig(BOB_PW);
    assert_eq!(n.call("POST", "/api/v1/users", &bob(), Some(signed), None).await.0, 201);
    let ev = n.audit("user.create").await;
    assert_eq!(ev["signature"]["reason"], "batch 42 review");
    let rule = json!({"subject": {"user": "carol"}, "pattern": "line.*", "permission": "read"});
    assert_eq!(n.call("POST", "/api/v1/acl", &bob(), Some(rule), None).await.0, 428);
    assert_eq!(
        n.call("POST", "/api/v1/apikeys", &bob(), Some(json!({"name": "k", "permission": "read"})), None).await.0,
        428
    );
    assert_eq!(n.call("DELETE", "/api/v1/users/carol", &bob(), None, None).await.0, 428);
    assert_eq!(n.call("DELETE", "/api/v1/users/carol", &bob(), None, Some(sig(BOB_PW))).await.0, 204);
    // How people sign in and what they may use count too.
    let mode = Some(json!({"mode": "off"}));
    assert_eq!(n.call("PUT", "/api/v1/certauth", &admin(), mode.clone(), None).await.0, 428);
    assert_eq!(n.call("PUT", "/api/v1/certauth", &admin(), mode, Some(sig(ADMIN_PW))).await.0, 200);
    assert_eq!(n.call("POST", "/api/v1/certauth/mappings", &admin(), Some(json!({})), None).await.0, 428);
    assert_eq!(n.call("PUT", "/api/v1/limits/user/bob", &admin(), Some(json!({})), None).await.0, 428);
    // A malformed block is a 400.
    let (s, _) = n.call("DELETE", "/api/v1/groups/x", &bob(), None, Some(json!({"meaning": "Approved"}))).await;
    assert_eq!(s, 400);
}

#[tokio::test]
async fn restores_need_a_signature() {
    let n = node().await;
    n.security.signature_policy().set(SignedAction::Restores, true);
    let pass = "a long backup passphrase";
    let (s, job) = n
        .call("POST", "/api/v1/jobs", &admin(), Some(json!({"type": "config_backup", "passphrase": pass})), None)
        .await;
    assert_eq!(s, 202, "{job}");
    let id = job["id"].as_str().unwrap().to_string();
    let mut job = Value::Null;
    for _ in 0..500 {
        job = n.call("GET", &format!("/api/v1/jobs/{id}"), &admin(), None, None).await.1;
        if job["status"] == "succeeded" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let name = job["files"][0]["name"].as_str().unwrap();
    let r =
        Request::get(format!("/api/v1/jobs/{id}/files/{name}")).header("authorization", admin()).body(Body::empty());
    let res = n.app.clone().oneshot(r.unwrap()).await.unwrap();
    let file = base64::engine::general_purpose::STANDARD.encode(res.into_body().collect().await.unwrap().to_bytes());

    // A preview changes nothing: no signature needed.
    let preview = json!({"file": file, "passphrase": pass});
    assert_eq!(n.call("POST", "/api/v1/config/restore", &admin(), Some(preview.clone()), None).await.0, 200);
    // A body in another form is no preview.
    let list = json!([file, pass, "RESTORE"]);
    assert_eq!(n.call("POST", "/api/v1/config/restore", &admin(), Some(list), None).await.0, 428);
    // Restoring stored data is signed; a dry run and other jobs are not.
    let restore = json!({"type": "db_restore", "snapshot": "none", "confirm": "RESTORE"});
    let (s, e) = n.call("POST", "/api/v1/jobs", &admin(), Some(restore.clone()), None).await;
    assert_eq!((s, &e["signature_required"]["action"]), (428, &json!("restores")), "{e}");
    assert_ne!(n.call("POST", "/api/v1/jobs", &admin(), Some(restore), Some(sig(ADMIN_PW))).await.0, 428);
    let dry = json!({"type": "db_restore", "snapshot": "none", "dry_run": true});
    assert_ne!(n.call("POST", "/api/v1/jobs", &admin(), Some(dry), None).await.0, 428);
    let mut apply = preview;
    apply["confirm"] = json!("RESTORE");
    assert_eq!(n.call("POST", "/api/v1/config/restore", &admin(), Some(apply.clone()), None).await.0, 428);
    apply["signature"] = sig(ADMIN_PW);
    let (s, r) = n.call("POST", "/api/v1/config/restore", &admin(), Some(apply), None).await;
    assert_eq!(s, 200, "{r}");
    assert_eq!(r["applied"], true);
    assert_eq!(n.audit("config.restore").await["signature"]["action"], "restores");
}

#[tokio::test]
async fn signing_when_not_required_is_recorded() {
    let n = node().await;
    let mut body = json!({"name": "qa", "description": "Quality"});
    body["signature"] = sig(BOB_PW);
    assert_eq!(n.call("POST", "/api/v1/groups", &bob(), Some(body), None).await.0, 201);
    assert_eq!(n.audit("group.create").await["signature"]["user"], "bob");
    // The status endpoint tells the UI what is required.
    n.security.signature_policy().set(SignedAction::Deletes, true);
    let (_, st) = n.call("GET", "/api/v1/auth/status", &bob(), None, None).await;
    assert_eq!(st["policy"]["signatures_required"], json!(["deletes"]));
    assert_eq!(st["principal"]["full_name"], "Bob Builder");
    assert_eq!(st["policy"]["password_min_length"], 12);
}

#[tokio::test]
async fn password_length_and_idle_sessions() {
    let n = node().await;
    n.security.set_min_password_len(20);
    let (s, e) = n
        .call("POST", "/api/v1/users", &admin(), Some(json!({"name": "dan", "password": "fifteen chars!!"})), None)
        .await;
    assert_eq!(s, 400);
    assert!(e["errors"][0].as_str().unwrap().contains("20"), "{e}");

    n.security.set_session_limits(Duration::from_secs(3600), Duration::from_secs(600));
    let login = Request::post("/api/v1/auth/login")
        .header("content-type", "application/json")
        .body(Body::from(json!({"username": "bob", "password": BOB_PW}).to_string()))
        .unwrap();
    let (s, h, _) = send_full(&n.app, login).await;
    assert_eq!(s, 204);
    let cookie = h["set-cookie"].to_str().unwrap().split(';').next().unwrap().to_string();
    let status = |idle: u64| {
        Request::get("/api/v1/auth/status")
            .header("cookie", &cookie)
            .header("x-kairox-idle", idle.to_string())
            .body(Body::empty())
            .unwrap()
    };
    let who = |v: &Value| v["principal"]["kind"].as_str().unwrap_or("").to_string();
    let (_, _, v) = send_full(&n.app, status(5)).await;
    assert_eq!(who(&v), "user");
    // The UI reports 20 minutes without a key press or click: the session ends.
    let (_, _, v) = send_full(&n.app, status(1200)).await;
    assert_eq!(who(&v), "user", "this request still counts");
    let (_, _, v) = send_full(&n.app, status(0)).await;
    assert_eq!(who(&v), "anonymous", "signed out after the idle limit");
}
