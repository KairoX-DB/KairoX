//! Job files on another node's disk: two nodes in one process, talking
//! over real gRPC on loopback, sharing job records (as in a cluster on
//! one Cassandra). A snapshot taken on node A downloads and restores
//! through node B; with A down, B says so.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use futures::StreamExt;
use kairox_auth::{AccessMode, MemorySecretStore, Principal, SecretStore, Security};
use kairox_cluster::{Cluster, ClusterConfig, DiscoveryConfig, NodeRole, rpc};
use kairox_jobs::{FileBody, JobSpec, Jobs, JobsConfig, Status};
use kairox_storage::memory::MemoryStore;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::watch;

const SECRET: &str = "a-test-cluster-secret";

/// Tables of JSON rows in memory, keyed by their `k` field.
#[derive(Default)]
struct FakeDb {
    tables: Mutex<BTreeMap<String, BTreeMap<String, String>>>,
}

struct Rows(Vec<String>);

#[kairox_cluster::async_trait]
impl kairox_storage::RowReader for Rows {
    async fn next_rows(&mut self) -> kairox_core::Result<Option<Vec<String>>> {
        if self.0.is_empty() {
            return Ok(None);
        }
        let n = self.0.len().min(500);
        Ok(Some(self.0.drain(..n).collect()))
    }
}

#[kairox_cluster::async_trait]
impl kairox_storage::Snapshots for FakeDb {
    fn snapshot_source(&self) -> String {
        "fake".into()
    }
    async fn snapshot_tables(&self) -> kairox_core::Result<Vec<String>> {
        Ok(self.tables.lock().unwrap().keys().cloned().collect())
    }
    async fn table_rows(&self, t: &str) -> kairox_core::Result<Box<dyn kairox_storage::RowReader>> {
        Ok(Box::new(Rows(self.tables.lock().unwrap()[t].values().cloned().collect())))
    }
    async fn truncate_table(&self, t: &str) -> kairox_core::Result<()> {
        self.tables.lock().unwrap().entry(t.into()).or_default().clear();
        Ok(())
    }
    async fn insert_rows(&self, t: &str, rows: &[String]) -> kairox_core::Result<()> {
        let mut all = self.tables.lock().unwrap();
        for r in rows {
            let k = serde_json::from_str::<serde_json::Value>(r).unwrap()["k"].as_str().unwrap().to_string();
            all.entry(t.into()).or_default().insert(k, r.clone());
        }
        Ok(())
    }
    fn restored(&self) {}
}

struct Node {
    cluster: Arc<Cluster>,
    jobs: Jobs,
    db: Arc<FakeDb>,
    stop: watch::Sender<bool>,
    _dir: tempfile::TempDir,
}

async fn node(id: &str, seeds: Vec<String>, records: Arc<dyn SecretStore>) -> (Node, String) {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap().to_string();
    let cfg = ClusterConfig {
        enabled: true,
        node_id: Some(id.into()),
        secret: Some(SECRET.into()),
        rpc_listen: addr.clone(),
        rpc_advertise: Some(addr.clone()),
        http_advertise: Some("127.0.0.1:8080".into()),
        discovery: DiscoveryConfig { seeds, ..DiscoveryConfig::default() },
        gossip_interval_ms: 100,
        dead_after_ms: 600,
        ..ClusterConfig::default()
    };
    let cluster = Cluster::new(cfg, NodeRole::All, "127.0.0.1:8080", "test").unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut jc = JobsConfig::new(dir.path());
    jc.points_per_sec = 0;
    let jobs = Jobs::open(Arc::new(MemoryStore::new()), records, Arc::new(MemorySecretStore::default()), None, jc)
        .await
        .unwrap();
    let db = Arc::new(FakeDb::default());
    jobs.set_snapshots(db.clone());
    jobs.set_node(id);
    kairox_api::jobs::connect_cluster(&cluster, &jobs);
    let (stop, mut rx) = watch::channel(false);
    tokio::spawn(rpc::serve(cluster.clone(), l, async move {
        let _ = rx.wait_for(|s| *s).await;
    }));
    cluster.start();
    (Node { cluster, jobs, db, stop, _dir: dir }, addr)
}

async fn until(what: &str, mut f: impl FnMut() -> bool) {
    for _ in 0..100 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for: {what}");
}

fn spec(v: serde_json::Value) -> JobSpec {
    serde_json::from_value(v).unwrap()
}

async fn finish(jobs: &Jobs, id: &str) -> kairox_jobs::Job {
    let j = jobs.wait(id, Duration::from_secs(30)).await.unwrap();
    assert!(j.status.finished(), "{j:?}");
    j
}

/// Rows that do not compress away, so the file spans several chunks.
fn rows(n: usize) -> BTreeMap<String, String> {
    let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
    (0..n)
        .map(|i| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let k = format!("p{i:06}");
            (k.clone(), serde_json::json!({"k": k, "v": format!("{x:016x}{:016x}", x.rotate_left(29))}).to_string())
        })
        .collect()
}

