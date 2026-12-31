//! The member table, gossip rounds, write routing and leadership.

use crate::proto::MemberState;
use crate::rpc::Peers;
use crate::{ClusterConfig, Discovery, Member, NodeRole, NodeStats, ShardMap, discovery, shard_of};
use async_trait::async_trait;
use kairox_core::{Error, Result, Timestamp, WriteBatch};
use kairox_storage::TagFilter;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::watch;

/// Members not heard from for this long are forgotten.
const FORGET_AFTER: Duration = Duration::from_secs(3600);
/// Peers each gossip round talks to.
const FANOUT: usize = 3;
/// Longest wait for a forwarded batch. A lost server shows up as a stall
/// of at most this long; then its points are kept here (multi-server test
/// F1: 10 s stalls at p99 with the old 10 s limit).
const FORWARD_TIMEOUT: Duration = Duration::from_secs(2);

/// Wall-clock time, ms since the epoch.
pub(crate) fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// Writes points to this node's own store (its write-ahead log), without
/// routing. Implemented by the API layer.
#[async_trait]
pub trait LocalWriter: Send + Sync {
    async fn write_local(&self, batches: Vec<WriteBatch>) -> Result<usize>;

    /// Points from the copy of a dead node's write-ahead log (ADR 0018).
    /// They were already processed (compressed) on that node, so they are
    /// stored as they are.
    async fn write_replayed(&self, batches: Vec<WriteBatch>) -> Result<usize> {
        self.write_local(batches).await
    }

    /// Values compression keeps in this node's memory, or with
    /// `discard`, drop them (nothing is returned).
    fn held(&self, _q: &HeldQuery) -> Vec<WriteBatch> {
        Vec::new()
    }
}

/// Which held values: a metric, a time range (both ends included) and tags.
#[derive(Debug, Clone)]
pub struct HeldQuery {
    pub metric: String,
    pub start: Timestamp,
    pub end: Timestamp,
    pub filter: TagFilter,
    /// The points are being deleted: drop the held values.
    pub discard: bool,
}

/// Longest wait for other nodes' held values: a query goes on without them.
const HELD_TIMEOUT: Duration = Duration::from_millis(500);
/// The same for a delete, which should reach every node.
const DISCARD_TIMEOUT: Duration = Duration::from_secs(5);
/// Queries do not ask a node again for this long after it failed to answer.
const HELD_RETRY: Duration = Duration::from_secs(5);

type StatsSource = Box<dyn Fn() -> NodeStats + Send + Sync>;
/// Finds a finished job's file on this node's disk: job id and file name.
type JobFiles = Box<dyn Fn(&str, &str) -> Option<std::path::PathBuf> + Send + Sync>;
/// Runs an administrator's command on this node: kind (`leave`, `role`) and role.
type CommandHandler = Box<dyn Fn(&str, &str) -> std::result::Result<String, String> + Send + Sync>;

/// Events another node received and can't get into storage yet.
#[derive(Debug, Clone)]
pub struct EventsCopy {
    /// `events` or `alarms`.
    pub list: String,
    /// When that node received them, as its add-on says.
    pub received: String,
    /// The JSON request.
    pub body: Vec<u8>,
}

/// Saves such events with this node's own add-on.
type EventCopies =
    Box<dyn Fn(EventsCopy) -> futures::future::BoxFuture<'static, std::result::Result<(), String>> + Send + Sync>;
/// Longest wait for one node to take a copy of waiting events, and for all.
const COPY_TIMEOUT: Duration = Duration::from_secs(2);
const COPY_TIMEOUT_ALL: Duration = Duration::from_secs(4);
/// A node that did not take a copy is asked last for this long.
const COPY_RETRY: Duration = Duration::from_secs(30);

struct Entry {
    state: MemberState,
    /// When its heartbeat last rose here.
    changed: Instant,
}

/// The shard map and where to reach each owner.
pub struct Routing {
    pub map: ShardMap,
    /// Node id to its gRPC address.
    pub rpc: HashMap<String, String>,
}

/// Counters for `/metrics` and the Cluster page.
#[derive(Debug, Default)]
pub struct ClusterCounters {
    pub forwarded_points: AtomicU64,
    pub forwarded_batches: AtomicU64,
    /// Points kept on this node because their owner could not be reached.
    pub fallback_points: AtomicU64,
    pub forward_errors: AtomicU64,
    /// Points received from other nodes.
    pub received_points: AtomicU64,
    pub gossip_rounds: AtomicU64,
    pub gossip_errors: AtomicU64,
    /// Calls refused: wrong secret or cluster id.
    pub rejected_calls: AtomicU64,
}

