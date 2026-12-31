//! gRPC endpoint for connectors (ADR 0004).
//!
//! Serves `kairox.connector.v1.Connector` (see
//! `proto/kairox/connector/v1/connector.proto`) on its own listener, off by
//! default. Points go through [`Api::ingest`], the same path as
//! `POST /api/v1/datapoints`: clock drift check, metrics, and the
//! write-ahead log in front of Cassandra.
//!
//! Every call is authenticated like a REST request: `authorization: Bearer
//! <api key>` metadata, write permission needed. Anonymous calls work in the
//! passwordless and mixed access modes only. A long `Write` stream re-checks
//! its key every [`RECHECK_AUTH`], so a revoked key stops writing.
//!
//! Backpressure: a stream's batches are stored one at a time and each gets
//! an ack before the next is read; with HTTP/2 flow control a connector
//! cannot run ahead of storage. When the WAL is full or storage is down the
//! ack says RETRY.

use crate::Api;
use kairox_auth::{AuthError, Need, Permission, Principal, Security};
use kairox_connector_sdk::proto::{self, connector_server};
use kairox_core::{Point, Quality, Tags, Value, WriteBatch};
use serde::Serialize;
use std::collections::HashMap;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, watch};
use tokio_stream::Stream;
use tokio_stream::wrappers::{ReceiverStream, TcpListenerStream};
use tonic::{Request, Response, Status, Streaming};

pub use kairox_connector_sdk::{API_VERSION, SESSION_HEADER};

/// Default of `[connectors] max_batch_points`.
pub const DEFAULT_MAX_BATCH_POINTS: u32 = 50_000;
/// Unacknowledged batches a connector may keep on one stream.
pub const MAX_IN_FLIGHT: u32 = 8;
/// A `Write` stream re-checks its credentials this often.
pub const RECHECK_AUTH: Duration = Duration::from_secs(30);
/// Sessions not heard from for this long are forgotten.
const SESSION_TTL: Duration = Duration::from_secs(600);
/// Most sessions remembered; the oldest go first.
const MAX_SESSIONS: usize = 1000;
/// Largest gRPC message. 50,000 points with tags fit well below it.
const MAX_MESSAGE_BYTES: usize = 64 << 20;

/// One connector as the node sees it, for the Connectors page.
#[derive(Debug, Clone, Serialize)]
pub struct ConnectorInfo {
    pub session_id: String,
    pub name: String,
    pub version: String,
    pub instance_id: String,
    /// API key id, `admin` or `anonymous`.
    pub principal: String,
    pub settings_schema: String,
    pub capabilities: Vec<String>,
    /// Milliseconds since the epoch.
    pub connected: i64,
    pub last_seen: i64,
    pub healthy: bool,
    pub message: String,
    pub samples_per_second: f64,
    pub points: u64,
}

/// Connected connectors and the endpoint's counters. Lives in [`Api`] so
/// `/metrics` and the UI can read it.
#[derive(Default)]
pub struct Registry {
    sessions: Mutex<HashMap<String, (ConnectorInfo, Instant)>>,
    next: AtomicU64,
    pub points: AtomicU64,
    pub batches: AtomicU64,
    pub batches_rejected: AtomicU64,
    pub batches_retry: AtomicU64,
}

impl Registry {
    /// Connectors heard from recently, newest first.
    pub fn list(&self) -> Vec<ConnectorInfo> {
        let s = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        let mut v: Vec<_> = s.values().map(|(i, _)| i.clone()).collect();
        v.sort_by_key(|a| std::cmp::Reverse(a.last_seen));
        v
    }

    fn add(&self, mut info: ConnectorInfo) -> String {
        // Session ids name a connection for the UI; they are not credentials.
        let n = self.next.fetch_add(1, Relaxed);
        let id = format!("{:x}-{n}", crate::now_ms());
        info.session_id = id.clone();
        let mut s = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        s.retain(|_, (_, seen)| seen.elapsed() < SESSION_TTL);
        while s.len() >= MAX_SESSIONS {
            let Some(oldest) = s.iter().min_by_key(|(_, (_, seen))| *seen).map(|(k, _)| k.clone()) else { break };
            s.remove(&oldest);
        }
        s.insert(id.clone(), (info, Instant::now()));
        id
    }

    fn touch(&self, id: &str, f: impl FnOnce(&mut ConnectorInfo)) {
        let mut s = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((info, seen)) = s.get_mut(id) {
            *seen = Instant::now();
            info.last_seen = crate::now_ms();
            f(info);
        }
    }

