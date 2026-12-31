//! Backend conformance suite. Every backend runs [`run_all`] against a fresh,
//! empty store in its own tests; a backend is complete when it passes.
//! Panics on the first failure (call it from a `#[test]`).
//!
//! Stores of shared records run [`secret_store`] and [`audit_store`] too.

use crate::records::{AuditEvent, AuditQuery, AuditStore, Outcome, SecretStore, Signature, SignedAction};
use crate::stream::Chunk;
use crate::{ScanOptions, SeriesData, Storage, TagFilter};
use futures::TryStreamExt;
use kairox_core::{Point, Quality, Tags, Value, WriteBatch};

fn tags(pairs: &[(&str, &str)]) -> Tags {
    pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

fn batch(name: &str, t: &[(&str, &str)], points: Vec<(i64, Value)>) -> WriteBatch {
    WriteBatch { name: name.into(), tags: tags(t), points: points.into_iter().map(|(t, v)| Point::new(t, v)).collect() }
}

/// Timestamps and values of `points`, for comparisons.
fn tv(points: &[Point]) -> Vec<(i64, Value)> {
    points.iter().map(|p| (p.ts, p.value.clone())).collect()
}

pub async fn run_all<S: Storage + ?Sized>(s: &S) {
    write_then_scan(s).await;
    overwrite_same_timestamp(s).await;
    tag_filter_and_range(s).await;
    long_ranges_and_extremes(s).await;
    names(s).await;
    series_lookup(s).await;
    delete_range(s).await;
    delete_metric_then_rewrite(s).await;
    quality_round_trip(s).await;
    value_types(s).await;
    streams_match_scans(s).await;
    metadata(s).await;
    s.health().await.expect("health");
}

/// `scan_stream` gives the points of `scan`, chunks in time order. Backends
/// without it (`None`) pass.
async fn streams_match_scans<S: Storage + ?Sized>(s: &S) {
    const M: i64 = 60_000;
    const T: i64 = 1_600_000_000_000;
    let points = |step: i64, v: fn(i64) -> Value| -> Vec<(i64, Value)> {
        (0..400).step_by(step as usize).map(|i| (T + i * M, v(i))).collect()
    };
    let double = |i: i64| Value::Double(i as f64 / 3.0);
    s.write(vec![
        batch("conf.stream", &[("k", "a")], points(1, double)),
        batch("conf.stream", &[("k", "b")], points(1, Value::Long)),
        batch("conf.stream", &[("k", "c")], points(50, |i| Value::Bool(i > 100))),
    ])
    .await
    .expect("write");
    // Overwrites and new points inside, between and after the first ones.
    let mut later = batch("conf.stream", &[("k", "a")], points(7, |i| Value::Long(-i)));
    later.points.extend((0..5).map(|i| Point::with_quality(T + i * 97 * M + 1, Value::Double(-0.0), Quality::Bad)));
    later.points.push(Point::new(T + 9000 * M, Value::text("late")).at_server(Some(T)));
    s.write(vec![later]).await.expect("write");

    let one = TagFilter::all().with("k", &["a"]);
    for metric in ["conf.stream", "conf.long", "conf.missing"] {
        for filter in [TagFilter::all(), one.clone()] {
            for (start, end) in
                [(i64::MIN / 2, i64::MAX / 2), (T + 30 * M + 1, T + 200 * M), (T + 7 * M, T + 7 * M), (5, 4)]
            {
                let want = s.scan(metric, start, end, &filter).await.expect("scan");
                let streams = s.scan_stream(metric, start, end, &filter, ScanOptions::default()).await.expect("stream");
                let Some(streams) = streams else { return };
                let mut got = Vec::new();
                for st in streams {
                    let chunks: Vec<Vec<Chunk>> = st.chunks.try_collect().await.expect("chunks");
                    let points: Vec<Point> = chunks.into_iter().flatten().flat_map(Chunk::into_points).collect();
                    if !points.is_empty() {
                        got.push(SeriesData { tags: st.tags, points });
                    }
                }
                assert_eq!(got, want, "{metric} {start}..{end}");
            }
        }
    }
}

async fn value_types<S: Storage + ?Sized>(s: &S) {
    let values = vec![
        (1, Value::Bool(true)),
        (2, Value::Bool(false)),
        (3, Value::text("RUNNING")),
        (4, Value::text("")),
        (5, Value::text("ünïcødé, \"quotes\" and 12.5")),
        (6, Value::Long(-1)),
        (7, Value::Double(0.25)),
        (8, Value::Array(kairox_core::Array::Long(vec![1, 2, -300]).into())),
        (9, Value::Array(kairox_core::Array::Double(vec![0.1, 2.0]).into())),
    ];
    s.write(vec![batch("conf.types", &[("host", "t")], values.clone())]).await.expect("write");
    let got = s.scan("conf.types", 0, 10, &TagFilter::all()).await.expect("scan");
    assert_eq!(tv(&got[0].points), values, "booleans, text and arrays round trip");
}

async fn write_then_scan<S: Storage + ?Sized>(s: &S) {
    s.write(vec![batch("conf.cpu", &[("host", "a")], vec![(1000, Value::Long(1)), (2000, Value::Double(2.5))])])
        .await
        .expect("write");
    let names = s.metric_names().await.expect("metric_names");
    assert!(names.contains(&"conf.cpu".to_string()), "metric name listed");
    let got = s.scan("conf.cpu", 0, 10_000, &TagFilter::all()).await.expect("scan");
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].tags, tags(&[("host", "a")]));
    assert_eq!(tv(&got[0].points), vec![(1000, Value::Long(1)), (2000, Value::Double(2.5))]);
}

