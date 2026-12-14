//! Binary write-ahead log.
//!
//! Points are appended here before a client is acknowledged, so nothing is
//! lost while the backend (Cassandra) is slow or down. A background flusher
//! tails the log with a [`WalReader`], writes to the backend and then calls
//! [`Wal::ack`]; fully acknowledged segments are deleted.
//!
//! Layout on disk: a directory of segments named `<first_lsn>.wal` (20-digit,
//! zero padded) plus a `checkpoint` file holding the last acknowledged LSN.
//! Each record is
//!
//! ```text
//! u32 LE payload length | u32 LE CRC32 of (lsn ++ payload) | u64 LE lsn | payload
//! ```
//!
//! Appends go through one writer thread that does group commit: it takes
//! every request already queued, writes them, calls `fsync` once and then
//! answers all of them. A torn tail after a crash is cut off at the first bad
//! record when the log is opened. When the log holds more than
//! [`WalConfig::max_bytes`], appends fail with [`io::ErrorKind::StorageFull`]
//! so the API can answer 503 (backpressure) instead of dropping data.
//!
//! Connectors reuse this crate for store-and-forward.

pub mod codec;

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use tokio::sync::{oneshot, watch};

const HEADER: usize = 16;
/// Largest payload accepted in one record (256 MiB).
pub const MAX_RECORD: usize = 256 << 20;
const CHECKPOINT: &str = "checkpoint";

/// When appended records are made durable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SyncMode {
    /// `fsync` after every group commit (default; survives power loss).
    #[default]
    Fsync,
    /// Hand data to the OS only (survives a process crash, not power loss).
    Os,
}

#[derive(Debug, Clone)]
pub struct WalConfig {
    pub dir: PathBuf,
    /// Roll to a new segment after this many bytes. Default 64 MiB.
    pub segment_bytes: u64,
    /// Disk budget for all segments. Default 10 GiB.
    pub max_bytes: u64,
    pub sync: SyncMode,
}

impl WalConfig {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        WalConfig { dir: dir.into(), segment_bytes: 64 << 20, max_bytes: 10 << 30, sync: SyncMode::Fsync }
    }
}

/// Where the last durable record ends.
#[derive(Debug, Clone, Copy, Default)]
struct Committed {
    /// LSN of the last durable record (0 = none).
    lsn: u64,
    /// First LSN (= name) of the segment holding it.
    segment: u64,
    /// Byte offset just past it.
    offset: u64,
}

struct Shared {
    dir: PathBuf,
    committed: Mutex<Committed>,
    /// Closed and active segments: first LSN -> size in bytes.
    segments: Mutex<BTreeMap<u64, u64>>,
    acked: AtomicU64,
    head: watch::Sender<u64>,
}

struct Request {
    payload: Vec<u8>,
    reply: oneshot::Sender<io::Result<u64>>,
}

