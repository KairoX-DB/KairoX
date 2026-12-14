//! Fuzz-style property tests (IEC 62443-4-2 readiness, docs/security):
//! untrusted input must never crash the server or answer 500. They run on
//! stable Rust as ordinary short tests (a few hundred cases each); set
//! `PROPTEST_CASES=20000` for a longer run.
//!
//! - ingest JSON: the KairosDB `POST /api/v1/datapoints` parser, directly and
//!   through the HTTP API (also with raw and gzip bytes);
//! - query JSON: `POST /api/v1/datapoints/query` with query-shaped random
//!   bodies (extreme timestamps, sampling, time zones, aggregators, groups);
//! - WAL: the record codec on random and mutated bytes, and segment files
//!   with corrupted or appended bytes on reopen.

use axum::{Router, body::Body, http::Request};
use http_body_util::BodyExt;
use kairox_core::{Point, Quality, Value as V, WriteBatch};
use kairox_storage::memory::MemoryStore;
use kairox_wal::{Wal, WalConfig, codec};
use proptest::prelude::*;
use serde_json::{Value, json};
use std::sync::{Arc, OnceLock};
use tower::ServiceExt;

const BASE: i64 = 1_704_067_200_000;

fn config() -> ProptestConfig {
    // `PROPTEST_CASES` overrides the default of 256 cases.
    ProptestConfig { failure_persistence: None, ..ProptestConfig::default() }
}

fn rt() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap())
}

/// A router on a memory store with a little data, shared by all cases.
fn app() -> &'static Router {
    static APP: OnceLock<Router> = OnceLock::new();
    APP.get_or_init(|| {
        let app = kairox_api::router(Arc::new(MemoryStore::new()));
        let data = json!([
            {"name": "fz.a", "tags": {"host": "a", "dc": "x"},
             "datapoints": (0..300).map(|i| json!([BASE + i * 17_000, i % 7])).collect::<Vec<_>>()},
            {"name": "fz.a", "tags": {"host": "b", "dc": "y"},
             "datapoints": (0..200).map(|i| json!([BASE + i * 31_000, (i as f64) * 0.5 - 9.0])).collect::<Vec<_>>()},
            {"name": "fz.text", "tags": {"host": "a"},
             "datapoints": [[BASE, "RUNNING"], [BASE + 1000, "STOPPED"], [BASE + 2000, true]]},
        ]);
        let (s, _) = rt().block_on(send(&app, "/api/v1/datapoints", "application/json", None, data.to_string().into()));
        assert_eq!(s, 204);
        app
    })
}

async fn send(app: &Router, path: &str, ctype: &str, encoding: Option<&str>, body: Vec<u8>) -> (u16, Vec<u8>) {
    let mut b = Request::post(path).header("content-type", ctype);
    if let Some(e) = encoding {
        b = b.header("content-encoding", e);
    }
    let res = app.clone().oneshot(b.body(Body::from(body)).unwrap()).await.expect("response");
    let status = res.status().as_u16();
    (status, res.into_body().collect().await.expect("body").to_bytes().to_vec())
}

/// Longest a request may take before the case fails (a hang is a finding).
const SLOW: std::time::Duration = std::time::Duration::from_secs(20);

/// POST JSON. A request that takes longer than [`SLOW`] stops the run as
/// a finding: the input is printed and kept in the target directory.
fn post(path: &str, body: &Value) -> (u16, String) {
    let (tx, rx) = std::sync::mpsc::channel();
    let (owned, bytes) = (path.to_string(), body.to_string().into_bytes());
    std::thread::spawn(move || {
        let _ = tx.send(rt().block_on(send(app(), &owned, "application/json", None, bytes)));
    });
    match rx.recv_timeout(SLOW) {
        Ok((s, b)) => (s, String::from_utf8_lossy(&b).into_owned()),
        Err(_) => {
            // Shrinking would wait on every hanging attempt: stop here. The
            // test harness captures eprintln!, so write to stderr directly.
            use std::io::Write;
            let msg = format!("request to {path} took over {SLOW:?}: {body}\n");
            let _ = std::io::stderr().write_all(msg.as_bytes());
            let _ = std::fs::write(concat!(env!("CARGO_TARGET_TMPDIR"), "/fuzz-slow-input.json"), body.to_string());
            std::process::exit(101);
        }
    }
}

