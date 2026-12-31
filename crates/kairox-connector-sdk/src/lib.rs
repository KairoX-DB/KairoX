//! Client SDK for KairoX connectors (ADR 0004).
//!
//! Protocol support beyond REST (OPC UA, MQTT / Sparkplug B, OTLP, Modbus,
//! ...) ships as separate connectors with their own release cycle. A
//! connector is a separate process that talks to a KairoX node over the
//! versioned gRPC API in `proto/kairox/connector/v1/connector.proto`,
//! authenticates with an API key and is limited by the node's access rules
//! like any other client.
//!
//! The SDK does the plumbing: handshake, batching, one streaming `Write`
//! call with per-batch acks, backpressure, and retries with reconnect when
//! the node or the network goes away.
//!
//! ```no_run
//! use kairox_connector_sdk::{Client, ClientConfig, Sample, Value};
//!
//! # async fn run() -> Result<(), kairox_connector_sdk::Error> {
//! let cfg = ClientConfig::new("http://127.0.0.1:8090", "my-connector")
//!     .api_key(std::env::var("KAIROX_API_KEY").ok());
//! let client = Client::connect(cfg).await?;
//! client.send(Sample::new("boiler.temperature", 1_700_000_000_000, Value::Double(81.5)).tag("site", "north")).await?;
//! client.close().await?;
//! # Ok(()) }
//! ```
//!
//! [`Client::send`] waits when the SDK already holds
//! [`ClientConfig::buffer_points`] unacknowledged points, so a connector
//! slows down instead of running out of memory while the node is down.

mod array;

pub mod proto {
    //! Code generated from `kairox/connector/v1/connector.proto`: messages,
    //! the client ([`connector_client`]) and the server trait
    //! ([`connector_server`]).
    #![allow(clippy::all, missing_docs)]
    tonic::include_proto!("kairox.connector.v1");
}

pub use kairox_core::{Array, Quality, Tags, Timestamp, Value};

use proto::connector_client::ConnectorClient;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;
use tokio_stream::wrappers::ReceiverStream;
use tonic::metadata::{AsciiMetadataValue, MetadataValue};
use tonic::service::interceptor::InterceptedService;
use tonic::transport::{Certificate, Channel, ClientTlsConfig, Endpoint};

/// Version of the connector API this SDK speaks.
pub const API_VERSION: &str = "v1";

/// Metadata header that carries the session id on `Write` calls.
pub const SESSION_HEADER: &str = "x-kairox-session";

/// One value as a connector delivers it: with quality and both timestamps.
#[derive(Debug, Clone, PartialEq)]
pub struct Sample {
    pub metric: String,
    /// At least one tag, as in KairosDB.
    pub tags: Tags,
    /// Device (source) time, ms since the Unix epoch.
    pub source_time: Timestamp,
    /// Arrival time at the connector; `None` means "use the node's clock".
    /// Sent along but not stored yet (source and server timestamps, phase 2).
    pub server_time: Option<Timestamp>,
    pub value: Value,
    pub quality: Quality,
}

impl Sample {
    /// A good-quality sample without tags; add at least one with [`Sample::tag`].
    pub fn new(metric: impl Into<String>, source_time: Timestamp, value: Value) -> Sample {
        Sample {
            metric: metric.into(),
            tags: Tags::new(),
            source_time,
            server_time: None,
            value,
            quality: Quality::Good,
        }
    }

    pub fn tag(mut self, name: impl Into<String>, value: impl Into<String>) -> Sample {
        self.tags.insert(name.into(), value.into());
        self
    }

    pub fn quality(mut self, q: Quality) -> Sample {
        self.quality = q;
        self
    }

    pub fn server_time(mut self, ts: Timestamp) -> Sample {
        self.server_time = Some(ts);
        self
    }

    fn point(&self) -> proto::Point {
        proto::Point {
            timestamp_ms: self.source_time,
            value: Some(match &self.value {
                Value::Long(v) => proto::point::Value::LongValue(*v),
                Value::Double(v) => proto::point::Value::DoubleValue(*v),
                Value::Bool(v) => proto::point::Value::BoolValue(*v),
                Value::Text(v) => proto::point::Value::StringValue(v.to_string()),
                Value::Array(v) => proto::point::Value::ArrayValue(v.as_ref().into()),
            }),
            quality: match self.quality {
                Quality::Good => proto::Quality::Good,
                Quality::Uncertain => proto::Quality::Uncertain,
                Quality::Bad => proto::Quality::Bad,
            } as i32,
            server_time_ms: self.server_time,
        }
    }
}