/// The write-ahead log. Cheap to share behind an `Arc`.
pub struct Wal {
    shared: Arc<Shared>,
    tx: Mutex<Option<mpsc::Sender<Request>>>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

fn seg_path(dir: &Path, first: u64) -> PathBuf {
    dir.join(format!("{first:020}.wal"))
}

fn list_segments(dir: &Path) -> io::Result<Vec<u64>> {
    let mut v = Vec::new();
    for e in fs::read_dir(dir)? {
        let name = e?.file_name();
        let name = name.to_string_lossy();
        if let Some(n) = name.strip_suffix(".wal").and_then(|s| s.parse::<u64>().ok()) {
            v.push(n);
        }
    }
    v.sort_unstable();
    Ok(v)
}

fn crc(lsn: u64, payload: &[u8]) -> u32 {
    let mut h = crc32fast::Hasher::new();
    h.update(&lsn.to_le_bytes());
    h.update(payload);
    h.finalize()
}

/// Read one record at the reader's position. `Ok(None)` at a clean end,
/// a short read or a bad checksum (a torn tail).
fn read_record(r: &mut impl Read) -> io::Result<Option<(u64, Vec<u8>, u64)>> {
    let mut h = [0u8; HEADER];
    match read_full(r, &mut h)? {
        0 => return Ok(None),
        n if n < HEADER => return Ok(None),
        _ => {}
    }
    let len = u32::from_le_bytes(h[0..4].try_into().expect("4 bytes")) as usize;
    let sum = u32::from_le_bytes(h[4..8].try_into().expect("4 bytes"));
    let lsn = u64::from_le_bytes(h[8..16].try_into().expect("8 bytes"));
    if len > MAX_RECORD {
        return Ok(None);
    }
    // Read rather than allocate `len` up front: a damaged header can claim
    // up to MAX_RECORD bytes that the file does not have.
    let mut payload = Vec::with_capacity(len.min(1 << 20));
    r.by_ref().take(len as u64).read_to_end(&mut payload)?;
    if payload.len() < len || crc(lsn, &payload) != sum {
        return Ok(None);
    }
    Ok(Some((lsn, payload, (HEADER + len) as u64)))
}

fn read_full(r: &mut impl Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match r.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(n)
}

#[cfg(unix)]
fn sync_dir(dir: &Path) -> io::Result<()> {
    File::open(dir)?.sync_all()
}
#[cfg(not(unix))]
fn sync_dir(_dir: &Path) -> io::Result<()> {
    Ok(())
}

impl Wal {
    /// Open (or create) the log in `cfg.dir`. Cuts off a torn tail.
    pub fn open(cfg: WalConfig) -> io::Result<Self> {
        fs::create_dir_all(&cfg.dir)?;
        let acked =
            fs::read_to_string(cfg.dir.join(CHECKPOINT)).ok().and_then(|s| s.trim().parse::<u64>().ok()).unwrap_or(0);
        let mut segments = BTreeMap::new();
        for first in list_segments(&cfg.dir)? {
            segments.insert(first, fs::metadata(seg_path(&cfg.dir, first))?.len());
        }

        // Find the end of the last segment, truncating a torn tail.
        let mut committed = Committed::default();
        if let Some((&last, _)) = segments.iter().next_back() {
            let path = seg_path(&cfg.dir, last);
            let mut r = BufReader::new(File::open(&path)?);
            let (mut offset, mut lsn) = (0u64, last.saturating_sub(1));
            while let Some((l, _, n)) = read_record(&mut r)? {
                lsn = l;
                offset += n;
            }
            let len = fs::metadata(&path)?.len();
            if offset < len {
                tracing::warn!(segment = %path.display(), cut = len - offset, "wal: truncating torn tail");
                OpenOptions::new().write(true).open(&path)?.set_len(offset)?;
            }
            segments.insert(last, offset);
            committed = Committed { lsn, segment: last, offset };
        }
        // A fresh log, or one whose segments were all acknowledged and deleted,
        // continues after the checkpoint.
        if committed.lsn < acked {
            committed.lsn = acked;
        }

        let (head, _) = watch::channel(committed.lsn);
        let shared = Arc::new(Shared {
            dir: cfg.dir.clone(),
            committed: Mutex::new(committed),
            segments: Mutex::new(segments),
            acked: AtomicU64::new(acked),
            head,
        });
        let (tx, rx) = mpsc::channel::<Request>();
        let writer = Writer::new(cfg, shared.clone(), committed)?;
        let thread = std::thread::Builder::new().name("kairox-wal".into()).spawn(move || writer.run(rx))?;
        Ok(Wal { shared, tx: Mutex::new(Some(tx)), thread: Mutex::new(Some(thread)) })
    }

    /// Append one record; resolves with its LSN once it is durable.
    pub async fn append(&self, payload: Vec<u8>) -> io::Result<u64> {
        let rx = self.submit(payload)?;
        rx.await.map_err(|_| io::Error::other("wal writer stopped"))?
    }

    /// Blocking variant of [`append`](Self::append), for non-async callers.
    pub fn append_blocking(&self, payload: Vec<u8>) -> io::Result<u64> {
        let rx = self.submit(payload)?;
        rx.blocking_recv().map_err(|_| io::Error::other("wal writer stopped"))?
    }

