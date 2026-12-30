//! Node configuration.
//!
//! Precedence, lowest to highest: built-in defaults, the TOML file, changes
//! saved from the Settings page (`<data_dir>/settings.json`), then
//! environment variables. The file is `--config <path>`, else
//! `$KAIROX_CONFIG`, else `/etc/kairox/kairox.toml` if it exists
//! (Linux-first, ADR 0008).
//!
//! Every key is described for the UI in [`registry`]; a new key needs a
//! field here and an entry there (a test checks the two agree).

use kairox_api::settings::{Layers, SettingsService, load_overrides};
use kairox_auth::AccessMode;
use kairox_cluster::NodeRole;
use kairox_core::settings::{Choice, Problem, Registry, Setting, get_path, merged};
use kairox_storage_cassandra::CassandraConfig;
use kairox_wal::SyncMode;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Settings action that tests the job storage location.
pub const TEST_JOB_STORAGE: &str = "test_job_storage";
/// Settings action: connect to the Kafka brokers with the values on the page.
pub const TEST_KAFKA: &str = "test_kafka";

/// Settings action that shows the HTTPS certificate in use.
pub const SHOW_CERTIFICATE: &str = "show_certificate";

/// UI changes, in the data directory.
pub const OVERRIDES_FILE: &str = "settings.json";

pub const DEFAULT_CONFIG_PATH: &str = "/etc/kairox/kairox.toml";
pub const DEFAULT_UI_DIR: &str = "/usr/share/kairox/ui";

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub node: NodeConfig,
    pub http: HttpConfig,
    pub performance: PerformanceConfig,
    pub storage: StorageConfig,
    pub wal: WalSettings,
    pub security: SecurityConfig,
    pub jobs: JobsSettings,
    pub connectors: ConnectorSettings,
    pub events: EventSettings,
    /// Several nodes as one (ADR 0016). Off by default.
    pub cluster: kairox_cluster::ClusterConfig,
    pub compression: CompressionSettings,
    /// Optional Kafka / Redpanda tier (ADR 0015).
    pub kafka: kairox_kafka::KafkaConfig,
}

/// How long queries use this server.
#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PerformanceConfig {
    /// Long queries use every core, one after the other. Default false.
    pub beast_mode: bool,
    /// Seconds a long query waits for its turn in beast mode before it
    /// gets 503. Default 60.
    pub long_query_wait_secs: u64,
}

impl Default for PerformanceConfig {
    fn default() -> Self {
        PerformanceConfig {
            beast_mode: false,
            long_query_wait_secs: kairox_api::admission::DEFAULT_LONG_QUERY_WAIT.as_secs(),
        }
    }
}

/// Deadband and swinging-door compression at ingest. The rules themselves
/// are kept in the database (Assets → Compression in the UI).
#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CompressionSettings {
    /// Apply the rules. Default true (no rules: nothing changes).
    pub enabled: bool,
    /// Longest time the swinging door holds a value before storing it.
    /// Default 300.
    pub hold_secs: u64,
    /// Series with compression state; more are stored uncompressed.
    /// Default 1000000.
    pub max_series: usize,
}

impl Default for CompressionSettings {
    fn default() -> Self {
        CompressionSettings {
            enabled: true,
            hold_secs: kairox_api::compression::DEFAULT_HOLD_SECS,
            max_series: kairox_api::compression::DEFAULT_MAX_SERIES,
        }
    }
}

/// gRPC endpoint for connectors (OPC UA, MQTT, ...; ADR 0004).
#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ConnectorSettings {
    /// Serve the connector API. Default false.
    pub enabled: bool,
    /// Address of the gRPC listener. Default `127.0.0.1:8090` (this host
    /// only); use `0.0.0.0:8090` for connectors on other machines.
    pub listen: String,
    /// gRPC over TLS when set (PEM files, like `[http] tls`).
    pub tls: Option<TlsFiles>,
    /// TLS with the certificate KairoX makes itself (see
    /// `http.self_signed_tls`) when `tls` is not set. Default false.
    pub self_signed_tls: bool,
    /// Most points in one write batch. Default 50000.
    pub max_batch_points: u32,
    /// Let connectors find this server on the network and ask for an API
    /// key, which an administrator accepts. Default true.
    pub requests: bool,
}

impl Default for ConnectorSettings {
    fn default() -> Self {
        ConnectorSettings {
            enabled: false,
            listen: "127.0.0.1:8090".into(),
            tls: None,
            self_signed_tls: false,
            max_batch_points: kairox_api::connector::DEFAULT_MAX_BATCH_POINTS,
            requests: true,
        }
    }
}

/// The optional KairoX Events add-on (ADR 0025).
#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EventSettings {
    /// Also write each event as a point of the metric `events`. Default true.
    pub metric: bool,
}

impl Default for EventSettings {
    fn default() -> Self {
        EventSettings { metric: true }
    }
}

/// Background jobs: export, import, configuration backup.
#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct JobsSettings {
    /// Job files (exports, uploads, backups). Default `<data_dir>/jobs`.
    /// Use a shared volume when several nodes serve the UI.
    pub dir: Option<PathBuf>,
    /// Jobs running at once. Default 1.
    pub max_concurrent: usize,
    /// Points per second each job may read or write (0 = no limit).
    /// Default 500000.
    pub points_per_sec: u64,
    /// Days finished jobs and their files are kept. Default 7.
    pub retention_days: u64,
    /// Start scheduled jobs on this node. Default true; with several
    /// nodes, set it on one only.
    pub run_schedules: bool,
    /// Run roll-up tasks on this node. Default true; with several nodes,
    /// set it on one only.
    pub run_rollups: bool,
    /// Keep finished job files in object storage: `s3://bucket/folder`,
    /// `az://container/folder`, `gs://bucket/folder` or a directory.
    /// Default: none (files stay under `dir`). `$KAIROX_JOBS_STORAGE`.
    pub storage: Option<String>,
    /// Settings and credentials for `storage`, e.g. `region`, `endpoint`,
    /// `access_key_id`, `secret_access_key`, `account_name`, `account_key`.
    /// Without them the provider's environment variables are used.
    pub storage_options: std::collections::BTreeMap<String, String>,
    /// Largest database snapshot file that may be uploaded, in GB. Default 50.
    pub snapshot_upload_max_gb: u64,
}

