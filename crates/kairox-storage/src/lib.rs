//! Storage translation layer.
//!
//! Every read and write in KairoX goes through these traits, so Cassandra is
//! one implementation and Postgres can be added later without touching
//! ingest, query or UI code (ADR 0002).
//!
//! | Trait           | Responsibility                                                   |
//! |-----------------|------------------------------------------------------------------|
//! | [`SeriesIndex`] | metric + tags to series, tag filter lookup, metric/tag names     |
//! | [`PointStore`]  | write points, read a series over a time range, delete            |
//! | [`MetaStore`]   | health, status, leases and storage layout                        |
//! | [`ServiceKeyStore`] | state of services and extensions (KairosDB's metadata)       |
//!
//! A backend is done when it passes [`conformance`] (run it from the
//! backend's own tests). [`buffered::BufferedStore`] wraps any backend with
//! the write-ahead log so writes are acknowledged once on local disk.

pub mod buffered;
pub mod conformance;
pub mod memory;
pub mod records;
pub mod scope;
pub mod stream;

use async_trait::async_trait;
use kairox_core::{Point, Result, Tags, Timestamp, WriteBatch};
use std::collections::BTreeMap;
use stream::SeriesStream;

/// Which series of a metric to read: for every tag key listed, the series
/// must carry one of the listed values (AND across keys, OR within a key).
/// An empty filter matches every series.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct TagFilter {
    pub tags: BTreeMap<String, Vec<String>>,
}

/// How to read points; backends ignore what they do not support.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ScanOptions {
    /// Split reads: read each series as several time slices side by side.
    /// `None` uses the backend's setting.
    pub split_reads: Option<bool>,
}

/// How many cores a query may use to decode what it reads. A query runs
/// inside [`cores::scope`]; stores take a [`cores::permit`] for each piece
/// of work they hand to another thread.
pub mod cores {
    use std::sync::Arc;
    use tokio::sync::{OwnedSemaphorePermit, Semaphore};

    tokio::task_local! {
        static DECODERS: Option<Arc<Semaphore>>;
    }

    /// Run `f` decoding on every core (`all`), or on one at a time.
    pub async fn scope<F: std::future::Future>(all: bool, f: F) -> F::Output {
        let one = (!all).then(|| Arc::new(Semaphore::new(1)));
        DECODERS.scope(one, f).await
    }

    /// Wait until the current query may start another decoder; hold the
    /// result while decoding. `None`: no limit.
    pub async fn permit() -> Option<OwnedSemaphorePermit> {
        let slots = DECODERS.try_with(Clone::clone).ok().flatten()?;
        slots.acquire_owned().await.ok()
    }
}

/// Answers that are not complete because the storage backend could not be
/// read (it was down) and only the points still in the write-ahead log were
/// returned. A caller runs a query inside [`partial::scope`] and learns
/// whether any read was partial; stores call [`partial::mark`].
pub mod partial {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// Value of the `X-KairoX-Partial` response header (and the warning code).
    pub const STORAGE_UNAVAILABLE: &str = "storage-unavailable";

    tokio::task_local! {
        static FLAG: Arc<AtomicBool>;
    }

    /// Run `f`; the flag is true when a read inside it was partial.
    pub async fn scope<F: std::future::Future>(f: F) -> (F::Output, bool) {
        let flag = Arc::new(AtomicBool::new(false));
        let out = FLAG.scope(flag.clone(), f).await;
        (out, flag.load(Ordering::Relaxed))
    }

    /// Record that the current read returned only part of the data.
    pub fn mark() {
        let _ = FLAG.try_with(|f| f.store(true, Ordering::Relaxed));
    }

    /// Whether a read in the current scope was partial (false outside one).
    pub fn marked() -> bool {
        FLAG.try_with(|f| f.load(Ordering::Relaxed)).unwrap_or(false)
    }
}

impl TagFilter {
    pub fn all() -> Self {
        TagFilter::default()
    }

    /// Builder helper: require `key` to be one of `values`.
    pub fn with(mut self, key: &str, values: &[&str]) -> Self {
        self.tags.insert(key.to_string(), values.iter().map(|v| v.to_string()).collect());
        self
    }

