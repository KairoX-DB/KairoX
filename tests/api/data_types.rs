//! Data types over the REST API: arrays, metrics with several types, and
//! type locks, on one server and on two.

use axum::{Router, body::Body, http::Request};
use kairox_api::{Api, ApiOptions, Limits, router_with};
use kairox_auth::{AccessMode, Security};
use kairox_cluster::{Cluster, ClusterConfig, DiscoveryConfig, NodeRole, rpc};
use kairox_core::DataType;
use kairox_integration_tests::{delete, get, post_json, send_full};
use kairox_storage::Storage;
use kairox_storage::memory::MemoryStore;
use serde_json::{Value, json};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

/// Another one in each run.
static PASSWORD: LazyLock<String> = LazyLock::new(|| format!("test {:?}", std::time::SystemTime::now()));

const LOCKS: &str = "/api/v1/type-locks";
const WRITE: &str = "/api/v1/datapoints";

async fn router(api: Arc<Api>) -> Router {
    let security = Arc::new(Security::in_memory(AccessMode::Passwordless));
    security.setup(&security.setup_token().unwrap(), &PASSWORD).await.unwrap();
    router_with(api, ApiOptions { security, secure_cookie: false, ui_dir: None, admin: true, jobs: None })
}

async fn app() -> Router {
    router(Api::new(Arc::new(MemoryStore::new()), Limits::default())).await
}

/// Only an administrator changes locks.
async fn admin(app: &Router, method: &str, path: &str, body: Value) -> (u16, Value) {
    use base64::Engine;
    let auth = base64::engine::general_purpose::STANDARD.encode(format!("admin:{}", *PASSWORD));
    let req = Request::builder()
        .method(method)
        .uri(path)
        .header("authorization", format!("Basic {auth}"))
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let (s, _, v) = send_full(app, req).await;
    (s, v)
}

async fn lock(app: &Router, body: Value) -> (u16, Value) {
    admin(app, "POST", LOCKS, body).await
}

async fn unlock(app: &Router, metric: &str) -> u16 {
    admin(app, "DELETE", &format!("{LOCKS}/{metric}"), Value::Null).await.0
}

fn points(metric: &str, values: Value) -> Value {
    json!([{"name": metric, "tags": {"h": "a"}, "datapoints": values}])
}

/// `values` of every result.
async fn read(app: &Router, metric: &str) -> Vec<Value> {
    let q = json!({"start_absolute": 0, "end_absolute": 100, "metrics": [{"name": metric}]});
    let (s, r) = post_json(app, "/api/v1/datapoints/query", q).await;
    assert_eq!(s, 200, "{r}");
    r["queries"][0]["results"].as_array().unwrap().iter().map(|r| r["values"].clone()).collect()
}

#[tokio::test]
async fn arrays_and_corrections() {
    let app = app().await;
    let sent = json!([[1, [1, 2, 3]], [2, [0.5, 2.0], "uncertain"], [3, 999]]);
    assert_eq!(post_json(&app, WRITE, points("spectrum", sent)).await.0, 204);
    assert_eq!(read(&app, "spectrum").await, vec![json!([[3, 999]]), json!([[1, [1, 2, 3]], [2, [0.5, 2.0]]])]);
    // A value replaced by one of another type leaves one value.
    assert_eq!(post_json(&app, WRITE, points("spectrum", json!([[3, "ERROR"], [1, 7]]))).await.0, 204);
    assert_eq!(read(&app, "spectrum").await, vec![json!([[1, 7]]), json!([[3, "ERROR"]]), json!([[2, [0.5, 2.0]]])]);
    let (s, r) = post_json(&app, WRITE, points("spectrum", json!([[1, [[1, 2], [3, 4]]]]))).await;
    assert_eq!(s, 400);
    assert!(r["errors"][0].as_str().unwrap().ends_with("must be a flat array of numbers."), "{r}");
}

#[tokio::test]
async fn a_locked_metric_refuses_other_types_and_keeps_the_good_values() {
    let app = app().await;
    assert_eq!(post_json(&app, LOCKS, json!({"metric": "energy"})).await.0, 401, "administrators only");
    let (s, r) = lock(&app, json!({"metric": "energy"})).await;
    assert_eq!((s, r), (200, json!({"metric": "energy", "type": "number"})));
    let (s, r) =
        post_json(&app, WRITE, points("energy", json!([[1, 10], [2, "ERROR"], [3, 10.5], [4, true], [5, "11"]]))).await;
    assert_eq!(s, 400);
    assert_eq!(
        r["errors"],
        json!([
            r#"metric 'energy' is locked to number: the string "ERROR" at 2 was refused"#,
            "metric 'energy' is locked to number: the bool true at 4 was refused",
            "the other 3 values of this request were saved"
        ])
    );
    assert_eq!(read(&app, "energy").await, vec![json!([[1, 10], [3, 10.5], [5, 11]])]);
    // Corrections follow the lock as well, and change nothing when refused.
    let mut wrong = points("energy", json!([[1, "ERROR"]]))[0].clone();
    wrong["reason"] = json!("test");
    assert_eq!(post_json(&app, "/api/v1/datapoints/corrections", wrong).await.0, 400);
    assert_eq!(read(&app, "energy").await, vec![json!([[1, 10], [3, 10.5], [5, 11]])]);
    // Other metrics take everything.
    assert_eq!(post_json(&app, WRITE, points("free", json!([[1, 10], [2, "ERROR"]]))).await.0, 204);
}

