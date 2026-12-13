//! Nodes in one process, talking over real gRPC on loopback.

use async_trait::async_trait;
use kairox_cluster::membership::LocalWriter;
use kairox_cluster::{Cluster, ClusterConfig, ClusterTls, DiscoveryConfig, NodeRole, rpc, shard_of};
use kairox_core::{Point, Tags, Value, WriteBatch};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use tokio::sync::watch;

const SECRET: &str = "a-test-cluster-secret";

#[derive(Default)]
struct Store(Mutex<Vec<WriteBatch>>);

#[async_trait]
impl LocalWriter for Store {
    async fn write_local(&self, b: Vec<WriteBatch>) -> kairox_core::Result<usize> {
        let n = b.iter().map(|b| b.points.len()).sum();
        self.0.lock().unwrap().extend(b);
        Ok(n)
    }
}

impl Store {
    fn points(&self) -> usize {
        self.0.lock().unwrap().iter().map(|b| b.points.len()).sum()
    }
}

struct Node {
    cluster: Arc<Cluster>,
    store: Arc<Store>,
    stop: watch::Sender<bool>,
}

async fn listener() -> (tokio::net::TcpListener, String) {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let a = l.local_addr().unwrap().to_string();
    (l, a)
}

fn config(id: &str, addr: &str, seeds: Vec<String>, tls: Option<ClusterTls>, secret: &str) -> ClusterConfig {
    ClusterConfig {
        enabled: true,
        node_id: Some(id.into()),
        secret: Some(secret.into()),
        rpc_listen: addr.into(),
        rpc_advertise: Some(addr.into()),
        http_advertise: Some("127.0.0.1:8080".into()),
        discovery: DiscoveryConfig { seeds, ..DiscoveryConfig::default() },
        tls,
        gossip_interval_ms: 100,
        dead_after_ms: 600,
        ..ClusterConfig::default()
    }
}

async fn start(cfg: ClusterConfig, l: tokio::net::TcpListener, role: NodeRole) -> Node {
    let cluster = Cluster::new(cfg, role, "127.0.0.1:8080", "test").unwrap();
    let store = Arc::new(Store::default());
    let w: Arc<dyn LocalWriter> = store.clone();
    cluster.set_writer(Arc::downgrade(&w) as Weak<dyn LocalWriter>);
    std::mem::forget(w);
    let (stop, mut rx) = watch::channel(false);
    let c = cluster.clone();
    tokio::spawn(rpc::serve(c, l, async move {
        let _ = rx.wait_for(|s| *s).await;
    }));
    cluster.start();
    Node { cluster, store, stop }
}

async fn until(what: &str, mut f: impl FnMut() -> bool) {
    for _ in 0..100 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for {what}");
}

fn batch(i: usize) -> WriteBatch {
    let tags: Tags = [("i".to_string(), i.to_string())].into_iter().collect();
    WriteBatch { name: "m".into(), tags, points: vec![Point::new(1, Value::Long(i as i64))] }
}

