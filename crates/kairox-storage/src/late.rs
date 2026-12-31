//! Notes about periods that are over but got readings, corrections or
//! deletes afterwards, so that what was calculated from them can be
//! calculated again (ADR 0028).
//!
//! [`LateNotes`] wraps the backend itself, below the write-ahead log: every
//! way in (API, Kafka, imports, other nodes' logs) passes it. A note is
//! written after the readings are stored and before the write is reported
//! done, so after a crash the log repeats both. A failed note fails the
//! write, which is then repeated as well.
//!
//! Who wants notes is a list of [`Watch`]es. Each has its own reader name,
//! under which its notes are kept, so readers do not depend on each other.
//! A note is a key in the service keystore (service [`SERVICE`], service key
//! = the reader) and holds no readings. Every note has its own id: a reader
//! removes exactly the notes it has seen, never a newer one.
//!
//! A node does not repeat a note for [`REPEAT`]. Readers must therefore not
//! remove a note before it is [`QUIET_MS`] old: until then a reading may
//! have been stored without a note of its own.

use crate::stream::SeriesStream;
use crate::{
    MetaStore, Metric, PointStore, ScanOptions, SeriesData, SeriesIndex, ServiceKeyStore, Storage, StorageTopology,
    TagFilter,
};
use async_trait::async_trait;
use kairox_core::{Error, Result, Tags, Timestamp, WriteBatch};
use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

/// Service of the notes in the service keystore.
pub const SERVICE: &str = "_late";
/// How long a node does not repeat a note.
pub const REPEAT: Duration = Duration::from_secs(20);
/// Age from which a note may be removed; well above [`REPEAT`].
pub const QUIET_MS: i64 = 60_000;
/// A period counts as over this long before its end: the clocks of the
/// writer and the reader may differ a little.
const CLOCK_MARGIN_MS: i64 = 5_000;
/// Most notes one write makes per watch; the closest periods are joined.
const MAX_NOTES: usize = 64;

/// The period `[start, end)` that holds a timestamp.
pub type PeriodOf = Arc<dyn Fn(Timestamp) -> (Timestamp, Timestamp) + Send + Sync>;

/// One use of a metric whose results need its late values.
#[derive(Clone)]
pub struct Watch {
    /// Who reads the notes.
    pub reader: String,
    /// Which part of the reader's work they are for.
    pub part: usize,
    pub period: PeriodOf,
}

/// Watches by metric.
pub type ByMetric = HashMap<String, Vec<Watch>>;

/// The watches by metric, shared by the store and whoever keeps them current.
#[derive(Default)]
pub struct Watches {
    /// `None` until first set; writes wait for it, so nothing the log
    /// replays at start-up goes unnoticed.
    by_metric: RwLock<Option<Arc<ByMetric>>>,
    set: tokio::sync::Notify,
}

impl Watches {
    pub fn set(&self, by_metric: ByMetric) {
        *self.by_metric.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(by_metric));
        self.set.notify_waiters();
    }

    fn current(&self) -> Option<Arc<ByMetric>> {
        self.by_metric.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    async fn get(&self) -> Arc<ByMetric> {
        loop {
            let changed = self.set.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if let Some(w) = self.current() {
                return w;
            }
            changed.await;
        }
    }
}

/// A note as stored: `part:start:end:written:id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub key: String,
    pub part: usize,
    /// `[start, end)`.
    pub start: Timestamp,
    pub end: Timestamp,
    /// When it was written, by the writer's clock.
    pub written: Timestamp,
}

impl Note {
    fn parse(key: String) -> Option<Note> {
        let mut f = key.split(':');
        let part = f.next()?.parse().ok()?;
        let start = f.next()?.parse().ok()?;
        let end = f.next()?.parse().ok()?;
        let written = f.next()?.parse().ok()?;
        Some(Note { part, start, end, written, key })
    }
}

/// The notes waiting for `reader`.
pub async fn notes<S: ServiceKeyStore + ?Sized>(store: &S, reader: &str) -> Result<Vec<Note>> {
    Ok(store.meta_keys(SERVICE, reader).await?.into_iter().filter_map(Note::parse).collect())
}

