//! In-memory backend, optionally persisted with the write-ahead log.
//! Used for tests, development and single-node demos. All data must fit in
//! RAM; there is no compaction or retention.

use crate::stream::{Chunk, SeriesStream};
use crate::{MetaStore, PointStore, ScanOptions, SeriesData, SeriesIndex, ServiceKeyStore, TagFilter};
use async_trait::async_trait;
use futures::StreamExt;
use kairox_core::{Point, Result, Tags, Timestamp, Value, WriteBatch};
use kairox_wal::{Wal, WalConfig, codec};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::RwLock;

/// One series: timestamp -> point.
type Series = BTreeMap<Timestamp, Point>;

#[derive(Default)]
struct Index {
    /// metric -> tag set -> series
    metrics: HashMap<String, BTreeMap<Tags, Series>>,
    tag_names: BTreeSet<String>,
    tag_values: BTreeSet<String>,
}

impl Index {
    fn apply(&mut self, name: String, tags: Tags, points: Vec<Point>) {
        for (k, v) in &tags {
            if !self.tag_names.contains(k) {
                self.tag_names.insert(k.clone());
            }
            if !self.tag_values.contains(v) {
                self.tag_values.insert(v.clone());
            }
        }
        self.metrics.entry(name).or_default().entry(tags).or_default().extend(points.into_iter().map(|p| (p.ts, p)));
    }
}

/// (service, service key, key) -> value.
type Metadata = BTreeMap<(String, String, String), String>;

pub struct MemoryStore {
    index: RwLock<Index>,
    meta: RwLock<Metadata>,
    /// Held while a metadata change is logged and applied, so a replay ends
    /// with the same value.
    meta_order: tokio::sync::Mutex<()>,
    /// Persistence: every write and delete is logged and replayed on open.
    /// The log is never truncated.
    wal: Option<Wal>,
}

/// WAL record kinds of the memory store (first payload byte).
const REC_WRITE: u8 = 0;
const REC_DELETE_RANGE: u8 = 1;
const REC_DELETE_METRIC: u8 = 2;
/// Metadata put or delete: four length-prefixed strings, the value absent for a delete.
const REC_META: u8 = 3;
/// Point ranges of one exact series: tags as written, points start/end pairs.
const REC_DELETE_EXACT: u8 = 4;

impl MemoryStore {
    /// No persistence at all.
    pub fn new() -> Self {
        MemoryStore {
            index: RwLock::new(Index::default()),
            meta: RwLock::default(),
            meta_order: Default::default(),
            wal: None,
        }
    }

    /// Persist to `dir/memory-wal/`, replaying it on open.
    pub fn open(dir: &Path) -> Result<Self> {
        let wal = Wal::open(WalConfig { max_bytes: u64::MAX, ..WalConfig::new(dir.join("memory-wal")) })?;
        let store = MemoryStore::new();
        let mut reader = wal.reader(1);
        loop {
            let recs = reader.read(64 << 20)?;
            if recs.is_empty() {
                break;
            }
            for (lsn, rec) in recs {
                if let Err(e) = store.replay(&rec) {
                    tracing::warn!(lsn, error = %e, "memory store: skipping bad wal record");
                }
            }
        }
        Ok(MemoryStore { wal: Some(wal), ..store })
    }

    fn replay(&self, rec: &[u8]) -> std::io::Result<()> {
        let bad = || std::io::Error::new(std::io::ErrorKind::InvalidData, "bad record");
        let (&kind, body) = rec.split_first().ok_or_else(bad)?;
        match kind {
            REC_WRITE => self.apply_write(codec::decode(body)?),
            REC_DELETE_RANGE | REC_DELETE_METRIC => {
                let mut b = codec::decode(body)?;
                let d = b.pop().ok_or_else(bad)?;
                if kind == REC_DELETE_METRIC {
                    self.apply_delete_metric(&d.name);
                } else {
                    let (start, end) = match d.points.as_slice() {
                        [s, e] => (s.ts, e.ts),
                        _ => return Err(bad()),
                    };
                    let filter = TagFilter { tags: d.tags.into_iter().map(|(k, v)| (k, split_values(&v))).collect() };
                    self.apply_delete_range(&d.name, start, end, &filter);
                }
            }
            REC_DELETE_EXACT => {
                let d = codec::decode(body)?.pop().ok_or_else(bad)?;
                let ranges: Vec<(Timestamp, Timestamp)> =
                    d.points.chunks(2).filter(|c| c.len() == 2).map(|c| (c[0].ts, c[1].ts)).collect();
                self.apply_delete_exact(&d.name, &d.tags, &ranges);
            }
            REC_META => {
                let (mut f, _) = decode_strings(body, 4).ok_or_else(bad)?;
                let value = f.pop().flatten();
                match (f[0].as_deref(), f[1].as_deref(), f[2].as_deref()) {
                    (Some(s), Some(k), Some(n)) => self.apply_meta(s, k, n, value),
                    _ => return Err(bad()),
                }
            }
            _ => return Err(bad()),
        }
        Ok(())
    }

