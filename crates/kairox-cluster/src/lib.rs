//! Cluster membership and write routing (phase 3; ADR 0007, ADR 0016).
//!
//! One binary runs in a role ([`NodeRole`]). Nodes find each other through
//! one discovery method ([`Discovery`]), then learn about every member by
//! push-pull gossip over the node-to-node gRPC API ([`proto`]), which is
//! authenticated by a shared cluster secret and, with `[cluster.tls]`,
//! mutual TLS. Every series hashes to one of [`VIRTUAL_SHARDS`] shards,
//! spread over the live shard-owning nodes by rendezvous hashing
//! ([`shard`]); points for a shard another node owns are forwarded to it
//! ([`Cluster::route`]). When the owner cannot be reached the node keeps
//! the points itself, so a lost node never loses writes.

pub mod discovery;
pub mod membership;
pub mod replica;
pub mod rpc;
pub mod shard;

pub use async_trait::async_trait;
pub use membership::Cluster;
pub use shard::{ShardMap, shard_of};

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// The generated gRPC code (`proto/kairox/cluster/v1/cluster.proto`).
pub mod proto {
    tonic::include_proto!("kairox.cluster.v1");
}

/// Number of virtual shards series are hashed into.
pub const VIRTUAL_SHARDS: u16 = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum NodeRole {
    /// Accept REST and connector writes; own shards; keep a write-ahead log.
    Ingest,
    /// Serve queries and the UI; writes it receives go to ingest nodes.
    Query,
    /// Run cluster-wide schedules (roll-ups, scheduled jobs); one of them,
    /// the leader, at a time.
    Coordinator,
    /// Everything on one node, for small installs and development.
    #[default]
    All,
}

impl NodeRole {
    pub fn as_str(self) -> &'static str {
        match self {
            NodeRole::Ingest => "ingest",
            NodeRole::Query => "query",
            NodeRole::Coordinator => "coordinator",
            NodeRole::All => "all",
        }
    }

    pub fn parse(s: &str) -> Option<NodeRole> {
        Some(match s {
            "ingest" => NodeRole::Ingest,
            "query" => NodeRole::Query,
            "coordinator" => NodeRole::Coordinator,
            "all" => NodeRole::All,
            _ => return None,
        })
    }

    /// Owns shards: writes for its series are stored by this node.
    pub fn owns_shards(self) -> bool {
        matches!(self, NodeRole::Ingest | NodeRole::All)
    }

    /// May become the leader that runs roll-ups and scheduled jobs.
    pub fn coordinates(self) -> bool {
        matches!(self, NodeRole::Coordinator | NodeRole::All)
    }
}

/// How a node finds the cluster. Every method gives addresses of the
/// node-to-node gRPC API (`rpc_listen`, default port 8091); names are
/// resolved again every gossip round, so new pods and replaced machines are
/// found without a restart.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "method", rename_all = "lowercase")]
pub enum Discovery {
    /// Fixed list of `host:port` seeds. Seeds only need to include a few
    /// nodes; the rest is learned by gossip.
    Seeds { seeds: Vec<String> },
    /// A DNS name with A/AAAA records for the nodes, as `host:port`.
    Dns { name: String },
    /// The pods behind a headless Service: resolves
    /// `<service>.<namespace>.svc.cluster.local:<port>`.
    Kubernetes {
        service: String,
        #[serde(default = "default_namespace")]
        namespace: String,
        #[serde(default = "default_rpc_port")]
        port: u16,
    },
    /// Multicast DNS on the local network, for labs and small sites.
    Mdns,
}

fn default_namespace() -> String {
    "default".into()
}

fn default_rpc_port() -> u16 {
    8091
}

impl Default for Discovery {
    fn default() -> Self {
        Discovery::Seeds { seeds: vec![] }
    }
}

/// How discovery is written in the config file: `method` picks which of
/// the other keys are used (`[cluster.discovery]`, or inline
/// `discovery = { method = "kubernetes", service = "kairox", namespace = "plant" }`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct DiscoveryConfig {
    /// `seeds`, `dns`, `kubernetes` or `mdns`.
    pub method: String,
    /// `seeds`: `host:port` of a few nodes.
    pub seeds: Vec<String>,
    /// `dns`: a name with A/AAAA records for the nodes, as `host:port`.
    pub name: Option<String>,
    /// `kubernetes`: the headless Service in front of the nodes.
    pub service: Option<String>,
    pub namespace: String,
    pub port: u16,
}

impl Default for DiscoveryConfig {
    fn default() -> Self {
        DiscoveryConfig {
            method: "seeds".into(),
            seeds: vec![],
            name: None,
            service: None,
            namespace: default_namespace(),
            port: default_rpc_port(),
        }
    }
}

impl DiscoveryConfig {
    pub fn resolve(&self) -> Result<Discovery, String> {
        Ok(match self.method.as_str() {
            "seeds" => Discovery::Seeds { seeds: self.seeds.clone() },
            "dns" => Discovery::Dns {
                name: self
                    .name
                    .clone()
                    .filter(|n| n.contains(':'))
                    .ok_or("[cluster.discovery] method dns needs name = \"host:port\"")?,
            },
            "kubernetes" => Discovery::Kubernetes {
                service: self.service.clone().ok_or("[cluster.discovery] method kubernetes needs service")?,
                namespace: self.namespace.clone(),
                port: self.port,
            },
            "mdns" => Discovery::Mdns,
            m => return Err(format!("[cluster.discovery] unknown method '{m}': use seeds, dns, kubernetes or mdns")),
        })
    }
}