    pub(crate) fn render(&self, out: &mut String) {
        let sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner()).len();
        for (name, help, counter, v) in [
            ("kairox_connector_points_total", "Points stored from connectors", true, self.points.load(Relaxed)),
            ("kairox_connector_batches_total", "Connector write batches received", true, self.batches.load(Relaxed)),
            (
                "kairox_connector_batches_rejected_total",
                "Connector batches rejected as invalid",
                true,
                self.batches_rejected.load(Relaxed),
            ),
            (
                "kairox_connector_batches_retry_total",
                "Connector batches answered RETRY (storage unavailable or WAL full)",
                true,
                self.batches_retry.load(Relaxed),
            ),
            ("kairox_connector_sessions", "Connector sessions seen in the last 10 minutes", false, sessions as u64),
        ] {
            crate::metrics::sample(out, name, help, counter, v as f64);
        }
    }
}

/// Settings of the connector endpoint.
#[derive(Debug, Clone)]
pub struct ConnectorOptions {
    /// Most points in one `WriteRequest`.
    pub max_batch_points: u32,
}

impl Default for ConnectorOptions {
    fn default() -> Self {
        ConnectorOptions { max_batch_points: DEFAULT_MAX_BATCH_POINTS }
    }
}

/// The gRPC service. Build the server with [`serve`], or wrap it yourself
/// with [`ConnectorService::into_server`].
#[derive(Clone)]
pub struct ConnectorService {
    api: Arc<Api>,
    security: Arc<Security>,
    opts: ConnectorOptions,
    /// Set by [`serve`]: ends open `Write` streams at shutdown, so a
    /// graceful shutdown does not wait for connectors forever.
    stop: Option<watch::Receiver<bool>>,
}

impl ConnectorService {
    pub fn new(api: Arc<Api>, security: Arc<Security>, opts: ConnectorOptions) -> Self {
        ConnectorService { api, security, opts, stop: None }
    }

    async fn stopped(&self) {
        if let Some(mut rx) = self.stop.clone()
            && rx.wait_for(|s| *s).await.is_ok()
        {
            return;
        }
        std::future::pending().await
    }

    pub fn into_server(self) -> connector_server::ConnectorServer<ConnectorService> {
        connector_server::ConnectorServer::new(self)
            .max_decoding_message_size(MAX_MESSAGE_BYTES)
            .accept_compressed(tonic::codec::CompressionEncoding::Gzip)
    }

    async fn authorize(&self, authz: Option<&str>) -> Result<Principal, Status> {
        self.security.reload_if_stale().await;
        if authz.is_some() && !self.security.ready() {
            return Err(Status::unavailable(kairox_auth::security::NOT_READY));
        }
        let p = self.security.authenticate(authz, None).await.map_err(auth_status)?;
        self.security.authorize(&p, Need::Write).map_err(auth_status)?;
        Ok(p)
    }
}

fn auth_status(e: AuthError) -> Status {
    match e {
        AuthError::Unauthenticated(m) => Status::unauthenticated(m),
        AuthError::Forbidden(m) => Status::permission_denied(m),
    }
}

fn authorization<T>(req: &Request<T>) -> Option<String> {
    req.metadata().get("authorization").and_then(|v| v.to_str().ok()).map(str::to_string)
}

fn principal_name(p: &Principal) -> String {
    match p {
        Principal::ApiKey { id, .. } => id.clone(),
        other => other.label(),
    }
}

/// Serve the connector API on `listener` until `shutdown` completes. With
/// `tls` (PEM certificate chain and key) it is gRPC over TLS.
pub async fn serve(
    mut service: ConnectorService,
    listener: tokio::net::TcpListener,
    tls: Option<(Vec<u8>, Vec<u8>)>,
    shutdown: impl Future<Output = ()> + Send,
) -> Result<(), String> {
    let mut b =
        tonic::transport::Server::builder().http2_keepalive_interval(Some(Duration::from_secs(30))).tcp_nodelay(true);
    let (stop_tx, stop_rx) = watch::channel(false);
    service.stop = Some(stop_rx);
    let shutdown = async move {
        shutdown.await;
        let _ = stop_tx.send(true);
    };
    if let Some((cert, key)) = tls {
        let id = tonic::transport::Identity::from_pem(cert, key);
        b = b.tls_config(tonic::transport::ServerTlsConfig::new().identity(id)).map_err(|e| e.to_string())?;
    }
    b.add_service(service.into_server())
        .serve_with_incoming_shutdown(TcpListenerStream::new(listener), shutdown)
        .await
        .map_err(|e| e.to_string())
}

