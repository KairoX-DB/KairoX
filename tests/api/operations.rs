//! Operations: Prometheus metrics, query admission, clock drift and the
//! split data / admin listeners.

use async_trait::async_trait;
use axum::{Router, body::Body, http::Request};
use http_body_util::BodyExt;
use kairox_api::{Api, ApiOptions, Limits, router_with};
use kairox_auth::security::random_token;
use kairox_auth::{AccessMode, Security};
use kairox_core::{Result, Tags, Timestamp, WriteBatch};
use kairox_integration_tests::{delete, get, post_json};
use kairox_storage::memory::MemoryStore;
use kairox_storage::{MetaStore, PointStore, SeriesData, SeriesIndex, ServiceKeyStore, Storage, TagFilter};
use serde_json::json;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tower::ServiceExt;

fn app_with(store: Arc<dyn Storage>, limits: Limits, admin: bool) -> Router {
    let security = Arc::new(Security::in_memory(AccessMode::Passwordless));
    router_with(Api::new(store, limits), ApiOptions { security, secure_cookie: false, ui_dir: None, admin, jobs: None })
}

async fn metrics_text(app: &Router) -> String {
    let res = app.clone().oneshot(Request::get("/metrics").body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(res.status(), 200);
    assert!(res.headers()["content-type"].to_str().unwrap().starts_with("text/plain"));
    String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap()
}

fn value(text: &str, name: &str) -> f64 {
    text.lines()
        .find_map(|l| l.strip_prefix(name).and_then(|r| r.strip_prefix(' ')))
        .unwrap_or_else(|| panic!("{name} missing in:\n{text}"))
        .parse()
        .unwrap()
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as i64
}

#[tokio::test]
async fn prometheus_metrics_and_clock_drift() {
    let app = app_with(Arc::new(MemoryStore::new()), Limits::default(), true);
    let ahead = now_ms() + 3_600_000;
    let body = json!([{"name": "m", "tags": {"h": "a"}, "datapoints": [[1000, 1], [2000, 2], [ahead, 3]]}]);
    assert_eq!(post_json(&app, "/api/v1/datapoints", body).await.0, 204);
    assert_eq!(post_json(&app, "/api/v1/datapoints", json!([{"name": "m"}])).await.0, 400);
    let q = json!({"start_absolute": 0, "metrics": [{"name": "m"}]});
    assert_eq!(post_json(&app, "/api/v1/datapoints/query", q).await.0, 200);

    let t = metrics_text(&app).await;
    assert_eq!(value(&t, "kairox_write_requests_total"), 2.0);
    assert_eq!(value(&t, "kairox_write_rejected_total"), 1.0);
    assert_eq!(value(&t, "kairox_points_received_total"), 3.0);
    assert_eq!(value(&t, "kairox_queries_total"), 1.0);
    assert_eq!(value(&t, "kairox_queries_in_flight"), 0.0);
    // The point an hour ahead counts as clock drift; it is still stored.
    assert_eq!(value(&t, "kairox_future_points_total"), 1.0);
    assert!(value(&t, "kairox_max_future_seconds") > 3500.0);
    assert!(t.contains("kairox_build_info{version="));
}

/// A store whose scans take a while, to hold query slots.
struct Slow(MemoryStore);

#[async_trait]
impl SeriesIndex for Slow {
    async fn metric_names(&self) -> Result<Vec<String>> {
        self.0.metric_names().await
    }
    async fn tag_names(&self) -> Result<Vec<String>> {
        self.0.tag_names().await
    }
    async fn tag_values(&self) -> Result<Vec<String>> {
        self.0.tag_values().await
    }
    async fn series(&self, m: &str, f: &TagFilter, s: Timestamp, e: Timestamp) -> Result<Vec<Tags>> {
        self.0.series(m, f, s, e).await
    }
}

#[async_trait]
impl PointStore for Slow {
    async fn write(&self, b: Vec<WriteBatch>) -> Result<()> {
        self.0.write(b).await
    }
    async fn scan(&self, m: &str, s: Timestamp, e: Timestamp, f: &TagFilter) -> Result<Vec<SeriesData>> {
        tokio::time::sleep(Duration::from_millis(500)).await;
        self.0.scan(m, s, e, f).await
    }
    async fn delete_range(&self, m: &str, s: Timestamp, e: Timestamp, f: &TagFilter) -> Result<()> {
        self.0.delete_range(m, s, e, f).await
    }
    async fn delete_metric(&self, m: &str) -> Result<()> {
        self.0.delete_metric(m).await
    }
}

#[async_trait]
impl MetaStore for Slow {
    async fn health(&self) -> Result<()> {
        Ok(())
    }
}

impl ServiceKeyStore for Slow {}

#[tokio::test]
async fn query_slots_protect_writes() {
    let limits =
        Limits { max_concurrent_queries: 1, query_queue_timeout: Duration::from_millis(100), ..Limits::default() };
    let app = app_with(Arc::new(Slow(MemoryStore::new())), limits, true);
    let q = json!({"start_absolute": 0, "metrics": [{"name": "m"}]});
    let first = tokio::spawn({
        let (app, q) = (app.clone(), q.clone());
        async move { post_json(&app, "/api/v1/datapoints/query", q).await.0 }
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    // The only slot is taken: a second query waits 100 ms, then gets 503...
    let (s, r) = post_json(&app, "/api/v1/datapoints/query", q).await;
    assert_eq!(s, 503, "{r}");
    // ...while writes are not affected.
    let body = json!([{"name": "m", "tags": {"h": "a"}, "datapoints": [[1000, 1]]}]);
    assert_eq!(post_json(&app, "/api/v1/datapoints", body).await.0, 204);
    assert_eq!(first.await.unwrap(), 200);
    assert_eq!(value(&metrics_text(&app).await, "kairox_queries_rejected_total"), 1.0);
}

#[tokio::test]
async fn data_listener_without_admin_endpoints() {
    let app = app_with(Arc::new(MemoryStore::new()), Limits::default(), false);
    assert_eq!(get(&app, "/api/v1/auth/status").await.0, 404);
    assert_eq!(post_json(&app, "/api/v1/auth/login", json!({"username": "admin", "password": "x"})).await.0, 404);
    let body = json!([{"name": "m", "tags": {"h": "a"}, "datapoints": [[1000, 1]]}]);
    assert_eq!(post_json(&app, "/api/v1/datapoints", body).await.0, 204);
    assert_eq!(get(&app, "/api/v1/version").await.0, 200);
}

async fn send_text(app: &Router, method: &str, path: &str, body: &str) -> (u16, String) {
    let req = Request::builder().method(method).uri(path).body(Body::from(body.to_string())).unwrap();
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status().as_u16();
    (status, String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap())
}

#[tokio::test]
async fn metadata_and_features() {
    let app = app_with(Arc::new(MemoryStore::new()), Limits::default(), false);
    assert_eq!(send_text(&app, "POST", "/api/v1/metadata/svc/k1/b", "world").await.0, 204);
    assert_eq!(send_text(&app, "POST", "/api/v1/metadata/svc/k1/a", "hello").await.0, 204);
    assert_eq!(send_text(&app, "POST", "/api/v1/metadata/svc/k2/a", "x").await.0, 204);
    assert_eq!(get(&app, "/api/v1/metadata/svc").await.1, json!({"results": ["k1", "k2"]}));
    assert_eq!(get(&app, "/api/v1/metadata/svc/k1").await.1, json!({"results": ["a", "b"]}));
    assert_eq!(send_text(&app, "GET", "/api/v1/metadata/svc/k1/a", "").await, (200, "hello".into()));
    let missing = "/api/v1/metadata/svc/k1/zz";
    assert_eq!(get(&app, missing).await, (404, json!({"errors": ["Key not found"]})));
    let req = Request::get(missing).header("accept", "text/plain").body(Body::empty()).unwrap();
    let (s, _, body) = kairox_integration_tests::send_full(&app, req).await;
    assert_eq!((s, body), (404, serde_json::Value::Null), "no body for plain text");
    assert_eq!(get(&app, "/api/v1/metadata/svc/k1?startsWith=b").await.1, json!({"results": ["b"]}));
    assert_eq!(get(&app, "/api/v1/metadata/svc/k1?startsWith=%25").await.1, json!({"results": []}), "no wildcards");
    assert_eq!(send_text(&app, "DELETE", "/api/v1/metadata/svc/k1/b", "").await.0, 204);
    assert_eq!(get(&app, "/api/v1/metadata/svc/k1").await.1, json!({"results": ["a"]}));
    assert_eq!(get(&app, "/api/v1/metadata/none").await.1, json!({"results": []}));

    let (s, f) = get(&app, "/api/v1/features").await;
    assert_eq!(s, 200);
    assert_eq!(f[0]["name"], "group_by");
    assert_eq!(f[1]["properties"].as_array().unwrap().len(), 25);
    let (s, a) = get(&app, "/api/v1/features/aggregators").await;
    assert_eq!(s, 200);
    assert!(a.as_array().unwrap().iter().any(|x| x["name"] == "save_as"));
    assert_eq!(get(&app, "/api/v1/features/nope").await.0, 404);
}

/// A JSON request as the admin (basic auth).
// Made anew for every run, so that no password is written in the code.
static ADMIN_PW: LazyLock<String> = LazyLock::new(|| random_token(16));

fn admin_req(method: &str, path: &str, body: Option<serde_json::Value>) -> Request<Body> {
    use base64::Engine;
    let auth = base64::engine::general_purpose::STANDARD.encode(format!("admin:{}", *ADMIN_PW));
    let b = Request::builder().method(method).uri(path).header("authorization", format!("Basic {auth}"));
    match body {
        Some(v) => b.header("content-type", "application/json").body(Body::from(v.to_string())),
        None => b.body(Body::empty()),
    }
    .unwrap()
}

#[tokio::test]
async fn rollups_api() {
    use kairox_integration_tests::send_full;
    let security = Arc::new(Security::in_memory(AccessMode::Passwordless));
    security.setup(&security.setup_token().unwrap(), &ADMIN_PW).await.unwrap();
    let store: Arc<dyn Storage> = Arc::new(MemoryStore::new());
    let opts = ApiOptions { security, secure_cookie: false, ui_dir: None, admin: true, jobs: None };
    let app = router_with(Api::new(store, Limits::default()), opts);
    let call = |m: &'static str, p: String, b: Option<serde_json::Value>| {
        let app = app.clone();
        async move {
            let (s, _, j) = send_full(&app, admin_req(m, &p, b)).await;
            (s, j)
        }
    };

    let now = now_ms();
    let body = json!([{"name": "cpu", "tags": {"host": "a"}, "datapoints": [[now - 7_200_000, 1], [now - 60_000, 2]]}]);
    assert_eq!(call("POST", "/api/v1/datapoints".into(), Some(body)).await.0, 204);
    let task = json!({"name": "hourly", "execution_interval": {"value": 1, "unit": "hours"},
        "rollups": [{"save_as": "cpu.1h", "query": {"start_relative": {"value": 1, "unit": "days"},
            "metrics": [{"name": "cpu", "aggregators": [{"name": "sum", "sampling": {"value": 1, "unit": "hours"}}]}]}}]});
    assert_eq!(post_json(&app, "/api/v1/rollups", task.clone()).await.0, 401, "creating a roll-up needs the admin");
    let (s, made) = call("POST", "/api/v1/rollups".into(), Some(task.clone())).await;
    assert_eq!(s, 200, "{made}");
    let id = made["id"].as_str().unwrap().to_string();
    assert_eq!(made["name"], "hourly");
    assert_eq!(made["attributes"]["url"], format!("/api/v1/rollups/{id}"));
    let (_, list) = get(&app, "/api/v1/rollups").await;
    assert_eq!(list[0]["id"], id.as_str());
    assert_eq!(list[0]["rollups"], task["rollups"]);
    assert_eq!(get(&app, &format!("/api/v1/rollups/status/{id}")).await.0, 404, "not run yet");

    let (s, st) = call("POST", format!("/api/v1/rollups/{id}/run"), None).await;
    assert_eq!(s, 200, "{st}");
    assert_eq!(st["statuses"][0]["metric_name"], "cpu");
    assert!(st["statuses"][0]["data_point_count"].as_u64().unwrap() >= 2, "{st}");
    let q = json!({"start_absolute": 0, "metrics": [{"name": "cpu.1h", "aggregators": [{"name": "sum"}]}]});
    let (s, got) = post_json(&app, "/api/v1/datapoints/query", q).await;
    assert_eq!(s, 200);
    let values = got["queries"][0]["results"][0]["values"].as_array().unwrap().clone();
    assert_eq!(values.iter().map(|v| v[1].as_f64().unwrap()).sum::<f64>(), 3.0);
    assert_eq!(get(&app, &format!("/api/v1/rollups/status/{id}")).await.0, 200);

    let mut renamed = task.clone();
    renamed["name"] = json!("renamed");
    assert_eq!(call("PUT", format!("/api/v1/rollups/{id}"), Some(renamed)).await.0, 200);
    assert_eq!(get(&app, &format!("/api/v1/rollups/{id}")).await.1["name"], "renamed", "same id after PUT");

    let (s, e) = call("POST", "/api/v1/rollups".into(), Some(json!({"name": "x"}))).await;
    assert_eq!((s, e), (400, json!({"errors": ["executionInterval may not be null"]})));
    assert_eq!(call("DELETE", format!("/api/v1/rollups/{id}"), None).await.0, 204);
    let (s, e) = get(&app, &format!("/api/v1/rollups/{id}")).await;
    assert_eq!((s, e), (404, json!({"errors": [format!("Resource not found for id {id}")]})));
}

/// Late, corrected and deleted readings with `recalculate_late`, which is off by default.
#[tokio::test]
async fn rollups_recalculate_late_values() {
    use kairox_integration_tests::send_full;
    use kairox_storage::late::{LateNotes, Watches};
    let security = Arc::new(Security::in_memory(AccessMode::Passwordless));
    security.setup(&security.setup_token().unwrap(), &ADMIN_PW).await.unwrap();
    let watches = Arc::new(Watches::default());
    watches.set(Default::default());
    let store = Arc::new(LateNotes::new(Arc::new(MemoryStore::new()), watches.clone(), "n".into()));
    let opts = ApiOptions { security, secure_cookie: false, ui_dir: None, admin: true, jobs: None };
    let app = router_with(Api::new(store.clone(), Limits::default()), opts);
    let call = |m: &'static str, p: String, b: Option<serde_json::Value>| {
        let app = app.clone();
        async move {
            let (s, _, j) = send_full(&app, admin_req(m, &p, b)).await;
            (s, j)
        }
    };
    let h = 3_600_000;
    let hour = now_ms() / h * h; // the open one
    let write = |pts: serde_json::Value| {
        let body = json!([{"name": "cpu", "tags": {"host": "a"}, "datapoints": pts}]);
        call("POST", "/api/v1/datapoints".into(), Some(body))
    };
    // The roll-up's values as (hours before the open one, value).
    let values = || async {
        let q = json!({"start_absolute": 0, "metrics": [{"name": "cpu.1h"}]});
        let (_, got) = post_json(&app, "/api/v1/datapoints/query", q).await;
        let v = got["queries"][0]["results"][0]["values"].as_array().unwrap().clone();
        v.iter().map(|v| ((hour - v[0].as_i64().unwrap()) / h, v[1].as_f64().unwrap())).collect::<Vec<_>>()
    };
    let mut task = json!({"name": "hourly", "execution_interval": {"value": 1, "unit": "hours"},
        "rollups": [{"save_as": "cpu.1h", "query": {"start_relative": {"value": 1, "unit": "days"},
            "metrics": [{"name": "cpu", "aggregators": [{"name": "sum", "sampling": {"value": 1, "unit": "hours"}}]}]}}]});
    let (_, made) = call("POST", "/api/v1/rollups".into(), Some(task.clone())).await;
    let id = made["id"].as_str().unwrap().to_string();
    let run = || call("POST", format!("/api/v1/rollups/{id}/run"), None);
    let notes = || async { kairox_storage::late::notes(store.as_ref(), &id).await.unwrap().len() };

    // Off: a late reading is not added, and nothing is noted.
    write(json!([[hour - 2 * h, 1]])).await;
    assert_eq!(run().await.0, 200);
    kairox_api::rollups::watch(store.as_ref(), &watches).await.unwrap();
    write(json!([[hour - 2 * h + 1, 5]])).await;
    run().await;
    assert_eq!((values().await, notes().await), (vec![(2, 1.0)], 0));

    // On: it starts again from the task's start, which finds that reading.
    task["recalculate_late"] = json!(true);
    assert_eq!(call("PUT", format!("/api/v1/rollups/{id}"), Some(task.clone())).await.0, 200);
    kairox_api::rollups::watch(store.as_ref(), &watches).await.unwrap();
    let (_, st) = run().await;
    assert_eq!(values().await, [(2, 6.0)]);
    assert!(st.get("saved").is_none() && st.get("window_end").is_none(), "{st}");

    // Older than the task's start, a correction, and a delete.
    write(json!([[hour - 90 * h, 7], [hour - 5 * h, 3], [hour - 5 * h + 9, 3]])).await;
    let fix = json!([{"name": "cpu", "tags": {"host": "a"}, "datapoints": [[hour - 2 * h, 10]]}]);
    let (s, e) = call("POST", "/api/v1/datapoints/corrections".into(), Some(fix)).await;
    assert_eq!(s, 200, "{e}");
    assert!(notes().await >= 3);
    let (s, st) = run().await;
    assert_eq!(s, 200, "{st}");
    assert!(st["recalculated"]["values"].as_u64().unwrap() >= 3, "{st}");
    assert_eq!(values().await, [(90, 7.0), (5, 6.0), (2, 15.0)]);
    let gone = json!({"start_absolute": hour - 5 * h, "end_absolute": hour - 4 * h - 1, "metrics": [{"name": "cpu"}]});
    assert_eq!(call("POST", "/api/v1/datapoints/delete".into(), Some(gone)).await.0, 204);
    run().await;
    assert_eq!(values().await, [(90, 7.0), (2, 15.0)]);
    assert!(notes().await > 0, "notes stay until no reading can rely on them");

    // A second task must not write the same values; turning it off keeps the status.
    let (s, e) = call("POST", "/api/v1/rollups".into(), Some(task.clone())).await;
    assert_eq!(s, 400);
    assert!(e["errors"][0].as_str().unwrap().contains("save_as of its own"), "{e}");
    task["recalculate_late"] = json!(false);
    assert_eq!(call("PUT", format!("/api/v1/rollups/{id}"), Some(task)).await.0, 200);
    assert_eq!(get(&app, &format!("/api/v1/rollups/status/{id}")).await.0, 200);
}

/// Roll-ups keep their tasks and status in the service keystore.
#[tokio::test]
async fn rollups_survive_restart() {
    let dir = tempfile::tempdir().unwrap();
    let security = Arc::new(Security::in_memory(AccessMode::Passwordless));
    security.setup(&security.setup_token().unwrap(), &ADMIN_PW).await.unwrap();
    let start = || {
        let store = Arc::new(MemoryStore::open(dir.path()).unwrap());
        let opts =
            ApiOptions { security: security.clone(), secure_cookie: false, ui_dir: None, admin: true, jobs: None };
        router_with(Api::new(store, Limits::default()), opts)
    };
    let app = start();
    let task = json!({"name": "hourly", "execution_interval": {"value": 1, "unit": "hours"},
        "rollups": [{"save_as": "cpu.1h", "query": {"start_relative": {"value": 1, "unit": "days"},
            "metrics": [{"name": "cpu", "aggregators": [{"name": "sum", "sampling": {"value": 1, "unit": "hours"}}]}]}}]});
    let send = kairox_integration_tests::send_full;
    let (s, _, made) = send(&app, admin_req("POST", "/api/v1/rollups", Some(task))).await;
    assert_eq!(s, 200, "{made}");
    let id = made["id"].as_str().unwrap();
    assert_eq!(send(&app, admin_req("POST", &format!("/api/v1/rollups/{id}/run"), None)).await.0, 200);
    let status = format!("/api/v1/rollups/status/{id}");
    let before = (get(&app, "/api/v1/rollups").await, get(&app, &status).await);
    assert_eq!((before.0.0, before.1.0), (200, 200));
    drop(app);
    let app = start();
    assert_eq!((get(&app, "/api/v1/rollups").await, get(&app, &status).await), before);
}

#[tokio::test]
async fn query_cache_follows_cache_time() {
    let app = app_with(Arc::new(MemoryStore::new()), Limits::default(), true);
    let write = |pts: serde_json::Value| {
        let app = app.clone();
        async move {
            let body = json!([{"name": "c", "tags": {"h": "a"}, "datapoints": pts}]);
            assert_eq!(post_json(&app, "/api/v1/datapoints", body).await.0, 204);
        }
    };
    let count = |cache_time: Option<i64>, aggs: serde_json::Value| {
        let app = app.clone();
        async move {
            let mut q = json!({"start_relative": {"value": 100, "unit": "years"}, "metrics": [{"name": "c", "aggregators": aggs}]});
            if let Some(c) = cache_time {
                q["cache_time"] = json!(c);
            }
            let (s, r) = post_json(&app, "/api/v1/datapoints/query", q).await;
            assert_eq!(s, 200, "{r}");
            r["queries"][0]["sample_size"].as_u64().unwrap()
        }
    };
    write(json!([[1000, 1], [2000, 2]])).await;
    assert_eq!(count(Some(60), json!([])).await, 2, "fills the cache");
    write(json!([[3000, 3]])).await;
    // Within cache_time the cached read is used, whatever the aggregators.
    assert_eq!(count(Some(60), json!([])).await, 2);
    assert_eq!(count(Some(60), json!([{"name": "sum", "sampling": {"value": 1, "unit": "hours"}}])).await, 2);
    // Without cache_time the query reads storage; 0 reads it and refreshes the entry.
    assert_eq!(count(None, json!([])).await, 3);
    assert_eq!(count(Some(0), json!([])).await, 3);
    write(json!([[4000, 4]])).await;
    assert_eq!(count(Some(60), json!([])).await, 3);
    // A delete drops the metric's cached reads.
    let del = json!({"start_absolute": 0, "end_absolute": 1500, "metrics": [{"name": "c"}]});
    assert_eq!(post_json(&app, "/api/v1/datapoints/delete", del).await.0, 204);
    assert_eq!(count(Some(60), json!([])).await, 3, "points 2000, 3000 and 4000");
    let t = metrics_text(&app).await;
    assert_eq!(value(&t, "kairox_query_cache_hits_total"), 3.0);
    assert_eq!(value(&t, "kairox_query_cache_misses_total"), 3.0);
    assert_eq!(value(&t, "kairox_query_cache_points"), 3.0);
}

#[tokio::test]
async fn running_queries_can_be_listed_and_killed() {
    use kairox_integration_tests::send_full;
    let security = Arc::new(Security::in_memory(AccessMode::Passwordless));
    security.setup(&security.setup_token().unwrap(), &ADMIN_PW).await.unwrap();
    let opts = ApiOptions { security, secure_cookie: false, ui_dir: None, admin: true, jobs: None };
    let app = router_with(Api::new(Arc::new(Slow(MemoryStore::new())), Limits::default()), opts);
    // The first admin call checks the password (slow in debug builds); later ones are cached.
    assert_eq!(send_full(&app, admin_req("GET", "/api/v1/queries", None)).await.2["queries"], json!([]));
    let q = json!({"start_absolute": 0, "metrics": [{"name": "m"}, {"name": "n"}]});
    let running = tokio::spawn({
        let app = app.clone();
        async move { post_json(&app, "/api/v1/datapoints/query", q).await }
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    // Admin only: listing shows what others query.
    assert_eq!(get(&app, "/api/v1/queries").await.0, 401);
    let (s, _, list) = send_full(&app, admin_req("GET", "/api/v1/queries", None)).await;
    assert_eq!(s, 200);
    let qs = list["queries"].as_array().unwrap();
    assert_eq!(qs.len(), 1, "{list}");
    assert_eq!(qs[0]["kind"], "query");
    assert_eq!(qs[0]["metrics"], json!(["m", "n"]));
    let id = qs[0]["id"].as_u64().unwrap();
    let kill = || send_full(&app, admin_req("DELETE", &format!("/api/v1/queries/{id}"), None));
    assert_eq!(kill().await.0, 204);
    let (s, r) = running.await.unwrap();
    assert_eq!(s, 409, "{r}");
    assert_eq!(r["errors"][0], "query cancelled");
    assert_eq!(send_full(&app, admin_req("GET", "/api/v1/queries", None)).await.2["queries"], json!([]));
    assert_eq!(kill().await.0, 404);
}

#[tokio::test]
async fn source_and_server_timestamps() {
    let body = json!([{"name": "opc.temp", "tags": {"node": "ns=2;s=T1"},
        "datapoints": [[1000, 20.5, "good", 1003], [2000, 21.0, null, 2001], [3000, 21.5]]}]);
    let q = |extra: serde_json::Value| {
        let mut m = json!({"name": "opc.temp"});
        m.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        json!({"start_absolute": 0, "end_absolute": 10_000, "metrics": [m]})
    };
    let values = |r: &serde_json::Value| r["queries"][0]["results"][0]["values"].clone();

    // Given server timestamps are kept; the others stay empty by default.
    let app = app_with(Arc::new(MemoryStore::new()), Limits::default(), false);
    assert_eq!(post_json(&app, "/api/v1/datapoints", body.clone()).await.0, 204);
    let (s, r) = post_json(&app, "/api/v1/datapoints/query", q(json!({"include_server_time": true}))).await;
    assert_eq!(s, 200, "{r}");
    assert_eq!(values(&r), json!([[1000, 20.5, "good", 1003], [2000, 21.0, "good", 2001], [3000, 21.5, "good", null]]));
    // Without the flag the answer is plain KairosDB.
    let (_, r) = post_json(&app, "/api/v1/datapoints/query", q(json!({}))).await;
    assert_eq!(values(&r), json!([[1000, 20.5], [2000, 21.0], [3000, 21.5]]));
    let bad = q(json!({"include_server_time": true, "aggregators": [{"name": "count"}]}));
    assert_eq!(post_json(&app, "/api/v1/datapoints/query", bad).await.0, 400);

    // stamp_server_time fills in the receive time, and only where none was given.
    let app = app_with(Arc::new(MemoryStore::new()), Limits { stamp_server_time: true, ..Limits::default() }, false);
    let before = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
    assert_eq!(post_json(&app, "/api/v1/datapoints", body).await.0, 204);
    let (_, r) = post_json(&app, "/api/v1/datapoints/query", q(json!({"include_server_time": true}))).await;
    let v = values(&r);
    assert_eq!((v[0][3].as_i64(), v[1][3].as_i64()), (Some(1003), Some(2001)));
    let stamped = v[2][3].as_i64().expect("stamped");
    assert!(stamped >= before && stamped < before + 60_000, "{stamped} vs {before}");
}

#[tokio::test]
async fn corrections_keep_originals() {
    let app = app_with(Arc::new(MemoryStore::new()), Limits::default(), true);
    let body = json!([{"name": "flow", "tags": {"line": "1"}, "datapoints": [[1000, 12.5, "bad"], [2000, 13.0]]}]);
    assert_eq!(post_json(&app, "/api/v1/datapoints", body).await.0, 204);
    let fix = json!({"name": "flow", "tags": {"line": "1"}, "reason": "meter recalibrated",
        "datapoints": [[1000, 12.0, "good"], [3000, 14.0]]});
    let (s, r) = post_json(&app, "/api/v1/datapoints/corrections", fix).await;
    assert_eq!((s, r["corrected"].as_i64()), (200, Some(2)), "{r}");

    // Queries see the corrected data.
    let q =
        json!({"start_absolute": 0, "end_absolute": 10_000, "metrics": [{"name": "flow", "include_quality": true}]});
    let (_, r) = post_json(&app, "/api/v1/datapoints/query", q).await;
    assert_eq!(
        r["queries"][0]["results"][0]["values"],
        json!([[1000, 12.0, "good"], [2000, 13.0, "good"], [3000, 14.0, "good"]])
    );

    // The history keeps the original, who changed it and why.
    let (s, h) = post_json(
        &app,
        "/api/v1/datapoints/corrections/query",
        json!({"metric": "flow", "tags": {"line": "1"}, "start_absolute": 0, "end_absolute": 10_000}),
    )
    .await;
    assert_eq!(s, 200, "{h}");
    let c = &h["results"][0]["corrections"];
    assert_eq!(h["results"][0]["tags"], json!({"line": "1"}));
    assert_eq!(c[0]["timestamp"], 1000);
    assert_eq!(c[0]["history"][0]["before"], json!({"value": 12.5, "quality": "bad"}));
    assert_eq!(c[0]["history"][0]["after"], json!({"value": 12.0, "quality": "good"}));
    assert_eq!(c[0]["history"][0]["reason"], "meter recalibrated");
    assert_eq!(c[1]["history"][0]["before"], serde_json::Value::Null);

    // The history metric is hidden from listings and cannot be written directly.
    let (_, names) = get(&app, "/api/v1/metricnames").await;
    assert_eq!(names["results"], json!(["flow"]));
    let (_, names) = get(&app, "/api/v1/metricnames?prefix=_kairox.").await;
    assert_eq!(names["results"], json!(["_kairox.corrections"]));
    let forge = json!([{"name": "_kairox.corrections", "tags": {"a": "b"}, "datapoints": [[1, "x"]]}]);
    assert_eq!(post_json(&app, "/api/v1/datapoints", forge).await.0, 400);
    let bad = json!({"name": "flow", "tags": {"line": "1"}, "datapoints": [[1, 1]], "reason": 5});
    assert_eq!(post_json(&app, "/api/v1/datapoints/corrections", bad).await.0, 400);
}

#[tokio::test]
async fn annotations() {
    let app = app_with(Arc::new(MemoryStore::new()), Limits::default(), true);
    let (s, a) = post_json(
        &app,
        "/api/v1/annotations",
        json!({"metric": "flow", "start": 1000, "end": 5000,
        "text": "pump P3 replaced", "labels": ["maintenance"], "tags": {"pump": "P3"}}),
    )
    .await;
    assert_eq!(s, 201, "{a}");
    assert_eq!(a["metric"], "flow");
    let id = a["id"].as_str().unwrap().to_string();
    let (s, _) = post_json(&app, "/api/v1/annotations", json!({"start": 3000, "text": "plant shutdown"})).await;
    assert_eq!(s, 201);
    let (s, e) = post_json(&app, "/api/v1/annotations", json!({"start": 3000, "end": 1, "text": "x"})).await;
    assert_eq!(s, 400, "{e}");

    let q = |extra: serde_json::Value| {
        let mut b = json!({"metrics": ["flow"], "start_absolute": 0, "end_absolute": 10_000});
        b.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        b
    };
    let texts = |r: &serde_json::Value| -> Vec<String> {
        r["annotations"].as_array().unwrap().iter().map(|a| a["text"].as_str().unwrap().to_string()).collect()
    };
    let (s, r) = post_json(&app, "/api/v1/annotations/query", q(json!({}))).await;
    assert_eq!(s, 200, "{r}");
    assert_eq!(texts(&r), ["pump P3 replaced", "plant shutdown"]);
    let (_, r) = post_json(&app, "/api/v1/annotations/query", q(json!({"labels": ["maintenance"]}))).await;
    assert_eq!(texts(&r), ["pump P3 replaced"]);
    let (_, r) = post_json(&app, "/api/v1/annotations/query", q(json!({"tags": {"pump": "P4"}}))).await;
    assert_eq!(texts(&r), ["plant shutdown"]);
    // Annotations are kept out of metric listings.
    assert_eq!(get(&app, "/api/v1/metricnames").await.1["results"], json!([]));

    assert_eq!(delete(&app, &format!("/api/v1/annotations/{id}?metric=flow")).await, 204);
    assert_eq!(delete(&app, &format!("/api/v1/annotations/{id}?metric=flow")).await, 404);
    let (_, r) = post_json(&app, "/api/v1/annotations/query", q(json!({}))).await;
    assert_eq!(texts(&r), ["plant shutdown"]);
}