// ---- strategies ----------------------------------------------------------

/// Integers that break arithmetic: zero, signs, extremes, near the epoch
/// limits, plausible timestamps.
fn int() -> impl Strategy<Value = i64> {
    prop_oneof![
        Just(0i64),
        Just(-1),
        Just(1),
        Just(i64::MAX),
        Just(i64::MIN),
        Just(i64::MAX / 1000),
        Just(253_402_300_800_000), // year 10000
        -1000i64..1000,
        BASE - 400 * 86_400_000..BASE + 400 * 86_400_000,
        any::<i64>(),
    ]
}

fn num() -> impl Strategy<Value = Value> {
    prop_oneof![
        4 => int().prop_map(Value::from),
        1 => any::<u64>().prop_map(Value::from),
        2 => any::<f64>().prop_filter("finite", |f| f.is_finite()).prop_map(Value::from),
        1 => Just(json!(1e308)),
        1 => Just(json!(-0.0)),
        1 => Just(json!(0.5)),
    ]
}

fn text() -> impl Strategy<Value = String> {
    prop_oneof![
        Just(String::new()),
        "[a-z.]{1,12}",
        ".{0,40}",
        Just("x".repeat(70_000)),
        Just("\u{0}\u{202e}\u{fffd}".to_string()),
    ]
}

/// Any JSON value.
fn any_json() -> impl Strategy<Value = Value> {
    let leaf =
        prop_oneof![Just(Value::Null), any::<bool>().prop_map(Value::Bool), num(), text().prop_map(Value::String),];
    leaf.prop_recursive(4, 64, 8, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..8).prop_map(Value::Array),
            prop::collection::btree_map(text(), inner, 0..8).prop_map(|m| Value::Object(m.into_iter().collect())),
        ]
    })
}

/// Sometimes the value, sometimes anything.
fn or_junk(s: impl Strategy<Value = Value> + 'static) -> BoxedStrategy<Value> {
    prop_oneof![6 => s, 1 => any_json()].boxed()
}

fn point() -> impl Strategy<Value = Value> {
    let value = prop_oneof![num(), any::<bool>().prop_map(Value::Bool), text().prop_map(Value::String)];
    let quality =
        prop_oneof![Just(json!("good")), Just(json!("bad")), Just(json!(null)), num(), text().prop_map(Value::String)];
    or_junk((int(), value, prop::option::of(quality), prop::option::of(int())).prop_map(|(t, v, q, st)| {
        let mut p = vec![json!(t), v];
        if q.is_some() || st.is_some() {
            p.push(q.unwrap_or(Value::Null));
        }
        if let Some(st) = st {
            p.push(json!(st));
        }
        Value::Array(p)
    }))
}

fn metric_object() -> impl Strategy<Value = Value> {
    let name = prop_oneof![Just("fz.in".to_string()), text()];
    let tags = prop::collection::btree_map(text(), or_junk(text().prop_map(Value::String)), 0..4);
    let ty = prop_oneof![
        Just(None),
        Just(Some("string")),
        Just(Some("long")),
        Just(Some("double")),
        Just(Some("boolean")),
        Just(Some("x"))
    ];
    (name, tags, prop::collection::vec(point(), 0..20), prop::option::of((int(), num())), ty).prop_map(
        |(name, tags, points, single, ty)| {
            let mut m = json!({"name": name, "tags": tags, "datapoints": points});
            if let Some((t, v)) = single {
                m["timestamp"] = json!(t);
                m["value"] = v;
            }
            if let Some(ty) = ty {
                m["type"] = json!(ty);
            }
            m
        },
    )
}

fn ingest_body() -> impl Strategy<Value = Value> {
    or_junk(prop_oneof![
        3 => prop::collection::vec(or_junk(metric_object()), 0..5).prop_map(Value::Array),
        1 => metric_object(),
    ])
}