type AckStream = Pin<Box<dyn Stream<Item = Result<proto::WriteAck, Status>> + Send>>;

#[tonic::async_trait]
impl connector_server::Connector for ConnectorService {
    async fn handshake(
        &self,
        req: Request<proto::HandshakeRequest>,
    ) -> Result<Response<proto::HandshakeResponse>, Status> {
        let p = self.authorize(authorization(&req).as_deref()).await?;
        let r = req.into_inner();
        if !r.api_version.is_empty() && r.api_version != API_VERSION {
            return Err(Status::failed_precondition(format!(
                "this node speaks connector API {API_VERSION}, not {}",
                r.api_version
            )));
        }
        if r.connector_name.is_empty() {
            return Err(Status::invalid_argument("connector_name may not be empty"));
        }
        let now = crate::now_ms();
        let session_id = self.api.connectors.add(ConnectorInfo {
            session_id: String::new(),
            name: r.connector_name.clone(),
            version: r.connector_version,
            instance_id: r.instance_id.clone(),
            principal: principal_name(&p),
            settings_schema: r.settings_schema,
            capabilities: r.capabilities,
            connected: now,
            last_seen: now,
            healthy: true,
            message: String::new(),
            samples_per_second: 0.0,
            points: 0,
        });
        tracing::info!(connector = %r.connector_name, instance = %r.instance_id, principal = %principal_name(&p), session = %session_id, "connector connected");
        Ok(Response::new(proto::HandshakeResponse {
            api_version: API_VERSION.into(),
            server_version: crate::VERSION.into(),
            session_id,
            capabilities: vec!["quality".into(), "arrays".into(), "events".into()],
            max_batch_points: self.opts.max_batch_points,
            max_in_flight: MAX_IN_FLIGHT,
        }))
    }

    async fn report_health(
        &self,
        req: Request<proto::HealthReport>,
    ) -> Result<Response<proto::HealthResponse>, Status> {
        self.authorize(authorization(&req).as_deref()).await?;
        let r = req.into_inner();
        self.api.connectors.touch(&r.session_id, |i| {
            i.healthy = r.healthy;
            i.message = r.message;
            i.samples_per_second = r.samples_per_second;
        });
        let (node_healthy, message) = match self.api.store.health().await {
            Ok(()) => (true, String::new()),
            Err(e) => (false, e.to_string()),
        };
        Ok(Response::new(proto::HealthResponse { node_healthy, message }))
    }

    /// Events, with the rules of `POST /api/v1/events`.
    async fn write_events(&self, req: Request<proto::WriteEventsRequest>) -> Result<Response<proto::WriteAck>, Status> {
        use proto::write_ack::Status as S;
        let principal = self.authorize(authorization(&req).as_deref()).await?;
        let r = req.into_inner();
        let n = r.events.len() as u64;
        let ack = |status: S, message: String| {
            let points = if status == S::Ok { n } else { 0 };
            Ok(Response::new(proto::WriteAck { sequence: r.sequence, status: status as i32, message, points }))
        };
        let events: Result<Vec<_>, String> = r.events.into_iter().enumerate().map(event_json).collect();
        let body = match events {
            Ok(e) => serde_json::Value::Array(e),
            Err(e) => return ack(S::Rejected, e),
        };
        let who = principal.label();
        let access = Some(axum::Extension(crate::auth::Access { security: self.security.clone(), principal }));
        let answer = crate::events::save_json(&self.api, &who, &access, &body, "events").await;
        let code = answer.status();
        if code.is_success() {
            return ack(S::Ok, String::new());
        }
        let text = axum::body::to_bytes(answer.into_body(), 1 << 20).await.unwrap_or_default();
        let v: serde_json::Value = serde_json::from_slice(&text).unwrap_or_default();
        let why: Vec<&str> = v["errors"].as_array().into_iter().flatten().filter_map(|e| e.as_str()).collect();
        let again = code.is_server_error() || code == axum::http::StatusCode::TOO_MANY_REQUESTS;
        ack(if again { S::Retry } else { S::Rejected }, why.join("; "))
    }

    type WriteStream = AckStream;

