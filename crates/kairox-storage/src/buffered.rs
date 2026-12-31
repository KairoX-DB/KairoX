//! Write buffering in front of a backend (ADR 0007, "local WAL").
//!
//! [`BufferedStore`] acknowledges a write once it is in the local
//! write-ahead log. A background flusher tails the log and writes to the
//! backend in batches. When the backend fails, the flusher backs off
//! (circuit breaker, exponential delay up to 10 s) and keeps retrying the
//! same records; the log keeps accepting writes until its disk budget is
//! used up, then writes fail with [`Error::Unavailable`] (HTTP 503). When the
//! backend returns, the backlog is replayed oldest first, optionally capped
//! to `replay_points_per_sec`.
//!
//! A backend may confirm a write a moment before it is safe on its own disk
//! (Cassandra does), so confirmed records stay in the log for
//! [`BufferConfig::confirm_hold`] (ADR 0027). They leave it once every storage
//! node has been up without a restart for that long after the confirmation;
//! when one restarted ([`MetaStore::boots`]), they are written again.
//!
//! A batch the backend keeps rejecting while its health check passes (bad
//! data, not an outage) is moved to `<wal dir>/dead-letter/` after
//! [`POISON_ATTEMPTS`] tries, so one bad record cannot stall ingestion.
//! Each file holds the raw log records (`u32` length + payload, the WAL
//! codec), for inspection or replay.
//!
//! Reads merge the backend's answer with the records still in the log
//! (the unflushed tail, kept decoded in memory up to
//! [`BufferConfig::tail_max_points`]), so a point is visible as soon as its
//! write is acknowledged, also while the backend is behind. Deletes first
//! wait until the log is flushed so a buffered write cannot bring deleted
//! data back.
//!
//! With [`BufferedStore::start_replication`] a second task tails the log
//! and copies every record to one other node ([`ReplicaSink`], ADR 0018).
//! In [`ReplicationAck::Peer`] mode a write is acknowledged only once the
//! copy is on the peer too (or after [`ReplicationConfig::timeout`], when
//! the peer is slow or gone: then writes go on with the local copy only
//! until the peer answers again).

use crate::stream::{SeriesStream, Wins, overlay_streams};
use crate::{MetaStore, PointStore, ScanOptions, SeriesData, SeriesIndex, ServiceKeyStore, Storage, TagFilter};
use async_trait::async_trait;
use kairox_core::{Error, Result, Tags, Timestamp, WriteBatch};
use kairox_wal::{Wal, WalConfig, WalReader, codec};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::watch;
use tokio::task::JoinHandle;

/// Rejected writes (not [`Error::Unavailable`]), with the backend otherwise
/// healthy, before a batch is moved to the dead-letter directory.
pub const POISON_ATTEMPTS: u32 = 5;

/// Default of [`BufferConfig::tail_max_points`].
pub const DEFAULT_TAIL_POINTS: usize = 1_000_000;

/// The log is read into memory at start only up to this size; a bigger
/// backlog shows up in queries as it is flushed.
const TAIL_LOAD_MAX_BYTES: u64 = 256 << 20;

/// Unflushed records, decoded, for queries.
#[derive(Default)]
struct Tail {
    records: std::collections::BTreeMap<u64, Arc<Vec<WriteBatch>>>,
    points: usize,
    /// Some unflushed records are not in memory (over the limit, or not
    /// loaded at start) until the flusher passes this LSN.
    missing_until: u64,
}

impl Tail {
    fn insert(&mut self, lsn: u64, batches: Arc<Vec<WriteBatch>>, max: usize) {
        if max == 0 {
            self.missing_until = self.missing_until.max(lsn);
            return;
        }
        self.points += batches.iter().map(|b| b.points.len()).sum::<usize>();
        if let Some(old) = self.records.insert(lsn, batches) {
            self.points -= old.iter().map(|b| b.points.len()).sum::<usize>();
        }
        while self.points > max {
            let Some((l, b)) = self.records.pop_first() else { break };
            self.points -= b.iter().map(|b| b.points.len()).sum::<usize>();
            self.missing_until = self.missing_until.max(l);
        }
    }

    /// Everything up to `lsn` is in the backend now.
    fn flushed(&mut self, lsn: u64) {
        while let Some(e) = self.records.first_entry() {
            if *e.key() > lsn {
                break;
            }
            let b = e.remove();
            self.points -= b.iter().map(|b| b.points.len()).sum::<usize>();
        }
    }

    fn snapshot(&self) -> Vec<Arc<Vec<WriteBatch>>> {
        self.records.values().cloned().collect()
    }
}

/// Points of `metric` in the tail, per series, in time order; a later
/// record wins for the same timestamp.
fn tail_series(
    tail: &[Arc<Vec<WriteBatch>>],
    metric: &str,
    start: Timestamp,
    end: Timestamp,
    filter: &TagFilter,
) -> std::collections::BTreeMap<Tags, std::collections::BTreeMap<Timestamp, kairox_core::Point>> {
    let mut out: std::collections::BTreeMap<Tags, std::collections::BTreeMap<Timestamp, kairox_core::Point>> =
        Default::default();
    for rec in tail {
        for b in rec.iter().filter(|b| b.name == metric && filter.matches(&b.tags)) {
            for p in b.points.iter().filter(|p| p.ts >= start && p.ts <= end) {
                out.entry(b.tags.clone()).or_default().insert(p.ts, p.clone());
            }
        }
    }
    out.retain(|_, v| !v.is_empty());
    out
}

/// Merge tail points into a backend answer; the tail wins for the same
/// series and timestamp. The result is sorted by tags, points by time.
fn merge_tail(
    mut out: Vec<SeriesData>,
    tail: std::collections::BTreeMap<Tags, std::collections::BTreeMap<Timestamp, kairox_core::Point>>,
) -> Vec<SeriesData> {
    if tail.is_empty() {
        return out;
    }
    let mut by_tags: std::collections::HashMap<Tags, usize> =
        out.iter().enumerate().map(|(i, s)| (s.tags.clone(), i)).collect();
    for (tags, points) in tail {
        match by_tags.get(&tags) {
            Some(&i) => {
                let old = std::mem::take(&mut out[i].points);
                let mut merged = Vec::with_capacity(old.len() + points.len());
                let mut t = points.into_values().peekable();
                for p in old {
                    while t.peek().is_some_and(|q| q.ts < p.ts) {
                        merged.push(t.next().expect("peeked"));
                    }
                    if t.peek().is_some_and(|q| q.ts == p.ts) {
                        merged.push(t.next().expect("peeked"));
                    } else {
                        merged.push(p);
                    }
                }
                merged.extend(t);
                out[i].points = merged;
            }
            None => {
                by_tags.insert(tags.clone(), out.len());
                out.push(SeriesData { tags, points: points.into_values().collect() });
            }
        }
    }
    out.sort_by(|a, b| a.tags.cmp(&b.tags));
    out
}

#[derive(Debug, Clone)]
pub struct BufferConfig {
    pub wal: WalConfig,
    /// Most points sent to the backend in one call. Default 20,000.
    pub max_batch_points: usize,
    /// Cap on points per second written to the backend (0 = no cap).
    pub replay_points_per_sec: u64,
    /// How long a delete waits for the log to drain. Default 30 s.
    pub drain_timeout: Duration,
    /// Unflushed points kept in memory for queries (0: none). Beyond it the
    /// oldest leave memory first and show up once flushed. Default 1,000,000.
    pub tail_max_points: usize,
    /// Chunks of the log written to the backend at once. They are acked in
    /// log order, so a crash replays from the oldest unwritten chunk.
    /// Default 8; 1 writes one chunk at a time.
    pub flush_concurrency: usize,
    /// How long records stay in the log after the backend confirmed them,
    /// to be written again if a storage node restarts in that time. A killed
    /// Cassandra loses about the last 0.1 s it confirmed; a power cut up to
    /// its `commitlog_sync_period` (10 s). Default 1 s; 0 drops them at once.
    pub confirm_hold: Duration,
}

/// Default for [`BufferConfig::confirm_hold`].
pub const DEFAULT_CONFIRM_HOLD: Duration = Duration::from_secs(1);

/// Most bytes of confirmed records kept in the log (also never more than a
/// quarter of its disk budget), so a storage node that stays away for days
/// does not fill the disk.
const KEPT_MAX_BYTES: u64 = 512 << 20;

/// Default for [`BufferConfig::flush_concurrency`].
pub const DEFAULT_FLUSH_CONCURRENCY: usize = 8;

impl BufferConfig {
    pub fn new(wal: WalConfig) -> Self {
        BufferConfig {
            wal,
            max_batch_points: 20_000,
            replay_points_per_sec: 0,
            drain_timeout: Duration::from_secs(30),
            tail_max_points: DEFAULT_TAIL_POINTS,
            flush_concurrency: DEFAULT_FLUSH_CONCURRENCY,
            confirm_hold: DEFAULT_CONFIRM_HOLD,
        }
    }
}

/// A chunk of records the backend confirmed and the log still holds.
struct Kept {
    /// Its last LSN.
    last: u64,
    confirmed: Instant,
    bytes: u64,
    /// Time range of its points.
    from: Timestamp,
    to: Timestamp,
}

/// Confirmed records still in the log, oldest first.
#[derive(Default)]
struct Window {
    chunks: std::collections::VecDeque<Kept>,
    bytes: u64,
}

impl Window {
    /// Forget the chunks up to `lsn`.
    fn drop_until(&mut self, lsn: u64) {
        while self.chunks.front().is_some_and(|c| c.last <= lsn) {
            self.bytes -= self.chunks.pop_front().map_or(0, |c| c.bytes);
        }
    }
}

/// What [`watch_boots`] knows about the storage nodes.
#[derive(Clone, Copy, Default)]
struct Boots {
    /// The first look is done.
    known: bool,
    /// The backend has no gap between confirming a write and keeping it.
    no_gap: bool,
    /// Goes up when a node turns out to have been restarted.
    restarts: u64,
    /// Start of the last look at which every node answered.
    all_up: Option<Instant>,
}

struct State {
    window: Mutex<Window>,
    /// Records written again after a storage node restarted.
    rewritten_records: AtomicU64,
    backend_ok: AtomicBool,
    last_error: Mutex<Option<String>>,
    flushed_points: AtomicU64,
    dead_letter_records: AtomicU64,
    /// Last LSN the backend confirmed, published for waiters. `Wal::acked` is
    /// at or behind it. Goes back when records have to be written again.
    flushed: watch::Sender<u64>,
}

/// Snapshot of the buffer, for status pages and metrics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BufferStats {
    pub head_lsn: u64,
    pub flushed_lsn: u64,
    pub wal_bytes: u64,
    pub backend_ok: bool,
    pub flushed_points: u64,
    /// Records moved to the dead-letter directory since start.
    pub dead_letter_records: u64,
    /// Bytes of records the backend confirmed that the log still holds.
    pub kept_bytes: u64,
    /// Records written again after a storage node restarted, since start.
    pub rewritten_records: u64,
    pub last_error: Option<String>,
}

/// When a replicated write is acknowledged (ADR 0018).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ReplicationAck {
    /// Once the write is on this node's disk; the copy follows a moment later.
    Local,
    /// Once the write is on this node's disk and on the peer's (default).
    #[default]
    Peer,
}

