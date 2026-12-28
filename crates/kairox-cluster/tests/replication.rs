//! WAL replication between nodes in one process (ADR 0018): each node's
//! write-ahead log is copied to a peer before writes are acknowledged, and
//! the peer writes the copy into storage when the node dies.

use async_trait::async_trait;
use kairox_cluster::membership::LocalWriter;
use kairox_cluster::{Cluster, ClusterConfig, DiscoveryConfig, NodeRole, rpc};
use kairox_core::{Error, Point, Result, Tags, Timestamp, Value, WriteBatch};
use kairox_storage::buffered::{BufferConfig, BufferedStore, ReplicaSink, ReplicationAck, ReplicationConfig};
use kairox_storage::memory::MemoryStore;
use kairox_storage::{MetaStore, PointStore, SeriesData, SeriesIndex, ServiceKeyStore, TagFilter};
use kairox_wal::WalConfig;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;
use tokio::sync::watch;

const SECRET: &str = "a-test-cluster-secret";

/// The shared database, which can be switched off.
struct Db {
    inner: MemoryStore,
    up: AtomicBool,
}

#[async_trait]
impl SeriesIndex for Db {
    async fn metric_names(&self) -> Result<Vec<String>> {
        self.inner.metric_names().await
    }
    async fn tag_names(&self) -> Result<Vec<String>> {
        self.inner.tag_names().await
    }
    async fn tag_values(&self) -> Result<Vec<String>> {
        self.inner.tag_values().await
    }
    async fn series(&self, m: &str, f: &TagFilter, s: Timestamp, e: Timestamp) -> Result<Vec<Tags>> {
        self.inner.series(m, f, s, e).await
    }
}

#[async_trait]
impl PointStore for Db {
    async fn write(&self, b: Vec<WriteBatch>) -> Result<()> {
        if !self.up.load(Ordering::SeqCst) {
            return Err(Error::Unavailable("down".into()));
        }
        self.inner.write(b).await
    }
    async fn scan(&self, m: &str, s: Timestamp, e: Timestamp, f: &TagFilter) -> Result<Vec<SeriesData>> {
        self.inner.scan(m, s, e, f).await
    }
    async fn delete_range(&self, m: &str, s: Timestamp, e: Timestamp, f: &TagFilter) -> Result<()> {
        self.inner.delete_range(m, s, e, f).await
    }
    async fn delete_metric(&self, m: &str) -> Result<()> {
        self.inner.delete_metric(m).await
    }
}

#[async_trait]
impl MetaStore for Db {
    async fn health(&self) -> Result<()> {
        if self.up.load(Ordering::SeqCst) { Ok(()) } else { Err(Error::Unavailable("down".into())) }
    }
}

impl ServiceKeyStore for Db {}

struct Writer(Arc<BufferedStore<Db>>);

#[async_trait]
impl LocalWriter for Writer {
    async fn write_local(&self, b: Vec<WriteBatch>) -> Result<usize> {
        let n = b.iter().map(|b| b.points.len()).sum();
        self.0.write(b).await?;
        Ok(n)
    }
}

struct Node {
    cluster: Arc<Cluster>,
    store: Arc<BufferedStore<Db>>,
    stop: watch::Sender<bool>,
    _writer: Arc<dyn LocalWriter>,
    _dir: tempfile::TempDir,
}

async fn node(id: &str, seeds: Vec<String>, db: Arc<Db>, ack: ReplicationAck) -> (Node, String) {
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
        // Every node keeps what it receives, so one node's log holds it all.
        forward_writes: false,
        replication_ack: ack,
        ..ClusterConfig::default()
    };
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(BufferedStore::open(db, BufferConfig::new(WalConfig::new(dir.path().join("wal")))).unwrap());
    let cluster = Cluster::new(cfg, NodeRole::All, "127.0.0.1:8080", "test").unwrap();
    cluster.enable_replicas(&dir.path().join("wal-replicas")).unwrap();
    let writer: Arc<dyn LocalWriter> = Arc::new(Writer(store.clone()));
    cluster.set_writer(Arc::downgrade(&writer) as Weak<dyn LocalWriter>);
    let (stop, mut rx) = watch::channel(false);
    tokio::spawn(rpc::serve(cluster.clone(), l, async move {
        let _ = rx.wait_for(|s| *s).await;
    }));
    cluster.start();
    let sink: Arc<dyn ReplicaSink> = cluster.clone();
    store.start_replication(sink, ReplicationConfig { ack, ..ReplicationConfig::default() });
    (Node { cluster, store, stop, _writer: writer, _dir: dir }, addr)
}

async fn until(what: &str, secs: u64, mut f: impl FnMut() -> bool) {
    for _ in 0..secs * 20 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for {what}");
}

fn batch(i: usize) -> WriteBatch {
    let tags: Tags = [("i".to_string(), (i % 7).to_string())].into_iter().collect();
    WriteBatch { name: "m".into(), tags, points: vec![Point::new(i as i64, Value::Long(i as i64))] }
}

async fn stored(db: &Db) -> usize {
    db.inner.scan("m", 0, i64::MAX, &TagFilter::all()).await.unwrap().iter().map(|s| s.points.len()).sum()
}

