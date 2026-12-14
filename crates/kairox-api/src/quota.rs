//! Enforcing per-user, per-group and per-API-key limits on this node
//! (ADR 0020; the limits themselves are [`kairox_auth::limits`]).
//!
//! - Concurrent queries: one more than allowed gets 429 with `Retry-After`.
//! - Points per query: the query stops with 413 once its reads pass it.
//! - Query time: the query stops with 504.
//! - Ingest rate: a token bucket per caller; a write that finds the bucket
//!   empty gets 429 with `Retry-After` (seconds until it refills). A batch
//!   may borrow up to the rate ahead, so one large batch per second passes.
//!
//! Every refusal counts in `kairox_limit_hits_total{limit, principal}`.

use axum::Json;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use kairox_auth::LimitValues;
use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;
use std::time::Instant;

/// Which limit a request ran into (metric label).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Limit {
    ConcurrentQueries,
    QueryPoints,
    QueryTime,
    IngestRate,
}

impl Limit {
    fn label(self) -> &'static str {
        match self {
            Limit::ConcurrentQueries => "concurrent_queries",
            Limit::QueryPoints => "query_points",
            Limit::QueryTime => "query_time",
            Limit::IngestRate => "ingest_rate",
        }
    }
}

struct Bucket {
    /// Points that may be written now; negative after a large batch.
    tokens: f64,
    at: Instant,
}

/// Per-caller state of this node.
#[derive(Default)]
pub struct Quotas {
    running: Mutex<HashMap<String, u32>>,
    buckets: Mutex<HashMap<String, Bucket>>,
    hits: Mutex<BTreeMap<(Limit, String), u64>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A running query of a caller; frees its place when dropped.
pub struct QuerySlot<'a> {
    quotas: &'a Quotas,
    who: Option<String>,
}

impl Drop for QuerySlot<'_> {
    fn drop(&mut self) {
        if let Some(who) = self.who.take() {
            let mut m = lock(&self.quotas.running);
            if let Some(n) = m.get_mut(&who) {
                *n -= 1;
                if *n == 0 {
                    m.remove(&who);
                }
            }
        }
    }
}

pub(crate) fn too_many(msg: String, retry_after_secs: u64) -> Response {
    let mut r = (StatusCode::TOO_MANY_REQUESTS, Json(serde_json::json!({ "errors": [msg] }))).into_response();
    r.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from(retry_after_secs.max(1)));
    r
}

impl Quotas {
    pub fn hit(&self, limit: Limit, who: &str) {
        *lock(&self.hits).entry((limit, who.to_string())).or_default() += 1;
    }

    /// Take a query place for `who`, or 429 when it already runs as many
    /// queries as `limits` allow.
    pub fn start_query(&self, who: &str, limits: &LimitValues) -> Result<QuerySlot<'_>, Response> {
        let Some(max) = limits.max_concurrent_queries else {
            return Ok(QuerySlot { quotas: self, who: None });
        };
        {
            let mut m = lock(&self.running);
            let n = m.entry(who.to_string()).or_default();
            if *n < max {
                *n += 1;
                return Ok(QuerySlot { quotas: self, who: Some(who.to_string()) });
            }
        }
        self.hit(Limit::ConcurrentQueries, who);
        Err(too_many(
            format!("{who} may run {max} queries at once; wait for one to finish (limit set under Security, Limits)"),
            1,
        ))
    }

    /// Account `points` written by `who`; 429 with `Retry-After` when its
    /// rate is used up.
    pub fn ingest(&self, who: &str, limits: &LimitValues, points: usize) -> Result<(), Response> {
        let Some(rate) = limits.ingest_points_per_second else { return Ok(()) };
        let rate = rate as f64;
        let now = Instant::now();
        let wait = {
            let mut m = lock(&self.buckets);
            let b = m.entry(who.to_string()).or_insert(Bucket { tokens: rate, at: now });
            b.tokens = (b.tokens + now.duration_since(b.at).as_secs_f64() * rate).min(rate);
            b.at = now;
            if b.tokens > 0.0 {
                b.tokens -= points as f64;
                return Ok(());
            }
            (-b.tokens / rate).ceil() as u64
        };
        self.hit(Limit::IngestRate, who);
        Err(too_many(
            format!(
                "{who} may write {} points per second; retry after {} s (limit set under Security, Limits)",
                rate as u64,
                wait.max(1)
            ),
            wait,
        ))
    }

    /// `kairox_limit_hits_total` samples.
    pub fn render(&self, out: &mut String) {
        use std::fmt::Write as _;
        let _ = writeln!(
            out,
            "# HELP kairox_limit_hits_total Requests refused by a per-user, group or API key limit\n# TYPE kairox_limit_hits_total counter"
        );
        for ((limit, who), n) in lock(&self.hits).iter() {
            let who = who.replace('\\', "\\\\").replace('"', "\\\"");
            let _ = writeln!(out, "kairox_limit_hits_total{{limit=\"{}\",principal=\"{who}\"}} {n}", limit.label());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_queries() {
        let q = Quotas::default();
        let l = LimitValues { max_concurrent_queries: Some(2), ..Default::default() };
        let a = q.start_query("user:a", &l).unwrap();
        let _b = q.start_query("user:a", &l).unwrap();
        let r = q.start_query("user:a", &l).err().unwrap();
        assert_eq!(r.status(), 429);
        assert_eq!(r.headers()[header::RETRY_AFTER], "1");
        assert!(q.start_query("user:b", &l).is_ok(), "per caller");
        drop(a);
        assert!(q.start_query("user:a", &l).is_ok());
        let mut out = String::new();
        q.render(&mut out);
        assert!(out.contains("kairox_limit_hits_total{limit=\"concurrent_queries\",principal=\"user:a\"} 1"), "{out}");
        // Unlimited callers are not tracked.
        assert!(q.start_query("user:c", &LimitValues::default()).unwrap().who.is_none());
    }

    #[test]
    fn ingest_rate() {
        let q = Quotas::default();
        let l = LimitValues { ingest_points_per_second: Some(100), ..Default::default() };
        q.ingest("k", &l, 60).unwrap();
        q.ingest("k", &l, 250).unwrap(); // borrows ahead
        let r = q.ingest("k", &l, 1).err().unwrap();
        assert_eq!(r.status(), 429);
        let wait: u64 = r.headers()[header::RETRY_AFTER].to_str().unwrap().parse().unwrap();
        assert!((2..=3).contains(&wait), "{wait}");
        assert!(q.ingest("other", &l, 10).is_ok());
        assert!(q.ingest("k", &LimitValues::default(), 1_000_000).is_ok());
    }
}
