//! `GET /api/v1/cluster`: members, shard ownership and routing counters.

use crate::{Api, Ctx};
use axum::Json;
use axum::extract::State;
use kairox_cluster::membership::{HeldQuery, LocalWriter};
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

    /// A dead node's unflushed writes: already compressed there, stored as they are.
    async fn write_replayed(&self, batches: Vec<kairox_core::WriteBatch>) -> kairox_core::Result<usize> {
        let points: usize = batches.iter().map(|b| b.points.len()).sum();
        self.store.write(batches).await?;
        Ok(points)
    }

    fn held(&self, q: &HeldQuery) -> Vec<kairox_core::WriteBatch> {
        self.held_here(q)
    }
}

/// Load and buffer figures of this node.
pub fn node_stats(api: &Api) -> NodeStats {
    let backend = api.store.metrics();
    let get = |name: &str| backend.iter().find(|m| m.name == name).map(|m| m.value);
    let latest = api.stats.latest();
    let host = api.stats.host_now();
    NodeStats {
        wal_bytes: get("kairox_wal_bytes").unwrap_or(0.0) as u64,
        wal_backlog: get("kairox_wal_backlog_records").unwrap_or(0.0) as u64,
        storage_ok: get("kairox_backend_up").is_none_or(|v| v > 0.0),
        points_per_sec: latest.map_or(0.0, |s| s.ingest),
        queries_per_sec: latest.map_or(0.0, |s| s.queries),
        leader: api.cluster().is_some_and(|c| c.is_leader()),
        disk_used: host.disk_used,
        disk_total: host.disk_total,
        wal_peer: api
            .cluster()
            .filter(|c| c.config().replicate_wal && get("kairox_wal_replication_up").is_some())
            .and_then(|c| c.replication_peer()),
        wal_replication_lag: get("kairox_wal_replication_lag_records").unwrap_or(0.0) as u64,
        wal_copies_bytes: api.cluster().and_then(|c| c.replicas()).map_or(0, |r| r.bytes()),
        cpu: host.cpu,
        memory: if host.memory_total > 0 { host.memory_used as f64 * 100.0 / host.memory_total as f64 } else { 0.0 },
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
    let weak = Arc::downgrade(api);
    cluster.set_command_handler(move |kind, role| match weak.upgrade() {
        Some(a) => crate::join::run_command(&a, kind, role),
        None => Err("shutting down".into()),
    });
    let weak = Arc::downgrade(api);
    cluster.set_event_copies(move |c| {
        let events = weak.upgrade().and_then(|a| a.events.get().cloned());
        Box::pin(async move {
            match events {
                Some(e) => e.save_copy(c).await.map_err(|e| format!("KairoX Events there: {e}")),
                None => Err("KairoX Events is not set up there".into()),
            }
        })
    });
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
            clock_offset_ms: Some(0),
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

/// The storage cluster under KairoX and what to change in it.
#[derive(Debug, Serialize, ToSchema)]
pub struct StorageView {
    /// `None` on backends without a cluster of their own (memory).
    pub topology: Option<kairox_storage::StorageTopology>,
    /// Problems and suggestions, most important first.
    pub advice: Vec<Advice>,
}

#[derive(Debug, Serialize, ToSchema, PartialEq)]
pub struct Advice {
    /// `error`, `warning` or `info`.
    pub level: &'static str,
    pub text: String,
    /// What to run or change, when there is one thing.
    pub action: Option<String>,
}

/// Disk use above this share of the disk asks for room.
const DISK_HIGH: f64 = 0.80;

/// Checks of a storage layout and the KairoX nodes' disks.
pub fn advise(t: Option<&kairox_storage::StorageTopology>, disks: &[(String, u64, u64)]) -> Vec<Advice> {
    let mut out = vec![];
    let mut add = |level, text: String, action: Option<String>| out.push(Advice { level, text, action });
    for (node, used, total) in disks {
        if *total > 0 && *used as f64 / *total as f64 >= DISK_HIGH {
            let pct = *used as f64 * 100.0 / *total as f64;
            add(
                "warning",
                format!(
                    "Disk {pct:.0}% full on {node}. Add a storage node (Extend) to spread the data, or compress existing data to make room."
                ),
                Some("Data > Compression: add rules, then run \"Compress existing data\"".into()),
            );
        }
    }
    let Some(t) = t else { return out };
    let mut dcs: std::collections::BTreeMap<&str, (usize, std::collections::BTreeSet<&str>)> = Default::default();
    for n in &t.nodes {
        let e = dcs.entry(n.datacenter.as_deref().unwrap_or("?")).or_default();
        e.0 += 1;
        e.1.insert(n.rack.as_deref().unwrap_or("?"));
    }
    let down: Vec<&str> = t.nodes.iter().filter(|n| !n.connected).map(|n| n.address.as_str()).collect();
    if !down.is_empty() {
        add(
            "warning",
            format!("No connection to {}: reads and writes go to the other replicas.", down.join(", ")),
            None,
        );
    }
    if t.snitch.as_deref() == Some("SimpleSnitch") && t.nodes.len() > 1 {
        add(
            "warning",
            "Cassandra uses SimpleSnitch, which knows no datacenters or racks. Use GossipingPropertyFileSnitch so replicas are spread across racks."
                .into(),
            Some("cassandra.yaml: endpoint_snitch: GossipingPropertyFileSnitch; cassandra-rackdc.properties: dc=..., rack=...".into()),
        );
    }
    for dc in [&t.write_datacenter, &t.read_datacenter] {
        if !t.nodes.is_empty() && !dcs.contains_key(dc.as_str()) {
            add(
                "error",
                format!(
                    "Datacenter \"{dc}\" in KairoX's settings is not in the Cassandra cluster ({}).",
                    dcs.keys().copied().collect::<Vec<_>>().join(", ")
                ),
                Some("storage.cassandra.write_datacenter / read_datacenter".into()),
            );
        }
    }
    for ks in &t.keyspaces {
        if ks.strategy == "SimpleStrategy" {
            add(
                "warning",
                format!("Keyspace {} uses SimpleStrategy; LOCAL_QUORUM needs NetworkTopologyStrategy.", ks.name),
                Some(format!(
                    "ALTER KEYSPACE {} WITH replication = {{'class': 'NetworkTopologyStrategy', '{}': 3}}",
                    ks.name, t.write_datacenter
                )),
            );
            continue;
        }
        for (dc, rf) in &ks.replication {
            let (nodes, racks) = dcs.get(dc.as_str()).map(|(n, r)| (*n, r.len())).unwrap_or((0, 0));
            if t.nodes.is_empty() {
                continue;
            }
            if (*rf as usize) > nodes {
                add(
                    "error",
                    format!(
                        "Keyspace {} keeps {rf} copies in {dc}, which has {nodes} node(s): quorum writes fail.",
                        ks.name
                    ),
                    Some(format!("Add nodes to {dc}, or ALTER KEYSPACE {} ... '{dc}': {nodes}", ks.name)),
                );
            } else if *rf < 3 && nodes >= 3 {
                add(
                    "warning",
                    format!(
                        "Keyspace {} keeps {rf} cop{} in {dc} with {nodes} nodes: one node down loses {}. Use 3 copies (HA): Change under Copies of every point.",
                        ks.name,
                        if *rf == 1 { "y" } else { "ies" },
                        if *rf == 1 { "part of the data" } else { "quorum for part of the data" }
                    ),
                    None,
                );
            } else if *rf == 1 {
                add(
                    "info",
                    format!("Keyspace {} keeps one copy in {dc}: fine for a single node, no redundancy.", ks.name),
                    None,
                );
            }
            if *rf >= 3 && racks > 1 && racks < *rf as usize {
                add(
                    "warning",
                    format!(
                        "{dc} has {racks} racks for {rf} copies: racks get uneven load. Use 1 rack or at least {rf}."
                    ),
                    None,
                );
            }
        }
    }
    out
}

#[utoipa::path(get, path = "/api/v1/cluster/storage", tag = "cluster",
    responses((status = 200, description = "Storage layout (Cassandra snitch, datacenters, racks, replication) and advice", body = StorageView)))]
