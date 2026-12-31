//! Connector gRPC API end to end: the SDK client against the endpoint on an
//! ephemeral port, with the in-memory store behind it.

use async_trait::async_trait;
use kairox_api::connector::{ConnectorOptions, ConnectorService, serve};
use kairox_api::{Api, Limits};
use kairox_auth::{AccessMode, Permission, Security};
use kairox_connector_sdk::{Client, ClientConfig, Error, Health, Quality, Sample, Value};
use kairox_core::{Point, Result, Tags, Timestamp, WriteBatch};
use kairox_storage::memory::MemoryStore;
use kairox_storage::{MetaStore, PointStore, SeriesData, SeriesIndex, ServiceKeyStore, Storage, TagFilter};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::Duration;

struct Node {
    api: Arc<Api>,
    security: Arc<Security>,
    url: String,
    _stop: tokio::sync::oneshot::Sender<()>,
}

async fn start(store: Arc<dyn Storage>, mode: AccessMode, tls: Option<(Vec<u8>, Vec<u8>)>) -> Node {
    let api = Api::new(store, Limits::default());
    let security = Arc::new(Security::in_memory(mode));
    let svc = ConnectorService::new(api.clone(), security.clone(), ConnectorOptions { max_batch_points: 1000 });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (stop, rx) = tokio::sync::oneshot::channel::<()>();
    let scheme = if tls.is_some() { "https://127.0.0.1" } else { "http://127.0.0.1" };
    tokio::spawn(serve(svc, listener, tls, async move {
        let _ = rx.await;
    }));
    Node { api, security, url: format!("{scheme}:{port}"), _stop: stop }
}

fn cfg(node: &Node) -> ClientConfig {
    ClientConfig::new(node.url.clone(), "test-connector")
        .connector_version("1.2.3")
        .instance_id("bench-1")
        .flush_interval(Duration::from_millis(50))
        .retry(Duration::from_millis(20), Duration::from_millis(200))
}

async fn scan(store: &MemoryStore, metric: &str) -> Vec<SeriesData> {
    let mut s = store.scan(metric, 0, i64::MAX, &TagFilter::all()).await.unwrap();
    s.sort_by(|a, b| a.tags.cmp(&b.tags));
    s
}

