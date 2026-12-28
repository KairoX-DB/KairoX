//! IEC 62443-4-2 SL2 gaps closed in phase 4: the sign-in notice (CR 1.12),
//! API key expiry (CR 1.5), account lockout (CR 1.11), browser security
//! headers and the Origin check (CR 3.1, 2.1), and audit-safe changes
//! (CR 2.10).

use async_trait::async_trait;
use axum::{Router, body::Body, http::Request};
use base64::Engine;
use kairox_api::{Api, ApiOptions, Limits, router_with};
use kairox_auth::{AccessMode, AuditEvent, AuditQuery, AuditStore, MemoryAuditStore, MemorySecretStore, Security};
use kairox_integration_tests::send_full;
use kairox_storage::memory::MemoryStore;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

const ADMIN_PW: &str = "correct horse battery";
const ANN_PW: &str = "ann's long password";
const HOST: &str = "historian.example:8080";

/// An audit store that fails while `broken` is set (a Cassandra outage).
#[derive(Default)]
struct FlakyAudit {
    inner: MemoryAuditStore,
    broken: AtomicBool,
}

#[async_trait]
impl AuditStore for FlakyAudit {
    async fn append(&self, e: &AuditEvent) -> kairox_core::Result<()> {
        if self.broken.load(Ordering::SeqCst) {
            return Err(kairox_core::Error::Unavailable("audit store down".into()));
        }
        self.inner.append(e).await
    }
    async fn query(&self, q: &AuditQuery) -> kairox_core::Result<Vec<AuditEvent>> {
        self.inner.query(q).await
    }
}

struct Node {
    app: Router,
    security: Arc<Security>,
    audit: Arc<FlakyAudit>,
}

fn basic(user: &str, pass: &str) -> String {
    format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}")))
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64
}

fn admin() -> String {
    basic("admin", ADMIN_PW)
}

async fn node(secure: bool, ui: Option<std::path::PathBuf>) -> Node {
    let audit = Arc::new(FlakyAudit::default());
    let security = Arc::new(
        Security::open(AccessMode::Authenticated, Arc::new(MemorySecretStore::default()))
            .await
            .with_audit(audit.clone()),
    );
    security.setup(&security.setup_token().unwrap(), ADMIN_PW).await.unwrap();
    let opts = ApiOptions { security: security.clone(), secure_cookie: secure, ui_dir: ui, admin: true, jobs: None };
    let app = router_with(Api::new(Arc::new(MemoryStore::new()), Limits::default()), opts);
    let n = Node { app, security, audit };
    let ann = json!({"name": "ann", "full_name": "Ann Example", "password": ANN_PW});
    assert_eq!(n.call("POST", "/api/v1/users", &[("authorization", &admin())], Some(ann)).await.0, 201);
    n
}

impl Node {
    async fn call(&self, method: &str, path: &str, headers: &[(&str, &str)], body: Option<Value>) -> (u16, Value) {
        let (s, _, v) = self.full(method, path, headers, body).await;
        (s, v)
    }

    async fn full(
        &self,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<Value>,
    ) -> (u16, axum::http::HeaderMap, Value) {
        let mut b = Request::builder().method(method).uri(path).header("host", HOST);
        for (k, v) in headers {
            b = b.header(*k, *v);
        }
        let req = match body {
            Some(v) => b.header("content-type", "application/json").body(Body::from(v.to_string())),
            None => b.body(Body::empty()),
        }
        .unwrap();
        send_full(&self.app, req).await
    }

    async fn audit(&self, action: &str) -> Vec<Value> {
        let (s, a) =
            self.call("GET", &format!("/api/v1/audit?action={action}"), &[("authorization", &admin())], None).await;
        assert_eq!(s, 200, "{a}");
        a["events"].as_array().unwrap().clone()
    }