async fn overwrite_same_timestamp<S: Storage + ?Sized>(s: &S) {
    for v in [1, 2] {
        s.write(vec![batch("conf.ow", &[("host", "ow")], vec![(5, Value::Long(v))])]).await.expect("write");
    }
    let got = s.scan("conf.ow", 0, 10, &TagFilter::all()).await.expect("scan");
    assert_eq!(tv(&got[0].points), vec![(5, Value::Long(2))], "same series + timestamp overwrites");

    // Also within one write, and when the newest value is the smaller one.
    let points = (0..500).map(|i| (100 + i / 2, Value::Long(if i % 2 == 0 { 9000 + i } else { i }))).collect();
    s.write(vec![batch("conf.ow", &[("host", "ow")], points)]).await.expect("write");
    let got = s.scan("conf.ow", 100, 1000, &TagFilter::all()).await.expect("scan");
    let want: Vec<_> = (0..250).map(|i| (100 + i, Value::Long(2 * i + 1))).collect();
    assert_eq!(tv(&got[0].points), want, "the last value for a time wins within a write");
}

async fn tag_filter_and_range<S: Storage + ?Sized>(s: &S) {
    s.write(vec![
        batch("conf.f", &[("dc", "x"), ("host", "1")], vec![(1, Value::Long(1)), (9, Value::Long(9))]),
        batch("conf.f", &[("dc", "y"), ("host", "2")], vec![(1, Value::Long(2))]),
        batch("conf.f", &[("dc", "z"), ("host", "1")], vec![(3, Value::Long(3))]),
    ])
    .await
    .expect("write");
    let got = s.scan("conf.f", 0, 5, &TagFilter::all().with("dc", &["x"])).await.expect("scan");
    assert_eq!(got.len(), 1);
    assert_eq!(tv(&got[0].points), vec![(1, Value::Long(1))], "range is inclusive and filtered");

    let f = TagFilter::all().with("dc", &["x", "z"]).with("host", &["1"]);
    let got = s.scan("conf.f", 0, 5, &f).await.unwrap();
    assert_eq!(got.len(), 2, "OR within a key, AND across keys");

    let got = s.scan("conf.f", 9, 9, &TagFilter::all()).await.expect("scan");
    assert_eq!(got.len(), 1, "series without points in range are left out");
    assert_eq!(tv(&got[0].points), vec![(9, Value::Long(9))]);

    assert!(s.scan("conf.f", 0, 5, &TagFilter::all().with("dc", &["nope"])).await.unwrap().is_empty());
    assert!(s.scan("conf.missing", 0, 5, &TagFilter::all()).await.expect("scan").is_empty());
}