    pub fn matches(&self, tags: &Tags) -> bool {
        self.tags.iter().all(|(k, want)| tags.get(k).is_some_and(|v| want.iter().any(|w| w == v)))
    }
}

/// Points of one series returned by a scan, sorted by timestamp.
#[derive(Debug, Clone, PartialEq)]
pub struct SeriesData {
    pub tags: Tags,
    pub points: Vec<Point>,
}

#[async_trait]
pub trait SeriesIndex: Send + Sync {
    /// All metric names, sorted.
    async fn metric_names(&self) -> Result<Vec<String>>;

    /// Every tag key ever written, sorted.
    async fn tag_names(&self) -> Result<Vec<String>>;

    /// Every tag value ever written, sorted.
    async fn tag_values(&self) -> Result<Vec<String>>;

    /// The kinds of value one series has held ([`kairox_core::kinds`]); 0
    /// when the backend does not note them.
    async fn series_kinds(&self, _metric: &str, _tags: &Tags) -> Result<u8> {
        Ok(0)
    }

    /// Tag sets of the series of `metric` that pass `filter` and may hold
    /// data in `[start, end]`. Backends may answer at a coarser time
    /// granularity than single points (KairosDB does the same).
    async fn series(&self, metric: &str, filter: &TagFilter, start: Timestamp, end: Timestamp) -> Result<Vec<Tags>>;
}

#[async_trait]
pub trait PointStore: Send + Sync {
    /// Durably write batches. Same series + same timestamp overwrites.
    async fn write(&self, batches: Vec<WriteBatch>) -> Result<()>;

    /// Every series of `metric` whose tags pass `filter` and that has at
    /// least one point in `[start, end]` (inclusive), with those points.
    async fn scan(&self, metric: &str, start: Timestamp, end: Timestamp, filter: &TagFilter)
    -> Result<Vec<SeriesData>>;

    /// `scan` with read options. The points returned must be the same.
    async fn scan_with(
        &self,
        metric: &str,
        start: Timestamp,
        end: Timestamp,
        filter: &TagFilter,
        _opts: ScanOptions,
    ) -> Result<Vec<SeriesData>> {
        self.scan(metric, start, end, filter).await
    }

    /// The points of `scan_with` as one stream per series, sorted by tags,
    /// for reads that need not hold every point at once. A series without
    /// points in the range may be listed. `None`: not supported, use
    /// `scan_with`. Wrappers should delegate it.
    async fn scan_stream<'a>(
        &'a self,
        _metric: &str,
        _start: Timestamp,
        _end: Timestamp,
        _filter: &TagFilter,
        _opts: ScanOptions,
    ) -> Result<Option<Vec<SeriesStream<'a>>>> {
        Ok(None)
    }

    /// Delete the points of matching series in `[start, end]`.
    async fn delete_range(&self, metric: &str, start: Timestamp, end: Timestamp, filter: &TagFilter) -> Result<()>;

    /// Delete a metric with all its series and points.
    async fn delete_metric(&self, metric: &str) -> Result<()>;

    /// Delete the points in each `[start, end]` range of exactly the series
    /// `tags` (not of series with more tags). Used to compress stored data.
    /// Wrappers must delegate it.
    async fn delete_series_ranges(&self, metric: &str, tags: &Tags, ranges: &[(Timestamp, Timestamp)]) -> Result<()> {
        let _ = (metric, tags, ranges);
        Err(kairox_core::Error::Storage("this backend cannot delete single points".into()))
    }
}

#[async_trait]
pub trait MetaStore: Send + Sync {
    /// `Ok` when the backend can serve reads and writes.
    async fn health(&self) -> Result<()>;

    /// Human-readable status lines for `GET /api/v1/health/status`.
    async fn status(&self) -> Vec<String> {
        match self.health().await {
            Ok(()) => vec!["Datastore-Query: OK".into()],
            Err(e) => vec![format!("Datastore-Query: FAIL ({e})")],
        }
    }

    /// Backend gauges and counters for `GET /metrics`.
    fn metrics(&self) -> Vec<Metric> {
        Vec::new()
    }

