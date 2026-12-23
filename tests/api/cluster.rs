//! Two API nodes in one cluster: writes reach the node owning each series,
//! and `/api/v1/cluster` and `/metrics` describe the cluster.

use axum::{Router, body::Body, http::Request};
use http_body_util::BodyExt;
use kairox_api::{Api, ApiOptions, Limits, router_with};
use kairox_auth::{AccessMode, Security};
use kairox_cluster::{Cluster, ClusterConfig, DiscoveryConfig, NodeRole, rpc};
use kairox_core::{Tags, Timestamp};
use kairox_integration_tests::{get, post_json, send_full};
use kairox_storage::memory::MemoryStore;
use kairox_storage::{SeriesIndex, Storage, TagFilter};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use tower::ServiceExt;

struct Node {
    app: Router,
    store: Arc<MemoryStore>,
    cluster: Arc<Cluster>,
    _stop: watch::Sender<bool>,
}

async fn node(id: &str, listener: tokio::net::TcpListener, seeds: Vec<String>) -> Node {
    let addr = listener.local_addr().unwrap().to_string();
    let cfg = ClusterConfig {
        enabled: true,
        node_id: Some(id.into()),
        secret: Some("a-test-secret-of-enough-length".into()),
        rpc_listen: addr.clone(),
        rpc_advertise: Some(addr),
        http_advertise: Some("127.0.0.1:8080".into()),
        discovery: DiscoveryConfig { seeds, ..DiscoveryConfig::default() },
        gossip_interval_ms: 100,
        dead_after_ms: 1000,
        ..ClusterConfig::default()
    };
    let store = Arc::new(MemoryStore::new());
    let api = Api::new(store.clone() as Arc<dyn Storage>, Limits::default());
    let cluster = Cluster::new(cfg, NodeRole::All, "127.0.0.1:8080", "test").unwrap();
    kairox_api::cluster::attach(&api, cluster.clone());
    let (stop, mut rx) = watch::channel(false);
    tokio::spawn(rpc::serve(cluster.clone(), listener, async move {
        let _ = rx.wait_for(|s| *s).await;
    }));
    cluster.start();
    let app = app(api).await;
    Node { app, store, cluster, _stop: stop }
}

async fn app(api: Arc<Api>) -> Router {
    let security = Arc::new(Security::in_memory(AccessMode::Passwordless));
    security.setup(&security.setup_token().unwrap(), "cluster-test-pass").await.unwrap();
    router_with(api, ApiOptions { security, secure_cookie: false, ui_dir: None, admin: true, jobs: None })
}

/// GET as the admin: the cluster view lists internal addresses.
async fn admin_get(app: &Router, path: &str) -> (u16, serde_json::Value) {
    use base64::Engine;
    let auth = base64::engine::general_purpose::STANDARD.encode("admin:cluster-test-pass");
    let req = Request::get(path).header("authorization", format!("Basic {auth}")).body(Body::empty()).unwrap();
    let (s, _, v) = send_full(app, req).await;
    (s, v)
}

async fn series(store: &MemoryStore) -> Vec<String> {
    let mut v: Vec<String> = store
        .series("m", &TagFilter::default(), Timestamp::MIN, Timestamp::MAX)
        .await
        .unwrap()
        .into_iter()
        .map(|t| t.get("i").cloned().unwrap_or_default())
        .collect();
    v.sort();
    v
}