    /// Sign in to the UI; returns the cookie.
    async fn login(&self, user: &str, pw: &str, extra: Value) -> (u16, Value, Option<String>) {
        let mut body = json!({"username": user, "password": pw});
        body.as_object_mut().unwrap().extend(extra.as_object().cloned().unwrap_or_default());
        let (s, h, v) = self.full("POST", "/api/v1/auth/login", &[], Some(body)).await;
        let cookie = h.get("set-cookie").map(|c| c.to_str().unwrap().split(';').next().unwrap().to_string());
        (s, v, cookie)
    }
}

#[tokio::test]
async fn sign_in_notice() {
    let n = node(false, None).await;
    let (_, st) = n.call("GET", "/api/v1/auth/status", &[], None).await;
    assert_eq!((st["login_banner"].as_str(), st["login_banner_must_accept"].as_bool()), (Some(""), Some(false)));

    n.security.set_login_banner("Authorized use only.\nActivity is recorded.", true);
    let (_, st) = n.call("GET", "/api/v1/auth/status", &[], None).await;
    assert_eq!(st["login_banner"], "Authorized use only.\nActivity is recorded.", "API clients get the notice");
    assert_eq!(st["login_banner_must_accept"], true);
    let (s, v, _) = n.login("ann", ANN_PW, json!({})).await;
    assert_eq!(s, 400, "the notice must be accepted: {v}");
    assert!(v["errors"][0].as_str().unwrap().contains("system use notice"));
    let (s, _, cookie) = n.login("ann", ANN_PW, json!({"accept_banner": true})).await;
    assert_eq!(s, 204);
    assert!(cookie.is_some());
    let ev = &n.audit("auth.login").await[0];
    assert_eq!((ev["outcome"].as_str(), ev["detail"].as_str()), (Some("ok"), Some("system use notice accepted")));

    // Shown but not required: sign-in works without accepting.
    n.security.set_login_banner("Authorized use only.", false);
    assert_eq!(n.login("ann", ANN_PW, json!({})).await.0, 204);
}

#[tokio::test]
async fn api_keys_expire_and_respect_the_longest_life() {
    let n = node(false, None).await;
    let a = admin();
    let auth = [("authorization", a.as_str())];
    let now = now_ms();
    let day = 86_400_000;
    let (s, v) = n
        .call(
            "POST",
            "/api/v1/apikeys",
            &auth,
            Some(json!({"name": "old", "permission": "read", "expires": now - day})),
        )
        .await;
    assert_eq!(s, 400, "expiry in the past: {v}");
    let (s, v) = n
        .call(
            "POST",
            "/api/v1/apikeys",
            &auth,
            Some(json!({"name": "meter", "permission": "read", "expires": now + day})),
        )
        .await;
    assert_eq!(s, 201, "{v}");
    assert_eq!(v["key"]["expires"], now + day);
    let (id, secret) = (v["key"]["id"].as_str().unwrap().to_string(), v["secret"].as_str().unwrap().to_string());
    let bearer = format!("Bearer {secret}");
    let key_auth = [("authorization", bearer.as_str())];
    assert_eq!(n.call("GET", "/api/v1/metricnames", &key_auth, None).await.0, 200);
    let (_, st) = n.call("GET", "/api/v1/auth/status", &key_auth, None).await;
    assert_eq!(st["principal"]["expires"], now + day, "a client can see when its key expires");
    let created = n.audit("apikey.create").await;
    assert!(created.iter().any(|e| e["outcome"] == "ok" && e["detail"].as_str().unwrap().contains("expires")));

    // Expired (made so directly: the API refuses past dates): refused, with a clear message, and audited.
    n.security.update_key(&id, None, Some(Some(now - 1000))).await.unwrap();
    let (s, v) = n.call("GET", "/api/v1/metricnames", &key_auth, None).await;
    assert_eq!(s, 401);
    assert!(v["errors"][0].as_str().unwrap().contains("expired"), "{v}");
    let failed = n.audit("auth.failed").await;
    assert!(failed[0]["detail"].as_str().unwrap().contains("expired"), "{failed:?}");

    // Edit: extend, rename, remove the expiry.
    let (s, v) =
        n.call("PATCH", &format!("/api/v1/apikeys/{id}"), &auth, Some(json!({"expires": now + 2 * day}))).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(n.call("GET", "/api/v1/metricnames", &key_auth, None).await.0, 200, "works again");
    let (s, v) = n
        .call("PATCH", &format!("/api/v1/apikeys/{id}"), &auth, Some(json!({"name": "meter 2", "expires": null})))
        .await;
    assert_eq!(s, 200);
    assert!(v["key"].get("expires").is_none() && v["key"]["name"] == "meter 2", "{v}");
    let updates = n.audit("apikey.update").await;
    assert!(updates.iter().all(|e| e["target"] == id.as_str()));
    assert!(updates.iter().any(|e| e["detail"].as_str().unwrap().contains("never expires")), "{updates:?}");
    assert_eq!(n.call("PATCH", "/api/v1/apikeys/nope", &auth, Some(json!({"name": "x"}))).await.0, 404);

    // A longest key life: new keys and changed expiries must stay within it.
    n.security.set_key_max_days(30);
    let (_, st) = n.call("GET", "/api/v1/auth/status", &auth, None).await;
    assert_eq!(st["policy"]["api_key_max_days"], 30);
    let (s, v) = n.call("POST", "/api/v1/apikeys", &auth, Some(json!({"name": "x", "permission": "read"}))).await;
    assert_eq!(s, 400);
    assert!(v["errors"][0].as_str().unwrap().contains("30 days"), "{v}");
    let far = json!({"name": "x", "permission": "read", "expires": now + 31 * day});
    assert_eq!(n.call("POST", "/api/v1/apikeys", &auth, Some(far)).await.0, 400);
    let ok = json!({"name": "x", "permission": "read", "expires": now + 29 * day});
    assert_eq!(n.call("POST", "/api/v1/apikeys", &auth, Some(ok)).await.0, 201);
    let (s, _) = n.call("PATCH", &format!("/api/v1/apikeys/{id}"), &auth, Some(json!({"expires": null}))).await;
    assert_eq!(s, 400, "cannot remove the expiry beyond the longest life");
}