    fn apply_meta(&self, service: &str, service_key: &str, key: &str, value: Option<String>) {
        let mut m = self.meta.write().unwrap_or_else(|e| e.into_inner());
        let k = (service.to_string(), service_key.to_string(), key.to_string());
        match value {
            Some(v) => m.insert(k, v),
            None => m.remove(&k),
        };
    }

    async fn log_meta(&self, fields: [Option<&str>; 4]) -> Result<()> {
        if let Some(wal) = &self.wal {
            let mut rec = vec![REC_META];
            for f in fields {
                match f {
                    Some(s) => {
                        rec.extend((s.len() as u32).to_le_bytes());
                        rec.extend(s.as_bytes());
                    }
                    None => rec.extend(u32::MAX.to_le_bytes()),
                }
            }
            wal.append(rec).await?;
        }
        Ok(())
    }

    async fn log(&self, kind: u8, batches: &[WriteBatch]) -> Result<()> {
        if let Some(wal) = &self.wal {
            let mut rec = vec![kind];
            rec.extend(codec::encode(batches));
            wal.append(rec).await?;
        }
        Ok(())
    }

    fn apply_write(&self, batches: Vec<WriteBatch>) {
        let mut idx = self.index.write().unwrap_or_else(|e| e.into_inner());
        for b in batches {
            idx.apply(b.name, b.tags, b.points);
        }
    }

    fn apply_delete_range(&self, metric: &str, start: Timestamp, end: Timestamp, filter: &TagFilter) {
        let mut idx = self.index.write().unwrap_or_else(|e| e.into_inner());
        if let Some(series) = idx.metrics.get_mut(metric) {
            for (tags, pts) in series.iter_mut() {
                if filter.matches(tags) && start <= end {
                    let doomed: Vec<Timestamp> = pts.range(start..=end).map(|(t, _)| *t).collect();
                    for t in doomed {
                        pts.remove(&t);
                    }
                }
            }
            series.retain(|_, pts| !pts.is_empty());
            if series.is_empty() {
                idx.metrics.remove(metric);
            }
        }
    }

    fn apply_delete_exact(&self, metric: &str, tags: &Tags, ranges: &[(Timestamp, Timestamp)]) {
        let mut idx = self.index.write().unwrap_or_else(|e| e.into_inner());
        if let Some(series) = idx.metrics.get_mut(metric) {
            if let Some(pts) = series.get_mut(tags) {
                for &(s, e) in ranges {
                    if s <= e {
                        let doomed: Vec<Timestamp> = pts.range(s..=e).map(|(t, _)| *t).collect();
                        for t in doomed {
                            pts.remove(&t);
                        }
                    }
                }
            }
            series.retain(|_, pts| !pts.is_empty());
            if series.is_empty() {
                idx.metrics.remove(metric);
            }
        }
    }

    fn apply_delete_metric(&self, metric: &str) {
        self.index.write().unwrap_or_else(|e| e.into_inner()).metrics.remove(metric);
    }
}

/// Tag filter values are stored in delete records joined by `\u{1}`.
fn split_values(v: &str) -> Vec<String> {
    v.split('\u{1}').map(str::to_string).collect()
}

impl Default for MemoryStore {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl SeriesIndex for MemoryStore {
    async fn metric_names(&self) -> Result<Vec<String>> {
        let idx = self.index.read().unwrap_or_else(|e| e.into_inner());
        let mut v: Vec<String> = idx.metrics.keys().cloned().collect();
        v.sort();
        Ok(v)
    }