/// Points far apart (months, crossing any internal row or partition size),
/// before 1970 and at large timestamps.
async fn long_ranges_and_extremes<S: Storage + ?Sized>(s: &S) {
    const DAY: i64 = 86_400_000;
    let mut pts: Vec<(i64, Value)> = (0..400).map(|d| (1_600_000_000_000 + d * DAY, Value::Long(d))).collect();
    pts.push((-5 * DAY, Value::Double(-1.5)));
    pts.push((4_102_444_800_000, Value::Double(1e300))); // 2100-01-01
    s.write(vec![batch("conf.long", &[("k", "v")], pts.clone())]).await.expect("write");
    pts.sort_by_key(|p| p.0);
    let got = s.scan("conf.long", i64::MIN / 2, i64::MAX / 2, &TagFilter::all()).await.expect("scan");
    assert_eq!(got.len(), 1);
    assert_eq!(tv(&got[0].points), pts, "all points back, sorted");
    let all = TagFilter::all();
    let mid = s.scan("conf.long", 1_600_000_000_000 + 100 * DAY, 1_600_000_000_000 + 199 * DAY, &all);
    assert_eq!(mid.await.expect("scan")[0].points.len(), 100);
    let ever = s.series("conf.long", &all, i64::MIN, i64::MAX).await.expect("series");
    assert_eq!(ever.len(), 1, "the widest range there is does not wrap around");
}

async fn names<S: Storage + ?Sized>(s: &S) {
    let tn = s.tag_names().await.expect("tag_names");
    for k in ["host", "dc"] {
        assert!(tn.contains(&k.to_string()), "tag name {k} listed: {tn:?}");
    }
    let tv = s.tag_values().await.expect("tag_values");
    for v in ["a", "x", "y"] {
        assert!(tv.contains(&v.to_string()), "tag value {v} listed");
    }
    let mut sorted = tn.clone();
    sorted.sort();
    assert_eq!(tn, sorted, "tag names sorted");
}

async fn series_lookup<S: Storage + ?Sized>(s: &S) {
    let mut got = s.series("conf.f", &TagFilter::all().with("host", &["1"]), 0, 100).await.expect("series");
    got.sort();
    assert_eq!(got, vec![tags(&[("dc", "x"), ("host", "1")]), tags(&[("dc", "z"), ("host", "1")])]);
    assert!(s.series("conf.missing", &TagFilter::all(), 0, 100).await.unwrap().is_empty());
}

async fn delete_range<S: Storage + ?Sized>(s: &S) {
    s.write(vec![
        batch("conf.del", &[("dc", "x")], (0..10).map(|i| (i * 10, Value::Long(i))).collect()),
        batch("conf.del", &[("dc", "y")], (0..10).map(|i| (i * 10, Value::Long(i))).collect()),
    ])
    .await
    .expect("write");
    s.delete_range("conf.del", 20, 50, &TagFilter::all()).await.expect("delete_range");
    let got = s.scan("conf.del", 0, 100, &TagFilter::all().with("dc", &["y"])).await.unwrap();
    let ts: Vec<i64> = got[0].points.iter().map(|p| p.ts).collect();
    assert_eq!(ts, vec![0, 10, 60, 70, 80, 90], "inclusive range deleted");
    s.delete_range("conf.del", 0, 100, &TagFilter::all().with("dc", &["x"])).await.expect("delete_range");
    let got = s.scan("conf.del", 0, 100, &TagFilter::all()).await.unwrap();
    assert_eq!(got.len(), 1, "only dc=y left");
    assert_eq!(got[0].tags, tags(&[("dc", "y")]));
}