#[tokio::test]
async fn accounts_lock_after_failed_sign_ins_and_admins_unlock_them() {
    let n = node(false, None).await;
    n.security.set_lockout_policy(3, Duration::from_secs(900), Duration::from_secs(900));
    let a = admin();
    let auth = [("authorization", a.as_str())];
    let (_, st) = n.call("GET", "/api/v1/auth/status", &[], None).await;
    assert_eq!(
        (st["policy"]["lockout_failures"].as_u64(), st["policy"]["lockout_minutes"].as_u64()),
        (Some(3), Some(15))
    );

    // Two wrong sign-ins and one wrong Basic password lock the account.
    for _ in 0..2 {
        assert_eq!(n.login("ann", "not the password", json!({})).await.0, 401);
    }
    let wrong = basic("ann", "still wrong");
    let (s, v) = n.call("GET", "/api/v1/metricnames", &[("authorization", wrong.as_str())], None).await;
    assert_eq!(s, 401);
    assert!(v["errors"][0].as_str().unwrap().contains("locked"), "{v}");
    // Now even the right password is refused, in the UI and with Basic.
    let (s, v, _) = n.login("ann", ANN_PW, json!({})).await;
    assert_eq!(s, 401);
    assert!(v["errors"][0].as_str().unwrap().contains("locked"), "{v}");
    let right = basic("ann", ANN_PW);
    assert_eq!(n.call("GET", "/api/v1/metricnames", &[("authorization", right.as_str())], None).await.0, 401);
    let lock = &n.audit("account.lock").await[0];
    assert_eq!((lock["target"].as_str(), lock["actor"].as_str()), (Some("ann"), Some("system")));
    let login = &n.audit("auth.login").await[0];
    assert!(login["detail"].as_str().unwrap().contains("locked"), "{login}");

    // The Users page lists the lock; an administrator unlocks (audited).
    let (s, v) = n.call("GET", "/api/v1/lockouts", &auth, None).await;
    assert_eq!(s, 200);
    assert_eq!(v["lockouts"][0]["user"], "ann");
    assert!(v["lockouts"][0]["locked_until"].as_i64().unwrap() > now_ms());
    assert_eq!(n.call("DELETE", "/api/v1/lockouts/ann", &auth, None).await.0, 204);
    assert_eq!(n.call("DELETE", "/api/v1/lockouts/ann", &auth, None).await.0, 404);
    let unlock = &n.audit("account.unlock").await[0];
    assert_eq!((unlock["target"].as_str(), unlock["actor"].as_str()), (Some("ann"), Some("admin")));
    assert_eq!(n.login("ann", ANN_PW, json!({})).await.0, 204);
    assert_eq!(n.call("GET", "/api/v1/lockouts", &auth, None).await.1["lockouts"], json!([]));
    // Only administrators see or clear locks.
    let ann = basic("ann", ANN_PW);
    assert_eq!(n.call("GET", "/api/v1/lockouts", &[("authorization", ann.as_str())], None).await.0, 403);
}

