//! The newest reading of a metric under swinging-door compression shows in
//! queries at once, on the node that holds it and on the others, and goes
//! away when its points are deleted.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use kairox_api::{Api, ApiOptions, Limits};
use kairox_auth::{AccessMode, Security};
use kairox_cluster::{Cluster, ClusterConfig, DiscoveryConfig, NodeRole, rpc};
use kairox_core::{Point, Tags, Value, WriteBatch};
use kairox_ingest::compression::{Mode, Rule};
use kairox_storage::memory::MemoryStore;
use kairox_storage::{Storage, TagFilter};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;

fn api(store: Arc<dyn Storage>) -> Arc<Api> {
    let api = Api::new(store, Limits::default());
    let rule = Rule {
        metric: "oven".into(),
        mode: Mode::SwingingDoor,
        deviation: 0.5,
        max_interval_ms: 0,
        note: String::new(),
    };
    assert!(api.compressor().set_rules(&[rule]).is_empty());
    api
}

/// A steady ramp of one series: minute `i` reads `i`.
fn reading(line: &str, i: i64) -> Vec<WriteBatch> {
    let tags: Tags = [("line".to_string(), line.to_string())].into_iter().collect();
    vec![WriteBatch { name: "oven".into(), tags, points: vec![Point::new(i * 60_000, Value::Double(i as f64))] }]
}

async fn call(api: &Arc<Api>, req: Request<Body>) -> (StatusCode, serde_json::Value) {
    let app = kairox_api::router_with(
        api.clone(),
        ApiOptions {
            security: Arc::new(Security::in_memory(AccessMode::Passwordless)),
            secure_cookie: false,
            ui_dir: None,
            admin: true,
            jobs: None,
        },
    );
    let res = tower::ServiceExt::oneshot(app, req).await.unwrap();
    let status = res.status();
    let body = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&body).unwrap_or_default())
}

/// The minutes a query of `line` returns.
async fn minutes(api: &Arc<Api>, line: &str) -> Vec<i64> {
    let q = serde_json::json!({"start_absolute": 0, "end_absolute": 86_400_000,
        "metrics": [{"name": "oven", "tags": {"line": line}}]});
    let req = Request::post("/api/v1/datapoints/query").body(Body::from(q.to_string())).unwrap();
    let (status, v) = call(api, req).await;
    assert_eq!(status, StatusCode::OK, "{v}");
    let values = v["queries"][0]["results"][0]["values"].as_array().cloned().unwrap_or_default();
    values.iter().map(|p| p[0].as_i64().unwrap() / 60_000).collect()
}

#[tokio::test]
async fn the_newest_reading_is_in_queries() {
    let store: Arc<dyn Storage> = Arc::new(MemoryStore::new());
    let api = api(store.clone());
    for i in 1..=50 {
        api.ingest(reading("a", i)).await.unwrap();
    }
    api.ingest(reading("b", 7)).await.unwrap();
    assert_eq!(minutes(&api, "a").await, [1, 50], "the first is stored, the newest held");
    assert_eq!(minutes(&api, "b").await, [7]);
    let stored = store.scan("oven", 0, i64::MAX, &TagFilter::all().with("line", &["a"])).await.unwrap();
    assert_eq!(stored[0].points.len(), 1, "reading does not store it");

    // Once stored it is there once.
    api.flush_compression().await;
    assert_eq!(minutes(&api, "a").await, [1, 50]);

    // A deleted metric stays deleted: nothing held is stored later.
    api.ingest(reading("a", 51)).await.unwrap();
    let del = Request::delete("/api/v1/metric/oven").body(Body::empty()).unwrap();
    assert_eq!(call(&api, del).await.0, StatusCode::NO_CONTENT);
    api.flush_compression().await;
    assert!(minutes(&api, "a").await.is_empty());
    api.ingest(reading("a", 52)).await.unwrap();
    assert_eq!(minutes(&api, "a").await, [52]);
}

async fn node(id: &str, seeds: Vec<String>, store: Arc<dyn Storage>) -> (Arc<Api>, String, watch::Sender<bool>) {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap().to_string();
    let cfg = ClusterConfig {
        enabled: true,
        node_id: Some(id.into()),
        secret: Some("a-test-cluster-secret".into()),
        rpc_listen: addr.clone(),
        rpc_advertise: Some(addr.clone()),
        http_advertise: Some("127.0.0.1:8080".into()),
        discovery: DiscoveryConfig { seeds, ..DiscoveryConfig::default() },
        gossip_interval_ms: 100,
        dead_after_ms: 600,
        ..ClusterConfig::default()
    };
    let cluster = Cluster::new(cfg, NodeRole::All, "127.0.0.1:8080", "test").unwrap();
    let api = api(store);
    kairox_api::cluster::attach(&api, cluster.clone());
    let (stop, mut rx) = watch::channel(false);
    tokio::spawn(rpc::serve(cluster.clone(), l, async move {
        let _ = rx.wait_for(|s| *s).await;
    }));
    cluster.start();
    (api, addr, stop)
}

#[tokio::test]
async fn every_node_of_a_cluster_shows_it() {
    let store: Arc<dyn Storage> = Arc::new(MemoryStore::new());
    let (a, addr, _stop_a) = node("node-a", vec![], store.clone()).await;
    let (b, _, stop_b) = node("node-b", vec![addr], store.clone()).await;
    for _ in 0..100 {
        if [&a, &b].iter().all(|n| n.cluster().unwrap().routing().map.nodes().len() == 2) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // Enough series that each node owns some; all written through node A.
    let lines: Vec<String> = (0..20).map(|n| format!("l{n}")).collect();
    for i in 1..=10 {
        for l in &lines {
            a.ingest(reading(l, i)).await.unwrap();
        }
    }
    assert!([&a, &b].iter().all(|n| n.compressor().stats().held > 0), "both hold values");
    for n in [&a, &b] {
        for l in &lines {
            assert_eq!(minutes(n, l).await, [1, 10], "{l}");
        }
    }

    // A delete on one node drops the held values of both.
    let q = serde_json::json!({"start_absolute": 0, "end_absolute": 86_400_000, "metrics": [{"name": "oven"}]});
    let del = Request::post("/api/v1/datapoints/delete").body(Body::from(q.to_string())).unwrap();
    assert_eq!(call(&a, del).await.0, StatusCode::NO_CONTENT);
    assert_eq!([a.compressor().stats().held, b.compressor().stats().held], [0, 0]);

    // A node that does not answer costs its held values, not the query.
    for i in 11..=20 {
        for l in &lines {
            a.ingest(reading(l, i)).await.unwrap();
        }
    }
    b.cluster().unwrap().stop();
    let _ = stop_b.send(true);
    for l in &lines {
        let got = minutes(&a, l).await;
        assert!(got == [11, 20] || got == [11], "{l}: {got:?}");
    }
    a.cluster().unwrap().stop();
}
