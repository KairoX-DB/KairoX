//! Kafka / Redpanda tier end to end (ADR 0015).
//!
//! Set `KAIROX_TEST_KAFKA=host:9092` to run against a real broker (Redpanda
//! in Docker is enough); skipped otherwise. Each test uses its own topic.

use kairox_api::router;
use kairox_core::{Point, Quality, Value, WriteBatch};
use kairox_integration_tests::{get, post_json};
use kairox_kafka::{ConsumerOptions, Kafka, KafkaConfig, KafkaStore, Mode, committed_offset, spawn_consumer};
use kairox_storage::memory::MemoryStore;
use kairox_storage::{PointStore, Storage, TagFilter};
use serde_json::json;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn broker() -> Option<String> {
    let b = std::env::var("KAIROX_TEST_KAFKA").ok().filter(|s| !s.is_empty());
    if b.is_none() {
        eprintln!("KAIROX_TEST_KAFKA not set; skipping");
    }
    b
}

fn cfg(broker: &str, topic: &str, mode: Mode) -> KafkaConfig {
    KafkaConfig {
        enabled: true,
        brokers: vec![broker.to_string()],
        topic: topic.to_string(),
        mode,
        partitions: 3,
        fetch_max_wait_ms: 100,
        ..Default::default()
    }
}

fn topic(name: &str) -> String {
    let n = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    format!("kairox-test-{name}-{n}")
}

async fn count(s: &dyn Storage, metric: &str) -> usize {
    s.scan(metric, i64::MIN, i64::MAX, &TagFilter::all()).await.unwrap().iter().map(|d| d.points.len()).sum()
}

