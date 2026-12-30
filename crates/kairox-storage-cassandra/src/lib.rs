//! Cassandra backend for the KairoX storage traits.
//!
//! Target: Apache Cassandra 5.0.7 or later (5.0.7 fixes CVE-2026-27314),
//! through the `scylla` driver (CQL protocol v4+).
//!
//! # Schema
//!
//! | Table          | Primary key                                   | Holds                                      |
//! |----------------|-----------------------------------------------|--------------------------------------------|
//! | `series`       | `((metric, shard), series_id)`                | tag map of each series; shard 0..63        |
//! | `tag_index`    | `((metric, tag_key, tag_value), series_id)`   | series carrying a tag pair                 |
//! | `series_rows`  | `((series_id), row_time)`                     | 3-week rows of a series that hold points   |
//! | `points`       | `((series_id, row_time), ts)`                 | one row per point, 9-byte encoded value    |
//! | `string_index` | `((kind), value)`                             | metric names, tag names, tag values        |
//! | `point_blocks` | `((series_id, row_time), block_start)`        | one Gorilla block per series and hour      |
//!
//! `series_id` is the XXH3-64 hash of the metric name and sorted tags.
//! Rows are 3 weeks wide like KairosDB's, so a partition holds at most
//! ~1.8 million points of one series at 1 point per second. Tag filters are
//! resolved through `tag_index` with roaring bitmaps (OR within a key, AND
//! across keys).
//!
//! New points are stored one per clustering row: overwrites and deletes are
//! native and exact. The `pack_blocks` job later moves the points of closed
//! hours into compressed blocks ([`blocks`], [`pack`], ADR 0019); reads merge
//! the blocks of a range with its rows, the rows winning for the same
//! timestamp, so a write into a packed hour simply overrides.
//!
//! The index writes are cached per node: a series, row or name is written to
//! Cassandra the first time a node sees it and again after the cache is
//! reset (every 5 minutes, and after a delete on this node).
//!
//! Writes and reads use `LOCAL_QUORUM`. Writes prefer `write_datacenter`;
//! reads prefer `read_datacenter` (defaults to the write one). Security data
//! will live in its own keyspace, `kairos_security`.
//!
//! The session is connected lazily: if Cassandra is down when KairoX starts,
//! calls fail with `Unavailable` and the next call tries again, so the
//! write-ahead log can buffer until Cassandra is up.

use async_trait::async_trait;
use futures::{StreamExt, TryStreamExt, stream};
use kairox_core::{Error, Point, kinds, Quality, Result, Tags, Timestamp, Value, WriteBatch};
use kairox_storage::stream::{Chunk, SeriesStream, Wins, overlay};
use kairox_storage::{MetaStore, PointStore, ScanOptions, SeriesData, SeriesIndex, ServiceKeyStore, TagFilter};
use roaring::RoaringTreemap;
use scylla::client::execution_profile::{ExecutionProfile, ExecutionProfileHandle};
use scylla::client::session::Session;
use scylla::client::session_builder::SessionBuilder;
use scylla::policies::load_balancing::DefaultPolicy;
use scylla::statement::Consistency;
use scylla::statement::batch::{Batch, BatchType};
use scylla::statement::prepared::PreparedStatement;
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{OnceCell, Semaphore};

pub mod blocks;
pub mod pack;
pub mod records;
pub mod snapshot;
pub mod tls;

/// Partitions of the `series` table per metric.
pub const SHARDS: i32 = 64;
/// Width of a `points` partition: 3 weeks, as in KairosDB.
pub const ROW_WIDTH: i64 = 1_814_400_000;

/// Rows per page when reading points (the driver's default is 5000).
const POINTS_PAGE_SIZE: i32 = 20_000;
/// Points per unlogged batch (all in one partition).
const POINTS_PER_BATCH: usize = 100;
/// Above this many series ids from the tag index, read whole `series` shards.
const SHARD_SCAN_THRESHOLD: u64 = 2_000;
/// Pieces (see [`read_pieces`]) of one series a streamed read has in flight.
const STREAM_PIECES: usize = 8;
const CACHE_TTL: Duration = Duration::from_secs(300);
const CACHE_MAX: usize = 4_000_000;

const KIND_METRIC: &str = "metric_names";
const KIND_TAG_NAME: &str = "tag_names";
const KIND_TAG_VALUE: &str = "tag_values";

/// Connection settings, read from `[storage.cassandra]` in kairox.toml.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CassandraConfig {
    /// Contact points, e.g. `["cass-1:9042", "cass-2:9042"]`.
    pub contact_points: Vec<String>,
    /// Data keyspace. Default `kairox`.
    #[serde(default = "default_keyspace")]
    pub keyspace: String,
    /// Datacenter used for writes. Default `dc_write`.
    #[serde(default = "default_write_dc")]
    pub write_datacenter: String,
    /// Datacenter used for reads. Defaults to `write_datacenter`.
    #[serde(default)]
    pub read_datacenter: Option<String>,
    /// Consistency of queries in the read datacenter. Default
    /// `local_quorum`; `local_one` answers from one replica (faster, may
    /// miss the newest writes while replicas catch up).
    #[serde(default)]
    pub read_consistency: ReadConsistency,
    /// Replication per datacenter when KairoX creates the keyspace.
    /// Default: 1 in the write datacenter (development). Use 3 in production.
    #[serde(default)]
    pub replication: BTreeMap<String, u32>,
    /// Create the keyspace and tables on start. Default true.
    #[serde(default = "yes")]
    pub create_schema: bool,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub password: Option<String>,
    /// Requests in flight per write or query call. Default 256.
    #[serde(default = "default_concurrency")]
    pub concurrency: usize,
    /// Split reads: read each series as `split_slices` time slices side by
    /// side, then join them in time order. Off by default; a query can turn
    /// it on or off with `"split_reads": true|false`.
    #[serde(default)]
    pub split_reads: bool,
    /// Slices per series when split reads are on. Default 4, at most 64.
    #[serde(default = "default_split_slices")]
    pub split_slices: usize,
    /// Per-request timeout in milliseconds. Default 12,000.
    #[serde(default = "default_timeout")]
    pub request_timeout_ms: u64,
    /// Keyspace for security records (admin password hash, API key
    /// hashes), shared by all nodes. Default `kairos_security`.
    #[serde(default = "default_security_keyspace")]
    pub security_keyspace: String,
    /// TLS to Cassandra (client-to-node encryption).
    #[serde(default)]
    pub tls: Option<tls::CassandraTls>,
}

/// How many replicas in the read datacenter must answer a query.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadConsistency {
    #[default]
    LocalQuorum,
    LocalOne,
}

impl ReadConsistency {
    fn level(self) -> Consistency {
        match self {
            ReadConsistency::LocalQuorum => Consistency::LocalQuorum,
            ReadConsistency::LocalOne => Consistency::LocalOne,
        }
    }
}

fn default_keyspace() -> String {
    "kairox".into()
}
fn default_security_keyspace() -> String {
    "kairos_security".into()
}
fn default_write_dc() -> String {
    "dc_write".into()
}
fn yes() -> bool {
    true
}
fn default_concurrency() -> usize {
    256
}
fn default_timeout() -> u64 {
    12_000
}
fn default_split_slices() -> usize {
    4
}

impl CassandraConfig {
    pub fn new(contact_points: Vec<String>) -> Self {
        CassandraConfig {
            contact_points,
            keyspace: default_keyspace(),
            write_datacenter: default_write_dc(),
            read_datacenter: None,
            read_consistency: ReadConsistency::default(),
            replication: BTreeMap::new(),
            create_schema: true,
            username: None,
            password: None,
            concurrency: default_concurrency(),
            split_reads: false,
            split_slices: default_split_slices(),
            request_timeout_ms: default_timeout(),
            security_keyspace: default_security_keyspace(),
            tls: None,
        }
    }

    fn read_dc(&self) -> &str {
        self.read_datacenter.as_deref().unwrap_or(&self.write_datacenter)
    }
}

/// Slices narrower than this are not worth a request of their own.
const MIN_SLICE_MS: i128 = 60_000;

/// The reads for one series: `(row, from, to)` with inclusive bounds, in
/// time order. Every timestamp of `[start, end]` that lies in one of `rows`
/// is in exactly one piece. Without splitting there is one piece per row;
/// with `slices` > 1 the range is cut into equal slices and each row into
/// the parts of those slices it holds.
pub fn read_pieces(rows: &[i64], start: Timestamp, end: Timestamp, slices: usize) -> Vec<(i64, i64, i64)> {
    let mut out = Vec::new();
    if start > end {
        return out;
    }
    let span = end as i128 - start as i128 + 1;
    let n = (slices.clamp(1, 64) as i128).min((span / MIN_SLICE_MS).max(1));
    let width = (span + n - 1) / n;
    for &row in rows {
        let row_end = row.saturating_add(ROW_WIDTH - 1);
        let (lo, hi) = (start.max(row), end.min(row_end));
        if lo > hi {
            continue;
        }
        // Slices k with any overlap with [lo, hi].
        let first = (lo as i128 - start as i128) / width;
        let last = (hi as i128 - start as i128) / width;
        for k in first..=last {
            let s_from = (start as i128 + k * width).max(lo as i128);
            let s_to = (start as i128 + (k + 1) * width - 1).min(hi as i128);
            out.push((row, s_from as i64, s_to as i64));
        }
    }
    out
}

/// Row start of a timestamp (works for negative timestamps too).
pub fn row_time(ts: Timestamp) -> i64 {
    ts - ts.rem_euclid(ROW_WIDTH)
}

/// Stable id of a series: XXH3-64 of the metric and its sorted tags.
pub fn series_id(metric: &str, tags: &Tags) -> i64 {
    use std::hash::Hasher;
    let mut h = twox_hash::XxHash3_64::new();
    h.write(metric.as_bytes());
    for (k, v) in tags {
        h.write(&[0]);
        h.write(k.as_bytes());
        h.write(&[0x1f]);
        h.write(v.as_bytes());
    }
    h.finish() as i64
}

fn shard_of(id: i64) -> i32 {
    ((id as u64) % SHARDS as u64) as i32
}

/// `points.v`: one flags byte, the server timestamp when bit 6 is set
/// (8 bytes big endian), then the value. Flags: bits 0-3 the kind, bits
/// 4-5 the quality (0 good, 1 uncertain, 2 bad). Values written before
/// quality codes have 0 there and read as good. Kinds: 0 long and 1 double
/// (8 bytes big endian), 2 boolean (1 byte), 3 text (UTF-8, the rest).
fn encode_value(p: &Point) -> Vec<u8> {
    let kind = match &p.value {
        Value::Long(_) => 0,
        Value::Double(_) => 1,
        Value::Bool(_) => 2,
        Value::Text(_) => 3,
    };
    let st = if p.server_ts.is_some() { SERVER_TS } else { 0 };
    let mut b = Vec::with_capacity(17);
    b.push(kind | p.quality.code() << 4 | st);
    if let Some(t) = p.server_ts {
        b.extend_from_slice(&t.to_be_bytes());
    }
    match &p.value {
        Value::Long(l) => b.extend_from_slice(&l.to_be_bytes()),
        Value::Double(d) => b.extend_from_slice(&d.to_be_bytes()),
        Value::Bool(x) => b.push(u8::from(*x)),
        Value::Text(t) => b.extend_from_slice(t.as_bytes()),
    }
    b
}

