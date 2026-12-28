//! Background jobs over the REST API: export, download, import, ownership,
//! configuration backup and restore.

use axum::{Router, body::Body, http::Request};
use base64::Engine;
use http_body_util::BodyExt;
use kairox_api::{Api, ApiOptions, Limits, router_with};
use kairox_auth::{AccessMode, MemorySecretStore, Permission, SecretStore, Security};
use kairox_integration_tests::send_full;
use kairox_jobs::{Jobs, JobsConfig};
use kairox_storage::memory::MemoryStore;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

const PASSWORD: &str = "correct horse battery";

struct Node {
    app: Router,
    security: Arc<Security>,
    secrets: Arc<dyn SecretStore>,
    _dir: tempfile::TempDir,
}

async fn node(mode: AccessMode) -> Node {
    let dir = tempfile::tempdir().unwrap();
    let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::default());
    let security = Arc::new(Security::open(mode, secrets.clone()).await);
    let store: Arc<dyn kairox_storage::Storage> = Arc::new(MemoryStore::new());
    let mut cfg = JobsConfig::new(dir.path());
    cfg.points_per_sec = 0;
    let jobs =
        Jobs::open(store.clone(), Arc::new(MemorySecretStore::default()), secrets.clone(), None, cfg).await.unwrap();
    let opts =
        ApiOptions { security: security.clone(), secure_cookie: false, ui_dir: None, admin: true, jobs: Some(jobs) };
    Node { app: router_with(Api::new(store, Limits::default()), opts), security, secrets, _dir: dir }
}

fn basic(user: &str, pass: &str) -> String {
    format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}")))
}

fn req(method: &str, path: &str, auth: Option<&str>, body: Option<Value>) -> Request<Body> {
    let mut b = Request::builder().method(method).uri(path);
    if let Some(a) = auth {
        b = b.header("authorization", a);
    }
    match body {
        Some(v) => b.header("content-type", "application/json").body(Body::from(v.to_string())),
        None => b.body(Body::empty()),
    }
    .unwrap()
}

async fn raw(app: &Router, r: Request<Body>) -> (u16, axum::http::HeaderMap, Vec<u8>) {
    let res = app.clone().oneshot(r).await.unwrap();
    let s = res.status().as_u16();
    let h = res.headers().clone();
    (s, h, res.into_body().collect().await.unwrap().to_bytes().to_vec())
}

