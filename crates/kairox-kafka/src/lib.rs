//! Optional Kafka / Redpanda tier (ADR 0015).
//!
//! Off by default. With `[kafka] enabled = true` a node does one or both of:
//!
//! - **produce**: every write batch the node accepts (REST or connector) is
//!   appended to the topic, and the client is acknowledged only after the
//!   broker acknowledged every record. The topic replaces the local WAL as
//!   the durable buffer, so the write survives the loss of the node's disk.
//! - **consume**: the node reads the topic and writes the batches into the
//!   backend through the [`Storage`] trait. A partition's offset is committed
//!   (in the backend's metadata store, see [`OFFSETS_SERVICE`]) only after
//!   the backend accepted the write: at-least-once. Replays are harmless
//!   because a write of the same series and timestamp overwrites.
//!
//! Records carry the WAL codec ([`kairox_wal::codec`]), so every value type,
//! quality code and server timestamp survives the trip. Batches are spread
//! over partitions by a hash of the series (metric and tags), so the writes
//! of one series stay in order.
//!
//! Partition assignment is static: consumer `consumer_index` of
//! `consumer_count` reads the partitions `p` with
//! `p % consumer_count == consumer_index`. There is no group rebalancing
//! (the client library has none); see the ADR for what that means when a
//! consumer node is down.

mod metrics;
pub mod security;

use async_trait::async_trait;
use kairox_core::{Error, Result, Tags, Timestamp, WriteBatch};
use kairox_storage::{
    MetaStore, Metric, PointStore, ScanOptions, SeriesData, SeriesIndex, ServiceKeyStore, Storage, TagFilter,
};
pub use metrics::KafkaMetrics;
use rskafka::client::partition::{OffsetAt, PartitionClient, UnknownTopicHandling};
use rskafka::client::{Client, ClientBuilder};
use rskafka::record::Record;
pub use security::{KafkaSasl, KafkaTls, SaslMechanism};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};
use tokio::task::JoinHandle;

/// Metadata service under which consumers keep committed offsets:
/// service key `<consumer_group>/<topic>`, key = partition number, value =
/// the next offset to read.
pub const OFFSETS_SERVICE: &str = "kairox.kafka.offsets";

/// Record header naming the payload format.
pub const FORMAT_HEADER: &str = "kairox-format";
/// Payload format: the WAL codec (its first byte is the codec version).
pub const FORMAT_WAL: &[u8] = b"wal";

/// What this node does with the topic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Append accepted writes to the topic; do not read it.
    #[default]
    Produce,
    /// Read the topic into storage; local writes go straight to storage.
    Consume,
    /// Both: writes go to the topic and this node also stores them.
    Both,
}

impl Mode {
    pub fn produces(self) -> bool {
        matches!(self, Mode::Produce | Mode::Both)
    }
    pub fn consumes(self) -> bool {
        matches!(self, Mode::Consume | Mode::Both)
    }
}

/// Compression of produced records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Compression {
    None,
    #[default]
    Snappy,
    Gzip,
}

impl Compression {
    fn rskafka(self) -> rskafka::client::partition::Compression {
        use rskafka::client::partition::Compression as C;
        match self {
            Compression::None => C::NoCompression,
            Compression::Snappy => C::Snappy,
            Compression::Gzip => C::Gzip,
        }
    }
}

/// `[kafka]` in `kairox.toml`.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct KafkaConfig {
    /// Use the Kafka tier. Default false.
    pub enabled: bool,
    /// Bootstrap brokers, `host:port`.
    pub brokers: Vec<String>,
    /// Topic for write batches. Default `kairox-points`.
    pub topic: String,
    /// `produce` (default), `consume` or `both`.
    pub mode: Mode,
    /// Name the committed offsets are kept under. Default `kairox`.
    pub consumer_group: String,
    /// Consumers sharing the topic. Default 1.
    pub consumer_count: u32,
    /// This consumer's number, `0..consumer_count`. Default 0.
    pub consumer_index: u32,
    /// Create the topic when it is missing. Default true.
    pub create_topic: bool,
    /// Partitions of a topic KairoX creates. Default 12.
    pub partitions: u32,
    /// Copies of each partition in a topic KairoX creates. Default 1; use 3
    /// in production.
    pub replication_factor: u16,
    /// `none`, `snappy` (default) or `gzip`.
    pub compression: Compression,
    /// Largest record payload before compression; bigger writes are split.
    /// Keep under the broker's message size limit (1 MiB by default).
    /// Default 900,000.
    pub max_record_bytes: usize,
    /// Most bytes one fetch returns per partition. Default 8 MiB.
    pub fetch_max_bytes: usize,
    /// How long a fetch waits for new records. Default 500 ms.
    pub fetch_max_wait_ms: u64,
    /// How long a produce or metadata request may take before the write
    /// fails with 503. Default 10,000 ms.
    pub request_timeout_ms: u64,
    /// `[kafka.tls]`: encrypt the connection to the brokers.
    pub tls: KafkaTls,
    /// `[kafka.sasl]`: sign in to the brokers.
    pub sasl: KafkaSasl,
}

