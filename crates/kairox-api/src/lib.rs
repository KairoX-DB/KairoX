//! KairosDB-compatible REST API.
//!
//! | Endpoint                               | Notes                                          |
//! |----------------------------------------|------------------------------------------------|
//! | `POST   /api/v1/datapoints`            | JSON or gzip body; 204, or 400 `{"errors"}`    |
//! | `POST   /api/v1/datapoints/query`      | KairosDB query JSON                            |
//! | `POST   /api/v1/datapoints/query/tags` | tags of matching series                        |
//! | `POST   /api/v1/datapoints/delete`     | delete points matched by a query; 204          |
//! | `DELETE /api/v1/metric/{name}`         | delete a metric; 204                           |
//! | `GET    /api/v1/metricnames`           | `{"results": [...]}`, optional `?prefix=`      |
//! | `GET    /api/v1/tagnames`              | `{"results": [...]}`                           |
//! | `GET    /api/v1/tagvalues`             | `{"results": [...]}`                           |
//! | `GET    /api/v1/version`               |                                                |
//! | `GET    /api/v1/health/check`          | 204 when storage is healthy, else 503          |
//! | `GET    /api/v1/health/status`         | JSON list of status lines                      |
//! | `GET    /api/v1/stats`                 | load history for the UI ([`stats`]); sign-in   |
//! | `GET    /api/v1/settings`              | server settings, admin only ([`settings`])     |
//! | `/api/v1/alerts...`                    | in-app alerts ([`alerts`]); sign-in            |
//! | `/api/v1/assets...`                    | ISA-95 asset hierarchy ([`assets`])            |
//! | `/api/v1/compression...`               | deadband / swinging door rules ([`compression`]) |
//! | `/api/v1/type-locks...`                | metrics of one data type ([`type_locks`]) |
//! | `GET    /metrics`                      | Prometheus text format                         |
//! | `POST   /mcp`                          | Model Context Protocol, for AI assistants ([`mcp`]) |
//!
//! Security endpoints and the access rules are in [`auth`]. Anything
//! outside `/api/` is served from the built web UI, when configured.
//!
//! Queries share a fixed number of slots ([`Limits`]) so a burst of heavy
//! queries (from the UI or any client) cannot starve ingestion.
//!
//! The API is described in OpenAPI 3.1 ([`openapi`]), served at
//! `GET /api/v1/openapi.json`.

pub mod accounts;
pub mod admission;
pub mod alerts;
pub mod annotations;
pub mod assets;
pub mod auth;
pub mod certauth;
pub mod cluster;
pub mod compression;
pub mod connect;
pub mod connector;
pub mod corrections;
pub mod esign;
pub mod events;
pub mod features;
pub mod jobs;
pub mod join;
pub mod live;
pub mod mcp;
pub mod metrics;
pub mod openapi;
pub mod quota;
pub mod rollups;
pub mod running;
pub mod settings;
pub mod stats;
pub mod storage_join;
pub mod tls;
pub mod type_locks;

use admission::Place;
use axum::{
    Json, Router,
    body::Bytes,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};
use kairox_auth::{AccessMode, Permission, Security};
use kairox_query::QueryError;
use kairox_storage::Storage;
use metrics::Metrics;
use serde_json::json;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::Semaphore;
use tower_http::decompression::RequestDecompressionLayer;

pub type AppState = Arc<dyn Storage>;

/// Request body limit. GUESS: 64 MiB; axum's 2 MiB default is too small for batch writes.
pub(crate) const BODY_LIMIT: usize = 64 << 20;

pub const VERSION: &str = concat!("KairoX ", env!("CARGO_PKG_VERSION"));

/// Default size of the query cache: 2 million points, about 50 MB.
pub const DEFAULT_QUERY_CACHE_POINTS: usize = 2_000_000;

/// Query admission and ingest checks.
#[derive(Debug, Clone)]
pub struct Limits {
    /// Queries (query, query/tags, delete) running at once.
    pub max_concurrent_queries: usize,
    /// How long a query waits for a slot before it gets 503.
    pub query_queue_timeout: Duration,
    /// Long queries use every core, one after the other ([`admission`]).
    pub beast_mode: bool,
    /// How long a long query waits for its turn in beast mode before it gets 503.
    pub long_query_wait: Duration,
    /// Points further ahead of the server clock than this are counted and
    /// logged as clock drift (they are still stored).
    pub max_clock_drift: Duration,
    /// Points the query cache (`cache_time`) holds in all; 0 turns it off.
    pub query_cache_points: usize,
    /// Give written values without a server timestamp the receive time.
    pub stamp_server_time: bool,
    /// Apply compression rules at ingest ([`compression`]).
    pub compression_enabled: bool,
    /// Longest time a swinging-door value is held before it is stored.
    pub compression_hold: Duration,
    /// Series with compression state; further series are not compressed.
    pub compression_max_series: usize,
}

impl Default for Limits {
    fn default() -> Self {
        let cpus = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
        Limits {
            max_concurrent_queries: cpus * 2,
            query_queue_timeout: Duration::from_secs(10),
            beast_mode: false,
            long_query_wait: admission::DEFAULT_LONG_QUERY_WAIT,
            max_clock_drift: Duration::from_secs(300),
            query_cache_points: DEFAULT_QUERY_CACHE_POINTS,
            stamp_server_time: false,
            compression_enabled: true,
            compression_hold: Duration::from_secs(compression::DEFAULT_HOLD_SECS),
            compression_max_series: compression::DEFAULT_MAX_SERIES,
        }
    }
}