async fn delete_metric_then_rewrite<S: Storage + ?Sized>(s: &S) {
    s.write(vec![batch("conf.gone", &[("h", "1")], vec![(1, Value::Long(1))])]).await.expect("write");
    s.delete_metric("conf.gone").await.expect("delete_metric");
    assert!(!s.metric_names().await.unwrap().contains(&"conf.gone".to_string()));
    assert!(s.scan("conf.gone", 0, 10, &TagFilter::all()).await.unwrap().is_empty());
    assert!(s.series("conf.gone", &TagFilter::all(), 0, 10).await.unwrap().is_empty());

    // Writing the same series again must work (no stale caches).
    s.write(vec![batch("conf.again", &[("h", "1")], vec![(1, Value::Long(1))])]).await.expect("write");
    s.delete_metric("conf.again").await.expect("delete_metric");
    s.write(vec![batch("conf.again", &[("h", "1")], vec![(2, Value::Long(2))])]).await.expect("write");
    assert!(s.metric_names().await.unwrap().contains(&"conf.again".to_string()));
    let got = s.scan("conf.again", 0, 10, &TagFilter::all().with("h", &["1"])).await.unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(tv(&got[0].points), vec![(2, Value::Long(2))]);
    s.delete_metric("conf.never-written").await.expect("deleting an unknown metric is fine");
}

/// Quality codes are stored with each value and come back unchanged.
async fn quality_round_trip<S: Storage + ?Sized>(s: &S) {
    let points = vec![
        Point::new(1, Value::Long(1)),
        Point::with_quality(2, Value::Double(2.5), Quality::Uncertain),
        Point::with_quality(3, Value::Long(-3), Quality::Bad),
    ];
    s.write(vec![WriteBatch { name: "conf.quality".into(), tags: tags(&[("h", "1")]), points: points.clone() }])
        .await
        .expect("write");
    let got = s.scan("conf.quality", 0, 10, &TagFilter::all()).await.unwrap();
    assert_eq!(got[0].points, points, "quality kept per value");
    // Overwriting a point replaces its quality too.
    s.write(vec![batch("conf.quality", &[("h", "1")], vec![(3, Value::Long(3))])]).await.expect("write");
    let got = s.scan("conf.quality", 3, 3, &TagFilter::all()).await.unwrap();
    assert_eq!(got[0].points, vec![Point::new(3, Value::Long(3))]);
}

async fn metadata<S: Storage + ?Sized>(s: &S) {
    s.meta_put("conf.svc", "k1", "b", "2").await.expect("meta_put");
    s.meta_put("conf.svc", "k1", "a", "1").await.expect("meta_put");
    s.meta_put("conf.svc", "k2", "a", "x").await.expect("meta_put");
    s.meta_put("conf.other", "k9", "a", "y").await.expect("meta_put");
    s.meta_put("conf.svc", "k1", "a", "one").await.expect("overwrite");
    assert_eq!(s.meta_service_keys("conf.svc").await.unwrap(), ["k1", "k2"]);
    assert_eq!(s.meta_keys("conf.svc", "k1").await.unwrap(), ["a", "b"]);
    assert_eq!(s.meta_get("conf.svc", "k1", "a").await.unwrap().as_deref(), Some("one"));
    assert_eq!(s.meta_get("conf.svc", "k1", "zz").await.unwrap(), None);
    s.meta_delete("conf.svc", "k1", "b").await.expect("meta_delete");
    assert_eq!(s.meta_keys("conf.svc", "k1").await.unwrap(), ["a"]);
    assert!(s.meta_service_keys("conf.none").await.unwrap().is_empty());
    for (k, n) in [("k1", "a"), ("k2", "a")] {
        s.meta_delete("conf.svc", k, n).await.unwrap();
    }
    s.meta_delete("conf.other", "k9", "a").await.unwrap();
}

