//! Load history for the web UI's Overview page: every 10 seconds the node
//! records its ingest and query rates and the host's CPU, memory and disk use,
//! and keeps 7 days of them in memory. `GET /api/v1/stats?range=1h` returns
//! the current values and the history in at most 120 buckets.
//!
//! The history starts when the node starts; it is not stored.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

use axum::Json;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::Ctx;

const EVERY: Duration = Duration::from_secs(10);
const KEEP: usize = 7 * 24 * 360;
const BUCKETS: usize = 120;

/// One 10 second interval.
#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct Sample {
    /// End of the interval, ms since the epoch.
    pub t: i64,
    /// Points accepted per second.
    pub ingest: f64,
    /// Queries per second.
    pub queries: f64,
    /// Mean query time in ms (0 when no query ran).
    pub latency_ms: f64,
    /// Host CPU use, percent.
    pub cpu: f64,
    /// Host memory use, percent.
    pub memory: f64,
}

/// Host resources now.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Host {
    pub cpus: usize,
    /// Cores this process may use, counted when it started: fewer than `cpus`
    /// in a container with a CPU limit.
    pub usable_cpus: usize,
    pub cpu: f64,
    pub memory_used: u64,
    pub memory_total: u64,
    /// The disk that holds the data directory.
    pub disk_used: u64,
    pub disk_total: u64,
    pub uptime_secs: u64,
}

#[derive(Default)]
struct Counters {
    points: u64,
    queries: u64,
    query_micros: u64,
    at: Option<std::time::Instant>,
}