/// State shared by every listener of one node.
pub struct Api {
    store: AppState,
    metrics: Metrics,
    stats: stats::Stats,
    query_slots: Semaphore,
    beast: admission::Beast,
    /// Live copies of [`Limits`] that the settings page can change.
    query_queue_timeout_ms: AtomicU64,
    max_clock_drift_ms: AtomicU64,
    max_concurrent_queries: std::sync::Mutex<usize>,
    /// Give written values without a server timestamp the receive time.
    stamp_server_time: bool,
    /// Settings API, when the server provides one ([`Api::set_settings`]).
    settings: std::sync::OnceLock<Arc<settings::SettingsService>>,
    /// Last clock drift warning (ms since epoch), to log at most once a minute.
    last_drift_log: std::sync::atomic::AtomicI64,
    cache: kairox_query::cache::QueryCache,
    running: running::Running,
    connectors: connector::Registry,
    /// Cluster membership and routing, when `[cluster]` is on.
    cluster: std::sync::OnceLock<Arc<kairox_cluster::Cluster>>,
    compressor: kairox_ingest::compression::Compressor,
    compression_hold_ms: AtomicU64,
    /// The rules in force, to apply a change only when there is one.
    compression_rules: tokio::sync::Mutex<Vec<kairox_ingest::compression::Rule>>,
    type_locks: Arc<kairox_storage::type_locks::TypeLocks>,
    /// Asset changes on this node, one at a time.
    asset_lock: tokio::sync::Mutex<()>,
    /// Per-user, group and key limits in force on this node.
    quotas: quota::Quotas,
    /// Alert rule evaluation ([`alerts`]).
    alerts: alerts::Engine,
    /// Join keys and joining mode ([`join`]).
    join: join::JoinState,
    /// Set when the process should start again after shutting down.
    restart: std::sync::atomic::AtomicBool,
    /// That restart keeps people signed in.
    keep_sessions: std::sync::atomic::AtomicBool,
    restart_now: tokio::sync::Notify,
    /// Serve `POST /mcp` ([`mcp`]).
    mcp: std::sync::atomic::AtomicBool,
    /// Background jobs, for what `/metrics` says about them ([`Api::set_jobs`]).
    jobs: std::sync::OnceLock<kairox_jobs::Jobs>,
    /// The events add-on of this server ([`events`]).
    events: std::sync::OnceLock<Arc<events::Events>>,
}

impl Api {
    pub fn new(store: AppState, limits: Limits) -> Arc<Api> {
        Arc::new(Api {
            type_locks: Arc::new(kairox_storage::type_locks::TypeLocks::new(store.clone())),
            store,
            metrics: Metrics::default(),
            stats: stats::Stats::default(),
            query_slots: Semaphore::new(limits.max_concurrent_queries.max(1)),
            beast: admission::Beast::new(limits.beast_mode, limits.long_query_wait),
            cache: kairox_query::cache::QueryCache::new(limits.query_cache_points),
            query_queue_timeout_ms: AtomicU64::new(limits.query_queue_timeout.as_millis() as u64),
            max_clock_drift_ms: AtomicU64::new(limits.max_clock_drift.as_millis() as u64),
            max_concurrent_queries: std::sync::Mutex::new(limits.max_concurrent_queries.max(1)),
            stamp_server_time: limits.stamp_server_time,
            settings: Default::default(),
            last_drift_log: Default::default(),
            running: Default::default(),
            connectors: Default::default(),
            join: Default::default(),
            restart: Default::default(),
            keep_sessions: Default::default(),
            restart_now: Default::default(),
            cluster: Default::default(),
            compressor: {
                let c = kairox_ingest::compression::Compressor::new(limits.compression_max_series);
                c.set_enabled(limits.compression_enabled);
                c
            },
            compression_hold_ms: AtomicU64::new(limits.compression_hold.as_millis() as u64),
            compression_rules: Default::default(),
            asset_lock: Default::default(),
            quotas: Default::default(),
            alerts: Default::default(),
            mcp: std::sync::atomic::AtomicBool::new(true),
            jobs: Default::default(),
            events: Default::default(),
        })
    }

    /// Connectors seen by the gRPC endpoint ([`connector`]).
    pub fn connectors(&self) -> &connector::Registry {
        &self.connectors
    }

    /// Store parsed batches: the write path shared by REST and connectors.
    /// Counts points, warns on clock drift; returns the points stored.
    /// `Error::Unavailable` means the WAL is full or storage is down: retry.
    /// In a cluster, series another node owns go to that node
    /// ([`kairox_cluster::Cluster::route`]).
    pub async fn ingest(&self, mut batches: Vec<kairox_core::WriteBatch>) -> kairox_core::Result<usize> {
        if self.stamp_server_time {
            let now = now_ms();
            for p in batches.iter_mut().flat_map(|b| b.points.iter_mut()) {
                p.server_ts.get_or_insert(now);
            }
        }
        match self.cluster.get() {
            Some(c) => c.route(batches).await,
            None => self.ingest_local(batches).await,
        }
    }

    /// The cluster this node is part of.
    pub fn cluster(&self) -> Option<&Arc<kairox_cluster::Cluster>> {
        self.cluster.get()
    }

    /// Store batches on this node, without routing.
    pub(crate) async fn ingest_local(&self, mut batches: Vec<kairox_core::WriteBatch>) -> kairox_core::Result<usize> {
        let points: usize = batches.iter().map(|b| b.points.len()).sum();
        check_clock_drift(self, &batches);
        // Deadband / swinging door: may drop points, or add held ones.
        self.compressor.apply(&mut batches, now_ms());
        if batches.is_empty() {
            self.metrics.points_received.fetch_add(points as u64, Relaxed);
            return Ok(points);
        }
        match self.store.write(batches).await {
            Ok(()) => {
                self.metrics.points_received.fetch_add(points as u64, Relaxed);
                Ok(points)
            }
            Err(e) => {
                if e.is_transient() {
                    self.metrics.write_unavailable.fetch_add(1, Relaxed);
                }
                Err(e)
            }
        }
    }

    /// The alert evaluator of this node.
    pub fn alerts(&self) -> &alerts::Engine {
        &self.alerts
    }

    /// The storage this node uses.
    pub fn store(&self) -> &AppState {
        &self.store
    }

    pub fn metrics(&self) -> &Metrics {
        &self.metrics
    }

    pub fn query_cache(&self) -> &kairox_query::cache::QueryCache {
        &self.cache
    }

    /// Serve the settings API (with the admin endpoints) from this service.
    pub fn set_settings(&self, s: Arc<settings::SettingsService>) {
        let _ = self.settings.set(s);
    }

    /// How long a query waits for a slot; applies to queries that start waiting after this.
    pub fn set_query_queue_timeout(&self, d: Duration) {
        self.query_queue_timeout_ms.store(d.as_millis() as u64, Relaxed);
    }

    /// Clock drift warning threshold.
    pub fn set_max_clock_drift(&self, d: Duration) {
        self.max_clock_drift_ms.store(d.as_millis() as u64, Relaxed);
    }