const UNITS: [&str; 9] = ["milliseconds", "seconds", "minutes", "hours", "days", "weeks", "months", "years", "eons"];
const AGGS: [&str; 24] = [
    "avg",
    "sum",
    "min",
    "max",
    "count",
    "dev",
    "first",
    "last",
    "least_squares",
    "percentile",
    "rate",
    "sampler",
    "diff",
    "div",
    "scale",
    "filter",
    "trim",
    "gaps",
    "save_as",
    "sma",
    "time_weighted_avg",
    "integral",
    "nope",
    "",
];
const ZONES: [&str; 7] =
    ["UTC", "Asia/Kolkata", "America/New_York", "Australia/Lord_Howe", "Etc/GMT+12", "Mars/Base", ""];

fn relative() -> impl Strategy<Value = Value> {
    (int(), prop::sample::select(UNITS.to_vec())).prop_map(|(v, u)| json!({"value": v, "unit": u}))
}

fn aggregator() -> impl Strategy<Value = Value> {
    (
        prop::sample::select(AGGS.to_vec()),
        prop::option::of(or_junk(relative())),
        any::<[bool; 3]>(),
        prop::option::of(num()),
        prop::option::of(prop::sample::select(vec!["lt", "lte", "gt", "gte", "equal", "ne", "both", "first", "?"])),
        prop::option::of(or_junk(relative())),
    )
        .prop_map(|(name, sampling, align, n, op, start_time)| {
            let mut a = json!({"name": name, "align_sampling": align[0], "align_start_time": align[1], "align_end_time": align[2]});
            if let Some(s) = sampling {
                a["sampling"] = s;
            }
            if let Some(n) = n {
                for k in ["percentile", "divisor", "factor", "threshold", "size", "value"] {
                    a[k] = n.clone();
                }
            }
            if let Some(op) = op {
                a["filter_op"] = json!(op);
                a["trim"] = json!(op);
            }
            if let Some(st) = start_time {
                a["unit"] = st["unit"].clone();
                a["start_time"] = st["value"].clone();
            }
            a
        })
}

fn group_by() -> impl Strategy<Value = Value> {
    prop_oneof![
        prop::collection::vec(text(), 0..3).prop_map(|t| json!({"name": "tag", "tags": t})),
        (or_junk(relative()), int()).prop_map(|(r, n)| json!({"name": "time", "range_size": r, "group_count": n})),
        num().prop_map(|n| json!({"name": "value", "range_size": n})),
        prop::collection::vec(num(), 0..4).prop_map(|b| json!({"name": "bin", "bins": b})),
        any_json(),
    ]
}

fn query_body() -> impl Strategy<Value = Value> {
    let metric = (
        prop_oneof![Just("fz.a".to_string()), Just("fz.text".to_string()), text()],
        prop::collection::vec(or_junk(aggregator()), 0..3),
        prop::collection::vec(group_by(), 0..3),
        prop::option::of(int()),
        prop::option::of(prop::sample::select(vec!["asc", "desc", "up"])),
        prop::option::of(prop::collection::btree_map(text(), prop::collection::vec(text(), 0..3), 0..2)),
    )
        .prop_map(|(name, aggs, groups, limit, order, tags)| {
            let mut m = json!({"name": name, "aggregators": aggs, "group_by": groups});
            if let Some(l) = limit {
                m["limit"] = json!(l);
            }
            if let Some(o) = order {
                m["order"] = json!(o);
            }
            if let Some(t) = tags {
                m["tags"] = json!(t);
            }
            m
        });
    let q = (
        prop_oneof![
            int().prop_map(|t| json!({"start_absolute": t})),
            relative().prop_map(|r| json!({"start_relative": r}))
        ],
        prop::option::of(prop_oneof![
            int().prop_map(|t| json!({"end_absolute": t})),
            relative().prop_map(|r| json!({"end_relative": r}))
        ]),
        prop::option::of(prop::sample::select(ZONES.to_vec())),
        prop::collection::vec(or_junk(metric), 0..3),
        prop::option::of(int()),
    )
        .prop_map(|(start, end, tz, metrics, cache)| {
            let mut q = start;
            if let Some(Value::Object(e)) = end {
                q.as_object_mut().unwrap().extend(e);
            }
            if let Some(tz) = tz {
                q["time_zone"] = json!(tz);
            }
            if let Some(c) = cache {
                q["cache_time"] = json!(c);
            }
            q["metrics"] = Value::Array(metrics);
            q
        });
    or_junk(q)
}