    async fn tag_names(&self) -> Result<Vec<String>> {
        Ok(self.index.read().unwrap_or_else(|e| e.into_inner()).tag_names.iter().cloned().collect())
    }

    async fn tag_values(&self) -> Result<Vec<String>> {
        Ok(self.index.read().unwrap_or_else(|e| e.into_inner()).tag_values.iter().cloned().collect())
    }

    async fn series(&self, metric: &str, filter: &TagFilter, start: Timestamp, end: Timestamp) -> Result<Vec<Tags>> {
        let idx = self.index.read().unwrap_or_else(|e| e.into_inner());
        let Some(series) = idx.metrics.get(metric) else { return Ok(Vec::new()) };
        if start > end {
            return Ok(Vec::new());
        }
        Ok(series
            .iter()
            .filter(|(tags, pts)| filter.matches(tags) && pts.range(start..=end).next().is_some())
            .map(|(tags, _)| tags.clone())
            .collect())
    }
}

#[async_trait]
impl PointStore for MemoryStore {
    async fn write(&self, batches: Vec<WriteBatch>) -> Result<()> {
        self.log(REC_WRITE, &batches).await?;
        self.apply_write(batches);
        Ok(())
    }

    async fn scan(
        &self,
        metric: &str,
        start: Timestamp,
        end: Timestamp,
        filter: &TagFilter,
    ) -> Result<Vec<SeriesData>> {
        let idx = self.index.read().unwrap_or_else(|e| e.into_inner());
        let Some(series) = idx.metrics.get(metric) else { return Ok(Vec::new()) };
        if start > end {
            return Ok(Vec::new());
        }
        Ok(series
            .iter()
            .filter(|(tags, _)| filter.matches(tags))
            .map(|(tags, pts)| SeriesData {
                tags: tags.clone(),
                points: pts.range(start..=end).map(|(_, p)| p.clone()).collect(),
            })
            .filter(|s| !s.points.is_empty())
            .collect())
    }

    async fn scan_stream<'a>(
        &'a self,
        metric: &str,
        start: Timestamp,
        end: Timestamp,
        filter: &TagFilter,
        _opts: ScanOptions,
    ) -> Result<Option<Vec<SeriesStream<'a>>>> {
        let data = self.scan(metric, start, end, filter).await?;
        let streams = data.into_iter().map(|s| SeriesStream {
            tags: s.tags,
            chunks: futures::stream::iter([Ok(vec![Chunk::Points(s.points)])]).boxed(),
        });
        Ok(Some(streams.collect()))
    }

    async fn delete_range(&self, metric: &str, start: Timestamp, end: Timestamp, filter: &TagFilter) -> Result<()> {
        if self.wal.is_some() {
            let rec = WriteBatch {
                name: metric.to_string(),
                tags: filter.tags.iter().map(|(k, v)| (k.clone(), v.join("\u{1}"))).collect(),
                points: vec![Point::new(start, Value::Long(0)), Point::new(end, Value::Long(0))],
            };
            self.log(REC_DELETE_RANGE, &[rec]).await?;
        }
        self.apply_delete_range(metric, start, end, filter);
        Ok(())
    }

    async fn delete_series_ranges(&self, metric: &str, tags: &Tags, ranges: &[(Timestamp, Timestamp)]) -> Result<()> {
        if self.wal.is_some() {
            let points = ranges
                .iter()
                .flat_map(|&(s, e)| [Point::new(s, Value::Long(0)), Point::new(e, Value::Long(0))])
                .collect();
            let rec = WriteBatch { name: metric.to_string(), tags: tags.clone(), points };
            self.log(REC_DELETE_EXACT, &[rec]).await?;
        }
        self.apply_delete_exact(metric, tags, ranges);
        Ok(())
    }

    async fn delete_metric(&self, metric: &str) -> Result<()> {
        let rec = WriteBatch { name: metric.to_string(), tags: Tags::new(), points: vec![] };
        self.log(REC_DELETE_METRIC, &[rec]).await?;
        self.apply_delete_metric(metric);
        Ok(())
    }
}

#[async_trait]
impl MetaStore for MemoryStore {
    async fn health(&self) -> Result<()> {
        Ok(())
    }