    /// Queries running at once. Raising it frees slots at once; lowering it
    /// takes slots away as running queries finish.
    pub fn set_max_concurrent_queries(self: &Arc<Self>, n: usize) {
        let n = n.max(1);
        let mut cur = self.max_concurrent_queries.lock().unwrap_or_else(|e| e.into_inner());
        if n > *cur {
            self.query_slots.add_permits(n - *cur);
        } else if n < *cur {
            let excess = *cur - n;
            let gone = self.query_slots.forget_permits(excess);
            if gone < excess {
                let api = self.clone();
                tokio::spawn(async move {
                    if let Ok(p) = api.query_slots.acquire_many((excess - gone) as u32).await {
                        p.forget();
                    }
                });
            }
        }
        *cur = n;
    }

    /// Report on these jobs in `/metrics`.
    pub fn set_jobs(&self, jobs: kairox_jobs::Jobs) {
        let _ = self.jobs.set(jobs);
    }

    /// Where the events add-on is, and what to install it with.
    pub fn set_events(&self, e: impl Into<Arc<events::Events>>) {
        let _ = self.events.set(e.into());
    }

    /// Serve `POST /mcp` for AI assistants. On at first.
    pub fn set_mcp_enabled(&self, on: bool) {
        self.mcp.store(on, Relaxed);
    }

    pub(crate) fn mcp_enabled(&self) -> bool {
        self.mcp.load(Relaxed)
    }

    /// Queries allowed to run at once.
    pub fn max_concurrent_queries(&self) -> usize {
        *self.max_concurrent_queries.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn env(&self) -> kairox_query::QueryEnv<'_> {
        kairox_query::QueryEnv { cache: Some(&self.cache), ..Default::default() }
    }
}

type Ctx = Arc<Api>;

/// How one HTTP listener is served.
#[derive(Clone)]
pub struct ApiOptions {
    pub security: Arc<Security>,
    /// Mark the session cookie `Secure` (HTTPS).
    pub secure_cookie: bool,
    /// Directory of the built web UI (`frontend/dist`); `None` serves no UI.
    pub ui_dir: Option<PathBuf>,
    /// Serve the login, password and API key endpoints. Off on the data
    /// listener when a separate admin listener is configured.
    pub admin: bool,
    /// Background jobs (export, import, backup), served with the admin
    /// endpoints. `None` serves no job endpoints.
    pub jobs: Option<kairox_jobs::Jobs>,
}

/// The API in passwordless mode with in-memory security records and no UI
/// (tests and embedding).
pub fn router(store: AppState) -> Router {
    router_with(
        Api::new(store, Limits::default()),
        ApiOptions {
            security: Arc::new(Security::in_memory(AccessMode::Passwordless)),
            secure_cookie: false,
            ui_dir: None,
            admin: true,
            jobs: None,
        },
    )
}

/// What the web UI may load: only its own files (scripts, styles, fonts,
/// images) and the API on the same server. No inline or third-party
/// scripts; inline styles stay allowed (the UI sets element styles, and
/// charts size their canvas), `data:` images for the theme's icons, `blob:`
/// for downloads made in the browser (CSV export). Pages may not be framed.
pub const CONTENT_SECURITY_POLICY: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; \
     img-src 'self' data: blob:; font-src 'self' data:; connect-src 'self'; object-src 'none'; base-uri 'self'; \
     form-action 'self'; frame-ancestors 'none'";

/// Browser features the UI never uses, turned off.
pub const PERMISSIONS_POLICY: &str = "camera=(), microphone=(), geolocation=(), payment=(), usb=(), serial=()";

pub fn router_with(api: Arc<Api>, opts: ApiOptions) -> Router {
    let auth_state = auth::AuthState::new(opts.security.clone(), opts.secure_cookie);
    let settings = api.settings.get().cloned();
    let data = data_routes(api.clone());
    let checked = data.clone().layer(axum::middleware::from_fn_with_state(auth_state.clone(), auth::middleware));
    let mut app = data.merge(mcp::routes(api.clone(), opts.security.clone(), checked));
    if opts.admin {
        app = app
            .merge(auth::routes(auth_state.clone()))
            .merge(accounts::routes(auth_state.clone()))
            .merge(certauth::routes(auth_state.clone()))
            .merge(connect::admin_routes())
            .merge(alerts::routes(api));
        if let Some(s) = settings {
            app = app.merge(settings::routes(s));
        }
        if let Some(j) = opts.jobs {
            app = app.merge(jobs::routes(jobs::JobsState { jobs: j, security: opts.security.clone() }));
        }
    }
    // Unknown API paths answer 404 JSON, never the UI's index.html.
    app = app.route("/api/{*rest}", axum::routing::any(api_not_found));
    if let Some(dir) = opts.ui_dir {
        let index = dir.join("index.html");
        // Client-side routes (`/explorer`, ...) fall back to index.html.
        let ui = tower_http::services::ServeDir::new(dir).fallback(tower_http::services::ServeFile::new(index));
        app = app.fallback_service(ui);
    }
    use axum::http::{HeaderName, HeaderValue, header};
    use tower_http::set_header::SetResponseHeaderLayer;
    let hdr = |name: HeaderName, value: &'static str| {
        SetResponseHeaderLayer::if_not_present(name, HeaderValue::from_static(value))
    };
    if opts.secure_cookie {
        app = app.layer(hdr(header::STRICT_TRANSPORT_SECURITY, "max-age=31536000"));
    }
    app.layer(hdr(header::X_FRAME_OPTIONS, "DENY"))
        .layer(hdr(header::CONTENT_SECURITY_POLICY, CONTENT_SECURITY_POLICY))
        .layer(hdr(HeaderName::from_static("permissions-policy"), PERMISSIONS_POLICY))
        .layer(hdr(HeaderName::from_static("cross-origin-opener-policy"), "same-origin"))
        .layer(hdr(header::X_CONTENT_TYPE_OPTIONS, "nosniff"))
        // Same-origin requests keep their Referer (a fallback for the
        // Origin check on changes); other sites never see one.
        .layer(hdr(header::REFERRER_POLICY, "same-origin"))
        .layer(axum::middleware::from_fn_with_state(auth_state, auth::middleware))
        .layer(RequestDecompressionLayer::new())
        .layer(axum::extract::DefaultBodyLimit::max(BODY_LIMIT))
}