fn batch() -> impl Strategy<Value = WriteBatch> {
    let value = prop_oneof![
        any::<i64>().prop_map(V::Long),
        any::<f64>().prop_map(V::Double),
        any::<bool>().prop_map(V::Bool),
        ".{0,8}".prop_map(|s| V::Text(s.into())),
    ];
    let quality = prop::sample::select(vec![Quality::Good, Quality::Uncertain, Quality::Bad]);
    let pt =
        (any::<i64>(), value, quality, prop::option::of(any::<i64>())).prop_map(|(ts, value, quality, server_ts)| {
            let mut p = Point::with_quality(ts, value, quality);
            p.server_ts = server_ts;
            p
        });
    (".{0,10}", prop::collection::btree_map(".{1,5}", ".{1,5}", 0..3), prop::collection::vec(pt, 0..10))
        .prop_map(|(name, tags, points)| WriteBatch { name, tags: tags.into_iter().collect(), points })
}

/// Same value; doubles by bits (NaN != NaN).
fn same(a: &[WriteBatch], b: &[WriteBatch]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(x, y)| {
            x.name == y.name
                && x.tags == y.tags
                && x.points.len() == y.points.len()
                && x.points.iter().zip(&y.points).all(|(p, q)| {
                    p.ts == q.ts
                        && p.quality == q.quality
                        && p.server_ts == q.server_ts
                        && match (&p.value, &q.value) {
                            (V::Double(a), V::Double(b)) => a.to_bits() == b.to_bits(),
                            (a, b) => a == b,
                        }
                })
        })
}

fn no_server_error(what: &str, status: u16, body: &str, input: &Value) -> Result<(), TestCaseError> {
    prop_assert!(status < 500, "{what}: {status} {body}\ninput: {}", truncate(input));
    Ok(())
}

fn truncate(v: &Value) -> String {
    let s = v.to_string();
    if s.len() > 2000 { format!("{}...", &s[..s.floor_char_boundary(2000)]) } else { s }
}

// ---- tests ---------------------------------------------------------------

proptest! {
    #![proptest_config(config())]

    #[test]
    fn ingest_parser_takes_any_json(v in any_json()) {
        let _ = kairox_ingest::json::parse(&v);
    }

    #[test]
    fn ingest_parser_takes_metric_shaped_json(v in ingest_body()) {
        if let Ok(batches) = kairox_ingest::json::parse(&v) {
            for b in &batches {
                prop_assert!(!b.name.is_empty());
            }
        }
    }

    #[test]
    fn ingest_api_never_fails_on_bad_input(v in ingest_body()) {
        let (s, body) = post("/api/v1/datapoints", &v);
        no_server_error("ingest", s, &body, &v)?;
    }

    #[test]
    fn ingest_api_takes_any_bytes(bytes in prop::collection::vec(any::<u8>(), 0..512), gzip in any::<bool>()) {
        let enc = gzip.then_some("gzip");
        let (s, body) = rt().block_on(send(app(), "/api/v1/datapoints", "application/json", enc, bytes));
        prop_assert!(s < 500, "{s} {}", String::from_utf8_lossy(&body));
    }

    #[test]
    fn query_api_never_fails_on_bad_input(q in query_body()) {
        let (s, body) = post("/api/v1/datapoints/query", &q);
        no_server_error("query", s, &body, &q)?;
        let (s, body) = post("/api/v1/datapoints/query/tags", &q);
        no_server_error("query tags", s, &body, &q)?;
    }

    #[test]
    fn wal_codec_roundtrips(b in prop::collection::vec(batch(), 0..4)) {
        let enc = codec::encode(&b);
        prop_assert!(same(&codec::decode(&enc).unwrap(), &b));
    }

    #[test]
    fn wal_codec_takes_any_bytes(bytes in prop::collection::vec(any::<u8>(), 0..256)) {
        let _ = codec::decode(&bytes);
    }

    #[test]
    fn wal_codec_takes_mutated_records(
        b in prop::collection::vec(batch(), 1..3),
        flips in prop::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 1..6),
        cut in any::<prop::sample::Index>(),
    ) {
        let mut enc = codec::encode(&b);
        for (i, x) in flips {
            let i = i.index(enc.len());
            enc[i] ^= x | 1;
        }
        let _ = codec::decode(&enc);
        let _ = codec::decode(&enc[..cut.index(enc.len() + 1)]);
    }
}