/// Flags bit: a server timestamp follows the flags byte.
const SERVER_TS: u8 = 0x40;

/// The point stored at `ts`.
fn decode_value(ts: i64, b: &[u8]) -> Option<Point> {
    let (&flags, mut rest) = b.split_first()?;
    if flags & 0x80 != 0 {
        return None;
    }
    let quality = Quality::from_code(flags >> 4 & 3)?;
    let server_ts = if flags & SERVER_TS != 0 {
        let (t, r) = rest.split_first_chunk::<8>()?;
        rest = r;
        Some(i64::from_be_bytes(*t))
    } else {
        None
    };
    let value = match flags & 0x0f {
        0 => Value::Long(i64::from_be_bytes(rest.try_into().ok()?)),
        1 => Value::Double(f64::from_be_bytes(rest.try_into().ok()?)),
        2 if rest.len() == 1 => Value::Bool(rest[0] != 0),
        3 => Value::text(std::str::from_utf8(rest).ok()?),
        _ => return None,
    };
    Some(Point { ts, value, quality, server_ts })
}

/// A request or answer that is wrong, whatever the state of Cassandra.
pub fn err(e: impl std::fmt::Display) -> Error {
    Error::Storage(format!("cassandra: {e}"))
}

/// A failed request to Cassandra, classified: down (cannot be reached),
/// timed out, or busy (reachable but failed the request for a passing
/// reason). Only "down" lets a read answer from the write-ahead log alone.
pub fn unavailable<E: std::error::Error + 'static>(e: E) -> Error {
    let msg = format!("cassandra: {e}");
    match classify(&e) {
        Kind::Down => Error::Unavailable(msg),
        Kind::Timeout => Error::Timeout(msg),
        Kind::Busy => Error::Busy(msg),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Down,
    Timeout,
    Busy,
}

/// Walk the driver's error types to the cause. Anything not recognised as a
/// timeout or a server-side failure counts as Cassandra being down (the
/// session could not be built, no host, no connection, broken connection).
fn classify(e: &(dyn std::error::Error + 'static)) -> Kind {
    use scylla::client::pager::{NextPageError, NextRowError};
    use scylla::errors::{ExecutionError, PagerExecutionError, PrepareError, RequestAttemptError, RequestError};
    fn attempt(a: &RequestAttemptError) -> Kind {
        use scylla::errors::DbError;
        match a {
            RequestAttemptError::DbError(db, _) => match db {
                DbError::ReadTimeout { .. } | DbError::WriteTimeout { .. } => Kind::Timeout,
                // Too few live replicas for the consistency level, or the
                // node is still joining: the data cannot be read at all.
                DbError::Unavailable { .. } | DbError::IsBootstrapping => Kind::Down,
                _ => Kind::Busy,
            },
            RequestAttemptError::BrokenConnectionError(_) | RequestAttemptError::UnableToAllocStreamId => Kind::Down,
            _ => Kind::Busy,
        }
    }
    fn request(r: &RequestError) -> Kind {
        match r {
            RequestError::EmptyPlan | RequestError::ConnectionPoolError(_) => Kind::Down,
            RequestError::RequestTimeout(_) => Kind::Timeout,
            RequestError::LastAttemptError(a) => attempt(a),
            _ => Kind::Busy,
        }
    }
    fn prepare(p: &PrepareError) -> Kind {
        match p {
            PrepareError::ConnectionPoolError(_) => Kind::Down,
            PrepareError::AllAttemptsFailed { first_attempt } => attempt(first_attempt),
            _ => Kind::Busy,
        }
    }
    fn page(p: &NextPageError) -> Kind {
        match p {
            NextPageError::RequestFailure(r) => request(r),
            _ => Kind::Busy,
        }
    }
    if let Some(x) = e.downcast_ref::<ExecutionError>() {
        return match x {
            ExecutionError::EmptyPlan | ExecutionError::ConnectionPoolError(_) => Kind::Down,
            ExecutionError::RequestTimeout(_) => Kind::Timeout,
            ExecutionError::LastAttemptError(a) => attempt(a),
            ExecutionError::PrepareError(p) => prepare(p),
            _ => Kind::Busy,
        };
    }
    if let Some(x) = e.downcast_ref::<PagerExecutionError>() {
        return match x {
            PagerExecutionError::NextPageError(p) => page(p),
            PagerExecutionError::PrepareError(p) => prepare(p),
            _ => Kind::Busy,
        };
    }
    if let Some(x) = e.downcast_ref::<NextRowError>() {
        return match x {
            NextRowError::NextPageError(p) => page(p),
            _ => Kind::Busy,
        };
    }
    if let Some(x) = e.downcast_ref::<RequestError>() {
        return request(x);
    }
    if let Some(x) = e.downcast_ref::<RequestAttemptError>() {
        return attempt(x);
    }
    Kind::Down
}

/// A row from a paged read: a failed page fetch (Cassandra down or slow) is
/// worth retrying, a row that does not decode is not.
pub fn row_err(e: scylla::client::pager::NextRowError) -> Error {
    match e {
        scylla::client::pager::NextRowError::NextPageError(_) => unavailable(e),
        _ => err(e),
    }
}

struct Stmts {
    ins_series: PreparedStatement,
    ins_tag_index: PreparedStatement,
    ins_series_row: PreparedStatement,
    ins_point: PreparedStatement,
    ins_string: PreparedStatement,
    /// `(series_id, row_time, ts, v, write time)`.
    ins_point_at: PreparedStatement,
    sel_kinds: PreparedStatement,
    sel_series_shard: PreparedStatement,
    sel_series_one: PreparedStatement,
    sel_tag_index: PreparedStatement,
    sel_series_rows: PreparedStatement,
    sel_series_rows_all: PreparedStatement,
    sel_points: PreparedStatement,
    sel_strings: PreparedStatement,
    del_points_range: PreparedStatement,
    del_points_partition: PreparedStatement,
    del_series_rows: PreparedStatement,
    del_tag_index: PreparedStatement,
    del_series_shard: PreparedStatement,
    del_string: PreparedStatement,
    release_version: PreparedStatement,
    /// Blocks of a partition in a `block_start` range (read profile).
    sel_blocks: PreparedStatement,
    /// The same at `LOCAL_QUORUM`, for packing and deletes.
    sel_blocks_q: PreparedStatement,
    /// Rows of a partition in a range at `LOCAL_QUORUM`, for packing.
    sel_points_q: PreparedStatement,
    /// `(ts, data, series_id, row_time, block_start)`.
    ins_block: PreparedStatement,
    /// `(ts, series_id, row_time, block_start)`.
    del_block: PreparedStatement,
    /// `(ts, series_id, row_time)`.
    del_blocks_partition: PreparedStatement,
    /// `(ts, series_id, row_time, from, to)`: rows written up to `ts` only.
    del_points_before: PreparedStatement,
}

struct MetaStmts {
    service_keys: PreparedStatement,
    keys: PreparedStatement,
    get: PreparedStatement,
    put: PreparedStatement,
    del: PreparedStatement,
}

struct KvStmts {
    all: PreparedStatement,
    get: PreparedStatement,
    put: PreparedStatement,
    del: PreparedStatement,
}

struct AuditStmts {
    insert: PreparedStatement,
    select: PreparedStatement,
    /// The table has the `signature` column (added in phase 4; a table
    /// made earlier without `create_schema` may lack it).
    signed: bool,
}

/// One row of `kairos_security.audit_log` (see [`records::CassandraAudit`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditRow {
    /// Milliseconds since the epoch.
    pub time: i64,
    /// Unique within the millisecond.
    pub id: String,
    pub actor: String,
    pub action: String,
    pub target: String,
    pub outcome: String,
    pub detail: String,
    pub source: String,
    /// Electronic signature as JSON, or empty (ADR 0021).
    pub signature: String,
}

/// Audit rows are partitioned by UTC day (days since the epoch).
pub fn audit_day(time_ms: i64) -> i64 {
    time_ms.div_euclid(86_400_000)
}
#[derive(Default)]
struct Caches {
    since: Option<Instant>,
    /// The kinds written for each series ([`kinds`]).
    series: HashMap<i64, u8>,
    rows: HashSet<(i64, i64)>,
    strings: HashSet<(&'static str, String)>,
}

impl Caches {
    fn maybe_reset(&mut self) {
        let size = self.series.len() + self.rows.len() + self.strings.len();
        if self.since.is_none_or(|t| t.elapsed() > CACHE_TTL) || size > CACHE_MAX {
            *self = Caches { since: Some(Instant::now()), ..Default::default() };
        }
    }
}

struct Connected {
    session: Session,
    st: Stmts,
    write: ExecutionProfileHandle,
}

pub struct CassandraStore {
    cfg: CassandraConfig,
    conn: OnceCell<Connected>,
    /// Security statements, prepared on first use (and retried after a
    /// failure) so a missing security table never blocks data access.
    kv: OnceCell<KvStmts>,
    /// Background job records, prepared on first use like `kv`.
    jobs: OnceCell<KvStmts>,
    /// KairosDB metadata (`<keyspace>.metadata`), prepared on first use.
    meta: OnceCell<MetaStmts>,
    /// Audit log (`<security keyspace>.audit_log`), prepared on first use.
    audit: OnceCell<AuditStmts>,
    caches: Mutex<Caches>,
    /// Pieces all streamed reads together may have in flight: bounds their memory.
    stream_slots: Arc<Semaphore>,
    /// See [`pack::CLOCK_MARGIN_MICROS`]; tests set 0.
    pack_margin_micros: std::sync::atomic::AtomicI64,
    /// `INSERT ... JSON` per table, for restores.
    json_inserts: Mutex<HashMap<String, PreparedStatement>>,
}

impl CassandraStore {
    /// Create the store; connects on first use.
    pub fn new(cfg: CassandraConfig) -> Self {
        CassandraStore {
            cfg,
            conn: OnceCell::new(),
            kv: OnceCell::new(),
            jobs: OnceCell::new(),
            meta: OnceCell::new(),
            audit: OnceCell::new(),
            caches: Mutex::new(Caches::default()),
            stream_slots: Arc::new(Semaphore::new(
                (4 * std::thread::available_parallelism().map_or(4, |n| n.get())).max(2 * STREAM_PIECES),
            )),
            pack_margin_micros: std::sync::atomic::AtomicI64::new(pack::CLOCK_MARGIN_MICROS),
            json_inserts: Mutex::default(),
        }
    }

    /// Create the store and connect now (fails if Cassandra is unreachable).
    pub async fn connect(cfg: CassandraConfig) -> Result<Self> {
        let s = Self::new(cfg);
        s.conn().await?;
        Ok(s)
    }