#[tokio::test]
async fn failed_signatures_count_towards_the_lockout() {
    let n = node(false, None).await;
    n.security.set_lockout_policy(2, Duration::from_secs(900), Duration::from_secs(900));
    let a = admin();
    let make_admin = json!({"admin": true});
    assert_eq!(n.call("PUT", "/api/v1/users/ann", &[("authorization", &a)], Some(make_admin)).await.0, 200);
    n.security.signature_policy().set(kairox_auth::SignedAction::Accounts, true);
    let ann = basic("ann", ANN_PW);
    let signed = json!({"name": "g", "signature": {"password": "wrong", "meaning": "Approved", "reason": "test"}});
    for _ in 0..2 {
        let (s, v) = n.call("POST", "/api/v1/groups", &[("authorization", &ann)], Some(signed.clone())).await;
        assert_eq!(s, 403, "{v}");
    }
    let (s, v) = n.call("GET", "/api/v1/users", &[("authorization", &ann)], None).await;
    assert_eq!(s, 401, "two failed signatures locked ann: {v}");
    assert!(v["errors"][0].as_str().unwrap().contains("locked"), "{v}");
    assert_eq!(n.audit("esign.failed").await.len(), 2);
    assert_eq!(n.audit("account.lock").await.len(), 1);
}

#[tokio::test]
async fn browser_security_headers() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("index.html"), "<html>ui</html>").unwrap();
    for secure in [false, true] {
        let n = node(secure, Some(dir.path().to_path_buf())).await;
        for path in ["/", "/security/users", "/api/v1/version"] {
            let req = Request::get(path).header("host", HOST).body(Body::empty()).unwrap();
            let res = tower::ServiceExt::oneshot(n.app.clone(), req).await.unwrap();
            assert_eq!(res.status(), 200, "{path}");
            let h = res.headers();
            let csp = h["content-security-policy"].to_str().unwrap();
            assert!(csp.contains("default-src 'self'") && csp.contains("script-src 'self';"), "{csp}");
            assert!(!csp.contains("script-src 'self' 'unsafe-inline'"), "no inline scripts: {csp}");
            assert!(csp.contains("frame-ancestors 'none'"), "{csp}");
            assert_eq!(h["referrer-policy"], "same-origin");
            assert_eq!(h["x-content-type-options"], "nosniff");
            assert_eq!(h["x-frame-options"], "DENY");
            assert!(h["permissions-policy"].to_str().unwrap().contains("camera=()"));
            assert_eq!(h.contains_key("strict-transport-security"), secure, "HSTS only on HTTPS");
        }
    }
}