async fn wait_done(app: &Router, id: &str, auth: Option<&str>) -> Value {
    for _ in 0..500 {
        let (s, _, j) = send_full(app, req("GET", &format!("/api/v1/jobs/{id}"), auth, None)).await;
        assert_eq!(s, 200, "{j}");
        if ["succeeded", "failed", "cancelled"].contains(&j["status"].as_str().unwrap()) {
            return j;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("job {id} did not finish");
}

#[tokio::test]
async fn export_download_and_import() {
    let a = node(AccessMode::Passwordless).await;
    a.security.setup(&a.security.setup_token().unwrap(), PASSWORD).await.unwrap();
    let admin = basic("admin", PASSWORD);
    // Data is open in passwordless mode, the UI's job endpoints are not.
    let (s, _, _) = send_full(&a.app, req("GET", "/api/v1/jobs", None, None)).await;
    assert_eq!(s, 401);
    let body = json!([
        {"name": "plant.temp", "tags": {"site": "p1"}, "datapoints": [[1000, 1.5], [2000, 2, "bad"]]},
        {"name": "plant.flow", "tags": {"site": "p2"}, "datapoints": [[1000, 7]]}
    ]);
    let (s, _, _) = send_full(&a.app, req("POST", "/api/v1/datapoints", None, Some(body))).await;
    assert_eq!(s, 204);

    let spec = json!({"type": "export", "metrics": ["plant.*"], "start": 0, "end": 10_000, "format": "jsonl", "compression": "none"});
    let (s, _, job) = send_full(&a.app, req("POST", "/api/v1/jobs", Some(&admin), Some(spec))).await;
    assert_eq!(s, 202, "{job}");
    let id = job["id"].as_str().unwrap().to_string();
    let job = wait_done(&a.app, &id, Some(&admin)).await;
    assert_eq!(job["status"], "succeeded", "{job}");
    assert_eq!(job["progress"]["points"], 3);
    assert!(job["expires"].as_i64().unwrap() > job["finished"].as_i64().unwrap());

    let (s, _, list) = send_full(&a.app, req("GET", "/api/v1/jobs", Some(&admin), None)).await;
    assert_eq!(s, 200);
    assert_eq!(list["jobs"].as_array().unwrap().len(), 1);

    let (s, h, file) =
        raw(&a.app, req("GET", &format!("/api/v1/jobs/{id}/files/data.jsonl"), Some(&admin), None)).await;
    assert_eq!(s, 200);
    assert!(h["content-disposition"].to_str().unwrap().contains("data.jsonl"));
    assert_eq!(String::from_utf8_lossy(&file).lines().count(), 2);
    let (s, _, _) = raw(&a.app, req("GET", &format!("/api/v1/jobs/{id}/files/..%2Fx"), Some(&admin), None)).await;
    assert_eq!(s, 404);

    // Import the file into another node: dry run first, then for real.
    let b = node(AccessMode::Passwordless).await;
    b.security.setup(&b.security.setup_token().unwrap(), PASSWORD).await.unwrap();
    for dry in [true, false] {
        let r = Request::post(format!("/api/v1/jobs/import?dry_run={dry}&file_name=data.jsonl"))
            .header("authorization", &admin)
            .body(Body::from(file.clone()))
            .unwrap();
        let (s, _, job) = send_full(&b.app, r).await;
        assert_eq!(s, 202, "{job}");
        let job = wait_done(&b.app, job["id"].as_str().unwrap(), Some(&admin)).await;
        assert_eq!(job["status"], "succeeded", "{job}");
        assert_eq!(job["summary"]["points"], 3);
        assert_eq!(job["spec"]["file_name"], "data.jsonl");
    }
    let q = json!({"start_absolute": 0, "metrics": [{"name": "plant.temp", "include_quality": true}]});
    let (_, _, res) = send_full(&b.app, req("POST", "/api/v1/datapoints/query", None, Some(q))).await;
    assert_eq!(res["queries"][0]["results"][0]["values"], json!([[1000, 1.5, "good"], [2000, 2, "bad"]]));

    let (s, _, e) = send_full(
        &b.app,
        Request::post("/api/v1/jobs/import").header("authorization", &admin).body(Body::empty()).unwrap(),
    )
    .await;
    assert_eq!(s, 400, "{e}");
    let (s, _, _) = send_full(
        &a.app,
        req("POST", "/api/v1/jobs", Some(&admin), Some(json!({"type": "export", "metrics": [], "start": 0}))),
    )
    .await;
    assert_eq!(s, 400);

    let (s, _, _) = send_full(&a.app, req("DELETE", &format!("/api/v1/jobs/{id}"), Some(&admin), None)).await;
    assert_eq!(s, 204);
    let (s, _, _) = send_full(&a.app, req("GET", &format!("/api/v1/jobs/{id}"), Some(&admin), None)).await;
    assert_eq!(s, 404);
}

#[tokio::test]
async fn ownership_and_permissions() {
    let n = node(AccessMode::Authenticated).await;
    n.security.setup(&n.security.setup_token().unwrap(), PASSWORD).await.unwrap();
    let admin = basic("admin", PASSWORD);
    let (_, reader) = n.security.create_key("reader", Permission::Read, vec![]).await.unwrap();
    let reader = format!("Bearer {reader}");

    let spec = json!({"type": "export", "metrics": ["x"], "start": 0, "end": 1});
    let (s, _, _) = send_full(&n.app, req("POST", "/api/v1/jobs", None, Some(spec.clone()))).await;
    assert_eq!(s, 401);
    let (s, _, job) = send_full(&n.app, req("POST", "/api/v1/jobs", Some(&admin), Some(spec.clone()))).await;
    assert_eq!(s, 202);
    let admin_job = job["id"].as_str().unwrap().to_string();
    let (s, _, job) = send_full(&n.app, req("POST", "/api/v1/jobs", Some(&reader), Some(spec))).await;
    assert_eq!(s, 202);
    assert!(job["owner"].as_str().unwrap().starts_with("api_key:"));

    // A key sees only its own jobs; the admin sees all.
    let (_, _, l) = send_full(&n.app, req("GET", "/api/v1/jobs", Some(&reader), None)).await;
    assert_eq!(l["jobs"].as_array().unwrap().len(), 1);
    let (_, _, l) = send_full(&n.app, req("GET", "/api/v1/jobs", Some(&admin), None)).await;
    assert_eq!(l["jobs"].as_array().unwrap().len(), 2);
    let (s, _, _) = send_full(&n.app, req("GET", &format!("/api/v1/jobs/{admin_job}"), Some(&reader), None)).await;
    assert_eq!(s, 404);
    let (s, _, _) = send_full(&n.app, req("DELETE", &format!("/api/v1/jobs/{admin_job}"), Some(&reader), None)).await;
    assert_eq!(s, 404);

    // Importing needs write; backups need admin.
    let r = Request::post("/api/v1/jobs/import").header("authorization", &reader).body(Body::from("{}")).unwrap();
    assert_eq!(send_full(&n.app, r).await.0, 403);
    let backup = json!({"type": "config_backup", "passphrase": "long enough passphrase"});
    let (s, _, _) = send_full(&n.app, req("POST", "/api/v1/jobs", Some(&reader), Some(backup))).await;
    assert_eq!(s, 403);
    let restore = json!({"file": "", "passphrase": "x"});
    let (s, _, _) = send_full(&n.app, req("POST", "/api/v1/config/restore", Some(&reader), Some(restore))).await;
    assert_eq!(s, 403);
}

#[tokio::test]
async fn config_backup_and_restore() {
    let n = node(AccessMode::Authenticated).await;
    n.security.setup(&n.security.setup_token().unwrap(), PASSWORD).await.unwrap();
    let admin = basic("admin", PASSWORD);
    let (key, secret) = n.security.create_key("k1", Permission::ReadWrite, vec![]).await.unwrap();

    let pass = "a long backup passphrase";
    let (s, _, job) = send_full(
        &n.app,
        req("POST", "/api/v1/jobs", Some(&admin), Some(json!({"type": "config_backup", "passphrase": pass}))),
    )
    .await;
    assert_eq!(s, 202, "{job}");
    assert!(!job.to_string().contains(pass));
    let job = wait_done(&n.app, job["id"].as_str().unwrap(), Some(&admin)).await;
    assert_eq!(job["status"], "succeeded", "{job}");
    let name = job["files"][0]["name"].as_str().unwrap();
    let (s, _, file) = raw(
        &n.app,
        req("GET", &format!("/api/v1/jobs/{}/files/{name}", job["id"].as_str().unwrap()), Some(&admin), None),
    )
    .await;
    assert_eq!(s, 200);
    let file = base64::engine::general_purpose::STANDARD.encode(file);

    // Revoke the key, then restore it from the backup.
    assert!(n.security.revoke_key(&key.id).await.unwrap());
    let bearer = format!("Bearer {secret}");
    assert_eq!(send_full(&n.app, req("GET", "/api/v1/metricnames", Some(&bearer), None)).await.0, 401);

    let wrong = json!({"file": file, "passphrase": "not the passphrase"});
    let (s, _, e) = send_full(&n.app, req("POST", "/api/v1/config/restore", Some(&admin), Some(wrong))).await;
    assert_eq!(s, 400, "{e}");
    let preview = json!({"file": file, "passphrase": pass});
    let (s, _, r) = send_full(&n.app, req("POST", "/api/v1/config/restore", Some(&admin), Some(preview))).await;
    assert_eq!(s, 200, "{r}");
    assert_eq!(r["added"], json!([format!("apikey/{}", key.id)]));
    assert_eq!(r["applied"], false);
    assert_eq!(send_full(&n.app, req("GET", "/api/v1/metricnames", Some(&bearer), None)).await.0, 401);

    let apply = json!({"file": file, "passphrase": pass, "confirm": "RESTORE"});
    let (s, _, r) = send_full(&n.app, req("POST", "/api/v1/config/restore", Some(&admin), Some(apply))).await;
    assert_eq!(s, 200, "{r}");
    assert_eq!(r["applied"], true);
    assert_eq!(send_full(&n.app, req("GET", "/api/v1/metricnames", Some(&bearer), None)).await.0, 200);
    assert!(n.secrets.list().await.unwrap().iter().any(|(k, _)| k == &format!("apikey/{}", key.id)));
}

#[tokio::test]
async fn schedules_are_admin_only() {
    let n = node(AccessMode::Authenticated).await;
    n.security.setup(&n.security.setup_token().unwrap(), PASSWORD).await.unwrap();
    let admin = basic("admin", PASSWORD);
    let (_, secret) = n.security.create_key("k1", Permission::ReadWrite, vec![]).await.unwrap();
    let key = format!("Bearer {secret}");
    let body = json!({"name": "nightly", "every_hours": 24,
        "job": {"type": "config_backup", "passphrase": "nightly backup passphrase"}});

    let (s, _, _) = send_full(&n.app, req("POST", "/api/v1/schedules", Some(&key), Some(body.clone()))).await;
    assert_eq!(s, 403);
    let (s, _, _) = send_full(&n.app, req("GET", "/api/v1/schedules", Some(&key), None)).await;
    assert_eq!(s, 403);

    let (s, _, sched) = send_full(&n.app, req("POST", "/api/v1/schedules", Some(&admin), Some(body))).await;
    assert_eq!(s, 201, "{sched}");
    assert!(!sched.to_string().contains("nightly backup passphrase"));
    let id = sched["id"].as_str().unwrap();
    let (s, _, list) = send_full(&n.app, req("GET", "/api/v1/schedules", Some(&admin), None)).await;
    assert_eq!(s, 200);
    assert_eq!(list["schedules"].as_array().unwrap().len(), 1);

    let (s, _, job) = send_full(&n.app, req("POST", &format!("/api/v1/schedules/{id}/run"), Some(&admin), None)).await;
    assert_eq!(s, 202, "{job}");
    let job = wait_done(&n.app, job["id"].as_str().unwrap(), Some(&admin)).await;
    assert_eq!(job["status"], "succeeded", "{job}");

    let bad = json!({"name": "x", "every_hours": 0, "job": {"type": "export", "metrics": ["a"], "lookback_hours": 1}});
    let (s, _, _) = send_full(&n.app, req("POST", "/api/v1/schedules", Some(&admin), Some(bad))).await;
    assert_eq!(s, 400);
    let (s, _, _) = send_full(&n.app, req("DELETE", &format!("/api/v1/schedules/{id}"), Some(&admin), None)).await;
    assert_eq!(s, 204);
    let (s, _, _) = send_full(&n.app, req("POST", &format!("/api/v1/schedules/{id}/run"), Some(&admin), None)).await;
    assert_eq!(s, 404);
}

#[tokio::test]
async fn encrypted_export_in_object_storage() {
    let dir = tempfile::tempdir().unwrap();
    let bucket = dir.path().join("bucket");
    let security = Arc::new(Security::in_memory(AccessMode::Passwordless));
    let store: Arc<dyn kairox_storage::Storage> = Arc::new(MemoryStore::new());
    let mut cfg = JobsConfig::new(dir.path().join("jobs"));
    cfg.points_per_sec = 0;
    cfg.storage = Some(kairox_jobs::storage::StorageConfig::new(bucket.to_string_lossy()));
    let jobs = Jobs::open(
        store.clone(),
        Arc::new(MemorySecretStore::default()),
        Arc::new(MemorySecretStore::default()),
        None,
        cfg,
    )
    .await
    .unwrap();
    let opts =
        ApiOptions { security: security.clone(), secure_cookie: false, ui_dir: None, admin: true, jobs: Some(jobs) };
    let app = router_with(Api::new(store, Limits::default()), opts);

    let (s, _, _) = send_full(&app, req("GET", "/api/v1/jobs/storage/test", None, None)).await;
    assert_eq!(s, 401, "admin only");
    security.setup(&security.setup_token().unwrap(), PASSWORD).await.unwrap();
    let admin = basic("admin", PASSWORD);
    let (s, _, t) = send_full(&app, req("GET", "/api/v1/jobs/storage/test", Some(&admin), None)).await;
    assert_eq!(s, 200, "{t}");
    assert_eq!(t["ok"], true, "{t}");
    assert_eq!(t["provider"], "local");

    let body = json!([{"name": "plant.temp", "tags": {"site": "p1"}, "datapoints": [[1000, 1.5], [2000, 2]]}]);
    let (s, _, _) = send_full(&app, req("POST", "/api/v1/datapoints", None, Some(body))).await;
    assert_eq!(s, 204);
    let pass = "a long export passphrase";
    let spec = json!({"type": "export", "metrics": ["plant.*"], "start": 0, "end": 10_000, "passphrase": pass});
    let (s, _, job) = send_full(&app, req("POST", "/api/v1/jobs", Some(&admin), Some(spec))).await;
    assert_eq!(s, 202, "{job}");
    assert!(!job.to_string().contains(pass));
    let id = job["id"].as_str().unwrap().to_string();
    let job = wait_done(&app, &id, Some(&admin)).await;
    assert_eq!(job["status"], "succeeded", "{job}");
    assert_eq!(job["spec"]["encrypted"], true);
    assert_eq!(job["location"], bucket.to_string_lossy().as_ref());
    let name = job["files"][0]["name"].as_str().unwrap().to_string();
    assert_eq!(name, "data.jsonl.zst.kxenc");

    // Downloaded from the bucket.
    let (s, h, file) = raw(&app, req("GET", &format!("/api/v1/jobs/{id}/files/{name}"), Some(&admin), None)).await;
    assert_eq!(s, 200);
    assert_eq!(h["content-length"].to_str().unwrap(), file.len().to_string());
    assert_eq!(file, std::fs::read(bucket.join(&id).join(&name)).unwrap());

    // Import: the passphrase goes in a header; a wrong one is refused.
    let upload = |p: &str| {
        Request::post("/api/v1/jobs/import")
            .header("authorization", &admin)
            .header("x-passphrase", p)
            .body(Body::from(file.clone()))
            .unwrap()
    };
    let (s, _, e) = send_full(&app, upload("not the passphrase")).await;
    assert_eq!(s, 400);
    assert!(e["errors"][0].as_str().unwrap().contains("wrong passphrase"), "{e}");
    let (s, _, e) = send_full(
        &app,
        Request::post("/api/v1/jobs/import").header("authorization", &admin).body(Body::from(file.clone())).unwrap(),
    )
    .await;
    assert_eq!(s, 400);
    assert!(e["errors"][0].as_str().unwrap().contains("encrypted"), "{e}");
    let (s, _, j) = send_full(&app, upload(pass)).await;
    assert_eq!(s, 202, "{j}");
    let j = wait_done(&app, j["id"].as_str().unwrap(), Some(&admin)).await;
    assert_eq!(j["status"], "succeeded", "{j}");
    assert_eq!(j["summary"]["points"], 2);

    // Or straight from the bucket by name.
    let spec = json!({"type": "import", "source": format!("{id}/{name}"), "passphrase": pass, "dry_run": true});
    let (s, _, j) = send_full(&app, req("POST", "/api/v1/jobs", Some(&admin), Some(spec))).await;
    assert_eq!(s, 202, "{j}");
    let j = wait_done(&app, j["id"].as_str().unwrap(), Some(&admin)).await;
    assert_eq!(j["summary"]["points"], 2, "{j}");
    let (s, _, _) = send_full(&app, req("POST", "/api/v1/jobs", Some(&admin), Some(json!({"type": "import"})))).await;
    assert_eq!(s, 400);

    // A stored file may hold any metric, as an uploaded one: a caller
    // limited to some metrics may only try it.
    for (metrics, real) in [(json!(["other.*"]), 403), (json!(["*"]), 202)] {
        let key = json!({"name": "k", "permission": "read_write", "metrics": metrics});
        let (s, _, k) = send_full(&app, req("POST", "/api/v1/apikeys", Some(&admin), Some(key))).await;
        assert_eq!(s, 201, "{k}");
        let key = format!("Bearer {}", k["secret"].as_str().unwrap());
        for (dry, status) in [(true, 202), (false, real)] {
            let spec = json!({"type": "import", "source": format!("{id}/{name}"), "passphrase": pass, "dry_run": dry});
            let (s, _, j) = send_full(&app, req("POST", "/api/v1/jobs", Some(&key), Some(spec))).await;
            assert_eq!(s, status, "{metrics} dry_run={dry}: {j}");
        }
    }

    let (s, _, _) = send_full(&app, req("DELETE", &format!("/api/v1/jobs/{id}"), Some(&admin), None)).await;
    assert_eq!(s, 204);
    assert!(!bucket.join(&id).join(&name).exists());
}

#[tokio::test]
async fn exports_stay_inside_tag_conditions() {
    let n = node(AccessMode::Authenticated).await;
    n.security.setup(&n.security.setup_token().unwrap(), PASSWORD).await.unwrap();
    let admin = basic("admin", PASSWORD);
    let body = json!([
        {"name": "plant.temp", "tags": {"site": "p1"}, "datapoints": [[1000, 1]]},
        {"name": "plant.temp", "tags": {"site": "p2"}, "datapoints": [[1000, 2]]},
        {"name": "plant.flow", "tags": {"site": "p1"}, "datapoints": [[1000, 3]]}
    ]);
    assert_eq!(send_full(&n.app, req("POST", "/api/v1/datapoints", Some(&admin), Some(body))).await.0, 204);
    let key = |tags: Value| json!({"name": "k", "rules": [{"pattern": "plant.*", "permission": "read", "tags": tags}]});
    let (_, _, k) =
        send_full(&n.app, req("POST", "/api/v1/apikeys", Some(&admin), Some(key(json!({"site": ["p1"]}))))).await;
    let p1 = format!("Bearer {}", k["secret"].as_str().unwrap());

    // One condition: the export is narrowed to it.
    let spec = json!({"type": "export", "metrics": ["plant.temp", "plant.flow"], "start": 0, "end": 10_000, "format": "jsonl", "compression": "none"});
    let (s, _, job) = send_full(&n.app, req("POST", "/api/v1/jobs", Some(&p1), Some(spec))).await;
    assert_eq!(s, 202, "{job}");
    assert_eq!(job["spec"]["tags"], json!({"site": ["p1"]}));
    let job = wait_done(&n.app, job["id"].as_str().unwrap(), Some(&p1)).await;
    assert_eq!(job["progress"]["points"], 2, "{job}");
    // Asking for another site is refused.
    let spec =
        json!({"type": "export", "metrics": ["plant.temp"], "tags": {"site": ["p2"]}, "start": 0, "end": 10_000});
    let (s, _, e) = send_full(&n.app, req("POST", "/api/v1/jobs", Some(&p1), Some(spec))).await;
    assert_eq!(s, 403, "{e}");

    // Two conditions: the export must pick one.
    let (_, _, k) = send_full(
        &n.app,
        req(
            "POST",
            "/api/v1/apikeys",
            Some(&admin),
            Some(json!({"name": "k2", "rules": [
                {"pattern": "plant.*", "permission": "read", "tags": {"site": ["p1"]}},
                {"pattern": "plant.*", "permission": "read", "tags": {"site": ["p2"], "line": ["a"]}}
            ]})),
        ),
    )
    .await;
    let two = format!("Bearer {}", k["secret"].as_str().unwrap());
    let spec = json!({"type": "export", "metrics": ["plant.temp"], "start": 0, "end": 10_000});
    let (s, _, e) = send_full(&n.app, req("POST", "/api/v1/jobs", Some(&two), Some(spec))).await;
    assert_eq!(s, 403, "{e}");
    assert!(e["errors"][0].as_str().unwrap().contains("site=p1 or"), "{e}");
    let spec =
        json!({"type": "export", "metrics": ["plant.temp"], "tags": {"site": ["p1"]}, "start": 0, "end": 10_000});
    assert_eq!(send_full(&n.app, req("POST", "/api/v1/jobs", Some(&two), Some(spec))).await.0, 202);
}

/// Data tables of JSON rows in memory, keyed by their `k` field.
#[derive(Default)]
struct FakeDb {
    tables: std::sync::Mutex<std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>>,
}

struct FakeRows(Vec<String>);

#[async_trait::async_trait]
impl kairox_storage::RowReader for FakeRows {
    async fn next_rows(&mut self) -> kairox_core::Result<Option<Vec<String>>> {
        Ok((!self.0.is_empty()).then(|| std::mem::take(&mut self.0)))
    }
}

#[async_trait::async_trait]
impl kairox_storage::Snapshots for FakeDb {
    fn snapshot_source(&self) -> String {
        "fake".into()
    }
    async fn snapshot_tables(&self) -> kairox_core::Result<Vec<String>> {
        Ok(self.tables.lock().unwrap().keys().cloned().collect())
    }
    async fn table_rows(&self, t: &str) -> kairox_core::Result<Box<dyn kairox_storage::RowReader>> {
        Ok(Box::new(FakeRows(self.tables.lock().unwrap()[t].values().cloned().collect())))
    }
    async fn truncate_table(&self, t: &str) -> kairox_core::Result<()> {
        self.tables.lock().unwrap().get_mut(t).unwrap().clear();
        Ok(())
    }
    async fn insert_rows(&self, t: &str, rows: &[String]) -> kairox_core::Result<()> {
        let mut all = self.tables.lock().unwrap();
        for r in rows {
            let k = serde_json::from_str::<Value>(r).unwrap()["k"].as_str().unwrap().to_string();
            all.get_mut(t).unwrap().insert(k, r.clone());
        }
        Ok(())
    }
    fn restored(&self) {}
}

async fn snapshot_node(db: Arc<FakeDb>, max_upload: u64) -> (Router, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::default());
    let security = Arc::new(Security::open(AccessMode::Authenticated, secrets.clone()).await);
    security.setup(&security.setup_token().unwrap(), PASSWORD).await.unwrap();
    let store: Arc<dyn kairox_storage::Storage> = Arc::new(MemoryStore::new());
    let mut cfg = JobsConfig::new(dir.path());
    cfg.points_per_sec = 0;
    cfg.snapshot_upload_max = max_upload;
    let jobs = Jobs::open(store.clone(), Arc::new(MemorySecretStore::default()), secrets, None, cfg).await.unwrap();
    jobs.set_snapshots(db);
    let opts = ApiOptions { security, secure_cookie: false, ui_dir: None, admin: true, jobs: Some(jobs) };
    (router_with(Api::new(store, Limits::default()), opts), dir)
}

fn upload(path: &str, auth: &str, body: Vec<u8>) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri(path)
        .header("authorization", auth)
        .header("content-type", "application/octet-stream")
        .body(Body::from(body))
        .unwrap()
}

