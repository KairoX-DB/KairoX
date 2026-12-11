//! `GET /api/v1/cluster`: members, shard ownership and routing counters.

use crate::{Api, Ctx};
use axum::Json;
use axum::extract::State;
use kairox_cluster::membership::LocalWriter;
use kairox_cluster::{Member, NodeRole, NodeStats, VIRTUAL_SHARDS};
use serde::Serialize;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use utoipa::ToSchema;

/// The cluster as this node sees it.
#[derive(Debug, Serialize, ToSchema)]
pub struct ClusterView {
    /// False on a single node (no `[cluster]`): `members` is just this node.
    pub enabled: bool,
    pub cluster_id: String,
    /// The node that answered.
    pub node_id: String,
    pub role: NodeRole,
    /// Writes for series another node owns are sent to that node.
    pub forward_writes: bool,
    /// The node that holds the coordinator lease, when this node knows one.
    pub leader: Option<String>,
    pub virtual_shards: u16,
    /// This node first, then live members, then dead ones.
    pub members: Vec<Member>,
    /// Shard owners in id order; `shards[i]` indexes this list.
    pub owners: Vec<String>,
    /// Owner of each of the `virtual_shards` shards (empty when no node owns shards).
    pub shards: Vec<u16>,
    pub counters: ClusterCounters,
}

/// Routing and gossip counters of the answering node.
#[derive(Debug, Default, Serialize, ToSchema)]
pub struct ClusterCounters {
    pub forwarded_points: u64,
    pub fallback_points: u64,
    pub forward_errors: u64,
    pub received_points: u64,
    pub gossip_rounds: u64,
    pub gossip_errors: u64,
    pub rejected_calls: u64,
}

#[kairox_cluster::async_trait]
impl LocalWriter for Api {
    async fn write_local(&self, batches: Vec<kairox_core::WriteBatch>) -> kairox_core::Result<usize> {
        self.ingest_local(batches).await
    }
}

/// Load and buffer figures of this node.
pub fn node_stats(api: &Api) -> NodeStats {
    let backend = api.store.metrics();
    let get = |name: &str| backend.iter().find(|m| m.name == name).map(|m| m.value);
    let latest = api.stats.latest();
    NodeStats {
        wal_bytes: get("kairox_wal_bytes").unwrap_or(0.0) as u64,
        wal_backlog: get("kairox_wal_backlog_records").unwrap_or(0.0) as u64,
        storage_ok: get("kairox_backend_up").is_none_or(|v| v > 0.0),
        points_per_sec: latest.map_or(0.0, |s| s.ingest),
        queries_per_sec: latest.map_or(0.0, |s| s.queries),
        leader: api.cluster().is_some_and(|c| c.is_leader()),
        ..NodeStats::default()
    }
}

/// Join the cluster: points this node keeps go to its own store, and the
/// node gossips its load figures.
pub fn attach(api: &Arc<Api>, cluster: Arc<kairox_cluster::Cluster>) {
    let w: Arc<dyn LocalWriter> = api.clone();
    cluster.set_writer(Arc::downgrade(&w));
    let weak = Arc::downgrade(api);
    cluster.set_stats_source(move || weak.upgrade().map(|a| node_stats(&a)).unwrap_or_default());
    let _ = api.cluster.set(cluster);
}

#[utoipa::path(get, path = "/api/v1/cluster", tag = "cluster",
    responses((status = 200, description = "Members, shard owners and routing counters", body = ClusterView)))]
pub async fn get(State(api): State<Ctx>) -> Json<ClusterView> {
    let Some(c) = api.cluster() else {
        let stats = node_stats(&api);
        let me = Member {
            id: "local".into(),
            role: NodeRole::All,
            generation: 0,
            http: String::new(),
            rpc: String::new(),
            version: env!("CARGO_PKG_VERSION").into(),
            alive: true,
            leaving: false,
            last_seen_ms: 0,
            shards: VIRTUAL_SHARDS as usize,
            stats,
        };
        return Json(ClusterView {
            enabled: false,
            cluster_id: String::new(),
            node_id: "local".into(),
            role: NodeRole::All,
            forward_writes: false,
            leader: Some("local".into()),
            virtual_shards: VIRTUAL_SHARDS,
            members: vec![me],
            owners: vec!["local".into()],
            shards: vec![0; VIRTUAL_SHARDS as usize],
            counters: ClusterCounters::default(),
        });
    };
    let members = c.members();
    let leader = members.iter().find(|m| m.alive && m.stats.leader).map(|m| m.id.clone());
    let routing = c.routing();
    let k = &c.counters;
    Json(ClusterView {
        enabled: true,
        cluster_id: c.config().cluster_id.clone(),
        node_id: c.id().to_string(),
        role: c.role(),
        forward_writes: c.config().forward_writes,
        leader,
        virtual_shards: VIRTUAL_SHARDS,
        members,
        owners: routing.map.nodes().to_vec(),
        shards: routing.map.owners().to_vec(),
        counters: ClusterCounters {
            forwarded_points: k.forwarded_points.load(Relaxed),
            fallback_points: k.fallback_points.load(Relaxed),
            forward_errors: k.forward_errors.load(Relaxed),
            received_points: k.received_points.load(Relaxed),
            gossip_rounds: k.gossip_rounds.load(Relaxed),
            gossip_errors: k.gossip_errors.load(Relaxed),
            rejected_calls: k.rejected_calls.load(Relaxed),
        },
    })
}

/// `kairox_cluster_*` samples for `/metrics`.
pub fn render(api: &Api, out: &mut String) {
    let Some(c) = api.cluster() else { return };
    let k = &c.counters;
    let routing = c.routing();
    let alive = c.members().iter().filter(|m| m.alive).count();
    for (name, help, counter, v) in [
        ("kairox_cluster_members_alive", "Live cluster members, this node included", false, alive as f64),
        ("kairox_cluster_shard_owners", "Nodes owning shards", false, routing.map.nodes().len() as f64),
        (
            "kairox_cluster_leader",
            "1 on the node holding the coordinator lease",
            false,
            f64::from(u8::from(c.is_leader())),
        ),
        (
            "kairox_cluster_forwarded_points_total",
            "Points sent to the node owning their series",
            true,
            k.forwarded_points.load(Relaxed) as f64,
        ),
        (
            "kairox_cluster_fallback_points_total",
            "Points kept here because their owner was unreachable",
            true,
            k.fallback_points.load(Relaxed) as f64,
        ),
        (
            "kairox_cluster_forward_errors_total",
            "Forwarding calls that failed",
            true,
            k.forward_errors.load(Relaxed) as f64,
        ),
        (
            "kairox_cluster_received_points_total",
            "Points other nodes forwarded here",
            true,
            k.received_points.load(Relaxed) as f64,
        ),
        ("kairox_cluster_gossip_errors_total", "Gossip calls that failed", true, k.gossip_errors.load(Relaxed) as f64),
        (
            "kairox_cluster_rejected_calls_total",
            "Node-to-node calls refused (wrong secret or cluster id)",
            true,
            k.rejected_calls.load(Relaxed) as f64,
        ),
    ] {
        crate::metrics::sample(out, name, help, counter, v);
    }
}
