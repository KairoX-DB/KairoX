//! The store queries read through: storage plus the newest readings that
//! swinging-door compression still keeps in memory
//! ([`kairox_ingest::compression`]).
//!
//! The swinging door stores a value only when a later one shows it is
//! needed. While a signal is steady or rises evenly that takes long, so
//! without this a live chart would stop at the last corner. In a cluster
//! the held value is on the node that owns the series; the others are asked
//! for theirs, only for metrics with a swinging-door rule.

use crate::{Api, AppState};
use kairox_cluster::async_trait;
use kairox_cluster::membership::HeldQuery;
use kairox_core::{Point, Result, Tags, Timestamp, WriteBatch};
use kairox_ingest::compression::Mode;
use kairox_storage::stream::{SeriesStream, Wins, overlay_streams};
use kairox_storage::{
    MetaStore, Metric, PointStore, ScanOptions, SeriesData, SeriesIndex, ServiceKeyStore, StorageTopology, TagFilter,
};
use std::collections::BTreeMap;
use std::sync::Arc;

/// Storage with the held readings of every node added to its answers.
pub fn store(api: &Arc<Api>) -> AppState {
    Arc::new(LiveStore(api.clone()))
}

struct LiveStore(Arc<Api>);

impl Api {
    /// This node's held values; with `discard`, drops them.
    pub(crate) fn held_here(&self, q: &HeldQuery) -> Vec<WriteBatch> {
        if q.discard {
            self.compressor.discard(&q.metric, q.start, q.end, |t| q.filter.matches(t));
            return Vec::new();
        }
        self.compressor.held(&q.metric, q.start, q.end, |t| q.filter.matches(t))
    }

    async fn held_everywhere(&self, q: &HeldQuery) -> Vec<WriteBatch> {
        let mut out = self.held_here(q);
        if let Some(c) = self.cluster() {
            out.extend(c.held(q).await);
        }
        out
    }
}

impl LiveStore {
    /// Values every node still holds for `metric`, for a read.
    async fn held(&self, metric: &str, start: Timestamp, end: Timestamp, filter: &TagFilter) -> Vec<WriteBatch> {
        match self.0.compressor.rule_for(metric) {
            Some(r) if r.mode == Mode::SwingingDoor => {
                let q = HeldQuery { metric: metric.into(), start, end, filter: filter.clone(), discard: false };
                self.0.held_everywhere(&q).await
            }
            _ => Vec::new(),
        }
    }

    /// Points are being deleted: drop the held ones too, or they would be
    /// stored after the delete.
    async fn discard(&self, metric: &str, start: Timestamp, end: Timestamp, filter: &TagFilter) {
        if self.0.compressor.rule_for(metric).is_some() {
            let q = HeldQuery { metric: metric.into(), start, end, filter: filter.clone(), discard: true };
            self.0.held_everywhere(&q).await;
        }
    }
}

/// Add held readings to an answer. A stored point wins over a held one of
/// the same time: it was released, or corrected, since.
fn add_held(data: &mut Vec<SeriesData>, held: Vec<WriteBatch>) {
    for b in held {
        let i = match data.binary_search_by(|s| s.tags.cmp(&b.tags)) {
            Ok(i) => i,
            Err(i) => {
                data.insert(i, SeriesData { tags: b.tags, points: Vec::new() });
                i
            }
        };
        let points = &mut data[i].points;
        for p in b.points {
            if let Err(at) = points.binary_search_by_key(&p.ts, |x| x.ts) {
                points.insert(at, p);
            }
        }
    }
}

#[async_trait]
impl PointStore for LiveStore {
    async fn write(&self, batches: Vec<WriteBatch>) -> Result<()> {
        self.0.store.write(batches).await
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
        // Held values first: one stored while the backend is read is then in
        // one of the two answers (or both), never in neither.
        let held = self.held(metric, start, end, filter).await;
        let mut data = self.0.store.scan_with(metric, start, end, filter, opts).await?;
        if !held.is_empty() {
            data.sort_by(|a, b| a.tags.cmp(&b.tags));
            add_held(&mut data, held);
        }
        Ok(data)
    }

