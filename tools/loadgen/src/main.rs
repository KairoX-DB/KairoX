//! `kairox-loadgen`: write load for KairoX and a check that it all arrived.
//!
//! ```text
//! kairox-loadgen --url http://127.0.0.1:8080 --series 100000 --batch 5000 \
//!     --concurrency 32 --rate 280000 --duration 600 --verify
//! ```
//!
//! Every request carries `--batch` points: `K = min(series, batch)` series
//! with `batch / K` points each. Requests walk through the series in groups;
//! each pass over all series ("round") uses the next timestamps, so every
//! (series, timestamp) is written once and the stored count can be checked
//! exactly. Points are tagged `run=<id>` so the check sees only this run.
//!
//! The rate is open-loop: request `r` is due at `start + r * batch / rate`,
//! whatever the latency of earlier requests (up to `--concurrency` in
//! flight). When the server cannot keep up, requests fall behind schedule
//! and the achieved rate shows it.
//!
//! Output: progress every 5 s, then a summary with points/s, latency
//! percentiles and errors by kind, and with `--verify` the stored count.
//! A count answered with `X-KairoX-Partial` (the server read only its
//! write-ahead log, Cassandra down) is not final: verify waits and retries.
//! When counting all metrics in one query fails (a very large store can time
//! out) or is partial, it counts per metric.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone)]
struct Opts {
    url: String,
    series: u64,
    metrics: u64,
    batch: u64,
    concurrency: usize,
    /// Points per second; 0 = as fast as possible.
    rate: u64,
    duration: Duration,
    step_ms: i64,
    gzip: bool,
    api_key: Option<String>,
    verify: bool,
    verify_wait: Duration,
    timeout: Duration,
    prefix: String,
}

const HELP: &str = "kairox-loadgen: write load for KairoX
  --url URL            server (default http://127.0.0.1:8080)
  --series N           distinct series (default 100000)
  --metrics N          metric names the series are spread over (default 10)
  --batch N            points per request (default 5000)
  --concurrency N      requests in flight (default 32)
  --rate N             target points/s, 0 = unlimited (default 0)
  --duration SECS      how long to send (default 60)
  --step-ms N          spacing of a series' timestamps (default 1)
  --gzip               gzip request bodies
  --api-key KEY        send Authorization: Bearer KEY (or $KAIROX_API_KEY)
  --verify             afterwards, count the stored points of this run
  --verify-wait SECS   how long the count may take to settle (default 300)
  --timeout SECS       per request (default 60)
  --prefix NAME        metric name prefix (default loadgen)";

fn parse() -> Result<Opts, String> {
    let mut o = Opts {
        url: "http://127.0.0.1:8080".into(),
        series: 100_000,
        metrics: 10,
        batch: 5_000,
        concurrency: 32,
        rate: 0,
        duration: Duration::from_secs(60),
        step_ms: 1,
        gzip: false,
        api_key: std::env::var("KAIROX_API_KEY").ok().filter(|k| !k.is_empty()),
        verify: false,
        verify_wait: Duration::from_secs(300),
        timeout: Duration::from_secs(60),
        prefix: "loadgen".into(),
    };
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut val = || args.next().ok_or_else(|| format!("{a} needs a value"));
        let num = |v: String| v.replace('_', "").parse::<u64>().map_err(|_| format!("{a}: not a number: {v}"));
        match a.as_str() {
            "--url" => o.url = val()?.trim_end_matches('/').to_string(),
            "--series" => o.series = num(val()?)?.max(1),
            "--metrics" => o.metrics = num(val()?)?.max(1),
            "--batch" => o.batch = num(val()?)?.max(1),
            "--concurrency" => o.concurrency = num(val()?)?.max(1) as usize,
            "--rate" => o.rate = num(val()?)?,
            "--duration" => o.duration = Duration::from_secs(num(val()?)?),
            "--step-ms" => o.step_ms = num(val()?)?.max(1) as i64,
            "--gzip" => o.gzip = true,
            "--api-key" => o.api_key = Some(val()?),
            "--verify" => o.verify = true,
            "--verify-wait" => o.verify_wait = Duration::from_secs(num(val()?)?),
            "--timeout" => o.timeout = Duration::from_secs(num(val()?)?.max(1)),
            "--prefix" => o.prefix = val()?,
            "-h" | "--help" => return Err(HELP.into()),
            _ => return Err(format!("unknown argument {a}\n{HELP}")),
        }
    }
    Ok(o)
}