    async fn write(&self, req: Request<Streaming<proto::WriteRequest>>) -> Result<Response<AckStream>, Status> {
        let authz = authorization(&req);
        let mut principal = self.authorize(authz.as_deref()).await?;
        let session = req.metadata().get(SESSION_HEADER).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        let mut inbound = req.into_inner();
        let (tx, rx) = mpsc::channel(MAX_IN_FLIGHT as usize);
        let svc = self.clone();
        tokio::spawn(async move {
            let mut checked = Instant::now();
            loop {
                let msg = tokio::select! {
                    m = inbound.message() => m,
                    _ = tx.closed() => break,
                    _ = svc.stopped() => break,
                };
                let w = match msg {
                    Ok(Some(w)) => w,
                    Ok(None) => break,
                    Err(e) => {
                        tracing::debug!(session, "connector write stream ended: {e}");
                        break;
                    }
                };
                if checked.elapsed() >= RECHECK_AUTH {
                    match svc.authorize(authz.as_deref()).await {
                        Ok(p) => principal = p,
                        Err(s) => {
                            let _ = tx.send(Err(s)).await;
                            break;
                        }
                    }
                    checked = Instant::now();
                }
                let ack = svc.store(w, &principal, &session).await;
                if tx.send(Ok(ack)).await.is_err() {
                    break;
                }
            }
        });
        Ok(Response::new(Box::pin(ReceiverStream::new(rx))))
    }
}