    pub fn config(&self) -> &CassandraConfig {
        &self.cfg
    }

    /// Tests only: how much older than the start of a pack a row must be
    /// to be deleted once packed (default one minute, for clock skew).
    #[doc(hidden)]
    pub fn set_pack_margin(&self, d: Duration) {
        self.pack_margin_micros.store(d.as_micros() as i64, std::sync::atomic::Ordering::Relaxed);
    }

    async fn kv_table<'a>(&'a self, c: &Connected, jobs: bool) -> Result<&'a KvStmts> {
        let (cell, table) = if jobs {
            (&self.jobs, format!("{}.jobs", self.cfg.keyspace))
        } else {
            (&self.kv, format!("{}.kv", self.cfg.security_keyspace))
        };
        cell.get_or_try_init(|| async {
            let prep = |q: String| async {
                let mut p = c.session.prepare(q).await.map_err(|e| {
                    Error::Storage(format!("table {table}: {e} (create it or set create_schema = true)"))
                })?;
                p.set_execution_profile_handle(Some(c.write.clone()));
                Ok::<_, Error>(p)
            };
            Ok(KvStmts {
                all: prep(format!("SELECT k, v FROM {table}")).await?,
                get: prep(format!("SELECT v FROM {table} WHERE k = ?")).await?,
                put: prep(format!("INSERT INTO {table} (k, v) VALUES (?, ?)")).await?,
                del: prep(format!("DELETE FROM {table} WHERE k = ?")).await?,
            })
        })
        .await
    }

    async fn meta_stmts<'a>(&'a self, c: &Connected) -> Result<&'a MetaStmts> {
        let t = format!("{}.metadata", self.cfg.keyspace);
        self.meta
            .get_or_try_init(|| async {
                let prep = |q: String| async {
                    let mut p = c.session.prepare(q).await.map_err(|e| {
                        Error::Storage(format!("table {t}: {e} (create it or set create_schema = true)"))
                    })?;
                    p.set_execution_profile_handle(Some(c.write.clone()));
                    Ok::<_, Error>(p)
                };
                Ok(MetaStmts {
                    service_keys: prep(format!("SELECT service_key FROM {t} WHERE service = ?")).await?,
                    keys: prep(format!("SELECT key FROM {t} WHERE service = ? AND service_key = ?")).await?,
                    get: prep(format!("SELECT value FROM {t} WHERE service = ? AND service_key = ? AND key = ?"))
                        .await?,
                    put: prep(format!("INSERT INTO {t} (service, service_key, key, value) VALUES (?, ?, ?, ?)"))
                        .await?,
                    del: prep(format!("DELETE FROM {t} WHERE service = ? AND service_key = ? AND key = ?")).await?,
                })
            })
            .await
    }

    async fn meta_strings(&self, which: bool, values: Vec<String>) -> Result<Vec<String>> {
        let c = self.conn().await?;
        let m = self.meta_stmts(c).await?;
        let st = if which { m.service_keys.clone() } else { m.keys.clone() };
        let mut rows =
            c.session.execute_iter(st, values).await.map_err(unavailable)?.rows_stream::<(String,)>().map_err(err)?;
        let mut out = Vec::new();
        while let Some(r) = rows.next().await {
            out.push(r.map_err(unavailable)?.0);
        }
        out.dedup();
        Ok(out)
    }

    async fn table_list(&self, jobs: bool) -> Result<Vec<(String, String)>> {
        let c = self.conn().await?;
        let kv = self.kv_table(c, jobs).await?;
        let mut rows = c
            .session
            .execute_iter(kv.all.clone(), ())
            .await
            .map_err(unavailable)?
            .rows_stream::<(String, String)>()
            .map_err(err)?;
        let mut out = Vec::new();
        while let Some(r) = rows.next().await {
            out.push(r.map_err(unavailable)?);
        }
        Ok(out)
    }

    async fn table_get(&self, jobs: bool, key: &str) -> Result<Option<String>> {
        let c = self.conn().await?;
        let kv = self.kv_table(c, jobs).await?;
        let res = c.session.execute_unpaged(&kv.get, (key,)).await.map_err(unavailable)?;
        let rows = res.into_rows_result().map_err(err)?;
        let v = rows.maybe_first_row::<(String,)>().map_err(err)?;
        Ok(v.map(|(v,)| v))
    }

    async fn table_put(&self, jobs: bool, key: &str, value: &str) -> Result<()> {
        let c = self.conn().await?;
        c.session.execute_unpaged(&self.kv_table(c, jobs).await?.put, (key, value)).await.map_err(unavailable)?;
        Ok(())
    }

    async fn table_delete(&self, jobs: bool, key: &str) -> Result<()> {
        let c = self.conn().await?;
        c.session.execute_unpaged(&self.kv_table(c, jobs).await?.del, (key,)).await.map_err(unavailable)?;
        Ok(())
    }

    /// Every security record (`kairos_security.kv`).
    pub async fn kv_list(&self) -> Result<Vec<(String, String)>> {
        self.table_list(false).await
    }

    /// One security record, read now.
    pub async fn kv_get(&self, key: &str) -> Result<Option<String>> {
        self.table_get(false, key).await
    }

    pub async fn kv_put(&self, key: &str, value: &str) -> Result<()> {
        self.table_put(false, key, value).await
    }

    pub async fn kv_delete(&self, key: &str) -> Result<()> {
        self.table_delete(false, key).await
    }

    async fn audit_stmts<'a>(&'a self, c: &Connected) -> Result<&'a AuditStmts> {
        let t = format!("{}.audit_log", self.cfg.security_keyspace);
        self.audit
            .get_or_try_init(|| async {
                let prep = |q: String| async {
                    let mut p = c.session.prepare(q).await.map_err(|e| {
                        Error::Storage(format!("table {t}: {e} (create it or set create_schema = true)"))
                    })?;
                    p.set_execution_profile_handle(Some(c.write.clone()));
                    Ok::<_, Error>(p)
                };
                let signed = (
                    prep(format!(
                        "INSERT INTO {t} (day, time, id, actor, action, target, outcome, detail, source, signature) \
                         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?) USING TTL ?"
                    ))
                    .await,
                    prep(format!(
                        "SELECT time, id, actor, action, target, outcome, detail, source, signature FROM {t} \
                         WHERE day = ? AND time >= ? AND time <= ?"
                    ))
                    .await,
                );
                if let (Ok(insert), Ok(select)) = signed {
                    return Ok(AuditStmts { insert, select, signed: true });
                }
                tracing::warn!(
                    "{t} has no signature column: electronic signatures are not stored; \
                     run ALTER TABLE {t} ADD signature text (or set create_schema = true)"
                );
                Ok(AuditStmts {
                    insert: prep(format!(
                        "INSERT INTO {t} (day, time, id, actor, action, target, outcome, detail, source) \
                         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?) USING TTL ?"
                    ))
                    .await?,
                    select: prep(format!(
                        "SELECT time, id, actor, action, target, outcome, detail, source FROM {t} \
                         WHERE day = ? AND time >= ? AND time <= ?"
                    ))
                    .await?,
                    signed: false,
                })
            })
            .await
    }

    /// Store an audit row; it expires after `ttl_secs` (0: never).
    pub async fn audit_append(&self, r: &AuditRow, ttl_secs: i32) -> Result<()> {
        let c = self.conn().await?;
        let stmts = self.audit_stmts(c).await?;
        let (day, ttl) = (audit_day(r.time), ttl_secs.max(0));
        let (t, id, a, ac, tg, o, d, s) =
            (r.time, &r.id, &r.actor, &r.action, &r.target, &r.outcome, &r.detail, &r.source);
        if stmts.signed {
            let v = (day, t, id, a, ac, tg, o, d, s, &r.signature, ttl);
            c.session.execute_unpaged(&stmts.insert, v).await.map_err(unavailable)?;
        } else {
            if !r.signature.is_empty() {
                return Err(Error::Storage(
                    "the audit table cannot store electronic signatures (no signature column)".into(),
                ));
            }
            let v = (day, t, id, a, ac, tg, o, d, s, ttl);
            c.session.execute_unpaged(&stmts.insert, v).await.map_err(unavailable)?;
        }
        Ok(())
    }

    /// Audit rows of one day between `from` and `to`, newest first.
    pub async fn audit_rows(&self, day: i64, from: i64, to: i64) -> Result<Vec<AuditRow>> {
        let c = self.conn().await?;
        let stmts = self.audit_stmts(c).await?;
        let st = stmts.select.clone();
        let mut out = Vec::new();
        let pager = c.session.execute_iter(st, (day, from, to)).await.map_err(unavailable)?;
        if stmts.signed {
            type Row = (i64, String, String, String, String, String, String, String, Option<String>);
            let mut rows = pager.rows_stream::<Row>().map_err(err)?;
            while let Some(r) = rows.next().await {
                let (time, id, actor, action, target, outcome, detail, source, signature) = r.map_err(unavailable)?;
                let signature = signature.unwrap_or_default();
                out.push(AuditRow { time, id, actor, action, target, outcome, detail, source, signature });
            }
        } else {
            type Row = (i64, String, String, String, String, String, String, String);
            let mut rows = pager.rows_stream::<Row>().map_err(err)?;
            while let Some(r) = rows.next().await {
                let (time, id, actor, action, target, outcome, detail, source) = r.map_err(unavailable)?;
                out.push(AuditRow {
                    time,
                    id,
                    actor,
                    action,
                    target,
                    outcome,
                    detail,
                    source,
                    signature: String::new(),
                });
            }
        }
        Ok(out)
    }

    /// Every background job record (`<keyspace>.jobs`).
    pub async fn jobs_list(&self) -> Result<Vec<(String, String)>> {
        self.table_list(true).await
    }

    pub async fn jobs_put(&self, key: &str, value: &str) -> Result<()> {
        self.table_put(true, key, value).await
    }

    pub async fn jobs_delete(&self, key: &str) -> Result<()> {
        self.table_delete(true, key).await
    }

    async fn conn(&self) -> Result<&Connected> {
        self.conn.get_or_try_init(|| connect(&self.cfg)).await
    }

    fn caches(&self) -> std::sync::MutexGuard<'_, Caches> {
        let mut c = self.caches.lock().unwrap_or_else(|e| e.into_inner());
        c.maybe_reset();
        c
    }

    fn reset_caches(&self) {
        *self.caches.lock().unwrap_or_else(|e| e.into_inner()) = Caches::default();
    }

    /// Run futures with at most `concurrency` in flight; first error wins.
    async fn run<F, T>(&self, futs: Vec<F>) -> Result<Vec<T>>
    where
        F: Future<Output = Result<T>>,
    {
        stream::iter(futs).buffer_unordered(self.cfg.concurrency.max(1)).try_collect().await
    }

    /// Series ids and tags of `metric` matching `filter`.
    async fn resolve(&self, c: &Connected, metric: &str, filter: &TagFilter) -> Result<Vec<(i64, Tags)>> {
        if filter.tags.is_empty() {
            return self.all_series(c, metric, None).await;
        }
        let mut set: Option<RoaringTreemap> = None;
        for (key, values) in &filter.tags {
            let futs: Vec<_> = values
                .iter()
                .map(|v| async move {
                    let mut ids = RoaringTreemap::new();
                    let mut rows = c
                        .session
                        .execute_iter(c.st.sel_tag_index.clone(), (metric, key.as_str(), v.as_str()))
                        .await
                        .map_err(unavailable)?
                        .rows_stream::<(i64,)>()
                        .map_err(err)?;
                    while let Some(r) = rows.next().await {
                        ids.insert(r.map_err(row_err)?.0 as u64);
                    }
                    Ok::<_, Error>(ids)
                })
                .collect();
            let mut union = RoaringTreemap::new();
            for ids in self.run(futs).await? {
                union |= ids;
            }
            set = Some(match set {
                None => union,
                Some(s) => s & union,
            });
            if set.as_ref().is_some_and(|s| s.is_empty()) {
                return Ok(Vec::new());
            }
        }
        let ids = set.unwrap_or_default();
        let found = if ids.len() > SHARD_SCAN_THRESHOLD {
            self.all_series(c, metric, Some(&ids)).await?
        } else {
            let futs: Vec<_> = ids
                .iter()
                .map(|id| async move {
                    let id = id as i64;
                    let r = c
                        .session
                        .execute_unpaged(&c.st.sel_series_one, (metric, shard_of(id), id))
                        .await
                        .map_err(unavailable)?
                        .into_rows_result()
                        .map_err(err)?;
                    let tags = r.maybe_first_row::<(BTreeMap<String, String>,)>().map_err(err)?;
                    Ok::<_, Error>(tags.map(|t| (id, t.0)))
                })
                .collect();
            self.run(futs).await?.into_iter().flatten().collect()
        };
        Ok(found.into_iter().filter(|(_, t)| filter.matches(t)).collect())
    }

    async fn all_series(&self, c: &Connected, metric: &str, only: Option<&RoaringTreemap>) -> Result<Vec<(i64, Tags)>> {
        let futs: Vec<_> = (0..SHARDS)
            .map(|shard| async move {
                let mut out = Vec::new();
                let mut rows = c
                    .session
                    .execute_iter(c.st.sel_series_shard.clone(), (metric, shard))
                    .await
                    .map_err(unavailable)?
                    .rows_stream::<(i64, BTreeMap<String, String>)>()
                    .map_err(err)?;
                while let Some(r) = rows.next().await {
                    let (id, tags) = r.map_err(row_err)?;
                    if only.is_none_or(|s| s.contains(id as u64)) {
                        out.push((id, tags));
                    }
                }
                Ok::<_, Error>(out)
            })
            .collect();
        Ok(self.run(futs).await?.into_iter().flatten().collect())
    }

    /// Row starts of `id` that may hold points in `[start, end]`.
    async fn rows_in_range(&self, c: &Connected, id: i64, start: Timestamp, end: Timestamp) -> Result<Vec<i64>> {
        let mut out = Vec::new();
        let mut rows = c
            .session
            .execute_iter(c.st.sel_series_rows.clone(), (id, row_time(start), row_time(end)))
            .await
            .map_err(unavailable)?
            .rows_stream::<(i64,)>()
            .map_err(err)?;
        while let Some(r) = rows.next().await {
            out.push(r.map_err(row_err)?.0);
        }
        Ok(out)
    }

    async fn read_series(
        &self,
        c: &Connected,
        id: i64,
        start: Timestamp,
        end: Timestamp,
        split: bool,
    ) -> Result<Vec<Point>> {
        // A long range spans several 3-week rows; with split reads each row is
        // also read as slices. The pieces run side by side and are joined in
        // time order, so the points are the same either way.
        let rows = self.rows_in_range(c, id, start, end).await?;
        let pieces = read_pieces(&rows, start, end, if split { self.cfg.split_slices } else { 1 });
        let parts: Vec<Vec<Point>> = stream::iter(pieces)
            .map(|(row, from, to)| async move {
                let rows = read_rows(c, id, row, from, to);
                let blocks = read_blocks(c, &c.st.sel_blocks, id, row, from, to);
                let (rows, blocks) = futures::try_join!(rows, blocks)?;
                Ok::<_, Error>(merge_points(rows, blocks.into_iter().flat_map(|(_, _, p)| p).collect()))
            })
            .buffered(self.cfg.concurrency.max(1))
            .try_collect()
            .await?;
        Ok(parts.concat())
    }

    /// The points of `pieces`, in order, a few pieces read and decoded ahead.
    fn stream_pieces<'a>(
        &'a self,
        c: &'a Connected,
        id: i64,
        pieces: Vec<(i64, i64, i64)>,
    ) -> impl futures::Stream<Item = Result<Vec<Chunk>>> + Send + 'a {
        stream::iter(pieces)
            // One after the other, so a series never waits for a slot that
            // its own later pieces hold.
            .then(move |piece| async move {
                let slot = self.stream_slots.clone().acquire_owned().await;
                (piece, slot.expect("the semaphore is never closed"))
            })
            .map(move |((row, from, to), slot)| async move {
                let blocks = read_raw_blocks(c, &c.st.sel_blocks, id, row, from, to);
                let (rows, blocks) = futures::try_join!(read_rows(c, id, row, from, to), blocks)?;
                // Decoding is all CPU: spread it over the cores the query may use.
                let core = kairox_storage::cores::permit().await;
                let chunks = tokio::task::spawn_blocking(move || {
                    let _core = core;
                    let chunks = blocks.into_iter().filter_map(|(start, data)| {
                        let mut chunk = checked(blocks::decode_chunk(&data), id, start)?;
                        chunk.clip(from, to);
                        (!chunk.is_empty()).then_some(chunk)
                    });
                    overlay(chunks.collect(), rows, Wins::Added)
                })
                .await
                .map_err(err)?;
                Ok::<_, Error>((chunks, slot))
            })
            .buffered(STREAM_PIECES)
            .map_ok(|(chunks, _slot)| chunks)
    }

    async fn strings(&self, kind: &str) -> Result<Vec<String>> {
        let c = self.conn().await?;
        let mut out = Vec::new();
        let mut rows = c
            .session
            .execute_iter(c.st.sel_strings.clone(), (kind,))
            .await
            .map_err(unavailable)?
            .rows_stream::<(String,)>()
            .map_err(err)?;
        while let Some(r) = rows.next().await {
            out.push(r.map_err(row_err)?.0);
        }
        Ok(out)
    }
}