    /// No other node shares this store: the lease is always granted.
    async fn try_lease(&self, _name: &str, _holder: &str, _ttl: std::time::Duration) -> Result<bool> {
        Ok(true)
    }
}

#[async_trait]
impl ServiceKeyStore for MemoryStore {
    async fn meta_service_keys(&self, service: &str) -> Result<Vec<String>> {
        let m = self.meta.read().unwrap_or_else(|e| e.into_inner());
        let keys: BTreeSet<String> = m.keys().filter(|k| k.0 == service).map(|k| k.1.clone()).collect();
        Ok(keys.into_iter().collect())
    }

    async fn meta_keys(&self, service: &str, service_key: &str) -> Result<Vec<String>> {
        let m = self.meta.read().unwrap_or_else(|e| e.into_inner());
        Ok(m.keys().filter(|k| k.0 == service && k.1 == service_key).map(|k| k.2.clone()).collect())
    }

    async fn meta_get(&self, service: &str, service_key: &str, key: &str) -> Result<Option<String>> {
        let m = self.meta.read().unwrap_or_else(|e| e.into_inner());
        Ok(m.get(&(service.to_string(), service_key.to_string(), key.to_string())).cloned())
    }

    async fn meta_put(&self, service: &str, service_key: &str, key: &str, value: &str) -> Result<()> {
        let _order = self.meta_order.lock().await;
        self.log_meta([Some(service), Some(service_key), Some(key), Some(value)]).await?;
        self.apply_meta(service, service_key, key, Some(value.to_string()));
        Ok(())
    }

    async fn meta_delete(&self, service: &str, service_key: &str, key: &str) -> Result<()> {
        let _order = self.meta_order.lock().await;
        self.log_meta([Some(service), Some(service_key), Some(key), None]).await?;
        self.apply_meta(service, service_key, key, None);
        Ok(())
    }
}

/// `n` length-prefixed strings (`u32::MAX` length = absent); the rest of the input.
fn decode_strings(mut b: &[u8], n: usize) -> Option<(Vec<Option<String>>, &[u8])> {
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let len = u32::from_le_bytes(b.get(..4)?.try_into().ok()?);
        b = &b[4..];
        if len == u32::MAX {
            out.push(None);
        } else {
            let (s, rest) = (b.get(..len as usize)?, &b[len as usize..]);
            out.push(Some(String::from_utf8(s.to_vec()).ok()?));
            b = rest;
        }
    }
    Some((out, b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn conformance_in_memory() {
        crate::conformance::run_all(&MemoryStore::new()).await;
    }

    #[tokio::test]
    async fn survives_reopen_including_deletes() {
        let dir = tempfile::tempdir().unwrap();
        {
            let s = MemoryStore::open(dir.path()).unwrap();
            crate::conformance::run_all(&s).await;
            s.meta_put("svc", "k", "kept", "v").await.unwrap();
            s.meta_put("svc", "k", "dropped", "v").await.unwrap();
            s.meta_delete("svc", "k", "dropped").await.unwrap();
        }
        let s = MemoryStore::open(dir.path()).unwrap();
        assert_eq!(s.meta_keys("svc", "k").await.unwrap(), ["kept"], "metadata replayed");
        let names = s.metric_names().await.unwrap();
        assert!(names.contains(&"conf.cpu".to_string()));
        assert!(!names.contains(&"conf.gone".to_string()), "metric delete replayed");
        let got = s.scan("conf.del", 0, 100, &TagFilter::all()).await.unwrap();
        assert_eq!(got.len(), 1, "range delete replayed: {got:?}");
    }

    /// Concurrent writes of one key are logged in the order they are
    /// applied, so a restart brings back the value readers saw last.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn concurrent_metadata_writes_survive_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let s = std::sync::Arc::new(MemoryStore::open(dir.path()).unwrap());
        for k in 0..50 {
            let writes = (0..16).map(|v| {
                let s = s.clone();
                tokio::spawn(async move { s.meta_put("svc", "k", &k.to_string(), &v.to_string()).await.unwrap() })
            });
            for w in writes.collect::<Vec<_>>() {
                w.await.unwrap();
            }
        }
        let live = s.meta.read().unwrap().clone();
        drop(s);
        let replayed = MemoryStore::open(dir.path()).unwrap().meta.read().unwrap().clone();
        assert_eq!(live, replayed);
    }
}
