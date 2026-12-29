//! `kairox` server binary.
//!
//! ```text
//! kairox [--config /etc/kairox/kairox.toml]
//! kairox unlock <user name> [--config ...]   # end an account lockout
//! ```
//! Environment: `KAIROX_CONFIG`, `KAIROX_LISTEN`, `KAIROX_ADMIN_LISTEN`,
//! `KAIROX_CONNECTORS_LISTEN` (enables the connector gRPC listener),
//! `KAIROX_DATA_DIR`, `KAIROX_CASSANDRA` (comma-separated contact points;
//! selects the Cassandra backend), `KAIROX_ACCESS_MODE`, `KAIROX_UI_DIR`,
//! `KAIROX_CASSANDRA_PASSWORD`, `KAIROX_KAFKA_BROKERS`, `KAIROX_KAFKA_CONSUMER_INDEX`, `KAIROX_KAFKA_SASL_PASSWORD`,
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
    async fn get(&self, key: &str) -> kairox_core::Result<Option<String>> {
        self.0.kv_get(key).await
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
            // An event written twice (pending, then its result) keeps its
            // id, so the result replaces the pending row.
            id: if e.id.is_empty() { format!("{}-{n}", std::process::id()) } else { e.id.clone() },
            actor: e.actor.clone(),
            action: e.action.clone(),
            target: e.target.clone(),
            outcome: e.outcome.as_str().into(),
            detail: e.detail.clone(),
            source: e.source.clone(),
            signature: e.signature.as_ref().and_then(|s| serde_json::to_string(s).ok()).unwrap_or_default(),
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
                    id: String::new(),
                    time: r.time,
                    actor: r.actor,
                    action: r.action,
                    target: r.target,
                    outcome: Outcome::parse(&r.outcome).unwrap_or(Outcome::Failed),
                    detail: r.detail,
                    source: r.source,
                    signature: (!r.signature.is_empty()).then(|| serde_json::from_str(&r.signature).ok()).flatten(),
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

/// The HTTPS config: the certificate files, and the CA client certificates
/// must chain to when client-certificate login is on (Security page).
fn http_tls_config(files: &TlsFiles, security: &Security) -> Result<Arc<kairox_api::tls::ServerConfig>, String> {
    let c = security.cert_auth();
    let cas = if c.active() { c.ca_ders() } else { vec![] };
    kairox_api::tls::server_config_with_clients(&files.cert_file, &files.key_file, HTTP_ALPN, &cas)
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
    let mut unlock_user: Option<String> = None;
    while let Some(a) = args.next() {
        match a.as_str() {
            "unlock" => match args.next() {
                Some(n) => unlock_user = Some(n),
                None => {
                    eprintln!("usage: kairox unlock <user name> [--config <path>]");
                    return ExitCode::from(2);
                }
            },
            "--config" | "-c" => config_path = args.next().map(PathBuf::from),
            "--version" | "-V" => {
                println!("kairox {}", env!("CARGO_PKG_VERSION"));
                return ExitCode::SUCCESS;
            }
            "--help" | "-h" => {
                println!("usage: kairox [--config <path>]  (default {})", config::DEFAULT_CONFIG_PATH);
                println!("       kairox unlock <user name> [--config <path>]  end an account lockout (also 'admin')");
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
    if let Some(user) = unlock_user {
        return unlock_cli(&cfg, &user).await;
    }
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
    restrict_data_dir(&cfg.node.data_dir);

    let mut secrets: Arc<dyn SecretStore> = Arc::new(FileStore::new(cfg.node.data_dir.join("security.json")));
    let mut job_records: Arc<dyn SecretStore> = Arc::new(FileStore::new(cfg.node.data_dir.join("jobs.json")));
    let mut audit: Arc<dyn AuditStore> =
        Arc::new(FileAuditStore::new(cfg.node.data_dir.join("audit.jsonl"), cfg.security.audit_file_mb.max(1) << 20));
    // `backend` is the database itself; `store` may add the WAL in front.
    let backend: kairox_api::AppState;
    // The write-ahead log, drained into Cassandra on a clean stop.
    let mut wal_store = None;
    // The Cassandra store itself, for jobs that work below the WAL.
    let mut cassandra_store: Option<Arc<CassandraStore>> = None;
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
            cassandra_store = Some(cassandra.clone());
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
            bcfg.tail_max_points = cfg.wal.tail_max_points.min(usize::MAX as u64) as usize;
            bcfg.flush_concurrency = cfg.wal.flush_concurrency.max(1) as usize;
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
    jcfg.snapshot_upload_max = cfg.jobs.snapshot_upload_max_gb.saturating_mul(1 << 30);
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
    if let Some(c) = &cassandra_store {
        jobs.set_packer(c.clone());
        jobs.set_snapshots(c.clone());
    }

    let http_source = cert_source(cfg.http.tls.as_ref(), cfg.http.self_signed_tls, &cfg);
    let http_tls = match http_source.as_ref().map(|s| {
        let (files, _) = s.files()?;
        log_certificate("https", &files);
        http_tls_config(&files, &security)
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
        beast_mode: cfg.performance.beast_mode,
        long_query_wait: Duration::from_secs(cfg.performance.long_query_wait_secs),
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
    let api = kairox_api::Api::new(store, limits);
    api.set_mcp_enabled(cfg.http.mcp);
    match events_addon(&cfg) {
        Ok(e) => api.set_events(e),
        Err(e) => tracing::error!("events add-on: {e}"),
    }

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
        // Keep copies of the others' write-ahead logs, and copy this
        // node's to one of them (ADR 0018).
        if let Some(w) = &wal_store {
            let dir = cfg.node.data_dir.join("wal-replicas");
            if let Err(e) = c.enable_replicas(&dir) {
                tracing::error!("{e}");
                return ExitCode::FAILURE;
            }
            if cfg.cluster.replicate_wal {
                let rcfg = kairox_storage::buffered::ReplicationConfig {
                    ack: cfg.cluster.replication_ack,
                    ..Default::default()
                };
                tracing::info!(ack = ?rcfg.ack, "wal replication on");
                w.start_replication(c.clone(), rcfg);
            } else {
                tracing::warn!("wal replication is off: writes not yet in Cassandra are lost if this server's disk is");
            }
        }
        // Only coordinator and all nodes compete for the lease; on the
        // others roll-ups and schedules never run.
        if cfg.node.role.coordinates() {
            let ttl = Duration::from_secs(15);
            c.campaign(ttl, move |holder, ttl| {
                let s = lease_store.clone();
                async move { s.try_lease("coordinator", &holder, ttl).await }
            });
        }
        jobs.set_node(c.id());
        kairox_api::jobs::connect_cluster(&c, &jobs);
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
    // After the node joined and before it takes writes.
    jobs.compress_by_default().await;
    api.set_jobs(jobs.clone());
    let coordinates = cluster.is_none() || cfg.node.role.coordinates();
    if cfg.jobs.run_rollups && coordinates {
        kairox_api::rollups::spawn_scheduler(kairox_api::live::store(&api), leader.clone());
    }
    wire_live_settings(&api, &settings, auto_cert_dir(&cfg));
    wire_security_settings(&security, &settings, &cfg.security);
    let settings = Arc::new(settings);
    share_cluster_settings(&settings, &security);
    api.set_settings(settings);
    kairox_api::join::spawn_announcer(&api);
    let kept = security.resume_sessions(&cfg.node.data_dir.join(SESSIONS_FILE));
    if kept > 0 {
        tracing::info!(sessions = kept, "sign-ins kept over the restart");
    }
    kairox_api::stats::spawn_sampler(api.clone(), cfg.node.data_dir.clone());
    // Alert rules are evaluated on one node: the coordinator lease holder.
    if coordinates {
        kairox_api::alerts::spawn(api.clone(), leader.clone());
    }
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
        spawn_cert_reload(src.clone(), r.clone(), security.clone());
        spawn_client_ca_watch(src, r.clone(), security.clone());
    } else if security.cert_auth().active() {
        tracing::warn!("client-certificate login is on but HTTPS is off: certificates need HTTPS");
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
        if api.restart_keeps_sessions()
            && let Err(e) = security.save_sessions(&cfg.node.data_dir.join(SESSIONS_FILE))
        {
            tracing::warn!("sign-ins are not kept over the restart: {e}");
        }
        restart_process();
    }
    if ok { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

/// `kairox unlock <name>`: clear an account lockout in the security store
/// this server uses (Cassandra, or the data directory), and audit it. The
/// recovery path when every administrator is locked out; other nodes see
/// it within 30 seconds.
async fn unlock_cli(cfg: &Config, user: &str) -> ExitCode {
    let (secrets, audit): (Arc<dyn SecretStore>, Arc<dyn AuditStore>) = match cfg.storage.backend {
        Backend::Memory => (
            Arc::new(FileStore::new(cfg.node.data_dir.join("security.json"))),
            Arc::new(FileAuditStore::new(
                cfg.node.data_dir.join("audit.jsonl"),
                cfg.security.audit_file_mb.max(1) << 20,
            )),
        ),
        Backend::Cassandra => {
            let Some(ccfg) = cfg.storage.cassandra.clone() else {
                eprintln!("storage.backend = \"cassandra\" needs a [storage.cassandra] section");
                return ExitCode::FAILURE;
            };
            let db = Arc::new(CassandraStore::new(ccfg));
            let ttl = cfg.security.audit_retention_days.saturating_mul(86_400).min(i32::MAX as u64) as i32;
            (
                Arc::new(CassandraSecrets(db.clone())),
                Arc::new(CassandraAudit { db, ttl_secs: ttl, seq: Default::default() }),
            )
        }
    };
    let key = format!("lockout/{user}");
    let was = match secrets.get(&key).await {
        Ok(v) => v,
        Err(e) => {
            eprintln!("cannot read the security store: {e}");
            return ExitCode::FAILURE;
        }
    };
    let now =
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0);
    let locked = was
        .as_deref()
        .and_then(|v| serde_json::from_str::<kairox_auth::Lockout>(v).ok())
        .is_some_and(|l| l.locked(now));
    if let Err(e) = secrets.delete(&key).await {
        eprintln!("cannot change the security store: {e}");
        return ExitCode::FAILURE;
    }
    let host = std::env::var("HOSTNAME").unwrap_or_default();
    let ev = AuditEvent {
        id: String::new(),
        time: now,
        actor: "system".into(),
        action: "account.unlock".into(),
        target: user.to_string(),
        outcome: Outcome::Ok,
        detail: format!(
            "with the kairox unlock command{}",
            if host.is_empty() { String::new() } else { format!(" on {host}") }
        ),
        source: String::new(),
        signature: None,
    };
    if let Err(e) = audit.append(&ev).await {
        eprintln!("warning: the unlock could not be recorded in the audit log: {e}");
    }
    if locked {
        println!("'{user}' is unlocked; every server sees it within 30 seconds");
    } else {
        println!("'{user}' was not locked; its failed sign-ins are forgotten");
    }
    ExitCode::SUCCESS
}

/// Sign-ins handed to the next process, in the data folder.
const SESSIONS_FILE: &str = "sessions-restart.json";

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
    if k.sasl.mechanism == kairox_kafka::SaslMechanism::Plain && !k.tls.enabled {
        tracing::warn!("kafka: SASL PLAIN without TLS sends the password unencrypted; turn on [kafka.tls]");
    }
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
    settings.on_change("performance.beast_mode", move |v| {
        a.set_beast_mode(v.as_bool().ok_or_else(|| "not true or false".to_string())?);
        Ok(())
    });
    let a = api.clone();
    settings.on_change("performance.long_query_wait_secs", move |v| {
        a.set_long_query_wait(secs(v)?);
        Ok(())
    });
    let a = api.clone();
    settings.on_change("http.max_clock_drift_secs", move |v| {
        a.set_max_clock_drift(secs(v)?);
        Ok(())
    });
    settings.on_action(config::TEST_KAFKA, |tree| async move {
        let section = kairox_core::settings::get_path(&tree, "kafka").cloned().unwrap_or_default();
        match serde_json::from_value::<kairox_kafka::KafkaConfig>(section) {
            Ok(cfg) => serde_json::to_value(kairox_kafka::test_connection(&cfg).await).unwrap_or_default(),
            Err(e) => serde_json::json!({"ok": false, "message": format!("The Kafka settings are not valid: {e}")}),
        }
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
    settings.on_change("http.mcp", move |v| {
        a.set_mcp_enabled(v.as_bool().ok_or_else(|| "not true or false".to_string())?);
        Ok(())
    });
    let a = api.clone();
    settings.on_change("http.max_concurrent_queries", move |v| {
        let n = v.as_u64().map_or(kairox_api::Limits::default().max_concurrent_queries, |n| n as usize);
        a.set_max_concurrent_queries(n);
        Ok(())
    });
}

/// Password policy, sign-in limits and electronic signatures: applied now
/// and whenever they change on the Settings page.
/// The data folder holds the security records, the write-ahead log and job
/// files: create it with no access for others (mode 0750), and take that
/// access away from a folder an older installer created 0755 (IQ check
/// iq:data-dir).
fn restrict_data_dir(dir: &std::path::Path) {
    if let Err(e) = std::fs::create_dir_all(dir) {
        tracing::warn!(data_dir = %dir.display(), "cannot create the data folder: {e}");
        return;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let Ok(meta) = std::fs::metadata(dir) else { return };
        let mode = meta.permissions().mode() & 0o7777;
        if mode & 0o007 != 0 {
            match std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode & !0o007)) {
                Ok(()) => tracing::info!(
                    data_dir = %dir.display(),
                    "data folder access for others removed (mode {:o} -> {:o})",
                    mode,
                    mode & !0o007
                ),
                Err(e) => tracing::warn!(
                    data_dir = %dir.display(),
                    "the data folder is open to others (mode {mode:o}) and cannot be changed: {e}"
                ),
            }
        }
    }
}

/// Keep the security policy and beast mode cluster-wide in the shared security
/// store: apply what is saved there now, copy this server's own values
/// there on the first start after an upgrade, and apply changes made on
/// other servers within seconds of the store being read again.
fn share_cluster_settings(settings: &Arc<kairox_api::settings::SettingsService>, security: &Arc<Security>) {
    settings.set_shared(config::CLUSTER_WIDE_SETTINGS.iter().map(|k| k.to_string()), security.clone());
    let (settings, security) = (settings.clone(), security.clone());
    tokio::spawn(async move {
        let mut migrated = false;
        loop {
            security.reload_if_stale().await;
            if !migrated {
                match settings.migrate_to_shared().await {
                    Ok(_) => migrated = true,
                    Err(e) => tracing::debug!("cluster-wide settings not yet shared: {e}"),
                }
            }
            settings.refresh_shared();
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    });
}

fn wire_security_settings(
    security: &Arc<kairox_auth::Security>,
    settings: &kairox_api::settings::SettingsService,
    cfg: &config::SecurityConfig,
) {
    use kairox_auth::SignedAction;
    security.set_min_password_len(cfg.password_min_length);
    let limits = |max_h: u64, idle_m: u64| (Duration::from_secs(max_h * 3600), Duration::from_secs(idle_m * 60));
    let (max, idle) = limits(cfg.session_max_hours, cfg.session_idle_minutes);
    security.set_session_limits(max, idle);
    security.set_login_banner(&cfg.login_banner, cfg.login_banner_accept);
    security.set_lockout_policy(
        cfg.lockout_failures,
        Duration::from_secs(cfg.lockout_window_minutes.max(1) * 60),
        Duration::from_secs(cfg.lockout_minutes.max(1) * 60),
    );
    security.set_key_max_days(cfg.api_key_max_days);
    security.set_audit_required(cfg.audit_required);
    security.set_trusted_origins(cfg.trusted_origins.clone());
    let sig = cfg.signatures;
    for (a, on) in [
        (SignedAction::Corrections, sig.corrections),
        (SignedAction::Deletes, sig.deletes),
        (SignedAction::Settings, sig.settings),
        (SignedAction::Accounts, sig.accounts),
        (SignedAction::Restores, sig.restores),
    ] {
        security.signature_policy().set(a, on);
    }
    let num = |v: &serde_json::Value, default: u64| {
        if v.is_null() { Ok(default) } else { v.as_u64().ok_or_else(|| "not a number".to_string()) }
    };
    let s = security.clone();
    settings.on_change("security.password_min_length", move |v| {
        s.set_min_password_len(num(v, 12)? as usize);
        Ok(())
    });
    let s = security.clone();
    settings.on_change("security.session_max_hours", move |v| {
        let (_, idle) = s.session_limits();
        s.set_session_limits(Duration::from_secs(num(v, 12)? * 3600), idle);
        Ok(())
    });
    let s = security.clone();
    settings.on_change("security.session_idle_minutes", move |v| {
        let (max, _) = s.session_limits();
        s.set_session_limits(max, Duration::from_secs(num(v, 0)? * 60));
        Ok(())
    });
    let s = security.clone();
    settings.on_change("security.login_banner", move |v| {
        let (_, accept) = s.login_banner_setting();
        s.set_login_banner(v.as_str().unwrap_or(""), accept);
        Ok(())
    });
    let s = security.clone();
    settings.on_change("security.login_banner_accept", move |v| {
        let (text, _) = s.login_banner_setting();
        s.set_login_banner(&text, v.as_bool().unwrap_or(false));
        Ok(())
    });
    for key in ["security.lockout_failures", "security.lockout_window_minutes", "security.lockout_minutes"] {
        let s = security.clone();
        settings.on_change(key, move |v| {
            let (mut n, mut window, mut lock) = s.lockout_policy();
            match key {
                "security.lockout_failures" => n = num(v, 5)?,
                "security.lockout_window_minutes" => window = Duration::from_secs(num(v, 15)?.max(1) * 60),
                _ => lock = Duration::from_secs(num(v, 15)?.max(1) * 60),
            }
            s.set_lockout_policy(n, window, lock);
            Ok(())
        });
    }
    let s = security.clone();
    settings.on_change("security.api_key_max_days", move |v| {
        s.set_key_max_days(num(v, 0)?);
        Ok(())
    });
    let s = security.clone();
    settings.on_change("security.audit_required", move |v| {
        let on = v.as_bool().unwrap_or(false);
        s.set_audit_required(on);
        tracing::info!(required = on, "audit-safe changes");
        Ok(())
    });
    let s = security.clone();
    settings.on_change("security.trusted_origins", move |v| {
        let list = v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect());
        s.set_trusted_origins(list.unwrap_or_default());
        Ok(())
    });
    for a in SignedAction::ALL {
        let s = security.clone();
        settings.on_change(&format!("security.signatures.{}", a.as_str()), move |v| {
            s.signature_policy().set(a, v.as_bool().unwrap_or(false));
            tracing::info!(action = a.as_str(), required = v.as_bool().unwrap_or(false), "electronic signatures");
            Ok(())
        });
    }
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

/// Apply a changed client-certificate CA or mode (made on the Security page
/// of any node) to the HTTPS listener within seconds.
fn spawn_client_ca_watch(source: CertSource, rustls: axum_server::tls_rustls::RustlsConfig, security: Arc<Security>) {
    tokio::spawn(async move {
        let key = |s: &Security| {
            let c = s.cert_auth();
            (c.active(), c.ca_pem)
        };
        let mut last = key(&security);
        loop {
            tokio::time::sleep(Duration::from_secs(5)).await;
            security.reload_if_stale().await;
            let now = key(&security);
            if now == last {
                continue;
            }
            match source.files().and_then(|(files, _)| http_tls_config(&files, &security)) {
                Ok(c) => {
                    rustls.reload_from_config(c);
                    tracing::info!(client_certificates = now.0, "https: client certificate settings applied");
                    last = now;
                }
                Err(e) => {
                    tracing::error!("https: client certificate settings not applied, keeping the old ones: {e}");
                    last = now;
                }
            }
        }
    });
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
fn spawn_cert_reload(source: CertSource, rustls: axum_server::tls_rustls::RustlsConfig, security: Arc<Security>) {
    let reload = move |rustls: &axum_server::tls_rustls::RustlsConfig, always: bool| match source.files() {
        Ok((files, created)) if always || created => match http_tls_config(&files, &security) {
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

/// How to reach the events add-on (ADR 0025). KairoX makes the shared token
/// itself; where the add-on is installed by hand, `KAIROX_EVENTS_URL` and
/// `KAIROX_EVENTS_TOKEN_FILE` say where it is and what its token is.
fn events_addon(cfg: &Config) -> Result<kairox_api::events::Events, String> {
    use kairox_api::events::{DEFAULT_URL, Database, Events};
    let given = std::env::var_os("KAIROX_EVENTS_TOKEN_FILE").map(PathBuf::from);
    let file = given.clone().unwrap_or_else(|| cfg.node.data_dir.join("events.token"));
    let token = match std::fs::read_to_string(&file) {
        Ok(t) => t.trim().to_string(),
        Err(e) if given.is_none() && e.kind() == std::io::ErrorKind::NotFound => {
            let t = kairox_auth::security::random_token(32);
            write_secret(&file, &t).map_err(|e| format!("{}: {e}", file.display()))?;
            t
        }
        Err(e) => return Err(format!("{}: {e}", file.display())),
    };
    let database = match &cfg.storage.cassandra {
        _ if given.is_some() => Err("the add-on's token is set by hand, so install it by hand too".to_string()),
        Some(c) if cfg.storage.backend == Backend::Cassandra => {
            if c.tls.is_some() {
                Err("the add-on can't use an encrypted connection to Cassandra yet".into())
            } else {
                Ok(Database {
                    cassandra: c.contact_points.clone(),
                    keyspace: c.keyspace.clone(),
                    datacenter: Some(c.write_datacenter.clone()),
                    username: c.username.clone(),
                    password: c.password.clone(),
                })
            }
        }
        _ => Err("the add-on needs KairoX to store its data in Cassandra".into()),
    };
    Ok(Events::new(std::env::var("KAIROX_EVENTS_URL").unwrap_or_else(|_| DEFAULT_URL.into()), token, database))
}

/// Write a file only this user can read.
fn write_secret(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let mut f = o.open(path)?;
    f.write_all(text.as_bytes())?;
    f.sync_all()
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

#[cfg(test)]
mod tests {
    /// Field report: the release bundle made the data folder 0755 and
    /// IQ requires no access for others. KairoX closes it on start.
    #[cfg(unix)]
    #[test]
    fn data_dir_is_closed_to_others() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let old = tmp.path().join("old");
        std::fs::create_dir(&old).unwrap();
        std::fs::set_permissions(&old, std::fs::Permissions::from_mode(0o755)).unwrap();
        super::restrict_data_dir(&old);
        assert_eq!(mode(&old), 0o750, "an existing 0755 folder is fixed");
        let new = tmp.path().join("new/data");
        super::restrict_data_dir(&new);
        assert_eq!(mode(&new) & 0o007, 0, "a new folder is closed to others");
        std::fs::set_permissions(&old, std::fs::Permissions::from_mode(0o700)).unwrap();
        super::restrict_data_dir(&old);
        assert_eq!(mode(&old), 0o700, "a stricter mode is kept");
    }
}