#[tokio::test]
async fn answers_are_not_cached_and_the_cookie_is_secure_behind_an_https_proxy() {
    let n = node(false, None).await;
    for (path, auth) in [("/api/v1/users", true), ("/api/v1/users", false), ("/api/v1/auth/status", false)] {
        let a = admin();
        let headers = if auth { vec![("authorization", a.as_str())] } else { vec![] };
        let (_, h, _) = n.full("GET", path, &headers, None).await;
        assert_eq!(h["cache-control"], "no-store", "{path}");
    }
    let origin = format!("https://{HOST}");
    let login = json!({"username": "ann", "password": ANN_PW});
    for (headers, secure) in [
        (vec![], false),
        (vec![("x-forwarded-proto", "http")], false),
        (vec![("x-forwarded-proto", "https")], true),
        (vec![("origin", origin.as_str())], true),
    ] {
        let (s, h, _) = n.full("POST", "/api/v1/auth/login", &headers, Some(login.clone())).await;
        assert_eq!(s, 204);
        assert_eq!(h["set-cookie"].to_str().unwrap().contains("; Secure"), secure, "{headers:?}");
    }
}

#[tokio::test]
async fn changes_with_the_session_cookie_must_come_from_this_server() {
    let n = node(false, None).await;
    let (s, _, cookie) = n.login("admin", ADMIN_PW, json!({})).await;
    assert_eq!(s, 204);
    let cookie = cookie.unwrap();
    let group = |name: &str| Some(json!({"name": name}));
    let from = |origin: &'static str| [("cookie", cookie.as_str()), ("origin", origin)];
    // From another site: refused and audited.
    let (s, v) = n.call("POST", "/api/v1/groups", &from("https://evil.example"), group("g1")).await;
    assert_eq!(s, 403, "{v}");
    assert!(v["errors"][0].as_str().unwrap().contains("evil.example"));
    let (_, list) = n.call("GET", "/api/v1/groups", &[("authorization", &admin())], None).await;
    assert_eq!(list["groups"], json!([]), "nothing created");
    assert_eq!(n.audit("access.cross_site").await[0]["target"], "/api/v1/groups");
    let referer = [("cookie", cookie.as_str()), ("referer", "https://evil.example/page")];
    assert_eq!(n.call("POST", "/api/v1/groups", &referer, group("g1")).await.0, 403);
    // Logging someone in from another site is refused too.
    let (s, _, _) = n
        .full(
            "POST",
            "/api/v1/auth/login",
            &[("origin", "https://evil.example")],
            Some(json!({"username": "ann", "password": ANN_PW})),
        )
        .await;
    assert_eq!(s, 403);
    // From this server's own pages (or without Origin, not a browser): fine.
    assert_eq!(n.call("POST", "/api/v1/groups", &from("http://historian.example:8080"), group("g1")).await.0, 201);
    assert_eq!(n.call("POST", "/api/v1/groups", &[("cookie", cookie.as_str())], group("g2")).await.0, 201);
    // Reads are not checked; API keys and Basic credentials are not affected.
    assert_eq!(n.call("GET", "/api/v1/groups", &from("https://evil.example"), None).await.0, 200);
    let a = admin();
    let basic_from = [("authorization", a.as_str()), ("origin", "https://evil.example")];
    assert_eq!(n.call("POST", "/api/v1/groups", &basic_from, group("g3")).await.0, 201);
    // A trusted address (a reverse proxy's public name) is accepted.
    n.security.set_trusted_origins(vec!["https://historian.example.com".into()]);
    assert_eq!(n.call("POST", "/api/v1/groups", &from("https://historian.example.com"), group("g4")).await.0, 201);
}