/// Width of a compressed block: one hour. Divides [`ROW_WIDTH`], so a
/// block never crosses a partition.
pub const BLOCK_WIDTH: i64 = 3_600_000;

/// Start of the block window holding `ts`.
pub fn block_start(ts: Timestamp) -> i64 {
    ts.saturating_sub(ts.rem_euclid(BLOCK_WIDTH))
}

/// Microseconds since the epoch: the Cassandra write time of block
/// statements, so a later delete always shadows an earlier pack.
pub(crate) fn now_micros() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_micros() as i64).unwrap_or(0)
}

/// Points of one partition in `[from, to]` that are stored as rows.
async fn read_rows(c: &Connected, id: i64, row: i64, from: Timestamp, to: Timestamp) -> Result<Vec<Point>> {
    let mut points = Vec::new();
    let mut rows = c
        .session
        .execute_iter(c.st.sel_points.clone(), (id, row, from, to))
        .await
        .map_err(unavailable)?
        .rows_stream::<(i64, Vec<u8>)>()
        .map_err(err)?;
    while let Some(r) = rows.next().await {
        let (ts, v) = r.map_err(row_err)?;
        match decode_value(ts, &v) {
            Some(p) => points.push(p),
            None => tracing::warn!(series_id = id, ts, "cassandra: skipping undecodable value"),
        }
    }
    Ok(points)
}

/// A decoded block; one that does not decode is skipped with a warning (its
/// points are unreadable either way).
fn checked<T>(decoded: std::result::Result<T, blocks::BlockError>, id: i64, block_start: i64) -> Option<T> {
    decoded.inspect_err(|e| tracing::warn!(series_id = id, block_start, error = %e, "cassandra: skipping a block")).ok()
}

/// Blocks of one partition that overlap `[from, to]`, as stored:
/// `(block_start, bytes)`.
async fn read_raw_blocks(
    c: &Connected,
    st: &PreparedStatement,
    id: i64,
    row: i64,
    from: Timestamp,
    to: Timestamp,
) -> Result<Vec<(i64, Vec<u8>)>> {
    let lo = block_start(from).max(row);
    c.session
        .execute_iter(st.clone(), (id, row, lo, to))
        .await
        .map_err(unavailable)?
        .rows_stream::<(i64, Vec<u8>)>()
        .map_err(err)?
        .map_err(row_err)
        .try_collect()
        .await
}

/// Blocks of one partition that overlap `[from, to]`: `(block_start, raw
/// bytes, points in [from, to])`.
async fn read_blocks(
    c: &Connected,
    st: &PreparedStatement,
    id: i64,
    row: i64,
    from: Timestamp,
    to: Timestamp,
) -> Result<Vec<(i64, Vec<u8>, Vec<Point>)>> {
    let mut out = Vec::new();
    for (start, data) in read_raw_blocks(c, st, id, row, from, to).await? {
        if let Some(mut pts) = checked(blocks::decode(&data), id, start) {
            pts.retain(|p| p.ts >= from && p.ts <= to);
            out.push((start, data, pts));
        }
    }
    Ok(out)
}

/// Join row points and block points (each sorted by time); a row wins over
/// a block point with the same timestamp, since rows are always newer.
pub(crate) fn merge_points(rows: Vec<Point>, blocks: Vec<Point>) -> Vec<Point> {
    if blocks.is_empty() {
        return rows;
    }
    if rows.is_empty() {
        return blocks;
    }
    let mut out = Vec::with_capacity(rows.len() + blocks.len());
    let mut b = blocks.into_iter().peekable();
    for r in rows {
        while let Some(p) = b.next_if(|p| p.ts <= r.ts) {
            if p.ts < r.ts {
                out.push(p);
            }
        }
        out.push(r);
    }
    out.extend(b);
    out
}

impl CassandraStore {
    /// Remove the points in `[from, to]` (inside partition `row`) from its
    /// blocks: whole blocks are deleted, others rewritten without them.
    async fn delete_from_blocks(&self, c: &Connected, id: i64, row: i64, from: Timestamp, to: Timestamp) -> Result<()> {
        let t = now_micros();
        let lo = block_start(from).max(row);
        let mut found = Vec::new();
        let mut rows = c
            .session
            .execute_iter(c.st.sel_blocks_q.clone(), (id, row, lo, to))
            .await
            .map_err(unavailable)?
            .rows_stream::<(i64, Vec<u8>)>()
            .map_err(err)?;
        while let Some(r) = rows.next().await {
            found.push(r.map_err(row_err)?);
        }
        for (start, data) in found {
            if from <= start && start + BLOCK_WIDTH - 1 <= to {
                c.session.execute_unpaged(&c.st.del_block, (t, id, row, start)).await.map_err(unavailable)?;
                continue;
            }
            let mut pts = blocks::decode(&data).map_err(|e| Error::Storage(format!("cassandra: {e}")))?;
            let n = pts.len();
            pts.retain(|p| p.ts < from || p.ts > to);
            if pts.len() == n {
                continue;
            }
            match blocks::encode(&pts) {
                Ok(enc) => {
                    c.session.execute_unpaged(&c.st.ins_block, (t, enc, id, row, start)).await.map_err(unavailable)?
                }
                Err(_) => c.session.execute_unpaged(&c.st.del_block, (t, id, row, start)).await.map_err(unavailable)?,
            };
        }
        Ok(())
    }
}

