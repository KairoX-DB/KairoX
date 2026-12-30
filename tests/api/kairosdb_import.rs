//! Reading a real KairosDB 1.3 keyspace: every point must equal what KairoX
//! stored from the same source data.
//!
//! Needs a Cassandra holding both, as on the test server after the
//! benchmark (`tests/bench/compare_kairosdb.py`) loaded the same CSV into
//! KairoX and KairosDB:
//! `KAIROX_TEST_CASSANDRA=host:9042 KAIROX_TEST_KAIROSDB_METRIC=bench10.energy.meter.voltage`.
//! Skipped otherwise.

use kairox_storage::kairosdb::KairosDbSource;
use kairox_storage::{PointStore, TagFilter};
use kairox_storage_cassandra::kairosdb::KairosDbKeyspace;
use kairox_storage_cassandra::{CassandraConfig, CassandraStore};
use std::collections::BTreeMap;

#[tokio::test(flavor = "multi_thread")]
async fn kairosdb_keyspace_reads_back_what_kairox_stored() {
    let (Ok(cp), Ok(metric)) = (std::env::var("KAIROX_TEST_CASSANDRA"), std::env::var("KAIROX_TEST_KAIROSDB_METRIC"))
    else {
        eprintln!("KAIROX_TEST_CASSANDRA or KAIROX_TEST_KAIROSDB_METRIC not set; skipping");
        return;
    };
    let mut cfg = CassandraConfig::new(vec![cp]);
    cfg.create_schema = false;
    let src = KairosDbKeyspace::connect(&cfg, &[], "kairosdb").await.expect("connect");
    assert!(src.metric_names().await.unwrap().contains(&metric));
    let (start, end) = (i64::MIN / 2, i64::MAX / 2);

    let mut theirs: BTreeMap<_, Vec<_>> = BTreeMap::new();
    let rows = src.series(&metric, start, end).await.unwrap();
    assert!(!rows.is_empty());
    for r in &rows {
        assert!(src.supported(&r.data_type), "{}", r.data_type);
        let (b, bad) = src.read(r, start, end).await.unwrap();
        assert_eq!(bad, 0);
        theirs.entry(b.tags).or_default().extend(b.points);
    }
    let kairox = CassandraStore::connect(cfg).await.expect("kairox keyspace");
    let ours = kairox.scan(&metric, start, end, &TagFilter::all()).await.unwrap();
    assert_eq!(ours.len(), theirs.len(), "series");
    let mut n = 0;
    for s in ours {
        let mut t = theirs.remove(&s.tags).expect("series in both");
        t.sort_by_key(|p| p.ts);
        assert_eq!(t.len(), s.points.len(), "{:?}", s.tags);
        for (a, b) in t.iter().zip(&s.points) {
            // KairosDB keeps no quality; compare time and value.
            assert_eq!((a.ts, a.value.as_f64()), (b.ts, b.value.as_f64()), "{:?}", s.tags);
        }
        n += t.len();
    }
    eprintln!("{n} points in {} series rows match", rows.len());
}
