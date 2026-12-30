//! Core data model shared by every KairoX crate.
//!
//! Nothing in here knows about HTTP, Cassandra or the network. Keep it small
//! and dependency-light so every other crate can depend on it.

pub mod settings;
pub mod time;

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub use time::{RelTime, TimeUnit};

/// A series' tags. Sorted so a tag set has one canonical form and can be a map key.
pub type Tags = BTreeMap<String, String>;

/// Milliseconds since the Unix epoch, as in KairosDB.
pub type Timestamp = i64;

/// A data point value.
///
/// KairosDB's numeric types plus, for historian data, booleans and text
/// (strings and named states). Text is shared (`Arc<str>`), so cloning a
/// value never copies the string.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Value {
    Long(i64),
    Double(f64),
    Bool(bool),
    Text(std::sync::Arc<str>),
}

impl Value {
    /// The number this value stands for: booleans are 0 or 1, text is NaN.
    pub fn as_f64(&self) -> f64 {
        match self {
            Value::Long(v) => *v as f64,
            Value::Double(v) => *v,
            Value::Bool(b) => f64::from(u8::from(*b)),
            Value::Text(_) => f64::NAN,
        }
    }

    /// Long, double or boolean: usable by numeric aggregators.
    pub fn is_numeric(&self) -> bool {
        !matches!(self, Value::Text(_))
    }

    /// The kind of value as a bit: numbers, booleans, text (see [`kinds`]).
    pub fn kind(&self) -> u8 {
        match self {
            Value::Long(_) | Value::Double(_) => kinds::NUMBER,
            Value::Bool(_) => kinds::BOOL,
            Value::Text(_) => kinds::TEXT,
        }
    }

    pub fn text(s: &str) -> Value {
        Value::Text(s.into())
    }
}

/// The kinds of value a series has held, as a set of bits. Sets are only
/// ever joined, so every server arrives at the same one in any order.
pub mod kinds {
    pub const NUMBER: u8 = 1;
    pub const BOOL: u8 = 2;
    pub const TEXT: u8 = 4;

    /// What a series that held these kinds is: a number series once it held
    /// a number, else on/off, else text.
    pub fn main(set: u8) -> u8 {
        [NUMBER, BOOL, TEXT].into_iter().find(|k| set & k != 0).unwrap_or(0)
    }

    pub fn name(kind: u8) -> &'static str {
        match kind {
            NUMBER => "number",
            BOOL => "boolean",
            _ => "text",
        }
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