    fn submit(&self, payload: Vec<u8>) -> io::Result<oneshot::Receiver<io::Result<u64>>> {
        if payload.len() > MAX_RECORD {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "wal record too large"));
        }
        let (reply, rx) = oneshot::channel();
        let tx = self.tx.lock().unwrap_or_else(|e| e.into_inner());
        tx.as_ref()
            .ok_or_else(|| io::Error::other("wal closed"))?
            .send(Request { payload, reply })
            .map_err(|_| io::Error::other("wal writer stopped"))?;
        Ok(rx)
    }

    /// LSN of the last durable record.
    pub fn head(&self) -> u64 {
        *self.shared.head.borrow()
    }

    /// Watch the head LSN (changes after every group commit).
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.shared.head.subscribe()
    }

    /// Last LSN acknowledged by the consumer.
    pub fn acked(&self) -> u64 {
        self.shared.acked.load(Ordering::Acquire)
    }

    /// Bytes currently on disk in segments.
    pub fn bytes(&self) -> u64 {
        self.shared.segments.lock().unwrap_or_else(|e| e.into_inner()).values().sum()
    }

    pub fn dir(&self) -> &Path {
        &self.shared.dir
    }

    /// Mark everything up to `lsn` as stored in the backend: persist the
    /// checkpoint and delete segments that hold only acknowledged records.
    pub fn ack(&self, lsn: u64) -> io::Result<()> {
        let prev = self.shared.acked.fetch_max(lsn, Ordering::AcqRel);
        if lsn <= prev {
            return Ok(());
        }
        let tmp = self.shared.dir.join("checkpoint.tmp");
        fs::write(&tmp, lsn.to_string())?;
        fs::rename(&tmp, self.shared.dir.join(CHECKPOINT))?;

        let active = self.shared.committed.lock().unwrap_or_else(|e| e.into_inner()).segment;
        let mut segs = self.shared.segments.lock().unwrap_or_else(|e| e.into_inner());
        let firsts: Vec<u64> = segs.keys().copied().collect();
        for w in firsts.windows(2) {
            let (first, next) = (w[0], w[1]);
            // Segment `first` holds LSNs first..next-1.
            if next - 1 <= lsn && first != active {
                match fs::remove_file(seg_path(&self.shared.dir, first)) {
                    Ok(()) => {
                        segs.remove(&first);
                    }
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {
                        segs.remove(&first);
                    }
                    Err(e) => return Err(e),
                }
            }
        }
        Ok(())
    }

    /// A reader positioned at the first record with LSN >= `from`.
    pub fn reader(&self, from: u64) -> WalReader {
        WalReader { shared: self.shared.clone(), next: from.max(1), cur: None }
    }

    /// Stop the writer thread after it finishes queued appends.
    pub fn close(&self) {
        self.tx.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(t) = self.thread.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = t.join();
        }
    }
}

impl Drop for Wal {
    fn drop(&mut self) {
        self.close();
    }
}

struct Writer {
    cfg: WalConfig,
    shared: Arc<Shared>,
    file: Option<BufWriter<File>>,
    segment: u64,
    offset: u64,
    next_lsn: u64,
}

impl Writer {
    fn new(cfg: WalConfig, shared: Arc<Shared>, c: Committed) -> io::Result<Self> {
        let mut w = Writer { cfg, shared, file: None, segment: c.segment, offset: c.offset, next_lsn: c.lsn + 1 };
        if c.segment != 0 && c.offset < w.cfg.segment_bytes && seg_path(&w.cfg.dir, c.segment).exists() {
            let f = OpenOptions::new().append(true).open(seg_path(&w.cfg.dir, c.segment))?;
            w.file = Some(BufWriter::with_capacity(1 << 20, f));
        }
        Ok(w)
    }

