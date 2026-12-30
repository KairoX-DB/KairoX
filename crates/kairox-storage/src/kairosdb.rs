//! Reading an existing KairosDB, for `import_kairosdb` jobs.

use async_trait::async_trait;
use kairox_core::{Result, Tags, Timestamp, WriteBatch};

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

/// Opens [`KairosDbSource`]s (the Cassandra backend is one).
#[async_trait]
pub trait KairosDbConnect: Send + Sync {
    /// `contact_points` empty: the cluster KairoX itself uses.
    async fn connect(&self, contact_points: &[String], keyspace: &str) -> Result<Box<dyn KairosDbSource>>;
}