/// How the log is copied to a peer.
#[derive(Debug, Clone)]
pub struct ReplicationConfig {
    pub ack: ReplicationAck,
    /// Longest wait for the peer's copy before a write is acknowledged
    /// anyway (and later writes stop waiting until the peer answers again).
    pub timeout: Duration,
    /// Most record bytes sent in one call. Default 4 MiB.
    pub max_batch_bytes: usize,
}

impl Default for ReplicationConfig {
    fn default() -> Self {
        ReplicationConfig { ack: ReplicationAck::Peer, timeout: Duration::from_secs(2), max_batch_bytes: 4 << 20 }
    }
}

/// Where the log is copied to: another node (`kairox-cluster`).
#[async_trait]
pub trait ReplicaSink: Send + Sync {
    /// The node that should hold the copy now, or `None` when there is no
    /// other node.
    fn peer(&self) -> Option<String>;

    /// Store `records` (`(lsn, payload)`, in LSN order, possibly empty)
    /// durably on `peer`. `flushed` is the last LSN this node has written
    /// to the backend: the peer may drop its copies up to there.
    async fn send(&self, peer: &str, records: &[(u64, Vec<u8>)], flushed: u64) -> Result<()>;
}

/// Replication figures, for the status page and metrics.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReplicationStats {
    pub peer: Option<String>,
    /// The last copy worked.
    pub peer_ok: bool,
    /// Last LSN the peer holds (or that no longer needs a copy).
    pub replicated_lsn: u64,
    pub sent_bytes: u64,
    pub sent_records: u64,
    pub errors: u64,
    /// Writes acknowledged without the peer's copy because it took too long.
    pub timeouts: u64,
    pub last_error: Option<String>,
}

struct Replication {
    cfg: ReplicationConfig,
    /// Last LSN that is on the peer, or flushed.
    replicated: watch::Sender<u64>,
    peer: Mutex<Option<String>>,
    peer_ok: AtomicBool,
    sent_bytes: AtomicU64,
    sent_records: AtomicU64,
    errors: AtomicU64,
    timeouts: AtomicU64,
    last_error: Mutex<Option<String>>,
    task: Mutex<Option<JoinHandle<()>>>,
}

impl Replication {
    fn stats(&self) -> ReplicationStats {
        ReplicationStats {
            peer: self.peer.lock().unwrap_or_else(|e| e.into_inner()).clone(),
            peer_ok: self.peer_ok.load(Ordering::Relaxed),
            replicated_lsn: *self.replicated.borrow(),
            sent_bytes: self.sent_bytes.load(Ordering::Relaxed),
            sent_records: self.sent_records.load(Ordering::Relaxed),
            errors: self.errors.load(Ordering::Relaxed),
            timeouts: self.timeouts.load(Ordering::Relaxed),
            last_error: self.last_error.lock().unwrap_or_else(|e| e.into_inner()).clone(),
        }
    }

    /// In peer mode, wait until `lsn` is on the peer (or flushed).
    async fn wait(&self, wal: &Wal, lsn: u64) {
        if self.cfg.ack != ReplicationAck::Peer
            || !self.peer_ok.load(Ordering::Relaxed)
            || self.peer.lock().unwrap_or_else(|e| e.into_inner()).is_none()
            || wal.acked() >= lsn
        {
            return;
        }
        let mut rx = self.replicated.subscribe();
        if tokio::time::timeout(self.cfg.timeout, rx.wait_for(|&r| r >= lsn)).await.is_err() {
            self.timeouts.fetch_add(1, Ordering::Relaxed);
            if self.peer_ok.swap(false, Ordering::Relaxed) {
                tracing::warn!(
                    timeout = ?self.cfg.timeout,
                    "wal replication: the peer is too slow; acknowledging writes with the local copy only until it catches up"
                );
            }
        }
    }

    fn fail(&self, e: impl std::fmt::Display) {
        self.errors.fetch_add(1, Ordering::Relaxed);
        *self.last_error.lock().unwrap_or_else(|e| e.into_inner()) = Some(e.to_string());
        if self.peer_ok.swap(false, Ordering::Relaxed) {
            tracing::warn!(error = %e, "wal replication: copying to the peer failed; retrying");
        }
    }
}

pub struct BufferedStore<S: Storage + 'static> {
    inner: Arc<S>,
    wal: Arc<Wal>,
    state: Arc<State>,
    tail: Arc<Mutex<Tail>>,
    cfg: BufferConfig,
    task: JoinHandle<()>,
    watcher: JoinHandle<()>,
    replication: OnceLock<Arc<Replication>>,
}

impl<S: Storage + 'static> BufferedStore<S> {
    /// Open the log (replaying anything not yet flushed) and start the
    /// flusher. Must be called inside a Tokio runtime.
    pub fn open(inner: Arc<S>, cfg: BufferConfig) -> Result<Self> {
        let wal = Arc::new(Wal::open(cfg.wal.clone())?);
        let backlog = wal.head() - wal.acked();
        if backlog > 0 {
            tracing::info!(records = backlog, "wal: replaying unflushed records into the backend");
        }
        let (flushed, _) = watch::channel(wal.acked());
        let state = Arc::new(State {
            window: Mutex::default(),
            rewritten_records: AtomicU64::new(0),
            backend_ok: AtomicBool::new(true),
            last_error: Mutex::new(None),
            flushed_points: AtomicU64::new(0),
            dead_letter_records: AtomicU64::new(0),
            flushed,
        });
        let tail = Arc::new(Mutex::new(load_tail(&wal, cfg.tail_max_points)));
        let (boots_tx, boots) = watch::channel(Boots::default());
        let watcher = tokio::spawn(watch_boots(inner.clone(), boots_tx, cfg.confirm_hold));
        let task = tokio::spawn(flusher(inner.clone(), wal.clone(), state.clone(), tail.clone(), cfg.clone(), boots));
        Ok(BufferedStore { inner, wal, state, tail, cfg, task, watcher, replication: OnceLock::new() })
    }

    /// Copy every log record to the peer `sink` names (ADR 0018). Records
    /// already in the log and not yet flushed are copied first. Call once.
    pub fn start_replication(&self, sink: Arc<dyn ReplicaSink>, cfg: ReplicationConfig) {
        let (replicated, _) = watch::channel(self.wal.acked());
        let r = Arc::new(Replication {
            cfg,
            replicated,
            peer: Mutex::new(None),
            peer_ok: AtomicBool::new(false),
            sent_bytes: AtomicU64::new(0),
            sent_records: AtomicU64::new(0),
            errors: AtomicU64::new(0),
            timeouts: AtomicU64::new(0),
            last_error: Mutex::new(None),
            task: Mutex::new(None),
        });
        if self.replication.set(r.clone()).is_err() {
            return;
        }
        let t = tokio::spawn(replicator(self.wal.clone(), r.clone(), sink));
        *r.task.lock().unwrap_or_else(|e| e.into_inner()) = Some(t);
    }

    fn tail_snapshot(&self) -> Vec<Arc<Vec<WriteBatch>>> {
        self.tail.lock().unwrap_or_else(|e| e.into_inner()).snapshot()
    }

    /// Unflushed points held in memory for queries, and whether every
    /// unflushed record is among them.
    pub fn tail_stats(&self) -> (usize, bool) {
        let t = self.tail.lock().unwrap_or_else(|e| e.into_inner());
        (t.points, t.missing_until <= *self.state.flushed.borrow())
    }

    /// Replication figures, when replication is on.
    pub fn replication_stats(&self) -> Option<ReplicationStats> {
        self.replication.get().map(|r| r.stats())
    }

    /// The write-ahead log.
    pub fn wal(&self) -> &Arc<Wal> {
        &self.wal
    }

    pub fn stats(&self) -> BufferStats {
        BufferStats {
            head_lsn: self.wal.head(),
            flushed_lsn: *self.state.flushed.borrow(),
            wal_bytes: self.wal.bytes(),
            backend_ok: self.state.backend_ok.load(Ordering::Relaxed),
            flushed_points: self.state.flushed_points.load(Ordering::Relaxed),
            dead_letter_records: self.state.dead_letter_records.load(Ordering::Relaxed),
            kept_bytes: self.state.window.lock().unwrap_or_else(|e| e.into_inner()).bytes,
            rewritten_records: self.state.rewritten_records.load(Ordering::Relaxed),
            last_error: self.state.last_error.lock().unwrap_or_else(|e| e.into_inner()).clone(),
        }
    }

    pub fn inner(&self) -> &Arc<S> {
        &self.inner
    }

    /// Before a delete: wait until everything written so far is in the
    /// backend, and let go of the records with points in `[start, end]`. A
    /// record the log still held could be written again after a storage
    /// restart, and bring the deleted points back.
    async fn settle(&self, start: Timestamp, end: Timestamp) -> Result<()> {
        let target = self.wal.head();
        loop {
            self.flush(self.cfg.drain_timeout).await?;
            let mut w = self.state.window.lock().unwrap_or_else(|e| e.into_inner());
            // Records may have gone back to "not written" since.
            if *self.state.flushed.borrow() < target {
                continue;
            }
            if let Some(last) = w.chunks.iter().rev().find(|c| c.from <= end && c.to >= start).map(|c| c.last) {
                self.wal.ack(last).map_err(wal_error)?;
                w.drop_until(last);
            }
            return Ok(());
        }
    }

    /// Wait until everything written so far is in the backend.
    pub async fn flush(&self, timeout: Duration) -> Result<()> {
        let target = self.wal.head();
        let mut rx = self.state.flushed.subscribe();
        let wait = rx.wait_for(|&f| f >= target);
        match tokio::time::timeout(timeout, wait).await {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(_)) => Err(Error::Unavailable("flusher stopped".into())),
            Err(_) => Err(Error::Unavailable(format!(
                "backend has not caught up with the write-ahead log after {timeout:?}{}",
                self.stats().last_error.map(|e| format!(": {e}")).unwrap_or_default()
            ))),
        }
    }
}

impl<S: Storage + 'static> Drop for BufferedStore<S> {
    fn drop(&mut self) {
        self.task.abort();
        self.watcher.abort();
        if let Some(r) = self.replication.get()
            && let Some(t) = r.task.lock().unwrap_or_else(|e| e.into_inner()).take()
        {
            t.abort();
        }
    }
}