    fn roll(&mut self) -> io::Result<()> {
        if let Some(mut f) = self.file.take() {
            f.flush()?;
            f.get_ref().sync_all()?;
        }
        let first = self.next_lsn;
        let f = OpenOptions::new().create(true).write(true).truncate(true).open(seg_path(&self.cfg.dir, first))?;
        sync_dir(&self.cfg.dir)?;
        self.file = Some(BufWriter::with_capacity(1 << 20, f));
        self.segment = first;
        self.offset = 0;
        self.shared.segments.lock().unwrap_or_else(|e| e.into_inner()).insert(first, 0);
        Ok(())
    }

    fn run(mut self, rx: mpsc::Receiver<Request>) {
        while let Ok(first) = rx.recv() {
            let mut group = vec![first];
            let mut bytes = group[0].payload.len();
            while bytes < (32 << 20) {
                match rx.try_recv() {
                    Ok(r) => {
                        bytes += r.payload.len();
                        group.push(r);
                    }
                    Err(_) => break,
                }
            }
            let start = (self.segment, self.offset, self.next_lsn);
            let committed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.commit(group)));
            if committed.is_err() {
                // The callers of this group see "writer stopped"; the log
                // goes on from where it was.
                tracing::error!("wal: writer panicked; rolling back the group");
                if let Err(e) = self.rollback(start) {
                    tracing::error!(error = %e, "wal: rollback failed");
                }
            }
        }
        if let Some(mut f) = self.file.take() {
            let _ = f.flush();
            let _ = f.get_ref().sync_all();
        }
    }

    /// Undo everything written after `to` (segment, offset, next LSN): drop
    /// buffered bytes, delete segments started since and cut the segment
    /// back. A failed write or sync (a full disk) leaves half a record
    /// behind, and the next record must not land after it: readers would
    /// stop there for good.
    fn rollback(&mut self, to: (u64, u64, u64)) -> io::Result<()> {
        let (segment, offset, next_lsn) = to;
        if let Some(f) = self.file.take() {
            // Throw the buffer away rather than write it on drop.
            let _ = f.into_parts();
        }
        {
            let mut segs = self.shared.segments.lock().unwrap_or_else(|e| e.into_inner());
            let later: Vec<u64> = segs.range(segment + 1..).map(|(k, _)| *k).collect();
            for k in later {
                segs.remove(&k);
                let _ = fs::remove_file(seg_path(&self.cfg.dir, k));
            }
        }
        self.segment = segment;
        self.offset = offset;
        self.next_lsn = next_lsn;
        if segment != 0 {
            let path = seg_path(&self.cfg.dir, segment);
            let f = OpenOptions::new().write(true).open(&path)?;
            f.set_len(offset)?;
            let mut f = f;
            f.seek(SeekFrom::End(0))?;
            self.file = Some(BufWriter::with_capacity(1 << 20, f));
        }
        Ok(())
    }

    fn commit(&mut self, group: Vec<Request>) {
        let start = (self.segment, self.offset, self.next_lsn);
        let mut good = start;
        let mut results: Vec<io::Result<u64>> = Vec::with_capacity(group.len());
        let mut used = self.shared.segments.lock().unwrap_or_else(|e| e.into_inner()).values().sum::<u64>();
        let mut failed: Option<io::ErrorKind> = None;
        for r in &group {
            if let Some(kind) = failed {
                results.push(Err(io::Error::new(kind, "wal write failed earlier in this group")));
                continue;
            }
            let rec = (HEADER + r.payload.len()) as u64;
            if used + rec > self.cfg.max_bytes {
                results.push(Err(io::Error::new(io::ErrorKind::StorageFull, "wal disk budget exhausted")));
                continue;
            }
            match self.write_one(&r.payload) {
                Ok(lsn) => {
                    used += rec;
                    results.push(Ok(lsn));
                    good = (self.segment, self.offset, self.next_lsn);
                }
                Err(e) => {
                    tracing::error!(error = %e, "wal: write failed");
                    failed = Some(e.kind());
                    results.push(Err(e));
                }
            }
        }
        // Cut off the half-written record; the ones before it can still be
        // made durable.
        if failed.is_some()
            && let Err(e) = self.rollback(good)
        {
            tracing::error!(error = %e, "wal: rollback after a failed write failed");
        }
        let synced = self.sync();
        if let Err(e) = &synced {
            tracing::error!(error = %e, "wal: sync failed");
            // Nothing of this group is durable: take it all back.
            for r in results.iter_mut() {
                if r.is_ok() {
                    *r = Err(io::Error::other("wal sync failed"));
                }
            }
            if let Err(e) = self.rollback(start) {
                tracing::error!(error = %e, "wal: rollback after a failed sync failed");
            }
        }
        let durable = synced.is_ok();
        let last_ok = results.iter().filter_map(|r| r.as_ref().ok().copied()).max();
        if let (true, Some(lsn)) = (durable, last_ok) {
            *self.shared.committed.lock().unwrap_or_else(|e| e.into_inner()) =
                Committed { lsn, segment: self.segment, offset: self.offset };
            self.shared.segments.lock().unwrap_or_else(|e| e.into_inner()).insert(self.segment, self.offset);
            self.shared.head.send_replace(lsn);
        }
        for (req, res) in group.into_iter().zip(results) {
            let res = match (res, durable) {
                (Ok(_), false) => Err(io::Error::other("wal sync failed")),
                (r, _) => r,
            };
            let _ = req.reply.send(res);
        }
    }

    fn write_one(&mut self, payload: &[u8]) -> io::Result<u64> {
        if self.file.is_none() || self.offset >= self.cfg.segment_bytes {
            self.roll()?;
        }
        let lsn = self.next_lsn;
        let f = self.file.as_mut().expect("segment open");
        f.write_all(&(payload.len() as u32).to_le_bytes())?;
        f.write_all(&crc(lsn, payload).to_le_bytes())?;
        f.write_all(&lsn.to_le_bytes())?;
        f.write_all(payload)?;
        self.offset += (HEADER + payload.len()) as u64;
        self.next_lsn += 1;
        Ok(lsn)
    }

    fn sync(&mut self) -> io::Result<()> {
        if let Some(f) = self.file.as_mut() {
            f.flush()?;
            if self.cfg.sync == SyncMode::Fsync {
                f.get_ref().sync_data()?;
            }
        }
        Ok(())
    }
}