/// The node's load history.
#[derive(Default)]
pub struct Stats {
    samples: Mutex<VecDeque<Sample>>,
    host: Mutex<Host>,
    last: Mutex<Counters>,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// The disk whose mount point is the longest prefix of `dir`.
fn disk_for(disks: &sysinfo::Disks, dir: &Path) -> Option<(u64, u64)> {
    let dir = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    // Windows canonical paths start with \\?\, mount points do not.
    let dir = PathBuf::from(dir.to_string_lossy().trim_start_matches(r"\\?\"));
    disks
        .iter()
        .filter(|d| dir.starts_with(d.mount_point()))
        .max_by_key(|d| d.mount_point().as_os_str().len())
        .map(|d| (d.total_space().saturating_sub(d.available_space()), d.total_space()))
}

/// Start sampling. Call once per node.
pub fn spawn_sampler(api: std::sync::Arc<crate::Api>, data_dir: PathBuf) {
    let usable_cpus = std::thread::available_parallelism().map_or(0, |n| n.get());
    tokio::spawn(async move {
        // Without host stats (an unsupported OS) the rates are still recorded.
        let mut sys = sysinfo::System::new().inspect_err(|e| tracing::warn!("host stats unavailable: {e}")).ok();
        let mut disks = sysinfo::Disks::new_with_refreshed_list().ok();
        let mut tick = tokio::time::interval(EVERY);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut n = 0u64;
        loop {
            tick.tick().await;
            let uptime_secs = sysinfo::System::uptime().unwrap_or(0);
            let mut host = Host { usable_cpus, uptime_secs, ..Default::default() };
            if let Some(sys) = &mut sys {
                sys.refresh_cpu_usage();
                sys.refresh_memory();
                host.cpus = sys.cpus().len();
                host.cpu = f64::from(sys.global_cpu_usage());
                host.memory_used = sys.used_memory();
                host.memory_total = sys.total_memory();
            }
            if let Some(disks) = &mut disks {
                if n.is_multiple_of(6) {
                    disks.refresh(true);
                }
                (host.disk_used, host.disk_total) = disk_for(disks, &data_dir).unwrap_or_default();
            }
            n += 1;
            api.stats.record(&api.metrics, host);
        }
    });
}

impl Stats {
    fn record(&self, m: &crate::metrics::Metrics, host: Host) {
        let points = m.points_received.load(Relaxed);
        let queries = m.queries.load(Relaxed);
        let micros = m.query_micros.load(Relaxed);
        let now = std::time::Instant::now();
        let mut last = self.last.lock().unwrap();
        let sample = last.at.map(|at| {
            let secs = now.duration_since(at).as_secs_f64().max(0.001);
            let dq = queries.saturating_sub(last.queries);
            Sample {
                t: now_ms(),
                ingest: points.saturating_sub(last.points) as f64 / secs,
                queries: dq as f64 / secs,
                latency_ms: if dq > 0 {
                    micros.saturating_sub(last.query_micros) as f64 / 1000.0 / dq as f64
                } else {
                    0.0
                },
                cpu: host.cpu,
                memory: if host.memory_total > 0 {
                    host.memory_used as f64 * 100.0 / host.memory_total as f64
                } else {
                    0.0
                },
            }
        });
        *last = Counters { points, queries, query_micros: micros, at: Some(now) };
        drop(last);
        *self.host.lock().unwrap() = host;
        if let Some(s) = sample {
            let mut v = self.samples.lock().unwrap();
            if v.len() == KEEP {
                v.pop_front();
            }
            v.push_back(s);
        }
    }

    /// The newest 10 second sample.
    /// Host resources as last measured.
    pub fn host_now(&self) -> Host {
        self.host.lock().unwrap().clone()
    }

    pub fn latest(&self) -> Option<Sample> {
        self.samples.lock().unwrap().back().copied()
    }

    /// Mean of each field per bucket over the last `range_ms`, oldest first.
    /// Buckets with no sample are left out.
    fn history(&self, range_ms: i64, now: i64) -> Vec<Sample> {
        let from = now - range_ms;
        let width = (range_ms / BUCKETS as i64).max(1);
        let v = self.samples.lock().unwrap();
        let mut out: Vec<(Sample, f64, f64)> = Vec::new();
        for s in v.iter().filter(|s| s.t > from) {
            let b = from + ((s.t - from - 1) / width + 1) * width;
            if out.last().is_none_or(|(o, _, _)| o.t != b) {
                out.push((Sample { t: b, ..Default::default() }, 0.0, 0.0));
            }
            let (o, n, q) = out.last_mut().unwrap();
            *n += 1.0;
            o.ingest += s.ingest;
            o.queries += s.queries;
            o.cpu += s.cpu;
            o.memory += s.memory;
            // Latency is weighted by the queries that produced it.
            o.latency_ms += s.latency_ms * s.queries;
            *q += s.queries;
        }
        out.into_iter()
            .map(|(mut o, n, q)| {
                o.ingest /= n;
                o.queries /= n;
                o.cpu /= n;
                o.memory /= n;
                o.latency_ms = if q > 0.0 { o.latency_ms / q } else { 0.0 };
                o
            })
            .collect()
    }
}

#[derive(Deserialize)]
pub struct Params {
    range: Option<String>,
}

fn range_ms(s: &str) -> Option<i64> {
    let (n, unit) = s.split_at(s.find(|c: char| !c.is_ascii_digit())?);
    let n: i64 = n.parse().ok().filter(|n| *n > 0)?;
    let ms = match unit {
        "m" => 60_000,
        "h" => 3_600_000,
        "d" => 86_400_000,
        _ => return None,
    };
    Some((n * ms).min(KEEP as i64 * EVERY.as_millis() as i64))
}

/// `GET /api/v1/stats?range=1h`: host resources now and the load history.
pub async fn get(State(api): State<Ctx>, Query(p): Query<Params>) -> Response {
    let Some(range) = range_ms(p.range.as_deref().unwrap_or("1h")) else {
        return (StatusCode::BAD_REQUEST, Json(json!({"errors": ["range must look like 15m, 1h, 6h, 24h or 7d"]})))
            .into_response();
    };
    let host = api.stats.host.lock().unwrap().clone();
    Json(json!({
        "interval_secs": EVERY.as_secs(),
        "host": host,
        "samples": api.stats.history(range, now_ms()),
    }))
    .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges() {
        assert_eq!(range_ms("15m"), Some(900_000));
        assert_eq!(range_ms("7d"), Some(604_800_000));
        assert_eq!(range_ms("30d"), Some(604_800_000));
        assert_eq!(range_ms("0h"), None);
        assert_eq!(range_ms("h"), None);
        assert_eq!(range_ms("5x"), None);
    }

    #[test]
    fn buckets_average_and_weight_latency() {
        let s = Stats::default();
        let now = 1_000_000_000;
        {
            let mut v = s.samples.lock().unwrap();
            let mk =
                |t, ingest, queries, latency_ms| Sample { t, ingest, queries, latency_ms, cpu: 10.0, memory: 50.0 };
            v.push_back(mk(now - 3_600_001, 9e9, 0.0, 0.0)); // outside the hour
            v.push_back(mk(now - 20_000, 100.0, 1.0, 10.0));
            v.push_back(mk(now - 10_000, 300.0, 3.0, 50.0));
        }
        let h = s.history(3_600_000, now);
        assert_eq!(h.len(), 1);
        assert_eq!(h[0].t, now);
        assert_eq!(h[0].ingest, 200.0);
        assert_eq!(h[0].latency_ms, 40.0);
        assert_eq!(h[0].cpu, 10.0);
    }
}