/// Tail the log and copy records to the peer, in LSN order. Starts over
/// from the first unflushed record whenever the peer changes, so a new
/// peer gets everything it may be asked to replay.
async fn replicator(wal: Arc<Wal>, rep: Arc<Replication>, sink: Arc<dyn ReplicaSink>) {
    let mut head = wal.subscribe();
    let mut peer: Option<String> = None;
    let mut reader: Option<WalReader> = None;
    let mut sent_flushed = 0u64;
    let mut delay = Duration::from_millis(100);
    loop {
        let want = sink.peer();
        if want != peer {
            match &want {
                Some(p) => tracing::info!(peer = %p, "wal replication: copying the write-ahead log to {p}"),
                None => tracing::warn!("wal replication: no other node to copy the write-ahead log to"),
            }
            peer = want;
            reader = None;
            sent_flushed = 0;
            *rep.peer.lock().unwrap_or_else(|e| e.into_inner()) = peer.clone();
            rep.replicated.send_replace(wal.acked());
            // A new peer is trusted once it has answered.
            rep.peer_ok.store(false, Ordering::Relaxed);
        }
        let Some(p) = peer.clone() else {
            let _ = tokio::time::timeout(Duration::from_millis(500), head.changed()).await;
            continue;
        };
        let acked = wal.acked();
        if reader.as_ref().is_none_or(|r| r.position() <= acked) {
            reader = Some(wal.reader(acked + 1));
            rep.replicated.send_if_modified(|r| {
                let m = (*r).max(acked);
                std::mem::replace(r, m) != m
            });
        }
        let mut r = reader.take().expect("reader present");
        let max = rep.cfg.max_batch_bytes;
        let (r, recs) = match tokio::task::spawn_blocking(move || {
            let out = r.read(max);
            (r, out)
        })
        .await
        {
            Ok(v) => v,
            Err(e) => {
                tracing::error!(error = %e, "wal replication: reader task failed");
                return;
            }
        };
        let recs = match recs {
            Ok(v) => {
                reader = Some(r);
                v
            }
            Err(e) => {
                // A segment flushed and deleted under the reader: start again
                // after the flushed records.
                tracing::debug!(error = %e, "wal replication: read failed; reopening");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        if recs.is_empty() {
            // Caught up. Tell the peer how far this node has flushed now
            // and then, so it can drop its copies; and check a new or
            // failed peer answers, so writes wait for it again.
            if acked > sent_flushed || !rep.peer_ok.load(Ordering::Relaxed) {
                match tokio::time::timeout(rep.cfg.timeout, sink.send(&p, &[], acked)).await {
                    Ok(Ok(())) => {
                        sent_flushed = acked;
                        rep.peer_ok.store(true, Ordering::Relaxed);
                    }
                    Ok(Err(e)) => rep.fail(e),
                    Err(_) => rep.fail("timed out"),
                }
            }
            let _ = tokio::time::timeout(Duration::from_secs(1), head.changed()).await;
            continue;
        }
        let first = recs[0].0;
        let last = recs.last().map_or(first, |r| r.0);
        let bytes: usize = recs.iter().map(|r| r.1.len()).sum();
        match tokio::time::timeout(rep.cfg.timeout.max(Duration::from_secs(5)), sink.send(&p, &recs, acked)).await {
            Ok(Ok(())) => {
                rep.sent_bytes.fetch_add(bytes as u64, Ordering::Relaxed);
                rep.sent_records.fetch_add(recs.len() as u64, Ordering::Relaxed);
                rep.replicated.send_if_modified(|r| {
                    let m = (*r).max(last);
                    std::mem::replace(r, m) != m
                });
                sent_flushed = acked;
                if !rep.peer_ok.swap(true, Ordering::Relaxed) {
                    tracing::info!(peer = %p, "wal replication: the peer has the copy");
                }
                delay = Duration::from_millis(100);
            }
            res => {
                match res {
                    Ok(Err(e)) => rep.fail(e),
                    _ => rep.fail("timed out"),
                }
                // Send the same records again.
                reader = Some(wal.reader(first));
                tokio::time::sleep(delay).await;
                delay = (delay * 2).min(Duration::from_secs(5));
            }
        }
    }
}

/// The unflushed records of a log just opened, if the backlog is small
/// enough to read at start.
fn load_tail(wal: &Wal, max: usize) -> Tail {
    let mut tail = Tail::default();
    if wal.head() <= wal.acked() {
        return tail;
    }
    if max == 0 || wal.bytes() > TAIL_LOAD_MAX_BYTES {
        tail.missing_until = wal.head();
        return tail;
    }
    let mut r = wal.reader(wal.acked() + 1);
    loop {
        match r.read(16 << 20) {
            Ok(recs) if !recs.is_empty() => {
                for (lsn, rec) in recs {
                    if let Ok(b) = codec::decode(&rec) {
                        tail.insert(lsn, Arc::new(b), max);
                    }
                }
            }
            Ok(_) => return tail,
            Err(e) => {
                tracing::warn!(error = %e, "wal: could not read the unflushed tail for queries");
                tail.missing_until = wal.head();
                return tail;
            }
        }
    }
}

async fn flusher<S: Storage + 'static>(
    inner: Arc<S>,
    wal: Arc<Wal>,
    state: Arc<State>,
    tail: Arc<Mutex<Tail>>,
    cfg: BufferConfig,
    mut boots: watch::Receiver<Boots>,
) {
    use futures::StreamExt;
    use futures::stream::FuturesOrdered;

    let mut head = wal.subscribe();
    let mut reader: Option<WalReader> = Some(wal.reader(wal.acked() + 1));
    let max_bytes = cfg.max_batch_points.saturating_mul(24).max(1 << 16);
    let depth = cfg.flush_concurrency.max(1);
    let started = Instant::now();
    let mut budget_points: u64 = 0;
    // Chunks being written, oldest first. Each yields (last lsn, points);
    // they complete in log order, so acks never skip an unwritten chunk.
    let mut inflight = FuturesOrdered::new();
    // The points of each of them, and the next chunk when it has to wait
    // because it writes one of those points again.
    let mut writing: std::collections::VecDeque<Rows> = Default::default();
    let mut waiting: Option<Chunk> = None;
    // Know when the storage nodes started before the first write, so a
    // restart during it is noticed.
    let _ = tokio::time::timeout(Duration::from_secs(5), boots.wait_for(|b| b.known)).await;
    let mut restarts = boots.borrow_and_update().restarts;
    let mut kept_full = false;
    loop {
        let now = *boots.borrow_and_update();
        if now.restarts != restarts {
            restarts = now.restarts;
            // Give up the writes under way; they are read again too.
            inflight = FuturesOrdered::new();
            writing.clear();
            waiting = None;
            rewind(inner.as_ref(), &wal, &state, &tail, &cfg).await;
            reader = Some(wal.reader(wal.acked() + 1));
        }
        kept_full = release(&wal, &state, &cfg, &now, kept_full);
        // Fill the pipeline while the log has records. The speed limit, when
        // set, keeps one chunk in flight so it stays exact.
        let limit = if cfg.replay_points_per_sec > 0 { 1 } else { depth };
        let mut caught_up = false;
        while inflight.len() < limit {
            let chunk = match waiting.take() {
                Some(c) => c,
                None => {
                    // Read the next chunk off the async runtime.
                    let mut r = reader.take().expect("reader present");
                    let res = tokio::task::spawn_blocking(move || {
                        // Rows only matter when chunks overlap.
                        let out = r.read(max_bytes).map(|recs| Chunk { rows: Rows::of(&recs, limit > 1), recs });
                        (r, out)
                    })
                    .await;
                    let (r, chunk) = match res {
                        Ok(v) => v,
                        Err(e) => {
                            tracing::error!(error = %e, "wal reader task failed");
                            return;
                        }
                    };
                    reader = Some(r);
                    match chunk {
                        Ok(c) => c,
                        Err(e) => {
                            tracing::error!(error = %e, "wal: read failed; retrying");
                            tokio::time::sleep(Duration::from_secs(1)).await;
                            break;
                        }
                    }
                }
            };
            if chunk.recs.is_empty() {
                caught_up = true;
                break;
            }
            // The newest value of a point must reach the storage last. Two
            // chunks on their way at once can arrive in any order, above all
            // when one is refused and tried again.
            if writing.iter().any(|w| w.shares_a_point(&chunk.rows)) {
                waiting = Some(chunk);
                break;
            }
            let Chunk { recs, rows } = chunk;
            writing.push_back(rows);
            let last = recs.last().map(|r| r.0).expect("non-empty");
            let (inner, state, dir) = (inner.clone(), state.clone(), cfg.wal.dir.clone());
            inflight.push_back(async move {
                let bytes = recs.iter().map(|r| r.1.len() as u64).sum::<u64>();
                let (points, from, to) = write_with_retry(inner.as_ref(), &recs, &state, &dir).await;
                (points, Kept { last, confirmed: Instant::now(), bytes, from, to })
            });
        }
        if inflight.is_empty() {
            if caught_up {
                // Caught up: wait for new records, or news from the storage nodes.
                tokio::select! {
                    r = head.changed() => if r.is_err() { return },
                    () = changed(&mut boots) => {}
                }
            }
            continue;
        }
        let (points, chunk) = tokio::select! {
            Some(done) = inflight.next() => done,
            () = changed(&mut boots) => continue,
        };
        writing.pop_front();
        let last = chunk.last;

        if cfg.replay_points_per_sec > 0 {
            budget_points += points;
            let due = Duration::from_secs_f64(budget_points as f64 / cfg.replay_points_per_sec as f64);
            let elapsed = started.elapsed();
            if due > elapsed {
                tokio::time::sleep(due - elapsed).await;
            }
        }
        state.flushed_points.fetch_add(points, Ordering::Relaxed);
        {
            let mut w = state.window.lock().unwrap_or_else(|e| e.into_inner());
            w.bytes += chunk.bytes;
            // Confirmed when the answer is seen, not earlier: later is safe.
            w.chunks.push_back(Kept { confirmed: Instant::now(), ..chunk });
        }
        let now = *boots.borrow();
        if now.no_gap {
            release(&wal, &state, &cfg, &now, false);
        }
        {
            // Under the tail lock, so a write never adds a record to the
            // tail after it was flushed.
            let mut t = tail.lock().unwrap_or_else(|e| e.into_inner());
            state.flushed.send_replace(last);
            t.flushed(last);
        }
    }
}

/// Records read from the log to be written together.
struct Chunk {
    recs: Vec<(u64, Vec<u8>)>,
    rows: Rows,
}

/// The points of a chunk: the times of each series, in order.
#[derive(Default)]
struct Rows(HashMap<u64, Vec<Timestamp>>);

impl Rows {
    fn of(recs: &[(u64, Vec<u8>)], wanted: bool) -> Rows {
        let mut rows: HashMap<u64, Vec<Timestamp>> = HashMap::new();
        if wanted {
            for b in recs.iter().filter_map(|(_, rec)| codec::decode(rec).ok()).flatten() {
                let mut h = std::hash::DefaultHasher::new();
                (&b.name, &b.tags).hash(&mut h);
                rows.entry(h.finish()).or_default().extend(b.points.iter().map(|p| p.ts));
            }
            rows.values_mut().for_each(|t| t.sort_unstable());
        }
        Rows(rows)
    }

    fn shares_a_point(&self, other: &Rows) -> bool {
        let (few, many) = if self.0.len() < other.0.len() { (self, other) } else { (other, self) };
        few.0.iter().any(|(series, a)| many.0.get(series).is_some_and(|b| shares_a_time(a, b)))
    }
}

/// Whether two sorted lists have a time in common.
fn shares_a_time(mut a: &[Timestamp], mut b: &[Timestamp]) -> bool {
    while let (Some(x), Some(y)) = (a.first(), b.first()) {
        match x.cmp(y) {
            std::cmp::Ordering::Equal => return true,
            std::cmp::Ordering::Less => a = &a[a.partition_point(|t| t < y)..],
            std::cmp::Ordering::Greater => b = &b[b.partition_point(|t| t < x)..],
        }
    }
    false
}

/// Wait for news; forever once the watcher has ended.
async fn changed(boots: &mut watch::Receiver<Boots>) {
    if boots.changed().await.is_err() {
        std::future::pending::<()>().await;
    }
}

/// Look at the storage nodes again and again: which are up, and did one
/// restart since the last look?
async fn watch_boots<S: Storage + 'static>(inner: Arc<S>, tx: watch::Sender<Boots>, hold: Duration) {
    if hold.is_zero() {
        tx.send_replace(Boots { known: true, no_gap: true, ..Default::default() });
        return;
    }
    let every = (hold / 10).clamp(Duration::from_millis(20), Duration::from_secs(2));
    let mut seen: std::collections::BTreeMap<String, i64> = Default::default();
    loop {
        let start = Instant::now();
        match inner.boots().await {
            Ok(None) => {
                tx.send_replace(Boots { known: true, no_gap: true, ..Default::default() });
                return;
            }
            Ok(Some(nodes)) => {
                // A node seen for the first time counts as restarted: it may
                // have been away at every look so far.
                let restarted = nodes.iter().any(|(id, b)| b.is_some_and(|b| seen.get(id) != Some(&b)));
                seen.retain(|id, _| nodes.contains_key(id));
                seen.extend(nodes.iter().filter_map(|(id, b)| Some((id.clone(), (*b)?))));
                let all_up = !nodes.is_empty() && nodes.values().all(Option::is_some);
                tx.send_modify(|b| {
                    b.known = true;
                    b.restarts += u64::from(restarted);
                    if all_up {
                        b.all_up = Some(start);
                    }
                });
            }
            Err(e) => tracing::debug!(error = %e, "wal: the storage nodes did not answer"),
        }
        tokio::time::sleep(every).await;
    }
}

