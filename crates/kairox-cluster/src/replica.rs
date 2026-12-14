//! Copies of other nodes' write-ahead logs (ADR 0018).
//!
//! Every node that replicates its log sends each record to one peer
//! ([`crate::Cluster::replication_peer`]) before or right after it
//! acknowledges the write. The peer keeps the copies here, one directory
//! per origin node under `<data_dir>/wal-replicas/`, in a
//! [`kairox_wal::Wal`] of its own (CRC per record, fsync before answering).
//! Each copy record holds the origin's records of one call:
//!
//! ```text
//! u32 count | count x (u64 origin lsn | u32 length | payload)   (little endian)
//! ```
//!
//! The origin tells the peer how far it has written to storage with every
//! call; copies up to there are dropped. When the origin is declared dead
//! (or its log was lost: its flushed position went backwards), the copy is
//! written into storage through this node's own write path, once, and then
//! deleted. A copy being replayed is renamed to `<name>.<ms>.replay` first,
//! so a crash during the replay replays it again at the next start
//! (writes are idempotent: same series and timestamp overwrite).

use crate::membership::LocalWriter;
use kairox_core::{Error, Result, WriteBatch};
use kairox_wal::{Wal, WalConfig, codec};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Points per write when a copy is replayed into storage.
const REPLAY_CHUNK_POINTS: usize = 20_000;
/// A copy whose origin is alive but now sends to another peer is dropped
/// after this long (the origin still has its own log).
const STALE_AFTER: Duration = Duration::from_secs(60);
const REPLAY_SUFFIX: &str = ".replay";

/// Counters for `/metrics`.
#[derive(Debug, Default)]
pub struct ReplicaCounters {
    pub received_records: AtomicU64,
    pub received_bytes: AtomicU64,
    /// Points written into storage from copies of dead nodes' logs.
    pub replayed_points: AtomicU64,
    /// Copies replayed (one per dead node or lost log).
    pub replays: AtomicU64,
    pub replay_errors: AtomicU64,
    /// Copies dropped because their origin chose another peer.
    pub dropped_copies: AtomicU64,
}

/// The copy of one origin's log as seen from outside.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, utoipa::ToSchema)]
pub struct ReplicaInfo {
    pub origin: String,
    /// Bytes on this node's disk.
    pub bytes: u64,
    /// Highest LSN of the origin held here.
    pub held_lsn: u64,
    /// Last LSN the origin reported as written to storage.
    pub flushed_lsn: u64,
}

struct OriginState {
    /// Local LSN of each copy record -> highest origin LSN in it.
    index: BTreeMap<u64, u64>,
    held: u64,
    flushed: u64,
    generation: i64,
    stale_since: Option<Instant>,
}

struct Origin {
    id: String,
    dir: PathBuf,
    wal: Wal,
    st: Mutex<OriginState>,
    /// One append at a time, so copy records stay in origin LSN order.
    append: tokio::sync::Mutex<()>,
}

/// The copies this node keeps for others.
pub struct ReplicaStore {
    dir: PathBuf,
    origins: Mutex<HashMap<String, Arc<Origin>>>,
    started: Instant,
    /// One replay at a time.
    replaying: tokio::sync::Mutex<()>,
    pub counters: ReplicaCounters,
}