/// Field report: a fresh install could not restore a snapshot taken
/// elsewhere. The file is uploaded, checked completely, listed, restored.
#[tokio::test]
async fn snapshot_upload_from_another_install() {
    let admin = basic("admin", PASSWORD);
    let row = |k: &str, v: i64| json!({"k": k, "v": v}).to_string();
    let old = Arc::new(FakeDb::default());
    old.tables
        .lock()
        .unwrap()
        .insert("points".into(), (0..5).map(|i| (format!("p{i}"), row(&format!("p{i}"), i))).collect());
    let (a, _da) = snapshot_node(old, 1 << 30).await;
    let (s, _, j) =
        send_full(&a, req("POST", "/api/v1/jobs", Some(&admin), Some(json!({"type": "db_snapshot"})))).await;
    assert_eq!(s, 202, "{j}");
    let snap = wait_done(&a, j["id"].as_str().unwrap(), Some(&admin)).await;
    assert_eq!(snap["status"], "succeeded", "{snap}");
    let url =
        format!("/api/v1/jobs/{}/files/{}", snap["id"].as_str().unwrap(), snap["files"][0]["name"].as_str().unwrap());
    let (s, _, file) = raw(&a, req("GET", &url, Some(&admin), None)).await;
    assert_eq!(s, 200);

    // The fresh install has the tables, empty.
    let fresh = Arc::new(FakeDb::default());
    fresh.tables.lock().unwrap().insert("points".into(), Default::default());
    let (b, _db) = snapshot_node(fresh.clone(), file.len() as u64 + 10).await;
    let path = "/api/v1/jobs/snapshots/upload?file_name=old.kxsnap&keep_days=0";
    let (s, _, r) = send_full(&b, upload(path, &basic("nobody", "x"), file.clone())).await;
    assert_eq!(s, 401, "{r}");
    let (s, _, r) = send_full(&b, upload(path, &admin, b"not a snapshot".to_vec())).await;
    assert_eq!(s, 400, "{r}");
    assert!(r["errors"][0].as_str().unwrap().contains("not a KairoX database snapshot"), "{r}");
    let mut big = file.clone();
    big.extend_from_slice(&[0u8; 64]);
    let (s, _, r) = send_full(&b, upload(path, &admin, big)).await;
    assert_eq!(s, 413, "{r}");
    // Cut short: refused at once, or by the full check; never listed as usable.
    let (s, _, j) = send_full(&b, upload(path, &admin, file[..file.len() * 2 / 3].to_vec())).await;
    if s == 202 {
        let cut = wait_done(&b, j["id"].as_str().unwrap(), Some(&admin)).await;
        assert_eq!(cut["status"], "failed", "{cut}");
    } else {
        assert_eq!(s, 400, "{j}");
    }

    let (s, _, j) = send_full(&b, upload(path, &admin, file)).await;
    assert_eq!(s, 202, "{j}");
    let up = wait_done(&b, j["id"].as_str().unwrap(), Some(&admin)).await;
    assert_eq!(up["status"], "succeeded", "{up}");
    assert_eq!(up["spec"]["uploaded"], "old.kxsnap");
    assert_eq!(up["summary"]["rows"], 5);
    assert!(up["expires"].is_null(), "kept until deleted");

    let restore = json!({"type": "db_restore", "snapshot": up["id"], "confirm": "RESTORE"});
    let (s, _, j) = send_full(&b, req("POST", "/api/v1/jobs", Some(&admin), Some(restore))).await;
    assert_eq!(s, 202, "{j}");
    assert_eq!(wait_done(&b, j["id"].as_str().unwrap(), Some(&admin)).await["status"], "succeeded");
    assert_eq!(fresh.tables.lock().unwrap()["points"].len(), 5, "restored on the fresh install");
}
