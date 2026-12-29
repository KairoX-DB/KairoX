//! The storage helper.
//!
//! KairoX never controls Docker, Kubernetes or the operating system
//! itself. The few things it needs done to its own Cassandra, so that a new
//! server's Cassandra can join the storage cluster, are done by this helper,
//! which runs next to Cassandra and accepts only these requests, as JSON
//! over HTTP on a Unix socket that only KairoX can reach:
//!
//! | Request              | What it does |
//! |----------------------|--------------|
//! | `GET  /v1/status`    | Cassandra's address, seeds, datacenter, rack, its view of the storage cluster, data moving, the running job |
//! | `POST /v1/open`      | Cassandra listens on the server's address (not only on itself) so others can join it; restarts Cassandra |
//! | `POST /v1/join`      | Cassandra joins another storage cluster: stops, moves its own data aside (kept), takes the seeds, starts and copies its share |
//! | `POST /v1/job`       | `repair` (copy data to where it belongs, after the number of copies grew), `cleanup` (drop data this server no longer holds) or `decommission` (hand its data to the others and leave) |
//! | `/v1/events`         | `GET` the state of the events add-on's container, `POST` installs or updates it, `DELETE` removes it ([`events`]) |
//!
//! Backends: Docker (the zip install). Kubernetes and plain Linux follow.