#[tokio::test]
async fn members_routing_and_failover() {
    let (l1, a1) = listener().await;
    let (l2, a2) = listener().await;
    let (l3, a3) = listener().await;
    let (lq, aq) = listener().await;
    let n1 = start(config("n1", &a1, vec![], None, SECRET), l1, NodeRole::Ingest).await;
    let n2 = start(config("n2", &a2, vec![a1.clone()], None, SECRET), l2, NodeRole::Ingest).await;
    let n3 = start(config("n3", &a3, vec![a1.clone()], None, SECRET), l3, NodeRole::All).await;
    let q = start(config("q", &aq, vec![a2.clone()], None, SECRET), lq, NodeRole::Query).await;
    for n in [&n1, &n2, &n3, &q] {
        until("everyone sees everyone", || n.cluster.members().iter().filter(|m| m.alive).count() == 4).await;
        until("three owners", || n.cluster.routing().map.nodes().len() == 3).await;
    }
    let m = q.cluster.members();
    assert_eq!(m[0].id, "q");
    assert_eq!(m[0].shards, 0, "query nodes own no shards");
    assert_eq!(m.iter().map(|m| m.shards).sum::<usize>(), 4096);
    assert_eq!(n1.cluster.routing().map, q.cluster.routing().map, "every node computes the same map");
    // Clocks are measured on direct exchanges; one host, so they agree.
    until("clock measured", || q.cluster.members().iter().filter(|m| m.clock_offset_ms.is_some()).count() >= 2).await;
    for m in q.cluster.members() {
        assert!(m.clock_offset_ms.is_none_or(|o| o.abs() < 500), "{}: {:?}", m.id, m.clock_offset_ms);
    }

    // A query node stores nothing itself: every series goes to its owner.
    let batches: Vec<WriteBatch> = (0..300).map(batch).collect();
    assert_eq!(q.cluster.route(batches.clone()).await.unwrap(), 300);
    assert_eq!(q.store.points(), 0);
    assert_eq!(n1.store.points() + n2.store.points() + n3.store.points(), 300);
    let map = q.cluster.routing();
    for (n, id) in [(&n1, "n1"), (&n2, "n2"), (&n3, "n3")] {
        for b in n.store.0.lock().unwrap().iter() {
            assert_eq!(map.map.owner(shard_of(&b.name, &b.tags)), Some(id));
        }
    }
    // The same through an ingest node: its own series stay, the rest move.
    let before = n1.store.points();
    n1.cluster.route(batches.clone()).await.unwrap();
    let own = batches.iter().filter(|b| map.map.owner(shard_of(&b.name, &b.tags)) == Some("n1")).count();
    assert_eq!(n1.store.points() - before, own);

    // n2 stops without a word: once it is declared dead its shards move.
    let _ = n2.stop.send(true);
    n2.cluster.stop();
    until("n2 is dead", || q.cluster.routing().map.nodes().len() == 2).await;
    let total = |ns: &[&Node]| ns.iter().map(|n| n.store.points()).sum::<usize>();
    let before = total(&[&n1, &n3, &q]);
    assert_eq!(q.cluster.route(batches.clone()).await.unwrap(), 300);
    assert_eq!(total(&[&n1, &n3, &q]) - before, 300, "no write is lost");
    let n2_member = q.cluster.members().into_iter().find(|m| m.id == "n2").unwrap();
    assert!(!n2_member.alive);

    // n3 leaves politely: its shards move at once.
    n3.cluster.leave().await;
    until("n3 left", || q.cluster.routing().map.nodes() == ["n1"]).await;
}

#[tokio::test]
async fn wrong_secret_is_refused() {
    let (l1, a1) = listener().await;
    let (l2, a2) = listener().await;
    let n1 = start(config("n1", &a1, vec![], None, SECRET), l1, NodeRole::All).await;
    let n2 = start(config("n2", &a2, vec![a1.clone()], None, "another-cluster-secret"), l2, NodeRole::All).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(n1.cluster.members().len(), 1);
    assert_eq!(n2.cluster.members().len(), 1);
    assert!(n1.cluster.counters.rejected_calls.load(std::sync::atomic::Ordering::Relaxed) > 0);
}

#[tokio::test]
async fn leader_election() {
    let (l1, a1) = listener().await;
    let (l2, a2) = listener().await;
    let n1 = start(config("n1", &a1, vec![], None, SECRET), l1, NodeRole::Coordinator).await;
    let n2 = start(config("n2", &a2, vec![a1.clone()], None, SECRET), l2, NodeRole::Coordinator).await;
    // A lease like a Cassandra lightweight transaction: one holder until it expires.
    let lease: Arc<Mutex<Option<(String, std::time::Instant)>>> = Arc::default();
    for n in [&n1, &n2] {
        let lease = lease.clone();
        n.cluster.campaign(Duration::from_millis(300), move |holder, ttl| {
            let lease = lease.clone();
            async move {
                let mut l = lease.lock().unwrap();
                let now = std::time::Instant::now();
                match &*l {
                    Some((h, until)) if *h != holder && *until > now => Ok(false),
                    _ => {
                        *l = Some((holder, now + ttl));
                        Ok(true)
                    }
                }
            }
        });
    }
    until("a leader", || n1.cluster.is_leader() || n2.cluster.is_leader()).await;
    for _ in 0..10 {
        assert!(!(n1.cluster.is_leader() && n2.cluster.is_leader()), "two leaders");
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    let (leader, other) = if n1.cluster.is_leader() { (&n1, &n2) } else { (&n2, &n1) };
    leader.cluster.leave().await;
    assert!(!leader.cluster.is_leader());
    until("the other takes over", || other.cluster.is_leader()).await;
}

#[tokio::test]
async fn mutual_tls() {
    use rcgen::{BasicConstraints, CertificateParams, IsCa, KeyPair};
    kairox_cluster_tls_provider();
    let dir = tempfile::tempdir().unwrap();
    let ca_key = KeyPair::generate().unwrap();
    let mut ca_params = CertificateParams::new(Vec::<String>::new()).unwrap();
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca = ca_params.self_signed(&ca_key).unwrap();
    let issuer = rcgen::Issuer::new(ca_params, ca_key);
    let node_key = KeyPair::generate().unwrap();
    let node = CertificateParams::new(vec!["kairox-node".to_string()]).unwrap().signed_by(&node_key, &issuer).unwrap();
    let w = |n: &str, s: String| {
        let p = dir.path().join(n);
        std::fs::write(&p, s).unwrap();
        p
    };
    let tls = ClusterTls {
        ca_file: w("ca.pem", ca.pem()),
        cert_file: w("node.pem", node.pem()),
        key_file: w("node.key", node_key.serialize_pem()),
        server_name: "kairox-node".into(),
    };
    let (l1, a1) = listener().await;
    let (l2, a2) = listener().await;
    let (l3, a3) = listener().await;
    let n1 = start(config("n1", &a1, vec![], Some(tls.clone()), SECRET), l1, NodeRole::All).await;
    let n2 = start(config("n2", &a2, vec![a1.clone()], Some(tls), SECRET), l2, NodeRole::All).await;
    for n in [&n1, &n2] {
        until("tls members", || n.cluster.routing().map.nodes().len() == 2).await;
    }
    let batches: Vec<WriteBatch> = (0..100).map(batch).collect();
    n2.cluster.route(batches).await.unwrap();
    assert_eq!(n1.store.points() + n2.store.points(), 100);
    assert!(n1.store.points() > 0);
    // A node without a client certificate gets nowhere.
    let n3 = start(config("n3", &a3, vec![a1.clone()], None, SECRET), l3, NodeRole::All).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(n3.cluster.members().len(), 1);
    assert!(n1.cluster.members().iter().all(|m| m.id != "n3"));
}

fn kairox_cluster_tls_provider() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
}