/// Drop confirmed records from the log that are safe by now: every storage
/// node was up, and none had restarted, `confirm_hold` after they were
/// confirmed. Returns whether records had to go early for lack of room.
fn release(wal: &Wal, state: &State, cfg: &BufferConfig, boots: &Boots, was_full: bool) -> bool {
    let mut w = state.window.lock().unwrap_or_else(|e| e.into_inner());
    let max = KEPT_MAX_BYTES.min(cfg.wal.max_bytes / 4);
    let (mut upto, mut bytes, mut full) = (None, w.bytes, false);
    for c in &w.chunks {
        let safe = boots.no_gap || boots.all_up.is_some_and(|t| t >= c.confirmed + cfg.confirm_hold);
        if !safe && bytes <= max {
            break;
        }
        full |= !safe;
        bytes -= c.bytes;
        upto = Some(c.last);
    }
    if let Some(lsn) = upto {
        if let Err(e) = wal.ack(lsn) {
            tracing::error!(error = %e, "wal: ack failed");
        }
        w.drop_until(lsn);
    }
    if full && !was_full {
        tracing::warn!(
            max_bytes = max,
            "wal: a storage node is away or writes are very fast; dropping confirmed records from the log early"
        );
    }
    // Quiet until the window has room again.
    full || (was_full && w.bytes > max / 2)
}

/// A storage node restarted: what the backend confirmed and the log still
/// holds counts as not written again, so the flusher writes it once more.
async fn rewind<S: Storage>(inner: &S, wal: &Arc<Wal>, state: &State, tail: &Mutex<Tail>, cfg: &BufferConfig) {
    inner.forget_written();
    let (from, to, bytes) = {
        let w = state.window.lock().unwrap_or_else(|e| e.into_inner());
        (wal.acked() + 1, *state.flushed.borrow(), w.bytes)
    };
    // Queries see these records from memory until they are written again.
    let mut records = Vec::new();
    let mut complete = cfg.tail_max_points > 0 && bytes <= TAIL_LOAD_MAX_BYTES;
    if to >= from && complete {
        let mut r = wal.reader(from);
        let read = tokio::task::spawn_blocking(move || {
            let mut out = Vec::new();
            while r.position() <= to {
                let recs = r.read(16 << 20)?;
                if recs.is_empty() {
                    break;
                }
                out.extend(
                    recs.into_iter().filter(|r| r.0 <= to).filter_map(|(l, rec)| Some((l, codec::decode(&rec).ok()?))),
                );
            }
            Ok::<_, std::io::Error>(out)
        })
        .await;
        match read {
            Ok(Ok(v)) => records = v,
            _ => complete = false,
        }
    }
    let mut w = state.window.lock().unwrap_or_else(|e| e.into_inner());
    *w = Window::default();
    // A delete may have let go of some meanwhile.
    let acked = wal.acked();
    if to <= acked {
        return;
    }
    let mut t = tail.lock().unwrap_or_else(|e| e.into_inner());
    state.flushed.send_replace(acked);
    if !complete {
        t.missing_until = t.missing_until.max(to);
    }
    for (lsn, b) in records.into_iter().filter(|r| r.0 > acked) {
        t.insert(lsn, Arc::new(b), cfg.tail_max_points);
    }
    state.rewritten_records.fetch_add(to - acked, Ordering::Relaxed);
    tracing::warn!(records = to - acked, "a storage node restarted; writing the latest confirmed records again");
}

/// Decode records and write them, retrying with backoff until it works or
/// the batch is found to be poison. Returns the number of points written and
/// their time range.
async fn write_with_retry<S: Storage>(
    inner: &S,
    recs: &[(u64, Vec<u8>)],
    state: &State,
    wal_dir: &std::path::Path,
) -> (u64, Timestamp, Timestamp) {
    let mut delay = Duration::from_millis(100);
    let mut failures_while_healthy = 0u32;
    loop {
        let mut batches = Vec::new();
        for (lsn, rec) in recs {
            match codec::decode(rec) {
                Ok(b) => batches.extend(b),
                Err(e) => tracing::error!(lsn, error = %e, "wal: dropping undecodable record"),
            }
        }
        let points = batches.iter().map(|b| b.points.len() as u64).sum();
        let (mut from, mut to) = (Timestamp::MAX, Timestamp::MIN);
        for p in batches.iter().flat_map(|b| &b.points) {
            from = from.min(p.ts);
            to = to.max(p.ts);
        }
        match inner.write(batches).await {
            Ok(()) => {
                if !state.backend_ok.swap(true, Ordering::Relaxed) {
                    tracing::info!("backend is back; circuit closed");
                }
                return (points, from, to);
            }
            Err(e) => {
                if state.backend_ok.swap(false, Ordering::Relaxed) {
                    tracing::warn!(error = %e, "backend write failed; buffering in the wal (circuit open)");
                }
                *state.last_error.lock().unwrap_or_else(|e| e.into_inner()) = Some(e.to_string());
                // Only a rejection counts towards poison. `Unavailable` (overload,
                // timeouts, too few replicas) is the backend being busy, even when its
                // health check passes, so the batch waits for it however long it takes.
                if !e.is_transient() && inner.health().await.is_ok() {
                    failures_while_healthy += 1;
                    if failures_while_healthy >= POISON_ATTEMPTS {
                        match dead_letter(wal_dir, recs) {
                            Ok(path) => {
                                tracing::error!(
                                    error = %e,
                                    records = recs.len(),
                                    file = %path.display(),
                                    "backend keeps rejecting a batch while healthy; moved it to the dead-letter directory"
                                );
                                state.dead_letter_records.fetch_add(recs.len() as u64, Ordering::Relaxed);
                                state.backend_ok.store(true, Ordering::Relaxed);
                                return (0, from, to);
                            }
                            Err(io) => tracing::error!(error = %io, "dead-letter write failed; retrying the batch"),
                        }
                    }
                } else {
                    failures_while_healthy = 0;
                }
                tokio::time::sleep(delay).await;
                delay = (delay * 2).min(Duration::from_secs(10));
            }
        }
    }
}

fn dead_letter(wal_dir: &std::path::Path, recs: &[(u64, Vec<u8>)]) -> std::io::Result<std::path::PathBuf> {
    use std::io::Write;
    let dir = wal_dir.join("dead-letter");
    std::fs::create_dir_all(&dir)?;
    let first = recs.first().map_or(0, |r| r.0);
    let last = recs.last().map_or(0, |r| r.0);
    let path = dir.join(format!("{first:020}-{last:020}.rec"));
    let mut f = std::fs::File::create(&path)?;
    for (_, rec) in recs {
        f.write_all(&(rec.len() as u32).to_le_bytes())?;
        f.write_all(rec)?;
    }
    f.sync_all()?;
    Ok(path)
}

/// A write the log could not take was not accepted, and the client should
/// send it again: 503, never 500. A full disk shows up as `StorageFull`
/// (ENOSPC), the disk budget as the same kind, and a failed group as other.
fn wal_error(e: std::io::Error) -> Error {
    match e.kind() {
        std::io::ErrorKind::StorageFull => Error::Unavailable(format!(
            "write-ahead log is full (disk or budget); the backend is down or too slow, or the disk is full: {e}"
        )),
        _ => Error::Unavailable(format!("write-ahead log write failed, retry: {e}")),
    }
}

/// `names` plus the names `f` finds in the tail, sorted, without duplicates.
fn with_tail_names(
    mut names: Vec<String>,
    tail: &[Arc<Vec<WriteBatch>>],
    f: impl Fn(&WriteBatch) -> Vec<&str>,
) -> Vec<String> {
    if tail.is_empty() {
        return names;
    }
    let extra: std::collections::BTreeSet<&str> = tail.iter().flat_map(|r| r.iter()).flat_map(f).collect();
    names.extend(extra.into_iter().map(str::to_string));
    names.sort();
    names.dedup();
    names
}

#[async_trait]
impl<S: Storage + 'static> SeriesIndex for BufferedStore<S> {
    async fn metric_names(&self) -> Result<Vec<String>> {
        let tail = self.tail_snapshot();
        Ok(with_tail_names(self.inner.metric_names().await?, &tail, |b| vec![b.name.as_str()]))
    }
    async fn tag_names(&self) -> Result<Vec<String>> {
        let tail = self.tail_snapshot();
        Ok(with_tail_names(self.inner.tag_names().await?, &tail, |b| b.tags.keys().map(String::as_str).collect()))
    }
    async fn tag_values(&self) -> Result<Vec<String>> {
        let tail = self.tail_snapshot();
        Ok(with_tail_names(self.inner.tag_values().await?, &tail, |b| b.tags.values().map(String::as_str).collect()))
    }
    async fn series(&self, metric: &str, filter: &TagFilter, start: Timestamp, end: Timestamp) -> Result<Vec<Tags>> {
        let tail = self.tail_snapshot();
        let mut out = self.inner.series(metric, filter, start, end).await?;
        if tail.is_empty() {
            return Ok(out);
        }
        out.extend(tail_series(&tail, metric, start, end, filter).into_keys());
        out.sort();
        out.dedup();
        Ok(out)
    }
}

