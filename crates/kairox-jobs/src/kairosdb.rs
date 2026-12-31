//! Import from an existing KairosDB keyspace (job type `import_kairosdb`).
//!
//! Reads a KairosDB 1.x keyspace in Cassandra, series by series and 3-week
//! row by row, and writes the points through KairoX's normal write path, so
//! importing twice overwrites rather than duplicates. KairosDB can keep
//! running while it imports; points it writes after a row was read are not
//! picked up, so cut over writers first or run the import again for the
//! last hours (`start`).
//!
//! The reader itself lives in `kairox-kairosdb`; the server connects the two
//! through [`KairosDbConnect`].

use crate::{Ctx, Outcome, Progress};
use async_trait::async_trait;
use kairox_core::{Error, Result, Tags, Timestamp, WriteBatch};
use serde::{Deserialize, Serialize};
use serde_json::json;

/// One KairosDB series in one storage row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceSeries {
    pub metric: String,
    pub row_time: i64,
    pub data_type: String,
    pub tags: Tags,
}

/// A KairosDB keyspace to read.
#[async_trait]
pub trait KairosDbSource: Send + Sync {
    async fn metric_names(&self) -> Result<Vec<String>>;
    /// Series rows of `metric` that may hold points in `[start, end]`.
    async fn series(&self, metric: &str, start: Timestamp, end: Timestamp) -> Result<Vec<SourceSeries>>;
    /// Whether values of this KairosDB data type can be read.
    fn supported(&self, data_type: &str) -> bool;
    /// Points of one series row in `[start, end]`, and the number of stored
    /// values that could not be read.
    async fn read(&self, s: &SourceSeries, start: Timestamp, end: Timestamp) -> Result<(WriteBatch, u64)>;
}

/// Opens [`KairosDbSource`]s (the server provides one for Cassandra).
#[async_trait]
pub trait KairosDbConnect: Send + Sync {
    /// `contact_points` empty: the cluster KairoX itself uses.
    async fn connect(&self, contact_points: &[String], keyspace: &str) -> Result<Box<dyn KairosDbSource>>;
}

fn default_keyspace() -> String {
    "kairosdb".into()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct KairosDbImportSpec {
    /// KairosDB's keyspace. Default `kairosdb`.
    #[serde(default = "default_keyspace")]
    pub keyspace: String,
    /// Cassandra nodes of the KairosDB cluster, `host:port`. Empty: the
    /// cluster KairoX uses (with KairoX's credentials and TLS either way).
    #[serde(default)]
    pub contact_points: Vec<String>,
    /// Metrics to import. Empty: every metric (that matches `metric_prefix`).
    #[serde(default)]
    pub metrics: Vec<String>,
    #[serde(default)]
    pub metric_prefix: Option<String>,
    /// Time range, ms since the epoch, inclusive. Default: everything.
    #[serde(default)]
    pub start: Option<i64>,
    #[serde(default)]
    pub end: Option<i64>,
    /// Put this in front of every metric name in KairoX (e.g. `old.`).
    #[serde(default)]
    pub rename_prefix: Option<String>,
    /// Read and count everything, write nothing.
    #[serde(default)]
    pub dry_run: bool,
}

impl KairosDbImportSpec {
    pub fn validate(&self) -> std::result::Result<(), String> {
        if self.keyspace.is_empty() || !self.keyspace.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err(format!("invalid keyspace name: {}", self.keyspace));
        }
        if let (Some(s), Some(e)) = (self.start, self.end)
            && s > e
        {
            return Err("start is after end".into());
        }
        Ok(())
    }
}

/// Points written per store call.
const CHUNK_POINTS: usize = 20_000;
const MAX_NOTES: usize = 20;

pub(crate) async fn run(ctx: &Ctx, spec: &KairosDbImportSpec, connect: &dyn KairosDbConnect) -> Result<Outcome> {
    let src = connect.connect(&spec.contact_points, &spec.keyspace).await?;
    let (start, end) = (spec.start.unwrap_or(i64::MIN / 2), spec.end.unwrap_or(i64::MAX / 2));
    let names = if spec.metrics.is_empty() { src.metric_names().await? } else { spec.metrics.clone() };
    let names: Vec<String> =
        names.into_iter().filter(|n| spec.metric_prefix.as_deref().is_none_or(|p| n.starts_with(p))).collect();

    // List every series row first, so progress has a total.
    let mut rows = Vec::new();
    for (i, m) in names.iter().enumerate() {
        ctx.check()?;
        rows.extend(src.series(m, start, end).await?);
        ctx.progress(Progress { done: 0, total: 0, points: 0 }).await;
        if i % 100 == 99 {
            tracing::info!(job = ctx.id, metrics = i + 1, rows = rows.len(), "kairosdb import: listing");
        }
    }
    let total = rows.len() as u64;
    let (mut points, mut unreadable, mut skipped_rows, mut refused) = (0u64, 0u64, 0u64, 0u64);
    let mut skipped_types: std::collections::BTreeSet<String> = Default::default();
    let mut metrics_done: std::collections::BTreeSet<&str> = Default::default();
    let mut pending: Vec<WriteBatch> = Vec::new();
    let mut pending_points = 0usize;
    for (i, row) in rows.iter().enumerate() {
        ctx.check()?;
        if !src.supported(&row.data_type) {
            skipped_rows += 1;
            if skipped_types.len() < MAX_NOTES {
                skipped_types.insert(row.data_type.clone());
            }
            continue;
        }
        let (mut b, bad) = src.read(row, start, end).await?;
        unreadable += bad;
        if b.points.is_empty() {
            continue;
        }
        metrics_done.insert(&row.metric);
        if let Some(p) = &spec.rename_prefix {
            b.name = format!("{p}{}", b.name);
        }
        let mut b = vec![b];
        refused += ctx.sift(&mut b).await.points as u64;
        pending_points += b.iter().map(|b| b.points.len()).sum::<usize>();
        pending.append(&mut b);
        if pending_points >= CHUNK_POINTS {
            points += write(ctx, spec.dry_run, &mut pending, &mut pending_points).await?;
            ctx.pace(points).await;
            ctx.progress(Progress { done: i as u64 + 1, total, points }).await;
        }
    }
    points += write(ctx, spec.dry_run, &mut pending, &mut pending_points).await?;
    ctx.progress(Progress { done: total, total, points }).await;
    Ok(Outcome {
        files: Vec::new(),
        summary: json!({
            "dry_run": spec.dry_run,
            "keyspace": spec.keyspace,
            "points": points,
            "metrics": metrics_done.len(),
            "series_rows": total,
            "unreadable_values": unreadable,
            "refused_by_type_lock": refused,
            "skipped_rows": skipped_rows,
            "skipped_types": skipped_types,
        }),
    })
}

async fn write(ctx: &Ctx, dry_run: bool, pending: &mut Vec<WriteBatch>, n: &mut usize) -> Result<u64> {
    let batches = std::mem::take(pending);
    let count = std::mem::take(n) as u64;
    if !dry_run && !batches.is_empty() {
        ctx.store().write(batches).await?;
    }
    Ok(count)
}

/// Shown when a KairosDB import is submitted to a node without Cassandra.
pub(crate) fn not_available() -> Error {
    Error::Storage("importing from KairosDB needs the Cassandra backend".into())
}