/// A member that gossip says is alive but cannot be reached: its points
/// stay on the sender.
#[tokio::test]
async fn unreachable_owner_falls_back() {
    let (l1, a1) = listener().await;
    let n1 = start(config("n1", &a1, vec![], None, SECRET), l1, NodeRole::Query).await;
    let peers = rpc::Peers::new(&config("x", "127.0.0.1:1", vec![], None, SECRET)).unwrap();
    let ghost = kairox_cluster::proto::MemberState {
        id: "ghost".into(),
        generation: 1,
        heartbeat: u64::MAX / 2,
        role: "ingest".into(),
        rpc: "127.0.0.1:1".into(),
        ..Default::default()
    };
    peers.gossip(&a1, "kairox", vec![ghost]).await.unwrap();
    assert_eq!(n1.cluster.routing().map.nodes(), ["ghost"]);
    let batches: Vec<WriteBatch> = (0..50).map(batch).collect();
    assert_eq!(n1.cluster.route(batches.clone()).await.unwrap(), 50);
    assert_eq!(n1.store.points(), 50);
    let c = &n1.cluster.counters;
    assert_eq!(c.fallback_points.load(std::sync::atomic::Ordering::Relaxed), 50);
    assert_eq!(c.forward_errors.load(std::sync::atomic::Ordering::Relaxed), 1);
    // While the peer is backed off, points stay here without trying.
    n1.cluster.route(batches).await.unwrap();
    assert_eq!(c.forward_errors.load(std::sync::atomic::Ordering::Relaxed), 1);
    assert_eq!(n1.store.points(), 100);
}

#[tokio::test]
async fn commands_and_forgetting() {
    let (l1, a1) = listener().await;
    let (l2, a2) = listener().await;
    let n1 = start(config("n1", &a1, vec![], None, SECRET), l1, NodeRole::All).await;
    let n2 = start(config("n2", &a2, vec![a1.clone()], None, SECRET), l2, NodeRole::All).await;
    until("both see both", || n1.cluster.members().iter().filter(|m| m.alive).count() == 2).await;

    // Without a handler a node refuses; with one it runs the command.
    assert!(n1.cluster.command("n2", "role", "query").await.is_err());
    let seen = Arc::new(Mutex::new(vec![]));
    let s = seen.clone();
    n2.cluster.set_command_handler(move |kind, role| {
        s.lock().unwrap().push(format!("{kind}:{role}"));
        Ok("ok".into())
    });
    assert_eq!(n1.cluster.command("n2", "role", "query").await.unwrap(), "ok");
    assert_eq!(*seen.lock().unwrap(), ["role:query"]);

    // Forgotten everywhere: gossip from the same run does not bring it back.
    // (n2 is still running and gossiping: the case of a down server that comes back is a new run.)
    assert_eq!(n1.cluster.forget_everywhere("n2").await, 1);
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(n1.cluster.members().iter().all(|m| m.id != "n2"));
    assert_eq!(n1.cluster.routing().map.nodes(), ["n1"]);
}
