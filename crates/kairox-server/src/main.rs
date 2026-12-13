//! `kairox` server binary.
//!
//! ```text
//! kairox [--config /etc/kairox/kairox.toml]
//! ```
//! Environment: `KAIROX_CONFIG`, `KAIROX_LISTEN`, `KAIROX_ADMIN_LISTEN`,
//! `KAIROX_CONNECTORS_LISTEN` (enables the connector gRPC listener),
//! `KAIROX_DATA_DIR`, `KAIROX_CASSANDRA` (comma-separated contact points;
//! selects the Cassandra backend), `KAIROX_ACCESS_MODE`, `KAIROX_UI_DIR`,
//! `KAIROX_CASSANDRA_PASSWORD`, `KAIROX_KAFKA_BROKERS`, `KAIROX_KAFKA_CONSUMER_INDEX`,
//! `RUST_LOG`.
//!
//! Signals: SIGTERM / Ctrl-C shut down gracefully; SIGHUP reloads TLS
//! certificates.

mod config;

use config::{Backend, Config, TlsFiles};
use kairox_auth::{AuditEvent, AuditQuery, AuditStore, FileAuditStore, FileStore, Outcome, SecretStore, Security};
use kairox_storage::buffered::{BufferConfig, BufferedStore};
use kairox_storage::memory::MemoryStore;
use kairox_storage_cassandra::CassandraStore;
use kairox_wal::WalConfig;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

/// Security records in `kairos_security.kv`, shared by all nodes.
struct CassandraSecrets(Arc<CassandraStore>);

#[async_trait::async_trait]
impl SecretStore for CassandraSecrets {
    async fn list(&self) -> kairox_core::Result<Vec<(String, String)>> {
        self.0.kv_list().await
    }
    async fn put(&self, key: &str, value: &str) -> kairox_core::Result<()> {
        self.0.kv_put(key, value).await
    }
    async fn delete(&self, key: &str) -> kairox_core::Result<()> {
        self.0.kv_delete(key).await
    }
}

/// Audit events in `kairos_security.audit_log`, one partition per day.
struct CassandraAudit {
    db: Arc<CassandraStore>,
    ttl_secs: i32,
    seq: std::sync::atomic::AtomicU64,
}

/// Days a query may scan, newest first.
const AUDIT_MAX_DAYS: i64 = 800;

#[async_trait::async_trait]
impl AuditStore for CassandraAudit {
    async fn append(&self, e: &AuditEvent) -> kairox_core::Result<()> {
        let n = self.seq.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let row = kairox_storage_cassandra::AuditRow {
            time: e.time,
            id: format!("{}-{n}", std::process::id()),
            actor: e.actor.clone(),
            action: e.action.clone(),
            target: e.target.clone(),
            outcome: e.outcome.as_str().into(),
            detail: e.detail.clone(),
            source: e.source.clone(),
        };
        self.db.audit_append(&row, self.ttl_secs).await
    }

    async fn query(&self, q: &AuditQuery) -> kairox_core::Result<Vec<AuditEvent>> {
        use kairox_storage_cassandra::audit_day;
        let mut out = Vec::new();
        let (first, last) = (audit_day(q.from), audit_day(q.to));
        let mut day = last;
        while day >= first && last - day < AUDIT_MAX_DAYS && out.len() < q.limit {
            for r in self.db.audit_rows(day, q.from, q.to).await? {
                let e = AuditEvent {
                    time: r.time,
                    actor: r.actor,
                    action: r.action,
                    target: r.target,
                    outcome: Outcome::parse(&r.outcome).unwrap_or(Outcome::Failed),
                    detail: r.detail,
                    source: r.source,
                };
                if q.matches(&e) {
                    out.push(e);
                    if out.len() >= q.limit {
                        break;
                    }
                }
            }
            day -= 1;
        }
        Ok(out)
    }
}

/// Job records in `<keyspace>.jobs`.
/// Reads KairosDB keyspaces for `import_kairosdb` jobs.
struct KairosDbOnCassandra(kairox_storage_cassandra::CassandraConfig);

struct KairosDbReader(kairox_storage_cassandra::kairosdb::KairosDbSource);

#[async_trait::async_trait]
impl kairox_jobs::kairosdb::KairosDbConnect for KairosDbOnCassandra {
    async fn connect(
        &self,
        contact_points: &[String],
        keyspace: &str,
    ) -> kairox_core::Result<Box<dyn kairox_jobs::kairosdb::KairosDbSource>> {
        let s = kairox_storage_cassandra::kairosdb::KairosDbSource::connect(&self.0, contact_points, keyspace).await?;
        Ok(Box::new(KairosDbReader(s)))
    }
}