fn data_routes(api: Ctx) -> Router {
    Router::new()
        .route("/api/v1/datapoints", post(write))
        .route("/api/v1/datapoints/query", post(query))
        .route("/api/v1/datapoints/query/tags", post(query_tags))
        .route("/api/v1/datapoints/delete", post(delete_points))
        .route("/api/v1/datapoints/corrections", post(corrections::correct))
        .route("/api/v1/events", post(events::save))
        .route("/api/v1/events/query", post(events::query))
        .route("/api/v1/events/count", post(events::count))
        .route("/api/v1/events/streams", get(events::streams))
        .route("/api/v1/events/streams/{stream}", axum::routing::put(events::set_stream))
        .route("/api/v1/alarms", post(events::save_alarms))
        .route("/api/v1/alarms/active", post(events::active_alarms))
        .route("/api/v1/alarms/query", post(events::query_alarms))
        .route("/api/v1/alarms/history", post(events::alarm_history))
        .route("/api/v1/events/addon", get(events::addon_get).post(events::addon_install).delete(events::addon_remove))
        .route("/api/v1/annotations", post(annotations::create))
        .route("/api/v1/annotations/query", post(annotations::query))
        .route("/api/v1/annotations/{id}", delete(annotations::delete))
        .route("/api/v1/datapoints/corrections/query", post(corrections::history))
        .route("/api/v1/metric/{name}", delete(delete_metric))
        .route("/api/v1/metricnames", get(metric_names))
        .route("/api/v1/tagnames", get(tag_names))
        .route("/api/v1/tagvalues", get(tag_values))
        .route("/api/v1/metadata/{service}", get(meta_service_keys))
        .route("/api/v1/metadata/{service}/{key}", get(meta_keys))
        .route("/api/v1/metadata/{service}/{key}/{name}", get(meta_get).post(meta_put).delete(meta_delete))
        .route("/api/v1/rollups", get(rollups::list).post(rollups::create))
        .route("/api/v1/rollups/status/{id}", get(rollups::status))
        .route("/api/v1/rollups/{id}", get(rollups::get_one).put(rollups::update).delete(rollups::remove))
        .route("/api/v1/rollups/{id}/run", post(rollups::run_now))
        .route("/api/v1/assets", get(assets::list).post(assets::create))
        .route("/api/v1/assets/levels", get(assets::levels))
        .route("/api/v1/assets/{id}", get(assets::get_one).put(assets::update).delete(assets::remove))
        .route("/api/v1/assets/{id}/values", get(assets::values))
        .route("/api/v1/compression", get(compression::list))
        .route("/api/v1/compression/rules", post(compression::put))
        .route("/api/v1/compression/rules/{metric}", delete(compression::remove))
        .route("/api/v1/compression/stats", get(compression::stats))
        .route("/api/v1/compression/preview", post(compression::preview))
        .route("/api/v1/type-locks", get(type_locks::list).post(type_locks::put))
        .route("/api/v1/type-locks/{metric}", delete(type_locks::remove))
        .route("/api/v1/features", get(features::all))
        .route("/api/v1/features/{name}", get(features::one))
        .route("/api/v1/version", get(version))
        .route("/api/v1/openapi.json", get(openapi_json))
        .route("/api/v1/health/check", get(health))
        .route("/api/v1/health/status", get(status))
        .route("/api/v1/stats", get(stats::get))
        .route("/api/v1/cluster", get(cluster::get))
        .route("/api/v1/cluster/storage", get(cluster::storage))
        .route("/api/v1/connectors/about", get(connect::about))
        .route("/api/v1/connectors/requests", post(connect::ask))
        .route("/api/v1/connectors/requests/{id}/key", post(connect::collect))
        .route("/api/v1/cluster/start", get(join::start_address_get).post(join::start))
        .route("/api/v1/cluster/join-key", get(join::get_key).post(join::issue_key))
        .route("/api/v1/cluster/find", post(join::find))
        .route("/api/v1/cluster/add", post(join::add))
        .route("/api/v1/cluster/about", get(join::about))
        .route("/api/v1/cluster/join-request", post(join::join_request))
        .route("/api/v1/cluster/nearby", get(join::nearby))
        .route("/api/v1/cluster/join", post(join::join))
        .route("/api/v1/cluster/joining", get(join::joining).post(join::wait).delete(join::stop_waiting))
        .route("/api/v1/cluster/joining/hello", post(join::hello))
        .route("/api/v1/cluster/joining/accept", post(join::accept))
        .route("/api/v1/cluster/members/{id}/remove", post(join::remove_member))
        .route("/api/v1/cluster/members/{id}/role", post(join::change_role))
        .route("/api/v1/cluster/storage/control", get(storage_join::control))
        .route("/api/v1/cluster/storage/copies", post(storage_join::set_copies))
        .route("/api/v1/queries", get(running::list))
        .route("/api/v1/queries/{id}", delete(running::kill))
        .route("/metrics", get(prometheus))
        .with_state(api)
}

async fn api_not_found(uri: axum::http::Uri) -> Response {
    errors(StatusCode::NOT_FOUND, vec![format!("no such endpoint: {}", uri.path())])
}

fn errors(code: StatusCode, errs: Vec<String>) -> Response {
    (code, Json(json!({ "errors": errs }))).into_response()
}

fn parse_json(body: &Bytes) -> Result<serde_json::Value, Response> {
    serde_json::from_slice(body).map_err(|e| errors(StatusCode::BAD_REQUEST, vec![format!("Invalid json: {e}")]))
}

fn parse_query(body: &Bytes) -> Result<kairox_query::QueryRequest, Response> {
    let body = parse_json(body)?;
    serde_json::from_value(body).map_err(|e| errors(StatusCode::BAD_REQUEST, vec![format!("Invalid query: {e}")]))
}