/// Health a connector reports to the node, shown on the Connectors page.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Health {
    pub healthy: bool,
    pub message: String,
    pub samples_per_second: f64,
}

/// Where and how to connect. Build with [`ClientConfig::new`] and the
/// setters; the defaults suit most connectors.
#[derive(Debug, Clone)]
pub struct ClientConfig {
    /// `http://host:port`, or `https://host:port` when the node's connector
    /// listener has TLS.
    pub endpoint: String,
    /// API key with write permission (`kx_...`). `None` works only in the
    /// passwordless and mixed access modes.
    pub api_key: Option<String>,
    /// Stable connector type, e.g. `opcua`.
    pub connector_name: String,
    pub connector_version: String,
    /// Distinguishes several copies of one connector. Default: host name.
    pub instance_id: String,
    /// JSON schema of the connector's settings, rendered by the UI.
    pub settings_schema: String,
    /// PEM CA certificate to trust for `https` (else the system roots).
    pub ca_cert_pem: Option<Vec<u8>>,
    /// Points per batch (the node may lower it). Default 5,000.
    pub max_batch_points: usize,
    /// A partly filled batch is sent after this long. Default 1 s.
    pub flush_interval: Duration,
    /// Unacknowledged points the SDK holds before [`Client::send`] waits.
    /// Default 200,000.
    pub buffer_points: usize,
    /// First wait before a retry or reconnect; doubles up to `retry_max`.
    pub retry_initial: Duration,
    pub retry_max: Duration,
    pub connect_timeout: Duration,
}

impl ClientConfig {
    pub fn new(endpoint: impl Into<String>, connector_name: impl Into<String>) -> ClientConfig {
        let host = std::env::var("HOSTNAME").or_else(|_| std::env::var("COMPUTERNAME")).unwrap_or_default();
        ClientConfig {
            endpoint: endpoint.into(),
            api_key: None,
            connector_name: connector_name.into(),
            connector_version: String::new(),
            instance_id: host,
            settings_schema: String::new(),
            ca_cert_pem: None,
            max_batch_points: 5_000,
            flush_interval: Duration::from_secs(1),
            buffer_points: 200_000,
            retry_initial: Duration::from_millis(500),
            retry_max: Duration::from_secs(30),
            connect_timeout: Duration::from_secs(10),
        }
    }

    pub fn api_key(mut self, key: Option<String>) -> Self {
        self.api_key = key.filter(|k| !k.is_empty());
        self
    }

    pub fn connector_version(mut self, v: impl Into<String>) -> Self {
        self.connector_version = v.into();
        self
    }

    pub fn instance_id(mut self, id: impl Into<String>) -> Self {
        self.instance_id = id.into();
        self
    }

    pub fn settings_schema(mut self, json_schema: impl Into<String>) -> Self {
        self.settings_schema = json_schema.into();
        self
    }

    pub fn ca_cert_pem(mut self, pem: impl Into<Vec<u8>>) -> Self {
        self.ca_cert_pem = Some(pem.into());
        self
    }

    pub fn max_batch_points(mut self, n: usize) -> Self {
        self.max_batch_points = n.max(1);
        self
    }

    pub fn flush_interval(mut self, d: Duration) -> Self {
        self.flush_interval = d;
        self
    }

    pub fn buffer_points(mut self, n: usize) -> Self {
        self.buffer_points = n.max(1);
        self
    }