#[async_trait::async_trait]
impl kairox_jobs::kairosdb::KairosDbSource for KairosDbReader {
    async fn metric_names(&self) -> kairox_core::Result<Vec<String>> {
        self.0.metric_names().await
    }
    async fn series(
        &self,
        metric: &str,
        start: i64,
        end: i64,
    ) -> kairox_core::Result<Vec<kairox_jobs::kairosdb::SourceSeries>> {
        Ok(self
            .0
            .series_rows(metric, start, end)
            .await?
            .into_iter()
            .map(|r| kairox_jobs::kairosdb::SourceSeries {
                metric: r.metric,
                row_time: r.row_time,
                data_type: r.data_type,
                tags: r.tags,
            })
            .collect())
    }
    fn supported(&self, data_type: &str) -> bool {
        kairox_storage_cassandra::kairosdb::supported(data_type)
    }
    async fn read(
        &self,
        s: &kairox_jobs::kairosdb::SourceSeries,
        start: i64,
        end: i64,
    ) -> kairox_core::Result<(kairox_core::WriteBatch, u64)> {
        let row = kairox_storage_cassandra::kairosdb::SourceRow {
            metric: s.metric.clone(),
            row_time: s.row_time,
            data_type: s.data_type.clone(),
            tags: s.tags.clone(),
        };
        self.0.read(&row, start, end).await
    }
}

struct CassandraJobs(Arc<CassandraStore>);

#[async_trait::async_trait]
impl SecretStore for CassandraJobs {
    async fn list(&self) -> kairox_core::Result<Vec<(String, String)>> {
        self.0.jobs_list().await
    }
    async fn put(&self, key: &str, value: &str) -> kairox_core::Result<()> {
        self.0.jobs_put(key, value).await
    }
    async fn delete(&self, key: &str) -> kairox_core::Result<()> {
        self.0.jobs_delete(key).await
    }
}

fn tls_config(files: &TlsFiles, alpn: &[&[u8]]) -> Result<Arc<kairox_api::tls::ServerConfig>, String> {
    kairox_api::tls::server_config(&files.cert_file, &files.key_file, alpn)
}

/// Where the HTTPS certificate comes from.
#[derive(Clone)]
enum CertSource {
    /// The admin's PEM files.
    Files(TlsFiles),
    /// The certificate KairoX makes itself in `dir`, for `names`.
    Auto { dir: PathBuf, names: Vec<String> },
}

impl CertSource {
    /// The files to load now, making or renewing the automatic certificate
    /// first. The flag is true when a new automatic certificate was made.
    fn files(&self) -> Result<(TlsFiles, bool), String> {
        match self {
            CertSource::Files(f) => Ok((f.clone(), false)),
            CertSource::Auto { dir, names } => {
                let c = kairox_api::tls::self_signed::ensure(dir, names)?;
                if c.created {
                    tracing::info!(
                        fingerprint = %c.fingerprint,
                        valid_until = %c.valid_until,
                        names = %c.names.join(", "),
                        cert_file = %c.cert_file.display(),
                        "made a new self-signed certificate"
                    );
                }
                Ok((TlsFiles { cert_file: c.cert_file, key_file: c.key_file }, c.created))
            }
        }
    }
}

/// Folder of the automatic certificate.
fn auto_cert_dir(cfg: &Config) -> PathBuf {
    cfg.node.data_dir.join("tls")
}

/// Names for the automatic certificate: this machine's, the listen
/// addresses when they are specific, and the admin's extra names.
fn auto_cert_names(cfg: &Config) -> Vec<String> {
    let mut extra = cfg.http.tls_names.clone();
    for addr in [Some(&cfg.http.listen), cfg.http.admin_listen.as_ref()].into_iter().flatten() {
        if let Ok(a) = addr.parse::<std::net::SocketAddr>()
            && !a.ip().is_unspecified()
        {
            extra.push(a.ip().to_string());
        }
    }
    kairox_api::tls::self_signed::default_names(&extra)
}