impl Default for KafkaConfig {
    fn default() -> Self {
        KafkaConfig {
            enabled: false,
            brokers: vec![],
            topic: "kairox-points".into(),
            mode: Mode::Produce,
            consumer_group: "kairox".into(),
            consumer_count: 1,
            consumer_index: 0,
            create_topic: true,
            partitions: 12,
            replication_factor: 1,
            compression: Compression::Snappy,
            max_record_bytes: 900_000,
            fetch_max_bytes: 8 << 20,
            fetch_max_wait_ms: 500,
            request_timeout_ms: 10_000,
            tls: KafkaTls::default(),
            sasl: KafkaSasl::default(),
        }
    }
}

impl KafkaConfig {
    /// Problems that make the section unusable, as (key, message).
    pub fn problems(&self) -> Vec<(&'static str, String)> {
        let mut p = vec![];
        if !self.enabled {
            return p;
        }
        if self.brokers.is_empty() {
            p.push(("kafka.brokers", "Give at least one Kafka broker (host:port).".into()));
        }
        if self.topic.is_empty() || self.topic.len() > 249 || !self.topic.chars().all(valid_topic_char) {
            p.push(("kafka.topic", "Up to 249 letters, digits, '.', '_' or '-'.".into()));
        }
        if self.consumer_count == 0 {
            p.push(("kafka.consumer_count", "Must be at least 1.".into()));
        } else if self.consumer_index >= self.consumer_count {
            p.push(("kafka.consumer_index", "Must be less than the number of consumers.".into()));
        }
        p.extend(self.tls.problems());
        p.extend(self.sasl.problems());
        p
    }

    /// Partitions consumer `consumer_index` reads out of `all`.
    pub fn assigned(&self, all: &BTreeSet<i32>) -> Vec<i32> {
        let n = self.consumer_count.max(1) as i64;
        all.iter().copied().filter(|&p| (p as i64).rem_euclid(n) == self.consumer_index as i64).collect()
    }

    fn timeout(&self) -> Duration {
        Duration::from_millis(self.request_timeout_ms.max(100))
    }
}

fn valid_topic_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')
}

/// Parse a consumer index from a number or a name ending in `-<number>`
/// (a StatefulSet pod name such as `kairox-ingest-2`).
pub fn parse_index(s: &str) -> Option<u32> {
    let s = s.trim();
    s.parse().ok().or_else(|| s.rsplit_once('-').and_then(|(_, n)| n.parse().ok()))
}

/// Partition of a series: XXH3 of the metric and sorted tags.
pub fn partition_of(metric: &str, tags: &Tags, partitions: u32) -> i32 {
    use std::hash::Hasher;
    let mut h = twox_hash::XxHash3_64::new();
    h.write(metric.as_bytes());
    for (k, v) in tags {
        h.write(&[0]);
        h.write(k.as_bytes());
        h.write(&[0x1f]);
        h.write(v.as_bytes());
    }
    (h.finish() % partitions.max(1) as u64) as i32
}

/// Encoded size of one point, upper bound (timestamp, flags, server
/// timestamp, value); text values add their length.
fn point_size(p: &kairox_core::Point) -> usize {
    25 + match &p.value {
        kairox_core::Value::Text(t) => t.len() + 4,
        _ => 0,
    }
}