fn profile(dc: &str, consistency: Consistency, timeout: Duration) -> ExecutionProfileHandle {
    let policy = DefaultPolicy::builder().prefer_datacenter(dc.to_string()).permit_dc_failover(true).build();
    ExecutionProfile::builder()
        .load_balancing_policy(policy)
        .consistency(consistency)
        .request_timeout(Some(timeout))
        .build()
        .into_handle()
}

async fn connect(cfg: &CassandraConfig) -> Result<Connected> {
    let timeout = Duration::from_millis(cfg.request_timeout_ms);
    let write = profile(&cfg.write_datacenter, Consistency::LocalQuorum, timeout);
    let read = profile(cfg.read_dc(), cfg.read_consistency.level(), timeout);
    let mut b = SessionBuilder::new()
        .known_nodes(&cfg.contact_points)
        .connection_timeout(Duration::from_secs(5))
        .default_execution_profile_handle(write.clone());
    if let (Some(u), Some(p)) = (&cfg.username, &cfg.password) {
        b = b.user(u, p);
    }
    if let Some(t) = &cfg.tls {
        b = b.tls_context(Some(t.client_config()?));
    }
    let session = b.build().await.map_err(unavailable)?;
    let ks = &cfg.keyspace;
    let sks = &cfg.security_keyspace;
    for k in [ks, sks] {
        if !k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') || k.is_empty() {
            return Err(Error::Storage(format!("invalid keyspace name: {k}")));
        }
    }
    if cfg.create_schema {
        create_schema(&session, cfg).await?;
    }
    let prep = |q: String, h: &ExecutionProfileHandle| {
        let session = &session;
        let h = h.clone();
        async move {
            let mut p = session.prepare(q).await.map_err(err)?;
            p.set_execution_profile_handle(Some(h));
            Ok::<_, Error>(p)
        }
    };
    let (w, r) = (&write, &read);
    let st = Stmts {
        ins_series: prep(
            format!(
                "INSERT INTO {ks}.series (metric, shard, series_id, tags, k_number, k_bool, k_text) \
                 VALUES (?, ?, ?, ?, ?, ?, ?)"
            ),
            w,
        )
        .await?,
        ins_point_at: prep(
            format!("INSERT INTO {ks}.points (series_id, row_time, ts, v) VALUES (?, ?, ?, ?) USING TIMESTAMP ?"),
            w,
        )
        .await?,
        sel_kinds: prep(
            format!(
                "SELECT k_number, k_bool, k_text FROM {ks}.series WHERE metric = ? AND shard = ? AND series_id = ?"
            ),
            w,
        )
        .await?,
        ins_tag_index: prep(
            format!("INSERT INTO {ks}.tag_index (metric, tag_key, tag_value, series_id) VALUES (?, ?, ?, ?)"),
            w,
        )
        .await?,
        ins_series_row: prep(format!("INSERT INTO {ks}.series_rows (series_id, row_time) VALUES (?, ?)"), w).await?,
        ins_point: prep(format!("INSERT INTO {ks}.points (series_id, row_time, ts, v) VALUES (?, ?, ?, ?)"), w).await?,
        ins_string: prep(format!("INSERT INTO {ks}.string_index (kind, value) VALUES (?, ?)"), w).await?,
        sel_series_shard: prep(format!("SELECT series_id, tags FROM {ks}.series WHERE metric = ? AND shard = ?"), r)
            .await?,
        sel_series_one: prep(
            format!("SELECT tags FROM {ks}.series WHERE metric = ? AND shard = ? AND series_id = ?"),
            r,
        )
        .await?,
        sel_tag_index: prep(
            format!("SELECT series_id FROM {ks}.tag_index WHERE metric = ? AND tag_key = ? AND tag_value = ?"),
            r,
        )
        .await?,
        sel_series_rows: prep(
            format!("SELECT row_time FROM {ks}.series_rows WHERE series_id = ? AND row_time >= ? AND row_time <= ?"),
            r,
        )
        .await?,
        sel_series_rows_all: prep(format!("SELECT row_time FROM {ks}.series_rows WHERE series_id = ?"), w).await?,
        sel_points: {
            let mut st = prep(
                format!("SELECT ts, v FROM {ks}.points WHERE series_id = ? AND row_time = ? AND ts >= ? AND ts <= ?"),
                r,
            )
            .await?;
            // Points are small; bigger pages mean fewer round trips on long ranges.
            st.set_page_size(POINTS_PAGE_SIZE);
            st
        },
        sel_strings: prep(format!("SELECT value FROM {ks}.string_index WHERE kind = ?"), r).await?,
        del_points_range: prep(
            format!("DELETE FROM {ks}.points WHERE series_id = ? AND row_time = ? AND ts >= ? AND ts <= ?"),
            w,
        )
        .await?,
        del_points_partition: prep(format!("DELETE FROM {ks}.points WHERE series_id = ? AND row_time = ?"), w).await?,
        del_series_rows: prep(format!("DELETE FROM {ks}.series_rows WHERE series_id = ?"), w).await?,
        del_tag_index: prep(
            format!("DELETE FROM {ks}.tag_index WHERE metric = ? AND tag_key = ? AND tag_value = ? AND series_id = ?"),
            w,
        )
        .await?,
        del_series_shard: prep(format!("DELETE FROM {ks}.series WHERE metric = ? AND shard = ?"), w).await?,
        del_string: prep(format!("DELETE FROM {ks}.string_index WHERE kind = ? AND value = ?"), w).await?,
        release_version: prep("SELECT release_version FROM system.local".into(), r).await?,
        sel_blocks: prep(
            format!(
                "SELECT block_start, data FROM {ks}.point_blocks WHERE series_id = ? AND row_time = ? \
                 AND block_start >= ? AND block_start <= ?"
            ),
            r,
        )
        .await?,
        sel_blocks_q: prep(
            format!(
                "SELECT block_start, data FROM {ks}.point_blocks WHERE series_id = ? AND row_time = ? \
                 AND block_start >= ? AND block_start <= ?"
            ),
            w,
        )
        .await?,
        sel_points_q: {
            let mut st = prep(
                format!("SELECT ts, v FROM {ks}.points WHERE series_id = ? AND row_time = ? AND ts >= ? AND ts <= ?"),
                w,
            )
            .await?;
            st.set_page_size(POINTS_PAGE_SIZE);
            st
        },
        ins_block: prep(
            format!(
                "UPDATE {ks}.point_blocks USING TIMESTAMP ? SET data = ? \
                 WHERE series_id = ? AND row_time = ? AND block_start = ?"
            ),
            w,
        )
        .await?,
        del_block: prep(
            format!(
                "DELETE FROM {ks}.point_blocks USING TIMESTAMP ? \
                 WHERE series_id = ? AND row_time = ? AND block_start = ?"
            ),
            w,
        )
        .await?,
        del_blocks_partition: prep(
            format!("DELETE FROM {ks}.point_blocks USING TIMESTAMP ? WHERE series_id = ? AND row_time = ?"),
            w,
        )
        .await?,
        del_points_before: prep(
            format!(
                "DELETE FROM {ks}.points USING TIMESTAMP ? \
                 WHERE series_id = ? AND row_time = ? AND ts >= ? AND ts <= ?"
            ),
            w,
        )
        .await?,
    };
    tracing::info!(contact_points = ?cfg.contact_points, keyspace = %ks, "connected to cassandra");
    let c = Connected { session, st, write };
    if cfg.create_schema {
        note_old_kinds(&c, ks).await?;
    }
    Ok(c)
}

/// Once per database: mark the series written before kinds were noted that
/// hold numbers, so that a text arriving next does not make them text. A
/// block holds only numbers; else the first rows of each partition tell.
async fn note_old_kinds(c: &Connected, ks: &str) -> Result<()> {
    let s = &c.session;
    let done = format!("SELECT value FROM {ks}.metadata WHERE service = '_kinds' AND service_key = 'db' AND key = 'done'");
    let r = s.query_unpaged(done, &[]).await.map_err(unavailable)?.into_rows_result().map_err(err)?;
    if r.rows_num() > 0 {
        return Ok(());
    }
    let mut all = s
        .query_iter(format!("SELECT metric, shard, series_id, k_number, k_bool, k_text FROM {ks}.series"), &[])
        .await
        .map_err(unavailable)?
        .rows_stream::<(String, i32, i64, Option<bool>, Option<bool>, Option<bool>)>()
        .map_err(err)?;
    let mut old = Vec::new();
    while let Some(r) = all.next().await {
        let (m, shard, id, n, b, t) = r.map_err(row_err)?;
        if n.or(b).or(t).is_none() {
            old.push((m, shard, id));
        }
    }
    let marked = old.len();
    stream::iter(old)
        .map(|(m, shard, id)| async move {
            let mut held = 0;
            let mut parts = s
                .execute_iter(c.st.sel_series_rows_all.clone(), (id,))
                .await
                .map_err(unavailable)?
                .rows_stream::<(i64,)>()
                .map_err(err)?;
            while let Some(r) = parts.next().await {
                let row = r.map_err(row_err)?.0;
                if held & kinds::NUMBER != 0 {
                    break;
                }
                let q = format!("SELECT block_start FROM {ks}.point_blocks WHERE series_id = ? AND row_time = ? LIMIT 1");
                let b = s.query_unpaged(q, (id, row)).await.map_err(unavailable)?.into_rows_result().map_err(err)?;
                if b.rows_num() > 0 {
                    held |= kinds::NUMBER;
                }
                let q = format!("SELECT ts, v FROM {ks}.points WHERE series_id = ? AND row_time = ? LIMIT 5000");
                let p = s.query_unpaged(q, (id, row)).await.map_err(unavailable)?.into_rows_result().map_err(err)?;
                for r in p.rows::<(i64, Vec<u8>)>().map_err(err)? {
                    let (ts, v) = r.map_err(err)?;
                    held |= decode_value(ts, &v).map_or(0, |p| p.value.kind());
                }
            }
            for (bit, col) in [(kinds::NUMBER, "k_number"), (kinds::BOOL, "k_bool"), (kinds::TEXT, "k_text")] {
                if held & bit != 0 {
                    let q = format!(
                        "INSERT INTO {ks}.series (metric, shard, series_id, {col}) VALUES (?, ?, ?, true)"
                    );
                    s.query_unpaged(q, (m.as_str(), shard, id)).await.map_err(unavailable)?;
                }
            }
            Ok::<_, Error>(())
        })
        .buffer_unordered(64)
        .try_collect::<Vec<()>>()
        .await?;
    let q = format!("INSERT INTO {ks}.metadata (service, service_key, key, value) VALUES ('_kinds', 'db', 'done', '1')");
    s.query_unpaged(q, &[]).await.map_err(unavailable)?;
    tracing::info!(series = marked, "noted the kinds of value of older series");
    Ok(())
}