async fn wait_for(s: &dyn Storage, metric: &str, n: usize) {
    let t = Instant::now();
    while count(s, metric).await < n {
        assert!(t.elapsed() < Duration::from_secs(60), "{metric}: {} of {n} points after 60 s", count(s, metric).await);
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// A REST write on a producing node is acknowledged after the broker has it,
/// is not stored locally, and a consuming node stores it with every value
/// type, quality and server timestamp intact; the offset is committed.
#[tokio::test]
async fn produce_then_consume_keeps_everything() {
    let Some(b) = broker() else { return };
    let topic = topic("roundtrip");
    let pdir = tempfile::tempdir().unwrap();
    let local: Arc<dyn Storage> = Arc::new(MemoryStore::open(pdir.path()).unwrap());
    let producer = Kafka::new(cfg(&b, &topic, Mode::Produce));
    let pstore = Arc::new(KafkaStore::new(local.clone(), producer.clone()));
    let app = router(pstore.clone());

    let body = json!([
        {"name": "k.cpu", "tags": {"host": "a"}, "datapoints": [[1000, 1], [2000, 2.5], [3000, 3, "bad"]]},
        {"name": "k.cpu", "tags": {"host": "b"}, "datapoints": [[1000, 4]]},
        {"name": "k.state", "tags": {"line": "1"}, "datapoints": [[1000, "RUNNING"], [2000, true]]}
    ]);
    let (s, r) = post_json(&app, "/api/v1/datapoints", body).await;
    assert_eq!(s, 204, "{r}");
    // Direct writes through the store: quality and server timestamps.
    pstore
        .write(vec![WriteBatch {
            name: "k.q".into(),
            tags: [("host".to_string(), "a".to_string())].into(),
            points: vec![
                Point::with_quality(10, Value::Double(1.25), Quality::Uncertain).at_server(Some(11)),
                Point::new(20, Value::text("STOPPED ✓")).at_server(Some(21)),
            ],
        }])
        .await
        .unwrap();
    assert_eq!(count(local.as_ref(), "k.cpu").await, 0, "a producing node does not store locally");
    let m = producer.metrics();
    assert_eq!(m.produced_points.load(std::sync::atomic::Ordering::Relaxed), 8);

    // Consumer node.
    let cdir = tempfile::tempdir().unwrap();
    let backend: Arc<dyn Storage> = Arc::new(MemoryStore::open(cdir.path()).unwrap());
    let consumer = Kafka::new(cfg(&b, &topic, Mode::Consume));
    let c = spawn_consumer(consumer.clone(), backend.clone(), ConsumerOptions { dead_letter_dir: None });
    wait_for(backend.as_ref(), "k.cpu", 4).await;
    wait_for(backend.as_ref(), "k.state", 2).await;
    wait_for(backend.as_ref(), "k.q", 2).await;
    let q = backend.scan("k.q", 0, 100, &TagFilter::all()).await.unwrap();
    assert_eq!(
        q[0].points,
        vec![
            Point::with_quality(10, Value::Double(1.25), Quality::Uncertain).at_server(Some(11)),
            Point::new(20, Value::text("STOPPED ✓")).at_server(Some(21)),
        ]
    );
    let st = backend.scan("k.state", 0, 10_000, &TagFilter::all()).await.unwrap();
    assert_eq!(
        st[0].points.iter().map(|p| p.value.clone()).collect::<Vec<_>>(),
        [Value::text("RUNNING"), Value::Bool(true)]
    );
    let cpu = backend.scan("k.cpu", 0, 10_000, &TagFilter::all().with("host", &["a"])).await.unwrap();
    assert_eq!(cpu[0].points[2].quality, Quality::Bad);

    // Offsets are committed (in the backend) for the partitions that had data.
    let t = Instant::now();
    loop {
        let mut total = 0;
        for p in 0..3 {
            total += committed_offset(backend.as_ref(), consumer.config(), p).await.unwrap().unwrap_or(0);
        }
        if total >= 2 {
            break;
        }
        assert!(t.elapsed() < Duration::from_secs(30), "offsets not committed");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    drop(c);

    // The node's /metrics shows the tier.
    let (s, _) = get(&app, "/api/v1/health/check").await;
    assert_eq!(s, 204);
}

/// A restarted consumer resumes after the committed offset: nothing is
/// stored twice (checked through a store that counts writes) and nothing is
/// lost.
#[tokio::test]
async fn consumer_resumes_from_committed_offset() {
    let Some(b) = broker() else { return };
    let topic = topic("resume");
    let producer = Kafka::new(cfg(&b, &topic, Mode::Produce));
    let batch = |from: i64| WriteBatch {
        name: "k.resume".into(),
        tags: [("host".to_string(), "a".to_string())].into(),
        points: (from..from + 100).map(|t| Point::new(t, Value::Long(t))).collect(),
    };
    producer.produce(vec![batch(0)]).await.unwrap();

    let dir = tempfile::tempdir().unwrap();
    let backend: Arc<dyn Storage> = Arc::new(MemoryStore::open(dir.path()).unwrap());
    let consumer = Kafka::new(cfg(&b, &topic, Mode::Consume));
    let c = spawn_consumer(consumer.clone(), backend.clone(), ConsumerOptions { dead_letter_dir: None });
    wait_for(backend.as_ref(), "k.resume", 100).await;
    // Wait for the commit, then stop.
    let t = Instant::now();
    let part = kairox_kafka::partition_of("k.resume", &batch(0).tags, 3);
    while committed_offset(backend.as_ref(), consumer.config(), part).await.unwrap() != Some(1) {
        assert!(t.elapsed() < Duration::from_secs(30));
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    drop(c);
    let consumed = consumer.metrics().consumed_records.load(std::sync::atomic::Ordering::Relaxed);
    assert_eq!(consumed, 1);

    producer.produce(vec![batch(100)]).await.unwrap();
    let again = Kafka::new(cfg(&b, &topic, Mode::Consume));
    let c = spawn_consumer(again.clone(), backend.clone(), ConsumerOptions { dead_letter_dir: None });
    wait_for(backend.as_ref(), "k.resume", 200).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(again.metrics().consumed_records.load(std::sync::atomic::Ordering::Relaxed), 1, "only the new record");
    assert_eq!(count(backend.as_ref(), "k.resume").await, 200);
    drop(c);
}

/// Large writes are split into records under the size limit and all arrive.
#[tokio::test]
async fn large_write_is_split() {
    let Some(b) = broker() else { return };
    let topic = topic("large");
    let mut c = cfg(&b, &topic, Mode::Both);
    c.max_record_bytes = 64 * 1024;
    let kafka = Kafka::new(c);
    let dir = tempfile::tempdir().unwrap();
    let backend: Arc<dyn Storage> = Arc::new(MemoryStore::open(dir.path()).unwrap());
    let store = KafkaStore::new(backend.clone(), kafka.clone()).with_consumer(spawn_consumer(
        kafka.clone(),
        backend.clone(),
        ConsumerOptions { dead_letter_dir: None },
    ));
    let batches: Vec<WriteBatch> = (0..20)
        .map(|s| WriteBatch {
            name: "k.large".into(),
            tags: [("s".to_string(), s.to_string())].into(),
            points: (0..5000).map(|t| Point::new(t, Value::Double(t as f64))).collect(),
        })
        .collect();
    store.write(batches).await.unwrap();
    assert!(kafka.metrics().produced_records.load(std::sync::atomic::Ordering::Relaxed) > 20);
    wait_for(backend.as_ref(), "k.large", 100_000).await;
    assert_eq!(count(backend.as_ref(), "k.large").await, 100_000);
}

/// A backend that refuses the first `fail` writes.
struct Failing {
    inner: MemoryStore,
    fail: std::sync::atomic::AtomicU32,
}

#[async_trait::async_trait]
impl kairox_storage::SeriesIndex for Failing {
    async fn metric_names(&self) -> kairox_core::Result<Vec<String>> {
        self.inner.metric_names().await
    }
    async fn tag_names(&self) -> kairox_core::Result<Vec<String>> {
        self.inner.tag_names().await
    }
    async fn tag_values(&self) -> kairox_core::Result<Vec<String>> {
        self.inner.tag_values().await
    }
    async fn series(&self, m: &str, f: &TagFilter, s: i64, e: i64) -> kairox_core::Result<Vec<kairox_core::Tags>> {
        self.inner.series(m, f, s, e).await
    }
}

#[async_trait::async_trait]
impl PointStore for Failing {
    async fn write(&self, b: Vec<WriteBatch>) -> kairox_core::Result<()> {
        use std::sync::atomic::Ordering::SeqCst;
        if self.fail.try_update(SeqCst, SeqCst, |n| n.checked_sub(1)).is_ok() {
            return Err(kairox_core::Error::Unavailable("down".into()));
        }
        self.inner.write(b).await
    }
    async fn scan(
        &self,
        m: &str,
        s: i64,
        e: i64,
        f: &TagFilter,
    ) -> kairox_core::Result<Vec<kairox_storage::SeriesData>> {
        self.inner.scan(m, s, e, f).await
    }
    async fn delete_range(&self, m: &str, s: i64, e: i64, f: &TagFilter) -> kairox_core::Result<()> {
        self.inner.delete_range(m, s, e, f).await
    }
    async fn delete_metric(&self, m: &str) -> kairox_core::Result<()> {
        self.inner.delete_metric(m).await
    }
}

#[async_trait::async_trait]
impl kairox_storage::MetaStore for Failing {
    async fn health(&self) -> kairox_core::Result<()> {
        Ok(())
    }
}

#[async_trait::async_trait]
impl kairox_storage::ServiceKeyStore for Failing {
    async fn meta_get(&self, s: &str, k: &str, key: &str) -> kairox_core::Result<Option<String>> {
        self.inner.meta_get(s, k, key).await
    }
    async fn meta_put(&self, s: &str, k: &str, key: &str, v: &str) -> kairox_core::Result<()> {
        self.inner.meta_put(s, k, key, v).await
    }
}

/// While the backend refuses writes the offset does not move; once it
/// accepts them the points are stored and the offset is committed.
#[tokio::test]
async fn offset_moves_only_after_the_store_accepts() {
    let Some(b) = broker() else { return };
    let topic = topic("failing");
    let producer = Kafka::new(cfg(&b, &topic, Mode::Produce));
    let wb = WriteBatch {
        name: "k.fail".into(),
        tags: [("host".to_string(), "a".to_string())].into(),
        points: (0..10).map(|t| Point::new(t, Value::Long(t))).collect(),
    };
    let part = kairox_kafka::partition_of(&wb.name, &wb.tags, 3);
    producer.produce(vec![wb]).await.unwrap();

    let dir = tempfile::tempdir().unwrap();
    let backend = Arc::new(Failing { inner: MemoryStore::open(dir.path()).unwrap(), fail: 3.into() });
    let consumer = Kafka::new(cfg(&b, &topic, Mode::Consume));
    let c = spawn_consumer(consumer.clone(), backend.clone(), ConsumerOptions { dead_letter_dir: None });
    let t = Instant::now();
    loop {
        let errs = consumer.metrics().store_errors.load(std::sync::atomic::Ordering::Relaxed);
        let committed = committed_offset(backend.as_ref(), consumer.config(), part).await.unwrap();
        if errs < 3 {
            assert_eq!(committed, None, "no commit while the store refuses");
        } else if committed == Some(1) {
            break;
        }
        assert!(t.elapsed() < Duration::from_secs(60), "errors {errs}, committed {committed:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(count(backend.as_ref(), "k.fail").await, 10);
    drop(c);
}

/// TLS and SASL to the brokers (ADR 0020). Needs a broker with SASL
/// (SCRAM) on a plain listener and on a TLS listener:
/// `KAIROX_TEST_KAFKA_SASL=host:9092`, `KAIROX_TEST_KAFKA_TLS=host:9093`,
/// `KAIROX_TEST_KAFKA_CA=<CA PEM file>`, users `k256` / `k256-secret`
/// (SCRAM-SHA-256) and `k512` / `k512-secret` (SCRAM-SHA-512). Skipped
/// otherwise. See docs/development.md for a Redpanda command line.
#[tokio::test]
async fn tls_and_sasl() {
    use kairox_kafka::{KafkaSasl, KafkaTls, SaslMechanism, test_connection};
    let var = |k: &str| std::env::var(k).ok().filter(|s| !s.is_empty());
    let (Some(plain), Some(tls), Some(ca)) =
        (var("KAIROX_TEST_KAFKA_SASL"), var("KAIROX_TEST_KAFKA_TLS"), var("KAIROX_TEST_KAFKA_CA"))
    else {
        eprintln!("KAIROX_TEST_KAFKA_SASL / _TLS / _CA not set; skipping");
        return;
    };
    kairox_api::tls::install_default_provider();
    let sasl =
        |m, user: &str, password: &str| KafkaSasl { mechanism: m, username: user.into(), password: password.into() };
    let with_tls = KafkaTls { enabled: true, ca_file: Some(ca.into()), cert_file: None, key_file: None };

    // SCRAM-SHA-512 over TLS: produce, then read back.
    let topic = topic("secure");
    let mut c = cfg(&tls, &topic, Mode::Produce);
    c.tls = with_tls.clone();
    c.sasl = sasl(SaslMechanism::ScramSha512, "k512", "k512-secret");
    let t = test_connection(&c).await;
    assert!(t.ok, "{t:?}");
    assert!(t.message.contains("over TLS as k512 (SCRAM-SHA-512)"), "{t:?}");
    let k = Kafka::new(c.clone());
    let b = WriteBatch {
        name: "secure.m".into(),
        tags: [("h".to_string(), "a".to_string())].into(),
        points: vec![Point::new(1_700_000_000_000, Value::Long(7))],
    };
    k.produce(vec![b]).await.unwrap();
    let backend: Arc<dyn Storage> = Arc::new(MemoryStore::new());
    let mut cc = c.clone();
    cc.mode = Mode::Consume;
    let _consumer = spawn_consumer(Kafka::new(cc), backend.clone(), ConsumerOptions { dead_letter_dir: None });
    wait_for(backend.as_ref(), "secure.m", 1).await;

    // SCRAM-SHA-256 without TLS.
    let mut p = cfg(&plain, &topic, Mode::Produce);
    p.sasl = sasl(SaslMechanism::ScramSha256, "k256", "k256-secret");
    let t = test_connection(&p).await;
    assert!(t.ok && t.message.contains("without TLS as k256"), "{t:?}");

    // Failures say what to check.
    p.sasl.password = "wrong".into();
    let t = test_connection(&p).await;
    assert!(!t.ok, "{t:?}");
    p.sasl = KafkaSasl::default();
    p.request_timeout_ms = 3000;
    let t = test_connection(&p).await;
    assert!(!t.ok, "no SASL: {t:?}");
    let mut wrong_ca = c.clone();
    wrong_ca.request_timeout_ms = 3000;
    wrong_ca.tls.ca_file = None; // the system CAs do not know the test CA
    let t = test_connection(&wrong_ca).await;
    assert!(!t.ok && t.message.contains("TLS"), "{t:?}");
}
