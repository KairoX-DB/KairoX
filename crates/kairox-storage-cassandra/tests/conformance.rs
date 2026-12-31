//! Runs the storage conformance suite against a real Cassandra.
//!
//! Set `KAIROX_TEST_CASSANDRA=host:9042` to run; skipped otherwise. Each
//! run uses a fresh keyspace that is dropped afterwards.

use kairox_storage::{PointStore, SeriesIndex, Snapshots, TagFilter, conformance};
use kairox_storage_cassandra::records::{CassandraAudit, CassandraJobs, CassandraSecrets};
use kairox_storage_cassandra::{CassandraConfig, CassandraStore};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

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

async fn drop_keyspace(store: &CassandraStore) {
    // Best effort: a separate session so the store's prepared statements are untouched.
    let cfg = store.config();
    if let Ok(s) = scylla_session(&cfg.contact_points).await {
        let _ = s.query_unpaged(format!("DROP KEYSPACE IF EXISTS {}", cfg.keyspace), &[]).await;
        let _ = s.query_unpaged(format!("DROP KEYSPACE IF EXISTS {}", cfg.security_keyspace), &[]).await;
    }
}

async fn scylla_session(cps: &[String]) -> Result<scylla::client::session::Session, String> {
    scylla::client::session_builder::SessionBuilder::new().known_nodes(cps).build().await.map_err(|e| e.to_string())
}

#[tokio::test]
async fn cassandra_conformance() {
    let Some(cp) = contact() else {
        eprintln!("KAIROX_TEST_CASSANDRA not set; skipping");
        return;
    };
    let store = CassandraStore::connect(config(cp, "conf")).await.expect("connect");
    conformance::run_all(&store).await;
    drop_keyspace(&store).await;
}

fn reading(metric: &str, ts: i64) -> Vec<kairox_core::WriteBatch> {
    vec![kairox_core::WriteBatch {
        name: metric.into(),
        tags: [("host".to_string(), "h1".to_string())].into(),
        points: vec![kairox_core::Point::new(ts, kairox_core::Value::Long(ts))],
    }]
}

/// Issue 113: two servers on one Cassandra. A metric deleted on one of them
/// and written again through the other is found on both at once. The two
/// stores share nothing but Cassandra, so there is no message to miss.
#[tokio::test]
async fn deleted_on_one_server_written_through_the_other() {
    let Some(cp) = contact() else { return };
    let cfg = config(cp, "two");
    let one = CassandraStore::connect(cfg.clone()).await.expect("connect");
    let two = CassandraStore::connect(cfg).await.expect("connect");
    let times = async |metric: &str| {
        let mut out = vec![];
        for s in [&one, &two] {
            // By tag (tag index) and without (series table).
            for f in [TagFilter::all(), TagFilter::all().with("host", &["h1"])] {
                let got = s.scan(metric, 0, 1_000_000, &f).await.unwrap();
                out.push(got.iter().flat_map(|s| s.points.iter().map(|p| p.ts)).collect::<Vec<_>>());
            }
            assert!(s.metric_names().await.unwrap().contains(&metric.to_string()));
        }
        out
    };
    for round in 0..3 {
        one.write(reading("two.m", 1)).await.unwrap();
        two.write(reading("two.m", 2)).await.unwrap();
        two.write(reading("two.other", round)).await.unwrap();
        one.delete_metric("two.m").await.unwrap();
        two.write(reading("two.m", 3)).await.unwrap();
        assert_eq!(times("two.m").await, vec![vec![3]; 4], "round {round}");
        two.delete_metric("two.m").await.unwrap();
        one.write(reading("two.m", 4)).await.unwrap();
        assert_eq!(times("two.m").await, vec![vec![4]; 4], "round {round}");
    }
    assert_eq!(times("two.other").await, vec![vec![0, 1, 2]; 4], "other metrics are not touched");

    // More deletes than the servers keep a list of, from both at once.
    two.write(reading("two.first", 1)).await.unwrap();
    one.delete_metric("two.first").await.unwrap();
    let many = async |s: &CassandraStore| {
        for i in 0..130 {
            s.delete_metric(&format!("two.none{i}")).await.unwrap();
        }
    };
    tokio::join!(many(&one), many(&one), many(&two));
    two.write(reading("two.first", 5)).await.unwrap();
    assert_eq!(times("two.first").await, vec![vec![5]; 4]);

    // Index tables emptied for a restore on the other server.
    for t in ["series", "tag_index", "series_rows", "string_index", "points"] {
        one.truncate_table(t).await.unwrap();
    }
    two.write(reading("two.first", 6)).await.unwrap();
    assert_eq!(times("two.first").await, vec![vec![6]; 4]);
    drop_keyspace(&one).await;
}