    /// Take, or renew, the lease `name` for `holder` for `ttl`: true when
    /// `holder` holds it afterwards. Atomic across every node sharing the
    /// backend (the cluster's coordinator lease, ADR 0016). Wrappers must
    /// delegate it: the default refuses, so a forgotten delegation leaves
    /// the cluster without a leader instead of making every node one.
    async fn try_lease(&self, name: &str, holder: &str, ttl: std::time::Duration) -> Result<bool> {
        let _ = (name, holder, ttl);
        Err(no_metadata())
    }

    /// How the storage cluster is laid out (Cassandra: snitch, data
    /// centres, racks, replication). `None` for backends without one.
    /// Wrappers must delegate it.
    async fn topology(&self) -> Result<Option<StorageTopology>> {
        Ok(None)
    }

    /// Keep `copies` copies of every point in each datacenter KairoX
    /// uses (Cassandra: ALTER KEYSPACE). Returns the keyspaces changed.
    /// The data itself moves afterwards (repair or cleanup on each server).
    /// Wrappers must delegate it.
    async fn set_copies(&self, copies: u32) -> Result<Vec<String>> {
        let _ = copies;
        Err(no_metadata())
    }

    /// For backends that confirm a write before it is safe on disk
    /// (Cassandra): every storage node and a number that changes each time
    /// that node starts, or `None` for a node that does not answer. The
    /// write-ahead log uses it to write the latest points again after a
    /// restart. `Ok(None)` for backends without that gap. The log sits
    /// directly on the backend, so other wrappers need not delegate it.
    async fn boots(&self) -> Result<Option<std::collections::BTreeMap<String, Option<i64>>>> {
        Ok(None)
    }

    /// A storage node restarted and may have lost its latest writes: forget
    /// what is remembered as already written (index entries).
    fn forget_written(&self) {}
}

/// KairosDB's service keystore: text values under service / service key /
/// key, where services and extensions keep state that survives a restart
/// without owning a schema. Code that only needs state should take
/// `&dyn ServiceKeyStore` rather than the whole [`Storage`].
///
/// Services share one store: names starting with `_` are KairoX's own.
/// Wrappers must delegate every method.
#[async_trait]
pub trait ServiceKeyStore: Send + Sync {
    /// The service keys of `service`, sorted, without duplicates.
    async fn meta_service_keys(&self, service: &str) -> Result<Vec<String>> {
        let _ = service;
        Err(no_metadata())
    }

    /// The keys under `service`/`service_key`, sorted.
    async fn meta_keys(&self, service: &str, service_key: &str) -> Result<Vec<String>> {
        let _ = (service, service_key);
        Err(no_metadata())
    }

    /// The value, or `None` when the key does not exist.
    async fn meta_get(&self, service: &str, service_key: &str, key: &str) -> Result<Option<String>> {
        let _ = (service, service_key, key);
        Err(no_metadata())
    }

    /// Store a value; the last write wins.
    async fn meta_put(&self, service: &str, service_key: &str, key: &str, value: &str) -> Result<()> {
        let _ = (service, service_key, key, value);
        Err(no_metadata())
    }

    /// Remove a key; removing one that does not exist is not an error.
    async fn meta_delete(&self, service: &str, service_key: &str, key: &str) -> Result<()> {
        let _ = (service, service_key, key);
        Err(no_metadata())
    }
}