/// This node's view of the cluster.
pub struct Cluster {
    pub(crate) cfg: ClusterConfig,
    discovery: Discovery,
    pub(crate) id: String,
    role: NodeRole,
    generation: i64,
    http: String,
    rpc: String,
    version: String,
    heartbeat: AtomicU64,
    leaving: AtomicBool,
    /// Leadership holds until this time (ms since the epoch).
    leader_until: AtomicI64,
    table: Mutex<HashMap<String, Entry>>,
    routing: RwLock<Arc<Routing>>,
    down_until: Mutex<HashMap<String, Instant>>,
    /// Nodes that did not answer for held values, and until when not to ask.
    held_skip: Mutex<HashMap<String, Instant>>,
    pub(crate) peers: Peers,
    writer: OnceLock<Weak<dyn LocalWriter>>,
    stats_source: OnceLock<StatsSource>,
    commands: OnceLock<CommandHandler>,
    pub(crate) event_copies: OnceLock<EventCopies>,
    /// Nodes that did not take a copy of events, and until when to ask others first.
    copy_skip: Mutex<HashMap<String, Instant>>,
    job_files: OnceLock<JobFiles>,
    /// Members removed by an administrator, with the generation removed:
    /// gossip about that generation is ignored; a restart (newer generation) brings it back.
    forgotten: Mutex<HashMap<String, (i64, Instant)>>,
    /// Addresses found by mDNS, used as extra seeds.
    pub(crate) found: Mutex<HashSet<String>>,
    /// Clock offset of peers, measured on each direct gossip exchange.
    clocks: Mutex<HashMap<String, Clock>>,
    pub counters: ClusterCounters,
    stop: watch::Sender<bool>,
    /// Copies of other nodes' write-ahead logs, when this node keeps them.
    replicas: OnceLock<Arc<crate::replica::ReplicaStore>>,
}