    async fn scan_stream<'a>(
        &'a self,
        metric: &str,
        start: Timestamp,
        end: Timestamp,
        filter: &TagFilter,
        opts: ScanOptions,
    ) -> Result<Option<Vec<SeriesStream<'a>>>> {
        let held = self.held(metric, start, end, filter).await;
        let Some(streams) = self.0.store.scan_stream(metric, start, end, filter, opts).await? else {
            return Ok(None);
        };
        if held.is_empty() {
            return Ok(Some(streams));
        }
        // As in `scan_with`: the first held value of a timestamp stays.
        let mut added: BTreeMap<Tags, BTreeMap<Timestamp, Point>> = BTreeMap::new();
        for b in held {
            let series = added.entry(b.tags).or_default();
            for p in b.points {
                series.entry(p.ts).or_insert(p);
            }
        }
        let added = added.into_iter().map(|(tags, points)| (tags, points.into_values().collect())).collect();
        Ok(Some(overlay_streams(streams, added, Wins::Stored)))
    }

    async fn delete_range(&self, metric: &str, start: Timestamp, end: Timestamp, filter: &TagFilter) -> Result<()> {
        self.discard(metric, start, end, filter).await;
        self.0.store.delete_range(metric, start, end, filter).await
    }

    async fn delete_metric(&self, metric: &str) -> Result<()> {
        self.discard(metric, Timestamp::MIN, Timestamp::MAX, &TagFilter::all()).await;
        self.0.store.delete_metric(metric).await
    }

    /// Used by the compression job on old data, which leaves newer (held)
    /// values alone.
    async fn delete_series_ranges(&self, metric: &str, tags: &Tags, ranges: &[(Timestamp, Timestamp)]) -> Result<()> {
        self.0.store.delete_series_ranges(metric, tags, ranges).await
    }
}

// The first value of a series is always stored, so the index has every
// series a held value can belong to.
#[async_trait]
impl SeriesIndex for LiveStore {
    async fn metric_names(&self) -> Result<Vec<String>> {
        self.0.store.metric_names().await
    }
    async fn tag_names(&self) -> Result<Vec<String>> {
        self.0.store.tag_names().await
    }
    async fn tag_values(&self) -> Result<Vec<String>> {
        self.0.store.tag_values().await
    }
    async fn series_kinds(&self, metric: &str, tags: &Tags) -> Result<u8> {
        self.0.store.series_kinds(metric, tags).await
    }
    async fn series(&self, metric: &str, filter: &TagFilter, start: Timestamp, end: Timestamp) -> Result<Vec<Tags>> {
        self.0.store.series(metric, filter, start, end).await
    }
}

#[async_trait]
impl MetaStore for LiveStore {
    async fn health(&self) -> Result<()> {
        self.0.store.health().await
    }
    async fn status(&self) -> Vec<String> {
        self.0.store.status().await
    }
    fn metrics(&self) -> Vec<Metric> {
        self.0.store.metrics()
    }
    async fn try_lease(&self, name: &str, holder: &str, ttl: std::time::Duration) -> Result<bool> {
        self.0.store.try_lease(name, holder, ttl).await
    }
    async fn topology(&self) -> Result<Option<StorageTopology>> {
        self.0.store.topology().await
    }
    async fn set_copies(&self, copies: u32) -> Result<Vec<String>> {
        self.0.store.set_copies(copies).await
    }
}

#[async_trait]
impl ServiceKeyStore for LiveStore {
    async fn meta_service_keys(&self, service: &str) -> Result<Vec<String>> {
        self.0.store.meta_service_keys(service).await
    }
    async fn meta_keys(&self, service: &str, service_key: &str) -> Result<Vec<String>> {
        self.0.store.meta_keys(service, service_key).await
    }
    async fn meta_get(&self, service: &str, service_key: &str, key: &str) -> Result<Option<String>> {
        self.0.store.meta_get(service, service_key, key).await
    }
    async fn meta_put(&self, service: &str, service_key: &str, key: &str, value: &str) -> Result<()> {
        self.0.store.meta_put(service, service_key, key, value).await
    }
    async fn meta_delete(&self, service: &str, service_key: &str, key: &str) -> Result<()> {
        self.0.store.meta_delete(service, service_key, key).await
    }
}