#[tokio::test]
async fn each_type_can_be_locked() {
    let app = app().await;
    for (t, good, bad) in [
        ("string", json!("0042"), json!(42)),
        ("bool", json!(true), json!(1)),
        ("array", json!([1, 2]), json!(1)),
        ("number", json!(1.5), json!([1.5])),
    ] {
        assert_eq!(lock(&app, json!({"metric": t, "type": t})).await.0, 200);
        assert_eq!(post_json(&app, WRITE, points(t, json!([[1, good]]))).await.0, 204, "{t}");
        assert_eq!(post_json(&app, WRITE, points(t, json!([[2, bad]]))).await.0, 400, "{t}");
        assert_eq!(read(&app, t).await, vec![json!([[1, good]])]);
    }
}

#[tokio::test]
async fn only_new_metrics_can_be_locked() {
    let app = app().await;
    post_json(&app, WRITE, points("old", json!([[1, 1]]))).await;
    let (s, r) = lock(&app, json!({"metric": "old"})).await;
    assert_eq!(s, 409);
    assert!(r["errors"][0].as_str().unwrap().contains("already holds data"), "{r}");
    assert_eq!(get(&app, LOCKS).await.1, json!({"locks": []}));
    assert_eq!(post_json(&app, WRITE, points("old", json!([[2, "x"]]))).await.0, 204, "still open");

    assert_eq!(lock(&app, json!({"metric": "new", "type": "string"})).await.0, 200);
    assert_eq!(lock(&app, json!({"metric": "new", "type": "string"})).await.0, 200, "again");
    assert_eq!(lock(&app, json!({"metric": "new", "type": "number"})).await.0, 409, "another type");
    for bad in [json!({"metric": ""}), json!({"metric": "m", "type": "int"}), json!({"type": "number"})] {
        assert_eq!(lock(&app, bad).await.0, 400);
    }
    assert_eq!(get(&app, LOCKS).await.1, json!({"locks": [{"metric": "new", "type": "string"}]}));

    // Without the lock everything is accepted again.
    assert_eq!(unlock(&app, "new").await, 204);
    assert_eq!(unlock(&app, "new").await, 404);
    assert_eq!(post_json(&app, WRITE, points("new", json!([[1, 1]]))).await.0, 204);

    // Deleting a metric removes its lock.
    lock(&app, json!({"metric": "gone"})).await;
    post_json(&app, WRITE, points("gone", json!([[1, 1]]))).await;
    assert_eq!(delete(&app, "/api/v1/metric/gone").await, 204);
    assert_eq!(get(&app, LOCKS).await.1, json!({"locks": []}));
    assert_eq!(post_json(&app, WRITE, points("gone", json!([[1, "x"]]))).await.0, 204);
}

struct Node {
    api: Arc<Api>,
    app: Router,
    cluster: Arc<Cluster>,
    stop: tokio::sync::watch::Sender<bool>,
}

/// Two servers on one storage.
async fn node(id: &str, store: Arc<dyn Storage>, seeds: Vec<String>) -> (Node, String) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let cfg = ClusterConfig {
        enabled: true,
        node_id: Some(id.into()),
        secret: Some("a-test-secret-of-enough-length".into()),
        rpc_listen: addr.clone(),
        rpc_advertise: Some(addr.clone()),
        http_advertise: Some("127.0.0.1:8080".into()),
        discovery: DiscoveryConfig { seeds, ..DiscoveryConfig::default() },
        gossip_interval_ms: 100,
        dead_after_ms: 1000,
        ..ClusterConfig::default()
    };
    let api = Api::new(store, Limits::default());
    let cluster = Cluster::new(cfg, NodeRole::All, "127.0.0.1:8080", "test").unwrap();
    kairox_api::cluster::attach(&api, cluster.clone());
    let (stop, mut rx) = tokio::sync::watch::channel(false);
    tokio::spawn(rpc::serve(cluster.clone(), listener, async move {
        let _ = rx.wait_for(|s| *s).await;
    }));
    cluster.start();
    (Node { app: router(api.clone()).await, api, cluster, stop }, addr)
}

#[tokio::test]
async fn a_lock_applies_on_every_server_at_once() {
    let store: Arc<dyn Storage> = Arc::new(MemoryStore::new());
    let (n1, a1) = node("n1", store.clone(), vec![]).await;
    let (n2, _) = node("n2", store, vec![a1]).await;
    for _ in 0..100 {
        if n1.cluster.members().len() == 2 && n2.cluster.members().len() == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(n1.cluster.members().len(), 2);

    // The second server already knows the metric as one without a lock.
    n2.api.type_locks().learn(["m"].into_iter()).await;
    assert_eq!(lock(&n1.app, json!({"metric": "m"})).await.0, 200);
    assert_eq!(post_json(&n2.app, WRITE, points("m", json!([[1, "ERROR"]]))).await.0, 400);
    assert_eq!(post_json(&n2.app, WRITE, points("m", json!([[1, 5]]))).await.0, 204);
    assert_eq!(unlock(&n2.app, "m").await, 204);
    assert_eq!(n1.api.type_locks().of("m"), None);

    // Locked on one server, asked for the first time on the other.
    assert_eq!(lock(&n2.app, json!({"metric": "n", "type": "bool"})).await.0, 200);
    assert_eq!(n1.api.type_locks().of("n"), Some(DataType::Bool));

    // A server that is listed as alive but does not confirm: no lock.
    n2.stop.send(true).unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let (s, r) = lock(&n1.app, json!({"metric": "o"})).await;
    if s != 200 {
        assert_eq!(s, 503, "{r}");
        assert_eq!(n1.api.type_locks().of("o"), None);
    }
}