/// Certificate source for one listener: its own files, else the automatic
/// certificate when turned on, else none (plain text).
fn cert_source(files: Option<&TlsFiles>, auto: bool, cfg: &Config) -> Option<CertSource> {
    match files {
        Some(f) => {
            if auto {
                tracing::info!("certificate files are set; the automatic certificate is not used");
            }
            Some(CertSource::Files(f.clone()))
        }
        None if auto => Some(CertSource::Auto { dir: auto_cert_dir(cfg), names: auto_cert_names(cfg) }),
        None => None,
    }
}

/// Log what clients will see, so admins can compare fingerprints.
fn log_certificate(what: &str, files: &TlsFiles) {
    match kairox_api::tls::self_signed::file_fingerprint(&files.cert_file) {
        Ok(fp) => tracing::info!(cert_file = %files.cert_file.display(), fingerprint = %fp, "{what} certificate"),
        Err(e) => tracing::warn!("{what} certificate: {e}"),
    }
}

const HTTP_ALPN: &[&[u8]] = &[b"h2", b"http/1.1"];

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();

    if std::env::args().nth(1).as_deref() == Some("helper") {
        return run_helper().await;
    }
    let mut args = std::env::args().skip(1);
    let mut config_path: Option<PathBuf> = None;
    while let Some(a) = args.next() {
        match a.as_str() {
            "--config" | "-c" => config_path = args.next().map(PathBuf::from),
            "--version" | "-V" => {
                println!("kairox {}", env!("CARGO_PKG_VERSION"));
                return ExitCode::SUCCESS;
            }
            "--help" | "-h" => {
                println!("usage: kairox [--config <path>]  (default {})", config::DEFAULT_CONFIG_PATH);
                println!("       kairox helper   (the storage helper; runs next to Cassandra, see kairox-helper)");
                return ExitCode::SUCCESS;
            }
            other => {
                eprintln!("unknown argument: {other}");
                return ExitCode::from(2);
            }
        }
    }

    let config::Loaded { cfg, path, settings } = match Config::load(config_path.as_deref()) {
        Ok(c) => c,
        Err(e) => {
            tracing::error!("{e}");
            return ExitCode::FAILURE;
        }
    };
    tracing::info!(config = ?path, role = ?cfg.node.role, access_mode = ?cfg.security.access_mode, "starting kairox");
    if cfg.cluster.enabled {
        if let Err(e) = cfg.cluster.check() {
            tracing::error!("{e}");
            return ExitCode::FAILURE;
        }
        if cfg.storage.backend != Backend::Cassandra {
            tracing::error!("[cluster] needs storage every node shares: set [storage] backend = \"cassandra\"");
            return ExitCode::FAILURE;
        }
    }
    kairox_api::tls::install_default_provider();

    let mut secrets: Arc<dyn SecretStore> = Arc::new(FileStore::new(cfg.node.data_dir.join("security.json")));
    let mut job_records: Arc<dyn SecretStore> = Arc::new(FileStore::new(cfg.node.data_dir.join("jobs.json")));
    let mut audit: Arc<dyn AuditStore> =
        Arc::new(FileAuditStore::new(cfg.node.data_dir.join("audit.jsonl"), cfg.security.audit_file_mb.max(1) << 20));
    // `backend` is the database itself; `store` may add the WAL in front.
    let backend: kairox_api::AppState;
    // The write-ahead log, drained into Cassandra on a clean stop.
    let mut wal_store = None;
    let store: kairox_api::AppState = match cfg.storage.backend {
        Backend::Memory => match MemoryStore::open(&cfg.node.data_dir) {
            Ok(s) => {
                let s: kairox_api::AppState = Arc::new(s);
                backend = s.clone();
                s
            }
            Err(e) => {
                tracing::error!(data_dir = %cfg.node.data_dir.display(), "open memory store: {e}");
                return ExitCode::FAILURE;
            }
        },
        Backend::Cassandra => {
            let Some(ccfg) = cfg.storage.cassandra.clone() else {
                tracing::error!("storage.backend = \"cassandra\" needs a [storage.cassandra] section");
                return ExitCode::FAILURE;
            };
            if let Some(t) = &ccfg.tls
                && let Err(e) = t.client_config()
            {
                tracing::error!("{e}");
                return ExitCode::FAILURE;
            }
            let cassandra = Arc::new(CassandraStore::new(ccfg));
            backend = cassandra.clone();
            secrets = Arc::new(CassandraSecrets(cassandra.clone()));
            job_records = Arc::new(CassandraJobs(cassandra.clone()));
            let ttl = cfg.security.audit_retention_days.saturating_mul(86_400).min(i32::MAX as u64) as i32;
            audit = Arc::new(CassandraAudit { db: cassandra.clone(), ttl_secs: ttl, seq: Default::default() });
            // Connect now to report problems early; if Cassandra is down the
            // node still starts and buffers writes in the WAL.
            if let Err(e) = kairox_storage::MetaStore::health(cassandra.as_ref()).await {
                tracing::warn!(error = %e, "cassandra is not reachable yet; buffering writes in the wal");
            }
            let wal_dir = cfg.wal.dir.clone().unwrap_or_else(|| cfg.node.data_dir.join("wal"));
            let wal = WalConfig {
                dir: wal_dir.clone(),
                segment_bytes: cfg.wal.segment_bytes,
                max_bytes: cfg.wal.max_bytes,
                sync: cfg.wal.sync,
            };
            let mut bcfg = BufferConfig::new(wal);
            bcfg.replay_points_per_sec = cfg.wal.replay_points_per_sec;
            match BufferedStore::open(cassandra, bcfg) {
                Ok(s) => {
                    let s = Arc::new(s);
                    wal_store = Some(s.clone());
                    s
                }
                Err(e) => {
                    tracing::error!(wal_dir = %wal_dir.display(), "open write-ahead log: {e}");
                    return ExitCode::FAILURE;
                }
            }
        }
    };

    let store = if cfg.kafka.enabled { with_kafka(&cfg, store, backend) } else { store };

    let security = Arc::new(Security::open(cfg.security.access_mode, secrets.clone()).await.with_audit(audit));

    let mut jcfg = kairox_jobs::JobsConfig::new(cfg.jobs.dir.clone().unwrap_or_else(|| cfg.node.data_dir.join("jobs")));
    jcfg.max_concurrent = cfg.jobs.max_concurrent;
    jcfg.points_per_sec = cfg.jobs.points_per_sec;
    jcfg.retention = Duration::from_secs(cfg.jobs.retention_days * 24 * 3600);
    jcfg.run_schedules = cfg.jobs.run_schedules;
    jcfg.storage = cfg
        .jobs
        .storage
        .clone()
        .map(|location| kairox_jobs::storage::StorageConfig { location, options: cfg.jobs.storage_options.clone() });
    let config_text = path.as_ref().and_then(|p| std::fs::read_to_string(p).ok());
    let jobs = match kairox_jobs::Jobs::open(store.clone(), job_records, secrets, config_text, jcfg).await {
        Ok(j) => j,
        Err(e) => {
            tracing::error!("open jobs directory: {e}");
            return ExitCode::FAILURE;
        }
    };
    if let (Backend::Cassandra, Some(c)) = (cfg.storage.backend, cfg.storage.cassandra.clone()) {
        jobs.set_kairosdb(Arc::new(KairosDbOnCassandra(c)));
    }

    let http_source = cert_source(cfg.http.tls.as_ref(), cfg.http.self_signed_tls, &cfg);
    let http_tls = match http_source.as_ref().map(|s| {
        let (files, _) = s.files()?;
        log_certificate("https", &files);
        tls_config(&files, HTTP_ALPN)
    }) {
        None => None,
        Some(Ok(t)) => Some(t),
        Some(Err(e)) => {
            tracing::error!("http tls: {e}");
            return ExitCode::FAILURE;
        }
    };
    let limits = kairox_api::Limits {
        max_concurrent_queries: cfg
            .http
            .max_concurrent_queries
            .unwrap_or(kairox_api::Limits::default().max_concurrent_queries),
        query_queue_timeout: Duration::from_secs(cfg.http.query_queue_timeout_secs),
        max_clock_drift: Duration::from_secs(cfg.http.max_clock_drift_secs),
        query_cache_points: cfg.http.query_cache_points,
        stamp_server_time: cfg.http.stamp_server_time,
        compression_enabled: cfg.compression.enabled,
        compression_hold: Duration::from_secs(cfg.compression.hold_secs.max(1)),
        compression_max_series: cfg.compression.max_series.max(1),
    };
    tracing::info!(max_concurrent_queries = limits.max_concurrent_queries, "query limits");
    let access_mode = cfg.security.access_mode;
    let lease_store = store.clone();
    let rollup_store = store.clone();
    let api = kairox_api::Api::new(store, limits);

    // In a cluster: join, serve the node-to-node API, and run roll-ups and
    // schedules only on the node holding the coordinator lease.
    let mut cluster = None;
    if cfg.cluster.enabled {
        let c = match kairox_cluster::Cluster::new(
            cfg.cluster.clone(),
            cfg.node.role,
            &cfg.http.listen,
            env!("CARGO_PKG_VERSION"),
        ) {
            Ok(c) => c,
            Err(e) => {
                tracing::error!("{e}");
                return ExitCode::FAILURE;
            }
        };
        kairox_api::cluster::attach(&api, c.clone());
        // Only coordinator and all nodes compete for the lease; on the
        // others roll-ups and schedules never run.
        if cfg.node.role.coordinates() {
            let ttl = Duration::from_secs(15);
            c.campaign(ttl, move |holder, ttl| {
                let s = lease_store.clone();
                async move { s.try_lease("coordinator", &holder, ttl).await }
            });
        }
        tracing::info!(node_id = c.id(), role = ?cfg.node.role, rpc = c.rpc_addr(), "cluster: joining {}", cfg.cluster.cluster_id);
        cluster = Some(c);
    }
    let leader: Option<Arc<dyn Fn() -> bool + Send + Sync>> = cluster.clone().map(|c| {
        let f: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(move || c.is_leader());
        f
    });
    if let Some(is_leader) = leader.clone() {
        jobs.set_leader(move || is_leader());
    }
    let coordinates = cluster.is_none() || cfg.node.role.coordinates();
    if cfg.jobs.run_rollups && coordinates {
        kairox_api::rollups::spawn_scheduler(rollup_store, leader.clone());
    }
    wire_live_settings(&api, &settings, auto_cert_dir(&cfg));
    api.set_settings(Arc::new(settings));
    kairox_api::stats::spawn_sampler(api.clone(), cfg.node.data_dir.clone());
    kairox_api::compression::spawn(api.clone());
    if let Some(dir) = &cfg.http.ui_dir {
        tracing::info!(ui_dir = %dir.display(), "serving the web ui");
    }
    let opts = |admin: bool, ui_dir: Option<PathBuf>| kairox_api::ApiOptions {
        security: security.clone(),
        secure_cookie: http_tls.is_some(),
        ui_dir,
        admin,
        jobs: admin.then(|| jobs.clone()),
    };
    // One listener serves everything, or the data API and the admin side
    // (UI, login, API keys) get their own.
    let mut listeners = vec![];
    match &cfg.http.admin_listen {
        None => listeners.push(("http", cfg.http.listen.clone(), opts(true, cfg.http.ui_dir.clone()))),
        Some(admin) => {
            listeners.push(("http (data api)", cfg.http.listen.clone(), opts(false, None)));
            listeners.push(("http (ui and admin)", admin.clone(), opts(true, cfg.http.ui_dir.clone())));
        }
    }

    let rustls = http_tls.map(axum_server::tls_rustls::RustlsConfig::from_config);
    if let (Some(r), Some(src)) = (&rustls, http_source.clone()) {
        spawn_cert_reload(src, r.clone());
    }
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let mut servers = tokio::task::JoinSet::new();
    for (what, addr, o) in listeners {
        let listener = match tokio::net::TcpListener::bind(&addr).await {
            Ok(l) => l,
            Err(e) => {
                tracing::error!(listen = %addr, "{what} bind: {e}");
                return ExitCode::FAILURE;
            }
        };
        tracing::info!(listen = %addr, tls = rustls.is_some(), "{what} listening");
        let app = kairox_api::router_with(api.clone(), o);
        servers.spawn(serve(listener, app, rustls.clone(), stop_rx.clone()));
    }
    if cfg.connectors.enabled {
        let c = &cfg.connectors;
        let files = match cert_source(c.tls.as_ref(), c.self_signed_tls, &cfg).map(|s| s.files()).transpose() {
            Ok(f) => f.map(|(f, _)| f),
            Err(e) => {
                tracing::error!("connectors tls: {e}");
                return ExitCode::FAILURE;
            }
        };
        let tls = match &files {
            Some(f) => match (std::fs::read(&f.cert_file), std::fs::read(&f.key_file)) {
                (Ok(cert), Ok(key)) => {
                    log_certificate("connector", f);
                    Some((cert, key))
                }
                (Err(e), _) | (_, Err(e)) => {
                    tracing::error!("connectors tls: {e}");
                    return ExitCode::FAILURE;
                }
            },
            None => None,
        };
        let listener = match tokio::net::TcpListener::bind(&c.listen).await {
            Ok(l) => l,
            Err(e) => {
                tracing::error!(listen = %c.listen, "connector grpc bind: {e}");
                return ExitCode::FAILURE;
            }
        };
        let loopback = listener.local_addr().is_ok_and(|a| a.ip().is_loopback());
        if tls.is_none() && !loopback && access_mode != kairox_auth::AccessMode::Passwordless {
            tracing::warn!(listen = %c.listen, "connector api without tls on a network address: api keys travel in clear text; set [connectors] tls");
        }
        tracing::info!(listen = %c.listen, tls = tls.is_some(), "connector grpc listening");
        let svc = kairox_api::connector::ConnectorService::new(
            api.clone(),
            security.clone(),
            kairox_api::connector::ConnectorOptions { max_batch_points: c.max_batch_points.max(1) },
        );
        let mut stop = stop_rx.clone();
        servers.spawn(kairox_api::connector::serve(svc, listener, tls, async move {
            let _ = stop.wait_for(|s| *s).await;
        }));
    }
    if let Some(c) = &cluster {
        let listener = match tokio::net::TcpListener::bind(&cfg.cluster.rpc_listen).await {
            Ok(l) => l,
            Err(e) => {
                tracing::error!(listen = %cfg.cluster.rpc_listen, "cluster grpc bind: {e}");
                return ExitCode::FAILURE;
            }
        };
        let loopback = listener.local_addr().is_ok_and(|a| a.ip().is_loopback());
        if cfg.cluster.tls.is_none() && !loopback {
            tracing::warn!(listen = %cfg.cluster.rpc_listen, "cluster port without [cluster.tls]: the secret and forwarded points travel in clear text; use mutual TLS on any shared network");
        }
        tracing::info!(listen = %cfg.cluster.rpc_listen, tls = cfg.cluster.tls.is_some(), "cluster grpc listening");
        let mut stop = stop_rx.clone();
        servers.spawn(kairox_cluster::rpc::serve(c.clone(), listener, async move {
            let _ = stop.wait_for(|s| *s).await;
        }));
        c.start();
    }
    tracing::info!(data_dir = %cfg.node.data_dir.display(), "ready");
    let restart = api.clone();
    tokio::spawn(async move {
        tokio::select! {
            _ = shutdown_signal() => {}
            // Joined a cluster from the web UI: start again with the new settings.
            _ = restart.restart_wanted() => tracing::info!("restarting with the new settings"),
        }
        // Leave first, so the others move this node's shards at once.
        if let Some(c) = &cluster {
            c.leave().await;
        }
        let _ = stop_tx.send(true);
    });
    let mut ok = true;
    while let Some(r) = servers.join_next().await {
        if let Ok(Err(e)) | Err(e) = r.map_err(|e| e.to_string()) {
            tracing::error!("server: {e}");
            ok = false;
        }
    }
    // Values the swinging door still holds are stored before exit.
    api.flush_compression().await;
    // Store what the write-ahead log still holds, so a stopped node's points
    // are visible without waiting for its restart. What does not make it in
    // time stays in the log and is replayed on the next start.
    if let Some(w) = wal_store {
        let t0 = std::time::Instant::now();
        match w.flush(Duration::from_secs(30)).await {
            Ok(()) => tracing::info!(secs = t0.elapsed().as_secs_f32(), "write-ahead log drained"),
            Err(e) => tracing::warn!("write-ahead log not fully drained, kept for the next start: {e}"),
        }
    }
    if ok && api.restart_requested() {
        restart_process();
    }
    if ok { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

/// Start this program again in this process, with the same arguments, so a
/// supervisor (systemd, Docker, a script) sees the same process. Only
/// returns when that fails; the caller then exits and the supervisor restarts it.
fn restart_process() {
    let Ok(exe) = std::env::current_exe() else { return };
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let e = std::process::Command::new(&exe).args(&args).exec();
        tracing::error!("restart failed: {e}; exiting so the service manager starts KairoX again");
    }
    #[cfg(not(unix))]
    let _ = (exe, args);
}