impl Cluster {
    /// A node of the cluster described by `cfg` (already checked with
    /// [`ClusterConfig::check`]). `http` is this node's HTTP listen address,
    /// used when `http_advertise` is not set. Nothing runs until [`Cluster::start`].
    pub fn new(
        cfg: ClusterConfig,
        role: NodeRole,
        http: &str,
        version: &str,
    ) -> std::result::Result<Arc<Cluster>, String> {
        cfg.check()?;
        let disc = cfg.discovery.resolve()?;
        let id = match &cfg.node_id {
            Some(id) => id.clone(),
            None => hostname().ok_or("[cluster] node_id is not set and the host name is unknown")?,
        };
        let rpc = match &cfg.rpc_advertise {
            Some(a) => a.clone(),
            None => discovery::advertise_addr(&cfg.rpc_listen, &disc)?,
        };
        let http = match &cfg.http_advertise {
            Some(a) => a.clone(),
            None => discovery::advertise_addr(http, &disc).unwrap_or_else(|_| http.to_string()),
        };
        let peers = Peers::new(&cfg)?;
        let (stop, _) = watch::channel(false);
        let c = Arc::new(Cluster {
            discovery: disc,
            id,
            role,
            generation: now_ms(),
            http,
            rpc,
            version: version.to_string(),
            heartbeat: AtomicU64::new(1),
            leaving: AtomicBool::new(false),
            leader_until: AtomicI64::new(0),
            table: Mutex::new(HashMap::new()),
            routing: RwLock::new(Arc::new(Routing { map: ShardMap::new(Vec::<String>::new()), rpc: HashMap::new() })),
            down_until: Mutex::new(HashMap::new()),
            held_skip: Mutex::new(HashMap::new()),
            peers,
            writer: OnceLock::new(),
            stats_source: OnceLock::new(),
            commands: OnceLock::new(),
            event_copies: OnceLock::new(),
            copy_skip: Default::default(),
            job_files: OnceLock::new(),
            forgotten: Mutex::new(HashMap::new()),
            found: Mutex::new(HashSet::new()),
            clocks: Mutex::new(HashMap::new()),
            counters: ClusterCounters::default(),
            stop,
            replicas: OnceLock::new(),
            cfg,
        });
        c.recompute();
        Ok(c)
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn role(&self) -> NodeRole {
        self.role
    }

    pub fn config(&self) -> &ClusterConfig {
        &self.cfg
    }

    pub fn rpc_addr(&self) -> &str {
        &self.rpc
    }

    /// Where points this node keeps go (the API's own store).
    pub fn set_writer(&self, w: Weak<dyn LocalWriter>) {
        let _ = self.writer.set(w);
    }

    /// Figures gossiped about this node, read every round.
    pub fn set_stats_source(&self, f: impl Fn() -> NodeStats + Send + Sync + 'static) {
        let _ = self.stats_source.set(Box::new(f));
    }

    /// Keep copies of other nodes' write-ahead logs in `dir` (ADR 0018).
    /// Call before [`Cluster::start`].
    pub fn enable_replicas(&self, dir: &std::path::Path) -> std::result::Result<(), String> {
        let r = crate::replica::ReplicaStore::open(dir)
            .map_err(|e| format!("wal replicas folder {}: {e}", dir.display()))?;
        let _ = self.replicas.set(Arc::new(r));
        Ok(())
    }

    /// The copies of other nodes' logs this node keeps.
    pub fn replicas(&self) -> Option<&Arc<crate::replica::ReplicaStore>> {
        self.replicas.get()
    }

    /// What runs an administrator's `leave` or `role` command on this node.
    pub fn set_command_handler(
        &self,
        f: impl Fn(&str, &str) -> std::result::Result<String, String> + Send + Sync + 'static,
    ) {
        let _ = self.commands.set(Box::new(f));
    }

    /// What saves events other nodes give this one ([`Cluster::copy_events`]).
    pub fn set_event_copies(
        &self,
        f: impl Fn(EventsCopy) -> futures::future::BoxFuture<'static, std::result::Result<(), String>>
        + Send
        + Sync
        + 'static,
    ) {
        let _ = self.event_copies.set(Box::new(f));
    }

    /// Give waiting events to the add-on of another live node, so that they
    /// outlive this server. Returns the node that has them now, or why none
    /// took them.
    pub async fn copy_events(&self, c: EventsCopy) -> std::result::Result<String, String> {
        let mut nodes: Vec<(String, String)> = {
            let t = self.table.lock().unwrap_or_else(|e| e.into_inner());
            let live = t.values().filter(|e| e.state.id != self.id && self.is_alive(e) && !e.state.leaving);
            live.map(|e| (e.state.id.clone(), e.state.rpc.clone())).collect()
        };
        {
            let skip = self.copy_skip.lock().unwrap_or_else(|e| e.into_inner());
            let failed = |n: &str| skip.get(n).is_some_and(|t| *t > Instant::now());
            // Each node has its own favourite, so the copies spread.
            nodes.sort_by_key(|(n, _)| (failed(n), std::cmp::Reverse(crate::shard::pair_score(&self.id, n))));
        }
        let mut why = "there is no other server in the cluster right now".to_string();
        let until = Instant::now() + COPY_TIMEOUT_ALL;
        for (node, rpc) in nodes {
            let left = until.saturating_duration_since(Instant::now()).min(COPY_TIMEOUT);
            if left.is_zero() {
                break;
            }
            let req = crate::proto::CopyEventsRequest {
                from: self.id.clone(),
                list: c.list.clone(),
                received: c.received.clone(),
                body: c.body.clone(),
            };
            let r = tokio::time::timeout(left, self.peers.copy_events(&rpc, req)).await;
            let mut skip = self.copy_skip.lock().unwrap_or_else(|e| e.into_inner());
            match r {
                Ok(Ok(())) => {
                    skip.remove(&node);
                    return Ok(node);
                }
                Ok(Err(e)) => why = format!("server {node}: {e}"),
                Err(_) => why = format!("server {node} did not answer in time"),
            }
            skip.insert(node, Instant::now() + COPY_RETRY);
        }
        Err(why)
    }

    /// What finds a finished job's file on this node's disk, for other
    /// nodes that serve its download or restore (`ReadJobFile`).
    pub fn set_job_files(&self, f: impl Fn(&str, &str) -> Option<std::path::PathBuf> + Send + Sync + 'static) {
        let _ = self.job_files.set(Box::new(f));
    }

    pub(crate) fn job_file(&self, id: &str, name: &str) -> Option<std::path::PathBuf> {
        self.job_files.get().and_then(|f| f(id, name))
    }

    /// Stream file `name` of job `id` from member `node`, whose local job
    /// storage holds it: its size and the bytes. The stream fails if the
    /// transfer is cut off or the size or SHA-256 checksum does not match.
    pub async fn read_job_file(
        &self,
        node: &str,
        id: &str,
        name: &str,
    ) -> std::result::Result<(u64, crate::rpc::FileStream), String> {
        let rpc = {
            let t = self.table.lock().unwrap_or_else(|e| e.into_inner());
            match t.get(node) {
                None => return Err(format!("server {node}, which holds the file, is not in this cluster any more")),
                Some(e) if !self.is_alive(e) => {
                    return Err(format!(
                        "server {node}, which holds the file, is down: start it again and retry, or keep job files in shared storage (Settings > Background jobs > Storage location)"
                    ));
                }
                Some(e) => e.state.rpc.clone(),
            }
        };
        let req = crate::proto::ReadJobFileRequest { job_id: id.into(), name: name.into(), from: self.id.clone() };
        self.peers.read_job_file(&rpc, req).await.map_err(|e| format!("server {node}, which holds the file: {e}"))
    }

    pub(crate) fn run_command(&self, kind: &str, role: &str) -> std::result::Result<String, String> {
        match self.commands.get() {
            Some(f) => f(kind, role),
            None => Err("this node cannot change its settings remotely".into()),
        }
    }

    /// Drop a member from the list (an administrator removed it). Gossip
    /// about the same run of that node is ignored from now on.
    pub fn forget(&self, id: &str) {
        if id == self.id {
            return;
        }
        let generation = {
            let mut t = self.table.lock().unwrap_or_else(|e| e.into_inner());
            t.remove(id).map_or(i64::MAX, |e| e.state.generation)
        };
        let mut f = self.forgotten.lock().unwrap_or_else(|e| e.into_inner());
        f.retain(|_, (_, at)| at.elapsed() < FORGET_AFTER);
        f.insert(id.to_string(), (generation, Instant::now()));
        drop(f);
        self.clocks.lock().unwrap_or_else(|e| e.into_inner()).remove(id);
        self.recompute();
    }

    /// Send an administrator's command to member `id`.
    pub async fn command(&self, id: &str, kind: &str, role: &str) -> std::result::Result<String, String> {
        let rpc = {
            let t = self.table.lock().unwrap_or_else(|e| e.into_inner());
            t.get(id).map(|e| e.state.rpc.clone()).ok_or_else(|| format!("no member {id}"))?
        };
        let req = crate::proto::CommandRequest {
            kind: kind.into(),
            role: role.into(),
            target: id.into(),
            from: self.id.clone(),
        };
        tokio::time::timeout(Duration::from_secs(10), self.peers.command(&rpc, req))
            .await
            .map_err(|_| format!("{id} did not answer within 10 seconds"))?
    }

    /// Ask every live member (and this node) to forget member `id`.
    pub async fn forget_everywhere(&self, id: &str) -> usize {
        self.forget(id);
        let req = crate::proto::CommandRequest {
            kind: "forget".into(),
            role: String::new(),
            target: id.into(),
            from: self.id.clone(),
        };
        let peers: Vec<(String, String)> = self.alive_peers().into_iter().filter(|(p, _)| p != id).collect();
        let calls = peers.iter().map(|(_, rpc)| self.peers.command(rpc, req.clone()));
        let done = tokio::time::timeout(Duration::from_secs(5), futures::future::join_all(calls)).await;
        1 + done.map_or(0, |r| r.iter().filter(|r| r.is_ok()).count())
    }

    /// Start gossiping (and mDNS, when that is the discovery method).
    pub fn start(self: &Arc<Self>) {
        if matches!(self.discovery, Discovery::Mdns) {
            discovery::spawn_mdns(self);
        }
        let c = self.clone();
        tokio::spawn(async move { c.gossip_loop().await });
        if self.replicas.get().is_some() {
            let c = self.clone();
            tokio::spawn(async move { c.replica_loop().await });
        }
    }

    /// Replay the copies of dead nodes' logs, drop stale ones.
    async fn replica_loop(self: Arc<Self>) {
        let Some(store) = self.replicas.get().cloned() else { return };
        let mut stop = self.stop.subscribe();
        let every = Duration::from_millis(self.cfg.gossip_interval_ms.clamp(50, 1_000));
        loop {
            tokio::select! {
                _ = tokio::time::sleep(every) => {}
                _ = stop.wait_for(|s| *s) => return,
            }
            let Ok(writer) = self.writer() else { continue };
            store
                .check(
                    &self.id,
                    Duration::from_millis(self.cfg.dead_after_ms),
                    |id| self.member_alive(id),
                    |id| self.peer_of(id),
                    writer.as_ref(),
                )
                .await;
        }
    }

    /// `Some(true)` if `id` is a live member, `Some(false)` if it is known
    /// and declared dead, `None` if this node has not heard of it.
    pub fn member_alive(&self, id: &str) -> Option<bool> {
        if id == self.id {
            return Some(true);
        }
        let t = self.table.lock().unwrap_or_else(|e| e.into_inner());
        t.get(id).map(|e| self.is_alive(e))
    }

    /// The node that keeps the copy of `origin`'s write-ahead log: the live
    /// shard owner other than `origin` with the highest rendezvous score,
    /// so every node agrees and a lost peer moves only its own origins.
    pub fn peer_of(&self, origin: &str) -> Option<String> {
        let routing = self.routing();
        routing
            .map
            .nodes()
            .iter()
            .filter(|n| n.as_str() != origin && (n.as_str() == self.id || routing.rpc.contains_key(n.as_str())))
            .max_by_key(|n| crate::shard::pair_score(origin, n))
            .cloned()
    }

    /// This node's replication peer.
    pub fn replication_peer(&self) -> Option<String> {
        self.peer_of(&self.id)
    }

    /// Tell the others this node is going, so its shards move now rather
    /// than after `dead_after_ms`, and stop gossiping.
    pub async fn leave(&self) {
        self.leaving.store(true, Relaxed);
        self.heartbeat.fetch_add(1, Relaxed);
        self.recompute();
        let targets: Vec<String> = self.alive_peers().into_iter().map(|(_, rpc)| rpc).collect();
        let me = self.snapshot();
        let calls = targets.iter().map(|t| self.peers.gossip(t, &self.cfg.cluster_id, me.clone()));
        let _ = tokio::time::timeout(Duration::from_secs(2), futures::future::join_all(calls)).await;
        self.stop();
    }

    /// Stop gossiping and campaigning without telling anyone (the others
    /// notice after `dead_after_ms`); for shutdown after [`Cluster::leave`].
    pub fn stop(&self) {
        let _ = self.stop.send(true);
        self.leader_until.store(0, Relaxed);
    }

    fn self_state(&self) -> MemberState {
        let stats = self.stats_source.get().map(|f| f()).unwrap_or_default();
        let mut s = stats;
        s.forwarded_points = self.counters.forwarded_points.load(Relaxed);
        s.fallback_points = self.counters.fallback_points.load(Relaxed);
        MemberState {
            id: self.id.clone(),
            generation: self.generation,
            heartbeat: self.heartbeat.load(Relaxed),
            role: self.role.as_str().into(),
            http: self.http.clone(),
            rpc: self.rpc.clone(),
            version: self.version.clone(),
            stats: serde_json::to_string(&s).unwrap_or_default(),
            leaving: self.leaving.load(Relaxed),
        }
    }

    /// Everything this node knows, for a gossip exchange.
    pub(crate) fn snapshot(&self) -> Vec<MemberState> {
        let mut out = vec![self.self_state()];
        let t = self.table.lock().unwrap_or_else(|e| e.into_inner());
        out.extend(t.values().map(|e| e.state.clone()));
        out
    }

    /// Take the newer entry for every node; true when something changed.
    pub(crate) fn merge(&self, states: Vec<MemberState>) -> bool {
        let mut changed = false;
        {
            let mut t = self.table.lock().unwrap_or_else(|e| e.into_inner());
            for s in states {
                if s.id.is_empty() || s.id.len() > 128 {
                    continue;
                }
                if self
                    .forgotten
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&s.id)
                    .is_some_and(|(g, at)| s.generation <= *g && at.elapsed() < FORGET_AFTER)
                {
                    continue;
                }
                if s.id == self.id {
                    if s.generation > self.generation {
                        tracing::error!(node_id = %s.id, other = %s.rpc, "another node uses this node's id; give every node its own node_id");
                    }
                    continue;
                }
                let newer = match t.get(&s.id) {
                    Some(e) => (s.generation, s.heartbeat) > (e.state.generation, e.state.heartbeat),
                    None => true,
                };
                if newer {
                    t.insert(s.id.clone(), Entry { state: s, changed: Instant::now() });
                    changed = true;
                }
            }
            t.retain(|_, e| e.changed.elapsed() < FORGET_AFTER);
        }
        if changed {
            self.recompute();
        }
        changed
    }