fn hex(s: &str) -> String {
    s.bytes().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Option<String> {
    if !s.len().is_multiple_of(2) || s.is_empty() {
        return None;
    }
    let bytes: Option<Vec<u8>> = (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect();
    String::from_utf8(bytes?).ok()
}

/// Encode one copy record.
pub fn encode_copy(records: &[(u64, Vec<u8>)]) -> Vec<u8> {
    let size: usize = records.iter().map(|r| 12 + r.1.len()).sum();
    let mut out = Vec::with_capacity(4 + size);
    out.extend_from_slice(&(records.len() as u32).to_le_bytes());
    for (lsn, p) in records {
        out.extend_from_slice(&lsn.to_le_bytes());
        out.extend_from_slice(&(p.len() as u32).to_le_bytes());
        out.extend_from_slice(p);
    }
    out
}

/// Decode one copy record.
pub fn decode_copy(buf: &[u8]) -> std::io::Result<Vec<(u64, Vec<u8>)>> {
    let bad = || std::io::Error::new(std::io::ErrorKind::InvalidData, "bad wal copy record");
    let take = |pos: &mut usize, n: usize| -> std::io::Result<&[u8]> {
        let s = buf.get(*pos..*pos + n).ok_or_else(bad)?;
        *pos += n;
        Ok(s)
    };
    let mut pos = 0;
    let n = u32::from_le_bytes(take(&mut pos, 4)?.try_into().map_err(|_| bad())?) as usize;
    let mut out = Vec::with_capacity(n.min(1 << 16));
    for _ in 0..n {
        let lsn = u64::from_le_bytes(take(&mut pos, 8)?.try_into().map_err(|_| bad())?);
        let len = u32::from_le_bytes(take(&mut pos, 4)?.try_into().map_err(|_| bad())?) as usize;
        out.push((lsn, take(&mut pos, len)?.to_vec()));
    }
    if pos != buf.len() {
        return Err(bad());
    }
    Ok(out)
}

/// Origin records: `(origin lsn, payload)`.
type Records = Vec<(u64, Vec<u8>)>;

/// Every copy record of `wal` not yet dropped: `(local lsn, records)`.
fn read_all(wal: &Wal) -> std::io::Result<Vec<(u64, Records)>> {
    let mut r = wal.reader(wal.acked() + 1);
    let mut out = Vec::new();
    loop {
        let recs = r.read(16 << 20)?;
        if recs.is_empty() {
            return Ok(out);
        }
        for (lsn, payload) in recs {
            match decode_copy(&payload) {
                Ok(v) => out.push((lsn, v)),
                Err(e) => tracing::error!(lsn, error = %e, "wal replicas: skipping an unreadable copy record"),
            }
        }
    }
}

fn wal_config(dir: &Path) -> WalConfig {
    WalConfig { segment_bytes: 16 << 20, max_bytes: u64::MAX, ..WalConfig::new(dir) }
}

impl Origin {
    fn open(id: &str, dir: PathBuf) -> std::io::Result<Origin> {
        let wal = Wal::open(wal_config(&dir))?;
        let mut index = BTreeMap::new();
        let mut held = 0;
        for (local, recs) in read_all(&wal)? {
            let max = recs.iter().map(|r| r.0).max().unwrap_or(0);
            held = held.max(max);
            index.insert(local, max);
        }
        Ok(Origin {
            id: id.to_string(),
            dir,
            wal,
            st: Mutex::new(OriginState { index, held, flushed: 0, generation: 0, stale_since: None }),
            append: tokio::sync::Mutex::new(()),
        })
    }

    fn state(&self) -> std::sync::MutexGuard<'_, OriginState> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Drop copy records the origin has flushed.
    fn trim(&self) {
        let ack = {
            let mut st = self.state();
            let flushed = st.flushed;
            let mut ack = None;
            while let Some((&local, &max)) = st.index.first_key_value() {
                if max > flushed {
                    break;
                }
                st.index.remove(&local);
                ack = Some(local);
            }
            ack
        };
        if let Some(a) = ack
            && let Err(e) = self.wal.ack(a)
        {
            tracing::warn!(origin = %self.id, error = %e, "wal replicas: dropping flushed copies failed");
        }
    }
}

impl ReplicaStore {
    /// Open the copies kept in `dir` (created if missing).
    pub fn open(dir: impl Into<PathBuf>) -> std::io::Result<ReplicaStore> {
        let dir = dir.into();
        std::fs::create_dir_all(&dir)?;
        let mut origins = HashMap::new();
        for e in std::fs::read_dir(&dir)? {
            let e = e?;
            let name = e.file_name().to_string_lossy().to_string();
            if !e.file_type()?.is_dir() || name.ends_with(REPLAY_SUFFIX) {
                continue;
            }
            let Some(id) = unhex(&name) else { continue };
            let o = Origin::open(&id, e.path())?;
            tracing::info!(origin = %id, bytes = o.wal.bytes(), "wal replicas: keeping a copy of {id}'s log");
            origins.insert(id, Arc::new(o));
        }
        Ok(ReplicaStore {
            dir,
            origins: Mutex::new(origins),
            started: Instant::now(),
            replaying: tokio::sync::Mutex::new(()),
            counters: ReplicaCounters::default(),
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn origin(&self, id: &str) -> Result<Arc<Origin>> {
        let mut m = self.origins.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(o) = m.get(id) {
            return Ok(o.clone());
        }
        let o = Arc::new(Origin::open(id, self.dir.join(hex(id)))?);
        m.insert(id.to_string(), o.clone());
        Ok(o)
    }

    /// Keep `records` of `from`'s log; drop copies up to `flushed`. Returns
    /// the highest LSN of `from` held here.
    pub async fn receive(
        &self,
        from: &str,
        generation: i64,
        flushed: u64,
        records: Vec<(u64, Vec<u8>)>,
    ) -> Result<u64> {
        if from.is_empty() || from.len() > 128 {
            return Err(Error::Storage("bad origin node id".into()));
        }
        let mut origin = self.origin(from)?;
        let mut guard = origin.append.lock().await;
        // The origin's position went backwards: its log was lost (a new
        // disk). What this copy holds beyond the old position may exist
        // nowhere else; write it into storage, then start a fresh copy.
        let lost = {
            let st = origin.state();
            flushed < st.flushed
        };
        if lost {
            tracing::warn!(origin = %from, "wal replicas: {from}'s write-ahead log was reset; replaying the copy held here");
            drop(guard);
            self.detach(from).await?;
            origin = self.origin(from)?;
            guard = origin.append.lock().await;
        }
        let new: Vec<(u64, Vec<u8>)> = {
            let st = origin.state();
            records.into_iter().filter(|(lsn, _)| *lsn > st.held && *lsn > flushed).collect()
        };
        if let Some(max) = new.iter().map(|r| r.0).max() {
            let bytes: usize = new.iter().map(|r| r.1.len()).sum();
            let n = new.len();
            let local = origin.wal.append(encode_copy(&new)).await?;
            let mut st = origin.state();
            st.index.insert(local, max);
            st.held = st.held.max(max);
            self.counters.received_records.fetch_add(n as u64, Relaxed);
            self.counters.received_bytes.fetch_add(bytes as u64, Relaxed);
        }
        let held = {
            let mut st = origin.state();
            st.flushed = st.flushed.max(flushed);
            st.generation = generation;
            st.stale_since = None;
            st.held
        };
        origin.trim();
        drop(guard);
        Ok(held)
    }

    /// The copies held now.
    pub fn list(&self) -> Vec<ReplicaInfo> {
        let m = self.origins.lock().unwrap_or_else(|e| e.into_inner());
        let mut v: Vec<ReplicaInfo> = m
            .values()
            .map(|o| {
                let st = o.state();
                ReplicaInfo { origin: o.id.clone(), bytes: o.wal.bytes(), held_lsn: st.held, flushed_lsn: st.flushed }
            })
            .collect();
        v.sort_by(|a, b| a.origin.cmp(&b.origin));
        v
    }

    /// Bytes of copies on disk.
    pub fn bytes(&self) -> u64 {
        self.list().iter().map(|r| r.bytes).sum()
    }

    /// Take `id`'s copy out of service and rename it for replay. Returns
    /// the renamed directory and the origin's last flushed position.
    async fn take(&self, id: &str) -> Result<Option<(PathBuf, u64)>> {
        let Some(o) = self.origins.lock().unwrap_or_else(|e| e.into_inner()).remove(id) else { return Ok(None) };
        let _g = o.append.lock().await;
        o.wal.close();
        let flushed = o.state().flushed;
        let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis();
        let to = self.dir.join(format!("{}.{ms}{REPLAY_SUFFIX}", hex(id)));
        std::fs::rename(&o.dir, &to)?;
        Ok(Some((to, flushed)))
    }

    /// Like [`take`](Self::take) but keeps the directory for the periodic
    /// replay of pending copies.
    async fn detach(&self, id: &str) -> Result<()> {
        if let Some((dir, flushed)) = self.take(id).await? {
            let _ = std::fs::write(dir.join("flushed"), flushed.to_string());
        }
        Ok(())
    }

    /// Delete `id`'s copy without replaying it.
    async fn drop_copy(&self, id: &str) -> Result<()> {
        if let Some((dir, _)) = self.take(id).await? {
            std::fs::remove_dir_all(dir)?;
            self.counters.dropped_copies.fetch_add(1, Relaxed);
        }
        Ok(())
    }

    /// Write every record of the copy in `dir` with an LSN above `flushed`
    /// into storage, then delete `dir`. Returns the points written.
    async fn replay_dir(&self, dir: &Path, flushed: u64, writer: &dyn LocalWriter) -> Result<u64> {
        let flushed =
            std::fs::read_to_string(dir.join("flushed")).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(flushed);
        let records = {
            let wal = Wal::open(wal_config(dir))?;
            let r = read_all(&wal)?;
            wal.close();
            r
        };
        let mut points = 0u64;
        let mut chunk: Vec<WriteBatch> = Vec::new();
        let mut in_chunk = 0usize;
        let mut seen = std::collections::HashSet::new();
        for (_, recs) in records {
            for (lsn, payload) in recs {
                // Each origin record once, even if it was received twice.
                if lsn <= flushed || !seen.insert(lsn) {
                    continue;
                }
                match codec::decode(&payload) {
                    Ok(bs) => {
                        for b in bs {
                            in_chunk += b.points.len();
                            chunk.push(b);
                        }
                    }
                    Err(e) => tracing::error!(lsn, error = %e, "wal replicas: skipping an undecodable record"),
                }
                if in_chunk >= REPLAY_CHUNK_POINTS {
                    points += writer.write_replayed(std::mem::take(&mut chunk)).await? as u64;
                    in_chunk = 0;
                }
            }
        }
        if !chunk.is_empty() {
            points += writer.write_replayed(chunk).await? as u64;
        }
        std::fs::remove_dir_all(dir)?;
        Ok(points)
    }

    /// Replay every copy waiting for it (renamed `*.replay` directories).
    async fn replay_pending(&self, writer: &dyn LocalWriter) {
        let _one = self.replaying.lock().await;
        let Ok(entries) = std::fs::read_dir(&self.dir) else { return };
        let mut dirs: Vec<PathBuf> = entries
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(REPLAY_SUFFIX))
            .map(|e| e.path())
            .collect();
        dirs.sort();
        for d in dirs {
            let name = d.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            let origin = name.split('.').next().and_then(unhex).unwrap_or_else(|| name.clone());
            match self.replay_dir(&d, 0, writer).await {
                Ok(n) => {
                    self.counters.replays.fetch_add(1, Relaxed);
                    self.counters.replayed_points.fetch_add(n, Relaxed);
                    tracing::warn!(origin = %origin, points = n, "wal replicas: wrote the copy of {origin}'s unflushed writes into storage");
                }
                Err(e) => {
                    self.counters.replay_errors.fetch_add(1, Relaxed);
                    tracing::error!(origin = %origin, error = %e, "wal replicas: replay failed; retrying later");
                }
            }
        }
    }

    /// One round of housekeeping: replay the copies of dead origins (and
    /// of lost logs), drop copies an origin no longer sends here.
    /// `alive(id)`: `Some(true)` alive, `Some(false)` declared dead, `None`
    /// unknown. `peer_of(id)`: the node `id` should copy to now.
    pub async fn check(
        &self,
        me: &str,
        dead_after: Duration,
        alive: impl Fn(&str) -> Option<bool>,
        peer_of: impl Fn(&str) -> Option<String>,
        writer: &dyn LocalWriter,
    ) {
        let ids: Vec<String> = self.origins.lock().unwrap_or_else(|e| e.into_inner()).keys().cloned().collect();
        // After a restart, wait for gossip before calling anyone dead.
        let settled = self.started.elapsed() > dead_after * 3;
        for id in ids {
            let dead = match alive(&id) {
                Some(a) => !a,
                None => settled,
            };
            if dead {
                if let Err(e) = self.detach(&id).await {
                    tracing::error!(origin = %id, error = %e, "wal replicas: could not set the copy aside for replay");
                }
                continue;
            }
            if alive(&id) == Some(true) && peer_of(&id).as_deref() != Some(me) {
                let stale = {
                    let Some(o) = self.origins.lock().unwrap_or_else(|e| e.into_inner()).get(&id).cloned() else {
                        continue;
                    };
                    let mut st = o.state();
                    *st.stale_since.get_or_insert_with(Instant::now)
                };
                if stale.elapsed() > STALE_AFTER {
                    tracing::info!(origin = %id, "wal replicas: {id} copies its log to another node now; dropping the old copy");
                    if let Err(e) = self.drop_copy(&id).await {
                        tracing::warn!(origin = %id, error = %e, "wal replicas: dropping a copy failed");
                    }
                }
            }
        }
        self.replay_pending(writer).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use kairox_core::{Point, Value};

    #[derive(Default)]
    struct Sink(Mutex<Vec<WriteBatch>>);

    #[async_trait]
    impl LocalWriter for Sink {
        async fn write_local(&self, b: Vec<WriteBatch>) -> Result<usize> {
            let n = b.iter().map(|b| b.points.len()).sum();
            self.0.lock().unwrap().extend(b);
            Ok(n)
        }
    }

    fn rec(lsn: u64) -> (u64, Vec<u8>) {
        let b = WriteBatch {
            name: "m".into(),
            tags: Default::default(),
            points: vec![Point::new(lsn as i64, Value::Long(lsn as i64))],
        };
        (lsn, codec::encode(&[b]))
    }

    #[test]
    fn copy_codec_and_names() {
        let v = vec![(1, vec![1, 2, 3]), (9, vec![])];
        assert_eq!(decode_copy(&encode_copy(&v)).unwrap(), v);
        assert!(decode_copy(&encode_copy(&v)[..10]).is_err());
        assert_eq!(unhex(&hex("node-1/ä")).as_deref(), Some("node-1/ä"));
        assert_eq!(unhex("zz"), None);
    }

    #[tokio::test]
    async fn keeps_trims_reopens_and_replays_once() {
        let dir = tempfile::tempdir().unwrap();
        let sink = Sink::default();
        {
            let s = ReplicaStore::open(dir.path()).unwrap();
            assert_eq!(s.receive("a", 1, 0, (1..=10).map(rec).collect()).await.unwrap(), 10);
            // Duplicates (a resend) are kept once.
            assert_eq!(s.receive("a", 1, 0, (5..=12).map(rec).collect()).await.unwrap(), 12);
            // Flushed up to 4: those go.
            s.receive("a", 1, 4, vec![]).await.unwrap();
            assert_eq!(s.list()[0].flushed_lsn, 4);
        }
        // Reopen (this node restarted): the copy is still there.
        let s = ReplicaStore::open(dir.path()).unwrap();
        assert_eq!(s.list()[0].held_lsn, 12);
        s.receive("a", 2, 4, vec![]).await.unwrap();
        // Alive: nothing happens.
        s.check("me", Duration::ZERO, |_| Some(true), |_| Some("me".into()), &sink).await;
        assert!(sink.0.lock().unwrap().is_empty());
        // Dead: records 5..=12 are written, once.
        s.check("me", Duration::ZERO, |_| Some(false), |_| None, &sink).await;
        let ts: Vec<i64> = sink.0.lock().unwrap().iter().map(|b| b.points[0].ts).collect();
        assert_eq!(ts, (5..=12).collect::<Vec<_>>());
        assert!(s.list().is_empty());
        s.check("me", Duration::ZERO, |_| Some(false), |_| None, &sink).await;
        assert_eq!(sink.0.lock().unwrap().len(), 8, "replayed once");
        assert_eq!(s.counters.replays.load(Relaxed), 1);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0, "nothing left on disk");
    }

    #[tokio::test]
    async fn lost_origin_log_is_replayed() {
        let dir = tempfile::tempdir().unwrap();
        let sink = Sink::default();
        let s = ReplicaStore::open(dir.path()).unwrap();
        s.receive("a", 1, 3, (4..=6).map(rec).collect()).await.unwrap();
        // "a" comes back with an empty log: flushed position 0, LSNs from 1.
        assert_eq!(s.receive("a", 2, 0, (1..=2).map(rec).collect()).await.unwrap(), 2);
        s.check("me", Duration::ZERO, |_| Some(true), |_| Some("me".into()), &sink).await;
        let ts: Vec<i64> = sink.0.lock().unwrap().iter().map(|b| b.points[0].ts).collect();
        assert_eq!(ts, vec![4, 5, 6], "the old copy went into storage");
        assert_eq!(s.list()[0].held_lsn, 2, "the new copy is kept");
    }

    #[tokio::test]
    async fn stale_copy_of_a_live_origin_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let sink = Sink::default();
        let s = ReplicaStore::open(dir.path()).unwrap();
        s.receive("a", 1, 0, (1..=3).map(rec).collect()).await.unwrap();
        s.check("me", Duration::ZERO, |_| Some(true), |_| Some("other".into()), &sink).await;
        assert_eq!(s.list().len(), 1, "kept for a while");
        {
            let o = s.origins.lock().unwrap().get("a").cloned().unwrap();
            o.state().stale_since = Some(Instant::now() - STALE_AFTER - Duration::from_secs(1));
        }
        s.check("me", Duration::ZERO, |_| Some(true), |_| Some("other".into()), &sink).await;
        assert!(s.list().is_empty());
        assert!(sink.0.lock().unwrap().is_empty(), "not replayed: the origin is alive");
    }
}