/// Put the Kafka tier in front of the store (ADR 0015). Consumers write into
/// the backend directly: the topic, not the local WAL, is their buffer, and
/// an offset is committed only once the backend has the points.
fn with_kafka(cfg: &Config, store: kairox_api::AppState, backend: kairox_api::AppState) -> kairox_api::AppState {
    let k = &cfg.kafka;
    tracing::info!(brokers = ?k.brokers, topic = %k.topic, mode = ?k.mode, consumer = k.consumer_index, consumers = k.consumer_count, "kafka tier on");
    let kafka = kairox_kafka::Kafka::new(k.clone());
    let mut s = kairox_kafka::KafkaStore::new(store, kafka.clone());
    if k.mode.consumes() {
        let opts = kairox_kafka::ConsumerOptions { dead_letter_dir: Some(cfg.node.data_dir.join("kafka-dead-letter")) };
        s = s.with_consumer(kairox_kafka::spawn_consumer(kafka, backend, opts));
    }
    Arc::new(s)
}

/// Settings the Settings page may change without a restart.
fn wire_live_settings(api: &Arc<kairox_api::Api>, settings: &kairox_api::settings::SettingsService, cert_dir: PathBuf) {
    settings.on_action(config::SHOW_CERTIFICATE, move |tree| {
        let cert_dir = cert_dir.clone();
        async move { show_certificate(&tree, &cert_dir) }
    });
    let secs = |v: &serde_json::Value| v.as_u64().map(Duration::from_secs).ok_or_else(|| "not a number".to_string());
    let a = api.clone();
    settings.on_change("http.query_queue_timeout_secs", move |v| {
        a.set_query_queue_timeout(secs(v)?);
        Ok(())
    });
    let a = api.clone();
    settings.on_change("http.max_clock_drift_secs", move |v| {
        a.set_max_clock_drift(secs(v)?);
        Ok(())
    });
    settings.on_action(config::TEST_JOB_STORAGE, |tree| async move {
        let location = kairox_core::settings::get_path(&tree, "jobs.storage").and_then(|v| v.as_str()).unwrap_or("");
        if location.trim().is_empty() {
            return serde_json::json!({"ok": false, "message": "Enter a storage location first."});
        }
        let options = kairox_core::settings::get_path(&tree, "jobs.storage_options")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();
        let cfg = kairox_jobs::storage::StorageConfig { location: location.to_string(), options };
        let r = kairox_jobs::storage::test_connection(&cfg).await;
        serde_json::to_value(r).unwrap_or_default()
    });
    let a = api.clone();
    settings.on_change("compression.hold_secs", move |v| {
        a.set_compression_hold(secs(v)?);
        Ok(())
    });
    let a = api.clone();
    settings.on_change("compression.enabled", move |v| {
        let on = v.as_bool().ok_or_else(|| "not true or false".to_string())?;
        let a = a.clone();
        tokio::spawn(async move { a.set_compression_enabled(on).await });
        Ok(())
    });
    let a = api.clone();
    settings.on_change("http.max_concurrent_queries", move |v| {
        let n = v.as_u64().map_or(kairox_api::Limits::default().max_concurrent_queries, |n| n as usize);
        a.set_max_concurrent_queries(n);
        Ok(())
    });
}