    fn is_alive(&self, e: &Entry) -> bool {
        e.changed.elapsed() < Duration::from_millis(self.cfg.dead_after_ms)
    }

    /// Live peers (not this node, not leaving): id and gRPC address.
    fn alive_peers(&self) -> Vec<(String, String)> {
        let t = self.table.lock().unwrap_or_else(|e| e.into_inner());
        t.values()
            .filter(|e| self.is_alive(e) && !e.state.leaving)
            .map(|e| (e.state.id.clone(), e.state.rpc.clone()))
            .collect()
    }

    /// Rebuild the shard map from live shard owners. Called when the table
    /// changes and every gossip round (members die by the clock).
    fn recompute(&self) {
        let mut owners = vec![];
        let mut rpc = HashMap::new();
        if self.role.owns_shards() && !self.leaving.load(Relaxed) {
            owners.push(self.id.clone());
        }
        {
            let t = self.table.lock().unwrap_or_else(|e| e.into_inner());
            for e in t.values() {
                let owns = NodeRole::parse(&e.state.role).is_some_and(NodeRole::owns_shards);
                if owns && !e.state.leaving && self.is_alive(e) {
                    owners.push(e.state.id.clone());
                    rpc.insert(e.state.id.clone(), e.state.rpc.clone());
                }
            }
        }
        owners.sort();
        let current = self.routing.read().unwrap_or_else(|e| e.into_inner()).clone();
        if current.map.nodes() == owners.as_slice() && current.rpc == rpc {
            return;
        }
        tracing::info!(owners = ?owners, "cluster: shard owners changed");
        let map = ShardMap::new(owners);
        *self.routing.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(Routing { map, rpc });
    }