    pub fn retry(mut self, initial: Duration, max: Duration) -> Self {
        self.retry_initial = initial;
        self.retry_max = max.max(initial);
        self
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid configuration: {0}")]
    Config(String),
    #[error("connect: {0}")]
    Transport(#[from] tonic::transport::Error),
    #[error("{}: {}", .0.code(), .0.message())]
    Status(#[from] tonic::Status),
    #[error("the node speaks connector API {0}, this SDK speaks {API_VERSION}")]
    Incompatible(String),
    #[error("the client is closed")]
    Closed,
    /// The node will never save these events.
    #[error("rejected: {0}")]
    Rejected(String),
}

/// Counters of one client, for the connector's own health and logs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stats {
    /// Points the node acknowledged as stored.
    pub points_acked: u64,
    /// Points the node rejected as invalid (logged; not retried).
    pub points_rejected: u64,
    /// Batches sent again after a RETRY ack or a broken stream.
    pub batches_retried: u64,
    /// Write streams reopened after an error.
    pub reconnects: u64,
}

#[derive(Default)]
struct Shared {
    points_acked: AtomicU64,
    points_rejected: AtomicU64,
    batches_retried: AtomicU64,
    reconnects: AtomicU64,
    session: Mutex<String>,
    last_error: Mutex<Option<String>>,
}

impl Shared {
    fn stats(&self) -> Stats {
        Stats {
            points_acked: self.points_acked.load(Relaxed),
            points_rejected: self.points_rejected.load(Relaxed),
            batches_retried: self.batches_retried.load(Relaxed),
            reconnects: self.reconnects.load(Relaxed),
        }
    }

    fn set_error(&self, e: String) {
        *self.last_error.lock().unwrap_or_else(|e| e.into_inner()) = Some(e);
    }

    fn session(&self) -> String {
        self.session.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// Adds `authorization: Bearer <key>` to every call.
#[derive(Clone)]
pub struct Auth(Option<AsciiMetadataValue>);

impl tonic::service::Interceptor for Auth {
    fn call(&mut self, mut req: tonic::Request<()>) -> Result<tonic::Request<()>, tonic::Status> {
        if let Some(v) = &self.0 {
            req.metadata_mut().insert("authorization", v.clone());
        }
        Ok(req)
    }
}

type Grpc = ConnectorClient<InterceptedService<Channel, Auth>>;

enum Cmd {
    Sample(Sample),
    Flush(oneshot::Sender<()>),
}

/// A connection to one KairoX node. Share it behind an `Arc`; all methods
/// take `&self` except [`Client::close`].
pub struct Client {
    tx: mpsc::Sender<Cmd>,
    task: tokio::task::JoinHandle<()>,
    grpc: Grpc,
    shared: Arc<Shared>,
    /// First and longest wait before trying again.
    retry: (Duration, Duration),
}

impl Client {
    /// Connect and handshake. Fails fast on a bad endpoint, a bad key or an
    /// incompatible node; after that the client reconnects on its own.
    pub async fn connect(cfg: ClientConfig) -> Result<Client, Error> {
        let mut ep = Endpoint::from_shared(cfg.endpoint.clone()).map_err(|e| Error::Config(e.to_string()))?;
        ep = ep.connect_timeout(cfg.connect_timeout).http2_keep_alive_interval(Duration::from_secs(30));
        if cfg.endpoint.starts_with("https://") {
            let mut tls = ClientTlsConfig::new().with_native_roots();
            if let Some(pem) = &cfg.ca_cert_pem {
                tls = tls.ca_certificate(Certificate::from_pem(pem));
            }
            ep = ep.tls_config(tls)?;
        }
        let channel = ep.connect().await?;
        let auth = match &cfg.api_key {
            Some(k) => Some(
                MetadataValue::try_from(format!("Bearer {k}"))
                    .map_err(|_| Error::Config("the api key has characters not allowed in a header".into()))?,
            ),
            None => None,
        };
        let mut grpc = ConnectorClient::with_interceptor(channel, Auth(auth));
        let shared = Arc::new(Shared::default());
        let hs = handshake(&mut grpc, &cfg, &shared).await?;
        let (tx, rx) = mpsc::channel(1024);
        let retry = (cfg.retry_initial, cfg.retry_max);
        let task = tokio::spawn(Sender::new(cfg, shared.clone(), &hs).run(rx, grpc.clone()));
        Ok(Client { tx, task, grpc, shared, retry })
    }

    /// Queue one sample. Waits while the SDK's buffer is full.
    pub async fn send(&self, s: Sample) -> Result<(), Error> {
        self.tx.send(Cmd::Sample(s)).await.map_err(|_| Error::Closed)
    }

    /// Queue several samples.
    pub async fn send_all(&self, samples: impl IntoIterator<Item = Sample>) -> Result<(), Error> {
        for s in samples {
            self.send(s).await?;
        }
        Ok(())
    }

    /// Save events with the node's KairoX Events add-on, at most 10,000 at
    /// once, all or none. Waits and tries again until the node has them, so
    /// a connector that must not lose events keeps them until this returns.
    /// [`Error::Rejected`] means that they are wrong and will never be saved.
    pub async fn write_events(&self, events: Vec<proto::Event>) -> Result<(), Error> {
        use proto::write_ack::Status as S;
        let req = proto::WriteEventsRequest { sequence: 1, events };
        let mut wait = self.retry.0;
        loop {
            let why = match self.grpc.clone().write_events(req.clone()).await {
                Ok(a) => {
                    let a = a.into_inner();
                    match S::try_from(a.status) {
                        Ok(S::Ok) => return Ok(()),
                        Ok(S::Retry) => a.message,
                        _ => return Err(Error::Rejected(a.message)),
                    }
                }
                Err(s)
                    if matches!(s.code(), tonic::Code::Unavailable | tonic::Code::Cancelled | tonic::Code::Unknown) =>
                {
                    s.message().to_string()
                }
                Err(s) => return Err(s.into()),
            };
            tracing::debug!("events are not saved yet: {why}");
            self.shared.set_error(why);
            tokio::time::sleep(wait).await;
            wait = (wait * 2).min(self.retry.1);
        }
    }

    /// Send what is buffered and wait until the node has acknowledged (or
    /// rejected) every sample queued before this call.
    pub async fn flush(&self) -> Result<(), Error> {
        let (tx, rx) = oneshot::channel();
        self.tx.send(Cmd::Flush(tx)).await.map_err(|_| Error::Closed)?;
        rx.await.map_err(|_| Error::Closed)
    }

    /// Report the connector's health; the reply says whether the node can
    /// store data right now.
    pub async fn report_health(&self, h: &Health) -> Result<proto::HealthResponse, Error> {
        let req = proto::HealthReport {
            session_id: self.shared.session(),
            healthy: h.healthy,
            message: h.message.clone(),
            samples_per_second: h.samples_per_second,
        };
        Ok(self.grpc.clone().report_health(req).await?.into_inner())
    }

    pub fn stats(&self) -> Stats {
        self.shared.stats()
    }

    /// The last error the background sender saw (a rejected batch, a broken
    /// stream), if any.
    pub fn last_error(&self) -> Option<String> {
        self.shared.last_error.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Flush and stop. Waits until everything is acknowledged; wrap it in
    /// `tokio::time::timeout` to give up when the node stays down.
    pub async fn close(self) -> Result<Stats, Error> {
        let Client { tx, task, shared, .. } = self;
        let (ftx, frx) = oneshot::channel();
        if tx.send(Cmd::Flush(ftx)).await.is_ok() {
            let _ = frx.await;
        }
        drop(tx);
        let _ = task.await;
        Ok(shared.stats())
    }
}

async fn handshake(grpc: &mut Grpc, cfg: &ClientConfig, shared: &Shared) -> Result<proto::HandshakeResponse, Error> {
    let req = proto::HandshakeRequest {
        api_version: API_VERSION.into(),
        connector_name: cfg.connector_name.clone(),
        connector_version: cfg.connector_version.clone(),
        instance_id: cfg.instance_id.clone(),
        settings_schema: cfg.settings_schema.clone(),
        capabilities: vec!["quality".into(), "arrays".into()],
    };
    let r = grpc.handshake(req).await?.into_inner();
    if r.api_version != API_VERSION {
        return Err(Error::Incompatible(r.api_version));
    }
    *shared.session.lock().unwrap_or_else(|e| e.into_inner()) = r.session_id.clone();
    Ok(r)
}

/// Samples grouped by series until they are sealed into a batch.
#[derive(Default)]
struct Buffer {
    series: HashMap<(String, Tags), Vec<proto::Point>>,
    points: usize,
}

impl Buffer {
    fn add(&mut self, s: Sample) {
        let p = s.point();
        self.series.entry((s.metric, s.tags)).or_default().push(p);
        self.points += 1;
    }

    fn take(&mut self) -> Vec<proto::Series> {
        self.points = 0;
        self.series
            .drain()
            .map(|((metric, tags), points)| proto::Series { metric, tags: tags.into_iter().collect(), points })
            .collect()
    }
}

struct Batch {
    req: proto::WriteRequest,
    points: usize,
}

/// The background sender: batches samples, keeps up to `max_in_flight`
/// batches on one `Write` stream, and resends what was not acknowledged.
struct Sender {
    cfg: ClientConfig,
    shared: Arc<Shared>,
    max_batch: usize,
    max_in_flight: usize,
    buf: Buffer,
    unsent: VecDeque<Batch>,
    inflight: VecDeque<Batch>,
    /// Points in `unsent` and `inflight`.
    pending: usize,
    waiters: Vec<oneshot::Sender<()>>,
    closing: bool,
    seq: u64,
    backoff: Duration,
}

/// Unacknowledged batches on the stream unless the node says otherwise.
const DEFAULT_IN_FLIGHT: usize = 8;

impl Sender {
    fn new(cfg: ClientConfig, shared: Arc<Shared>, hs: &proto::HandshakeResponse) -> Sender {
        Sender {
            max_batch: limit(cfg.max_batch_points, hs.max_batch_points),
            max_in_flight: limit(DEFAULT_IN_FLIGHT, hs.max_in_flight),
            backoff: cfg.retry_initial,
            cfg,
            shared,
            buf: Buffer::default(),
            unsent: VecDeque::new(),
            inflight: VecDeque::new(),
            pending: 0,
            waiters: Vec::new(),
            closing: false,
            seq: 0,
        }
    }

    fn seal(&mut self) {
        if self.buf.points == 0 {
            return;
        }
        let points = self.buf.points;
        self.seq += 1;
        let req = proto::WriteRequest { sequence: self.seq, series: self.buf.take() };
        self.unsent.push_back(Batch { req, points });
        self.pending += points;
    }

    fn grow_backoff(&mut self) {
        self.backoff = (self.backoff * 2).min(self.cfg.retry_max);
    }

    fn on_ack(&mut self, a: proto::WriteAck, pause: &mut Option<Instant>) {
        let Some(pos) = self.inflight.iter().position(|b| b.req.sequence == a.sequence) else { return };
        let Some(b) = self.inflight.remove(pos) else { return };
        match proto::write_ack::Status::try_from(a.status) {
            Ok(proto::write_ack::Status::Ok) => {
                self.pending -= b.points;
                self.shared.points_acked.fetch_add(a.points, Relaxed);
                self.backoff = self.cfg.retry_initial;
            }
            Ok(proto::write_ack::Status::Retry) => {
                tracing::debug!(sequence = a.sequence, message = %a.message, "the node asked to retry a batch");
                self.shared.batches_retried.fetch_add(1, Relaxed);
                self.shared.set_error(a.message);
                self.unsent.push_front(b);
                *pause = Some(Instant::now() + self.backoff);
                self.grow_backoff();
            }
            _ => {
                tracing::warn!(sequence = a.sequence, points = b.points, message = %a.message, "the node rejected a batch");
                self.pending -= b.points;
                self.shared.points_rejected.fetch_add(b.points as u64, Relaxed);
                self.shared.set_error(a.message);
            }
        }
    }

    async fn run(mut self, mut rx: mpsc::Receiver<Cmd>, mut grpc: Grpc) {
        loop {
            if self.stream(&mut rx, &mut grpc).await {
                return;
            }
            // The stream is gone: everything in flight goes out again, in order.
            while let Some(b) = self.inflight.pop_back() {
                self.shared.batches_retried.fetch_add(1, Relaxed);
                self.unsent.push_front(b);
            }
            self.shared.reconnects.fetch_add(1, Relaxed);
            tokio::time::sleep(self.backoff).await;
            self.grow_backoff();
            match handshake(&mut grpc, &self.cfg, &self.shared).await {
                Ok(hs) => {
                    self.max_batch = limit(self.cfg.max_batch_points, hs.max_batch_points);
                    self.max_in_flight = limit(DEFAULT_IN_FLIGHT, hs.max_in_flight);
                }
                Err(e) => tracing::debug!("handshake: {e}"),
            }
        }
    }

    /// Drive one `Write` stream. True when the client closed and everything
    /// is acknowledged; false when the stream broke.
    async fn stream(&mut self, rx: &mut mpsc::Receiver<Cmd>, grpc: &mut Grpc) -> bool {
        let (out_tx, out_rx) = mpsc::channel(self.max_in_flight);
        let mut req = tonic::Request::new(ReceiverStream::new(out_rx));
        if let Ok(v) = MetadataValue::try_from(self.shared.session()) {
            req.metadata_mut().insert(SESSION_HEADER, v);
        }
        let mut acks = match grpc.write(req).await {
            Ok(r) => r.into_inner(),
            Err(s) => {
                tracing::warn!(code = ?s.code(), message = s.message(), "cannot open the write stream");
                self.shared.set_error(format!("{}: {}", s.code(), s.message()));
                return false;
            }
        };
        let mut tick = tokio::time::interval(self.cfg.flush_interval);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut pause: Option<Instant> = None;
        loop {
            if pause.is_none_or(|t| Instant::now() >= t) {
                pause = None;
                while self.inflight.len() < self.max_in_flight {
                    let Some(b) = self.unsent.pop_front() else { break };
                    if out_tx.try_send(b.req.clone()).is_err() {
                        self.unsent.push_front(b);
                        break;
                    }
                    self.inflight.push_back(b);
                }
            }
            if self.buf.points == 0 && self.pending == 0 {
                for w in self.waiters.drain(..) {
                    let _ = w.send(());
                }
                if self.closing {
                    return true;
                }
            }
            let accept = !self.closing && self.buf.points + self.pending < self.cfg.buffer_points;
            tokio::select! {
                cmd = rx.recv(), if accept => match cmd {
                    None => {
                        self.closing = true;
                        self.seal();
                    }
                    Some(Cmd::Sample(s)) => {
                        self.buf.add(s);
                        if self.buf.points >= self.max_batch {
                            self.seal();
                        }
                    }
                    Some(Cmd::Flush(w)) => {
                        self.seal();
                        self.waiters.push(w);
                    }
                },
                ack = acks.message() => match ack {
                    Ok(Some(a)) => self.on_ack(a, &mut pause),
                    Ok(None) => {
                        self.shared.set_error("the node closed the write stream".into());
                        return false;
                    }
                    Err(s) => {
                        tracing::warn!(code = ?s.code(), message = s.message(), "write stream failed");
                        self.shared.set_error(format!("{}: {}", s.code(), s.message()));
                        return false;
                    }
                },
                _ = tick.tick() => self.seal(),
                _ = tokio::time::sleep_until(pause.unwrap_or_else(Instant::now)), if pause.is_some() => {}
            }
        }
    }
}

/// `ours`, lowered to the node's limit when it sets one.
fn limit(ours: usize, node: u32) -> usize {
    match node {
        0 => ours.max(1),
        n => ours.min(n as usize).max(1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buffer_groups_by_series() {
        let mut b = Buffer::default();
        b.add(Sample::new("m", 1, Value::Long(1)).tag("h", "a"));
        b.add(Sample::new("m", 2, Value::Double(2.5)).tag("h", "a").quality(Quality::Bad));
        b.add(Sample::new("m", 1, Value::Long(3)).tag("h", "b"));
        assert_eq!(b.points, 3);
        let mut series = b.take();
        series.sort_by(|x, y| x.tags["h"].cmp(&y.tags["h"]));
        assert_eq!(series.len(), 2);
        assert_eq!(series[0].points.len(), 2);
        assert_eq!(series[0].points[1].quality, proto::Quality::Bad as i32);
        assert_eq!(series[0].points[1].value, Some(proto::point::Value::DoubleValue(2.5)));
        assert_eq!(b.points, 0);
    }

    #[test]
    fn limits() {
        assert_eq!(limit(5000, 0), 5000);
        assert_eq!(limit(5000, 1000), 1000);
        assert_eq!(limit(10, 1000), 10);
        assert_eq!(limit(0, 0), 1);
    }
}