/// Which series and timestamps request `r` writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Plan {
    /// Series per request.
    k: u64,
    /// Points per series per request.
    p: u64,
    /// Requests per round (one pass over every series).
    groups: u64,
}

impl Plan {
    fn new(series: u64, batch: u64) -> Plan {
        let k = series.min(batch).max(1);
        let groups = series.div_ceil(k);
        Plan { k, p: (batch / k).max(1), groups }
    }
    /// First series, number of series, and round of request `r`.
    fn request(&self, r: u64, series: u64) -> (u64, u64, u64) {
        let g = r % self.groups;
        let first = g * self.k;
        (first, self.k.min(series - first), r / self.groups)
    }
}

struct Run {
    o: Opts,
    plan: Plan,
    run_id: i64,
    /// Timestamp of round 0.
    base: i64,
}

impl Run {
    fn metric(&self, s: u64) -> String {
        format!("{}.m{}", self.o.prefix, s % self.o.metrics)
    }

    /// JSON body of request `r`; returns it with its point count.
    fn body(&self, r: u64) -> (Vec<u8>, u64) {
        let (first, n, round) = self.plan.request(r, self.o.series);
        let p = self.plan.p;
        let mut s = String::with_capacity((n * (80 + p * 34)) as usize);
        s.push('[');
        for (i, id) in (first..first + n).enumerate() {
            if i > 0 {
                s.push(',');
            }
            let _ = write!(
                s,
                r#"{{"name":"{}","tags":{{"host":"h{}","run":"{}"}},"datapoints":["#,
                self.metric(id),
                id / self.o.metrics,
                self.run_id
            );
            for j in 0..p {
                if j > 0 {
                    s.push(',');
                }
                let ts = self.base + ((round * p + j) as i64) * self.o.step_ms;
                // A wave per series; long and double values both occur.
                let v = ((ts / 1000 + id as i64) % 3600) as f64 * 0.1;
                if id % 4 == 0 {
                    let _ = write!(s, "[{ts},{}]", v as i64);
                } else {
                    let _ = write!(s, "[{ts},{v:.3}]");
                }
            }
            s.push_str("]}");
        }
        s.push(']');
        (s.into_bytes(), n * p)
    }

    /// Largest timestamp a request up to `last_request` could have used.
    fn end_ts(&self, last_request: u64) -> i64 {
        let rounds = last_request / self.plan.groups + 1;
        self.base + (rounds * self.plan.p) as i64 * self.o.step_ms
    }
}

#[derive(Default)]
struct Stats {
    requests_ok: AtomicU64,
    points_ok: AtomicU64,
    points_failed: AtomicU64,
    errors: Mutex<BTreeMap<String, u64>>,
    latencies_us: Mutex<Vec<u32>>,
    /// Highest request number sent.
    last_request: AtomicU64,
}