#[tokio::test]
async fn points_reach_storage() {
    let store = Arc::new(MemoryStore::new());
    let node = start(store.clone(), AccessMode::Passwordless, None).await;
    let client = Client::connect(cfg(&node).settings_schema(r#"{"type":"object"}"#)).await.unwrap();
    for i in 0..250 {
        client.send(Sample::new("plant.temp", 1000 + i, Value::Double(i as f64 / 2.0)).tag("line", "a")).await.unwrap();
    }
    client.send(Sample::new("plant.temp", 5000, Value::Long(7)).tag("line", "b").quality(Quality::Bad)).await.unwrap();
    client.flush().await.unwrap();

    let s = scan(&store, "plant.temp").await;
    assert_eq!(s.len(), 2);
    assert_eq!(s[0].points.len(), 250);
    assert_eq!(s[0].points[3], Point::new(1003, Value::Double(1.5)));
    assert_eq!(s[1].points, vec![Point::with_quality(5000, Value::Long(7), Quality::Bad)]);
    assert_eq!(client.stats().points_acked, 251);

    let h = client.report_health(&Health { healthy: true, message: "2 lines".into(), samples_per_second: 4.0 }).await;
    assert!(h.unwrap().node_healthy);
    let list = node.api.connectors().list();
    assert_eq!(list.len(), 1);
    let c = &list[0];
    assert_eq!((c.name.as_str(), c.version.as_str(), c.instance_id.as_str()), ("test-connector", "1.2.3", "bench-1"));
    assert_eq!((c.points, c.message.as_str(), c.principal.as_str()), (251, "2 lines", "anonymous"));
    assert_eq!(c.settings_schema, r#"{"type":"object"}"#);
    assert_eq!(node.api.metrics().points_received.load(Relaxed), 251, "same counters as REST ingest");

    let stats = client.close().await.unwrap();
    assert_eq!((stats.points_acked, stats.points_rejected), (251, 0));
}

#[tokio::test]
async fn invalid_batches_are_rejected_not_retried() {
    let store = Arc::new(MemoryStore::new());
    let node = start(store.clone(), AccessMode::Passwordless, None).await;
    let client = Client::connect(cfg(&node)).await.unwrap();
    // No tag: KairosDB rules reject the whole batch.
    client.send(Sample::new("no.tags", 1, Value::Long(1))).await.unwrap();
    client.flush().await.unwrap();
    client.send(Sample::new("nan", 1, Value::Double(f64::NAN)).tag("h", "a")).await.unwrap();
    client.flush().await.unwrap();
    let st = client.stats();
    assert_eq!((st.points_acked, st.points_rejected, st.batches_retried), (0, 2, 0));
    assert!(client.last_error().unwrap().contains("NaN"));
    assert!(scan(&store, "no.tags").await.is_empty());
    assert_eq!(node.api.connectors().batches_rejected.load(Relaxed), 2);
}

#[tokio::test]
async fn arrays_and_type_locks() {
    use kairox_connector_sdk::Array;
    let store = Arc::new(MemoryStore::new());
    let node = start(store.clone(), AccessMode::Passwordless, None).await;
    node.api.type_locks().apply("temp", Some(kairox_core::DataType::Number));
    let client = Client::connect(cfg(&node)).await.unwrap();
    let waveform = Value::Array(Array::Double(vec![0.5, 1.0]).into());
    client.send(Sample::new("waveform", 1, waveform.clone()).tag("h", "a")).await.unwrap();
    client.flush().await.unwrap();
    assert_eq!(scan(&store, "waveform").await[0].points, vec![Point::new(1, waveform)]);
    // One batch: the good value is stored, the wrong one refused.
    client.send(Sample::new("temp", 1, Value::Long(5)).tag("h", "a")).await.unwrap();
    client.send(Sample::new("temp", 2, Value::Text("ERROR".into())).tag("h", "a")).await.unwrap();
    client.flush().await.unwrap();
    assert_eq!(scan(&store, "temp").await[0].points, vec![Point::new(1, Value::Long(5))]);
    let e = client.last_error().unwrap();
    assert!(e.contains(r#"locked to number: the string "ERROR" at 2 was refused"#), "{e}");
}

#[tokio::test]
async fn api_keys_are_required_in_authenticated_mode() {
    let store = Arc::new(MemoryStore::new());
    let node = start(store.clone(), AccessMode::Authenticated, None).await;
    let (_, read_key) = node.security.create_key("dashboards", Permission::Read, vec![]).await.unwrap();
    let (writer, write_key) = node.security.create_key("opcua", Permission::Write, vec![]).await.unwrap();

    let code = |r: std::result::Result<Client, Error>| match r {
        Err(Error::Status(s)) => s.code(),
        Err(e) => panic!("unexpected error {e}"),
        Ok(_) => panic!("connected"),
    };
    assert_eq!(code(Client::connect(cfg(&node)).await), tonic::Code::Unauthenticated);
    assert_eq!(code(Client::connect(cfg(&node).api_key(Some("kx_wrong".into()))).await), tonic::Code::Unauthenticated);
    assert_eq!(code(Client::connect(cfg(&node).api_key(Some(read_key))).await), tonic::Code::PermissionDenied);

    let client = Client::connect(cfg(&node).api_key(Some(write_key))).await.unwrap();
    client.send(Sample::new("m", 1, Value::Long(1)).tag("h", "a")).await.unwrap();
    client.flush().await.unwrap();
    assert_eq!(scan(&store, "m").await.len(), 1);
    assert_eq!(node.api.connectors().list()[0].principal, writer.id);
}

#[tokio::test]
async fn states_server_time_and_metric_scopes() {
    let store = Arc::new(MemoryStore::new());
    let node = start(store.clone(), AccessMode::Authenticated, None).await;
    let (_, key) = node.security.create_key("line-a", Permission::Write, vec!["line_a.*".into()]).await.unwrap();
    let client = Client::connect(cfg(&node).api_key(Some(key))).await.unwrap();
    client.send(Sample::new("line_a.state", 10, Value::text("RUNNING")).tag("h", "a").server_time(15)).await.unwrap();
    client.send(Sample::new("line_a.on", 10, Value::Bool(true)).tag("h", "a")).await.unwrap();
    client.flush().await.unwrap();
    let st = scan(&store, "line_a.state").await;
    assert_eq!(st[0].points, vec![Point::new(10, Value::text("RUNNING")).at_server(Some(15))]);
    assert_eq!(scan(&store, "line_a.on").await[0].points, vec![Point::new(10, Value::Bool(true))]);

    // Outside the key's metrics, and KairoX's own metrics: rejected, not retried.
    client.send(Sample::new("line_b.state", 10, Value::Long(1)).tag("h", "a")).await.unwrap();
    client.flush().await.unwrap();
    assert!(client.last_error().unwrap().contains("line_b.state"), "{:?}", client.last_error());
    client.send(Sample::new("_kairox.annotations", 10, Value::Long(1)).tag("h", "a")).await.unwrap();
    client.flush().await.unwrap();
    assert!(client.last_error().unwrap().contains("_kairox."), "{:?}", client.last_error());
    let st = client.stats();
    assert_eq!((st.points_acked, st.points_rejected, st.batches_retried), (2, 2, 0));
    assert!(scan(&store, "line_b.state").await.is_empty());
}

/// A store that is unavailable for its first `fail` writes, like a full WAL.
struct Flaky {
    inner: MemoryStore,
    fail: AtomicUsize,
}

#[async_trait]
impl SeriesIndex for Flaky {
    async fn metric_names(&self) -> Result<Vec<String>> {
        self.inner.metric_names().await
    }
    async fn tag_names(&self) -> Result<Vec<String>> {
        self.inner.tag_names().await
    }
    async fn tag_values(&self) -> Result<Vec<String>> {
        self.inner.tag_values().await
    }
    async fn series(&self, m: &str, f: &TagFilter, s: Timestamp, e: Timestamp) -> Result<Vec<Tags>> {
        self.inner.series(m, f, s, e).await
    }
}

#[async_trait]
impl PointStore for Flaky {
    async fn write(&self, b: Vec<WriteBatch>) -> Result<()> {
        if self.fail.try_update(Relaxed, Relaxed, |n| n.checked_sub(1)).is_ok() {
            return Err(kairox_core::Error::Unavailable("wal full".into()));
        }
        self.inner.write(b).await
    }
    async fn scan(&self, m: &str, s: Timestamp, e: Timestamp, f: &TagFilter) -> Result<Vec<SeriesData>> {
        self.inner.scan(m, s, e, f).await
    }
    async fn delete_range(&self, m: &str, s: Timestamp, e: Timestamp, f: &TagFilter) -> Result<()> {
        self.inner.delete_range(m, s, e, f).await
    }
    async fn delete_metric(&self, m: &str) -> Result<()> {
        self.inner.delete_metric(m).await
    }
}

#[async_trait]
impl MetaStore for Flaky {
    async fn health(&self) -> Result<()> {
        Ok(())
    }
}

impl ServiceKeyStore for Flaky {}

#[tokio::test]
async fn unavailable_storage_means_retry() {
    let store = Arc::new(Flaky { inner: MemoryStore::new(), fail: AtomicUsize::new(3) });
    let node = start(store.clone(), AccessMode::Passwordless, None).await;
    let client = Client::connect(cfg(&node)).await.unwrap();
    for i in 0..10 {
        client.send(Sample::new("m", i, Value::Long(i)).tag("h", "a")).await.unwrap();
    }
    tokio::time::timeout(Duration::from_secs(10), client.flush()).await.expect("flushed after retries").unwrap();
    let st = client.stats();
    assert_eq!(st.points_acked, 10);
    assert!(st.batches_retried >= 3, "{st:?}");
    assert_eq!(store.inner.scan("m", 0, 100, &TagFilter::all()).await.unwrap()[0].points.len(), 10);
    assert_eq!(node.api.connectors().batches_retry.load(Relaxed), 3);
}

#[tokio::test]
async fn reconnects_when_the_node_comes_back() {
    let store = Arc::new(MemoryStore::new());
    let node = start(store.clone(), AccessMode::Passwordless, None).await;
    let client = Client::connect(cfg(&node)).await.unwrap();
    client.send(Sample::new("m", 1, Value::Long(1)).tag("h", "a")).await.unwrap();
    client.flush().await.unwrap();

    // Stop the node, queue a point while it is down, start it again on the same port.
    let url = node.url.clone();
    drop(node);
    tokio::time::sleep(Duration::from_millis(200)).await;
    client.send(Sample::new("m", 2, Value::Long(2)).tag("h", "a")).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let addr = url.trim_start_matches("http://").to_string();
    let api = Api::new(store.clone(), Limits::default());
    let security = Arc::new(Security::in_memory(AccessMode::Passwordless));
    let svc = ConnectorService::new(api.clone(), security, ConnectorOptions::default());
    let listener = tokio::net::TcpListener::bind(&addr).await.unwrap();
    tokio::spawn(serve(svc, listener, None, std::future::pending()));

    tokio::time::timeout(Duration::from_secs(15), client.flush()).await.expect("flushed after reconnect").unwrap();
    assert_eq!(scan(&store, "m").await[0].points.len(), 2);
    assert!(client.stats().reconnects >= 1);
    assert_eq!(api.connectors().list().len(), 1, "the client handshakes again");
}

#[tokio::test]
async fn grpc_over_tls() {
    kairox_api::tls::install_default_provider();
    let mut ca_params = rcgen::CertificateParams::new(Vec::<String>::new()).unwrap();
    ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    let ca_key = rcgen::KeyPair::generate().unwrap();
    let ca = ca_params.self_signed(&ca_key).unwrap();
    let issuer = rcgen::Issuer::new(ca_params, ca_key);
    let leaf_key = rcgen::KeyPair::generate().unwrap();
    let leaf = rcgen::CertificateParams::new(vec!["localhost".to_string(), "127.0.0.1".to_string()])
        .unwrap()
        .signed_by(&leaf_key, &issuer)
        .unwrap();

    let store = Arc::new(MemoryStore::new());
    let tls = Some((leaf.pem().into_bytes(), leaf_key.serialize_pem().into_bytes()));
    let node = start(store.clone(), AccessMode::Passwordless, tls).await;

    let client = Client::connect(cfg(&node).ca_cert_pem(ca.pem())).await.unwrap();
    client.send(Sample::new("m", 1, Value::Long(1)).tag("h", "a")).await.unwrap();
    client.flush().await.unwrap();
    assert_eq!(scan(&store, "m").await.len(), 1);

    let plain = Client::connect(ClientConfig::new(node.url.replace("https://", "http://"), "t")).await;
    assert!(plain.is_err(), "plain gRPC to a TLS listener fails");
    client.send(Sample::new("m", 2, Value::Long(2)).tag("h", "a")).await.unwrap();
    client.flush().await.unwrap();
    assert_eq!(client.stats().points_acked, 2, "the listener survives a bad handshake");
}