#[tokio::test]
async fn changes_are_refused_while_the_audit_log_cannot_record_them() {
    let n = node(false, None).await;
    let a = admin();
    let auth = [("authorization", a.as_str())];
    let changes: Vec<(&str, &str, Option<Value>)> = vec![
        ("POST", "/api/v1/users", Some(json!({"name": "eve", "password": "eve's long password"}))),
        ("PUT", "/api/v1/users/ann", Some(json!({"disabled": true}))),
        ("DELETE", "/api/v1/users/ann", None),
        ("POST", "/api/v1/groups", Some(json!({"name": "ops"}))),
        (
            "POST",
            "/api/v1/acl",
            Some(json!({"subject": {"kind": "user", "name": "ann"}, "pattern": "*", "permission": "read"})),
        ),
        ("POST", "/api/v1/apikeys", Some(json!({"name": "k", "permission": "read"}))),
        ("DELETE", "/api/v1/lockouts/ann", None),
        ("POST", "/api/v1/datapoints/delete", Some(json!({"start_absolute": 0, "metrics": [{"name": "m"}]}))),
        ("DELETE", "/api/v1/metric/m", None),
        ("POST", "/api/v1/annotations", Some(json!({"metrics": ["m"], "time": 1000, "text": "x"}))),
        ("POST", "/api/v1/assets", Some(json!({"name": "Site", "level": "site"}))),
        ("POST", "/api/v1/compression/rules", Some(json!({"metric": "m", "mode": "deadband", "deviation": 1}))),
        ("POST", "/api/v1/auth/password", Some(json!({"current": ADMIN_PW, "new": "another long password"}))),
    ];
    let points = json!([{"name": "m", "tags": {"h": "a"}, "datapoints": [[1000, 1]]}]);
    assert_eq!(n.call("POST", "/api/v1/datapoints", &auth, Some(points)).await.0, 204);

    // Off (the default): changes go ahead when the audit log fails.
    n.audit.broken.store(true, Ordering::SeqCst);
    assert_eq!(n.call("POST", "/api/v1/groups", &auth, Some(json!({"name": "first"}))).await.0, 201);

    // On: every change is refused with 503 and not made.
    n.security.set_audit_required(true);
    for (m, p, b) in &changes {
        let (s, v) = n.call(m, p, &auth, b.clone()).await;
        assert_eq!(s, 503, "{m} {p}: {v}");
        assert!(v["errors"][0].as_str().unwrap().contains("audit log"), "{v}");
    }
    let (_, users) = n.call("GET", "/api/v1/users", &auth, None).await;
    assert_eq!(users["users"].as_array().unwrap().len(), 1, "eve not created, ann not deleted");
    assert_eq!(users["users"][0]["disabled"], false);
    let (_, q) = n
        .call("POST", "/api/v1/datapoints/query", &auth, Some(json!({"start_absolute": 0, "metrics": [{"name": "m"}]})))
        .await;
    assert_eq!(q["queries"][0]["sample_size"], 1, "data not deleted");
    // Reads, writes of data and signing out still work.
    assert_eq!(n.call("GET", "/api/v1/groups", &auth, None).await.0, 200);
    let more = json!([{"name": "m", "tags": {"h": "a"}, "datapoints": [[2000, 2]]}]);
    assert_eq!(n.call("POST", "/api/v1/datapoints", &auth, Some(more)).await.0, 204);
    assert_eq!(n.call("POST", "/api/v1/auth/logout", &[], None).await.0, 204);

    // The audit log works again: changes are made, each recorded once with its result.
    n.audit.broken.store(false, Ordering::SeqCst);
    for i in [0, 3, 5] {
        let (m, p, b) = &changes[i];
        let (s, v) = n.call(m, p, &auth, b.clone()).await;
        assert!(s < 300, "{m} {p}: {s} {v}");
    }
    let all = n.audit("").await;
    assert!(all.iter().all(|e| e["outcome"] != "pending"), "pending records replaced: {all:?}");
    let created = n.audit("user.create").await;
    assert_eq!(created.len(), 2, "ann at start, eve now: {created:?}");
    assert_eq!(created[0]["outcome"], "ok");
    // A failed change is recorded with its result too.
    let (s, _) = n.call("POST", "/api/v1/groups", &auth, Some(json!({"name": "ops"}))).await;
    assert_eq!(s, 400, "already exists");
    let groups = n.audit("group.create").await;
    assert!(groups.iter().any(|e| e["outcome"] == "failed"), "{groups:?}");
    let (_, st) = n.call("GET", "/api/v1/auth/status", &auth, None).await;
    assert_eq!(st["policy"]["audit_required"], true);
}