pub async fn remove<S: ServiceKeyStore + ?Sized>(store: &S, reader: &str, notes: &[Note]) -> Result<()> {
    for n in notes {
        store.meta_delete(SERVICE, reader, &n.key).await?;
    }
    Ok(())
}

tokio::task_local! {
    static NOTE_SERIES_DELETES: ();
}

/// Run `f` so that `delete_series_ranges` in it leaves notes. Otherwise it
/// does not: compressing history deletes points without changing what they say.
pub async fn noting_series_deletes<F: std::future::Future>(f: F) -> F::Output {
    NOTE_SERIES_DELETES.scope((), f).await
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

/// Join the closest of the sorted, disjoint `ranges` until at most `max` are left.
fn join_closest(ranges: Vec<(i64, i64)>, max: usize) -> Vec<(i64, i64)> {
    // Touching ranges first.
    let mut out: Vec<(i64, i64)> = Vec::new();
    for (s, e) in ranges {
        match out.last_mut() {
            Some(l) if s <= l.1 => l.1 = l.1.max(e),
            _ => out.push((s, e)),
        }
    }
    if out.len() <= max {
        return out;
    }
    let mut gaps: Vec<(i64, usize)> = (1..out.len()).map(|i| (out[i].0 - out[i - 1].1, i)).collect();
    gaps.sort_unstable_by(|a, b| b.cmp(a));
    let split: BTreeSet<usize> = gaps[..max - 1].iter().map(|g| g.1).collect();
    let mut joined: Vec<(i64, i64)> = Vec::with_capacity(max);
    for (i, r) in out.into_iter().enumerate() {
        match joined.last_mut() {
            Some(l) if !split.contains(&i) => l.1 = r.1,
            _ => joined.push(r),
        }
    }
    joined
}

/// Reader, part and period start of a note.
type NoteId = (String, usize, i64);

/// A backend that notes late changes (see the module).
pub struct LateNotes<S: ?Sized> {
    watches: Arc<Watches>,
    /// What this node noted within [`REPEAT`].
    recent: Mutex<HashMap<NoteId, Instant>>,
    /// Makes ids unique: random per process, then counted.
    node: String,
    count: AtomicU64,
    inner: Arc<S>,
}

impl<S: Storage + ?Sized> LateNotes<S> {
    /// `node`: an id no other process uses.
    pub fn new(inner: Arc<S>, watches: Arc<Watches>, node: String) -> Self {
        LateNotes { watches, recent: Default::default(), node, count: Default::default(), inner }
    }

    async fn put(&self, w: &Watch, ranges: Vec<(i64, i64)>) -> Result<()> {
        for (s, e) in ranges {
            let id = self.count.fetch_add(1, Ordering::Relaxed);
            let key = format!("{}:{s}:{e}:{}:{}-{id}", w.part, now_ms(), self.node);
            self.inner
                .meta_put(SERVICE, &w.reader, &key, "")
                .await
                // Repeat the write until it works; never set it aside as bad data.
                .map_err(|e| Error::Unavailable(format!("note a late change: {e}")))?;
        }
        Ok(())
    }

    /// Note the periods of `timestamps` that are over. Called after the
    /// readings were stored.
    async fn note_points(&self, touched: HashMap<String, Vec<Timestamp>>, watches: &ByMetric) -> Result<()> {
        for (metric, times) in &touched {
            for w in &watches[metric] {
                let open = (w.period)(now_ms().saturating_add(CLOCK_MARGIN_MS)).0;
                let mut periods: BTreeSet<(i64, i64)> = BTreeSet::new();
                let mut last = (0, 0);
                for &t in times.iter().filter(|t| **t < open) {
                    if t < last.0 || t >= last.1 {
                        last = (w.period)(t);
                        periods.insert(last);
                    }
                }
                if periods.is_empty() {
                    continue;
                }
                let id = |s: i64| (w.reader.clone(), w.part, s);
                {
                    let mut recent = self.recent.lock().unwrap_or_else(|e| e.into_inner());
                    if recent.len() > 10_000 {
                        recent.retain(|_, at| at.elapsed() < REPEAT);
                    }
                    periods.retain(|(s, _)| recent.get(&id(*s)).is_none_or(|at| at.elapsed() >= REPEAT));
                }
                // Counted from before the note is written, so it ends early rather than late.
                let at = Instant::now();
                self.put(w, join_closest(periods.iter().copied().collect(), MAX_NOTES)).await?;
                let mut recent = self.recent.lock().unwrap_or_else(|e| e.into_inner());
                for (s, _) in periods {
                    recent.insert(id(s), at);
                }
            }
        }
        Ok(())
    }

    /// Note that `[start, end]` of `metric` was, or will be, deleted.
    async fn note_deleted(&self, metric: &str, ranges: &[(Timestamp, Timestamp)]) -> Result<()> {
        for w in self.watches.get().await.get(metric).into_iter().flatten() {
            let mut r: Vec<(i64, i64)> = ranges.iter().map(|(s, e)| (*s, e.saturating_add(1))).collect();
            r.sort_unstable();
            self.put(w, join_closest(r, MAX_NOTES)).await?;
        }
        Ok(())
    }
}

#[async_trait]
impl<S: Storage + ?Sized> PointStore for LateNotes<S> {
    async fn write(&self, batches: Vec<WriteBatch>) -> Result<()> {
        let watches = self.watches.get().await;
        if watches.is_empty() || !batches.iter().any(|b| watches.contains_key(&b.name)) {
            return self.inner.write(batches).await;
        }
        let mut touched: HashMap<String, Vec<Timestamp>> = HashMap::new();
        for b in batches.iter().filter(|b| watches.contains_key(&b.name)) {
            touched.entry(b.name.clone()).or_default().extend(b.points.iter().map(|p| p.ts));
        }
        self.inner.write(batches).await?;
        self.note_points(touched, &watches).await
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

    async fn scan_stream<'a>(
        &'a self,
        metric: &str,
        start: Timestamp,
        end: Timestamp,
        filter: &TagFilter,
        opts: ScanOptions,
    ) -> Result<Option<Vec<SeriesStream<'a>>>> {
        self.inner.scan_stream(metric, start, end, filter, opts).await
    }

    // A delete is not in the log. Noted before, a crash halfway is noticed;
    // noted after, a recalculation during the delete is done again.
    async fn delete_range(&self, metric: &str, start: Timestamp, end: Timestamp, filter: &TagFilter) -> Result<()> {
        self.note_deleted(metric, &[(start, end)]).await?;
        self.inner.delete_range(metric, start, end, filter).await?;
        self.note_deleted(metric, &[(start, end)]).await
    }

    async fn delete_metric(&self, metric: &str) -> Result<()> {
        let all = [(kairox_core::time::MIN_TIME, kairox_core::time::MAX_TIME)];
        self.note_deleted(metric, &all).await?;
        self.inner.delete_metric(metric).await?;
        self.note_deleted(metric, &all).await
    }

    async fn delete_series_ranges(&self, metric: &str, tags: &Tags, ranges: &[(Timestamp, Timestamp)]) -> Result<()> {
        let noting = NOTE_SERIES_DELETES.try_with(|_| ()).is_ok();
        if noting {
            self.note_deleted(metric, ranges).await?;
        }
        self.inner.delete_series_ranges(metric, tags, ranges).await?;
        if noting {
            self.note_deleted(metric, ranges).await?;
        }
        Ok(())
    }
}