#[tokio::test]
async fn snapshot_on_one_node_downloads_and_restores_on_another() {
    let records: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::default());
    let (a, a_addr) = node("node-a", vec![], records.clone()).await;
    let (b, _) = node("node-b", vec![a_addr], records.clone()).await;
    until("both nodes see each other", || a.cluster.members().len() == 2 && b.cluster.members().len() == 2).await;

    a.db.tables.lock().unwrap().insert("points".into(), rows(30_000));
    b.db.tables.lock().unwrap().insert("points".into(), BTreeMap::new());
    let snap = a.jobs.submit(spec(serde_json::json!({"type": "db_snapshot"})), "admin").await.unwrap();
    let snap = finish(&a.jobs, &snap.id).await;
    assert_eq!(snap.status, Status::Succeeded, "{snap:?}");
    let name = snap.files[0].name.clone();
    let on_a = std::fs::read(a.jobs.file(&snap.id, &name).unwrap()).unwrap();
    assert!(on_a.len() > 2 * rpc::FILE_CHUNK, "spans several chunks: {} bytes", on_a.len());

    // Node B lists the job (shared records) but holds no copy.
    b.jobs.refresh().await;
    assert!(b.jobs.file(&snap.id, &name).is_none());
    assert_eq!(b.jobs.held_elsewhere(&b.jobs.get(&snap.id).unwrap()).as_deref(), Some("node-a"));

    // Download through node B's HTTP API: streamed from node A.
    let app = kairox_api::jobs::routes(kairox_api::jobs::JobsState {
        jobs: b.jobs.clone(),
        security: Arc::new(Security::in_memory(AccessMode::Passwordless)),
    });
    let get_as = |p: Principal| {
        let mut r = Request::get(format!("/api/v1/jobs/{}/files/{name}", snap.id)).body(Body::empty()).unwrap();
        r.extensions_mut().insert(p);
        r
    };
    let get = || get_as(Principal::Admin);
    // Rights are checked on the node the browser talks to: another user
    // does not see the admin's snapshot, wherever the file is.
    let other = Principal::User { name: "bob".into(), admin: false };
    let res = tower::ServiceExt::oneshot(app.clone(), get_as(other)).await.unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    // Making the snapshot can keep a busy machine from gossiping for longer
    // than `dead_after_ms`; the nodes find each other again by themselves.
    until("node B sees node A", || b.cluster.member_alive("node-a") == Some(true)).await;
    let res = tower::ServiceExt::oneshot(app.clone(), get()).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["content-length"], on_a.len().to_string().as_str());
    let body = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap();
    assert!(body[..] == on_a[..], "same bytes as on node A");

    // Restore on node B from node A's file.
    until("node B sees node A", || b.cluster.member_alive("node-a") == Some(true)).await;
    let restore =
        serde_json::json!({"type": "db_restore", "snapshot": snap.id, "confirm": "RESTORE", "mode": "replace"});
    let r = finish(&b.jobs, &b.jobs.submit(spec(restore.clone()), "admin").await.unwrap().id).await;
    assert_eq!(r.status, Status::Succeeded, "{r:?}");
    assert_eq!(b.db.tables.lock().unwrap()["points"], a.db.tables.lock().unwrap()["points"]);

    // Node A down: a clear answer naming it.
    a.cluster.stop();
    let _ = a.stop.send(true);
    until("node B sees node A down", || b.cluster.member_alive("node-a") == Some(false)).await;
    let res = tower::ServiceExt::oneshot(app, get()).await.unwrap();
    assert_eq!(res.status(), StatusCode::SERVICE_UNAVAILABLE);
    let text = String::from_utf8(axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap().to_vec()).unwrap();
    assert!(text.contains("node-a") && text.contains("is down"), "{text}");
    let r = finish(&b.jobs, &b.jobs.submit(spec(restore), "admin").await.unwrap().id).await;
    assert_eq!(r.status, Status::Failed);
    assert!(r.error.as_deref().unwrap_or_default().contains("is down"), "{r:?}");
    b.cluster.stop();
    let _ = b.stop.send(true);
}

/// A file the holder no longer has, or a checksum that does not match,
/// is an error, never a silently short download.
#[tokio::test]
async fn missing_file_on_the_holder_is_an_error() {
    let records: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::default());
    let (a, a_addr) = node("node-a", vec![], records.clone()).await;
    let (b, _) = node("node-b", vec![a_addr], records.clone()).await;
    until("both nodes see each other", || a.cluster.members().len() == 2 && b.cluster.members().len() == 2).await;
    a.db.tables.lock().unwrap().insert("points".into(), rows(10));
    let snap = a.jobs.submit(spec(serde_json::json!({"type": "db_snapshot"})), "admin").await.unwrap();
    let snap = finish(&a.jobs, &snap.id).await;
    let name = snap.files[0].name.clone();
    b.jobs.refresh().await;
    match b.jobs.open_file(&snap.id, &name).await {
        Ok(Some(FileBody::Remote { size, stream })) => {
            let got: Vec<_> = stream.collect().await;
            assert_eq!(got.iter().map(|c| c.as_ref().unwrap().len() as u64).sum::<u64>(), size);
        }
        _ => panic!("streamed from node A"),
    }
    std::fs::remove_file(a.jobs.file(&snap.id, &name).unwrap()).unwrap();
    let Err(e) = b.jobs.open_file(&snap.id, &name).await else { panic!("the file is gone on node A") };
    assert!(e.to_string().contains("not on this server"), "{e}");
    for n in [&a, &b] {
        n.cluster.stop();
        let _ = n.stop.send(true);
    }
}