/// Cassandra is down, so n1's log holds every write; n1 dies (its disk with
/// it). Its peer writes the copy into storage once Cassandra is back.
async fn peer_replays_a_dead_nodes_log(ack: ReplicationAck) {
    let db = Arc::new(Db { inner: MemoryStore::new(), up: AtomicBool::new(false) });
    let (n1, a1) = node("n1", vec![], db.clone(), ack).await;
    let (n2, _) = node("n2", vec![a1.clone()], db.clone(), ack).await;
    let (n3, _) = node("n3", vec![a1.clone()], db.clone(), ack).await;
    for n in [&n1, &n2, &n3] {
        until("three owners", 10, || n.cluster.routing().map.nodes().len() == 3).await;
    }
    let peer_id = n1.cluster.replication_peer().unwrap();
    assert_ne!(peer_id, "n1");
    // Every node agrees who keeps n1's copy.
    assert_eq!(n2.cluster.peer_of("n1"), Some(peer_id.clone()));
    assert_eq!(n3.cluster.peer_of("n1"), Some(peer_id.clone()));
    let peer = if peer_id == "n2" { &n2 } else { &n3 };
    let other = if peer_id == "n2" { &n3 } else { &n2 };
    until("n1's peer answers", 10, || n1.store.replication_stats().is_some_and(|s| s.peer_ok)).await;

    for i in 0..300 {
        n1.cluster.route(vec![batch(i)]).await.unwrap();
        if ack == ReplicationAck::Peer {
            // Acknowledged means the peer holds it too.
            let head = n1.store.wal().head();
            let held = peer.cluster.replicas().unwrap().list().iter().find(|r| r.origin == "n1").map(|r| r.held_lsn);
            assert!(held >= Some(head), "write {i}: peer holds {held:?}, head {head}");
        }
    }
    if ack == ReplicationAck::Local {
        until("the copy catches up", 10, || {
            peer.cluster.replicas().unwrap().list().iter().any(|r| r.origin == "n1" && r.held_lsn == 300)
        })
        .await;
    }
    assert!(other.cluster.replicas().unwrap().list().is_empty(), "only one node holds the copy");
    // n1 counts a record as sent once the peer's answer is back, a moment
    // after the peer holds it.
    until("n1 counts what it sent", 10, || n1.store.replication_stats().is_some_and(|s| s.sent_records >= 300)).await;
    let st = n1.store.replication_stats().unwrap();
    assert_eq!(st.sent_records, 300);
    assert!(st.sent_bytes > 0);

    // n1 dies without a word, its log lost with it.
    let _ = n1.stop.send(true);
    n1.cluster.stop();
    drop(n1);
    db.up.store(true, Ordering::SeqCst);
    until("the peer replays n1's copy", 20, || {
        peer.cluster.replicas().unwrap().counters.replays.load(Ordering::Relaxed) == 1
    })
    .await;
    peer.store.flush(Duration::from_secs(10)).await.unwrap();
    assert_eq!(stored(&db).await, 300, "every write of the dead node is in storage");
    // Only n1's: the other survivor may have started its own copy here already.
    assert!(peer.cluster.replicas().unwrap().list().iter().all(|r| r.origin != "n1"), "the copy is gone");
    // Replayed once: nothing more happens on later rounds.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let r = peer.cluster.replicas().unwrap();
    assert_eq!(r.counters.replays.load(Ordering::Relaxed), 1);
    assert_eq!(r.counters.replayed_points.load(Ordering::Relaxed), 300);
    // The survivors now copy to each other.
    until("survivors pair up", 10, || {
        peer.store.replication_stats().is_some_and(|s| s.peer.as_deref() == Some(other.cluster.id()))
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn peer_ack_replays_dead_node() {
    peer_replays_a_dead_nodes_log(ReplicationAck::Peer).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn local_ack_replays_dead_node() {
    peer_replays_a_dead_nodes_log(ReplicationAck::Local).await;
}

/// Flushed records are dropped from the copy: a live node's peer holds
/// only what is not in storage yet.
#[tokio::test(flavor = "multi_thread")]
async fn copies_are_trimmed_once_flushed() {
    let db = Arc::new(Db { inner: MemoryStore::new(), up: AtomicBool::new(true) });
    let (n1, a1) = node("n1", vec![], db.clone(), ReplicationAck::Peer).await;
    let (n2, _) = node("n2", vec![a1.clone()], db.clone(), ReplicationAck::Peer).await;
    for n in [&n1, &n2] {
        until("two owners", 10, || n.cluster.routing().map.nodes().len() == 2).await;
    }
    until("peer answers", 10, || n1.store.replication_stats().is_some_and(|s| s.peer_ok)).await;
    for i in 0..50 {
        n1.cluster.route(vec![batch(i)]).await.unwrap();
    }
    n1.store.flush(Duration::from_secs(5)).await.unwrap();
    until("copy trimmed", 10, || {
        n2.cluster.replicas().unwrap().list().iter().all(|r| r.origin != "n1" || r.flushed_lsn >= r.held_lsn)
    })
    .await;
    // A clean stop: n1 leaves; the copy has nothing to replay.
    n1.cluster.leave().await;
    let _ = n1.stop.send(true);
    drop(n1);
    until("copy dropped", 20, || n2.cluster.replicas().unwrap().list().is_empty()).await;
    assert_eq!(n2.cluster.replicas().unwrap().counters.replayed_points.load(Ordering::Relaxed), 0);
    assert_eq!(stored(&db).await, 50);
}

/// A single node has no peer: writes are not held up.
#[tokio::test(flavor = "multi_thread")]
async fn alone_writes_go_on() {
    let db = Arc::new(Db { inner: MemoryStore::new(), up: AtomicBool::new(true) });
    let (n1, _) = node("n1", vec![], db.clone(), ReplicationAck::Peer).await;
    let t = std::time::Instant::now();
    for i in 0..20 {
        n1.cluster.route(vec![batch(i)]).await.unwrap();
    }
    assert!(t.elapsed() < Duration::from_secs(2));
    assert_eq!(n1.store.replication_stats().unwrap().peer, None);
}