/// Readings written while the metric is being deleted may go with it, but the
/// ones written after the delete are always found.
#[tokio::test]
async fn deletes_during_writes() {
    let Some(cp) = contact() else { return };
    let cfg = config(cp, "race");
    let one = CassandraStore::connect(cfg.clone()).await.expect("connect");
    let two = CassandraStore::connect(cfg).await.expect("connect");
    for round in 0..15 {
        let writes = async |s: &CassandraStore, from: i64| {
            for i in 0..20 {
                s.write(reading("race.m", from + i)).await.unwrap();
            }
        };
        let deletes = async {
            for _ in 0..3 {
                one.delete_metric("race.m").await.unwrap();
            }
        };
        tokio::join!(writes(&one, 0), writes(&two, 100), deletes);
        one.write(reading("race.m", 500)).await.unwrap();
        two.write(reading("race.m", 600)).await.unwrap();
        for s in [&one, &two] {
            let got = s.scan("race.m", 500, 600, &TagFilter::all()).await.unwrap();
            assert_eq!(got.first().map_or(0, |s| s.points.len()), 2, "round {round}");
        }
    }
    drop_keyspace(&one).await;
}

#[tokio::test]
async fn cassandra_tag_index_at_scale() {
    let Some(cp) = contact() else { return };
    let store = CassandraStore::connect(config(cp, "idx")).await.expect("connect");
    // 3,000 series: above the shard-scan threshold for the unfiltered path
    // and below it for a selective filter.
    let batches: Vec<_> = (0..3000)
        .map(|i| kairox_core::WriteBatch {
            name: "idx.m".into(),
            tags: [("host".to_string(), format!("h{i}")), ("dc".to_string(), format!("dc{}", i % 3))].into(),
            points: vec![kairox_core::Point::new(1000, kairox_core::Value::Long(i))],
        })
        .collect();
    store.write(batches).await.expect("write");
    let all = store.scan("idx.m", 0, 2000, &TagFilter::all()).await.unwrap();
    assert_eq!(all.len(), 3000);
    let dc1 = store.scan("idx.m", 0, 2000, &TagFilter::all().with("dc", &["dc1"])).await.unwrap();
    assert_eq!(dc1.len(), 1000);
    let f = TagFilter::all().with("dc", &["dc1", "dc2"]).with("host", &["h1", "h2", "h3", "h4"]);
    let two = store.scan("idx.m", 0, 2000, &f).await.unwrap();
    assert_eq!(two.len(), 3, "h1 (dc1), h2 (dc2), h4 (dc1)");
    drop_keyspace(&store).await;
}

#[tokio::test]
async fn security_records() {
    let Some(cp) = contact() else {
        eprintln!("KAIROX_TEST_CASSANDRA not set; skipping");
        return;
    };
    let store = CassandraStore::connect(config(cp, "kv")).await.expect("connect");
    assert!(store.kv_list().await.unwrap().is_empty());
    store.kv_put("admin", "{\"hash\":\"x\"}").await.unwrap();
    store.kv_put("apikey/1", "a").await.unwrap();
    store.kv_put("apikey/1", "b").await.unwrap();
    let mut all = store.kv_list().await.unwrap();
    all.sort();
    assert_eq!(all, vec![("admin".into(), "{\"hash\":\"x\"}".into()), ("apikey/1".into(), "b".into())]);
    assert_eq!(store.kv_get("apikey/1").await.unwrap().as_deref(), Some("b"), "one record, read now");
    store.kv_delete("apikey/1").await.unwrap();
    assert_eq!(store.kv_get("apikey/1").await.unwrap(), None);
    assert_eq!(store.kv_list().await.unwrap().len(), 1);

    // Job records live in their own table.
    store.jobs_put("job/1", "{}").await.unwrap();
    assert!(store.jobs_list().await.unwrap().contains(&("job/1".to_string(), "{}".to_string())));
    assert_eq!(store.kv_list().await.unwrap().len(), 1);
    store.jobs_delete("job/1").await.unwrap();
    assert!(!store.jobs_list().await.unwrap().iter().any(|(k, _)| k == "job/1"));
    drop_keyspace(&store).await;
}