pub mod conf;
pub mod docker;
pub mod events;
pub mod nodetool;
pub mod unix_http;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Where KairoX finds the helper unless configured otherwise.
pub const DEFAULT_SOCKET: &str = "/run/kairox-helper/helper.sock";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Status {
    /// `docker` (more to come).
    pub backend: String,
    pub running: bool,
    pub cluster_name: String,
    /// The address Cassandra listens on for other Cassandras.
    pub address: String,
    /// False while Cassandra only listens on the server itself.
    pub open: bool,
    pub seeds: Vec<String>,
    pub datacenter: String,
    pub rack: String,
    /// The storage cluster as this Cassandra sees it (empty while it is down).
    pub nodes: Vec<nodetool::Node>,
    pub streams: nodetool::Streams,
    pub job: Option<Job>,
    /// Set when the status could only be read partly.
    pub problem: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Job {
    pub kind: String,
    pub started_ms: i64,
    pub finished_ms: Option<i64>,
    pub ok: Option<bool>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenRequest {
    /// This server's address that the other servers reach.
    pub address: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JoinRequest {
    /// This server's address that the other servers reach.
    pub address: String,
    /// Addresses of Cassandras already in the storage cluster.
    pub seeds: Vec<String>,
    pub cluster_name: String,
    pub datacenter: String,
    /// Failure domain; by default each server is its own rack.
    pub rack: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobRequest {
    /// `repair`, `cleanup` or `decommission`.
    pub kind: String,
    /// For `repair` and `cleanup`: the keyspaces (all when empty).
    #[serde(default)]
    pub keyspaces: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Reply {
    pub message: String,
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

// ------------------------------------------------------------------ server

pub struct Helper {
    pub docker: Arc<docker::Docker>,
    /// The optional events add-on.
    pub events: Arc<events::Events>,
    /// Cassandra's settings folder (its /etc/cassandra).
    pub conf_dir: PathBuf,
    /// Cassandra's data folder (its /var/lib/cassandra).
    pub data_dir: PathBuf,
    job: Mutex<Option<Job>>,
    /// One change at a time.
    busy: tokio::sync::Mutex<()>,
}

const NODETOOL: Duration = Duration::from_secs(60);

impl Helper {
    pub fn new(docker: docker::Docker, conf_dir: PathBuf, data_dir: PathBuf) -> Arc<Helper> {
        let image = std::env::var("KAIROX_HELPER_EVENTS_IMAGE").unwrap_or_else(|_| events::IMAGE.into());
        Arc::new(Helper {
            docker: Arc::new(docker),
            events: events::Events::new(image),
            conf_dir,
            data_dir,
            job: Mutex::new(None),
            busy: Default::default(),
        })
    }

    fn yaml_path(&self) -> PathBuf {
        self.conf_dir.join("cassandra.yaml")
    }

    fn rackdc_path(&self) -> PathBuf {
        self.conf_dir.join("cassandra-rackdc.properties")
    }

    fn read(p: &Path) -> Result<String, String> {
        std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))
    }

    /// Write a settings file, keeping the first original as `<name>.kairox-orig`.
    fn write(p: &Path, text: &str) -> Result<(), String> {
        let orig = p.with_extension(format!("{}.kairox-orig", p.extension().and_then(|e| e.to_str()).unwrap_or("")));
        if !orig.exists() {
            let _ = std::fs::copy(p, &orig);
        }
        let tmp = p.with_extension("kairox-tmp");
        std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, p)).map_err(|e| format!("{}: {e}", p.display()))
    }

    pub async fn status(&self) -> Status {
        let mut s = Status { backend: "docker".into(), ..Default::default() };
        let mut problems = vec![];
        match Self::read(&self.yaml_path()) {
            Ok(y) => {
                s.cluster_name = conf::get(&y, "cluster_name").unwrap_or_default();
                s.address = conf::get(&y, "listen_address").unwrap_or_default();
                s.open = !matches!(s.address.as_str(), "" | "localhost" | "127.0.0.1" | "::1");
                s.seeds = conf::seeds(&y);
            }
            Err(e) => problems.push(e),
        }
        if let Ok(p) = Self::read(&self.rackdc_path()) {
            s.datacenter = conf::prop(&p, "dc").unwrap_or_default();
            s.rack = conf::prop(&p, "rack").unwrap_or_default();
        }
        match self.docker.container().await {
            Ok((_, running)) => s.running = running,
            Err(e) => problems.push(e),
        }
        if s.running {
            match self.docker.exec(&["nodetool", "status"], NODETOOL).await {
                Ok(out) => s.nodes = nodetool::status(&out),
                Err(e) => problems.push(e),
            }
            if let Ok(out) = self.docker.exec(&["nodetool", "netstats"], NODETOOL).await {
                s.streams = nodetool::netstats(&out);
            }
        }
        s.job = self.job.lock().unwrap_or_else(|e| e.into_inner()).clone();
        s.problem = (!problems.is_empty()).then(|| problems.join("; "));
        s
    }

    fn set_address(y: &str, address: &str) -> String {
        let y = conf::set(y, "listen_address", address);
        let y = conf::set(&y, "broadcast_address", address);
        let y = conf::set(&y, "rpc_address", "0.0.0.0");
        conf::set(&y, "broadcast_rpc_address", address)
    }

    pub async fn open(&self, r: OpenRequest) -> Result<String, String> {
        check_address(&r.address)?;
        let _one = self.busy.lock().await;
        let y = Self::read(&self.yaml_path())?;
        let mut y = Self::set_address(&y, &r.address);
        let seeds = conf::seeds(&y);
        if seeds.is_empty() || seeds.iter().all(|s| s.starts_with("127.") || s.starts_with("localhost")) {
            y = conf::set_seeds(&y, std::slice::from_ref(&r.address))?;
        }
        Self::write(&self.yaml_path(), &y)?;
        self.docker.restart().await?;
        tracing::info!(address = %r.address, "helper: Cassandra now listens on the server's address");
        Ok(format!("Cassandra now listens on {} and restarts", r.address))
    }

    pub async fn join(&self, r: JoinRequest) -> Result<String, String> {
        check_address(&r.address)?;
        if r.seeds.is_empty() {
            return Err("no seeds: give the addresses of Cassandras in the storage cluster".into());
        }
        for s in &r.seeds {
            check_address(s.split(':').next().unwrap_or(s))?;
        }
        for (what, v) in [("cluster name", &r.cluster_name), ("datacenter", &r.datacenter), ("rack", &r.rack)] {
            if v.is_empty() || !v.chars().all(|c| c.is_ascii_alphanumeric() || " _-.".contains(c)) {
                return Err(format!("bad {what}: {v:?}"));
            }
        }
        let _one = self.busy.lock().await;
        let y = Self::read(&self.yaml_path())?;
        let y = Self::set_address(&y, &r.address);
        let y = conf::set_seeds(&y, &r.seeds)?;
        let y = conf::set(&y, "cluster_name", &format!("'{}'", r.cluster_name));
        let p = Self::read(&self.rackdc_path()).unwrap_or_default();
        let p = conf::set_prop(&conf::set_prop(&p, "dc", &r.datacenter), "rack", &r.rack);

        self.docker.stop().await?;
        // A Cassandra joins empty: its own earlier data is kept aside, never deleted.
        let aside = self.data_dir.join(format!("before-join-{}", now_ms()));
        let mut moved = 0;
        for d in ["data", "commitlog", "saved_caches", "hints"] {
            let from = self.data_dir.join(d);
            if from.exists() {
                std::fs::create_dir_all(&aside).map_err(|e| e.to_string())?;
                std::fs::rename(&from, aside.join(d)).map_err(|e| format!("{}: {e}", from.display()))?;
                moved += 1;
            }
        }
        Self::write(&self.yaml_path(), &y)?;
        Self::write(&self.rackdc_path(), &p)?;
        self.docker.start().await?;
        tracing::info!(seeds = ?r.seeds, address = %r.address, "helper: Cassandra joins the storage cluster");
        Ok(if moved > 0 {
            format!("Cassandra joins the storage cluster; its earlier data is kept in {}", aside.display())
        } else {
            "Cassandra joins the storage cluster".into()
        })
    }

    pub fn start_job(self: &Arc<Self>, r: JobRequest) -> Result<String, String> {
        if r.keyspaces.iter().any(|k| !k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')) {
            return Err("bad keyspace name".into());
        }
        // nodetool takes one keyspace per call (a second name would be read
        // as a table of the first), so a job is one call per keyspace.
        let cmds = job_commands(&r.kind, &r.keyspaces)?;
        let shown = cmds.iter().map(|c| c.join(" ")).collect::<Vec<_>>().join("; ");
        {
            let mut j = self.job.lock().unwrap_or_else(|e| e.into_inner());
            if j.as_ref().is_some_and(|j| j.finished_ms.is_none()) {
                return Err("another job is still running".into());
            }
            *j = Some(Job { kind: r.kind.clone(), started_ms: now_ms(), finished_ms: None, ok: None, message: shown });
        }
        let me = self.clone();
        tokio::spawn(async move {
            let mut result: Result<String, String> = Ok("done".into());
            for cmd in &cmds {
                let args: Vec<&str> = cmd.iter().map(String::as_str).collect();
                match me.docker.exec(&args, Duration::from_secs(7 * 24 * 3600)).await {
                    Ok(out) => {
                        result =
                            Ok(out.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("done").trim().to_string())
                    }
                    Err(e) => {
                        tracing::warn!(command = %cmd.join(" "), error = %e, "helper: job step failed");
                        result = Err(short_error(&cmd.join(" "), &e));
                        break;
                    }
                }
            }
            let mut j = me.job.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(j) = j.as_mut() {
                j.finished_ms = Some(now_ms());
                j.ok = Some(result.is_ok());
                j.message = match result {
                    Ok(m) | Err(m) => m,
                };
            }
        });
        Ok(format!("{} started", r.kind))
    }
}

/// The nodetool calls for a job: one per keyspace (or one for all).
fn job_commands(kind: &str, keyspaces: &[String]) -> Result<Vec<Vec<String>>, String> {
    let base: &[&str] = match kind {
        "repair" => &["nodetool", "repair", "-full"],
        "cleanup" => &["nodetool", "cleanup"],
        "decommission" => return Ok(vec![vec!["nodetool".into(), "decommission".into()]]),
        k => return Err(format!("unknown job {k}")),
    };
    let base: Vec<String> = base.iter().map(|s| s.to_string()).collect();
    if keyspaces.is_empty() {
        return Ok(vec![base]);
    }
    Ok(keyspaces
        .iter()
        .map(|k| {
            let mut c = base.clone();
            c.push(k.clone());
            c
        })
        .collect())
}

/// A failed step in a line or two: the first line that names the error,
/// without the Java stack trace (the whole output goes to the log).
fn short_error(cmd: &str, err: &str) -> String {
    let line = err
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with("at ") && !l.starts_with("--"))
        .unwrap_or("failed");
    let mut line: String = line.chars().take(240).collect();
    if line.len() < err.trim().len() {
        line.push_str(" (more in the helper log)");
    }
    format!("{cmd}: {line}")
}

fn check_address(a: &str) -> Result<(), String> {
    if a.parse::<std::net::IpAddr>().is_ok() { Ok(()) } else { Err(format!("not an IP address: {a:?}")) }
}

fn answer(r: Result<String, String>) -> Response {
    match r {
        Ok(message) => Json(Reply { message }).into_response(),
        Err(message) => (StatusCode::CONFLICT, Json(Reply { message })).into_response(),
    }
}

pub fn router(h: Arc<Helper>) -> Router {
    Router::new()
        .route("/v1/status", get(|State(h): State<Arc<Helper>>| async move { Json(h.status().await) }))
        .route(
            "/v1/open",
            post(|State(h): State<Arc<Helper>>, Json(r): Json<OpenRequest>| async move { answer(h.open(r).await) }),
        )
        .route(
            "/v1/join",
            post(|State(h): State<Arc<Helper>>, Json(r): Json<JoinRequest>| async move { answer(h.join(r).await) }),
        )
        .route(
            "/v1/job",
            post(|State(h): State<Arc<Helper>>, Json(r): Json<JobRequest>| async move { answer(h.start_job(r)) }),
        )
        .route("/v1/events", get(events_status).post(events_install).delete(events_remove))
        .with_state(h)
}

async fn events_status(State(h): State<Arc<Helper>>) -> Response {
    match h.events.status(&h.docker).await {
        Ok(s) => Json(s).into_response(),
        Err(e) => answer(Err(e)),
    }
}

async fn events_install(State(h): State<Arc<Helper>>, Json(i): Json<events::Install>) -> Response {
    answer(h.events.start(h.docker.clone(), Some(i)))
}

async fn events_remove(State(h): State<Arc<Helper>>) -> Response {
    answer(h.events.start(h.docker.clone(), None))
}

/// Serve on `socket` until the process ends. The socket is made readable
/// and writable by its owner and group only.
pub async fn serve(h: Arc<Helper>, socket: &Path) -> Result<(), String> {
    if let Some(dir) = socket.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let _ = std::fs::remove_file(socket);
    let l = tokio::net::UnixListener::bind(socket).map_err(|e| format!("{}: {e}", socket.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o660));
        // KairoX runs as another user: it owns the socket, nobody else may use it.
        if let Some(uid) = std::env::var("KAIROX_HELPER_SOCKET_OWNER").ok().and_then(|u| u.parse::<u32>().ok()) {
            std::os::unix::fs::chown(socket, Some(uid), Some(uid)).map_err(|e| format!("{}: {e}", socket.display()))?;
        }
    }
    tracing::info!(socket = %socket.display(), "storage helper ready");
    axum::serve(l, router(h)).await.map_err(|e| e.to_string())
}

