//! Core data model shared by every KairoX crate.
//!
//! Nothing in here knows about HTTP, Cassandra or the network. Keep it small
//! and dependency-light so every other crate can depend on it.

pub mod array;
pub mod settings;
pub mod time;

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub use array::{Array, MAX_ARRAY_LEN};
pub use time::{RelTime, TimeUnit};

/// A series' tags. Sorted so a tag set has one canonical form and can be a map key.
pub type Tags = BTreeMap<String, String>;

/// Milliseconds since the Unix epoch, as in KairosDB.
pub type Timestamp = i64;

/// A data point value.
///
/// KairosDB's numeric types plus, for historian data, booleans, text
/// (strings and named states) and one-dimensional number arrays. Text and
/// arrays are shared (`Arc`), so cloning a value never copies them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Value {
    Long(i64),
    Double(f64),
    Bool(bool),
    Text(std::sync::Arc<str>),
    Array(std::sync::Arc<Array>),
}

impl Value {
    /// The number this value stands for: booleans are 0 or 1, text and arrays are NaN.
    pub fn as_f64(&self) -> f64 {
        match self {
            Value::Long(v) => *v as f64,
            Value::Double(v) => *v,
            Value::Bool(b) => f64::from(u8::from(*b)),
            Value::Text(_) | Value::Array(_) => f64::NAN,
        }
    }

    /// Long, double or boolean: usable by numeric aggregators.
    pub fn is_numeric(&self) -> bool {
        !matches!(self, Value::Text(_) | Value::Array(_))
    }

    pub fn text(s: &str) -> Value {
        Value::Text(s.into())
    }

    /// The data type tag of this value.
    pub fn data_type(&self) -> DataType {
        match self {
            Value::Long(_) | Value::Double(_) => DataType::Number,
            Value::Bool(_) => DataType::Bool,
            Value::Text(_) => DataType::String,
            Value::Array(_) => DataType::Array,
        }
    }
}

/// What kind of value a point holds. Every stored value carries it (in its
/// first byte); whole and decimal numbers are both numbers.
///
/// The order is the order of a mixed metric's results.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DataType {
    Number,
    Bool,
    String,
    Array,
}

impl DataType {
    pub const ALL: [DataType; 4] = [DataType::Number, DataType::Bool, DataType::String, DataType::Array];

    pub fn as_str(self) -> &'static str {
        match self {
            DataType::Number => "number",
            DataType::Bool => "bool",
            DataType::String => "string",
            DataType::Array => "array",
        }
    }
}

impl std::fmt::Display for DataType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Data quality of a value, following OPC UA status code severity.
///
/// Stored with every value. Ordered from best to worst, so `max` of a set
/// of qualities is the worst one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Quality {
    #[default]
    Good,
    Uncertain,
    Bad,
}

impl Quality {
    /// Two-bit code used by the storage formats (0 good, 1 uncertain, 2 bad).
    pub fn code(self) -> u8 {
        match self {
            Quality::Good => 0,
            Quality::Uncertain => 1,
            Quality::Bad => 2,
        }
    }

    pub fn from_code(c: u8) -> Option<Quality> {
        match c {
            0 => Some(Quality::Good),
            1 => Some(Quality::Uncertain),
            2 => Some(Quality::Bad),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Quality::Good => "good",
            Quality::Uncertain => "uncertain",
            Quality::Bad => "bad",
        }
    }
}

/// One point of one series.
#[derive(Debug, Clone, PartialEq)]
pub struct Point {
    /// The source timestamp: when the value was measured. Series are
    /// ordered and queried by it.
    pub ts: Timestamp,
    pub value: Value,
    pub quality: Quality,
    /// The server timestamp, when known: when a server (an OPC UA server,
    /// a connector or KairoX itself) received the value. Stored as given.
    pub server_ts: Option<Timestamp>,
}

impl Point {
    /// A point with good quality.
    pub fn new(ts: Timestamp, value: Value) -> Point {
        Point { ts, value, quality: Quality::Good, server_ts: None }
    }

    pub fn with_quality(ts: Timestamp, value: Value, quality: Quality) -> Point {
        Point { ts, value, quality, server_ts: None }
    }

    pub fn at_server(mut self, server_ts: Option<Timestamp>) -> Point {
        self.server_ts = server_ts;
        self
    }
}

/// Points for one series (metric name + full tag set), as accepted by ingest.
#[derive(Debug, Clone, PartialEq)]
pub struct WriteBatch {
    pub name: String,
    pub tags: Tags,
    pub points: Vec<Point>,
}

/// Errors shared across crates.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("storage error: {0}")]
    Storage(String),
    /// The storage cannot be reached at all (connection refused, no hosts,
    /// not enough live replicas, write-ahead log full): retry later.
    #[error("storage unavailable: {0}")]
    Unavailable(String),
    /// The storage is reachable but did not answer in time (client or
    /// server-side read/write timeout): retry, perhaps with a smaller request.
    #[error("storage timeout: {0}")]
    Timeout(String),
    /// The storage is reachable but refused or failed the request for a
    /// passing reason (overloaded, read failure on a replica): retry later.
    #[error("storage busy: {0}")]
    Busy(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

impl Error {
    /// A passing condition worth retrying (the storage is down, slow or
    /// busy), as opposed to a request the storage rejects.
    pub fn is_transient(&self) -> bool {
        matches!(self, Error::Unavailable(_) | Error::Timeout(_) | Error::Busy(_))
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;