#[async_trait]
impl<S: Storage + ?Sized> SeriesIndex for LateNotes<S> {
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
impl<S: Storage + ?Sized> MetaStore for LateNotes<S> {
    async fn health(&self) -> Result<()> {
        self.inner.health().await
    }
    async fn status(&self) -> Vec<String> {
        self.inner.status().await
    }
    fn metrics(&self) -> Vec<Metric> {
        self.inner.metrics()
    }
    async fn try_lease(&self, name: &str, holder: &str, ttl: Duration) -> Result<bool> {
        self.inner.try_lease(name, holder, ttl).await
    }
    async fn topology(&self) -> Result<Option<StorageTopology>> {
        self.inner.topology().await
    }
    async fn set_copies(&self, copies: u32) -> Result<Vec<String>> {
        self.inner.set_copies(copies).await
    }
    async fn boots(&self) -> Result<Option<std::collections::BTreeMap<String, Option<i64>>>> {
        self.inner.boots().await
    }
    // The latest notes may be lost as well: note again what is written again.
    fn forget_written(&self) {
        self.recent.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.inner.forget_written();
    }
}

#[async_trait]
impl<S: Storage + ?Sized> ServiceKeyStore for LateNotes<S> {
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
    use kairox_core::{Point, Value};

    const H: i64 = 3_600_000;