/// Split batches into groups whose encoding stays under `max_bytes`
/// (a single batch is split by points when needed), keeping their order.
pub fn chunk(batches: Vec<WriteBatch>, max_bytes: usize) -> Vec<Vec<WriteBatch>> {
    let max_bytes = max_bytes.max(1024);
    let mut out = vec![];
    let mut cur: Vec<WriteBatch> = vec![];
    let mut size = 5;
    for b in batches {
        let head = 16 + b.name.len() + b.tags.iter().map(|(k, v)| 8 + k.len() + v.len()).sum::<usize>();
        let mut piece = WriteBatch { name: b.name.clone(), tags: b.tags.clone(), points: vec![] };
        if size + head > max_bytes && !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
            size = 5;
        }
        size += head;
        for p in b.points {
            let ps = point_size(&p);
            if size + ps > max_bytes && (!piece.points.is_empty() || !cur.is_empty()) {
                if !piece.points.is_empty() {
                    cur.push(std::mem::replace(
                        &mut piece,
                        WriteBatch { name: b.name.clone(), tags: b.tags.clone(), points: vec![] },
                    ));
                }
                out.push(std::mem::take(&mut cur));
                size = 5 + head;
            }
            size += ps;
            piece.points.push(p);
        }
        if !piece.points.is_empty() {
            cur.push(piece);
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Connection to the Kafka cluster, made on first use and remade after
/// failures; partition clients are cached.
pub struct Kafka {
    cfg: KafkaConfig,
    client: tokio::sync::Mutex<Option<Arc<Client>>>,
    partitions: tokio::sync::Mutex<HashMap<i32, Arc<PartitionClient>>>,
    /// Partitions of the topic and when they were last read.
    topic: std::sync::Mutex<Option<(BTreeSet<i32>, Instant)>>,
    metrics: Arc<KafkaMetrics>,
}

/// How often the partition list of the topic is read again.
const TOPIC_REFRESH: Duration = Duration::from_secs(30);

/// The record timestamp (without chrono's `clock` feature).
fn now_utc() -> rskafka::chrono::DateTime<rskafka::chrono::Utc> {
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
    rskafka::chrono::DateTime::from_timestamp_millis(ms).unwrap_or_default()
}

fn unavailable(what: &str, e: impl std::fmt::Display) -> Error {
    Error::Unavailable(format!("kafka {what}: {e}"))
}

impl Kafka {
    pub fn new(cfg: KafkaConfig) -> Arc<Kafka> {
        Arc::new(Kafka {
            cfg,
            client: Default::default(),
            partitions: Default::default(),
            topic: Default::default(),
            metrics: Default::default(),
        })
    }

    pub fn config(&self) -> &KafkaConfig {
        &self.cfg
    }

    pub fn metrics(&self) -> &Arc<KafkaMetrics> {
        &self.metrics
    }

    async fn timed<T>(&self, what: &str, f: impl Future<Output = rskafka::client::error::Result<T>>) -> Result<T> {
        match tokio::time::timeout(self.cfg.timeout(), f).await {
            Ok(Ok(v)) => Ok(v),
            Ok(Err(e)) => Err(unavailable(what, e)),
            Err(_) => Err(unavailable(what, format!("no answer within {:?}", self.cfg.timeout()))),
        }
    }

    async fn client(&self) -> Result<Arc<Client>> {
        let mut c = self.client.lock().await;
        if let Some(c) = c.as_ref() {
            return Ok(c.clone());
        }
        let backoff = rskafka::BackoffConfig {
            init_backoff: Duration::from_millis(50),
            max_backoff: Duration::from_secs(2),
            base: 3.0,
            deadline: Some(self.cfg.timeout()),
        };
        let mut b = ClientBuilder::new(self.cfg.brokers.clone())
            .client_id("kairox")
            .backoff_config(backoff)
            .max_message_size(self.cfg.fetch_max_bytes.saturating_mul(2).max(16 << 20));
        if self.cfg.tls.enabled {
            b = b.tls_config(self.cfg.tls.client_config()?);
        }
        if let Some(sasl) = self.cfg.sasl.rskafka() {
            b = b.sasl_config(sasl);
        }
        let client = Arc::new(self.timed("connect", b.build()).await?);
        tracing::info!(brokers = ?self.cfg.brokers, "kafka connected");
        self.metrics.connected.store(1, Relaxed);
        *c = Some(client.clone());
        Ok(client)
    }

    /// Forget the connection after an error so the next call reconnects.
    async fn reset(&self) {
        *self.client.lock().await = None;
        self.partitions.lock().await.clear();
        self.metrics.connected.store(0, Relaxed);
    }

    /// Partitions of the topic, creating the topic when allowed.
    pub async fn topic_partitions(&self) -> Result<BTreeSet<i32>> {
        if let Some((p, at)) = self.topic.lock().unwrap_or_else(|e| e.into_inner()).as_ref()
            && at.elapsed() < TOPIC_REFRESH
        {
            return Ok(p.clone());
        }
        let r = self.read_topic().await;
        if r.is_err() {
            self.reset().await;
        }
        let p = r?;
        *self.topic.lock().unwrap_or_else(|e| e.into_inner()) = Some((p.clone(), Instant::now()));
        Ok(p)
    }

    async fn read_topic(&self) -> Result<BTreeSet<i32>> {
        let client = self.client().await?;
        let find = |topics: Vec<rskafka::topic::Topic>| {
            topics.into_iter().find(|t| t.name == self.cfg.topic).map(|t| t.partitions).filter(|p| !p.is_empty())
        };
        if let Some(p) = find(self.timed("list topics", client.list_topics()).await?) {
            return Ok(p);
        }
        if !self.cfg.create_topic {
            return Err(Error::Unavailable(format!("kafka topic {} does not exist", self.cfg.topic)));
        }
        let ctl = client.controller_client().map_err(|e| unavailable("controller", e))?;
        let (n, rf) = (self.cfg.partitions.clamp(1, 100_000) as i32, self.cfg.replication_factor.max(1) as i16);
        let ms = self.cfg.request_timeout_ms.min(i32::MAX as u64) as i32;
        match self.timed("create topic", ctl.create_topic(self.cfg.topic.clone(), n, rf, ms)).await {
            Ok(()) => tracing::info!(topic = %self.cfg.topic, partitions = n, replication = rf, "kafka topic created"),
            // Another node may have created it at the same moment.
            Err(e) => tracing::debug!(error = %e, "kafka create topic"),
        }
        find(self.timed("list topics", client.list_topics()).await?)
            .ok_or_else(|| Error::Unavailable(format!("kafka topic {} could not be created", self.cfg.topic)))
    }

    async fn partition(&self, p: i32) -> Result<Arc<PartitionClient>> {
        if let Some(c) = self.partitions.lock().await.get(&p) {
            return Ok(c.clone());
        }
        let client = self.client().await?;
        let pc = Arc::new(
            self.timed("partition", client.partition_client(self.cfg.topic.clone(), p, UnknownTopicHandling::Retry))
                .await?,
        );
        self.partitions.lock().await.insert(p, pc.clone());
        Ok(pc)
    }

    /// Append batches to the topic; returns once the broker acknowledged
    /// every record. On error some records may have been written: the
    /// client retries and the repeated points overwrite themselves.
    pub async fn produce(&self, batches: Vec<WriteBatch>) -> Result<()> {
        let started = Instant::now();
        let r = self.produce_inner(batches).await;
        self.metrics.produce_micros.fetch_add(started.elapsed().as_micros() as u64, Relaxed);
        if r.is_err() {
            self.metrics.produce_errors.fetch_add(1, Relaxed);
            self.reset().await;
        }
        r
    }

    async fn produce_inner(&self, batches: Vec<WriteBatch>) -> Result<()> {
        let parts = self.topic_partitions().await?;
        let n = parts.len() as u32;
        let ids: Vec<i32> = parts.into_iter().collect();
        let mut by_part: BTreeMap<i32, Vec<WriteBatch>> = BTreeMap::new();
        let mut points = 0u64;
        for b in batches {
            if b.points.is_empty() {
                continue;
            }
            points += b.points.len() as u64;
            let p = ids[partition_of(&b.name, &b.tags, n) as usize];
            by_part.entry(p).or_default().push(b);
        }
        let max = self.cfg.max_record_bytes;
        let compression = self.cfg.compression.rskafka();
        let sends = by_part.into_iter().map(|(p, batches)| async move {
            let pc = self.partition(p).await?;
            // One record per produce call, in order, so a partition keeps the
            // order of the writes of each series.
            let mut records = 0;
            for group in chunk(batches, max) {
                let value = kairox_wal::codec::encode(&group);
                let rec = Record {
                    key: None,
                    value: Some(value),
                    headers: [(FORMAT_HEADER.to_string(), FORMAT_WAL.to_vec())].into(),
                    timestamp: now_utc(),
                };
                self.timed("produce", pc.produce(vec![rec], compression)).await?;
                records += 1;
            }
            Ok::<u64, Error>(records)
        });
        let mut records = 0;
        for r in futures::future::join_all(sends).await {
            records += r?;
        }
        self.metrics.produced_records.fetch_add(records, Relaxed);
        self.metrics.produced_points.fetch_add(points, Relaxed);
        Ok(())
    }
}

/// Storage wrapper of a Kafka-enabled node: in produce mode writes go to the
/// topic; everything else goes to the inner store. Adds `kairox_kafka_*`
/// metrics and a status line.
pub struct KafkaStore {
    inner: Arc<dyn Storage>,
    kafka: Arc<Kafka>,
    consumer: Option<Consumer>,
}

impl KafkaStore {
    pub fn new(inner: Arc<dyn Storage>, kafka: Arc<Kafka>) -> Self {
        KafkaStore { inner, kafka, consumer: None }
    }

    /// Keep the consumer alive as long as the store (it stops when dropped).
    pub fn with_consumer(mut self, c: Consumer) -> Self {
        self.consumer = Some(c);
        self
    }

    pub fn kafka(&self) -> &Arc<Kafka> {
        &self.kafka
    }
}

#[async_trait]
impl SeriesIndex for KafkaStore {
    async fn metric_names(&self) -> Result<Vec<String>> {
        self.inner.metric_names().await
    }
    async fn tag_names(&self) -> Result<Vec<String>> {
        self.inner.tag_names().await
    }
    async fn tag_values(&self) -> Result<Vec<String>> {
        self.inner.tag_values().await
    }
    async fn series_kinds(&self, metric: &str, tags: &Tags) -> Result<u8> {
        self.inner.series_kinds(metric, tags).await
    }
    async fn series(&self, metric: &str, filter: &TagFilter, start: Timestamp, end: Timestamp) -> Result<Vec<Tags>> {
        self.inner.series(metric, filter, start, end).await
    }
}

#[async_trait]
impl PointStore for KafkaStore {
    async fn write(&self, batches: Vec<WriteBatch>) -> Result<()> {
        if self.kafka.cfg.mode.produces() { self.kafka.produce(batches).await } else { self.inner.write(batches).await }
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
    ) -> Result<Option<Vec<kairox_storage::stream::SeriesStream<'a>>>> {
        self.inner.scan_stream(metric, start, end, filter, opts).await
    }

    async fn delete_range(&self, metric: &str, start: Timestamp, end: Timestamp, filter: &TagFilter) -> Result<()> {
        self.inner.delete_range(metric, start, end, filter).await
    }
    async fn delete_metric(&self, metric: &str) -> Result<()> {
        self.inner.delete_metric(metric).await
    }
    async fn delete_series_ranges(&self, metric: &str, tags: &Tags, ranges: &[(Timestamp, Timestamp)]) -> Result<()> {
        self.inner.delete_series_ranges(metric, tags, ranges).await
    }
}

#[async_trait]
impl MetaStore for KafkaStore {
    async fn health(&self) -> Result<()> {
        self.inner.health().await
    }
    async fn status(&self) -> Vec<String> {
        let mut s = self.inner.status().await;
        let m = &self.kafka.metrics;
        let mode = match self.kafka.cfg.mode {
            Mode::Produce => "produce",
            Mode::Consume => "consume",
            Mode::Both => "both",
        };
        let conn = if m.connected.load(Relaxed) == 1 { "connected" } else { "not connected" };
        s.push(format!(
            "Kafka: {mode}, topic {}, {conn}, consumer lag {} records",
            self.kafka.cfg.topic,
            m.consumer_lag.load(Relaxed)
        ));
        s
    }
    fn metrics(&self) -> Vec<Metric> {
        let mut v = self.inner.metrics();
        v.extend(self.kafka.metrics.samples());
        v
    }

    async fn try_lease(&self, name: &str, holder: &str, ttl: std::time::Duration) -> Result<bool> {
        self.inner.try_lease(name, holder, ttl).await
    }

    async fn topology(&self) -> Result<Option<kairox_storage::StorageTopology>> {
        self.inner.topology().await
    }

    async fn set_copies(&self, copies: u32) -> Result<Vec<String>> {
        self.inner.set_copies(copies).await
    }
}

#[async_trait]
impl ServiceKeyStore for KafkaStore {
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

/// Background consumer; stops when dropped.
pub struct Consumer {
    task: JoinHandle<()>,
}

impl Drop for Consumer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Where records that cannot be decoded are saved (one file per record).
#[derive(Debug, Clone)]
pub struct ConsumerOptions {
    pub dead_letter_dir: Option<PathBuf>,
}

/// Start consuming the partitions assigned to this node into `store`
/// (the backend itself, not the WAL: the topic is the durable buffer).
pub fn spawn_consumer(kafka: Arc<Kafka>, store: Arc<dyn Storage>, opts: ConsumerOptions) -> Consumer {
    let task = tokio::spawn(async move {
        // Partition tasks stop with this task (dropping the map aborts them).
        let mut running: HashMap<i32, AbortOnDrop> = HashMap::new();
        let lags: Arc<std::sync::Mutex<HashMap<i32, i64>>> = Default::default();
        loop {
            match kafka.topic_partitions().await {
                Ok(all) => {
                    for p in kafka.cfg.assigned(&all) {
                        if running.get(&p).is_none_or(|t| t.0.is_finished()) {
                            tracing::info!(partition = p, topic = %kafka.cfg.topic, "kafka: consuming partition");
                            let t = tokio::spawn(consume_partition(
                                kafka.clone(),
                                store.clone(),
                                p,
                                opts.clone(),
                                lags.clone(),
                            ));
                            running.insert(p, AbortOnDrop(t));
                        }
                    }
                    kafka.metrics.assigned_partitions.store(running.len() as u64, Relaxed);
                }
                Err(e) => tracing::warn!(error = %e, "kafka: cannot read the topic; retrying"),
            }
            tokio::time::sleep(TOPIC_REFRESH).await;
        }
    });
    Consumer { task }
}

struct AbortOnDrop(JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn offsets_key(cfg: &KafkaConfig) -> String {
    format!("{}/{}", cfg.consumer_group, cfg.topic)
}

/// Committed offset of a partition (the next record to read).
pub async fn committed_offset(store: &dyn Storage, cfg: &KafkaConfig, partition: i32) -> Result<Option<i64>> {
    let v = store.meta_get(OFFSETS_SERVICE, &offsets_key(cfg), &partition.to_string()).await?;
    Ok(v.and_then(|s| s.trim().parse().ok()))
}

async fn consume_partition(
    kafka: Arc<Kafka>,
    store: Arc<dyn Storage>,
    partition: i32,
    opts: ConsumerOptions,
    lags: Arc<std::sync::Mutex<HashMap<i32, i64>>>,
) {
    let cfg = kafka.cfg.clone();
    let m = kafka.metrics.clone();
    let mut delay = Duration::from_millis(100);
    let backoff = |delay: &mut Duration| {
        let d = *delay;
        *delay = (*delay * 2).min(Duration::from_secs(10));
        d
    };
    // Next offset to read; None until it is known.
    let mut next: Option<i64> = None;
    let mut committed: Option<i64> = None;
    loop {
        let pc = match kafka.partition(partition).await {
            Ok(pc) => pc,
            Err(e) => {
                tracing::warn!(partition, error = %e, "kafka: partition not reachable");
                kafka.reset().await;
                tokio::time::sleep(backoff(&mut delay)).await;
                continue;
            }
        };
        let offset = match next {
            Some(o) => o,
            None => match committed_offset(store.as_ref(), &cfg, partition).await {
                Ok(Some(o)) => {
                    committed = Some(o);
                    *next.insert(o)
                }
                Ok(None) => match kafka.timed("offset", pc.get_offset(OffsetAt::Earliest)).await {
                    Ok(o) => *next.insert(o),
                    Err(e) => {
                        tracing::warn!(partition, error = %e, "kafka: cannot read the earliest offset");
                        tokio::time::sleep(backoff(&mut delay)).await;
                        continue;
                    }
                },
                Err(e) => {
                    tracing::warn!(partition, error = %e, "kafka: cannot read the committed offset");
                    tokio::time::sleep(backoff(&mut delay)).await;
                    continue;
                }
            },
        };
        let max = cfg.fetch_max_bytes.clamp(1024, i32::MAX as usize) as i32;
        let wait = cfg.fetch_max_wait_ms.min(30_000) as i32;
        let fetch = tokio::time::timeout(
            cfg.timeout() + Duration::from_millis(wait as u64),
            pc.fetch_records(offset, 1..max, wait),
        )
        .await;
        let (records, high) = match fetch {
            Ok(Ok(r)) => r,
            Ok(Err(rskafka::client::error::Error::ServerError {
                protocol_error: rskafka::client::error::ProtocolError::OffsetOutOfRange,
                ..
            })) => {
                // Retention removed records nobody had stored: say so loudly.
                let earliest = kafka.timed("offset", pc.get_offset(OffsetAt::Earliest)).await.unwrap_or(offset);
                tracing::error!(
                    partition,
                    offset,
                    earliest,
                    "kafka: committed offset no longer in the topic (retention); records before {earliest} were lost"
                );
                m.offset_resets.fetch_add(1, Relaxed);
                next = Some(earliest.max(0));
                continue;
            }
            Ok(Err(e)) => {
                tracing::warn!(partition, error = %e, "kafka: fetch failed");
                m.fetch_errors.fetch_add(1, Relaxed);
                kafka.reset().await;
                tokio::time::sleep(backoff(&mut delay)).await;
                continue;
            }
            Err(_) => {
                m.fetch_errors.fetch_add(1, Relaxed);
                kafka.reset().await;
                continue;
            }
        };
        delay = Duration::from_millis(100);
        set_lag(&lags, &m, partition, high - offset - records.len() as i64);
        if records.is_empty() {
            continue;
        }
        let last = records.last().map(|r| r.offset).unwrap_or(offset);
        let mut batches = vec![];
        let mut points = 0u64;
        for r in &records {
            let Some(value) = r.record.value.as_deref() else { continue };
            match kairox_wal::codec::decode(value) {
                Ok(b) => {
                    points += b.iter().map(|b| b.points.len() as u64).sum::<u64>();
                    batches.extend(b);
                }
                Err(e) => {
                    m.decode_errors.fetch_add(1, Relaxed);
                    let saved =
                        opts.dead_letter_dir.as_ref().map(|d| dead_letter(d, &cfg.topic, partition, r.offset, value));
                    tracing::error!(partition, offset = r.offset, error = %e, saved = ?saved, "kafka: record is not a KairoX write batch; skipped");
                }
            }
        }
        // Store, retrying until it works: the offset moves only after the
        // backend accepted the points.
        let mut wdelay = Duration::from_millis(100);
        loop {
            match store.write(batches.clone()).await {
                Ok(()) => break,
                Err(e) => {
                    m.store_errors.fetch_add(1, Relaxed);
                    tracing::warn!(partition, error = %e, "kafka: storing consumed points failed; retrying");
                    tokio::time::sleep(backoff(&mut wdelay)).await;
                }
            }
        }
        m.consumed_records.fetch_add(records.len() as u64, Relaxed);
        m.consumed_points.fetch_add(points, Relaxed);
        next = Some(last + 1);
        set_lag(&lags, &m, partition, high - last - 1);
        // A failed commit is retried with the next batch; a restart before
        // then replays the batch (harmless: writes overwrite).
        match store.meta_put(OFFSETS_SERVICE, &offsets_key(&cfg), &partition.to_string(), &(last + 1).to_string()).await
        {
            Ok(()) => {
                committed = Some(last + 1);
                m.commits.fetch_add(1, Relaxed);
            }
            Err(e) => {
                m.commit_errors.fetch_add(1, Relaxed);
                tracing::warn!(partition, committed = ?committed, error = %e, "kafka: offset commit failed; retrying with the next batch");
            }
        }
    }
}

fn set_lag(lags: &std::sync::Mutex<HashMap<i32, i64>>, m: &KafkaMetrics, partition: i32, lag: i64) {
    let mut l = lags.lock().unwrap_or_else(|e| e.into_inner());
    l.insert(partition, lag.max(0));
    m.consumer_lag.store(l.values().sum::<i64>() as u64, Relaxed);
}

fn dead_letter(dir: &std::path::Path, topic: &str, partition: i32, offset: i64, value: &[u8]) -> String {
    let path = dir.join(format!("{topic}-{partition}-{offset}.bin"));
    match std::fs::create_dir_all(dir).and_then(|_| std::fs::write(&path, value)) {
        Ok(()) => path.display().to_string(),
        Err(e) => format!("not saved: {e}"),
    }
}

/// Result of [`test_connection`], for the Settings page.
#[derive(Debug, Clone, serde::Serialize)]
pub struct ConnectionTest {
    pub ok: bool,
    /// "Connected ..." or what went wrong.
    pub message: String,
    pub millis: u64,
}

/// Connect to the brokers with `cfg` (TLS and SASL included) and look for
/// the topic, without creating it or producing anything.
pub async fn test_connection(cfg: &KafkaConfig) -> ConnectionTest {
    let started = Instant::now();
    let done = |ok, message: String| ConnectionTest { ok, message, millis: started.elapsed().as_millis() as u64 };
    if cfg.brokers.is_empty() {
        return done(false, "Enter at least one broker (host:port) first.".into());
    }
    let problems: Vec<String> = cfg.tls.problems().into_iter().chain(cfg.sasl.problems()).map(|(_, m)| m).collect();
    if !problems.is_empty() {
        return done(false, problems.join(" "));
    }
    let k = Kafka::new(KafkaConfig { enabled: true, ..cfg.clone() });
    let client = match k.client().await {
        Ok(c) => c,
        Err(e) => return done(false, hint(&e.to_string(), cfg)),
    };
    match k.timed("list topics", client.list_topics()).await {
        Ok(topics) => {
            let how = match (cfg.tls.enabled, cfg.sasl.mechanism) {
                (false, SaslMechanism::None) => "without TLS or SASL".to_string(),
                (true, SaslMechanism::None) => "over TLS".to_string(),
                (tls, m) => {
                    format!("{} as {} ({})", if tls { "over TLS" } else { "without TLS" }, cfg.sasl.username, m.label())
                }
            };
            let topic = match topics.iter().find(|t| t.name == cfg.topic) {
                Some(t) => format!("topic {} has {} partitions", cfg.topic, t.partitions.len()),
                None if cfg.create_topic => format!("topic {} does not exist yet; KairoX will create it", cfg.topic),
                None => format!("topic {} does not exist and Create the topic is off", cfg.topic),
            };
            let ok = cfg.create_topic || topics.iter().any(|t| t.name == cfg.topic);
            done(ok, format!("Connected {how}; {} topics visible; {topic}.", topics.len()))
        }
        Err(e) => done(false, hint(&e.to_string(), cfg)),
    }
}

/// A likely cause next to a connection error.
fn hint(e: &str, cfg: &KafkaConfig) -> String {
    let l = e.to_lowercase();
    let why = if l.contains("certificate") || l.contains("tls") || l.contains("handshake") {
        " Check the TLS settings: the CA file must hold the CA that signed the brokers' certificates."
    } else if l.contains("sasl") || l.contains("authentication") {
        " Check the SASL mechanism, user name and password."
    } else if !cfg.tls.enabled && (l.contains("eof") || l.contains("reset") || l.contains("closed")) {
        " The brokers may expect TLS: turn on TLS."
    } else {
        ""
    };
    format!("{e}.{why}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use kairox_core::{Point, Quality, Value};

    fn wb(name: &str, n: usize) -> WriteBatch {
        WriteBatch {
            name: name.into(),
            tags: [("host".to_string(), "a".to_string())].into(),
            points: (0..n as i64).map(|i| Point::new(i, Value::Long(i))).collect(),
        }
    }

    #[test]
    fn config_defaults_and_parse() {
        let d = KafkaConfig::default();
        assert!(!d.enabled && d.mode == Mode::Produce && d.topic == "kairox-points");
        assert!(d.problems().is_empty(), "disabled config is fine");
        let c: KafkaConfig = serde_json::from_value(serde_json::json!({
            "enabled": true, "brokers": ["k1:9092"], "mode": "both", "compression": "gzip", "consumer_count": 3, "consumer_index": 2
        }))
        .unwrap();
        assert!(c.mode.produces() && c.mode.consumes());
        assert_eq!(c.compression, Compression::Gzip);
        assert!(c.problems().is_empty());
        let bad = KafkaConfig { enabled: true, consumer_index: 3, consumer_count: 3, ..c.clone() };
        assert_eq!(bad.problems()[0].0, "kafka.consumer_index");
        let bad = KafkaConfig { brokers: vec![], topic: "a b".into(), ..c };
        let keys: Vec<_> = bad.problems().into_iter().map(|p| p.0).collect();
        assert_eq!(keys, ["kafka.brokers", "kafka.topic"]);
        assert!(serde_json::from_value::<KafkaConfig>(serde_json::json!({"brokres": []})).is_err());
    }

    #[test]
    fn assignment_covers_every_partition_once() {
        let all: BTreeSet<i32> = (0..12).collect();
        let mut seen = vec![];
        for i in 0..5 {
            let c = KafkaConfig { consumer_count: 5, consumer_index: i, ..Default::default() };
            seen.extend(c.assigned(&all));
        }
        seen.sort();
        assert_eq!(seen, (0..12).collect::<Vec<_>>());
        assert_eq!(KafkaConfig::default().assigned(&all).len(), 12);
    }

    #[test]
    fn index_from_pod_name() {
        assert_eq!(parse_index("3"), Some(3));
        assert_eq!(parse_index("kairox-ingest-12"), Some(12));
        assert_eq!(parse_index("kairox"), None);
    }

    #[test]
    fn partition_is_stable_per_series() {
        let t: Tags = [("host".to_string(), "a".to_string())].into();
        let p = partition_of("m", &t, 12);
        assert_eq!(p, partition_of("m", &t, 12));
        assert!((0..12).contains(&p));
        let spread: BTreeSet<i32> = (0..200).map(|i| partition_of(&format!("m{i}"), &t, 12)).collect();
        assert_eq!(spread.len(), 12, "series spread over every partition");
    }

    #[test]
    fn chunks_stay_under_the_limit_and_keep_everything() {
        let mut big = wb("big", 10_000);
        big.points[5].value = Value::text("RUNNING");
        big.points[6] = Point::with_quality(6, Value::Double(1.5), Quality::Bad).at_server(Some(99));
        let input = vec![wb("a", 3), big, wb("c", 2)];
        let chunks = chunk(input.clone(), 50_000);
        assert!(chunks.len() > 1);
        for c in &chunks {
            assert!(kairox_wal::codec::encode(c).len() <= 50_000);
        }
        // Concatenated per series, the points are the same and in order.
        let flat: Vec<WriteBatch> = chunks.into_iter().flatten().collect();
        let mut merged: Vec<WriteBatch> = vec![];
        for b in flat {
            match merged.last_mut() {
                Some(l) if l.name == b.name => l.points.extend(b.points),
                _ => merged.push(b),
            }
        }
        assert_eq!(merged, input);
        assert_eq!(chunk(vec![], 1000).len(), 0);
    }

    #[tokio::test]
    async fn produce_without_broker_is_unavailable() {
        let k = Kafka::new(KafkaConfig {
            enabled: true,
            brokers: vec!["127.0.0.1:1".into()],
            request_timeout_ms: 500,
            ..Default::default()
        });
        let started = Instant::now();
        let e = k.produce(vec![wb("m", 1)]).await.unwrap_err();
        assert!(matches!(e, Error::Unavailable(_)), "{e}");
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(k.metrics().produce_errors.load(Relaxed), 1);
    }
}