/// Serve one listener until shutdown, over HTTPS when `rustls` is set.
async fn serve(
    listener: tokio::net::TcpListener,
    app: axum::Router,
    rustls: Option<axum_server::tls_rustls::RustlsConfig>,
    mut stop: tokio::sync::watch::Receiver<bool>,
) -> Result<(), String> {
    match rustls {
        None => axum::serve(listener, app.into_make_service_with_connect_info::<std::net::SocketAddr>())
            .with_graceful_shutdown(async move {
                let _ = stop.wait_for(|s| *s).await;
            })
            .await
            .map_err(|e| e.to_string()),
        Some(rustls) => {
            let handle = axum_server::Handle::new();
            let h = handle.clone();
            tokio::spawn(async move {
                let _ = stop.wait_for(|s| *s).await;
                h.graceful_shutdown(Some(Duration::from_secs(30)));
            });
            serve_https(listener, rustls, handle, app).await
        }
    }
}

async fn serve_https(
    listener: tokio::net::TcpListener,
    rustls: axum_server::tls_rustls::RustlsConfig,
    handle: axum_server::Handle<std::net::SocketAddr>,
    app: axum::Router,
) -> Result<(), String> {
    let std = listener.into_std().map_err(|e| e.to_string())?;
    let server = axum_server::from_tcp_rustls(std, rustls).map_err(|e| e.to_string())?;
    server
        .handle(handle)
        .serve(app.into_make_service_with_connect_info::<std::net::SocketAddr>())
        .await
        .map_err(|e| e.to_string())
}