// ------------------------------------------------------------------ client

/// How KairoX talks to its helper.
#[derive(Debug, Clone)]
pub struct Client {
    pub socket: PathBuf,
}

impl Client {
    pub fn new(socket: impl Into<PathBuf>) -> Client {
        Client { socket: socket.into() }
    }

    /// Whether a helper is installed here (its socket exists).
    pub fn present(&self) -> bool {
        self.socket.exists()
    }

    async fn call<T: serde::de::DeserializeOwned>(
        &self,
        method: hyper::Method,
        path: &str,
        body: Option<impl Serialize>,
        timeout: Duration,
    ) -> Result<T, String> {
        let body = body.map(|b| serde_json::to_vec(&b)).transpose().map_err(|e| e.to_string())?;
        let (status, bytes) = unix_http::call(&self.socket, method, path, &[], body, timeout).await?;
        if status == StatusCode::NOT_FOUND {
            return Err("the storage helper is older than KairoX; run the installer again to update it".into());
        }
        if !status.is_success() {
            let r: Reply = serde_json::from_slice(&bytes)
                .unwrap_or_else(|_| Reply { message: String::from_utf8_lossy(&bytes).into_owned() });
            return Err(r.message);
        }
        serde_json::from_slice(&bytes).map_err(|e| format!("helper: {e}"))
    }