/// An event as `POST /api/v1/events` takes it.
fn event_json((i, e): (usize, proto::Event)) -> Result<serde_json::Value, String> {
    use proto::event_value::Value as V;
    use serde_json::{Map, Value as J, json};
    let value = |v: proto::EventValue, name: &str| match v.value {
        Some(V::LongValue(v)) => Ok(json!(v)),
        Some(V::DoubleValue(v)) if !v.is_finite() => Err(format!("events[{i}]: {name} is not a finite number")),
        Some(V::DoubleValue(v)) => Ok(json!(v)),
        Some(V::BoolValue(v)) => Ok(json!(v)),
        Some(V::StringValue(v)) => Ok(json!(v)),
        Some(V::JsonValue(v)) => serde_json::from_str(&v).map_err(|e| format!("events[{i}]: {name}: {e}")),
        None => Ok(J::Null),
    };
    let mut o = Map::new();
    o.insert("time".into(), e.time_us.into());
    let texts = [
        ("stream", e.stream),
        ("id", e.id),
        ("category", e.category),
        ("type", e.r#type),
        ("source", e.source),
        ("message", e.message),
        ("user", e.user),
        ("station", e.station),
    ];
    for (name, text) in texts.into_iter().filter(|(_, t)| !t.is_empty()) {
        o.insert(name.into(), text.into());
    }
    if e.severity != 0 {
        o.insert("severity".into(), e.severity.into());
    }
    if let Some(v) = e.value {
        o.insert("value".into(), value(v, "value")?);
    }
    if !e.attributes.is_empty() {
        let all: Result<Map<String, J>, String> = e
            .attributes
            .into_iter()
            .map(|(k, v)| {
                let v = value(v, &k)?;
                Ok((k, v))
            })
            .collect();
        o.insert("attributes".into(), all?.into());
    }
    Ok(o.into())
}

impl ConnectorService {
    async fn store(&self, w: proto::WriteRequest, principal: &Principal, session: &str) -> proto::WriteAck {
        use proto::write_ack::Status as S;
        let reg = &self.api.connectors;
        reg.batches.fetch_add(1, Relaxed);
        let ack = |status: S, message: String, points: u64| proto::WriteAck {
            sequence: w.sequence,
            status: status as i32,
            message,
            points,
        };
        let mut batches = match convert(&w.series, self.opts.max_batch_points as usize) {
            Ok(b) => b,
            Err(errs) => {
                reg.batches_rejected.fetch_add(1, Relaxed);
                return ack(S::Rejected, errs, 0);
            }
        };
        // The same rules as POST /api/v1/datapoints: KairoX's own metrics
        // are not written directly, and a key or user limited to some
        // metrics may write only those.
        let refused = batches.iter().find_map(|b| kairox_query::corrections::check_name(&b.name).err()).or_else(|| {
            self.security
                .check_series(principal, batches.iter().map(|b| (b.name.as_str(), &b.tags)), Permission::Write)
                .err()
                .map(|e| match e {
                    AuthError::Unauthenticated(m) | AuthError::Forbidden(m) => m,
                })
        });
        if let Some(m) = refused {
            reg.batches_rejected.fetch_add(1, Relaxed);
            return ack(S::Rejected, m, 0);
        }
        // A caller over its ingest rate retries later, as when the WAL is full.
        if self.api.check_ingest_rate_of(&self.security, principal, &batches).is_err() {
            let rate = self.security.limits_of(principal).ingest_points_per_second.unwrap_or_default();
            return ack(S::Retry, format!("over the ingest limit of {rate} points per second; retry shortly"), 0);
        }
        let locks = self.api.type_locks();
        locks.learn(batches.iter().map(|b| b.name.as_str())).await;
        let refused = locks.sift(&mut batches);
        match self.api.ingest(batches).await {
            Ok(points) => {
                reg.points.fetch_add(points as u64, Relaxed);
                if !session.is_empty() {
                    reg.touch(session, |i| i.points += points as u64);
                }
                if refused.points > 0 {
                    reg.batches_rejected.fetch_add(1, Relaxed);
                    let m = crate::type_locks::refusal(refused, points).join("; ");
                    return ack(S::Rejected, m, points as u64);
                }
                ack(S::Ok, String::new(), points as u64)
            }
            Err(e) => {
                // Storage errors are usually passing (WAL full, Cassandra
                // down): the connector keeps the batch and sends it again.
                reg.batches_retry.fetch_add(1, Relaxed);
                ack(S::Retry, e.to_string(), 0)
            }
        }
    }
}

/// Check and convert one request, with the same rules as the JSON ingest:
/// a metric name, 1 to [`kairox_ingest::MAX_TAGS`] non-empty tags, finite
/// values. Any error rejects the whole batch.
fn convert(series: &[proto::Series], max_points: usize) -> Result<Vec<WriteBatch>, String> {
    use kairox_ingest::{MAX_NAME_BYTES, MAX_TAGS};
    let total: usize = series.iter().map(|s| s.points.len()).sum();
    if total > max_points {
        return Err(format!("{total} points in one batch; at most {max_points}"));
    }
    let mut errors = Vec::new();
    let mut out = Vec::with_capacity(series.len());
    for (i, s) in series.iter().enumerate() {
        let ctx = format!("series[{i}](metric={})", s.metric.chars().take(100).collect::<String>());
        if s.metric.is_empty() {
            errors.push(format!("series[{i}].metric may not be empty"));
            continue;
        }
        if s.metric.len() > MAX_NAME_BYTES {
            errors.push(format!("series[{i}].metric is longer than {MAX_NAME_BYTES} bytes"));
            continue;
        }
        if s.tags.is_empty() || s.tags.len() > MAX_TAGS {
            errors.push(format!("{ctx}: needs 1 to {MAX_TAGS} tags"));
            continue;
        }
        let bad_tag = s
            .tags
            .iter()
            .find(|(k, v)| k.is_empty() || v.is_empty() || k.len() > MAX_NAME_BYTES || v.len() > MAX_NAME_BYTES);
        if let Some((k, _)) = bad_tag {
            errors.push(format!("{ctx}: tag '{k}' needs a non-empty name and value of at most {MAX_NAME_BYTES} bytes"));
            continue;
        }
        let mut points = Vec::with_capacity(s.points.len());
        for (j, p) in s.points.iter().enumerate() {
            let value = match &p.value {
                Some(proto::point::Value::LongValue(v)) => Value::Long(*v),
                Some(proto::point::Value::DoubleValue(v)) if v.is_finite() => Value::Double(*v),
                Some(proto::point::Value::BoolValue(v)) => Value::Bool(*v),
                Some(proto::point::Value::StringValue(v)) if v.len() <= kairox_ingest::MAX_TEXT_BYTES => Value::text(v),
                Some(proto::point::Value::StringValue(_)) => {
                    errors.push(format!(
                        "{ctx}.points[{j}]: text values are at most {} bytes",
                        kairox_ingest::MAX_TEXT_BYTES
                    ));
                    continue;
                }
                Some(proto::point::Value::DoubleValue(_)) => {
                    errors.push(format!("{ctx}.points[{j}]: NaN and infinite values are not stored"));
                    continue;
                }
                Some(proto::point::Value::ArrayValue(a)) => {
                    match kairox_core::Array::try_from(a).and_then(|a| a.check().map(|()| a)) {
                        Ok(a) => Value::Array(a.into()),
                        Err(e) => {
                            errors.push(format!("{ctx}.points[{j}]: {e}"));
                            continue;
                        }
                    }
                }
                None => {
                    errors.push(format!("{ctx}.points[{j}]: no value"));
                    continue;
                }
            };
            let quality = match proto::Quality::try_from(p.quality) {
                Ok(proto::Quality::Good) => Quality::Good,
                Ok(proto::Quality::Uncertain) => Quality::Uncertain,
                Ok(proto::Quality::Bad) => Quality::Bad,
                Err(_) => {
                    errors.push(format!("{ctx}.points[{j}]: unknown quality {}", p.quality));
                    continue;
                }
            };
            points.push(Point::with_quality(p.timestamp_ms, value, quality).at_server(p.server_time_ms));
        }
        if !points.is_empty() {
            let tags: Tags = s.tags.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
            out.push(WriteBatch { name: s.metric.clone(), tags, points });
        }
        if errors.len() >= 20 {
            break;
        }
    }
    if errors.is_empty() {
        Ok(out)
    } else {
        errors.truncate(20);
        Err(errors.join("; "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn series(metric: &str, tags: &[(&str, &str)], values: &[proto::point::Value]) -> proto::Series {
        proto::Series {
            metric: metric.into(),
            tags: tags.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            points: values
                .iter()
                .enumerate()
                .map(|(i, v)| proto::Point {
                    timestamp_ms: i as i64,
                    value: Some(v.clone()),
                    quality: proto::Quality::Uncertain as i32,
                    server_time_ms: None,
                })
                .collect(),
        }
    }

    #[test]
    fn convert_checks_like_json_ingest() {
        use proto::point::Value::*;
        let ok = convert(&[series("m", &[("h", "a")], &[LongValue(1), DoubleValue(2.5)])], 10).unwrap();
        assert_eq!(ok.len(), 1);
        assert_eq!(ok[0].points[1], Point::with_quality(1, Value::Double(2.5), Quality::Uncertain));

        let array = |longs: &[i64], doubles: &[f64]| {
            let a = proto::NumberArray { longs: longs.to_vec(), doubles: doubles.to_vec() };
            convert(&[series("m", &[("h", "a")], &[ArrayValue(a)])], 10)
        };
        let a = array(&[], &[1.5, 2.0]).unwrap();
        assert_eq!(a[0].points[0].value, Value::Array(kairox_core::Array::Double(vec![1.5, 2.0]).into()));
        assert!(array(&[1], &[]).is_ok());
        assert!(array(&[1], &[1.5]).unwrap_err().contains("not both"));
        assert!(array(&[], &[]).unwrap_err().contains("at least one"));
        assert!(array(&[], &[f64::NAN]).unwrap_err().contains("finite"));

        assert!(convert(&[series("m", &[], &[LongValue(1)])], 10).unwrap_err().contains("tags"));
        assert!(convert(&[series("", &[("h", "a")], &[LongValue(1)])], 10).unwrap_err().contains("empty"));
        assert!(convert(&[series("m", &[("h", "")], &[LongValue(1)])], 10).is_err());
        assert!(convert(&[series("m", &[("h", "a")], &[DoubleValue(f64::NAN)])], 10).unwrap_err().contains("NaN"));
        assert!(
            convert(&[series("m", &[("h", "a")], &[LongValue(1), LongValue(2)])], 1).unwrap_err().contains("at most")
        );
        let mut s = series("m", &[("h", "a")], &[LongValue(1)]);
        s.points[0].quality = 9;
        assert!(convert(&[s], 10).unwrap_err().contains("quality"));
    }

    #[test]
    fn registry_keeps_sessions_and_counts() {
        let r = Registry::default();
        let info = ConnectorInfo {
            session_id: String::new(),
            name: "opcua".into(),
            version: "1".into(),
            instance_id: "a".into(),
            principal: "anonymous".into(),
            settings_schema: String::new(),
            capabilities: vec![],
            connected: 0,
            last_seen: 0,
            healthy: true,
            message: String::new(),
            samples_per_second: 0.0,
            points: 0,
        };
        let id = r.add(info);
        r.touch(&id, |i| i.points += 5);
        r.touch("unknown", |i| i.points += 1);
        let l = r.list();
        assert_eq!(l.len(), 1);
        assert_eq!((l[0].session_id.as_str(), l[0].points), (id.as_str(), 5));
        let mut out = String::new();
        r.render(&mut out);
        assert!(out.contains("kairox_connector_sessions 1"));
    }
}