/// Reads durable records in LSN order, following the log as it grows.
pub struct WalReader {
    shared: Arc<Shared>,
    /// Next LSN wanted.
    next: u64,
    /// Open segment: (first LSN, reader, offset).
    cur: Option<(u64, BufReader<File>, u64)>,
}

impl WalReader {
    /// Next LSN this reader will return.
    pub fn position(&self) -> u64 {
        self.next
    }

    /// Up to `max_bytes` (at least one record if any) of durable records as
    /// `(lsn, payload)`. Empty when caught up with the head.
    pub fn read(&mut self, max_bytes: usize) -> io::Result<Vec<(u64, Vec<u8>)>> {
        let mut out = Vec::new();
        let mut bytes = 0usize;
        loop {
            let committed = *self.shared.committed.lock().unwrap_or_else(|e| e.into_inner());
            if self.next > committed.lsn {
                return Ok(out);
            }
            if self.cur.is_none() && !self.open_segment()? {
                return Ok(out);
            }
            let (seg, r, off) = self.cur.as_mut().expect("segment open");
            let is_active = *seg == committed.segment;
            if is_active && *off >= committed.offset {
                return Ok(out);
            }
            match read_record(r)? {
                Some((lsn, payload, n)) => {
                    *off += n;
                    if lsn >= self.next {
                        self.next = lsn + 1;
                        bytes += payload.len();
                        out.push((lsn, payload));
                        if bytes >= max_bytes {
                            return Ok(out);
                        }
                    }
                }
                None if is_active => return Ok(out),
                // End of a closed segment: continue with the next one. If
                // that one starts later than expected, records in between
                // are unreadable; skip them rather than read this one again
                // forever.
                None => {
                    let seg = *seg;
                    self.cur = None;
                    let after = self
                        .shared
                        .segments
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .range(seg + 1..)
                        .next()
                        .map(|(k, _)| *k);
                    match after {
                        Some(n) if n > self.next => {
                            tracing::error!(from = self.next, to = n - 1, "wal: records unreadable, skipped");
                            self.next = n;
                        }
                        Some(_) => {}
                        None => return Ok(out),
                    }
                }
            }
        }
    }