/// What the Show certificate button reports, for the settings as edited.
fn show_certificate(tree: &serde_json::Value, cert_dir: &std::path::Path) -> serde_json::Value {
    use kairox_api::tls::self_signed;
    use kairox_core::settings::get_path;
    use serde_json::json;
    if let Some(f) = get_path(tree, "http.tls.cert_file").and_then(|v| v.as_str()) {
        return match self_signed::file_fingerprint(std::path::Path::new(f)) {
            Ok(fp) => {
                json!({"ok": true, "title": "Your certificate", "message": format!("{f}, SHA-256 fingerprint {fp}"), "fingerprint": fp})
            }
            Err(e) => json!({"ok": false, "title": "Cannot read the certificate", "message": e}),
        };
    }
    let auto = get_path(tree, "http.self_signed_tls").and_then(|v| v.as_bool()).unwrap_or(false);
    match self_signed::describe(cert_dir) {
        Some(c) => json!({
            "ok": true,
            "title": if auto { "Automatic certificate" } else { "Automatic certificate (turned off)" },
            "message": format!(
                "SHA-256 fingerprint {}. Valid until {} for {}. File: {}",
                c.fingerprint, c.valid_until, c.names.join(", "), c.cert_file.display()
            ),
            "fingerprint": c.fingerprint,
            "valid_until": c.valid_until,
            "names": c.names,
        }),
        None if auto => {
            json!({"ok": true, "title": "Automatic certificate", "message": "Made when KairoX restarts with this setting saved."})
        }
        None => {
            json!({"ok": false, "title": "HTTPS is off", "message": "Turn on the automatic certificate or give certificate files."})
        }
    }
}