proptest! {
    // Each case writes and reopens a log on disk: fewer cases.
    #![proptest_config(ProptestConfig { cases: 48, ..config() })]

    /// A damaged segment (bytes flipped, cut or appended) never stops the
    /// log from opening, and what it reads back is a prefix of what was
    /// written; new appends work afterwards.
    #[test]
    fn wal_segments_survive_damage(
        records in prop::collection::vec(prop::collection::vec(any::<u8>(), 0..64), 1..12),
        damage in prop_oneof![
            (any::<usize>(), 1u8..=255).prop_map(|(i, x)| (0u8, i, x, vec![])),
            any::<usize>().prop_map(|i| (1u8, i, 0, vec![])),
            prop::collection::vec(any::<u8>(), 1..64).prop_map(|g| (2u8, 0, 0, g)),
            // A header claiming a huge record.
            Just((2u8, 0, 0, [u32::MAX.to_le_bytes(), [0; 4], [0; 4], [0; 4]].concat())),
        ],
    ) {
        let dir = tempfile::tempdir().unwrap();
        {
            let wal = Wal::open(WalConfig::new(dir.path())).unwrap();
            for r in &records {
                wal.append_blocking(r.clone()).unwrap();
            }
            wal.close();
        }
        let seg = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| p.extension().is_some_and(|e| e == "wal"))
            .unwrap();
        let mut bytes = std::fs::read(&seg).unwrap();
        let (kind, at, x, extra) = damage;
        match kind {
            0 => {
                let i = at % bytes.len();
                bytes[i] ^= x;
            }
            1 => bytes.truncate(at % (bytes.len() + 1)),
            _ => bytes.extend_from_slice(&extra),
        }
        std::fs::write(&seg, &bytes).unwrap();

        let wal = Wal::open(WalConfig::new(dir.path())).unwrap();
        let mut reader = wal.reader(1);
        let mut got = Vec::new();
        loop {
            let part = reader.read(1 << 20).unwrap();
            if part.is_empty() {
                break;
            }
            got.extend(part);
        }
        prop_assert!(got.len() <= records.len());
        for (i, (lsn, payload)) in got.iter().enumerate() {
            prop_assert_eq!(*lsn, i as u64 + 1);
            prop_assert_eq!(payload, &records[i]);
        }
        let lsn = wal.append_blocking(b"after".to_vec()).unwrap();
        prop_assert_eq!(lsn, got.len() as u64 + 1);
        wal.close();
    }
}

/// Inputs the fuzz tests found (they panicked with overflow before).
#[test]
fn found_by_fuzzing() {
    let cases = [
        json!({"start_relative": {"value": i64::MAX, "unit": "milliseconds"}, "metrics": [{"name": "fz.a"}]}),
        json!({"start_absolute": i64::MIN, "metrics": [{"name": "fz.a", "group_by": [
            {"name": "time", "group_count": 1, "range_size": {"value": 9_223_372_036_854_775i64, "unit": "milliseconds"}}]}]}),
        json!({"start_absolute": i64::MIN, "end_absolute": i64::MAX, "metrics": [{"name": "fz.a", "aggregators": [
            {"name": "sum", "sampling": {"value": 1, "unit": "years"}, "align_sampling": true}]}]}),
    ];
    for q in cases {
        let (s, body) = post("/api/v1/datapoints/query", &q);
        assert_eq!(s, 200, "{body}\n{q}");
    }
    // Hung: `gaps` stepping past the end of the calendar never finished.
    let q = json!({"start_absolute": 0, "time_zone": "Asia/Kolkata", "metrics": [{"name": "fz.text", "aggregators": [
        {"name": "gaps", "sampling": {"unit": "months", "value": 253_402_300_800_000i64}, "align_start_time": true}]}]});
    let (s, body) = post("/api/v1/datapoints/query", &q);
    assert_eq!(s, 400, "{body}");
    assert!(body.contains("10,000 years"), "{body}");
    let q = json!({"start_absolute": 0, "metrics": [{"name": "fz.text", "aggregators": [
        {"name": "gaps", "sampling": {"unit": "years", "value": 9000}}]}]});
    assert_eq!(post("/api/v1/datapoints/query", &q).0, 200);
}