async fn create_schema(session: &Session, cfg: &CassandraConfig) -> Result<()> {
    let ks = &cfg.keyspace;
    let mut repl = cfg.replication.clone();
    if repl.is_empty() {
        repl.insert(cfg.write_datacenter.clone(), 1);
        if cfg.read_dc() != cfg.write_datacenter {
            repl.insert(cfg.read_dc().to_string(), 1);
        }
    }
    let repl: Vec<String> = repl.iter().map(|(dc, rf)| format!("'{}': {rf}", dc.replace('\'', "''"))).collect();
    let sks = &cfg.security_keyspace;
    let ddl = [
        format!(
            "CREATE KEYSPACE IF NOT EXISTS {ks} WITH replication = {{'class': 'NetworkTopologyStrategy', {}}}",
            repl.join(", ")
        ),
        format!(
            "CREATE TABLE IF NOT EXISTS {ks}.series (metric text, shard int, series_id bigint, \
             tags frozen<map<text, text>>, PRIMARY KEY ((metric, shard), series_id))"
        ),
        // The kinds of value a series has held; columns only ever turn true.
        format!("ALTER TABLE {ks}.series ADD IF NOT EXISTS (k_number boolean, k_bool boolean, k_text boolean)"),
        format!(
            "CREATE TABLE IF NOT EXISTS {ks}.tag_index (metric text, tag_key text, tag_value text, \
             series_id bigint, PRIMARY KEY ((metric, tag_key, tag_value), series_id))"
        ),
        format!(
            "CREATE TABLE IF NOT EXISTS {ks}.series_rows (series_id bigint, row_time bigint, \
             PRIMARY KEY ((series_id), row_time))"
        ),
        format!(
            "CREATE TABLE IF NOT EXISTS {ks}.points (series_id bigint, row_time bigint, ts bigint, v blob, \
             PRIMARY KEY ((series_id, row_time), ts)) WITH CLUSTERING ORDER BY (ts ASC)"
        ),
        format!("CREATE TABLE IF NOT EXISTS {ks}.string_index (kind text, value text, PRIMARY KEY ((kind), value))"),
        format!(
            "CREATE TABLE IF NOT EXISTS {ks}.point_blocks (series_id bigint, row_time bigint, block_start bigint, \
             data blob, PRIMARY KEY ((series_id, row_time), block_start)) WITH CLUSTERING ORDER BY (block_start ASC)"
        ),
        format!("CREATE TABLE IF NOT EXISTS {ks}.jobs (k text PRIMARY KEY, v text)"),
        format!(
            "CREATE TABLE IF NOT EXISTS {ks}.metadata (service text, service_key text, key text, value text, \
             PRIMARY KEY ((service), service_key, key))"
        ),
        format!(
            "CREATE KEYSPACE IF NOT EXISTS {sks} WITH replication = {{'class': 'NetworkTopologyStrategy', {}}}",
            repl.join(", ")
        ),
        format!("CREATE TABLE IF NOT EXISTS {sks}.kv (k text PRIMARY KEY, v text)"),
        format!("CREATE TABLE IF NOT EXISTS {sks}.leases (name text PRIMARY KEY, holder text)"),
        format!(
            "CREATE TABLE IF NOT EXISTS {sks}.audit_log (day bigint, time bigint, id text, actor text, \
             action text, target text, outcome text, detail text, source text, signature text, \
             PRIMARY KEY ((day), time, id)) WITH CLUSTERING ORDER BY (time DESC, id ASC)"
        ),
        // Tables made before electronic signatures (ADR 0021).
        format!("ALTER TABLE {sks}.audit_log ADD IF NOT EXISTS signature text"),
    ];
    for q in ddl {
        session.query_unpaged(q, &[]).await.map_err(err)?;
    }
    session.await_schema_agreement().await.map_err(err)?;
    Ok(())
}

#[async_trait]
impl SeriesIndex for CassandraStore {
    async fn metric_names(&self) -> Result<Vec<String>> {
        self.strings(KIND_METRIC).await
    }

    async fn tag_names(&self) -> Result<Vec<String>> {
        self.strings(KIND_TAG_NAME).await
    }

    async fn tag_values(&self) -> Result<Vec<String>> {
        self.strings(KIND_TAG_VALUE).await
    }

    async fn series_kinds(&self, metric: &str, tags: &Tags) -> Result<u8> {
        let c = self.conn().await?;
        let id = series_id(metric, tags);
        let r = c.session.execute_unpaged(&c.st.sel_kinds, (metric, shard_of(id), id)).await.map_err(unavailable)?;
        let row = r
            .into_rows_result()
            .map_err(err)?
            .maybe_first_row::<(Option<bool>, Option<bool>, Option<bool>)>()
            .map_err(err)?;
        let Some((n, b, t)) = row else { return Ok(0) };
        let bit = |v: Option<bool>, k| if v == Some(true) { k } else { 0 };
        Ok(bit(n, kinds::NUMBER) | bit(b, kinds::BOOL) | bit(t, kinds::TEXT))
    }

    async fn series(&self, metric: &str, filter: &TagFilter, start: Timestamp, end: Timestamp) -> Result<Vec<Tags>> {
        if start > end {
            return Ok(Vec::new());
        }
        let c = self.conn().await?;
        let series = self.resolve(c, metric, filter).await?;
        let futs: Vec<_> = series
            .into_iter()
            .map(|(id, tags)| async move {
                let rows = self.rows_in_range(c, id, start, end).await?;
                Ok::<_, Error>((!rows.is_empty()).then_some(tags))
            })
            .collect();
        let mut out: Vec<Tags> = self.run(futs).await?.into_iter().flatten().collect();
        out.sort();
        Ok(out)
    }
}