impl Default for JobsSettings {
    fn default() -> Self {
        JobsSettings {
            dir: None,
            max_concurrent: 1,
            points_per_sec: 500_000,
            retention_days: 7,
            run_schedules: true,
            run_rollups: true,
            storage: None,
            storage_options: Default::default(),
            snapshot_upload_max_gb: 50,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NodeConfig {
    pub role: NodeRole,
    /// WAL and local state. Default `/var/lib/kairox`.
    pub data_dir: PathBuf,
}

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HttpConfig {
    pub listen: String,
    /// HTTPS when set.
    pub tls: Option<TlsFiles>,
    /// HTTPS with a certificate KairoX makes and renews itself, kept in
    /// `<data_dir>/tls/`, when `tls` is not set. Default false.
    pub self_signed_tls: bool,
    /// More host names or addresses for that certificate (beyond
    /// localhost, the host name and the machine's IPv4 addresses).
    pub tls_names: Vec<String>,
    /// Built web UI. Default `/usr/share/kairox/ui` when it exists.
    pub ui_dir: Option<PathBuf>,
    /// Separate listener for the web UI and the login, password and API key
    /// endpoints (e.g. `127.0.0.1:8081`). When set, `listen` serves only the
    /// data API and `/metrics`, so the admin side can be firewalled off.
    pub admin_listen: Option<String>,
    /// Queries running at once; more wait for a slot. Default 2 × CPUs.
    pub max_concurrent_queries: Option<usize>,
    /// Seconds a query waits for a slot before it gets 503. Default 10.
    pub query_queue_timeout_secs: u64,
    /// Warn when written points are this many seconds ahead of the server
    /// clock. Default 300.
    pub max_clock_drift_secs: u64,
    /// Points the query cache (`cache_time`) holds in all. Default
    /// 2,000,000 (about 50 MB); 0 turns the cache off.
    pub query_cache_points: usize,
    /// Give every written value without a server timestamp the time KairoX
    /// received it (8 more bytes per stored value). Default false.
    pub stamp_server_time: bool,
    /// Serve `/mcp` (Model Context Protocol) for AI assistants. Default true.
    pub mcp: bool,
}

/// PEM certificate chain and private key. Reloaded on SIGHUP.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TlsFiles {
    pub cert_file: PathBuf,
    pub key_file: PathBuf,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StorageConfig {
    pub backend: Backend,
    pub cassandra: Option<CassandraConfig>,
}

/// Write-ahead log in front of the Cassandra backend.
#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WalSettings {
    /// Default `<data_dir>/wal`. Must be a local disk.
    pub dir: Option<PathBuf>,
    /// Disk budget; writes get 503 when it is used up. Default 10 GiB.
    pub max_bytes: u64,
    /// Segment size. Default 64 MiB.
    pub segment_bytes: u64,
    /// `fsync` (default) or `os`.
    pub sync: SyncMode,
    /// Cap on points/s replayed into Cassandra (0 = no cap).
    pub replay_points_per_sec: u64,
    /// Unflushed points kept in memory so queries see them (0 = none).
    /// Default 1,000,000.
    pub tail_max_points: u64,
    /// Chunks of the WAL written to Cassandra at once. Default 8.
    pub flush_concurrency: u32,
    /// Seconds readings stay in the log after Cassandra confirmed them, to
    /// be written again if it restarts. Default 1; 0 drops them at once.
    pub confirm_hold_secs: u64,
}

impl Default for WalSettings {
    fn default() -> Self {
        WalSettings {
            dir: None,
            max_bytes: 10 << 30,
            segment_bytes: 64 << 20,
            sync: SyncMode::Fsync,
            replay_points_per_sec: 0,
            tail_max_points: kairox_storage::buffered::DEFAULT_TAIL_POINTS as u64,
            flush_concurrency: kairox_storage::buffered::DEFAULT_FLUSH_CONCURRENCY as u32,
            confirm_hold_secs: kairox_storage::buffered::DEFAULT_CONFIRM_HOLD.as_secs(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Backend {
    /// In-memory with a local WAL. Development and demos only.
    #[default]
    Memory,
    /// Cassandra 5.0.7+, with the write-ahead log in front.
    Cassandra,
}

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SecurityConfig {
    pub access_mode: AccessMode,
    /// Days audit events are kept (Cassandra rows expire; the file log
    /// keeps up to `audit_file_mb` twice). 0 keeps them forever.
    pub audit_retention_days: u64,
    /// Size at which the file audit log (memory backend) is rotated, in MB.
    pub audit_file_mb: u64,
    /// Shortest password accepted for new passwords. Default 12.
    pub password_min_length: usize,
    /// A sign-in to the web UI ends this many hours after it began. Default 12.
    pub session_max_hours: u64,
    /// A sign-in to the web UI ends after this many minutes without a key
    /// press or click; 0 never. Default 0.
    pub session_idle_minutes: u64,
    /// Actions that need an electronic signature (ADR 0021).
    pub signatures: SignatureSettings,
    /// System use notification shown on the sign-in page; empty: none.
    pub login_banner: String,
    /// People must tick "I agree" to the notice before signing in.
    pub login_banner_accept: bool,
    /// Lock an account after this many failed sign-ins or signatures
    /// within `lockout_window_minutes`; 0 never locks. Default 5.
    pub lockout_failures: u64,
    pub lockout_window_minutes: u64,
    /// How long a lock lasts. Default 15 minutes.
    pub lockout_minutes: u64,
    /// New API keys must expire within this many days; 0: no limit.
    pub api_key_max_days: u64,
    /// Refuse a change when its audit event cannot be stored. Default off.
    pub audit_required: bool,
    /// Web addresses besides the server's own whose pages may send changes
    /// with the session cookie (`https://historian.example.com`).
    pub trusted_origins: Vec<String>,
}

/// Electronic signatures (21 CFR Part 11 / EU GMP Annex 11): which actions
/// need the user's password again, a meaning and a reason. All off by default.
#[derive(Debug, Default, Clone, Copy, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SignatureSettings {
    pub corrections: bool,
    pub deletes: bool,
    pub settings: bool,
    pub accounts: bool,
    pub restores: bool,
}

impl Default for SecurityConfig {
    fn default() -> Self {
        SecurityConfig {
            access_mode: AccessMode::default(),
            audit_retention_days: 365,
            audit_file_mb: 64,
            password_min_length: 12,
            session_max_hours: 12,
            session_idle_minutes: 0,
            signatures: SignatureSettings::default(),
            login_banner: String::new(),
            login_banner_accept: false,
            lockout_failures: 5,
            lockout_window_minutes: 15,
            lockout_minutes: 15,
            api_key_max_days: 0,
            audit_required: false,
            trusted_origins: vec![],
        }
    }
}
impl Default for NodeConfig {
    fn default() -> Self {
        NodeConfig { role: NodeRole::All, data_dir: PathBuf::from("/var/lib/kairox") }
    }
}

impl Default for HttpConfig {
    fn default() -> Self {
        HttpConfig {
            listen: "0.0.0.0:8080".into(),
            tls: None,
            self_signed_tls: false,
            tls_names: vec![],
            ui_dir: None,
            admin_listen: None,
            max_concurrent_queries: None,
            query_queue_timeout_secs: 10,
            max_clock_drift_secs: 300,
            query_cache_points: kairox_api::DEFAULT_QUERY_CACHE_POINTS,
            stamp_server_time: false,
            mcp: true,
        }
    }
}

/// The configuration in effect at start, and the settings service that
/// serves and changes it.
pub struct Loaded {
    pub cfg: Config,
    pub path: Option<PathBuf>,
    pub settings: SettingsService,
}

impl Config {
    /// Load from `explicit` path (must exist), else `$KAIROX_CONFIG`, else
    /// the default path if present; then the changes saved in the UI, then
    /// env overrides.
    pub fn load(explicit: Option<&Path>) -> Result<Loaded, String> {
        let path = explicit
            .map(Path::to_path_buf)
            .or_else(|| std::env::var_os("KAIROX_CONFIG").map(PathBuf::from))
            .or_else(|| Some(PathBuf::from(DEFAULT_CONFIG_PATH)).filter(|p| p.exists()));
        let file = match &path {
            Some(p) => {
                let text = std::fs::read_to_string(p).map_err(|e| format!("read {}: {e}", p.display()))?;
                // Parse as Config first for errors with line numbers.
                toml::from_str::<Config>(&text).map_err(|e| format!("parse {}: {e}", p.display()))?;
                let table: toml::Table = toml::from_str(&text).map_err(|e| format!("parse {}: {e}", p.display()))?;
                serde_json::to_value(table).map_err(|e| format!("parse {}: {e}", p.display()))?
            }
            None => json!({}),
        };
        let reg = registry();
        let env = env_layer(&reg)?;
        let env_values: BTreeMap<String, Value> = env.iter().map(|(k, (_, v))| (k.clone(), v.clone())).collect();
        let data_dir = env_values
            .get("node.data_dir")
            .or_else(|| get_path(&file, "node.data_dir"))
            .and_then(Value::as_str)
            .map(PathBuf::from)
            .unwrap_or_else(|| NodeConfig::default().data_dir);
        let overrides_path = data_dir.join(OVERRIDES_FILE);
        let (overrides, warnings) = load_overrides(&overrides_path, &reg);
        for w in warnings {
            tracing::warn!("{w}");
        }
        let mut cfg = match from_tree(&merged(&file, [&overrides, &env_values])) {
            Ok(c) => c,
            Err(e) => {
                if !overrides.is_empty() {
                    tracing::error!(file = %overrides_path.display(), "settings changed in the UI do not fit the config file, starting without them: {e}");
                }
                from_tree(&merged(&file, [&env_values]))?
            }
        };
        if cfg.http.ui_dir.is_none() {
            let default = PathBuf::from(DEFAULT_UI_DIR);
            cfg.http.ui_dir = Some(default).filter(|d| d.join("index.html").exists());
        }
        let layers = Layers { file, file_path: path.clone(), env };
        let settings = SettingsService::new(reg, layers, overrides_path, overrides).with_check(Box::new(check));
        Ok(Loaded { cfg, path, settings })
    }
}

fn from_tree(tree: &Value) -> Result<Config, String> {
    serde_json::from_value(tree.clone()).map_err(|e| e.to_string())
}

/// Settings given by environment variables: key -> (variable, value).
fn env_layer(reg: &Registry) -> Result<BTreeMap<String, (String, Value)>, String> {
    let mut out = BTreeMap::new();
    let mut put = |key: &str, var: &str, v: Value| {
        out.insert(key.to_string(), (var.to_string(), v));
    };
    if let Ok(v) = std::env::var("KAIROX_ADMIN_LISTEN") {
        put(
            "http.admin_listen",
            "KAIROX_ADMIN_LISTEN",
            Some(v).filter(|v| !v.is_empty()).map_or(Value::Null, Value::from),
        );
    }
    if let Ok(v) = std::env::var("KAIROX_CASSANDRA") {
        let cps: Vec<String> = v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        put("storage.cassandra.contact_points", "KAIROX_CASSANDRA", Value::from(cps));
        put("storage.backend", "KAIROX_CASSANDRA", Value::from("cassandra"));
    }
    if let Ok(v) = std::env::var("KAIROX_CASSANDRA_PASSWORD") {
        // From a Kubernetes Secret, so the password stays out of config files.
        put("storage.cassandra.password", "KAIROX_CASSANDRA_PASSWORD", Value::from(v));
    }
    if let Ok(v) = std::env::var("KAIROX_JOBS_STORAGE") {
        let v = v.trim().to_string();
        put("jobs.storage", "KAIROX_JOBS_STORAGE", if v.is_empty() { Value::Null } else { Value::from(v) });
    }
    if let Ok(v) = std::env::var("KAIROX_CONNECTORS_LISTEN") {
        let v = v.trim().to_string();
        put("connectors.enabled", "KAIROX_CONNECTORS_LISTEN", Value::from(!v.is_empty()));
        if !v.is_empty() {
            put("connectors.listen", "KAIROX_CONNECTORS_LISTEN", Value::from(v));
        }
    }
    for (var, key) in [
        ("KAIROX_NODE_ID", "cluster.node_id"),
        ("KAIROX_CLUSTER_SECRET", "cluster.secret"),
        ("KAIROX_CLUSTER_RPC_ADVERTISE", "cluster.rpc_advertise"),
        ("KAIROX_CLUSTER_HTTP_ADVERTISE", "cluster.http_advertise"),
    ] {
        if let Ok(v) = std::env::var(var) {
            let v = v.trim().to_string();
            put(key, var, if v.is_empty() { Value::Null } else { Value::from(v) });
        }
    }
    if let Ok(v) = std::env::var("KAIROX_NODE_ROLE") {
        let d = reg.get("node.role").expect("registered");
        let v = d.check(&Value::from(v.clone())).map_err(|_| format!("KAIROX_NODE_ROLE: unknown role '{v}'"))?;
        put("node.role", "KAIROX_NODE_ROLE", v);
    }
    if let Ok(v) = std::env::var("KAIROX_KAFKA_BROKERS") {
        let b: Vec<String> = v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        put("kafka.brokers", "KAIROX_KAFKA_BROKERS", Value::from(b));
    }
    if let Ok(v) = std::env::var("KAIROX_KAFKA_SASL_PASSWORD") {
        // From a Kubernetes Secret, so the password stays out of config files.
        put("kafka.sasl.password", "KAIROX_KAFKA_SASL_PASSWORD", Value::from(v));
    }
    if let Ok(v) = std::env::var("KAIROX_KAFKA_CONSUMER_INDEX") {
        // A number, or a StatefulSet pod name such as kairox-ingest-2.
        let i = kairox_kafka::parse_index(&v).ok_or_else(|| {
            format!("KAIROX_KAFKA_CONSUMER_INDEX: '{v}' is not a number or a name ending in -<number>")
        })?;
        put("kafka.consumer_index", "KAIROX_KAFKA_CONSUMER_INDEX", Value::from(i));
    }
    if let Ok(v) = std::env::var("KAIROX_SELF_SIGNED_TLS") {
        let on = matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on");
        put("http.self_signed_tls", "KAIROX_SELF_SIGNED_TLS", Value::from(on));
    }
    if let Ok(v) = std::env::var("KAIROX_LISTEN") {
        put("http.listen", "KAIROX_LISTEN", Value::from(v));
    }
    if let Some(v) = std::env::var_os("KAIROX_DATA_DIR") {
        put("node.data_dir", "KAIROX_DATA_DIR", Value::from(v.to_string_lossy().into_owned()));
    }
    if let Some(v) = std::env::var_os("KAIROX_UI_DIR") {
        put("http.ui_dir", "KAIROX_UI_DIR", Value::from(v.to_string_lossy().into_owned()));
    }
    if let Ok(v) = std::env::var("KAIROX_ACCESS_MODE") {
        let d = reg.get("security.access_mode").expect("registered");
        let v = d.check(&Value::from(v.clone())).map_err(|_| format!("KAIROX_ACCESS_MODE: unknown mode '{v}'"))?;
        put("security.access_mode", "KAIROX_ACCESS_MODE", v);
    }
    Ok(out)
}

fn is_name(s: &str) -> bool {
    !s.is_empty() && s.len() <= 48 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Whole-config checks before a change from the UI is saved: keys that
/// only work together, and files that must exist on this node.
pub fn check(tree: &Value, changed: &BTreeSet<String>) -> Vec<Problem> {
    let mut p = vec![];
    let has = |k: &str| get_path(tree, k).is_some();
    if has("http.tls") {
        for k in ["http.tls.cert_file", "http.tls.key_file"] {
            if !has(k) {
                p.push(Problem::at(k, "HTTPS needs both the certificate file and the key file."));
            }
        }
    }
    if has("connectors.tls") {
        for k in ["connectors.tls.cert_file", "connectors.tls.key_file"] {
            if !has(k) {
                p.push(Problem::at(k, "TLS for connectors needs both the certificate file and the key file."));
            }
        }
    }
    if has("storage.cassandra.tls") && !has("storage.cassandra.tls.ca_file") {
        p.push(Problem::at("storage.cassandra.tls.ca_file", "TLS to Cassandra needs the CA certificate file."));
    }
    let cassandra = get_path(tree, "storage.backend").and_then(Value::as_str) == Some("cassandra");
    if (cassandra || has("storage.cassandra")) && !has("storage.cassandra.contact_points") {
        p.push(Problem::at(
            "storage.cassandra.contact_points",
            "Give at least one Cassandra node (host:port) to use Cassandra.",
        ));
    }
    if has("cluster.tls") {
        for k in ["cluster.tls.ca_file", "cluster.tls.cert_file", "cluster.tls.key_file"] {
            if !has(k) {
                p.push(Problem::at(k, "Mutual TLS between nodes needs the CA, certificate and key files."));
            }
        }
    }
    if !p.is_empty() {
        return p;
    }
    let cfg = match from_tree(tree) {
        Ok(c) => c,
        Err(e) => return vec![Problem::general(format!("The settings do not fit together: {e}"))],
    };
    if cfg.wal.segment_bytes > cfg.wal.max_bytes {
        p.push(Problem::at("wal.segment_bytes", "Must not be larger than the log's disk budget (wal.max_bytes)."));
    }
    if cfg.cluster.enabled {
        if let Err(e) = cfg.cluster.check() {
            let key = ["secret", "discovery", "node_id", "dead_after_ms", "cluster_id"]
                .into_iter()
                .find(|k| e.contains(k))
                .map_or("cluster.enabled".to_string(), |k| {
                    if k == "discovery" { "cluster.discovery.method".into() } else { format!("cluster.{k}") }
                });
            p.push(Problem::at(&key, e));
        }
        if cfg.storage.backend != Backend::Cassandra {
            p.push(Problem::at(
                "cluster.enabled",
                "A cluster needs storage every node shares: set the storage backend to Cassandra.",
            ));
        }
    }
    for (k, msg) in cfg.kafka.problems() {
        p.push(Problem::at(k, msg));
    }
    if cfg.http.admin_listen.as_deref() == Some(cfg.http.listen.as_str()) {
        p.push(Problem::at("http.admin_listen", "Must differ from the main listen address, or be left empty."));
    }
    if let Some(c) = &cfg.storage.cassandra {
        for (k, v) in
            [("storage.cassandra.keyspace", &c.keyspace), ("storage.cassandra.security_keyspace", &c.security_keyspace)]
        {
            if !is_name(v) {
                p.push(Problem::at(k, "Up to 48 letters, digits or underscores."));
            }
        }
        if c.keyspace == c.security_keyspace {
            p.push(Problem::at("storage.cassandra.security_keyspace", "Must differ from the data keyspace."));
        }
    }
    // Files are checked only when changed, so a config file written for
    // another machine does not block unrelated changes.
    for key in changed.iter().filter(|k| k.ends_with("_file")) {
        if let Some(f) = get_path(tree, key).and_then(Value::as_str)
            && !Path::new(f).is_file()
        {
            p.push(Problem::at(key, format!("No such file on this server: {f}")));
        }
    }
    p
}

/// Settings kept cluster-wide in the shared security store (with users,
/// rules and limits): the security policy, so every server applies the same
/// one (21 CFR Part 11, IEC 62443), and beast mode, so a query gets the same
/// treatment whichever server answers it. The rest are per server.
pub const CLUSTER_WIDE_SETTINGS: &[&str] = &[
    "security.password_min_length",
    "security.session_max_hours",
    "security.session_idle_minutes",
    "security.login_banner",
    "security.login_banner_accept",
    "security.lockout_failures",
    "security.lockout_window_minutes",
    "security.lockout_minutes",
    "security.api_key_max_days",
    "security.audit_required",
    "security.signatures.corrections",
    "security.signatures.deletes",
    "security.signatures.settings",
    "security.signatures.accounts",
    "security.signatures.restores",
    "performance.beast_mode",
    "performance.long_query_wait_secs",
];

/// Every setting of `kairox.toml`, described for the Settings page.
/// Other crates add their own sections here (see [`kairox_core::settings`]).
pub fn registry() -> Registry {
    let mut r = Registry::new();
    r.section("node", "General", "What this server does and where it keeps its files.")
        .add(
            Setting::choice(
                "node.role",
                "Server role",
                vec![
                    Choice::new("all", "Everything", "One server does it all. Right for most installations."),
                    Choice::new("ingest", "Ingest", "Accepts writes only (clusters)."),
                    Choice::new("query", "Query", "Answers queries and serves the web UI only (clusters)."),
                    Choice::new("coordinator", "Coordinator", "Plans the cluster and runs roll-ups (clusters)."),
                ],
            )
            .default("all")
            .help("Leave this on Everything unless you run a cluster of several KairoX servers."),
        )
        .add(
            Setting::path("node.data_dir", "Data folder")
                .default("/var/lib/kairox")
                .env("KAIROX_DATA_DIR")
                .read_only()
                .help(
                    "Where this server keeps its write-ahead log, job files and the changes made on this page. \
                     Must be a local disk. Change it in the config file.",
                ),
        );

    r.section("http", "Web and API", "The ports clients, dashboards and this web UI connect to.")
        .add(
            Setting::address("http.listen", "Listen address")
                .default("0.0.0.0:8080")
                .env("KAIROX_LISTEN")
                .help("Address and port for the REST API (and the web UI, unless it has its own port below). 0.0.0.0 means every network card."),
        )
        .add(
            Setting::address("http.admin_listen", "Separate web UI and admin port")
                .optional()
                .default_text("Off: the web UI shares the listen address")
                .placeholder("127.0.0.1:8081")
                .env("KAIROX_ADMIN_LISTEN")
                .help("Serve the web UI, login and API keys on their own port so a firewall can keep them private. The listen address then carries only data and /metrics."),
        )
        .add(
            Setting::int("http.max_concurrent_queries", "Queries at once", 1, 4096)
                .optional()
                .live()
                .default_text("2 × CPU cores")
                .unit("queries")
                .help("How many queries run at the same time. More wait for a free slot, so heavy queries cannot slow down incoming data."),
        )
        .add(
            Setting::int("http.query_queue_timeout_secs", "Query wait limit", 1, 3600)
                .default(10)
                .live()
                .unit("seconds")
                .help("How long a query waits for a free slot before it is refused with \"busy, retry\" (HTTP 503)."),
        )
        .add(
            Setting::int("http.max_clock_drift_secs", "Clock drift warning", 1, 31_536_000)
                .default(300)
                .live()
                .unit("seconds")
                .help("Warn when data arrives stamped this far in the future. Usually a sender whose clock is wrong (check NTP)."),
        )
        .add(
            Setting::int("http.query_cache_points", "Query cache size", 0, 1_000_000_000)
                .default(kairox_api::DEFAULT_QUERY_CACHE_POINTS as i64)
                .unit("points")
                .help("Points kept in memory for queries that ask for caching (cache_time). 2 million is about 50 MB; 0 turns the cache off."),
        )
        .add(
            Setting::bool("http.stamp_server_time", "Stamp the receive time")
                .default(false)
                .help("Give every written value that has no server timestamp the time this server received it, next to the device's own time. Queries return it with include_server_time."),
        )
        .add(
            Setting::bool("http.mcp", "AI assistants (MCP)")
                .default(true)
                .live()
                .help("Let AI assistants such as Claude read data at /mcp on this server. They sign in with an API key, see only what that key may read and cannot change anything."),
        )
        .add(
            Setting::path("http.ui_dir", "Web UI files")
                .optional()
                .advanced()
                .env("KAIROX_UI_DIR")
                .default_text("/usr/share/kairox/ui when it exists")
                .help("Folder with the built web UI. Only change it for a custom build."),
        );

    r.section("performance", "Performance", "How KairoX shares the CPU between queries. These settings apply to every server of the cluster.")
        .add(
            Setting::bool("performance.beast_mode", "Beast mode")
                .default(false)
                .live()
                .help("Use every CPU core to aggregate long ranges, such as years of history. Long queries then run one after the other, and short ones do not wait for them. While a long query runs, the server that answers it is very busy."),
        )
        .add(
            Setting::int("performance.long_query_wait_secs", "Long query wait limit", 1, 3600)
                .default(kairox_api::admission::DEFAULT_LONG_QUERY_WAIT.as_secs() as i64)
                .live()
                .unit("seconds")
                .help("In beast mode, how long a long query waits for its turn before it is refused with \"busy, retry\" (HTTP 503)."),
        );

    r.section(
        "https",
        "HTTPS",
        "Encrypt connections to this server: turn on the automatic certificate, or give your own certificate files.",
    )
    .action(
        SHOW_CERTIFICATE,
        "Show certificate",
        "Shows the fingerprint of the certificate in use, to check what a browser or connector shows.",
    )
    .add(
        Setting::bool("http.self_signed_tls", "Automatic certificate")
            .default(false)
            .env("KAIROX_SELF_SIGNED_TLS")
            .help("KairoX makes its own certificate (self-signed) and renews it before it expires. Browsers warn once because no public authority signed it; check that the fingerprint matches Show certificate, then accept it. Your own certificate files below take precedence."),
    )
    .add(
        Setting::list("http.tls_names", "Extra names for the certificate")
            .optional()
            .default_text("localhost, the host name and this machine's IPv4 addresses")
            .placeholder("kairox.example.com, 203.0.113.10")
            .help("Other names or addresses people use to reach this server, such as a DNS name or, in Docker, the host's address. A new certificate is made when this list grows."),
    )
    .add(
            Setting::path("http.tls.cert_file", "Certificate file")
                .optional()
                .default_text("Off (plain HTTP)")
                .placeholder("/etc/kairox/tls/server.pem")
                .help("PEM file with the server certificate and its chain. After renewing it, reload KairoX (systemctl reload kairox) to use the new one."),
        )
        .add(
            Setting::path("http.tls.key_file", "Private key file")
                .optional()
                .placeholder("/etc/kairox/tls/server.key")
                .help("PEM file with the certificate's private key. Keep it readable by the kairox user only."),
        );

    r.section("storage", "Storage", "Where data points are stored.").add(
        Setting::choice(
            "storage.backend",
            "Database",
            vec![
                Choice::new(
                    "memory",
                    "In memory",
                    "For trying KairoX out: kept in memory and the local log, one server only.",
                ),
                Choice::new("cassandra", "Cassandra", "For production: Apache Cassandra 5.0.7 or newer."),
            ],
        )
        .default("memory")
        .env("KAIROX_CASSANDRA")
        .help("Use Cassandra for anything beyond a trial. Fill in the Cassandra settings first."),
    );

    r.section("cassandra", "Cassandra", "How to reach the Cassandra cluster when it is the database.")
        .add(
            Setting::list("storage.cassandra.contact_points", "Cassandra nodes")
                .optional()
                .env("KAIROX_CASSANDRA")
                .placeholder("cassandra-1:9042, cassandra-2:9042")
                .help("A few Cassandra nodes as host:port. KairoX finds the others itself."),
        )
        .add(Setting::text("storage.cassandra.username", "User name").optional().help("Leave empty if Cassandra does not ask for a login."))
        .add(Setting::text("storage.cassandra.password", "Password").optional().secret().env("KAIROX_CASSANDRA_PASSWORD").help("Password of the Cassandra user. Stored on this server only and never shown again."))
        .add(Setting::text("storage.cassandra.keyspace", "Keyspace").default("kairox").help("Name of the Cassandra keyspace that holds the data."))
        .add(Setting::text("storage.cassandra.write_datacenter", "Write datacenter").default("dc_write").help("Cassandra datacenter that receives writes."))
        .add(
            Setting::text("storage.cassandra.read_datacenter", "Read datacenter")
                .optional()
                .default_text("Same as the write datacenter")
                .help("Cassandra datacenter queries read from, to keep heavy reads away from writes."),
        )
        .add(
            Setting::choice(
                "storage.cassandra.read_consistency",
                "Read consistency",
                vec![
                    Choice::new("local_quorum", "Quorum", "Most replicas in the read datacenter answer: queries see every acknowledged write that reached it."),
                    Choice::new("local_one", "One replica", "Faster and keeps working with more replicas down; may miss the newest writes for a moment."),
                ],
            )
            .default("local_quorum")
            .advanced()
            .help("How many replicas in the read datacenter answer each query. Writes always use a quorum in the write datacenter."),
        )
        .add(
            Setting::map("storage.cassandra.replication", "Copies per datacenter")
                .default(json!({}))
                .default_text("1 copy in the write datacenter")
                .advanced()
                .help("Copies of each value per datacenter, used only when KairoX creates the keyspace. Use 3 in production."),
        )
        .add(Setting::bool("storage.cassandra.create_schema", "Create tables").default(true).advanced().help("Create the keyspace and tables at start if they are missing."))
        .add(Setting::bool("storage.cassandra.split_reads", "Split long reads").default(false).help("Read long time ranges as several slices side by side. Faster for long ranges on a big cluster."))
        .add(Setting::int("storage.cassandra.split_slices", "Slices per read", 1, 64).default(4).advanced().unit("slices").help("How many slices a split read uses."))
        .add(Setting::int("storage.cassandra.concurrency", "Requests in flight", 1, 65_536).default(256).advanced().unit("requests").help("Cassandra requests one write or query may have open at once."))
        .add(Setting::int("storage.cassandra.request_timeout_ms", "Request timeout", 100, 600_000).default(12_000).advanced().unit("milliseconds").help("How long to wait for Cassandra to answer one request."))
        .add(Setting::text("storage.cassandra.security_keyspace", "Security keyspace").default("kairos_security").advanced().help("Keyspace for the admin password and API key hashes, shared by every server."))
        .add(
            Setting::path("storage.cassandra.tls.ca_file", "TLS: CA certificate")
                .optional()
                .default_text("Off (no TLS to Cassandra)")
                .placeholder("/etc/kairox/tls/cassandra-ca.pem")
                .help("Turn on encryption to Cassandra with the certificate authority that signed the Cassandra nodes' certificates."),
        )
        .add(Setting::path("storage.cassandra.tls.cert_file", "TLS: client certificate").optional().advanced().help("Only if Cassandra asks clients for a certificate (mutual TLS)."))
        .add(Setting::path("storage.cassandra.tls.key_file", "TLS: client key").optional().advanced().help("Private key of the client certificate."))
        .add(Setting::bool("storage.cassandra.tls.verify_hostname", "TLS: check host names").default(true).advanced().help("Turn off only if the Cassandra certificates do not list the nodes' addresses."));

    r.section("wal", "Write-ahead log", "Incoming data is saved on local disk first, so nothing is lost while Cassandra is slow or down.")
        .add(
            Setting::int("wal.max_bytes", "Disk budget", 64 << 20, i64::MAX)
                .default(10_i64 << 30)
                .unit("bytes")
                .help("Most disk space the log may use. When it is full, writes are refused until Cassandra catches up."),
        )
        .add(
            Setting::choice(
                "wal.sync",
                "Save mode",
                vec![
                    Choice::new("fsync", "Safe (fsync)", "Every write is on disk before it is confirmed. Survives power loss."),
                    Choice::new("os", "Fast (OS)", "The operating system writes to disk a moment later. Faster, but a power cut can lose the last second."),
                ],
            )
            .default("fsync")
            .help("How firmly a write is on disk before the sender is told it worked."),
        )
        .add(
            Setting::int("wal.replay_points_per_sec", "Catch-up speed limit", 0, i64::MAX)
                .default(0)
                .unit("points/s")
                .help("Limit on how fast saved data is sent to Cassandra after an outage, to spare a recovering cluster. 0 means no limit."),
        )
        .add(
            Setting::int("wal.flush_concurrency", "Catch-up parallel writes", 1, 64)
                .default(kairox_storage::buffered::DEFAULT_FLUSH_CONCURRENCY as i64)
                .advanced()
                .unit("batches")
                .help("Batches of saved data sent to Cassandra at once. More batches catch up faster after a burst or an outage, if Cassandra has room."),
        )
        .add(
            Setting::int("wal.confirm_hold_secs", "Keep after saving", 0, 3600)
                .default(kairox_storage::buffered::DEFAULT_CONFIRM_HOLD.as_secs() as i64)
                .advanced()
                .unit("seconds")
                .help("Cassandra says \"saved\" a moment before a reading is safe on its disk. KairoX keeps its own copy this long and saves it again if Cassandra restarts. 1 second covers a crash of Cassandra, 10 seconds also a power cut. Senders never wait for it. 0 turns this off."),
        )
        .add(
            Setting::int("wal.tail_max_points", "Unsaved points in queries", 0, 100_000_000)
                .default(kairox_storage::buffered::DEFAULT_TAIL_POINTS as i64)
                .advanced()
                .unit("points")
                .help("Points not yet in Cassandra are kept in memory (about 100 bytes each) so queries show them at once. Beyond this many, the oldest show up once Cassandra has them. 0 turns this off."),
        )
        .add(Setting::int("wal.segment_bytes", "Segment size", 1 << 20, 1 << 30).default(64_i64 << 20).advanced().unit("bytes").help("Size of each log file."))
        .add(Setting::path("wal.dir", "Log folder").optional().advanced().default_text("<data folder>/wal").help("Where the log is kept. Must be a local disk."));

    r.section("compression", "Compression", "Deadband and swinging-door compression of incoming values. The rules per metric are set under Assets → Compression.")
        .add(
            Setting::bool("compression.enabled", "Compress incoming values")
                .default(true)
                .live()
                .help("Apply the compression rules to values written through the API and connectors. Turn off to store every value; imports and roll-ups are never compressed."),
        )
        .add(
            Setting::int("compression.hold_secs", "Hold time", 1, 86_400)
                .default(300)
                .live()
                .unit("seconds")
                .help("The swinging door keeps the newest value of a series in memory until the next one shows whether it is needed. After this long it is stored anyway, so the latest value appears in queries."),
        )
        .add(
            Setting::int("compression.max_series", "Series limit", 1, 100_000_000)
                .default(1_000_000)
                .advanced()
                .unit("series")
                .help("Most series compressed at once on this server (about 200 bytes of memory each). Values of further series are stored uncompressed. Takes effect after a restart."),
        );

    r.section("jobs", "Background jobs", "Exports, imports, backups and roll-ups.")
        .add(Setting::int("jobs.max_concurrent", "Jobs at once", 1, 64).default(1).unit("jobs").help("Jobs that run at the same time; the rest wait their turn."))
        .add(
            Setting::int("jobs.points_per_sec", "Speed limit per job", 0, i64::MAX)
                .default(500_000)
                .unit("points/s")
                .help("Keeps jobs from slowing down incoming data and queries. 0 means no limit."),
        )
        .add(Setting::int("jobs.retention_days", "Keep finished jobs", 1, 3650).default(7).unit("days").help("Finished jobs and their files are deleted after this many days."))
        .add(Setting::bool("jobs.run_schedules", "Run scheduled jobs here").default(true).help("With several servers, turn this on for one server only."))
        .add(Setting::bool("jobs.run_rollups", "Run roll-ups here").default(true).help("With several servers, turn this on for one server only."))
        .add(
            Setting::int("jobs.snapshot_upload_max_gb", "Largest snapshot upload", 1, 100_000)
                .default(50)
                .unit("GB")
                .advanced()
                .help("Largest database snapshot file that may be uploaded on Jobs > Database snapshots (to restore a snapshot from another installation). Takes effect after a restart."),
        )
        .add(Setting::path("jobs.dir", "Job files folder").optional().advanced().default_text("<data folder>/jobs").help("Where exports, uploads and backups are kept. Use a shared folder when several servers serve the web UI."));

    r.section(
        "object_storage",
        "Job file storage",
        "Keep finished exports and backups in object storage (S3, Azure, Google Cloud) or a shared folder, so any server can serve them.",
    )
    .action(
        TEST_JOB_STORAGE,
        "Test connection",
        "Writes, reads back and deletes a small file, using the values on this page (saved or not).",
    )
    .add(
        Setting::text("jobs.storage", "Storage location")
            .optional()
            .env("KAIROX_JOBS_STORAGE")
            .placeholder("s3://bucket/folder")
            .default_text("Off: files stay in the job files folder")
            .help("Where finished job files go: s3://bucket/folder, az://container/folder, gs://bucket/folder, or a folder path such as /mnt/share/kairox."),
    )
    .add(
        Setting::options(
            "jobs.storage_options",
            "Connection options",
            &[
                "region",
                "endpoint",
                "access_key_id",
                "secret_access_key",
                "allow_http",
                "account_name",
                "account_key",
                "service_account_key",
                "client_id",
                "client_secret",
                "tenant_id",
            ],
            &["secret_access_key", "account_key", "service_account_key", "client_secret"],
        )
        .default(json!({}))
        .default_text("None: use the provider's environment variables or the machine's role")
        .help("Credentials and settings for the location, one name and value per row: region, endpoint (S3-compatible storage such as MinIO), access_key_id and secret_access_key for S3; account_name and account_key for Azure; service_account_key for Google Cloud. Secret values are stored on this server and never shown again."),
    );

    r.section(
        "connectors",
        "Connectors",
        "Programs that collect data from machines and other systems (OPC UA, MQTT, Modbus...) and send it to KairoX over gRPC.",
    )
    .add(
        Setting::bool("connectors.requests", "Let connectors ask for access")
            .default(true)
            .live()
            .help("Connectors on the network can find this server and ask for an API key; an administrator accepts each one under Security, API keys. Turn off to hide this server from the search and give out keys by hand only."),
    )
    .add(
        Setting::bool("connectors.enabled", "Accept connectors")
            .default(false)
            .env("KAIROX_CONNECTORS_LISTEN")
            .help("Turn on the connector port. Connectors sign in with an API key that may write data."),
    )
    .add(
        Setting::address("connectors.listen", "Connector port")
            .default("127.0.0.1:8090")
            .env("KAIROX_CONNECTORS_LISTEN")
            .help("Address connectors connect to. 127.0.0.1:8090 accepts connectors on this server only; use 0.0.0.0:8090 for connectors on other machines, and turn on TLS below."),
    )
    .add(
        Setting::int("connectors.max_batch_points", "Largest batch", 1, 10_000_000)
            .default(50_000)
            .unit("points")
            .advanced()
            .help("Most points a connector may send in one batch; larger batches are refused."),
    )
    .add(
        Setting::bool("connectors.self_signed_tls", "TLS with the automatic certificate")
            .default(false)
            .help("Encrypt the connector port with the certificate KairoX makes itself (see HTTPS). Give connectors that certificate file as their CA. Certificate files below take precedence."),
    )
    .add(
        Setting::path("connectors.tls.cert_file", "TLS certificate file")
            .optional()
            .default_text("Off (plain gRPC)")
            .placeholder("/etc/kairox/tls/server.pem")
            .help("PEM certificate for the connector port. Set both files to turn TLS on; needed when connectors send API keys over a network."),
    )
    .add(
        Setting::path("connectors.tls.key_file", "TLS private key file")
            .optional()
            .placeholder("/etc/kairox/tls/server.key")
            .help("PEM private key for the certificate above."),
    );

    r.section("events", "Events", "Used with the optional KairoX Events add-on, which you install on the Events page.").add(
        Setting::bool("events.metric", "Events as a time series")
            .default(true)
            .live()
            .help("Also write each saved event as a point with the value 1 to the metric events, with the tags stream, type, category, source and severity. Use it to chart events beside readings. The full record is on the Events page either way."),
    );

    r.section(
        "kafka",
        "Kafka tier",
        "Optional: put a Kafka or Redpanda topic between ingest and storage, so accepted writes survive the loss of a server's disk.",
    )
    .action(
        TEST_KAFKA,
        "Test connection",
        "Connects to the brokers with the values on this page (saved or not), including TLS and SASL, and looks for the topic. Creates and writes nothing.",
    )
    .add(
        Setting::bool("kafka.enabled", "Use Kafka")
            .default(false)
            .help("Off for most installations. Turn on only with a Kafka or Redpanda cluster of three or more brokers."),
    )
    .add(
        Setting::list("kafka.brokers", "Brokers")
            .optional()
            .env("KAIROX_KAFKA_BROKERS")
            .placeholder("kafka-1:9092, kafka-2:9092")
            .help("A few Kafka brokers as host:port. KairoX finds the others itself."),
    )
    .add(Setting::text("kafka.topic", "Topic").default("kairox-points").help("Topic that carries the write batches."))
    .add(
        Setting::choice(
            "kafka.mode",
            "What this server does",
            vec![
                Choice::new("produce", "Produce", "Send accepted writes to the topic; other servers store them."),
                Choice::new("consume", "Consume", "Read the topic and store what is in it."),
                Choice::new("both", "Both", "Send writes to the topic and store the topic's contents."),
            ],
        )
        .default("produce")
        .help("Ingest servers produce; the servers that write into Cassandra consume. One server alone uses Both."),
    )
    .add(
        Setting::text("kafka.consumer_group", "Consumer group")
            .default("kairox")
            .advanced()
            .help("Name the read positions are saved under. Consumers of the same topic share it."),
    )
    .add(
        Setting::int("kafka.consumer_count", "Consumers", 1, 10_000)
            .default(1)
            .unit("servers")
            .help("How many servers consume the topic. Each reads its own share of the partitions."),
    )
    .add(
        Setting::int("kafka.consumer_index", "This consumer's number", 0, 9_999)
            .default(0)
            .env("KAIROX_KAFKA_CONSUMER_INDEX")
            .help("0 for the first consumer, 1 for the second, and so on; less than Consumers."),
    )
    .add(
        Setting::bool("kafka.create_topic", "Create the topic")
            .default(true)
            .advanced()
            .help("Create the topic with the partitions and copies below if it does not exist."),
    )
    .add(
        Setting::int("kafka.partitions", "Partitions", 1, 100_000)
            .default(12)
            .advanced()
            .unit("partitions")
            .help("Partitions of a topic KairoX creates. More partitions let more servers consume in parallel."),
    )
    .add(
        Setting::int("kafka.replication_factor", "Copies", 1, 16)
            .default(1)
            .advanced()
            .unit("copies")
            .help("Copies of each partition in a topic KairoX creates. Use 3 in production."),
    )
    .add(
        Setting::choice(
            "kafka.compression",
            "Compression",
            vec![
                Choice::new("snappy", "Snappy", "Fast, good compression of point data."),
                Choice::new("gzip", "Gzip", "Smaller, uses more CPU."),
                Choice::new("none", "None", "No compression."),
            ],
        )
        .default("snappy")
        .advanced()
        .help("How records are compressed on the way to the brokers."),
    )
    .add(
        Setting::int("kafka.max_record_bytes", "Largest record", 1024, 100 << 20)
            .default(900_000)
            .advanced()
            .unit("bytes")
            .help("Bigger writes are split into several records. Keep it below the brokers' message size limit (1 MiB by default)."),
    )
    .add(
        Setting::int("kafka.fetch_max_bytes", "Fetch size", 1024, 1 << 30)
            .default(8_i64 << 20)
            .advanced()
            .unit("bytes")
            .help("Most data read from one partition at once."),
    )
    .add(
        Setting::int("kafka.fetch_max_wait_ms", "Fetch wait", 1, 30_000)
            .default(500)
            .advanced()
            .unit("milliseconds")
            .help("How long a read waits for new records before it returns."),
    )
    .add(
        Setting::int("kafka.request_timeout_ms", "Request timeout", 100, 600_000)
            .default(10_000)
            .advanced()
            .unit("milliseconds")
            .help("How long to wait for the brokers. A write they do not confirm in time is refused with 503 so the sender retries."),
    )
    .add(
        Setting::bool("kafka.tls.enabled", "Encrypt (TLS)")
            .default(false)
            .help("Turn on when the brokers listen with TLS (SSL or SASL_SSL listeners). Managed Kafka services need it."),
    )
    .add(
        Setting::path("kafka.tls.ca_file", "TLS: CA certificate")
            .optional()
            .default_text("The system's trusted CAs")
            .placeholder("/etc/kairox/tls/kafka-ca.pem")
            .help("The certificate authority that signed the brokers' certificates (PEM). Leave empty for a managed service with a public certificate."),
    )
    .add(
        Setting::path("kafka.tls.cert_file", "TLS: client certificate")
            .optional()
            .advanced()
            .help("Only if the brokers ask clients for a certificate (mutual TLS)."),
    )
    .add(Setting::path("kafka.tls.key_file", "TLS: client key").optional().advanced().help("Private key of the client certificate (PEM)."))
    .add(
        Setting::choice(
            "kafka.sasl.mechanism",
            "Sign-in (SASL)",
            vec![
                Choice::new("none", "None", "The brokers do not ask for a user name and password."),
                Choice::new("scram-sha-512", "SCRAM-SHA-512", "Password never sent as is. The usual choice for Kafka and Redpanda."),
                Choice::new("scram-sha-256", "SCRAM-SHA-256", "Password never sent as is."),
                Choice::new("plain", "PLAIN", "Password sent as is: use only with TLS on (Confluent Cloud and similar use this)."),
            ],
        )
        .default("none")
        .help("How KairoX signs in to the brokers."),
    )
    .add(Setting::text("kafka.sasl.username", "SASL user name").optional().help("The Kafka user KairoX signs in as."))
    .add(
        Setting::text("kafka.sasl.password", "SASL password")
            .optional()
            .secret()
            .env("KAIROX_KAFKA_SASL_PASSWORD")
            .help("Password of the Kafka user. Stored on this server only and never shown again."),
    );

    r.section("security", "Security", "Who may read and write data. The admin pages always need the admin password. The password, sign-in, lockout, API key and audit policy below applies to every server of the cluster.")
        .add(
            Setting::choice(
                "security.access_mode",
                "Access mode",
                vec![
                    Choice::new(
                        "passwordless",
                        "Open",
                        "Anyone who can reach the server can read and write data, as in KairosDB.",
                    ),
                    Choice::new("mixed", "Mixed", "Open, except metrics protected by access rules."),
                    Choice::new("authenticated", "Locked", "Every request needs an API key or a login."),
                ],
            )
            .default("passwordless")
            .env("KAIROX_ACCESS_MODE")
            .help("Choose Locked for anything reachable from an untrusted network."),
        )
        .add(
            Setting::int("security.audit_retention_days", "Keep the audit log", 0, 36_500)
                .default(365)
                .unit("days")
                .help("Days sign-ins, changes and refused requests are kept. 0 keeps them forever."),
        )
        .add(
            Setting::int("security.audit_file_mb", "Audit file size", 1, 1_048_576)
                .default(64)
                .unit("MB")
                .advanced()
                .help("Memory backend only: size of audit.jsonl before it is rotated (one older file is kept)."),
        )
        .add(
            Setting::int("security.password_min_length", "Shortest password", 8, 128)
                .default(12)
                .unit("characters")
                .live()
                .help("New passwords must be at least this long. Passwords already set keep working until they are changed."),
        )
        .add(
            Setting::int("security.session_max_hours", "Longest sign-in", 1, 720)
                .default(12)
                .unit("hours")
                .live()
                .help("A sign-in to this web UI ends this long after it began, even while in use."),
        )
        .add(
            Setting::int("security.session_idle_minutes", "Sign out when idle", 0, 1440)
                .default(0)
                .unit("minutes")
                .live()
                .help("Sign out of this web UI after this many minutes without a key press or click; 0 never does. Regulated sites (21 CFR Part 11, EU GMP Annex 11) usually choose 15 to 30."),
        )
        .add(
            Setting::paragraph("security.login_banner", "Sign-in notice")
                .optional()
                .live()
                .placeholder("For example: Authorized use only. Activity on this system is monitored and recorded.")
                .help("Text shown on the sign-in page before anyone signs in, such as your company's acceptable-use or monitoring notice (IEC 62443 system use notification). Several lines are fine. Leave empty for none. API clients get it from /api/v1/auth/status."),
        )
        .add(
            Setting::bool("security.login_banner_accept", "Ask to accept the notice")
                .default(false)
                .live()
                .help("On: people must tick \"I agree\" under the sign-in notice before they can sign in; the sign-in is recorded with the acceptance. Only used when there is a notice."),
        )
        .add(
            Setting::int("security.lockout_failures", "Lock after failed sign-ins", 0, 100)
                .default(5)
                .unit("attempts")
                .live()
                .help("Lock an account after this many wrong passwords (sign-ins, signatures or password changes) in a row within the time below. 0 never locks. Administrators unlock accounts on the Users page; the built-in admin can always sign in on the server itself (localhost)."),
        )
        .add(
            Setting::int("security.lockout_window_minutes", "Count failures within", 1, 1440)
                .default(15)
                .unit("minutes")
                .live()
                .help("Failed attempts older than this are forgotten."),
        )
        .add(
            Setting::int("security.lockout_minutes", "Lock for", 1, 10_080)
                .default(15)
                .unit("minutes")
                .live()
                .help("How long a locked account stays locked, unless an administrator unlocks it sooner."),
        )
        .add(
            Setting::int("security.api_key_max_days", "Longest API key life", 0, 3650)
                .default(0)
                .unit("days")
                .live()
                .help("New API keys must have an expiry date within this many days; 0 allows keys that never expire. Keys that exist keep their expiry. The API keys page warns 14 days before a key expires."),
        )
        .add(
            Setting::bool("security.audit_required", "Refuse changes the audit log cannot record")
                .default(false)
                .live()
                .env("KAIROX_AUDIT_REQUIRED")
                .help("On: every change (users, keys, settings, deletes, corrections, jobs, ...) is recorded before it is made, and refused with an error while the audit log cannot be written (for example while Cassandra is down). Off: changes go ahead and the failure is only logged. Turn this on for regulated sites (IEC 62443, 21 CFR Part 11). To turn it off while the audit log is down, set KAIROX_AUDIT_REQUIRED=false and restart."),
        )
        .add(
            Setting::list("security.trusted_origins", "Trusted web addresses")
                .optional()
                .live()
                .advanced()
                .placeholder("https://historian.example.com")
                .help("Changes made in the web UI must come from this server's own pages (a guard against cross-site request forgery). Behind a reverse proxy that does not pass the original Host header, add the address people type in the browser here."),
        );

    r.section(
        "signatures",
        "Electronic signatures",
        "For 21 CFR Part 11 and EU GMP Annex 11. These apply to every server of the cluster. A chosen action is only carried out after the person enters their password again with the meaning of their signature (approved, reviewed, performed, verified) and a reason. Signatures are kept in the audit log and cannot be changed. API keys cannot sign, so turn these on only where people make these changes.",
    );
    for (key, label, help) in [
        (
            "corrections",
            "Sign corrected values",
            "Correcting stored values (the originals are kept in the correction history).",
        ),
        (
            "deletes",
            "Sign deletions",
            "Deleting data points, metrics, annotations, assets and roll-up tasks, and compressing stored history with a rule.",
        ),
        ("settings", "Sign setting changes", "Changing server settings, alert rules and compression rules."),
        (
            "accounts",
            "Sign user and access changes",
            "Creating, changing and deleting users, groups, metric access rules and API keys, and changing limits and client certificate sign-in.",
        ),
        ("restores", "Sign restores", "Applying a configuration backup or a database snapshot."),
    ] {
        r.add(Setting::bool(&format!("security.signatures.{key}"), label).default(false).live().help(help));
    }

    let d = kairox_cluster::ClusterConfig::default();
    r.section(
        "cluster",
        "Cluster",
        "Run several KairoX servers as one: they find each other, share the work and take over from a server that stops. Changes need a restart.",
    )
    .add(
        Setting::bool("cluster.enabled", "Join a cluster")
            .default(false)
            .help("Off: this server works alone and stores everything it receives. On: it joins the servers that share the cluster id and secret below. Needs Cassandra storage."),
    )
    .add(
        Setting::text("cluster.node_id", "Server name")
            .optional()
            .env("KAIROX_NODE_ID")
            .default_text("The host name")
            .help("A name unique in the cluster that stays the same across restarts."),
    )
    .add(Setting::text("cluster.cluster_id", "Cluster name").default(d.cluster_id.as_str()).help("Servers only join servers with the same cluster name."))
    .add(
        Setting::text("cluster.secret", "Cluster secret")
            .optional()
            .secret()
            .env("KAIROX_CLUSTER_SECRET")
            .help("A shared password of at least 16 characters every server of the cluster has. Servers without it cannot join or send data."),
    )
    .add(
        Setting::choice(
            "cluster.discovery.method",
            "How servers find each other",
            vec![
                Choice::new("seeds", "Server list", "A few servers given below by address."),
                Choice::new("dns", "DNS name", "One DNS name that lists every server."),
                Choice::new("kubernetes", "Kubernetes", "The pods behind a headless Service."),
                Choice::new("mdns", "Local network", "Servers announce themselves on the local network (mDNS). For labs and small sites."),
            ],
        )
        .default("seeds")
        .help("Only the first contact needs this; after that servers tell each other about the rest."),
    )
    .add(
        Setting::list("cluster.discovery.seeds", "Servers to contact")
            .optional()
            .placeholder("kairox-1:8091, kairox-2:8091")
            .help("Server list: two or three servers as host:port of their cluster port. Names are looked up again regularly."),
    )
    .add(
        Setting::text("cluster.discovery.name", "DNS name")
            .optional()
            .placeholder("kairox.plant.example:8091")
            .help("DNS name: a name whose address records list the servers, with the cluster port."),
    )
    .add(Setting::text("cluster.discovery.service", "Kubernetes service").optional().placeholder("kairox-cluster").help("Kubernetes: the headless Service in front of the KairoX pods."))
    .add(Setting::text("cluster.discovery.namespace", "Kubernetes namespace").default("default").help("Kubernetes: the namespace of that Service."))
    .add(Setting::int("cluster.discovery.port", "Kubernetes cluster port", 1, 65_535).default(8091).help("Kubernetes: the cluster port of the pods."))
    .add(
        Setting::address("cluster.rpc_listen", "Cluster port")
            .default(d.rpc_listen.as_str())
            .help("Where this server listens for the others (membership and forwarded writes). Open it between the servers only."),
    )
    .add(
        Setting::address("cluster.rpc_advertise", "Cluster address for others")
            .optional()
            .env("KAIROX_CLUSTER_RPC_ADVERTISE")
            .default_text("This server's own address, found automatically")
            .placeholder("10.0.0.5:8091")
            .help("Set it when the others must use another address than the one this server sees, such as behind NAT."),
    )
    .add(
        Setting::address("cluster.http_advertise", "Web address for others")
            .optional()
            .env("KAIROX_CLUSTER_HTTP_ADVERTISE")
            .default_text("Found automatically")
            .help("This server's web and API address as shown on the Cluster page."),
    )
    .add(
        Setting::path("cluster.tls.ca_file", "CA certificate")
            .optional()
            .default_text("Off (the secret alone protects the cluster port)")
            .placeholder("/etc/kairox/tls/cluster-ca.pem")
            .help("Mutual TLS between servers: the CA that signed every server's certificate. Set all three files; use this on any network others share."),
    )
    .add(Setting::path("cluster.tls.cert_file", "Server certificate").optional().placeholder("/etc/kairox/tls/cluster.pem").help("This server's certificate, signed by the CA above."))
    .add(Setting::path("cluster.tls.key_file", "Server private key").optional().placeholder("/etc/kairox/tls/cluster.key").help("Private key for the certificate above."))
    .add(
        Setting::text("cluster.tls.server_name", "Certificate name")
            .default("kairox-node")
            .advanced()
            .help("Name the servers' certificates are checked against. One certificate with this DNS name can serve every server."),
    )
    .add(
        Setting::bool("cluster.forward_writes", "Send writes to their owner")
            .default(true)
            .advanced()
            .help("Each series belongs to one ingest server, which keeps its write-ahead log. Off: every server stores what it receives."),
    )
    .add(
        Setting::int("cluster.gossip_interval_ms", "Gossip interval", 50, 60_000)
            .default(d.gossip_interval_ms as i64)
            .unit("ms")
            .advanced()
            .help("How often a server tells others what it knows."),
    )
    .add(
        Setting::bool("cluster.replicate_wal", "Copy unsaved writes to another server")
            .default(true)
            .help("Each server keeps a copy of its write-ahead log on one other server. If a server dies before its writes reach Cassandra, the other server stores them. Costs network traffic about equal to the incoming data. Recommended on."),
    )
    .add(
        Setting::choice(
            "cluster.replication_ack",
            "Confirm writes",
            vec![
                Choice::new("peer", "After the copy (safest)", "A write is confirmed once it is on this server's disk and on the other server's. Adds about one network round trip."),
                Choice::new("local", "After the local save (faster)", "A write is confirmed once it is on this server's disk; the copy follows a moment later. A server lost at that moment can lose its last writes."),
            ],
        )
        .default("peer")
        .help("When the sender is told a write worked, with the copy above on. If the other server does not answer within 2 seconds, writes are confirmed with the local save only until it does."),
    )
    .add(
        Setting::int("cluster.dead_after_ms", "Declare a server gone after", 150, 3_600_000)
            .default(d.dead_after_ms as i64)
            .unit("ms")
            .advanced()
            .help("A server not heard from for this long is treated as down and its series move to the others. Must be at least 3 gossip intervals."),
    );
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn example_config_parses() {
        let text = include_str!("../../../deploy/config/kairox.toml");
        let cfg: Config = toml::from_str(text).expect("deploy/config/kairox.toml must parse");
        assert_eq!(cfg.node.data_dir, PathBuf::from("/var/lib/kairox"));
        assert!(cfg.http.admin_listen.is_none());
        assert_eq!(cfg.wal.max_bytes, 10 << 30);
    }

    #[test]
    fn cassandra_section_parses() {
        let cfg: Config = toml::from_str(
            r#"
            [storage]
            backend = "cassandra"
            [storage.cassandra]
            contact_points = ["c1:9042"]
            replication = { dc_write = 3 }
            [wal]
            max_bytes = 1000
            sync = "os"
            "#,
        )
        .unwrap();
        assert_eq!(cfg.storage.backend, Backend::Cassandra);
        let c = cfg.storage.cassandra.unwrap();
        assert_eq!(c.replication.get("dc_write"), Some(&3));
        assert_eq!(cfg.wal.sync, SyncMode::Os);
    }

    #[test]
    fn tls_sections_parse() {
        let cfg: Config = toml::from_str(
            r#"
            [http]
            listen = "0.0.0.0:8443"
            tls = { cert_file = "/etc/kairox/tls/server.pem", key_file = "/etc/kairox/tls/server.key" }
            admin_listen = "127.0.0.1:8081"
            max_concurrent_queries = 4
            [security]
            access_mode = "authenticated"
            [storage.cassandra]
            contact_points = ["c1:9042"]
            tls = { ca_file = "/etc/kairox/tls/ca.pem", verify_hostname = false }
            "#,
        )
        .unwrap();
        assert!(cfg.http.tls.is_some());
        assert_eq!(cfg.http.admin_listen.as_deref(), Some("127.0.0.1:8081"));
        assert_eq!(cfg.http.max_concurrent_queries, Some(4));
        // Telnet was removed: an old [telnet] section is an error, not silently ignored.
        assert!(toml::from_str::<Config>("[telnet]\nlisten = \"0.0.0.0:4242\"").is_err());
        assert_eq!(cfg.security.access_mode, AccessMode::Authenticated);
        assert!(!cfg.storage.cassandra.unwrap().tls.unwrap().verify_hostname);
    }

    #[test]
    fn jobs_section() {
        let d = Config::default();
        assert!(d.jobs.dir.is_none());
        assert_eq!((d.jobs.max_concurrent, d.jobs.points_per_sec, d.jobs.retention_days), (1, 500_000, 7));
        assert!(d.jobs.run_schedules && d.jobs.run_rollups);
        let cfg: Config = toml::from_str(
            r#"
            [jobs]
            dir = "/mnt/shared/jobs"
            max_concurrent = 2
            points_per_sec = 0
            retention_days = 30
            run_schedules = false
            run_rollups = false
            "#,
        )
        .unwrap();
        assert_eq!(cfg.jobs.dir, Some(PathBuf::from("/mnt/shared/jobs")));
        assert_eq!((cfg.jobs.max_concurrent, cfg.jobs.points_per_sec, cfg.jobs.retention_days), (2, 0, 30));
        assert!(!cfg.jobs.run_schedules && !cfg.jobs.run_rollups);
        assert!(cfg.jobs.storage.is_none() && cfg.jobs.storage_options.is_empty());
        let cfg: Config = toml::from_str(
            r#"
            [jobs]
            storage = "s3://plant-data/kairox"
            [jobs.storage_options]
            region = "eu-west-1"
            "#,
        )
        .unwrap();
        assert_eq!(cfg.jobs.storage.as_deref(), Some("s3://plant-data/kairox"));
        assert_eq!(cfg.jobs.storage_options["region"], "eu-west-1");
        assert!(toml::from_str::<Config>("[jobs]\nschedule = true").is_err(), "unknown keys rejected");
    }

    #[test]
    fn connectors_section() {
        let d = Config::default();
        assert!(!d.connectors.enabled, "off by default");
        assert_eq!(d.connectors.listen, "127.0.0.1:8090");
        assert_eq!(d.connectors.max_batch_points, 50_000);
        let cfg: Config = toml::from_str(
            r#"
            [connectors]
            enabled = true
            listen = "0.0.0.0:8090"
            tls = { cert_file = "/etc/kairox/tls/server.pem", key_file = "/etc/kairox/tls/server.key" }
            max_batch_points = 1000
            "#,
        )
        .unwrap();
        assert!(cfg.connectors.enabled && cfg.connectors.tls.is_some());
        assert_eq!((cfg.connectors.listen.as_str(), cfg.connectors.max_batch_points), ("0.0.0.0:8090", 1000));
    }

    #[test]
    fn kafka_section() {
        let d = Config::default();
        assert!(!d.kafka.enabled, "off by default");
        let cfg: Config = toml::from_str(
            r#"
            [kafka]
            enabled = true
            brokers = ["k1:9092", "k2:9092"]
            mode = "consume"
            consumer_count = 3
            consumer_index = 1
            "#,
        )
        .unwrap();
        assert!(cfg.kafka.enabled && cfg.kafka.mode == kairox_kafka::Mode::Consume);
        assert_eq!(cfg.kafka.brokers.len(), 2);
        let none = BTreeSet::new();
        let p = check(&json!({"kafka": {"enabled": true}}), &none);
        assert_eq!(p[0].key.as_deref(), Some("kafka.brokers"));
        let p = check(&json!({"kafka": {"enabled": true, "brokers": ["k"], "consumer_index": 2}}), &none);
        assert_eq!(p[0].key.as_deref(), Some("kafka.consumer_index"));
    }

    /// A value of the right type for `s`, for tests.
    fn sample(s: &Setting) -> Value {
        use kairox_core::settings::Kind;
        if !s.default.is_null() {
            return s.default.clone();
        }
        match &s.kind {
            Kind::Bool => json!(false),
            Kind::Integer { min, .. } => json!(min),
            Kind::Text | Kind::Paragraph => json!("x"),
            Kind::Path => json!("/x"),
            Kind::Address => json!("127.0.0.1:9999"),
            Kind::Choice { options } => json!(options[0].value),
            Kind::List => json!(["c1:9042"]),
            Kind::Map | Kind::Options { .. } => json!({}),
        }
    }

    #[test]
    fn registry_matches_config() {
        let reg = registry();
        assert!(reg.bad_defaults().is_empty(), "defaults failing their own checks: {:?}", reg.bad_defaults());
        // Every registered key is a real config key (deny_unknown_fields
        // catches typos) and its sample value has the right type.
        let base: BTreeMap<String, Value> = [
            ("storage.cassandra.contact_points".to_string(), json!(["c1:9042"])),
            ("http.tls.cert_file".to_string(), json!("/c")),
            ("http.tls.key_file".to_string(), json!("/k")),
            ("connectors.tls.cert_file".to_string(), json!("/c")),
            ("connectors.tls.key_file".to_string(), json!("/k")),
            ("storage.cassandra.tls.ca_file".to_string(), json!("/ca")),
            ("cluster.tls.ca_file".to_string(), json!("/ca")),
            ("cluster.tls.cert_file".to_string(), json!("/c")),
            ("cluster.tls.key_file".to_string(), json!("/k")),
        ]
        .into();
        for s in &reg.settings {
            let one: BTreeMap<String, Value> = [(s.key.clone(), sample(s))].into();
            let tree = merged(&json!({}), [&base, &one]);
            from_tree(&tree).unwrap_or_else(|e| panic!("{}: {e}", s.key));
            assert!(reg.sections.iter().any(|x| x.id == s.section), "{} has no section", s.key);
            assert!(!s.help.is_empty(), "{} needs help text", s.key);
        }
        // Defaults agree with Config::default().
        let d = Config::default();
        let num = |k: &str| reg.get(k).unwrap().default.as_u64().unwrap();
        assert_eq!(num("http.query_queue_timeout_secs"), d.http.query_queue_timeout_secs);
        assert_eq!(reg.get("http.mcp").unwrap().default, json!(d.http.mcp));
        assert_eq!(reg.get("events.metric").unwrap().default, json!(d.events.metric));
        assert_eq!(num("performance.long_query_wait_secs"), d.performance.long_query_wait_secs);
        assert_eq!(reg.get("performance.beast_mode").unwrap().default, json!(d.performance.beast_mode));
        assert_eq!(num("http.max_clock_drift_secs"), d.http.max_clock_drift_secs);
        assert_eq!(num("http.query_cache_points") as usize, d.http.query_cache_points);
        assert_eq!(num("wal.max_bytes"), d.wal.max_bytes);
        assert_eq!(num("compression.hold_secs"), d.compression.hold_secs);
        assert_eq!(num("compression.max_series") as usize, d.compression.max_series);
        assert_eq!(num("wal.segment_bytes"), d.wal.segment_bytes);
        assert_eq!(num("jobs.points_per_sec"), d.jobs.points_per_sec);
        assert_eq!(num("jobs.retention_days"), d.jobs.retention_days);
        assert_eq!(num("jobs.max_concurrent") as usize, d.jobs.max_concurrent);
        assert_eq!(reg.get("http.listen").unwrap().default, json!(d.http.listen));
        assert_eq!(reg.get("node.data_dir").unwrap().default, json!("/var/lib/kairox"));
        let c = CassandraConfig::new(vec![]);
        assert_eq!(reg.get("storage.cassandra.keyspace").unwrap().default, json!(c.keyspace));
        assert_eq!(num("storage.cassandra.concurrency") as usize, c.concurrency);
        assert_eq!(num("storage.cassandra.request_timeout_ms"), c.request_timeout_ms);
        assert_eq!(num("storage.cassandra.split_slices") as usize, c.split_slices);
        let k = kairox_kafka::KafkaConfig::default();
        assert_eq!(reg.get("kafka.topic").unwrap().default, json!(k.topic));
        assert_eq!(num("kafka.partitions") as u32, k.partitions);
        assert_eq!(num("kafka.max_record_bytes") as usize, k.max_record_bytes);
        assert_eq!(num("kafka.fetch_max_bytes") as usize, k.fetch_max_bytes);
        assert_eq!(num("kafka.fetch_max_wait_ms"), k.fetch_max_wait_ms);
        assert_eq!(num("kafka.request_timeout_ms"), k.request_timeout_ms);
        assert_eq!(num("kafka.consumer_count") as u32, k.consumer_count);
    }

    #[test]
    fn example_keys_are_registered() {
        fn leaves(v: &Value, prefix: &str, out: &mut Vec<String>) {
            match v.as_object() {
                Some(m) if !prefix.ends_with("replication") && !prefix.ends_with("storage_options") => {
                    for (k, v) in m {
                        let key = if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") };
                        leaves(v, &key, out);
                    }
                }
                _ => out.push(prefix.to_string()),
            }
        }
        // The example file with every commented-out key switched on.
        let text: String = include_str!("../../../deploy/config/kairox.toml")
            .lines()
            .map(|l| {
                let t = l.trim_start_matches("# ");
                let is_kv = t.split_once(" = ").is_some_and(|(k, _)| !k.contains(' '));
                let header = t.starts_with('[') && t.split('#').next().is_some_and(|h| h.trim_end().ends_with(']'));
                if (is_kv || header) && l.starts_with("# ") { t } else { l }
            })
            .collect::<Vec<_>>()
            .join("\n");
        let table: toml::Table = toml::from_str(&text).expect("example parses with comments removed");
        let mut keys = vec![];
        leaves(&serde_json::to_value(table).unwrap(), "", &mut keys);
        let reg = registry();
        let missing: Vec<&String> = keys.iter().filter(|k| reg.get(k).is_none()).collect();
        assert!(missing.is_empty(), "keys in deploy/config/kairox.toml missing from registry(): {missing:?}");
        assert!(keys.len() > 30);
    }

    #[test]
    fn whole_config_checks() {
        let none = BTreeSet::new();
        let p = check(&json!({"http": {"tls": {"cert_file": "/c"}}}), &none);
        assert_eq!(
            p,
            vec![Problem::at("http.tls.key_file", "HTTPS needs both the certificate file and the key file.")]
        );
        let p = check(&json!({"connectors": {"tls": {"key_file": "/k"}}}), &none);
        assert_eq!(p[0].key.as_deref(), Some("connectors.tls.cert_file"));
        let p = check(&json!({"storage": {"backend": "cassandra"}}), &none);
        assert_eq!(p[0].key.as_deref(), Some("storage.cassandra.contact_points"));
        let p = check(&json!({"wal": {"max_bytes": 100_000_000, "segment_bytes": 200_000_000}}), &none);
        assert_eq!(p[0].key.as_deref(), Some("wal.segment_bytes"));
        let p = check(&json!({"http": {"listen": "0.0.0.0:1", "admin_listen": "0.0.0.0:1"}}), &none);
        assert_eq!(p[0].key.as_deref(), Some("http.admin_listen"));
        let p = check(&json!({"storage": {"cassandra": {"contact_points": ["c"], "keyspace": "bad-name"}}}), &none);
        assert_eq!(p[0].key.as_deref(), Some("storage.cassandra.keyspace"));
        // Files are checked only when changed.
        let tree = json!({"http": {"tls": {"cert_file": "/no/such.pem", "key_file": "/no/such.key"}}});
        assert!(check(&tree, &none).is_empty());
        let changed: BTreeSet<String> = ["http.tls.cert_file".to_string()].into();
        assert_eq!(check(&tree, &changed)[0].key.as_deref(), Some("http.tls.cert_file"));
        assert!(check(&json!({}), &none).is_empty());
    }

    #[test]
    fn load_applies_ui_changes() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        let file = dir.path().join("kairox.toml");
        let data_toml = data.display().to_string().replace('\\', "/");
        std::fs::write(&file, format!("[node]\ndata_dir = \"{data_toml}\"\n[http]\nquery_queue_timeout_secs = 20\n"))
            .unwrap();
        let loaded = Config::load(Some(&file)).unwrap();
        assert_eq!(loaded.cfg.http.query_queue_timeout_secs, 20);
        let values: BTreeMap<String, Value> =
            [("http.query_queue_timeout_secs".to_string(), json!(30)), ("wal.sync".to_string(), json!("os"))].into();
        let v = loaded.settings.update(values).unwrap();
        assert!(v.restart_required, "wal.sync needs a restart");
        // The next start picks the changes up, above the file.
        let again = Config::load(Some(&file)).unwrap();
        assert_eq!(again.cfg.http.query_queue_timeout_secs, 30);
        assert_eq!(again.cfg.wal.sync, SyncMode::Os);
        assert!(!again.settings.view().restart_required);
        // A saved change that no longer fits is skipped, not fatal.
        std::fs::write(data.join(OVERRIDES_FILE), r#"{"version":1,"values":{"wal.sync":"never"}}"#).unwrap();
        assert_eq!(Config::load(Some(&file)).unwrap().cfg.wal.sync, SyncMode::Fsync);
    }
}
