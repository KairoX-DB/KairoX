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
//! A batch the backend keeps rejecting while its health check passes (bad
//! data, not an outage) is moved to `<wal dir>/dead-letter/` after
//! [`POISON_ATTEMPTS`] tries, so one bad record cannot stall ingestion.
//! Each file holds the raw log records (`u32` length + payload, the WAL
//! codec), for inspection or replay.
//!
//! Reads go straight to the backend, so points still in the log are not
//! visible yet (normally a few milliseconds; longer while the backend is
//! down). Deletes first wait until the log is flushed so a buffered write
//! cannot bring deleted data back.
//!
//! With [`BufferedStore::start_replication`] a second task tails the log
//! and copies every record to one other node ([`ReplicaSink`], ADR 0018).
//! In [`ReplicationAck::Peer`] mode a write is acknowledged only once the
//! copy is on the peer too (or after [`ReplicationConfig::timeout`], when
//! the peer is slow or gone: then writes go on with the local copy only
//! until the peer answers again).

use crate::{MetaStore, PointStore, ScanOptions, SeriesData, SeriesIndex, Storage, TagFilter};
use async_trait::async_trait;
use kairox_core::{Error, Result, Tags, Timestamp, WriteBatch};
use kairox_wal::{Wal, WalConfig, WalReader, codec};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::watch;
use tokio::task::JoinHandle;

/// Rejected writes (not [`Error::Unavailable`]), with the backend otherwise
/// healthy, before a batch is moved to the dead-letter directory.
pub const POISON_ATTEMPTS: u32 = 5;

#[derive(Debug, Clone)]
pub struct BufferConfig {
    pub wal: WalConfig,
    /// Most points sent to the backend in one call. Default 20,000.
    pub max_batch_points: usize,
    /// Cap on points per second written to the backend (0 = no cap).
    pub replay_points_per_sec: u64,
    /// How long a delete waits for the log to drain. Default 30 s.
    pub drain_timeout: Duration,
}

impl BufferConfig {
    pub fn new(wal: WalConfig) -> Self {
        BufferConfig { wal, max_batch_points: 20_000, replay_points_per_sec: 0, drain_timeout: Duration::from_secs(30) }
    }
}

struct State {
    backend_ok: AtomicBool,
    last_error: Mutex<Option<String>>,
    flushed_points: AtomicU64,
    dead_letter_records: AtomicU64,
    /// LSN written to the backend; mirrors `Wal::acked`, published for waiters.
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
    cfg: BufferConfig,
    task: JoinHandle<()>,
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
            backend_ok: AtomicBool::new(true),
            last_error: Mutex::new(None),
            flushed_points: AtomicU64::new(0),
            dead_letter_records: AtomicU64::new(0),
            flushed,
        });
        let task = tokio::spawn(flusher(inner.clone(), wal.clone(), state.clone(), cfg.clone()));
        Ok(BufferedStore { inner, wal, state, cfg, task, replication: OnceLock::new() })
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
            last_error: self.state.last_error.lock().unwrap_or_else(|e| e.into_inner()).clone(),
        }
    }

    pub fn inner(&self) -> &Arc<S> {
        &self.inner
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

async fn flusher<S: Storage + 'static>(inner: Arc<S>, wal: Arc<Wal>, state: Arc<State>, cfg: BufferConfig) {
    let mut head = wal.subscribe();
    let mut reader: Option<WalReader> = Some(wal.reader(wal.acked() + 1));
    let max_bytes = cfg.max_batch_points.saturating_mul(24).max(1 << 16);
    let started = Instant::now();
    let mut budget_points: u64 = 0;
    loop {
        // Read the next chunk off the async runtime.
        let mut r = reader.take().expect("reader present");
        let res = tokio::task::spawn_blocking(move || {
            let out = r.read(max_bytes);
            (r, out)
        })
        .await;
        let (r, recs) = match res {
            Ok(v) => v,
            Err(e) => {
                tracing::error!(error = %e, "wal reader task failed");
                return;
            }
        };
        reader = Some(r);
        let recs = match recs {
            Ok(r) => r,
            Err(e) => {
                tracing::error!(error = %e, "wal: read failed; retrying");
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            }
        };
        if recs.is_empty() {
            // Caught up: wait for new records.
            if head.changed().await.is_err() {
                return;
            }
            continue;
        }
        let last = recs.last().map(|r| r.0).expect("non-empty");
        let points: u64 = write_with_retry(inner.as_ref(), &recs, &state, &cfg.wal.dir).await;

        if cfg.replay_points_per_sec > 0 {
            budget_points += points;
            let due = Duration::from_secs_f64(budget_points as f64 / cfg.replay_points_per_sec as f64);
            let elapsed = started.elapsed();
            if due > elapsed {
                tokio::time::sleep(due - elapsed).await;
            }
        }
        if let Err(e) = wal.ack(last) {
            tracing::error!(error = %e, "wal: ack failed");
        }
        state.flushed_points.fetch_add(points, Ordering::Relaxed);
        state.flushed.send_replace(last);
    }
}