/// PEM files for mutual TLS between nodes: this node's certificate and key,
/// and the CA every node's certificate must be signed by.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct ClusterTls {
    pub ca_file: PathBuf,
    pub cert_file: PathBuf,
    pub key_file: PathBuf,
    /// Name node certificates are checked against. Default `kairox-node`:
    /// one certificate with that DNS name can serve every node.
    #[serde(default = "default_server_name")]
    pub server_name: String,
}

fn default_server_name() -> String {
    "kairox-node".into()
}

/// `[cluster]` in the config file.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ClusterConfig {
    /// Off: a single node that stores everything it receives.
    pub enabled: bool,
    /// Unique, stable name of this node. Default: the host name.
    pub node_id: Option<String>,
    /// Nodes only talk to nodes with the same cluster id.
    pub cluster_id: String,
    /// Shared by every node; required when the cluster is on.
    pub secret: Option<String>,
    /// Node-to-node gRPC (gossip and forwarding).
    pub rpc_listen: String,
    /// Address other nodes use to reach `rpc_listen`. Default: this host's
    /// address on the network that reaches the first seed, and the port.
    pub rpc_advertise: Option<String>,
    /// Address of this node's HTTP API, shown on the Cluster page.
    pub http_advertise: Option<String>,
    pub discovery: DiscoveryConfig,
    pub tls: Option<ClusterTls>,
    /// Send writes for series another node owns to that node. Off: every
    /// node stores what it receives (membership and the Cluster page still work).
    pub forward_writes: bool,
    /// Milliseconds between gossip rounds. Default 1,000.
    pub gossip_interval_ms: u64,
    /// A member whose heartbeat has not risen for this long is dead and its
    /// shards move. Default 10,000.
    pub dead_after_ms: u64,
    /// Copy this node's write-ahead log to one other node, which writes the
    /// copy into storage if this node dies first (ADR 0018). Default true.
    pub replicate_wal: bool,
    /// When a write is confirmed with replication on: `peer` (default),
    /// once the copy is on the other node too; `local`, once it is on this
    /// node's disk (the copy follows a moment later).
    pub replication_ack: kairox_storage::buffered::ReplicationAck,
}

impl Default for ClusterConfig {
    fn default() -> Self {
        ClusterConfig {
            enabled: false,
            node_id: None,
            cluster_id: "kairox".into(),
            secret: None,
            rpc_listen: "0.0.0.0:8091".into(),
            rpc_advertise: None,
            http_advertise: None,
            discovery: DiscoveryConfig::default(),
            tls: None,
            forward_writes: true,
            gossip_interval_ms: 1_000,
            dead_after_ms: 10_000,
            replicate_wal: true,
            replication_ack: kairox_storage::buffered::ReplicationAck::Peer,
        }
    }
}

impl ClusterConfig {
    /// Problems that stop the node from joining, in plain words.
    pub fn check(&self) -> Result<(), String> {
        if !self.enabled {
            return Ok(());
        }
        match self.secret.as_deref() {
            None | Some("") => return Err("[cluster] secret is required when the cluster is enabled".into()),
            Some(s) if s.len() < 16 => return Err("[cluster] secret must be at least 16 characters".into()),
            _ => {}
        }
        if self.cluster_id.is_empty() {
            return Err("[cluster] cluster_id must not be empty".into());
        }
        if let Some(id) = &self.node_id
            && (id.is_empty() || id.len() > 128)
        {
            return Err("[cluster] node_id must be 1 to 128 characters".into());
        }
        self.discovery.resolve()?;
        if self.gossip_interval_ms < 50 || self.dead_after_ms < 3 * self.gossip_interval_ms {
            return Err(
                "[cluster] dead_after_ms must be at least 3 gossip intervals (and the interval 50 ms or more)".into()
            );
        }
        Ok(())
    }
}

/// Load and buffer figures a node gossips about itself.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct NodeStats {
    /// Bytes in the write-ahead log not yet in storage.
    pub wal_bytes: u64,
    /// Log records not yet written to storage.
    pub wal_backlog: u64,
    /// Storage reachable from this node.
    pub storage_ok: bool,
    /// Points received per second (last minute).
    pub points_per_sec: f64,
    /// Queries per second (last minute).
    pub queries_per_sec: f64,
    /// Points sent to their owners / kept because the owner was unreachable.
    pub forwarded_points: u64,
    pub fallback_points: u64,
    /// Holds the coordinator lease (runs roll-ups and scheduled jobs).
    pub leader: bool,
    /// The disk that holds this node's data directory, in bytes.
    #[serde(default)]
    pub disk_used: u64,
    #[serde(default)]
    pub disk_total: u64,
    /// The node holding the copy of this node's write-ahead log (ADR 0018).
    #[serde(default)]
    pub wal_peer: Option<String>,
    /// Log records not yet copied to `wal_peer`.
    #[serde(default)]
    pub wal_replication_lag: u64,
    /// Bytes of other nodes' log copies kept on this node.
    #[serde(default)]
    pub wal_copies_bytes: u64,
    /// Host CPU use, percent (for alerts).
    #[serde(default)]
    pub cpu: f64,
    /// Host memory use, percent (for alerts).
    #[serde(default)]
    pub memory: f64,
}

/// One node as this node sees it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct Member {
    pub id: String,
    pub role: NodeRole,
    /// Start time, ms since the epoch.
    pub generation: i64,
    pub http: String,
    pub rpc: String,
    pub version: String,
    /// Heard from within `dead_after_ms`.
    pub alive: bool,
    /// Shutting down; gets no new shards.
    pub leaving: bool,
    /// Milliseconds since its heartbeat last rose (0 for this node).
    pub last_seen_ms: u64,
    /// Shards it owns now.
    pub shards: usize,
    pub stats: NodeStats,
    /// Its clock minus this node's clock, in ms, measured on direct gossip
    /// exchanges (0 for this node; none until measured).
    #[serde(default)]
    pub clock_offset_ms: Option<i64>,
}