/// The stores the server uses for security, job and audit records.
#[tokio::test]
async fn record_stores_conformance() {
    let Some(cp) = contact() else {
        eprintln!("KAIROX_TEST_CASSANDRA not set; skipping");
        return;
    };
    let store = Arc::new(CassandraStore::connect(config(cp, "rec")).await.expect("connect"));
    conformance::secret_store(&CassandraSecrets(store.clone())).await;
    conformance::secret_store(&CassandraJobs(store.clone())).await;
    conformance::audit_store(&CassandraAudit::new(store.clone(), 0)).await;
    drop_keyspace(&store).await;
}

/// TLS to Cassandra. Set `KAIROX_TEST_CASSANDRA_CA` to the CA that signed
/// the node certificate. The test certificate names a host, not the IP the
/// driver connects to, so hostname checks must fail and `verify_hostname =
/// false` must succeed.
#[tokio::test]
async fn tls_connection() {
    let (Some(cp), Ok(ca)) = (contact(), std::env::var("KAIROX_TEST_CASSANDRA_CA")) else {
        eprintln!("KAIROX_TEST_CASSANDRA or KAIROX_TEST_CASSANDRA_CA not set; skipping");
        return;
    };
    let tls = |verify_hostname| kairox_storage_cassandra::tls::CassandraTls {
        ca_file: ca.clone().into(),
        cert_file: None,
        key_file: None,
        verify_hostname,
    };
    let mut cfg = config(cp.clone(), "tls");
    cfg.tls = Some(tls(true));
    assert!(CassandraStore::connect(cfg).await.is_err(), "name check must reject a certificate without the IP");

    let mut cfg = config(cp, "tls");
    cfg.tls = Some(tls(false));
    let store = CassandraStore::connect(cfg).await.expect("connect over tls");
    kairox_storage::MetaStore::health(&store).await.unwrap();
    store.kv_put("k", "v").await.unwrap();
    assert_eq!(store.kv_list().await.unwrap(), vec![("k".to_string(), "v".to_string())]);
    drop_keyspace(&store).await;
}

#[tokio::test]
async fn cassandra_lease() {
    use kairox_storage::MetaStore;
    use std::time::Duration;
    let Some(cp) = contact() else { return };
    let store = CassandraStore::connect(config(cp, "lease")).await.expect("connect");
    let ttl = Duration::from_secs(2);
    assert!(store.try_lease("coordinator", "a/1", ttl).await.unwrap());
    assert!(!store.try_lease("coordinator", "b/1", ttl).await.unwrap(), "held by a");
    assert!(store.try_lease("coordinator", "a/1", ttl).await.unwrap(), "a renews");
    assert!(store.try_lease("other", "b/1", ttl).await.unwrap(), "leases are independent");
    tokio::time::sleep(Duration::from_millis(3200)).await;
    assert!(store.try_lease("coordinator", "b/1", ttl).await.unwrap(), "expired lease is free");
    assert!(!store.try_lease("coordinator", "a/1", ttl).await.unwrap());
    drop_keyspace(&store).await;
}