#[async_trait]
impl<S: Storage + 'static> PointStore for BufferedStore<S> {
    async fn write(&self, batches: Vec<WriteBatch>) -> Result<()> {
        if batches.is_empty() {
            return Ok(());
        }
        let lsn = self.wal.append(codec::encode(&batches)).await.map_err(wal_error)?;
        {
            let mut t = self.tail.lock().unwrap_or_else(|e| e.into_inner());
            if lsn > *self.state.flushed.borrow() {
                t.insert(lsn, Arc::new(batches), self.cfg.tail_max_points);
            }
        }
        if let Some(r) = self.replication.get() {
            r.wait(&self.wal, lsn).await;
        }
        Ok(())
    }

    async fn scan(
        &self,
        metric: &str,
        start: Timestamp,
        end: Timestamp,
        filter: &TagFilter,
    ) -> Result<Vec<SeriesData>> {
        self.scan_with(metric, start, end, filter, ScanOptions::default()).await
    }

    async fn scan_with(
        &self,
        metric: &str,
        start: Timestamp,
        end: Timestamp,
        filter: &TagFilter,
        opts: ScanOptions,
    ) -> Result<Vec<SeriesData>> {
        // The tail first: a record flushed while the backend is read is
        // then in one of the two answers (or both), never in neither.
        let tail = self.tail_snapshot();
        let out = match self.inner.scan_with(metric, start, end, filter, opts).await {
            Ok(out) => out,
            // The backend is down (cannot be reached): answer with what the
            // log still holds, marked partial, rather than nothing. With the
            // tail turned off there is nothing to give, so the error stands.
            // A reachable backend that times out or fails the read is not
            // down: that error stands too (HTTP 504 / 5xx), never a partial.
            Err(Error::Unavailable(e)) if self.cfg.tail_max_points > 0 => {
                tracing::warn!(metric, "storage unavailable, answering from the write-ahead log only: {e}");
                crate::partial::mark();
                Vec::new()
            }
            Err(e) => return Err(e),
        };
        if tail.is_empty() {
            return Ok(out);
        }
        Ok(merge_tail(out, tail_series(&tail, metric, start, end, filter)))
    }

    async fn scan_stream<'a>(
        &'a self,
        metric: &str,
        start: Timestamp,
        end: Timestamp,
        filter: &TagFilter,
        opts: ScanOptions,
    ) -> Result<Option<Vec<SeriesStream<'a>>>> {
        // The tail first, as in `scan_with`. An unavailable backend stays an
        // error here: the caller asks `scan_with`, which answers partially.
        let tail = self.tail_snapshot();
        let Some(streams) = self.inner.scan_stream(metric, start, end, filter, opts).await? else { return Ok(None) };
        let tail = tail_series(&tail, metric, start, end, filter);
        if tail.is_empty() {
            return Ok(Some(streams));
        }
        let tail = tail.into_iter().map(|(tags, points)| (tags, points.into_values().collect())).collect();
        Ok(Some(overlay_streams(streams, tail, Wins::Added)))
    }

    async fn delete_range(&self, metric: &str, start: Timestamp, end: Timestamp, filter: &TagFilter) -> Result<()> {
        self.settle(start, end).await?;
        self.inner.delete_range(metric, start, end, filter).await
    }

    async fn delete_metric(&self, metric: &str) -> Result<()> {
        self.settle(Timestamp::MIN, Timestamp::MAX).await?;
        self.inner.delete_metric(metric).await
    }

    async fn delete_series_ranges(&self, metric: &str, tags: &Tags, ranges: &[(Timestamp, Timestamp)]) -> Result<()> {
        let from = ranges.iter().map(|r| r.0).min().unwrap_or(Timestamp::MAX);
        let to = ranges.iter().map(|r| r.1).max().unwrap_or(Timestamp::MIN);
        self.settle(from, to).await?;
        self.inner.delete_series_ranges(metric, tags, ranges).await
    }
}

#[async_trait]
impl<S: Storage + 'static> MetaStore for BufferedStore<S> {
    async fn health(&self) -> Result<()> {
        self.inner.health().await
    }

    async fn try_lease(&self, name: &str, holder: &str, ttl: Duration) -> Result<bool> {
        self.inner.try_lease(name, holder, ttl).await
    }

    async fn topology(&self) -> Result<Option<crate::StorageTopology>> {
        self.inner.topology().await
    }

    async fn set_copies(&self, copies: u32) -> Result<Vec<String>> {
        self.inner.set_copies(copies).await
    }

    async fn boots(&self) -> Result<Option<std::collections::BTreeMap<String, Option<i64>>>> {
        self.inner.boots().await
    }

    fn forget_written(&self) {
        self.inner.forget_written();
    }

    async fn status(&self) -> Vec<String> {
        let mut v = self.inner.status().await;
        if let Some(r) = self.replication_stats() {
            v.push(match (&r.peer, r.peer_ok) {
                (None, _) => "WAL replication: no peer (no other node)".to_string(),
                (Some(p), true) => format!(
                    "WAL replication: OK (peer {p}, lag {} records)",
                    self.wal.head().saturating_sub(r.replicated_lsn)
                ),
                (Some(p), false) => format!(
                    "WAL replication: FAILING (peer {p}{})",
                    r.last_error.map(|e| format!(", last error: {e}")).unwrap_or_default()
                ),
            });
        }
        let s = self.stats();
        v.push(format!(
            "WAL: {} (backlog {} records, {} bytes on disk, {} dead-letter records{})",
            if s.backend_ok { "OK" } else { "BUFFERING" },
            s.head_lsn.saturating_sub(s.flushed_lsn),
            s.wal_bytes,
            s.dead_letter_records,
            s.last_error.filter(|_| !s.backend_ok).map(|e| format!(", last error: {e}")).unwrap_or_default()
        ));
        v
    }

    fn metrics(&self) -> Vec<crate::Metric> {
        let s = self.stats();
        let m = |name, help, counter, value: u64| crate::Metric { name, help, counter, value: value as f64 };
        let mut v = self.inner.metrics();
        v.extend([
            m(
                "kairox_wal_backlog_records",
                "WAL records not yet written to the backend",
                false,
                s.head_lsn.saturating_sub(s.flushed_lsn),
            ),
            m("kairox_wal_bytes", "WAL size on disk", false, s.wal_bytes),
            m(
                "kairox_wal_kept_bytes",
                "WAL bytes kept for a while after the backend confirmed them",
                false,
                s.kept_bytes,
            ),
            m(
                "kairox_wal_rewritten_records_total",
                "WAL records written again because a storage node restarted",
                true,
                s.rewritten_records,
            ),
            m("kairox_backend_up", "1 when the backend accepts writes", false, u64::from(s.backend_ok)),
            m("kairox_flushed_points_total", "Points written from the WAL to the backend", true, s.flushed_points),
            m(
                "kairox_dead_letter_records_total",
                "WAL records moved to the dead-letter directory",
                true,
                s.dead_letter_records,
            ),
        ]);
        let (tail_points, tail_complete) = self.tail_stats();
        v.extend([
            m("kairox_wal_tail_points", "Unflushed points held in memory for queries", false, tail_points as u64),
            m(
                "kairox_wal_tail_complete",
                "1 when queries see every unflushed point (the tail fits in memory)",
                false,
                u64::from(tail_complete),
            ),
        ]);
        if let Some(r) = self.replication_stats() {
            v.extend([
                m(
                    "kairox_wal_replication_lag_records",
                    "WAL records not yet copied to the peer node",
                    false,
                    s.head_lsn.saturating_sub(r.replicated_lsn.max(s.flushed_lsn)),
                ),
                m("kairox_wal_replication_up", "1 when the peer node holds the WAL copy", false, u64::from(r.peer_ok)),
                m("kairox_wal_replicated_bytes_total", "WAL bytes copied to the peer node", true, r.sent_bytes),
                m("kairox_wal_replicated_records_total", "WAL records copied to the peer node", true, r.sent_records),
                m("kairox_wal_replication_errors_total", "Failed copies to the peer node", true, r.errors),
                m(
                    "kairox_wal_replication_timeouts_total",
                    "Writes acknowledged without the peer's copy because it was too slow",
                    true,
                    r.timeouts,
                ),
            ]);
        }
        v
    }
}