pub(crate) fn storage_error(e: kairox_core::Error) -> Response {
    let code = match e {
        // Backpressure: tell clients to retry instead of dropping data.
        kairox_core::Error::Unavailable(_) | kairox_core::Error::Busy(_) => StatusCode::SERVICE_UNAVAILABLE,
        // Reachable storage that did not answer in time (a large query).
        kairox_core::Error::Timeout(_) => StatusCode::GATEWAY_TIMEOUT,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    errors(code, vec![e.to_string()])
}

fn query_error(e: QueryError) -> Response {
    match e {
        QueryError::Invalid(e) => errors(StatusCode::BAD_REQUEST, e),
        QueryError::Storage(e) => storage_error(e),
        QueryError::TooManyPoints(n) => errors(
            StatusCode::PAYLOAD_TOO_LARGE,
            vec![format!(
                "the query reads more than {n} points, the most allowed for this caller; narrow the time range or the tags (limit set under Security, Limits)"
            )],
        ),
        // Only asked for by `query`, which runs it again.
        QueryError::Long => errors(StatusCode::SERVICE_UNAVAILABLE, vec!["long query; retry shortly".into()]),
    }
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// The caller's per-metric access, when the auth layer is present.
pub(crate) type AccessExt = Option<axum::Extension<auth::Access>>;

async fn write(State(api): State<Ctx>, access: AccessExt, body: Bytes) -> Response {
    let m = &api.metrics;
    m.write_requests.fetch_add(1, Relaxed);
    let parsed = match parse_json(&body) {
        Ok(b) => api.parse_points(&b).await.map_err(|e| errors(StatusCode::BAD_REQUEST, e)),
        Err(r) => Err(r),
    };
    let (batches, refused) = match parsed {
        Ok(p) => p,
        Err(r) => {
            m.write_rejected.fetch_add(1, Relaxed);
            return r;
        }
    };
    if let Some(e) = batches.iter().find_map(|b| kairox_query::corrections::check_name(&b.name).err()) {
        m.write_rejected.fetch_add(1, Relaxed);
        return errors(StatusCode::BAD_REQUEST, vec![e]);
    }
    // The whole batch is refused if any series in it is (nothing is half
    // written); rules with tag conditions allow only some series.
    if let Err(r) = auth::check_series(&access, batches.iter().map(|b| (b.name.as_str(), &b.tags)), Permission::Write) {
        m.write_rejected.fetch_add(1, Relaxed);
        return r;
    }
    if let Err(r) = api.check_ingest_rate(&access, &batches) {
        return r;
    }
    let saved = batches.iter().map(|b| b.points.len()).sum();
    match api.ingest(batches).await {
        Ok(_) if refused.points > 0 => {
            m.write_rejected.fetch_add(1, Relaxed);
            errors(StatusCode::BAD_REQUEST, type_locks::refusal(refused, saved))
        }
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => storage_error(e),
    }
}

/// Count points stamped further ahead of the server clock than
/// `max_clock_drift` and log the worst one at most once a minute. A client
/// whose clock runs ahead writes data that later queries for "now" miss.
fn check_clock_drift(api: &Api, batches: &[kairox_core::WriteBatch]) {
    let now = now_ms();
    let limit = now + api.max_clock_drift_ms.load(Relaxed) as i64;
    let mut ahead = 0u64;
    let mut worst: Option<(&str, i64)> = None;
    for b in batches {
        for ts in b.points.iter().map(|p| p.ts) {
            if ts > limit {
                ahead += 1;
                if worst.is_none_or(|(_, w)| ts > w) {
                    worst = Some((&b.name, ts));
                }
            }
        }
    }
    let Some((metric, ts)) = worst else { return };
    let m = &api.metrics;
    m.future_points.fetch_add(ahead, Relaxed);
    m.max_future_ms.fetch_max(ts - now, Relaxed);
    let last = api.last_drift_log.load(Relaxed);
    if now - last >= 60_000 && api.last_drift_log.compare_exchange(last, now, Relaxed, Relaxed).is_ok() {
        tracing::warn!(
            metric,
            points = ahead,
            ahead_seconds = (ts - now) / 1000,
            "clock drift: points are timestamped ahead of the server clock; check the sender's clock (NTP)"
        );
    }
}

/// Who sent a request, for the running query list.
type Caller = Option<axum::Extension<kairox_auth::Principal>>;

/// What a query is, for the running query list, and the caller's limits.
struct QueryInfo {
    kind: &'static str,
    metrics: Vec<String>,
    principal: String,
    limits: kairox_auth::LimitValues,
}

impl QueryInfo {
    fn new(kind: &'static str, req: &kairox_query::QueryRequest, caller: Caller, access: &AccessExt) -> Self {
        QueryInfo {
            kind,
            metrics: req.metrics.iter().map(|m| m.name.clone()).collect(),
            principal: caller.map_or_else(|| "anonymous".into(), |p| p.0.label()),
            limits: limits_of(access),
        }
    }
}

/// The caller's per-user, group or key limits ([`quota`]).
fn limits_of(access: &AccessExt) -> kairox_auth::LimitValues {
    access.as_ref().map(|a| a.security.limits_of(&a.principal)).unwrap_or_default()
}

impl Api {
    /// 429 when the caller's ingest rate is used up ([`quota`]).
    pub(crate) fn check_ingest_rate(
        &self,
        access: &AccessExt,
        batches: &[kairox_core::WriteBatch],
    ) -> Result<(), Response> {
        let Some(a) = access else { return Ok(()) };
        self.check_ingest_rate_of(&a.security, &a.principal, batches)
    }

    /// [`Api::check_ingest_rate`] for a known caller.
    pub(crate) fn check_ingest_rate_of(
        &self,
        security: &kairox_auth::Security,
        principal: &kairox_auth::Principal,
        batches: &[kairox_core::WriteBatch],
    ) -> Result<(), Response> {
        let limits = security.limits_of(principal);
        if limits.ingest_points_per_second.is_none() {
            return Ok(());
        }
        let points = batches.iter().map(|b| b.points.len()).sum();
        self.quotas.ingest(&principal.label(), &limits, points)
    }
}

/// Check the caller may `perm` every metric of a query; `save_as` targets
/// also need write access.
fn check_query(access: &AccessExt, req: &kairox_query::QueryRequest, perm: Permission) -> Result<(), Response> {
    auth::check_access(access, req.metrics.iter().map(|m| m.name.as_str()), perm)?;
    let targets = req
        .metrics
        .iter()
        .flat_map(|m| m.aggregators.iter())
        .filter(|a| a.name == "save_as")
        .filter_map(|a| a.metric_name.as_deref());
    auth::check_access(access, targets, Permission::Write)
}

/// Run one query under a `place`, with metrics, listed as running until it
/// ends; `DELETE /api/v1/queries/{id}` stops it.
async fn run_query<'a, T>(
    api: &'a Api,
    info: QueryInfo,
    place: &Place<'a>,
    f: impl Future<Output = Result<T, QueryError>>,
) -> Result<T, Response> {
    let _mine = api.quotas.start_query(&info.principal, &info.limits)?;
    place.take(api).await?;
    let who = info.principal.clone();
    let max_time = info.limits.max_query_seconds;
    let f = admission::within(max_time.map(|s| Duration::from_secs(s.into())), place, f);
    let m = &api.metrics;
    m.queries.fetch_add(1, Relaxed);
    m.queries_in_flight.fetch_add(1, Relaxed);
    let reg = api.running.register(info.kind, info.metrics, info.principal, now_ms());
    let t = Instant::now();
    let r = tokio::select! {
        r = f => Some(r),
        _ = reg.cancel.notified() => None,
    };
    drop(reg);
    let ran = t.elapsed().saturating_sub(place.waited()).as_micros() as u64;
    m.query_micros.fetch_add(ran, Relaxed);
    m.queries_in_flight.fetch_sub(1, Relaxed);
    let r = match r {
        Some(None) => {
            m.query_errors.fetch_add(1, Relaxed);
            api.quotas.hit(quota::Limit::QueryTime, &who);
            let s = max_time.unwrap_or_default();
            return Err(errors(
                StatusCode::GATEWAY_TIMEOUT,
                vec![format!(
                    "the query ran longer than {s} s, the most allowed for this caller, and was stopped; narrow the time range or the tags (limit set under Security, Limits)"
                )],
            ));
        }
        Some(Some(r)) => Some(r),
        None => None,
    };
    if let Some(Err(QueryError::TooManyPoints(_))) = &r {
        api.quotas.hit(quota::Limit::QueryPoints, &who);
    }
    let Some(r) = r else {
        m.query_errors.fetch_add(1, Relaxed);
        return Err(errors(StatusCode::CONFLICT, vec!["query cancelled".into()]));
    };
    r.map_err(|e| {
        m.query_errors.fetch_add(1, Relaxed);
        query_error(e)
    })
}

async fn query(
    State(api): State<Ctx>,
    may_write: Option<axum::Extension<auth::MayWrite>>,
    caller: Caller,
    access: AccessExt,
    body: Bytes,
) -> Response {
    let req = match parse_query(&body) {
        Ok(r) => r,
        Err(r) => return r,
    };
    if let Err(r) = check_query(&access, &req, Permission::Read) {
        return r;
    }
    // save_as writes a new metric, so it needs write access. Without the
    // auth layer (embedded use, tests) everything is allowed.
    if req.writes() && matches!(may_write, Some(axum::Extension(auth::MayWrite(false)))) {
        return errors(StatusCode::FORBIDDEN, vec!["save_as needs write access".into()]);
    }
    let info = QueryInfo::new("query", &req, caller, &access);
    // A caller limited to some series reads through its rules, past the
    // query cache (which holds what other callers read).
    let by_series = access.as_ref().is_some_and(|a| a.by_series());
    let store = auth::store_for(&access, &live::store(&api));
    let mut env = if by_series { kairox_query::QueryEnv::default() } else { api.env() };
    env.max_points = info.limits.max_points_per_query;
    let beast = api.beast_mode();
    env.all_cores = beast;
    env.long_after = beast.then_some(admission::LONG_QUERY_POINTS);
    let place = Place::default();
    // Timed while the query has its place: waiting for one is not part of the query time.
    let timed = async {
        let (now, t) = (now_ms(), Instant::now());
        match kairox_query::execute_with(store.as_ref(), req, now, env).await {
            Err(QueryError::Long) => {}
            r => return Ok(Ok((r?, t.elapsed()))),
        }
        // Start again as a long query: what it read so far is a small part.
        if let Err(r) = place.take_long(&api).await {
            return Ok(Err(r));
        }
        let req = match parse_query(&body) {
            Ok(r) => r,
            Err(r) => return Ok(Err(r)),
        };
        let t = Instant::now();
        let env = kairox_query::QueryEnv { long_after: None, ..env };
        let v = kairox_query::execute_with(store.as_ref(), req, now, env).await?;
        Ok(Ok((v, t.elapsed())))
    };
    match kairox_storage::partial::scope(run_query(&api, info, &place, timed)).await {
        (Ok(Err(r)), _) => r,
        (Ok(Ok((v, took))), partial) => timing_header(partial_header(Json(v).into_response(), partial), took),
        (Err(r), _) => r,
    }
}

/// Say how long the query itself took (reading and aggregating), without
/// writing and sending the answer. Browsers show this header in their tools.
fn timing_header(mut r: Response, took: Duration) -> Response {
    let ms = took.as_secs_f64() * 1000.0;
    if let Ok(v) = axum::http::HeaderValue::from_str(&format!("query;dur={ms:.1}")) {
        r.headers_mut().insert(TIMING_HEADER, v);
    }
    r
}

/// Response header with the query time: `query;dur=<milliseconds>`.
pub const TIMING_HEADER: &str = "server-timing";

/// Mark an answer made without the storage backend (it was down; only the
/// points still in the write-ahead log are in it).
fn partial_header(mut r: Response, partial: bool) -> Response {
    if partial {
        r.headers_mut()
            .insert(PARTIAL_HEADER, axum::http::HeaderValue::from_static(kairox_storage::partial::STORAGE_UNAVAILABLE));
    }
    r
}

/// Response header on query answers that are not complete.
pub const PARTIAL_HEADER: &str = "x-kairox-partial";

async fn query_tags(State(api): State<Ctx>, caller: Caller, access: AccessExt, body: Bytes) -> Response {
    let req = match parse_query(&body) {
        Ok(r) => r,
        Err(r) => return r,
    };
    if let Err(r) = check_query(&access, &req, Permission::Read) {
        return r;
    }
    let info = QueryInfo::new("query_tags", &req, caller, &access);
    let store = auth::store_for(&access, &live::store(&api));
    let place = Place::default();
    let run = run_query(&api, info, &place, kairox_query::query_tags(store.as_ref(), req, now_ms()));
    match kairox_storage::partial::scope(run).await {
        (Ok(v), partial) => partial_header(Json(v).into_response(), partial),
        (Err(r), _) => r,
    }
}

async fn delete_points(State(api): State<Ctx>, caller: Caller, access: AccessExt, body: Bytes) -> Response {
    let req = match parse_query(&body) {
        Ok(r) => r,
        Err(r) => return r,
    };
    let admin = caller.as_ref().is_some_and(|axum::Extension(p)| p.is_admin());
    if !admin && req.metrics.iter().any(|m| m.name.starts_with(kairox_query::corrections::RESERVED)) {
        return errors(StatusCode::FORBIDDEN, vec!["deleting KairoX's own metrics needs admin".into()]);
    }
    if let Err(r) = check_query(&access, &req, Permission::Write) {
        return r;
    }
    let names: Vec<String> = req.metrics.iter().map(|m| m.name.clone()).collect();
    let info = QueryInfo::new("delete", &req, caller, &access);
    // Rules with tag conditions: only the series they allow are deleted.
    let store = auth::store_for(&access, &live::store(&api));
    let place = Place::default();
    let run = kairox_query::delete_with(store.as_ref(), req, now_ms(), api.env());
    match run_query(&api, info, &place, run).await {
        Ok(()) => auth::noted(StatusCode::NO_CONTENT.into_response(), Some(names.join(", ")), ""),
        Err(r) => r,
    }
}

async fn delete_metric(State(api): State<Ctx>, access: AccessExt, Path(name): Path<String>) -> Response {
    // KairoX's own metrics (correction history): administrators only.
    if name.starts_with(kairox_query::corrections::RESERVED)
        && let Some(a) = &access
        && let Err(r) = a.admin()
    {
        return r;
    }
    if let Err(r) = auth::check_access(&access, [name.as_str()], Permission::Write) {
        return r;
    }
    if let Some(a) = &access
        && !a.security.series_scope(&a.principal, &name, Permission::Write).is_all()
    {
        return errors(
            StatusCode::FORBIDDEN,
            vec![format!(
                "your rules allow only some series of '{name}': delete those with POST /api/v1/datapoints/delete and tags"
            )],
        );
    }
    match live::store(&api).delete_metric(&name).await {
        Ok(()) => {
            api.cache.invalidate(&name);
            // Without its data the metric is new again, and so without a lock.
            if api.type_locks.of(&name).is_some()
                && let Err(e) = api.remove_lock(&name).await
            {
                return storage_error(e);
            }
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => storage_error(e),
    }
}

fn results(r: kairox_core::Result<Vec<String>>) -> Response {
    match r {
        Ok(names) => Json(json!({ "results": names })).into_response(),
        Err(e) => storage_error(e),
    }
}

async fn metric_names(State(api): State<Ctx>, access: AccessExt, Query(q): Query<HashMap<String, String>>) -> Response {
    // With tag conditions, a metric is listed only if the caller may see
    // one of its series.
    let store = auth::store_for(&access, &api.store);
    let r = store.metric_names().await.map(|mut names| {
        match q.get("prefix") {
            Some(prefix) => names.retain(|n| n.starts_with(prefix.as_str())),
            // KairoX's own metrics (correction history) only when asked for.
            None => names.retain(|n| !n.starts_with(kairox_query::corrections::RESERVED)),
        }
        // Only the metrics the caller may read are listed.
        match &access {
            Some(a) => a.readable(names),
            None => names,
        }
    });
    results(r)
}

// KairosDB metadata API: a small key-value store grouped by service and
// service key. Values are plain text.

/// Largest metadata value. GUESS: 1 MiB; KairosDB has no limit.
const META_VALUE_LIMIT: usize = 1 << 20;

async fn meta_service_keys(State(api): State<Ctx>, access: AccessExt, Path(service): Path<String>) -> Response {
    if let Err(r) = meta_allowed(&access, &service) {
        return r;
    }
    results(api.store.meta_service_keys(&service).await)
}

async fn meta_keys(
    State(api): State<Ctx>,
    access: AccessExt,
    Path((service, key)): Path<(String, String)>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = meta_allowed(&access, &service) {
        return r;
    }
    results(api.store.meta_keys(&service, &key).await.map(|mut keys| {
        if let Some(prefix) = q.get("startsWith") {
            keys.retain(|k| k.starts_with(prefix.as_str()));
        }
        keys
    }))
}

async fn meta_get(
    State(api): State<Ctx>,
    access: AccessExt,
    Path((service, key, name)): Path<(String, String, String)>,
    headers: axum::http::HeaderMap,
) -> Response {
    if let Err(r) = meta_allowed(&access, &service) {
        return r;
    }
    match api.store.meta_get(&service, &key, &name).await {
        Ok(Some(v)) => ([(axum::http::header::CONTENT_TYPE, "text/plain; charset=utf-8")], v).into_response(),
        // KairosDB sends the error text only to clients that did not ask for plain text.
        Ok(None) if headers.get("accept").is_some_and(|a| a.as_bytes().starts_with(b"text/plain")) => {
            StatusCode::NOT_FOUND.into_response()
        }
        Ok(None) => errors(StatusCode::NOT_FOUND, vec!["Key not found".into()]),
        Err(e) => storage_error(e),
    }
}

/// Services starting with `_` hold KairoX's own records (roll-ups, alert
/// rules, assets): only an administrator reads or changes them here. The
/// middleware checks this too, from the path.
fn meta_allowed(access: &AccessExt, service: &str) -> Result<(), Response> {
    match access {
        Some(a) if service.starts_with('_') => a.admin(),
        _ => Ok(()),
    }
}

async fn meta_put(
    State(api): State<Ctx>,
    access: AccessExt,
    Path((service, key, name)): Path<(String, String, String)>,
    body: Bytes,
) -> Response {
    if let Err(r) = meta_allowed(&access, &service) {
        return r;
    }
    if body.len() > META_VALUE_LIMIT {
        return errors(StatusCode::PAYLOAD_TOO_LARGE, vec![format!("a value may be at most {META_VALUE_LIMIT} bytes")]);
    }
    let Ok(value) = std::str::from_utf8(&body) else {
        return errors(StatusCode::BAD_REQUEST, vec!["the value must be UTF-8 text".into()]);
    };
    match api.store.meta_put(&service, &key, &name, value).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => storage_error(e),
    }
}

async fn meta_delete(
    State(api): State<Ctx>,
    access: AccessExt,
    Path((service, key, name)): Path<(String, String, String)>,
) -> Response {
    if let Err(r) = meta_allowed(&access, &service) {
        return r;
    }
    match api.store.meta_delete(&service, &key, &name).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => storage_error(e),
    }
}