/// Reload the HTTPS certificate on SIGHUP (after renewal). The automatic
/// certificate is also checked daily and renewed before it expires.
fn spawn_cert_reload(source: CertSource, rustls: axum_server::tls_rustls::RustlsConfig) {
    let reload = move |rustls: &axum_server::tls_rustls::RustlsConfig, always: bool| match source.files() {
        Ok((files, created)) if always || created => match tls_config(&files, HTTP_ALPN) {
            Ok(c) => {
                rustls.reload_from_config(c);
                tracing::info!("https certificate reloaded");
                if created {
                    tracing::warn!("restart KairoX for the connector port to use the new certificate too");
                }
            }
            Err(e) => tracing::error!("https certificate reload failed, keeping the old one: {e}"),
        },
        Ok(_) => {}
        Err(e) => tracing::error!("https certificate renewal failed, keeping the old one: {e}"),
    };
    tokio::spawn(async move {
        #[cfg(unix)]
        let mut hup = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup()).ok();
        let mut daily = tokio::time::interval(Duration::from_secs(24 * 3600));
        daily.tick().await;
        loop {
            #[cfg(unix)]
            let hangup = async {
                match hup.as_mut() {
                    Some(h) => h.recv().await,
                    None => std::future::pending().await,
                }
            };
            #[cfg(not(unix))]
            let hangup = std::future::pending::<Option<()>>();
            tokio::select! {
                r = hangup => {
                    if r.is_none() { return }
                    reload(&rustls, true);
                }
                _ = daily.tick() => reload(&rustls, false),
            }
        }
    });
}

/// SIGTERM (systemd, Docker, Kubernetes) or Ctrl-C.
async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let term = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {},
        _ = term => {},
    }
    tracing::info!("shutting down");
}

/// `kairox helper`: the storage helper (Docker backend), configured by
/// environment variables.
async fn run_helper() -> ExitCode {
    let env = |k: &str, d: &str| std::env::var(k).unwrap_or_else(|_| d.to_string());
    let docker = kairox_helper::docker::Docker {
        socket: env("KAIROX_HELPER_DOCKER_SOCKET", "/var/run/docker.sock").into(),
        project: env("KAIROX_HELPER_PROJECT", "kairox"),
        service: env("KAIROX_HELPER_SERVICE", "cassandra"),
    };
    let h = kairox_helper::Helper::new(
        docker,
        env("KAIROX_HELPER_CASSANDRA_CONF", "/cassandra/conf").into(),
        env("KAIROX_HELPER_CASSANDRA_DATA", "/cassandra/data").into(),
    );
    let socket = PathBuf::from(env("KAIROX_HELPER_SOCKET", kairox_helper::DEFAULT_SOCKET));
    match kairox_helper::serve(h, &socket).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!("storage helper: {e}");
            ExitCode::FAILURE
        }
    }
}
