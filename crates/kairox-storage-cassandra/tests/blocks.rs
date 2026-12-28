//! Compressed point blocks (ADR 0019) against a real Cassandra.
//!
//! Set `KAIROX_TEST_CASSANDRA=host:9042` to run; skipped otherwise.

use async_trait::async_trait;
use kairox_core::{Point, Quality, Result, Tags, Timestamp, Value, WriteBatch};
use kairox_storage::stream::SeriesStream;
use kairox_storage::{
    BlockPacking, MetaStore, PackStats, PointStore, ScanOptions, SeriesData, SeriesIndex, ServiceKeyStore, TagFilter,
    conformance,
};
use kairox_storage_cassandra::{BLOCK_WIDTH, CassandraConfig, CassandraStore, ROW_WIDTH};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn contact() -> Option<String> {
    std::env::var("KAIROX_TEST_CASSANDRA").ok().filter(|s| !s.is_empty())
}

fn config(cp: String, tag: &str) -> CassandraConfig {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let mut cfg = CassandraConfig::new(vec![cp]);
    cfg.keyspace = format!("kairox_test_{tag}_{}", nanos % 1_000_000_000);
    cfg.security_keyspace = format!("{}_sec", cfg.keyspace);
    cfg.write_datacenter = std::env::var("KAIROX_TEST_CASSANDRA_DC").unwrap_or_else(|_| "dc_write".into());
    cfg
}

async fn session(cps: &[String]) -> scylla::client::session::Session {
    scylla::client::session_builder::SessionBuilder::new().known_nodes(cps).build().await.unwrap()
}

async fn drop_keyspace(store: &CassandraStore) {
    let cfg = store.config();
    let s = session(&cfg.contact_points).await;
    let _ = s.query_unpaged(format!("DROP KEYSPACE IF EXISTS {}", cfg.keyspace), &[]).await;
    let _ = s.query_unpaged(format!("DROP KEYSPACE IF EXISTS {}", cfg.security_keyspace), &[]).await;
}

async fn connect(tag: &str) -> Option<CassandraStore> {
    let cp = contact()?;
    let store = CassandraStore::connect(config(cp, tag)).await.expect("connect");
    store.set_pack_margin(Duration::ZERO);
    Some(store)
}

/// Pack every closed hour of every series of `metric`.
async fn pack_metric(s: &CassandraStore, metric: &str, dry_run: bool) -> PackStats {
    let mut total = PackStats::default();
    let before = i64::MAX - 2 * ROW_WIDTH;
    for tags in s.series(metric, &TagFilter::all(), i64::MIN / 2, i64::MAX / 2).await.unwrap() {
        for part in s.pack_parts(metric, &tags, before).await.unwrap() {
            total.add(&s.pack_part(metric, &tags, part, before, dry_run).await.unwrap());
        }
    }
    total
}

async fn pack_all(s: &CassandraStore) -> PackStats {
    let mut total = PackStats::default();
    for m in s.metric_names().await.unwrap() {
        total.add(&pack_metric(s, &m, false).await);
    }
    total
}

/// Bitwise comparison (NaN payloads, the sign of zero, quality, server time).
fn same(a: &[SeriesData], b: &[SeriesData]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(x, y)| {
            x.tags == y.tags
                && x.points.len() == y.points.len()
                && x.points.iter().zip(&y.points).all(|(p, q)| {
                    p.ts == q.ts
                        && p.quality == q.quality
                        && p.server_ts == q.server_ts
                        && match (&p.value, &q.value) {
                            (Value::Double(u), Value::Double(v)) => u.to_bits() == v.to_bits(),
                            (u, v) => u == v,
                        }
                })
        })
}

async fn count(s: &CassandraStore, table: &str) -> i64 {
    let cfg = s.config();
    let sess = session(&cfg.contact_points).await;
    let r = sess
        .query_unpaged(format!("SELECT COUNT(*) FROM {}.{table}", cfg.keyspace), &[])
        .await
        .unwrap()
        .into_rows_result()
        .unwrap();
    r.first_row::<(i64,)>().unwrap().0
}