/// The store tag listings read: a caller who may not read every series
/// sees only the tags of the series it may read.
fn listing_store(api: &Api, access: &AccessExt) -> AppState {
    match access {
        Some(a) if !a.unrestricted(Permission::Read) => a.scoped(&api.store),
        _ => api.store.clone(),
    }
}

async fn tag_names(State(api): State<Ctx>, access: AccessExt) -> Response {
    results(listing_store(&api, &access).tag_names().await)
}

async fn tag_values(State(api): State<Ctx>, access: AccessExt) -> Response {
    results(listing_store(&api, &access).tag_values().await)
}

async fn openapi_json() -> impl IntoResponse {
    static SPEC: std::sync::LazyLock<String> = std::sync::LazyLock::new(openapi::json);
    ([(axum::http::header::CONTENT_TYPE, "application/json")], SPEC.as_str())
}

async fn version() -> Json<serde_json::Value> {
    Json(json!({ "version": VERSION }))
}

async fn health(State(api): State<Ctx>) -> StatusCode {
    match api.store.health().await {
        Ok(()) => StatusCode::NO_CONTENT,
        Err(e) => {
            tracing::warn!(error = %e, "health check failed");
            StatusCode::SERVICE_UNAVAILABLE
        }
    }
}

async fn status(State(api): State<Ctx>) -> Json<serde_json::Value> {
    Json(json!(api.store.status().await))
}