/// The storage cluster as one of its nodes reports it.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct StorageTopology {
    /// `endpoint_snitch` of the node answering, e.g. `GossipingPropertyFileSnitch`.
    pub snitch: Option<String>,
    /// Release of the node answering.
    pub version: Option<String>,
    /// Datacenter KairoX writes to / reads from.
    pub write_datacenter: String,
    pub read_datacenter: String,
    pub read_consistency: String,
    pub nodes: Vec<StorageNode>,
    /// KairoX keyspaces and their replication per datacenter.
    pub keyspaces: Vec<KeyspaceReplication>,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct StorageNode {
    pub address: String,
    pub datacenter: Option<String>,
    pub rack: Option<String>,
    /// KairoX holds an open connection to it.
    pub connected: bool,
    pub host_id: String,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct KeyspaceReplication {
    pub name: String,
    pub strategy: String,
    /// Copies per datacenter (`replication_factor` for SimpleStrategy).
    pub replication: std::collections::BTreeMap<String, u32>,
}

fn no_metadata() -> kairox_core::Error {
    kairox_core::Error::Storage("this backend has no metadata store".into())
}

/// One Prometheus sample exported by a backend.
#[derive(Debug, Clone, PartialEq)]
pub struct Metric {
    /// Full name, e.g. `kairox_wal_backlog_records`.
    pub name: &'static str,
    pub help: &'static str,
    pub counter: bool,
    pub value: f64,
}

/// What packing one storage partition into compressed blocks did (or, in a
/// dry run, would do).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PackStats {
    /// Closed windows written as blocks.
    pub windows: u64,
    /// Point rows moved into blocks.
    pub points: u64,
    /// Point rows that stay rows: booleans, text, mixed kinds, too many.
    pub kept_rows: u64,
    /// Windows skipped because a delete changed them meanwhile (packed on a later run).
    pub skipped: u64,
    /// Bytes of the rows packed (timestamp and encoded value, without
    /// Cassandra's own per-row overhead).
    pub row_bytes: u64,
    /// Bytes of the blocks written for them.
    pub block_bytes: u64,
}

impl PackStats {
    pub fn add(&mut self, o: &PackStats) {
        self.windows += o.windows;
        self.points += o.points;
        self.kept_rows += o.kept_rows;
        self.skipped += o.skipped;
        self.row_bytes += o.row_bytes;
        self.block_bytes += o.block_bytes;
    }
}

/// Packing closed time windows of stored points into compressed blocks
/// (Cassandra, ADR 0019). Reads see the same points before and after.
#[async_trait]
pub trait BlockPacking: Send + Sync {
    /// Start times of the storage partitions of the series that may hold
    /// points before `before`.
    async fn pack_parts(&self, metric: &str, tags: &Tags, before: Timestamp) -> Result<Vec<Timestamp>>;

    /// Pack the windows of partition `part` that end before `before`.
    /// `dry_run` counts without writing.
    async fn pack_part(
        &self,
        metric: &str,
        tags: &Tags,
        part: Timestamp,
        before: Timestamp,
        dry_run: bool,
    ) -> Result<PackStats>;
}

/// Rows of one table, a batch at a time.
#[async_trait]
pub trait RowReader: Send {
    /// The next rows (JSON objects, one per row); `None` at the end.
    async fn next_rows(&mut self) -> Result<Option<Vec<String>>>;
}

/// A logical, table-by-table copy of the database: what database snapshots
/// save and restore (Cassandra: `SELECT JSON` / `INSERT ... JSON`).
#[async_trait]
pub trait Snapshots: Send + Sync {
    /// The keyspace (or database) the snapshot covers.
    fn snapshot_source(&self) -> String;

    /// Tables to save, in the order to save them (points before the
    /// indexes that find them, so a row copied always has its index).
    async fn snapshot_tables(&self) -> Result<Vec<String>>;

    /// Every row of `table`.
    async fn table_rows(&self, table: &str) -> Result<Box<dyn RowReader>>;

    /// Delete every row of `table`.
    async fn truncate_table(&self, table: &str) -> Result<()>;

    /// Write rows read by [`Snapshots::table_rows`] (overwriting rows
    /// with the same key).
    async fn insert_rows(&self, table: &str, rows: &[String]) -> Result<()>;

    /// Called after a restore: drop caches of what is stored.
    fn restored(&self);
}

/// Everything a KairoX node needs from a backend.
pub trait Storage: SeriesIndex + PointStore + MetaStore + ServiceKeyStore {}
impl<T: SeriesIndex + PointStore + MetaStore + ServiceKeyStore> Storage for T {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tag_filter() {
        let t: Tags = [("host".to_string(), "a".to_string()), ("dc".to_string(), "x".to_string())].into();
        assert!(TagFilter::all().matches(&t));
        assert!(TagFilter::all().with("host", &["b", "a"]).matches(&t));
        assert!(!TagFilter::all().with("host", &["a"]).with("dc", &["y"]).matches(&t));
        assert!(!TagFilter::all().with("rack", &["1"]).matches(&t));
    }
}