pub async fn storage(State(api): State<Ctx>) -> Result<Json<StorageView>, axum::response::Response> {
    let topology = api.store.topology().await.map_err(crate::storage_error)?;
    let disks: Vec<(String, u64, u64)> = match api.cluster() {
        Some(c) => {
            c.members().into_iter().filter(|m| m.alive).map(|m| (m.id, m.stats.disk_used, m.stats.disk_total)).collect()
        }
        None => {
            let h = api.stats.host_now();
            vec![("this node".into(), h.disk_used, h.disk_total)]
        }
    };
    let advice = advise(topology.as_ref(), &disks);
    Ok(Json(StorageView { topology, advice }))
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
    if let Some(r) = c.replicas() {
        let k = &r.counters;
        for (name, help, counter, v) in [
            ("kairox_wal_copies_bytes", "Bytes of other nodes' write-ahead log copies kept here", false, r.bytes()),
            (
                "kairox_wal_copies_received_bytes_total",
                "Write-ahead log bytes other nodes copied here",
                true,
                k.received_bytes.load(Relaxed),
            ),
            (
                "kairox_wal_copies_received_records_total",
                "Write-ahead log records other nodes copied here",
                true,
                k.received_records.load(Relaxed),
            ),
            (
                "kairox_wal_copies_replayed_points_total",
                "Points written into storage from the log copies of dead nodes",
                true,
                k.replayed_points.load(Relaxed),
            ),
            (
                "kairox_wal_copies_replays_total",
                "Log copies of dead nodes written into storage",
                true,
                k.replays.load(Relaxed),
            ),
            (
                "kairox_wal_copies_replay_errors_total",
                "Failed attempts to write a log copy into storage",
                true,
                k.replay_errors.load(Relaxed),
            ),
        ] {
            crate::metrics::sample(out, name, help, counter, v as f64);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kairox_storage::{KeyspaceReplication, StorageNode, StorageTopology};

    fn node(dc: &str, rack: &str) -> StorageNode {
        StorageNode {
            address: format!("{dc}-{rack}"),
            datacenter: Some(dc.into()),
            rack: Some(rack.into()),
            connected: true,
            host_id: String::new(),
        }
    }

    fn topo(nodes: Vec<StorageNode>, rf: u32) -> StorageTopology {
        StorageTopology {
            snitch: Some("GossipingPropertyFileSnitch".into()),
            write_datacenter: "dc1".into(),
            read_datacenter: "dc1".into(),
            nodes,
            keyspaces: vec![KeyspaceReplication {
                name: "kairox".into(),
                strategy: "NetworkTopologyStrategy".into(),
                replication: [("dc1".to_string(), rf)].into(),
            }],
            ..Default::default()
        }
    }

    #[test]
    fn advice() {
        let three = vec![node("dc1", "r1"), node("dc1", "r2"), node("dc1", "r3")];
        assert!(advise(Some(&topo(three.clone(), 3)), &[]).is_empty(), "a healthy HA layout needs nothing");
        let a = advise(Some(&topo(three.clone(), 1)), &[]);
        assert!(a[0].text.contains("Use 3 copies"), "{a:?}");
        let a = advise(Some(&topo(vec![node("dc1", "r1")], 3)), &[]);
        assert_eq!(a[0].level, "error", "more copies than nodes");
        let mut t = topo(three.clone(), 3);
        t.write_datacenter = "dc_write".into();
        assert!(advise(Some(&t), &[]).iter().any(|a| a.text.contains("dc_write")));
        let two_racks = vec![node("dc1", "r1"), node("dc1", "r1"), node("dc1", "r2")];
        assert!(advise(Some(&topo(two_racks, 3)), &[]).iter().any(|a| a.text.contains("racks")));
        let a = advise(None, &[("kx1".into(), 85, 100), ("kx2".into(), 10, 100)]);
        assert_eq!(a.len(), 1);
        assert!(a[0].text.contains("Add a storage node") && a[0].text.contains("kx1"));
    }
}