/// Decode records and write them, retrying with backoff until it works or
/// the batch is found to be poison. Returns the number of points written.
async fn write_with_retry<S: Storage>(
    inner: &S,
    recs: &[(u64, Vec<u8>)],
    state: &State,
    wal_dir: &std::path::Path,
) -> u64 {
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
        match inner.write(batches).await {
            Ok(()) => {
                if !state.backend_ok.swap(true, Ordering::Relaxed) {
                    tracing::info!("backend is back; circuit closed");
                }
                return points;
            }
            Err(e) => {
                if state.backend_ok.swap(false, Ordering::Relaxed) {
                    tracing::warn!(error = %e, "backend write failed; buffering in the wal (circuit open)");
                }
                *state.last_error.lock().unwrap_or_else(|e| e.into_inner()) = Some(e.to_string());
                // Only a rejection counts towards poison. `Unavailable` (overload,
                // timeouts, too few replicas) is the backend being busy, even when its
                // health check passes, so the batch waits for it however long it takes.
                if !matches!(e, Error::Unavailable(_)) && inner.health().await.is_ok() {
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
                                return 0;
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

#[async_trait]
impl<S: Storage + 'static> SeriesIndex for BufferedStore<S> {
    async fn metric_names(&self) -> Result<Vec<String>> {
        self.inner.metric_names().await
    }
    async fn tag_names(&self) -> Result<Vec<String>> {
        self.inner.tag_names().await
    }
    async fn tag_values(&self) -> Result<Vec<String>> {
        self.inner.tag_values().await
    }
    async fn series(&self, metric: &str, filter: &TagFilter, start: Timestamp, end: Timestamp) -> Result<Vec<Tags>> {
        self.inner.series(metric, filter, start, end).await
    }
}

#[async_trait]
impl<S: Storage + 'static> PointStore for BufferedStore<S> {
    async fn write(&self, batches: Vec<WriteBatch>) -> Result<()> {
        if batches.is_empty() {
            return Ok(());
        }
        let lsn = self.wal.append(codec::encode(&batches)).await.map_err(wal_error)?;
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
        self.inner.scan(metric, start, end, filter).await
    }

    async fn scan_with(
        &self,
        metric: &str,
        start: Timestamp,
        end: Timestamp,
        filter: &TagFilter,
        opts: ScanOptions,
    ) -> Result<Vec<SeriesData>> {
        self.inner.scan_with(metric, start, end, filter, opts).await
    }

    async fn delete_range(&self, metric: &str, start: Timestamp, end: Timestamp, filter: &TagFilter) -> Result<()> {
        self.flush(self.cfg.drain_timeout).await?;
        self.inner.delete_range(metric, start, end, filter).await
    }

    async fn delete_metric(&self, metric: &str) -> Result<()> {
        self.flush(self.cfg.drain_timeout).await?;
        self.inner.delete_metric(metric).await
    }

    async fn delete_series_ranges(&self, metric: &str, tags: &Tags, ranges: &[(Timestamp, Timestamp)]) -> Result<()> {
        self.flush(self.cfg.drain_timeout).await?;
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
            m("kairox_backend_up", "1 when the backend accepts writes", false, u64::from(s.backend_ok)),
            m("kairox_flushed_points_total", "Points written from the WAL to the backend", true, s.flushed_points),
            m(
                "kairox_dead_letter_records_total",
                "WAL records moved to the dead-letter directory",
                true,
                s.dead_letter_records,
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
        assert_eq!(count(&store).await, 1, "nothing reached the backend");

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
}