    fn hourly(reader: &str) -> Watch {
        Watch { reader: reader.into(), part: 0, period: Arc::new(|t| (t - t.rem_euclid(H), t - t.rem_euclid(H) + H)) }
    }

    fn batch(metric: &str, times: impl IntoIterator<Item = i64>) -> Vec<WriteBatch> {
        let points = times.into_iter().map(|t| Point::new(t, Value::Long(1))).collect();
        vec![WriteBatch { name: metric.into(), tags: [("h".to_string(), "a".to_string())].into(), points }]
    }

    fn store(watched: &[(&str, &str)]) -> LateNotes<MemoryStore> {
        let w = Arc::new(Watches::default());
        let mut m: HashMap<String, Vec<Watch>> = HashMap::new();
        for (metric, reader) in watched {
            m.entry(metric.to_string()).or_default().push(hourly(reader));
        }
        w.set(m);
        LateNotes::new(Arc::new(MemoryStore::new()), w, "n1".into())
    }

    async fn ranges(s: &LateNotes<MemoryStore>, reader: &str) -> Vec<(i64, i64)> {
        let mut r: Vec<_> = notes(s, reader).await.unwrap().iter().map(|n| (n.start, n.end)).collect();
        r.sort_unstable();
        r
    }

    /// Counts restarts like Cassandra; only what the test needs.
    struct Restarting(MemoryStore, AtomicU64);

    #[async_trait]
    impl PointStore for Restarting {
        async fn write(&self, b: Vec<WriteBatch>) -> Result<()> {
            self.0.write(b).await
        }
        async fn scan(&self, m: &str, s: Timestamp, e: Timestamp, f: &TagFilter) -> Result<Vec<SeriesData>> {
            self.0.scan(m, s, e, f).await
        }
        async fn delete_range(&self, m: &str, s: Timestamp, e: Timestamp, f: &TagFilter) -> Result<()> {
            self.0.delete_range(m, s, e, f).await
        }
        async fn delete_metric(&self, m: &str) -> Result<()> {
            self.0.delete_metric(m).await
        }
    }

    #[async_trait]
    impl SeriesIndex for Restarting {
        async fn metric_names(&self) -> Result<Vec<String>> {
            self.0.metric_names().await
        }
        async fn tag_names(&self) -> Result<Vec<String>> {
            self.0.tag_names().await
        }
        async fn tag_values(&self) -> Result<Vec<String>> {
            self.0.tag_values().await
        }
        async fn series(&self, m: &str, f: &TagFilter, s: Timestamp, e: Timestamp) -> Result<Vec<Tags>> {
            self.0.series(m, f, s, e).await
        }
    }

    #[async_trait]
    impl MetaStore for Restarting {
        async fn health(&self) -> Result<()> {
            Ok(())
        }
        async fn boots(&self) -> Result<Option<std::collections::BTreeMap<String, Option<i64>>>> {
            Ok(Some([("node".to_string(), Some(self.1.load(Ordering::SeqCst) as i64))].into()))
        }
    }

    #[async_trait]
    impl ServiceKeyStore for Restarting {
        async fn meta_keys(&self, s: &str, k: &str) -> Result<Vec<String>> {
            self.0.meta_keys(s, k).await
        }
        async fn meta_put(&self, s: &str, k: &str, key: &str, v: &str) -> Result<()> {
            self.0.meta_put(s, k, key, v).await
        }
        async fn meta_delete(&self, s: &str, k: &str, key: &str) -> Result<()> {
            self.0.meta_delete(s, k, key).await
        }
    }