#[tokio::test]
async fn writes_reach_the_owner() {
    let l1 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let l2 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a1 = l1.local_addr().unwrap().to_string();
    let n1 = node("n1", l1, vec![]).await;
    let n2 = node("n2", l2, vec![a1]).await;
    for _ in 0..100 {
        if n1.cluster.routing().map.nodes().len() == 2 && n2.cluster.routing().map.nodes().len() == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(n1.cluster.routing().map.nodes().len(), 2, "nodes found each other");

    let body: Vec<_> =
        (0..64).map(|i| json!({"name": "m", "tags": {"i": format!("{i:02}")}, "datapoints": [[1000, i]]})).collect();
    assert_eq!(post_json(&n1.app, "/api/v1/datapoints", json!(body)).await.0, 204);

    // Each series is stored by its owner only.
    let routing = n1.cluster.routing();
    let mut want = (vec![], vec![]);
    for i in 0..64 {
        let tags: Tags = [("i".to_string(), format!("{i:02}"))].into_iter().collect();
        match routing.map.owner_of("m", &tags) {
            Some("n1") => want.0.push(format!("{i:02}")),
            _ => want.1.push(format!("{i:02}")),
        }
    }
    assert!(!want.0.is_empty() && !want.1.is_empty(), "both nodes own some of 64 series");
    assert_eq!(series(&n1.store).await, want.0);
    assert_eq!(series(&n2.store).await, want.1);

    assert_eq!(get(&n1.app, "/api/v1/cluster").await.0, 401, "admin only");
    let (status, v) = admin_get(&n1.app, "/api/v1/cluster").await;
    assert_eq!(status, 200);
    assert_eq!(v["enabled"], true);
    assert_eq!(v["node_id"], "n1");
    assert_eq!(v["members"].as_array().unwrap().len(), 2);
    assert_eq!(v["shards"].as_array().unwrap().len(), 4096);
    assert_eq!(v["counters"]["forwarded_points"], want.1.len());

    let res = n2.app.clone().oneshot(Request::get("/metrics").body(Body::empty()).unwrap()).await.unwrap();
    let text = String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    assert!(text.contains(&format!("kairox_cluster_received_points_total {}", want.1.len())), "{text}");
    assert!(text.contains("kairox_cluster_members_alive 2"));
}

#[tokio::test]
async fn single_node_view() {
    let app = app(Api::new(Arc::new(MemoryStore::new()), Limits::default())).await;
    let (status, v) = admin_get(&app, "/api/v1/cluster").await;
    assert_eq!(status, 200);
    assert_eq!(v["enabled"], false);
    assert_eq!(v["members"][0]["shards"], 4096);
}

/// Settings a join writes, kept in `dir`.
fn settings(api: &Arc<Api>, dir: &std::path::Path, http: &str, cluster: &str) {
    use kairox_api::settings::{Layers, SettingsService};
    use kairox_core::settings::{Registry, Setting};
    let mut r = Registry::new();
    let s = r.section("all", "All", "");
    for k in [
        "cluster.node_id",
        "cluster.cluster_id",
        "cluster.secret",
        "cluster.discovery.method",
        "cluster.tls.ca_file",
        "node.role",
        "storage.backend",
        "http.listen",
    ] {
        s.add(Setting::text(k, k).optional().help("h"));
    }
    s.add(Setting::bool("cluster.enabled", "on").default(false).help("h"));
    s.add(Setting::list("cluster.discovery.seeds", "seeds").optional().help("h"));
    let layers = Layers {
        file: json!({"http": {"listen": http}, "storage": {"backend": "cassandra"},
            "cluster": {"cluster_id": cluster, "secret": "a-test-secret-of-enough-length"}}),
        ..Default::default()
    };
    api.set_settings(Arc::new(SettingsService::new(r, layers, dir.join("settings.json"), Default::default())));
}

/// Serve `api` over real HTTP, so that callers have an address.
async fn serve_http(api: Arc<Api>, listener: tokio::net::TcpListener) -> Router {
    let app = app(api).await;
    let svc = app.clone().into_make_service_with_connect_info::<std::net::SocketAddr>();
    tokio::spawn(async move { axum::serve(listener, svc).await });
    app
}

async fn admin_post(app: &Router, path: &str, body: serde_json::Value) -> (u16, serde_json::Value) {
    use base64::Engine;
    let auth = base64::engine::general_purpose::STANDARD.encode("admin:cluster-test-pass");
    let req = Request::post(path)
        .header("authorization", format!("Basic {auth}"))
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let (s, _, v) = send_full(app, req).await;
    (s, v)
}

/// Wait until the cluster has answered; the joining state then.
async fn answered(app: &Router) -> serde_json::Value {
    for _ in 0..200 {
        let v = admin_get(app, "/api/v1/cluster/joining").await.1;
        if v["asking"] == false {
            return v;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("no answer");
}

/// A new server looks up a cluster, chooses it and joins with its key: a
/// wrong key is refused, and a key works once.
#[tokio::test]
async fn new_server_joins_the_chosen_cluster() {
    let bind = || tokio::net::TcpListener::bind("127.0.0.1:0");
    let dir = tempfile::tempdir().unwrap();

    let (rpc_l, http_l) = (bind().await.unwrap(), bind().await.unwrap());
    let (rpc_addr, http) = (rpc_l.local_addr().unwrap().to_string(), http_l.local_addr().unwrap().to_string());
    let member = Api::new(Arc::new(MemoryStore::new()), Limits::default());
    let cfg = ClusterConfig {
        enabled: true,
        node_id: Some("boiler-1".into()),
        cluster_id: "Boiler house".into(),
        secret: Some("a-test-secret-of-enough-length".into()),
        rpc_listen: rpc_addr.clone(),
        rpc_advertise: Some(rpc_addr.clone()),
        http_advertise: Some(http.clone()),
        ..ClusterConfig::default()
    };
    let cluster = Cluster::new(cfg, NodeRole::All, &http, "test").unwrap();
    kairox_api::cluster::attach(&member, cluster.clone());
    let _rpc = tokio::spawn(rpc::serve(cluster.clone(), rpc_l, std::future::pending()));
    cluster.start();
    let member_dir = dir.path().join("member");
    std::fs::create_dir(&member_dir).unwrap();
    settings(&member, &member_dir, &http, "Boiler house");
    let member = serve_http(member, http_l).await;

    let new_l = bind().await.unwrap();
    let new_http = new_l.local_addr().unwrap().to_string();
    let api = Api::new(Arc::new(MemoryStore::new()), Limits::default());
    settings(&api, dir.path(), &new_http, "kairox");
    let new = serve_http(api.clone(), new_l).await;

    // The cluster names itself to anyone; choosing one needs an admin.
    let (s, about) = get(&member, "/api/v1/cluster/about").await;
    assert_eq!(s, 200);
    assert!(!about.to_string().contains("secret"), "{about}");
    assert_eq!(get(&new, "/api/v1/cluster/about").await.0, 404);
    assert_eq!(get(&new, "/api/v1/cluster/nearby").await.0, 401);
    let (s, v) = admin_get(&new, &format!("/api/v1/cluster/nearby?address={http}")).await;
    assert_eq!(s, 200, "{v}");
    let c = &v["clusters"][0];
    assert_eq!(c["name"], "Boiler house");
    assert_eq!(c["servers"], json!([{"name": "boiler-1", "address": http}]));

    let ask = |key: &str| json!({"cluster": "Boiler house", "addresses": [http], "key": key, "role": "query"});
    assert_eq!(post_json(&new, "/api/v1/cluster/join", ask("ABCD-EFGH")).await.0, 401);

    // No key was made yet.
    assert_eq!(admin_post(&new, "/api/v1/cluster/join", ask("ABCD-EFGH")).await.0, 200);
    let v = answered(&new).await;
    assert!(v["problem"].as_str().unwrap().contains("has no join key in force"), "{v}");
    assert_eq!(v["waiting"], false);

    // A wrong key; it stays good for the right server.
    let (s, k) = admin_post(&member, "/api/v1/cluster/join-key", json!({})).await;
    assert_eq!(s, 200, "{k}");
    let key = k["key"].as_str().unwrap();
    let wrong = if key == "ABCD-EFGH" { "ABCD-EFGJ" } else { "ABCD-EFGH" };
    assert_eq!(admin_post(&new, "/api/v1/cluster/join", ask(wrong)).await.0, 200);
    let v = answered(&new).await;
    assert!(v["problem"].as_str().unwrap().contains("not the join key of Boiler house"), "{v}");
    assert_eq!(v["waiting"], false);

    let (s, v) = admin_post(&new, "/api/v1/cluster/join", ask(key)).await;
    assert_eq!((s, &v["asking"]), (200, &json!(true)), "{v}");
    let v = answered(&new).await;
    assert!(v["joined_as"].is_string(), "{v}");
    assert_eq!((&v["cluster"], &v["problem"]), (&json!("Boiler house"), &json!(null)));
    let saved = std::fs::read_to_string(dir.path().join("settings.json")).unwrap();
    for part in ["Boiler house", rpc_addr.as_str(), "query"] {
        assert!(saved.contains(part), "{part} in {saved}");
    }
    api.restart_wanted().await;
    assert!(!api.restart_keeps_sessions(), "the cluster has its own accounts");

    // Used up.
    assert_eq!(admin_get(&member, "/api/v1/cluster/join-key").await.0, 404);
}