async fn prometheus(State(api): State<Ctx>) -> Response {
    let mut body = api.metrics.render(&api.store.metrics());
    api.quotas.render(&mut body);
    let c = api.cache.stats();
    for (name, help, counter, v) in [
        ("kairox_query_cache_hits_total", "Metric reads answered from the query cache", true, c.hits as f64),
        ("kairox_query_cache_misses_total", "Metric reads with cache_time that read storage", true, c.misses as f64),
        ("kairox_query_cache_points", "Points held in the query cache", false, c.points as f64),
    ] {
        metrics::sample(&mut body, name, help, counter, v);
    }
    let z = api.compressor.stats();
    for (name, help, counter, v) in [
        (
            "kairox_compression_received_total",
            "Values received by metrics with a compression rule",
            true,
            z.received as f64,
        ),
        ("kairox_compression_stored_total", "Values stored by compression rules", true, z.stored as f64),
        ("kairox_compression_held", "Values held in memory by the swinging door", false, z.held as f64),
        ("kairox_compression_series", "Series with compression state", false, z.series as f64),
        (
            "kairox_compression_untracked_total",
            "Values not compressed because the series limit was reached",
            true,
            z.untracked as f64,
        ),
    ] {
        metrics::sample(&mut body, name, help, counter, v);
    }
    for (name, help, v) in [
        ("kairox_beast_mode", "1 while long queries use every core, one after the other", i64::from(api.beast_mode())),
        ("kairox_long_queries_waiting", "Long queries waiting for their turn (beast mode)", api.long_queries_waiting()),
    ] {
        metrics::sample(&mut body, name, help, false, v as f64);
    }
    if let Some(d) = api.jobs.get().and_then(|j| j.daily_compression()) {
        for (name, help, v) in [
            ("kairox_daily_compression", "1 while stored history is compressed at least once a day", d.on),
            ("kairox_daily_compression_failed", "1 when the last daily compression failed", d.failed),
        ] {
            metrics::sample(&mut body, name, help, false, f64::from(u8::from(v)));
        }
    }
    api.connectors.render(&mut body);
    cluster::render(&api, &mut body);
    ([(axum::http::header::CONTENT_TYPE, "text/plain; version=0.0.4")], body).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn query_time_limit_stops_a_query() {
        let api = Api::new(Arc::new(kairox_storage::memory::MemoryStore::new()), Limits::default());
        let info = QueryInfo {
            kind: "query",
            metrics: vec![],
            principal: "user:slow".into(),
            limits: kairox_auth::LimitValues { max_query_seconds: Some(1), ..Default::default() },
        };
        let t = Instant::now();
        let never = std::future::pending::<Result<(), QueryError>>();
        let place = Place::default();
        let r = run_query(&api, info, &place, never).await.err().unwrap();
        assert_eq!(r.status(), StatusCode::GATEWAY_TIMEOUT);
        assert!(t.elapsed() >= Duration::from_secs(1));
        let mut out = String::new();
        api.quotas.render(&mut out);
        assert!(out.contains("limit=\"query_time\",principal=\"user:slow\"} 1"), "{out}");
        assert_eq!(api.running.list().len(), 0, "no longer listed as running");
    }

    fn api_with(places: usize, long_wait: Duration) -> Arc<Api> {
        let store = Arc::new(kairox_storage::memory::MemoryStore::new());
        let limits = Limits {
            max_concurrent_queries: places,
            query_queue_timeout: Duration::from_millis(200),
            beast_mode: true,
            long_query_wait: long_wait,
            ..Default::default()
        };
        Api::new(store, limits)
    }

    #[tokio::test]
    async fn long_queries_wait_in_their_own_line() {
        let api = api_with(1, Duration::from_millis(200));
        let first = Place::default();
        first.take(&api).await.unwrap();
        let second = Place::default();
        assert!(second.take(&api).await.is_err(), "the only place is taken");
        first.take_long(&api).await.unwrap();
        second.take(&api).await.expect("a long query gives its place back");

        // One long query at a time; the next waits, holding no normal place.
        let refused = tokio::join!(second.take_long(&api), async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            assert_eq!(api.long_queries_waiting(), 1);
            Place::default().take(&api).await.expect("short queries still run");
        });
        assert_eq!(refused.0.err().unwrap().status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(api.long_queries_waiting(), 0);
        assert!(second.waited() >= Duration::from_millis(200));
        drop(first);
        second.take_long(&api).await.expect("its turn");
    }

    #[tokio::test]
    async fn waiting_for_a_turn_does_not_use_up_the_time_limit() {
        let api = api_with(2, Duration::from_secs(5));
        let running = Place::default();
        running.take_long(&api).await.unwrap();
        let place = Place::default();
        let work = async {
            place.take_long(&api).await.unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        let limit = Some(Duration::from_millis(300));
        let (r, _) = tokio::join!(admission::within(limit, &place, work), async {
            tokio::time::sleep(Duration::from_millis(700)).await;
            drop(running);
        });
        assert!(r.is_some(), "700 ms of waiting are not counted");
        assert!(admission::within(limit, &place, std::future::pending::<()>()).await.is_none());
    }
}