    pub async fn status(&self) -> Result<Status, String> {
        self.call(hyper::Method::GET, "/v1/status", None::<()>, Duration::from_secs(150)).await
    }

    pub async fn open(&self, r: &OpenRequest) -> Result<String, String> {
        let r: Reply = self.call(hyper::Method::POST, "/v1/open", Some(r), Duration::from_secs(240)).await?;
        Ok(r.message)
    }

    pub async fn join(&self, r: &JoinRequest) -> Result<String, String> {
        let r: Reply = self.call(hyper::Method::POST, "/v1/join", Some(r), Duration::from_secs(300)).await?;
        Ok(r.message)
    }

    pub async fn job(&self, r: &JobRequest) -> Result<String, String> {
        let r: Reply = self.call(hyper::Method::POST, "/v1/job", Some(r), Duration::from_secs(30)).await?;
        Ok(r.message)
    }

    pub async fn events(&self) -> Result<events::Status, String> {
        self.call(hyper::Method::GET, "/v1/events", None::<()>, Duration::from_secs(30)).await
    }

    pub async fn events_install(&self, i: &events::Install) -> Result<String, String> {
        let r: Reply = self.call(hyper::Method::POST, "/v1/events", Some(i), Duration::from_secs(30)).await?;
        Ok(r.message)
    }

    pub async fn events_remove(&self) -> Result<String, String> {
        let r: Reply = self.call(hyper::Method::DELETE, "/v1/events", None::<()>, Duration::from_secs(30)).await?;
        Ok(r.message)
    }
}

#[cfg(test)]
mod job_tests {
    #[test]
    fn one_nodetool_call_per_keyspace() {
        let c = super::job_commands("repair", &["kairox".into(), "kairos_security".into()]).unwrap();
        assert_eq!(c.len(), 2);
        assert_eq!(c[1].join(" "), "nodetool repair -full kairos_security");
        assert_eq!(super::job_commands("cleanup", &[]).unwrap()[0].join(" "), "nodetool cleanup");
        assert!(super::job_commands("drop", &[]).is_err());
    }

    #[test]
    fn short_errors() {
        let e = "exited with Some(2): error: Unknown keyspace\n-- StackTrace --\nat a.b.C(x)";
        let m = super::short_error("nodetool repair", e);
        assert!(m.starts_with("nodetool repair: exited with Some(2): error: Unknown keyspace"));
        assert!(!m.contains("StackTrace"));
    }
}