/// The store, with every closed hour packed after each write: the whole
/// conformance suite then reads from blocks merged with rows.
struct PackAfterWrite(CassandraStore);

#[async_trait]
impl SeriesIndex for PackAfterWrite {
    async fn metric_names(&self) -> Result<Vec<String>> {
        self.0.metric_names().await
    }
    async fn tag_names(&self) -> Result<Vec<String>> {
        self.0.tag_names().await
    }
    async fn tag_values(&self) -> Result<Vec<String>> {
        self.0.tag_values().await
    }
    async fn series(&self, m: &str, f: &TagFilter, a: Timestamp, b: Timestamp) -> Result<Vec<Tags>> {
        self.0.series(m, f, a, b).await
    }
}

#[async_trait]
impl PointStore for PackAfterWrite {
    async fn write(&self, batches: Vec<WriteBatch>) -> Result<()> {
        let names: std::collections::BTreeSet<String> = batches.iter().map(|b| b.name.clone()).collect();
        self.0.write(batches).await?;
        for n in names {
            pack_metric(&self.0, &n, false).await;
        }
        Ok(())
    }
    async fn scan(&self, m: &str, a: Timestamp, b: Timestamp, f: &TagFilter) -> Result<Vec<SeriesData>> {
        self.0.scan(m, a, b, f).await
    }
    async fn scan_stream<'a>(
        &'a self,
        m: &str,
        a: Timestamp,
        b: Timestamp,
        f: &TagFilter,
        o: ScanOptions,
    ) -> Result<Option<Vec<SeriesStream<'a>>>> {
        self.0.scan_stream(m, a, b, f, o).await
    }
    async fn delete_range(&self, m: &str, a: Timestamp, b: Timestamp, f: &TagFilter) -> Result<()> {
        self.0.delete_range(m, a, b, f).await
    }
    async fn delete_metric(&self, m: &str) -> Result<()> {
        self.0.delete_metric(m).await
    }
    async fn delete_series_ranges(&self, m: &str, t: &Tags, r: &[(Timestamp, Timestamp)]) -> Result<()> {
        self.0.delete_series_ranges(m, t, r).await
    }
}

#[async_trait]
impl MetaStore for PackAfterWrite {
    async fn health(&self) -> Result<()> {
        self.0.health().await
    }
}

#[async_trait]
impl ServiceKeyStore for PackAfterWrite {
    async fn meta_service_keys(&self, s: &str) -> Result<Vec<String>> {
        self.0.meta_service_keys(s).await
    }
    async fn meta_keys(&self, s: &str, k: &str) -> Result<Vec<String>> {
        self.0.meta_keys(s, k).await
    }
    async fn meta_get(&self, s: &str, sk: &str, k: &str) -> Result<Option<String>> {
        self.0.meta_get(s, sk, k).await
    }
    async fn meta_put(&self, s: &str, sk: &str, k: &str, v: &str) -> Result<()> {
        self.0.meta_put(s, sk, k, v).await
    }
    async fn meta_delete(&self, s: &str, sk: &str, k: &str) -> Result<()> {
        self.0.meta_delete(s, sk, k).await
    }
}

#[tokio::test]
async fn conformance_with_packed_blocks() {
    let Some(store) = connect("pconf").await else {
        eprintln!("KAIROX_TEST_CASSANDRA not set; skipping");
        return;
    };
    let s = PackAfterWrite(store);
    conformance::run_all(&s).await;
    assert!(count(&s.0, "point_blocks").await > 0, "the suite ran against blocks");
    drop_keyspace(&s.0).await;
}