fn gzip(b: &[u8]) -> Vec<u8> {
    use flate2::{Compression, write::GzEncoder};
    use std::io::Write;
    let mut e = GzEncoder::new(Vec::with_capacity(b.len() / 6), Compression::fast());
    let _ = e.write_all(b);
    e.finish().unwrap_or_default()
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn pct(sorted: &[u32], q: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let i = ((sorted.len() as f64 - 1.0) * q).round() as usize;
    sorted[i] as f64 / 1000.0
}

#[tokio::main]
async fn main() -> ExitCode {
    let o = match parse() {
        Ok(o) => o,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    let client = match reqwest::Client::builder()
        .timeout(o.timeout)
        .pool_max_idle_per_host(o.concurrency)
        .tcp_nodelay(true)
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            eprintln!("http client: {e}");
            return ExitCode::FAILURE;
        }
    };
    let start_ms = now_ms();
    // Round 0 one hour back: the whole run stays in the past, no clock drift warnings.
    let run = Arc::new(Run { plan: Plan::new(o.series, o.batch), run_id: start_ms, base: start_ms - 3_600_000, o });
    let o = &run.o;
    println!(
        "run {}: {} series over {} metrics, {} points/request ({} series x {}), concurrency {}, rate {}, {} s, gzip {}",
        run.run_id,
        o.series,
        o.metrics,
        run.plan.k * run.plan.p,
        run.plan.k,
        run.plan.p,
        o.concurrency,
        if o.rate == 0 { "unlimited".to_string() } else { format!("{} points/s", o.rate) },
        o.duration.as_secs(),
        o.gzip
    );

    let stats = Arc::new(Stats::default());
    let next = Arc::new(AtomicU64::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let started = Instant::now();
    let points_per_req = run.plan.k * run.plan.p;
    let mut workers = tokio::task::JoinSet::new();
    for _ in 0..o.concurrency {
        let (run, stats, next, stop, client) = (run.clone(), stats.clone(), next.clone(), stop.clone(), client.clone());
        workers.spawn(async move {
            let o = &run.o;
            let url = format!("{}/api/v1/datapoints", o.url);
            let mut lat = Vec::with_capacity(4096);
            loop {
                if stop.load(Relaxed) {
                    break;
                }
                let r = next.fetch_add(1, Relaxed);
                if o.rate > 0 {
                    let due = started + Duration::from_secs_f64(r as f64 * points_per_req as f64 / o.rate as f64);
                    if due > started + o.duration {
                        break;
                    }
                    tokio::time::sleep_until(due.into()).await;
                }
                if started.elapsed() >= o.duration {
                    break;
                }
                stats.last_request.fetch_max(r, Relaxed);
                let (body, n) = run.body(r);
                let mut req = client.post(&url).header("content-type", "application/json");
                let body = if o.gzip {
                    req = req.header("content-encoding", "gzip");
                    gzip(&body)
                } else {
                    body
                };
                if let Some(k) = &o.api_key {
                    req = req.bearer_auth(k);
                }
                let t = Instant::now();
                let res = req.body(body).send().await;
                let us = t.elapsed().as_micros().min(u32::MAX as u128) as u32;
                let err = match res {
                    Ok(resp) if resp.status().is_success() => None,
                    Ok(resp) => Some(format!("http {}", resp.status().as_u16())),
                    Err(e) if e.is_timeout() => Some("timeout".to_string()),
                    Err(e) if e.is_connect() => Some("connect".to_string()),
                    Err(_) => Some("transport".to_string()),
                };
                match err {
                    None => {
                        lat.push(us);
                        stats.requests_ok.fetch_add(1, Relaxed);
                        stats.points_ok.fetch_add(n, Relaxed);
                    }
                    Some(e) => {
                        stats.points_failed.fetch_add(n, Relaxed);
                        *stats.errors.lock().unwrap_or_else(|e| e.into_inner()).entry(e).or_default() += 1;
                        // Do not spin on a dead server.
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                }
            }
            stats.latencies_us.lock().unwrap_or_else(|e| e.into_inner()).extend(lat);
        });
    }

    // Progress.
    let mut last = (0u64, Instant::now());
    let mut tick = tokio::time::interval(Duration::from_secs(5));
    tick.tick().await;
    loop {
        tokio::select! {
            _ = tick.tick() => {
                let p = stats.points_ok.load(Relaxed);
                let rate = (p - last.0) as f64 / last.1.elapsed().as_secs_f64();
                let errs: u64 = stats.errors.lock().unwrap_or_else(|e| e.into_inner()).values().sum();
                println!("{:>6.0} s  {:>12} points  {:>10.0} points/s (last 5 s)  errors {}", started.elapsed().as_secs_f64(), p, rate, errs);
                last = (p, Instant::now());
            }
            r = workers.join_next() => {
                if r.is_none() { break; }
            }
            _ = tokio::signal::ctrl_c() => {
                stop.store(true, Relaxed);
            }
        }
    }
    let secs = started.elapsed().as_secs_f64();
    let ok = stats.points_ok.load(Relaxed);
    let mut lat = std::mem::take(&mut *stats.latencies_us.lock().unwrap_or_else(|e| e.into_inner()));
    lat.sort_unstable();
    let errors = stats.errors.lock().unwrap_or_else(|e| e.into_inner()).clone();
    println!("\n== summary ==");
    println!("elapsed            {secs:.1} s");
    println!("requests ok        {}", stats.requests_ok.load(Relaxed));
    println!("points accepted    {ok}");
    println!("points refused     {}", stats.points_failed.load(Relaxed));
    println!(
        "throughput         {:.0} points/s ({:.2} billion points/hour)",
        ok as f64 / secs,
        ok as f64 / secs * 3600.0 / 1e9
    );
    println!(
        "latency ms         p50 {:.1}  p90 {:.1}  p99 {:.1}  p99.9 {:.1}  max {:.1}",
        pct(&lat, 0.5),
        pct(&lat, 0.9),
        pct(&lat, 0.99),
        pct(&lat, 0.999),
        lat.last().map_or(0.0, |&m| m as f64 / 1000.0)
    );
    println!("errors             {}", if errors.is_empty() { "none".to_string() } else { format!("{errors:?}") });

    if !run.o.verify {
        return if errors.is_empty() { ExitCode::SUCCESS } else { ExitCode::FAILURE };
    }
    let end = run.end_ts(stats.last_request.load(Relaxed));
    let refused = stats.points_failed.load(Relaxed);
    println!("\n== verify ==");
    let t = Instant::now();
    let mut last_count = None;
    let mut partial_answers = 0u64;
    loop {
        match count(&client, &run, end).await {
            Ok(c) => {
                let how = if c.per_metric { " (counted per metric)" } else { "" };
                if c.partial {
                    // The server answered from its write-ahead log alone
                    // (X-KairoX-Partial): Cassandra is down, not a final count.
                    partial_answers += 1;
                    println!(
                        "{:>6.0} s  partial answer ({}), {} of {ok} so far: not yet complete{how}",
                        t.elapsed().as_secs_f64(),
                        c.partial_reason,
                        c.total
                    );
                } else {
                    println!("{:>6.0} s  stored {} of {ok} accepted{how}", t.elapsed().as_secs_f64(), c.total);
                }
                match verdict(c.total, c.partial, ok, refused) {
                    Verdict::Done => {
                        println!("verify             OK: every accepted point is stored ({})", c.total);
                        if partial_answers > 0 {
                            println!("verify             partial answers while waiting: {partial_answers}");
                        }
                        return if errors.is_empty() { ExitCode::SUCCESS } else { ExitCode::FAILURE };
                    }
                    Verdict::TooMany => {
                        println!(
                            "verify             FAILED: more points stored ({}) than sent ({})",
                            c.total,
                            ok + refused
                        );
                        return ExitCode::FAILURE;
                    }
                    Verdict::Wait => {}
                }
                last_count = Some(c.total);
            }
            Err(e) => println!("count failed: {e}"),
        }
        if t.elapsed() >= run.o.verify_wait {
            println!(
                "verify             FAILED: stored {last_count:?} of {ok} after {:?} ({partial_answers} partial answers)",
                run.o.verify_wait
            );
            return ExitCode::FAILURE;
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    Done,
    Wait,
    TooMany,
}

/// What a count means. A partial answer (storage down, only the server's
/// write-ahead log read) is never final, whatever it says.
fn verdict(c: u64, partial: bool, ok: u64, refused: u64) -> Verdict {
    if partial {
        return Verdict::Wait;
    }
    // Refused requests may still have been stored in part (e.g. a timeout
    // after the server took them).
    if c == ok || (refused > 0 && c >= ok && c <= ok + refused) {
        Verdict::Done
    } else if c > ok + refused {
        Verdict::TooMany
    } else {
        Verdict::Wait
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Count {
    total: u64,
    /// Some answer carried `X-KairoX-Partial`.
    partial: bool,
    partial_reason: String,
    /// The one query for all metrics failed or was partial; counted per metric.
    per_metric: bool,
}

/// Points of this run stored, summed over the metrics: one query for all
/// metrics, and when that fails or is partial (a very large store can time
/// out), one query per metric.
async fn count(client: &reqwest::Client, run: &Run, end: i64) -> Result<Count, String> {
    let metrics: Vec<u64> = (0..run.o.metrics.min(run.o.series)).collect();
    let first = count_metrics(client, run, end, &metrics).await;
    match first {
        Ok(c) if !c.partial || metrics.len() == 1 => return Ok(c),
        Ok(_) => {}
        Err(e) if metrics.len() == 1 => return Err(e),
        Err(e) => println!("count of all metrics in one query failed ({e}); counting per metric"),
    }
    let mut out = Count { per_metric: true, ..Count::default() };
    for m in metrics {
        let c =
            count_metrics(client, run, end, &[m]).await.map_err(|e| format!("metric {}.m{m}: {e}", run.o.prefix))?;
        out.total += c.total;
        if c.partial {
            out.partial = true;
            out.partial_reason = c.partial_reason;
        }
    }
    Ok(out)
}

async fn count_metrics(client: &reqwest::Client, run: &Run, end: i64, ms: &[u64]) -> Result<Count, String> {
    let o = &run.o;
    let metrics: Vec<serde_json::Value> = ms
        .iter()
        .map(|m| {
            serde_json::json!({
                "name": format!("{}.m{m}", o.prefix),
                "tags": {"run": [run.run_id.to_string()]},
                "aggregators": [{"name": "count", "sampling": {"value": 100, "unit": "years"}}],
            })
        })
        .collect();
    let q = serde_json::json!({"start_absolute": run.base, "end_absolute": end, "metrics": metrics});
    let mut req = client
        .post(format!("{}/api/v1/datapoints/query", o.url))
        .header("content-type", "application/json")
        .body(serde_json::to_vec(&q).map_err(|e| e.to_string())?);
    if let Some(k) = &o.api_key {
        req = req.bearer_auth(k);
    }
    let resp = req.send().await.map_err(|e| e.to_string())?;
    let status = resp.status();
    let partial = resp.headers().get("x-kairox-partial").and_then(|v| v.to_str().ok()).map(str::to_string);
    let bytes = resp.bytes().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
        let text = String::from_utf8_lossy(&bytes);
        return Err(format!("http {status}: {}", text.chars().take(300).collect::<String>()));
    }
    let v: serde_json::Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    let mut total = 0u64;
    for q in v["queries"].as_array().into_iter().flatten() {
        for r in q["results"].as_array().into_iter().flatten() {
            for dp in r["values"].as_array().into_iter().flatten() {
                total += dp[1].as_f64().unwrap_or(0.0) as u64;
            }
        }
    }
    Ok(Count { total, partial: partial.is_some(), partial_reason: partial.unwrap_or_default(), per_metric: false })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(series: u64, batch: u64) -> Run {
        let o = Opts {
            url: String::new(),
            series,
            metrics: 3,
            batch,
            concurrency: 1,
            rate: 0,
            duration: Duration::ZERO,
            step_ms: 1,
            gzip: false,
            api_key: None,
            verify: false,
            verify_wait: Duration::ZERO,
            timeout: Duration::ZERO,
            prefix: "t".into(),
        };
        Run { plan: Plan::new(series, batch), o, run_id: 7, base: 1000 }
    }

    /// Every (series, timestamp) is written exactly once over many requests.
    #[test]
    fn requests_never_repeat_a_point() {
        for (series, batch) in [(10, 4), (10, 25), (7, 7), (1, 5)] {
            let r = run(series, batch);
            let mut seen = std::collections::HashSet::new();
            let mut total = 0;
            for req in 0..50 {
                let (body, n) = r.body(req);
                let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
                let mut c = 0;
                for s in v.as_array().unwrap() {
                    for dp in s["datapoints"].as_array().unwrap() {
                        let key = (s["name"].to_string(), s["tags"]["host"].to_string(), dp[0].as_i64().unwrap());
                        assert!(seen.insert(key), "repeated point");
                        assert!(dp[0].as_i64().unwrap() < r.end_ts(req));
                        c += 1;
                    }
                }
                assert_eq!(c, n);
                total += n;
            }
            assert_eq!(seen.len() as u64, total);
        }
    }

    #[test]
    fn partial_answers_are_never_final() {
        assert_eq!(verdict(100, false, 100, 0), Verdict::Done);
        assert_eq!(verdict(100, true, 100, 0), Verdict::Wait);
        assert_eq!(verdict(500, true, 100, 0), Verdict::Wait);
        assert_eq!(verdict(90, false, 100, 0), Verdict::Wait);
        assert_eq!(verdict(105, false, 100, 10), Verdict::Done);
        assert_eq!(verdict(111, false, 100, 10), Verdict::TooMany);
    }

    /// A one-request HTTP server per connection: all metrics in one query
    /// time out (504); per metric, m0 answers partial the first time.
    async fn mock() -> String {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let calls = std::sync::Arc::new(AtomicU64::new(0));
        tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            loop {
                let Ok((mut s, _)) = l.accept().await else { return };
                let calls = calls.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    let body = loop {
                        let n = s.read(&mut chunk).await.unwrap();
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                        let text = String::from_utf8_lossy(&buf).to_string();
                        if let Some(i) = text.find("\r\n\r\n") {
                            let len: usize = text[..i]
                                .lines()
                                .find_map(|l| {
                                    l.to_ascii_lowercase()
                                        .strip_prefix("content-length:")
                                        .map(|v| v.trim().parse().unwrap())
                                })
                                .unwrap_or(0);
                            if buf.len() >= i + 4 + len {
                                break serde_json::from_slice::<serde_json::Value>(&buf[i + 4..i + 4 + len]).unwrap();
                            }
                        }
                    };
                    let ms = body["metrics"].as_array().unwrap();
                    let (status, extra, out) = if ms.len() > 1 {
                        ("504 Gateway Timeout", "", r#"{"errors":["storage timeout"]}"#.to_string())
                    } else {
                        let name = ms[0]["name"].as_str().unwrap();
                        let first_m0 = name.ends_with(".m0") && calls.fetch_add(1, Relaxed) == 0;
                        let n = if first_m0 { 3 } else { 10 };
                        let extra = if first_m0 { "x-kairox-partial: storage-unavailable\r\n" } else { "" };
                        ("200 OK", extra, format!(r#"{{"queries":[{{"results":[{{"values":[[0,{n}]]}}]}}]}}"#))
                    };
                    let resp = format!(
                        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\n{extra}content-length: {}\r\nconnection: close\r\n\r\n{out}",
                        out.len()
                    );
                    let _ = s.write_all(resp.as_bytes()).await;
                });
            }
        });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn count_falls_back_per_metric_and_honors_partial() {
        let mut r = run(9, 3);
        r.o.url = mock().await;
        let client = reqwest::Client::new();
        let c = count(&client, &r, 5000).await.unwrap();
        assert!(c.per_metric && c.partial, "{c:?}");
        assert_eq!(c.partial_reason, "storage-unavailable");
        assert_eq!(c.total, 23);
        let c = count(&client, &r, 5000).await.unwrap();
        assert_eq!(c, Count { total: 30, partial: false, partial_reason: String::new(), per_metric: true });
    }

    #[test]
    fn percentiles() {
        let v: Vec<u32> = (1..=100).map(|i| i * 1000).collect();
        assert_eq!(pct(&v, 0.5), 51.0);
        assert_eq!(pct(&v, 0.99), 99.0);
        assert_eq!(pct(&[], 0.5), 0.0);
    }
}