#[async_trait]
impl PointStore for CassandraStore {
    async fn write(&self, batches: Vec<WriteBatch>) -> Result<()> {
        let c = self.conn().await?;
        // Stage 1: index entries this node has not written recently.
        let mut new_series: HashMap<i64, (&str, &Tags, u8)> = HashMap::new();
        let mut new_rows: HashSet<(i64, i64)> = HashSet::new();
        let mut new_strings: HashSet<(&'static str, String)> = HashSet::new();
        let mut parts: HashMap<(i64, i64), Vec<Point>> = HashMap::new();
        {
            let caches = self.caches();
            for b in &batches {
                let id = series_id(&b.name, &b.tags);
                let held = b.points.iter().fold(0, |k, p| k | p.value.kind());
                let known = caches.series.get(&id).copied();
                if known.is_none_or(|k| held & !k != 0) {
                    new_series.entry(id).or_insert((&b.name, &b.tags, 0)).2 |= held;
                    for s in std::iter::once((KIND_METRIC, b.name.as_str()))
                        .chain(b.tags.keys().map(|k| (KIND_TAG_NAME, k.as_str())))
                        .chain(b.tags.values().map(|v| (KIND_TAG_VALUE, v.as_str())))
                    {
                        let key = (s.0, s.1.to_string());
                        if !caches.strings.contains(&key) {
                            new_strings.insert(key);
                        }
                    }
                }
                for p in &b.points {
                    let row = row_time(p.ts);
                    if !caches.rows.contains(&(id, row)) {
                        new_rows.insert((id, row));
                    }
                    parts.entry((id, row)).or_default().push(p.clone());
                }
            }
        }

        let st = &c.st;
        let s = &c.session;
        let mut index: Vec<std::pin::Pin<Box<dyn Future<Output = Result<()>> + Send + '_>>> = Vec::new();
        for (&id, &(metric, tags, held)) in &new_series {
            index.push(Box::pin(async move {
                use scylla::value::MaybeUnset::{Set, Unset};
                let k = |bit| if held & bit != 0 { Set(true) } else { Unset };
                s.execute_unpaged(
                    &st.ins_series,
                    (metric, shard_of(id), id, tags, k(kinds::NUMBER), k(kinds::BOOL), k(kinds::TEXT)),
                )
                .await
                .map_err(unavailable)?;
                Ok(())
            }));
            for (k, v) in tags {
                index.push(Box::pin(async move {
                    s.execute_unpaged(&st.ins_tag_index, (metric, k.as_str(), v.as_str(), id))
                        .await
                        .map_err(unavailable)?;
                    Ok(())
                }));
            }
        }
        for &(id, row) in &new_rows {
            index.push(Box::pin(async move {
                s.execute_unpaged(&st.ins_series_row, (id, row)).await.map_err(unavailable)?;
                Ok(())
            }));
        }
        for (kind, value) in &new_strings {
            index.push(Box::pin(async move {
                s.execute_unpaged(&st.ins_string, (*kind, value.as_str())).await.map_err(unavailable)?;
                Ok(())
            }));
        }
        self.run(index).await?;
        {
            let mut caches = self.caches();
            for (id, (_, _, held)) in &new_series {
                *caches.series.entry(*id).or_default() |= held;
            }
            caches.rows.extend(new_rows);
            caches.strings.extend(new_strings);
        }

        // Stage 2: points, as unlogged batches within one partition.
        let mut writes: Vec<std::pin::Pin<Box<dyn Future<Output = Result<()>> + Send + '_>>> = Vec::new();
        for ((id, row), pts) in &parts {
            for chunk in pts.chunks(POINTS_PER_BATCH) {
                let (id, row) = (*id, *row);
                writes.push(Box::pin(async move {
                    if chunk.len() == 1 {
                        let p = &chunk[0];
                        s.execute_unpaged(&st.ins_point, (id, row, p.ts, encode_value(p)))
                            .await
                            .map_err(unavailable)?;
                    } else {
                        let mut batch = Batch::new(BatchType::Unlogged);
                        for _ in chunk {
                            batch.append_statement(st.ins_point.clone());
                        }
                        let values: Vec<(i64, i64, i64, Vec<u8>)> =
                            chunk.iter().map(|p| (id, row, p.ts, encode_value(p))).collect();
                        s.batch(&batch, values).await.map_err(unavailable)?;
                    }
                    Ok(())
                }));
            }
        }
        self.run(writes).await?;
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
        if start > end {
            return Ok(Vec::new());
        }
        let split = opts.split_reads.unwrap_or(self.cfg.split_reads);
        let c = self.conn().await?;
        let series = self.resolve(c, metric, filter).await?;
        let futs: Vec<_> = series
            .into_iter()
            .map(|(id, tags)| async move {
                let points = self.read_series(c, id, start, end, split).await?;
                Ok::<_, Error>((!points.is_empty()).then_some(SeriesData { tags, points }))
            })
            .collect();
        let mut out: Vec<SeriesData> = self.run(futs).await?.into_iter().flatten().collect();
        out.sort_by(|a, b| a.tags.cmp(&b.tags));
        Ok(out)
    }

    async fn scan_stream<'a>(
        &'a self,
        metric: &str,
        start: Timestamp,
        end: Timestamp,
        filter: &TagFilter,
        opts: ScanOptions,
    ) -> Result<Option<Vec<SeriesStream<'a>>>> {
        if start > end {
            return Ok(Some(Vec::new()));
        }
        let slices = if opts.split_reads.unwrap_or(self.cfg.split_reads) { self.cfg.split_slices } else { 1 };
        let c = self.conn().await?;
        let mut series = self.resolve(c, metric, filter).await?;
        series.sort_by(|a, b| a.1.cmp(&b.1));
        let streams = series.into_iter().map(|(id, tags)| {
            let chunks = stream::once(self.rows_in_range(c, id, start, end))
                .map_ok(move |rows| self.stream_pieces(c, id, read_pieces(&rows, start, end, slices)))
                .try_flatten();
            SeriesStream { tags, chunks: chunks.boxed() }
        });
        Ok(Some(streams.collect()))
    }

    async fn delete_series_ranges(&self, metric: &str, tags: &Tags, ranges: &[(Timestamp, Timestamp)]) -> Result<()> {
        if ranges.is_empty() {
            return Ok(());
        }
        let c = self.conn().await?;
        let filter = TagFilter { tags: tags.iter().map(|(k, v)| (k.clone(), vec![v.clone()])).collect() };
        let Some(id) = self.resolve(c, metric, &filter).await?.into_iter().find(|(_, t)| t == tags).map(|(id, _)| id)
        else {
            return Ok(());
        };
        let mut futs = vec![];
        for &(start, end) in ranges {
            if start > end {
                continue;
            }
            let mut row = row_time(start);
            while row <= end {
                let (a, b) = (start.max(row), end.min(row + ROW_WIDTH - 1));
                futs.push(async move {
                    c.session.execute_unpaged(&c.st.del_points_range, (id, row, a, b)).await.map_err(unavailable)?;
                    self.delete_from_blocks(c, id, row, a, b).await
                });
                row += ROW_WIDTH;
            }
        }
        self.run(futs).await?;
        Ok(())
    }

    async fn delete_range(&self, metric: &str, start: Timestamp, end: Timestamp, filter: &TagFilter) -> Result<()> {
        if start > end {
            return Ok(());
        }
        let c = self.conn().await?;
        let series = self.resolve(c, metric, filter).await?;
        let futs: Vec<_> = series
            .into_iter()
            .map(|(id, _)| async move {
                for row in self.rows_in_range(c, id, start, end).await? {
                    // `series_rows` entries stay: other nodes may have them cached.
                    if start <= row && row + ROW_WIDTH - 1 <= end {
                        c.session.execute_unpaged(&c.st.del_points_partition, (id, row)).await.map_err(unavailable)?;
                        c.session
                            .execute_unpaged(&c.st.del_blocks_partition, (now_micros(), id, row))
                            .await
                            .map_err(unavailable)?;
                    } else {
                        c.session
                            .execute_unpaged(&c.st.del_points_range, (id, row, start, end))
                            .await
                            .map_err(unavailable)?;
                        let (a, b) = (start.max(row), end.min(row + ROW_WIDTH - 1));
                        self.delete_from_blocks(c, id, row, a, b).await?;
                    }
                }
                Ok::<_, Error>(())
            })
            .collect();
        self.run(futs).await?;
        Ok(())
    }

    async fn delete_metric(&self, metric: &str) -> Result<()> {
        let c = self.conn().await?;
        let series = self.all_series(c, metric, None).await?;
        let futs: Vec<_> = series
            .iter()
            .map(|(id, tags)| async move {
                let id = *id;
                let mut rows = c
                    .session
                    .execute_iter(c.st.sel_series_rows_all.clone(), (id,))
                    .await
                    .map_err(unavailable)?
                    .rows_stream::<(i64,)>()
                    .map_err(err)?;
                while let Some(r) = rows.next().await {
                    let row = r.map_err(row_err)?.0;
                    c.session.execute_unpaged(&c.st.del_points_partition, (id, row)).await.map_err(unavailable)?;
                    c.session
                        .execute_unpaged(&c.st.del_blocks_partition, (now_micros(), id, row))
                        .await
                        .map_err(unavailable)?;
                }
                c.session.execute_unpaged(&c.st.del_series_rows, (id,)).await.map_err(unavailable)?;
                for (k, v) in tags {
                    c.session
                        .execute_unpaged(&c.st.del_tag_index, (metric, k.as_str(), v.as_str(), id))
                        .await
                        .map_err(unavailable)?;
                }
                Ok::<_, Error>(())
            })
            .collect();
        self.run(futs).await?;
        let shards: Vec<_> = (0..SHARDS)
            .map(|shard| async move {
                c.session.execute_unpaged(&c.st.del_series_shard, (metric, shard)).await.map_err(unavailable)?;
                Ok::<_, Error>(())
            })
            .collect();
        self.run(shards).await?;
        c.session.execute_unpaged(&c.st.del_string, (KIND_METRIC, metric)).await.map_err(unavailable)?;
        self.reset_caches();
        Ok(())
    }
}

#[async_trait]
impl MetaStore for CassandraStore {
    async fn health(&self) -> Result<()> {
        let c = self.conn().await?;
        c.session.execute_unpaged(&c.st.release_version, &[]).await.map_err(unavailable)?;
        Ok(())
    }

    /// A lightweight transaction (Paxos, `SERIAL`, so it holds across
    /// datacenters) on `<security keyspace>.leases`; the row expires with
    /// the lease, so a dead holder's lease frees itself.
    async fn topology(&self) -> Result<Option<kairox_storage::StorageTopology>> {
        use scylla::statement::unprepared::Statement;
        let c = self.conn().await?;
        let read = |q: &str| {
            let mut s = Statement::new(q.to_string());
            s.set_execution_profile_handle(Some(c.write.clone()));
            s
        };
        // Virtual table of the node answering (Cassandra 4 and later).
        let mut snitch = None;
        if let Ok(r) = c
            .session
            .query_unpaged(read("SELECT value FROM system_views.settings WHERE name = 'endpoint_snitch'"), &[])
            .await
            && let Ok(rows) = r.into_rows_result()
            && let Ok(Some((v,))) = rows.maybe_first_row::<(Option<String>,)>()
        {
            snitch = v.map(|v| v.rsplit('.').next().unwrap_or(&v).to_string());
        }
        let mut version = None;
        if let Ok(r) = c.session.query_unpaged(read("SELECT release_version FROM system.local"), &[]).await
            && let Ok(rows) = r.into_rows_result()
            && let Ok(Some((v,))) = rows.maybe_first_row::<(Option<String>,)>()
        {
            version = v;
        }
        let state = c.session.get_cluster_state();
        let mut nodes: Vec<kairox_storage::StorageNode> = state
            .get_nodes_info()
            .iter()
            .map(|n| kairox_storage::StorageNode {
                address: n.address.to_string(),
                datacenter: n.datacenter.clone(),
                rack: n.rack.clone(),
                connected: n.is_connected(),
                host_id: n.host_id.to_string(),
            })
            .collect();
        nodes.sort_by(|a, b| (&a.datacenter, &a.rack, &a.address).cmp(&(&b.datacenter, &b.rack, &b.address)));
        let mut keyspaces = vec![];
        for ks in [&self.cfg.keyspace, &self.cfg.security_keyspace] {
            let r = c
                .session
                .query_unpaged(
                    read("SELECT replication FROM system_schema.keyspaces WHERE keyspace_name = ?"),
                    (ks.as_str(),),
                )
                .await
                .map_err(unavailable)?
                .into_rows_result()
                .map_err(err)?;
            let Some((repl,)) = r.maybe_first_row::<(BTreeMap<String, String>,)>().map_err(err)? else { continue };
            let strategy = repl.get("class").map(|c| c.rsplit('.').next().unwrap_or(c).to_string()).unwrap_or_default();
            let replication = repl
                .iter()
                .filter(|(k, _)| k.as_str() != "class")
                .filter_map(|(k, v)| v.parse::<u32>().ok().map(|n| (k.clone(), n)))
                .collect();
            keyspaces.push(kairox_storage::KeyspaceReplication { name: ks.clone(), strategy, replication });
        }
        Ok(Some(kairox_storage::StorageTopology {
            snitch,
            version,
            write_datacenter: self.cfg.write_datacenter.clone(),
            read_datacenter: self.cfg.read_dc().to_string(),
            read_consistency: match self.cfg.read_consistency {
                ReadConsistency::LocalQuorum => "local_quorum",
                ReadConsistency::LocalOne => "local_one",
            }
            .to_string(),
            nodes,
            keyspaces,
        }))
    }

    fn forget_written(&self) {
        self.reset_caches();
    }

    /// `gossip_generation` goes up on every start of a node. Each node is
    /// asked about itself; only those of the datacenters KairoX uses.
    async fn boots(&self) -> Result<Option<BTreeMap<String, Option<i64>>>> {
        use scylla::policies::load_balancing::{NodeIdentifier, SingleTargetLoadBalancingPolicy};
        use scylla::statement::unprepared::Statement;
        let c = self.conn().await?;
        let state = c.session.get_cluster_state();
        let dcs = [self.cfg.write_datacenter.as_str(), self.cfg.read_dc()];
        let ask =
            state.get_nodes_info().iter().filter(|n| n.datacenter.as_deref().is_none_or(|d| dcs.contains(&d))).map(
                |n| async move {
                    let mut s = Statement::new("SELECT gossip_generation FROM system.local WHERE key = 'local'");
                    s.set_load_balancing_policy(Some(SingleTargetLoadBalancingPolicy::new(
                        NodeIdentifier::Node(n.clone()),
                        None,
                    )));
                    let boot = async {
                        let rows = c.session.query_unpaged(s, &[]).await.ok()?.into_rows_result().ok()?;
                        let (b,) = rows.maybe_first_row::<(Option<i32>,)>().ok()??;
                        b.map(i64::from)
                    };
                    let boot = tokio::time::timeout(Duration::from_secs(3), boot).await.ok().flatten();
                    (n.host_id.to_string(), boot)
                },
            );
        Ok(Some(futures::future::join_all(ask).await.into_iter().collect()))
    }

    async fn set_copies(&self, copies: u32) -> Result<Vec<String>> {
        if !(1..=5).contains(&copies) {
            return Err(Error::Storage("copies must be 1 to 5".into()));
        }
        let c = self.conn().await?;
        let mut dcs = vec![self.cfg.write_datacenter.clone()];
        if self.cfg.read_dc() != self.cfg.write_datacenter {
            dcs.push(self.cfg.read_dc().to_string());
        }
        let repl = dcs.iter().map(|d| format!("'{d}': {copies}")).collect::<Vec<_>>().join(", ");
        let mut changed = vec![];
        for ks in [&self.cfg.keyspace, &self.cfg.security_keyspace] {
            let q = format!("ALTER KEYSPACE {ks} WITH replication = {{'class': 'NetworkTopologyStrategy', {repl}}}");
            c.session.query_unpaged(q, &[]).await.map_err(unavailable)?;
            changed.push(ks.clone());
        }
        tracing::info!(copies, keyspaces = ?changed, "cassandra: number of copies changed");
        Ok(changed)
    }