    /// A crash of the database can take the latest notes with it. The log
    /// writes the readings again (ADR 0027), which must note them again too.
    #[tokio::test(flavor = "multi_thread")]
    async fn notes_lost_in_a_database_crash_are_written_again() {
        use crate::buffered::{BufferConfig, BufferedStore};
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(Restarting(MemoryStore::new(), AtomicU64::new(1)));
        let w = Arc::new(Watches::default());
        w.set([("m".to_string(), vec![hourly("r")])].into());
        let cfg = BufferConfig {
            confirm_hold: Duration::from_secs(60),
            ..BufferConfig::new(kairox_wal::WalConfig::new(dir.path()))
        };
        let s = BufferedStore::open(Arc::new(LateNotes::new(db.clone(), w, "n1".into())), cfg).unwrap();
        s.write(batch("m", [H])).await.unwrap();
        s.flush(Duration::from_secs(5)).await.unwrap();
        let lost = notes(db.as_ref(), "r").await.unwrap();
        assert_eq!(lost.len(), 1);
        remove(db.as_ref(), "r", &lost).await.unwrap();
        db.1.fetch_add(1, Ordering::SeqCst);
        for _ in 0..500 {
            if !notes(db.as_ref(), "r").await.unwrap().is_empty() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the note was not written again");
    }

    #[tokio::test]
    async fn notes_only_periods_that_are_over() {
        let s = store(&[("m", "r1"), ("m", "r2")]);
        let open = now_ms() - now_ms().rem_euclid(H);
        s.write(batch("other", [open - 5 * H])).await.unwrap();
        s.write(batch("m", [open + H, open + 2 * H])).await.unwrap();
        assert!(ranges(&s, "r1").await.is_empty(), "newer readings leave no note");

        // Two hours next to each other, one apart, many readings.
        let late = (0..100).map(|i| open - 5 * H + i * 60_000).chain([open - 9 * H]);
        s.write(batch("m", late)).await.unwrap();
        let want = [(open - 9 * H, open - 8 * H), (open - 5 * H, open - 3 * H)];
        assert_eq!(ranges(&s, "r1").await, want);
        assert_eq!(ranges(&s, "r2").await, want, "each reader has its own notes");

        s.write(batch("m", [open - 5 * H + 7])).await.unwrap();
        assert_eq!(ranges(&s, "r1").await.len(), 2, "not repeated at once");
        // Later it is, and as a note of its own.
        s.recent.lock().unwrap().clear();
        s.write(batch("m", [open - 9 * H + 7])).await.unwrap();
        assert_eq!(ranges(&s, "r1").await.len(), 3);

        let all = notes(&s, "r1").await.unwrap();
        remove(&s, "r1", &all[..1]).await.unwrap();
        assert_eq!(ranges(&s, "r1").await.len(), 2);
        assert_eq!(ranges(&s, "r2").await.len(), 3);
    }

    #[tokio::test]
    async fn notes_deletes() {
        let s = store(&[("m", "r")]);
        s.write(batch("other", [1])).await.unwrap();
        s.delete_range("m", 5, 10, &TagFilter::all()).await.unwrap();
        assert_eq!(ranges(&s, "r").await, [(5, 11), (5, 11)], "before and after");
        let tags: Tags = [("h".to_string(), "a".to_string())].into();
        s.delete_series_ranges("m", &tags, &[(1, 1)]).await.unwrap();
        assert_eq!(ranges(&s, "r").await.len(), 2, "compressing history leaves no note");
        noting_series_deletes(s.delete_series_ranges("m", &tags, &[(1, 1)])).await.unwrap();
        assert_eq!(ranges(&s, "r").await.len(), 4);
        s.delete_metric("m").await.unwrap();
        assert_eq!(ranges(&s, "r").await.len(), 6);
    }

    #[tokio::test]
    async fn writes_wait_for_the_first_watches() {
        let w = Arc::new(Watches::default());
        let s = Arc::new(LateNotes::new(Arc::new(MemoryStore::new()), w.clone(), "n".into()));
        let write = tokio::spawn({
            let s = s.clone();
            async move { s.write(batch("m", [H])).await }
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!write.is_finished());
        w.set([("m".to_string(), vec![hourly("r")])].into());
        write.await.unwrap().unwrap();
        assert_eq!(ranges(&s, "r").await, [(H, 2 * H)]);
    }

    #[test]
    fn joins_the_closest_ranges() {
        let r = vec![(0, 1), (1, 2), (3, 4), (10, 11), (20, 21)];
        assert_eq!(join_closest(r.clone(), 9), [(0, 2), (3, 4), (10, 11), (20, 21)]);
        assert_eq!(join_closest(r.clone(), 2), [(0, 11), (20, 21)]);
        assert_eq!(join_closest(r, 1), [(0, 21)]);
    }
}