    pub fn routing(&self) -> Arc<Routing> {
        self.routing.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Remember a peer's clock: its time, against the middle of the round
    /// trip on this node's clock (the NTP estimate). A slow round trip
    /// makes a poor estimate, so it replaces a good one only when that is old.
    fn note_clock(&self, id: &str, sent: i64, back: i64, remote: i64) {
        let rtt = (back - sent).max(0);
        let offset = remote - (sent + back) / 2;
        let mut c = self.clocks.lock().unwrap_or_else(|e| e.into_inner());
        let keep = c.get(id).is_some_and(|o| o.rtt_ms < rtt && o.at.elapsed() < Duration::from_secs(60));
        if !keep {
            c.insert(id.to_string(), Clock { offset_ms: offset, rtt_ms: rtt, at: Instant::now() });
        }
    }

    /// Measured clock offset of a peer (its clock minus this node's), when
    /// measured in the last 5 minutes.
    pub fn clock_offset(&self, id: &str) -> Option<i64> {
        let c = self.clocks.lock().unwrap_or_else(|e| e.into_inner());
        c.get(id).filter(|o| o.at.elapsed() < Duration::from_secs(300)).map(|o| o.offset_ms)
    }

    /// Every member this node knows, this node first.
    pub fn members(&self) -> Vec<Member> {
        let routing = self.routing();
        let counts: HashMap<&str, usize> =
            routing.map.nodes().iter().map(String::as_str).zip(routing.map.counts()).collect();
        let me = self.self_state();
        let mut out = vec![member(&me, true, 0, counts.get(self.id.as_str()).copied().unwrap_or(0))];
        out[0].clock_offset_ms = Some(0);
        let t = self.table.lock().unwrap_or_else(|e| e.into_inner());
        let mut others: Vec<Member> = t
            .values()
            .map(|e| {
                let shards = counts.get(e.state.id.as_str()).copied().unwrap_or(0);
                let mut m = member(&e.state, self.is_alive(e), e.changed.elapsed().as_millis() as u64, shards);
                m.clock_offset_ms = self.clock_offset(&e.state.id);
                m
            })
            .collect();
        others.sort_by(|a, b| (!a.alive, &a.id).cmp(&(!b.alive, &b.id)));
        out.extend(others);
        out
    }

    async fn gossip_loop(self: Arc<Self>) {
        let mut stop = self.stop.subscribe();
        let mut tick = tokio::time::interval(Duration::from_millis(self.cfg.gossip_interval_ms));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut round: u64 = 0;
        loop {
            tokio::select! {
                _ = tick.tick() => {}
                _ = stop.wait_for(|s| *s) => return,
            }
            round += 1;
            self.heartbeat.fetch_add(1, Relaxed);
            self.counters.gossip_rounds.fetch_add(1, Relaxed);
            let targets = self.targets(round).await;
            let me = self.snapshot();
            let wait = Duration::from_millis(self.cfg.gossip_interval_ms.max(500) * 2);
            let this = &self;
            let calls = targets.iter().map(|addr| {
                let me = me.clone();
                async move {
                    let sent = now_ms();
                    let r = tokio::time::timeout(wait, this.peers.gossip(addr, &this.cfg.cluster_id, me)).await;
                    (addr, sent, now_ms(), r)
                }
            });
            for (addr, sent, back, r) in futures::future::join_all(calls).await {
                match r {
                    Ok(Ok(reply)) => {
                        if !reply.id.is_empty() && reply.now_ms > 0 {
                            self.note_clock(&reply.id, sent, back, reply.now_ms);
                        }
                        self.merge(reply.members);
                    }
                    Ok(Err(e)) => {
                        self.counters.gossip_errors.fetch_add(1, Relaxed);
                        tracing::debug!(peer = %addr, "gossip: {e}");
                    }
                    Err(_) => {
                        self.counters.gossip_errors.fetch_add(1, Relaxed);
                        tracing::debug!(peer = %addr, "gossip: timed out");
                    }
                }
            }
            self.recompute();
        }
    }

    /// Who to gossip with this round: a few random live peers; the seeds
    /// while few peers are known and every 10th round (so split clusters
    /// heal); now and then a dead member (so a recovered one is found).
    async fn targets(&self, round: u64) -> Vec<String> {
        use std::hash::{BuildHasher, RandomState};
        let rand = |n: usize| (RandomState::new().hash_one(round) as usize) % n.max(1);
        let mut alive: Vec<String> = self.alive_peers().into_iter().map(|(_, r)| r).collect();
        let mut out: Vec<String> = vec![];
        while out.len() < FANOUT && !alive.is_empty() {
            out.push(alive.swap_remove(rand(alive.len())));
        }
        let known = out.len() + alive.len();
        if known < FANOUT || round % 10 == 1 {
            let mut seeds = discovery::seed_addrs(&self.discovery).await;
            seeds.extend(self.found.lock().unwrap_or_else(|e| e.into_inner()).iter().cloned());
            for s in seeds {
                if s != self.rpc && !out.contains(&s) {
                    out.push(s);
                }
            }
        }
        if round.is_multiple_of(5) {
            let t = self.table.lock().unwrap_or_else(|e| e.into_inner());
            let dead: Vec<&Entry> = t.values().filter(|e| !self.is_alive(e)).collect();
            if !dead.is_empty() {
                let d = &dead[rand(dead.len())].state.rpc;
                if !out.contains(d) {
                    out.push(d.clone());
                }
            }
        }
        out
    }

    fn writer(&self) -> Result<Arc<dyn LocalWriter>> {
        self.writer
            .get()
            .and_then(Weak::upgrade)
            .ok_or_else(|| Error::Unavailable("cluster: the local store is not ready".into()))
    }

    /// Store points received from a client: series this node owns (or that
    /// no live node owns) are written here; the rest go to their owners.
    /// Points for an owner that cannot be reached are written here too, so
    /// nothing is lost while a node is down. Returns the points stored.
    pub async fn route(&self, batches: Vec<WriteBatch>) -> Result<usize> {
        let writer = self.writer()?;
        let routing = self.routing();
        if !self.cfg.forward_writes || routing.map.nodes().is_empty() {
            return writer.write_local(batches).await;
        }
        let mut local = vec![];
        let mut remote: HashMap<&str, Vec<WriteBatch>> = HashMap::new();
        {
            let down = self.down_until.lock().unwrap_or_else(|e| e.into_inner());
            for b in batches {
                match routing.map.owner(shard_of(&b.name, &b.tags)) {
                    Some(o) if o != self.id && down.get(o).is_none_or(|t| *t <= Instant::now()) => {
                        remote.entry(o).or_default().push(b)
                    }
                    Some(o) if o != self.id => {
                        self.counters.fallback_points.fetch_add(points(&b) as u64, Relaxed);
                        local.push(b)
                    }
                    _ => local.push(b),
                }
            }
        }
        let forwards = remote.into_iter().map(|(owner, bs)| {
            let addr = routing.rpc.get(owner).cloned().unwrap_or_default();
            async move {
                let n: usize = bs.iter().map(points).sum();
                let r = tokio::time::timeout(FORWARD_TIMEOUT, self.peers.forward(&addr, &self.id, &bs)).await;
                match r {
                    Ok(Ok(_)) => {
                        self.counters.forwarded_points.fetch_add(n as u64, Relaxed);
                        self.counters.forwarded_batches.fetch_add(1, Relaxed);
                        Ok(n)
                    }
                    Ok(Err(e)) => Err((owner, e, bs)),
                    Err(_) => Err((owner, "timed out".to_string(), bs)),
                }
            }
        });
        let results = futures::future::join_all(forwards).await;
        let mut stored = 0;
        for r in results {
            match r {
                Ok(n) => stored += n,
                Err((owner, e, bs)) => {
                    self.counters.forward_errors.fetch_add(1, Relaxed);
                    self.counters.fallback_points.fetch_add(bs.iter().map(points).sum::<usize>() as u64, Relaxed);
                    tracing::warn!(owner, "cluster: forwarding failed, keeping the points here: {e}");
                    self.down_until
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        // Skip it until gossip has had time to call it down
                        // (or to see it is fine), so writes stall once, not
                        // every few seconds.
                        .insert(owner.to_string(), Instant::now() + Duration::from_millis(self.cfg.dead_after_ms));
                    local.extend(bs);
                }
            }
        }
        if !local.is_empty() {
            stored += writer.write_local(local).await?;
        }
        Ok(stored)
    }

    /// Held values of this node ([`LocalWriter::held`]).
    pub(crate) fn held_here(&self, q: &HeldQuery) -> Result<Vec<WriteBatch>> {
        Ok(self.writer()?.held(q))
    }

    /// Held values of every other live node. A node that does not answer in
    /// time is left out: its values show once they are stored.
    pub async fn held(&self, q: &HeldQuery) -> Vec<WriteBatch> {
        let mut peers = self.alive_peers();
        if !q.discard {
            let mut skip = self.held_skip.lock().unwrap_or_else(|e| e.into_inner());
            skip.retain(|_, until| *until > Instant::now());
            peers.retain(|(id, _)| !skip.contains_key(id));
        }
        let req = crate::proto::HeldRequest {
            metric: q.metric.clone(),
            start: q.start,
            end: q.end,
            tags: q
                .filter
                .tags
                .iter()
                .map(|(k, v)| crate::proto::TagValues { name: k.clone(), values: v.clone() })
                .collect(),
            discard: q.discard,
        };
        let wait = if q.discard { DISCARD_TIMEOUT } else { HELD_TIMEOUT };
        let calls = peers.iter().map(|(id, rpc)| {
            let req = req.clone();
            async move {
                let e = match tokio::time::timeout(wait, self.peers.held(rpc, req)).await {
                    Ok(Ok(b)) => return b,
                    Ok(Err(e)) => e,
                    Err(_) => "timed out".to_string(),
                };
                if q.discard {
                    tracing::warn!(node = %id, metric = %q.metric, "cluster: a delete could not drop the newest reading: {e}");
                } else {
                    tracing::debug!(node = %id, "cluster: no held values: {e}");
                    let mut skip = self.held_skip.lock().unwrap_or_else(|e| e.into_inner());
                    skip.insert(id.clone(), Instant::now() + HELD_RETRY);
                }
                Vec::new()
            }
        });
        futures::future::join_all(calls).await.into_iter().flatten().collect()
    }

    /// Points another node forwarded here.
    pub(crate) async fn receive(&self, batches: Vec<WriteBatch>) -> Result<usize> {
        let n = self.writer()?.write_local(batches).await?;
        self.counters.received_points.fetch_add(n as u64, Relaxed);
        Ok(n)
    }

    /// True on the one node that runs cluster-wide schedules.
    pub fn is_leader(&self) -> bool {
        now_ms() < self.leader_until.load(Relaxed)
    }

    /// Hold the coordinator lease while this node can: `try_lease(holder,
    /// ttl)` must atomically take or renew a lease named for the cluster
    /// (a Cassandra lightweight transaction). Only coordinating roles
    /// campaign. The lease is renewed every third of its life and given up
    /// as soon as a renewal fails, so two leaders never overlap by more than
    /// leadership is only trusted for two thirds of the lease life, counted
    /// from before the renewal was sent.
    pub fn campaign<F, Fut>(self: &Arc<Self>, ttl: Duration, try_lease: F)
    where
        F: Fn(String, Duration) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = Result<bool>> + Send,
    {
        if !self.role.coordinates() {
            return;
        }
        let c = self.clone();
        tokio::spawn(async move {
            let mut stop = c.stop.subscribe();
            let mut tick = tokio::time::interval(ttl / 3);
            loop {
                tokio::select! {
                    _ = tick.tick() => {}
                    _ = stop.wait_for(|s| *s) => { c.leader_until.store(0, Relaxed); return }
                }
                let holder = format!("{}/{}", c.id, c.generation);
                let asked = now_ms();
                let was = c.is_leader();
                let won = match try_lease(holder, ttl).await {
                    Ok(w) => w,
                    Err(e) => {
                        tracing::warn!("cluster: coordinator lease: {e}");
                        false
                    }
                };
                let until = if won { asked + (ttl.as_millis() as i64) * 2 / 3 } else { 0 };
                c.leader_until.store(until, Relaxed);
                if won != was {
                    tracing::info!(node_id = %c.id, leader = won, "cluster: coordinator leadership changed");
                }
            }
        });
    }
}

fn points(b: &WriteBatch) -> usize {
    b.points.len()
}

fn member(s: &MemberState, alive: bool, last_seen_ms: u64, shards: usize) -> Member {
    Member {
        id: s.id.clone(),
        role: NodeRole::parse(&s.role).unwrap_or_default(),
        generation: s.generation,
        http: s.http.clone(),
        rpc: s.rpc.clone(),
        version: s.version.clone(),
        alive,
        leaving: s.leaving,
        last_seen_ms,
        shards,
        stats: serde_json::from_str(&s.stats).unwrap_or_default(),
        clock_offset_ms: None,
    }
}

struct Clock {
    offset_ms: i64,
    rtt_ms: i64,
    at: Instant,
}

fn hostname() -> Option<String> {
    for v in ["HOSTNAME", "COMPUTERNAME"] {
        if let Ok(h) = std::env::var(v)
            && !h.is_empty()
        {
            return Some(h);
        }
    }
    std::fs::read_to_string("/etc/hostname").ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// The cluster as the destination of this node's write-ahead log copy.
#[async_trait]
impl kairox_storage::buffered::ReplicaSink for Cluster {
    fn peer(&self) -> Option<String> {
        self.replication_peer()
    }

    async fn send(&self, peer: &str, records: &[(u64, Vec<u8>)], flushed: u64) -> Result<()> {
        let addr = self
            .routing()
            .rpc
            .get(peer)
            .cloned()
            .ok_or_else(|| Error::Unavailable(format!("no address for {peer}")))?;
        let req = crate::proto::ReplicateRequest {
            from: self.id.clone(),
            generation: self.generation,
            flushed,
            records: records.iter().map(|(lsn, p)| crate::proto::WalRecord { lsn: *lsn, payload: p.clone() }).collect(),
        };
        self.peers.replicate(&addr, req).await.map(|_| ()).map_err(Error::Unavailable)
    }
}