/// Exact per-series deletes (compressing stored data) and the topology view.
#[tokio::test]
async fn cassandra_series_ranges_and_topology() {
    use kairox_core::{Point, Value, WriteBatch};
    use kairox_storage::{MetaStore, PointStore, TagFilter};
    let Some(cp) = contact() else { return };
    let store = CassandraStore::connect(config(cp, "exact")).await.expect("connect");
    let t = |p: &[(&str, &str)]| p.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<kairox_core::Tags>();
    let (a, b) = (t(&[("site", "p1")]), t(&[("site", "p1"), ("line", "2")]));
    let day = 86_400_000i64;
    // Points either side of a row boundary (rows are three weeks wide).
    let base = kairox_storage_cassandra::ROW_WIDTH * 900 - 5 * day;
    let pts: Vec<Point> = (0..10).map(|i| Point::new(base + i * day, Value::Long(i))).collect();
    for tags in [&a, &b] {
        store
            .write(vec![WriteBatch { name: "exact.m".into(), tags: tags.clone(), points: pts.clone() }])
            .await
            .unwrap();
    }
    store
        .delete_series_ranges("exact.m", &a, &[(base + day, base + 3 * day), (base + 4 * day + 1, base + 8 * day)])
        .await
        .unwrap();
    let all = store.scan("exact.m", 0, i64::MAX, &TagFilter::all()).await.unwrap();
    let of = |tags: &kairox_core::Tags| {
        all.iter().find(|s| &s.tags == tags).unwrap().points.iter().map(|p| (p.ts - base) / day).collect::<Vec<_>>()
    };
    assert_eq!(of(&a), vec![0, 4, 9]);
    assert_eq!(of(&b).len(), 10, "a series with more tags is not touched");
    let topo = store.topology().await.unwrap().expect("cassandra has a topology");
    assert!(!topo.nodes.is_empty());
    assert!(topo.keyspaces.iter().any(|k| k.name.contains("_exact_")), "{topo:?}");
    drop_keyspace(&store).await;
}

#[tokio::test]
async fn cassandra_audit_signatures_on_an_older_table() {
    let Some(cp) = contact() else { return };
    let cfg = config(cp, "audit");
    // An audit table made before electronic signatures (no `signature` column).
    let s = scylla_session(&cfg.contact_points).await.expect("session");
    let dc = &cfg.write_datacenter;
    let sks = &cfg.security_keyspace;
    for q in [
        format!("CREATE KEYSPACE {sks} WITH replication = {{'class': 'NetworkTopologyStrategy', '{dc}': 1}}"),
        format!(
            "CREATE TABLE {sks}.audit_log (day bigint, time bigint, id text, actor text, action text, target text, \
             outcome text, detail text, source text, PRIMARY KEY ((day), time, id)) \
             WITH CLUSTERING ORDER BY (time DESC, id ASC)"
        ),
    ] {
        s.query_unpaged(q, &[]).await.expect("old schema");
    }
    s.await_schema_agreement().await.expect("agreement");
    let store = CassandraStore::connect(cfg).await.expect("connect adds the column");
    let row = kairox_storage_cassandra::AuditRow {
        time: 1_700_000_000_000,
        id: "1-0".into(),
        actor: "user:bob".into(),
        action: "metric.delete".into(),
        target: "m".into(),
        outcome: "ok".into(),
        detail: String::new(),
        source: String::new(),
        signature: r#"{"user":"bob","meaning":"Approved"}"#.into(),
    };
    store.audit_append(&row, 0).await.expect("append");
    let unsigned = kairox_storage_cassandra::AuditRow { id: "1-1".into(), signature: String::new(), ..row.clone() };
    store.audit_append(&unsigned, 0).await.expect("append unsigned");
    let day = kairox_storage_cassandra::audit_day(row.time);
    let mut got = store.audit_rows(day, 0, i64::MAX).await.expect("rows");
    got.sort_by(|a, b| a.id.cmp(&b.id));
    assert_eq!(got, vec![row.clone(), unsigned.clone()]);
    // A change recorded before it runs (`security.audit_required`): its
    // result, with the same time and id, replaces the pending row.
    let pending = kairox_storage_cassandra::AuditRow { id: "1-2".into(), outcome: "pending".into(), ..row.clone() };
    store.audit_append(&pending, 0).await.expect("append pending");
    let done = kairox_storage_cassandra::AuditRow { outcome: "ok".into(), ..pending.clone() };
    store.audit_append(&done, 0).await.expect("append result");
    let mut got = store.audit_rows(day, 0, i64::MAX).await.expect("rows");
    got.sort_by(|a, b| a.id.cmp(&b.id));
    assert_eq!(got, vec![row, unsigned, done]);
    drop_keyspace(&store).await;
}