/// Security or job records. Other records may be in the store already.
pub async fn secret_store(s: &dyn SecretStore) {
    let listed = || async {
        let mut all = s.list().await.expect("list");
        all.retain(|(k, _)| k.starts_with("conf/"));
        all.sort();
        all
    };
    assert_eq!(s.get("conf/a").await.expect("get"), None);
    s.put("conf/a", "1").await.expect("put");
    s.put("conf/b", r#"{"name":"Zoë"}"#).await.expect("put");
    s.put("conf/a", "2").await.expect("overwrite");
    assert_eq!(s.get("conf/a").await.unwrap().as_deref(), Some("2"));
    assert_eq!(listed().await, [("conf/a".into(), "2".into()), ("conf/b".into(), r#"{"name":"Zoë"}"#.into())]);
    s.delete("conf/a").await.expect("delete");
    assert_eq!(s.get("conf/a").await.unwrap(), None);
    s.delete("conf/a").await.expect("deleting an unknown record is fine");
    assert_eq!(listed().await.len(), 1);
    s.delete("conf/b").await.expect("delete");
    assert!(listed().await.is_empty());
}

/// Audit events, against an empty store. The `id` of an event read back is
/// not checked: a store may leave it out.
pub async fn audit_store(s: &dyn AuditStore) {
    const T: i64 = 1_700_000_000_000;
    const DAY: i64 = 86_400_000;
    let event = |time: i64, actor: &str, action: &str, outcome: Outcome| AuditEvent {
        id: String::new(),
        time,
        actor: actor.into(),
        action: action.into(),
        target: "m".into(),
        outcome,
        detail: "why".into(),
        source: "10.0.0.1".into(),
        signature: None,
    };
    let mut signature = Signature {
        signer: "user:bob".into(),
        user: "bob".into(),
        full_name: "Bob B".into(),
        time: T,
        meaning: "Approved".into(),
        reason: "sensor fault".into(),
        action: SignedAction::Deletes,
        change_sha256: "ab".into(),
        seal: String::new(),
    };
    signature.seal = signature.seal_of();
    let signed = event(T, "user:bob", "metric.delete", Outcome::Ok).signed(Some(signature));
    let denied = event(T + DAY, "anonymous", "auth.login", Outcome::Denied);
    let failed = event(T + 2 * DAY, "admin", "user.create", Outcome::Failed);
    for e in [&signed, &denied, &failed] {
        s.append(e).await.expect("append");
    }
    let all = AuditQuery { from: T, to: T + 2 * DAY, limit: 100, actor: None, action: None, outcome: None };
    let query = |q: AuditQuery| async move {
        let mut got = s.query(&q).await.expect("query");
        got.iter_mut().for_each(|e| e.id.clear());
        got
    };
    let got = query(all.clone()).await;
    assert_eq!(got, [failed.clone(), denied.clone(), signed.clone()], "every field kept, newest first, ends included");
    assert!(got[2].signature.as_ref().unwrap().intact(), "the seal survives storage");

    assert_eq!(query(AuditQuery { limit: 2, ..all.clone() }).await, [failed.clone(), denied.clone()]);
    assert_eq!(
        query(AuditQuery { from: T + 1, to: T + 2 * DAY - 1, ..all.clone() }).await,
        std::slice::from_ref(&denied)
    );
    assert_eq!(query(AuditQuery { actor: Some("user:bob".into()), ..all.clone() }).await, [signed]);
    assert_eq!(query(AuditQuery { action: Some("user.".into()), ..all.clone() }).await, [failed]);
    assert_eq!(query(AuditQuery { outcome: Some(Outcome::Denied), ..all.clone() }).await, [denied]);

    // Events without an id never replace each other, even in one millisecond.
    let later = AuditQuery { from: T + 3 * DAY, to: T + 4 * DAY, ..all };
    let same = event(T + 3 * DAY, "admin", "job.run", Outcome::Ok);
    s.append(&same).await.expect("append");
    s.append(&same).await.expect("append");
    assert_eq!(query(later.clone()).await.len(), 2);

    // A pending event is replaced by its result.
    let mut e = event(T + 4 * DAY, "admin", "user.delete", Outcome::Pending);
    e.id = "conf-1".into();
    s.append(&e).await.expect("append pending");
    assert_eq!(query(later.clone()).await[0].outcome, Outcome::Pending);
    e.outcome = Outcome::Ok;
    s.append(&e).await.expect("append result");
    let got = query(later).await;
    assert_eq!((got.len(), got[0].outcome), (3, Outcome::Ok));
}