    async fn try_lease(&self, name: &str, holder: &str, ttl: Duration) -> Result<bool> {
        use scylla::statement::SerialConsistency;
        use scylla::statement::unprepared::Statement;
        let c = self.conn().await?;
        let sks = &self.cfg.security_keyspace;
        let ttl = ttl.as_secs().clamp(1, 86_400) as i32;
        let lwt = |q: String| {
            let mut s = Statement::new(q);
            s.set_serial_consistency(Some(SerialConsistency::Serial));
            s.set_execution_profile_handle(Some(c.write.clone()));
            s
        };
        let applied = |r: scylla::response::query_result::QueryResult| -> Result<bool> {
            let rows = r.into_rows_result().map_err(err)?;
            let row = rows.maybe_first_row::<scylla::value::Row>().map_err(err)?;
            Ok(matches!(
                row.and_then(|r| r.columns.into_iter().next().flatten()),
                Some(scylla::value::CqlValue::Boolean(true))
            ))
        };
        let insert = lwt(format!("INSERT INTO {sks}.leases (name, holder) VALUES (?, ?) IF NOT EXISTS USING TTL ?"));
        let r = c.session.query_unpaged(insert, (name, holder, ttl)).await.map_err(unavailable)?;
        if applied(r)? {
            return Ok(true);
        }
        let renew = lwt(format!("UPDATE {sks}.leases USING TTL ? SET holder = ? WHERE name = ? IF holder = ?"));
        let r = c.session.query_unpaged(renew, (ttl, holder, name, holder)).await.map_err(unavailable)?;
        applied(r)
    }

    async fn status(&self) -> Vec<String> {
        let version = async {
            let c = self.conn().await?;
            let r = c
                .session
                .execute_unpaged(&c.st.release_version, &[])
                .await
                .map_err(unavailable)?
                .into_rows_result()
                .map_err(err)?;
            let v = r.maybe_first_row::<(String,)>().map_err(err)?;
            Ok::<_, Error>(v.map(|v| v.0).unwrap_or_default())
        };
        match version.await {
            Ok(v) => vec![format!(
                "Datastore-Query: OK (Cassandra {v}, keyspace {}, write dc {})",
                self.cfg.keyspace, self.cfg.write_datacenter
            )],
            Err(e) => vec![format!("Datastore-Query: FAIL ({e})")],
        }
    }
}

#[async_trait]
impl ServiceKeyStore for CassandraStore {
    // Rows are clustered by service key then key, so results come sorted.
    async fn meta_service_keys(&self, service: &str) -> Result<Vec<String>> {
        self.meta_strings(true, vec![service.to_string()]).await
    }

    async fn meta_keys(&self, service: &str, service_key: &str) -> Result<Vec<String>> {
        self.meta_strings(false, vec![service.to_string(), service_key.to_string()]).await
    }

    async fn meta_get(&self, service: &str, service_key: &str, key: &str) -> Result<Option<String>> {
        let c = self.conn().await?;
        let r = c
            .session
            .execute_unpaged(&self.meta_stmts(c).await?.get, (service, service_key, key))
            .await
            .map_err(unavailable)?
            .into_rows_result()
            .map_err(err)?;
        Ok(r.maybe_first_row::<(Option<String>,)>().map_err(err)?.and_then(|r| r.0))
    }

    async fn meta_put(&self, service: &str, service_key: &str, key: &str, value: &str) -> Result<()> {
        let c = self.conn().await?;
        let st = &self.meta_stmts(c).await?.put;
        c.session.execute_unpaged(st, (service, service_key, key, value)).await.map_err(unavailable)?;
        Ok(())
    }

    async fn meta_delete(&self, service: &str, service_key: &str, key: &str) -> Result<()> {
        let c = self.conn().await?;
        let st = &self.meta_stmts(c).await?.del;
        c.session.execute_unpaged(st, (service, service_key, key)).await.map_err(unavailable)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn read_pieces_cover_the_range_once_in_order() {
        use super::{ROW_WIDTH, read_pieces, row_time};
        let w = ROW_WIDTH;
        let cases: &[(i64, i64)] = &[
            (0, 0),
            (5, 5),
            (0, w - 1),
            (0, w),
            (w - 1, w),
            (123_456_789, 5 * w + 17),
            (-3 * w - 5, 2 * w + 9),
            (1_793_471_400_000, 1_796_063_399_999),
            (1000, 1000 + 59_999),
            (0, 7 * 60_000 - 1),
        ];
        for &(start, end) in cases {
            let rows: Vec<i64> = (row_time(start)..=row_time(end)).step_by(w as usize).collect();
            for slices in [1, 2, 3, 4, 7, 8, 64, 1000] {
                let p = read_pieces(&rows, start, end, slices);
                // Contiguous from start to end: no gap, no overlap, in order.
                assert_eq!(p.first().unwrap().1, start, "{start}..{end} x{slices}");
                assert_eq!(p.last().unwrap().2, end, "{start}..{end} x{slices}");
                for pair in p.windows(2) {
                    assert_eq!(pair[0].2 + 1, pair[1].1, "{start}..{end} x{slices}: {pair:?}");
                }
                for &(row, from, to) in &p {
                    assert!(from <= to && row <= from && to < row + w, "piece {row} {from} {to} outside its row");
                }
                if slices == 1 {
                    assert_eq!(p.len(), rows.len(), "one piece per row without splitting");
                }
            }
        }
        // Rows the series has no data in are skipped; pieces stay in their rows.
        let p = read_pieces(&[0, 2 * w], 10, 3 * w - 1, 4);
        assert!(p.iter().all(|&(row, from, to)| row == 0 || row == 2 * w && from >= 2 * w && to < 3 * w));
        assert!(read_pieces(&[0], 10, 5, 4).is_empty());
        // Short ranges are not cut into slices under a minute.
        assert_eq!(read_pieces(&[0], 0, 90_000, 8).len(), 1);
    }

    use super::*;

    /// Run-2 field report: only an outage may turn a read into a partial
    /// answer from the log. Timeouts and server-side failures of a reachable
    /// Cassandra are classified apart.
    #[test]
    fn driver_errors_are_classified_down_timeout_or_busy() {
        use scylla::errors::{DbError, ExecutionError, RequestAttemptError};
        use scylla::statement::Consistency;
        let db = |e: DbError| ExecutionError::LastAttemptError(RequestAttemptError::DbError(e, "x".into()));
        assert!(matches!(unavailable(ExecutionError::EmptyPlan), Error::Unavailable(_)));
        assert!(matches!(unavailable(ExecutionError::RequestTimeout(Duration::from_secs(12))), Error::Timeout(_)));
        let rt = DbError::ReadTimeout {
            consistency: Consistency::LocalQuorum,
            received: 1,
            required: 2,
            data_present: false,
        };
        assert!(matches!(unavailable(db(rt)), Error::Timeout(_)));
        let un = DbError::Unavailable { consistency: Consistency::LocalQuorum, required: 2, alive: 1 };
        assert!(matches!(unavailable(db(un)), Error::Unavailable(_)));
        assert!(matches!(unavailable(db(DbError::Overloaded)), Error::Busy(_)));
        assert!(matches!(
            unavailable(ExecutionError::LastAttemptError(RequestAttemptError::UnableToAllocStreamId)),
            Error::Unavailable(_)
        ));
        // A paged read whose next page times out.
        let page =
            scylla::client::pager::NextRowError::NextPageError(scylla::client::pager::NextPageError::RequestFailure(
                scylla::errors::RequestError::RequestTimeout(Duration::from_secs(1)),
            ));
        assert!(matches!(row_err(page), Error::Timeout(_)));
    }

    /// Nothing listens: the store is down, not slow.
    #[tokio::test]
    async fn unreachable_cassandra_is_unavailable() {
        let mut cfg = CassandraConfig::new(vec!["127.0.0.1:1".into()]);
        cfg.request_timeout_ms = 2000;
        match CassandraStore::connect(cfg).await {
            Err(e) => assert!(matches!(e, Error::Unavailable(_)), "{e:?}"),
            Ok(_) => panic!("connected to nothing"),
        }
    }

    #[test]
    fn rows_and_ids() {
        assert_eq!(row_time(0), 0);
        assert_eq!(row_time(ROW_WIDTH - 1), 0);
        assert_eq!(row_time(ROW_WIDTH), ROW_WIDTH);
        assert_eq!(row_time(-1), -ROW_WIDTH);
        let t: Tags = [("a".to_string(), "b".to_string())].into();
        assert_eq!(series_id("m", &t), series_id("m", &t.clone()));
        assert_ne!(series_id("m", &t), series_id("m2", &t));
        let t2: Tags = [("a".to_string(), "bc".to_string())].into();
        assert_ne!(series_id("m", &t), series_id("m", &t2));
        assert!((0..SHARDS).contains(&shard_of(series_id("m", &t))));
    }

    #[test]
    fn value_codec() {
        for v in [
            Value::Long(i64::MIN),
            Value::Long(7),
            Value::Double(-0.5),
            Value::Double(f64::MAX),
            Value::Bool(true),
            Value::Bool(false),
            Value::text(""),
            Value::text("RUNNING ✓"),
        ] {
            for q in [Quality::Good, Quality::Uncertain, Quality::Bad] {
                for st in [None, Some(1_700_000_000_123), Some(-5)] {
                    let p = Point::with_quality(42, v.clone(), q).at_server(st);
                    assert_eq!(decode_value(42, &encode_value(&p)), Some(p));
                }
            }
        }
        let p = |v: Value, q: Quality| Some(Point::with_quality(9, v, q));
        // Written before quality codes existed: reads as good.
        assert_eq!(decode_value(9, &[1, 0x3f, 0xf0, 0, 0, 0, 0, 0, 0]), p(Value::Double(1.0), Quality::Good));
        assert_eq!(decode_value(9, &[4, 0, 0, 0, 0, 0, 0, 0, 0]), None);
        assert_eq!(decode_value(9, &[2, 1, 0]), None, "a boolean is one byte");
        assert_eq!(decode_value(9, &[3, 0xff]), None, "text is UTF-8");
        assert_eq!(decode_value(9, &[0x30, 0, 0, 0, 0, 0, 0, 0, 0]), None);
        assert_eq!(decode_value(9, &[0, 1]), None);
        assert_eq!(decode_value(9, &[0x40, 0, 0]), None, "server timestamp cut short");
    }

    #[test]
    fn config_defaults() {
        let c = CassandraConfig::new(vec!["127.0.0.1:9042".into()]);
        assert_eq!(c.keyspace, "kairox");
        assert_eq!(c.read_dc(), "dc_write");
        assert!(c.create_schema);
    }
}