#[async_trait]
impl<S: Storage + 'static> ServiceKeyStore for BufferedStore<S> {
    // Metadata is small and rarely written: straight to the backend.
    async fn meta_service_keys(&self, service: &str) -> Result<Vec<String>> {
        self.inner.meta_service_keys(service).await
    }

    async fn meta_keys(&self, service: &str, service_key: &str) -> Result<Vec<String>> {
        self.inner.meta_keys(service, service_key).await
    }

    async fn meta_get(&self, service: &str, service_key: &str, key: &str) -> Result<Option<String>> {
        self.inner.meta_get(service, service_key, key).await
    }

    async fn meta_put(&self, service: &str, service_key: &str, key: &str, value: &str) -> Result<()> {
        self.inner.meta_put(service, service_key, key, value).await
    }

    async fn meta_delete(&self, service: &str, service_key: &str, key: &str) -> Result<()> {
        self.inner.meta_delete(service, service_key, key).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::MemoryStore;
    use kairox_core::Value;

    /// A backend that can be switched off to simulate Cassandra going down.
    struct Flaky {
        inner: MemoryStore,
        up: AtomicBool,
        /// Reject batches containing this timestamp while healthy.
        poison_ts: Option<i64>,
    }

    #[async_trait]
    impl SeriesIndex for Flaky {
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
    impl PointStore for Flaky {
        async fn write(&self, b: Vec<WriteBatch>) -> Result<()> {
            if !self.up.load(Ordering::SeqCst) {
                return Err(Error::Unavailable("down".into()));
            }
            if b.iter().any(|w| w.points.iter().any(|p| Some(p.ts) == self.poison_ts)) {
                return Err(Error::Storage("rejected".into()));
            }
            self.inner.write(b).await
        }
        async fn scan(&self, m: &str, s: Timestamp, e: Timestamp, f: &TagFilter) -> Result<Vec<SeriesData>> {
            self.inner.scan(m, s, e, f).await
        }
        async fn scan_stream<'a>(
            &'a self,
            m: &str,
            s: Timestamp,
            e: Timestamp,
            f: &TagFilter,
            o: ScanOptions,
        ) -> Result<Option<Vec<SeriesStream<'a>>>> {
            self.inner.scan_stream(m, s, e, f, o).await
        }
        async fn delete_range(&self, m: &str, s: Timestamp, e: Timestamp, f: &TagFilter) -> Result<()> {
            self.inner.delete_range(m, s, e, f).await
        }
        async fn delete_metric(&self, m: &str) -> Result<()> {
            self.inner.delete_metric(m).await
        }
    }

    #[async_trait]
    impl MetaStore for Flaky {
        async fn health(&self) -> Result<()> {
            if self.up.load(Ordering::SeqCst) { Ok(()) } else { Err(Error::Unavailable("down".into())) }
        }
    }

    impl ServiceKeyStore for Flaky {}

    /// Times out (Unavailable) on the first `busy` writes while its health check passes.
    struct Busy {
        inner: MemoryStore,
        busy: AtomicU64,
    }

    #[async_trait]
    impl SeriesIndex for Busy {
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
    impl MetaStore for Busy {
        async fn health(&self) -> Result<()> {
            Ok(())
        }
    }

    impl ServiceKeyStore for Busy {}

    #[async_trait]
    impl PointStore for Busy {
        async fn write(&self, b: Vec<WriteBatch>) -> Result<()> {
            if self.busy.load(Ordering::SeqCst) > 0 {
                self.busy.fetch_sub(1, Ordering::SeqCst);
                return Err(Error::Unavailable("client timeout".into()));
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

    /// Counts writes in flight and holds each one for a while, like a
    /// Cassandra round trip under load.
    struct Slow {
        inner: MemoryStore,
        now: AtomicU64,
        peak: AtomicU64,
    }

    #[async_trait]
    impl SeriesIndex for Slow {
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
    impl MetaStore for Slow {
        async fn health(&self) -> Result<()> {
            Ok(())
        }
    }

    impl ServiceKeyStore for Slow {}

    #[async_trait]
    impl PointStore for Slow {
        async fn write(&self, b: Vec<WriteBatch>) -> Result<()> {
            let n = self.now.fetch_add(1, Ordering::SeqCst) + 1;
            self.peak.fetch_max(n, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(50)).await;
            self.now.fetch_sub(1, Ordering::SeqCst);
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

    /// Refuses the second write once, as a storage node that is just back may.
    struct FailsOnce {
        inner: MemoryStore,
        writes: AtomicU64,
    }

    #[async_trait]
    impl SeriesIndex for FailsOnce {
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
    impl MetaStore for FailsOnce {
        async fn health(&self) -> Result<()> {
            Ok(())
        }
    }

    impl ServiceKeyStore for FailsOnce {}

    #[async_trait]
    impl PointStore for FailsOnce {
        async fn write(&self, b: Vec<WriteBatch>) -> Result<()> {
            // The first write is slow, so the next two records wait together.
            // The second write is refused once and tried again.
            match self.writes.fetch_add(1, Ordering::SeqCst) {
                0 => tokio::time::sleep(Duration::from_millis(300)).await,
                1 => return Err(Error::Busy("just back".into())),
                _ => {}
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

    /// Everything-together test: after an outage, a value sent earlier could
    /// replace its correction, because its chunk was tried again later.
    async fn newest_value_after_a_retry(depth: usize) -> Vec<Value> {
        let dir = tempfile::tempdir().unwrap();
        let backend = Arc::new(FailsOnce { inner: MemoryStore::new(), writes: AtomicU64::new(0) });
        let cfg = BufferConfig {
            max_batch_points: 1,
            flush_concurrency: depth,
            tail_max_points: 0,
            ..BufferConfig::new(WalConfig::new(dir.path()))
        };
        let store = BufferedStore::open(backend.clone(), cfg).unwrap();
        for value in [0i64, 1, 2] {
            let points = (0..6_000i64)
                .map(|t| kairox_core::Point::new(t, Value::Long(t % 7 * 1_000_003 * 10 + value)))
                .collect();
            store
                .write(vec![WriteBatch { name: "m".into(), tags: [("h".to_string(), "1".to_string())].into(), points }])
                .await
                .unwrap();
        }
        store.flush(Duration::from_secs(60)).await.unwrap();
        let r = backend.scan("m", 0, i64::MAX, &TagFilter::all()).await.unwrap();
        let mut v: Vec<Value> = r[0].points.iter().map(|p| Value::Long(p.value.as_f64() as i64 % 10)).collect();
        v.dedup();
        v
    }

    #[test]
    fn times_in_common() {
        assert!(shares_a_time(&[1, 5, 9], &[2, 3, 9]));
        assert!(!shares_a_time(&[1, 5, 9], &[2, 6, 10]));
        assert!(!shares_a_time(&[], &[1]));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn newest_value_wins_one_chunk_at_a_time() {
        assert_eq!(newest_value_after_a_retry(1).await, vec![Value::Long(2)]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn newest_value_wins_with_several_chunks_at_once() {
        assert_eq!(newest_value_after_a_retry(8).await, vec![Value::Long(2)]);
    }

    /// Gate finding: catching up after the 280k load took 40 min because the
    /// log went to Cassandra one chunk at a time. Chunks now overlap, are all
    /// stored, and the log is acked to the end.
    async fn backlog_with(depth: usize) -> (u64, usize, BufferStats) {
        let dir = tempfile::tempdir().unwrap();
        let backend = Arc::new(Slow { inner: MemoryStore::new(), now: AtomicU64::new(0), peak: AtomicU64::new(0) });
        let cfg = BufferConfig {
            max_batch_points: 1,
            flush_concurrency: depth,
            tail_max_points: 0,
            ..BufferConfig::new(WalConfig::new(dir.path()))
        };
        let store = BufferedStore::open(backend.clone(), cfg).unwrap();
        // Records bigger than one read chunk (64 KiB), so each is its own chunk.
        let writes = (0..24i64).map(|i| {
            let points = (0..6_000i64).map(|j| kairox_core::Point::new(i * 10_000 + j, Value::Long(j))).collect();
            store.write(vec![WriteBatch {
                name: "m".into(),
                tags: [("h".to_string(), "1".to_string())].into(),
                points,
            }])
        });
        futures::future::try_join_all(writes).await.unwrap();
        store.flush(Duration::from_secs(60)).await.unwrap();
        (backend.peak.load(Ordering::SeqCst), count(&store).await, store.stats())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn backlog_flushes_several_chunks_at_once() {
        let (peak, n, st) = backlog_with(DEFAULT_FLUSH_CONCURRENCY).await;
        assert!(peak > 1, "chunks overlapped: peak {peak}");
        assert!(peak <= DEFAULT_FLUSH_CONCURRENCY as u64, "peak {peak}");
        assert_eq!(n, 24 * 6_000);
        assert_eq!(st.flushed_lsn, st.head_lsn, "{st:?}");
        assert_eq!(st.flushed_points, 24 * 6_000);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn flush_concurrency_one_writes_one_chunk_at_a_time() {
        let (peak, n, st) = backlog_with(1).await;
        assert_eq!(peak, 1);
        assert_eq!(n, 24 * 6_000);
        assert_eq!(st.flushed_lsn, st.head_lsn, "{st:?}");
    }

    /// Gate finding: an overloaded Cassandra timed out while healthy and batches
    /// went to the dead-letter directory. Timeouts must only ever delay a batch.
    #[tokio::test(flavor = "multi_thread")]
    async fn busy_backend_never_dead_letters() {
        let dir = tempfile::tempdir().unwrap();
        let backend = Arc::new(Busy { inner: MemoryStore::new(), busy: AtomicU64::new(POISON_ATTEMPTS as u64 + 2) });
        let store = BufferedStore::open(backend.clone(), BufferConfig::new(WalConfig::new(dir.path()))).unwrap();
        store.write(vec![wb(1)]).await.unwrap();
        store.write(vec![wb(2)]).await.unwrap();
        store.flush(Duration::from_secs(60)).await.unwrap();
        let st = store.stats();
        assert_eq!(st.dead_letter_records, 0, "{st:?}");
        assert_eq!(count(&store).await, 2);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn poison_batch_goes_to_dead_letter() {
        let dir = tempfile::tempdir().unwrap();
        let backend = Arc::new(Flaky { inner: MemoryStore::new(), up: AtomicBool::new(true), poison_ts: Some(2) });
        let store = BufferedStore::open(backend.clone(), BufferConfig::new(WalConfig::new(dir.path()))).unwrap();
        store.write(vec![wb(1)]).await.unwrap();
        store.flush(Duration::from_secs(5)).await.unwrap();
        store.write(vec![wb(2)]).await.unwrap();
        store.write(vec![wb(3)]).await.unwrap();
        store.flush(Duration::from_secs(30)).await.unwrap();
        let st = store.stats();
        assert!(st.dead_letter_records >= 1, "{st:?}");
        assert_eq!(st.flushed_lsn, st.head_lsn, "ingestion continued");
        let files: Vec<_> = std::fs::read_dir(dir.path().join("dead-letter")).unwrap().collect();
        assert_eq!(files.len(), 1);
        // Point 3 got through unless it shared the poison batch.
        let n = count(&store).await;
        assert!(n == 2 || n == 1, "{n}");
    }

    fn wb(ts: i64) -> WriteBatch {
        WriteBatch {
            name: "m".into(),
            tags: [("h".to_string(), "1".to_string())].into(),
            points: vec![kairox_core::Point::new(ts, Value::Long(ts))],
        }
    }

    async fn count(s: &impl Storage) -> usize {
        s.scan("m", 0, i64::MAX, &TagFilter::all()).await.unwrap().first().map_or(0, |s| s.points.len())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn buffers_while_backend_is_down_then_replays() {
        let dir = tempfile::tempdir().unwrap();
        let backend = Arc::new(Flaky { inner: MemoryStore::new(), up: AtomicBool::new(true), poison_ts: None });
        let store = BufferedStore::open(backend.clone(), BufferConfig::new(WalConfig::new(dir.path()))).unwrap();
        store.write(vec![wb(1)]).await.unwrap();
        store.flush(Duration::from_secs(5)).await.unwrap();
        assert_eq!(count(&store).await, 1);

        backend.up.store(false, Ordering::SeqCst);
        for ts in 2..=100 {
            store.write(vec![wb(ts)]).await.expect("writes are accepted while the backend is down");
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!store.stats().backend_ok);
        assert_eq!(count(&backend.inner).await, 1, "nothing reached the backend");
        assert_eq!(count(&store).await, 100, "queries see the unflushed tail");

        backend.up.store(true, Ordering::SeqCst);
        store.flush(Duration::from_secs(30)).await.unwrap();
        assert_eq!(count(&store).await, 100, "backlog replayed");
        let st = store.stats();
        assert!(st.backend_ok);
        assert_eq!(st.flushed_lsn, st.head_lsn);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn replays_after_restart() {
        let dir = tempfile::tempdir().unwrap();
        let backend = Arc::new(Flaky { inner: MemoryStore::new(), up: AtomicBool::new(false), poison_ts: None });
        {
            let store = BufferedStore::open(backend.clone(), BufferConfig::new(WalConfig::new(dir.path()))).unwrap();
            for ts in 1..=10 {
                store.write(vec![wb(ts)]).await.unwrap();
            }
        } // "crash" with the backend down
        backend.up.store(true, Ordering::SeqCst);
        let store = BufferedStore::open(backend.clone(), BufferConfig::new(WalConfig::new(dir.path()))).unwrap();
        store.flush(Duration::from_secs(10)).await.unwrap();
        assert_eq!(count(&store).await, 10);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn full_wal_returns_unavailable() {
        let dir = tempfile::tempdir().unwrap();
        let backend = Arc::new(Flaky { inner: MemoryStore::new(), up: AtomicBool::new(false), poison_ts: None });
        let cfg = BufferConfig::new(WalConfig { max_bytes: 2_000, ..WalConfig::new(dir.path()) });
        let store = BufferedStore::open(backend, cfg).unwrap();
        let mut err = None;
        for ts in 0..1000 {
            if let Err(e) = store.write(vec![wb(ts)]).await {
                err = Some(e);
                break;
            }
        }
        assert!(matches!(err, Some(Error::Unavailable(_))), "{err:?}");
    }

    /// A peer in memory: keeps every record it is sent, can be switched off.
    #[derive(Default)]
    struct FakePeer {
        peer: Mutex<Option<String>>,
        up: AtomicBool,
        got: Mutex<std::collections::BTreeMap<(String, u64), Vec<u8>>>,
        flushed: AtomicU64,
    }

    #[async_trait]
    impl ReplicaSink for FakePeer {
        fn peer(&self) -> Option<String> {
            self.peer.lock().unwrap().clone()
        }
        async fn send(&self, peer: &str, records: &[(u64, Vec<u8>)], flushed: u64) -> Result<()> {
            if !self.up.load(Ordering::SeqCst) {
                return Err(Error::Unavailable("peer down".into()));
            }
            let mut g = self.got.lock().unwrap();
            for (lsn, r) in records {
                g.insert((peer.to_string(), *lsn), r.clone());
            }
            self.flushed.fetch_max(flushed, Ordering::SeqCst);
            Ok(())
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn replication_copies_before_ack_and_resends_to_a_new_peer() {
        let dir = tempfile::tempdir().unwrap();
        // Cassandra down: nothing is flushed, so every record must be copied.
        let backend = Arc::new(Flaky { inner: MemoryStore::new(), up: AtomicBool::new(false), poison_ts: None });
        let store = BufferedStore::open(backend, BufferConfig::new(WalConfig::new(dir.path()))).unwrap();
        let peer = Arc::new(FakePeer { up: AtomicBool::new(true), ..Default::default() });
        *peer.peer.lock().unwrap() = Some("b".into());
        store.start_replication(peer.clone(), ReplicationConfig::default());
        // The first write may go before the peer has answered once.
        store.write(vec![wb(1)]).await.unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        for ts in 2..=20 {
            store.write(vec![wb(ts)]).await.unwrap();
            // Acknowledged: the peer has it already.
            let lsn = store.wal().head();
            assert!(peer.got.lock().unwrap().contains_key(&("b".to_string(), lsn)), "lsn {lsn} not on the peer");
        }
        // A new peer gets every unflushed record, old ones included.
        *peer.peer.lock().unwrap() = Some("c".into());
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let on_c = peer.got.lock().unwrap().keys().filter(|(p, _)| p == "c").count();
        assert_eq!(on_c, 20);
        let st = store.replication_stats().unwrap();
        assert!(st.peer_ok && st.peer.as_deref() == Some("c"), "{st:?}");

        // Peer gone: writes wait once (the timeout), then go on locally.
        peer.up.store(false, Ordering::SeqCst);
        let t = Instant::now();
        for ts in 21..=25 {
            store.write(vec![wb(ts)]).await.unwrap();
        }
        assert!(t.elapsed() < Duration::from_secs(4), "{:?}", t.elapsed());
        assert!(!store.replication_stats().unwrap().peer_ok);
        // It comes back and catches up.
        peer.up.store(true, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_secs(3)).await;
        let on_c = peer.got.lock().unwrap().keys().filter(|(p, _)| p == "c").count();
        assert_eq!(on_c, 25);
        assert!(store.metrics().iter().any(|m| m.name == "kairox_wal_replication_lag_records" && m.value == 0.0));
    }

    fn pt(ts: i64, v: i64, host: &str) -> WriteBatch {
        WriteBatch {
            name: "m".into(),
            tags: [("h".to_string(), host.to_string())].into(),
            points: vec![kairox_core::Point::new(ts, Value::Long(v))],
        }
    }

    async fn values(s: &impl Storage, filter: &TagFilter, start: i64, end: i64) -> Vec<(String, i64, i64)> {
        let mut out = vec![];
        for sd in s.scan("m", start, end, filter).await.unwrap() {
            let mut last = i64::MIN;
            for p in sd.points {
                assert!(p.ts > last, "sorted, no duplicates");
                last = p.ts;
                let Value::Long(v) = p.value else { panic!() };
                out.push((sd.tags["h"].clone(), p.ts, v));
            }
        }
        out
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn queries_merge_the_unflushed_tail() {
        let dir = tempfile::tempdir().unwrap();
        let backend = Arc::new(Flaky { inner: MemoryStore::new(), up: AtomicBool::new(true), poison_ts: None });
        let store = BufferedStore::open(backend.clone(), BufferConfig::new(WalConfig::new(dir.path()))).unwrap();
        store.write(vec![pt(1, 10, "a"), pt(2, 20, "a"), pt(5, 50, "a")]).await.unwrap();
        store.flush(Duration::from_secs(5)).await.unwrap();
        assert_eq!(store.tail_stats(), (0, true), "flushed records leave the tail");

        // Cassandra behind: new points and an overwrite wait in the log.
        backend.up.store(false, Ordering::SeqCst);
        store.write(vec![pt(2, 21, "a"), pt(3, 30, "a"), pt(4, 40, "b")]).await.unwrap();
        store.write(vec![pt(3, 31, "a")]).await.unwrap();
        store.write(vec![WriteBatch { name: "other".into(), ..pt(9, 9, "c") }]).await.unwrap();
        let all = TagFilter::all();
        let want = vec![
            ("a".to_string(), 1, 10),
            ("a".to_string(), 2, 21),
            ("a".to_string(), 3, 31),
            ("a".to_string(), 5, 50),
            ("b".to_string(), 4, 40),
        ];
        assert_eq!(values(&store, &all, 0, 100).await, want);
        assert_eq!(values(&store, &all.clone().with("h", &["b"]), 0, 100).await, vec![("b".into(), 4, 40)]);
        assert_eq!(values(&store, &all, 3, 4).await, vec![("a".into(), 3, 31), ("b".into(), 4, 40)]);
        assert_eq!(store.metric_names().await.unwrap(), vec!["m", "other"]);
        assert!(store.tag_values().await.unwrap().contains(&"c".to_string()));
        assert_eq!(store.series("m", &all, 4, 4).await.unwrap().len(), 1, "b, from the tail");
        assert_eq!(store.series("m", &all, 0, 100).await.unwrap().len(), 2);
        assert_eq!(store.tail_stats(), (5, true));

        // Flushed: the same answer, each point once.
        backend.up.store(true, Ordering::SeqCst);
        store.flush(Duration::from_secs(30)).await.unwrap();
        assert_eq!(store.tail_stats().0, 0);
        assert_eq!(values(&store, &all, 0, 100).await, want);
    }

    /// A backend whose reads fail (Cassandra down), writes too.
    struct Down;

    #[async_trait]
    impl SeriesIndex for Down {
        async fn metric_names(&self) -> Result<Vec<String>> {
            Err(Error::Unavailable("down".into()))
        }
        async fn tag_names(&self) -> Result<Vec<String>> {
            Err(Error::Unavailable("down".into()))
        }
        async fn tag_values(&self) -> Result<Vec<String>> {
            Err(Error::Unavailable("down".into()))
        }
        async fn series(&self, _: &str, _: &TagFilter, _: Timestamp, _: Timestamp) -> Result<Vec<Tags>> {
            Err(Error::Unavailable("down".into()))
        }
    }

    #[async_trait]
    impl MetaStore for Down {
        async fn health(&self) -> Result<()> {
            Err(Error::Unavailable("down".into()))
        }
    }

    impl ServiceKeyStore for Down {}

    #[async_trait]
    impl PointStore for Down {
        async fn write(&self, _: Vec<WriteBatch>) -> Result<()> {
            Err(Error::Unavailable("down".into()))
        }
        async fn scan(&self, _: &str, _: Timestamp, _: Timestamp, _: &TagFilter) -> Result<Vec<SeriesData>> {
            Err(Error::Unavailable("down".into()))
        }
        async fn delete_range(&self, _: &str, _: Timestamp, _: Timestamp, _: &TagFilter) -> Result<()> {
            Err(Error::Unavailable("down".into()))
        }
        async fn delete_metric(&self, _: &str) -> Result<()> {
            Err(Error::Unavailable("down".into()))
        }
    }

    /// Field report: queries failed with 503 while Cassandra was down,
    /// although the log held the points. They come from the log, marked partial.
    #[tokio::test(flavor = "multi_thread")]
    async fn backend_down_answers_from_the_tail_marked_partial() {
        let dir = tempfile::tempdir().unwrap();
        let store = BufferedStore::open(Arc::new(Down), BufferConfig::new(WalConfig::new(dir.path()))).unwrap();
        store.write(vec![pt(1, 10, "a"), pt(2, 20, "b")]).await.unwrap();
        let (got, partial) = crate::partial::scope(values(&store, &TagFilter::all(), 0, 100)).await;
        assert_eq!(got, vec![("a".into(), 1, 10), ("b".into(), 2, 20)]);
        assert!(partial, "the answer is marked partial");
        let (_, partial) = crate::partial::scope(async {}).await;
        assert!(!partial);

        // With the tail turned off there is nothing to give: the error stands.
        let dir = tempfile::tempdir().unwrap();
        let cfg = BufferConfig { tail_max_points: 0, ..BufferConfig::new(WalConfig::new(dir.path())) };
        let store = BufferedStore::open(Arc::new(Down), cfg).unwrap();
        store.write(vec![pt(1, 10, "a")]).await.unwrap();
        let r = store.scan("m", 0, 100, &TagFilter::all()).await;
        assert!(matches!(r, Err(Error::Unavailable(_))), "{r:?}");
    }

    /// A reachable backend whose reads time out or fail (not down).
    struct SlowReads(bool);

    #[async_trait]
    impl SeriesIndex for SlowReads {
        async fn metric_names(&self) -> Result<Vec<String>> {
            Ok(vec![])
        }
        async fn tag_names(&self) -> Result<Vec<String>> {
            Ok(vec![])
        }
        async fn tag_values(&self) -> Result<Vec<String>> {
            Ok(vec![])
        }
        async fn series(&self, _: &str, _: &TagFilter, _: Timestamp, _: Timestamp) -> Result<Vec<Tags>> {
            Ok(vec![])
        }
    }

    #[async_trait]
    impl MetaStore for SlowReads {
        async fn health(&self) -> Result<()> {
            Ok(())
        }
    }

    impl ServiceKeyStore for SlowReads {}

    #[async_trait]
    impl PointStore for SlowReads {
        async fn write(&self, _: Vec<WriteBatch>) -> Result<()> {
            Err(Error::Busy("overloaded".into()))
        }
        async fn scan(&self, _: &str, _: Timestamp, _: Timestamp, _: &TagFilter) -> Result<Vec<SeriesData>> {
            if self.0 { Err(Error::Timeout("read timeout".into())) } else { Err(Error::Storage("read failure".into())) }
        }
        async fn delete_range(&self, _: &str, _: Timestamp, _: Timestamp, _: &TagFilter) -> Result<()> {
            Ok(())
        }
        async fn delete_metric(&self, _: &str) -> Result<()> {
            Ok(())
        }
    }

    /// Run-2 field report: a query timing out on a reachable Cassandra was
    /// answered from the log alone, marked partial. Only an outage does that;
    /// a timeout or read failure stays an error, and the read is not partial.
    #[tokio::test(flavor = "multi_thread")]
    async fn read_timeout_or_failure_is_an_error_not_partial() {
        for timeout in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let store =
                BufferedStore::open(Arc::new(SlowReads(timeout)), BufferConfig::new(WalConfig::new(dir.path())))
                    .unwrap();
            store.write(vec![pt(1, 10, "a")]).await.unwrap();
            let (r, partial) = crate::partial::scope(store.scan("m", 0, 100, &TagFilter::all())).await;
            assert!(!partial);
            if timeout {
                assert!(matches!(r, Err(Error::Timeout(_))), "{r:?}");
            } else {
                assert!(matches!(r, Err(Error::Storage(_))), "{r:?}");
            }
        }
    }

    #[tokio::test]
    async fn streams_match_scans_with_an_unflushed_tail() {
        let dir = tempfile::tempdir().unwrap();
        let backend = Arc::new(Flaky { inner: MemoryStore::new(), up: AtomicBool::new(true), poison_ts: None });
        let store = BufferedStore::open(backend.clone(), BufferConfig::new(WalConfig::new(dir.path()))).unwrap();
        store.write((0..5).map(|t| pt(t * 10, t, "a")).collect()).await.unwrap();
        store.flush(Duration::from_secs(5)).await.unwrap();
        // Now the backend takes no writes but still reads.
        backend.up.store(false, Ordering::SeqCst);
        store.write(vec![pt(20, 99, "a"), pt(25, 98, "a"), pt(70, 97, "a"), pt(5, 1, "b")]).await.unwrap();
        let all = TagFilter::all();
        let want = store.scan("m", 0, 100, &all).await.unwrap();
        assert_eq!(want.iter().map(|s| s.points.len()).collect::<Vec<_>>(), [7, 1]);
        let streams = store.scan_stream("m", 0, 100, &all, ScanOptions::default()).await.unwrap().expect("streams");
        let mut got = Vec::new();
        for s in streams {
            let chunks: Vec<_> = futures::TryStreamExt::try_collect::<Vec<_>>(s.chunks).await.unwrap();
            let points = chunks.into_iter().flatten().flat_map(crate::stream::Chunk::into_points).collect();
            got.push(SeriesData { tags: s.tags, points });
        }
        assert_eq!(got, want);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn tail_limit_and_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let backend = Arc::new(Flaky { inner: MemoryStore::new(), up: AtomicBool::new(false), poison_ts: None });
        let cfg = BufferConfig { tail_max_points: 3, ..BufferConfig::new(WalConfig::new(dir.path())) };
        {
            let store = BufferedStore::open(backend.clone(), cfg.clone()).unwrap();
            for ts in 1..=5 {
                store.write(vec![pt(ts, ts, "a")]).await.unwrap();
            }
            assert_eq!(store.tail_stats(), (3, false), "the oldest left memory");
            assert_eq!(values(&store, &TagFilter::all(), 0, 10).await.len(), 3);
        }
        // After a restart the unflushed records are read back into the tail.
        let store = BufferedStore::open(backend.clone(), BufferConfig { tail_max_points: 100, ..cfg }).unwrap();
        assert_eq!(store.tail_stats(), (5, true));
        assert_eq!(values(&store, &TagFilter::all(), 0, 10).await.len(), 5);
        backend.up.store(true, Ordering::SeqCst);
        store.flush(Duration::from_secs(30)).await.unwrap();
        assert_eq!(values(&store, &TagFilter::all(), 0, 10).await.len(), 5);
        assert_eq!(store.tail_stats(), (0, true));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn delete_waits_for_buffered_writes() {
        let dir = tempfile::tempdir().unwrap();
        let backend = Arc::new(Flaky { inner: MemoryStore::new(), up: AtomicBool::new(true), poison_ts: None });
        let store = BufferedStore::open(backend, BufferConfig::new(WalConfig::new(dir.path()))).unwrap();
        for ts in 1..=50 {
            store.write(vec![wb(ts)]).await.unwrap();
        }
        store.delete_metric("m").await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(count(&store).await, 0, "no buffered write resurrected the metric");
    }

    /// Loses what was written since `safe` when it crashes, like Cassandra
    /// before its commit log is on disk.
    struct Forgetful {
        inner: Mutex<Arc<MemoryStore>>,
        safe: Mutex<Vec<Vec<WriteBatch>>>,
        recent: Mutex<Vec<Vec<WriteBatch>>>,
        boot: AtomicU64,
        up: AtomicBool,
        forgot: AtomicU64,
    }

    impl Forgetful {
        fn new() -> Arc<Self> {
            Arc::new(Forgetful {
                inner: Mutex::new(Arc::new(MemoryStore::new())),
                safe: Mutex::default(),
                recent: Mutex::default(),
                boot: AtomicU64::new(1),
                up: AtomicBool::new(true),
                forgot: AtomicU64::new(0),
            })
        }
        fn db(&self) -> Arc<MemoryStore> {
            self.inner.lock().unwrap().clone()
        }
        /// Everything written so far is on disk.
        fn sync(&self) {
            self.safe.lock().unwrap().append(&mut self.recent.lock().unwrap());
        }
        /// Lose what is not on disk, and start again.
        async fn crash(&self) {
            let db = Arc::new(MemoryStore::new());
            self.recent.lock().unwrap().clear();
            let safe = self.safe.lock().unwrap().clone();
            for b in safe {
                db.write(b).await.unwrap();
            }
            *self.inner.lock().unwrap() = db;
            self.boot.fetch_add(1, Ordering::SeqCst);
        }
        async fn count(&self) -> usize {
            let got = self.db().scan("m", 0, i64::MAX, &TagFilter::default()).await.unwrap();
            got.iter().map(|s| s.points.len()).sum()
        }
    }

    #[async_trait]
    impl SeriesIndex for Forgetful {
        async fn metric_names(&self) -> Result<Vec<String>> {
            self.db().metric_names().await
        }
        async fn tag_names(&self) -> Result<Vec<String>> {
            self.db().tag_names().await
        }
        async fn tag_values(&self) -> Result<Vec<String>> {
            self.db().tag_values().await
        }
        async fn series(&self, m: &str, f: &TagFilter, s: Timestamp, e: Timestamp) -> Result<Vec<Tags>> {
            self.db().series(m, f, s, e).await
        }
    }

    #[async_trait]
    impl PointStore for Forgetful {
        async fn write(&self, b: Vec<WriteBatch>) -> Result<()> {
            if !self.up.load(Ordering::SeqCst) {
                return Err(Error::Unavailable("down".into()));
            }
            self.recent.lock().unwrap().push(b.clone());
            self.db().write(b).await
        }
        async fn scan(&self, m: &str, s: Timestamp, e: Timestamp, f: &TagFilter) -> Result<Vec<SeriesData>> {
            self.db().scan(m, s, e, f).await
        }
        async fn delete_range(&self, m: &str, s: Timestamp, e: Timestamp, f: &TagFilter) -> Result<()> {
            self.db().delete_range(m, s, e, f).await
        }
        async fn delete_metric(&self, m: &str) -> Result<()> {
            self.db().delete_metric(m).await
        }
    }

    #[async_trait]
    impl MetaStore for Forgetful {
        async fn health(&self) -> Result<()> {
            Ok(())
        }
        async fn boots(&self) -> Result<Option<std::collections::BTreeMap<String, Option<i64>>>> {
            let boot = self.up.load(Ordering::SeqCst).then(|| self.boot.load(Ordering::SeqCst) as i64);
            Ok(Some([("node".to_string(), boot)].into()))
        }
        fn forget_written(&self) {
            self.forgot.fetch_add(1, Ordering::SeqCst);
        }
    }

    impl ServiceKeyStore for Forgetful {}

    fn hold(dir: &std::path::Path, ms: u64) -> BufferConfig {
        BufferConfig { confirm_hold: Duration::from_millis(ms), ..BufferConfig::new(WalConfig::new(dir)) }
    }

    async fn until(what: &str, mut ok: impl AsyncFnMut() -> bool) {
        for _ in 0..500 {
            if ok().await {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("timed out: {what}");
    }

    fn one(ts: i64) -> Vec<WriteBatch> {
        vec![WriteBatch {
            name: "m".into(),
            tags: Tags::from([("a".to_string(), "b".to_string())]),
            points: vec![kairox_core::Point::new(ts, Value::Long(ts))],
        }]
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn confirmed_points_lost_in_a_crash_are_written_again() {
        let dir = tempfile::tempdir().unwrap();
        let db = Forgetful::new();
        let s = BufferedStore::open(db.clone(), hold(dir.path(), 60_000)).unwrap();
        for i in 1..=50 {
            s.write(one(i)).await.unwrap();
        }
        s.flush(Duration::from_secs(5)).await.unwrap();
        assert_eq!((db.count().await, s.wal().acked()), (50, 0), "confirmed, and still in the log");
        let forgot = db.forgot.load(Ordering::SeqCst);
        db.crash().await;
        assert_eq!(db.count().await, 0);
        until("written again", async || db.count().await == 50).await;
        assert!(db.forgot.load(Ordering::SeqCst) > forgot, "index entries are written again too");
        s.flush(Duration::from_secs(5)).await.unwrap();
        assert_eq!(s.stats().rewritten_records, 50);
        assert_eq!(s.tail_stats(), (0, true));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn queries_see_the_points_while_they_are_written_again() {
        let dir = tempfile::tempdir().unwrap();
        let db = Forgetful::new();
        let s = BufferedStore::open(db.clone(), hold(dir.path(), 60_000)).unwrap();
        for i in 1..=20 {
            s.write(one(i)).await.unwrap();
        }
        s.flush(Duration::from_secs(5)).await.unwrap();
        // Restarted, but not taking writes yet: only the log has the points.
        db.up.store(false, Ordering::SeqCst);
        db.crash().await;
        s.write(one(21)).await.unwrap();
        db.up.store(true, Ordering::SeqCst);
        until("all points back in queries", async || {
            let got = s.scan("m", 0, i64::MAX, &TagFilter::default()).await.unwrap();
            got.iter().map(|s| s.points.len()).sum::<usize>() == 21
        })
        .await;
        until("written again", async || db.count().await == 21).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn confirmed_records_leave_the_log_after_the_hold() {
        let dir = tempfile::tempdir().unwrap();
        let db = Forgetful::new();
        let s = BufferedStore::open(db.clone(), hold(dir.path(), 300)).unwrap();
        s.write(one(1)).await.unwrap();
        s.flush(Duration::from_secs(5)).await.unwrap();
        assert!(s.stats().kept_bytes > 0);
        // Not while the node is away: it may have lost them.
        db.up.store(false, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert_eq!(s.wal().acked(), 0);
        db.up.store(true, Ordering::SeqCst);
        until("dropped", async || s.wal().acked() == 1).await;
        assert_eq!(s.stats().kept_bytes, 0);
        db.sync();
        db.crash().await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!((db.count().await, s.stats().rewritten_records), (1, 0));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_restart_does_not_bring_deleted_points_back() {
        let dir = tempfile::tempdir().unwrap();
        let db = Forgetful::new();
        let s = BufferedStore::open(db.clone(), hold(dir.path(), 60_000)).unwrap();
        for i in 1..=10 {
            s.write(one(i)).await.unwrap();
            s.flush(Duration::from_secs(5)).await.unwrap();
        }
        s.delete_range("m", 100, 200, &TagFilter::default()).await.unwrap();
        assert_eq!(s.wal().acked(), 0, "a delete elsewhere leaves the log alone");
        s.delete_range("m", 1, 5, &TagFilter::default()).await.unwrap();
        assert_eq!((s.wal().acked(), db.count().await), (5, 5));
        // Restarted without losing anything: 6 to 10 are written again only.
        db.boot.fetch_add(1, Ordering::SeqCst);
        until("written again", async || s.stats().rewritten_records == 5).await;
        s.flush(Duration::from_secs(5)).await.unwrap();
        assert_eq!(db.count().await, 5);
        s.delete_metric("m").await.unwrap();
        assert_eq!(s.wal().acked(), 10);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_node_away_for_long_does_not_fill_the_log() {
        let dir = tempfile::tempdir().unwrap();
        let db = Forgetful::new();
        let mut cfg = hold(dir.path(), 60_000);
        cfg.wal.max_bytes = 4000;
        cfg.wal.segment_bytes = 200;
        let s = BufferedStore::open(db.clone(), cfg).unwrap();
        for i in 1..=500 {
            s.write(one(i)).await.unwrap();
            if i % 10 == 0 {
                s.flush(Duration::from_secs(5)).await.unwrap();
            }
        }
        assert_eq!(db.count().await, 500);
        until("room", async || s.stats().kept_bytes <= 1000).await;
    }
}