fn tags(pairs: &[(&str, &str)]) -> Tags {
    pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

/// A mix of what a historian stores, over two partitions and many hours.
fn sample() -> Vec<WriteBatch> {
    let base = ROW_WIDTH * 950 - 3 * BLOCK_WIDTH - 17;
    let mut out = vec![];
    // A slowly moving temperature, one value every 10 s, NaN and inf in it.
    let temp: Vec<Point> = (0..6000)
        .map(|i| {
            let v = match i {
                100 => f64::NAN,
                101 => f64::INFINITY,
                102 => f64::NEG_INFINITY,
                103 => -0.0,
                _ => 20.0 + ((i / 30) as f64) * 0.125,
            };
            let q = if i % 997 == 0 { Quality::Bad } else { Quality::Good };
            Point::with_quality(base + i * 10_000, Value::Double(v), q)
        })
        .collect();
    out.push(WriteBatch { name: "blk.temp".into(), tags: tags(&[("site", "a")]), points: temp });
    // A counter with server timestamps, irregular steps.
    let counter: Vec<Point> = (0..3000)
        .map(|i| {
            let ts = base + i * 7_000 + (i % 3);
            Point::new(ts, Value::Long(1_000_000 + i * i)).at_server(Some(ts + 250))
        })
        .collect();
    out.push(WriteBatch { name: "blk.count".into(), tags: tags(&[("site", "a")]), points: counter });
    // Text and booleans stay rows; a mixed hour too.
    let state: Vec<Point> = (0..200)
        .map(|i| Point::new(base + i * 60_000, if i % 2 == 0 { Value::text("RUN") } else { Value::Bool(true) }))
        .collect();
    out.push(WriteBatch { name: "blk.state".into(), tags: tags(&[("site", "a")]), points: state });
    let mixed = vec![Point::new(base + 5, Value::Long(1)), Point::new(base + 6, Value::Double(1.5))];
    out.push(WriteBatch { name: "blk.mixed".into(), tags: tags(&[("site", "a")]), points: mixed });
    out
}

async fn scan_all(s: &CassandraStore, m: &str) -> Vec<SeriesData> {
    s.scan(m, i64::MIN / 2, i64::MAX / 2, &TagFilter::all()).await.unwrap()
}

#[tokio::test]
async fn packing_keeps_every_point() {
    let Some(s) = connect("pack").await else { return };
    s.write(sample()).await.unwrap();
    let metrics = ["blk.temp", "blk.count", "blk.state", "blk.mixed"];
    let mut before = vec![];
    for m in metrics {
        before.push(scan_all(&s, m).await);
    }
    let rows = count(&s, "points").await;

    // A dry run counts and changes nothing.
    let mut dry = PackStats::default();
    for m in metrics {
        dry.add(&pack_metric(&s, m, true).await);
    }
    assert_eq!(dry.points, 9000, "{dry:?}");
    assert_eq!(dry.kept_rows, 202, "text, booleans and the mixed hour stay rows: {dry:?}");
    assert_eq!(count(&s, "points").await, rows);
    assert_eq!(count(&s, "point_blocks").await, 0);

    let st = pack_all(&s).await;
    assert_eq!((st.points, st.kept_rows, st.skipped), (9000, 202, 0), "{st:?}");
    assert_eq!(st.block_bytes, dry.block_bytes, "a dry run predicts the size");
    assert_eq!(count(&s, "points").await, 202, "packed rows are deleted");
    for (m, want) in metrics.iter().zip(&before) {
        assert!(same(&scan_all(&s, m).await, want), "{m} reads the same after packing");
    }
    // Sub-ranges cut through blocks and partitions.
    let full = &before[0][0].points;
    for (a, b) in [(17, 18), (100, 104), (350, 4100), (0, 5999)] {
        let got = s.scan("blk.temp", full[a].ts, full[b].ts, &TagFilter::all()).await.unwrap();
        let want = SeriesData { tags: before[0][0].tags.clone(), points: full[a..=b].to_vec() };
        assert!(same(&got, &[want]), "range {a}..{b}");
    }
    // Saving on this sample: the raw rows against the blocks.
    eprintln!(
        "sample: {} points, rows {} bytes, blocks {} bytes ({:.1}x, {:.2} bytes a point)",
        st.points,
        st.row_bytes,
        st.block_bytes,
        st.row_bytes as f64 / st.block_bytes as f64,
        st.block_bytes as f64 / st.points as f64
    );
    assert!(st.block_bytes * 4 < st.row_bytes);

    // Packing again is a no-op.
    assert_eq!(pack_all(&s).await.points, 0);

    // An overwrite into a packed hour wins, and survives the next pack.
    let t0 = full[10].ts;
    let over = vec![WriteBatch {
        name: "blk.temp".into(),
        tags: tags(&[("site", "a")]),
        points: vec![Point::new(t0, Value::Double(99.5)), Point::new(t0 + 1, Value::Double(-1.0))],
    }];
    s.write(over).await.unwrap();
    let check = |pts: Vec<SeriesData>| {
        let p = &pts[0].points;
        assert_eq!(p.len(), 6001);
        assert_eq!(p[10].value, Value::Double(99.5));
        assert_eq!(p[11].value, Value::Double(-1.0));
    };
    check(scan_all(&s, "blk.temp").await);
    assert_eq!(pack_all(&s).await.points, 2);
    check(scan_all(&s, "blk.temp").await);

    // Deletes reach into blocks: part of a block, whole blocks, one series' ranges.
    s.delete_range("blk.temp", full[20].ts, full[29].ts, &TagFilter::all()).await.unwrap();
    s.delete_range("blk.temp", full[1000].ts, full[3000].ts, &TagFilter::all()).await.unwrap();
    s.delete_series_ranges(
        "blk.count",
        &tags(&[("site", "a")]),
        &[(before[1][0].points[0].ts - 1, before[1][0].points[99].ts)],
    )
    .await
    .unwrap();
    let t = scan_all(&s, "blk.temp").await;
    assert_eq!(t[0].points.len(), 6001 - 10 - 2001);
    assert!(!t[0].points.iter().any(|p| p.ts >= full[20].ts && p.ts <= full[29].ts));
    assert_eq!(scan_all(&s, "blk.count").await[0].points.len(), 2900);

    // Deleting the metric removes its blocks; writing it again does not bring them back.
    s.delete_metric("blk.temp").await.unwrap();
    s.write(vec![WriteBatch {
        name: "blk.temp".into(),
        tags: tags(&[("site", "a")]),
        points: vec![Point::new(full[5].ts, Value::Double(1.0))],
    }])
    .await
    .unwrap();
    assert_eq!(scan_all(&s, "blk.temp").await[0].points.len(), 1);
    drop_keyspace(&s).await;
}

/// Writes keep landing while a pack runs, and none is lost.
#[tokio::test]
async fn writes_during_packing() {
    let Some(s) = connect("live").await else { return };
    // Writes still in flight when a pack reads are covered by this margin.
    s.set_pack_margin(Duration::from_secs(1));
    let s = std::sync::Arc::new(s);
    let base = ROW_WIDTH * 950;
    let n = 20_000i64;
    let pts: Vec<Point> = (0..n).map(|i| Point::new(base + i * 1000, Value::Double(i as f64))).collect();
    let t = tags(&[("k", "v")]);
    s.write(vec![WriteBatch { name: "live.m".into(), tags: t.clone(), points: pts }]).await.unwrap();
    let writer = {
        let s = s.clone();
        let t = t.clone();
        tokio::spawn(async move {
            // Overwrite every 7th point with its negative, in small batches.
            for chunk in (0..n).step_by(7).collect::<Vec<_>>().chunks(50) {
                let points = chunk.iter().map(|&i| Point::new(base + i * 1000, Value::Double(-(i as f64)))).collect();
                s.write(vec![WriteBatch { name: "live.m".into(), tags: t.clone(), points }]).await.unwrap();
            }
        })
    };
    for _ in 0..3 {
        pack_metric(&s, "live.m", false).await;
    }
    writer.await.unwrap();
    pack_metric(&s, "live.m", false).await;
    let got = scan_all(&s, "live.m").await;
    assert_eq!(got[0].points.len(), n as usize);
    for (i, p) in got[0].points.iter().enumerate() {
        let want = if i % 7 == 0 { -(i as f64) } else { i as f64 };
        assert_eq!(p.value, Value::Double(want), "point {i}");
    }
    drop_keyspace(&s).await;
}

/// Disk use on a sample, measured by hand (ADR 0019): run with
/// `KX_SIZE_KS=<keyspace> KX_SIZE_STEP=write|pack -- --ignored`, and look
/// at `nodetool flush` + `nodetool tablestats <keyspace>` in between.
#[tokio::test]
#[ignore]
async fn disk_sample() {
    let (Some(cp), Ok(ks)) = (contact(), std::env::var("KX_SIZE_KS")) else { return };
    let mut cfg = config(cp, "size");
    cfg.keyspace = ks.clone();
    cfg.security_keyspace = format!("{ks}_sec");
    let s = CassandraStore::connect(cfg).await.unwrap();
    s.set_pack_margin(Duration::ZERO);
    let base = ROW_WIDTH * 950;
    if std::env::var("KX_SIZE_STEP").as_deref() == Ok("write") {
        // 10 series, 2 days at 1 Hz: temperatures (2 decimals), a counter, setpoints.
        for k in 0..10i64 {
            let pts: Vec<Point> = (0..172_800i64)
                .map(|i| {
                    let v = match k % 3 {
                        0 => {
                            Value::Double(((20.0 + (i as f64 / 600.0).sin() * 5.0 + k as f64) * 100.0).round() / 100.0)
                        }
                        1 => Value::Long(1_000 * k + i / 3),
                        _ => Value::Double(if (i / 3600) % 2 == 0 { 50.0 } else { 55.5 }),
                    };
                    Point::new(base + i * 1000, v)
                })
                .collect();
            for c in pts.chunks(20_000) {
                let b = WriteBatch { name: "size.m".into(), tags: tags(&[("k", &k.to_string())]), points: c.to_vec() };
                s.write(vec![b]).await.unwrap();
            }
        }
    } else {
        let st = pack_metric(&s, "size.m", false).await;
        eprintln!("{st:?}");
    }
}

/// A CQL-level snapshot (`SELECT JSON` / `INSERT JSON`) copied into another
/// keyspace reads back identical: blocks, rows, indexes and metadata.
#[tokio::test]
async fn snapshot_round_trip() {
    use kairox_storage::Snapshots;
    let Some(src) = connect("snapa").await else { return };
    src.write(sample()).await.unwrap();
    pack_metric(&src, "blk.temp", false).await;
    src.meta_put("svc", "sk", "k", "v \"quoted\"\n").await.unwrap();
    let tables = src.snapshot_tables().await.unwrap();
    assert_eq!(&tables[..3], ["points", "point_blocks", "series_rows"]);
    assert!(!tables.contains(&"jobs".to_string()));
    let dst = connect("snapb").await.unwrap();
    // A row already in the target is overwritten, others stay (merge).
    dst.write(vec![WriteBatch {
        name: "blk.count".into(),
        tags: tags(&[("site", "a")]),
        points: vec![Point::new(1, Value::Long(5))],
    }])
    .await
    .unwrap();
    for t in &tables {
        let mut r = src.table_rows(t).await.unwrap();
        while let Some(rows) = r.next_rows().await.unwrap() {
            assert!(rows.iter().all(|r| !r.contains('\n')), "one row per line");
            dst.insert_rows(t, &rows).await.unwrap();
        }
    }
    dst.restored();
    for m in ["blk.temp", "blk.count", "blk.state", "blk.mixed"] {
        let (a, mut b) = (scan_all(&src, m).await, scan_all(&dst, m).await);
        if m == "blk.count" {
            assert_eq!(b[0].points.remove(0).ts, 1, "merge keeps newer rows");
        }
        assert!(same(&a, &b), "{m}");
    }
    assert_eq!(dst.meta_get("svc", "sk", "k").await.unwrap().as_deref(), Some("v \"quoted\"\n"));
    assert_eq!(dst.metric_names().await.unwrap(), src.metric_names().await.unwrap());
    // Replace: truncate, then only the snapshot.
    for t in &dst.snapshot_tables().await.unwrap() {
        dst.truncate_table(t).await.unwrap();
    }
    dst.restored();
    assert!(dst.metric_names().await.unwrap().is_empty());
    drop_keyspace(&src).await;
    drop_keyspace(&dst).await;
}