    /// Open the segment that holds `self.next`. `false` if there is none yet.
    fn open_segment(&mut self) -> io::Result<bool> {
        let segs: Vec<u64> = self.shared.segments.lock().unwrap_or_else(|e| e.into_inner()).keys().copied().collect();
        let Some(&first) = segs.iter().rev().find(|&&f| f <= self.next).or_else(|| segs.first()) else {
            return Ok(false);
        };
        if first > self.next {
            // Records before `first` were acknowledged and deleted.
            self.next = first;
        }
        let mut f = File::open(seg_path(&self.shared.dir, first))?;
        f.seek(SeekFrom::Start(0))?;
        self.cur = Some((first, BufReader::with_capacity(1 << 20, f), 0));
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(dir: &Path) -> WalConfig {
        WalConfig { segment_bytes: 200, ..WalConfig::new(dir) }
    }

    fn all(wal: &Wal, from: u64) -> Vec<(u64, Vec<u8>)> {
        let mut r = wal.reader(from);
        let mut v = Vec::new();
        loop {
            let b = r.read(1 << 20).unwrap();
            if b.is_empty() {
                return v;
            }
            v.extend(b);
        }
    }

    /// A full disk must fail writes, not stop the log: once space is back,
    /// appends work again and every record acknowledged is readable, also
    /// after a reopen. Needs a small file system of its own, so it only runs
    /// when `KAIROX_TEST_FULL_DIR` names one (CI: a 4 MB tmpfs).
    #[test]
    fn recovers_from_a_full_disk() {
        let Some(root) = std::env::var_os("KAIROX_TEST_FULL_DIR") else { return };
        let root = Path::new(&root);
        let dir = root.join("wal");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let filler = root.join("filler");
        let wal = Wal::open(WalConfig { segment_bytes: 64 << 10, ..WalConfig::new(&dir) }).unwrap();
        // Fill the disk, then append until it refuses.
        {
            let mut f = File::create(&filler).unwrap();
            let chunk = vec![0u8; 64 << 10];
            while f.write_all(&chunk).is_ok() {}
            let _ = f.sync_all();
        }
        let mut acked = vec![];
        let mut failures = 0;
        for i in 0..2000u32 {
            match wal.append_blocking(i.to_le_bytes().repeat(256)) {
                Ok(lsn) => acked.push((lsn, i)),
                Err(_) => failures += 1,
            }
        }
        assert!(failures > 0, "the disk never filled up");
        std::fs::remove_file(&filler).unwrap();
        for i in 2000..2100u32 {
            let lsn = wal.append_blocking(i.to_le_bytes().repeat(256)).expect("appends work once space is back");
            acked.push((lsn, i));
        }
        let check = |wal: &Wal| {
            let got: std::collections::HashMap<u64, Vec<u8>> = all(wal, 1).into_iter().collect();
            for (lsn, i) in &acked {
                assert_eq!(got.get(lsn), Some(&i.to_le_bytes().repeat(256)), "record {lsn}");
            }
        };
        check(&wal);
        drop(wal);
        check(&Wal::open(WalConfig { segment_bytes: 64 << 10, ..WalConfig::new(&dir) }).unwrap());
    }

    #[test]
    fn append_read_roll_and_reopen() {
        let dir = tempfile::tempdir().unwrap();
        {
            let wal = Wal::open(cfg(dir.path())).unwrap();
            for i in 0..50u8 {
                assert_eq!(wal.append_blocking(vec![i; 20]).unwrap(), i as u64 + 1);
            }
            assert!(list_segments(dir.path()).unwrap().len() > 3, "rolled segments");
            let got = all(&wal, 1);
            assert_eq!(got.len(), 50);
            assert_eq!(got[49], (50, vec![49u8; 20]));
            assert_eq!(all(&wal, 40).len(), 11);
        }
        let wal = Wal::open(cfg(dir.path())).unwrap();
        assert_eq!(wal.head(), 50);
        assert_eq!(wal.append_blocking(b"x".to_vec()).unwrap(), 51);
        assert_eq!(all(&wal, 1).len(), 51);
    }

    #[test]
    fn torn_tail_is_cut() {
        let dir = tempfile::tempdir().unwrap();
        {
            let wal = Wal::open(WalConfig::new(dir.path())).unwrap();
            wal.append_blocking(b"one".to_vec()).unwrap();
            wal.append_blocking(b"two".to_vec()).unwrap();
        }
        let seg = seg_path(dir.path(), 1);
        let mut f = OpenOptions::new().append(true).open(&seg).unwrap();
        f.write_all(&[9, 0, 0, 0, 1, 2, 3]).unwrap();
        drop(f);
        let wal = Wal::open(WalConfig::new(dir.path())).unwrap();
        assert_eq!(wal.head(), 2);
        assert_eq!(wal.append_blocking(b"three".to_vec()).unwrap(), 3);
        let got: Vec<Vec<u8>> = all(&wal, 1).into_iter().map(|r| r.1).collect();
        assert_eq!(got, vec![b"one".to_vec(), b"two".to_vec(), b"three".to_vec()]);
    }

    #[test]
    fn ack_deletes_segments_and_survives_reopen() {
        let dir = tempfile::tempdir().unwrap();
        {
            let wal = Wal::open(cfg(dir.path())).unwrap();
            for i in 0..30u8 {
                wal.append_blocking(vec![i; 40]).unwrap();
            }
            let before = list_segments(dir.path()).unwrap().len();
            wal.ack(30).unwrap();
            let after = list_segments(dir.path()).unwrap().len();
            assert!(after < before && after >= 1, "{before} -> {after}");
            assert!(all(&wal, 31).is_empty());
        }
        let wal = Wal::open(cfg(dir.path())).unwrap();
        assert_eq!(wal.acked(), 30);
        assert_eq!(wal.append_blocking(b"next".to_vec()).unwrap(), 31);
        assert_eq!(all(&wal, wal.acked() + 1), vec![(31, b"next".to_vec())]);
    }

    #[test]
    fn all_acked_and_deleted_continues_lsn() {
        let dir = tempfile::tempdir().unwrap();
        {
            let wal = Wal::open(cfg(dir.path())).unwrap();
            for _ in 0..10 {
                wal.append_blocking(vec![1; 100]).unwrap();
            }
            wal.ack(10).unwrap();
        }
        for s in list_segments(dir.path()).unwrap() {
            fs::remove_file(seg_path(dir.path(), s)).unwrap();
        }
        let wal = Wal::open(cfg(dir.path())).unwrap();
        assert_eq!(wal.append_blocking(b"a".to_vec()).unwrap(), 11);
    }

    #[test]
    fn disk_budget_backpressure() {
        let dir = tempfile::tempdir().unwrap();
        let wal = Wal::open(WalConfig { max_bytes: 100, ..WalConfig::new(dir.path()) }).unwrap();
        wal.append_blocking(vec![0; 50]).unwrap();
        let e = wal.append_blocking(vec![0; 50]).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::StorageFull);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn concurrent_appends_group_commit() {
        let dir = tempfile::tempdir().unwrap();
        let wal = Arc::new(Wal::open(WalConfig::new(dir.path())).unwrap());
        let mut tasks = Vec::new();
        for t in 0..8u8 {
            let wal = wal.clone();
            tasks.push(tokio::spawn(async move {
                for i in 0..100u8 {
                    wal.append(vec![t, i]).await.unwrap();
                }
            }));
        }
        for t in tasks {
            t.await.unwrap();
        }
        assert_eq!(wal.head(), 800);
        let mut lsns: Vec<u64> = all(&wal, 1).into_iter().map(|r| r.0).collect();
        lsns.dedup();
        assert_eq!(lsns, (1..=800).collect::<Vec<_>>());
    }
}
